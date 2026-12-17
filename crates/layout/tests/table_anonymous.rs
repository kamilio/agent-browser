use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, image_decoder::decode_png, render_page_to_framebuffer};

struct Case {
    name: &'static str,
    body: &'static str,
    css: &'static str,
    rects: &'static [(&'static str, [f32; 4], &'static str)],
    reference: &'static [u8],
}

// Independent Chromium captures at 320x240 and device scale 1. These fixtures
// contain colored boxes without text, so font installation does not affect them.
const CASES: &[Case] = &[
    Case {
        name: "caption-block",
        body: "<table id=t><caption id=a style=\"display:block;height:10px;background:cyan\"></caption><tr><td id=b></td><td id=c></td></tr></table>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 51.0], "table"),
            ("a", [10.0, 7.0, 40.0, 10.0], "block"),
            ("b", [10.0, 24.0, 40.0, 20.0], "table-cell"),
            ("c", [60.0, 24.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 51.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/caption-block.png"),
    },
    Case {
        name: "direct-cells",
        body: "<div id=t><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 34.0], "table"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 34.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/direct-cells.png"),
    },
    Case {
        name: "block-before-row",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 51.0], "table"),
            ("a", [10.0, 7.0, 40.0, 10.0], "block"),
            ("r", [10.0, 24.0, 90.0, 20.0], "table-row"),
            ("b", [10.0, 24.0, 40.0, 20.0], "table-cell"),
            ("c", [60.0, 24.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 51.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/block-before-row.png"),
    },
    Case {
        name: "two-blocks",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;\"></div><div id=b style=\"height:10px;background:cyan;height:15px;background:red;\"></div><div class=row id=r><div id=c class=cell style=\"\"></div><div id=d class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 66.0], "table"),
            ("a", [10.0, 7.0, 40.0, 10.0], "block"),
            ("b", [10.0, 17.0, 40.0, 15.0], "block"),
            ("r", [10.0, 39.0, 90.0, 20.0], "table-row"),
            ("c", [10.0, 39.0, 40.0, 20.0], "table-cell"),
            ("d", [60.0, 39.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 66.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/two-blocks.png"),
    },
    Case {
        name: "mixed-cells",
        body: "<div id=t><div id=a class=cell style=\"\"></div><div id=b style=\"height:10px;background:cyan;width:30px;\"></div><div id=c style=\"height:10px;background:cyan;width:60px;height:15px;background:red;\"></div><div id=d class=cell style=\"\"></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 180.0, 39.0], "table"),
            ("a", [10.0, 7.0, 40.0, 25.0], "table-cell"),
            ("b", [60.0, 7.0, 30.0, 10.0], "block"),
            ("c", [60.0, 17.0, 60.0, 15.0], "block"),
            ("d", [130.0, 7.0, 40.0, 25.0], "table-cell"),
            ("after", [0.0, 39.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/mixed-cells.png"),
    },
    Case {
        name: "row-blocks",
        body: "<div id=t><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b style=\"height:10px;background:cyan;width:30px;\"></div><div id=c style=\"height:10px;background:cyan;width:60px;height:15px;background:red;\"></div><div id=d class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 180.0, 39.0], "table"),
            ("r", [10.0, 7.0, 160.0, 25.0], "table-row"),
            ("a", [10.0, 7.0, 40.0, 25.0], "table-cell"),
            ("b", [60.0, 7.0, 30.0, 10.0], "block"),
            ("c", [60.0, 17.0, 60.0, 15.0], "block"),
            ("d", [130.0, 7.0, 40.0, 25.0], "table-cell"),
            ("after", [0.0, 39.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/row-blocks.png"),
    },
    Case {
        name: "group-cells",
        body: "<div id=t><div class=group id=g><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div><div class=row id=r><div id=c class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 61.0], "table"),
            ("g", [10.0, 7.0, 90.0, 20.0], "table-row-group"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("r", [10.0, 34.0, 90.0, 20.0], "table-row"),
            ("c", [10.0, 34.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 61.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/group-cells.png"),
    },
    Case {
        name: "group-blocks",
        body: "<div id=t><div class=group id=g><div id=a style=\"height:10px;background:cyan;\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div><div id=d style=\"height:10px;background:cyan;height:15px;\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 73.0], "table"),
            ("g", [10.0, 7.0, 90.0, 59.0], "table-row-group"),
            ("a", [10.0, 7.0, 40.0, 10.0], "block"),
            ("r", [10.0, 24.0, 90.0, 20.0], "table-row"),
            ("b", [10.0, 24.0, 40.0, 20.0], "table-cell"),
            ("c", [60.0, 24.0, 40.0, 20.0], "table-cell"),
            ("d", [10.0, 51.0, 40.0, 15.0], "block"),
            ("after", [0.0, 73.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/group-blocks.png"),
    },
    Case {
        name: "hidden-between",
        body: "<div id=t><div id=a class=cell style=\"\"></div> <!-- ignored --> <div style=\"display:none\"></div> <div id=b class=cell style=\"\"></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 34.0], "table"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 34.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/hidden-between.png"),
    },
    Case {
        name: "hidden-in-cell",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;\"></div> <!-- ignored --> <div style=\"display:none\"></div> <div id=b style=\"height:10px;background:cyan;height:15px;\"></div><div class=row id=r><div id=c class=cell style=\"\"></div><div id=d class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 66.0], "table"),
            ("a", [10.0, 7.0, 40.0, 10.0], "block"),
            ("b", [10.0, 17.0, 40.0, 15.0], "block"),
            ("r", [10.0, 39.0, 90.0, 20.0], "table-row"),
            ("c", [10.0, 39.0, 40.0, 20.0], "table-cell"),
            ("d", [60.0, 39.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 66.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/hidden-in-cell.png"),
    },
    Case {
        name: "margins",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;margin:3px 5px 6px 7px;\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 110.0, 60.0], "table"),
            ("a", [17.0, 10.0, 28.0, 10.0], "block"),
            ("r", [10.0, 33.0, 90.0, 20.0], "table-row"),
            ("b", [10.0, 33.0, 40.0, 20.0], "table-cell"),
            ("c", [60.0, 33.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 60.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/margins.png"),
    },
    Case {
        name: "width",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;width:120px;\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 190.0, 51.0], "table"),
            ("a", [10.0, 7.0, 120.0, 10.0], "block"),
            ("r", [10.0, 24.0, 170.0, 20.0], "table-row"),
            ("b", [10.0, 24.0, 120.0, 20.0], "table-cell"),
            ("c", [140.0, 24.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 51.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/width.png"),
    },
    Case {
        name: "rtl",
        body: "<div id=t><div id=a class=cell style=\"\"></div><div id=b style=\"height:10px;background:cyan;width:30px;\"></div><div id=c class=cell style=\"\"></div></div>",
        css: "#t{direction:rtl}",
        rects: &[
            ("t", [0.0, 0.0, 150.0, 34.0], "table"),
            ("a", [100.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 30.0, 10.0], "block"),
            ("c", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 34.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/rtl.png"),
    },
    Case {
        name: "headers",
        body: "<div id=t><div class=foot id=f><div class=row><div id=a class=cell style=\"\"></div></div></div><div class=group id=g><div class=row><div id=b class=cell style=\"\"></div></div></div><div class=head id=h><div class=row><div id=c class=cell style=\"\"></div></div></div></div>",
        css: "",
        rects: &[
            ("t", [0.0, 0.0, 60.0, 88.0], "table"),
            ("f", [10.0, 61.0, 40.0, 20.0], "table-footer-group"),
            ("a", [10.0, 61.0, 40.0, 20.0], "table-cell"),
            ("g", [10.0, 34.0, 40.0, 20.0], "table-row-group"),
            ("b", [10.0, 34.0, 40.0, 20.0], "table-cell"),
            ("h", [10.0, 7.0, 40.0, 20.0], "table-header-group"),
            ("c", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 88.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/headers.png"),
    },
    Case {
        name: "padded",
        body: "<div id=t><div id=a style=\"height:10px;background:cyan;\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div></div>",
        css: "#t{border:3px solid blue;padding:4px}",
        rects: &[
            ("t", [0.0, 0.0, 124.0, 65.0], "table"),
            ("a", [17.0, 14.0, 40.0, 10.0], "block"),
            ("r", [17.0, 31.0, 90.0, 20.0], "table-row"),
            ("b", [17.0, 31.0, 40.0, 20.0], "table-cell"),
            ("c", [67.0, 31.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 65.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/padded.png"),
    },
    Case {
        name: "orphan-rows",
        body: "<div id=t><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div><div class=row id=s><div id=c class=cell style=\"width:80px;\"></div><div id=d class=cell style=\"width:20px;\"></div></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 61.0], "block"),
            ("r", [10.0, 7.0, 130.0, 20.0], "table-row"),
            ("a", [10.0, 7.0, 80.0, 20.0], "table-cell"),
            ("b", [100.0, 7.0, 40.0, 20.0], "table-cell"),
            ("s", [10.0, 34.0, 130.0, 20.0], "table-row"),
            ("c", [10.0, 34.0, 80.0, 20.0], "table-cell"),
            ("d", [100.0, 34.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 61.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-rows.png"),
    },
    Case {
        name: "orphan-cells",
        body: "<div id=t><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 34.0], "block"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 34.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-cells.png"),
    },
    Case {
        name: "orphan-group",
        body: "<div id=t><div class=group id=g><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 34.0], "block"),
            ("g", [10.0, 7.0, 90.0, 20.0], "table-row-group"),
            ("r", [10.0, 7.0, 90.0, 20.0], "table-row"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 34.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-group.png"),
    },
    Case {
        name: "orphan-caption",
        body: "<div id=t><div id=a style=\"display:table-caption;height:10px;background:cyan\"></div><div class=row id=r><div id=b class=cell style=\"\"></div><div id=c class=cell style=\"\"></div></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 44.0], "block"),
            ("a", [0.0, 0.0, 110.0, 10.0], "table-caption"),
            ("r", [10.0, 17.0, 90.0, 20.0], "table-row"),
            ("b", [10.0, 17.0, 40.0, 20.0], "table-cell"),
            ("c", [60.0, 17.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 44.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-caption.png"),
    },
    Case {
        name: "orphan-split",
        body: "<div id=t><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div><div id=sep style=\"width:20px;height:5px;background:black\"></div><div class=row id=s><div id=c class=cell style=\"width:80px;\"></div><div id=d class=cell style=\"width:20px;\"></div></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 73.0], "block"),
            ("r", [10.0, 7.0, 90.0, 20.0], "table-row"),
            ("a", [10.0, 7.0, 40.0, 20.0], "table-cell"),
            ("b", [60.0, 7.0, 40.0, 20.0], "table-cell"),
            ("sep", [0.0, 34.0, 20.0, 5.0], "block"),
            ("s", [10.0, 46.0, 110.0, 20.0], "table-row"),
            ("c", [10.0, 46.0, 80.0, 20.0], "table-cell"),
            ("d", [100.0, 46.0, 20.0, 20.0], "table-cell"),
            ("after", [0.0, 73.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-split.png"),
    },
    Case {
        name: "orphan-merge",
        body: "<div id=t><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div><div id=sep style=\"display:none;width:20px;height:5px;background:black\"></div><div class=row id=s><div id=c class=cell style=\"width:80px;\"></div><div id=d class=cell style=\"width:20px;\"></div></div></div>",
        css: "#t{display:block;width:240px}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 61.0], "block"),
            ("r", [10.0, 7.0, 130.0, 20.0], "table-row"),
            ("a", [10.0, 7.0, 80.0, 20.0], "table-cell"),
            ("b", [100.0, 7.0, 40.0, 20.0], "table-cell"),
            ("sep", [0.0, 0.0, 0.0, 0.0], "none"),
            ("s", [10.0, 34.0, 130.0, 20.0], "table-row"),
            ("c", [10.0, 34.0, 80.0, 20.0], "table-cell"),
            ("d", [100.0, 34.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 61.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-merge.png"),
    },
    Case {
        name: "orphan-rtl",
        body: "<div id=t><div class=row id=r><div id=a class=cell style=\"\"></div><div id=b class=cell style=\"\"></div></div><div class=row id=s><div id=c class=cell style=\"width:80px;\"></div><div id=d class=cell style=\"width:20px;\"></div></div></div>",
        css: "#t{display:block;width:240px;direction:rtl}",
        rects: &[
            ("t", [0.0, 0.0, 240.0, 61.0], "block"),
            ("r", [100.0, 7.0, 130.0, 20.0], "table-row"),
            ("a", [150.0, 7.0, 80.0, 20.0], "table-cell"),
            ("b", [100.0, 7.0, 40.0, 20.0], "table-cell"),
            ("s", [100.0, 34.0, 130.0, 20.0], "table-row"),
            ("c", [150.0, 34.0, 80.0, 20.0], "table-cell"),
            ("d", [100.0, 34.0, 40.0, 20.0], "table-cell"),
            ("after", [0.0, 61.0, 20.0, 5.0], "block"),
        ],
        reference: include_bytes!("fixtures/table-anonymous/orphan-rtl.png"),
    },
];

#[test]
fn anonymous_table_boxes_match_independent_geometry_and_pixels() {
    for case in CASES {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}#t{{display:table;border-spacing:10px 7px;background:yellow}}.row{{display:table-row}}.cell,td{{display:table-cell;width:40px;height:20px;padding:0;background:green}}.group{{display:table-row-group}}.head{{display:table-header-group}}.foot{{display:table-footer-group}}#after{{width:20px;height:5px;background:black}}{}</style><body>{}<div id=after></div>",case.css,case.body), "https://tables.test/", None).unwrap();
        let layout = LayoutTree::compute(&tree, 320., 240.);
        for &(name, expected, display) in case.rects {
            let id = DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap();
            let r = layout.rect_of(id);
            assert_eq!(
                [r.x, r.y, r.width, r.height],
                expected,
                "{} {name}",
                case.name
            );
            assert_eq!(
                layout.style_of(id).unwrap().get_property_value("display"),
                display,
                "{} {name} display",
                case.name
            );
        }
        let actual = render_page_to_framebuffer(&tree, &layout);
        let expected = decode_png(case.reference).unwrap().framebuffer;
        assert_eq!(
            (actual.width, actual.height),
            (expected.width, expected.height),
            "{} image dimensions",
            case.name
        );
        let mut differences = actual
            .pixels
            .iter()
            .zip(&expected.pixels)
            .enumerate()
            .filter(|(_, (a, b))| a != b);
        if let Some((index, (a, b))) = differences.next() {
            panic!(
                "{}: {} differing pixels; first at ({}, {}): {:?} instead of {:?}",
                case.name,
                1 + differences.count(),
                index % 320,
                index / 320,
                a,
                b
            );
        }
    }
}

#[test]
fn anonymous_cells_preserve_collapsed_inline_whitespace() {
    // WPT css/css-tables/anonymous-table-ws-001.html: anonymous table fixup
    // must preserve the ordinary-flow rendering of "a b".
    for contents in [
        "<span>a</span> <span>b</span>",
        "\n <span>a</span> \n\t <span>b</span>\n",
        "<span>a</span> <!-- comment --> <i hidden></i> <span>b</span>",
        "a <span>b</span>",
        "<span>a</span> b",
    ] {
        let render = |display: &str| {
            let tree = parse_html_document(
                &format!("<!doctype html><style>body{{margin:0}}#t{{display:{display};font:16px monospace}}</style><div id=t>{contents}</div>"),
                "https://tables.test/", None,
            ).unwrap();
            let layout = LayoutTree::compute(&tree, 320., 240.);
            render_page_to_framebuffer(&tree, &layout)
        };
        let expected = render("block");
        for display in ["table", "table-row", "table-row-group"] {
            assert_eq!(
                render(display).pixels,
                expected.pixels,
                "{display}: {contents}",
            );
        }
    }
}
