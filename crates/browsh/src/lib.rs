use agent_browser_dom::{DocumentTree, NodeId, NodeKind};
use agent_browser_layout::{
    Display, Framebuffer, LayoutTree, PageSnapshot, TextTransform, apply_text_transform,
    parse_rgba, render_page_to_framebuffer,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowshColorMode {
    TrueColor,
    Ansi256,
    Plain,
}

#[derive(Clone, Debug)]
pub struct BrowshConfig {
    pub cols: usize,
    pub rows: usize,
    pub show_chrome: bool,
    pub show_refs: bool,
    pub color_mode: BrowshColorMode,
}

impl Default for BrowshConfig {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            show_chrome: true,
            show_refs: true,
            color_mode: BrowshColorMode::TrueColor,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowshCell {
    pub ch: char,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
}

impl Default for BrowshCell {
    fn default() -> Self {
        Self {
            ch: '▀',
            fg: [255, 255, 255],
            bg: [255, 255, 255],
            bold: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowshHotspot {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    pub col: usize,
    pub row: usize,
}

#[derive(Clone, Debug)]
pub struct BrowshFrame {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<BrowshCell>,
    pub hotspots: Vec<BrowshHotspot>,
    pub url: String,
    pub title: String,
}

impl BrowshFrame {
    pub fn cell(&self, col: usize, row: usize) -> Option<&BrowshCell> {
        if col < self.cols && row < self.rows {
            self.cells.get(row * self.cols + col)
        } else {
            None
        }
    }

    pub fn cell_mut(&mut self, col: usize, row: usize) -> Option<&mut BrowshCell> {
        if col < self.cols && row < self.rows {
            self.cells.get_mut(row * self.cols + col)
        } else {
            None
        }
    }

    /// Blits an RGBA8888 pixel buffer (such as a SoftwareWebGl2Context video gallery)
    /// into a rectangular cell region using half-block (`▀`) 2x vertical sub-pixel sampling.
    pub fn blit_rgba_subregion(
        &mut self,
        start_col: usize,
        start_row: usize,
        target_cols: usize,
        target_rows: usize,
        src_width: u32,
        src_height: u32,
        rgba: &[u8],
    ) {
        if src_width == 0 || src_height == 0 || target_cols == 0 || target_rows == 0 {
            return;
        }
        let expected = (src_width as usize) * (src_height as usize) * 4;
        if rgba.len() < expected {
            return;
        }
        for r in 0..target_rows {
            let dst_row = start_row + r;
            if dst_row >= self.rows {
                break;
            }
            let top_y = (((r * 2) as u64 * u64::from(src_height)) / ((target_rows * 2) as u64))
                .min(u64::from(src_height - 1)) as usize;
            let bot_y = ((((r * 2) + 1) as u64 * u64::from(src_height))
                / ((target_rows * 2) as u64))
                .min(u64::from(src_height - 1)) as usize;
            for c in 0..target_cols {
                let dst_col = start_col + c;
                if dst_col >= self.cols {
                    break;
                }
                let src_x = ((c as u64 * u64::from(src_width)) / (target_cols as u64))
                    .min(u64::from(src_width - 1)) as usize;
                let top_idx = (top_y * (src_width as usize) + src_x) * 4;
                let bot_idx = (bot_y * (src_width as usize) + src_x) * 4;
                let fg = [rgba[top_idx], rgba[top_idx + 1], rgba[top_idx + 2]];
                let bg = [rgba[bot_idx], rgba[bot_idx + 1], rgba[bot_idx + 2]];
                if let Some(cell) = self.cell_mut(dst_col, dst_row) {
                    cell.ch = '▀';
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.bold = false;
                }
            }
        }
    }

    pub fn write_text(
        &mut self,
        col: usize,
        row: usize,
        text: &str,
        fg: [u8; 3],
        bg_override: Option<[u8; 3]>,
        bold: bool,
    ) {
        if row >= self.rows {
            return;
        }
        for (idx, ch) in text.chars().enumerate() {
            let c = col + idx;
            if c >= self.cols {
                break;
            }
            if let Some(cell) = self.cell_mut(c, row) {
                let bg = bg_override.unwrap_or_else(|| average_rgb(cell.fg, cell.bg));
                cell.ch = ch;
                cell.fg = ensure_contrast(fg, bg);
                cell.bg = bg;
                cell.bold = bold;
            }
        }
    }

    pub fn render(&self, mode: BrowshColorMode) -> String {
        match mode {
            BrowshColorMode::TrueColor => self.to_ansi_truecolor(),
            BrowshColorMode::Ansi256 => self.to_ansi_256(),
            BrowshColorMode::Plain => self.to_plain_text(),
        }
    }

    pub fn to_ansi_truecolor(&self) -> String {
        let mut out = String::with_capacity(self.cols * self.rows * 24);
        for r in 0..self.rows {
            let mut prev_fg: Option<[u8; 3]> = None;
            let mut prev_bg: Option<[u8; 3]> = None;
            let mut prev_bold = false;
            for c in 0..self.cols {
                let cell = &self.cells[r * self.cols + c];
                if cell.bold != prev_bold {
                    out.push_str(if cell.bold { "\x1b[1m" } else { "\x1b[22m" });
                    prev_bold = cell.bold;
                }
                if prev_fg != Some(cell.fg) {
                    out.push_str(&format!(
                        "\x1b[38;2;{};{};{}m",
                        cell.fg[0], cell.fg[1], cell.fg[2]
                    ));
                    prev_fg = Some(cell.fg);
                }
                if prev_bg != Some(cell.bg) {
                    out.push_str(&format!(
                        "\x1b[48;2;{};{};{}m",
                        cell.bg[0], cell.bg[1], cell.bg[2]
                    ));
                    prev_bg = Some(cell.bg);
                }
                out.push(cell.ch);
            }
            out.push_str("\x1b[0m");
            if r + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }

    pub fn to_ansi_256(&self) -> String {
        let mut out = String::with_capacity(self.cols * self.rows * 16);
        for r in 0..self.rows {
            for c in 0..self.cols {
                let cell = &self.cells[r * self.cols + c];
                let fg256 = rgb_to_ansi256(cell.fg);
                let bg256 = rgb_to_ansi256(cell.bg);
                if cell.bold {
                    out.push_str("\x1b[1m");
                }
                out.push_str(&format!("\x1b[38;5;{fg256}m\x1b[48;5;{bg256}m{}", cell.ch));
            }
            out.push_str("\x1b[0m");
            if r + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }

    pub fn to_plain_text(&self) -> String {
        let mut out = String::with_capacity((self.cols + 1) * self.rows);
        for r in 0..self.rows {
            let mut line = String::with_capacity(self.cols);
            for c in 0..self.cols {
                let cell = &self.cells[r * self.cols + c];
                if cell.ch == '▀' {
                    let l_top = luminance(cell.fg);
                    let l_bot = luminance(cell.bg);
                    if (l_top - l_bot).abs() < 12.0 {
                        if l_top < 64.0 {
                            line.push('█');
                        } else if l_top < 160.0 {
                            line.push('▒');
                        } else {
                            line.push(' ');
                        }
                    } else if l_top < l_bot {
                        line.push('▀');
                    } else {
                        line.push('▄');
                    }
                } else {
                    line.push(cell.ch);
                }
            }
            out.push_str(line.trim_end());
            if r + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }
}

pub fn render_browsh_preview(
    tree: &DocumentTree,
    layout: &LayoutTree,
    config: &BrowshConfig,
) -> BrowshFrame {
    let fb = render_page_to_framebuffer(tree, layout);
    render_browsh_from_framebuffer(tree, layout, &fb, config)
}

pub fn render_browsh_from_framebuffer(
    tree: &DocumentTree,
    layout: &LayoutTree,
    fb: &Framebuffer,
    config: &BrowshConfig,
) -> BrowshFrame {
    let cols = config.cols.max(20);
    let rows = config.rows.max(6);
    let chrome_top = usize::from(config.show_chrome);
    let chrome_bottom = usize::from(config.show_chrome);
    let body_rows = rows.saturating_sub(chrome_top + chrome_bottom).max(2);

    let snapshot = PageSnapshot::build(tree, layout);
    let mut frame = BrowshFrame {
        cols,
        rows,
        cells: vec![BrowshCell::default(); cols * rows],
        hotspots: Vec::new(),
        url: snapshot.url.clone(),
        title: snapshot.title.clone(),
    };

    // 1. Sample half-block pixels (top half -> fg, bottom half -> bg, glyph '▀')
    for r in 0..body_rows {
        let y_top = (((r * 2) as f32 + 0.5) / ((body_rows * 2) as f32) * (fb.height as f32))
            .floor()
            .clamp(0.0, (fb.height.saturating_sub(1)) as f32) as u32;
        let y_bot = (((r * 2 + 1) as f32 + 0.5) / ((body_rows * 2) as f32) * (fb.height as f32))
            .floor()
            .clamp(0.0, (fb.height.saturating_sub(1)) as f32) as u32;

        for c in 0..cols {
            let x_px = (((c as f32) + 0.5) / (cols as f32) * (fb.width as f32))
                .floor()
                .clamp(0.0, (fb.width.saturating_sub(1)) as f32) as u32;
            let top_rgba = fb.get_pixel(x_px, y_top).unwrap_or([255, 255, 255, 255]);
            let bot_rgba = fb.get_pixel(x_px, y_bot).unwrap_or([255, 255, 255, 255]);
            if let Some(cell) = frame.cell_mut(c, chrome_top + r) {
                cell.ch = '▀';
                cell.fg = [top_rgba[0], top_rgba[1], top_rgba[2]];
                cell.bg = [bot_rgba[0], bot_rgba[1], bot_rgba[2]];
                cell.bold = false;
            }
        }
    }

    let scale_x = (cols as f32) / (fb.width.max(1) as f32);
    let scale_y = (body_rows as f32) / (fb.height.max(1) as f32);

    // 2. Overlay crisp DOM text nodes
    let root = tree.body().ok().flatten().unwrap_or_else(|| tree.root());
    overlay_dom_text(
        tree, layout, root, scale_x, scale_y, chrome_top, body_rows, &mut frame,
    );

    // 3. Overlay interactive controls and @eN accessibility refs
    let mut node_to_ref = std::collections::BTreeMap::new();
    for (ref_id, &nid) in &snapshot.ref_map {
        node_to_ref.insert(nid, ref_id.clone());
    }
    overlay_interactive_controls(
        tree,
        layout,
        &snapshot.nodes,
        &node_to_ref,
        scale_x,
        scale_y,
        chrome_top,
        body_rows,
        config.show_refs,
        &mut frame,
    );

    // 4. Render top and bottom Browsh chrome bars if enabled
    if config.show_chrome {
        for c in 0..cols {
            if let Some(cell) = frame.cell_mut(c, 0) {
                cell.ch = ' ';
                cell.fg = [240, 246, 252];
                cell.bg = [31, 41, 55];
                cell.bold = true;
            }
            if let Some(cell) = frame.cell_mut(c, rows - 1) {
                cell.ch = ' ';
                cell.fg = [209, 213, 219];
                cell.bg = [17, 24, 39];
                cell.bold = false;
            }
        }
        let title_part = if frame.title.is_empty() {
            "Untitled".to_owned()
        } else {
            frame.title.clone()
        };
        let url_part = if frame.url.is_empty() {
            "about:blank".to_owned()
        } else {
            frame.url.clone()
        };
        let header = format!(" [Browsh] {title_part} | {url_part} ");
        frame.write_text(0, 0, &header, [240, 246, 252], Some([31, 41, 55]), true);

        let footer = format!(
            " Refs: {} | {}x{} | Half-Block TrueColor ",
            snapshot.ref_map.len(),
            cols,
            rows
        );
        frame.write_text(
            0,
            rows - 1,
            &footer,
            [167, 243, 208],
            Some([17, 24, 39]),
            false,
        );
    }

    frame
}

#[allow(clippy::too_many_arguments)]
fn overlay_dom_text(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    scale_x: f32,
    scale_y: f32,
    chrome_top: usize,
    body_rows: usize,
    frame: &mut BrowshFrame,
) {
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    if node.get_attribute("hidden").is_some()
        || node
            .get_attribute("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return;
    }
    if let Some(style) = layout.style_of(node_id) {
        if style.display == Display::None || !style.is_visible() {
            return;
        }
    }

    match &node.kind {
        NodeKind::Text => {
            let Some(parent_id) = node.parent else {
                return;
            };
            if let Ok(parent_node) = tree.get(parent_id) {
                let ptag = parent_node.tag_name.to_ascii_lowercase();
                if matches!(
                    ptag.as_str(),
                    "script" | "style" | "template" | "noscript" | "head" | "title"
                ) {
                    return;
                }
                let transform = layout
                    .style_of(parent_id)
                    .map(|st| TextTransform::parse(&st.get_property_value("text-transform")))
                    .unwrap_or(TextTransform::None);
                let text = collapse_ws(&apply_text_transform(&node.data, transform));
                if text.is_empty() {
                    return;
                }
                let rect = layout.rect_of(parent_id);
                let col = ((rect.x * scale_x).round().max(0.0) as usize)
                    .min(frame.cols.saturating_sub(1));
                let rel_row =
                    ((rect.y * scale_y).floor().max(0.0) as usize).min(body_rows.saturating_sub(1));
                let fg_rgba = layout
                    .style_of(parent_id)
                    .map(|st| parse_rgba(&st.color))
                    .unwrap_or([17, 24, 39, 255]);
                let is_bold = matches!(ptag.as_str(), "h1" | "h2" | "h3" | "strong" | "b" | "th");
                frame.write_text(
                    col,
                    chrome_top + rel_row,
                    &text,
                    [fg_rgba[0], fg_rgba[1], fg_rgba[2]],
                    None,
                    is_bold,
                );
            }
        }
        _ => {
            let children = node.children.clone();
            for child in children {
                overlay_dom_text(
                    tree, layout, child, scale_x, scale_y, chrome_top, body_rows, frame,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn overlay_interactive_controls(
    tree: &DocumentTree,
    layout: &LayoutTree,
    nodes: &[agent_browser_layout::AccessibilityNode],
    node_to_ref: &std::collections::BTreeMap<NodeId, String>,
    scale_x: f32,
    scale_y: f32,
    chrome_top: usize,
    body_rows: usize,
    show_refs: bool,
    frame: &mut BrowshFrame,
) {
    for ax in nodes {
        let rect = layout.rect_of(ax.node_id);
        let col = ((rect.x * scale_x).round().max(0.0) as usize).min(frame.cols.saturating_sub(1));
        let rel_row =
            ((rect.y * scale_y).floor().max(0.0) as usize).min(body_rows.saturating_sub(1));
        let term_row = chrome_top + rel_row;

        if let Some(ref_id) = ax.ref_id.as_ref().or_else(|| node_to_ref.get(&ax.node_id)) {
            frame.hotspots.push(BrowshHotspot {
                ref_id: ref_id.clone(),
                role: ax.role.clone(),
                name: ax.name.clone(),
                col,
                row: term_row,
            });

            let badge = if show_refs {
                format!(" {ref_id}")
            } else {
                String::new()
            };
            match ax.role.as_str() {
                "button" => {
                    let label = if ax.name.is_empty() {
                        "Button"
                    } else {
                        ax.name.as_str()
                    };
                    let rendered = format!("[{label}{badge}]");
                    let bg = if ax.disabled {
                        [107, 114, 128]
                    } else {
                        [37, 99, 235]
                    };
                    frame.write_text(col, term_row, &rendered, [255, 255, 255], Some(bg), true);
                }
                "textbox" | "searchbox" | "combobox" => {
                    let is_password = tree
                        .get(ax.node_id)
                        .ok()
                        .and_then(|n| n.get_attribute("type"))
                        .is_some_and(|t| t.eq_ignore_ascii_case("password"));
                    let val = tree
                        .control_value(ax.node_id)
                        .ok()
                        .filter(|v| !v.is_empty())
                        .map(|v| {
                            if is_password {
                                "*".repeat(v.chars().count())
                            } else {
                                v
                            }
                        })
                        .unwrap_or_else(|| ax.name.clone());
                    let rendered = format!("[{val}_{badge}]");
                    frame.write_text(
                        col,
                        term_row,
                        &rendered,
                        [17, 24, 39],
                        Some([243, 244, 246]),
                        false,
                    );
                }
                "checkbox" | "radio" => {
                    let mark = if ax.checked == Some(true) { "x" } else { " " };
                    let rendered = format!("[{mark}] {}{badge}", ax.name);
                    frame.write_text(col, term_row, &rendered, [17, 24, 39], None, false);
                }
                "link" => {
                    let rendered = format!("{}{badge}", ax.name);
                    frame.write_text(col, term_row, &rendered, [29, 78, 216], None, true);
                }
                _ => {}
            }
        }

        if !ax.children.is_empty() {
            overlay_interactive_controls(
                tree,
                layout,
                &ax.children,
                node_to_ref,
                scale_x,
                scale_y,
                chrome_top,
                body_rows,
                show_refs,
                frame,
            );
        }
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn average_rgb(a: [u8; 3], b: [u8; 3]) -> [u8; 3] {
    [
        ((u16::from(a[0]) + u16::from(b[0])) / 2) as u8,
        ((u16::from(a[1]) + u16::from(b[1])) / 2) as u8,
        ((u16::from(a[2]) + u16::from(b[2])) / 2) as u8,
    ]
}

fn luminance(rgb: [u8; 3]) -> f32 {
    0.299 * (rgb[0] as f32) + 0.587 * (rgb[1] as f32) + 0.114 * (rgb[2] as f32)
}

fn ensure_contrast(fg: [u8; 3], bg: [u8; 3]) -> [u8; 3] {
    let diff = (luminance(fg) - luminance(bg)).abs();
    if diff >= 75.0 {
        fg
    } else if luminance(bg) > 128.0 {
        [15, 23, 42]
    } else {
        [248, 250, 252]
    }
}

pub fn rgb_to_ansi256(rgb: [u8; 3]) -> u8 {
    let r = (u16::from(rgb[0]) * 5 / 255) as u8;
    let g = (u16::from(rgb[1]) * 5 / 255) as u8;
    let b = (u16::from(rgb[2]) * 5 / 255) as u8;
    16 + 36 * r + 6 * g + b
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTab {
    pub index: usize,
    pub id: String,
    pub key: String,
    pub selected: bool,
    pub loading: bool,
    pub url: Option<String>,
    pub document_ref: Option<String>,
}

pub fn validate_terminal_tabs(tabs: Vec<TerminalTab>) -> Result<Vec<TerminalTab>, String> {
    if tabs.len() > 128 {
        return Err("Invalid terminal tab list: exceeds 128 tabs".to_owned());
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    let mut total_size = 0usize;
    let mut selected_count = 0usize;

    for (idx, tab) in tabs.iter().enumerate() {
        if tab.index != idx
            || tab.id.is_empty()
            || tab.id.len() > 128
            || tab.key.is_empty()
            || tab.key.len() > 256
            || tab
                .url
                .as_ref()
                .is_some_and(|u| u.is_empty() || u.len() > 16_384)
            || tab
                .document_ref
                .as_ref()
                .is_some_and(|d| d.is_empty() || d.len() > 128)
            || tab.url.is_none() != tab.document_ref.is_none()
            || !ids.insert(tab.id.clone())
            || !keys.insert(tab.key.clone())
        {
            return Err("Invalid terminal tab metadata".to_owned());
        }
        if tab.selected {
            selected_count += 1;
        }
        total_size += tab.id.len()
            + tab.key.len()
            + tab.url.as_ref().map_or(0, String::len)
            + tab.document_ref.as_ref().map_or(0, String::len);
        if total_size > 262_144 {
            return Err("Terminal tab metadata exceeds its limit".to_owned());
        }
    }
    let expected_selected = usize::from(!tabs.is_empty());
    if selected_count != expected_selected {
        return Err("Invalid selected terminal tab".to_owned());
    }
    Ok(tabs)
}

#[derive(Clone, Debug, Default)]
pub struct TerminalTabMenu {
    pub items: Vec<TerminalTab>,
    pub selection: usize,
    closing_key: Option<String>,
}

impl TerminalTabMenu {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, tabs: Vec<TerminalTab>) -> Result<(), String> {
        let prev_key = self.items.get(self.selection).map(|t| t.key.clone());
        let validated = validate_terminal_tabs(tabs)?;
        let retained = prev_key
            .as_ref()
            .and_then(|k| validated.iter().position(|t| &t.key == k));
        self.selection = retained
            .or_else(|| validated.iter().position(|t| t.selected))
            .unwrap_or(0);
        self.items = validated;
        self.closing_key = None;
        Ok(())
    }

    pub fn move_selection(&mut self, distance: isize) {
        if self.items.is_empty() {
            self.selection = 0;
        } else {
            let max_idx = (self.items.len() - 1) as isize;
            let next = ((self.selection as isize) + distance).clamp(0, max_idx);
            self.selection = next as usize;
        }
        self.closing_key = None;
    }

    pub fn confirming(&self) -> bool {
        self.closing_key.is_some()
    }

    pub fn current(&self) -> Option<&TerminalTab> {
        self.items.get(self.selection)
    }

    pub fn begin_close(&mut self) {
        self.closing_key = self.current().map(|t| t.key.clone());
    }

    pub fn cancel_close(&mut self) {
        self.closing_key = None;
    }

    pub fn select(&self) -> Option<Vec<String>> {
        let tab = self.current()?;
        Some(vec![
            "tab-select".to_owned(),
            tab.index.to_string(),
            format!("--expected-key={}", tab.key),
        ])
    }

    pub fn confirm_close(&mut self) -> Option<Vec<String>> {
        let key = self.closing_key.take()?;
        let tab = self.current()?;
        if tab.key == key {
            Some(vec![
                "tab-close".to_owned(),
                tab.index.to_string(),
                format!("--expected-key={key}"),
            ])
        } else {
            None
        }
    }

    pub fn lines(&self, page_size: usize) -> Vec<String> {
        let page_size = page_size.max(1);
        let start = (self.selection + 1).saturating_sub(page_size);
        self.items
            .iter()
            .skip(start)
            .take(page_size)
            .map(|tab| {
                let cursor = if tab.index == self.selection {
                    ">"
                } else {
                    " "
                };
                let active = if tab.selected { "*" } else { " " };
                let loading = if tab.loading { " [loading]" } else { "" };
                let url = tab.url.as_deref().unwrap_or("[blank tab]");
                format!("{cursor} {active} {} {}{loading} {url}", tab.index, tab.id)
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalAction {
    Command(Vec<String>),
    Refresh,
    Quit,
    None,
}

#[derive(Clone, Debug)]
pub struct TerminalView {
    pub status: String,
    pub selected_hotspot: usize,
    pub prompt_kind: Option<String>,
    pub prompt_value: String,
    pub tabs: Option<TerminalTabMenu>,
}

impl Default for TerminalView {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalView {
    pub fn new() -> Self {
        Self {
            status: "g: open URL; q: detach (session stays open)".to_owned(),
            selected_hotspot: 0,
            prompt_kind: None,
            prompt_value: String::new(),
            tabs: None,
        }
    }

    pub fn handle_key(&mut self, key: &str, frame: &BrowshFrame) -> TerminalAction {
        if let Some(kind) = &self.prompt_kind {
            match key {
                "Escape" => {
                    self.prompt_kind = None;
                    self.prompt_value.clear();
                    return TerminalAction::None;
                }
                "Enter" => {
                    let kind_done = kind.clone();
                    let val = std::mem::take(&mut self.prompt_value);
                    self.prompt_kind = None;
                    if kind_done == "open" {
                        return TerminalAction::Command(vec!["open".to_owned(), val]);
                    } else if kind_done == "fill" {
                        if let Some(hs) = frame.hotspots.get(self.selected_hotspot) {
                            return TerminalAction::Command(vec![
                                "fill".to_owned(),
                                hs.ref_id.clone(),
                                val,
                            ]);
                        }
                    }
                    return TerminalAction::None;
                }
                ch if ch.len() == 1 => {
                    self.prompt_value.push_str(ch);
                    return TerminalAction::None;
                }
                _ => return TerminalAction::None,
            }
        }

        if let Some(menu) = &mut self.tabs {
            match key {
                "j" | "ArrowDown" => {
                    menu.move_selection(1);
                    return TerminalAction::None;
                }
                "k" | "ArrowUp" => {
                    menu.move_selection(-1);
                    return TerminalAction::None;
                }
                "Enter" => {
                    let cmd = menu.select();
                    self.tabs = None;
                    return cmd.map_or(TerminalAction::None, TerminalAction::Command);
                }
                "Escape" => {
                    self.tabs = None;
                    return TerminalAction::None;
                }
                _ => return TerminalAction::None,
            }
        }

        match key {
            "q" => TerminalAction::Quit,
            "r" => TerminalAction::Refresh,
            "g" => {
                self.prompt_kind = Some("open".to_owned());
                self.prompt_value.clear();
                TerminalAction::None
            }
            "j" | "ArrowDown" => {
                if !frame.hotspots.is_empty() {
                    self.selected_hotspot =
                        (self.selected_hotspot + 1).min(frame.hotspots.len() - 1);
                }
                TerminalAction::None
            }
            "k" | "ArrowUp" => {
                self.selected_hotspot = self.selected_hotspot.saturating_sub(1);
                TerminalAction::None
            }
            "Enter" => {
                if let Some(hs) = frame.hotspots.get(self.selected_hotspot) {
                    if matches!(hs.role.as_str(), "textbox" | "searchbox" | "combobox") {
                        self.prompt_kind = Some("fill".to_owned());
                        self.prompt_value.clear();
                        TerminalAction::None
                    } else {
                        TerminalAction::Command(vec!["click".to_owned(), hs.ref_id.clone()])
                    }
                } else {
                    TerminalAction::None
                }
            }
            _ => TerminalAction::None,
        }
    }
}

/// Escapes non-printable ASCII characters as `\u{hex}` for terminal output (`src/terminal-view.ts`).
pub fn terminal_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ('\x20'..='\x7e').contains(&ch) {
            out.push(ch);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        }
    }
    out
}

/// Returns whether a snapshot entry is actionable in the terminal view (`src/terminal-view.ts`).
pub fn is_terminal_entry_actionable(role: &str, disabled: bool, href: Option<&str>) -> bool {
    if disabled {
        return false;
    }
    if role == "link" && href.is_some() {
        return true;
    }
    matches!(
        role,
        "button"
            | "textbox"
            | "searchbox"
            | "spinbutton"
            | "checkbox"
            | "radio"
            | "combobox"
            | "listbox"
    )
}

/// Formats a semantic snapshot entry line for the terminal view (`src/terminal-view.ts`).
#[allow(clippy::too_many_arguments)]
pub fn format_terminal_snapshot_entry(
    ref_id: &str,
    depth: usize,
    role: &str,
    name: &str,
    disabled: bool,
    expanded: Option<bool>,
    focused: bool,
    checked: Option<bool>,
    readonly: bool,
    value: Option<&str>,
    is_protected: bool,
    href: Option<&str>,
) -> String {
    let mut states: Vec<String> = Vec::new();
    if disabled {
        states.push("disabled".to_owned());
    }
    if let Some(exp) = expanded {
        states.push(if exp { "expanded" } else { "collapsed" }.to_owned());
    }
    if focused {
        states.push("focused".to_owned());
    }
    if let Some(chk) = checked {
        states.push(if chk { "checked" } else { "unchecked" }.to_owned());
    }
    if readonly {
        states.push("readonly".to_owned());
    }
    if let Some(val) = value {
        if !is_protected {
            states.push(format!("value={val}"));
        }
    }
    if let Some(h) = href {
        states.push(format!("href={h}"));
    }
    let indent = " ".repeat(depth.min(12));
    let state_suffix = if states.is_empty() {
        String::new()
    } else {
        format!(" [{}]", states.join(" "))
    };
    terminal_text(&format!("[{ref_id}] {indent}{role}: {name}{state_suffix}"))
}
