use agent_browser_browsh::{
    BrowshColorMode, BrowshConfig, TerminalAction, TerminalTab, TerminalTabMenu, TerminalView,
    render_browsh_preview,
};
use agent_browser_dom::parse_html_document;
use agent_browser_layout::{LayoutTree, PageSnapshot, SnapshotSearchOptions};

#[test]
fn renders_browsh_half_block_graphics_and_dom_text_overlay() {
    let html = r##"<!doctype html>
    <html>
      <head><title>Zoom Pre-Join</title></head>
      <body style="background-color: #1e293b; color: #ffffff;">
        <h1>Join Meeting</h1>
        <svg width="80" height="40" viewBox="0 0 80 40" style="position:absolute;left:10px;top:190px">
          <rect x="0" y="0" width="80" height="40" fill="#ef4444" />
        </svg>
        <input id="input-for-name" placeholder="Your Name" value="Alice" />
        <button id="join-btn">Join</button>
      </body>
    </html>"##;
    let tree = parse_html_document(html, "https://app.zoom.us/wc/7982110526/join", None)
        .expect("parse html");
    let layout = LayoutTree::compute(&tree, 800.0, 440.0);

    let config = BrowshConfig {
        cols: 80,
        rows: 24,
        show_chrome: true,
        show_refs: true,
        color_mode: BrowshColorMode::TrueColor,
    };
    let frame = render_browsh_preview(&tree, &layout, &config);
    assert_eq!(frame.cols, 80);
    assert_eq!(frame.rows, 24);
    assert_eq!(frame.title, "Zoom Pre-Join");
    assert!(frame.hotspots.len() >= 2);

    let ansi = frame.render(BrowshColorMode::TrueColor);
    assert!(ansi.contains("\x1b[38;2;"));
    assert!(ansi.contains("\x1b[48;2;"));
    assert!(ansi.contains("▀"));
    // At this viewport each terminal half-cell covers 10px. The SVG edge at
    // y=190 splits samples at y=185/195, away from the text overlay rows.
    let edge = frame.cell(1, 10).unwrap();
    assert_eq!(edge.ch, '▀');
    assert_eq!(edge.fg, [30, 41, 59]);
    assert_eq!(edge.bg, [239, 68, 68]);
    assert!(ansi.contains("Join Meeting"));
    assert!(ansi.contains("@e1"));
    assert!(ansi.contains("[Join @e2]"));

    let plain = frame.render(BrowshColorMode::Plain);
    assert!(plain.contains("[Browsh] Zoom Pre-Join"));
    assert!(plain.contains("Join Meeting"));
    assert!(plain.contains("[Alice_ @e1]"));
    assert!(plain.contains("[Join @e2]"));

    // Interactive TerminalView navigation over hotspots and TerminalTabMenu
    let mut view = TerminalView::new();
    assert_eq!(view.handle_key("Enter", &frame), TerminalAction::None);
    assert_eq!(view.prompt_kind.as_deref(), Some("fill"));
    view.handle_key("B", &frame);
    view.handle_key("o", &frame);
    view.handle_key("b", &frame);
    assert_eq!(
        view.handle_key("Enter", &frame),
        TerminalAction::Command(vec!["fill".to_owned(), "@e1".to_owned(), "Bob".to_owned()])
    );
    view.handle_key("j", &frame);
    assert_eq!(
        view.handle_key("Enter", &frame),
        TerminalAction::Command(vec!["click".to_owned(), "@e2".to_owned()])
    );

    let mut tab_menu = TerminalTabMenu::new();
    tab_menu
        .update(vec![
            TerminalTab {
                index: 0,
                id: "tab-1".to_owned(),
                key: "k1".to_owned(),
                selected: true,
                loading: false,
                url: Some("https://app.zoom.us/wc/7982110526/join".to_owned()),
                document_ref: Some("doc-1".to_owned()),
            },
            TerminalTab {
                index: 1,
                id: "tab-2".to_owned(),
                key: "k2".to_owned(),
                selected: false,
                loading: false,
                url: Some("https://example.local/notes".to_owned()),
                document_ref: Some("doc-2".to_owned()),
            },
        ])
        .expect("valid tabs");
    tab_menu.move_selection(1);
    assert_eq!(
        tab_menu.select(),
        Some(vec![
            "tab-select".to_owned(),
            "1".to_owned(),
            "--expected-key=k2".to_owned()
        ])
    );

    // SnapshotSearch over the accessibility tree
    let snap = PageSnapshot::build(&tree, &layout);
    let search = snap.find_in_snapshot("Join", &SnapshotSearchOptions::default());
    assert!(search.matched >= 2);
    assert!(search.matches.iter().any(|m| m.ref_id == "@e2"));
}

#[test]
fn terminal_view_text_actionability_and_snapshot_entry_formatting_work() {
    use agent_browser_browsh::{
        format_terminal_snapshot_entry, is_terminal_entry_actionable, terminal_text,
    };

    assert_eq!(terminal_text("Zoom 🎧"), "Zoom \\u{1f3a7}");
    assert!(is_terminal_entry_actionable(
        "link",
        false,
        Some("https://quora.zoom.us/j/7982110526")
    ));
    assert!(!is_terminal_entry_actionable("link", false, None));
    assert!(!is_terminal_entry_actionable("button", true, None));

    let formatted = format_terminal_snapshot_entry(
        "@e1",
        2,
        "textbox",
        "Your Name",
        false,
        None,
        true,
        None,
        false,
        Some("Bot"),
        false,
        None,
    );
    assert_eq!(formatted, "[@e1]   textbox: Your Name [focused value=Bot]");
}

#[test]
fn terminal_tab_menu_validates_moves_and_confirms_tab_close() {
    use agent_browser_browsh::{TerminalTab, TerminalTabMenu};

    let tabs = vec![
        TerminalTab {
            index: 0,
            id: "tab-1".to_owned(),
            key: "k-1".to_owned(),
            selected: true,
            loading: false,
            url: Some("https://quora.zoom.us/j/7982110526".to_owned()),
            document_ref: Some("doc-1".to_owned()),
        },
        TerminalTab {
            index: 1,
            id: "tab-2".to_owned(),
            key: "k-2".to_owned(),
            selected: false,
            loading: true,
            url: None,
            document_ref: None,
        },
    ];
    let mut menu = TerminalTabMenu::new();
    menu.update(tabs).unwrap();
    assert_eq!(menu.selection, 0);
    menu.move_selection(1);
    assert_eq!(menu.selection, 1);
    menu.begin_close();
    assert!(menu.confirming());
    assert_eq!(
        menu.confirm_close().unwrap(),
        vec![
            "tab-close".to_owned(),
            "1".to_owned(),
            "--expected-key=k-2".to_owned()
        ]
    );
    let lines = menu.lines(2);
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("[loading] [blank tab]"));
}
