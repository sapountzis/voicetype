use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use tokio::sync::mpsc;

use crate::dictation::ports::{AudioSource, FRAME_LEN, Frame, Recording, SAMPLE_RATE};

/// Play independently of the indicator, which can process queued events after recording ends.
pub fn recording_sound(start: bool) {
    let requested = Instant::now();
    tokio::task::spawn_blocking(move || {
        let Some(device) = cpal::default_host().default_output_device() else { return };
        let config = cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: cpal::BufferSize::Fixed(1024) };
        let (first, second) = if start { (660.0, 880.0) } else { (880.0, 660.0) };
        let mut frame = 0;
        let stream = device.build_output_stream::<f32, _, _>(
            config,
            move |data, _| {
                for stereo in data.chunks_exact_mut(2) {
                    let t = frame as f32 / 48_000.0;
                    stereo.fill(note(first, t) + note(second, t - 0.06));
                    frame += 1;
                }
            },
            |_| {},
            None,
        );
        let Ok(stream) = stream else { return };
        if requested.elapsed() < Duration::from_millis(150) && stream.play().is_ok() {
            // Keep the stream alive for the 160 ms chime and the output buffers.
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

fn note(hz: f32, t: f32) -> f32 {
    if !(0.0..0.1).contains(&t) {
        return 0.0;
    }
    let gain = if t < 0.01 { 12.0 * t } else { 0.12 * (0.0001_f32 / 0.12).powf((t - 0.01) / 0.08) };
    gain * (std::f32::consts::TAU * hz * t).sin()
}

const SPEC: WavSpec = WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 32, sample_format: SampleFormat::Float };

type Writer = WavWriter<std::io::BufWriter<std::fs::File>>;

/// Messages to the audio thread, from the cpal callbacks and the guard.
enum Msg {
    Samples(Vec<f32>),
    Failed(cpal::Error),
    Stop,
}

/// Every recording is also written to `path`.
pub struct Microphone {
    pub path: PathBuf,
}

impl AudioSource for Microphone {
    fn start(&self) -> anyhow::Result<Recording> {
        let (msg_tx, msg_rx) = std_mpsc::channel();
        let (frames_tx, frames_rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = std_mpsc::channel();
        let callbacks = msg_tx.clone();
        let path = self.path.clone();
        let span = tracing::Span::current();
        // The cpal stream can't move between threads, so it lives on this one.
        let thread = std::thread::Builder::new().name("audio".into()).spawn(move || {
            let _entered = span.enter();
            let opened = open_stream(callbacks).and_then(|s| Ok((s, WavWriter::create(&path, SPEC)?)));
            match opened {
                Ok((stream, writer)) => {
                    let _ = ready_tx.send(Ok(()));
                    let writer = record(&msg_rx, &frames_tx, writer);
                    drop(stream);
                    if writer.finalize().is_err() {
                        tracing::warn!(event = "recording.file_failed", stage = "finalize");
                    }
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })?;
        ready_rx.recv()??;
        Ok(Recording { frames: frames_rx, guard: Box::new(Guard { stop: msg_tx, thread: Some(thread) }) })
    }
}

fn open_stream(tx: std_mpsc::Sender<Msg>) -> anyhow::Result<cpal::Stream> {
    let device = cpal::default_host().default_input_device().ok_or(cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable))?;
    let config = cpal::StreamConfig { channels: 1, sample_rate: SAMPLE_RATE, buffer_size: cpal::BufferSize::Default };
    let errors = tx.clone();
    let stream = device.build_input_stream::<f32, _, _>(
        config,
        move |data, _| {
            let _ = tx.send(Msg::Samples(data.to_vec()));
        },
        move |e| {
            let _ = errors.send(Msg::Failed(e));
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// Dropping it stops the thread and waits for it, so the stream is closed and last.wav complete on return.
struct Guard {
    stop: std_mpsc::Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.stop.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn record(rx: &std_mpsc::Receiver<Msg>, frames: &mpsc::UnboundedSender<anyhow::Result<Frame>>, mut writer: Writer) -> Writer {
    let mut framer = Framer::default();
    let mut write_failed = false;
    let mut source_failed = false;
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Samples(samples) => {
                for &s in &samples {
                    if !write_failed && writer.write_sample(s).is_err() {
                        tracing::warn!(event = "recording.file_failed", stage = "write");
                        write_failed = true;
                    }
                }
                if !source_failed {
                    for f in framer.push(&samples) {
                        let _ = frames.send(Ok(f));
                    }
                }
            }
            Msg::Failed(e) => {
                source_failed = true;
                let _ = frames.send(Err(anyhow::anyhow!(e)));
            }
            Msg::Stop => break,
        }
    }
    if !source_failed && let Some(f) = framer.finish() {
        let _ = frames.send(Ok(f));
    }
    writer
}

/// The last, partial frame is padded with silence.
#[derive(Default)]
struct Framer {
    partial: Vec<f32>,
}

impl Framer {
    fn push(&mut self, samples: &[f32]) -> Vec<Frame> {
        self.partial.extend_from_slice(samples);
        let (chunks, _) = self.partial.as_chunks::<FRAME_LEN>();
        let frames: Vec<Frame> = chunks.to_vec();
        self.partial.drain(..frames.len() * FRAME_LEN);
        frames
    }

    fn finish(self) -> Option<Frame> {
        (!self.partial.is_empty()).then(|| {
            let mut f = [0.0; FRAME_LEN];
            f[..self.partial.len()].copy_from_slice(&self.partial);
            f
        })
    }
}

pub struct LastRecording {
    pub path: PathBuf,
}

impl AudioSource for LastRecording {
    fn start(&self) -> anyhow::Result<Recording> {
        let samples: Vec<f32> = WavReader::open(&self.path)?.samples::<f32>().collect::<Result<_, _>>()?;
        let mut framer = Framer::default();
        let (tx, rx) = mpsc::unbounded_channel();
        for f in framer.push(&samples).into_iter().chain(framer.finish()) {
            let _ = tx.send(Ok(f));
        }
        Ok(Recording { frames: rx, guard: Box::new(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn collect(mut rx: mpsc::UnboundedReceiver<anyhow::Result<Frame>>) -> Vec<anyhow::Result<Frame>> {
        let mut out = vec![];
        while let Ok(f) = rx.try_recv() {
            out.push(f);
        }
        out
    }

    fn run(msgs: Vec<Msg>, path: &Path) -> Vec<anyhow::Result<Frame>> {
        let (tx, rx) = std_mpsc::channel();
        for m in msgs {
            tx.send(m).unwrap();
        }
        let (ftx, frx) = mpsc::unbounded_channel();
        record(&rx, &ftx, WavWriter::create(path, SPEC).unwrap()).finalize().unwrap();
        drop(ftx);
        collect(frx)
    }

    fn ramp(n: usize, from: usize) -> Vec<f32> {
        (from..from + n).map(|i| i as f32 / 10_000.0).collect()
    }

    #[test]
    fn samples_are_cut_into_frames_and_the_last_one_is_padded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("last.wav");
        let frames = run(vec![Msg::Samples(ramp(700, 0)), Msg::Samples(ramp(400, 700)), Msg::Stop], &path);
        let frames: Vec<Frame> = frames.into_iter().map(Result::unwrap).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1][0], 512.0 / 10_000.0);
        assert_eq!(frames[2][1100 - 1024 - 1], 1099.0 / 10_000.0);
        assert_eq!(frames[2][1100 - 1024], 0.0, "padding");
    }

    #[test]
    fn last_recording_plays_back_the_same_frames() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("last.wav");
        let recorded: Vec<Frame> =
            run(vec![Msg::Samples(ramp(1500, 0)), Msg::Stop], &path).into_iter().map(Result::unwrap).collect();
        let played = collect(LastRecording { path: path.clone() }.start().unwrap().frames);
        let played: Vec<Frame> = played.into_iter().map(Result::unwrap).collect();
        assert_eq!(played, recorded);
    }

    #[test]
    fn a_device_error_becomes_an_error_item() {
        let dir = tempfile::tempdir().unwrap();
        let frames = run(vec![Msg::Samples(ramp(600, 0)), Msg::Failed(cpal::ErrorKind::DeviceNotAvailable.into()), Msg::Stop], &dir.path().join("a.wav"));
        assert!(frames[0].is_ok());
        assert!(frames.last().unwrap().is_err());
    }

    #[test]
    fn no_last_recording_fails_to_start() {
        assert!(LastRecording { path: "/nonexistent/last.wav".into() }.start().is_err());
    }
}
