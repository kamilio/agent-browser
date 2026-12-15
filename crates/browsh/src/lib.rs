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
    #[allow(
        clippy::too_many_arguments,
        reason = "Keep source dimensions and destination rectangle explicit in the existing pixel API"
    )]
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
    let snapshot = PageSnapshot::build(tree, layout);
    render_browsh_with_snapshot_and_framebuffer(tree, layout, &snapshot, fb, config)
}

pub fn render_browsh_with_snapshot_and_framebuffer(
    tree: &DocumentTree,
    layout: &LayoutTree,
    snapshot: &PageSnapshot,
    fb: &Framebuffer,
    config: &BrowshConfig,
) -> BrowshFrame {
    let cols = config.cols.max(20);
    let rows = config.rows.max(6);
    let chrome_top = usize::from(config.show_chrome);
    let chrome_bottom = usize::from(config.show_chrome);
    let body_rows = rows.saturating_sub(chrome_top + chrome_bottom).max(2);

    let mut frame = BrowshFrame {
        cols,
        rows,
        cells: vec![BrowshCell::default(); cols * rows],
        hotspots: Vec::new(),
        url: snapshot.url.clone(),
        title: snapshot.title.clone(),
    };

    // 1. Sample half-block pixels (top half -> fg, bottom half -> bg; use space ' ' when uniform, '▀' on high-contrast subpixel edges)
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
            let diff = (i32::from(top_rgba[0]) - i32::from(bot_rgba[0])).abs()
                + (i32::from(top_rgba[1]) - i32::from(bot_rgba[1])).abs()
                + (i32::from(top_rgba[2]) - i32::from(bot_rgba[2])).abs();
            if let Some(cell) = frame.cell_mut(c, chrome_top + r) {
                if diff >= 12 {
                    cell.ch = '▀';
                } else {
                    cell.ch = ' ';
                }
                cell.fg = [top_rgba[0], top_rgba[1], top_rgba[2]];
                cell.bg = [bot_rgba[0], bot_rgba[1], bot_rgba[2]];
                cell.bold = false;
            }
        }
    }

    let mut node_to_ref = std::collections::BTreeMap::new();
    for (ref_id, &nid) in &snapshot.ref_map {
        node_to_ref.insert(nid, ref_id.clone());
    }

    let scale_x = (cols as f32) / (fb.width.max(1) as f32);
    let mut flat_ax_nodes = Vec::new();
    flatten_ax_nodes(&snapshot.nodes, &mut flat_ax_nodes);

    let mut control_labels_lower = std::collections::BTreeSet::<String>::new();
    for ax in &flat_ax_nodes {
        if matches!(
            ax.role.as_str(),
            "textbox" | "searchbox" | "combobox" | "button" | "checkbox" | "link"
        ) && (ax.ref_id.is_some() || node_to_ref.contains_key(&ax.node_id))
        {
            let nm = collapse_ws(&ax.name).to_ascii_lowercase();
            if !nm.is_empty() {
                control_labels_lower.insert(nm);
            }
        }
    }

    let mut rendered_inline_links = std::collections::BTreeSet::<NodeId>::new();
    let mut all_items = Vec::<BrowshVisualItem>::new();
    let mut order_counter = 0usize;

    let root = tree.body().ok().flatten().unwrap_or_else(|| tree.root());
    collect_dom_text_items(
        tree,
        layout,
        root,
        &node_to_ref,
        &mut rendered_inline_links,
        &control_labels_lower,
        cols,
        &mut order_counter,
        &mut all_items,
    );

    collect_interactive_control_items(
        tree,
        layout,
        &flat_ax_nodes,
        &node_to_ref,
        &rendered_inline_links,
        config.show_refs,
        &mut order_counter,
        &mut all_items,
        &mut frame.hotspots,
        scale_x,
        chrome_top,
    );

    if all_items.is_empty() {
        let doc_meta = agent_browser_layout::extract_document_metadata(tree);
        if !snapshot.title.is_empty() {
            all_items.push(BrowshVisualItem {
                tier: 0,
                y: 16.0,
                x: 8.0,
                h: 24.0,
                order: 1,
                text: snapshot
                    .title
                    .chars()
                    .take(cols.saturating_sub(2))
                    .collect(),
                fg: [17, 24, 39],
                bg: None,
                bold: true,
                hotspot: None,
            });
        }
        if let Some((_, desc)) = doc_meta.descriptions.first() {
            all_items.push(BrowshVisualItem {
                tier: 1,
                y: 44.0,
                x: 8.0,
                h: 20.0,
                order: 2,
                text: desc.chars().take(cols.saturating_sub(2)).collect(),
                fg: [55, 65, 81],
                bg: None,
                bold: false,
                hotspot: None,
            });
        }
    }

    // Select items by priority tier so primary controls + headings always fit within body_rows,
    // then sort selected items in natural top-to-bottom, left-to-right order.
    all_items.sort_by_key(|it| {
        (
            it.tier,
            (it.y / 6.0).round() as i32,
            (it.x / 4.0).round() as i32,
            it.order,
        )
    });
    let mut selected_items = Vec::<BrowshVisualItem>::new();
    let max_budget = body_rows.max(1);
    for item in all_items {
        if selected_items.len() >= max_budget {
            break;
        }
        selected_items.push(item);
    }

    selected_items.sort_by_key(|it| {
        (
            (it.y / 6.0).round() as i32,
            (it.x / 4.0).round() as i32,
            it.order,
        )
    });

    let mut cur_row = 0usize;
    let mut cur_line_y: Option<f32> = None;
    let mut row_cursor = vec![0usize; body_rows];

    for item in selected_items {
        if body_rows == 0 {
            break;
        }
        let width = item.text.chars().count().min(cols.saturating_sub(1)).max(1);
        let desired_col =
            ((item.x * scale_x).round().max(0.0) as usize).min(cols.saturating_sub(width));
        let same_visual_line = cur_line_y.is_some_and(|ly| (item.y - ly).abs() <= 8.0);
        let (col, rel_row) = if same_visual_line
            && cur_row < body_rows
            && row_cursor[cur_row] > 0
            && desired_col > row_cursor[cur_row]
            && desired_col + width <= cols
        {
            row_cursor[cur_row] = (desired_col + width).min(cols);
            (desired_col, cur_row)
        } else {
            if cur_line_y.is_some() && cur_row + 1 < body_rows {
                cur_row += 1;
            }
            cur_line_y = Some(item.y);
            let c = if row_cursor[cur_row] == 0 {
                desired_col
            } else if row_cursor[cur_row] + 1 + width <= cols {
                row_cursor[cur_row] + 1
            } else {
                0
            };
            row_cursor[cur_row] = (c + width).min(cols);
            (c, cur_row)
        };
        let term_row = chrome_top + rel_row;
        if let Some(mut hs) = item.hotspot {
            hs.col = col;
            hs.row = term_row;
            frame.hotspots.push(hs);
        }
        frame.write_text(col, term_row, &item.text, item.fg, item.bg, item.bold);
    }

    // 4. Render top and bottom terminal preview chrome bars if enabled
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
                cell.bg = [31, 41, 55];
                cell.bold = false;
            }
        }
        let title_str = if snapshot.title.is_empty() {
            "Untitled"
        } else {
            &snapshot.title
        };
        let header = format!(
            " [Preview] {} | {} ",
            title_str,
            if snapshot.url.is_empty() {
                "about:blank"
            } else {
                &snapshot.url
            }
        );
        let clipped_header: String = header.chars().take(cols).collect();
        frame.write_text(
            0,
            0,
            &clipped_header,
            [240, 246, 252],
            Some([31, 41, 55]),
            true,
        );

        let footer = format!(
            " Refs: {} | {}x{} | ▀ Half-Block TrueColor ",
            frame.hotspots.len(),
            cols,
            rows
        );
        let clipped_footer: String = footer.chars().take(cols).collect();
        frame.write_text(
            0,
            rows - 1,
            &clipped_footer,
            [156, 163, 175],
            Some([31, 41, 55]),
            false,
        );
    }

    frame
}

