use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use process_wrap::tokio::{ChildWrapper, CommandWrap, ProcessGroup, PropagateThreadDeath};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::dictation::ports::{Command, ServerRequest};

pub struct Server {
    pub script: PathBuf,
    pub models: PathBuf,
    pub cache: PathBuf,
    pub backend: crate::provision::Backend,
    pub fallback: bool,
    /// host:port
    pub address: String,
    pub log: PathBuf,
    /// Longest wait for "asr" to load before the server is stopped and reported as exited
    pub load_timeout: Duration,
    /// Interval between /v1/models checks while loading
    pub poll: Duration,
}

/// Runs until `shutdown` is cancelled or `requests` closes. Sends `ServerReady` once "asr" loads, and
/// `ServerExited` when the server ends by itself or never loads, but not when it is stopped on request.
pub async fn supervise(
    mut server: Server,
    mut requests: mpsc::UnboundedReceiver<ServerRequest>,
    commands: mpsc::UnboundedSender<Command>,
    shutdown: CancellationToken,
) {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().expect("http client");
    let models = format!("http://{}/v1/models", server.address);
    let report = |c: Command| {
        let _ = commands.send(c);
    };
    loop {
        let mut ready = false;
        let stopped = match server.spawn() {
            Ok(mut child) => {
                info!(pid = child.id(), "server started");
                let started = Instant::now();
                let reason = loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => break Stop::Quit,
                        request = requests.recv() => break match request {
                            Some(ServerRequest::Restart) => Stop::Restart,
                            None => Stop::Quit,
                        },
                        status = child.wait() => {
                            warn!(?status, "server exited by itself");
                            break Stop::Exited;
                        }
                        _ = tokio::time::sleep(server.poll), if !ready => {
                            if loaded(&http, &models).await {
                                ready = true;
                                info!(load_ms = started.elapsed().as_millis() as u64, "server ready");
                                report(Command::ServerReady);
                            } else if started.elapsed() > server.load_timeout {
                                warn!(timeout_s = server.load_timeout.as_secs(), "asr did not load in time, stopping the server");
                                break Stop::Timeout;
                            }
                        }
                    }
                };
                if !matches!(reason, Stop::Exited) {
                    stop(child.as_mut()).await;
                }
                reason
            }
            Err(e) => {
                error!(error = %e, script = %server.script.display(), "server did not start");
                Stop::Exited
            }
        };
        match stopped {
            Stop::Restart => continue,
            Stop::Quit => return,
            Stop::Exited | Stop::Timeout if server.fallback && !ready => {
                warn!("Vulkan startup failed, retrying on CPU");
                server.backend = crate::provision::Backend::Cpu;
                server.fallback = false;
            }
            Stop::Exited | Stop::Timeout => {
                report(Command::ServerExited);
                // wait for the tray's restart
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    request = requests.recv() => if request.is_none() { return },
                }
            }
        }
    }
}

enum Stop {
    Restart,
    Quit,
    Exited,
    Timeout,
}

impl Server {
    fn spawn(&self) -> anyhow::Result<Box<dyn ChildWrapper>> {
        if let Some(dir) = self.log.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&self.log)?;
        let mut command = tokio::process::Command::new(&self.script);
        command.env("PORT", self.address.parse::<std::net::SocketAddr>()?.port().to_string());
        command.arg(self.backend.name()).arg(&self.models).arg(&self.cache);
        command.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        Ok(CommandWrap::from(command).wrap(ProcessGroup::leader()).wrap(PropagateThreadDeath::default()).spawn()?)
    }
}

/// SIGTERM to the whole group, SIGKILL after 5 s.
async fn stop(child: &mut dyn ChildWrapper) {
    if let Err(e) = child.signal(SIGTERM) {
        warn!(error = %e, "SIGTERM failed");
    }
    if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        warn!("server ignored SIGTERM for 5 s, killing it");
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    info!("server stopped");
}

const SIGTERM: i32 = 15;

async fn loaded(http: &reqwest::Client, url: &str) -> bool {
    match http.get(url).send().await {
        Ok(r) => r.json::<Value>().await.is_ok_and(|v| asr_loaded(&v)),
        Err(_) => false,
    }
}

fn asr_loaded(models: &Value) -> bool {
    models["data"]
        .as_array()
        .is_some_and(|d| d.iter().any(|m| m["id"] == "asr" && m["status"]["value"] == "loaded"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asr_loaded_reads_the_router_status() {
        let models = |status: &str| json!({"data": [{"id": "other", "status": {"value": "loaded"}}, {"id": "asr", "status": {"value": status}}]});
        assert!(asr_loaded(&models("loaded")));
        assert!(!asr_loaded(&models("loading")));
        assert!(!asr_loaded(&json!({"data": [{"id": "other", "status": {"value": "loaded"}}]})));
        assert!(!asr_loaded(&json!({})));
    }
}
