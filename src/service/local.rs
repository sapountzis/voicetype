//! Local transport and process lifetime. The runtime directory is never a data root.
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener as StdListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rustix::process::geteuid;
use sha2::{Digest, Sha256};
use tokio::net::UnixListener;
use tokio::time::{interval, timeout};
use tokio_stream::{StreamExt, wrappers::UnixListenerStream};
use tonic::transport::{Channel, Endpoint, Server};

use super::recordings::{WINDOW, now};
use super::{Service, api::transcription_server::TranscriptionServer, management::management_server::ManagementServer};
use crate::config::Paths;

pub const SOCKET: &str = "transcription-v1.sock";

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).recursive(true).create(path)?;
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o700,
        "Expected a private runtime directory owned by this user"
    );
    Ok(())
}

pub fn check_socket(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.file_type().is_socket() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o600,
        "Expected a private Unix socket owned by this user"
    );
    Ok(())
}

#[derive(Clone)]
pub struct Runtime {
    pub root: PathBuf,
    pub directory: PathBuf,
    pub public: PathBuf,
    pub management: PathBuf,
    pub worker: PathBuf,
}

impl Runtime {
    pub fn new(paths: &Paths, registered: bool) -> Result<Self> {
        Self::for_data(&data_dir(paths)?, registered)
    }

    pub(super) fn for_data(data: &Path, registered: bool) -> Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute());
        ensure!(!registered || runtime.is_some(), "Local apps requires a user runtime directory");
        let root = runtime.map(|p| p.join("voicetype")).unwrap_or_else(|| PathBuf::from(format!("/tmp/voicetype-{}", geteuid().as_raw())));
        private_dir(&root)?;
        let digest = format!("{:x}", Sha256::digest(data.as_os_str().as_encoded_bytes()));
        let directory = root.join(&digest[..20]);
        private_dir(&directory)?;
        Ok(Self {
            public: if registered { root.join(SOCKET) } else { directory.join(SOCKET) },
            management: directory.join("admin.sock"),
            worker: directory.join("asr.sock"),
            directory,
            root,
        })
    }
}

pub fn data_dir(paths: &Paths) -> Result<PathBuf> {
    let data = paths.history.parent().unwrap();
    fs::create_dir_all(data)?;
    Ok(data.canonicalize()?)
}

pub fn engine_lock(paths: &Paths) -> Result<File> {
    let file = File::create(data_dir(paths)?.join("engine.lock"))?;
    file.try_lock().context("This profile is already running. Finish current dictations and retry.")?;
    Ok(file)
}

pub async fn connect(path: &Path) -> Result<Channel> {
    check_socket(path)?;
    let path = path.to_owned();
    let connector = tower::service_fn(move |_| {
        let path = path.clone();
        async move {
            let stream = tokio::net::UnixStream::connect(path).await?;
            if stream.peer_cred()?.uid() != geteuid().as_raw() {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            Ok(hyper_util::rt::TokioIo::new(stream))
        }
    });
    let endpoint = Endpoint::from_static("http://localhost").connect_timeout(Duration::from_secs(3));
    Ok(timeout(Duration::from_secs(4), endpoint.connect_with_connector(connector)).await??)
}

fn bind(path: &Path) -> Result<UnixListener> {
    if path.try_exists()? {
        check_socket(path)?;
        fs::remove_file(path)?;
    }
    let socket = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(socket)
}

fn incoming(listener: UnixListener) -> impl tokio_stream::Stream<Item = std::io::Result<tokio::net::UnixStream>> {
    UnixListenerStream::new(listener).filter(|stream| match stream {
        Ok(stream) => stream.peer_cred().is_ok_and(|cred| cred.uid() == geteuid().as_raw()),
        Err(_) => true,
    })
}

pub async fn serve(paths: Paths, profile: Vec<u8>, inherited: Option<StdListener>) -> Result<()> {
    let starting = super::profile::installation_lock()?;
    let _lock = engine_lock(&paths)?;
    drop(starting);
    let registered = inherited.is_some();
    let runtime = Runtime::new(&paths, registered)?;
    let public = if let Some(listener) = inherited {
        use rustix::net::{SocketType, sockopt};
        check_socket(&runtime.public)?;
        ensure!(
            listener.local_addr()?.as_pathname() == Some(runtime.public.as_path())
                && sockopt::socket_type(&listener)? == SocketType::STREAM
                && sockopt::socket_acceptconn(&listener)?,
            "Expected the registered listening socket"
        );
        listener.set_nonblocking(true)?;
        UnixListener::from_std(listener)?
    } else {
        bind(&runtime.public)?
    };
    let management = bind(&runtime.management)?;
    // A hard stop can leave the worker's pathname behind. Only the holder
    // of the profile lock may remove it, and never unlink an unrelated file.
    if let Ok(meta) = runtime.worker.symlink_metadata() {
        ensure!(meta.file_type().is_socket() && meta.uid() == geteuid().as_raw(), "Unexpected worker path");
        fs::remove_file(&runtime.worker)?;
    }
    let service = Service::new(paths, profile, runtime.worker)?;
    let speech = Server::builder()
        .max_concurrent_streams(32)
        .add_service(TranscriptionServer::new(service.clone()).max_decoding_message_size(8192))
        .serve_with_incoming(incoming(public));
    let admin = Server::builder()
        .max_concurrent_streams(16)
        .add_service(ManagementServer::new(service.clone()))
        .serve_with_incoming_shutdown(incoming(management), service.0.shutdown.clone().cancelled_owned());
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::pin!(admin);
    let result = tokio::select! {
        r = speech => r,
        r = &mut admin => r,
        _ = term.recv() => Ok(()),
        _ = service.maintenance(registered) => {
            // Give Drain its acknowledgement even with long-running Watch streams.
            let _ = timeout(Duration::from_millis(500), &mut admin).await;
            Ok(())
        },
    };
    service.0.model.unload().await;
    let _ = fs::remove_file(runtime.management);
    if !registered {
        let _ = fs::remove_file(runtime.public);
    }
    result.map_err(Into::into)
}

impl Service {
    async fn maintenance(&self, registered: bool) {
        let mut tick = interval(Duration::from_secs(2));
        let mut cleanup = interval(Duration::from_secs(60));
        let mut last_use = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = self.0.shutdown.cancelled() => return,
                _ = cleanup.tick() => {
                    if self.0.ledger.lock().unwrap().history.expire(now()-WINDOW).is_err() {
                        tracing::warn!(event="receipt.expiry_failed");
                    }
                }
                _ = tick.tick() => {
                    let ready = crate::provision::configured(&self.0.paths);
                    if *self.0.available.borrow()!=ready {
                        self.0.available.send_replace(ready);
                        self.changed();
                    }
                    if !registered {
                        let mut ledger = self.0.ledger.lock().unwrap();
                        if self.0.revision.receiver_count()>0 || ledger.busy() {
                            last_use = tokio::time::Instant::now();
                        } else if last_use.elapsed()>=Duration::from_secs(300) {
                            ledger.draining = true;
                            return;
                        }
                    }
                }
            }
        }
    }
}
