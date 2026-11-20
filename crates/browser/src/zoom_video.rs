use agent_browser_layout::Framebuffer;
use std::io::Read;

pub(crate) fn snapshot(id: u32, since: u64) -> Option<(u64, Option<Vec<u8>>)> {
    let path = format!("{}-video-{id}.frame", crate::zoom_media_ipc::prefix());
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 48];
    file.read_exact(&mut header).ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    let at = u64::from_le_bytes(header[40..48].try_into().ok()?);
    if at > now || now - at > 3000 {
        return None;
    }
    if since == at {
        return Some((at, None));
    }
    let mut bytes = header.to_vec();
    file.take(67_108_865).read_to_end(&mut bytes).ok()?;
    decode(&bytes, id, now).map(|(at, png)| (at, Some(png)))
}

fn decode(bytes: &[u8], id: u32, now: u64) -> Option<(u64, Vec<u8>)> {
    if bytes.len() < 48 || (&bytes[..4] != b"ZVF1" && &bytes[..4] != b"ZVR1") {
        return None;
    }
    let read = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    if read(4) != id as usize {
        return None;
    }
    let (width, height, x, y, w, h) = (read(8), read(12), read(16), read(20), read(24), read(28));
    let rotation = read(32);
    let limited = read(36) == 1;
    let at = u64::from_le_bytes(bytes[40..48].try_into().unwrap());
    if at > now
        || now - at > 3000
        || width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || w == 0
        || h == 0
        || x + w > width
        || y + h > height
    {
        return None;
    }
    let size = width * height;
    let chroma = width.div_ceil(2) * height.div_ceil(2);
    let rgba = &bytes[..4] == b"ZVR1";
    if bytes.len() != 48 + if rgba { size * 4 } else { size + 2 * chroma } {
        return None;
    }
    let turn = match rotation {
        0 => 0,
        1 | 90 => 1,
        2 | 180 => 2,
        3 | 270 => 3,
        _ => return None,
    };
    let scale = 320.0_f64 / (w.max(h) as f64);
    let ow = ((w as f64 * scale.min(1.0)).round() as usize).max(1);
    let oh = ((h as f64 * scale.min(1.0)).round() as usize).max(1);
    let (rw, rh) = if turn % 2 == 0 { (ow, oh) } else { (oh, ow) };
    let mut out = Framebuffer::new(rw as u32, rh as u32, [0, 0, 0, 255]);
    for py in 0..oh {
        for px in 0..ow {
            let sx = x + px * w / ow;
            let sy = y + py * h / oh;
            let uv = (sy / 2) * width.div_ceil(2) + sx / 2;
            let (dx, dy) = match turn {
                1 => (oh - 1 - py, px),
                2 => (ow - 1 - px, oh - 1 - py),
                3 => (py, ow - 1 - px),
                _ => (px, py),
            };
            if rgba {
                let start = 48 + (sy * width + sx) * 4;
                out.pixels[dy * rw + dx] = bytes[start..start + 4].try_into().ok()?;
                continue;
            }
            let yy = bytes[48 + sy * width + sx] as i32;
            let u = bytes[48 + size + uv] as i32 - 128;
            let v = bytes[48 + size + chroma + uv] as i32 - 128;
            let (r, g, b) = if limited {
                let c = (yy - 16).max(0) * 298;
                (
                    (c + 409 * v + 128) >> 8,
                    (c - 100 * u - 208 * v + 128) >> 8,
                    (c + 516 * u + 128) >> 8,
                )
            } else {
                (
                    yy + ((1436 * v) >> 10),
                    yy - ((352 * u + 731 * v) >> 10),
                    yy + ((1815 * u) >> 10),
                )
            };
            out.pixels[dy * rw + dx] = [
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
                255,
            ];
        }
    }
    Some((at, out.to_png()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame() -> Vec<u8> {
        let mut bytes = vec![0; 48];
        bytes[..4].copy_from_slice(b"ZVF1");
        for (i, v) in [42u32, 4, 2, 2, 0, 2, 2, 0, 1].into_iter().enumerate() {
            bytes[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        bytes[40..48].copy_from_slice(&1000u64.to_le_bytes());
        // The right half is red; the left half must be cropped away.
        bytes.extend([16, 16, 81, 81, 16, 16, 81, 81, 128, 90, 128, 240]);
        bytes
    }
    #[test]
    fn decodes_received_crop_and_rejects_missing_stale_or_wrong_participant() {
        let source = frame();
        let (at, png) = decode(&source, 42, 1100).unwrap();
        assert_eq!(at, 1000);
        let image = agent_browser_layout::image_decoder::decode_png(&png).unwrap();
        assert_eq!((image.framebuffer.width, image.framebuffer.height), (2, 2));
        assert!(
            image
                .framebuffer
                .pixels
                .iter()
                .all(|p| p[0] > 250 && p[1] < 3 && p[2] < 3 && p[3] == 255)
        );
        assert!(decode(&source, 41, 1100).is_none());
        assert!(decode(&source, 42, 999).is_none());
        assert!(decode(&source, 42, 4001).is_none());
        for length in 0..source.len() {
            assert!(decode(&source[..length], 42, 1100).is_none());
        }
        let mut invalid = source;
        invalid[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&invalid, 42, 1100).is_none());
    }
    #[test]
    fn self_preview_preserves_rgba_pixels() {
        let mut source = frame();
        source[..4].copy_from_slice(b"ZVR1");
        source.truncate(48);
        source.extend([10, 20, 30, 255].repeat(8));
        let (_, png) = decode(&source, 42, 1000).unwrap();
        let image = agent_browser_layout::image_decoder::decode_png(&png).unwrap();
        assert_eq!((image.framebuffer.width, image.framebuffer.height), (2, 2));
        assert!(
            image
                .framebuffer
                .pixels
                .iter()
                .all(|p| *p == [10, 20, 30, 255])
        );
        source.pop();
        assert!(decode(&source, 42, 1000).is_none());
    }
    #[test]
    fn preserves_rotation_and_padded_rows_in_actual_png() {
        let mut source = frame();
        source[16..20].copy_from_slice(&0u32.to_le_bytes());
        source[24..28].copy_from_slice(&4u32.to_le_bytes());
        source[32..36].copy_from_slice(&90u32.to_le_bytes());
        let (_, png) = decode(&source, 42, 1000).unwrap();
        let image = agent_browser_layout::image_decoder::decode_png(&png).unwrap();
        assert_eq!((image.framebuffer.width, image.framebuffer.height), (2, 4));
        assert_eq!(image.framebuffer.get_pixel(0, 0), Some([0, 0, 0, 255]));
        assert!(image.framebuffer.get_pixel(0, 3).unwrap()[0] > 250);
    }
}
