//! Transcription through the llama.cpp server's OpenAI-compatible chat API, model "asr".

use std::io::Cursor;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use serde_json::{Value, json};

use crate::dictation::ports::{SAMPLE_RATE, TranscribeError, Transcriber};

pub struct Asr {
    client: reqwest::Client,
}

impl Asr {
    pub fn new(socket: &std::path::Path) -> Self {
        let client = reqwest::Client::builder()
            .unix_socket(socket)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(120))
            .build()
            .expect("http client");
        Asr { client }
    }
}

#[async_trait]
impl Transcriber for Asr {
    async fn transcribe(&self, samples: &[f32], vocabulary: &[String]) -> Result<String, TranscribeError> {
        let failed = |e: anyhow::Error| TranscribeError::Failed(e);
        let response = self
            .client
            .post("http://localhost/v1/chat/completions")
            .json(&body(samples, vocabulary))
            .send()
            .await
            .map_err(|e| if e.is_connect() || e.is_request() { TranscribeError::ServerUnreachable } else { failed(e.into()) })?;
        let status = response.status();
        if !status.is_success() {
            return Err(TranscribeError::Http(status.as_u16()));
        }
        let reply: Value = response.json().await.map_err(|e| failed(e.into()))?;
        text(&reply).map(String::from).ok_or_else(|| failed(anyhow::anyhow!("no text in reply")))
    }
}

/// 16-bit PCM WAV, 16 kHz mono.
fn wav(samples: &[f32]) -> Vec<u8> {
    let spec = hound::WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut out = Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).expect("wav header");
    for &s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).expect("in-memory write");
    }
    w.finalize().expect("in-memory write");
    out.into_inner()
}

fn body(samples: &[f32], vocabulary: &[String]) -> Value {
    let audio = base64::engine::general_purpose::STANDARD.encode(wav(samples));
    let mut messages = Vec::new();
    if !vocabulary.is_empty() {
        messages.push(json!({"role": "system", "content": vocabulary.join(", ")}));
    }
    messages.push(json!({"role": "user", "content": [{"type": "input_audio", "input_audio": {"data": audio, "format": "wav"}}]}));
    json!({"model": "asr", "temperature": 0, "messages": messages})
}

fn text(reply: &Value) -> Option<&str> {
    reply["choices"][0]["message"]["content"].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_the_audio_and_the_vocabulary() {
        let samples = vec![0.5f32; 1600];
        let b = body(&samples, &["Tauri".into(), "llama.cpp".into()]);
        assert_eq!(b["model"], "asr");
        assert_eq!(b["temperature"], 0);
        assert_eq!(b["messages"][0], json!({"role": "system", "content": "Tauri, llama.cpp"}));
        let audio = &b["messages"][1]["content"][0];
        assert_eq!(audio["type"], "input_audio");
        assert_eq!(audio["input_audio"]["format"], "wav");
        let bytes = base64::engine::general_purpose::STANDARD.decode(audio["input_audio"]["data"].as_str().unwrap()).unwrap();
        let reader = hound::WavReader::new(Cursor::new(bytes)).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.len(), 1600);
    }

    #[test]
    fn no_vocabulary_sends_no_system_message() {
        let b = body(&[0.0; 10], &[]);
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["messages"][0]["role"], "user");
    }

    #[test]
    fn reads_the_text_from_the_reply() {
        let reply = json!({"choices": [{"message": {"role": "assistant", "content": "Hello there."}}]});
        assert_eq!(text(&reply), Some("Hello there."));
        assert_eq!(text(&json!({"error": "x"})), None);
    }
}
