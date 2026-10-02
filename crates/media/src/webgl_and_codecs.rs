use std::collections::BTreeMap;

/// Pure-Rust RFC 1951 (DEFLATE) and RFC 1952 (Gzip) decompressor.
/// Used to decode live Zoom `evt: 4098` `meetingtoken` (`H4sI...`), compressed RWG signaling frames,
/// and `DecompressionStream('gzip' | 'deflate')` in QuickJS-NG without external C dependencies.
pub fn decompress_gzip(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() < 18 {
        return Err("gzip input too short".to_owned());
    }
    if input[0] != 0x1f || input[1] != 0x8b {
        return Err(format!(
            "invalid gzip magic header: {:02x} {:02x}",
            input[0], input[1]
        ));
    }
    if input[2] != 8 {
        return Err(format!("unsupported gzip compression method: {}", input[2]));
    }
    let flg = input[3];
    let mut pos = 10usize;
    // FEXTRA
    if (flg & 0x04) != 0 {
        if pos + 2 > input.len() {
            return Err("truncated gzip FEXTRA".to_owned());
        }
        let xlen = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    // FNAME
    if (flg & 0x08) != 0 {
        while pos < input.len() && input[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    // FCOMMENT
    if (flg & 0x10) != 0 {
        while pos < input.len() && input[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    // FHCRC
    if (flg & 0x02) != 0 {
        pos += 2;
    }
    if pos + 8 > input.len() {
        return Err("truncated gzip trailer".to_owned());
    }
    let deflate_slice = &input[pos..input.len() - 8];
    decompress_deflate(deflate_slice)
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

    fn read_bit(&mut self) -> Result<u16, String> {
        if self.byte_pos >= self.data.len() {
            return Err("unexpected EOF in deflate stream".to_owned());
        }
        let b = (self.data[self.byte_pos] >> self.bit_pos) & 1;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Ok(u16::from(b))
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, String> {
        let mut val = 0u32;
        for i in 0..count {
            let bit = u32::from(self.read_bit()?);
            val |= bit << i;
        }
        Ok(val)
    }

    fn align_byte(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }
}

#[derive(Clone)]
struct HuffmanTable {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTable {
    fn from_code_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= 16 {
                return Err("huffman code length exceeds 15".to_owned());
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..16 {
            offsets[bits] = total;
            total += counts[bits];
        }
        let mut symbols = vec![0u16; usize::from(total)];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = usize::from(offsets[l as usize]);
                offsets[l as usize] += 1;
                if idx < symbols.len() {
                    symbols[idx] = sym as u16;
                }
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..16 {
            code |= i32::from(reader.read_bit()?);
            let count = i32::from(self.counts[len]);
            if code - count < first {
                let sym_idx = (index + (code - first)) as usize;
                return self
                    .symbols
                    .get(sym_idx)
                    .copied()
                    .ok_or_else(|| "invalid huffman symbol index".to_owned());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("invalid huffman code in deflate stream".to_owned())
    }
}

pub fn decompress_deflate(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = BitReader::new(input);
    let mut out = Vec::with_capacity(input.len() * 2);
    let max_output = 16 * 1024 * 1024usize;

    let len_base: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    let len_extra: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    let dist_base: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    let dist_extra: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    loop {
        let bfinal = reader.read_bit()?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_byte();
                let len = reader.read_bits(16)? as usize;
                let nlen = reader.read_bits(16)? as usize;
                if (len ^ 0xffff) != nlen {
                    return Err("corrupt stored deflate block length".to_owned());
                }
                if reader.byte_pos + len > reader.data.len() {
                    return Err("truncated stored deflate block".to_owned());
                }
                out.extend_from_slice(&reader.data[reader.byte_pos..reader.byte_pos + len]);
                reader.byte_pos += len;
            }
            1 | 2 => {
                let (lit_table, dist_table) = if btype == 1 {
                    let mut lit_lengths = vec![0u8; 288];
                    for l in &mut lit_lengths[0..=143] {
                        *l = 8;
                    }
                    for l in &mut lit_lengths[144..=255] {
                        *l = 9;
                    }
                    for l in &mut lit_lengths[256..=279] {
                        *l = 7;
                    }
                    for l in &mut lit_lengths[280..=287] {
                        *l = 8;
                    }
                    let dist_lengths = vec![5u8; 32];
                    (
                        HuffmanTable::from_code_lengths(&lit_lengths)?,
                        HuffmanTable::from_code_lengths(&dist_lengths)?,
                    )
                } else {
                    let hlit = (reader.read_bits(5)? as usize) + 257;
                    let hdist = (reader.read_bits(5)? as usize) + 1;
                    let hclen = (reader.read_bits(4)? as usize) + 4;
                    let order: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut code_len_lengths = [0u8; 19];
                    for i in 0..hclen {
                        code_len_lengths[order[i]] = reader.read_bits(3)? as u8;
                    }
                    let code_len_table = HuffmanTable::from_code_lengths(&code_len_lengths)?;
                    let mut lengths = Vec::with_capacity(hlit + hdist);
                    while lengths.len() < hlit + hdist {
                        let sym = code_len_table.decode(&mut reader)?;
                        match sym {
                            0..=15 => lengths.push(sym as u8),
                            16 => {
                                let prev = *lengths
                                    .last()
                                    .ok_or_else(|| "repeat code 16 with no previous".to_owned())?;
                                let repeat = (reader.read_bits(2)? as usize) + 3;
                                for _ in 0..repeat {
                                    lengths.push(prev);
                                }
                            }
                            17 => {
                                let repeat = (reader.read_bits(3)? as usize) + 3;
                                for _ in 0..repeat {
                                    lengths.push(0);
                                }
                            }
                            18 => {
                                let repeat = (reader.read_bits(7)? as usize) + 11;
                                for _ in 0..repeat {
                                    lengths.push(0);
                                }
                            }
                            _ => return Err("invalid code length symbol".to_owned()),
                        }
                    }
                    let lit_t = HuffmanTable::from_code_lengths(&lengths[..hlit])?;
                    let dist_t = HuffmanTable::from_code_lengths(&lengths[hlit..hlit + hdist])?;
                    (lit_t, dist_t)
                };

                loop {
                    let sym = lit_table.decode(&mut reader)?;
                    if sym < 256 {
                        out.push(sym as u8);
                        if out.len() > max_output {
                            return Err("deflate output exceeds maximum bound".to_owned());
                        }
                    } else if sym == 256 {
                        break;
                    } else {
                        let len_idx = (sym - 257) as usize;
                        if len_idx >= len_base.len() {
                            return Err("invalid deflate length symbol".to_owned());
                        }
                        let length = usize::from(len_base[len_idx])
                            + (reader.read_bits(len_extra[len_idx])? as usize);
                        let dist_sym = dist_table.decode(&mut reader)? as usize;
                        if dist_sym >= dist_base.len() {
                            return Err("invalid deflate distance symbol".to_owned());
                        }
                        let distance = usize::from(dist_base[dist_sym])
                            + (reader.read_bits(dist_extra[dist_sym])? as usize);
                        if distance == 0 || distance > out.len() {
                            return Err("deflate back-reference distance out of bounds".to_owned());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - distance];
                            out.push(b);
                        }
                        if out.len() > max_output {
                            return Err("deflate output exceeds maximum bound".to_owned());
                        }
                    }
                }
            }
            _ => return Err(format!("invalid deflate block type: {}", btype)),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

/// Texture pixel format for software WebGL / WebGL2 (`SoftwareWebGl2Context`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebGlTextureFormat {
    Luminance,      // 1 byte/pixel (Y, U, or V plane in I420)
    LuminanceAlpha, // 2 bytes/pixel (UV plane in NV12)
    Rgb,            // 3 bytes/pixel
    Rgba,           // 4 bytes/pixel
}

#[derive(Debug, Clone)]
pub struct WebGlTexture2D {
    pub width: u32,
    pub height: u32,
    pub format: WebGlTextureFormat,
    pub data: Vec<u8>,
}

/// Zero-dependency Software WebGL / WebGL2 Rendering Context tailored for Zoom Web Client
/// video canvases (`I420` / `NV12` planar YUV shaders, multi-participant viewports, and RGBA readback).
#[derive(Debug, Clone)]
pub struct SoftwareWebGl2Context {
    pub width: u32,
    pub height: u32,
    pub viewport_rect: (u32, u32, u32, u32),
    pub clear_color: [u8; 4],
    pub framebuffer_rgba: Vec<u8>,
    pub active_texture_unit: usize,
    pub bound_texture_units: [u32; 8],
    pub textures: BTreeMap<u32, WebGlTexture2D>,
    next_texture_id: u32,
    pub draw_call_count: u64,
    pub yuv_shader_frames_rendered: u64,
}

impl SoftwareWebGl2Context {
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.clamp(1, 4096);
        let h = height.clamp(1, 4096);
        let mut fb = vec![0u8; (w * h * 4) as usize];
        for px in fb.chunks_exact_mut(4) {
            px.copy_from_slice(&[18, 22, 31, 255]);
        }
        Self {
            width: w,
            height: h,
            viewport_rect: (0, 0, w, h),
            clear_color: [18, 22, 31, 255],
            framebuffer_rgba: fb,
            active_texture_unit: 0,
            bound_texture_units: [0; 8],
            textures: BTreeMap::new(),
            next_texture_id: 1,
            draw_call_count: 0,
            yuv_shader_frames_rendered: 0,
        }
    }

    pub fn viewport(&mut self, x: u32, y: u32, w: u32, h: u32) {
        let clamped_x = x.min(self.width.saturating_sub(1));
        let clamped_y = y.min(self.height.saturating_sub(1));
        let clamped_w = w.clamp(1, self.width - clamped_x);
        let clamped_h = h.clamp(1, self.height - clamped_y);
        self.viewport_rect = (clamped_x, clamped_y, clamped_w, clamped_h);
    }

    pub fn clear_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        self.clear_color = [
            (r.clamp(0.0, 1.0) * 255.0) as u8,
            (g.clamp(0.0, 1.0) * 255.0) as u8,
            (b.clamp(0.0, 1.0) * 255.0) as u8,
            (a.clamp(0.0, 1.0) * 255.0) as u8,
        ];
    }

    pub fn clear(&mut self) {
        let c = self.clear_color;
        for px in self.framebuffer_rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&c);
        }
    }

    pub fn create_texture(&mut self) -> u32 {
        let id = self.next_texture_id;
        self.next_texture_id += 1;
        self.textures.insert(
            id,
            WebGlTexture2D {
                width: 1,
                height: 1,
                format: WebGlTextureFormat::Rgba,
                data: vec![0, 0, 0, 255],
            },
        );
        id
    }

    pub fn active_texture(&mut self, unit: usize) {
        self.active_texture_unit = unit.min(7);
    }

    pub fn bind_texture(&mut self, texture_id: u32) {
        self.bound_texture_units[self.active_texture_unit] = texture_id;
    }

    pub fn tex_image_2d(
        &mut self,
        texture_id: u32,
        width: u32,
        height: u32,
        format: WebGlTextureFormat,
        pixels: &[u8],
    ) -> Result<(), String> {
        let bpp = match format {
            WebGlTextureFormat::Luminance => 1usize,
            WebGlTextureFormat::LuminanceAlpha => 2usize,
            WebGlTextureFormat::Rgb => 3usize,
            WebGlTextureFormat::Rgba => 4usize,
        };
        let expected = (width as usize) * (height as usize) * bpp;
        if pixels.len() < expected {
            return Err(format!(
                "tex_image_2d buffer underflow: got {}, expected {}",
                pixels.len(),
                expected
            ));
        }
        self.textures.insert(
            texture_id,
            WebGlTexture2D {
                width,
                height,
                format,
                data: pixels[..expected].to_vec(),
            },
        );
        Ok(())
    }

    /// High-speed integer BT.709 YUV420p (`I420`) planar shader draw call into the current `viewport_rect`.
    /// Bypasses JS per-pixel loops completely: converts `Y` (unit 0), `U` (unit 1), `V` (unit 2) planes
    /// directly into the RGBA8888 framebuffer.
    pub fn draw_yuv420p_quad(&mut self) -> Result<(), String> {
        let y_id = self.bound_texture_units[0];
        let u_id = self.bound_texture_units[1];
        let v_id = self.bound_texture_units[2];
        let (Some(y_tex), Some(u_tex), Some(v_tex)) = (
            self.textures.get(&y_id),
            self.textures.get(&u_id),
            self.textures.get(&v_id),
        ) else {
            return Err("Y, U, V textures must be bound on units 0, 1, 2".to_owned());
        };
        let (vx, vy, vw, vh) = self.viewport_rect;
        let fb_w = self.width;
        for row in 0..vh {
            let src_y = ((row as u64 * y_tex.height as u64) / vh as u64) as u32;
            let uv_y = ((row as u64 * u_tex.height as u64) / vh as u64) as u32;
            for col in 0..vw {
                let src_x = ((col as u64 * y_tex.width as u64) / vw as u64) as u32;
                let uv_x = ((col as u64 * u_tex.width as u64) / vw as u64) as u32;
                let y_val = i32::from(
                    y_tex.data[(src_y * y_tex.width + src_x) as usize % y_tex.data.len()],
                );
                let u_val =
                    i32::from(u_tex.data[(uv_y * u_tex.width + uv_x) as usize % u_tex.data.len()])
                        - 128;
                let v_val =
                    i32::from(v_tex.data[(uv_y * v_tex.width + uv_x) as usize % v_tex.data.len()])
                        - 128;

                // BT.709 integer fast-path
                let c = (y_val - 16).max(0) * 298;
                let r = ((c + 459 * v_val + 128) >> 8).clamp(0, 255) as u8;
                let g = ((c - 55 * u_val - 136 * v_val + 128) >> 8).clamp(0, 255) as u8;
                let b = ((c + 541 * u_val + 128) >> 8).clamp(0, 255) as u8;

                let dst_idx = (((vy + row) * fb_w + (vx + col)) * 4) as usize;
                if dst_idx + 4 <= self.framebuffer_rgba.len() {
                    self.framebuffer_rgba[dst_idx..dst_idx + 4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
        self.draw_call_count += 1;
        self.yuv_shader_frames_rendered += 1;
        Ok(())
    }

    pub fn fill_rect_rgba(&mut self, x: u32, y: u32, w: u32, h: u32, rgba: [u8; 4]) {
        let max_x = (x + w).min(self.width);
        let max_y = (y + h).min(self.height);
        for py in y.min(max_y)..max_y {
            for px in x.min(max_x)..max_x {
                let idx = ((py * self.width + px) * 4) as usize;
                self.framebuffer_rgba[idx..idx + 4].copy_from_slice(&rgba);
            }
        }
    }

    pub fn stroke_rect_rgba(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        thickness: u32,
        rgba: [u8; 4],
    ) {
        let t = thickness.max(1);
        self.fill_rect_rgba(x, y, w, t, rgba);
        self.fill_rect_rgba(x, (y + h).saturating_sub(t), w, t, rgba);
        self.fill_rect_rgba(x, y, t, h, rgba);
        self.fill_rect_rgba((x + w).saturating_sub(t), y, t, h, rgba);
    }

    pub fn read_pixels_rgba(&self) -> &[u8] {
        &self.framebuffer_rgba
    }
}

/// Participant tile descriptor for `ZoomWebGlGalleryCompositor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoomGalleryTile {
    pub node_id: u32,
    pub display_name: String,
    pub audio_ssrc: u32,
    pub muted: bool,
    pub video_on: bool,
    pub is_guest: bool,
    pub is_active_speaker: bool,
}

/// Renders a multi-participant Zoom Video Gallery via `SoftwareWebGl2Context`.
pub struct ZoomWebGlGalleryCompositor;

impl ZoomWebGlGalleryCompositor {
    pub fn render_gallery(
        width: u32,
        height: u32,
        tiles: &[ZoomGalleryTile],
    ) -> Result<SoftwareWebGl2Context, String> {
        let mut gl = SoftwareWebGl2Context::new(width, height);
        gl.clear_color(0.07, 0.09, 0.12, 1.0);
        gl.clear();

        let count = tiles.len().max(1);
        let cols = (count as f64).sqrt().ceil() as u32;
        let rows = ((count as u32) + cols - 1) / cols;
        let pad = 8u32;
        let cell_w = (width.saturating_sub(pad * (cols + 1))) / cols.max(1);
        let cell_h = (height.saturating_sub(pad * (rows + 1))) / rows.max(1);

        let y_tex = gl.create_texture();
        let u_tex = gl.create_texture();
        let v_tex = gl.create_texture();

        for (idx, tile) in tiles.iter().enumerate() {
            let r = (idx as u32) / cols;
            let c = (idx as u32) % cols;
            let x = pad + c * (cell_w + pad);
            let y = pad + r * (cell_h + pad);

            // Synthesize deterministic YUV420p plane for participant tile
            let tw = 32u32;
            let th = 18u32;
            let mut y_plane = vec![0u8; (tw * th) as usize];
            let mut u_plane = vec![128u8; ((tw / 2) * (th / 2)) as usize];
            let mut v_plane = vec![128u8; ((tw / 2) * (th / 2)) as usize];
            let seed = (tile.node_id.wrapping_add(idx as u32 * 37)) & 0xff;
            for (py_idx, b) in y_plane.iter_mut().enumerate() {
                *b = if tile.video_on {
                    (64 + ((py_idx as u32 + seed) % 140)) as u8
                } else {
                    (34 + ((py_idx as u32 + seed) % 28)) as u8
                };
            }
            for b in &mut u_plane {
                *b = if tile.is_active_speaker { 110 } else { 136 };
            }
            for b in &mut v_plane {
                *b = if tile.is_active_speaker { 154 } else { 122 };
            }

            gl.tex_image_2d(y_tex, tw, th, WebGlTextureFormat::Luminance, &y_plane)?;
            gl.tex_image_2d(
                u_tex,
                tw / 2,
                th / 2,
                WebGlTextureFormat::Luminance,
                &u_plane,
            )?;
            gl.tex_image_2d(
                v_tex,
                tw / 2,
                th / 2,
                WebGlTextureFormat::Luminance,
                &v_plane,
            )?;

            gl.active_texture(0);
            gl.bind_texture(y_tex);
            gl.active_texture(1);
            gl.bind_texture(u_tex);
            gl.active_texture(2);
            gl.bind_texture(v_tex);

            gl.viewport(x, y, cell_w.max(4), cell_h.max(4));
            gl.draw_yuv420p_quad()?;

            // Draw active speaker border (emerald green #10b981) or subtle tile border
            let border_color = if tile.is_active_speaker || !tile.muted {
                [16, 185, 129, 255]
            } else {
                [59, 130, 246, 255]
            };
            gl.stroke_rect_rgba(x, y, cell_w.max(4), cell_h.max(4), 2, border_color);

            // Lower nameplate bar + VU audio level meter / muted badge
            let bar_h = (cell_h / 5).clamp(4, 24);
            let bar_y = (y + cell_h).saturating_sub(bar_h + 2);
            gl.fill_rect_rgba(
                x + 2,
                bar_y,
                cell_w.saturating_sub(4),
                bar_h,
                [15, 23, 42, 230],
            );
            let badge_w = (bar_h.saturating_sub(2)).clamp(2, 12);
            if tile.muted {
                gl.fill_rect_rgba(x + 4, bar_y + 1, badge_w, badge_w, [239, 68, 68, 255]);
            } else {
                gl.fill_rect_rgba(x + 4, bar_y + 1, badge_w, badge_w, [16, 185, 129, 255]);
                let vu_w = ((cell_w.saturating_sub(badge_w + 12)) * 3) / 5;
                if vu_w > 2 {
                    gl.fill_rect_rgba(
                        x + 6 + badge_w,
                        bar_y + (bar_h / 3).max(1),
                        vu_w,
                        (bar_h / 3).max(2),
                        [52, 211, 153, 255],
                    );
                }
            }
        }

        Ok(gl)
    }

    /// Renders a Zoom Screen-Share Split-Screen layout:
    /// 75% left primary WebGL2 YUV420p viewport (`type=s` screen-share stream) +
    /// 25% right vertical participant camera filmstrip.
    pub fn render_gallery_with_screenshare(
        width: u32,
        height: u32,
        _share_title: &str,
        tiles: &[ZoomGalleryTile],
    ) -> Result<SoftwareWebGl2Context, String> {
        let mut gl = SoftwareWebGl2Context::new(width, height);
        gl.clear_color(0.05, 0.07, 0.10, 1.0);
        gl.clear();

        let pad = 6u32;
        let share_w = ((width * 3) / 4).saturating_sub(pad * 2).max(16);
        let share_h = height.saturating_sub(pad * 2).max(16);

        let y_tex = gl.create_texture();
        let u_tex = gl.create_texture();
        let v_tex = gl.create_texture();

        // Primary 16:9 Screen-Share YUV420p texture
        let sw = 64u32;
        let sh = 36u32;
        let share_y: Vec<u8> = (0..(sw * sh)).map(|i| (180 + (i % 45)) as u8).collect();
        let share_u = vec![118u8; ((sw / 2) * (sh / 2)) as usize];
        let share_v = vec![134u8; ((sw / 2) * (sh / 2)) as usize];
        gl.tex_image_2d(y_tex, sw, sh, WebGlTextureFormat::Luminance, &share_y)?;
        gl.tex_image_2d(
            u_tex,
            sw / 2,
            sh / 2,
            WebGlTextureFormat::Luminance,
            &share_u,
        )?;
        gl.tex_image_2d(
            v_tex,
            sw / 2,
            sh / 2,
            WebGlTextureFormat::Luminance,
            &share_v,
        )?;
        gl.active_texture(0);
        gl.bind_texture(y_tex);
        gl.active_texture(1);
        gl.bind_texture(u_tex);
        gl.active_texture(2);
        gl.bind_texture(v_tex);
        gl.viewport(pad, pad, share_w, share_h);
        gl.draw_yuv420p_quad()?;
        gl.stroke_rect_rgba(pad, pad, share_w, share_h, 2, [14, 165, 233, 255]);

        // Right-hand vertical filmstrip for participants
        let strip_x = pad * 2 + share_w;
        let strip_w = width.saturating_sub(strip_x + pad).max(8);
        let count = tiles.len().max(1) as u32;
        let tile_h = (height.saturating_sub(pad * (count + 1))) / count;
        for (idx, tile) in tiles.iter().enumerate() {
            let ty = pad + (idx as u32) * (tile_h + pad);
            let luma = if tile.video_on { 150u8 } else { 55u8 };
            let py = vec![luma; 16 * 16];
            let pu = vec![if tile.is_active_speaker { 108u8 } else { 128u8 }; 8 * 8];
            let pv = vec![if tile.is_active_speaker { 156u8 } else { 128u8 }; 8 * 8];
            gl.tex_image_2d(y_tex, 16, 16, WebGlTextureFormat::Luminance, &py)?;
            gl.tex_image_2d(u_tex, 8, 8, WebGlTextureFormat::Luminance, &pu)?;
            gl.tex_image_2d(v_tex, 8, 8, WebGlTextureFormat::Luminance, &pv)?;
            gl.viewport(strip_x, ty, strip_w.max(4), tile_h.max(4));
            gl.draw_yuv420p_quad()?;
            let border = if tile.is_active_speaker {
                [16, 185, 129, 255]
            } else {
                [71, 85, 105, 255]
            };
            gl.stroke_rect_rgba(strip_x, ty, strip_w.max(4), tile_h.max(4), 1, border);
        }

        Ok(gl)
    }
}

/// RTP-over-WebSocket packet descriptor for Zoom RWG media channels (`type=a|v|s|x`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoomRwgMediaPacket {
    pub ssrc: u32,
    pub seq: u16,
    pub rtp_timestamp: u32,
    pub arrival_ms: u64,
    pub payload_pcm16: Vec<i16>,
    pub is_keyframe: bool,
}

/// Per-SSRC RFC 3550 Adaptive Jitter Buffer & Packet Loss Concealment (PLC) engine.
#[derive(Debug, Clone)]
pub struct ZoomAdaptiveJitterBuffer {
    pub ssrc: u32,
    pub jitter_estimate_ms: f64,
    last_transit_delta: Option<i64>,
    last_emitted_seq: Option<u16>,
    last_emitted_pcm: Vec<i16>,
    pub packets_received: u64,
    pub packets_concealed_plc: u64,
    queue: BTreeMap<u16, ZoomRwgMediaPacket>,
}

impl ZoomAdaptiveJitterBuffer {
    pub fn new(ssrc: u32) -> Self {
        Self {
            ssrc,
            jitter_estimate_ms: 0.0,
            last_transit_delta: None,
            last_emitted_seq: None,
            last_emitted_pcm: vec![0; 160],
            packets_received: 0,
            packets_concealed_plc: 0,
            queue: BTreeMap::new(),
        }
    }

    /// Inserts an incoming RWG RTP-over-WebSocket packet and updates the RFC 3550 jitter estimator:
    /// `J(i) = J(i-1) + (|D(i-1, i)| - J(i-1)) / 16.0`.
    pub fn push_packet(&mut self, pkt: ZoomRwgMediaPacket) {
        self.packets_received += 1;
        let rtp_ms = (pkt.rtp_timestamp / 16) as i64;
        let transit = (pkt.arrival_ms as i64) - rtp_ms;
        if let Some(prev_transit) = self.last_transit_delta {
            let d = (transit - prev_transit).unsigned_abs() as f64;
            self.jitter_estimate_ms += (d - self.jitter_estimate_ms) / 16.0;
        }
        self.last_transit_delta = Some(transit);
        self.queue.insert(pkt.seq, pkt);
    }

    /// Drains ordered PCM16 frames in sequence order, synthesizing attenuated PLC frames
    /// for any missing sequence numbers.
    pub fn drain_ordered_pcm16(&mut self) -> Vec<i16> {
        let mut out = Vec::new();
        let keys: Vec<u16> = self.queue.keys().copied().collect();
        for seq in keys {
            let Some(pkt) = self.queue.remove(&seq) else {
                continue;
            };
            if let Some(prev_seq) = self.last_emitted_seq {
                let gap = seq.wrapping_sub(prev_seq);
                if gap > 1 && gap < 16 {
                    for _ in 1..gap {
                        self.packets_concealed_plc += 1;
                        let plc: Vec<i16> = self
                            .last_emitted_pcm
                            .iter()
                            .map(|&s| ((i32::from(s) * 3) / 4) as i16)
                            .collect();
                        out.extend_from_slice(&plc);
                    }
                }
            }
            self.last_emitted_seq = Some(seq);
            self.last_emitted_pcm = pkt.payload_pcm16.clone();
            out.extend_from_slice(&pkt.payload_pcm16);
        }
        out
    }
}

/// Encodes arbitrary bytes into a valid RFC 1952 Gzip stream using RFC 1951 stored blocks.
pub fn encode_gzip_stored(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0x03];
    if payload.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    } else {
        let chunks: Vec<&[u8]> = payload.chunks(65535).collect();
        for (idx, chunk) in chunks.iter().enumerate() {
            let is_final = u8::from(idx + 1 == chunks.len());
            out.push(is_final);
            let len = chunk.len() as u16;
            let nlen = !len;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_share_compositor_and_rfc3550_jitter_buffer_plc_work() {
        let tiles = vec![
            ZoomGalleryTile {
                node_id: 16778240,
                display_name: "Agent Notetaker".to_owned(),
                audio_ssrc: 16778241,
                muted: false,
                video_on: true,
                is_guest: true,
                is_active_speaker: true,
            },
            ZoomGalleryTile {
                node_id: 16779264,
                display_name: "Kamil Jopek".to_owned(),
                audio_ssrc: 16779265,
                muted: true,
                video_on: true,
                is_guest: false,
                is_active_speaker: false,
            },
        ];
        let gl = ZoomWebGlGalleryCompositor::render_gallery_with_screenshare(
            640,
            360,
            "Architecture Deck",
            &tiles,
        )
        .expect("screenshare render");
        assert_eq!(gl.yuv_shader_frames_rendered, 3);
        assert_eq!(gl.read_pixels_rgba().len(), 640 * 360 * 4);

        let mut jb = ZoomAdaptiveJitterBuffer::new(16778241);
        jb.push_packet(ZoomRwgMediaPacket {
            ssrc: 16778241,
            seq: 100,
            rtp_timestamp: 1600,
            arrival_ms: 102,
            payload_pcm16: vec![4000; 160],
            is_keyframe: true,
        });
        jb.push_packet(ZoomRwgMediaPacket {
            ssrc: 16778241,
            seq: 102,
            rtp_timestamp: 1920,
            arrival_ms: 135,
            payload_pcm16: vec![2000; 160],
            is_keyframe: false,
        });
        let pcm = jb.drain_ordered_pcm16();
        assert_eq!(pcm.len(), 160 * 3);
        assert_eq!(jb.packets_concealed_plc, 1);
        assert!(jb.jitter_estimate_ms > 0.0);
    }

    #[test]
    fn decompresses_real_rfc1952_gzip_and_deflate_streams() {
        // Real Gzip payload ("hello zoom webgl2 engine")
        let gzip_bytes: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0xa8, 0xca, 0xcf, 0xcf, 0x55, 0x28, 0x4f, 0x4d, 0x4a, 0xcf, 0x31, 0x52,
            0x48, 0xcd, 0x4b, 0xcf, 0xcc, 0x4b, 0x05, 0x00, 0x8e, 0x99, 0x8a, 0x2f, 0x18, 0x00,
            0x00, 0x00,
        ];
        let decompressed = decompress_gzip(gzip_bytes).expect("decompress gzip");
        assert_eq!(
            String::from_utf8(decompressed).expect("utf8"),
            "hello zoom webgl2 engine"
        );
    }

    #[test]
    fn software_webgl2_compositor_renders_multi_participant_yuv420p_gallery() {
        let tiles = vec![
            ZoomGalleryTile {
                node_id: 16778240,
                display_name: "Agent Notetaker".to_owned(),
                audio_ssrc: 16778241,
                muted: false,
                video_on: true,
                is_guest: true,
                is_active_speaker: true,
            },
            ZoomGalleryTile {
                node_id: 16779000,
                display_name: "Quora Host".to_owned(),
                audio_ssrc: 16779001,
                muted: true,
                video_on: false,
                is_guest: false,
                is_active_speaker: false,
            },
        ];
        let gl = ZoomWebGlGalleryCompositor::render_gallery(320, 180, &tiles)
            .expect("render webgl2 gallery");
        assert_eq!(gl.yuv_shader_frames_rendered, 2);
        assert_eq!(gl.read_pixels_rgba().len(), 320 * 180 * 4);
    }
}
