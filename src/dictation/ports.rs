use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::mpsc;

/// Into the controller: one channel, one command at a time.
#[derive(Debug)]
pub enum Command {
    /// The dictation hotkey
    Toggle,
    /// Esc, or the pill's cancel button
    Cancel(CancelSource),
    /// Tray or History: transcribe the last recording again
    Retry(RetrySource),
    /// Tray
    RestartServer,
    /// server.rs: "asr" loaded
    ServerReady,
    /// server.rs: the process ended by itself
    ServerExited,
    /// A session: all pieces done, or the first failure
    Transcribed { session: u64, result: Result<Dictation, Failure> },
}

#[derive(Debug)]
pub enum CancelSource {
    Hotkey,
    Indicator,
}

#[derive(Debug)]
pub enum RetrySource {
    Tray,
    History,
}

impl Command {
    /// Never format the command itself. Transcribed contains the user's text.
    pub fn description(&self) -> (&'static str, &'static str) {
        match self {
            Self::Toggle => ("Toggle", "hotkey"),
            Self::Cancel(CancelSource::Hotkey) => ("Cancel", "hotkey"),
            Self::Cancel(CancelSource::Indicator) => ("Cancel", "indicator"),
            Self::Retry(RetrySource::Tray) => ("Retry", "tray"),
            Self::Retry(RetrySource::History) => ("Retry", "history"),
            Self::RestartServer => ("RestartServer", "tray"),
            Self::ServerReady => ("ServerReady", "server"),
            Self::ServerExited => ("ServerExited", "server"),
            Self::Transcribed { .. } => ("Transcribed", "session"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dictation {
    pub text: String,
    /// Counted from the frames
    pub duration: Duration,
}

/// Picks the message. The details go to the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Microphone,
    Transcription,
    Server,
}

/// Published on `watch<Phase>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Phase {
    Starting,
    Idle,
    Recording,
    Transcribing,
    ServerDown,
}

/// Sent on `mpsc<Notice>`, shown by the pill.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "text")]
pub enum Notice {
    Done,
    Info(String),
    Warn(String),
    Error(String),
}

/// Sent on `mpsc<ServerRequest>`, read by server.rs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerRequest {
    Restart,
}

/// Published by a session on `watch<Voice>`, display only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Voice {
    pub level: f32,
    pub speaking: bool,
}

/// 32 ms of 16 kHz mono.
pub type Frame = [f32; FRAME_LEN];
pub const FRAME_LEN: usize = 512;
pub const SAMPLE_RATE: u32 = 16_000;

pub struct Recording {
    /// An `Err` item: the source failed. A close: it ended normally.
    pub frames: mpsc::UnboundedReceiver<anyhow::Result<Frame>>,
    /// Dropping it ends the source, and returns once last.wav is complete.
    pub guard: Box<dyn Send>,
}

pub trait AudioSource: Send + Sync {
    fn start(&self) -> anyhow::Result<Recording>;
}

#[derive(Debug)]
pub enum TranscribeError {
    /// Becomes `Failure::Server`
    ServerUnreachable,
    /// Becomes `Failure::Transcription`
    Http(u16),
    Failed(anyhow::Error),
}

#[async_trait]
pub trait Transcriber: Send + Sync {
    async fn transcribe(&self, samples: &[f32], vocabulary: &[String]) -> Result<String, TranscribeError>;
}

/// Filled by output/x11.rs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub window: u32,
    pub class: String,
}

#[async_trait]
pub trait TextOutput: Send + Sync {
    /// When recording starts
    async fn capture_target(&self) -> Target;
    async fn deliver(&self, text: &str, target: &Target) -> anyhow::Result<()>;
    /// Retry, whose window is gone
    async fn copy(&self, text: &str) -> anyhow::Result<()>;
}
