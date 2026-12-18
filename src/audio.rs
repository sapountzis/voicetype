use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc as std_mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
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

/// Messages to the audio thread, from the cpal callbacks and the guard.
enum Msg {
    Samples(Vec<f32>),
    Failed(cpal::Error),
    Stop,
}

pub struct Microphone;

impl AudioSource for Microphone {
    fn start(&self) -> anyhow::Result<Recording> {
        let (msg_tx, msg_rx) = std_mpsc::sync_channel(64);
        let (frames_tx, frames_rx) = mpsc::channel(128);
        let (ready_tx, ready_rx) = std_mpsc::channel();
        let callbacks = msg_tx.clone();
        let overflow = Arc::new(AtomicBool::new(false));
        let span = tracing::Span::current();
        // The cpal stream can't move between threads, so it lives on this one.
        let thread = std::thread::Builder::new().name("audio".into()).spawn(move || {
            let _entered = span.enter();
            match open_stream(callbacks, overflow.clone()) {
                Ok(stream) => {
                    let _ = ready_tx.send(Ok(()));
                    if let Err(e) = record(&msg_rx, &frames_tx, &overflow) {
                        tracing::warn!(
                            event = "audio.capture_failed",
                            device_error = e.is::<cpal::Error>(),
                            callback_overflow = overflow.load(Ordering::Acquire)
                        );
                        let _ = frames_tx.try_send(Err(e));
                    }
                    drop(stream);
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

fn open_stream(tx: std_mpsc::SyncSender<Msg>, overflow: Arc<AtomicBool>) -> anyhow::Result<cpal::Stream> {
    let device = cpal::default_host().default_input_device().ok_or(cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable))?;
    let config = cpal::StreamConfig { channels: 1, sample_rate: SAMPLE_RATE, buffer_size: cpal::BufferSize::Default };
    let errors = tx.clone();
    let failed = overflow.clone();
    let stream = device.build_input_stream::<f32, _, _>(
        config,
        move |data, _| {
            if tx.try_send(Msg::Samples(data.to_vec())).is_err() {
                overflow.store(true, Ordering::Release);
            }
        },
        move |e| {
            if errors.try_send(Msg::Failed(e)).is_err() {
                failed.store(true, Ordering::Release);
            }
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// Dropping it stops the thread and waits for it, so the device is released before the next capture.
struct Guard {
    stop: std_mpsc::SyncSender<Msg>,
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

fn record(rx: &std_mpsc::Receiver<Msg>, frames: &mpsc::Sender<anyhow::Result<Frame>>, overflow: &AtomicBool) -> anyhow::Result<()> {
    let mut framer = Framer::default();
    // Only this thread sends frames. Reserve the last slot for a terminal error.
    let send = |frame| {
        anyhow::ensure!(frames.capacity() > 1, "Microphone frame queue full");
        frames.try_send(Ok(frame)).map_err(|_| anyhow::anyhow!("Recording ended"))
    };
    while let Ok(msg) = rx.recv() {
        anyhow::ensure!(!overflow.load(Ordering::Acquire), "Microphone callback queue full");
        match msg {
            Msg::Samples(samples) => {
                for frame in framer.push(&samples) {
                    send(frame)?
                }
            }
            Msg::Failed(e) => return Err(e.into()),
            Msg::Stop => break,
        }
    }
    if let Some(frame) = framer.finish() {
        send(frame)?;
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    fn run(msgs: Vec<Msg>) -> Vec<anyhow::Result<Frame>> {
        let (tx, rx) = std_mpsc::channel();
        for m in msgs {
            tx.send(m).unwrap();
        }
        let (ftx, mut frx) = mpsc::channel(16);
        if let Err(e) = record(&rx, &ftx, &AtomicBool::new(false)) {
            ftx.try_send(Err(e)).unwrap();
        }
        let mut out = vec![];
        while let Ok(f) = frx.try_recv() {
            out.push(f);
        }
        out
    }

    fn ramp(n: usize, from: usize) -> Vec<f32> {
        (from..from + n).map(|i| i as f32 / 10_000.0).collect()
    }

    #[test]
    fn samples_are_cut_into_frames_and_the_last_one_is_padded() {
        let frames = run(vec![Msg::Samples(ramp(700, 0)), Msg::Samples(ramp(400, 700)), Msg::Stop]);
        let frames: Vec<Frame> = frames.into_iter().map(Result::unwrap).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1][0], 512.0 / 10_000.0);
        assert_eq!(frames[2][1100 - 1024 - 1], 1099.0 / 10_000.0);
        assert_eq!(frames[2][1100 - 1024], 0.0, "padding");
    }

    #[test]
    fn overflow_reports_failure_instead_of_truncating() {
        let frames = run(vec![Msg::Samples(ramp(FRAME_LEN * 20, 0)), Msg::Stop]);
        assert!(frames.last().unwrap().is_err());
    }

    #[test]
    fn a_device_error_becomes_an_error_item() {
        let frames = run(vec![Msg::Samples(ramp(600, 0)), Msg::Failed(cpal::ErrorKind::DeviceNotAvailable.into()), Msg::Stop]);
        assert!(frames[0].is_ok());
        assert!(frames.last().unwrap().is_err());
    }
}
