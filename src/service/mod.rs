pub mod api {
    tonic::include_proto!("voicetype.v2");
}
pub mod management {
    tonic::include_proto!("voicetype.management");
}
mod admin;
pub mod local;
pub mod profile;
mod recordings;
mod speech;
mod store;

use crate::{config::Paths, server::Model};
use recordings::Gate;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Service(Arc<Inner>);

struct Inner {
    paths: Paths,
    model: Model,
    profile: Vec<u8>,
    gate: Arc<Mutex<Gate>>,
    store: store::Store,
    vocabulary: watch::Sender<Vec<String>>,
    vocabulary_io: tokio::sync::Mutex<()>,
    revision: watch::Sender<u64>,
    available: watch::Sender<bool>,
    shutdown: CancellationToken,
}

impl Service {
    fn new(paths: Paths, profile: Vec<u8>, socket: std::path::PathBuf, lock: std::fs::File) -> anyhow::Result<Self> {
        let revision = watch::channel(0).0;
        let store = store::Store::start(paths.history.clone(), revision.clone(), lock);
        let vocabulary = watch::channel(crate::vocabulary::load(&paths.vocabulary)).0;
        let gate = Arc::new(Mutex::new(Gate::new(&paths)?));
        let ready = crate::provision::configured(&paths);
        Ok(Self(Arc::new(Inner {
            model: Model::new(paths.clone(), socket),
            paths,
            profile,
            gate,
            store,
            revision,
            vocabulary,
            vocabulary_io: tokio::sync::Mutex::new(()),
            available: watch::channel(ready).0,
            shutdown: CancellationToken::new(),
        })))
    }

    async fn read_words(&self) -> Result<String, tonic::Status> {
        let path = self.0.paths.vocabulary.clone();
        tokio::task::spawn_blocking(move || match std::fs::read_to_string(path) {
            Ok(content) => Ok(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(storage(e)),
        })
        .await
        .map_err(storage)?
    }

    fn changed(&self) {
        self.0.revision.send_modify(|rev| *rev = rev.wrapping_add(1));
    }
}

fn storage(_: impl std::fmt::Display) -> tonic::Status {
    tonic::Status::data_loss("Could not access speech data")
}