fn flatten_ax_nodes<'a>(
    nodes: &'a [agent_browser_layout::AccessibilityNode],
    out: &mut Vec<&'a agent_browser_layout::AccessibilityNode>,
) {
    for ax in nodes {
        out.push(ax);
        if !ax.children.is_empty() {
            flatten_ax_nodes(&ax.children, out);
        }
    }
}

#[allow(dead_code)]
struct BrowshVisualItem {
    tier: u8,
    y: f32,
    x: f32,
    h: f32,
    order: usize,
    text: String,
    fg: [u8; 3],
    bg: Option<[u8; 3]>,
    bold: bool,
    hotspot: Option<BrowshHotspot>,
}

#[allow(dead_code)]
fn allocate_row_and_col(
    desired_col: usize,
    desired_row: usize,
    item_len: usize,
    cols: usize,
    body_rows: usize,
    row_cursor: &mut [usize],
) -> Option<(usize, usize)> {
    if body_rows == 0 || cols == 0 {
        return None;
    }
    let mut r = desired_row.min(body_rows.saturating_sub(1));
    let width = item_len.min(cols.saturating_sub(1)).max(1);
    while r < body_rows {
        let cur = row_cursor[r];
        if cur == 0 {
            let c = desired_col.min(cols.saturating_sub(width));
            row_cursor[r] = (c + width).min(cols);
            return Some((c, r));
        }
        if desired_col > cur && desired_col + width <= cols {
            row_cursor[r] = (desired_col + width).min(cols);
            return Some((desired_col, r));
        }
        r += 1;
    }
    for (fallback_r, cursor) in row_cursor
        .iter_mut()
        .enumerate()
        .take(desired_row.min(body_rows))
    {
        if *cursor == 0 {
            let c = desired_col.min(cols.saturating_sub(width));
            *cursor = (c + width).min(cols);
            return Some((c, fallback_r));
        }
    }
    None
}

