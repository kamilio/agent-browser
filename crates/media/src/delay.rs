//! Delay input blocks keep their original channel layouts until read.
use crate::{AUDIO_QUANTUM_FRAMES as Q, audio_graph::AudioValue, channel_mix::upmix_channel};
use std::collections::VecDeque;

pub(crate) struct DelayLine {
    retained: usize,
    blocks: VecDeque<Vec<Vec<f32>>>,
}

impl DelayLine {
    pub(crate) fn new(retained: usize) -> Self {
        Self {
            retained,
            blocks: VecDeque::new(),
        }
    }
    pub(crate) fn render(
        &mut self,
        input: Vec<Vec<f32>>,
        times: &AudioValue,
        modulation: &[Vec<f32>],
        start: usize,
        rate: f64,
        discrete: bool,
    ) -> Vec<Vec<f32>> {
        let max_frames = times.max * rate;
        if self.retained == 0 {
            return input;
        }
        self.blocks.truncate(self.retained);
        self.blocks.push_front(input);
        // Distance backward from the last frame in the newest block.
        let mut reads = [(0usize, 0f32); Q];
        let mut width = 1;
        for (i, read) in reads.iter_mut().enumerate() {
            let seconds = times.modulated_at(
                (start + i) as f64 / rate,
                modulation.first().map_or(0., |m| m[i]),
                0.,
            );
            let frames = f64::from(seconds * rate as f32).min(max_frames);
            let back = Q - 1 - i + frames.floor() as usize;
            let fraction = frames.fract() as f32;
            for block in [back / Q, (back + usize::from(fraction != 0.)) / Q] {
                if let Some(b) = self.blocks.get(block) {
                    width = width.max(b.len());
                }
            }
            *read = (back, fraction);
        }
        let sample = |back: usize, ch| {
            self.blocks
                .get(back / Q)
                .and_then(|b| {
                    upmix_channel(b.len(), width, ch, discrete).and_then(|src| b.get(src))
                })
                .map_or(0., |channel| channel[Q - 1 - back % Q])
        };
        (0..width)
            .map(|ch| {
                reads
                    .iter()
                    .map(|&(back, frac)| {
                        let a = sample(back, ch);
                        if frac == 0. {
                            a
                        } else {
                            a + (sample(back + 1, ch) - a) * frac
                        }
                    })
                    .collect()
            })
            .collect()
    }
}
