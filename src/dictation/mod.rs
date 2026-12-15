//! One task owns all dictation state, and logs one line per command.

pub mod fillers;
pub mod ports;
pub mod segmenter;
pub mod session;
pub mod transcript;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Span, error, info, info_span, warn};

use crate::history::History;
use crate::vocabulary;
use ports::*;
use segmenter::Vad;

const MODEL_LOADING: &str = "Model loading…";
const SERVER_DOWN: &str = "Server down · restart in tray";
const SERVER_STOPPED: &str = "Server stopped · restart in tray";
const NOTHING_HEARD: &str = "Nothing heard";
const MIC_UNAVAILABLE: &str = "Microphone unavailable";
const MIC_STOPPED: &str = "Microphone stopped · retry in tray";
const TRANSCRIPTION_FAILED: &str = "Transcription failed · retry in tray";
const PASTE_FAILED: &str = "Couldn't paste · text in History";
const NOTHING_TO_RETRY: &str = "Nothing to retry";
const COPIED: &str = "Copied";

impl Failure {
    fn message(self) -> &'static str {
        match self {
            Failure::Microphone => MIC_STOPPED,
            Failure::Transcription => TRANSCRIPTION_FAILED,
            Failure::Server => SERVER_STOPPED,
        }
    }
}

pub struct Deps {
    pub microphone: Arc<dyn AudioSource>,
    pub last_recording: Arc<dyn AudioSource>,
    pub transcriber: Arc<dyn Transcriber>,
    pub output: Arc<dyn TextOutput>,
    pub history: Arc<Mutex<History>>,
    /// A fresh voice detector for each session
    pub vad: Arc<dyn Fn() -> Vad + Send + Sync>,
    pub vocabulary: PathBuf,
}

pub struct Channels {
    pub commands: mpsc::UnboundedSender<Command>,
    pub phase: watch::Receiver<Phase>,
    pub voice: watch::Receiver<Voice>,
    pub notices: mpsc::UnboundedReceiver<Notice>,
    pub server: mpsc::UnboundedReceiver<ServerRequest>,
}

struct Running {
    id: u64,
    span: Span,
    started: Instant,
    /// Dropping it stops the source. Taken when recording stops.
    guard: Option<Box<dyn Send>>,
    cancel: CancellationToken,
    /// Where to paste. None for a retry, which copies.
    target: Option<Target>,
}

pub struct Controller {
    deps: Deps,
    phase: Phase,
    commands: mpsc::UnboundedReceiver<Command>,
    /// For sessions to send `Transcribed`
    sender: mpsc::UnboundedSender<Command>,
    phase_tx: watch::Sender<Phase>,
    voice_tx: watch::Sender<Voice>,
    notices: mpsc::UnboundedSender<Notice>,
    server: mpsc::UnboundedSender<ServerRequest>,
    session: Option<Running>,
    last_id: u64,
}

impl Controller {
    pub fn new(deps: Deps) -> (Controller, Channels) {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (phase_tx, phase) = watch::channel(Phase::Starting);
        let (voice_tx, voice) = watch::channel(Voice::default());
        let (notices_tx, notices) = mpsc::unbounded_channel();
        let (server_tx, server) = mpsc::unbounded_channel();
        let controller = Controller {
            deps,
            phase: Phase::Starting,
            commands,
            sender: commands_tx.clone(),
            phase_tx,
            voice_tx,
            notices: notices_tx,
            server: server_tx,
            session: None,
            last_id: 0,
        };
        (controller, Channels { commands: commands_tx, phase, voice, notices, server })
    }

    pub async fn run(mut self) {
        while let Some(command) = self.commands.recv().await {
            let before = self.phase;
            let (name, source) = command.description();
            if let Command::Transcribed { session, .. } = &command
                && self.session.as_ref().is_none_or(|s| s.id != *session)
            {
                info!(event = "command.ignored", session, ?before, command = name, source, reason = "stale_result");
                continue;
            }
            let span = if before == Phase::Idle && matches!(command, Command::Toggle | Command::Retry(_)) {
                self.last_id += 1;
                info_span!("dictation", session = self.last_id)
            } else {
                self.session.as_ref().map(|s| s.span.clone()).unwrap_or_else(Span::none)
            };
            let next = self.handle(command, source).instrument(span.clone()).await;
            span.in_scope(|| match next {
                Some(after) => {
                    self.phase = after;
                    info!(event = "command.handled", ?before, command = name, ?after, source);
                    self.phase_tx.send_replace(after);
                }
                None => info!(event = "command.ignored", ?before, command = name, source, reason = "phase"),
            });
        }
    }

