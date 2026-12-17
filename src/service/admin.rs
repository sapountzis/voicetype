use std::pin::Pin;

use super::management::{management_server::Management, *};
use super::{Service, storage};
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};
use tonic::{Request, Response, Status};

impl Service {
    fn report(&self, revision: u64) -> StatusReport {
        StatusReport {
            revision,
            busy: self.0.ledger.lock().unwrap().busy(),
            ready: *self.0.available.borrow(),
            profile: self.0.profile.clone(),
        }
    }

    fn pause(&self) -> Result<(), Status> {
        let mut ledger = self.0.ledger.lock().unwrap();
        if ledger.busy() || ledger.draining {
            return Err(Status::failed_precondition("Finish current dictations first"));
        }
        ledger.draining = true;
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
            .ledger
            .lock()
            .unwrap()
            .history
            .page(request.into_inner().before, 24)
            .map_err(storage)?
            .into_iter()
            .map(|e| Entry { id: e.id, time: e.time, text: e.text, duration_ms: e.duration_ms, desktop: e.desktop })
            .collect();
        Ok(Response::new(Entries { entries }))
    }

    async fn delete(&self, request: Request<EntryId>) -> Result<Response<Empty>, Status> {
        self.0.ledger.lock().unwrap().history.delete(request.into_inner().id).map_err(storage)?;
        self.changed();
        Ok(Response::new(Empty {}))
    }

    async fn read_vocabulary(&self, _: Request<Empty>) -> Result<Response<Vocabulary>, Status> {
        let content = match std::fs::read_to_string(&self.0.paths.vocabulary) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(storage(e)),
        };
        Ok(Response::new(Vocabulary { content }))
    }

    async fn write_vocabulary(&self, request: Request<Vocabulary>) -> Result<Response<Empty>, Status> {
        let path = &self.0.paths.vocabulary;
        let temp = path.with_extension(uuid::Uuid::new_v4().to_string());
        std::fs::write(&temp, request.into_inner().content).map_err(storage)?;
        std::fs::rename(&temp, path).map_err(storage)?;
        self.changed();
        Ok(Response::new(Empty {}))
    }

    async fn restart(&self, _: Request<Empty>) -> Result<Response<Empty>, Status> {
        self.pause()?;
        let service = self.clone();
        tokio::spawn(async move {
            service.0.model.unload().await;
            service.0.ledger.lock().unwrap().draining = false;
        })
        .await
        .map_err(storage)?;
        Ok(Response::new(Empty {}))
    }

    async fn drain(&self, _: Request<Empty>) -> Result<Response<Empty>, Status> {
        self.pause()?;
        self.0.available.send_replace(false);
        self.0.shutdown.cancel();
        Ok(Response::new(Empty {}))
    }
}
