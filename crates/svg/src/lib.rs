use std::collections::BTreeMap;

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub trait SvgSurface {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgPathCommand {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    ClosePath,
}

pub fn parse_svg_path(d: &str) -> Vec<SvgPathCommand> {
    let mut tokens = Vec::new();
    let mut cur_num = String::new();
    for ch in d.chars() {
        if ch.is_ascii_alphabetic() {
            if !cur_num.is_empty() {
                tokens.push(cur_num.clone());
                cur_num.clear();
            }
            tokens.push(ch.to_string());
        } else if ch.is_ascii_whitespace() || ch == ',' {
            if !cur_num.is_empty() {
                tokens.push(cur_num.clone());
                cur_num.clear();
            }
        } else if ch == '-' && !cur_num.is_empty() && !cur_num.ends_with(['e', 'E']) {
            tokens.push(cur_num.clone());
            cur_num.clear();
            cur_num.push(ch);
        } else {
            cur_num.push(ch);
        }
    }
    if !cur_num.is_empty() {
        tokens.push(cur_num);
    }

    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut cmd = 'M';
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut start_x = 0.0f32;
    let mut start_y = 0.0f32;

    let next_f32 = |tokens: &[String], i: &mut usize| -> Option<f32> {
        let val = tokens.get(*i)?.parse::<f32>().ok()?;
        *i += 1;
        Some(val)
    };

    while idx < tokens.len() {
        let tok = &tokens[idx];
        if tok.len() == 1 && tok.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            cmd = tok.chars().next().unwrap();
            idx += 1;
            if matches!(cmd, 'Z' | 'z') {
                cx = start_x;
                cy = start_y;
                out.push(SvgPathCommand::ClosePath);
                continue;
            }
        }

        match cmd {
            'M' | 'm' => {
                let Some(dx) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                let Some(dy) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                if cmd == 'm' {
                    cx += dx;
                    cy += dy;
                } else {
                    cx = dx;
                    cy = dy;
                }
                start_x = cx;
                start_y = cy;
                out.push(SvgPathCommand::MoveTo(cx, cy));
                cmd = if cmd == 'm' { 'l' } else { 'L' };
            }
            'L' | 'l' => {
                let Some(dx) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                let Some(dy) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                if cmd == 'l' {
                    cx += dx;
                    cy += dy;
                } else {
                    cx = dx;
                    cy = dy;
                }
                out.push(SvgPathCommand::LineTo(cx, cy));
            }
            'H' | 'h' => {
                let Some(dx) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                if cmd == 'h' {
                    cx += dx;
                } else {
                    cx = dx;
                }
                out.push(SvgPathCommand::LineTo(cx, cy));
            }
            'V' | 'v' => {
                let Some(dy) = next_f32(&tokens, &mut idx) else {
                    break;
                };
                if cmd == 'v' {
                    cy += dy;
                } else {
                    cy = dy;
                }
                out.push(SvgPathCommand::LineTo(cx, cy));
            }
            'Q' | 'q' => {
                let (Some(mut x1), Some(mut y1), Some(mut x), Some(mut y)) = (
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                ) else {
                    break;
                };
                if cmd == 'q' {
                    x1 += cx;
                    y1 += cy;
                    x += cx;
                    y += cy;
                }
                cx = x;
                cy = y;
                out.push(SvgPathCommand::QuadTo(x1, y1, cx, cy));
            }
            'C' | 'c' => {
                let (
                    Some(mut x1),
                    Some(mut y1),
                    Some(mut x2),
                    Some(mut y2),
                    Some(mut x),
                    Some(mut y),
                ) = (
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                    next_f32(&tokens, &mut idx),
                )
                else {
                    break;
                };
                if cmd == 'c' {
                    x1 += cx;
                    y1 += cy;
                    x2 += cx;
                    y2 += cy;
                    x += cx;
                    y += cy;
                }
                cx = x;
                cy = y;
                out.push(SvgPathCommand::CubicTo(x1, y1, x2, y2, cx, cy));
            }
            _ => {
                idx += 1;
            }
        }
    }
    out
}

pub fn flatten_svg_path(commands: &[SvgPathCommand]) -> Vec<Vec<(f32, f32)>> {
    let mut subpaths = Vec::new();
    let mut current = Vec::new();
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut start_x = 0.0f32;
    let mut start_y = 0.0f32;

    for &cmd in commands {
        match cmd {
            SvgPathCommand::MoveTo(x, y) => {
                if !current.is_empty() {
                    subpaths.push(std::mem::take(&mut current));
                }
                cx = x;
                cy = y;
                start_x = x;
                start_y = y;
                current.push((x, y));
            }
            SvgPathCommand::LineTo(x, y) => {
                if current.is_empty() {
                    current.push((cx, cy));
                }
                cx = x;
                cy = y;
                current.push((x, y));
            }
            SvgPathCommand::QuadTo(x1, y1, x, y) => {
                if current.is_empty() {
                    current.push((cx, cy));
                }
                let steps = 8;
                for s in 1..=steps {
                    let t = (s as f32) / (steps as f32);
                    let u = 1.0 - t;
                    let px = u * u * cx + 2.0 * u * t * x1 + t * t * x;
                    let py = u * u * cy + 2.0 * u * t * y1 + t * t * y;
                    current.push((px, py));
                }
                cx = x;
                cy = y;
            }
            SvgPathCommand::CubicTo(x1, y1, x2, y2, x, y) => {
                if current.is_empty() {
                    current.push((cx, cy));
                }
                let steps = 12;
                for s in 1..=steps {
                    let t = (s as f32) / (steps as f32);
                    let u = 1.0 - t;
                    let px = u * u * u * cx
                        + 3.0 * u * u * t * x1
                        + 3.0 * u * t * t * x2
                        + t * t * t * x;
                    let py = u * u * u * cy
                        + 3.0 * u * u * t * y1
                        + 3.0 * u * t * t * y2
                        + t * t * t * y;
                    current.push((px, py));
                }
                cx = x;
                cy = y;
            }
            SvgPathCommand::ClosePath => {
                if !current.is_empty() {
                    current.push((start_x, start_y));
                    subpaths.push(std::mem::take(&mut current));
                }
                cx = start_x;
                cy = start_y;
            }
        }
    }
    if !current.is_empty() {
        subpaths.push(current);
    }
    subpaths
}

