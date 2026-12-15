//! A session: frames → segmenter task → worker task → `Command::Transcribed`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, debug, error, info};

use super::ports::{Command, Dictation, FRAME_LEN, Failure, Frame, SAMPLE_RATE, TranscribeError, Transcriber, Voice};
use super::segmenter::{Segmenter, Vad, level};
use super::{fillers, transcript};

enum Item {
    Piece(Vec<f32>),
    End(Duration),
    Failed(Failure),
}

pub struct Spec {
    pub id: u64,
    pub frames: mpsc::UnboundedReceiver<anyhow::Result<Frame>>,
    pub vad: Vad,
    pub transcriber: Arc<dyn Transcriber>,
    pub vocabulary: Vec<String>,
    pub voice: watch::Sender<Voice>,
    pub commands: mpsc::UnboundedSender<Command>,
    pub cancel: CancellationToken,
}

/// Cancelling the token ends both tasks and any request in flight, and nothing is sent.
pub fn spawn(s: Spec) {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(segment(s.frames, s.vad, s.voice, tx, s.cancel.clone()).in_current_span());
    tokio::spawn(work(s.id, rx, s.transcriber, s.vocabulary, s.commands, s.cancel).in_current_span());
}

#[tracing::instrument(name = "segmentation", skip_all)]
async fn segment(
    mut frames: mpsc::UnboundedReceiver<anyhow::Result<Frame>>,
    mut vad: Vad,
    voice: watch::Sender<Voice>,
    pieces: mpsc::UnboundedSender<Item>,
    cancel: CancellationToken,
) {
    let mut seg = Segmenter::new();
    let mut count = 0u64;
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return,
            next = frames.recv() => next,
        };
        let item = match next {
            Some(Ok(frame)) => {
                count += 1;
                let prob = match vad(&frame) {
                    Ok(p) => p,
                    Err(_) => {
                        error!(event = "vad.failed");
                        let _ = pieces.send(Item::Failed(Failure::Transcription));
                        return;
                    }
                };
                let piece = seg.push(&frame, prob);
                voice.send_replace(Voice { level: level(&frame), speaking: seg.speaking() });
                match piece {
                    Some(p) => Item::Piece(p),
                    None => continue,
                }
            }
            Some(Err(e)) => {
                error!(event = "microphone.failed", reason = %crate::diagnostics::reason(&e));
                let _ = pieces.send(Item::Failed(Failure::Microphone));
                return;
            }
            None => {
                if let Some(p) = seg.finish() {
                    let _ = pieces.send(Item::Piece(p));
                }
                let samples = count * FRAME_LEN as u64;
                let _ = pieces.send(Item::End(Duration::from_millis(samples * 1000 / SAMPLE_RATE as u64)));
                return;
            }
        };
        let _ = pieces.send(item);
    }
}

#[tracing::instrument(name = "transcription", skip_all)]
async fn work(
    id: u64,
    mut pieces: mpsc::UnboundedReceiver<Item>,
    transcriber: Arc<dyn Transcriber>,
    vocabulary: Vec<String>,
    commands: mpsc::UnboundedSender<Command>,
    cancel: CancellationToken,
) {
    let mut texts = Vec::new();
    let mut total_request_ms = 0;
    let result = loop {
        let item = tokio::select! {
            _ = cancel.cancelled() => return,
            item = pieces.recv() => item,
        };
        match item {
            Some(Item::Piece(samples)) => {
                let audio_ms = samples.len() as u64 * 1000 / SAMPLE_RATE as u64;
                debug!(event = "transcription.requested", index = texts.len(), audio_ms);
                let started = Instant::now();
                let reply = tokio::select! {
                    _ = cancel.cancelled() => return,
                    reply = transcriber.transcribe(&samples, &vocabulary) => reply,
                };
                let request_ms = started.elapsed().as_millis() as u64;
                total_request_ms += request_ms;
                match reply {
                    Ok(text) => {
                        debug!(event = "transcription.piece", index = texts.len(), audio_ms, request_ms);
                        texts.push(text);
                    }
                    Err(TranscribeError::ServerUnreachable) => {
                        error!(event = "transcription.failed", index = texts.len(), audio_ms, request_ms, reason = "unreachable");
                        break Err(Failure::Server);
                    }
                    Err(TranscribeError::Http(status)) => {
                        error!(event = "transcription.failed", index = texts.len(), audio_ms, request_ms, status);
                        break Err(Failure::Transcription);
                    }
                    Err(TranscribeError::Failed(e)) => {
                        error!(event = "transcription.failed", index = texts.len(), audio_ms, request_ms, reason = %crate::diagnostics::reason(&e));
                        break Err(Failure::Transcription);
                    }
                }
            }
            Some(Item::End(duration)) => {
                let text = fillers::remove(&transcript::join(&texts));
                info!(event = "transcription.completed", pieces = texts.len(), total_request_ms,
                    audio_ms = duration.as_millis() as u64, empty = text.trim().is_empty());
                break Ok(Dictation { text, duration });
            }
            Some(Item::Failed(f)) => break Err(f),
            None => return,
        }
    };
    let _ = commands.send(Command::Transcribed { session: id, result });
}