    /// Returns the next phase, or None when the command is ignored in this phase.
    async fn handle(&mut self, command: Command, source: &'static str) -> Option<Phase> {
        use Command::*;
        use Phase::*;
        match (self.phase, command) {
            (phase, ServerExited) => {
                self.cancel("server_exited");
                if matches!(phase, Recording | Transcribing) {
                    self.notify(Notice::Error(SERVER_STOPPED.into()));
                }
                Some(ServerDown)
            }
            (_, RestartServer) => {
                self.cancel("server_restart");
                let _ = self.server.send(ServerRequest::Restart);
                Some(Starting)
            }
            (Starting, ServerReady) => Some(Idle),
            (Starting, Toggle) => {
                self.notify(Notice::Info(MODEL_LOADING.into()));
                Some(Starting)
            }
            (ServerDown, Toggle) => {
                self.notify(Notice::Error(SERVER_DOWN.into()));
                Some(ServerDown)
            }
            (Idle, cmd @ (Toggle | Retry(_))) => {
                let retry = matches!(cmd, Retry(_));
                let started = Instant::now();
                info!(event = "dictation.started", source);
                let (target, recording, phase) = if retry {
                    (None, self.deps.last_recording.start(), Transcribing)
                } else {
                    let target = self.deps.output.capture_target().await;
                    (Some(target), self.deps.microphone.start(), Recording)
                };
                let elapsed_ms = started.elapsed().as_millis() as u64;
                match recording {
                    Ok(recording) => {
                        info!(event = "audio.ready", elapsed_ms, retry);
                        self.start_session(recording, target, started);
                        Some(phase)
                    }
                    Err(e) if retry => {
                        info!(event = "dictation.finished", outcome = "retry_unavailable", elapsed_ms, reason = %crate::diagnostics::reason(&e));
                        self.notify(Notice::Info(NOTHING_TO_RETRY.into()));
                        Some(Idle)
                    }
                    Err(e) => {
                        error!(event = "dictation.finished", outcome = "microphone_unavailable", elapsed_ms, reason = %crate::diagnostics::reason(&e));
                        self.notify(Notice::Error(MIC_UNAVAILABLE.into()));
                        Some(Idle)
                    }
                }
            }
            (Recording, Toggle) => {
                if let Some(s) = &mut self.session {
                    drop(s.guard.take());
                    info!(event = "recording.stopped", elapsed_ms = s.started.elapsed().as_millis() as u64);
                }
                Some(Transcribing)
            }
            (Recording | Transcribing, Cancel(_)) => {
                self.cancel("cancelled");
                Some(Idle)
            }
            (Recording | Transcribing, Transcribed { result, .. }) => {
                if let Some(s) = self.stop_session() {
                    let (outcome, history_saved) = self.finish(result, s.target).await;
                    info!(event = "dictation.finished", outcome, history_saved, elapsed_ms = s.started.elapsed().as_millis() as u64);
                }
                Some(Idle)
            }
            _ => None,
        }
    }

    #[tracing::instrument(name = "delivery", skip_all)]
    async fn finish(&mut self, result: Result<Dictation, Failure>, target: Option<Target>) -> (&'static str, bool) {
        let dictation = match result {
            Err(failure) => {
                self.notify(Notice::Error(failure.message().into()));
                return ("failed", false);
            }
            Ok(d) if d.text.trim().is_empty() => {
                self.notify(Notice::Info(NOTHING_HEARD.into()));
                return ("nothing_heard", false);
            }
            Ok(d) => d,
        };
        let saved = self.deps.history.lock().unwrap().add(&dictation.text, dictation.duration)
            .inspect_err(|e| warn!(event = "history.save_failed", reason = %crate::diagnostics::reason(e))).is_ok();
        let output = &self.deps.output;
        let (result, success) = match &target {
            Some(target) => (output.deliver(&dictation.text, target).await, Notice::Done),
            None => (output.copy(&dictation.text).await, Notice::Info(COPIED.into())),
        };
        let outcome = if result.is_ok() {
            self.notify(success);
            if target.is_some() { "delivered" } else { "copied" }
        } else {
            self.notify(Notice::Warn(PASTE_FAILED.into()));
            if target.is_some() { "paste_failed" } else { "copy_failed" }
        };
        (outcome, saved)
    }

    fn start_session(&mut self, recording: Recording, target: Option<Target>, started: Instant) {
        let cancel = CancellationToken::new();
        session::spawn(session::Spec {
            id: self.last_id,
            frames: recording.frames,
            vad: (self.deps.vad)(),
            transcriber: self.deps.transcriber.clone(),
            vocabulary: vocabulary::load(&self.deps.vocabulary),
            voice: self.voice_tx.clone(),
            commands: self.sender.clone(),
            cancel: cancel.clone(),
        });
        self.session = Some(Running { id: self.last_id, started, span: Span::current(), guard: Some(recording.guard), cancel, target });
    }

    fn cancel(&mut self, outcome: &'static str) {
        if let Some(s) = self.stop_session() {
            info!(event = "dictation.finished", outcome, elapsed_ms = s.started.elapsed().as_millis() as u64);
        }
    }

    fn stop_session(&mut self) -> Option<Running> {
        let mut s = self.session.take()?;
        drop(s.guard.take());
        s.cancel.cancel();
        self.voice_tx.send_replace(Voice::default());
        Some(s)
    }

    fn notify(&self, notice: Notice) {
        let _ = self.notices.send(notice);
    }
}