fn collect_inline_paragraph_text(
    tree: &DocumentTree,
    node_id: NodeId,
    node_to_ref: &std::collections::BTreeMap<NodeId, String>,
    links_out: &mut Vec<NodeId>,
    buf: &mut String,
) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return true;
    };
    if node.get_attribute("hidden").is_some()
        || node
            .get_attribute("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            if node.data.starts_with(|c: char| c.is_ascii_uppercase())
                && buf
                    .ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | ':'))
            {
                buf.push(' ');
            }
            buf.push_str(&node.data);
            true
        }
        NodeKind::Element => {
            let tag = node.tag_name.to_ascii_lowercase();
            if matches!(
                tag.as_str(),
                "button"
                    | "input"
                    | "select"
                    | "textarea"
                    | "div"
                    | "p"
                    | "ul"
                    | "ol"
                    | "table"
                    | "form"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "nav"
                    | "main"
            ) {
                return false;
            }
            if matches!(
                tag.as_str(),
                "script" | "style" | "template" | "noscript" | "svg"
            ) {
                return true;
            }
            if tag == "br" {
                buf.push(' ');
                return true;
            }
            if tag == "a" && node_to_ref.contains_key(&node_id) {
                links_out.push(node_id);
            }
            for &child in &node.children {
                if !collect_inline_paragraph_text(tree, child, node_to_ref, links_out, buf) {
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_dom_text_items(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    node_to_ref: &std::collections::BTreeMap<NodeId, String>,
    rendered_inline_links: &mut std::collections::BTreeSet<NodeId>,
    control_labels_lower: &std::collections::BTreeSet<String>,
    cols: usize,
    order_counter: &mut usize,
    items: &mut Vec<BrowshVisualItem>,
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
    if let Some(style) = layout.style_of(node_id)
        && style.display == Display::None
    {
        return;
    }
    if node_to_ref.contains_key(&node_id) {
        return;
    }

    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            let Some(parent_id) = node.parent else {
                return;
            };
            if let Ok(parent_node) = tree.get(parent_id) {
                let ptag = parent_node.tag_name.to_ascii_lowercase();
                if matches!(
                    ptag.as_str(),
                    "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "head"
                        | "title"
                        | "button"
                        | "option"
                ) {
                    return;
                }
                let mut cur_anc = Some(parent_id);
                while let Some(aid) = cur_anc {
                    if node_to_ref.contains_key(&aid) {
                        return;
                    }
                    cur_anc = tree.get(aid).ok().and_then(|n| n.parent);
                }
                let transform = layout
                    .style_of(parent_id)
                    .map(|st| TextTransform::parse(&st.get_property_value("text-transform")))
                    .unwrap_or(TextTransform::None);
                let raw_text = collapse_ws(&apply_text_transform(&node.data, transform));
                let mut trimmed_text = raw_text
                    .trim_start_matches(['(', ')', '[', ']'])
                    .trim_end_matches(['(', '[', '¶', '🔗', '§'])
                    .trim()
                    .to_owned();
                while trimmed_text.ends_with(')')
                    && trimmed_text.matches(')').count() > trimmed_text.matches('(').count()
                {
                    trimmed_text.pop();
                }
                let text = trimmed_text.trim().to_owned();
                let is_heading = matches!(ptag.as_str(), "h1" | "h2" | "h3");
                if text.is_empty()
                    || !text.chars().any(char::is_alphanumeric)
                    || (text.starts_with('$') && text.ends_with(");") && text.contains('='))
                    || (!is_heading && control_labels_lower.contains(&text.to_ascii_lowercase()))
                {
                    return;
                }
                let clipped: String = text.chars().take(cols.saturating_sub(2)).collect();
                let rect = layout.rect_of(parent_id);
                let fg_rgba = layout
                    .style_of(parent_id)
                    .map(|st| parse_rgba(&st.color))
                    .unwrap_or([17, 24, 39, 255]);
                let is_bold = is_heading || matches!(ptag.as_str(), "strong" | "b" | "th");
                let tier = if is_heading { 0 } else { 1 };
                *order_counter += 1;
                items.push(BrowshVisualItem {
                    tier,
                    y: rect.y,
                    x: rect.x,
                    h: rect.height,
                    order: *order_counter,
                    text: clipped,
                    fg: [fg_rgba[0], fg_rgba[1], fg_rgba[2]],
                    bg: None,
                    bold: is_bold,
                    hotspot: None,
                });
            }
        }
        _ => {
            if matches!(node.kind, NodeKind::Element) {
                let etag = node.tag_name.to_ascii_lowercase();
                if matches!(
                    etag.as_str(),
                    "p" | "li" | "h1" | "h2" | "h3" | "h4" | "label" | "div" | "span"
                ) && node.children.len() > 1
                {
                    let mut inline_links = Vec::new();
                    let mut combined = String::new();
                    let mut is_pure_inline = true;
                    for &ch in &node.children {
                        if !collect_inline_paragraph_text(
                            tree,
                            ch,
                            node_to_ref,
                            &mut inline_links,
                            &mut combined,
                        ) {
                            is_pure_inline = false;
                            break;
                        }
                    }
                    let clean = collapse_ws(&combined);
                    if is_pure_inline
                        && !clean.is_empty()
                        && !control_labels_lower.contains(&clean.to_ascii_lowercase())
                    {
                        for lid in inline_links {
                            rendered_inline_links.insert(lid);
                        }
                        let clipped: String = clean.chars().take(cols.saturating_sub(2)).collect();
                        let rect = layout.rect_of(node_id);
                        let fg_rgba = layout
                            .style_of(node_id)
                            .map(|st| parse_rgba(&st.color))
                            .unwrap_or([17, 24, 39, 255]);
                        let is_heading = matches!(etag.as_str(), "h1" | "h2" | "h3");
                        let tier = if is_heading { 0 } else { 1 };
                        *order_counter += 1;
                        items.push(BrowshVisualItem {
                            tier,
                            y: rect.y,
                            x: rect.x,
                            h: rect.height,
                            order: *order_counter,
                            text: clipped,
                            fg: [fg_rgba[0], fg_rgba[1], fg_rgba[2]],
                            bg: None,
                            bold: is_heading,
                            hotspot: None,
                        });
                        return;
                    }
                }
            }
            let children = node.children.clone();
            for child in children {
                collect_dom_text_items(
                    tree,
                    layout,
                    child,
                    node_to_ref,
                    rendered_inline_links,
                    control_labels_lower,
                    cols,
                    order_counter,
                    items,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_interactive_control_items(
    tree: &DocumentTree,
    layout: &LayoutTree,
    flat_ax_nodes: &[&agent_browser_layout::AccessibilityNode],
    node_to_ref: &std::collections::BTreeMap<NodeId, String>,
    rendered_inline_links: &std::collections::BTreeSet<NodeId>,
    show_refs: bool,
    order_counter: &mut usize,
    items: &mut Vec<BrowshVisualItem>,
    hotspots: &mut Vec<BrowshHotspot>,
    scale_x: f32,
    chrome_top: usize,
) {
    let mut link_count = 0usize;
    for ax in flat_ax_nodes {
        let Some(ref_id) = ax.ref_id.as_ref().or_else(|| node_to_ref.get(&ax.node_id)) else {
            continue;
        };
        if ax.role == "checkbox" && ax.name.trim().is_empty() {
            continue;
        }
        let rect = layout.rect_of(ax.node_id);
        if ax.role == "link" && rendered_inline_links.contains(&ax.node_id) {
            hotspots.push(BrowshHotspot {
                ref_id: ref_id.clone(),
                role: ax.role.clone(),
                name: ax.name.clone(),
                col: (rect.x * scale_x).round().max(0.0) as usize,
                row: chrome_top,
            });
            continue;
        }
        let badge = if show_refs {
            format!(" {ref_id}")
        } else {
            String::new()
        };
        let (rendered, fg, bg_opt, bold, tier) = match ax.role.as_str() {
            "button" => {
                let raw_btn_lbl = if !ax.name.trim().is_empty() {
                    collapse_ws(ax.name.trim())
                } else if let Some(v) = ax.value.as_deref().filter(|v| !v.trim().is_empty()) {
                    collapse_ws(v.trim())
                } else if let Some(v) = tree
                    .get(ax.node_id)
                    .ok()
                    .and_then(|n| {
                        n.get_attribute("value")
                            .or_else(|| n.get_attribute("title"))
                    })
                    .filter(|v| !v.trim().is_empty())
                {
                    collapse_ws(v.trim())
                } else {
                    continue;
                };
                if raw_btn_lbl.eq_ignore_ascii_case("button") {
                    continue;
                }
                let lower_btn = raw_btn_lbl.to_ascii_lowercase();
                let is_utility_btn = lower_btn.contains("toggle")
                    || (lower_btn.starts_with("move ") && lower_btn.contains("sidebar"))
                    || lower_btn.starts_with("hide ")
                    || lower_btn.starts_with("go to slide")
                    || lower_btn == "previous slide"
                    || lower_btn == "next slide"
                    || lower_btn.contains("clipboard")
                    || lower_btn.starts_with("copy ")
                    || lower_btn.contains("tooltip")
                    || lower_btn.contains("copy link")
                    || lower_btn.contains("embed")
                    || lower_btn.contains("notification")
                    || lower_btn.contains("expand/collapse")
                    || lower_btn.contains("submenu")
                    || lower_btn.contains("close ")
                    || lower_btn == "close"
                    || lower_btn.contains("drawer")
                    || lower_btn.contains("theme")
                    || lower_btn.contains("set view")
                    || lower_btn.contains("grid settings");
                if is_utility_btn {
                    continue;
                }
                let label: String = raw_btn_lbl.chars().take(22).collect();
                let bg = if ax.disabled {
                    [107, 114, 128]
                } else {
                    [37, 99, 235]
                };
                (
                    format!("[{label}{badge}]"),
                    [255, 255, 255],
                    Some(bg),
                    true,
                    0u8,
                )
            }
            "textbox" | "searchbox" | "combobox" => {
                let raw_check = ax.value.as_deref().unwrap_or("").trim();
                if raw_check.starts_with("<iframe") || ax.name.trim().starts_with("<iframe") {
                    continue;
                }
                let is_pwd = tree
                    .get(ax.node_id)
                    .ok()
                    .and_then(|n| n.get_attribute("type"))
                    .is_some_and(|t| t.eq_ignore_ascii_case("password"))
                    || (ax.name.len() <= 32 && ax.name.to_ascii_lowercase().contains("password"));
                let raw_val = ax.value.as_deref().unwrap_or("");
                let masked_val: String = if is_pwd && !raw_val.is_empty() {
                    "*".repeat(raw_val.chars().count().min(16))
                } else {
                    raw_val.chars().take(16).collect()
                };
                let fallback_txt = collapse_ws(&tree.text_content(ax.node_id).unwrap_or_default());
                let attr_name = tree
                    .get(ax.node_id)
                    .ok()
                    .and_then(|n| {
                        n.get_attribute("placeholder")
                            .or_else(|| n.get_attribute("name"))
                    })
                    .unwrap_or("");
                let val_or_ph: String = if !masked_val.is_empty() {
                    collapse_ws(&masked_val)
                } else if !ax.name.is_empty() {
                    collapse_ws(&ax.name).chars().take(18).collect()
                } else if !fallback_txt.is_empty() {
                    fallback_txt.chars().take(18).collect()
                } else if !attr_name.is_empty() {
                    collapse_ws(attr_name).chars().take(18).collect()
                } else {
                    continue;
                };
                (
                    format!("[{val_or_ph}_{badge}]"),
                    [17, 24, 39],
                    Some([243, 244, 246]),
                    false,
                    0u8,
                )
            }
            "checkbox" => {
                let mark = if ax.checked == Some(true) { "x" } else { " " };
                let lbl: String = collapse_ws(&ax.name).chars().take(18).collect();
                (
                    format!("[{mark}] {lbl}{badge}"),
                    [17, 24, 39],
                    None,
                    false,
                    0u8,
                )
            }
            "link" => {
                let raw_lbl = if !ax.name.trim().is_empty() {
                    collapse_ws(ax.name.trim())
                } else if let Some(t) = tree
                    .get(ax.node_id)
                    .ok()
                    .and_then(|n| {
                        n.get_attribute("title")
                            .or_else(|| n.get_attribute("aria-label"))
                    })
                    .filter(|v| !v.trim().is_empty())
                {
                    collapse_ws(t.trim())
                } else {
                    continue;
                };
                let label: String = raw_lbl.chars().take(20).collect();
                link_count += 1;
                let t = if link_count <= 8 { 1u8 } else { 2u8 };
                (format!("{label}{badge}"), [37, 99, 235], None, true, t)
            }
            _ => {
                let fallback_label = if !ax.name.is_empty() {
                    collapse_ws(&ax.name)
                } else {
                    collapse_ws(&tree.text_content(ax.node_id).unwrap_or_default())
                };
                if !fallback_label.is_empty() {
                    let lbl: String = fallback_label.chars().take(22).collect();
                    (
                        format!("[{lbl}{badge}]"),
                        [255, 255, 255],
                        Some([37, 99, 235]),
                        true,
                        1u8,
                    )
                } else if show_refs {
                    (
                        ref_id.clone(),
                        [16, 185, 129],
                        Some([17, 24, 39]),
                        true,
                        1u8,
                    )
                } else {
                    continue;
                }
            }
        };

        *order_counter += 1;
        items.push(BrowshVisualItem {
            tier,
            y: rect.y,
            x: rect.x,
            h: rect.height,
            order: *order_counter,
            text: rendered,
            fg,
            bg: bg_opt,
            bold,
            hotspot: Some(BrowshHotspot {
                ref_id: ref_id.clone(),
                role: ax.role.clone(),
                name: ax.name.clone(),
                col: 0,
                row: 0,
            }),
        });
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
                    } else if kind_done == "fill"
                        && let Some(hs) = frame.hotspots.get(self.selected_hotspot)
                    {
                        return TerminalAction::Command(vec![
                            "fill".to_owned(),
                            hs.ref_id.clone(),
                            val,
                        ]);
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
    if let Some(val) = value
        && !is_protected
    {
        states.push(format!("value={val}"));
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
