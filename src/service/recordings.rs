//! Serialize admission, cancellation, deletion and commit. No lock is held
//! while waiting for audio, inference, or delivery to a consumer.
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tonic::Status;

use super::api::{Open, Outcome, Recording, State};
use super::{Service, storage};
use crate::history::{Disposition, History, Receipt};

pub const WINDOW: i64 = 86_400_000;
// Capture length is independent of the client's UI policy. A recording
// cannot outlive its recovery identity, even when replayed at full speed.
pub const MAX_SAMPLES: u32 = (WINDOW / 1000) as u32 * 16_000;
pub const MAX_CHUNK: usize = 6400;

pub(super) struct Ledger {
    pub history: History,
    active: HashMap<Vec<u8>, Active>,
    pub draining: bool,
}

struct Active {
    stop: CancellationToken,
    finishing: bool,
}

impl Ledger {
    pub fn new(history: History) -> Self {
        Self { history, active: HashMap::new(), draining: false }
    }
    pub fn busy(&self) -> bool {
        !self.active.is_empty()
    }

    fn lookup(&self, id: &Recording) -> Result<Option<Receipt>, Status> {
        let receipt = self.history.receipt(&id.key).map_err(storage)?;
        if receipt.as_ref().is_some_and(|r| r.started != id.started_ms) {
            return Err(conflict());
        }
        Ok(receipt)
    }
}

