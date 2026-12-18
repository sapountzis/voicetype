//! SQLite lives entirely on one thread. Speech never waits for this thread.
use super::api::HistoryStatus;
use crate::history::{Entry, History};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tonic::Status;

const INSERTS: usize = 128;
const REQUESTS: usize = 8;
const DEADLINE: Duration = Duration::from_secs(3);

enum Command {
    Save { time: i64, queued: Instant, text: String, samples: u32, desktop: bool },
    List(i64, oneshot::Sender<Vec<Entry>>),
    Delete(i64, oneshot::Sender<()>),
    Flush(oneshot::Sender<()>),
    Stop(oneshot::Sender<()>),
}

#[derive(Default)]
pub(super) struct Counts {
    pub pending: AtomicU64,
    pub dropped: AtomicU64,
    pub failed: AtomicU64,
}

pub(super) struct Store {
    tx: mpsc::Sender<(Command, Option<OwnedSemaphorePermit>)>,
    inserts: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    pub counts: Arc<Counts>,
    revision: watch::Sender<u64>,
}

impl Store {
    pub fn start(path: PathBuf, revision: watch::Sender<u64>, lock: std::fs::File) -> Self {
        let (tx, mut rx) = mpsc::channel::<(Command, Option<OwnedSemaphorePermit>)>(INSERTS + REQUESTS + 1);
        let counts = Arc::new(Counts::default());
        let stats = counts.clone();
        let changes = revision.clone();
        std::thread::spawn(move || {
            // Retain the profile lock until SQLite closes, including on a timed-out shutdown.
            let _lock = lock;
            let mut db = History::open(&path).ok();
            while let Some((cmd, _permit)) = rx.blocking_recv() {
                if db.is_none() && !matches!(cmd, Command::Flush(_) | Command::Stop(_)) {
                    db = History::open(&path).ok();
                }
                let changed = match cmd {
                    Command::Save { time, queued, text, samples, desktop } => {
                        let saved = db.as_ref().is_some_and(|h| h.insert(time, &text, samples, desktop).is_ok());
                        stats.pending.fetch_sub(1, Ordering::Relaxed);
                        if !saved {
                            stats.failed.fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(event = "history.save_failed");
                        }
                        tracing::info!(event = "history.completed", saved, lag_ms = queued.elapsed().as_millis() as u64);
                        true
                    }
                    Command::List(before, reply) => {
                        if !reply.is_closed()
                            && let Some(entries) = db.as_ref().and_then(|h| h.page(before, 24).ok())
                        {
                            let _ = reply.send(entries);
                        }
                        false
                    }
                    Command::Delete(id, reply) => {
                        if !reply.is_closed() && db.as_ref().is_some_and(|h| h.delete(id).is_ok()) {
                            let _ = reply.send(());
                            true
                        } else {
                            false
                        }
                    }
                    Command::Stop(reply) => {
                        rx.close();
                        drop(db);
                        let _ = reply.send(());
                        break;
                    }
                    Command::Flush(reply) => {
                        let _ = reply.send(());
                        false
                    }
                };
                if changed {
                    changes.send_modify(|n| *n = n.wrapping_add(1));
                }
            }
        });
        Self { tx, counts, revision, inserts: Arc::new(Semaphore::new(INSERTS)), requests: Arc::new(Semaphore::new(REQUESTS)) }
    }

    pub fn save(&self, text: &str, samples: u32, desktop: bool) -> HistoryStatus {
        if let Ok(permit) = self.inserts.clone().try_acquire_owned() {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
            let cmd = Command::Save { time, queued: Instant::now(), text: text.to_owned(), samples, desktop };
            self.counts.pending.fetch_add(1, Ordering::Relaxed);
            if self.tx.try_send((cmd, Some(permit))).is_ok() {
                return HistoryStatus::Queued;
            }
            self.counts.pending.fetch_sub(1, Ordering::Relaxed);
        }
        self.counts.dropped.fetch_add(1, Ordering::Relaxed);
        self.revision.send_modify(|n| *n = n.wrapping_add(1));
        HistoryStatus::Unavailable
    }

    async fn request<T>(&self, make: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, Status> {
        let (reply, rx) = oneshot::channel();
        let busy = || Status::unavailable("History busy");
        let cmd = make(reply);
        // Reserve one command for shutdown even when all management slots are occupied.
        let permit = match cmd {
            Command::Flush(_) | Command::Stop(_) => None,
            _ => Some(self.requests.clone().try_acquire_owned().map_err(|_| busy())?),
        };
        self.tx.try_send((cmd, permit)).map_err(|_| busy())?;
        tokio::time::timeout(DEADLINE, rx).await.map_err(|_| busy())?.map_err(super::storage)
    }
    pub async fn list(&self, before: i64) -> Result<Vec<Entry>, Status> {
        self.request(|r| Command::List(before, r)).await
    }
    pub async fn delete(&self, id: i64) -> Result<(), Status> {
        self.request(|r| Command::Delete(id, r)).await
    }
    pub async fn stop(&self) -> Result<(), Status> {
        self.request(Command::Stop).await
    }
    pub async fn flush(&self) -> Result<(), Status> {
        self.request(Command::Flush).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn saturated_queue_never_blocks_submission_and_drains_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let store = Store::start(path, watch::channel(0).0, std::fs::File::open(dir.path()).unwrap());
        for n in 0..INSERTS {
            assert_eq!(store.save(&n.to_string(), 16000, true), HistoryStatus::Queued);
        }
        assert_eq!(store.save("overflow", 16000, false), HistoryStatus::Unavailable);
        assert_eq!(store.counts.dropped.load(Ordering::Relaxed), 1);
        let mut changes = store.revision.subscribe();
        db.execute_batch("COMMIT").unwrap();
        // Drain time depends on the filesystem. Check the management deadline separately.
        tokio::time::timeout(Duration::from_secs(30), async {
            while store.counts.pending.load(Ordering::Relaxed) != 0 {
                changes.changed().await.unwrap();
            }
        }).await.unwrap();
        let all = store.requests.clone().try_acquire_many_owned(REQUESTS as u32).unwrap();
        assert!(store.list(0).await.is_err());
        store.flush().await.unwrap();
        drop(all);
        let entries = store.list(0).await.unwrap();
        assert_eq!(entries[0].text, (INSERTS - 1).to_string());
        assert_eq!(store.counts.pending.load(Ordering::Relaxed), 0);
        assert_eq!(store.counts.failed.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn unavailable_history_does_not_stop_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::start(dir.path().join("missing/history.db"), watch::channel(0).0, std::fs::File::open(dir.path()).unwrap());
        assert_eq!(store.save("discarded", 16000, true), HistoryStatus::Queued);
        store.flush().await.unwrap();
        assert_eq!(store.counts.failed.load(Ordering::Relaxed), 1);
        std::fs::create_dir(dir.path().join("missing")).unwrap();
        assert!(store.list(0).await.unwrap().is_empty());
        store.stop().await.unwrap();
        assert_eq!(store.save("closed", 16000, true), HistoryStatus::Unavailable);
    }
}
