//! Web Audio speaker conversion for mono, stereo, quad and 5.1; other layouts are discrete.
use crate::AUDIO_QUANTUM_FRAMES as Q;

pub(crate) fn upmix_channel(from: usize, to: usize, ch: usize, discrete: bool) -> Option<usize> {
    if discrete {
        return Some(ch);
    }
    match (from, to) {
        (1, 2 | 4) if ch < 2 => Some(0),
        (1, 6) => (ch == 2).then_some(0),
        (4, 6) if ch >= 2 => (ch >= 4).then(|| ch - 2),
        _ => Some(ch),
    }
}

pub(crate) fn sum(input: &[Vec<f32>], output: &mut [Vec<f32>], discrete: bool) {
    let widths = (input.len(), output.len());
    let k = std::f64::consts::FRAC_1_SQRT_2;
    for (ch, dst) in output.iter_mut().enumerate() {
        let source = if discrete {
            Some(ch)
        } else {
            match widths {
                (6, 4) if ch >= 2 => Some(ch + 2),
                (2 | 4 | 6, 1) | (4 | 6, 2) | (6, 4) => {
                    for (i, sample) in dst.iter_mut().enumerate() {
                        let x = |c: usize| f64::from(input[c][i]);
                        let v = match widths {
                            (2, 1) => 0.5 * (x(0) + x(1)),
                            (4, 1) => 0.25 * (x(0) + x(1) + x(2) + x(3)),
                            (6, 1) => k * (x(0) + x(1)) + x(2) + 0.5 * (x(4) + x(5)),
                            (4, 2) => 0.5 * (x(ch) + x(ch + 2)),
                            (6, 2) => x(ch) + k * (x(2) + x(ch + 4)),
                            (6, 4) => x(ch) + k * x(2),
                            _ => unreachable!(),
                        };
                        *sample = (f64::from(*sample) + v) as f32;
                    }
                    None
                }
                _ => upmix_channel(widths.0, widths.1, ch, false),
            }
        };
        if let Some(src) = source.and_then(|n| input.get(n)) {
            for (d, s) in dst.iter_mut().zip(src) {
                *d += s;
            }
        }
    }
}

pub(crate) fn stereo(mut block: Vec<Vec<f32>>) -> [Vec<f32>; 2] {
    match block.len() {
        1 => {
            let mono = block.pop().unwrap();
            [mono.clone(), mono]
        }
        2 => block.try_into().unwrap(),
        _ => {
            let mut out = [vec![0.; Q], vec![0.; Q]];
            sum(&block, &mut out, false);
            out
        }
    }
}