fn conflict() -> Status {
    Status::already_exists("Recording identity in use")
}
fn invalid() -> Status {
    Status::invalid_argument("Invalid recording or audio sequence")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

pub fn result(state: State) -> Outcome {
    Outcome { state: state.into(), text: String::new() }
}

fn complete(text: String) -> Outcome {
    if text.is_empty() { result(State::NoSpeech) } else { Outcome { state: State::Committed.into(), text } }
}

impl Service {
    fn validate(&self, id: &Recording) -> Result<bool, Status> {
        if id.profile != self.0.profile {
            return Err(Status::failed_precondition("Profile changed"));
        }
        let time = now();
        if id.key.len() != 32 || id.started_ms <= 0 || id.started_ms > time + 60_000 {
            return Err(invalid());
        }
        Ok(id.started_ms > time - WINDOW)
    }

    pub(super) fn resolve_recording(&self, id: Recording, cancel: bool) -> Result<Outcome, Status> {
        if !self.validate(&id)? {
            return Ok(result(State::Expired));
        }
        let ledger = self.0.ledger.lock().unwrap();
        let receipt = ledger.lookup(&id)?;
        match receipt.map(|r| r.disposition) {
            Some(Disposition::Committed(text)) => return Ok(complete(text)),
            Some(Disposition::Deleted) => return Ok(result(State::Deleted)),
            Some(Disposition::Cancelled) => return Ok(result(State::Cancelled)),
            None if !cancel => return Ok(result(State::Unknown)),
            _ => {}
        }
        let active = ledger.active.get(&id.key);
        if cancel {
            ledger.history.cancel(&id.key, id.started_ms).map_err(storage)?;
            if let Some(job) = active {
                job.stop.cancel();
            }
            return Ok(result(State::Cancelled));
        }
        Ok(result(match active {
            Some(job) if job.finishing => State::Finalizing,
            Some(_) => State::Active,
            None => State::Incomplete,
        }))
    }

    pub(super) fn admit(&self, open: Open) -> Result<Attempt, Status> {
        let id = open.recording.ok_or_else(invalid)?;
        if !self.validate(&id)? {
            return Err(Status::out_of_range("Recording expired"));
        }
        let mut ledger = self.0.ledger.lock().unwrap();
        if ledger.draining || !*self.0.available.borrow() {
            return Err(Status::unavailable("Speech unavailable"));
        }
        if ledger.active.contains_key(&id.key) {
            return Err(conflict());
        }
        if ledger.active.len() >= 4 {
            return Err(Status::resource_exhausted("All recording slots busy"));
        }
        let policy = i32::from(open.save_history) | (i32::from(open.desktop) << 1);
        let mut sealed = None;
        let prefix = if let Some(r) = ledger.lookup(&id)? {
            if r.policy != policy || r.disposition != Disposition::Incomplete {
                return Err(conflict());
            }
            if r.sealed {
                sealed = Some(r.samples);
            }
            r.digest.map(|d| (r.samples, d))
        } else {
            ledger.history.begin(&id.key, id.started_ms, policy).map_err(storage)?;
            None
        };
        let stop = CancellationToken::new();
        ledger.active.insert(id.key.clone(), Active { stop: stop.clone(), finishing: false });
        Ok(Attempt {
            service: self.clone(),
            id,
            save: open.save_history,
            desktop: open.desktop,
            samples: 0,
            digest: Sha256::new(),
            prefix,
            sealed,
            stop,
        })
    }
}

pub(super) struct Attempt {
    service: Service,
    pub id: Recording,
    save: bool,
    desktop: bool,
    pub samples: u32,
    digest: Sha256,
    prefix: Option<(u32, Vec<u8>)>,
    sealed: Option<u32>,
    pub stop: CancellationToken,
}

impl Attempt {
    pub fn append(&mut self, offset: u32, pcm: &[u8]) -> Result<(), Status> {
        if offset != self.samples || pcm.is_empty() || pcm.len() > MAX_CHUNK || !pcm.len().is_multiple_of(2) {
            return Err(invalid());
        }
        let end = offset + pcm.len() as u32 / 2;
        if self.sealed.is_some_and(|length| end > length) {
            return Err(conflict());
        }
        if end > MAX_SAMPLES {
            return Err(invalid());
        }
        let mut tail = pcm;
        if let Some((count, expected)) = &self.prefix
            && end >= *count
        {
            let (before, after) = pcm.split_at((count - offset) as usize * 2);
            let mut prefix = self.digest.clone();
            prefix.update(before);
            if prefix.clone().finalize().as_slice() != expected {
                return Err(conflict());
            }
            self.prefix = None;
            self.digest = prefix;
            tail = after;
        }
        self.digest.update(tail);
        self.samples = end;
        Ok(())
    }

    pub fn finish(&self, samples: u32) -> Result<(), Status> {
        if samples == 0 || samples != self.samples || self.prefix.is_some() {
            return Err(invalid());
        }
        let mut ledger = self.service.0.ledger.lock().unwrap();
        self.checkpoint(&ledger, true)?;
        ledger.active.get_mut(&self.id.key).unwrap().finishing = true;
        Ok(())
    }

    fn checkpoint(&self, ledger: &Ledger, seal: bool) -> Result<(), Status> {
        if self.samples == 0 {
            return Ok(());
        }
        ledger.history.checkpoint(&self.id.key, self.samples, &self.digest.clone().finalize(), seal).map_err(storage)
    }

    pub fn commit(self, text: String) -> Result<Outcome, Status> {
        let mut ledger = self.service.0.ledger.lock().unwrap();
        if self.stop.is_cancelled() {
            return Ok(result(State::Cancelled));
        }
        if !self.service.validate(&self.id)? {
            return Ok(result(State::Expired));
        }
        ledger.history.commit(&self.id.key, &text, self.samples, self.save, self.desktop).map_err(storage)?;
        if self.save && !text.is_empty() {
            self.service.changed();
        }
        Ok(complete(text))
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let mut ledger = self.service.0.ledger.lock().unwrap();
        if let Some(job) = ledger.active.remove(&self.id.key)
            && !job.finishing
            && self.checkpoint(&ledger, false).is_err()
        {
            tracing::error!(event = "recording.checkpoint_failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Paths;
    use tempfile::TempDir;

    fn start(dir: &TempDir) -> Service {
        let paths = Paths::resolve(Some(dir.path().into())).unwrap();
        let service = Service::new(paths, vec![1; 16], dir.path().join("worker.sock")).unwrap();
        service.0.available.send_replace(true);
        service
    }

    fn input() -> Open {
        Open {
            recording: Some(Recording { key: vec![2; 32], profile: vec![1; 16], started_ms: now() }),
            save_history: true,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_sealed_attempt_cannot_be_extended_or_rewritten_after_restart() {
        let dir = TempDir::new().unwrap();
        let open = input();
        let id = open.recording.clone().unwrap();
        {
            let service = start(&dir);
            let mut first = service.admit(open.clone()).unwrap();
            assert!(service.admit(open.clone()).is_err());
            first.append(0, &[1, 2, 3, 4]).unwrap();
            first.finish(2).unwrap();
            assert_eq!(service.resolve_recording(id.clone(), false).unwrap().state(), State::Finalizing);
        }
        let service = start(&dir);
        assert!(service.admit(open.clone()).unwrap().append(0, &[1, 2, 3, 4, 5, 6]).is_err());
        assert!(service.admit(open.clone()).unwrap().append(0, &[1, 2, 5, 6]).is_err());
        let mut replay = service.admit(open.clone()).unwrap();
        replay.append(0, &[1, 2]).unwrap();
        assert!(replay.finish(1).is_err());
        replay.append(1, &[3, 4]).unwrap();
        replay.finish(2).unwrap();
        replay.commit("One".into()).unwrap();
        drop(service);
        let service = start(&dir);
        assert_eq!(service.resolve_recording(id.clone(), true).unwrap().text, "One");
        assert!(service.admit(open.clone()).is_err());
        let mut ledger = service.0.ledger.lock().unwrap();
        let list = ledger.history.page(0, 24).unwrap();
        assert_eq!(list.len(), 1);
        assert!(!list[0].desktop);
        ledger.history.delete(list[0].id).unwrap();
        drop(ledger);
        assert_eq!(service.resolve_recording(id, false).unwrap().state(), State::Deleted);
        assert!(service.admit(open).is_err());
    }

    #[tokio::test]
    async fn disconnect_allows_continuation_but_cancel_wins_before_commit() {
        let dir = TempDir::new().unwrap();
        let service = start(&dir);
        let open = input();
        let id = open.recording.clone().unwrap();
        service.admit(open.clone()).unwrap().append(0, &[1, 2]).unwrap();
        let mut retry = service.admit(open.clone()).unwrap();
        retry.append(0, &[1, 2, 3, 4]).unwrap();
        retry.finish(2).unwrap();
        assert_eq!(service.resolve_recording(id, true).unwrap().state(), State::Cancelled);
        assert_eq!(retry.commit("late".into()).unwrap().state(), State::Cancelled);
        assert!(service.admit(open).is_err());
        assert!(service.0.ledger.lock().unwrap().history.page(0, 24).unwrap().is_empty());
    }

    #[tokio::test]
    async fn expired_keys_and_other_profiles_cannot_recover_results() {
        let dir = TempDir::new().unwrap();
        let service = start(&dir);
        let mut open = input();
        open.recording.as_mut().unwrap().started_ms -= WINDOW;
        assert_eq!(service.resolve_recording(open.recording.clone().unwrap(), false).unwrap().state(), State::Expired);
        assert!(service.admit(open).is_err());
        let mut other = input();
        other.recording.as_mut().unwrap().profile[0] = 0;
        assert!(service.admit(other).is_err());
    }
}
