//! Draw unpremultiplied RGBA samples onto the canvas backing store.
use rquickjs::{TypedArray, convert::List};

pub(crate) fn encode<'js>(
    ctx: rquickjs::Ctx<'js>,
    width: u32,
    height: u32,
    pixels: Option<rquickjs::Object<'js>>,
    jpeg: bool,
    quality: Option<f64>,
) -> rquickjs::Result<Option<TypedArray<'js, u8>>> {
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let Some(size) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return Ok(None);
    };
    let blank;
    // The backing store is borrowed only during native encoding; no JS runs.
    let source = pixels.as_ref().and_then(|p| {
        p.as_typed_array::<u8>()
            .and_then(|p| unsafe { p.as_bytes() })
            .or_else(|| {
                p.as_typed_array::<rquickjs::U8Clamped>()
                    .and_then(|p| unsafe { p.as_bytes() })
            })
    });
    let source = if let Some(source) = source.filter(|p| p.len() == size) {
        source
    } else {
        blank = TypedArray::<u8>::new(ctx.clone(), vec![0; size])?;
        unsafe { blank.as_bytes() }.unwrap()
    };
    let Ok(bytes) = agent_browser_layout::image_encoder::encode_canvas_image(
        width, height, source, jpeg, quality,
    ) else {
        return Ok(None);
    };
    Ok(Some(TypedArray::new(ctx, bytes)?))
}

pub(crate) fn style(raw: String, p3: bool) -> Option<List<(String, u32, u32)>> {
    use color::{ColorSpaceTag, DisplayP3, Srgb, parse_color_prefix};
    let raw = raw.trim_matches([' ', '\t', '\n', '\r', '\x0c']);
    // The color crate also accepts mixed units in comma-separated legacy
    // functions. CSS requires uniform RGB units and percentages for S and L.
    let normalized;
    let raw = if let Some((name, args)) = raw.split_once('(') {
        let args = args.strip_suffix(')').unwrap_or(args);
        if args.contains(',') {
            let fields: Vec<_> = args
                .split(',')
                .map(|s| s.trim_matches([' ', '\t', '\n', '\r', '\x0c']))
                .collect();
            if !(3..=4).contains(&fields.len())
                || fields.iter().any(|s| s.eq_ignore_ascii_case("none"))
            {
                return None;
            }
            if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") {
                if fields[1..3]
                    .iter()
                    .any(|s| s.ends_with('%') != fields[0].ends_with('%'))
                {
                    return None;
                }
            } else if (name.eq_ignore_ascii_case("hsl") || name.eq_ignore_ascii_case("hsla"))
                && (!fields[1].ends_with('%') || !fields[2].ends_with('%'))
            {
                return None;
            }
            normalized = format!("{name}({})", fields.join(","));
            &normalized
        } else if !raw.ends_with(')') {
            // CSS closes open functions at EOF.
            normalized = format!("{raw})");
            &normalized
        } else {
            raw
        }
    } else if raw.to_ascii_lowercase().contains("grey") {
        normalized = raw.to_ascii_lowercase().replace("grey", "gray");
        &normalized
    } else {
        raw
    };
    let (end, color) = parse_color_prefix(raw).ok()?;
    if end != raw.len() {
        return None;
    }
    let srgb = color.to_alpha_color::<Srgb>().to_rgba8();
    let rgba = [srgb.r, srgb.g, srgb.b, srgb.a];
    let css = if color.flags.named()
        && matches!(
            color.cs,
            ColorSpaceTag::Srgb | ColorSpaceTag::Hsl | ColorSpaceTag::Hwb
        ) {
        if srgb.a == 255 {
            format!("{srgb:x}")
        } else {
            format!(
                "rgba({}, {}, {}, {})",
                srgb.r,
                srgb.g,
                srgb.b,
                color.components[3].clamp(0., 1.)
            )
        }
    } else {
        color.to_string()
    };
    let pixel = if p3 {
        color
            .to_alpha_color::<DisplayP3>()
            .components
            .map(|c| (c * 255.).round() as u8)
    } else {
        rgba
    };
    Some(List((
        css,
        u32::from_le_bytes(pixel),
        u32::from_le_bytes(rgba),
    )))
}

pub(crate) fn blend_rect(
    destination: TypedArray<'_, u8>,
    stride: usize,
    List((left, top, right, bottom)): List<(usize, usize, usize, usize)>,
    pixel: u32,
) {
    let Some(raw) = destination.as_raw() else {
        return;
    };
    if left >= right || top >= bottom || right > stride || bottom > raw.len() / 4 / stride {
        return;
    }
    // The typed array stays live and no JS runs while its bytes are borrowed.
    let dst = unsafe { &mut *raw.as_ptr() };
    let src = pixel.to_le_bytes();
    for row in dst.chunks_exact_mut(stride * 4).take(bottom).skip(top) {
        for p in row[left * 4..right * 4].chunks_exact_mut(4) {
            source_over(p, &src);
        }
    }
}

