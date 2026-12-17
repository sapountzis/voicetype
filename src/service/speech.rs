use std::pin::Pin;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_stream::{
    Stream, StreamExt,
    wrappers::{ReceiverStream, WatchStream},
};
use tonic::{Request, Response, Status, Streaming};

use super::Service;
use super::api::{event::Change, input::Frame, transcription_server::Transcription, *};
use super::recordings::{Attempt, MAX_CHUNK, MAX_SAMPLES, WINDOW, result};
use crate::dictation::pipeline::{Observation, Pipeline, snapshot};
use crate::dictation::segmenter::detector;
use crate::provision::{ONNX, SILERO};
use crate::server::State as Worker;

type Events = mpsc::Sender<Result<Event, Status>>;
type Pieces = mpsc::Sender<Vec<f32>>;

// Bound memory independently of recording duration. While the model is cold,
// apply backpressure to the upload instead of dropping a completed piece.
const QUEUED_PIECES: usize = 24;

async fn forward(observations: Vec<Observation>, events: &Events, pieces: &Pieces) -> Result<(), Status> {
    for observation in observations {
        match observation {
            Observation::Speech { speaking, samples } => emit(events, Change::Speech(Speech { speaking, samples }))?,
            Observation::Piece(p) => pieces.send(p).await.map_err(|_| model())?,
        }
    }
    Ok(())
}

fn invalid() -> Status {
    Status::invalid_argument("Expected Open, ordered audio, then Finish or Cancel")
}
fn model() -> Status {
    Status::unavailable("Speech engine unavailable")
}
fn failed() -> Status {
    Status::internal("Transcription failed")
}
fn busy() -> Status {
    Status::resource_exhausted("Speech queue full")
}

fn emit(tx: &Events, change: Change) -> Result<(), Status> {
    match tx.try_send(Ok(Event { change: Some(change) })) {
        Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
        Err(_) => Err(busy()),
    }
}

async fn frame(input: &mut Streaming<Input>) -> Result<Frame, Status> {
    timeout(Duration::from_secs(15), input.message())
        .await
        .map_err(|_| Status::deadline_exceeded("Audio upload stalled"))??
        .ok_or_else(|| Status::cancelled("Stream ended without Finish"))?
        .frame
        .ok_or_else(invalid)
}

impl Service {
    fn capabilities(&self, ready: bool) -> Capabilities {
        Capabilities {
            major: 1,
            profile: self.0.profile.clone(),
            ready,
            format: Format::PcmS16leMono16000.into(),
            streaming: true,
            recovery_seconds: (WINDOW / 1000) as u64,
            max_chunk_bytes: MAX_CHUNK as u32,
            max_samples: MAX_SAMPLES,
        }
    }

    async fn upload(
        &self,
        first: Audio,
        mut input: Streaming<Input>,
        attempt: &mut Attempt,
        events: &Events,
        pieces: Pieces,
    ) -> Result<(), Status> {
        let resources = self.0.paths.resources.clone();
        let vad = tokio::task::spawn_blocking(move || detector(&resources.join(ONNX), &resources.join(SILERO)))
            .await
            .map_err(|_| model())?
            .map_err(|_| model())?;
        let mut pipeline = Pipeline::new(vad);
        forward(pipeline.push(&first.pcm).map_err(|_| failed())?, events, &pieces).await?;
        loop {
            let item = tokio::select! {
                _ = events.closed() => return Err(Status::cancelled("Consumer disconnected")),
                item = frame(&mut input) => item?,
            };
            match item {
                Frame::Audio(a) => {
                    attempt.append(a.offset, &a.pcm)?;
                    forward(pipeline.push(&a.pcm).map_err(|_| failed())?, events, &pieces).await?;
                }
                Frame::Finish(samples) => {
                    attempt.finish(samples)?;
                    // Once accepted, loss of the reply must not abort inference.
                    let _ = emit(events, Change::Phase(Phase::Finishing.into()));
                    return forward(pipeline.finish().map_err(|_| failed())?, events, &pieces).await;
                }
                Frame::Cancel(_) => {
                    self.resolve_recording(attempt.id.clone(), true)?;
                    return Err(Status::cancelled("Cancelled"));
                }
                _ => return Err(invalid()),
            }
        }
    }

