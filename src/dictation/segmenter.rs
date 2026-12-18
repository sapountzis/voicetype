//! From the first sound that may be speech to stop, no audio is dropped: a pause only decides where a piece ends.
//! A piece with no confident speech is not sent, since the model would answer it with a stray "um".

use std::path::Path;

use ort::session::Session;
use ort::value::Tensor;

use super::ports::{FRAME_LEN, Frame, SAMPLE_RATE};

/// Speech probability for one frame.
pub type Vad<'a> = Box<dyn FnMut(&Frame) -> anyhow::Result<f32> + Send + 'a>;

const FRAME_MS: usize = 32;
const MAYBE: f32 = 0.15; // a frame this likely to be speech starts keeping audio
const START: f32 = 0.5; // confident speech: the pill shows live, and a piece with such a frame is sent
const CONTINUE: f32 = 0.35; // speech continues until the probability falls below this
const BEFORE: usize = 300 / FRAME_MS + 1; // 10 frames, at least 300 ms
const AFTER: usize = 500 / FRAME_MS + 1; // 16 frames, at least 500 ms
const PAUSE: usize = 2_000 / FRAME_MS + 1; // 63 frames, at least 2 s: oratory and thinking pauses stay inside a sentence
const MAX: usize = 30_000 / FRAME_MS; // 937 frames, 30 s
const LOOKBACK: usize = 5_000 / FRAME_MS; // 156 frames, 5 s

#[derive(Default)]
pub struct Segmenter {
    speaking: bool,
    /// Frames before the first sound that may be speech, at most `BEFORE`.
    before: Vec<Frame>,
    /// The piece being built, with each frame's probability. Empty only before the first sound.
    piece: Vec<(Frame, f32)>,
    /// Frames since speech last stopped, inside the piece.
    silence: usize,
}

impl Segmenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn speaking(&self) -> bool {
        self.speaking
    }

    pub fn push(&mut self, frame: &Frame, prob: f32) -> Option<Vec<f32>> {
        self.speaking = if self.speaking { prob >= CONTINUE } else { prob > START };
        if self.piece.is_empty() {
            if prob < MAYBE {
                if self.before.len() == BEFORE {
                    self.before.remove(0);
                }
                self.before.push(*frame);
                return None;
            }
            self.piece = self.before.drain(..).map(|f| (f, 0.0)).collect();
        }
        self.piece.push((*frame, prob));
        self.silence = if self.speaking { 0 } else { self.silence + 1 };

        if self.silence >= PAUSE && has_speech(&self.piece) {
            // the piece ends AFTER frames into the pause; the rest of the pause starts the next one
            let rest = self.piece.split_off(self.piece.len() - self.silence + AFTER);
            return Some(samples(&std::mem::replace(&mut self.piece, rest)));
        }
        if self.piece.len() >= MAX {
            let start = self.piece.len() - LOOKBACK;
            let cut =
                (start..self.piece.len()).min_by(|&a, &b| self.piece[a].1.total_cmp(&self.piece[b].1)).expect("lookback is not empty");
            let rest = self.piece.split_off(cut + 1);
            let done = std::mem::replace(&mut self.piece, rest);
            self.silence = self.silence.min(self.piece.len());
            return has_speech(&done).then(|| samples(&done));
        }
        None
    }

    /// The last piece, if it has speech, up to `AFTER` past its last sound.
    pub fn finish(&mut self) -> Option<Vec<f32>> {
        let mut piece = std::mem::take(&mut self.piece);
        self.silence = 0;
        if !has_speech(&piece) {
            return None;
        }
        let last = piece.iter().rposition(|&(_, p)| p >= MAYBE).expect("speech is above MAYBE");
        piece.truncate((last + 1 + AFTER).min(piece.len()));
        Some(samples(&piece))
    }
}

fn has_speech(piece: &[(Frame, f32)]) -> bool {
    piece.iter().any(|&(_, p)| p > START)
}

