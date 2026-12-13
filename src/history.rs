use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub id: i64,
    /// Unix seconds
    pub time: i64,
    pub text: String,
    pub duration_ms: i64,
}

pub struct History {
    conn: Connection,
    on_change: Option<Box<dyn Fn() + Send>>,
}

impl History {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS dictation (
                 id INTEGER PRIMARY KEY,
                 time INTEGER NOT NULL,
                 text TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL
             )",
        )?;
        Ok(History { conn, on_change: None })
    }

    fn changed(&self) {
        if let Some(f) = &self.on_change {
            f();
        }
    }

    /// Called after each write.
    pub fn on_change(&mut self, f: impl Fn() + Send + 'static) {
        self.on_change = Some(Box::new(f));
    }

    pub fn add(&mut self, text: &str, duration: Duration) -> anyhow::Result<i64> {
        let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        self.conn.execute(
            "INSERT INTO dictation (time, text, duration_ms) VALUES (?1, ?2, ?3)",
            params![time, text, duration.as_millis() as i64],
        )?;
        let id = self.conn.last_insert_rowid();
        self.changed();
        Ok(id)
    }

    pub fn list(&self) -> anyhow::Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare("SELECT id, time, text, duration_ms FROM dictation ORDER BY id DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(Entry { id: r.get(0)?, time: r.get(1)?, text: r.get(2)?, duration_ms: r.get(3)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete(&mut self, id: i64) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM dictation WHERE id = ?1", [id])?;
        self.changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn add_then_list_newest_first() {
        let mut h = History::in_memory().unwrap();
        let a = h.add("first", Duration::from_millis(1500)).unwrap();
        let b = h.add("second", Duration::from_secs(2)).unwrap();
        let list = h.list().unwrap();
        assert_eq!(list.iter().map(|e| e.id).collect::<Vec<_>>(), [b, a]);
        assert_eq!(list[1].text, "first");
        assert_eq!(list[1].duration_ms, 1500);
        assert!(list[0].time > 1_700_000_000);
    }

    #[test]
    fn delete_removes_one_entry() {
        let mut h = History::in_memory().unwrap();
        let a = h.add("a", Duration::ZERO).unwrap();
        let b = h.add("b", Duration::ZERO).unwrap();
        h.delete(a).unwrap();
        assert_eq!(h.list().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [b]);
    }

    #[test]
    fn each_write_calls_the_change_callback() {
        let mut h = History::in_memory().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        h.on_change(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let id = h.add("a", Duration::ZERO).unwrap();
        h.delete(id).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn entries_survive_reopening_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        History::open(&path).unwrap().add("kept", Duration::ZERO).unwrap();
        assert_eq!(History::open(&path).unwrap().list().unwrap()[0].text, "kept");
    }
}
