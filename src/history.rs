use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub id: i64,
    /// Unix seconds
    pub time: i64,
    pub text: String,
    pub duration_ms: i64,
    pub desktop: bool,
}

pub struct History {
    conn: Connection,
}

impl History {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    fn in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS dictation (
                 id INTEGER PRIMARY KEY,
                 time INTEGER NOT NULL,
                 text TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS receipt (
                 key BLOB PRIMARY KEY,
                 started INTEGER NOT NULL,
                 policy INTEGER NOT NULL,
                 samples INTEGER NOT NULL DEFAULT 0,
                 sealed INTEGER NOT NULL DEFAULT 0,
                 digest BLOB,
                 state TEXT NOT NULL DEFAULT 'incomplete',
                 entry INTEGER,
                 temporary TEXT
             );
             CREATE INDEX IF NOT EXISTS receipt_expiry ON receipt(started);
             CREATE INDEX IF NOT EXISTS receipt_entry ON receipt(entry);",
        )?;
        if !conn.prepare("SELECT * FROM dictation LIMIT 0")?.column_names().any(|name| name == "desktop") {
            conn.execute("ALTER TABLE dictation ADD COLUMN desktop INTEGER NOT NULL DEFAULT 1", [])?;
        }
        Ok(History { conn })
    }

    #[cfg(test)]
    fn list(&self) -> anyhow::Result<Vec<Entry>> {
        self.page(0, -1)
    }

    pub fn page(&self, before: i64, limit: i64) -> anyhow::Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, time, text, duration_ms, desktop FROM dictation
            WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![if before == 0 { i64::MAX } else { before }, limit], |r| {
            Ok(Entry { id: r.get(0)?, time: r.get(1)?, text: r.get(2)?, duration_ms: r.get(3)?, desktop: r.get(4)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete(&mut self, id: i64) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE receipt SET state='deleted', entry=NULL, digest=NULL, samples=0 WHERE entry=?1", [id])?;
        tx.execute("DELETE FROM dictation WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn save(h: &mut History, text: &str, samples: u32) -> i64 {
        let key = text.as_bytes();
        h.begin(key, 1, 1).unwrap();
        h.commit(key, text, samples, true, true).unwrap();
        h.list().unwrap()[0].id
    }

    #[test]
    fn add_then_list_newest_first() {
        let mut h = History::in_memory().unwrap();
        let a = save(&mut h, "first", 24000);
        let b = save(&mut h, "second", 32000);
        let list = h.list().unwrap();
        assert_eq!(list.iter().map(|e| e.id).collect::<Vec<_>>(), [b, a]);
        assert_eq!(list[1].text, "first");
        assert_eq!(list[1].duration_ms, 1500);
        assert!(list[0].time > 1_700_000_000);
    }

    #[test]
    fn delete_removes_one_entry() {
        let mut h = History::in_memory().unwrap();
        let a = save(&mut h, "a", 0);
        let b = save(&mut h, "b", 0);
        h.delete(a).unwrap();
        assert_eq!(h.list().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [b]);
    }

    #[test]
    fn previous_desktop_entries_remain_readable_across_the_migration() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dictation(id INTEGER PRIMARY KEY, time INTEGER, text TEXT, duration_ms INTEGER);
                            INSERT INTO dictation VALUES(1,1,'original',2300);",
        )
        .unwrap();
        let mut h = History::init(conn).unwrap();
        let next = save(&mut h, "new", 16000);
        let older = h.page(next, 1).unwrap();
        assert_eq!(older[0].text, "original");
        assert!(older[0].desktop);
    }

    #[test]
    fn entries_survive_reopening_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        save(&mut History::open(&path).unwrap(), "kept", 16000);
        assert_eq!(History::open(&path).unwrap().list().unwrap()[0].text, "kept");
    }
}

/// Only the service holds the database. A recovery receipt never contains audio.
/// For saved recordings its result is a reference to the single History row.
pub(crate) struct Receipt {
    pub started: i64,
    pub policy: i32,
    pub samples: u32,
    pub sealed: bool,
    pub digest: Option<Vec<u8>>,
    pub disposition: Disposition,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Disposition {
    Incomplete,
    Cancelled,
    Deleted,
    Committed(String),
}

impl History {
    pub(crate) fn expire(&self, cutoff: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM receipt WHERE started<=?1", [cutoff])?;
        Ok(())
    }

    pub(crate) fn receipt(&self, key: &[u8]) -> rusqlite::Result<Option<Receipt>> {
        self.conn
            .query_row(
                "SELECT started, policy, samples, digest, state, coalesce(d.text, temporary, ''), sealed
             FROM receipt r LEFT JOIN dictation d ON r.entry=d.id WHERE key=?1",
                [key],
                |r| {
                    Ok(Receipt {
                        started: r.get(0)?,
                        policy: r.get(1)?,
                        samples: r.get(2)?,
                        digest: r.get(3)?,
                        sealed: r.get(6)?,
                        disposition: match r.get::<_, String>(4)?.as_str() {
                            "incomplete" => Disposition::Incomplete,
                            "cancelled" => Disposition::Cancelled,
                            "deleted" => Disposition::Deleted,
                            "committed" => Disposition::Committed(r.get(5)?),
                            _ => return Err(rusqlite::Error::InvalidQuery),
                        },
                    })
                },
            )
            .optional()
    }

    pub(crate) fn begin(&self, key: &[u8], started: i64, policy: i32) -> rusqlite::Result<()> {
        self.conn.execute("INSERT INTO receipt(key, started, policy) VALUES (?1, ?2, ?3)", params![key, started, policy])?;
        Ok(())
    }

    pub(crate) fn checkpoint(&self, key: &[u8], samples: u32, digest: &[u8], seal: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE receipt SET samples=?2, digest=?3, sealed=?4
            WHERE key=?1 AND state='incomplete' AND sealed=0 AND samples<=?2",
            params![key, samples, digest, seal],
        )?;
        Ok(())
    }

    pub(crate) fn cancel(&self, key: &[u8], started: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO receipt(key, started, policy, state) VALUES(?1,?2,0,'cancelled')
            ON CONFLICT(key) DO UPDATE SET state='cancelled', digest=NULL, samples=0
            WHERE state='incomplete'",
            params![key, started],
        )?;
        Ok(())
    }

    pub(crate) fn commit(&mut self, key: &[u8], text: &str, samples: u32, save: bool, desktop: bool) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        let mut entry = None;
        if save && !text.is_empty() {
            tx.execute(
                "INSERT INTO dictation(time,text,duration_ms,desktop) VALUES(unixepoch(),?1,?2,?3)",
                params![text, samples / 16, desktop],
            )?;
            entry = Some(tx.last_insert_rowid());
        }
        let temporary = (!save && !text.is_empty()).then_some(text);
        let changed = tx.execute(
            "UPDATE receipt SET state='committed',entry=?2,temporary=?3,digest=NULL
            WHERE key=?1 AND state='incomplete'",
            params![key, entry, temporary],
        )?;
        anyhow::ensure!(changed == 1, "Recording no longer pending");
        tx.commit()?;
        Ok(())
    }
}