fn samples(piece: &[(Frame, f32)]) -> Vec<f32> {
    piece.iter().flat_map(|(f, _)| f.iter().copied()).collect()
}

/// Loads ONNX Runtime once. Each frame goes in with the last 64 samples of the one before, as the model
/// expects; without them its probabilities are much weaker on quiet speech.
pub fn detector(onnxruntime: &Path, model: &Path) -> anyhow::Result<Vad<'static>> {
    Ok(session_detector(Box::new(load_session(onnxruntime, model)?)))
}

pub(crate) fn load_session(onnxruntime: &Path, model: &Path) -> anyhow::Result<Session> {
    static INIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    anyhow::ensure!(*INIT.get_or_init(|| ort::init_from(onnxruntime.display()).commit().is_ok()), "Cannot initialize detector");
    Ok(Session::builder()?.with_intra_threads(1)?.commit_from_file(model)?)
}

pub(crate) fn session_detector<'a>(mut session: impl std::ops::DerefMut<Target = Session> + Send + 'a) -> Vad<'a> {
    const CONTEXT: usize = 64;
    let mut state = vec![0f32; 2 * 128];
    let mut input = vec![0f32; CONTEXT + FRAME_LEN];
    Box::new(move |frame: &Frame| {
        input.copy_within(FRAME_LEN.., 0); // the previous frame's last 64 samples
        input[CONTEXT..].copy_from_slice(frame);
        let outputs = session.run(ort::inputs![
            "input" => Tensor::from_array(([1, CONTEXT + FRAME_LEN], input.clone()))?,
            "state" => Tensor::from_array(([2, 1, 128], std::mem::take(&mut state)))?,
            "sr" => Tensor::from_array(([1], vec![SAMPLE_RATE as i64]))?,
        ])?;
        state = outputs["stateN"].try_extract_tensor::<f32>()?.1.to_vec();
        Ok(outputs["output"].try_extract_tensor::<f32>()?.1[0])
    })
}

