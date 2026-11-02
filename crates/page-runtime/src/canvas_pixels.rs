//! Draw unpremultiplied RGBA samples onto the canvas backing store.
use rquickjs::{TypedArray, convert::List};

pub(crate) fn style(
    raw: String,
    p3: bool,
    current: rquickjs::function::Opt<String>,
) -> Option<List<(String, u32, u32)>> {
    use color::{ColorSpaceTag, DisplayP3};
    let color = agent_browser_layout::style::parse_color(&raw, current.0.as_deref())?;
    let srgb = agent_browser_layout::style::srgb_pixel(color);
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
        agent_browser_layout::style::serialize_css_color(color, &raw)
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

pub(crate) fn fill_rounded(
    destination: TypedArray<'_, u8>,
    stride: usize,
    List((x, y, w, h)): List<(f32, f32, f32, f32)>,
    radii: Vec<f32>,
    List((cl, ct, cr, cb)): List<(usize, usize, usize, usize)>,
    pixel: u32,
) -> Option<List<(usize, usize, usize, usize)>> {
    use agent_browser_layout::{CornerRadius, RoundedBox, rounded_box_span};
    if radii.len() != 8 || stride == 0 || cl >= cr || ct >= cb || cr > stride {
        return None;
    }
    let mut corners = std::array::from_fn(|i| CornerRadius {
        horizontal: radii[2 * i],
        vertical: radii[2 * i + 1],
    });
    if w < 0. {
        corners.swap(0, 1);
        corners.swap(2, 3);
    }
    if h < 0. {
        corners.swap(0, 3);
        corners.swap(1, 2);
    }
    let box_rect = RoundedBox {
        x: x.min(x + w),
        y: y.min(y + h),
        width: w.abs(),
        height: h.abs(),
        radii: corners,
    };
    let edge = |v: f32| (v - 0.5).ceil() as usize;
    let l = cl.max(edge(box_rect.x));
    let r = cr.min(edge(box_rect.x + box_rect.width));
    let t = ct.max(edge(box_rect.y));
    let b = cb.min(edge(box_rect.y + box_rect.height));
    let src = pixel.to_le_bytes();
    if l >= r || t >= b || src[3] == 0 {
        return None;
    }
    let buffer = destination.arraybuffer().ok()?;
    if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(buffer.as_value().as_raw()) } {
        return None;
    }
    let raw = destination.as_raw()?;
    if b > raw.len() / 4 / stride {
        return None;
    }
    // The rooted, unshared view has room for every clipped row; no JS runs here.
    let (dst, _) = unsafe { &mut *raw.as_ptr() }.as_chunks_mut::<4>();
    for y in t..b {
        if let Some((left, right)) = rounded_box_span(&box_rect, y as f32 + 0.5) {
            let left = l.max(edge(left));
            let right = r.min(edge(right));
            if left >= right {
                continue;
            }
            let row = &mut dst[y * stride + left..y * stride + right];
            if src[3] == 255 {
                row.fill(src);
            } else {
                for p in row {
                    source_over(p, &src);
                }
            }
        }
    }
    Some(List((l, t, r, b)))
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

pub(crate) fn copy_rows<'js>(
    src: TypedArray<'js, rquickjs::U8Clamped>,
    dst: TypedArray<'js, rquickjs::U8Clamped>,
    List((src_stride, dst_stride, width, rows, sx, dx)): List<(
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    )>,
) -> rquickjs::Result<bool> {
    if rows == 0 || width == 0 || width > src_stride || width > dst_stride {
        return Ok(false);
    }
    for view in [&src, &dst] {
        let buffer = view.arraybuffer()?;
        if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(buffer.as_value().as_raw()) } {
            return Ok(false);
        }
    }
    let (Some(src), Some(dst)) = (src.as_raw(), dst.as_raw()) else {
        return Ok(false);
    };
    let span = |stride: usize| (rows - 1).checked_mul(stride)?.checked_add(width);
    let (Some(slen), Some(dlen)) = (span(src_stride), span(dst_stride)) else {
        return Ok(false);
    };
    if sx > src.len() || slen > src.len() - sx || dx > dst.len() || dlen > dst.len() - dx {
        return Ok(false);
    }
    let s = src.cast::<u8>().as_ptr().wrapping_add(sx);
    let d = dst.cast::<u8>().as_ptr().wrapping_add(dx);
    if (s as usize) < d as usize + dlen && (d as usize) < s as usize + slen {
        return Ok(false);
    }
    // Only borrow the validated, disjoint spans of the two unshared, live views.
    // No JS runs while copying.
    let (source, dest) = unsafe {
        (
            std::slice::from_raw_parts(s, slen),
            std::slice::from_raw_parts_mut(d, dlen),
        )
    };
    for (s, d) in source.chunks(src_stride).zip(dest.chunks_mut(dst_stride)) {
        d[..width].copy_from_slice(&s[..width]);
    }
    Ok(true)
}

