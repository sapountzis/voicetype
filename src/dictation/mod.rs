//! One task owns all dictation state, and logs one line per command.

pub mod fillers;
pub mod ports;
pub mod segmenter;
pub mod session;
pub mod transcript;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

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
            let described = match &command {
                Command::Transcribed { session, .. } => format!("Transcribed session={session}"),
                other => format!("{other:?}"),
            };
            match self.handle(command).await {
                Some(after) => {
                    self.phase = after;
                    self.phase_tx.send_replace(after);
                    info!(?before, command = %described, ?after);
                }
                None => info!(?before, command = %described, "ignored"),
            }
        }
    }

    /// Returns the next phase, or None when the command is ignored in this phase.
    async fn handle(&mut self, command: Command) -> Option<Phase> {
        use Command::*;
        use Phase::*;
        match (self.phase, command) {
            (phase, ServerExited) => {
                self.stop_session();
                if matches!(phase, Recording | Transcribing) {
                    self.notify(Notice::Error(SERVER_STOPPED.into()));
                }
                Some(ServerDown)
            }
            (_, RestartServer) => {
                self.stop_session();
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
            (Idle, Toggle) => {
                let target = self.deps.output.capture_target().await;
                match self.deps.microphone.start() {
                    Ok(recording) => {
                        self.start_session(recording, Some(target));
                        Some(Recording)
                    }
                    Err(e) => {
                        error!(error = %e, "microphone did not start");
                        self.notify(Notice::Error(MIC_UNAVAILABLE.into()));
                        Some(Idle)
                    }
                }
            }
            (Idle, Retry) => match self.deps.last_recording.start() {
                Ok(recording) => {
                    self.start_session(recording, None);
                    Some(Transcribing)
                }
                Err(e) => {
                    info!(error = %e, "no last recording");
                    self.notify(Notice::Info(NOTHING_TO_RETRY.into()));
                    Some(Idle)
                }
            },
            (Recording, Toggle) => {
                if let Some(s) = &mut self.session {
                    drop(s.guard.take());
                }
                Some(Transcribing)
            }
            (Recording | Transcribing, Cancel) => {
                self.stop_session();
                Some(Idle)
            }
            (Recording | Transcribing, Transcribed { session, result })
                if self.session.as_ref().is_some_and(|s| s.id == session) =>
            {
                let target = self.session.as_mut().and_then(|s| s.target.take());
                self.stop_session();
                self.finish(result, target).await;
                Some(Idle)
            }
            _ => None,
        }
    }

    async fn finish(&mut self, result: Result<Dictation, Failure>, target: Option<Target>) {
        let dictation = match result {
            Err(failure) => return self.notify(Notice::Error(failure.message().into())),
            Ok(d) if d.text.trim().is_empty() => return self.notify(Notice::Info(NOTHING_HEARD.into())),
            Ok(d) => d,
        };
        if let Err(e) = self.deps.history.lock().unwrap().add(&dictation.text, dictation.duration) {
            error!(error = %e, "saving to history failed");
        }
        let output = &self.deps.output;
        let (result, success) = match &target {
            Some(target) => (output.deliver(&dictation.text, target).await, Notice::Done),
            None => (output.copy(&dictation.text).await, Notice::Info(COPIED.into())),
        };
        match result {
            Ok(()) => {
                info!(class = target.as_ref().map(|t| t.class.as_str()), "delivered");
                self.notify(success);
            }
            Err(e) => {
                warn!(error = %e, "paste failed");
                self.notify(Notice::Warn(PASTE_FAILED.into()));
            }
        }
    }

    fn start_session(&mut self, recording: Recording, target: Option<Target>) {
        self.last_id += 1;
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
        self.session = Some(Running { id: self.last_id, guard: Some(recording.guard), cancel, target });
    }

    fn stop_session(&mut self) {
        if let Some(s) = self.session.take() {
            drop(s.guard);
            s.cancel.cancel();
            self.voice_tx.send_replace(Voice::default());
        }
    }

    fn notify(&self, notice: Notice) {
        let _ = self.notices.send(notice);
    }
}
