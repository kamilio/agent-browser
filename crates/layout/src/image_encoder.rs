/// Serialize a canvas backing store. JPEG's missing alpha channel composites
/// onto black; PNG retains the canvas's unpremultiplied RGBA samples.
pub fn encode_canvas_image(
    width: u32,
    height: u32,
    rgba: &[u8],
    jpeg: bool,
    quality: Option<f64>,
) -> Result<Vec<u8>, String> {
    let size = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if width == 0 || height == 0 || size != Some(rgba.len()) {
        return Err("Invalid canvas image dimensions".into());
    }
    let mut bytes = Vec::new();
    if jpeg {
        let width = u16::try_from(width).map_err(|_| "Canvas exceeds JPEG width")?;
        let height = u16::try_from(height).map_err(|_| "Canvas exceeds JPEG height")?;
        let quality = quality.filter(|q| (0.0..=1.0).contains(q)).unwrap_or(0.92);
        let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
        for pixel in rgba.chunks_exact(4) {
            for &channel in &pixel[..3] {
                rgb.push(((u32::from(channel) * u32::from(pixel[3]) + 127) / 255) as u8);
            }
        }
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, (quality * 100.0).round() as u8);
        encoder.set_density(jpeg_encoder::Density::Inch { x: 96, y: 96 });
        encoder
            .encode(&rgb, width, height, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| e.to_string())?;
    } else {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: 3780,
            yppu: 3780,
            unit: png::Unit::Meter,
        }));
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(bytes)
}
