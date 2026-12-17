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
    let (id, listener) = match (mode.as_deref().and_then(|v| v.to_str()), fds.as_slice()) {
        (Some("--activated"), [fd]) => {
            let id = profile::registration_id(&paths)?.ok_or_else(|| anyhow::anyhow!("Profile not registered"))?;
            // SAFETY: sd-notify validated LISTEN_PID, set CLOEXEC and returned
            // this single inherited descriptor. Ownership transfers exactly once.
            (id, Some(unsafe { UnixListener::from_raw_fd(*fd) }))
        }
        (Some("--private"), []) => {
            ensure!(profile::advertised(&paths)?.is_none(), "Use the registered listener");
            (uuid::Uuid::new_v4().as_bytes().to_vec(), None)
        }
        _ => anyhow::bail!("Expected socket activation or private mode"),
    };
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?.block_on(local::serve(paths, id, listener))
}
