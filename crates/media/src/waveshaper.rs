//! Polyphase half-band filters for 2x oversampling. Cascading a second stage
//! gives 4x; the transfer curve is applied only at the highest sample rate.

fn shape(x: f32, curve: &[f32]) -> f32 {
    let last = curve.len() - 1;
    if x <= -1. {
        return curve[0];
    }
    if x >= 1. {
        return curve[last];
    }
    let position = (f64::from(x) + 1.) * 0.5 * last as f64;
    let index = position as usize;
    let fraction = position.fract();
    if fraction == 0. {
        return curve[index];
    }
    ((1. - fraction) * f64::from(curve[index]) + fraction * f64::from(curve[index + 1])) as f32
}

// Odd phase of a 65-tap Blackman-windowed sinc at half Nyquist. The even
// phase is a single unit impulse. Each phase has unity DC gain.
const ODD: [f64; 16] = [
    -1.7875552359314782e-05,
    0.0001766568358921139,
    -0.0005537316487415096,
    0.0012503510453525121,
    -0.002413471536535205,
    0.004239695290800678,
    -0.00698058866688151,
    0.01095449139832329,
    -0.016574996710436562,
    0.0244176178647038,
    -0.03537536561056909,
    0.05104114891891443,
    -0.07476631615023223,
    0.11527795949137659,
    -0.20477330321440282,
    0.6340977282447948,
];
const N: usize = 2 * ODD.len();
fn half_sample(row: &[f32; N]) -> f32 {
    (0..ODD.len())
        .map(|i| (f64::from(row[i]) + f64::from(row[N - 1 - i])) * ODD[i])
        .sum::<f64>() as f32
}
fn push<const LEN: usize>(row: &mut [f32; LEN], x: f32) {
    row.copy_within(..LEN - 1, 1);
    row[0] = x;
}

struct Stage {
    input: [f32; N],
    even: [f32; ODD.len() + 1],
    odd: [f32; N],
}
impl Stage {
    fn new(output_bias: f32) -> Self {
        Self {
            input: [0.; N],
            even: [output_bias; ODD.len() + 1],
            odd: [output_bias; N],
        }
    }
    fn up(&mut self, x: f32) -> [f32; 2] {
        push(&mut self.input, x);
        [self.input[ODD.len()], half_sample(&self.input)]
    }
    fn down(&mut self, [a, b]: [f32; 2]) -> f32 {
        push(&mut self.even, a);
        let result = 0.5 * self.even[ODD.len()] + 0.5 * half_sample(&self.odd);
        push(&mut self.odd, b);
        result
    }
}

#[derive(Default)]
pub(crate) struct Oversampler {
    stages: Vec<Stage>,
}

pub fn wave_shaper_workspace_bytes(factor: u8) -> Option<usize> {
    Some(
        match factor {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => return None,
        } * 32
            * size_of::<Stage>(),
    )
}

impl Oversampler {
    pub(crate) fn process(&mut self, pcm: &mut [Vec<f32>], curve: &[f32], factor: u8) {
        let depth = if factor == 2 { 1 } else { 2 };
        let n = pcm.len() * depth;
        let bias = shape(0., curve);
        if n > self.stages.capacity() {
            self.stages.reserve_exact(n - self.stages.len());
        }
        self.stages.resize_with(n, || Stage::new(bias));
        for (samples, stages) in pcm.iter_mut().zip(self.stages.chunks_exact_mut(depth)) {
            for x in samples {
                let mut pair = stages[0].up(*x);
                if depth == 2 {
                    for y in &mut pair {
                        let high = stages[1].up(*y).map(|z| shape(z, curve));
                        *y = stages[1].down(high);
                    }
                } else {
                    pair = pair.map(|z| shape(z, curve));
                }
                *x = stages[0].down(pair);
            }
        }
    }
}

pub(crate) fn apply_curve(pcm: &mut [Vec<f32>], curve: &[f32]) {
    for x in pcm.iter_mut().flatten() {
        *x = shape(*x, curve);
    }
}
