use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::box_model::{LayoutTree, Rect};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32, bg: [u8; 4]) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            pixels: vec![bg; count],
        }
    }

    pub fn get_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        self.pixels.get(idx).copied()
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x >= self.width || y >= self.height || rgba[3] == 0 {
            return;
        }
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        if rgba[3] == 255 || self.pixels[idx][3] == 0 {
            self.pixels[idx] = rgba;
        } else if self.pixels[idx][3] != 255 {
            let dst = self.pixels[idx];
            // Source-over in a framebuffer that stores unpremultiplied RGBA.
            let src_weight = u32::from(rgba[3]) * 255;
            let dst_weight = u32::from(dst[3]) * (255 - u32::from(rgba[3]));
            let sum = src_weight + dst_weight;
            for i in 0..3 {
                self.pixels[idx][i] = ((u32::from(rgba[i]) * src_weight
                    + u32::from(dst[i]) * dst_weight)
                    / sum) as u8;
            }
            self.pixels[idx][3] = ((sum + 127) / 255) as u8;
        } else {
            let dst = self.pixels[idx];
            let alpha = u16::from(rgba[3]);
            let inv = 255 - alpha;
            let r = ((u16::from(rgba[0]) * alpha + u16::from(dst[0]) * inv) / 255) as u8;
            let g = ((u16::from(rgba[1]) * alpha + u16::from(dst[1]) * inv) / 255) as u8;
            let b = ((u16::from(rgba[2]) * alpha + u16::from(dst[2]) * inv) / 255) as u8;
            self.pixels[idx] = [r, g, b, 255];
        }
    }

    pub fn blit_scaled(&mut self, source: &Framebuffer, src_rect: Rect, dst_rect: Rect) {
        self.blit_rgba(
            &source.pixels,
            source.width,
            source.height,
            src_rect,
            dst_rect,
        );
    }

    fn blit_rgba(
        &mut self,
        pixels: &[[u8; 4]],
        width: u32,
        height: u32,
        src_rect: Rect,
        dst_rect: Rect,
    ) {
        if width == 0
            || height == 0
            || src_rect.width <= 0.0
            || src_rect.height <= 0.0
            || dst_rect.width <= 0.0
            || dst_rect.height <= 0.0
        {
            return;
        }
        let x0 = (dst_rect.x.max(0.0) as u32).min(self.width);
        let y0 = (dst_rect.y.max(0.0) as u32).min(self.height);
        let x1 = (dst_rect.right().max(0.0).ceil() as u32).min(self.width);
        let y1 = (dst_rect.bottom().max(0.0).ceil() as u32).min(self.height);
        let sx = src_rect.x - dst_rect.x + x0 as f32;
        let sy = src_rect.y - dst_rect.y + y0 as f32;
        if src_rect.width == dst_rect.width
            && src_rect.height == dst_rect.height
            && sx.fract() == 0.0
            && sy.fract() == 0.0
            && sx >= 0.0
            && sy >= 0.0
            && sx + (x1 - x0) as f32 <= width as f32
            && sy + (y1 - y0) as f32 <= height as f32
            && pixels.len() >= width as usize * height as usize
        {
            // Most canvas frames already match their CSS size. Copy opaque rows
            // directly, retaining source-over blending for transparent pixels.
            for y in y0..y1 {
                let start = (sy as usize + (y - y0) as usize) * width as usize + sx as usize;
                let row = &pixels[start..start + (x1 - x0) as usize];
                let alpha = u32::from_ne_bytes([0, 0, 0, 255]);
                if row
                    .iter()
                    .fold(u32::MAX, |a, &pixel| a & u32::from_ne_bytes(pixel))
                    & alpha
                    == alpha
                {
                    let dest = y as usize * self.width as usize + x0 as usize;
                    self.pixels[dest..dest + row.len()].copy_from_slice(row);
                } else {
                    for (x, &pixel) in row.iter().enumerate() {
                        self.set_pixel(x0 + x as u32, y, pixel);
                    }
                }
            }
            return;
        }
        for y in y0..y1 {
            let rel_y = ((y as f32 + 0.5) - dst_rect.y) / dst_rect.height;
            let src_y = (src_rect.y + rel_y * src_rect.height).floor() as i32;
            if src_y < 0 || (src_y as u32) >= height {
                continue;
            }
            for x in x0..x1 {
                let rel_x = ((x as f32 + 0.5) - dst_rect.x) / dst_rect.width;
                let src_x = (src_rect.x + rel_x * src_rect.width).floor() as i32;
                if src_x < 0 || (src_x as u32) >= width {
                    continue;
                }
                if let Some(rgba) = pixels
                    .get(src_y as usize * width as usize + src_x as usize)
                    .copied()
                {
                    self.set_pixel(x, y, rgba);
                }
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: f32, rgba: [u8; 4]) {
        if radius <= 0.5 {
            self.fill_rect(rect, rgba);
            return;
        }
        if rgba[3] == 0 || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let r = radius.min(rect.width * 0.5).min(rect.height * 0.5);
        let x0 = (rect.x.max(0.0) as u32).min(self.width);
        let y0 = (rect.y.max(0.0) as u32).min(self.height);
        let x1 = (rect.right().max(0.0).ceil() as u32).min(self.width);
        let y1 = (rect.bottom().max(0.0).ceil() as u32).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let px = (x as f32) + 0.5;
                let py = (y as f32) + 0.5;
                let cx = if px < rect.x + r {
                    Some(rect.x + r)
                } else if px > rect.right() - r {
                    Some(rect.right() - r)
                } else {
                    None
                };
                let cy = if py < rect.y + r {
                    Some(rect.y + r)
                } else if py > rect.bottom() - r {
                    Some(rect.bottom() - r)
                } else {
                    None
                };
                if let (Some(ccx), Some(ccy)) = (cx, cy) {
                    let dx = px - ccx;
                    let dy = py - ccy;
                    if dx * dx + dy * dy > r * r {
                        continue;
                    }
                }
                self.set_pixel(x, y, rgba);
            }
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, rgba: [u8; 4]) {
        if rgba[3] == 0 || rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let x0 = (rect.x.max(0.0) as u32).min(self.width);
        let y0 = (rect.y.max(0.0) as u32).min(self.height);
        let x1 = (rect.right().max(0.0).ceil() as u32).min(self.width);
        let y1 = (rect.bottom().max(0.0).ceil() as u32).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                self.set_pixel(x, y, rgba);
            }
        }
    }

    pub fn stroke_rect(&mut self, rect: Rect, rgba: [u8; 4]) {
        if rgba[3] == 0 || rect.width < 2.0 || rect.height < 2.0 {
            return;
        }
        let x0 = (rect.x.max(0.0) as u32).min(self.width.saturating_sub(1));
        let y0 = (rect.y.max(0.0) as u32).min(self.height.saturating_sub(1));
        let x1 = (rect.right().max(0.0) as u32).min(self.width.saturating_sub(1));
        let y1 = (rect.bottom().max(0.0) as u32).min(self.height.saturating_sub(1));
        for x in x0..=x1 {
            self.set_pixel(x, y0, rgba);
            self.set_pixel(x, y1, rgba);
        }
        for y in y0..=y1 {
            self.set_pixel(x0, y, rgba);
            self.set_pixel(x1, y, rgba);
        }
    }

    pub fn draw_text(&mut self, x: u32, y: u32, text: &str, rgba: [u8; 4]) {
        self.draw_text_weighted(x, y, text, rgba, false);
    }

    pub fn draw_text_weighted(
        &mut self,
        mut x: u32,
        y: u32,
        text: &str,
        rgba: [u8; 4],
        bold: bool,
    ) {
        for ch in text.chars() {
            if x + 6 >= self.width {
                break;
            }
            let glyph = bitmap_glyph(ch, bold);
            for (row_idx, &row_bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (row_bits & (1 << (4 - col_idx))) != 0 {
                        self.set_pixel(x + col_idx, y + (row_idx as u32), rgba);
                    }
                }
            }
            x += 6;
        }
    }

    pub fn to_png(&self) -> Vec<u8> {
        self.to_png_with_dimensions(self.width, self.height)
    }

    pub fn to_png_with_dimensions(&self, target_width: u32, target_height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']);

        fn crc32_png(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in chunk_type.iter().chain(data.iter()) {
                crc ^= b as u32;
                for _ in 0..8 {
                    if (crc & 1) != 0 {
                        crc = (crc >> 1) ^ 0xEDB8_8320;
                    } else {
                        crc >>= 1;
                    }
                }
            }
            !crc
        }

        fn write_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(chunk_type);
            out.extend_from_slice(data);
            out.extend_from_slice(&crc32_png(chunk_type, data).to_be_bytes());
        }

        let tw = target_width.max(1);
        let th = target_height.max(1);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&tw.to_be_bytes());
        ihdr.extend_from_slice(&th.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // color type RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        write_chunk(&mut out, b"IHDR", &ihdr);

        let src_w = self.width.max(1);
        let src_h = self.height.max(1);
        let row_bytes = (tw as usize) * 4 + 1;
        let mut raw_scanlines = Vec::with_capacity(row_bytes * (th as usize));
        for y in 0..th {
            raw_scanlines.push(0); // filter type None
            let sy = ((y * src_h) / th).min(src_h - 1) as usize;
            let row_start = sy * (src_w as usize);
            if tw == src_w
                && let Some(row) = self.pixels.get(row_start..row_start + src_w as usize)
            {
                raw_scanlines.extend_from_slice(row.as_flattened());
                continue;
            }
            for x in 0..tw {
                let sx = ((x * src_w) / tw).min(src_w - 1) as usize;
                if let Some(px) = self.pixels.get(row_start + sx) {
                    raw_scanlines.extend_from_slice(px);
                } else {
                    raw_scanlines.extend_from_slice(&[255, 255, 255, 255]);
                }
            }
        }

        let mut zlib = Vec::with_capacity(raw_scanlines.len() / 16 + 128);
        zlib.push(0x78);
        zlib.push(0x01);
        let mut bit_buf = 0u32;
        let mut bit_cnt = 0u8;
        let mut push_bits_lsb = |val: u32, count: u8, out: &mut Vec<u8>| {
            bit_buf |= (val & ((1u32 << count) - 1)) << bit_cnt;
            bit_cnt += count;
            while bit_cnt >= 8 {
                out.push((bit_buf & 0xff) as u8);
                bit_buf >>= 8;
                bit_cnt -= 8;
            }
        };
        // BFINAL = 1, BTYPE = 01 (Fixed Huffman)
        push_bits_lsb(1, 1, &mut zlib);
        push_bits_lsb(0b01, 2, &mut zlib);
        let mut push_huff_msb = |code: u32, count: u8, out: &mut Vec<u8>| {
            for b in (0..count).rev() {
                push_bits_lsb((code >> b) & 1, 1, out);
            }
        };
        let mut i = 0usize;
        let n = raw_scanlines.len();
        while i < n {
            if i >= 4 && i + 258 <= n && raw_scanlines[i..i + 258] == raw_scanlines[i - 4..i + 254]
            {
                push_huff_msb(0xC5, 8, &mut zlib); // sym 285 = len 258
                push_huff_msb(3, 5, &mut zlib); // dist sym 3 = dist 4
                i += 258;
            } else if i >= 4
                && i + 10 <= n
                && raw_scanlines[i..i + 10] == raw_scanlines[i - 4..i + 6]
            {
                push_huff_msb(8, 7, &mut zlib); // sym 264 = len 10
                push_huff_msb(3, 5, &mut zlib); // dist sym 3 = dist 4
                i += 10;
            } else if i >= 4 && i + 4 <= n && raw_scanlines[i..i + 4] == raw_scanlines[i - 4..i] {
                push_huff_msb(2, 7, &mut zlib); // sym 258 = len 4
                push_huff_msb(3, 5, &mut zlib); // dist sym 3 = dist 4
                i += 4;
            } else {
                let lit = u32::from(raw_scanlines[i]);
                if lit <= 143 {
                    push_huff_msb(0x30 + lit, 8, &mut zlib);
                } else {
                    push_huff_msb(0x190 + (lit - 144), 9, &mut zlib);
                }
                i += 1;
            }
        }
        push_huff_msb(0, 7, &mut zlib); // sym 256 = end of block
        if bit_cnt > 0 {
            zlib.push((bit_buf & 0xff) as u8);
        }
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in &raw_scanlines {
            s1 = (s1 + (b as u32)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        let adler = (s2 << 16) | s1;
        zlib.extend_from_slice(&adler.to_be_bytes());
        write_chunk(&mut out, b"IDAT", &zlib);
        write_chunk(&mut out, b"IEND", &[]);
        out
    }

    /// Encode a standard baseline JPEG, compositing alpha onto a white background.
    pub fn to_jpeg_with_dimensions(&self, target_width: u32, target_height: u32) -> Vec<u8> {
        let width = target_width.clamp(1, 8192) as u16;
        let height = target_height.clamp(1, 8192) as u16;
        let src_width = self.width.max(1);
        let src_height = self.height.max(1);
        let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
        for y in 0..u32::from(height) {
            let sy = (u64::from(y) * u64::from(src_height) / u64::from(height)) as usize;
            for x in 0..u32::from(width) {
                let sx = (u64::from(x) * u64::from(src_width) / u64::from(width)) as usize;
                let pixel = self
                    .pixels
                    .get(sy * src_width as usize + sx)
                    .copied()
                    .unwrap_or([255; 4]);
                let alpha = u32::from(pixel[3]);
                for channel in &pixel[..3] {
                    rgb.push(
                        ((u32::from(*channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8,
                    );
                }
            }
        }
        let mut bytes = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 85);
        // Preserve colored text and thin UI lines without chroma subsampling.
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
        encoder
            .encode(&rgb, width, height, jpeg_encoder::ColorType::Rgb)
            .expect("bounded RGB dimensions and a Vec output are valid JPEG inputs");
        bytes
    }

    pub fn to_bmp(&self) -> Vec<u8> {
        let row_bytes = self.width * 4;
        let pixel_data_size = row_bytes * self.height;
        let file_size = 54 + pixel_data_size;
        let mut out = Vec::with_capacity(file_size as usize);

        // BMP File Header (14 bytes)
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());

        // BITMAPINFOHEADER (40 bytes, top-down via negative height)
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(self.width as i32).to_le_bytes());
        out.extend_from_slice(&(-(self.height as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // 32 bpp BGRA
        out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out.extend_from_slice(&pixel_data_size.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());

        for &[r, g, b, a] in &self.pixels {
            out.extend_from_slice(&[b, g, r, a]);
        }
        out
    }
}

pub fn render_page_to_framebuffer(tree: &DocumentTree, layout: &LayoutTree) -> Framebuffer {
    let w = (layout.viewport_width.max(1.0) as u32).min(2048);
    let h = (layout.viewport_height.max(1.0) as u32).min(2048);
    let mut canvas_bg = [255, 255, 255, 255];
    for tag in ["html", "body"] {
        if let Ok(ids) =
            agent_browser_dom::DocumentQueries::get_elements_by_tag_name(tree, tree.root(), tag)
            && let Some(&id) = ids.first()
            && let Some(style) = layout.style_of(id)
        {
            let bg = parse_rgba(&style.background_color);
            if bg[3] > 0 {
                canvas_bg = bg;
            }
        }
    }
    let mut fb = Framebuffer::new(w, h, canvas_bg);
    for &id in layout.paint_order() {
        paint_node(tree, layout, id, &mut fb);
    }
    fb
}

fn paint_node(tree: &DocumentTree, layout: &LayoutTree, node_id: NodeId, fb: &mut Framebuffer) {
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    if node.kind == NodeKind::Element {
        if !layout.is_visible(node_id) {
            return;
        }
        let rect = layout.paint_rect_of(node_id);
        if let Some(style) = layout.style_of(node_id) {
            if let Some(outline_spec) =
                crate::parse_css_outline_from_properties(style.properties.ordinary(), &style.color)
                && outline_spec.width > 0.0
                && outline_spec.color[3] > 0
            {
                let expand = outline_spec.offset + outline_spec.width;
                fb.stroke_rect(
                    Rect {
                        x: rect.x - expand,
                        y: rect.y - expand,
                        width: rect.width + expand * 2.0,
                        height: rect.height + expand * 2.0,
                    },
                    outline_spec.color,
                );
            }
            let bg = parse_rgba(&style.background_color);
            if bg[3] > 0 {
                let radius = style
                    .properties
                    .get("border-radius")
                    .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
                    .unwrap_or(0.0);
                fb.fill_rounded_rect(rect, radius, bg);
            }
            if let Some(bg_img) = style.properties.get("background-image") {
                if let Some(data_url) = crate::parse_background_image_url(bg_img) {
                    if data_url.starts_with("data:")
                        && let Ok(decoded) = crate::image_decoder::decode_data_url_image(&data_url)
                    {
                        let (offset_x, offset_y) = style
                            .properties
                            .get("background-position")
                            .and_then(|pos| {
                                crate::parse_background_position(
                                    pos,
                                    rect.width,
                                    rect.height,
                                    decoded.width as f32,
                                    decoded.height as f32,
                                )
                            })
                            .unwrap_or((0.0, 0.0));
                        let dst_w = (decoded.width as f32).min((rect.width - offset_x).max(0.0));
                        let dst_h = (decoded.height as f32).min((rect.height - offset_y).max(0.0));
                        if dst_w > 0.0 && dst_h > 0.0 {
                            let src_w = if decoded.width > 0 {
                                dst_w * (decoded.framebuffer.width as f32 / decoded.width as f32)
                            } else {
                                dst_w
                            };
                            let src_h = if decoded.height > 0 {
                                dst_h * (decoded.framebuffer.height as f32 / decoded.height as f32)
                            } else {
                                dst_h
                            };
                            fb.blit_scaled(
                                &decoded.framebuffer,
                                Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: src_w,
                                    height: src_h,
                                },
                                Rect {
                                    x: rect.x + offset_x,
                                    y: rect.y + offset_y,
                                    width: dst_w,
                                    height: dst_h,
                                },
                            );
                        }
                    }
                } else if let Some(grad) = crate::parse_css_gradient(bg_img) {
                    let x0 = (rect.x.max(0.0) as u32).min(fb.width);
                    let y0 = (rect.y.max(0.0) as u32).min(fb.height);
                    let x1 = (rect.right().max(0.0).ceil() as u32).min(fb.width);
                    let y1 = (rect.bottom().max(0.0).ceil() as u32).min(fb.height);
                    for py in y0..y1 {
                        let ny = ((py as f32 + 0.5) - rect.y) / rect.height.max(1.0);
                        for px in x0..x1 {
                            let nx = ((px as f32 + 0.5) - rect.x) / rect.width.max(1.0);
                            let t = if (grad.angle_deg - 90.0).abs() < 45.0 {
                                nx
                            } else {
                                ny
                            };
                            fb.set_pixel(px, py, crate::sample_linear_gradient(&grad, t));
                        }
                    }
                }
            }
            let mut last_border_color = None;
            let mut border_rgba = [0; 4];
            for (property, border_rect) in [
                (
                    "border-top-color",
                    Rect {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: style.border.top,
                    },
                ),
                (
                    "border-bottom-color",
                    Rect {
                        x: rect.x,
                        y: (rect.bottom() - style.border.bottom).max(rect.y),
                        width: rect.width,
                        height: style.border.bottom,
                    },
                ),
                (
                    "border-left-color",
                    Rect {
                        x: rect.x,
                        y: rect.y,
                        width: style.border.left,
                        height: rect.height,
                    },
                ),
                (
                    "border-right-color",
                    Rect {
                        x: (rect.right() - style.border.right).max(rect.x),
                        y: rect.y,
                        width: style.border.right,
                        height: rect.height,
                    },
                ),
            ] {
                if border_rect.width <= 0. || border_rect.height <= 0. {
                    continue;
                }
                let color = style
                    .properties
                    .get(property)
                    .map(String::as_str)
                    .filter(|color| *color != "currentcolor")
                    .unwrap_or(&style.color);
                if last_border_color != Some(color) {
                    // Side colors are already computed; currentColor uses the
                    // element's final computed text color.
                    border_rgba = parse_rgba(color);
                    last_border_color = Some(color);
                }
                if border_rgba[3] > 0 {
                    fb.fill_rect(border_rect, border_rgba);
                }
            }
            if node.tag_name == "svg" {
                crate::svg::rasterize_svg_subtree(tree, node_id, rect, fb);
                return;
            }
            if node.tag_name == "img"
                && let Some(src_attr) = node.get_attribute("src")
                && src_attr.starts_with("data:")
                && let Ok(decoded) = crate::image_decoder::decode_data_url_image(src_attr)
            {
                fb.blit_scaled(
                    &decoded.framebuffer,
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        width: decoded.framebuffer.width as f32,
                        height: decoded.framebuffer.height as f32,
                    },
                    rect,
                );
            }
            if node.tag_name == "canvas"
                && let Some(bitmap) = tree.canvas_bitmap(node.id)
            {
                if !bitmap.pixels.is_empty() {
                    fb.blit_rgba(
                        &bitmap.pixels,
                        bitmap.width,
                        bitmap.height,
                        Rect {
                            x: 0.0,
                            y: 0.0,
                            width: bitmap.width as f32,
                            height: bitmap.height as f32,
                        },
                        rect,
                    );
                }
            } else if node.tag_name == "canvas"
                && let Some(ops_raw) = node.get_attribute("data-canvas-ops")
            {
                let attr_w = node
                    .get_attribute("width")
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|&v| v > 0.0)
                    .unwrap_or(rect.width.max(1.0));
                let attr_h = node
                    .get_attribute("height")
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|&v| v > 0.0)
                    .unwrap_or(rect.height.max(1.0));
                let scale_x = if rect.width > 0.0 {
                    rect.width / attr_w
                } else {
                    1.0
                };
                let scale_y = if rect.height > 0.0 {
                    rect.height / attr_h
                } else {
                    1.0
                };
                // A partial clear reveals the page underneath the canvas. Preserve
                // only its visible rows, and only when a clear will be replayed.
                let x0 = (rect.x as u32).min(fb.width) as usize;
                let y0 = (rect.y as u32).min(fb.height) as usize;
                let x1 = (rect.right().ceil() as u32).min(fb.width) as usize;
                let y1 = (rect.bottom().ceil() as u32).min(fb.height) as usize;
                let stride = fb.width as usize;
                let background = ops_raw.contains("clearRect|").then(|| {
                    (y0..y1)
                        .flat_map(|y| fb.pixels[y * stride + x0..y * stride + x1].iter().copied())
                        .collect::<Vec<_>>()
                });
                for entry in ops_raw.split(';') {
                    let parts: Vec<&str> = entry.split('|').collect();
                    if parts.len() == 6
                        && (parts[0] == "fillRect"
                            || parts[0] == "webglQuad"
                            || parts[0] == "strokeRect")
                    {
                        let cx = parts[1].parse::<f32>().unwrap_or(0.0) * scale_x;
                        let cy = parts[2].parse::<f32>().unwrap_or(0.0) * scale_y;
                        let cw = parts[3].parse::<f32>().unwrap_or(0.0) * scale_x;
                        let ch = parts[4].parse::<f32>().unwrap_or(0.0) * scale_y;
                        let rgba = parse_rgba(&crate::style::normalize_css_color(parts[5]));
                        let target_rect = Rect {
                            x: rect.x + cx,
                            y: rect.y + cy,
                            width: cw,
                            height: ch,
                        };
                        if parts[0] == "strokeRect" {
                            fb.stroke_rect(target_rect, rgba);
                        } else {
                            fb.fill_rect(target_rect, rgba);
                        }
                    } else if parts.len() == 5 && parts[0] == "clearRect" {
                        if let Some(bg) = &background {
                            let x = parts[1].parse::<f32>().unwrap_or(0.) * scale_x + rect.x;
                            let y = parts[2].parse::<f32>().unwrap_or(0.) * scale_y + rect.y;
                            let right = x + parts[3].parse::<f32>().unwrap_or(0.) * scale_x;
                            let bottom = y + parts[4].parse::<f32>().unwrap_or(0.) * scale_y;
                            let l = (x as usize).clamp(x0, x1);
                            let r = (right.ceil() as usize).clamp(l, x1);
                            for row in (y as usize).max(y0)..(bottom.ceil() as usize).min(y1) {
                                let src = (row - y0) * (x1 - x0) + l - x0;
                                fb.pixels[row * stride + l..row * stride + r]
                                    .copy_from_slice(&bg[src..src + r - l]);
                            }
                        }
                    } else if matches!(parts.len(), 6 | 7) && parts[0] == "drawImage" {
                        let dx = parts[1].parse::<f32>().unwrap_or(0.0);
                        let dy = parts[2].parse::<f32>().unwrap_or(0.0);
                        let dw = parts[3].parse::<f32>().unwrap_or(0.0);
                        let dh = parts[4].parse::<f32>().unwrap_or(0.0);
                        let decoded_url;
                        let data_url = if parts.len() == 7 {
                            decoded_url = parts[5]
                                .replace("%3B", ";")
                                .replace("%7C", "|")
                                .replace("%25", "%");
                            &decoded_url
                        } else {
                            parts[5]
                        };
                        if let Ok(mut decoded) =
                            crate::image_decoder::decode_data_url_image(data_url)
                        {
                            let alpha = parts
                                .get(6)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(1.);
                            if alpha != 1. {
                                for p in &mut decoded.framebuffer.pixels {
                                    p[3] = (f32::from(p[3]) * alpha).round() as u8;
                                }
                            }
                            fb.blit_scaled(
                                &decoded.framebuffer,
                                Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: decoded.framebuffer.width as f32,
                                    height: decoded.framebuffer.height as f32,
                                },
                                Rect {
                                    x: rect.x + dx,
                                    y: rect.y + dy,
                                    width: if dw > 0.0 { dw } else { decoded.width as f32 },
                                    height: if dh > 0.0 { dh } else { decoded.height as f32 },
                                },
                            );
                        }
                    }
                }
            }
            if matches!(
                node.tag_name.as_str(),
                "button" | "input" | "select" | "textarea"
            ) {
                let native_appearance = !style
                    .properties
                    .get("appearance")
                    .is_some_and(|value| value.eq_ignore_ascii_case("none"));
                if native_appearance {
                    fb.stroke_rect(rect, [120, 128, 140, 255]);
                }
                let input_type = node
                    .get_attribute("type")
                    .unwrap_or("text")
                    .to_ascii_lowercase();
                let is_checkable = node.tag_name == "input"
                    && matches!(input_type.as_str(), "checkbox" | "radio");
                if native_appearance
                    && is_checkable
                    && (node.control.checked.unwrap_or(false)
                        || node.get_attribute("checked").is_some())
                {
                    let accent_rgba = style
                        .properties
                        .get("accent-color")
                        .map(|c| parse_rgba(&crate::style::normalize_css_color(c)))
                        .unwrap_or([0, 102, 204, 255]);
                    fb.fill_rect(
                        Rect {
                            x: rect.x + 2.0,
                            y: rect.y + 2.0,
                            width: (rect.width - 4.0).max(2.0),
                            height: (rect.height - 4.0).max(2.0),
                        },
                        accent_rgba,
                    );
                }
                let raw_val = if is_checkable {
                    String::new()
                } else {
                    tree.control_value(node_id).unwrap_or_default()
                };
                if !raw_val.is_empty() {
                    let is_password = node
                        .get_attribute("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("password"));
                    let val = if is_password {
                        "*".repeat(raw_val.chars().count())
                    } else {
                        raw_val
                    };
                    let fg = parse_rgba(&style.color);
                    fb.draw_text_weighted(
                        (rect.x.max(0.0) as u32) + 4,
                        (rect.y.max(0.0) as u32) + 6,
                        &val,
                        fg,
                        style.is_bold(),
                    );
                }
            }
        }
    } else if node.kind.is_text() && !layout.transparent.contains(&node_id) {
        let trimmed = node.data.trim();
        if !trimmed.is_empty() {
            let rect = layout.rect_of(node_id);
            let fg = node
                .parent
                .and_then(|p| layout.style_of(p))
                .map_or([0, 0, 0, 255], |s| parse_rgba(&s.color));
            let bold = node
                .parent
                .and_then(|p| layout.style_of(p))
                .is_some_and(|s| s.is_bold());
            fb.draw_text_weighted(
                rect.x.max(0.0) as u32,
                (rect.y.max(0.0) as u32) + 4,
                trimmed,
                fg,
                bold,
            );
            if let Some(p_style) = node.parent.and_then(|p| layout.style_of(p)) {
                let deco_line = p_style
                    .properties
                    .get("text-decoration-line")
                    .or_else(|| p_style.properties.get("text-decoration"))
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !deco_line.is_empty() && deco_line != "none" {
                    let deco_rgba = p_style
                        .properties
                        .get("text-decoration-color")
                        .map(|c| parse_rgba(&crate::style::normalize_css_color(c)))
                        .unwrap_or(fg);
                    let thickness = p_style
                        .properties
                        .get("text-decoration-thickness")
                        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
                        .unwrap_or(1.0)
                        .clamp(1.0, 8.0);
                    let offset = p_style
                        .properties
                        .get("text-underline-offset")
                        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
                        .unwrap_or(0.0);
                    let text_w = ((trimmed.chars().count() * 6) as f32).min(rect.width.max(6.0));
                    if deco_line.contains("underline") {
                        fb.fill_rect(
                            Rect {
                                x: rect.x,
                                y: rect.y + 12.0 + offset,
                                width: text_w,
                                height: thickness,
                            },
                            deco_rgba,
                        );
                    }
                    if deco_line.contains("overline") {
                        fb.fill_rect(
                            Rect {
                                x: rect.x,
                                y: rect.y + 2.0,
                                width: text_w,
                                height: thickness,
                            },
                            deco_rgba,
                        );
                    }
                    if deco_line.contains("line-through") {
                        fb.fill_rect(
                            Rect {
                                x: rect.x,
                                y: rect.y + 7.0,
                                width: text_w,
                                height: thickness,
                            },
                            deco_rgba,
                        );
                    }
                }
            }
        }
    }
}

