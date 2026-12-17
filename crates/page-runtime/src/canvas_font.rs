//! Resolve the canvas font at assignment time, including its element-relative units.
use crate::dom_bridge::DomState;
use agent_browser_dom::NodeId;
use agent_browser_layout::{font_family_names, parse_css_font_shorthand, resolve_font_size};
use rquickjs::{Array, Ctx, Result};

fn face(family: &str, weight: f64, italic: bool) -> usize {
    for (name, generic) in font_family_names(family).unwrap_or_default() {
        if !generic
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
            )
        {
            continue;
        }
        if let Ok(index) = pdf_ast_rust::builtin_font(&name, weight > 500., italic) {
            return index;
        }
    }
    usize::from(weight > 500.) + 2 * usize::from(italic)
}

fn number(value: f64) -> String {
    if value == 0. {
        return "0".into();
    }
    let decimals = (5. - value.abs().log10().floor()).clamp(0., 20.) as usize;
    let formatted = format!("{value:.decimals$}");
    if formatted.contains('.') {
        formatted.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        formatted
    }
}

fn metrics(family: &str, weight: f64, size: f64) -> [f64; 4] {
    let font = rustybuzz::Face::from_slice(pdf_ast_rust::FONT_DATA[face(family, weight, false)], 0)
        .expect("bundled font");
    let scale = size / f64::from(font.units_per_em());
    let x = font
        .x_height()
        .map(|v| f64::from(v) * scale)
        .unwrap_or(size * 0.6);
    let cap = font
        .capital_height()
        .map(|v| f64::from(v) * scale)
        .unwrap_or(size * 0.8);
    let ch = font
        .glyph_index('0')
        .and_then(|g| font.glyph_hor_advance(g))
        .map(|v| f64::from(v) * scale)
        .unwrap_or(size * 0.5);
    let line = (f64::from(font.ascender()) * scale).round()
        - (f64::from(font.descender()) * scale).round()
        + (f64::from(font.line_gap()) * scale).round();
    [x, ch, cap, line]
}

struct Environment {
    em: f64,
    rem: f64,
    percent: f64,
    medium: f64,
    metrics: [f64; 4],
    root_metrics: [f64; 4],
    viewport: (f64, f64),
    vertical: bool,
}
impl Environment {
    fn new(dom: &mut DomState, id: NodeId, offscreen: bool) -> Self {
        if offscreen {
            return Self {
                em: 10.,
                rem: 10.,
                percent: 0.,
                medium: 12.,
                metrics: [5., 0., 0., 0.],
                root_metrics: [5., 0., 0., 0.],
                viewport: (0., 0.),
                vertical: false,
            };
        }
        let connected = dom.tree.is_connected(id);
        let size = |text: String, fallback| {
            text.strip_suffix("px")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(fallback)
        };
        let em = if connected {
            size(dom.computed_property(id, "font-size"), 10.)
        } else {
            10.
        };
        let family = if connected {
            dom.computed_property(id, "font-family")
        } else {
            "DejaVu Sans".into()
        };
        let weight = if connected {
            dom.computed_property(id, "font-weight")
                .parse()
                .unwrap_or(400.)
        } else {
            400.
        };
        let mut local = metrics(&family, weight, em);
        let vertical = connected
            && dom
                .computed_property(id, "writing-mode")
                .starts_with("vertical");
        if connected {
            let line = dom.computed_property(id, "line-height");
            if line != "normal" && !line.is_empty() {
                local[3] = line
                    .parse::<f64>()
                    .map(|v| v * em)
                    .unwrap_or_else(|_| size(line, local[3]));
            }
        }
        let (rem, root_metrics) = if let Some(root) = dom.tree.document_element().ok().flatten() {
            let rem = size(dom.computed_property(root, "font-size"), 16.);
            let family = dom.computed_property(root, "font-family");
            let weight = dom
                .computed_property(root, "font-weight")
                .parse()
                .unwrap_or(400.);
            let mut m = metrics(&family, weight, rem);
            let line = dom.computed_property(root, "line-height");
            if line != "normal" && !line.is_empty() {
                m[3] = line
                    .parse::<f64>()
                    .map(|v| v * rem)
                    .unwrap_or_else(|_| size(line, m[3]));
            }
            (rem, m)
        } else {
            (16., metrics("serif", 400., 16.))
        };
        Self {
            em,
            rem,
            percent: em / 100.,
            medium: 16.,
            metrics: local,
            root_metrics,
            viewport: (
                f64::from(dom.viewport_width),
                f64::from(dom.viewport_height),
            ),
            vertical,
        }
    }
    fn scale(&self, unit: &str) -> Option<f64> {
        Some(match unit {
            "em" => self.em,
            "rem" => self.rem,
            "%" => self.percent,
            "ex" => self.metrics[0],
            "ch" => self.metrics[1],
            "cap" => self.metrics[2],
            "ic" => self.em,
            "lh" => self.metrics[3],
            "rex" => self.root_metrics[0],
            "rch" => self.root_metrics[1],
            "rcap" => self.root_metrics[2],
            "ric" => self.rem,
            "rlh" => self.root_metrics[3],
            "smaller" => self.percent * 100. / 1.2,
            "larger" => self.percent * 100. * 1.2,
            "xx-small" => {
                if self.medium == 16. {
                    9.
                } else {
                    7.
                }
            }
            "x-small" => {
                if self.medium == 16. {
                    10.
                } else {
                    8.
                }
            }
            "small" => {
                if self.medium == 16. {
                    13.
                } else {
                    10.
                }
            }
            "medium" => self.medium,
            "large" => {
                if self.medium == 16. {
                    18.
                } else {
                    14.
                }
            }
            "x-large" => self.medium * 1.5,
            "xx-large" => self.medium * 2.,
            "xxx-large" => self.medium * 3.,
            _ => {
                let suffix = if unit.starts_with(['s', 'l', 'd']) {
                    &unit[1..]
                } else {
                    unit
                };
                match suffix {
                    "vw" => self.viewport.0 / 100.,
                    "vh" => self.viewport.1 / 100.,
                    "vi" => {
                        (if self.vertical {
                            self.viewport.1
                        } else {
                            self.viewport.0
                        }) / 100.
                    }
                    "vb" => {
                        (if self.vertical {
                            self.viewport.0
                        } else {
                            self.viewport.1
                        }) / 100.
                    }
                    "vmin" => self.viewport.0.min(self.viewport.1) / 100.,
                    "vmax" => self.viewport.0.max(self.viewport.1) / 100.,
                    _ => return None,
                }
            }
        })
    }
}

