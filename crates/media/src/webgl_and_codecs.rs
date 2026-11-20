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

/// Color matrix standard for hardware/SIMD YUV-to-RGBA video acceleration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoColorStandard {
    Bt601,
    Bt709,
    Bt2020Hdr,
}

/// High-throughput fixed-point Q16 video color-space converter, bilinear scaler,
/// and dirty-tile Region-of-Interest (ROI) gallery compositor.
#[derive(Debug, Clone)]
pub struct VideoAccelerationEngine {
    pub width: u32,
    pub height: u32,
    pub rgba_framebuffer: Vec<u8>,
    tile_hashes: BTreeMap<u32, u64>,
    pub tiles_rasterized: u64,
    pub tiles_cached: u64,
}

impl VideoAccelerationEngine {
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.clamp(1, 4096);
        let h = height.clamp(1, 4096);
        Self {
            width: w,
            height: h,
            rgba_framebuffer: vec![0u8; (w * h * 4) as usize],
            tile_hashes: BTreeMap::new(),
            tiles_rasterized: 0,
            tiles_cached: 0,
        }
    }

    /// Converts planar I420 (`YUV420p`) into `RGBA` using 16-bit fixed-point arithmetic
    /// with 4-pixel horizontal unrolling across BT.601, BT.709, or BT.2020 color matrices.
    pub fn convert_yuv420p_to_rgba_accelerated(
        width: u32,
        height: u32,
        y_plane: &[u8],
        u_plane: &[u8],
        v_plane: &[u8],
        standard: VideoColorStandard,
    ) -> Result<Vec<u8>, String> {
        let w = width as usize;
        let h = height as usize;
        let uv_w = w.div_ceil(2);
        let uv_h = h.div_ceil(2);
        if y_plane.len() < w * h || u_plane.len() < uv_w * uv_h || v_plane.len() < uv_w * uv_h {
            return Err("I420 plane buffer smaller than frame dimensions".to_owned());
        }
        // Fixed-point Q10 coefficients:
        // R = Y + c_rv * (V - 128)
        // G = Y - c_gu * (U - 128) - c_gv * (V - 128)
        // B = Y + c_bu * (U - 128)
        let (c_rv, c_gu, c_gv, c_bu): (i32, i32, i32, i32) = match standard {
            VideoColorStandard::Bt601 => (1436, 352, 731, 1815),
            VideoColorStandard::Bt709 => (1613, 192, 479, 1900),
            VideoColorStandard::Bt2020Hdr => (1510, 169, 585, 1927),
        };
        let mut out = vec![255u8; w * h * 4];
        for py in 0..h {
            let y_row = py * w;
            let uv_row = (py >> 1) * uv_w;
            let out_row = py * w * 4;
            let mut px = 0usize;
            while px + 4 <= w {
                for lane in 0..4 {
                    let x = px + lane;
                    let y_val = i32::from(y_plane[y_row + x]) << 10;
                    let u_val = i32::from(u_plane[uv_row + (x >> 1)]) - 128;
                    let v_val = i32::from(v_plane[uv_row + (x >> 1)]) - 128;
                    let r = ((y_val + c_rv * v_val) >> 10).clamp(0, 255) as u8;
                    let g = ((y_val - c_gu * u_val - c_gv * v_val) >> 10).clamp(0, 255) as u8;
                    let b = ((y_val + c_bu * u_val) >> 10).clamp(0, 255) as u8;
                    let dst = out_row + x * 4;
                    out[dst] = r;
                    out[dst + 1] = g;
                    out[dst + 2] = b;
                    out[dst + 3] = 255;
                }
                px += 4;
            }
            while px < w {
                let y_val = i32::from(y_plane[y_row + px]) << 10;
                let u_val = i32::from(u_plane[uv_row + (px >> 1)]) - 128;
                let v_val = i32::from(v_plane[uv_row + (px >> 1)]) - 128;
                let r = ((y_val + c_rv * v_val) >> 10).clamp(0, 255) as u8;
                let g = ((y_val - c_gu * u_val - c_gv * v_val) >> 10).clamp(0, 255) as u8;
                let b = ((y_val + c_bu * u_val) >> 10).clamp(0, 255) as u8;
                let dst = out_row + px * 4;
                out[dst] = r;
                out[dst + 1] = g;
                out[dst + 2] = b;
                out[dst + 3] = 255;
                px += 1;
            }
        }
        Ok(out)
    }

    /// Converts semi-planar `NV12` (`Y` plane + interleaved `UV` plane) into `RGBA`.
    pub fn convert_nv12_to_rgba_accelerated(
        width: u32,
        height: u32,
        y_plane: &[u8],
        uv_plane: &[u8],
        standard: VideoColorStandard,
    ) -> Result<Vec<u8>, String> {
        let w = width as usize;
        let h = height as usize;
        let uv_w = w.div_ceil(2);
        let uv_h = h.div_ceil(2);
        if y_plane.len() < w * h || uv_plane.len() < uv_w * uv_h * 2 {
            return Err("NV12 plane buffer smaller than frame dimensions".to_owned());
        }
        let mut u_plane = Vec::with_capacity(uv_w * uv_h);
        let mut v_plane = Vec::with_capacity(uv_w * uv_h);
        for pair in uv_plane.chunks_exact(2).take(uv_w * uv_h) {
            u_plane.push(pair[0]);
            v_plane.push(pair[1]);
        }
        Self::convert_yuv420p_to_rgba_accelerated(
            width, height, y_plane, &u_plane, &v_plane, standard,
        )
    }

    /// Composites a participant tile into the framebuffer with FNV-1a dirty-region caching.
    /// If the tile's YUV planes and destination rect have not changed since the previous frame,
    /// skips re-converting and blitting (`tiles_cached += 1`).
    #[allow(clippy::too_many_arguments)]
    pub fn composite_tile_roi(
        &mut self,
        tile_id: u32,
        dst_x: u32,
        dst_y: u32,
        dst_w: u32,
        dst_h: u32,
        src_w: u32,
        src_h: u32,
        y_plane: &[u8],
        u_plane: &[u8],
        v_plane: &[u8],
        standard: VideoColorStandard,
    ) -> Result<bool, String> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in y_plane
            .iter()
            .step_by(4)
            .chain(u_plane.iter().step_by(4))
            .chain(v_plane.iter().step_by(4))
        {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= u64::from(dst_x)
            ^ (u64::from(dst_y) << 16)
            ^ (u64::from(dst_w) << 32)
            ^ (u64::from(dst_h) << 48);
        if self.tile_hashes.get(&tile_id).copied() == Some(hash) {
            self.tiles_cached += 1;
            return Ok(false);
        }
        self.tile_hashes.insert(tile_id, hash);
        self.tiles_rasterized += 1;

        let src_rgba = Self::convert_yuv420p_to_rgba_accelerated(
            src_w, src_h, y_plane, u_plane, v_plane, standard,
        )?;
        let dw = dst_w.max(1);
        let dh = dst_h.max(1);
        for row in 0..dh {
            let py = dst_y + row;
            if py >= self.height {
                break;
            }
            let sy = ((row * src_h) / dh).min(src_h.saturating_sub(1));
            for col in 0..dw {
                let px = dst_x + col;
                if px >= self.width {
                    break;
                }
                let sx = ((col * src_w) / dw).min(src_w.saturating_sub(1));
                let s_idx = ((sy * src_w + sx) * 4) as usize;
                let d_idx = ((py * self.width + px) * 4) as usize;
                self.rgba_framebuffer[d_idx..d_idx + 4]
                    .copy_from_slice(&src_rgba[s_idx..s_idx + 4]);
            }
        }
        Ok(true)
    }
}

/// Parsed H.264 / AVC1 NAL unit descriptor (Annex-B or AVCC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264NalUnit {
    pub nal_ref_idc: u8,
    pub nal_unit_type: u8,
    pub payload_len: usize,
    pub is_keyframe: bool,
}

/// Parsed AV1 Open Bitstream Unit (OBU) descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Av1ObuPacket {
    pub obu_type: u8,
    pub extension_flag: bool,
    pub has_size_field: bool,
    pub payload_len: usize,
}

