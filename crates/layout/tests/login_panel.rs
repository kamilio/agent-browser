use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, evaluate_media_query};

#[test]
fn device_breakpoints_do_not_force_mobile_login_on_desktop() {
    assert!(!evaluate_media_query(
        "only screen and (max-device-width:480px)",
        1100.0,
        900.0
    ));
    assert!(evaluate_media_query(
        "only screen and (max-device-width:480px)",
        400.0,
        900.0
    ));
    let tree = parse_html_document("<style>body{margin:0}#login{width:400px;margin:100px auto 8px;position:relative}@media only screen and (max-device-width:480px){#login{width:100%;margin-top:0}}</style><main id='login'><input></main>", "https://login.example/", None).unwrap();
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "login")
        .unwrap()
        .unwrap();
    let desktop = LayoutTree::compute(&tree, 1100.0, 900.0).rect_of(id);
    assert_eq!((desktop.x, desktop.y, desktop.width), (350.0, 100.0, 400.0));
    let mobile = LayoutTree::compute(&tree, 400.0, 900.0).rect_of(id);
    assert_eq!((mobile.x, mobile.y, mobile.width), (0.0, 0.0, 400.0));
}

#[test]
fn auto_margins_follow_shorthand_order_and_max_width() {
    for (css, x, y) in [
        ("width:400px;margin:10px auto 30px", 350.0, 10.0),
        (
            "width:400px;margin:10px auto 30px;margin-left:20px",
            20.0,
            10.0,
        ),
        (
            "width:400px;margin-left:20px;margin:10px auto 30px",
            350.0,
            10.0,
        ),
        ("width:400px;margin:10px auto 30px 20px", 20.0, 10.0),
        ("max-width:400px;margin:0 auto", 350.0, 0.0),
        ("width:400px;margin-left:auto;margin-right:20px", 680.0, 0.0),
    ] {
        let tree = parse_html_document(
            &format!("<style>body{{margin:0}}#login{{{css}}}</style><div id='login'>Login</div>"),
            "https://login.example/",
            None,
        )
        .unwrap();
        let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "login")
            .unwrap()
            .unwrap();
        let rect = LayoutTree::compute(&tree, 1100.0, 900.0).rect_of(id);
        assert_eq!((rect.x, rect.y, rect.width), (x, y, 400.0), "{css}");
    }
}

#[test]
fn inline_login_links_use_text_width_before_placing_the_next_link() {
    let tree = parse_html_document("<style>body{margin:0}.footer{width:316px}a{display:inline}</style><div class='footer'><a id='forgot'>Forgot password?</a><a id='unlock'><span>Unlock account?</span></a><a id='help'>Help</a></div>", "https://login.example/", None).unwrap();
    let rect = |layout: &LayoutTree, name| {
        layout.rect_of(
            DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap(),
        )
    };
    let layout = LayoutTree::compute(&tree, 1100.0, 900.0);
    let forgot = rect(&layout, "forgot");
    let unlock = rect(&layout, "unlock");
    let help = rect(&layout, "help");
    assert!(forgot.width >= 15.0 * 8.0);
    assert!(unlock.x >= forgot.right());
    assert!(help.x >= unlock.right());
    assert_eq!(forgot.y, help.y);
    assert_eq!(forgot.height, 16.0);
}

#[test]
fn column_flex_login_footer_stacks_links_even_when_they_are_inline() {
    let tree = parse_html_document("<style>body{margin:0}.footer{display:flex;flex-direction:column;width:316px}.footer a{width:fit-content;padding:4px 0}</style><div class='footer'><a id='forgot'>Forgot password?</a><a id='unlock'>Unlock account?</a><a id='help'>Help</a></div>", "https://login.example/", None).unwrap();
    let layout = LayoutTree::compute(&tree, 1100.0, 900.0);
    let rect = |name| {
        layout.rect_of(
            DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap(),
        )
    };
    let first = rect("forgot");
    let next = rect("unlock");
    let last = rect("help");
    assert_eq!(first.x, next.x);
    assert_eq!(next.x, last.x);
    assert!(next.y >= first.bottom());
    assert!(last.y >= next.bottom());
    assert!(first.width >= 120.0);
}
