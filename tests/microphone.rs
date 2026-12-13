//! Manual: ./cargo.sh test --test microphone -- --ignored

use std::time::Duration;

use voicetype::audio::Microphone;
use voicetype::dictation::ports::AudioSource;

#[test]
#[ignore = "needs the real microphone"]
fn the_default_device_records_16_khz_mono_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("last.wav");
    let mut rec = Microphone { path: path.clone() }.start().expect("microphone opens at 16 kHz mono");
    std::thread::sleep(Duration::from_secs(1));
    drop(rec.guard);
    let mut frames = 0;
    while let Ok(f) = rec.frames.try_recv() {
        f.unwrap();
        frames += 1;
    }
    // 1 s is 31 frames; allow for device start-up
    assert!((25..=40).contains(&frames), "{frames} frames");
    let wav = hound::WavReader::open(&path).unwrap();
    assert_eq!(wav.spec().sample_rate, 16_000);
    assert_eq!(wav.spec().channels, 1);
}