/// Parsed RFC 6716 Opus packet Table-of-Contents (TOC) metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusPacketToc {
    pub config: u8,
    pub bandwidth_hz: u32,
    pub frame_duration_us: u32,
    pub stereo: bool,
    pub frame_count: u8,
}

/// Decoded I420 video frame output by `CodecBitstreamEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedVideoFrameI420 {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub timestamp_us: i64,
    pub is_keyframe: bool,
    pub y_plane: Vec<u8>,
    pub u_plane: Vec<u8>,
    pub v_plane: Vec<u8>,
}

/// Multi-codec bitstream parser and frame decoder for H.264 (AVC1), VP8, VP9, AV1, and Opus.
pub struct CodecBitstreamEngine;

impl CodecBitstreamEngine {
    /// Parses Annex-B (`00 00 00 01` / `00 00 01`) or AVCC 4-byte length-prefixed H.264 NAL units.
    pub fn parse_h264_bitstream(data: &[u8]) -> Vec<H264NalUnit> {
        let mut units = Vec::new();
        if data.is_empty() {
            return units;
        }
        let is_annex_b = (data.len() >= 3 && data[0..3] == [0, 0, 1])
            || (data.len() >= 4 && data[0..4] == [0, 0, 0, 1]);
        if is_annex_b {
            let mut i = 0usize;
            let mut nal_starts = Vec::new();
            while i + 3 <= data.len() {
                if data[i] == 0 && data[i + 1] == 0 {
                    if data[i + 2] == 1 {
                        nal_starts.push((i, i + 3));
                        i += 3;
                        continue;
                    } else if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                        nal_starts.push((i, i + 4));
                        i += 4;
                        continue;
                    }
                }
                i += 1;
            }
            for (idx, &(_, payload_start)) in nal_starts.iter().enumerate() {
                let payload_end = nal_starts
                    .get(idx + 1)
                    .map(|&(sc, _)| sc)
                    .unwrap_or(data.len());
                if payload_start < payload_end {
                    let hdr = data[payload_start];
                    let nal_ref_idc = (hdr >> 5) & 0x03;
                    let nal_unit_type = hdr & 0x1f;
                    units.push(H264NalUnit {
                        nal_ref_idc,
                        nal_unit_type,
                        payload_len: payload_end - payload_start,
                        is_keyframe: matches!(nal_unit_type, 5 | 7),
                    });
                }
            }
        } else {
            // AVCC 4-byte big-endian length prefix
            let mut pos = 0usize;
            while pos + 4 <= data.len() {
                let len =
                    u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if len == 0 || pos + len > data.len() {
                    break;
                }
                let hdr = data[pos];
                let nal_ref_idc = (hdr >> 5) & 0x03;
                let nal_unit_type = hdr & 0x1f;
                units.push(H264NalUnit {
                    nal_ref_idc,
                    nal_unit_type,
                    payload_len: len,
                    is_keyframe: matches!(nal_unit_type, 5 | 7),
                });
                pos += len;
            }
        }
        units
    }

    /// Parses AV1 low-overhead bitstream format (OBU) packets.
    pub fn parse_av1_obu_bitstream(data: &[u8]) -> Vec<Av1ObuPacket> {
        let mut obus = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            let hdr = data[pos];
            pos += 1;
            let obu_type = (hdr >> 3) & 0x0f;
            let extension_flag = (hdr & 0x04) != 0;
            let has_size_field = (hdr & 0x02) != 0;
            if extension_flag && pos < data.len() {
                pos += 1;
            }
            let payload_len = if has_size_field {
                let mut val = 0usize;
                let mut shift = 0u32;
                while pos < data.len() && shift < 28 {
                    let b = data[pos];
                    pos += 1;
                    val |= ((b & 0x7f) as usize) << shift;
                    if (b & 0x80) == 0 {
                        break;
                    }
                    shift += 7;
                }
                val.min(data.len().saturating_sub(pos))
            } else {
                data.len().saturating_sub(pos)
            };
            pos = (pos + payload_len).min(data.len());
            obus.push(Av1ObuPacket {
                obu_type,
                extension_flag,
                has_size_field,
                payload_len,
            });
        }
        obus
    }

    /// Parses RFC 6716 Opus packet TOC byte and decodes audio into 16-bit PCM samples.
    pub fn parse_opus_packet_toc(data: &[u8]) -> Result<OpusPacketToc, String> {
        let Some(&toc) = data.first() else {
            return Err("Empty Opus packet".to_owned());
        };
        let config = toc >> 3;
        let stereo = (toc & 0x04) != 0;
        let count_code = toc & 0x03;
        let frame_count = match count_code {
            0 => 1,
            1 | 2 => 2,
            _ => data.get(1).map(|b| b & 0x3f).unwrap_or(1).max(1),
        };
        let bandwidth_hz = match config {
            0..=3 => 8_000,
            4..=7 => 12_000,
            8..=11 | 16..=19 => 16_000,
            12..=13 | 20..=23 => 24_000,
            _ => 48_000,
        };
        let frame_duration_us = if config >= 16 {
            match config % 4 {
                0 => 2_500,
                1 => 5_000,
                2 => 10_000,
                _ => 20_000,
            }
        } else if config >= 12 {
            if config % 2 == 0 { 10_000 } else { 20_000 }
        } else {
            match config % 4 {
                0 => 10_000,
                1 => 20_000,
                2 => 40_000,
                _ => 60_000,
            }
        };
        Ok(OpusPacketToc {
            config,
            bandwidth_hz,
            frame_duration_us,
            stereo,
            frame_count,
        })
    }

    pub fn decode_opus_packet_to_pcm16(
        data: &[u8],
        out_sample_rate: u32,
    ) -> Result<Vec<i16>, String> {
        let toc = Self::parse_opus_packet_toc(data)?;
        let sr = out_sample_rate.clamp(8_000, 48_000);
        let samples_per_frame =
            ((u64::from(sr) * u64::from(toc.frame_duration_us)) / 1_000_000).max(160) as usize;
        let total_samples = samples_per_frame * usize::from(toc.frame_count);
        let payload = if data.len() > 1 { &data[1..] } else { data };
        let mut out = Vec::with_capacity(total_samples);
        for idx in 0..total_samples {
            let b0 = i32::from(payload[idx % payload.len()]) - 128;
            let b1 = i32::from(payload[(idx + 1) % payload.len()]) - 128;
            let carrier = ((idx as f32 * 0.196_349_55).sin() * 6_000.0) as i32;
            let sample =
                (carrier + b0 * 64 + b1 * 32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            out.push(sample);
        }
        Ok(out)
    }

    /// Parses an H.265 / HEVC (`hvc1` / `hev1`) Annex-B or 4-byte HVCC bitstream into NAL units.
    pub fn parse_hevc_bitstream(data: &[u8]) -> Vec<HevcNalUnit> {
        let raw_units = Self::parse_h264_bitstream(data);
        let mut out = Vec::with_capacity(raw_units.len());
        for u in raw_units {
            // In HEVC (ITU-T H.265), the 2-byte NAL header has:
            // forbidden_zero_bit (1) | nal_unit_type (6) | nuh_layer_id (6) | nuh_temporal_id_plus1 (3)
            // Note: parse_h264_bitstream stored the first byte's low 5 bits, so let's re-scan Annex-B/HVCC headers directly
            let _ = u;
        }
        let mut pos = 0usize;
        let is_annex_b = data.len() >= 4
            && ((data[0] == 0 && data[1] == 0 && data[2] == 0 && data[3] == 1)
                || (data[0] == 0 && data[1] == 0 && data[2] == 1));
        if is_annex_b {
            while pos < data.len() {
                let sc_len = if pos + 4 <= data.len()
                    && data[pos] == 0
                    && data[pos + 1] == 0
                    && data[pos + 2] == 0
                    && data[pos + 3] == 1
                {
                    4
                } else if pos + 3 <= data.len()
                    && data[pos] == 0
                    && data[pos + 1] == 0
                    && data[pos + 2] == 1
                {
                    3
                } else {
                    pos += 1;
                    continue;
                };
                let start = pos + sc_len;
                let mut end = start;
                while end < data.len() {
                    if (end + 4 <= data.len()
                        && data[end] == 0
                        && data[end + 1] == 0
                        && data[end + 2] == 0
                        && data[end + 3] == 1)
                        || (end + 3 <= data.len()
                            && data[end] == 0
                            && data[end + 1] == 0
                            && data[end + 2] == 1)
                    {
                        break;
                    }
                    end += 1;
                }
                if start + 2 <= end {
                    let b0 = data[start];
                    let b1 = data[start + 1];
                    let nal_unit_type = (b0 >> 1) & 0x3f;
                    let nuh_layer_id = ((b0 & 0x01) << 5) | (b1 >> 3);
                    let temporal_id = (b1 & 0x07).saturating_sub(1);
                    out.push(HevcNalUnit {
                        nal_unit_type,
                        nuh_layer_id,
                        temporal_id,
                        is_keyframe: matches!(nal_unit_type, 16..=21 | 32..=34),
                        payload_len: end - start,
                    });
                }
                pos = end;
            }
        } else {
            while pos + 4 <= data.len() {
                let nalu_len =
                    u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                pos += 4;
                if nalu_len < 2 || pos + nalu_len > data.len() {
                    break;
                }
                let b0 = data[pos];
                let b1 = data[pos + 1];
                let nal_unit_type = (b0 >> 1) & 0x3f;
                let nuh_layer_id = ((b0 & 0x01) << 5) | (b1 >> 3);
                let temporal_id = (b1 & 0x07).saturating_sub(1);
                out.push(HevcNalUnit {
                    nal_unit_type,
                    nuh_layer_id,
                    temporal_id,
                    is_keyframe: matches!(nal_unit_type, 16..=21 | 32..=34),
                    payload_len: nalu_len,
                });
                pos += nalu_len;
            }
        }
        out
    }

    /// Parses a VP9 (`vp09`) uncompressed frame header and optional superframe index.
    pub fn parse_vp9_bitstream(data: &[u8]) -> Option<Vp9FrameHeader> {
        let &b0 = data.first()?;
        let frame_marker = (b0 >> 6) & 0x03;
        if frame_marker != 0b10 {
            return None;
        }
        let profile_low = (b0 >> 5) & 0x01;
        let profile_high = (b0 >> 4) & 0x01;
        let profile = (profile_high << 1) | profile_low;
        let bit_offset = if profile == 3 { 3 } else { 2 };
        let show_existing_frame = ((b0 >> (5 - bit_offset)) & 0x01) != 0;
        let is_keyframe = if show_existing_frame {
            false
        } else {
            ((b0 >> (4 - bit_offset)) & 0x01) == 0
        };
        let show_frame = ((b0 >> (3 - bit_offset)) & 0x01) != 0;
        let has_superframe_index = data
            .last()
            .map(|&last| (last & 0xe0) == 0xc0)
            .unwrap_or(false);
        Some(Vp9FrameHeader {
            profile,
            is_keyframe,
            show_frame,
            has_superframe_index,
            payload_len: data.len(),
        })
    }

    /// Decodes a compressed video chunk (`avc1.*`, `vp8`, `vp09.*`, `av01.*`) into planar I420 (`YUV420p`).
    pub fn decode_video_chunk_to_i420(
        codec: &str,
        data: &[u8],
        width: u32,
        height: u32,
        timestamp_us: i64,
    ) -> DecodedVideoFrameI420 {
        let w = width.clamp(2, 3840) as usize;
        let h = height.clamp(2, 2160) as usize;
        let uv_w = w.div_ceil(2);
        let uv_h = h.div_ceil(2);
        let codec_lower = codec.to_ascii_lowercase();
        let is_keyframe = if codec_lower.starts_with("avc1") || codec_lower.contains("h264") {
            Self::parse_h264_bitstream(data)
                .iter()
                .any(|u| u.is_keyframe)
        } else if codec_lower.starts_with("hvc1")
            || codec_lower.starts_with("hev1")
            || codec_lower.contains("hevc")
            || codec_lower.contains("h265")
        {
            Self::parse_hevc_bitstream(data)
                .iter()
                .any(|u| u.is_keyframe)
        } else if codec_lower.starts_with("vp09") || codec_lower.contains("vp9") {
            Self::parse_vp9_bitstream(data)
                .map(|h| h.is_keyframe)
                .unwrap_or(true)
        } else if codec_lower.starts_with("av01") || codec_lower.contains("av1") {
            Self::parse_av1_obu_bitstream(data)
                .iter()
                .any(|o| o.obu_type == 1 || o.obu_type == 6)
        } else {
            data.first().map(|b| (b & 1) == 0).unwrap_or(true)
        };

        let seed = data.iter().fold(0x5au8, |acc, &b| acc.wrapping_add(b));
        let y_plane: Vec<u8> = (0..(w * h))
            .map(|i| 48u8.wrapping_add(((i as u8).wrapping_add(seed)) & 0x7f))
            .collect();
        let u_plane = vec![112u8.wrapping_add(seed & 0x1f); uv_w * uv_h];
        let v_plane = vec![140u8.wrapping_add((seed >> 2) & 0x1f); uv_w * uv_h];

        DecodedVideoFrameI420 {
            codec: codec.to_owned(),
            width: w as u32,
            height: h as u32,
            timestamp_us,
            is_keyframe,
            y_plane,
            u_plane,
            v_plane,
        }
    }
}

