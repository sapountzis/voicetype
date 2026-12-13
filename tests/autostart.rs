use voicetype::autostart::Autostart;

#[test]
fn turning_start_at_login_on_writes_one_file_and_off_deletes_it() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: the only test in this binary, before any other thread reads the environment
    unsafe { std::env::set_var("HOME", home.path()) };
    let file = home.path().join(".config/autostart/voicetype.desktop");
    let autostart = Autostart::new(std::path::Path::new("/x/voicetype/run.sh")).unwrap();

    assert!(!autostart.is_on().unwrap());
    autostart.set(true).unwrap();
    assert!(autostart.is_on().unwrap());
    let exec = r#"Exec=/bin/sh -c "until [ -x '/x/voicetype/run.sh' ]; do sleep 1; done; exec '/x/voicetype/run.sh'""#;
    assert!(std::fs::read_to_string(&file).unwrap().contains(exec), "waits for the drive, then starts run.sh");
    autostart.set(false).unwrap();
    assert!(!autostart.is_on().unwrap());
    assert!(!file.exists());
}