fn source_over(dst: &mut [u8], src: &[u8]) {
    let sa = u32::from(src[3]);
    if sa == 0 {
        return;
    }
    if sa == 255 || dst[3] == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let remain = u32::from(dst[3]) * (255 - sa);
    let alpha = sa * 255 + remain;
    for i in 0..3 {
        dst[i] =
            ((u32::from(src[i]) * sa * 255 + u32::from(dst[i]) * remain + alpha / 2) / alpha) as u8;
    }
    dst[3] = ((alpha + 127) / 255) as u8;
}

pub(crate) fn glyph(
    mask: TypedArray<'_, u8>,
    destination: TypedArray<'_, u8>,
    List((w, h, cw, ch)): List<(usize, usize, usize, usize)>,
    List((left, top, scale)): List<(f64, f64, f64)>,
    color: u32,
    opacity: f64,
) {
    let (Some(src), Some(dst)) = (mask.as_raw(), destination.as_raw()) else {
        return;
    };
    if [w, h, cw, ch].contains(&0)
        || w.checked_mul(h) != Some(src.len())
        || cw.checked_mul(ch).and_then(|n| n.checked_mul(4)) != Some(dst.len())
        || ![left, top, scale, opacity].iter().all(|v| v.is_finite())
        || scale <= 0.
        || opacity <= 0.
    {
        return;
    }
    let s = src.cast::<u8>().as_ptr() as usize;
    let d = dst.cast::<u8>().as_ptr() as usize;
    if s < d + dst.len() && d < s + src.len() {
        return;
    }
    // The views stay live and do not overlap; no JS runs during compositing.
    let (src, dst) = unsafe { (src.as_ref(), &mut *dst.as_ptr()) };
    let mut pixel = color.to_le_bytes();
    let x0 = (left.floor() as usize).min(cw);
    let x1 = ((left + w as f64 * scale).ceil() as usize).min(cw);
    let y0 = (top.floor() as usize).min(ch);
    let y1 = ((top + h as f64).ceil() as usize).min(ch);
    for y in y0..y1 {
        let sy = (y as f64 + 0.5 - top).floor();
        if !(0.0..h as f64).contains(&sy) {
            continue;
        }
        for x in x0..x1 {
            let sx = ((x as f64 + 0.5 - left) / scale).floor();
            if !(0.0..w as f64).contains(&sx) {
                continue;
            }
            pixel[3] = (f64::from(src[sy as usize * w + sx as usize]) * opacity).round() as u8;
            let at = (y * cw + x) * 4;
            source_over(&mut dst[at..at + 4], &pixel);
        }
    }
}

pub(crate) fn draw(
    source: TypedArray<'_, u8>,
    destination: TypedArray<'_, u8>,
    List((w, h, cw, ch)): List<(usize, usize, usize, usize)>,
    List((mut sx, mut sy, mut sw, mut sh)): List<(f64, f64, f64, f64)>,
    List((mut dx, mut dy, mut dw, mut dh)): List<(f64, f64, f64, f64)>,
    opacity: f64,
) -> bool {
    let (Some(src), Some(dst)) = (source.as_raw(), destination.as_raw()) else {
        return false;
    };
    let size = |x: usize, y: usize| x.checked_mul(y)?.checked_mul(4);
    if w == 0
        || h == 0
        || cw == 0
        || ch == 0
        || size(w, h) != Some(src.len())
        || size(cw, ch) != Some(dst.len())
        || ![sx, sy, sw, sh, dx, dy, dw, dh]
            .iter()
            .all(|v| v.is_finite())
        || sw == 0.
        || sh == 0.
        || dw == 0.
        || dh == 0.
    {
        return false;
    }
    let s = src.cast::<u8>().as_ptr() as usize;
    let d = dst.cast::<u8>().as_ptr() as usize;
    if s < d + dst.len() && d < s + src.len() {
        return false;
    }
    // Neither view can move while borrowed: the arrays are live and this
    // function calls no JS. The caller snapshots the source for self-draws.
    let (src, dst) = unsafe { (src.as_ref(), &mut *dst.as_ptr()) };
    if sw < 0. {
        sx += sw;
        sw = -sw;
    }
    if sh < 0. {
        sy += sh;
        sh = -sh;
    }
    if dw < 0. {
        dx += dw;
        dw = -dw;
    }
    if dh < 0. {
        dy += dh;
        dh = -dh;
    }
    let blend = |d: &mut [u8], s: &[u8]| {
        if opacity == 1. {
            source_over(d, s);
        } else {
            source_over(
                d,
                &[s[0], s[1], s[2], (f64::from(s[3]) * opacity).round() as u8],
            );
        }
    };
    if sx == 0.
        && sy == 0.
        && dx == 0.
        && dy == 0.
        && sw == w as f64
        && sh == h as f64
        && dw == cw as f64
        && dh == ch as f64
        && w == cw
        && h == ch
    {
        // Reduce whole pixels so the compiler can scan contiguous words. Mask
        // only the alpha byte; RGB values never decide whether a draw is opaque.
        let alpha = u32::from_ne_bytes([0, 0, 0, 255]);
        if opacity == 1.
            && src
                .as_chunks::<4>()
                .0
                .iter()
                .fold(u32::MAX, |a, &p| a & u32::from_ne_bytes(p))
                & alpha
                == alpha
        {
            dst.copy_from_slice(src);
            return true;
        }
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            blend(d, s);
        }
        return false;
    }
    let x0 = (dx.floor() as usize).min(cw);
    let x1 = ((dx + dw).ceil() as usize).min(cw);
    let y0 = (dy.floor() as usize).min(ch);
    let y1 = ((dy + dh).ceil() as usize).min(ch);
    for y in y0..y1 {
        let py = sy + ((y as f64 + 0.5 - dy) / dh) * sh;
        if !(0.0..h as f64).contains(&py) {
            continue;
        }
        for x in x0..x1 {
            let px = sx + ((x as f64 + 0.5 - dx) / dw) * sw;
            if !(0.0..w as f64).contains(&px) {
                continue;
            }
            let i = (py as usize * w + px as usize) * 4;
            let j = (y * cw + x) * 4;
            blend(&mut dst[j..j + 4], &src[i..i + 4]);
        }
    }
    false
}

