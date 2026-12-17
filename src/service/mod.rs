pub mod api {
    tonic::include_proto!("voicetype.v1");
}
pub mod management {
    tonic::include_proto!("voicetype.management");
}
mod recordings;
pub use recordings::now;
mod admin;
pub mod local;
pub mod profile;
mod speech;

use crate::{config::Paths, history::History, server::Model};
use recordings::Ledger;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Service(Arc<Inner>);

struct Inner {
    paths: Paths,
    model: Model,
    profile: Vec<u8>,
    ledger: Mutex<Ledger>,
    revision: watch::Sender<u64>,
    available: watch::Sender<bool>,
    shutdown: CancellationToken,
}

impl Service {
    pub fn new(paths: Paths, profile: Vec<u8>, socket: std::path::PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(paths.history.parent().unwrap())?;
        std::fs::create_dir_all(paths.vocabulary.parent().unwrap())?;
        let history = History::open(&paths.history)?;
        let ready = crate::provision::configured(&paths);
        Ok(Self(Arc::new(Inner {
            model: Model::new(paths.clone(), socket),
            paths,
            profile,
            ledger: Mutex::new(Ledger::new(history)),
            revision: watch::channel(0).0,
            available: watch::channel(ready).0,
            shutdown: CancellationToken::new(),
        })))
    }

    fn changed(&self) {
        self.0.revision.send_modify(|rev| *rev = rev.wrapping_add(1));
    }
}

fn storage(_: impl std::fmt::Display) -> tonic::Status {
    tonic::Status::data_loss("Could not access speech data")
}
