//! One admission permit and one detector session per live stream.
use super::api::Audio;
use crate::{
    config::Paths,
    dictation::segmenter::load_session,
    provision::{ONNX, SILERO},
};
use ort::session::Session;
use std::sync::{Arc, Mutex};
use tonic::Status;

const SLOTS: usize = 4;
pub const MAX_SAMPLES: u32 = 24 * 60 * 60 * 16_000;
pub const MAX_CHUNK: usize = 6400;

pub(super) struct Gate {
    free: Vec<Session>,
    pub draining: bool,
    idle: Arc<tokio::sync::Notify>,
}

impl Gate {
    pub fn new(paths: &Paths) -> anyhow::Result<Self> {
        let free =
            (0..SLOTS).map(|_| load_session(&paths.resources.join(ONNX), &paths.resources.join(SILERO))).collect::<anyhow::Result<_>>()?;
        Ok(Self { free, draining: false, idle: Default::default() })
    }
    pub fn busy(&self) -> bool {
        self.free.len() != SLOTS
    }

    pub fn close(&mut self) -> Option<Arc<tokio::sync::Notify>> {
        self.draining = true;
        self.busy().then(|| self.idle.clone())
    }

    pub fn acquire(gate: &Arc<Mutex<Self>>) -> Result<Permit, Status> {
        let mut state = gate.lock().unwrap();
        if state.draining {
            return Err(Status::unavailable("Speech unavailable"));
        }
        let session = state.free.pop().ok_or_else(|| Status::resource_exhausted("All recording slots busy"))?;
        Ok(Permit { gate: gate.clone(), session: Some(session) })
    }
}

pub(super) struct Permit {
    gate: Arc<Mutex<Gate>>,
    session: Option<Session>,
}
impl Permit {
    pub fn session(&mut self) -> &mut Session {
        self.session.as_mut().unwrap()
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut gate = self.gate.lock().unwrap();
        gate.free.push(self.session.take().unwrap());
        if gate.draining && !gate.busy() {
            gate.idle.notify_one();
        }
    }
}

pub fn append(samples: &mut u32, audio: &Audio) -> Result<(), Status> {
    let n = audio.pcm.len();
    if audio.offset != *samples || n == 0 || n > MAX_CHUNK || !n.is_multiple_of(2) || *samples + n as u32 / 2 > MAX_SAMPLES {
        return Err(Status::invalid_argument("Invalid audio sequence"));
    }
    *samples += n as u32 / 2;
    Ok(())
}
