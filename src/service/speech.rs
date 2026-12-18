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
use super::recordings::{Gate, MAX_CHUNK, MAX_SAMPLES, Permit, append};
use crate::dictation::pipeline::{Observation, Pipeline, snapshot};
use crate::dictation::segmenter::session_detector;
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
    Status::invalid_argument("Expected Open, ordered audio, then Finish")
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
            major: 2,
            profile: self.0.profile.clone(),
            ready,
            format: Format::PcmS16leMono16000.into(),
            streaming: true,
            max_chunk_bytes: MAX_CHUNK as u32,
            max_samples: MAX_SAMPLES,
        }
    }

    async fn upload(
        &self,
        mut input: Streaming<Input>,
        first: Audio,
        permit: &mut Permit,
        events: &Events,
        pieces: Pieces,
    ) -> Result<u32, Status> {
        let mut samples = 0;
        let mut pipeline = Pipeline::new(session_detector(permit.session()));
        let mut item = Frame::Audio(first);
        loop {
            match item {
                Frame::Audio(a) => {
                    append(&mut samples, &a)?;
                    forward(pipeline.push(&a.pcm).map_err(|_| failed())?, events, &pieces).await?;
                }
                Frame::Finish(total) if total == samples && samples > 0 => {
                    emit(events, Change::Phase(Phase::Finishing.into()))?;
                    forward(pipeline.finish().map_err(|_| failed())?, events, &pieces).await?;
                    return Ok(samples);
                }
                _ => return Err(invalid()),
            }
            item = frame(&mut input).await?;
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
                let queued = std::time::Instant::now();
                let engine = self.0.model.inference.lock().await;
                let started = std::time::Instant::now();
                let reply = engine.transcribe(&piece, &vocabulary).await.map_err(|error| match error {
                    crate::dictation::ports::TranscribeError::ServerUnreachable => model(),
                    _ => failed(),
                })?;
                drop(engine);
                tracing::info!(
                    event = "inference.completed",
                    wait_ms = (started - queued).as_millis() as u64,
                    elapsed_ms = started.elapsed().as_millis() as u64
                );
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

    async fn run(&self, mut input: Streaming<Input>, open: Open, permit: &mut Permit, events: &Events) -> Result<Outcome, Status> {
        let Frame::Audio(first) = frame(&mut input).await? else { return Err(invalid()) };
        let vocabulary = self.0.vocabulary.borrow().clone();
        let (send, recv) = mpsc::channel(QUEUED_PIECES);
        let (samples, text) = tokio::try_join!(self.upload(input, first, permit, events, send), self.recognize(recv, events, vocabulary))?;
        if events.is_closed() {
            return Err(Status::cancelled("Consumer disconnected"));
        }
        let history =
            if !open.save_history || text.is_empty() { HistoryStatus::Skipped } else { self.0.store.save(&text, samples, open.desktop) };
        Ok(Outcome { text, history: history.into() })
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
        if open.major != 2 || open.format() != Format::PcmS16leMono16000 {
            return Err(Status::unimplemented("Unsupported version or audio format"));
        }
        if open.profile != self.0.profile {
            return Err(Status::failed_precondition("Profile changed"));
        }
        if !*self.0.available.borrow() {
            return Err(model());
        }
        let mut permit = Gate::acquire(&self.0.gate)?;
        let (events, rx) = mpsc::channel(64);
        emit(&events, Change::Phase(Phase::Starting.into()))?;
        let service = self.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = service.0.shutdown.cancelled() => return,
                _ = events.closed() => return,
                result = service.run(input, open, &mut permit, &events) => result,
            };
            let terminal = result.map(|o| Event { change: Some(Change::Result(o)) });
            tokio::select! {
                _ = service.0.shutdown.cancelled() => {},
                _ = timeout(Duration::from_secs(5), events.send(terminal)) => {},
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn burst_upload_survives_a_cold_worker_without_losing_pieces() {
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
