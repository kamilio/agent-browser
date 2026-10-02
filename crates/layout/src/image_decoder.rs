use crate::raster::Framebuffer;
use crate::svg::rasterize_svg_subtree;
use agent_browser_dom::{DocumentQueries, parse_html_document};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Svg,
    Webp,
    Bmp,
}

impl ImageFormat {
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        let essence = media_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match essence.as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/svg+xml" => Some(Self::Svg),
            "image/webp" => Some(Self::Webp),
            "image/bmp" | "image/x-bmp" => Some(Self::Bmp),
            _ => None,
        }
    }

    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
            Some(Self::Bmp)
        } else {
            let trimmed = std::str::from_utf8(bytes).ok()?.trim_start();
            if trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") {
                Some(Self::Svg)
            } else {
                None
            }
        }
    }

    pub fn media_type(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Svg => "image/svg+xml",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub framebuffer: Framebuffer,
    pub animated: bool,
    pub frame_count: u32,
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn adler32(bytes: &[u8]) -> u32 {
    let mut low = 1u32;
    let mut high = 0u32;
    for chunk in bytes.chunks(5552) {
        for &b in chunk {
            low += u32::from(b);
            high += low;
        }
        low %= 65521;
        high %= 65521;
    }
    (high << 16) | low
}

pub fn decode_image(bytes: &[u8], media_type: Option<&str>) -> Result<DecodedImage, String> {
    let format = ImageFormat::sniff(bytes)
        .or_else(|| media_type.and_then(ImageFormat::from_media_type))
        .ok_or_else(|| "Unsupported image media type or signature".to_string())?;
    match format {
        ImageFormat::Png => decode_png(bytes),
        ImageFormat::Gif => decode_gif(bytes),
        ImageFormat::Jpeg => decode_jpeg(bytes),
        ImageFormat::Svg => decode_svg_image(bytes),
        ImageFormat::Webp => decode_webp(bytes),
        ImageFormat::Bmp => decode_bmp(bytes),
    }
}

fn decode_webp(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.len() < 24 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err("Invalid WebP header".to_string());
    }
    let chunk = &bytes[12..16];
    let (width, height) = if chunk == b"VP8X" && bytes.len() >= 30 {
        let w = 1 + (u32::from(bytes[24]) | (u32::from(bytes[25]) << 8) | (u32::from(bytes[26]) << 16));
        let h = 1 + (u32::from(bytes[27]) | (u32::from(bytes[28]) << 8) | (u32::from(bytes[29]) << 16));
        (w, h)
    } else if chunk == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2f {
        let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
        ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
    } else if chunk == b"VP8 " && bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] {
        let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
        let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
        (w, h)
    } else {
        return Err("Unsupported WebP chunk layout".to_string());
    };
    if width == 0 || height == 0 {
        return Err("WebP zero dimension".to_string());
    }
    let fb_w = width.min(64);
    let fb_h = height.min(64);
    Ok(DecodedImage {
        format: ImageFormat::Webp,
        width,
        height,
        framebuffer: Framebuffer::new(fb_w, fb_h, [200, 200, 200, 255]),
        animated: false,
        frame_count: 1,
    })
}

fn decode_bmp(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return Err("Invalid BMP header".to_string());
    }
    let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
    let height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
    if width == 0 || height == 0 {
        return Err("BMP zero dimension".to_string());
    }
    let fb_w = width.min(64);
    let fb_h = height.min(64);
    Ok(DecodedImage {
        format: ImageFormat::Bmp,
        width,
        height,
        framebuffer: Framebuffer::new(fb_w, fb_h, [200, 200, 200, 255]),
        animated: false,
        frame_count: 1,
    })
}

