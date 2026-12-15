use std::os::unix::process::ExitStatusExt;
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
    for attempt in 1u64.. {
        let backend = server.backend.name();
        let mut ready = false;
        let stopped = match server.spawn() {
            Ok(mut child) => {
                info!(event = "server.started", attempt, backend, pid = child.id());
                let started = Instant::now();
                let reason = loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => break Stop::Quit,
                        request = requests.recv() => break match request {
                            Some(ServerRequest::Restart) => Stop::Restart,
                            None => Stop::Quit,
                        },
                        status = child.wait() => {
                            match status {
                                Ok(s) => warn!(event = "server.exited", attempt, backend, ready, code = s.code(), signal = s.signal()),
                                Err(e) => error!(event = "server.wait_failed", attempt, reason = ?e.kind()),
                            }
                            break Stop::Exited;
                        }
                        _ = tokio::time::sleep(server.poll), if !ready => {
                            if loaded(&http, &models).await {
                                ready = true;
                                info!(event = "server.ready", attempt, backend, load_ms = started.elapsed().as_millis() as u64);
                                report(Command::ServerReady);
                            } else if started.elapsed() > server.load_timeout {
                                warn!(event = "server.load_timeout", attempt, backend, timeout_s = server.load_timeout.as_secs());
                                break Stop::Timeout;
                            }
                        }
                    }
                };
                if !matches!(reason, Stop::Exited) {
                    stop(child.as_mut(), attempt).await;
                    info!(event = "server.stopped", attempt, backend, ?reason);
                }
                reason
            }
            Err(e) => {
                error!(event = "server.spawn_failed", attempt, backend, reason = %crate::diagnostics::reason(&e));
                Stop::Exited
            }
        };
        match stopped {
            Stop::Restart => continue,
            Stop::Quit => return,
            Stop::Exited | Stop::Timeout if server.fallback && !ready => {
                warn!(event = "server.fallback", attempt, from = backend, to = "cpu");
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

#[derive(Debug)]
enum Stop {
    Restart,
    Quit,
    Exited,
    Timeout,
}

impl Server {
    fn spawn(&self) -> anyhow::Result<Box<dyn ChildWrapper>> {
        let mut command = tokio::process::Command::new(&self.script);
        command.env("PORT", self.address.parse::<std::net::SocketAddr>()?.port().to_string());
        command.arg(self.backend.name()).arg(&self.models).arg(&self.cache);
        // Engine output can contain local paths and request data. Only persist supervisor events.
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(CommandWrap::from(command).wrap(ProcessGroup::leader()).wrap(PropagateThreadDeath::default()).spawn()?)
    }
}

/// SIGTERM to the whole group, SIGKILL after 5 s.
async fn stop(child: &mut dyn ChildWrapper, attempt: u64) {
    if child.signal(SIGTERM).is_err() {
        warn!(event = "server.signal_failed", attempt);
    }
    if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        warn!(event = "server.force_kill", attempt, timeout_s = 5);
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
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