pub fn svg_path_bounds(commands: &[SvgPathCommand]) -> Option<SvgRect> {
    let subpaths = flatten_svg_path(commands);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for sp in subpaths {
        for (x, y) in sp {
            any = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !any {
        None
    } else {
        Some(SvgRect {
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(0.0),
            height: (max_y - min_y).max(0.0),
        })
    }
}

fn get_attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgSpreadMethod {
    Pad,
    Repeat,
    Reflect,
}

impl SvgSpreadMethod {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "repeat" => Self::Repeat,
            "reflect" => Self::Reflect,
            _ => Self::Pad,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgGradientStop {
    pub offset: f32,
    pub color: [u8; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgLinearGradient {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub stops: Vec<SvgGradientStop>,
    pub spread_method: SvgSpreadMethod,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgRadialGradient {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub stops: Vec<SvgGradientStop>,
    pub spread_method: SvgSpreadMethod,
}

impl SvgRadialGradient {
    pub fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let dx = u - self.cx;
        let dy = v - self.cy;
        let dist = (dx * dx + dy * dy).sqrt();
        let raw_t = if self.r <= 1e-6 { 0.0 } else { dist / self.r };
        let linear = SvgLinearGradient {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 0.0,
            stops: self.stops.clone(),
            spread_method: self.spread_method,
        };
        linear.sample(raw_t, 0.0)
    }
}

pub fn parse_svg_points(raw: &str) -> Vec<(f32, f32)> {
    let nums: Vec<f32> = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    nums.chunks_exact(2)
        .map(|pair| (pair[0], pair[1]))
        .collect()
}
impl SvgLinearGradient {
    pub fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        if self.stops.is_empty() {
            return [0, 0, 0, 0];
        }
        if self.stops.len() == 1 {
            return self.stops[0].color;
        }
        let dx = self.x2 - self.x1;
        let dy = self.y2 - self.y1;
        let len_sq = dx * dx + dy * dy;
        let raw_t = if len_sq <= 1e-6 {
            0.0
        } else {
            ((u - self.x1) * dx + (v - self.y1) * dy) / len_sq
        };
        let t = match self.spread_method {
            SvgSpreadMethod::Pad => raw_t.clamp(0.0, 1.0),
            SvgSpreadMethod::Repeat => raw_t.rem_euclid(1.0),
            SvgSpreadMethod::Reflect => {
                let m = raw_t.rem_euclid(2.0);
                if m > 1.0 { 2.0 - m } else { m }
            }
        };
        if t <= self.stops[0].offset {
            return self.stops[0].color;
        }
        let last = self.stops[self.stops.len() - 1];
        if t >= last.offset {
            return last.color;
        }
        for pair in self.stops.windows(2) {
            let s0 = pair[0];
            let s1 = pair[1];
            if t >= s0.offset && t <= s1.offset {
                let span = (s1.offset - s0.offset).max(1e-6);
                let local = ((t - s0.offset) / span).clamp(0.0, 1.0);
                let lerp = |a: u8, b: u8| -> u8 {
                    ((a as f32) + ((b as f32) - (a as f32)) * local).round() as u8
                };
                return [
                    lerp(s0.color[0], s1.color[0]),
                    lerp(s0.color[1], s1.color[1]),
                    lerp(s0.color[2], s1.color[2]),
                    lerp(s0.color[3], s1.color[3]),
                ];
            }
        }
        last.color
    }
}

fn parse_percent_or_float(raw: &str, default: f32) -> f32 {
    let trimmed = raw.trim();
    if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim()
            .parse::<f32>()
            .map(|v| v / 100.0)
            .unwrap_or(default)
    } else {
        trimmed.parse::<f32>().unwrap_or(default)
    }
}

fn parse_url_ref_id(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("url(")
        .or_else(|| trimmed.strip_prefix("URL("))?
        .strip_suffix(')')?
        .trim()
        .trim_matches(['"', '\'']);
    inner.strip_prefix('#')
}

pub fn parse_svg_color(raw: &str) -> [u8; 4] {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "none" || s == "transparent" {
        return [0, 0, 0, 0];
    }
    match s.as_str() {
        "black" => return [0, 0, 0, 255],
        "white" => return [255, 255, 255, 255],
        "red" => return [255, 0, 0, 255],
        "green" => return [0, 128, 0, 255],
        "lime" => return [0, 255, 0, 255],
        "blue" => return [0, 0, 255, 255],
        "yellow" => return [255, 255, 0, 255],
        "cyan" | "aqua" => return [0, 255, 255, 255],
        "magenta" | "fuchsia" => return [255, 0, 255, 255],
        "gray" | "grey" => return [128, 128, 128, 255],
        "orange" => return [255, 165, 0, 255],
        "purple" => return [128, 0, 128, 255],
        _ => {}
    }
    if let Some(hex) = s.strip_prefix('#').filter(|hex| hex.is_ascii()) {
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).unwrap_or(0) * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).unwrap_or(0) * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).unwrap_or(0) * 17;
                return [r, g, b, 255];
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
                return [r, g, b, 255];
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
                let a = u8::from_str_radix(&hex[6..8], 16).unwrap_or(255);
                return [r, g, b, a];
            }
            _ => {}
        }
    }
    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() >= 3 {
            let r = parts[0].parse::<f32>().unwrap_or(0.0).clamp(0.0, 255.0) as u8;
            let g = parts[1].parse::<f32>().unwrap_or(0.0).clamp(0.0, 255.0) as u8;
            let b = parts[2].parse::<f32>().unwrap_or(0.0).clamp(0.0, 255.0) as u8;
            let a = if parts.len() >= 4 {
                let raw_a = parts[3].parse::<f32>().unwrap_or(1.0);
                if raw_a <= 1.0 {
                    (raw_a.clamp(0.0, 1.0) * 255.0).round() as u8
                } else {
                    raw_a.clamp(0.0, 255.0) as u8
                }
            } else {
                255
            };
            return [r, g, b, a];
        }
    }
    [0, 0, 0, 255]
}

