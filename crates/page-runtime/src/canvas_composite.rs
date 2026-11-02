//! Canvas compositing on straight RGBA8 backing stores.
use rquickjs::{TypedArray, convert::List};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
    Clear,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}
use Mode::*;

const MODES: &[(Mode, &str)] = &[
    (SourceOver, "source-over"),
    (SourceIn, "source-in"),
    (SourceOut, "source-out"),
    (SourceAtop, "source-atop"),
    (DestinationOver, "destination-over"),
    (DestinationIn, "destination-in"),
    (DestinationOut, "destination-out"),
    (DestinationAtop, "destination-atop"),
    (Lighter, "lighter"),
    (Copy, "copy"),
    (Xor, "xor"),
    (Clear, "clear"),
    (Multiply, "multiply"),
    (Screen, "screen"),
    (Overlay, "overlay"),
    (Darken, "darken"),
    (Lighten, "lighten"),
    (ColorDodge, "color-dodge"),
    (ColorBurn, "color-burn"),
    (HardLight, "hard-light"),
    (SoftLight, "soft-light"),
    (Difference, "difference"),
    (Exclusion, "exclusion"),
    (Hue, "hue"),
    (Saturation, "saturation"),
    (Color, "color"),
    (Luminosity, "luminosity"),
];

pub(crate) fn mode_names() -> Vec<&'static str> {
    MODES.iter().map(|(_, name)| *name).collect()
}

fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn extrema(c: [f64; 3]) -> (f64, f64) {
    (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]))
}
fn sat(c: [f64; 3]) -> f64 {
    let (min, max) = extrema(c);
    max - min
}
fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let (min, max) = extrema(c);
    if max == min {
        [0.; 3]
    } else {
        c.map(|v| (v - min) * s / (max - min))
    }
}
fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let delta = l - lum(c);
    let mut c = c.map(|v| v + delta);
    let (n, x) = extrema(c);
    if n < 0. {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1. {
        c = c.map(|v| l + (v - l) * (1. - l) / (x - l));
    }
    c
}
fn blend(op: Mode, b: [f64; 3], s: [f64; 3]) -> [f64; 3] {
    match op {
        Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Color => set_lum(s, lum(b)),
        Luminosity => set_lum(b, lum(s)),
        _ => std::array::from_fn(|i| {
            let (b, s) = (b[i], s[i]);
            let hard = |x: f64, y: f64| {
                if y <= 0.5 {
                    2. * x * y
                } else {
                    1. - 2. * (1. - x) * (1. - y)
                }
            };
            match op {
                Multiply => b * s,
                Screen => b + s - b * s,
                Overlay => hard(s, b),
                Darken => b.min(s),
                Lighten => b.max(s),
                ColorDodge => {
                    if b == 0. {
                        0.
                    } else if s == 1. {
                        1.
                    } else {
                        (b / (1. - s)).min(1.)
                    }
                }
                ColorBurn => {
                    if b == 1. {
                        1.
                    } else if s == 0. {
                        0.
                    } else {
                        1. - ((1. - b) / s).min(1.)
                    }
                }
                HardLight => hard(b, s),
                SoftLight => {
                    if s <= 0.5 {
                        b - (1. - 2. * s) * b * (1. - b)
                    } else {
                        let d = if b <= 0.25 {
                            ((16. * b - 12.) * b + 4.) * b
                        } else {
                            b.sqrt()
                        };
                        b + (2. * s - 1.) * (d - b)
                    }
                }
                Difference => (b - s).abs(),
                Exclusion => b + s - 2. * b * s,
                _ => unreachable!(),
            }
        }),
    }
}
pub(crate) fn pixel(d: &mut [u8], s: &[u8], op: Mode) {
    let sa = u32::from(s[3]);
    let da = u32::from(d[3]);
    let (fs, fd, do_blend) = match op {
        SourceOver => (255, 255 - sa, false),
        SourceIn => (da, 0, false),
        SourceOut => (255 - da, 0, false),
        SourceAtop => (da, 255 - sa, false),
        DestinationOver => (255 - da, 255, false),
        DestinationIn => (0, sa, false),
        DestinationOut => (0, 255 - sa, false),
        DestinationAtop => (255 - da, sa, false),
        Lighter => (255, 255, false),
        Copy => (255, 0, false),
        Xor => (255 - da, 255 - sa, false),
        Clear => (0, 0, false),
        _ => (255, 255 - sa, true),
    };
    let (ws, wd) = (sa * fs, da * fd);
    let a = (ws + wd).min(255 * 255);
    if a < 128 {
        d.fill(0);
        return;
    }
    if !do_blend || sa == 0 || da == 0 {
        for i in 0..3 {
            d[i] = ((ws * u32::from(s[i]) + wd * u32::from(d[i]) + a / 2) / a).min(255) as u8;
        }
    } else {
        let rgb = |p: &[u8]| std::array::from_fn(|i| f64::from(p[i]) / 255.);
        let mixed = blend(op, rgb(d), rgb(s));
        for i in 0..3 {
            let source = f64::from(255 - da) * f64::from(s[i]) + f64::from(da) * 255. * mixed[i];
            d[i] = ((f64::from(sa) * source + f64::from(wd) * f64::from(d[i])) / f64::from(a))
                .round() as u8;
        }
    }
    d[3] = ((a + 127) / 255) as u8;
}

type Bounds = List<(usize, usize, usize, usize)>;
pub(crate) fn mode(index: usize) -> Option<Mode> {
    MODES.get(index).map(|x| x.0)
}
pub(crate) fn clears_outside(op: Mode) -> bool {
    matches!(
        op,
        SourceIn | SourceOut | DestinationIn | DestinationAtop | Copy | Clear
    )
}
pub(crate) fn composite_rect(
    dst: TypedArray<'_, u8>,
    stride: usize,
    List((l, t, r, b)): Bounds,
    List((cl, ct, cr, cb)): Bounds,
    packed: u32,
    index: usize,
) -> rquickjs::Result<()> {
    let buffer = dst.arraybuffer()?;
    if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(buffer.as_value().as_raw()) } {
        return Ok(());
    }
    let Some(d) = dst.as_raw() else { return Ok(()) };
    let Some(op) = mode(index) else {
        return Ok(());
    };
    if stride == 0 || cr > stride || cb > d.len() / 4 / stride || cl >= cr || ct >= cb {
        return Ok(());
    }
    // The unshared view stays rooted and no JS runs during compositing.
    let d = unsafe { &mut *d.as_ptr() };
    let color = packed.to_le_bytes();
    let unbounded = clears_outside(op);
    let (x0, y0, x1, y1) = if unbounded {
        (cl, ct, cr, cb)
    } else {
        (cl.max(l), ct.max(t), cr.min(r), cb.min(b))
    };
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * stride + x) * 4;
            if x < l || x >= r || y < t || y >= b {
                d[i..i + 4].fill(0);
            } else {
                pixel(&mut d[i..i + 4], &color, op);
            }
        }
    }
    Ok(())
}