pub fn parse_rgba(raw: &str) -> [u8; 4] {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(inner) = s.strip_prefix("rgb(").and_then(|r| r.strip_suffix(')')) {
        let nums: Vec<u8> = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok())
            .collect();
        if nums.len() == 3 {
            return [nums[0], nums[1], nums[2], 255];
        }
    }
    if let Some(inner) = s.strip_prefix("rgba(").and_then(|r| r.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let r = parts[0].parse::<u8>().unwrap_or(0);
            let g = parts[1].parse::<u8>().unwrap_or(0);
            let b = parts[2].parse::<u8>().unwrap_or(0);
            let a_float = parts[3].parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
            return [r, g, b, (a_float * 255.0).round() as u8];
        }
    }
    [0, 0, 0, 0]
}

/// Returns the 5x8 bitmap font rows for `ch` (mirroring `src/bitmap-font.ts`).
/// When `bold` is true (weight 700), widens horizontal strokes via `row | (row >> 1)`.
pub fn bitmap_glyph(ch: char, bold: bool) -> [u8; 8] {
    let base: [u8; 8] = match ch {
        ' ' | '\u{00A0}' => [0, 0, 0, 0, 0, 0, 0, 0],
        '!' => [4, 4, 4, 4, 4, 0, 4, 0],
        '"' => [10, 10, 10, 0, 0, 0, 0, 0],
        '#' => [10, 10, 31, 10, 31, 10, 10, 0],
        '$' => [4, 15, 20, 14, 5, 30, 4, 0],
        '%' => [24, 25, 2, 4, 8, 19, 3, 0],
        '&' => [12, 18, 20, 8, 21, 18, 13, 0],
        '\'' => [4, 4, 8, 0, 0, 0, 0, 0],
        '(' => [2, 4, 8, 8, 8, 4, 2, 0],
        ')' => [8, 4, 2, 2, 2, 4, 8, 0],
        '*' => [0, 4, 21, 14, 21, 4, 0, 0],
        '+' => [0, 4, 4, 31, 4, 4, 0, 0],
        ',' => [0, 0, 0, 0, 0, 4, 4, 8],
        '-' => [0, 0, 0, 31, 0, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0, 4, 0],
        '/' => [1, 2, 2, 4, 8, 8, 16, 0],
        '0' => [14, 17, 19, 21, 25, 17, 14, 0],
        '1' => [4, 12, 4, 4, 4, 4, 14, 0],
        '2' => [14, 17, 1, 2, 4, 8, 31, 0],
        '3' => [30, 1, 1, 14, 1, 1, 30, 0],
        '4' => [2, 6, 10, 18, 31, 2, 2, 0],
        '5' => [31, 16, 16, 30, 1, 1, 30, 0],
        '6' => [6, 8, 16, 30, 17, 17, 14, 0],
        '7' => [31, 1, 2, 4, 8, 8, 8, 0],
        '8' => [14, 17, 17, 14, 17, 17, 14, 0],
        '9' => [14, 17, 17, 15, 1, 2, 12, 0],
        ':' => [0, 4, 4, 0, 4, 4, 0, 0],
        ';' => [0, 4, 4, 0, 4, 4, 8, 0],
        '<' => [2, 4, 8, 16, 8, 4, 2, 0],
        '=' => [0, 0, 31, 0, 31, 0, 0, 0],
        '>' => [8, 4, 2, 1, 2, 4, 8, 0],
        '?' => [14, 17, 1, 2, 4, 0, 4, 0],
        '@' => [14, 17, 23, 21, 23, 16, 14, 0],
        'A' => [14, 17, 17, 31, 17, 17, 17, 0],
        'B' => [30, 17, 17, 30, 17, 17, 30, 0],
        'C' => [14, 17, 16, 16, 16, 17, 14, 0],
        'D' => [30, 17, 17, 17, 17, 17, 30, 0],
        'E' => [31, 16, 16, 30, 16, 16, 31, 0],
        'F' => [31, 16, 16, 30, 16, 16, 16, 0],
        'G' => [14, 17, 16, 23, 17, 17, 15, 0],
        'H' => [17, 17, 17, 31, 17, 17, 17, 0],
        'I' => [14, 4, 4, 4, 4, 4, 14, 0],
        'J' => [7, 2, 2, 2, 2, 18, 12, 0],
        'K' => [17, 18, 20, 24, 20, 18, 17, 0],
        'L' => [16, 16, 16, 16, 16, 16, 31, 0],
        'M' => [17, 27, 21, 21, 17, 17, 17, 0],
        'N' => [17, 25, 21, 19, 17, 17, 17, 0],
        'O' => [14, 17, 17, 17, 17, 17, 14, 0],
        'P' => [30, 17, 17, 30, 16, 16, 16, 0],
        'Q' => [14, 17, 17, 17, 21, 18, 13, 0],
        'R' => [30, 17, 17, 30, 20, 18, 17, 0],
        'S' => [15, 16, 16, 14, 1, 1, 30, 0],
        'T' => [31, 4, 4, 4, 4, 4, 4, 0],
        'U' => [17, 17, 17, 17, 17, 17, 14, 0],
        'V' => [17, 17, 17, 17, 17, 10, 4, 0],
        'W' => [17, 17, 17, 21, 21, 21, 10, 0],
        'X' => [17, 17, 10, 4, 10, 17, 17, 0],
        'Y' => [17, 17, 10, 4, 4, 4, 4, 0],
        'Z' => [31, 1, 2, 4, 8, 16, 31, 0],
        '[' => [14, 8, 8, 8, 8, 8, 14, 0],
        '\\' => [16, 8, 8, 4, 2, 2, 1, 0],
        ']' => [14, 2, 2, 2, 2, 2, 14, 0],
        '^' => [4, 10, 17, 0, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0, 31],
        '`' => [8, 4, 2, 0, 0, 0, 0, 0],
        'a' => [0, 0, 14, 1, 15, 17, 15, 0],
        'b' => [16, 16, 22, 25, 17, 17, 30, 0],
        'c' => [0, 0, 14, 17, 16, 17, 14, 0],
        'd' => [1, 1, 13, 19, 17, 17, 15, 0],
        'e' => [0, 0, 14, 17, 31, 16, 14, 0],
        'f' => [6, 9, 8, 28, 8, 8, 8, 0],
        'g' => [0, 0, 15, 17, 17, 15, 1, 14],
        'h' => [16, 16, 22, 25, 17, 17, 17, 0],
        'i' => [4, 0, 12, 4, 4, 4, 14, 0],
        'j' => [2, 0, 6, 2, 2, 2, 18, 12],
        'k' => [16, 16, 18, 20, 24, 20, 18, 0],
        'l' => [12, 4, 4, 4, 4, 4, 14, 0],
        'm' => [0, 0, 26, 21, 21, 17, 17, 0],
        'n' => [0, 0, 22, 25, 17, 17, 17, 0],
        'o' => [0, 0, 14, 17, 17, 17, 14, 0],
        'p' => [0, 0, 30, 17, 17, 30, 16, 16],
        'q' => [0, 0, 15, 17, 17, 15, 1, 1],
        'r' => [0, 0, 22, 25, 16, 16, 16, 0],
        's' => [0, 0, 15, 16, 14, 1, 30, 0],
        't' => [8, 8, 28, 8, 8, 9, 6, 0],
        'u' => [0, 0, 17, 17, 17, 19, 13, 0],
        'v' => [0, 0, 17, 17, 17, 10, 4, 0],
        'w' => [0, 0, 17, 17, 21, 21, 10, 0],
        'x' => [0, 0, 17, 10, 4, 10, 17, 0],
        'y' => [0, 0, 17, 17, 17, 15, 1, 14],
        'z' => [0, 0, 31, 2, 4, 8, 31, 0],
        '{' => [2, 4, 4, 8, 4, 4, 2, 0],
        '|' => [4, 4, 4, 4, 4, 4, 4, 0],
        '}' => [8, 4, 4, 2, 4, 4, 8, 0],
        '~' => [0, 0, 9, 22, 0, 0, 0, 0],
        _ => [31, 17, 21, 17, 21, 17, 31, 0],
    };
    if bold {
        base.map(|row| row | (row >> 1))
    } else {
        base
    }
}

