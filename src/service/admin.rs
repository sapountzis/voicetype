use std::pin::Pin;

use super::management::{management_server::Management, *};
use super::{Service, storage};
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};
use tonic::{Request, Response, Status};

impl Service {
    fn report(&self, revision: u64) -> StatusReport {
        use std::sync::atomic::Ordering::Relaxed;
        let counts = &self.0.store.counts;
        StatusReport {
            pending: counts.pending.load(Relaxed),
            dropped: counts.dropped.load(Relaxed),
            failed: counts.failed.load(Relaxed),
            revision,
            busy: self.0.gate.lock().unwrap().busy(),
            ready: *self.0.available.borrow(),
            profile: self.0.profile.clone(),
        }
    }

    fn pause(&self) -> Result<(), Status> {
        let mut gate = self.0.gate.lock().unwrap();
        if gate.busy() || gate.draining {
            return Err(Status::failed_precondition("Finish current dictations first"));
        }
        gate.draining = true;
        Ok(())
    }
}

#[tonic::async_trait]
impl Management for Service {
    type WatchStream = Pin<Box<dyn Stream<Item = Result<StatusReport, Status>> + Send>>;

    async fn status(&self, _: Request<Empty>) -> Result<Response<StatusReport>, Status> {
        let revision = *self.0.revision.borrow();
        Ok(Response::new(self.report(revision)))
    }

    async fn watch(&self, _: Request<Empty>) -> Result<Response<Self::WatchStream>, Status> {
        let service = self.clone();
        Ok(Response::new(Box::pin(WatchStream::new(self.0.revision.subscribe()).map(move |revision| Ok(service.report(revision))))))
    }

    async fn list(&self, request: Request<Page>) -> Result<Response<Entries>, Status> {
        let entries = self
            .0
            .store
            .list(request.into_inner().before)
            .await?
            .into_iter()
            .map(|e| Entry { id: e.id, time: e.time, text: e.text, duration_ms: e.duration_ms, desktop: e.desktop })
            .collect();
        Ok(Response::new(Entries { entries }))
    }

    async fn delete(&self, request: Request<EntryId>) -> Result<Response<Empty>, Status> {
        self.0.store.delete(request.into_inner().id).await?;
        Ok(Response::new(Empty {}))
    }

    async fn read_vocabulary(&self, _: Request<Empty>) -> Result<Response<Vocabulary>, Status> {
        let content = self.read_words().await?;
        Ok(Response::new(Vocabulary { content }))
    }

    async fn write_vocabulary(&self, request: Request<Vocabulary>) -> Result<Response<Empty>, Status> {
        let _guard = self.0.vocabulary_io.lock().await;
        let path = self.0.paths.vocabulary.clone();
        let content = request.into_inner().content;
        let words = crate::vocabulary::parse(&content);
        tokio::task::spawn_blocking(move || {
            let temp = path.with_extension(uuid::Uuid::new_v4().to_string());
            std::fs::write(&temp, content)?;
            std::fs::rename(&temp, path)
        })
        .await
        .map_err(storage)?
        .map_err(storage)?;
        self.0.vocabulary.send_replace(words);
        self.changed();
        Ok(Response::new(Empty {}))
    }

    async fn restart(&self, _: Request<Empty>) -> Result<Response<Empty>, Status> {
        self.pause()?;
        let service = self.clone();
        tokio::spawn(async move {
            service.0.model.unload().await;
            service.0.gate.lock().unwrap().draining = false;
        })
        .await
        .map_err(storage)?;
        Ok(Response::new(Empty {}))
    }

    async fn drain(&self, _: Request<Empty>) -> Result<Response<Empty>, Status> {
        self.pause()?;
        let service = self.clone();
        tokio::spawn(async move {
            if let Err(e) = service.0.store.flush().await {
                service.0.gate.lock().unwrap().draining = false;
                return Err(e);
            }
            service.0.available.send_replace(false);
            service.0.shutdown.cancel();
            Ok(())
        })
        .await
        .map_err(storage)??;
        Ok(Response::new(Empty {}))
    }
}