pub(crate) fn draw<'js>(
    source: TypedArray<'js, u8>,
    destination: TypedArray<'js, u8>,
    List((w, h, cw, ch)): List<(usize, usize, usize, usize)>,
    List((mut sx, mut sy, mut sw, mut sh)): List<(f64, f64, f64, f64)>,
    List((mut dx, mut dy, mut dw, mut dh)): List<(f64, f64, f64, f64)>,
    opacity: f64,
    region: Option<rquickjs::Array<'js>>,
) -> rquickjs::Result<bool> {
    use crate::canvas_composite::{self, Mode};
    // Read every JS property before taking native buffer views: accessors can detach them.
    let (cl, ct, cr, cb, op, mut matrix, mask_view) = if let Some(r) = region {
        let (m, v) = if r.len() == 7 {
            (
                Some(r.get::<List<(f64, f64, f64, f64, f64, f64)>>(5)?),
                r.get::<Option<TypedArray<'js, u8>>>(6)?,
            )
        } else {
            (None, None)
        };
        (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, m, v)
    } else {
        (0, 0, cw, ch, 0, None, None)
    };
    // Reject shared backing stores before borrowing disjoint slices.
    if ![&source, &destination].into_iter().all(|view| {
        view.arraybuffer()
            .is_ok_and(|b| unsafe { rquickjs::qjs::JS_IsArrayBuffer(b.as_value().as_raw()) })
    }) {
        return Ok(false);
    }
    let (Some(src), Some(dst)) = (source.as_raw(), destination.as_raw()) else {
        return Ok(false);
    };
    let Some(op) = canvas_composite::mode(op) else {
        return Ok(false);
    };
    if cr > cw || cb > ch || cl >= cr || ct >= cb {
        return Ok(false);
    }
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
        return Ok(false);
    }
    let s = src.cast::<u8>().as_ptr() as usize;
    let d = dst.cast::<u8>().as_ptr() as usize;
    if s < d + dst.len() && d < s + src.len() {
        return Ok(false);
    }
    let mask = if let Some(view) = &mask_view {
        if !view
            .arraybuffer()
            .is_ok_and(|b| unsafe { rquickjs::qjs::JS_IsArrayBuffer(b.as_value().as_raw()) })
        {
            return Ok(false);
        }
        let Some(raw) = view.as_raw() else {
            return Ok(false);
        };
        let m = raw.cast::<u8>().as_ptr() as usize;
        if raw.len() != cw * ch || (m < d + dst.len() && d < m + raw.len()) {
            return Ok(false);
        }
        // The unshared mask stays rooted and is disjoint from the writable view.
        Some(unsafe { raw.as_ref() })
    } else {
        None
    };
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
    // Axis-aligned video (including mirrored self-view) can reuse the column
    // sampler. Keep fractional edges on the inverse-mapped coverage path.
    if let Some(List((a, 0., 0., d, e, f))) = matrix {
        let (x, y, width, height) = (a * dx + e, d * dy + f, a * dw, d * dh);
        if mask.is_none()
            && width != 0.
            && height != 0.
            && [x, y, width, height].iter().all(|v| v.fract() == 0.)
        {
            dx = x + width.min(0.);
            dy = y + height.min(0.);
            dw = width.abs();
            dh = height.abs();
            if width < 0. {
                sx += sw;
                sw = -sw;
            }
            if height < 0. {
                sy += sh;
                sh = -sh;
            }
            matrix = None;
        }
    }
    let blend = |d: &mut [u8], s: &[u8]| {
        let faded;
        let s = if opacity == 1. {
            s
        } else {
            faded = [s[0], s[1], s[2], (f64::from(s[3]) * opacity).round() as u8];
            &faded
        };
        if op == Mode::SourceOver {
            source_over(d, s);
        } else {
            canvas_composite::pixel(d, s, op);
        }
    };
    if let Some(List((a, b, c, d, e, f))) = matrix {
        let det = a * d - b * c;
        if det == 0. || !det.is_finite() {
            return Ok(false);
        }
        let x = a * dx + c * dy + e;
        let y = b * dx + d * dy + f;
        let (ux, uy, vx, vy) = (a * dw, b * dw, c * dh, d * dh);
        let unbounded = canvas_composite::clears_outside(op);
        let (l, t, r, bottom) = if unbounded {
            (cl, ct, cr, cb)
        } else {
            (
                cl.max((x + ux.min(0.) + vx.min(0.)).floor() as usize),
                ct.max((y + uy.min(0.) + vy.min(0.)).floor() as usize),
                cr.min((x + ux.max(0.) + vx.max(0.)).ceil() as usize),
                cb.min((y + uy.max(0.) + vy.max(0.)).ceil() as usize),
            )
        };
        for row in t..bottom {
            let ry = row as f64 + 0.5 - y;
            for col in l..r {
                let index = row * cw + col;
                if mask.is_some_and(|m| m[index] == 0) {
                    continue;
                }
                let rx = col as f64 + 0.5 - x;
                let u = (d * rx - c * ry) / det / dw;
                let v = (a * ry - b * rx) / det / dh;
                let (px, py) = (sx + sw * u, sy + sh * v);
                let dst = &mut dst[index * 4..index * 4 + 4];
                if (0.0..1.).contains(&u)
                    && (0.0..1.).contains(&v)
                    && (0.0..w as f64).contains(&px)
                    && (0.0..h as f64).contains(&py)
                {
                    let i = (py as usize * w + px as usize) * 4;
                    blend(dst, &src[i..i + 4]);
                } else if unbounded {
                    dst.fill(0);
                }
            }
        }
        return Ok(false);
    }
    let mirrored = sx == w as f64 && sw == -(w as f64);
    if (mirrored || (sx == 0. && sw == w as f64))
        && sy == 0.
        && dx == 0.
        && dy == 0.
        && sh == h as f64
        && dw == cw as f64
        && dh == ch as f64
        && w == cw
        && h == ch
        && cl == 0
        && ct == 0
        && cr == cw
        && cb == ch
    {
        // The AND reduction vectorizes. Common opaque draws remain a bulk copy.
        if op == Mode::SourceOver
            && opacity == 1.
            && src.chunks_exact(4).fold(255, |a, p| a & p[3]) == 255
        {
            if mirrored {
                let (pixels, _) = src.as_chunks::<4>();
                let (output, _) = dst.as_chunks_mut::<4>();
                for (row, target) in pixels.chunks_exact(w).zip(output.chunks_exact_mut(w)) {
                    for (out, pixel) in target.iter_mut().zip(row.iter().rev()) {
                        *out = *pixel;
                    }
                }
            } else {
                dst.copy_from_slice(src);
            }
            return Ok(true);
        }
        if !mirrored {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                blend(d, s);
            }
            return Ok(false);
        }
    }
    let x0 = (dx.floor() as usize).min(cw);
    let x1 = ((dx + dw).ceil() as usize).min(cw);
    let y0 = (dy.floor() as usize).min(ch);
    let y1 = ((dy + dh).ceil() as usize).min(ch);
    let unbounded = canvas_composite::clears_outside(op);
    let (l, t, r, b) = if unbounded {
        (cl, ct, cr, cb)
    } else {
        (cl.max(x0), ct.max(y0), cr.min(x1), cb.min(y1))
    };
    if l >= r {
        return Ok(false);
    }
    // The horizontal sample is identical on every output row. Compute it once
    // rather than dividing and checking the crop again per pixel on scaled frames.
    let mut offsets = [usize::MAX; 128];
    for left in (l..r).step_by(offsets.len()) {
        let cols = (r - left).min(offsets.len());
        let columns = &mut offsets[..cols];
        for (x, offset) in (left..).zip(columns.iter_mut()) {
            let px = sx + ((x as f64 + 0.5 - dx) / dw) * sw;
            *offset = if x >= x0 && x < x1 && (0.0..w as f64).contains(&px) {
                px as usize * 4
            } else {
                usize::MAX
            };
        }
        for y in t..b {
            let row = &mut dst[(y * cw + left) * 4..(y * cw + left + cols) * 4];
            let py = sy + ((y as f64 + 0.5 - dy) / dh) * sh;
            if y < y0 || y >= y1 || !(0.0..h as f64).contains(&py) {
                if unbounded {
                    row.fill(0);
                }
                continue;
            }
            let source_row = &src[py as usize * w * 4..];
            if op == Mode::SourceOver && opacity == 1. {
                for (d, &i) in row.chunks_exact_mut(4).zip(columns.iter()) {
                    if i != usize::MAX {
                        source_over(d, &source_row[i..i + 4]);
                    }
                }
            } else {
                for (d, &i) in row.chunks_exact_mut(4).zip(columns.iter()) {
                    if i != usize::MAX {
                        blend(d, &source_row[i..i + 4]);
                    } else if unbounded {
                        d.fill(0);
                    }
                }
            }
        }
    }
    Ok(false)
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