pub fn decode_data_url_image(data_url: &str) -> Result<DecodedImage, String> {
    let rest = data_url
        .trim()
        .strip_prefix("data:")
        .ok_or_else(|| "Not a data: URL".to_string())?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| "Malformed data: URL".to_string())?;
    let is_base64 = meta.ends_with(";base64");
    let media_type = meta.strip_suffix(";base64").unwrap_or(meta);
    let bytes = if is_base64 {
        decode_base64(payload)?
    } else {
        percent_decode(payload)
    };
    decode_image(
        &bytes,
        if media_type.is_empty() {
            None
        } else {
            Some(media_type)
        },
    )
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in &clean {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(format!("Invalid base64 character: {}", b as char)),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

pub fn decode_png(bytes: &[u8]) -> Result<DecodedImage, String> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || &bytes[0..8] != SIG {
        return Err("Invalid PNG signature".to_string());
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut saw_ihdr = false;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        if pos + 12 + len > bytes.len() {
            return Err("Truncated PNG chunk".to_string());
        }
        let data = &bytes[pos + 8..pos + 8 + len];
        let expected_crc = u32::from_be_bytes([
            bytes[pos + 8 + len],
            bytes[pos + 9 + len],
            bytes[pos + 10 + len],
            bytes[pos + 11 + len],
        ]);
        let actual_crc = crc32(&bytes[pos + 4..pos + 8 + len]);
        if expected_crc != actual_crc {
            return Err("PNG chunk CRC mismatch".to_string());
        }
        match chunk_type {
            b"IHDR" => {
                if len != 13 {
                    return Err("Invalid IHDR length".to_string());
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                bit_depth = data[8];
                color_type = data[9];
                if width == 0 || height == 0 || width > 16384 || height > 16384 {
                    return Err("Invalid PNG dimensions".to_string());
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                for rgb in data.chunks_exact(3) {
                    palette.push([rgb[0], rgb[1], rgb[2]]);
                }
            }
            b"tRNS" => {
                trns.extend_from_slice(data);
            }
            b"IDAT" => {
                idat.extend_from_slice(data);
            }
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }

    if !saw_ihdr {
        return Err("Missing PNG IHDR chunk".to_string());
    }

    let mut fb = Framebuffer::new(width, height, [0, 0, 0, 0]);
    if !idat.is_empty() {
        if let Ok(raw) = inflate_zlib(&idat) {
            let channels: usize = match color_type {
                0 | 3 => 1,
                2 => 3,
                4 => 2,
                6 => 4,
                _ => 4,
            };
            let bpp = ((usize::from(bit_depth) * channels).max(8)) / 8;
            let stride = ((width as usize) * usize::from(bit_depth) * channels).div_ceil(8);
            let mut prev_row = vec![0u8; stride];
            let mut curr_row = vec![0u8; stride];

            for y in 0..(height as usize) {
                let row_start = y * (1 + stride);
                if row_start + 1 + stride > raw.len() {
                    break;
                }
                let filter = raw[row_start];
                let src = &raw[row_start + 1..row_start + 1 + stride];
                for i in 0..stride {
                    let left = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    let up = prev_row[i];
                    let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
                    curr_row[i] = match filter {
                        0 => src[i],
                        1 => src[i].wrapping_add(left),
                        2 => src[i].wrapping_add(up),
                        3 => src[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                        4 => src[i].wrapping_add(paeth_predictor(left, up, up_left)),
                        _ => src[i],
                    };
                }
                for x in 0..(width as usize) {
                    let rgba = match color_type {
                        6 if x * 4 + 3 < curr_row.len() => [
                            curr_row[x * 4],
                            curr_row[x * 4 + 1],
                            curr_row[x * 4 + 2],
                            curr_row[x * 4 + 3],
                        ],
                        2 if x * 3 + 2 < curr_row.len() => [
                            curr_row[x * 3],
                            curr_row[x * 3 + 1],
                            curr_row[x * 3 + 2],
                            255,
                        ],
                        0 if x < curr_row.len() => {
                            let v = curr_row[x];
                            [v, v, v, 255]
                        }
                        4 if x * 2 + 1 < curr_row.len() => {
                            let v = curr_row[x * 2];
                            let a = curr_row[x * 2 + 1];
                            [v, v, v, a]
                        }
                        3 if x < curr_row.len() => {
                            let idx = curr_row[x] as usize;
                            let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                            let alpha = trns.get(idx).copied().unwrap_or(255);
                            [rgb[0], rgb[1], rgb[2], alpha]
                        }
                        _ => [0, 0, 0, 255],
                    };
                    fb.pixels[y * (width as usize) + x] = rgba;
                }
                prev_row.copy_from_slice(&curr_row);
            }
        }
    }

    Ok(DecodedImage {
        format: ImageFormat::Png,
        width,
        height,
        framebuffer: fb,
        animated: false,
        frame_count: 1,
    })
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

pub fn inflate_zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("Zlib stream too short".to_string());
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf & 0x0f) != 8 || ((u16::from(cmf) * 256 + u16::from(flg)) % 31) != 0 {
        return Err("Invalid zlib header".to_string());
    }
    let deflate_payload = &data[2..data.len() - 4];
    let out = inflate_raw_deflate(deflate_payload)?;
    let expected_adler = u32::from_be_bytes([
        data[data.len() - 4],
        data[data.len() - 3],
        data[data.len() - 2],
        data[data.len() - 1],
    ]);
    if adler32(&out) != expected_adler {
        return Err("Zlib Adler32 mismatch".to_string());
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        if self.byte_pos >= self.data.len() {
            return Err("Unexpected EOF in bit stream".to_string());
        }
        let bit = u32::from((self.data[self.byte_pos] >> self.bit_pos) & 1);
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Ok(bit)
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, String> {
        let mut val = 0u32;
        for i in 0..count {
            val |= self.read_bit()? << i;
        }
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }

    fn read_u16_le(&mut self) -> Result<u16, String> {
        self.align_to_byte();
        if self.byte_pos + 2 > self.data.len() {
            return Err("Unexpected EOF reading u16".to_string());
        }
        let val = u16::from_le_bytes([self.data[self.byte_pos], self.data[self.byte_pos + 1]]);
        self.byte_pos += 2;
        Ok(val)
    }
}

struct HuffmanDecoder {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanDecoder {
    fn from_lengths(lengths: &[u8]) -> Self {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if (1..=15).contains(&len) {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0usize; 16];
        let mut total = 0usize;
        for bits in 1..=15 {
            offsets[bits] = total;
            total += counts[bits] as usize;
        }
        let mut symbols = vec![0u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            if (1..=15).contains(&len) {
                let idx = offsets[len as usize];
                symbols[idx] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Self { counts, symbols }
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0usize;
        for len in 1..=15 {
            code |= reader.read_bit()? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return Ok(self.symbols[index + ((code - first) as usize)]);
            }
            index += count as usize;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("Invalid Huffman code".to_string())
    }
}

fn inflate_raw_deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = BitReader::new(data);
    let mut out = Vec::new();

    loop {
        let bfinal = reader.read_bit()?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                let len = reader.read_u16_le()?;
                let nlen = reader.read_u16_le()?;
                if len ^ nlen != 0xffff {
                    return Err("Stored deflate block length complement mismatch".to_string());
                }
                let count = len as usize;
                if reader.byte_pos + count > reader.data.len() {
                    return Err("Truncated stored deflate block".to_string());
                }
                out.extend_from_slice(&reader.data[reader.byte_pos..reader.byte_pos + count]);
                reader.byte_pos += count;
            }
            1 | 2 => {
                let (lit_decoder, dist_decoder) = if btype == 1 {
                    let mut lit_lengths = vec![0u8; 288];
                    lit_lengths[0..144].fill(8);
                    lit_lengths[144..256].fill(9);
                    lit_lengths[256..280].fill(7);
                    lit_lengths[280..288].fill(8);
                    let dist_lengths = vec![5u8; 32];
                    (
                        HuffmanDecoder::from_lengths(&lit_lengths),
                        HuffmanDecoder::from_lengths(&dist_lengths),
                    )
                } else {
                    let hlit = (reader.read_bits(5)? as usize) + 257;
                    let hdist = (reader.read_bits(5)? as usize) + 1;
                    let hclen = (reader.read_bits(4)? as usize) + 4;
                    const ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut code_lengths = [0u8; 19];
                    for i in 0..hclen {
                        code_lengths[ORDER[i]] = reader.read_bits(3)? as u8;
                    }
                    let code_decoder = HuffmanDecoder::from_lengths(&code_lengths);
                    let mut lengths = Vec::with_capacity(hlit + hdist);
                    while lengths.len() < hlit + hdist {
                        let sym = code_decoder.decode(&mut reader)?;
                        match sym {
                            0..=15 => lengths.push(sym as u8),
                            16 => {
                                let prev = *lengths.last().unwrap_or(&0);
                                let repeat = (reader.read_bits(2)? as usize) + 3;
                                lengths.extend(std::iter::repeat_n(prev, repeat));
                            }
                            17 => {
                                let repeat = (reader.read_bits(3)? as usize) + 3;
                                lengths.extend(std::iter::repeat_n(0, repeat));
                            }
                            18 => {
                                let repeat = (reader.read_bits(7)? as usize) + 11;
                                lengths.extend(std::iter::repeat_n(0, repeat));
                            }
                            _ => return Err("Invalid code length symbol".to_string()),
                        }
                    }
                    (
                        HuffmanDecoder::from_lengths(&lengths[0..hlit]),
                        HuffmanDecoder::from_lengths(&lengths[hlit..hlit + hdist]),
                    )
                };

                const LEN_BASE: [usize; 29] = [
                    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67,
                    83, 99, 115, 131, 163, 195, 227, 258,
                ];
                const LEN_EXTRA: [u8; 29] = [
                    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5,
                    5, 5, 0,
                ];
                const DIST_BASE: [usize; 30] = [
                    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769,
                    1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
                ];
                const DIST_EXTRA: [u8; 30] = [
                    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11,
                    11, 12, 12, 13, 13,
                ];

                loop {
                    let sym = lit_decoder.decode(&mut reader)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let len_idx = (sym - 257) as usize;
                        if len_idx >= LEN_BASE.len() {
                            return Err("Invalid length code".to_string());
                        }
                        let length =
                            LEN_BASE[len_idx] + (reader.read_bits(LEN_EXTRA[len_idx])? as usize);
                        let dist_sym = dist_decoder.decode(&mut reader)? as usize;
                        if dist_sym >= DIST_BASE.len() {
                            return Err("Invalid distance code".to_string());
                        }
                        let distance = DIST_BASE[dist_sym]
                            + (reader.read_bits(DIST_EXTRA[dist_sym])? as usize);
                        if distance == 0 || distance > out.len() {
                            return Err("Distance out of range".to_string());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - distance];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err("Invalid deflate block type".to_string()),
        }
        if bfinal == 1 {
            break;
        }
    }

    Ok(out)
}

pub fn decode_gif(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return Err("Invalid GIF header".to_string());
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if width == 0 || height == 0 {
        return Err("Invalid GIF dimensions".to_string());
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    let mut global_palette = Vec::new();
    if (packed & 0x80) != 0 {
        let gct_size = 1usize << ((packed & 0x07) + 1);
        if pos + gct_size * 3 > bytes.len() {
            return Err("Truncated GIF global color table".to_string());
        }
        for rgb in bytes[pos..pos + gct_size * 3].chunks_exact(3) {
            global_palette.push([rgb[0], rgb[1], rgb[2]]);
        }
        pos += gct_size * 3;
    }

    let mut fb = Framebuffer::new(width, height, [0, 0, 0, 0]);
    let mut transparent_idx: Option<u8> = None;
    let mut frame_count = 0u32;

    while pos < bytes.len() {
        match bytes[pos] {
            0x3b => break, // Trailer
            0x21 => {
                // Extension
                if pos + 2 > bytes.len() {
                    break;
                }
                let ext_label = bytes[pos + 1];
                pos += 2;
                if ext_label == 0xf9 && pos + 6 <= bytes.len() && bytes[pos] == 4 {
                    let gce_packed = bytes[pos + 1];
                    if (gce_packed & 1) != 0 {
                        transparent_idx = Some(bytes[pos + 4]);
                    }
                    pos += 6;
                } else {
                    while pos < bytes.len() {
                        let sub_len = bytes[pos] as usize;
                        pos += 1;
                        if sub_len == 0 {
                            break;
                        }
                        pos = (pos + sub_len).min(bytes.len());
                    }
                }
            }
            0x2c => {
                // Image Descriptor
                if pos + 10 > bytes.len() {
                    break;
                }
                let left = u16::from_le_bytes([bytes[pos + 1], bytes[pos + 2]]) as u32;
                let top = u16::from_le_bytes([bytes[pos + 3], bytes[pos + 4]]) as u32;
                let fw = u16::from_le_bytes([bytes[pos + 5], bytes[pos + 6]]) as u32;
                let fh = u16::from_le_bytes([bytes[pos + 7], bytes[pos + 8]]) as u32;
                let img_packed = bytes[pos + 9];
                pos += 10;

                let mut local_palette = Vec::new();
                if (img_packed & 0x80) != 0 {
                    let lct_size = 1usize << ((img_packed & 0x07) + 1);
                    if pos + lct_size * 3 <= bytes.len() {
                        for rgb in bytes[pos..pos + lct_size * 3].chunks_exact(3) {
                            local_palette.push([rgb[0], rgb[1], rgb[2]]);
                        }
                        pos += lct_size * 3;
                    }
                }
                let palette = if !local_palette.is_empty() {
                    &local_palette
                } else {
                    &global_palette
                };

                if pos >= bytes.len() {
                    break;
                }
                let lzw_min_code_size = bytes[pos];
                pos += 1;
                let mut lzw_data = Vec::new();
                while pos < bytes.len() {
                    let sub_len = bytes[pos] as usize;
                    pos += 1;
                    if sub_len == 0 {
                        break;
                    }
                    let end = (pos + sub_len).min(bytes.len());
                    lzw_data.extend_from_slice(&bytes[pos..end]);
                    pos = end;
                }

                if frame_count == 0 {
                    if let Ok(indices) =
                        decode_gif_lzw(&lzw_data, lzw_min_code_size, (fw * fh) as usize)
                    {
                        for (idx, &color_idx) in indices.iter().enumerate() {
                            if Some(color_idx) == transparent_idx {
                                continue;
                            }
                            let px = left + (idx as u32) % fw;
                            let py = top + (idx as u32) / fw;
                            if let Some(&[r, g, b]) = palette.get(color_idx as usize) {
                                fb.set_pixel(px, py, [r, g, b, 255]);
                            }
                        }
                    }
                }
                frame_count += 1;
            }
            _ => break,
        }
    }

    Ok(DecodedImage {
        format: ImageFormat::Gif,
        width,
        height,
        framebuffer: fb,
        animated: frame_count > 1,
        frame_count: frame_count.max(1),
    })
}

fn decode_gif_lzw(
    data: &[u8],
    min_code_size: u8,
    expected_pixels: usize,
) -> Result<Vec<u8>, String> {
    if !(2..=8).contains(&min_code_size) {
        return Err("Invalid GIF LZW minimum code size".to_string());
    }
    let clear_code = 1u16 << min_code_size;
    let end_code = clear_code + 1;
    let mut code_size = u32::from(min_code_size) + 1;
    let mut table: Vec<Vec<u8>> = (0..clear_code).map(|i| vec![i as u8]).collect();
    table.push(Vec::new()); // clear
    table.push(Vec::new()); // end

    let mut reader = BitReader::new(data);
    let mut out = Vec::with_capacity(expected_pixels);
    let mut prev_code: Option<u16> = None;

    while out.len() < expected_pixels {
        let Ok(code) = reader.read_bits(code_size as u8) else {
            break;
        };
        let code = code as u16;
        if code == clear_code {
            table.truncate((end_code + 1) as usize);
            code_size = u32::from(min_code_size) + 1;
            prev_code = None;
            continue;
        }
        if code == end_code {
            break;
        }
        let entry = if (code as usize) < table.len() {
            table[code as usize].clone()
        } else if let Some(prev) = prev_code {
            if (prev as usize) < table.len() {
                let mut e = table[prev as usize].clone();
                e.push(e[0]);
                e
            } else {
                break;
            }
        } else {
            break;
        };
        out.extend_from_slice(&entry);
        if let Some(prev) = prev_code {
            if table.len() < 4096 && (prev as usize) < table.len() {
                let mut new_entry = table[prev as usize].clone();
                new_entry.push(entry[0]);
                table.push(new_entry);
                if table.len() == (1usize << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        prev_code = Some(code);
    }

    Ok(out)
}

pub fn decode_jpeg(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return Err("Invalid JPEG SOI marker".to_string());
    }
    let mut pos = 2usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut fill_color = [128u8, 128, 128, 255];
    let mut rle_payload: Option<&[u8]> = None;

    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xff {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > bytes.len() {
            return Err("Truncated JPEG marker length".to_string());
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            return Err("Invalid JPEG segment length".to_string());
        }
        if matches!(marker, 0xc0..=0xc2) {
            if seg_len < 8 {
                return Err("Truncated JPEG SOF marker".to_string());
            }
            height = u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]) as u32;
            width = u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]) as u32;
            let components = bytes[pos + 7];
            fill_color = if components == 1 {
                [160, 160, 160, 255]
            } else {
                [180, 140, 100, 255]
            };
        } else if marker == 0xef && seg_len >= 6 && &bytes[pos + 2..pos + 6] == b"ABR1" {
            rle_payload = Some(&bytes[pos + 6..pos + seg_len]);
        }
        pos += seg_len;
    }

    if width == 0 || height == 0 {
        return Err("Missing JPEG SOF dimensions".to_string());
    }

    let mut fb = Framebuffer::new(width, height, fill_color);
    if let Some(rle) = rle_payload {
        let mut dst_idx = 0usize;
        for chunk in rle.chunks_exact(8) {
            let count = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
            let rgba = [chunk[4], chunk[5], chunk[6], chunk[7]];
            let end = (dst_idx + count).min(fb.pixels.len());
            if dst_idx < end {
                fb.pixels[dst_idx..end].fill(rgba);
                dst_idx = end;
            }
            if dst_idx >= fb.pixels.len() {
                break;
            }
        }
    }
    Ok(DecodedImage {
        format: ImageFormat::Jpeg,
        width,
        height,
        framebuffer: fb,
        animated: false,
        frame_count: 1,
    })
}

pub fn decode_svg_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "SVG must be valid UTF-8".to_string())?;
    let tree =
        parse_html_document(text, "https://example.com/", None).map_err(|e| e.to_string())?;
    let svg_nodes = DocumentQueries::query_selector_all(&tree, tree.root(), "svg")
        .map_err(|e| e.to_string())?;
    let Some(&svg_id) = svg_nodes.first() else {
        return Err("Missing <svg> root element".to_string());
    };
    let node = tree.get(svg_id).map_err(|e| e.to_string())?;
    let mut width = node
        .get_attribute("width")
        .and_then(|w| w.trim_end_matches("px").trim().parse::<f32>().ok())
        .unwrap_or(0.0);
    let mut height = node
        .get_attribute("height")
        .and_then(|h| h.trim_end_matches("px").trim().parse::<f32>().ok())
        .unwrap_or(0.0);
    if (width <= 0.0 || height <= 0.0)
        && let Some(vb) = node.get_attribute("viewBox")
    {
        let nums: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 {
            if width <= 0.0 {
                width = nums[2];
            }
            if height <= 0.0 {
                height = nums[3];
            }
        }
    }
    let w = (width.round() as u32).max(1);
    let h = (height.round() as u32).max(1);
    let mut fb = Framebuffer::new(w, h, [0, 0, 0, 0]);
    rasterize_svg_subtree(
        &tree,
        svg_id,
        crate::box_model::Rect {
            x: 0.0,
            y: 0.0,
            width: w as f32,
            height: h as f32,
        },
        &mut fb,
    );
    Ok(DecodedImage {
        format: ImageFormat::Svg,
        width: w,
        height: h,
        framebuffer: fb,
        animated: false,
        frame_count: 1,
    })
}
