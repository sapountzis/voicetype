//! Desktop input, cancellation and delivery against a recording service test double.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::timeout;
use voicetype::dictation::ports::*;
use voicetype::dictation::{Channels, Controller, Deps};

const SPEECH: f32 = 0.1;

#[derive(Clone, Copy)]
enum End {
    /// Open until the guard is dropped, like the microphone
    Guard,
    /// Closes after the last frame, like last.wav
    Close,
    /// An error item after the frames
    Fail,
}

struct FakeAudio {
    /// None: start fails
    frames: Option<Vec<Frame>>,
    end: End,
}

impl AudioSource for FakeAudio {
    fn start(&self) -> anyhow::Result<Recording> {
        let frames = self.frames.clone().ok_or_else(|| anyhow::anyhow!("no device"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        for f in frames {
            tx.send(Ok(f)).unwrap();
        }
        let guard: Box<dyn Send> = match self.end {
            End::Guard => Box::new(tx),
            End::Close => Box::new(()),
            End::Fail => {
                tx.send(Err(anyhow::anyhow!("device unplugged"))).unwrap();
                Box::new(tx)
            }
        };
        Ok(Recording { frames: rx, guard })
    }
}

fn speech(frames: usize) -> Vec<Frame> {
    vec![[SPEECH; FRAME_LEN]; frames]
}

#[derive(Default)]
struct FakeTranscriber {
    replies: Mutex<VecDeque<Result<String, TranscribeError>>>,
    calls: Mutex<Vec<Vec<String>>>,
    /// When set, each request waits for a notification
    gate: Option<Arc<Notify>>,
}

#[async_trait]
impl Transcriber for FakeTranscriber {
    async fn transcribe(&self, _samples: &[f32], vocabulary: &[String]) -> Result<String, TranscribeError> {
        self.calls.lock().unwrap().push(vocabulary.to_vec());
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        self.replies.lock().unwrap().pop_front().unwrap_or_else(|| Ok("hello world".into()))
    }
}

#[derive(Default)]
struct FakeOutput {
    delivered: Mutex<Vec<(String, Target)>>,
    copied: Mutex<Vec<String>>,
    fail: bool,
}

fn target() -> Target {
    Target { window: 7, class: "Gedit".into() }
}

#[async_trait]
impl TextOutput for FakeOutput {
    async fn capture_target(&self) -> Target {
        target()
    }
    async fn deliver(&self, text: &str, target: &Target) -> anyhow::Result<()> {
        if self.fail {
            anyhow::bail!("window gone");
        }
        self.delivered.lock().unwrap().push((text.into(), target.clone()));
        Ok(())
    }
    async fn copy(&self, text: &str) -> anyhow::Result<()> {
        self.copied.lock().unwrap().push(text.into());
        Ok(())
    }
}

struct FakeService {
    transcriber: Arc<FakeTranscriber>,
    history: Arc<Mutex<Vec<Dictation>>>,
}

#[async_trait]
impl SpeechService for FakeService {
    async fn restart(&self) -> anyhow::Result<()> {
        Ok(())
    }

    async fn dictate(
        &self,
        mut frames: Frames,
        voice: watch::Sender<Voice>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Dictation, Failure> {
        let work = async {
            let mut duration = Duration::ZERO;
            let mut speech = false;
            while let Some(frame) = frames.recv().await {
                let frame = frame.map_err(|_| Failure::Microphone)?;
                let level = voicetype::dictation::segmenter::level(&frame);
                speech |= level > 0.;
                voice.send_replace(Voice { level, speaking: speech });
                duration += Duration::from_millis(32);
            }
            let mut text = String::new();
            if speech {
                let reply = self.transcriber.transcribe(&[], &[]).await.map_err(|e| match e {
                    TranscribeError::ServerUnreachable => Failure::Server,
                    _ => Failure::Transcription,
                })?;
                text = voicetype::dictation::pipeline::snapshot(&[reply]);
                if !text.is_empty() {
                    self.history.lock().unwrap().insert(0, Dictation { text: text.clone(), duration });
                }
            }
            Ok(Dictation { text, duration })
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Failure::Server),
            result = work => result,
        }
    }
}

struct Setup {
    mic: FakeAudio,
    last: FakeAudio,
    transcriber: FakeTranscriber,
    output: FakeOutput,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            mic: FakeAudio { frames: Some(speech(20)), end: End::Guard },
            last: FakeAudio { frames: None, end: End::Close },
            transcriber: FakeTranscriber::default(),
            output: FakeOutput::default(),
        }
    }
}