/// Export painted pages, including SVG/canvas, with bounded raster pagination.
/// Text uses the same glyph renderer as screenshots; this is a raster PDF.
pub fn render_page_to_pdf(tree: &DocumentTree, layout: &LayoutTree) -> Result<Vec<u8>, String> {
    let width = layout.viewport_width.ceil() as usize;
    let height = layout.viewport_height.ceil() as usize;
    if width == 0 || height == 0 || width > 2048 || height > 2048 {
        return Err("PDF viewport exceeds raster limits".into());
    }
    let mut content_height = height as f64;
    let mut lines = Vec::new();
    for &id in layout.paint_order() {
        if !layout.is_visible(id) {
            continue;
        }
        let rect = layout.rect_of(id);
        content_height = content_height.max(f64::from(rect.bottom()));
        if tree.get(id).is_ok_and(|node| node.kind == NodeKind::Text) && rect.height > 0.0 {
            lines.push((f64::from(rect.y), f64::from(rect.bottom())));
        }
    }
    let clips = crate::paginate_document_pdf_clips(width, height, content_height, &lines)?;
    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids = (0..clips.len())
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", clips.len()).into_bytes());
    // CSS pixels are 1/96 inch; PDF coordinates are 1/72 inch.
    let page_width = width as f32 * 0.75;
    let page_height = height as f32 * 0.75;
    for (i, clip) in clips.iter().enumerate() {
        let mut painted = layout.clone();
        painted.transform_for_viewport(
            tree,
            0.0,
            clip.y as f32,
            0.0,
            0.0,
            1.0,
            width as f32,
            clip.height as f32,
        );
        painted.viewport_width = width as f32;
        painted.viewport_height = clip.height as f32;
        let framebuffer = render_page_to_framebuffer(tree, &painted);
        let jpeg = framebuffer.to_jpeg_with_dimensions(width as u32, clip.height as u32);
        let image_height = clip.height as f32 * 0.75;
        let page_id = 3 + i * 3;
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] /Contents {} 0 R /Resources << /XObject << /Im0 {} 0 R >> >> >>", page_id + 1, page_id + 2).into_bytes());
        let content = format!(
            "q {page_width} 0 0 {image_height} 0 {} cm /Im0 Do Q\n",
            page_height - image_height
        );
        objects.push(pdf_stream("", content.as_bytes()));
        objects.push(pdf_stream(&format!("/Type /XObject /Subtype /Image /Width {width} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", clip.height), &jpeg));
    }
    let mut pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    Ok(pdf)
}

fn pdf_stream(dictionary: &str, bytes: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {dictionary} /Length {} >>\nstream\n", bytes.len()).into_bytes();
    object.extend_from_slice(bytes);
    object.extend_from_slice(b"\nendstream");
    object
}
