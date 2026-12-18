//! One single-model worker per profile. A lease covers a whole recording,
//! including time between pieces. All waiters observe the same startup result.
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use process_wrap::tokio::{ChildWrapper, CommandWrap, ProcessGroup, PropagateThreadDeath};
use tokio::sync::{Mutex, Notify, watch};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::asr::Asr;
use crate::config::Paths;
use crate::dictation::ports::Transcriber;
use crate::provision::{self, Backend, Options};

const COLD: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Loading,
    Ready,
    Failed,
}

struct Generation {
    state: watch::Sender<State>,
    activity: Arc<Notify>,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

pub struct Model {
    paths: Paths,
    socket: PathBuf,
    generation: Mutex<Option<Generation>>,
    pub inference: Mutex<Arc<dyn Transcriber>>,
}

impl Model {
    pub fn new(paths: Paths, socket: PathBuf) -> Self {
        Self { paths, inference: Mutex::new(Arc::new(Asr::new(&socket))), socket, generation: Mutex::new(None) }
    }

    pub(crate) async fn warm(&self) -> bool {
        self.generation.lock().await.as_ref().is_some_and(|g| *g.state.borrow() == State::Ready && !g.task.is_finished())
    }

    pub async fn acquire(&self) -> watch::Receiver<State> {
        let mut current = self.generation.lock().await;
        if let Some(worker) = current.as_ref() {
            // Subscribe before checking state. The supervisor must observe this
            // lease or close the generation before admitting another client.
            let lease = worker.state.subscribe();
            worker.activity.notify_one();
            if *lease.borrow() != State::Failed && !worker.task.is_finished() {
                return lease;
            }
        }
        if let Some(old) = current.take() {
            let _ = old.task.await;
        }
        let (state, lease) = watch::channel(State::Loading);
        let activity = Arc::new(Notify::new());
        let stop = CancellationToken::new();
        let task = tokio::spawn(supervise(self.paths.clone(), self.socket.clone(), state.clone(), activity.clone(), stop.clone()));
        *current = Some(Generation { state, activity, stop, task });
        lease
    }

    pub async fn unload(&self) {
        if let Some(worker) = self.generation.lock().await.take() {
            worker.stop.cancel();
            let _ = worker.task.await;
        }
    }
}

async fn supervise(paths: Paths, socket: PathBuf, state: watch::Sender<State>, activity: Arc<Notify>, stop: CancellationToken) {
    let deadline = Instant::now() + COLD;
    let load = async {
        let options = Options::load(&paths).ok()?;
        let requested = options.backend;
        let probe = paths.clone();
        let backend = tokio::task::spawn_blocking(move || provision::select_backend(&probe, requested)).await.ok()?.ok()?;
        let mut attempts = vec![backend];
        if requested == Backend::Auto && backend == Backend::Vulkan {
            attempts.push(Backend::Cpu);
        }
        let http = reqwest::Client::builder()
            .unix_socket(socket.as_path())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .ok()?;
        let fallback = attempts.len() > 1;
        for backend in attempts {
            let _ = std::fs::remove_file(&socket);
            let mut command = tokio::process::Command::new(paths.resources.join("inference/serve.sh"));
            command
                .arg(backend.name())
                .arg(options.models(&paths))
                .arg(&paths.cache)
                .arg(&socket)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let Ok(mut child) = CommandWrap::from(command).wrap(ProcessGroup::leader()).wrap(PropagateThreadDeath::default()).spawn()
            else {
                continue;
            };
            let ready = async {
                loop {
                    if http.get("http://localhost/health").send().await.is_ok_and(|r| r.status().is_success()) {
                        break;
                    }
                    sleep(Duration::from_millis(150)).await;
                }
            };
            tokio::select! {
                _ = child.wait() => continue,
                _ = sleep(COLD/2), if fallback && backend==Backend::Vulkan => {
                    terminate(child.as_mut()).await;
                    continue;
                }
                _ = ready => return Some(child),
            }
        }
        None
    };
    let child = tokio::select! {
        _ = stop.cancelled() => None,
        result = timeout_at(deadline, load) => result.ok().flatten(),
    };
    if let Some(mut child) = child {
        state.send_replace(State::Ready);
        let running = tokio::select! {
            _ = stop.cancelled() => true,
            _ = child.wait() => false,
            _ = idle(&state,&activity) => true,
        };
        state.send_replace(State::Failed);
        if running {
            terminate(child.as_mut()).await;
        }
    } else {
        state.send_replace(State::Failed);
    }
    let _ = std::fs::remove_file(socket);
}

async fn idle(state: &watch::Sender<State>, activity: &Notify) {
    loop {
        state.closed().await;
        tokio::select! {
            biased;
            _ = activity.notified() => continue,
            _ = sleep(IDLE) => {}
        }
        // Check for new leases under the same lock used to read their state.
        if state.send_if_modified(|current| {
            if state.receiver_count() != 0 {
                return false;
            }
            *current = State::Failed;
            true
        }) {
            return;
        }
    }
}

async fn terminate(child: &mut dyn ChildWrapper) {
    let _ = child.signal(15);
    if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_second_recording_resets_the_entire_idle_window() {
        let (state, lease) = watch::channel(State::Ready);
        let activity = Arc::new(Notify::new());
        let supervisor = tokio::spawn({
            let state = state.clone();
            let activity = activity.clone();
            async move { idle(&state, &activity).await }
        });
        drop(lease);
        sleep(Duration::from_secs(240)).await;
        let later = state.subscribe();
        activity.notify_one();
        sleep(Duration::from_secs(59)).await;
        drop(later);
        sleep(IDLE - Duration::from_secs(1)).await;
        assert_eq!(*state.borrow(), State::Ready);
        sleep(Duration::from_secs(2)).await;
        assert!(supervisor.is_finished());
        assert_eq!(*state.borrow(), State::Failed);
    }
}