pub(crate) fn resolve<'js>(
    ctx: Ctx<'js>,
    source: String,
    id: u64,
    offscreen: bool,
    dom: &mut DomState,
) -> Result<Option<Array<'js>>> {
    let Some(parsed) = parse_css_font_shorthand(&source) else {
        return Ok(None);
    };
    let mut stable = offscreen;
    let mut environment = None;
    let Some(size) = resolve_font_size(&parsed.font_size, |unit| match unit {
        "px" => Some(1.),
        "pt" => Some(96. / 72.),
        "pc" => Some(16.),
        "in" => Some(96.),
        "cm" => Some(96. / 2.54),
        "mm" => Some(96. / 25.4),
        "q" => Some(96. / 101.6),
        _ => environment
            .get_or_insert_with(|| Environment::new(dom, NodeId(id), offscreen))
            .scale(unit),
    }) else {
        return Ok(None);
    };
    stable |= environment.is_none();
    let parent = if matches!(parsed.font_weight.as_str(), "bolder" | "lighter") {
        stable = offscreen;
        if offscreen || !dom.tree.is_connected(NodeId(id)) {
            "400".into()
        } else {
            dom.computed_property(NodeId(id), "font-weight")
        }
    } else {
        "400".into()
    };
    let Some(weight) = agent_browser_layout::compute_font_weight(&parsed.font_weight, &parent)
        .and_then(|s| s.parse::<f64>().ok())
    else {
        return Ok(None);
    };
    let size = f64::from(size as f32);
    if !size.is_finite() {
        return Ok(None);
    }
    let mut canonical = String::new();
    if matches!(parsed.font_style.as_str(), "italic" | "oblique") {
        canonical.push_str("italic ");
    }
    if parsed.small_caps {
        canonical.push_str("small-caps ");
    }
    if weight == 700. {
        canonical.push_str("bold ");
    } else if weight != 400. {
        canonical.push_str(&number(weight));
        canonical.push(' ');
    }
    canonical.push_str(&number(size));
    canonical.push_str("px ");
    canonical.push_str(&parsed.font_family);
    let primary = face(&parsed.font_family, weight, parsed.font_style != "normal");
    let font = Array::new(ctx)?;
    font.set(0, canonical)?;
    font.set(1, primary)?;
    font.set(2, size)?;
    font.set(3, parsed.small_caps)?;
    font.set(4, stable.then_some(source))?;
    Ok(Some(font))
}
