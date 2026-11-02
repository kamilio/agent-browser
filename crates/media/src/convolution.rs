//! Uniformly partitioned overlap-add, with one input and output block per graph quantum.
use crate::AUDIO_QUANTUM_FRAMES as Q;
use rustfft::{
    Fft, FftPlanner,
    num_complex::{Complex32, Complex64},
};
use std::sync::Arc;

const N: usize = 2 * Q;

/// Bound both frequency-domain banks, activity flags, and fixed 256-point FFT workspace.
pub fn convolution_workspace_bytes(channels: usize, frames: usize) -> Option<usize> {
    let per_block = channels
        .checked_add(2)?
        .checked_mul(N * size_of::<Complex32>())?
        .checked_add(2)?;
    frames
        .div_ceil(Q)
        .checked_mul(per_block)?
        .checked_add(64 * 1024)
}

pub(crate) struct Convolution {
    impulse: Vec<Vec<Complex32>>,
    history: [Vec<Complex32>; 2],
    active: [Vec<bool>; 2],
    pub(crate) stereo_until: usize,
    cursor: usize,
    tail: [[f64; Q]; 2],
    work: [Complex64; N],
    scratch: Vec<Complex64>,
    forward: Arc<dyn Fft<f64>>,
    inverse: Arc<dyn Fft<f64>>,
}

impl Convolution {
    pub(crate) fn new(channels: &[Vec<f32>]) -> Self {
        let blocks = channels[0].len().div_ceil(Q);
        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(N);
        let inverse = planner.plan_fft_inverse(N);
        let mut scratch = vec![
            Complex64::default();
            forward
                .get_inplace_scratch_len()
                .max(inverse.get_inplace_scratch_len())
        ];
        let mut work = [Complex64::default(); N];
        let impulse = channels
            .iter()
            .map(|taps| {
                let mut spectra = vec![Complex32::default(); blocks * N];
                for (block, coefficients) in spectra.chunks_exact_mut(N).zip(taps.chunks(Q)) {
                    work.fill(Complex64::default());
                    for (bin, &tap) in work.iter_mut().zip(coefficients) {
                        bin.re = f64::from(tap) / N as f64;
                    }
                    forward.process_with_scratch(&mut work, &mut scratch);
                    for (bin, value) in block.iter_mut().zip(work) {
                        *bin = Complex32::new(value.re as f32, value.im as f32);
                    }
                }
                spectra
            })
            .collect();
        Self {
            impulse,
            stereo_until: 0,
            cursor: 0,
            history: std::array::from_fn(|_| vec![Complex32::default(); blocks * N]),
            active: std::array::from_fn(|_| vec![false; blocks]),
            tail: [[0.; Q]; 2],
            work: [Complex64::default(); N],
            scratch,
            forward,
            inverse,
        }
    }

    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let blocks = self.active[0].len();
        for (input, samples) in [left.as_ref(), right.as_ref()].into_iter().enumerate() {
            let active = samples.iter().any(|&x| x != 0.);
            self.active[input][self.cursor] = active;
            if active {
                let spectrum = &mut self.history[input][self.cursor * N..(self.cursor + 1) * N];
                self.work.fill(Complex64::default());
                for (bin, &sample) in self.work.iter_mut().zip(samples) {
                    bin.re = f64::from(sample);
                }
                self.forward
                    .process_with_scratch(&mut self.work, &mut self.scratch);
                for (bin, value) in spectrum.iter_mut().zip(self.work.iter()) {
                    *bin = Complex32::new(value.re as f32, value.im as f32);
                }
            }
        }
        for (out, samples) in [left, right].into_iter().enumerate() {
            self.work.fill(Complex64::default());
            let mut active = false;
            for (path, kernels) in self.impulse.iter().enumerate() {
                // Four impulse channels form the matrix LL, LR, RL, RR.
                let input = match self.impulse.len() {
                    1 => out,
                    2 if path == out => out,
                    4 if path % 2 == out => path / 2,
                    _ => continue,
                };
                let mut slot = self.cursor;
                for kernel in kernels.chunks_exact(N) {
                    if self.active[input][slot] {
                        active = true;
                        let signal = &self.history[input][slot * N..(slot + 1) * N];
                        for ((bin, x), h) in self.work.iter_mut().zip(signal).zip(kernel) {
                            *bin += Complex64::new(x.re.into(), x.im.into())
                                * Complex64::new(h.re.into(), h.im.into());
                        }
                    }
                    slot = if slot == 0 { blocks - 1 } else { slot - 1 };
                }
            }
            if active {
                self.inverse
                    .process_with_scratch(&mut self.work, &mut self.scratch);
            }
            for (i, sample) in samples.iter_mut().enumerate() {
                *sample = (self.work[i].re + self.tail[out][i]) as f32;
                self.tail[out][i] = self.work[Q + i].re;
            }
        }
        self.cursor = (self.cursor + 1) % blocks;
    }
}
