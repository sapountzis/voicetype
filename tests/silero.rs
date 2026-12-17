//! Needs vendor/ from ./setup.

use std::path::Path;

use voicetype::dictation::ports::{FRAME_LEN, Frame, SAMPLE_RATE};
use voicetype::dictation::segmenter::{Segmenter, detector};

fn vendor(file: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor").join(file)
}

fn jfk() -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jfk.wav");
    hound::WavReader::open(path).unwrap().samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * SAMPLE_RATE as f32) as usize]
}

/// Each piece's length in seconds.
fn pieces(samples: &[f32]) -> Vec<f32> {
    let mut vad = detector(&vendor("onnxruntime/libonnxruntime.so.1.22.0"), &vendor("silero/silero_vad-6.3.onnx")).unwrap();
    let mut seg = Segmenter::new();
    let mut out = vec![];
    for chunk in samples.chunks(FRAME_LEN) {
        let mut frame: Frame = [0.0; FRAME_LEN];
        frame[..chunk.len()].copy_from_slice(chunk);
        out.extend(seg.push(&frame, vad(&frame).unwrap()));
    }
    out.extend(seg.finish());
    out.iter().map(|p| p.len() as f32 / SAMPLE_RATE as f32).collect()
}

#[test]
fn speech_is_kept_whole() {
    let speech = jfk();
    let p = pieces(&speech);
    let kept: f32 = p.iter().sum();
    assert!(!p.is_empty());
    // the clip is 11 s of speech with short breaths; nearly all of it is kept
    assert!(kept > 9.0, "kept only {kept:.1} s of 11 s: {p:?}");
}

#[test]
fn silence_only_gives_no_piece() {
    assert!(pieces(&silence(5.0)).is_empty());
}

#[test]
fn a_long_pause_splits_and_its_audio_is_kept() {
    let speech = jfk();
    let samples = [speech.clone(), silence(4.0), speech].concat();
    let p = pieces(&samples);
    let kept: f32 = p.iter().sum();
    assert!(p.len() >= 2, "{p:?}");
    // everything from the first word to the last: 11 s + 4 s + 11 s, less the clip's own lead-in and tail
    assert!(kept > 25.0, "kept {kept:.1} s: {p:?}");
}

#[test]
fn quiet_speech_after_a_long_pause_is_kept() {
    let speech = jfk();
    let quiet: Vec<f32> = speech.iter().map(|s| s * 0.056).collect(); // -25 dB
    let p = pieces(&[speech, silence(3.0), quiet].concat());
    let kept: f32 = p.iter().sum();
    assert!(p.len() >= 2, "{p:?}");
    assert!(kept > 24.0, "kept {kept:.1} s of 25 s: {p:?}");
}

#[test]
fn continuous_speech_is_cut_into_pieces_of_at_most_30_s() {
    let speech = jfk();
    let samples = [speech.clone(), speech.clone(), speech.clone(), speech].concat();
    let p = pieces(&samples);
    assert!(p.iter().all(|&s| s <= 30.0), "{p:?}");
    assert!(p.iter().sum::<f32>() > 36.0, "{p:?}");
}