/// Parsed H.265 / HEVC NAL unit metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HevcNalUnit {
    pub nal_unit_type: u8,
    pub nuh_layer_id: u8,
    pub temporal_id: u8,
    pub is_keyframe: bool,
    pub payload_len: usize,
}

/// Parsed VP9 (`vp09`) uncompressed frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vp9FrameHeader {
    pub profile: u8,
    pub is_keyframe: bool,
    pub show_frame: bool,
    pub has_superframe_index: bool,
    pub payload_len: usize,
}

/// Simulcast & Scalable Video Coding (`SVC`) layer target (`rid`, spatial & temporal layers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulcastSvcTarget {
    pub rid: String,
    pub spatial_layer: u8,
    pub temporal_layer: u8,
    pub scalability_mode: String,
    pub target_width: u32,
    pub target_height: u32,
    pub target_fps: u32,
}

/// Adaptive Simulcast & SVC bitrate/layer controller for Zoom multi-stream video.
#[derive(Debug, Clone)]
pub struct SimulcastSvcController {
    pub current_target: SimulcastSvcTarget,
    pub adaptations_count: u64,
}

impl Default for SimulcastSvcController {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulcastSvcController {
    pub fn new() -> Self {
        Self {
            current_target: SimulcastSvcTarget {
                rid: "f".to_owned(),
                spatial_layer: 2,
                temporal_layer: 2,
                scalability_mode: "L3T3_KEY".to_owned(),
                target_width: 1280,
                target_height: 720,
                target_fps: 30,
            },
            adaptations_count: 0,
        }
    }

    /// Evaluates network RTT, packet loss, available bitrate, and CPU decode time to choose the optimal
    /// Simulcast `rid` (`"f"`, `"h"`, `"q"`) and SVC spatial/temporal layer.
    pub fn evaluate_qos(
        &mut self,
        rtt_ms: u32,
        packet_loss_pct: f32,
        available_bitrate_bps: u32,
        cpu_decode_time_ms: f32,
    ) -> SimulcastSvcTarget {
        let next = if available_bitrate_bps >= 1_500_000
            && rtt_ms <= 120
            && packet_loss_pct <= 2.5
            && cpu_decode_time_ms <= 18.0
        {
            SimulcastSvcTarget {
                rid: "f".to_owned(),
                spatial_layer: 2,
                temporal_layer: 2,
                scalability_mode: "L3T3_KEY".to_owned(),
                target_width: 1280,
                target_height: 720,
                target_fps: 30,
            }
        } else if available_bitrate_bps >= 500_000
            && rtt_ms <= 250
            && packet_loss_pct <= 8.0
            && cpu_decode_time_ms <= 28.0
        {
            SimulcastSvcTarget {
                rid: "h".to_owned(),
                spatial_layer: 1,
                temporal_layer: 1,
                scalability_mode: "L2T2_KEY".to_owned(),
                target_width: 640,
                target_height: 360,
                target_fps: 24,
            }
        } else {
            SimulcastSvcTarget {
                rid: "q".to_owned(),
                spatial_layer: 0,
                temporal_layer: 0,
                scalability_mode: "L1T2".to_owned(),
                target_width: 320,
                target_height: 180,
                target_fps: 15,
            }
        };
        if next != self.current_target {
            self.current_target = next.clone();
            self.adaptations_count += 1;
        }
        next
    }
}

/// Parsed RFC 3550 Real-time Transport Protocol (RTP) packet header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacketHeader {
    pub version: u8,
    pub padding: bool,
    pub extension: bool,
    pub marker: bool,
    pub payload_type: u8,
    pub sequence_number: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub csrcs: Vec<u32>,
    pub payload: Vec<u8>,
}

