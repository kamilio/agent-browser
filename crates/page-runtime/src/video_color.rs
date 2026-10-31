//! Convert tightly packed WebCodecs samples to unpremultiplied RGBA.
use rquickjs::{Result, TypedArray};
use std::sync::LazyLock;

const IDENTITY: [[f64; 3]; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
// Linear-light primary conversions, all relative to the D65 white point.
const TO_P3: [[f64; 3]; 3] = [
    [0.82246197, 0.17753803, 0.],
    [0.03319420, 0.96680580, 0.],
    [0.01708263, 0.07239744, 0.91051993],
];
const FROM_P3: [[f64; 3]; 3] = [
    [1.22494018, -0.22494018, 0.],
    [-0.04205695, 1.04205695, 0.],
    [-0.01963755, -0.07863605, 1.09827360],
];

fn dot(v: [f64; 3], m: [f64; 3]) -> f64 {
    v[0] * m[0] + v[1] * m[1] + v[2] * m[2]
}

// Interpolate transfer curves in normalized signal space before rounding to
// eight bits. A matrix can mix out-of-gamut components, so retain excursions
// outside [0,1] until the final output encoding.
const STEPS: usize = 4096;
type Curve = [f64; STEPS + 1];
fn srgb_linear(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
fn srgb_encoded(v: f64) -> f64 {
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}
fn curve(f: fn(f64) -> f64) -> Curve {
    std::array::from_fn(|i| f(i as f64 / STEPS as f64))
}
static SRGB_LINEAR: LazyLock<Curve> = LazyLock::new(|| curve(srgb_linear));
static SRGB_ENCODED: LazyLock<Curve> = LazyLock::new(|| curve(srgb_encoded));

#[inline]
fn interpolate(table: &Curve, v: f64) -> f64 {
    let x = v * STEPS as f64;
    let i = (x as usize).min(STEPS - 1);
    table[i] + (x - i as f64) * (table[i + 1] - table[i])
}

pub(crate) fn rgba<'js>(
    input: TypedArray<'js, u8>,
    output: TypedArray<'js, u8>,
    width: u32,
    height: u32,
    format: String,
    color: rquickjs::Object<'js>,
    target: String,
) -> Result<bool> {
    let (w, h) = (width as usize, height as usize);
    let Some(pixels) = w.checked_mul(h) else {
        return Ok(false);
    };
    let Some(output_size) = pixels.checked_mul(4).filter(|s| *s <= u32::MAX as usize) else {
        return Ok(false);
    };
    let packed = matches!(format.as_str(), "RGBA" | "RGBX" | "BGRA" | "BGRX");
    let matrix: String = color
        .get::<_, Option<String>>("matrix")?
        .unwrap_or_else(|| "bt709".into());
    let primaries: String = color
        .get::<_, Option<String>>("primaries")?
        .unwrap_or_else(|| "bt709".into());
    let transfer: String = color
        .get::<_, Option<String>>("transfer")?
        .unwrap_or_else(|| if packed { "iec61966-2-1" } else { "bt709" }.into());
    let full_range = color.get::<_, Option<bool>>("fullRange")?.unwrap_or(packed);
    let nv12 = format == "NV12";
    let bits = if format.ends_with("P10") {
        10
    } else if format.ends_with("P12") {
        12
    } else {
        8
    };
    let (sx, sy) = if format.starts_with("I444") {
        (1, 1)
    } else if format.starts_with("I422") {
        (2, 1)
    } else if format.starts_with("I420") || nv12 {
        (2, 2)
    } else if packed {
        (1, 1)
    } else {
        return Ok(false);
    };
    let chroma_width = w.div_ceil(sx);
    let chroma = chroma_width * h.div_ceil(sy);
    let alpha = !packed && format.contains('A');
    let scale = (1u32 << (bits - 8)) as f64;
    let maximum = ((1u32 << bits) - 1) as f64;
    let need = if packed {
        output_size as u64
    } else {
        ((pixels as u64) * (1 + u64::from(alpha)) + 2 * (chroma as u64))
            * if bits == 8 { 1 } else { 2 }
    };
    let (kr, kb) = match matrix.as_str() {
        _ if packed => (0., 0.),
        "bt709" => (0.2126, 0.0722),
        "smpte170m" | "bt470bg" => (0.299, 0.114),
        "bt2020-ncl" => (0.2627, 0.0593),
        _ => return Ok(false),
    };
    let from = match primaries.as_str() {
        "bt709" => IDENTITY,
        "smpte432" => FROM_P3,
        "smpte170m" => [
            [0.939542, 0.050181, 0.010277],
            [0.017772, 0.965793, 0.016435],
            [-0.001622, -0.004370, 1.005992],
        ],
        "bt470bg" => [
            [1.044043, -0.044043, 0.],
            [0., 1., 0.],
            [0., 0.011793, 0.988207],
        ],
        "bt2020" => [
            [1.660491, -0.587641, -0.072850],
            [-0.124550, 1.132900, -0.008349],
            [-0.018151, -0.100579, 1.118730],
        ],
        _ => return Ok(false),
    };
    let to = match target.as_str() {
        "srgb" => IDENTITY,
        "display-p3" => TO_P3,
        _ => return Ok(false),
    };
    let transform = to.map(|row| {
        std::array::from_fn::<_, 3, _>(|i| dot(row, [from[0][i], from[1][i], from[2][i]]))
    });
    // SDR video tagged BT.709 / SMPTE 170M uses the sRGB display response on
    // web canvases. Applying the inverse camera OETF here brightens midtones.
    let linear_input = match transfer.as_str() {
        "bt709" | "smpte170m" | "iec61966-2-1" => false,
        "linear" => true,
        _ => return Ok(false),
    };
    let same_signal = !linear_input
        && matches!(
            (primaries.as_str(), target.as_str()),
            ("bt709", "srgb") | ("smpte432", "display-p3")
        );
    let encoder = &*SRGB_ENCODED;
    let (Some(src), Some(dst)) = (input.as_raw(), output.as_raw()) else {
        return Ok(false);
    };
    if w == 0 || h == 0 || (src.len() as u64) < need || dst.len() != output_size {
        return Ok(false);
    }
    let s = src.cast::<u8>().as_ptr() as usize;
    let d = dst.cast::<u8>().as_ptr() as usize;
    if s < d + dst.len() && d < s + src.len() {
        return Ok(false);
    }
    // These live typed array views do not overlap. Run no JS while borrowing
    // their backing memory; the output allocation counts against the page limit.
    let (bytes, out) = unsafe { (src.as_ref(), &mut *dst.as_ptr()) };
    let sample = |i: usize| {
        if bits == 8 {
            bytes[i] as f64
        } else {
            u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]) as f64
        }
    };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let (rgb, a) = if packed {
                let p = &bytes[4 * i..4 * i + 4];
                let (r, b) = if format.starts_with('B') {
                    (p[2], p[0])
                } else {
                    (p[0], p[2])
                };
                (
                    [r, p[1], b].map(|v| {
                        if full_range {
                            f64::from(v) / 255.
                        } else {
                            (f64::from(v) - 16.) / 219.
                        }
                    }),
                    if format.ends_with('A') { p[3] } else { 255 },
                )
            } else {
                let c = y / sy * chroma_width + x / sx;
                let yi = sample(i);
                let ui = sample(pixels + if nv12 { 2 * c } else { c });
                let vi = sample(pixels + if nv12 { 2 * c + 1 } else { chroma + c });
                let luma = if full_range {
                    yi / maximum
                } else {
                    (yi - 16. * scale) / (219. * scale)
                };
                let range = if full_range { maximum } else { 224. * scale };
                let r = luma + 2. * (1. - kr) * (vi - 128. * scale) / range;
                let b = luma + 2. * (1. - kb) * (ui - 128. * scale) / range;
                (
                    [r, (luma - kr * r - kb * b) / (1. - kr - kb), b],
                    if alpha {
                        (sample(pixels + 2 * chroma + i) / maximum * 255.).round() as u8
                    } else {
                        255
                    },
                )
            };
            if same_signal {
                for channel in 0..3 {
                    out[i * 4 + channel] = (rgb[channel] * 255.).round() as u8;
                }
            } else {
                let linear = if linear_input {
                    rgb
                } else {
                    rgb.map(|v| {
                        if (0.0..=1.0).contains(&v) {
                            interpolate(&SRGB_LINEAR, v)
                        } else {
                            srgb_linear(v)
                        }
                    })
                };
                for (channel, row) in transform.iter().enumerate() {
                    let v = dot(linear, *row);
                    out[i * 4 + channel] =
                        (interpolate(encoder, v.clamp(0., 1.)) * 255.).round() as u8;
                }
            }
            out[i * 4 + 3] = a;
        }
    }
    Ok(true)
}
