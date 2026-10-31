//! Intrinsic display dimensions from ISO Base Media File Format track headers.

fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
        let kind = data.get(4..8)?;
        let (header, size) = match size {
            0 => (8, data.len()),
            1 => (
                16,
                usize::try_from(u64::from_be_bytes(data.get(8..16)?.try_into().ok()?)).ok()?,
            ),
            size => (8, size as usize),
        };
        let payload = data.get(header..size)?;
        data = &data[size..];
        Some((kind, payload))
    })
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data)
        .find(|(name, _)| name == kind)
        .map(|(_, body)| body)
}

pub fn video_size(data: &[u8]) -> Option<[u32; 2]> {
    boxes(child(data, b"moov")?)
        .filter(|(name, _)| name == b"trak")
        .find_map(|(_, track)| {
            let handler = child(child(track, b"mdia")?, b"hdlr")?;
            if handler.get(8..12)? != b"vide" {
                return None;
            }
            let header = child(track, b"tkhd")?;
            let matrix = match header.first()? {
                0 => 40,
                1 => 52,
                _ => return None,
            };
            let word = |offset| {
                Some(u32::from_be_bytes(
                    header.get(offset..offset + 4)?.try_into().ok()?,
                ))
            };
            let dimension = |offset| word(offset).map(|v| ((u64::from(v) + 32768) >> 16) as u32);
            let mut size = [dimension(matrix + 36)?, dimension(matrix + 40)?];
            if size.contains(&0) {
                return None;
            }
            // A quarter-turn exchanges the presentation axes.
            if word(matrix)? == 0
                && word(matrix + 16)? == 0
                && word(matrix + 4)? != 0
                && word(matrix + 12)? != 0
            {
                size.swap(0, 1);
            }
            Some(size)
        })
}
