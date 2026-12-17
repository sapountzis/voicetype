use std::path::Path;

use voicetype::asr::Asr;
use voicetype::dictation::ports::{TranscribeError, Transcriber};

fn jfk() -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jfk.wav");
    hound::WavReader::open(path).unwrap().samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

#[tokio::test]
async fn a_missing_socket_is_server_unreachable() {
    let r = Asr::new(&tempfile::tempdir().unwrap().path().join("missing.sock")).transcribe(&[0.0; 1600], &[]).await;
    assert!(matches!(r, Err(TranscribeError::ServerUnreachable)), "{r:?}");
}

#[tokio::test]
#[ignore = "needs inference/serve.sh running"]
async fn transcribes_speech_with_the_running_server() {
    let text = Asr::new(Path::new(&std::env::var("ASR_SOCKET").unwrap())).transcribe(&jfk(), &["Americans".into()]).await.unwrap();
    assert!(text.to_lowercase().contains("ask not what your country can do for you"), "{text}");
}

#[tokio::test]
#[ignore = "needs inference/serve.sh running"]
async fn pieces_are_as_accurate_as_one_pass() {
    use voicetype::dictation::ports::{FRAME_LEN, Frame};
    use voicetype::dictation::segmenter::{Segmenter, detector};
    use voicetype::dictation::transcript;

    let speech = jfk();
    let samples = [speech.clone(), vec![0.0; 32_000], speech].concat();
    let asr = Asr::new(Path::new(&std::env::var("ASR_SOCKET").unwrap()));
    let whole = asr.transcribe(&samples, &[]).await.unwrap();

    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor");
    let mut vad = detector(&vendor.join("onnxruntime/libonnxruntime.so.1.22.0"), &vendor.join("silero/silero_vad-6.3.onnx")).unwrap();
    let mut seg = Segmenter::new();
    let mut pieces = vec![];
    for chunk in samples.chunks(FRAME_LEN) {
        let mut frame: Frame = [0.0; FRAME_LEN];
        frame[..chunk.len()].copy_from_slice(chunk);
        pieces.extend(seg.push(&frame, vad(&frame).unwrap()));
    }
    pieces.extend(seg.finish());
    let mut texts = vec![];
    for p in &pieces {
        texts.push(asr.transcribe(p, &[]).await.unwrap());
    }
    let joined = transcript::join(&texts);

    let words = |s: &str| -> Vec<String> {
        s.to_lowercase().split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).collect()
    };
    println!("pieces: {}\nwhole:  {whole}\njoined: {joined}", pieces.len());
    assert_eq!(words(&joined), words(&whole));
}