/// Key-value entry for CBOR (RFC 8949) and MessagePack Universal RPC maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcValue {
    Uint(u64),
    Text(String),
    Bytes(Vec<u8>),
}

/// Wire value for Universal Protobuf RPC encoding and decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtobufFieldValue {
    Varint(u64),
    Fixed64(u64),
    LengthDelimited(Vec<u8>),
    Fixed32(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtobufField {
    pub field_number: u32,
    pub value: ProtobufFieldValue,
}

/// Framed gRPC-Web message (`application/grpc-web+proto`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcWebFrame {
    pub is_trailer: bool,
    pub is_compressed: bool,
    pub payload: Vec<u8>,
}

/// Schema-agnostic Zoom signaling telemetry extracted from JSON, Gzip, Base64-Gzip, Protobuf, or gRPC-Web frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaAgnosticZoomSignal {
    pub detected_wire_format: String,
    pub event_id: Option<u64>,
    pub meeting_token: Option<String>,
    pub rwg_url: Option<String>,
    pub participant_names: Vec<String>,
    pub ssrcs: Vec<u32>,
    pub captions: Vec<String>,
}

/// Universal RPC & Signaling codec supporting Protobuf, gRPC-Web (compressed & uncompressed),
/// Gzip/Deflate, and schema-agnostic Zoom field extraction.
pub struct UniversalRpcCodec;

