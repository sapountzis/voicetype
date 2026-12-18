use anyhow::{Result, ensure};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixListener;
use voicetype::{
    config::Paths,
    service::{local, profile},
};

fn main() -> std::process::ExitCode {
    if run().is_err() {
        eprintln!("Voice Type service could not start. Check the user socket and run voicetype doctor.");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn run() -> Result<()> {
    // Read activation variables before starting any threads.
    let fds: Vec<_> = sd_notify::listen_fds()?.collect();
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let portable = args.next().map(Into::into);
    ensure!(args.next().is_none(), "Unexpected service arguments");
    let paths = Paths::resolve(portable)?;
    ensure!(mode.as_deref() == Some(std::ffi::OsStr::new("--activated")), "Expected socket activation");
    let [fd] = fds.as_slice() else { anyhow::bail!("Expected one listener") };
    let id = profile::registration_id(&paths)?.ok_or_else(|| anyhow::anyhow!("Profile not registered"))?;
    // SAFETY: sd-notify validated LISTEN_PID and set CLOEXEC. Transfer ownership once.
    let listener = unsafe { UnixListener::from_raw_fd(*fd) };
    let (writer, _guard) = tracing_appender::non_blocking(std::io::stderr());
    tracing_subscriber::fmt().with_writer(writer).with_ansi(false).with_max_level(tracing::Level::INFO).init();
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?.block_on(local::serve(paths, id, listener))
}
