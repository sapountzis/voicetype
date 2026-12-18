use super::ports::*;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Span, error, info, info_span};

const SERVER_STOPPED: &str = "Speech unavailable";
const NOTHING_HEARD: &str = "Nothing heard";
const MIC_UNAVAILABLE: &str = "Microphone unavailable";
const MIC_STOPPED: &str = "Microphone stopped";
const TRANSCRIPTION_FAILED: &str = "Transcription failed";
const PASTE_FAILED: &str = "Couldn't paste";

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
    pub speech: Arc<dyn SpeechService>,
    pub output: Arc<dyn TextOutput>,
}

pub struct Channels {
    pub commands: mpsc::UnboundedSender<Command>,
    pub phase: watch::Receiver<Phase>,
    pub voice: watch::Receiver<Voice>,
    pub notices: mpsc::UnboundedReceiver<Notice>,
}

struct Running {
    id: u64,
    span: Span,
    started: Instant,
    /// Dropping it stops the source. Taken when recording stops.
    guard: Option<Box<dyn Send>>,
    cancel: CancellationToken,
    target: Target,
}

pub struct Controller {
    deps: Deps,
    phase: Phase,
    commands: mpsc::UnboundedReceiver<Command>,
    sender: mpsc::UnboundedSender<Command>,
    phase_tx: watch::Sender<Phase>,
    voice_tx: watch::Sender<Voice>,
    notices: mpsc::UnboundedSender<Notice>,
    session: Option<Running>,
    last_id: u64,
}

impl Controller {
    pub fn new(deps: Deps) -> (Controller, Channels) {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (phase_tx, phase) = watch::channel(Phase::Idle);
        let (voice_tx, voice) = watch::channel(Voice::default());
        let (notices_tx, notices) = mpsc::unbounded_channel();
        let controller = Controller {
            deps,
            phase: Phase::Idle,
            commands,
            sender: commands_tx.clone(),
            phase_tx,
            voice_tx,
            notices: notices_tx,
            session: None,
            last_id: 0,
        };
        (controller, Channels { commands: commands_tx, phase, voice, notices })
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
            let span = if before == Phase::Idle && matches!(command, Command::Toggle) {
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
            (phase, RestartServer) => {
                if phase != Idle || self.deps.speech.restart().await.is_err() {
                    self.notify(Notice::Warn("Finish current dictations before restarting".into()));
                }
                Some(phase)
            }
            (Idle, Toggle) => {
                let started = Instant::now();
                info!(event = "dictation.started", source);
                let target = self.deps.output.capture_target().await;
                let recording = self.deps.microphone.start();
                let elapsed_ms = started.elapsed().as_millis() as u64;
                match recording {
                    Ok(recording) => {
                        info!(event = "audio.ready", elapsed_ms);
                        self.start_session(recording, target, started);
                        Some(Recording)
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
                    let outcome = self.finish(result, s.target).await;
                    info!(event = "dictation.finished", outcome, elapsed_ms = s.started.elapsed().as_millis() as u64);
                }
                Some(Idle)
            }
            _ => None,
        }
    }

    #[tracing::instrument(name = "delivery", skip_all)]
    async fn finish(&mut self, result: Result<Dictation, Failure>, target: Target) -> &'static str {
        let dictation = match result {
            Err(failure) => {
                self.notify(Notice::Error(failure.message().into()));
                return "failed";
            }
            Ok(d) if d.text.trim().is_empty() => {
                self.notify(Notice::Info(NOTHING_HEARD.into()));
                return "nothing_heard";
            }
            Ok(d) => d,
        };
        if self.deps.output.deliver(&dictation.text, &target).await.is_ok() {
            self.notify(Notice::Done);
            "delivered"
        } else {
            self.notify(Notice::Warn(PASTE_FAILED.into()));
            "paste_failed"
        }
    }

    fn start_session(&mut self, recording: Recording, target: Target, started: Instant) {
        let cancel = CancellationToken::new();
        let speech = self.deps.speech.clone();
        let voice = self.voice_tx.clone();
        let commands = self.sender.clone();
        let session = self.last_id;
        let token = cancel.clone();
        tokio::spawn(
            async move {
                let result = speech.dictate(recording.frames, voice, token.clone()).await;
                if token.is_cancelled() {
                    return;
                }
                match &result {
                    Ok(d) => info!(event = "transcription.completed", audio_ms = d.duration.as_millis() as u64),
                    Err(failure) => error!(event = "transcription.failed", ?failure),
                }
                let _ = commands.send(Command::Transcribed { session, result });
            }
            .in_current_span(),
        );
        self.session = Some(Running { id: self.last_id, started, span: Span::current(), guard: Some(recording.guard), cancel, target });
    }

    fn cancel(&mut self, outcome: &'static str) {
        if let Some(s) = self.stop_session() {
            info!(event = "dictation.finished", outcome, elapsed_ms = s.started.elapsed().as_millis() as u64);
        }
    }

    fn stop_session(&mut self) -> Option<Running> {
        let mut s = self.session.take()?;
        s.cancel.cancel();
        drop(s.guard.take());
        self.voice_tx.send_replace(Voice::default());
        Some(s)
    }

    fn notify(&self, notice: Notice) {
        let _ = self.notices.send(notice);
    }
}