struct App {
    commands: mpsc::UnboundedSender<Command>,
    phase: watch::Receiver<Phase>,
    voice: watch::Receiver<Voice>,
    notices: mpsc::UnboundedReceiver<Notice>,

    transcriber: Arc<FakeTranscriber>,
    output: Arc<FakeOutput>,
    history: Arc<Mutex<Vec<Dictation>>>,
}

impl Setup {
    fn start(self) -> App {
        let transcriber = Arc::new(self.transcriber);
        let output = Arc::new(self.output);
        let history = Arc::new(Mutex::new(Vec::new()));
        let (controller, Channels { commands, phase, voice, notices }) = Controller::new(Deps {
            microphone: Arc::new(self.mic),
            last_recording: Arc::new(self.last),
            speech: Arc::new(FakeService { history: history.clone(), transcriber: transcriber.clone() }),
            output: output.clone(),
        });
        tokio::spawn(controller.run());
        App { commands, phase, voice, notices, transcriber, output, history }
    }
}

impl App {
    fn send(&self, c: Command) {
        self.commands.send(c).unwrap();
    }

    async fn ready() -> App {
        Setup::default().ready_app().await
    }

    async fn wait(&mut self, p: Phase) {
        let reached = timeout(Duration::from_secs(2), self.phase.wait_for(|x| *x == p)).await.is_ok();
        assert!(reached, "phase never became {p:?}, is {:?}", *self.phase.borrow());
    }

    async fn notice(&mut self) -> Notice {
        timeout(Duration::from_secs(2), self.notices.recv()).await.expect("no notice").unwrap()
    }

    /// Lets the controller drain its channel, then checks nothing more was said.
    async fn settle_silent(&mut self) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(self.notices.try_recv().ok(), None);
    }

    fn saved(&self) -> Vec<String> {
        self.history.lock().unwrap().iter().map(|e| e.text.clone()).collect()
    }
}

impl Setup {
    async fn ready_app(self) -> App {
        self.start()
    }
}

fn info(s: &str) -> Notice {
    Notice::Info(s.into())
}
fn error(s: &str) -> Notice {
    Notice::Error(s.into())
}

#[tokio::test]
async fn cold_start_captures_immediately_without_a_model_ready_signal() {
    let mut app = Setup::default().start();
    assert_eq!(*app.phase.borrow(), Phase::Idle);
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Cancel(CancelSource::Hotkey));
    app.wait(Phase::Idle).await;
    app.settle_silent().await;
}

#[tokio::test]
async fn a_dictation_is_saved_then_pasted_into_the_target_window() {
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Toggle);
    app.wait(Phase::Idle).await;
    // the notice is sent before the phase changes, so it is already waiting
    assert_eq!(app.notices.try_recv().ok(), Some(Notice::Done));
    assert_eq!(app.output.delivered.lock().unwrap().clone(), vec![("hello world".to_string(), target())]);
    let entries = app.history.lock().unwrap();
    assert_eq!(entries[0].text, "hello world");
    assert_eq!(entries[0].duration.as_millis(), 20 * 32);
}

#[tokio::test]
async fn the_session_publishes_level_and_speaking() {
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    timeout(Duration::from_secs(2), app.voice.wait_for(|v| v.speaking && v.level > 0.09)).await.unwrap().unwrap();
}

