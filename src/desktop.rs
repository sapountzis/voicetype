//! Desktop-specific client. Only the result of this client's own stream can
//! reach the controller. A management notification just invalidates the view.
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, ensure};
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

#[derive(Clone)]
pub struct Desktop {
    paths: Paths,
    connecting: Arc<Mutex<()>>,
}

impl Desktop {
    pub fn new(paths: Paths) -> Self {
        Self { paths, connecting: Arc::new(Mutex::new(())) }
    }

    async fn connect(&self) -> Result<(Speech, Vec<u8>, Runtime)> {
        let _guard = self.connecting.lock().await;
        timeout(Duration::from_secs(8), async {
            let registered = profile::advertised(&self.paths)?;
            let runtime = Runtime::new(&self.paths, registered.is_some())?;
            let channel = match local::connect(&runtime.public).await {
                Ok(channel) => channel,
                Err(err) if registered.is_some() => return Err(err),
                Err(_) => {
                    let lock = profile::operation_lock(&self.paths)?;
                    if let Ok(engine) = local::engine_lock(&self.paths) {
                        let mut cmd = Command::new(profile::executable()?);
                        cmd.arg("--private")
                            .args(&self.paths.portable)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .process_group(0);
                        drop(engine);
                        let mut child = cmd.spawn()?;
                        std::thread::Builder::new().name("service-wait".into()).spawn(move || child.wait())?;
                    }
                    drop(lock);
                    loop {
                        if let Ok(channel) = local::connect(&runtime.public).await {
                            break channel;
                        }
                        sleep(Duration::from_millis(40)).await;
                    }
                }
            };
            let mut client = Speech::new(channel);
            let capabilities = client.get_capabilities(Empty {}).await?.into_inner();
            ensure!(
                capabilities.major == 1
                    && capabilities.format() == Format::PcmS16leMono16000
                    && capabilities.streaming
                    && registered.is_none_or(|id| id == capabilities.profile),
                "Incompatible speech service. Run voicetype repair."
            );
            Ok((client, capabilities.profile, runtime))
        })
        .await?
    }

    pub async fn admin(&self) -> Result<Admin> {
        let (_, id, runtime) = self.connect().await?;
        let mut client = Admin::new(local::connect(&runtime.management).await?);
        let status = timeout(Duration::from_secs(4), client.status(management::Empty {})).await??.into_inner();
        ensure!(status.profile == id, "Speech profile changed. Retry.");
        Ok(client)
    }

    pub async fn observe(&self, changed: impl Fn()) {
        loop {
            if let Ok(mut admin) = self.admin().await
                && let Ok(response) = admin.watch(management::Empty {}).await
            {
                let mut stream = response.into_inner();
                while let Ok(Some(_)) = stream.message().await {
                    changed();
                }
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    async fn stream(&self, frames: ports::Frames, voice: watch::Sender<Voice>, cancel: CancellationToken) -> Result<Dictation, Failure> {
        let (mut client, profile, _) = self.connect().await.map_err(|_| Failure::Server)?;
        let key = [uuid::Uuid::new_v4().as_bytes().as_slice(), uuid::Uuid::new_v4().as_bytes().as_slice()].concat();
        let recording = Recording { profile, key, started_ms: crate::service::now() };
        let open = Open {
            major: 1,
            recording: Some(recording.clone()),
            format: Format::PcmS16leMono16000.into(),
            save_history: true,
            desktop: true,
        };
        let (tx, rx) = mpsc::channel(16);
        tx.send(Input { frame: Some(Frame::Open(open)) }).await.map_err(|_| Failure::Server)?;
        let mut control = client.clone();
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
                let _ = timeout(Duration::from_secs(3), control.cancel(recording)).await;
                Err(Failure::Transcription)
            }
            result = work => result,
        }
    }
}

// The service bounds each inference call. A deadline on the whole exchange
// would discard healthy results when a replay has many pieces left at Finish.
async fn exchange(
    frames: ports::Frames,
    tx: mpsc::Sender<Input>,
    voice: watch::Sender<Voice>,
    mut stream: impl Stream<Item = Result<Event, tonic::Status>> + Unpin,
) -> Result<Dictation, Failure> {
    let upload = send_frames(frames, tx, voice.clone());
    let receive = async {
        loop {
            let event = stream.next().await.ok_or(Failure::Server)?.map_err(|_| Failure::Transcription)?;
            match event.change {
                Some(Change::Speech(s)) => voice.send_modify(|v| v.speaking = s.speaking),
                Some(Change::Result(outcome)) => {
                    return match outcome.state() {
                        State::Committed | State::NoSpeech => Ok(outcome.text),
                        _ => Err(Failure::Transcription),
                    };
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
    let text = receive.await?;
    Ok(Dictation { text, duration })
}

async fn send_frames(mut frames: ports::Frames, tx: mpsc::Sender<Input>, voice: watch::Sender<Voice>) -> Result<Duration, Failure> {
    let mut offset = 0;
    while let Some(frame) = frames.recv().await {
        let frame = frame.map_err(|_| Failure::Microphone)?;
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
        let (mic, frames) = mpsc::unbounded_channel();
        let (voice, _) = watch::channel(Voice::default());
        let (events, rx) = mpsc::channel(1);
        let (tx, mut input) = mpsc::channel(1);
        let client = exchange(frames, tx, voice, ReceiverStream::new(rx));
        let server = async {
            for i in 0..601 {
                mic.send(Ok([0.; ports::FRAME_LEN])).unwrap();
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
            let result = Outcome { state: State::Committed.into(), text: "Complete".into() };
            events.send(Ok(Event { change: Some(Change::Result(result)) })).await.unwrap();
        };
        let (result, ()) = tokio::join!(client, server);
        assert_eq!(result.unwrap().text, "Complete");
    }
}