    async fn recognize(&self, mut pieces: mpsc::Receiver<Vec<f32>>, events: &Events, vocabulary: Vec<String>) -> Result<String, Status> {
        let mut worker = self.0.model.acquire().await;
        emit(events, Change::Phase(Phase::Loading.into()))?;
        if worker.wait_for(|s| *s != Worker::Loading).await.map_err(|_| model())?.to_owned() != Worker::Ready {
            return Err(model());
        }
        emit(events, Change::Phase(Phase::Ready.into()))?;
        let mut texts = Vec::new();
        let process = async {
            while let Some(piece) = pieces.recv().await {
                // One outstanding request per recording. Tokio's FIFO mutex gives
                // other ready recordings a turn before this one's next piece.
                let reply = self.0.model.inference.lock().await.transcribe(&piece, &vocabulary).await.map_err(|error| match error {
                    crate::dictation::ports::TranscribeError::ServerUnreachable => model(),
                    _ => failed(),
                })?;
                texts.push(reply);
                let text = snapshot(&texts);
                if text.len() > 128 * 1024 {
                    return Err(busy());
                }
                emit(events, Change::Revision(text))?;
            }
            Ok(snapshot(&texts))
        };
        tokio::select! {
            _ = worker.changed() => Err(model()),
            result = process => result,
        }
    }

    async fn run_attempt(&self, mut input: Streaming<Input>, mut attempt: Attempt, events: &Events) -> Result<Outcome, Status> {
        let stop = attempt.stop.clone();
        let vocabulary = crate::vocabulary::load(&self.0.paths.vocabulary);
        let work = async {
            let first = tokio::select! {
                _ = events.closed() => return Err(Status::cancelled("Disconnected")),
                item = frame(&mut input) => item?,
            };
            if matches!(first, Frame::Cancel(_)) {
                return self.resolve_recording(attempt.id.clone(), true);
            }
            let Frame::Audio(audio) = first else {
                return Err(invalid());
            };
            attempt.append(audio.offset, &audio.pcm)?;
            let (send, recv) = mpsc::channel(QUEUED_PIECES);
            let (_, text) =
                tokio::try_join!(self.upload(audio, input, &mut attempt, events, send), self.recognize(recv, events, vocabulary),)?;
            attempt.commit(text)
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => Ok(result(State::Cancelled)),
            outcome = work => if stop.is_cancelled() { Ok(result(State::Cancelled)) } else { outcome },
        }
    }
}

#[tonic::async_trait]
impl Transcription for Service {
    type WatchCapabilitiesStream = Pin<Box<dyn Stream<Item = Result<Capabilities, Status>> + Send>>;
    type TranscribeStream = ReceiverStream<Result<Event, Status>>;

    async fn get_capabilities(&self, _: Request<Empty>) -> Result<Response<Capabilities>, Status> {
        Ok(Response::new(self.capabilities(*self.0.available.borrow())))
    }
    async fn watch_capabilities(&self, _: Request<Empty>) -> Result<Response<Self::WatchCapabilitiesStream>, Status> {
        let service = self.clone();
        Ok(Response::new(Box::pin(WatchStream::new(self.0.available.subscribe()).map(move |ready| Ok(service.capabilities(ready))))))
    }
    async fn transcribe(&self, request: Request<Streaming<Input>>) -> Result<Response<Self::TranscribeStream>, Status> {
        let mut input = request.into_inner();
        let Frame::Open(open) = frame(&mut input).await? else {
            return Err(invalid());
        };
        if open.major != 1 || open.format() != Format::PcmS16leMono16000 {
            return Err(Status::unimplemented("Unsupported version or audio format"));
        }
        let attempt = self.admit(open)?;
        let (events, rx) = mpsc::channel(64);
        emit(&events, Change::Phase(Phase::Starting.into()))?;
        let service = self.clone();
        tokio::spawn(async move {
            let result = service.run_attempt(input, attempt, &events).await;
            let _ = timeout(Duration::from_secs(5), events.send(result.map(|o| Event { change: Some(Change::Result(o)) }))).await;
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }
    async fn resolve(&self, id: Request<Recording>) -> Result<Response<Outcome>, Status> {
        self.resolve_recording(id.into_inner(), false).map(Response::new)
    }
    async fn cancel(&self, id: Request<Recording>) -> Result<Response<Outcome>, Status> {
        self.resolve_recording(id.into_inner(), true).map(Response::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn burst_replay_survives_a_cold_worker_without_losing_pieces() {
        let (events, _rx) = mpsc::channel(1);
        let (tx, mut worker) = mpsc::channel(QUEUED_PIECES);
        let pieces = (0..60).map(|i| Observation::Piece(vec![i as f32])).collect();
        let upload = forward(pieces, &events, &tx);
        let process = async {
            tokio::time::sleep(Duration::from_secs(119)).await;
            for i in 0..60 {
                assert_eq!(worker.recv().await.unwrap(), [i as f32]);
            }
            Ok(())
        };
        tokio::try_join!(upload, process).unwrap();
    }
}