#[tokio::test]
async fn ctrl_space_while_transcribing_is_ignored() {
    let gate = Arc::new(Notify::new());
    let mut app =
        Setup { transcriber: FakeTranscriber { gate: Some(gate.clone()), ..Default::default() }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    app.wait(Phase::Transcribing).await;
    app.send(Command::Toggle);
    app.send(Command::Retry(RetrySource::History));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*app.phase.borrow(), Phase::Transcribing);
    gate.notify_one();
    app.wait(Phase::Idle).await;
    assert_eq!(app.notice().await, Notice::Done);
}

#[tokio::test]
async fn esc_while_recording_cancels_silently() {
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Cancel(CancelSource::Hotkey));
    app.wait(Phase::Idle).await;
    app.settle_silent().await;
    assert!(app.saved().is_empty());
    assert!(app.output.delivered.lock().unwrap().is_empty());
}

#[tokio::test]
async fn esc_while_transcribing_drops_the_late_result() {
    let gate = Arc::new(Notify::new());
    let mut app =
        Setup { transcriber: FakeTranscriber { gate: Some(gate.clone()), ..Default::default() }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    app.wait(Phase::Transcribing).await;
    app.send(Command::Cancel(CancelSource::Hotkey));
    app.wait(Phase::Idle).await;
    gate.notify_one();
    app.settle_silent().await;
    assert!(app.saved().is_empty());
    assert!(app.output.delivered.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_result_from_an_old_session_is_dropped() {
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Transcribed { session: 999, result: Ok(Dictation { text: "stale".into(), duration: Duration::ZERO }) });
    app.settle_silent().await;
    assert_eq!(*app.phase.borrow(), Phase::Recording);
    assert!(app.saved().is_empty());
}

#[tokio::test]
async fn silence_only_says_nothing_heard_and_saves_nothing() {
    let mut app =
        Setup { mic: FakeAudio { frames: Some(vec![[0.0; FRAME_LEN]; 50]), end: End::Guard }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    app.wait(Phase::Idle).await;
    assert_eq!(app.notice().await, info("Nothing heard"));
    assert!(app.saved().is_empty());
    assert!(app.transcriber.calls.lock().unwrap().is_empty(), "silence is never sent");
}

#[tokio::test]
async fn empty_text_says_nothing_heard() {
    let t = FakeTranscriber { replies: Mutex::new(VecDeque::from([Ok("  ".into())])), ..Default::default() };
    let mut app = Setup { transcriber: t, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, info("Nothing heard"));
    assert!(app.saved().is_empty());
}

#[tokio::test]
async fn hesitations_are_removed_before_saving_and_pasting() {
    let t = FakeTranscriber { replies: Mutex::new(VecDeque::from([Ok("Um, send the uh report.".into())])), ..Default::default() };
    let mut app = Setup { transcriber: t, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, Notice::Done);
    assert_eq!(app.saved(), ["Send the report."]);
    assert_eq!(app.output.delivered.lock().unwrap()[0].0, "Send the report.");
}

#[tokio::test]
async fn only_hesitations_says_nothing_heard() {
    let t = FakeTranscriber { replies: Mutex::new(VecDeque::from([Ok("Um. Hmm.".into())])), ..Default::default() };
    let mut app = Setup { transcriber: t, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, info("Nothing heard"));
    assert!(app.saved().is_empty());
}

#[tokio::test]
async fn a_microphone_that_will_not_start_says_so_and_stays_idle() {
    let mut app = Setup { mic: FakeAudio { frames: None, end: End::Guard }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, error("Microphone unavailable"));
    assert_eq!(*app.phase.borrow(), Phase::Idle);
}

#[tokio::test]
async fn a_microphone_that_stops_mid_dictation_says_so() {
    let mut app = Setup { mic: FakeAudio { frames: Some(speech(5)), end: End::Fail }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, error("Microphone stopped · retry in tray"));
    app.wait(Phase::Idle).await;
}

#[tokio::test]
async fn a_failed_piece_says_transcription_failed() {
    let t = FakeTranscriber {
        replies: Mutex::new(VecDeque::from([Err(TranscribeError::Failed(anyhow::anyhow!("500")))])),
        ..Default::default()
    };
    let mut app = Setup { transcriber: t, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, error("Transcription failed · retry in tray"));
    app.wait(Phase::Idle).await;
}

#[tokio::test]
async fn an_unreachable_service_leaves_the_next_hotkey_usable() {
    let t = FakeTranscriber { replies: Mutex::new(VecDeque::from([Err(TranscribeError::ServerUnreachable)])), ..Default::default() };
    let mut app = Setup { transcriber: t, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, error("Speech unavailable · retry in tray"));
    app.wait(Phase::Idle).await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, Notice::Done);
}

#[tokio::test]
async fn a_failed_paste_keeps_the_text_in_history() {
    let mut app = Setup { output: FakeOutput { fail: true, ..Default::default() }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, Notice::Warn("Couldn't paste · text in History".into()));
    assert_eq!(app.saved(), ["hello world"]);
}

#[tokio::test]
async fn restart_never_discards_an_active_recording() {
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::RestartServer);
    assert!(matches!(app.notice().await, Notice::Warn(_)));
    assert_eq!(*app.phase.borrow(), Phase::Recording);
    app.send(Command::Toggle);
    assert_eq!(app.notice().await, Notice::Done);
}

#[tokio::test]
async fn retry_transcribes_the_last_recording_and_copies() {
    let mut app = Setup { last: FakeAudio { frames: Some(speech(30)), end: End::Close }, ..Default::default() }.ready_app().await;
    app.send(Command::Retry(RetrySource::History));
    assert_eq!(app.notice().await, info("Copied"));
    app.wait(Phase::Idle).await;
    assert_eq!(app.output.copied.lock().unwrap().clone(), ["hello world"]);
    assert!(app.output.delivered.lock().unwrap().is_empty());
    assert_eq!(app.saved(), ["hello world"]);
}

#[tokio::test]
async fn retry_without_a_recording_says_nothing_to_retry() {
    let mut app = App::ready().await;
    app.send(Command::Retry(RetrySource::History));
    assert_eq!(app.notice().await, info("Nothing to retry"));
    assert_eq!(*app.phase.borrow(), Phase::Idle);
}

#[tokio::test]
async fn retry_outside_idle_is_ignored() {
    let mut app = Setup { last: FakeAudio { frames: Some(speech(30)), end: End::Close }, ..Default::default() }.ready_app().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Retry(RetrySource::History));
    app.settle_silent().await;
    assert_eq!(*app.phase.borrow(), Phase::Recording);
}