/// Resample the oriented source into a new bitmap. Samples beyond the source
/// are transparent; filter taps at the edge of the crop stay inside the crop.
pub(crate) fn bitmap(
    source: TypedArray<'_, u8>,
    destination: TypedArray<'_, u8>,
    List((w, h, dw, dh)): List<(usize, usize, usize, usize)>,
    List((sx, sy, sw, sh)): List<(f64, f64, f64, f64)>,
    flip: bool,
    pixelated: bool,
) -> bool {
    let (Some(src), Some(dst)) = (source.as_raw(), destination.as_raw()) else {
        return false;
    };
    let size = |w: usize, h: usize| w.checked_mul(h)?.checked_mul(4);
    if [w, h, dw, dh].contains(&0)
        || size(w, h) != Some(src.len())
        || size(dw, dh) != Some(dst.len())
        || ![sx, sy, sw, sh].iter().all(|x| x.is_finite())
        || sw <= 0.
        || sh <= 0.
    {
        return false;
    }
    let s = src.cast::<u8>().as_ptr() as usize;
    let d = dst.cast::<u8>().as_ptr() as usize;
    if s < d + dst.len() && d < s + src.len() {
        return false;
    }
    // Both non-overlapping views are rooted and no JS runs during sampling.
    let (src, dst) = unsafe { (src.as_ref(), &mut *dst.as_ptr()) };
    let sample = |x: i64, y: i64| -> &[u8] {
        if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
            return &[0; 4];
        }
        let i = (y as usize * w + x as usize) * 4;
        &src[i..i + 4]
    };
    let axis = |i: usize, n: usize, start: f64, span: f64, limit: usize| {
        let pos = start + (i as f64 + 0.5) * span / n as f64;
        // Edge extension for upscaling a cropped image.
        (pos - 0.5)
            .min((start + span).ceil() - 1.)
            .max(start.floor())
            .clamp(-1., limit as f64)
    };
    for (y, row) in dst.chunks_exact_mut(dw * 4).enumerate() {
        let py = axis(if flip { dh - 1 - y } else { y }, dh, sy, sh, h);
        for (x, p) in row.chunks_exact_mut(4).enumerate() {
            let px = axis(x, dw, sx, sw, w);
            let x0 = px.floor() as i64;
            let y0 = py.floor() as i64;
            let fx = px - px.floor();
            let fy = py - py.floor();
            if pixelated || (fx == 0. && fy == 0.) {
                p.copy_from_slice(sample(x0 + i64::from(fx >= 0.5), y0 + i64::from(fy >= 0.5)));
                continue;
            }
            // Interpolate premultiplied channels so hidden colors at transparent
            // edges cannot bleed into the visible image.
            let mut rgba = [0.; 4];
            for (x, y, k) in [
                (x0, y0, (1. - fx) * (1. - fy)),
                (x0 + 1, y0, fx * (1. - fy)),
                (x0, y0 + 1, (1. - fx) * fy),
                (x0 + 1, y0 + 1, fx * fy),
            ] {
                let s = sample(x, y);
                let weight = k * f64::from(s[3]);
                rgba[3] += weight;
                for i in 0..3 {
                    rgba[i] += weight * f64::from(s[i]);
                }
            }
            p[3] = rgba[3].round() as u8;
            for i in 0..3 {
                p[i] = if p[3] == 0 {
                    0
                } else {
                    (rgba[i] / rgba[3]).round() as u8
                };
            }
        }
    }
    true
}
