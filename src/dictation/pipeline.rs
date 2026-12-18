//! One detector per recording. Chunk boundaries and arrival timestamps have no
//! influence on the detector, the pause threshold or the maximum piece length.
use super::ports::{FRAME_LEN, Frame};
use super::segmenter::{Segmenter, Vad};
use super::{fillers, transcript};

pub struct Pipeline<'a> {
    detector: Vad<'a>,
    segmenter: Segmenter,
    frame: Frame,
    used: usize,
    samples: u32,
}

pub enum Observation {
    Speech { speaking: bool, samples: u32 },
    Piece(Vec<f32>),
}

impl<'a> Pipeline<'a> {
    pub fn new(detector: Vad<'a>) -> Self {
        Self { detector, segmenter: Segmenter::new(), frame: [0.; FRAME_LEN], used: 0, samples: 0 }
    }

    pub fn push(&mut self, pcm: &[u8]) -> anyhow::Result<Vec<Observation>> {
        anyhow::ensure!(pcm.len().is_multiple_of(2), "Incomplete PCM sample");
        let mut events = Vec::new();
        for &pair in pcm.as_chunks::<2>().0 {
            self.frame[self.used] = i16::from_le_bytes(pair) as f32 / 32768.;
            self.used += 1;
            self.samples += 1;
            if self.used == FRAME_LEN {
                self.analyze(&mut events)?;
            }
        }
        Ok(events)
    }

    fn analyze(&mut self, events: &mut Vec<Observation>) -> anyhow::Result<()> {
        let was = self.segmenter.speaking();
        let prob = (self.detector)(&self.frame)?;
        let piece = self.segmenter.push(&self.frame, prob);
        let speaking = self.segmenter.speaking();
        // A remote recorder can count silence only up to the last analyzed frame.
        if was != speaking || self.samples <= FRAME_LEN as u32 || self.samples.is_multiple_of(16 * FRAME_LEN as u32) {
            events.push(Observation::Speech { speaking, samples: self.samples });
        }
        if let Some(samples) = piece {
            events.push(Observation::Piece(samples));
        }
        self.used = 0;
        Ok(())
    }

    pub fn finish(mut self) -> anyhow::Result<Vec<Observation>> {
        let mut events = Vec::new();
        if self.used > 0 {
            self.frame[self.used..].fill(0.);
            self.analyze(&mut events)?;
        }
        if let Some(piece) = self.segmenter.finish() {
            events.push(Observation::Piece(piece));
        }
        Ok(events)
    }
}

pub fn snapshot(texts: &[String]) -> String {
    fillers::remove(&transcript::join(texts))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_boundaries_ignore_network_chunks_and_flush_the_last_sample() {
        let mut pcm = vec![0; 16000 * 6];
        pcm[..1024].fill(1);
        pcm.extend_from_slice(&1234i16.to_le_bytes());
        let run = |size| {
            let mut pipeline = Pipeline::new(Box::new(|f| Ok(if f.iter().any(|s| *s != 0.) { 1. } else { 0. })));
            let mut events = vec![];
            for chunk in pcm.chunks(size) {
                events.extend(pipeline.push(chunk).unwrap());
            }
            events.extend(pipeline.finish().unwrap());
            events
                .into_iter()
                .filter_map(|e| match e {
                    Observation::Piece(p) => Some(p),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let pieces = run(3200);
        assert_eq!(pieces.len(), 2);
        assert!(pieces[1].contains(&(1234. / 32768.)));
        assert_eq!(pieces, run(2));
        assert_eq!(pieces, run(pcm.len()));
    }
}
