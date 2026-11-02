use crate::{AUDIO_QUANTUM_FRAMES, AudioValue};

#[derive(Clone, Copy)]
pub enum BiquadType {
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

impl std::str::FromStr for BiquadType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        use BiquadType::*;
        Ok(match s {
            "lowpass" => Lowpass,
            "highpass" => Highpass,
            "bandpass" => Bandpass,
            "lowshelf" => Lowshelf,
            "highshelf" => Highshelf,
            "peaking" => Peaking,
            "notch" => Notch,
            "allpass" => Allpass,
            _ => return Err("Invalid biquad filter type".into()),
        })
    }
}

impl BiquadType {
    // Web Audio section 1.13.5. Return [b0,b1,b2,a1,a2], normalized by a0.
    pub fn coefficients(self, rate: f64, params: [f32; 4]) -> [f64; 5] {
        use BiquadType::*;
        let [frequency, detune, q, gain] = params.map(f64::from);
        // Frequency and detune form one compound parameter. Clip after combining them.
        let f = if frequency > 0. {
            (frequency * 2.0_f64.powf(detune / 1200.) / (rate / 2.)).min(1.)
        } else {
            0.
        };
        let constant = |g| [g, 0., 0., 0., 0.];
        let a =
            || 10.0_f64.powf(gain.min(f64::from((40. * f64::from(f32::MAX).log10()) as f32)) / 40.);
        if f == 0. || f == 1. {
            return constant(match self {
                Lowpass => f,
                Highpass => 1. - f,
                Bandpass => 0.,
                Lowshelf if f == 1. => a().powi(2),
                Highshelf if f == 0. => a().powi(2),
                _ => 1.,
            });
        }
        if q <= 0. {
            match self {
                Bandpass => return constant(1.),
                Notch => return constant(0.),
                Allpass => return constant(-1.),
                Peaking => return constant(a().powi(2)),
                _ => (),
            }
        }
        let (s, c) = (std::f64::consts::PI * f).sin_cos();
        let alpha = if matches!(self, Lowpass | Highpass) {
            s / (2. * 10.0_f64.powf(q.clamp(-770.63678, 770.63678) / 20.))
        } else {
            s / (2. * q)
        };
        let [b0, b1, b2, a0, a1, a2] = match self {
            Lowpass | Highpass => {
                let sign = if matches!(self, Lowpass) { 1. } else { -1. };
                let k = (1. - sign * c) / 2.;
                [k, sign * 2. * k, k, 1. + alpha, -2. * c, 1. - alpha]
            }
            Bandpass => [alpha, 0., -alpha, 1. + alpha, -2. * c, 1. - alpha],
            Notch => [1., -2. * c, 1., 1. + alpha, -2. * c, 1. - alpha],
            Allpass => [
                1. - alpha,
                -2. * c,
                1. + alpha,
                1. + alpha,
                -2. * c,
                1. - alpha,
            ],
            Peaking => {
                let a = a();
                if a == 0. {
                    return constant(0.);
                }
                [
                    1. + alpha * a,
                    -2. * c,
                    1. - alpha * a,
                    1. + alpha / a,
                    -2. * c,
                    1. - alpha / a,
                ]
            }
            Lowshelf | Highshelf => {
                let a = a();
                if a == 0. {
                    return constant(0.);
                }
                let sign = if matches!(self, Lowshelf) { 1. } else { -1. };
                let t = s * (2. * a).sqrt();
                let p = a + 1.;
                let m = a - 1.;
                let n = p - sign * m * c;
                let d = p + sign * m * c;
                [
                    a * (n + t),
                    2. * a * (sign * m - p * c),
                    a * (n - t),
                    d + t,
                    -2. * (sign * m + p * c),
                    d - t,
                ]
            }
        };
        [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
    }
}

pub(crate) struct Biquad {
    pub kind: BiquadType,
    pub params: [AudioValue; 4],
}

impl Biquad {
    pub fn new(kind: BiquadType) -> Self {
        let max = f64::from(f32::MAX);
        Self {
            kind,
            params: [350., 0., 1., 0.].map(|v| AudioValue::new(v, -max, max)),
        }
    }

    pub fn render(
        &self,
        pcm: &mut [Vec<f32>],
        history: &mut Vec<[f64; 4]>,
        controls: &[Vec<Vec<f32>>; 4],
        start: usize,
        rate: f64,
    ) {
        history.resize(pcm.len(), [0.; 4]);
        let mut last = [f32::NAN; 4];
        let mut coef = [0.; 5];
        for i in 0..AUDIO_QUANTUM_FRAMES {
            let time = (start + i) as f64 / rate;
            let values = std::array::from_fn(|p| {
                self.params[p].modulated_at(
                    time,
                    controls[p].first().map_or(0., |ch| ch[i]),
                    [350., 0., 1., 0.][p],
                )
            });
            if values != last {
                coef = self.kind.coefficients(rate, values);
                last = values;
            }
            let [b0, b1, b2, a1, a2] = coef;
            // Direct form I preserves input/output history across parameter changes.
            for (ch, state) in pcm.iter_mut().zip(history.iter_mut()) {
                let x = f64::from(ch[i]);
                let [x1, x2, y1, y2] = *state;
                let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                *state = [x, x1, y, y1];
                ch[i] = y as f32;
            }
        }
    }
}
