//! Draw unpremultiplied RGBA samples onto the canvas backing store.
use rquickjs::{convert::List, TypedArray};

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

pub(crate) fn draw(
    source: TypedArray<'_, u8>,
    destination: TypedArray<'_, u8>,
    List((w, h, cw, ch)): List<(usize, usize, usize, usize)>,
    List((mut sx, mut sy, mut sw, mut sh)): List<(f64, f64, f64, f64)>,
    List((mut dx, mut dy, mut dw, mut dh)): List<(f64, f64, f64, f64)>,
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
        // The AND reduction vectorizes. Common opaque draws remain a bulk copy.
        if src.chunks_exact(4).fold(255, |a, p| a & p[3]) == 255 {
            dst.copy_from_slice(src);
            return true;
        }
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            source_over(d, s);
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
            source_over(&mut dst[j..j + 4], &src[i..i + 4]);
        }
    }
    false
}