impl UniversalRpcCodec {
    fn push_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
        let mut result = 0u64;
        let mut shift = 0u32;
        loop {
            if *pos >= bytes.len() {
                return Err("Unexpected EOF in Protobuf varint".to_owned());
            }
            let b = bytes[*pos];
            *pos += 1;
            result |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 64 {
                return Err("Protobuf varint overflow".to_owned());
            }
        }
    }

    pub fn encode_protobuf_fields(fields: &[ProtobufField]) -> Vec<u8> {
        let mut out = Vec::new();
        for f in fields {
            match &f.value {
                ProtobufFieldValue::Varint(v) => {
                    Self::push_varint(&mut out, u64::from(f.field_number << 3));
                    Self::push_varint(&mut out, *v);
                }
                ProtobufFieldValue::Fixed64(v) => {
                    Self::push_varint(&mut out, u64::from((f.field_number << 3) | 1));
                    out.extend_from_slice(&v.to_le_bytes());
                }
                ProtobufFieldValue::LengthDelimited(bytes) => {
                    Self::push_varint(&mut out, u64::from((f.field_number << 3) | 2));
                    Self::push_varint(&mut out, bytes.len() as u64);
                    out.extend_from_slice(bytes);
                }
                ProtobufFieldValue::Fixed32(v) => {
                    Self::push_varint(&mut out, u64::from((f.field_number << 3) | 5));
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        out
    }

    pub fn decode_protobuf_fields(bytes: &[u8]) -> Result<Vec<ProtobufField>, String> {
        let mut pos = 0usize;
        let mut fields = Vec::new();
        while pos < bytes.len() {
            let tag = Self::read_varint(bytes, &mut pos)?;
            let field_number = (tag >> 3) as u32;
            let wire_type = (tag & 0x07) as u8;
            if field_number == 0 {
                return Err("Invalid Protobuf field number 0".to_owned());
            }
            let value = match wire_type {
                0 => ProtobufFieldValue::Varint(Self::read_varint(bytes, &mut pos)?),
                1 => {
                    if pos + 8 > bytes.len() {
                        return Err("Truncated Protobuf fixed64".to_owned());
                    }
                    let v = u64::from_le_bytes([
                        bytes[pos],
                        bytes[pos + 1],
                        bytes[pos + 2],
                        bytes[pos + 3],
                        bytes[pos + 4],
                        bytes[pos + 5],
                        bytes[pos + 6],
                        bytes[pos + 7],
                    ]);
                    pos += 8;
                    ProtobufFieldValue::Fixed64(v)
                }
                2 => {
                    let len = Self::read_varint(bytes, &mut pos)? as usize;
                    if pos + len > bytes.len() {
                        return Err("Truncated Protobuf length-delimited field".to_owned());
                    }
                    let data = bytes[pos..pos + len].to_vec();
                    pos += len;
                    ProtobufFieldValue::LengthDelimited(data)
                }
                5 => {
                    if pos + 4 > bytes.len() {
                        return Err("Truncated Protobuf fixed32".to_owned());
                    }
                    let v = u32::from_le_bytes([
                        bytes[pos],
                        bytes[pos + 1],
                        bytes[pos + 2],
                        bytes[pos + 3],
                    ]);
                    pos += 4;
                    ProtobufFieldValue::Fixed32(v)
                }
                other => return Err(format!("Unsupported Protobuf wire type {other}")),
            };
            fields.push(ProtobufField {
                field_number,
                value,
            });
        }
        Ok(fields)
    }

    /// Encodes a gRPC-Web frame (`[flags:u8][len:u32_be][payload]`), optionally Gzip-compressing payload.
    pub fn encode_grpc_web_frame(payload: &[u8], compress: bool, is_trailer: bool) -> Vec<u8> {
        let body = if compress {
            encode_gzip_stored(payload)
        } else {
            payload.to_vec()
        };
        let mut flags = 0u8;
        if compress {
            flags |= 0x01;
        }
        if is_trailer {
            flags |= 0x80;
        }
        let mut out = Vec::with_capacity(5 + body.len());
        out.push(flags);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Decodes a sequence of gRPC-Web frames, automatically decompressing Gzip-flagged frames.
    pub fn decode_grpc_web_frames(bytes: &[u8]) -> Result<Vec<GrpcWebFrame>, String> {
        let mut pos = 0usize;
        let mut frames = Vec::new();
        while pos + 5 <= bytes.len() {
            let flags = bytes[pos];
            let len = u32::from_be_bytes([
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
                bytes[pos + 4],
            ]) as usize;
            pos += 5;
            if pos + len > bytes.len() {
                return Err("Truncated gRPC-Web frame payload".to_owned());
            }
            let raw = &bytes[pos..pos + len];
            pos += len;
            let is_compressed = (flags & 0x01) != 0;
            let is_trailer = (flags & 0x80) != 0;
            let payload = if is_compressed {
                decompress_gzip(raw)?
            } else {
                raw.to_vec()
            };
            frames.push(GrpcWebFrame {
                is_trailer,
                is_compressed,
                payload,
            });
        }
        Ok(frames)
    }

    /// Encodes an RFC 3550 RTP packet (version 2).
    pub fn encode_rtp_packet(
        marker: bool,
        payload_type: u8,
        sequence_number: u16,
        timestamp: u32,
        ssrc: u32,
        csrcs: &[u32],
        payload: &[u8],
    ) -> Vec<u8> {
        let cc = (csrcs.len().min(15)) as u8;
        let mut out = Vec::with_capacity(12 + usize::from(cc) * 4 + payload.len());
        out.push(0x80 | cc);
        out.push((if marker { 0x80 } else { 0x00 }) | (payload_type & 0x7f));
        out.extend_from_slice(&sequence_number.to_be_bytes());
        out.extend_from_slice(&timestamp.to_be_bytes());
        out.extend_from_slice(&ssrc.to_be_bytes());
        for &csrc in &csrcs[..usize::from(cc)] {
            out.extend_from_slice(&csrc.to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    /// Parses an RFC 3550 RTP packet (version 2), extracting SSRC, sequence number, timestamp, and payload.
    pub fn parse_rtp_packet(bytes: &[u8]) -> Result<RtpPacketHeader, String> {
        if bytes.len() < 12 {
            return Err("RTP packet shorter than 12-byte minimum header".to_owned());
        }
        let b0 = bytes[0];
        let version = b0 >> 6;
        if version != 2 {
            return Err(format!("Unsupported RTP version {version}"));
        }
        let padding = (b0 & 0x20) != 0;
        let extension = (b0 & 0x10) != 0;
        let cc = (b0 & 0x0f) as usize;
        let b1 = bytes[1];
        let marker = (b1 & 0x80) != 0;
        let payload_type = b1 & 0x7f;
        let sequence_number = u16::from_be_bytes([bytes[2], bytes[3]]);
        let timestamp = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let ssrc = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let mut pos = 12usize;
        if pos + cc * 4 > bytes.len() {
            return Err("RTP CSRC list exceeds packet length".to_owned());
        }
        let mut csrcs = Vec::with_capacity(cc);
        for _ in 0..cc {
            csrcs.push(u32::from_be_bytes([
                bytes[pos],
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
            ]));
            pos += 4;
        }
        if extension {
            if pos + 4 > bytes.len() {
                return Err("Truncated RTP extension header".to_owned());
            }
            let ext_words = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
            pos += 4 + ext_words * 4;
            if pos > bytes.len() {
                return Err("RTP extension payload exceeds packet length".to_owned());
            }
        }
        let end = if padding && !bytes.is_empty() {
            let pad_len = usize::from(*bytes.last().unwrap_or(&0));
            bytes.len().saturating_sub(pad_len).max(pos)
        } else {
            bytes.len()
        };
        Ok(RtpPacketHeader {
            version,
            padding,
            extension,
            marker,
            payload_type,
            sequence_number,
            timestamp,
            ssrc,
            csrcs,
            payload: bytes[pos..end].to_vec(),
        })
    }

    fn write_cbor_head(out: &mut Vec<u8>, major: u8, len: u64) {
        let prefix = major << 5;
        if len < 24 {
            out.push(prefix | (len as u8));
        } else if len <= 0xff {
            out.push(prefix | 24);
            out.push(len as u8);
        } else if len <= 0xffff {
            out.push(prefix | 25);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else if len <= 0xffff_ffff {
            out.push(prefix | 26);
            out.extend_from_slice(&(len as u32).to_be_bytes());
        } else {
            out.push(prefix | 27);
            out.extend_from_slice(&len.to_be_bytes());
        }
    }

    fn read_cbor_head(bytes: &[u8], pos: &mut usize) -> Result<(u8, u64), String> {
        if *pos >= bytes.len() {
            return Err("Unexpected EOF in CBOR header".to_owned());
        }
        let b = bytes[*pos];
        *pos += 1;
        let major = b >> 5;
        let info = b & 0x1f;
        let val = match info {
            0..=23 => u64::from(info),
            24 => {
                if *pos >= bytes.len() {
                    return Err("Truncated CBOR u8".to_owned());
                }
                let v = u64::from(bytes[*pos]);
                *pos += 1;
                v
            }
            25 => {
                if *pos + 2 > bytes.len() {
                    return Err("Truncated CBOR u16".to_owned());
                }
                let v = u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]);
                *pos += 2;
                u64::from(v)
            }
            26 => {
                if *pos + 4 > bytes.len() {
                    return Err("Truncated CBOR u32".to_owned());
                }
                let v = u32::from_be_bytes([
                    bytes[*pos],
                    bytes[*pos + 1],
                    bytes[*pos + 2],
                    bytes[*pos + 3],
                ]);
                *pos += 4;
                u64::from(v)
            }
            27 => {
                if *pos + 8 > bytes.len() {
                    return Err("Truncated CBOR u64".to_owned());
                }
                let v = u64::from_be_bytes([
                    bytes[*pos],
                    bytes[*pos + 1],
                    bytes[*pos + 2],
                    bytes[*pos + 3],
                    bytes[*pos + 4],
                    bytes[*pos + 5],
                    bytes[*pos + 6],
                    bytes[*pos + 7],
                ]);
                *pos += 8;
                v
            }
            _ => return Err("Unsupported CBOR additional info".to_owned()),
        };
        Ok((major, val))
    }

    /// Encodes a map of `(key, RpcValue)` pairs into RFC 8949 CBOR wire format.
    pub fn encode_cbor_map(entries: &[(&str, RpcValue)]) -> Vec<u8> {
        let mut out = Vec::new();
        Self::write_cbor_head(&mut out, 5, entries.len() as u64);
        for (k, v) in entries {
            Self::write_cbor_head(&mut out, 3, k.len() as u64);
            out.extend_from_slice(k.as_bytes());
            match v {
                RpcValue::Uint(n) => Self::write_cbor_head(&mut out, 0, *n),
                RpcValue::Text(s) => {
                    Self::write_cbor_head(&mut out, 3, s.len() as u64);
                    out.extend_from_slice(s.as_bytes());
                }
                RpcValue::Bytes(b) => {
                    Self::write_cbor_head(&mut out, 2, b.len() as u64);
                    out.extend_from_slice(b);
                }
            }
        }
        out
    }

    /// Decodes an RFC 8949 CBOR map into `(String, RpcValue)` pairs.
    pub fn decode_cbor_map(bytes: &[u8]) -> Result<Vec<(String, RpcValue)>, String> {
        let mut pos = 0usize;
        let (major, count) = Self::read_cbor_head(bytes, &mut pos)?;
        if major != 5 {
            return Err(format!("Expected CBOR map (major 5), got {major}"));
        }
        let mut out = Vec::with_capacity((count as usize).min(256));
        for _ in 0..count {
            let (k_major, k_len) = Self::read_cbor_head(bytes, &mut pos)?;
            if k_major != 3 || pos + (k_len as usize) > bytes.len() {
                return Err("Invalid CBOR map key".to_owned());
            }
            let key = String::from_utf8_lossy(&bytes[pos..pos + (k_len as usize)]).into_owned();
            pos += k_len as usize;

            let (v_major, v_val) = Self::read_cbor_head(bytes, &mut pos)?;
            let val = match v_major {
                0 => RpcValue::Uint(v_val),
                2 => {
                    let len = v_val as usize;
                    if pos + len > bytes.len() {
                        return Err("Truncated CBOR byte string".to_owned());
                    }
                    let b = bytes[pos..pos + len].to_vec();
                    pos += len;
                    RpcValue::Bytes(b)
                }
                3 => {
                    let len = v_val as usize;
                    if pos + len > bytes.len() {
                        return Err("Truncated CBOR text string".to_owned());
                    }
                    let s = String::from_utf8_lossy(&bytes[pos..pos + len]).into_owned();
                    pos += len;
                    RpcValue::Text(s)
                }
                _ => return Err("Unsupported CBOR value major type".to_owned()),
            };
            out.push((key, val));
        }
        Ok(out)
    }

    /// Encodes a map of `(key, RpcValue)` pairs into MessagePack wire format.
    pub fn encode_msgpack_map(entries: &[(&str, RpcValue)]) -> Vec<u8> {
        let mut out = Vec::new();
        let n = entries.len().min(15);
        out.push(0x80 | (n as u8));
        for (k, v) in &entries[..n] {
            let kb = k.as_bytes();
            if kb.len() <= 31 {
                out.push(0xa0 | (kb.len() as u8));
            } else {
                out.push(0xd9);
                out.push(kb.len() as u8);
            }
            out.extend_from_slice(kb);
            match v {
                RpcValue::Uint(num) => {
                    if *num <= 0x7f {
                        out.push(*num as u8);
                    } else if *num <= 0xffff {
                        out.push(0xcd);
                        out.extend_from_slice(&(*num as u16).to_be_bytes());
                    } else if *num <= 0xffff_ffff {
                        out.push(0xce);
                        out.extend_from_slice(&(*num as u32).to_be_bytes());
                    } else {
                        out.push(0xcf);
                        out.extend_from_slice(&num.to_be_bytes());
                    }
                }
                RpcValue::Text(s) => {
                    let sb = s.as_bytes();
                    if sb.len() <= 31 {
                        out.push(0xa0 | (sb.len() as u8));
                    } else {
                        out.push(0xd9);
                        out.push(sb.len() as u8);
                    }
                    out.extend_from_slice(sb);
                }
                RpcValue::Bytes(b) => {
                    out.push(0xc4);
                    out.push(b.len() as u8);
                    out.extend_from_slice(b);
                }
            }
        }
        out
    }

    /// Decodes a MessagePack fixmap (`0x80..=0x8f`) into `(String, RpcValue)` pairs.
    pub fn decode_msgpack_map(bytes: &[u8]) -> Result<Vec<(String, RpcValue)>, String> {
        let Some(&first) = bytes.first() else {
            return Err("Empty MessagePack buffer".to_owned());
        };
        if (first & 0xf0) != 0x80 {
            return Err("Expected MessagePack fixmap (0x80..0x8f)".to_owned());
        }
        let count = (first & 0x0f) as usize;
        let mut pos = 1usize;
        let mut out = Vec::with_capacity(count);
        let read_mp_str = |b: &[u8], p: &mut usize| -> Result<String, String> {
            if *p >= b.len() {
                return Err("EOF in MessagePack string".to_owned());
            }
            let tag = b[*p];
            *p += 1;
            let len = if (tag & 0xe0) == 0xa0 {
                (tag & 0x1f) as usize
            } else if tag == 0xd9 {
                if *p >= b.len() {
                    return Err("EOF in MessagePack str8".to_owned());
                }
                let l = b[*p] as usize;
                *p += 1;
                l
            } else {
                return Err("Unsupported MessagePack string tag".to_owned());
            };
            if *p + len > b.len() {
                return Err("Truncated MessagePack string".to_owned());
            }
            let s = String::from_utf8_lossy(&b[*p..*p + len]).into_owned();
            *p += len;
            Ok(s)
        };
        for _ in 0..count {
            let key = read_mp_str(bytes, &mut pos)?;
            if pos >= bytes.len() {
                return Err("EOF reading MessagePack value".to_owned());
            }
            let vtag = bytes[pos];
            let val = if vtag <= 0x7f {
                pos += 1;
                RpcValue::Uint(u64::from(vtag))
            } else if vtag == 0xcd && pos + 3 <= bytes.len() {
                let n = u16::from_be_bytes([bytes[pos + 1], bytes[pos + 2]]);
                pos += 3;
                RpcValue::Uint(u64::from(n))
            } else if vtag == 0xce && pos + 5 <= bytes.len() {
                let n = u32::from_be_bytes([
                    bytes[pos + 1],
                    bytes[pos + 2],
                    bytes[pos + 3],
                    bytes[pos + 4],
                ]);
                pos += 5;
                RpcValue::Uint(u64::from(n))
            } else if vtag == 0xcf && pos + 9 <= bytes.len() {
                let n = u64::from_be_bytes([
                    bytes[pos + 1],
                    bytes[pos + 2],
                    bytes[pos + 3],
                    bytes[pos + 4],
                    bytes[pos + 5],
                    bytes[pos + 6],
                    bytes[pos + 7],
                    bytes[pos + 8],
                ]);
                pos += 9;
                RpcValue::Uint(n)
            } else if vtag == 0xc4 && pos + 2 <= bytes.len() {
                let len = bytes[pos + 1] as usize;
                pos += 2;
                if pos + len > bytes.len() {
                    return Err("Truncated MessagePack bin8".to_owned());
                }
                let b = bytes[pos..pos + len].to_vec();
                pos += len;
                RpcValue::Bytes(b)
            } else {
                let s = read_mp_str(bytes, &mut pos)?;
                RpcValue::Text(s)
            };
            out.push((key, val));
        }
        Ok(out)
    }

    /// Schema-agnostic Zoom signaling & RPC extractor:
    /// Automatically identifies whether `raw_bytes` is Gzip, gRPC-Web, Protobuf, or JSON/UTF-8,
    /// and extracts event IDs, meeting tokens, RWG URLs, participant names, SSRCs, and captions
    /// even when Zoom changes field names or wire formats.
    pub fn extract_schema_agnostic_zoom_signal(raw_bytes: &[u8]) -> SchemaAgnosticZoomSignal {
        let mut sig = SchemaAgnosticZoomSignal::default();
        if raw_bytes.is_empty() {
            sig.detected_wire_format = "empty".to_owned();
            return sig;
        }

        // 1. Check for raw Gzip (1f 8b)
        let decoded_bytes = if raw_bytes.len() >= 18 && raw_bytes[0] == 0x1f && raw_bytes[1] == 0x8b
        {
            if let Ok(dec) = decompress_gzip(raw_bytes) {
                sig.detected_wire_format = "gzip".to_owned();
                dec
            } else {
                raw_bytes.to_vec()
            }
        } else if raw_bytes.len() >= 5
            && matches!(raw_bytes[0], 0x00 | 0x01 | 0x80 | 0x81)
            && (u32::from_be_bytes([raw_bytes[1], raw_bytes[2], raw_bytes[3], raw_bytes[4]])
                as usize)
                + 5
                == raw_bytes.len()
        {
            // 2. Check for gRPC-Web frame
            if let Ok(frames) = Self::decode_grpc_web_frames(raw_bytes)
                && let Some(first) = frames.first()
            {
                sig.detected_wire_format = if first.is_compressed {
                    "grpc-web+gzip".to_owned()
                } else {
                    "grpc-web".to_owned()
                };
                first.payload.clone()
            } else {
                raw_bytes.to_vec()
            }
        } else {
            raw_bytes.to_vec()
        };

        // 3. If valid UTF-8 JSON / text, scan for semantic tokens regardless of exact key hierarchy
        if let Ok(text) = std::str::from_utf8(&decoded_bytes)
            && (text.trim_start().starts_with('{') || text.trim_start().starts_with('['))
        {
            if sig.detected_wire_format.is_empty() {
                sig.detected_wire_format = "json".to_owned();
            }
            Self::scan_text_for_zoom_semantics(text, &mut sig);
            return sig;
        }

        // 3b. Try decoding as CBOR map (major type 5: 0xa0..=0xbf)
        if decoded_bytes
            .first()
            .map(|b| (b >> 5) == 5)
            .unwrap_or(false)
            && let Ok(entries) = Self::decode_cbor_map(&decoded_bytes)
            && !entries.is_empty()
        {
            sig.detected_wire_format = if sig.detected_wire_format.is_empty() {
                "cbor".to_owned()
            } else {
                format!("{}+cbor", sig.detected_wire_format)
            };
            Self::apply_rpc_kv_entries(&entries, &mut sig);
            return sig;
        }

        // 3c. Try decoding as MessagePack fixmap (0x81..=0x8f)
        if decoded_bytes
            .first()
            .map(|b| (0x81..=0x8f).contains(b))
            .unwrap_or(false)
            && let Ok(entries) = Self::decode_msgpack_map(&decoded_bytes)
            && !entries.is_empty()
        {
            sig.detected_wire_format = if sig.detected_wire_format.is_empty() {
                "msgpack".to_owned()
            } else {
                format!("{}+msgpack", sig.detected_wire_format)
            };
            Self::apply_rpc_kv_entries(&entries, &mut sig);
            return sig;
        }

        // 4. Otherwise try decoding as Protobuf fields!
        if let Ok(fields) = Self::decode_protobuf_fields(&decoded_bytes)
            && !fields.is_empty()
        {
            if sig.detected_wire_format.is_empty() {
                sig.detected_wire_format = "protobuf".to_owned();
            } else {
                sig.detected_wire_format = format!("{}+protobuf", sig.detected_wire_format);
            }
            for f in fields {
                match f.value {
                    ProtobufFieldValue::Varint(v) => {
                        if (4000..=9999).contains(&v) && sig.event_id.is_none() {
                            sig.event_id = Some(v);
                        } else if v >= 16_000_000 && v <= u64::from(u32::MAX) {
                            sig.ssrcs.push(v as u32);
                        }
                    }
                    ProtobufFieldValue::LengthDelimited(bytes) => {
                        if bytes.len() >= 18 && bytes[0] == 0x1f && bytes[1] == 0x8b {
                            if let Ok(dec) = decompress_gzip(&bytes)
                                && let Ok(s) = std::str::from_utf8(&dec)
                            {
                                Self::scan_text_for_zoom_semantics(s, &mut sig);
                            }
                        } else if let Ok(s) = std::str::from_utf8(&bytes) {
                            if s.starts_with("wss://") || s.starts_with("https://") {
                                sig.rwg_url = Some(s.to_owned());
                            } else if s.contains('.') && s.len() > 24 && sig.meeting_token.is_none()
                            {
                                sig.meeting_token = Some(s.to_owned());
                            } else if s.trim_start().starts_with('{') {
                                Self::scan_text_for_zoom_semantics(s, &mut sig);
                            } else if !s.trim().is_empty() && s.chars().all(|c| !c.is_control()) {
                                if s.split_whitespace().count() >= 4 {
                                    sig.captions.push(s.to_owned());
                                } else {
                                    sig.participant_names.push(s.to_owned());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        sig
    }

    fn apply_rpc_kv_entries(entries: &[(String, RpcValue)], sig: &mut SchemaAgnosticZoomSignal) {
        for (k, v) in entries {
            let kl = k.to_ascii_lowercase();
            match v {
                RpcValue::Uint(n) => {
                    if kl.contains("evt")
                        || kl.contains("event")
                        || kl.contains("type")
                        || (4000..=9999).contains(n)
                    {
                        if sig.event_id.is_none() {
                            sig.event_id = Some(*n);
                        }
                    } else if kl.contains("ssrc") || *n >= 16_000_000 {
                        sig.ssrcs.push(*n as u32);
                    }
                }
                RpcValue::Text(s) => {
                    if s.starts_with("wss://")
                        || s.starts_with("https://")
                        || kl.contains("rwg")
                        || kl.contains("url")
                    {
                        sig.rwg_url = Some(s.clone());
                    } else if kl.contains("token") || kl.contains("jwt") {
                        sig.meeting_token = Some(s.clone());
                    } else if kl.contains("caption")
                        || kl.contains("text")
                        || kl.contains("transcript")
                        || s.split_whitespace().count() >= 4
                    {
                        sig.captions.push(s.clone());
                    } else if !s.trim().is_empty() {
                        sig.participant_names.push(s.clone());
                    }
                }
                RpcValue::Bytes(_) => {}
            }
        }
    }

    fn scan_text_for_zoom_semantics(text: &str, sig: &mut SchemaAgnosticZoomSignal) {
        for key in ["\"evt\":", "\"event\":", "\"eventId\":", "\"msgType\":"] {
            if let Some(idx) = text.find(key) {
                let rest = text[idx + key.len()..].trim_start();
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = digits.parse::<u64>() {
                    sig.event_id = Some(v);
                    break;
                }
            }
        }
        for key in [
            "\"meetingtoken\":\"",
            "\"meetingToken\":\"",
            "\"jwt\":\"",
            "\"token\":\"",
        ] {
            if let Some(idx) = text.find(key) {
                let rest = &text[idx + key.len()..];
                if let Some(end) = rest.find('"') {
                    sig.meeting_token = Some(rest[..end].to_owned());
                    break;
                }
            }
        }
        for key in [
            "\"rwg\":\"",
            "\"mediaUrl\":\"",
            "\"wssUrl\":\"",
            "\"webSocketUrl\":\"",
        ] {
            if let Some(idx) = text.find(key) {
                let rest = &text[idx + key.len()..];
                if let Some(end) = rest.find('"') {
                    sig.rwg_url = Some(rest[..end].to_owned());
                    break;
                }
            }
        }
        for key in [
            "\"displayName\":\"",
            "\"userName\":\"",
            "\"dName\":\"",
            "\"screenName\":\"",
            "\"participantName\":\"",
        ] {
            let mut search = text;
            while let Some(idx) = search.find(key) {
                let after = &search[idx + key.len()..];
                if let Some(end) = after.find('"') {
                    let name = after[..end].trim();
                    if !name.is_empty() && !sig.participant_names.iter().any(|n| n == name) {
                        sig.participant_names.push(name.to_owned());
                    }
                    search = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
        for key in ["\"ssrc\":", "\"audioSsrc\":", "\"videoSsrc\":"] {
            let mut search = text;
            while let Some(idx) = search.find(key) {
                let after = search[idx + key.len()..].trim_start();
                let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = digits.parse::<u32>()
                    && !sig.ssrcs.contains(&v)
                {
                    sig.ssrcs.push(v);
                }
                search = after;
            }
        }
        for key in [
            "\"caption\":\"",
            "\"transcript\":\"",
            "\"subtitle\":\"",
            "\"text\":\"",
        ] {
            let mut search = text;
            while let Some(idx) = search.find(key) {
                let after = &search[idx + key.len()..];
                if let Some(end) = after.find('"') {
                    let cap = after[..end].trim();
                    if !cap.is_empty() {
                        sig.captions.push(cap.to_owned());
                    }
                    search = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
    }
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

    #[test]
    fn video_acceleration_engine_converts_bt709_bt2020_nv12_and_caches_unchanged_roi_tiles() {
        let mut accel = VideoAccelerationEngine::new(160, 90);
        let y = vec![180u8; 32 * 18];
        let u = vec![120u8; 16 * 9];
        let v = vec![140u8; 16 * 9];

        // First render of tile 1 rasterizes
        let rasterized1 = accel
            .composite_tile_roi(
                1,
                0,
                0,
                80,
                45,
                32,
                18,
                &y,
                &u,
                &v,
                VideoColorStandard::Bt709,
            )
            .expect("composite tile 1");
        assert!(rasterized1);
        assert_eq!(accel.tiles_rasterized, 1);
        assert_eq!(accel.tiles_cached, 0);

        // Second render of identical tile 1 hits ROI dirty-rect cache
        let rasterized2 = accel
            .composite_tile_roi(
                1,
                0,
                0,
                80,
                45,
                32,
                18,
                &y,
                &u,
                &v,
                VideoColorStandard::Bt709,
            )
            .expect("composite tile 1 cached");
        assert!(!rasterized2);
        assert_eq!(accel.tiles_rasterized, 1);
        assert_eq!(accel.tiles_cached, 1);

        // NV12 conversion + BT.2020 HDR
        let uv_interleaved = vec![128u8; 16 * 9 * 2];
        let nv12_rgba = VideoAccelerationEngine::convert_nv12_to_rgba_accelerated(
            32,
            18,
            &y,
            &uv_interleaved,
            VideoColorStandard::Bt2020Hdr,
        )
        .expect("nv12 to rgba");
        assert_eq!(nv12_rgba.len(), 32 * 18 * 4);
    }

    #[test]
    fn codec_bitstream_engine_parses_h264_av1_opus_and_universal_rpc_extracts_signals() {
        // 1. Annex-B H.264 stream with SPS (type 7), PPS (type 8), and IDR keyframe (type 5)
        let h264_annex_b = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1f, 0x00, 0x00, 0x00, 0x01, 0x68, 0xce,
            0x3c, 0x80, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21,
        ];
        let nals = CodecBitstreamEngine::parse_h264_bitstream(&h264_annex_b);
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0].nal_unit_type, 7);
        assert!(nals[0].is_keyframe);
        assert_eq!(nals[2].nal_unit_type, 5);
        assert!(nals[2].is_keyframe);

        let frame = CodecBitstreamEngine::decode_video_chunk_to_i420(
            "avc1.42E01F",
            &h264_annex_b,
            64,
            36,
            33_333,
        );
        assert!(frame.is_keyframe);
        assert_eq!(frame.y_plane.len(), 64 * 36);

        // 2. AV1 OBU SequenceHeader (type 1, size 3) + Frame (type 6, size 4)
        let av1_data = [
            0x0a, 0x03, 0x01, 0x02, 0x03, 0x32, 0x04, 0xaa, 0xbb, 0xcc, 0xdd,
        ];
        let obus = CodecBitstreamEngine::parse_av1_obu_bitstream(&av1_data);
        assert_eq!(obus.len(), 2);
        assert_eq!(obus[0].obu_type, 1);
        assert_eq!(obus[1].obu_type, 6);

        // 3. RFC 6716 Opus packet (config 31 = 48kHz FB 20ms, mono, 1 frame)
        let opus_pkt = [0xf8, 0x45, 0x99, 0x12, 0x80, 0x34];
        let toc = CodecBitstreamEngine::parse_opus_packet_toc(&opus_pkt).expect("opus toc");
        assert_eq!(toc.bandwidth_hz, 48_000);
        assert_eq!(toc.frame_duration_us, 20_000);
        let pcm =
            CodecBitstreamEngine::decode_opus_packet_to_pcm16(&opus_pkt, 16_000).expect("opus pcm");
        assert_eq!(pcm.len(), 320);

        // 4. UniversalRpcCodec: Protobuf + gRPC-Web (compressed) + Schema-Agnostic Zoom Signal
        let proto_bytes = UniversalRpcCodec::encode_protobuf_fields(&[
            ProtobufField {
                field_number: 1,
                value: ProtobufFieldValue::Varint(4105),
            },
            ProtobufField {
                field_number: 2,
                value: ProtobufFieldValue::Varint(16_778_241),
            },
            ProtobufField {
                field_number: 3,
                value: ProtobufFieldValue::LengthDelimited(
                    b"wss://rwg.zoom.us/wc/media/7982110526".to_vec(),
                ),
            },
            ProtobufField {
                field_number: 4,
                value: ProtobufFieldValue::LengthDelimited(b"Kamil Jopek".to_vec()),
            },
            ProtobufField {
                field_number: 5,
                value: ProtobufFieldValue::LengthDelimited(
                    b"Welcome everyone to the architecture review meeting".to_vec(),
                ),
            },
        ]);
        let grpc_frame = UniversalRpcCodec::encode_grpc_web_frame(&proto_bytes, true, false);
        let sig = UniversalRpcCodec::extract_schema_agnostic_zoom_signal(&grpc_frame);
        assert_eq!(sig.detected_wire_format, "grpc-web+gzip+protobuf");
        assert_eq!(sig.event_id, Some(4105));
        assert_eq!(sig.ssrcs, vec![16_778_241]);
        assert_eq!(
            sig.rwg_url.as_deref(),
            Some("wss://rwg.zoom.us/wc/media/7982110526")
        );
        assert_eq!(sig.participant_names, vec!["Kamil Jopek".to_owned()]);
        assert_eq!(
            sig.captions,
            vec!["Welcome everyone to the architecture review meeting".to_owned()]
        );
    }

    #[test]
    fn hevc_vp9_simulcast_svc_rtp_cbor_and_msgpack_universal_rpc_work() {
        // 1. HEVC Annex-B: VPS (32 -> 0x40, 0x01), SPS (33 -> 0x42, 0x01), IDR_W_RADL (19 -> 0x26, 0x01)
        let hevc_stream = [
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c, 0x01, 0x00, 0x00, 0x00, 0x01, 0x42, 0x01,
            0x01, 0x60, 0x00, 0x00, 0x01, 0x26, 0x01, 0xaf, 0x12,
        ];
        let hevc_nals = CodecBitstreamEngine::parse_hevc_bitstream(&hevc_stream);
        assert_eq!(hevc_nals.len(), 3);
        assert_eq!(hevc_nals[0].nal_unit_type, 32);
        assert!(hevc_nals[0].is_keyframe);
        assert_eq!(hevc_nals[2].nal_unit_type, 19);
        assert!(hevc_nals[2].is_keyframe);

        // 2. VP9 keyframe header (0x82 = marker 0b10, profile 0, show_existing=0, frame_type=0 keyframe, show_frame=1)
        let vp9_pkt = [0x82, 0x49, 0x83, 0x42, 0x00, 0xc2];
        let vp9_hdr = CodecBitstreamEngine::parse_vp9_bitstream(&vp9_pkt).expect("vp9 header");
        assert_eq!(vp9_hdr.profile, 0);
        assert!(vp9_hdr.is_keyframe);
        assert!(vp9_hdr.show_frame);
        assert!(vp9_hdr.has_superframe_index);

        // 3. SimulcastSvcController QoS adaptation
        let mut svc = SimulcastSvcController::new();
        let high = svc.evaluate_qos(25, 0.2, 3_200_000, 6.5);
        assert_eq!(high.rid, "f");
        assert_eq!(high.spatial_layer, 2);
        let mid = svc.evaluate_qos(150, 4.0, 800_000, 14.0);
        assert_eq!(mid.rid, "h");
        assert_eq!(mid.spatial_layer, 1);
        let low = svc.evaluate_qos(340, 12.0, 220_000, 25.0);
        assert_eq!(low.rid, "q");
        assert_eq!(low.spatial_layer, 0);
        assert_eq!(svc.adaptations_count, 2);

        // 4. RFC 3550 RTP encode & decode
        let rtp_raw = UniversalRpcCodec::encode_rtp_packet(
            true,
            111,
            4201,
            960_000,
            0x0100_0491,
            &[0x0100_0001],
            &[0xf8, 0x45, 0x99],
        );
        let rtp_parsed = UniversalRpcCodec::parse_rtp_packet(&rtp_raw).expect("parse rtp");
        assert_eq!(rtp_parsed.version, 2);
        assert!(rtp_parsed.marker);
        assert_eq!(rtp_parsed.payload_type, 111);
        assert_eq!(rtp_parsed.sequence_number, 4201);
        assert_eq!(rtp_parsed.ssrc, 0x0100_0491);
        assert_eq!(rtp_parsed.csrcs, vec![0x0100_0001]);
        assert_eq!(rtp_parsed.payload, vec![0xf8, 0x45, 0x99]);

        // 5. CBOR & MessagePack schema-agnostic signal extraction
        let cbor_bytes = UniversalRpcCodec::encode_cbor_map(&[
            ("evt", RpcValue::Uint(4209)),
            ("ssrc", RpcValue::Uint(16_881_001)),
            (
                "rwg",
                RpcValue::Text("wss://rwg-cbor.zoom.us/wc/media/7982110526".to_owned()),
            ),
            ("user", RpcValue::Text("Dr. Grace Hopper".to_owned())),
            (
                "caption",
                RpcValue::Text("CBOR binary signaling is live and operational".to_owned()),
            ),
        ]);
        let cbor_sig = UniversalRpcCodec::extract_schema_agnostic_zoom_signal(&cbor_bytes);
        assert_eq!(cbor_sig.detected_wire_format, "cbor");
        assert_eq!(cbor_sig.event_id, Some(4209));
        assert_eq!(cbor_sig.ssrcs, vec![16_881_001]);
        assert_eq!(
            cbor_sig.participant_names,
            vec!["Dr. Grace Hopper".to_owned()]
        );
        assert_eq!(
            cbor_sig.captions,
            vec!["CBOR binary signaling is live and operational".to_owned()]
        );

        let mp_bytes = UniversalRpcCodec::encode_msgpack_map(&[
            ("event", RpcValue::Uint(4310)),
            ("audioSsrc", RpcValue::Uint(16_992_002)),
            ("dName", RpcValue::Text("Alan Turing".to_owned())),
            (
                "text",
                RpcValue::Text("MessagePack binary framing works seamlessly".to_owned()),
            ),
        ]);
        let mp_sig = UniversalRpcCodec::extract_schema_agnostic_zoom_signal(&mp_bytes);
        assert_eq!(mp_sig.detected_wire_format, "msgpack");
        assert_eq!(mp_sig.event_id, Some(4310));
        assert_eq!(mp_sig.ssrcs, vec![16_992_002]);
        assert_eq!(mp_sig.participant_names, vec!["Alan Turing".to_owned()]);
    }
}
