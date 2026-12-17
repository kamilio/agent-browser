use rquickjs::{Array, Ctx, Exception, Object, Result, TypedArray};
use std::{collections::HashMap, sync::OnceLock};
use terminal_png_rust::{font::Font, raster::rasterize_glyph};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn text<'js>(
    ctx: Ctx<'js>,
    text: String,
    css: String,
    paint: bool,
) -> Result<Object<'js>> {
    static FONTS: OnceLock<[Font<'static>; 15]> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        std::array::from_fn(|i| {
            Font::new(pdf_ast_rust::FONT_DATA[i]).expect("bundled TrueType font")
        })
    });
    let css = agent_browser_layout::parse_css_font_shorthand(&css).unwrap_or_else(|| {
        agent_browser_layout::parse_css_font_shorthand("10px sans-serif").unwrap()
    });
    let size = css
        .font_size
        .strip_suffix("px")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.)
        .unwrap_or(10.);
    let bold =
        css.font_weight.parse::<u16>().is_ok_and(|w| w >= 600) || css.font_weight == "bolder";
    let primary = pdf_ast_rust::builtin_font(&css.font_family, bold, css.font_style != "normal")
        .unwrap_or(usize::from(bold) + 2 * usize::from(css.font_style != "normal"));
    let glyphs = Array::new(ctx.clone())?;
    let mut bitmaps = HashMap::<(usize, u16), Object<'js>>::new();
    let mut advance = 0.;
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let error = |e: &str| Exception::throw_message(&ctx, e);
    let text: String = text
        .chars()
        .map(|ch| {
            if matches!(ch, '\t' | '\n' | '\r' | '\x0c') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let bidi = unicode_bidi::BidiInfo::new(&text, Some(unicode_bidi::Level::ltr()));
    for paragraph in &bidi.paragraphs {
        let (_, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
        for range in runs {
            let rtl = bidi.levels[range.start].is_rtl();
            let mut segments: Vec<(usize, usize, usize)> = Vec::new();
            for (offset, cluster) in text[range.clone()].grapheme_indices(true) {
                let start = range.start + offset;
                let end = start + cluster.len();
                let face = [primary, 8, 9, 11]
                    .into_iter()
                    .find(|&i| {
                        cluster
                            .chars()
                            .all(|ch| fonts[i].glyph_index(ch as u32) != 0)
                    })
                    .unwrap_or(primary);
                if let Some(last) = segments.last_mut().filter(|last| last.2 == face) {
                    last.1 = end;
                } else {
                    segments.push((start, end, face));
                }
            }
            if rtl {
                segments.reverse();
            }
            for (start, end, face) in segments {
                let font = &fonts[face];
                let scale = size / f64::from(font.units_per_em());
                let shaping_face = rustybuzz::Face::from_slice(pdf_ast_rust::FONT_DATA[face], 0)
                    .expect("bundled shaping font");
                let mut buffer = rustybuzz::UnicodeBuffer::new();
                buffer.push_str(&text[start..end]);
                buffer.set_direction(if rtl {
                    rustybuzz::Direction::RightToLeft
                } else {
                    rustybuzz::Direction::LeftToRight
                });
                buffer.guess_segment_properties();
                let shaped = rustybuzz::shape(&shaping_face, &[], buffer);
                for (info, position) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                    let glyph = info.glyph_id as u16;
                    let glyph_x = advance + f64::from(position.x_offset) * scale;
                    let glyph_y = -f64::from(position.y_offset) * scale;
                    let outline = font.outline(glyph).map_err(error)?;
                    for p in outline.iter().flatten() {
                        let x = glyph_x + p.x * scale;
                        let y = glyph_y - p.y * scale;
                        bounds[0] = bounds[0].min(x);
                        bounds[1] = bounds[1].min(y);
                        bounds[2] = bounds[2].max(x);
                        bounds[3] = bounds[3].max(y);
                    }
                    if paint && !outline.is_empty() {
                        let bitmap = if let Some(bitmap) = bitmaps.get(&(face, glyph)) {
                            bitmap.clone()
                        } else {
                            let bitmap = rasterize_glyph(font, glyph, size).map_err(error)?;
                            let object = Object::new(ctx.clone())?;
                            object.set("left", bitmap.left)?;
                            object.set("top", bitmap.top)?;
                            object.set("width", bitmap.image.width)?;
                            object.set("height", bitmap.image.height)?;
                            let alpha: Vec<u8> =
                                bitmap.image.rgba.chunks_exact(4).map(|p| p[3]).collect();
                            object.set("mask", TypedArray::<u8>::new(ctx.clone(), alpha)?)?;
                            bitmaps.insert((face, glyph), object.clone());
                            object
                        };
                        let positioned = Array::new(ctx.clone())?;
                        positioned.set(0, glyph_x)?;
                        positioned.set(1, glyph_y)?;
                        positioned.set(2, bitmap)?;
                        glyphs.set(glyphs.len(), positioned)?;
                    }
                    advance += f64::from(position.x_advance) * scale;
                }
            }
        }
    }
    if !bounds[0].is_finite() {
        bounds = [0.; 4];
    }
    let font = &fonts[primary];
    let scale = size / f64::from(font.units_per_em());
    let result = Object::new(ctx)?;
    result.set("width", advance)?;
    result.set("left", bounds[0])?;
    result.set("top", bounds[1])?;
    result.set("right", bounds[2])?;
    result.set("bottom", bounds[3])?;
    result.set("ascent", f64::from(font.ascent()) * scale)?;
    result.set("descent", -f64::from(font.descent()) * scale)?;
    if paint {
        result.set("glyphs", glyphs)?;
    }
    Ok(result)
}
