use std::path::Path;

use rusqlite::{Connection, params};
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
            "BEGIN;
             CREATE TABLE IF NOT EXISTS dictation (
                 id INTEGER PRIMARY KEY,
                 time INTEGER NOT NULL,
                 text TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL
             );
             DROP TABLE IF EXISTS receipt;",
        )?;
        if !conn.prepare("SELECT * FROM dictation LIMIT 0")?.column_names().any(|name| name == "desktop") {
            conn.execute("ALTER TABLE dictation ADD COLUMN desktop INTEGER NOT NULL DEFAULT 1", [])?;
        }
        conn.execute_batch("COMMIT")?;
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

    pub fn insert(&self, time: i64, text: &str, samples: u32, desktop: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO dictation(time,text,duration_ms,desktop) VALUES(?1,?2,?3,?4)",
            params![time, text, samples / 16, desktop],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM dictation WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn save(h: &mut History, text: &str, samples: u32) -> i64 {
        h.insert(1800000000, text, samples, true).unwrap();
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
                            INSERT INTO dictation VALUES(1,1,'original',2300);
                            CREATE TABLE receipt(key BLOB);",
        )
        .unwrap();
        let mut h = History::init(conn).unwrap();
        assert!(h.conn.prepare("SELECT * FROM receipt").is_err());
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
