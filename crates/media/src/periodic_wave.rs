//! One cycle from Web Audio Fourier coefficients. Scale is set by the full
//! waveform; removing harmonics at higher pitches must not change that gain.
use rustfft::{Fft, FftDirection, algorithm::Radix4, num_complex::Complex64};

fn table_len(terms: usize) -> Option<usize> {
    Some(terms.checked_next_power_of_two()?.checked_mul(8)?.max(8192))
}

pub fn periodic_wave_workspace_bytes(terms: usize) -> Option<usize> {
    if terms <= 2 {
        return Some(0);
    }
    // Radix4 twiddles, complex bins and scratch, full and filtered real tables.
    table_len(terms)?.checked_mul(5 * size_of::<Complex64>())
}

#[derive(Clone, Debug)]
pub(crate) struct PeriodicWave {
    real: Vec<f32>,
    imag: Vec<f32>,
    scale: f64,
    full: Vec<f64>,
}

impl PeriodicWave {
    pub(crate) fn new(
        mut real: Vec<f32>,
        mut imag: Vec<f32>,
        normalize: bool,
    ) -> Result<Self, String> {
        if real.len() != imag.len()
            || real.len() < 2
            || !real.iter().chain(&imag).all(|v| v.is_finite())
        {
            return Err("Invalid periodic wave coefficients".into());
        }
        let terms = real
            .iter()
            .zip(&imag)
            .rposition(|(&a, &b)| a != 0. || b != 0.)
            .unwrap_or(0)
            + 1;
        real.truncate(terms);
        imag.truncate(terms);
        let len = table_len(terms).ok_or("Periodic wave is too large")?;
        let mut wave = Self {
            real,
            imag,
            scale: 1.,
            full: Vec::new(),
        };
        if terms <= 2 {
            if normalize && terms == 2 {
                wave.scale = f64::from(wave.real[1])
                    .hypot(f64::from(wave.imag[1]))
                    .recip();
            }
            return Ok(wave);
        }
        wave.full = wave.table(terms - 1, len);
        if normalize {
            let peak = wave.full.iter().fold(0f64, |p, v| p.max(v.abs()));
            if peak > 0. {
                wave.scale = peak.recip();
                for v in &mut wave.full {
                    *v *= wave.scale;
                }
            }
        }
        Ok(wave)
    }

    fn table(&self, last: usize, len: usize) -> Vec<f64> {
        let mut bins = vec![Complex64::default(); len];
        // The DC term is ignored. The real part of the inverse transform is
        // the requested sum of cosines and sines without a mirrored spectrum.
        for (k, bin) in bins.iter_mut().enumerate().take(last + 1).skip(1) {
            *bin = Complex64::new(f64::from(self.real[k]), -f64::from(self.imag[k]));
        }
        Radix4::new(len, FftDirection::Inverse).process(&mut bins);
        bins.into_iter().map(|v| v.re * self.scale).collect()
    }

    pub(crate) fn render(
        &self,
        dst: &mut [f32],
        cycles: f64,
        step: f64,
        filtered: &mut (usize, Vec<f64>),
    ) {
        let last = ((0.5 / step.abs()).ceil() as usize)
            .saturating_sub(1)
            .min(self.real.len() - 1);
        if last == 0 {
            return;
        }
        if last == 1 {
            sinusoid(
                dst,
                cycles,
                step,
                f64::from(self.real[1]) * self.scale,
                f64::from(self.imag[1]) * self.scale,
            );
            return;
        }
        let table = if last == self.real.len() - 1 {
            &self.full
        } else {
            if filtered.0 != last {
                *filtered = (last, self.table(last, table_len(last + 1).unwrap()));
            }
            &filtered.1
        };
        let len = table.len() as f64;
        let mask = table.len() - 1;
        let mut position = (cycles - cycles.floor()) * len;
        for value in dst {
            let index = position.floor();
            let a = table[(index as isize as usize) & mask];
            let b = table[(index as isize).wrapping_add(1) as usize & mask];
            *value = (a + (b - a) * (position - index)) as f32;
            position += step * len;
        }
    }
}

// Restart from the integrated phase each quantum and at each frequency step.
pub(crate) fn sinusoid(dst: &mut [f32], cycles: f64, step: f64, real: f64, imag: f64) {
    use std::f64::consts::TAU;
    let (s, c) = (cycles * TAU).sin_cos();
    let (ds, dc) = (step * TAU).sin_cos();
    // Consecutive samples satisfy y[n+2] = 2 cos(step) y[n+1] - y[n].
    // Seed both samples from the phase; each render spans at most one quantum.
    let mut y = real * c + imag * s;
    let mut next = y * dc + (imag * c - real * s) * ds;
    let twice_cos = 2. * dc;
    for sample in dst {
        *sample = y as f32;
        (y, next) = (next, twice_cos * next - y);
    }
}
