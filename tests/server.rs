//! Exercise the real process supervisor with a disposable Unix HTTP worker.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use tokio::time::timeout;
use voicetype::config::Paths;
use voicetype::server::{Model, State};

struct Fixture {
    home: tempfile::TempDir,
    model: Model,
}

fn script(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

impl Fixture {
    fn new(gpu: bool, behavior: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(home.path().into())).unwrap();
        let inference = home.path().join("inference");
        script(&inference.join("vendor/cpu/llama-server"), "#!/bin/sh\nexit 0\n");
        if gpu {
            script(&inference.join("vendor/vulkan/llama-server"), "#!/bin/sh\necho Vulkan0\n");
        }
        script(
            &inference.join("serve.sh"),
            &format!(
                r#"#!/bin/bash
cd "$(dirname "$0")"
echo "$1 $$" >> attempts
{behavior}
exec python3 -I - "$4" <<'PY'
import http.server, socketserver, sys
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
    def log_message(self, *args):
        pass
socketserver.UnixStreamServer(sys.argv[1], Handler).serve_forever()
PY
"#
            ),
        );
        let model = Model::new(paths, home.path().join("private.sock"));
        Self { home, model }
    }

    fn attempts(&self) -> String {
        fs::read_to_string(self.home.path().join("inference/attempts")).unwrap()
    }
    fn pid(&self) -> u32 {
        self.attempts().split_whitespace().last().unwrap().parse().unwrap()
    }
}

async fn wait(rx: &mut tokio::sync::watch::Receiver<State>, expected: State) {
    timeout(Duration::from_secs(8), rx.wait_for(|s| *s == expected)).await.unwrap().unwrap();
}

#[tokio::test]
async fn simultaneous_recordings_share_one_worker_and_recover_after_a_crash() {
    let f = Fixture::new(false, "");
    let (mut first, mut second) = tokio::join!(f.model.acquire(), f.model.acquire());
    wait(&mut first, State::Ready).await;
    wait(&mut second, State::Ready).await;
    assert_eq!(f.attempts().lines().count(), 1);
    let pid = f.pid();
    assert!(std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status().unwrap().success());
    wait(&mut first, State::Failed).await;
    wait(&mut second, State::Failed).await;
    let mut fresh = f.model.acquire().await;
    wait(&mut fresh, State::Ready).await;
    assert_ne!(f.pid(), pid);
    assert_eq!(f.attempts().lines().count(), 2);
    f.model.unload().await;
    assert!(!Path::new(&format!("/proc/{}", f.pid())).exists());
}

#[tokio::test]
async fn failed_gpu_start_retries_on_cpu_only_in_automatic_mode() {
    let f = Fixture::new(true, r#"if [ "$1" = vulkan ]; then exit 1; fi"#);
    let mut lease = f.model.acquire().await;
    wait(&mut lease, State::Ready).await;
    let attempts = f.attempts();
    assert!(attempts.starts_with("vulkan ") && attempts.contains("\ncpu "));
    f.model.unload().await;
    fs::create_dir_all(f.home.path().join("state")).unwrap();
    fs::write(f.home.path().join("state/runtime.toml"), "backend = 'vulkan'").unwrap();
    let mut explicit = f.model.acquire().await;
    wait(&mut explicit, State::Failed).await;
    assert_eq!(f.attempts().lines().count(), 3);
    f.model.unload().await;
}

#[tokio::test]
async fn a_failed_start_releases_every_waiter() {
    let f = Fixture::new(false, "exit 1");
    let (mut a, mut b) = tokio::join!(f.model.acquire(), f.model.acquire());
    wait(&mut a, State::Failed).await;
    wait(&mut b, State::Failed).await;
    assert_eq!(f.attempts().lines().count(), 1);
    f.model.unload().await;
}