pub fn rasterize_svg_tree<S: SvgSurface>(
    tree: &DocumentTree,
    svg_node: NodeId,
    svg_rect: SvgRect,
    surface: &mut S,
) {
    let mut vb_x = 0.0f32;
    let mut vb_y = 0.0f32;
    let mut vb_w = svg_rect.width.max(1.0);
    let mut vb_h = svg_rect.height.max(1.0);

    if let Ok(node) = tree.get(svg_node) {
        if node.kind == NodeKind::Element {
            if let Some(vb) = get_attr(&node.attributes, "viewBox") {
                let nums: Vec<f32> = vb
                    .split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                    vb_x = nums[0];
                    vb_y = nums[1];
                    vb_w = nums[2];
                    vb_h = nums[3];
                }
            }
        }
    }

    let scale_x = svg_rect.width / vb_w;
    let scale_y = svg_rect.height / vb_h;
    let map_x = |x: f32| svg_rect.x + (x - vb_x) * scale_x;
    let map_y = |y: f32| svg_rect.y + (y - vb_y) * scale_y;

    let mut gradients = BTreeMap::new();
    let mut radial_gradients = BTreeMap::new();
    let mut grad_stack = vec![svg_node];
    while let Some(curr) = grad_stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        for &child in node.children.iter().rev() {
            grad_stack.push(child);
        }
        if node.kind == NodeKind::Element
            && (node.tag_name.eq_ignore_ascii_case("lineargradient")
                || node.tag_name.eq_ignore_ascii_case("radialgradient"))
        {
            if let Some(id) = get_attr(&node.attributes, "id") {
                let spread_method = get_attr(&node.attributes, "spreadMethod")
                    .map_or(SvgSpreadMethod::Pad, SvgSpreadMethod::parse);
                let mut stops = Vec::new();
                for &stop_id in &node.children {
                    if let Ok(stop_node) = tree.get(stop_id) {
                        if stop_node.kind == NodeKind::Element
                            && stop_node.tag_name.eq_ignore_ascii_case("stop")
                        {
                            let offset = get_attr(&stop_node.attributes, "offset")
                                .map_or(0.0, |v| parse_percent_or_float(v, 0.0))
                                .clamp(0.0, 1.0);
                            let mut color = get_attr(&stop_node.attributes, "stop-color")
                                .map(parse_svg_color)
                                .unwrap_or([0, 0, 0, 255]);
                            if let Some(op) = get_attr(&stop_node.attributes, "stop-opacity")
                                .and_then(|v| v.trim().parse::<f32>().ok())
                            {
                                color[3] = ((color[3] as f32) * op.clamp(0.0, 1.0)).round() as u8;
                            }
                            stops.push(SvgGradientStop { offset, color });
                        }
                    }
                }
                if node.tag_name.eq_ignore_ascii_case("radialgradient") {
                    let cx = get_attr(&node.attributes, "cx")
                        .map_or(0.5, |v| parse_percent_or_float(v, 0.5));
                    let cy = get_attr(&node.attributes, "cy")
                        .map_or(0.5, |v| parse_percent_or_float(v, 0.5));
                    let r = get_attr(&node.attributes, "r")
                        .map_or(0.5, |v| parse_percent_or_float(v, 0.5));
                    radial_gradients.insert(
                        id.to_owned(),
                        SvgRadialGradient {
                            cx,
                            cy,
                            r,
                            stops,
                            spread_method,
                        },
                    );
                } else {
                    let x1 = get_attr(&node.attributes, "x1")
                        .map_or(0.0, |v| parse_percent_or_float(v, 0.0));
                    let y1 = get_attr(&node.attributes, "y1")
                        .map_or(0.0, |v| parse_percent_or_float(v, 0.0));
                    let x2 = get_attr(&node.attributes, "x2")
                        .map_or(1.0, |v| parse_percent_or_float(v, 1.0));
                    let y2 = get_attr(&node.attributes, "y2")
                        .map_or(0.0, |v| parse_percent_or_float(v, 0.0));
                    gradients.insert(
                        id.to_owned(),
                        SvgLinearGradient {
                            x1,
                            y1,
                            x2,
                            y2,
                            stops,
                            spread_method,
                        },
                    );
                }
            }
        }
    }

    let mut stack = vec![(svg_node, SVG_IDENTITY_MATRIX)];
    while let Some((curr, parent_ctm)) = stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        let ctm = if node.kind == NodeKind::Element {
            if let Some(tf) = get_attr(&node.attributes, "transform") {
                multiply_svg_matrices(parent_ctm, parse_svg_transform(tf))
            } else {
                parent_ctm
            }
        } else {
            parent_ctm
        };
        for &child in node.children.iter().rev() {
            stack.push((child, ctm));
        }
        if node.kind != NodeKind::Element {
            continue;
        }
        let el = node;
        let map_pt = |x: f32, y: f32| -> (f32, f32) {
            let (tx, ty) = transform_svg_point((x, y), ctm);
            (map_x(tx), map_y(ty))
        };
        let fill_rgba = get_attr(&el.attributes, "fill")
            .filter(|s| !s.eq_ignore_ascii_case("none"))
            .map(parse_svg_color)
            .filter(|rgba| rgba[3] > 0);
        let stroke_rgba = get_attr(&el.attributes, "stroke")
            .filter(|s| !s.eq_ignore_ascii_case("none"))
            .map(parse_svg_color)
            .filter(|rgba| rgba[3] > 0);

        match el.tag_name.as_str() {
            "rect" => {
                let x = get_attr(&el.attributes, "x")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let y = get_attr(&el.attributes, "y")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let w = get_attr(&el.attributes, "width")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let h = get_attr(&el.attributes, "height")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                if w > 0.0 && h > 0.0 {
                    let (rx0, ry0) = map_pt(x, y);
                    let rw = (w * scale_x).max(0.0);
                    let rh = (h * scale_y).max(0.0);
                    if let Some(grad_id) =
                        get_attr(&el.attributes, "fill").and_then(parse_url_ref_id)
                    {
                        let x0 = (rx0.max(0.0) as u32).min(surface.width());
                        let y0 = (ry0.max(0.0) as u32).min(surface.height());
                        let x1 = ((rx0 + rw).ceil().max(0.0) as u32).min(surface.width());
                        let y1 = ((ry0 + rh).ceil().max(0.0) as u32).min(surface.height());
                        if let Some(grad) = gradients.get(grad_id) {
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    let u = ((px as f32) + 0.5 - rx0) / rw.max(1.0);
                                    let v = ((py as f32) + 0.5 - ry0) / rh.max(1.0);
                                    surface.set_pixel(px, py, grad.sample(u, v));
                                }
                            }
                        } else if let Some(rgrad) = radial_gradients.get(grad_id) {
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    let u = ((px as f32) + 0.5 - rx0) / rw.max(1.0);
                                    let v = ((py as f32) + 0.5 - ry0) / rh.max(1.0);
                                    surface.set_pixel(px, py, rgrad.sample(u, v));
                                }
                            }
                        }
                    } else if let Some(rgba) = fill_rgba.or(Some([0, 0, 0, 255])) {
                        if get_attr(&el.attributes, "fill") != Some("none") {
                            let x0 = (rx0.max(0.0) as u32).min(surface.width());
                            let y0 = (ry0.max(0.0) as u32).min(surface.height());
                            let x1 = ((rx0 + rw).ceil().max(0.0) as u32).min(surface.width());
                            let y1 = ((ry0 + rh).ceil().max(0.0) as u32).min(surface.height());
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    surface.set_pixel(px, py, rgba);
                                }
                            }
                        }
                    }
                }
            }
            "circle" => {
                let cx = map_x(
                    get_attr(&el.attributes, "cx")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let cy = map_y(
                    get_attr(&el.attributes, "cy")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let r = get_attr(&el.attributes, "r")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let rad = r * ((scale_x + scale_y) * 0.5);
                if rad > 0.0 {
                    let x0 = ((cx - rad).max(0.0) as u32).min(surface.width());
                    let y0 = ((cy - rad).max(0.0) as u32).min(surface.height());
                    let x1 = ((cx + rad).ceil().max(0.0) as u32).min(surface.width());
                    let y1 = ((cy + rad).ceil().max(0.0) as u32).min(surface.height());
                    if let Some(grad_id) =
                        get_attr(&el.attributes, "fill").and_then(parse_url_ref_id)
                    {
                        if let Some(grad) = gradients.get(grad_id) {
                            let diam = (rad * 2.0).max(1.0);
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    let dx = (px as f32) + 0.5 - cx;
                                    let dy = (py as f32) + 0.5 - cy;
                                    if dx * dx + dy * dy <= rad * rad {
                                        let u = (dx + rad) / diam;
                                        let v = (dy + rad) / diam;
                                        surface.set_pixel(px, py, grad.sample(u, v));
                                    }
                                }
                            }
                        }
                    } else if let Some(rgba) = fill_rgba.or(Some([0, 0, 0, 255])) {
                        if get_attr(&el.attributes, "fill") != Some("none") {
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    let dx = (px as f32) + 0.5 - cx;
                                    let dy = (py as f32) + 0.5 - cy;
                                    if dx * dx + dy * dy <= rad * rad {
                                        surface.set_pixel(px, py, rgba);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "ellipse" => {
                let cx = map_x(
                    get_attr(&el.attributes, "cx")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let cy = map_y(
                    get_attr(&el.attributes, "cy")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let rx = get_attr(&el.attributes, "rx")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0)
                    * scale_x;
                let ry = get_attr(&el.attributes, "ry")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0)
                    * scale_y;
                if rx > 0.0 && ry > 0.0 {
                    if let Some(rgba) = fill_rgba.or(Some([0, 0, 0, 255])) {
                        if get_attr(&el.attributes, "fill") != Some("none") {
                            let x0 = ((cx - rx).max(0.0) as u32).min(surface.width());
                            let y0 = ((cy - ry).max(0.0) as u32).min(surface.height());
                            let x1 = ((cx + rx).ceil().max(0.0) as u32).min(surface.width());
                            let y1 = ((cy + ry).ceil().max(0.0) as u32).min(surface.height());
                            for py in y0..y1 {
                                for px in x0..x1 {
                                    let nx = ((px as f32) + 0.5 - cx) / rx;
                                    let ny = ((py as f32) + 0.5 - cy) / ry;
                                    if nx * nx + ny * ny <= 1.0 {
                                        surface.set_pixel(px, py, rgba);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "polygon" | "polyline" => {
                if let Some(points_str) = get_attr(&el.attributes, "points") {
                    let pts = parse_svg_points(points_str);
                    let mapped: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| map_pt(x, y)).collect();
                    if el.tag_name.eq_ignore_ascii_case("polygon") {
                        if let Some(rgba) = fill_rgba.or(Some([0, 0, 0, 255])) {
                            if get_attr(&el.attributes, "fill") != Some("none") {
                                fill_polygon(surface, &mapped, rgba);
                            }
                        }
                    }
                    if let Some(rgba) = stroke_rgba {
                        for pair in mapped.windows(2) {
                            draw_line_segment(surface, pair[0], pair[1], rgba);
                        }
                        if el.tag_name.eq_ignore_ascii_case("polygon") && mapped.len() >= 3 {
                            draw_line_segment(surface, mapped[mapped.len() - 1], mapped[0], rgba);
                        }
                    }
                }
            }
            "line" => {
                let x1 = map_x(
                    get_attr(&el.attributes, "x1")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let y1 = map_y(
                    get_attr(&el.attributes, "y1")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let x2 = map_x(
                    get_attr(&el.attributes, "x2")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                let y2 = map_y(
                    get_attr(&el.attributes, "y2")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.0),
                );
                if let Some(rgba) = stroke_rgba.or(fill_rgba) {
                    draw_line_segment(surface, (x1, y1), (x2, y2), rgba);
                }
            }
            "path" => {
                if let Some(d) = get_attr(&el.attributes, "d") {
                    let cmds = parse_svg_path(d);
                    let subpaths = flatten_svg_path(&cmds);
                    if let Some(rgba) = fill_rgba.or(Some([0, 0, 0, 255])) {
                        if get_attr(&el.attributes, "fill") != Some("none") {
                            for sp in &subpaths {
                                let mapped: Vec<(f32, f32)> =
                                    sp.iter().map(|&(x, y)| (map_x(x), map_y(y))).collect();
                                fill_polygon(surface, &mapped, rgba);
                            }
                        }
                    }
                    if let Some(rgba) = stroke_rgba {
                        for sp in &subpaths {
                            for pair in sp.windows(2) {
                                draw_line_segment(
                                    surface,
                                    (map_x(pair[0].0), map_y(pair[0].1)),
                                    (map_x(pair[1].0), map_y(pair[1].1)),
                                    rgba,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn draw_line_segment<S: SvgSurface>(
    surface: &mut S,
    p0: (f32, f32),
    p1: (f32, f32),
    rgba: [u8; 4],
) {
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let steps = dx.abs().max(dy.abs()).ceil() as usize;
    if steps == 0 {
        if p0.0 >= 0.0 && p0.1 >= 0.0 {
            surface.set_pixel(p0.0 as u32, p0.1 as u32, rgba);
        }
        return;
    }
    // For offscreen endpoints, stepping across the entire line can take
    // arbitrarily long even on a one-pixel image. Sample its visible axis.
    if steps > surface.width().max(surface.height()) as usize + 1 {
        let horizontal = dx.abs() >= dy.abs();
        let (a, b, limit) = if horizontal {
            (p0.0, p1.0, surface.width())
        } else {
            (p0.1, p1.1, surface.height())
        };
        for i in (a.min(b).max(0.0) as u32)..=(a.max(b) as u32).min(limit.saturating_sub(1)) {
            let axis = f64::from(i).max(f64::from(a.min(b)));
            let t = (axis - f64::from(a)) / (f64::from(b) - f64::from(a));
            let (u, v) = if horizontal {
                (p0.1, p1.1)
            } else {
                (p0.0, p1.0)
            };
            let other = f64::from(u) + (f64::from(v) - f64::from(u)) * t;
            if other >= 0.0 && a.max(b) >= 0.0 {
                let (x, y) = if horizontal {
                    (i, other as u32)
                } else {
                    (other as u32, i)
                };
                surface.set_pixel(x, y, rgba);
            }
        }
        return;
    }
    for s in 0..=steps {
        let t = (s as f32) / (steps as f32);
        let x = p0.0 + dx * t;
        let y = p0.1 + dy * t;
        if x >= 0.0 && y >= 0.0 {
            surface.set_pixel(x as u32, y as u32, rgba);
        }
    }
}

fn fill_polygon<S: SvgSurface>(surface: &mut S, pts: &[(f32, f32)], rgba: [u8; 4]) {
    if pts.len() < 3 {
        return;
    }
    let min_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .max(0.0) as u32;
    let max_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .max(0.0) as u32;
    let y_end = max_y.min(surface.height());

    for py in min_y..y_end {
        let scan_y = (py as f32) + 0.5;
        let mut x_intersections = Vec::new();
        for i in 0..pts.len() {
            let p1 = pts[i];
            let p2 = pts[(i + 1) % pts.len()];
            if (p1.1 <= scan_y && p2.1 > scan_y) || (p2.1 <= scan_y && p1.1 > scan_y) {
                let x = p1.0 + (scan_y - p1.1) * (p2.0 - p1.0) / (p2.1 - p1.1);
                x_intersections.push(x);
            }
        }
        x_intersections.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in x_intersections.chunks_exact(2) {
            let x0 = (pair[0].max(0.0) as u32).min(surface.width());
            let x1 = (pair[1].ceil().max(0.0) as u32).min(surface.width());
            for px in x0..x1 {
                surface.set_pixel(px, py, rgba);
            }
        }
    }
}

/// 2D affine transformation matrix `[a, b, c, d, e, f]` representing:
/// `x_out = a * x + c * y + e`
/// `y_out = b * x + d * y + f`
pub type SvgMatrix = [f32; 6];

pub const SVG_IDENTITY_MATRIX: SvgMatrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub fn multiply_svg_matrices(m1: SvgMatrix, m2: SvgMatrix) -> SvgMatrix {
    [
        m1[0] * m2[0] + m1[2] * m2[1],
        m1[1] * m2[0] + m1[3] * m2[1],
        m1[0] * m2[2] + m1[2] * m2[3],
        m1[1] * m2[2] + m1[3] * m2[3],
        m1[0] * m2[4] + m1[2] * m2[5] + m1[4],
        m1[1] * m2[4] + m1[3] * m2[5] + m1[5],
    ]
}

pub fn transform_svg_point(pt: (f32, f32), m: SvgMatrix) -> (f32, f32) {
    (
        m[0] * pt.0 + m[2] * pt.1 + m[4],
        m[1] * pt.0 + m[3] * pt.1 + m[5],
    )
}

pub fn parse_svg_transform(attr: &str) -> SvgMatrix {
    let mut current = SVG_IDENTITY_MATRIX;
    let mut rest = attr.trim();
    while let Some(open_idx) = rest.find('(') {
        let fn_name = rest[..open_idx].trim().to_ascii_lowercase();
        let after_open = &rest[open_idx + 1..];
        let Some(close_idx) = after_open.find(')') else {
            break;
        };
        let args_str = &after_open[..close_idx];
        let args: Vec<f32> = args_str
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        let next_m = match fn_name.as_str() {
            "translate" => {
                let tx = args.first().copied().unwrap_or(0.0);
                let ty = args.get(1).copied().unwrap_or(0.0);
                [1.0, 0.0, 0.0, 1.0, tx, ty]
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                [sx, 0.0, 0.0, sy, 0.0, 0.0]
            }
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0);
                let rad = deg.to_radians();
                let (s, c) = rad.sin_cos();
                let rot = [c, s, -s, c, 0.0, 0.0];
                if args.len() >= 3 {
                    let cx = args[1];
                    let cy = args[2];
                    multiply_svg_matrices(
                        [1.0, 0.0, 0.0, 1.0, cx, cy],
                        multiply_svg_matrices(rot, [1.0, 0.0, 0.0, 1.0, -cx, -cy]),
                    )
                } else {
                    rot
                }
            }
            "matrix" if args.len() == 6 => [args[0], args[1], args[2], args[3], args[4], args[5]],
            _ => SVG_IDENTITY_MATRIX,
        };
        current = multiply_svg_matrices(current, next_m);
        rest = after_open[close_idx + 1..].trim();
    }
    current
}

#[derive(Clone, Debug, PartialEq)]
pub enum SvgClipShape {
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
    },
    Polygon(Vec<(f32, f32)>),
}

impl SvgClipShape {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        match self {
            Self::Rect {
                x,
                y,
                width,
                height,
            } => px >= *x && px <= *x + *width && py >= *y && py <= *y + *height,
            Self::Circle { cx, cy, r } => {
                let dx = px - *cx;
                let dy = py - *cy;
                dx * dx + dy * dy <= *r * *r
            }
            Self::Polygon(pts) => {
                if pts.len() < 3 {
                    return false;
                }
                let mut inside = false;
                let mut j = pts.len() - 1;
                for i in 0..pts.len() {
                    let (xi, yi) = pts[i];
                    let (xj, yj) = pts[j];
                    if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                        inside = !inside;
                    }
                    j = i;
                }
                inside
            }
        }
    }
}

pub fn parse_svg_clip_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    parse_url_ref_id(trimmed).map(str::to_owned)
}

pub fn draw_thick_line_segment<S: SvgSurface>(
    surface: &mut S,
    p0: (f32, f32),
    p1: (f32, f32),
    stroke_width: f32,
    rgba: [u8; 4],
) {
    let half = (stroke_width * 0.5).max(0.5);
    if half <= 0.75 {
        draw_line_segment(surface, p0, p1, rgba);
        return;
    }
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 1e-4 {
        return;
    }
    let nx = -dy / len * half;
    let ny = dx / len * half;
    let quad = [
        (p0.0 + nx, p0.1 + ny),
        (p1.0 + nx, p1.1 + ny),
        (p1.0 - nx, p1.1 - ny),
        (p0.0 - nx, p0.1 - ny),
    ];
    fill_polygon(surface, &quad, rgba);
}

struct VecRgbaSurface {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl SvgSurface for VecRgbaSurface {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let idx = ((y * self.width + x) * 4) as usize;
            let alpha = (rgba[3] as u16) as f32 / 255.0;
            if alpha >= 0.999 {
                self.pixels[idx..idx + 4].copy_from_slice(&rgba);
            } else if alpha > 0.0 {
                for (c, &fg_byte) in rgba.iter().enumerate().take(3) {
                    let fg = fg_byte as f32;
                    let bg = self.pixels[idx + c] as f32;
                    self.pixels[idx + c] = (fg * alpha + bg * (1.0 - alpha)).round() as u8;
                }
                let out_a = (rgba[3] as u16 + self.pixels[idx + 3] as u16).min(255) as u8;
                self.pixels[idx + 3] = out_a;
            }
        }
    }
}

/// Parses a standalone SVG XML document and rasterizes it into an RGBA pixel buffer `(width, height, pixels)`.
///
/// Mirrors `src/svg-image-decoder.ts` (`decodeSvgImage`).
pub fn decode_svg_xml_to_rgba(
    svg_xml: &str,
    default_width: u32,
    default_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let tree_val = agent_browser_dom::parse_html_document(svg_xml, "about:blank", None).ok()?;
    let tree = &tree_val;
    let mut svg_node = None;
    let mut stack = vec![tree.root()];
    while let Some(curr) = stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        if node.kind == NodeKind::Element && node.tag_name.eq_ignore_ascii_case("svg") {
            svg_node = Some(curr);
            break;
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    let svg_id = svg_node?;
    let node = tree.get(svg_id).ok()?;
    let w = get_attr(&node.attributes, "width")
        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(default_width as f32)
        .clamp(1.0, 2048.0) as u32;
    let h = get_attr(&node.attributes, "height")
        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(default_height as f32)
        .clamp(1.0, 2048.0) as u32;

    let mut surface = VecRgbaSurface {
        width: w,
        height: h,
        pixels: vec![0u8; (w * h * 4) as usize],
    };
    rasterize_svg_tree(
        tree,
        svg_id,
        SvgRect {
            x: 0.0,
            y: 0.0,
            width: w as f32,
            height: h as f32,
        },
        &mut surface,
    );
    Some((w, h, surface.pixels))
}

/// Normalizes an SVG `stroke-width` value (`px`, `cm`, `mm`, `q`, `in`, `pt`, `pc`, `%`, or unitless) (`src/svg-stroke-width.ts`).
pub fn normalize_svg_stroke_width(source: &str) -> Option<String> {
    let v = source.trim().to_ascii_lowercase();
    if matches!(v.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(v);
    }
    for unit in ["px", "cm", "mm", "in", "pt", "pc", "q", "%"] {
        if let Some(num_str) = v.strip_suffix(unit) {
            let n: f32 = num_str.trim().parse().ok()?;
            if n.is_finite() && n >= 0.0 {
                return Some(format!("{n}{unit}"));
            }
            return None;
        }
    }
    let n: f32 = v.parse().ok()?;
    if n.is_finite() && n >= 0.0 {
        Some(format!("{n}px"))
    } else {
        None
    }
}

/// Computes an SVG `stroke-width` in pixels (`src/svg-stroke-width.ts` `computeSvgStrokeWidth`).
pub fn compute_svg_stroke_width_px(value: &str) -> Option<f32> {
    let norm = normalize_svg_stroke_width(value)?;
    for (unit, factor) in [
        ("px", 1.0f32),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("q", 96.0 / 101.6),
        ("in", 96.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("%", 0.0),
    ] {
        if let Some(num_str) = norm.strip_suffix(unit) {
            let n: f32 = num_str.parse().ok()?;
            return Some(n * factor);
        }
    }
    None
}

/// Parsed SVG paint server (`fill` or `stroke`) value (`src/svg-paint-value.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvgPaintValue {
    None,
    CurrentColor,
    Color([u8; 4]),
    Reference {
        id: String,
        fallback: Option<Box<SvgPaintValue>>,
    },
}

/// Normalizes an SVG `fill` or `stroke` paint value (`src/svg-paint-value.ts` `normalizeSvgFill`).
pub fn normalize_svg_fill(source: &str) -> Option<String> {
    if source.len() > 4096 {
        return None;
    }
    let val = source.trim();
    if val.eq_ignore_ascii_case("none") {
        return Some("none".to_owned());
    }
    if val.eq_ignore_ascii_case("currentcolor") {
        return Some("currentcolor".to_owned());
    }
    let lower = val.to_ascii_lowercase();
    if lower.starts_with("url(") {
        let close = val.find(')')?;
        let inside = val[4..close].trim().trim_matches(['"', '\'']);
        let id = inside.strip_prefix('#')?;
        if id.is_empty()
            || id
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | '\\'))
        {
            return None;
        }
        let rest = val[close + 1..].trim();
        if rest.is_empty() {
            return Some(format!(r##"url("#{id}")"##));
        }
        let fb = if rest.eq_ignore_ascii_case("none") {
            "none".to_owned()
        } else if rest.eq_ignore_ascii_case("currentcolor") {
            "currentcolor".to_owned()
        } else {
            let rgba = parse_svg_color(rest);
            if rgba[3] == 0 && !rest.eq_ignore_ascii_case("transparent") {
                return None;
            }
            rest.to_ascii_lowercase()
        };
        return Some(format!(r##"url("#{id}") {fb}"##));
    }
    let rgba = parse_svg_color(val);
    if rgba[3] == 0 && !val.eq_ignore_ascii_case("transparent") {
        return None;
    }
    Some(lower)
}

/// Parses an SVG `fill` or `stroke` paint value into `SvgPaintValue` (`src/svg-paint-value.ts` `parseSvgFill`).
pub fn parse_svg_fill(source: &str) -> Option<SvgPaintValue> {
    let norm = normalize_svg_fill(source)?;
    if norm == "none" {
        return Some(SvgPaintValue::None);
    }
    if norm == "currentcolor" {
        return Some(SvgPaintValue::CurrentColor);
    }
    if let Some(rest) = norm.strip_prefix(r##"url("#"##) {
        let (id, tail) = rest.split_once(r#"")"#)?;
        let tail = tail.trim();
        let fallback = if tail.is_empty() {
            None
        } else {
            Some(Box::new(parse_svg_fill(tail)?))
        };
        return Some(SvgPaintValue::Reference {
            id: id.to_owned(),
            fallback,
        });
    }
    Some(SvgPaintValue::Color(parse_svg_color(&norm)))
}

/// Serializes an `SvgPaintValue` using `current_color` for `currentcolor` (`src/svg-paint-value.ts` `serializeSvgFill`).
pub fn serialize_svg_fill(fill: &SvgPaintValue, current_color: [u8; 4]) -> String {
    match fill {
        SvgPaintValue::None => "none".to_owned(),
        SvgPaintValue::CurrentColor => {
            serialize_svg_fill(&SvgPaintValue::Color(current_color), current_color)
        }
        SvgPaintValue::Color(c) => {
            if c[3] == 255 {
                format!("rgb({}, {}, {})", c[0], c[1], c[2])
            } else {
                let alpha = ((c[3] as f32 / 255.0) * 1000.0).round() / 1000.0;
                format!("rgba({}, {}, {}, {alpha})", c[0], c[1], c[2])
            }
        }
        SvgPaintValue::Reference { id, fallback } => {
            if let Some(fb) = fallback {
                format!(
                    r##"url("#{id}") {}"##,
                    serialize_svg_fill(fb, current_color)
                )
            } else {
                format!(r##"url("#{id}")"##)
            }
        }
    }
}

/// Normalizes an SVG `clip-path` (`none` or `url("#id")` without fallback) (`src/svg-clip-value.ts`).
pub fn normalize_svg_clip_path(source: &str) -> Option<String> {
    let norm = normalize_svg_fill(source)?;
    if norm == "none" {
        return Some(norm);
    }
    match parse_svg_fill(&norm)? {
        SvgPaintValue::Reference { fallback: None, .. } => Some(norm),
        _ => None,
    }
}

/// Extracts CSS declarations from SVG presentation attributes on an SVG element (`src/svg-presentation.ts`).
pub fn svg_presentation_declarations(
    tag_name: &str,
    attributes: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let has_overflow = attributes
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("overflow"));
    if tag_name.eq_ignore_ascii_case("svg") && !has_overflow {
        out.push(("overflow-x".to_owned(), "hidden".to_owned()));
        out.push(("overflow-y".to_owned(), "hidden".to_owned()));
    }
    let mut props = vec![
        "color",
        "display",
        "visibility",
        "pointer-events",
        "opacity",
        "overflow",
        "stop-color",
        "stop-opacity",
        "fill",
        "fill-opacity",
        "fill-rule",
        "clip-path",
        "clip-rule",
        "stroke",
        "stroke-opacity",
        "stroke-width",
        "stroke-linecap",
        "stroke-linejoin",
        "stroke-miterlimit",
    ];
    if tag_name.eq_ignore_ascii_case("svg") || tag_name.eq_ignore_ascii_case("rect") {
        props.push("width");
        props.push("height");
    }
    let is_smil = matches!(
        tag_name,
        "animate" | "animateColor" | "animateMotion" | "animateTransform" | "set"
    );
    for prop in props {
        if prop == "fill" && is_smil {
            continue;
        }
        let Some((_, source)) = attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(prop))
        else {
            continue;
        };
        if source.len() > 4096 {
            return Err("SVG presentation attribute limit exceeded".to_owned());
        }
        let mut val = source.trim().to_owned();
        if prop == "color" && val.is_empty() {
            continue;
        }
        if (prop == "width" || prop == "height")
            && let Ok(n) = val.parse::<f64>()
        {
            if !n.is_finite() || n.abs() > 1e9 {
                return Err("SVG dimension magnitude limit exceeded".to_owned());
            }
            val = format!("{n}px");
        }
        if prop == "overflow" {
            let parts: Vec<&str> = val.split_whitespace().collect();
            if parts.is_empty() || parts.len() > 2 {
                return Err("Unsupported SVG presentation attribute".to_owned());
            }
            out.push(("overflow-x".to_owned(), parts[0].to_ascii_lowercase()));
            out.push((
                "overflow-y".to_owned(),
                parts.get(1).unwrap_or(&parts[0]).to_ascii_lowercase(),
            ));
        } else {
            out.push((prop.to_owned(), val));
        }
    }
    Ok(out)
}

/// SVG `stroke-linecap` mode (`src/svg-stroke-outline.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgLineCap {
    Butt,
    Round,
    Square,
}

/// SVG `stroke-linejoin` mode (`src/svg-stroke-outline.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgLineJoin {
    Miter,
    Round,
    Bevel,
}

/// Geometry options for expanding an SVG path contour into a stroke outline (`src/svg-stroke-outline.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgStrokeGeometry {
    pub width: f32,
    pub line_cap: SvgLineCap,
    pub line_join: SvgLineJoin,
    pub miter_limit: f32,
}

/// Expands 2D polyline contours into closed stroke-outline polygons (`src/svg-stroke-outline.ts` `strokeSvgContours`).
pub fn stroke_svg_contours(
    contours: &[Vec<(f32, f32)>],
    closed: bool,
    options: &SvgStrokeGeometry,
) -> Result<Vec<Vec<(f32, f32)>>, String> {
    if !options.width.is_finite()
        || options.width < 0.0
        || !options.miter_limit.is_finite()
        || options.miter_limit < 0.0
    {
        return Err("SVG stroke: invalid geometry option value".to_owned());
    }
    if options.width == 0.0 {
        return Ok(Vec::new());
    }
    let radius = options.width * 0.5;
    let mut out = Vec::new();
    for contour in contours {
        if contour.len() < 2 {
            continue;
        }
        for pair in contour.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len = (dx * dx + dy * dy).sqrt();
            if len <= 1e-6 {
                continue;
            }
            let ux = dx / len;
            let uy = dy / len;
            let nx = -uy * radius;
            let ny = ux * radius;
            let ext = if !closed && options.line_cap == SvgLineCap::Square {
                radius
            } else {
                0.0
            };
            let sx = x0 - ux * ext;
            let sy = y0 - uy * ext;
            let ex = x1 + ux * ext;
            let ey = y1 + uy * ext;
            out.push(vec![
                (sx + nx, sy + ny),
                (ex + nx, ey + ny),
                (ex - nx, ey - ny),
                (sx - nx, sy - ny),
            ]);
        }
    }
    Ok(out)
}

/// Single color stop in an `SvgLinearGradientSampler` (`src/svg-linear-gradient.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgLinearGradientStop {
    pub offset: f64,
    pub color: [u8; 4],
}

/// 2D SVG linear gradient sampler supporting `pad`, `repeat`, and `reflect` spread modes
/// (`src/svg-linear-gradient.ts`).
#[derive(Debug, Clone)]
pub struct SvgLinearGradientSampler {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    spread_method: String,
    opacity: f64,
    stops: Vec<SvgLinearGradientStop>,
}

impl SvgLinearGradientSampler {
    pub fn new(
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        spread_method: &str,
        opacity: f64,
        stops: Vec<SvgLinearGradientStop>,
    ) -> Result<Self, String> {
        if !matches!(spread_method, "pad" | "repeat" | "reflect") {
            return Err("Invalid SVG linearGradient spreadMethod".to_owned());
        }
        if stops.is_empty() || stops.len() > 256 {
            return Err("Invalid SVG linearGradient stop count".to_owned());
        }
        let mut prev = 0.0f64;
        for s in &stops {
            if !s.offset.is_finite() || s.offset < prev || s.offset > 1.0 {
                return Err("Stops must be nondecreasing offsets in 0..=1".to_owned());
            }
            prev = s.offset;
        }
        Ok(Self {
            x1,
            y1,
            x2,
            y2,
            spread_method: spread_method.to_owned(),
            opacity: opacity.clamp(0.0, 1.0),
            stops,
        })
    }

    #[must_use]
    pub fn sample(&self, x: f64, y: f64) -> [u8; 4] {
        let dx = self.x2 - self.x1;
        let dy = self.y2 - self.y1;
        let scale = dx.abs().max(dy.abs());
        if self.stops.len() == 1 || scale == 0.0 {
            let last = self.stops[self.stops.len() - 1].color;
            return [
                last[0],
                last[1],
                last[2],
                (f64::from(last[3]) * self.opacity).round() as u8,
            ];
        }
        let across = dx / scale;
        let down = dy / scale;
        let denom = across * across + down * down;
        let mut pos = (((x - self.x1) / scale) * across + ((y - self.y1) / scale) * down) / denom;
        if self.spread_method == "repeat" {
            pos -= pos.floor();
        } else if self.spread_method == "reflect" {
            pos -= 2.0 * (pos / 2.0).floor();
            if pos > 1.0 {
                pos = 2.0 - pos;
            }
        }
        if pos <= self.stops[0].offset {
            let c = self.stops[0].color;
            return [
                c[0],
                c[1],
                c[2],
                (f64::from(c[3]) * self.opacity).round() as u8,
            ];
        }
        let last_stop = self.stops[self.stops.len() - 1];
        if pos >= last_stop.offset {
            let c = last_stop.color;
            return [
                c[0],
                c[1],
                c[2],
                (f64::from(c[3]) * self.opacity).round() as u8,
            ];
        }
        let mut idx = 1usize;
        while idx < self.stops.len() && self.stops[idx].offset < pos {
            idx += 1;
        }
        let first = self.stops[idx - 1];
        let second = self.stops[idx];
        let frac = if (second.offset - first.offset).abs() < 1e-12 {
            0.0
        } else {
            (pos - first.offset) / (second.offset - first.offset)
        };
        let lerp = |a: u8, b: u8| -> f64 { f64::from(a) + (f64::from(b) - f64::from(a)) * frac };
        [
            lerp(first.color[0], second.color[0]).round() as u8,
            lerp(first.color[1], second.color[1]).round() as u8,
            lerp(first.color[2], second.color[2]).round() as u8,
            (lerp(first.color[3], second.color[3]) * self.opacity).round() as u8,
        ]
    }
}

/// Axis-aligned bounding box of an SVG path or contour (`src/svg-path-bounds.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn cubic_bezier_extrema_1d(p0: f64, p1: f64, p2: f64, p3: f64) -> (f64, f64) {
    let eval = |t: f64| -> f64 {
        let mt = 1.0 - t;
        mt * mt * mt * p0 + 3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t * p3
    };
    let mut min_v = p0.min(p3);
    let mut max_v = p0.max(p3);
    let d0 = p1 - p0;
    let d1 = p2 - p1;
    let d2 = p3 - p2;
    let a = d0 - 2.0 * d1 + d2;
    let b = 2.0 * (d1 - d0);
    let c = d0;
    if a.abs() < 1e-12 {
        if b.abs() > 1e-12 {
            let t = -c / b;
            if t > 0.0 && t < 1.0 {
                let v = eval(t);
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let root = disc.sqrt();
            for t in [(-b - root) / (2.0 * a), (-b + root) / (2.0 * a)] {
                if t > 0.0 && t < 1.0 {
                    let v = eval(t);
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                }
            }
        }
    }
    (min_v, max_v)
}

/// Compute the exact 2D bounding box of a cubic Bézier curve segment (`src/svg-path-bounds.ts`).
#[must_use]
pub fn svg_cubic_bezier_bounds_2d(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
) -> SvgBounds {
    let (min_x, max_x) = cubic_bezier_extrema_1d(p0.0, p1.0, p2.0, p3.0);
    let (min_y, max_y) = cubic_bezier_extrema_1d(p0.1, p1.1, p2.1, p3.1);
    SvgBounds {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    }
}

/// Resolve SVG intrinsic width, height, and aspect-ratio presence (`src/svg-projection.ts`)
/// and gradient unit matrix (`src/svg-gradient-paint.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgIntrinsicSize {
    pub width: f64,
    pub height: f64,
    pub has_ratio: bool,
}

pub fn resolve_svg_intrinsic_size(
    style_width_px: Option<f64>,
    style_height_px: Option<f64>,
    view_box_size: Option<(f64, f64)>,
) -> SvgIntrinsicSize {
    let w = style_width_px.filter(|&v| v.is_finite() && v > 0.0);
    let h = style_height_px.filter(|&v| v.is_finite() && v > 0.0);
    let ratio = match (w, h, view_box_size) {
        (Some(width), Some(height), _) => Some(width / height),
        (_, _, Some((vw, vh))) if vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0 => {
            Some(vw / vh)
        }
        _ => None,
    };
    let intrinsic_width = w.unwrap_or_else(|| match (ratio, h) {
        (None, _) => 300.0,
        (Some(r), Some(height)) => height * r,
        (Some(r), None) => 300.0_f64.min(150.0 * r),
    });
    let intrinsic_height = h.unwrap_or_else(|| match ratio {
        None => 150.0,
        Some(r) => intrinsic_width / r,
    });
    SvgIntrinsicSize {
        width: intrinsic_width,
        height: intrinsic_height,
        has_ratio: ratio.is_some(),
    }
}

pub fn resolve_svg_gradient_units_matrix(
    gradient_units: Option<&str>,
    bounds: Option<SvgBounds>,
) -> Result<Option<[f64; 6]>, &'static str> {
    match gradient_units.unwrap_or("objectBoundingBox") {
        "userSpaceOnUse" => Ok(Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])),
        "objectBoundingBox" => {
            let Some(b) = bounds else {
                return Ok(None);
            };
            if b.width == 0.0 || b.height == 0.0 {
                return Ok(None);
            }
            Ok(Some([b.width, 0.0, 0.0, b.height, b.x, b.y]))
        }
        _ => Err("unsupported gradient units"),
    }
}

/// SVG XML image resource limits (`src/svg-image-xml.ts` & `src/svg-image-document.ts`).
pub const SVG_IMAGE_XML_MAX_INPUT_BYTES: usize = 1_048_576;
pub const SVG_IMAGE_XML_MAX_SOURCE_CODE_UNITS: usize = 262_144;
pub const SVG_IMAGE_XML_MAX_NODES: usize = 4_096;
pub const SVG_IMAGE_XML_MAX_ELEMENT_DEPTH: usize = 64;
pub const SVG_IMAGE_XML_MAX_ATTRIBUTES_PER_ELEMENT: usize = 128;
pub const SVG_IMAGE_XML_MAX_NAME_CODE_UNITS: usize = 1_024;
pub const SVG_XML_NAMESPACE: &str = "http://www.w3.org/2000/svg";

pub fn validate_svg_image_xml_limits(
    input_bytes: usize,
    source_code_units: usize,
    nodes: usize,
    element_depth: usize,
) -> Result<(), &'static str> {
    if input_bytes > SVG_IMAGE_XML_MAX_INPUT_BYTES
        || source_code_units > SVG_IMAGE_XML_MAX_SOURCE_CODE_UNITS
        || nodes > SVG_IMAGE_XML_MAX_NODES
        || element_depth > SVG_IMAGE_XML_MAX_ELEMENT_DEPTH
    {
        return Err("SVG XML resource limit exceeded");
    }
    Ok(())
}

#[must_use]
pub fn is_valid_svg_xml_root(local_name: &str, namespace_uri: Option<&str>) -> bool {
    local_name == "svg" && namespace_uri == Some(SVG_XML_NAMESPACE)
}
