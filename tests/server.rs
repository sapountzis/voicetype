use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use voicetype::dictation::ports::{Command, ServerRequest};
use voicetype::server::{Server, supervise};

struct Fake {
    dir: tempfile::TempDir,
    port: u16,
}

impl Fake {
    /// `body` runs in the script before the HTTP server starts. `loaded` picks the reported status.
    fn new(body: &str, loaded: bool) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let status = if loaded { "loaded" } else { "loading" };
        std::fs::create_dir_all(dir.path().join("www/v1")).unwrap();
        std::fs::write(
            dir.path().join("www/v1/models"),
            format!(r#"{{"data":[{{"id":"asr","status":{{"value":"{status}"}}}}]}}"#),
        )
        .unwrap();
        let script = dir.path().join("serve.sh");
        std::fs::write(
            &script,
            format!(
                "#!/usr/bin/env bash\necho $$ >> {pids}\n{body}\nexec python3 -I -m http.server {port} --bind 127.0.0.1 --directory {www}\n",
                pids = dir.path().join("pids").display(),
                www = dir.path().join("www").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        Fake { dir, port }
    }

    fn server(&self, load_timeout: Duration) -> Server {
        Server {
            script: self.dir.path().join("serve.sh"),
            models: self.dir.path().into(),
            cache: self.dir.path().into(),
            backend: voicetype::provision::Backend::Cpu,
            fallback: false,
            address: format!("127.0.0.1:{}", self.port),
            log: self.dir.path().join("server.log"),
            load_timeout,
            poll: Duration::from_millis(100),
        }
    }

    fn pids(&self) -> Vec<i32> {
        std::fs::read_to_string(self.dir.path().join("pids"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.parse().unwrap())
            .collect()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

fn alive(pid: i32) -> bool {
    // a zombie still has a /proc entry; its state is Z
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.split_whitespace().nth(2).is_some_and(|st| st == "Z"))
}

fn pid_in(path: &Path) -> i32 {
    std::fs::read_to_string(path).unwrap().trim().parse().unwrap()
}

struct Running {
    requests: mpsc::UnboundedSender<ServerRequest>,
    commands: mpsc::UnboundedReceiver<Command>,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

fn start(server: Server) -> Running {
    let (requests, req_rx) = mpsc::unbounded_channel();
    let (cmd_tx, commands) = mpsc::unbounded_channel();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(supervise(server, req_rx, cmd_tx, shutdown.clone()));
    Running { requests, commands, shutdown, task }
}

impl Running {
    async fn next(&mut self) -> String {
        let c = timeout(Duration::from_secs(10), self.commands.recv()).await.expect("no command").unwrap();
        format!("{c:?}")
    }

    async fn quiet(&mut self, d: Duration) {
        if let Ok(Some(c)) = timeout(d, self.commands.recv()).await {
            panic!("unexpected {c:?}");
        }
    }

    async fn quit(self) {
        self.shutdown.cancel();
        timeout(Duration::from_secs(10), self.task).await.expect("supervisor did not stop").unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_ready_once_asr_is_loaded() {
    let fake = Fake::new("", true);
    let mut s = start(fake.server(Duration::from_secs(10)));
    assert_eq!(s.next().await, "ServerReady");
    s.quiet(Duration::from_millis(400)).await;
    s.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_an_exit_by_itself() {
    let fake = Fake::new("sleep 0.3; exit 3", true);
    let mut s = start(fake.server(Duration::from_secs(10)));
    assert_eq!(s.next().await, "ServerExited");
    s.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_stops_the_group_and_starts_again_without_reporting_the_exit() {
    let fake = Fake::new(&format!("sleep 300 & echo $! > {}", "$(dirname $0)/child"), true);
    let mut s = start(fake.server(Duration::from_secs(10)));
    assert_eq!(s.next().await, "ServerReady");
    let first = fake.pids()[0];
    let child = pid_in(&fake.path("child"));
    s.requests.send(ServerRequest::Restart).unwrap();
    assert_eq!(s.next().await, "ServerReady");
    assert!(!alive(first), "old server still running");
    assert!(!alive(child), "old server's child still running");
    assert_eq!(fake.pids().len(), 2);
    s.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_that_never_finishes_is_killed_and_reported() {
    let fake = Fake::new("", false);
    let mut s = start(fake.server(Duration::from_millis(800)));
    assert_eq!(s.next().await, "ServerExited");
    assert!(!alive(fake.pids()[0]));
    s.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_stops_the_whole_group() {
    let fake = Fake::new(&format!("sleep 300 & echo $! > {}", "$(dirname $0)/child"), true);
    let mut s = start(fake.server(Duration::from_secs(10)));
    assert_eq!(s.next().await, "ServerReady");
    let pid = fake.pids()[0];
    let child = pid_in(&fake.path("child"));
    s.quit().await;
    assert!(!alive(pid));
    assert!(!alive(child));
    assert!(std::fs::read_to_string(fake.path("server.log")).unwrap().contains("GET /v1/models"), "output goes to the log");
}

#[tokio::test(flavor = "multi_thread")]
async fn retries_failed_gpu_start_on_cpu() {
    let fake = Fake::new(r#"if [ "$1" = vulkan ]; then exit 1; fi"#, true);
    let mut server = fake.server(Duration::from_secs(10));
    server.backend = voicetype::provision::Backend::Vulkan;
    server.fallback = true;
    let mut running = start(server);
    assert_eq!(running.next().await, "ServerReady");
    assert_eq!(fake.pids().len(), 2);
    running.quit().await;
}
