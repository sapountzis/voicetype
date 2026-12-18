//! Desktop-specific client. Only the result of this client's own stream can
//! reach the controller. A management notification just invalidates the view.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::{sleep, timeout};
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

use crate::config::Paths;
use crate::dictation::ports::{self, Dictation, Failure, SpeechService, Voice};
use crate::dictation::segmenter::level;
use crate::service::{
    api::event::Change,
    api::input::Frame,
    api::transcription_client::TranscriptionClient,
    api::*,
    local::{self, Runtime},
    management::{self, management_client::ManagementClient},
    profile,
};

type Admin = ManagementClient<Channel>;
type Speech = TranscriptionClient<Channel>;
type Connection = (Speech, Vec<u8>, Runtime);

#[derive(Clone)]
pub struct Desktop {
    paths: Paths,
    connection: Arc<Mutex<Option<Connection>>>,
}

impl Desktop {
    pub fn new(paths: Paths) -> Self {
        Self { paths, connection: Arc::new(Mutex::new(None)) }
    }

    async fn connect(&self) -> Result<Connection> {
        timeout(Duration::from_secs(8), async {
            let mut cached = self.connection.lock().await;
            if let Some(connection) = cached.as_ref() {
                return Ok(connection.clone());
            }
            let (id, runtime, channel) = profile::connect(&self.paths).await?;
            let mut client = Speech::new(channel);
            let capabilities = client.get_capabilities(Empty {}).await?.into_inner();
            ensure!(
                capabilities.major == 2
                    && capabilities.format() == Format::PcmS16leMono16000
                    && capabilities.streaming
                    && id == capabilities.profile,
                "Incompatible speech service. Run voicetype repair."
            );
            ensure!(capabilities.ready, "Speech files unavailable. Run voicetype repair.");
            let connection = (client, id, runtime);
            *cached = Some(connection.clone());
            Ok(connection)
        })
        .await
        .context("Speech service timed out. Run voicetype doctor.")?
    }

    pub async fn ready(&self) -> Result<()> {
        self.connect().await.map(|_| ())
    }

    pub async fn admin(&self) -> Result<Admin> {
        let (_, id, runtime) = self.connect().await?;
        let mut client = Admin::new(local::connect(&runtime.management).await?);
        let status = timeout(Duration::from_secs(4), client.status(management::Empty {})).await??.into_inner();
        ensure!(status.profile == id, "Speech profile changed. Retry.");
        Ok(client)
    }

    pub async fn observe(&self, changed: impl Fn(u64)) {
        let mut delay = 1;
        loop {
            if let Ok(mut admin) = self.admin().await
                && let Ok(response) = admin.watch(management::Empty {}).await
            {
                let mut stream = response.into_inner();
                while let Ok(Some(status)) = stream.message().await {
                    delay = 1;
                    changed(status.dropped + status.failed);
                }
            }
            self.connection.lock().await.take();
            sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
    }

    async fn stream(&self, frames: ports::Frames, voice: watch::Sender<Voice>, cancel: CancellationToken) -> Result<Dictation, Failure> {
        let (mut client, profile, _) = self.connect().await.map_err(|_| Failure::Server)?;
        let open = Open { major: 2, profile, format: Format::PcmS16leMono16000.into(), save_history: true, desktop: true };
        let (tx, rx) = mpsc::channel(16);
        tx.send(Input { frame: Some(Frame::Open(open)) }).await.map_err(|_| Failure::Server)?;
        let work = async {
            let mut stream = timeout(Duration::from_secs(8), client.transcribe(ReceiverStream::new(rx)))
                .await
                .map_err(|_| Failure::Server)?
                .map_err(|_| Failure::Server)?
                .into_inner();
            let first = timeout(Duration::from_secs(5), stream.message())
                .await
                .map_err(|_| Failure::Server)?
                .map_err(|_| Failure::Server)?
                .and_then(|event| event.change);
            if first != Some(Change::Phase(Phase::Starting.into())) {
                return Err(Failure::Server);
            }
            exchange(frames, tx, voice, stream).await
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                Err(Failure::Transcription)
            }
            result = work => result,
        }
    }
}