/// Loudness of a frame for the level meter, 0 to 1.
pub fn level(frame: &Frame) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / FRAME_LEN as f32).sqrt().min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds frames numbered from `start`, each filled with its own number, so a piece shows which frames it kept.
    struct Feed {
        seg: Segmenter,
        next: usize,
        pieces: Vec<Vec<usize>>,
    }

    impl Feed {
        fn new() -> Self {
            Feed { seg: Segmenter::new(), next: 0, pieces: vec![] }
        }
        fn run(&mut self, frames: usize, prob: f32) -> &mut Self {
            for _ in 0..frames {
                let frame = [self.next as f32; FRAME_LEN];
                self.next += 1;
                if let Some(p) = self.seg.push(&frame, prob) {
                    self.pieces.push(numbers(&p));
                }
            }
            self
        }
        fn finish(&mut self) -> &mut Self {
            if let Some(p) = self.seg.finish() {
                self.pieces.push(numbers(&p));
            }
            self
        }
    }

    fn numbers(samples: &[f32]) -> Vec<usize> {
        assert_eq!(samples.len() % FRAME_LEN, 0);
        samples.chunks(FRAME_LEN).map(|c| c[0] as usize).collect()
    }

    fn range(a: usize, b: usize) -> Vec<usize> {
        (a..b).collect()
    }

    #[test]
    fn silence_only_gives_no_piece() {
        let mut f = Feed::new();
        f.run(500, 0.1).finish();
        assert!(f.pieces.is_empty());
    }

    #[test]
    fn a_pause_ends_a_piece_with_margins_before_and_after() {
        let mut f = Feed::new();
        f.run(50, 0.0).run(40, 0.9).run(PAUSE, 0.0);
        // 10 frames before speech (40..50), the speech (50..90), 16 frames after (90..106)
        assert_eq!(f.pieces, vec![range(50 - BEFORE, 90 + AFTER)]);
        f.run(100, 0.0).finish();
        assert_eq!(f.pieces.len(), 1, "silence after a piece is never sent");
    }

    #[test]
    fn shorter_pauses_stay_inside_the_piece_with_their_audio() {
        let mut f = Feed::new();
        f.run(20, 0.9).run(PAUSE - 1, 0.0).run(20, 0.9).finish();
        assert_eq!(f.pieces, vec![range(0, 20 + PAUSE - 1 + 20)]);
    }

    #[test]
    fn a_dip_inside_a_word_does_not_end_speech() {
        let mut f = Feed::new();
        f.run(5, 0.9);
        assert!(f.seg.speaking());
        f.run(3, 0.4);
        assert!(f.seg.speaking(), "0.4 is above the 0.35 needed to continue");
        f.run(1, 0.3);
        assert!(!f.seg.speaking());
        f.run(1, 0.45);
        assert!(!f.seg.speaking(), "0.45 is below the 0.5 needed to start");
    }

    #[test]
    fn a_single_short_word_is_kept() {
        let mut f = Feed::new();
        f.run(30, 0.0).run(2, 0.9).run(PAUSE, 0.0);
        assert_eq!(f.pieces, vec![range(30 - BEFORE, 32 + AFTER)]);
    }

    #[test]
    fn finish_flushes_the_last_piece_and_drops_silence_beyond_the_margin() {
        let mut f = Feed::new();
        f.run(10, 0.9).run(20, 0.0).finish();
        assert_eq!(f.pieces, vec![range(0, 10 + AFTER)]);

        let mut f = Feed::new();
        f.run(10, 0.9).finish();
        assert_eq!(f.pieces, vec![range(0, 10)], "stopping mid-word keeps everything");
    }

    #[test]
    fn continuous_speech_is_cut_at_30_s_at_the_least_speech_like_frame_of_the_last_5_s() {
        let mut f = Feed::new();
        let quiet = MAX - 100; // a dip to 0.6 inside the last 5 s
        f.run(quiet, 0.95).run(1, 0.6).run(99, 0.95);
        assert_eq!(f.pieces, vec![range(0, quiet + 1)], "cut after the dip");
        f.run(50, 0.95).finish();
        assert_eq!(f.pieces[1], range(quiet + 1, MAX + 50), "the rest continues as the next piece");
    }

    #[test]
    fn after_the_first_word_nothing_is_dropped_even_when_speech_resumes_quietly() {
        let mut f = Feed::new();
        f.run(20, 0.9).run(PAUSE + 30, 0.0).run(30, 0.3).run(20, 0.9).finish();
        assert_eq!(f.pieces.len(), 2, "the long pause still cuts a piece");
        assert_eq!(f.pieces.concat(), range(0, f.next), "the pause and the quiet start are kept");
    }

    #[test]
    fn a_quiet_start_is_kept_with_the_margin_before_it() {
        let mut f = Feed::new();
        f.run(30, 0.0).run(20, 0.3).run(20, 0.9).run(PAUSE, 0.0);
        assert_eq!(f.pieces, vec![range(30 - BEFORE, 70 + AFTER)]);
    }

    #[test]
    fn quiet_sounds_without_speech_are_never_sent() {
        let mut f = Feed::new();
        f.run(100, 0.3).finish();
        assert!(f.pieces.is_empty(), "no frame was confidently speech");

        let mut f = Feed::new();
        f.run(20, 0.9).run(PAUSE, 0.0).run(60, 0.3).finish();
        assert_eq!(f.pieces.len(), 1, "a piece of only quiet sounds is not sent");
    }

    #[test]
    fn level_is_rms_capped_at_one() {
        assert_eq!(level(&[0.0; FRAME_LEN]), 0.0);
        assert!((level(&[0.5; FRAME_LEN]) - 0.5).abs() < 1e-6);
        assert_eq!(level(&[3.0; FRAME_LEN]), 1.0);
    }
}