#[tokio::test]
async fn diagnostics_link_attempts_and_exclude_input_even_at_trace_level() {
    // Parallel controllers share tracing callsites. Give the other threads an explicit
    // subscriber so their first use of a callsite cannot disable it for this test.
    tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::new()).unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let sub = tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::TRACE).with_writer(file.reopen().unwrap()).finish();
    let _guard = tracing::subscriber::set_default(sub);
    let mut app = App::ready().await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Cancel(CancelSource::Indicator));
    app.wait(Phase::Idle).await;
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Transcribed { session: 1, result: Ok(Dictation { text: "private".into(), duration: Duration::ZERO }) });
    app.send(Command::Toggle);
    app.wait(Phase::Idle).await;
    app.transcriber.replies.lock().unwrap().push_back(Err(TranscribeError::Failed(anyhow::anyhow!("/home/private"))));
    app.send(Command::Toggle);
    app.wait(Phase::Recording).await;
    app.send(Command::Toggle);
    app.wait(Phase::Idle).await;

    let log = std::fs::read_to_string(file.path()).unwrap();
    for (id, event) in
        [(1, "cancelled"), (1, "stale_result"), (2, "transcription.completed"), (2, "delivered"), (3, "transcription.failed")]
    {
        assert!(log.lines().any(|l| l.contains(&format!("session={id}")) && l.contains(event)), "missing {id} {event}");
    }
    assert_eq!(log.matches("dictation.finished").count(), 3);
    for secret in ["private", "hello world", "Gedit", "Tauri", "Silero"] {
        assert!(!log.contains(secret));
    }
}