// The service bounds each inference call. A deadline on the whole exchange
// would discard healthy results when many pieces remain at Finish.
async fn exchange(
    frames: ports::Frames,
    tx: mpsc::Sender<Input>,
    voice: watch::Sender<Voice>,
    mut stream: impl Stream<Item = Result<Event, tonic::Status>> + Unpin,
) -> Result<Dictation, Failure> {
    let started = std::time::Instant::now();
    let upload = send_frames(frames, tx, voice.clone());
    let receive = async {
        let mut first = true;
        loop {
            let event = stream.next().await.ok_or(Failure::Server)?.map_err(|_| Failure::Transcription)?;
            match event.change {
                Some(Change::Speech(s)) => {
                    if first {
                        tracing::info!(event = "speech.first_progress", elapsed_ms = started.elapsed().as_millis() as u64);
                        first = false;
                    }
                    voice.send_modify(|v| v.speaking = s.speaking)
                }
                Some(Change::Result(outcome)) => {
                    tracing::info!(event="history.submission",status=?outcome.history());
                    return Ok(outcome.text);
                }
                _ => {}
            }
        }
    };
    tokio::pin!(receive);
    let duration = tokio::select! {
        finished = upload => finished?,
        early = &mut receive => return Err(early.err().unwrap_or(Failure::Server)),
    };
    let finished = std::time::Instant::now();
    let text = receive.await?;
    tracing::info!(event = "speech.final", elapsed_ms = finished.elapsed().as_millis() as u64);
    Ok(Dictation { text, duration })
}

async fn send_frames(mut frames: ports::Frames, tx: mpsc::Sender<Input>, voice: watch::Sender<Voice>) -> Result<Duration, Failure> {
    let mut offset = 0;
    while let Some(frame) = frames.recv().await {
        let frame = frame.map_err(|_| Failure::Microphone)?;
        if offset == 0 {
            tracing::info!(event = "audio.first_frame");
        }
        voice.send_modify(|v| v.level = level(&frame));
        let pcm = frame.iter().flat_map(|s| ((*s * 32768.) as i16).to_le_bytes()).collect();
        let item = Input { frame: Some(Frame::Audio(Audio { offset, pcm })) };
        tx.send(item).await.map_err(|_| Failure::Server)?;
        offset += ports::FRAME_LEN as u32;
    }
    if offset == 0 {
        return Err(Failure::Microphone);
    }
    tx.send(Input { frame: Some(Frame::Finish(offset)) }).await.map_err(|_| Failure::Server)?;
    Ok(Duration::from_millis(u64::from(offset) / 16))
}

#[async_trait]
impl SpeechService for Desktop {
    async fn restart(&self) -> Result<()> {
        self.admin().await?.restart(management::Empty {}).await?;
        Ok(())
    }

    async fn dictate(&self, frames: ports::Frames, voice: watch::Sender<Voice>, cancel: CancellationToken) -> Result<Dictation, Failure> {
        self.stream(frames, voice, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_long_pause_and_an_inference_backlog_do_not_end_desktop_capture() {
        let (mic, frames) = mpsc::channel(4);
        let (voice, _) = watch::channel(Voice::default());
        let (events, rx) = mpsc::channel(1);
        let (tx, mut input) = mpsc::channel(1);
        let client = exchange(frames, tx, voice, ReceiverStream::new(rx));
        let server = async {
            for i in 0..601 {
                mic.send(Ok([0.; ports::FRAME_LEN])).await.unwrap();
                let Some(Frame::Audio(chunk)) = input.recv().await.unwrap().frame else {
                    panic!("missing audio");
                };
                assert_eq!(chunk.offset, i * ports::FRAME_LEN as u32);
                sleep(Duration::from_secs(1)).await;
            }
            drop(mic);
            assert_eq!(input.recv().await.unwrap().frame, Some(Frame::Finish(601 * ports::FRAME_LEN as u32)));
            for i in 0..24 {
                sleep(Duration::from_secs(11)).await;
                events.send(Ok(Event { change: Some(Change::Revision(i.to_string())) })).await.unwrap();
            }
            let result = Outcome { history: HistoryStatus::Queued.into(), text: "Complete".into() };
            events.send(Ok(Event { change: Some(Change::Result(result)) })).await.unwrap();
        };
        let (result, ()) = tokio::join!(client, server);
        assert_eq!(result.unwrap().text, "Complete");
    }
}
