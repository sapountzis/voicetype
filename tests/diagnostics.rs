use std::fs;
use std::process::Command;

#[test]
fn startup_failures_flush_even_when_the_log_directory_is_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    fs::create_dir(&state).unwrap();
    fs::write(state.join("runtime.toml"), "backend = 'private'").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_voicetype"));
    cmd.arg("--portable").arg(root.path()).env("VOICETYPE_LOG", "debug");

    let out = cmd.output().unwrap();
    assert!(!out.status.success());
    let dir = state.join("logs/desktop");
    let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let log = fs::read_to_string(file).unwrap();
    assert!(log.contains("runtime.options_failed") && log.contains("app.stopped"));
    assert!(!log.contains("private") && !log.contains("/tmp/"));

    fs::rename(&dir, state.join("saved")).unwrap();
    fs::write(&dir, "").unwrap();
    let out = cmd.output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("runtime.options_failed") && stderr.contains("app.stopped"));
    assert!(out.stdout.is_empty());
}
