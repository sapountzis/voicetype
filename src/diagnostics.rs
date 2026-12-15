//! Desktop log policy. Call sites supply only safe, structured fields.
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::Level;
use tracing_appender::non_blocking::{ErrorCounter, NonBlockingBuilder, WorkerGuard};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::{self, format::Writer, time::FormatTime};
use tracing_subscriber::prelude::*;

use crate::config::Paths;

/// Keep only library-defined categories. Error messages may embed paths or user input.
pub fn reason(error: &anyhow::Error) -> String {
    if let Some(e) = error.downcast_ref::<io::Error>() {
        format!("{:?}", e.kind())
    } else if let Some(e) = error.downcast_ref::<cpal::Error>() {
        format!("{:?}", e.kind())
    } else if let Some(e) = error.downcast_ref::<hound::Error>() {
        match e {
            hound::Error::IoError(e) => format!("{:?}", e.kind()),
            _ => "invalid_wav".into(),
        }
    } else if let Some(e) = error.downcast_ref::<reqwest::Error>() {
        if e.is_timeout() { "timeout" } else if e.is_decode() { "decode" } else { "request" }.into()
    } else if let Some(e) = error.downcast_ref::<rusqlite::Error>() {
        e.sqlite_error_code().map_or_else(|| "database".into(), |code| format!("{code:?}"))
    } else if error.is::<toml::de::Error>() {
        "invalid_toml".into()
    } else {
        "unknown".into()
    }
}

// Include the same launch ID on all threads, including callbacks outside the Tokio runtime.
struct Clock(String);

impl FormatTime for Clock {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        fmt::time::SystemTime.format_time(w)?;
        write!(w, " run={}", self.0)
    }
}

fn files(logs: &Path) -> anyhow::Result<RollingFileAppender> {
    let dir = logs.join("desktop");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let meta = dir.symlink_metadata()?;
    anyhow::ensure!(meta.is_dir(), "expected desktop log directory");
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("voicetype")
        .filename_suffix("log")
        .max_log_files(7)
        .build(dir)?)
}

fn subscriber(writer: impl Write + Send + 'static, level: Level) -> (impl tracing::Subscriber + Send + Sync, WorkerGuard, ErrorCounter) {
    let (writer, guard) = NonBlockingBuilder::default().buffered_lines_limit(4096).finish(writer);
    let dropped = writer.error_counter();
    let start = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let clock = Clock(format!("{}-{}", start.as_millis(), std::process::id()));
    let subscriber = tracing_subscriber::registry()
        .with(fmt::layer().with_timer(clock).with_writer(writer).with_ansi(false))
        .with(Targets::new().with_target("voicetype::", level));
    (subscriber, guard, dropped)
}

pub fn init(paths: &Paths) -> (WorkerGuard, ErrorCounter) {
    let level = match std::env::var("VOICETYPE_LOG").as_deref() {
        Ok("debug") => Level::DEBUG,
        Ok("trace") => Level::TRACE,
        _ => Level::INFO,
    };
    let writer: Box<dyn Write + Send> = match files(&paths.logs) {
        Ok(file) => Box::new(file),
        Err(_) => {
            eprintln!("Voice Type: desktop log unavailable, using stderr");
            Box::new(io::stderr())
        }
    };
    let (subscriber, guard, dropped) = subscriber(writer, level);
    if subscriber.try_init().is_err() {
        eprintln!("Voice Type: tracing already initialized");
    }
    (guard, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_rotating_log_filters_dependencies_and_flushes_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("desktop");
        fs::create_dir(&dir).unwrap();
        for day in 1..=8 {
            fs::write(dir.join(format!("voicetype.2020-01-{day:02}.log")), "").unwrap();
        }
        let (sub, guard, dropped) = subscriber(files(root.path()).unwrap(), Level::INFO);
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(target: "dependency", "private");
            tracing::debug!("private");
            tracing::info!(event = "app.stopped");
        });
        drop(guard);
        assert_eq!(dropped.dropped_lines(), 0);
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o077, 0);
        let files = fs::read_dir(dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(files.len(), 7);
        let log: String = files.iter().map(|f| fs::read_to_string(f.path()).unwrap()).collect();
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains("run=") && log.contains("app.stopped"));
        assert!(!log.contains("private"));
    }
}
