use agent_browser_dom::{DocumentQueries, DocumentTree, parse_html_document};
use agent_browser_layout::{
    FlexJustification, FlexLineItemInput, LayoutTree, Rect, render_page_to_framebuffer,
    resolve_flex_line_items,
};

fn rect(tree: &DocumentTree, layout: &LayoutTree, id: &str) -> Rect {
    layout.rect_of(
        DocumentQueries::get_element_by_id(tree, tree.root(), id)
            .unwrap()
            .unwrap(),
    )
}

#[test]
fn nested_header_assigns_space_before_laying_out_search_and_hit_targets() {
    let tree = parse_html_document(
        include_str!("fixtures/nested-flex-header.html"),
        "https://example.test",
        None,
    )
    .unwrap();
    let layout = LayoutTree::compute(&tree, 1280.0, 900.0);
    // Independent Chromium reference for this fixture: logo 194, left 684,
    // search 450, right 548. The search center must remain unobstructed.
    let query = DocumentQueries::get_element_by_id(&tree, tree.root(), "query")
        .unwrap()
        .unwrap();
    assert_eq!(rect(&tree, &layout, "logo").width, 194.0);
    assert_eq!(rect(&tree, &layout, "left").width, 684.0);
    assert_eq!(
        rect(&tree, &layout, "query"),
        Rect {
            x: 238.0,
            y: 12.0,
            width: 450.0,
            height: 32.0
        }
    );
    assert_eq!(
        rect(&tree, &layout, "right"),
        Rect {
            x: 708.0,
            y: 8.0,
            width: 548.0,
            height: 40.0
        }
    );
    assert_eq!(layout.element_from_point(463.0, 28.0), Some(query));
    let frame = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(frame.get_pixel(463, 28), Some([20, 180, 80, 255]));
    assert_eq!(frame.get_pixel(720, 28), Some([200, 30, 40, 255]));
    // At a larger viewport the search's max-width leaves unused space inside
    // the left column, without moving the right column out of the header.
    let wide = LayoutTree::compute(&tree, 1600.0, 900.0);
    assert_eq!(rect(&tree, &wide, "query").width, 612.0);
    assert_eq!(rect(&tree, &wide, "right").right(), 1576.0);
}

#[test]
fn flex_percentages_shrink_descendants_and_keep_padding_margins_and_gaps() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #row { display: flex; width: 300px; gap: 20px; }
        .item { width: 75%; min-width: 0; margin: 0 5px; padding: 0 10px; }
        .inner { width: 100%; height: 20px; }
        </style><div id="row"><div class="item" id="a"><div class="inner" id="inside"></div></div><div class="item" id="b"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(rect(&tree, &layout, "a").width, 130.0);
    assert_eq!(rect(&tree, &layout, "a").x, 5.0);
    assert_eq!(rect(&tree, &layout, "b").x, 165.0);
    // Descendant percentages resolve against the assigned content box.
    assert_eq!(rect(&tree, &layout, "inside").width, 110.0);
}

#[test]
fn flex_content_minimum_can_be_overridden_and_shorthands_reset_longhands() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } .row { display: flex; width: 100px; }
        .item { flex: 1; } #shrink { min-width: 0; }
        #fixed { flex-shrink: 0; flex: 1 1; } #none { flex: none; width: 20px; }
        </style><div class="row"><div class="item" id="word">abcdefghij</div><div class="item" id="shrink">abcdefghij</div></div>
        <div class="row"><div id="fixed"></div><div id="none"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(rect(&tree, &layout, "word").width, 80.0);
    assert_eq!(rect(&tree, &layout, "shrink").width, 20.0);
    assert_eq!(rect(&tree, &layout, "fixed").width, 80.0);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "fixed")
        .unwrap()
        .unwrap();
    let style = layout.style_of(id).unwrap();
    assert_eq!(style.get_property_value("flex-shrink"), "1");
    assert_eq!(style.get_property_value("flex-basis"), "0%");
}

#[test]
fn basis_cannot_split_factors_and_fixed_blocks_contribute_to_their_parent_minimum() {
    use agent_browser_layout::parse_flex_declarations;
    for invalid in ["1 auto 1", "1 0% 1", "1 2 3", "none 1", "-1px 1"] {
        assert_eq!(parse_flex_declarations("flex", invalid), None, "{invalid}");
    }
    assert_eq!(
        parse_flex_declarations("flex", "12px 1 2"),
        parse_flex_declarations("flex", "1 2 12px")
    );
    let tree = parse_html_document(
        "<body style='margin:0'><div style='display:flex;width:40px'><div id='outer'><div style='width:100px'></div></div></div>",
        "https://example.test", None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(rect(&tree, &layout, "outer").width, 100.0);
}

#[test]
fn flex_line_redistributes_after_constraints_and_respects_fractional_factors() {
    let item = FlexLineItemInput {
        base_size: 0.0,
        min_size: 0.0,
        max_size: None,
        grow: 1.0,
        shrink: 1.0,
        border_padding: 0.0,
        margin_start: Some(0.0),
        margin_end: Some(0.0),
    };
    for (inputs, main, expected) in [
        (
            vec![
                FlexLineItemInput {
                    max_size: Some(100.0),
                    ..item
                },
                item,
            ],
            400.0,
            vec![100.0, 300.0],
        ),
        (
            vec![
                FlexLineItemInput {
                    min_size: 180.0,
                    ..item
                },
                item,
            ],
            300.0,
            vec![180.0, 120.0],
        ),
        (
            vec![
                FlexLineItemInput {
                    base_size: 200.0,
                    min_size: 180.0,
                    ..item
                },
                FlexLineItemInput {
                    base_size: 200.0,
                    ..item
                },
            ],
            300.0,
            vec![180.0, 120.0],
        ),
        (
            vec![FlexLineItemInput { grow: 0.25, ..item }; 2],
            400.0,
            vec![100.0, 100.0],
        ),
        (
            vec![
                FlexLineItemInput {
                    min_size: 150.0,
                    max_size: Some(100.0),
                    ..item
                },
                item,
            ],
            200.0,
            vec![150.0, 50.0],
        ),
    ] {
        let line =
            resolve_flex_line_items(&inputs, main, 0.0, FlexJustification::FlexStart).unwrap();
        assert_eq!(
            line.items
                .iter()
                .map(|i| i.content_size)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn absolute_search_buttons_shrink_to_content_and_use_flex_static_alignment() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #search { position: relative; display: flex; width: 500px; height: 48px; align-items: center; }
        #input { width: 100%; height: 32px; }
        #buttons { position: absolute; display: flex; right: 2px; height: 32px; align-items: center; }
        button { width: 30px; height: 30px; margin: 0 1px 0 8px; padding: 0; }
        #stretch { position: absolute; left: 10px; right: 20px; top: 60px; height: 10px; }
        </style><div id="search"><input id="input"><div id="buttons"><button></button></div><div id="stretch"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(
        rect(&tree, &layout, "buttons"),
        Rect {
            x: 459.0,
            y: 8.0,
            width: 39.0,
            height: 32.0
        }
    );
    assert_eq!(
        rect(&tree, &layout, "stretch"),
        Rect {
            x: 10.0,
            y: 60.0,
            width: 470.0,
            height: 10.0
        }
    );
    let input = DocumentQueries::get_element_by_id(&tree, tree.root(), "input")
        .unwrap()
        .unwrap();
    assert_eq!(layout.element_from_point(250.0, 24.0), Some(input));
}

#[test]
fn flex_flow_wrap_keeps_full_width_sections_on_separate_lines() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #row { display: flex; flex-flow: row wrap; width: 500px; gap: 40px; }
        .section { width: 100%; height: 60px; } #first { background: rgb(20,180,80); }
        #second { background: rgb(200,30,40); } #hidden { display: none; }
        #overlay { position: absolute; left: 490px; top: 0; width: 10px; height: 10px; }
        </style><div id="row"><div id="first" class="section"></div><div id="hidden"></div><div id="overlay"></div><div id="second" class="section"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(
        rect(&tree, &layout, "first"),
        Rect {
            x: 0.0,
            y: 0.0,
            width: 500.0,
            height: 60.0
        }
    );
    assert_eq!(
        rect(&tree, &layout, "second"),
        Rect {
            x: 0.0,
            y: 100.0,
            width: 500.0,
            height: 60.0
        }
    );
    assert_eq!(rect(&tree, &layout, "row").height, 160.0);
    let first = DocumentQueries::get_element_by_id(&tree, tree.root(), "first")
        .unwrap()
        .unwrap();
    assert_eq!(layout.element_from_point(250.0, 30.0), Some(first));
    let frame = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(frame.get_pixel(250, 30), Some([20, 180, 80, 255]));
    assert_eq!(frame.get_pixel(250, 130), Some([200, 30, 40, 255]));
    let row = DocumentQueries::get_element_by_id(&tree, tree.root(), "row")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout
            .style_of(row)
            .unwrap()
            .get_property_value("flex-wrap"),
        "wrap"
    );
}

#[test]
fn wrapped_lines_grow_independently_and_use_separate_axis_gaps() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #row { display: flex; flex-wrap: wrap; width: 250px; gap: 30px 20px; }
        .item { flex: 1 1 100px; height: 20px; }
        </style><div id="row"><div id="a" class="item"></div><div id="b" class="item"></div><div id="c" class="item"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(
        rect(&tree, &layout, "a"),
        Rect {
            x: 0.0,
            y: 0.0,
            width: 115.0,
            height: 20.0
        }
    );
    assert_eq!(rect(&tree, &layout, "b").x, 135.0);
    assert_eq!(
        rect(&tree, &layout, "c"),
        Rect {
            x: 0.0,
            y: 50.0,
            width: 250.0,
            height: 20.0
        }
    );
    assert_eq!(rect(&tree, &layout, "row").height, 70.0);
}

#[test]
fn wrapped_line_alignment_and_reverse_follow_container_cross_axis() {
    for (wrap, a_y, c_y) in [("wrap", 55.0, 105.0), ("wrap-reverse", 125.0, 55.0)] {
        let html = format!(
            r#"<style>
            body {{ margin: 0; }} #row {{ display: flex; flex-flow: row {wrap}; width: 250px; height: 200px; gap: 30px 20px; align-content: center; align-items: center; }}
            .item {{ width: 100px; height: 20px; }} #b {{ height: 10px; }} #c {{ height: 40px; }}
            </style><div id="row"><div id="a" class="item"></div><div id="b" class="item"></div><div id="c" class="item"></div></div>"#
        );
        let tree = parse_html_document(&html, "https://example.test", None).unwrap();
        let layout = LayoutTree::compute(&tree, 800.0, 600.0);
        assert_eq!(rect(&tree, &layout, "a").y, a_y);
        assert_eq!(rect(&tree, &layout, "b").y, a_y + 5.0);
        assert_eq!(rect(&tree, &layout, "c").y, c_y);
    }
}

#[test]
fn wrapping_uses_constrained_outer_sizes_and_allows_single_oversized_items() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #row { display: flex; flex-wrap: wrap; width: 200px; gap: 10px; }
        .item { flex: 0 0 10px; min-width: 90px; margin: 0 5px; height: 20px; }
        #big { width: 300px; flex: none; height: 20px; }
        </style><div id="row"><div id="a" class="item"></div><div id="b" class="item"></div><div id="big"></div></div>"#,
        "https://example.test", None).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(rect(&tree, &layout, "a").width, 90.0);
    assert_eq!(rect(&tree, &layout, "b").y, 30.0);
    assert_eq!(rect(&tree, &layout, "big").y, 60.0);
    assert_eq!(rect(&tree, &layout, "big").width, 300.0);
}

#[test]
fn row_cross_size_resolves_auto_margins_before_alignment_and_stretches_descendants() {
    let tree = parse_html_document(
        r#"<style>
        body {margin:0} #row {display:flex; height:80px; padding:10px; align-items:flex-end}
        #auto {height:20px; margin:5px 0; margin-top:auto}
        #center {height:20px; margin-block:auto}
        #overflow {height:100px; margin:auto 0}
        #stretch {align-self:stretch; margin:5px 0}
        #half {height:50%}
        </style><div id=row><div id=auto></div><div id=center></div><div id=overflow></div><div id=stretch><div id=half></div></div></div>"#,
        "https://example.test", None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(rect(&tree, &layout, "auto").y, 65.0);
    assert_eq!(rect(&tree, &layout, "center").y, 40.0);
    assert_eq!(rect(&tree, &layout, "overflow").y, 10.0);
    assert_eq!(rect(&tree, &layout, "stretch").height, 70.0);
    assert_eq!(rect(&tree, &layout, "half").height, 35.0);
}

#[test]
fn column_growth_reflows_nested_items_and_reverse_uses_the_end_margin() {
    let tree = parse_html_document(r#"<style>
      body { margin:0 } #column { display:flex; flex-flow:column-reverse; width:100px; height:180px; row-gap:10px }
      #small { flex:1 1 0px; margin-bottom:20px; max-height:40px; background:red }
      #large { display:flex; flex-flow:column; flex:2 1 0px; }
      #first, #last {flex:1; background:blue} #last {background:green}
    </style><div id="column"><div id="small"></div><div id="large"><div id="first"></div><div id="last"></div></div></div>"#,
    "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 120., 200.);
    assert_eq!(
        (
            rect(&tree, &layout, "small").y,
            rect(&tree, &layout, "small").height
        ),
        (120., 40.)
    );
    assert_eq!(rect(&tree, &layout, "large").height, 110.);
    assert_eq!(
        (
            rect(&tree, &layout, "last").y,
            rect(&tree, &layout, "last").height
        ),
        (55., 55.)
    );
    let last = DocumentQueries::get_element_by_id(&tree, tree.root(), "last")
        .unwrap()
        .unwrap();
    assert_eq!(layout.element_from_point(5., 56.), Some(last));
    assert_eq!(
        render_page_to_framebuffer(&tree, &layout).get_pixel(5, 56),
        Some([0, 128, 0, 255])
    );
}

#[test]
fn column_shrink_freezes_content_minimum_and_resolves_percent_descendants() {
    let tree=parse_html_document(r#"<style>
      body {margin:0} #container {display:flex;flex-direction:column;height:120px;width:100px}
      #a,#b {height:100px} #a > div {height:80px} #b {min-height:0} #child {height:50%}
    </style><div id="container"><div id="a"><div></div></div><div id="b"><div id="child"></div></div></div>"#, "about:blank",None).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    assert_eq!(rect(&tree, &layout, "a").height, 80.);
    assert_eq!(rect(&tree, &layout, "b").height, 40.);
    assert_eq!(
        (
            rect(&tree, &layout, "child").y,
            rect(&tree, &layout, "child").height
        ),
        (80., 20.)
    );
}

#[test]
fn wrapped_rows_stretch_descendants_and_preserve_hit_geometry_after_line_distribution() {
    let tree = parse_html_document(r#"<style>
        body{margin:0} #tiles{display:flex;flex-flow:row wrap-reverse;width:100px;height:120px;gap:10px}
        .tile{width:100%;display:flex;flex-direction:column} .tile>div{flex:1;background:green}
        #footer{height:20px;flex:none}
        </style><div id=tiles><div class=tile><div id=video></div><div id=footer></div></div><div class=tile><div></div></div></div>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    assert_eq!(
        (
            rect(&tree, &layout, "video").y,
            rect(&tree, &layout, "video").height
        ),
        (55., 45.)
    );
    assert_eq!(rect(&tree, &layout, "footer").y, 100.);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "video")
        .unwrap()
        .unwrap();
    assert_eq!(layout.element_from_point(25., 75.), Some(id));
    assert_eq!(
        render_page_to_framebuffer(&tree, &layout).get_pixel(25, 75),
        Some([0, 128, 0, 255])
    );
}

#[test]
fn grid_stretch_makes_the_flex_items_percentage_height_definite() {
    let tree = parse_html_document(
        r#"<style>
        body{margin:0} main{display:grid;grid-template-columns:80px 40px}
        section{display:flex;position:relative;top:2px;margin:4px}
        #inside{height:50%;width:30px} aside{height:68px}
        </style><main><section id=tile><div id=inside></div></section><aside></aside></main>"#,
        "about:blank",
        None,
    )
    .unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    assert_eq!(rect(&tree, &layout, "tile").height, 60.);
    assert_eq!(
        (
            rect(&tree, &layout, "inside").y,
            rect(&tree, &layout, "inside").height
        ),
        (6., 30.)
    );
}

#[test]
fn safe_alignment_keeps_the_logical_start_visible_on_reversed_axes() {
    let tree = parse_html_document(
        r#"<style>
        body{margin:0} #row{display:flex;flex-flow:row-reverse wrap-reverse;
        justify-content:safe center;align-content:safe flex-start;width:40px;height:20px}
        #wide{width:60px;height:40px;flex:none}
        </style><div id=row><div id=wide></div></div>"#,
        "about:blank",
        None,
    )
    .unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    assert_eq!(
        (
            rect(&tree, &layout, "wide").x,
            rect(&tree, &layout, "wide").y
        ),
        (0., 0.)
    );
}

#[test]
fn equal_intrinsic_and_stretched_heights_still_resolve_nested_percentages() {
    let tree = parse_html_document(
        r#"<style>
        body{margin:0} main{display:grid} section,article{display:flex}
        #bar{height:20px} #half{height:50%}
        </style><main><section><article><div id=bar></div><div id=half></div></article></section></main>"#,
        "about:blank", None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    assert_eq!(rect(&tree, &layout, "half").height, 10.);
}

#[test]
fn floats_share_rows_wrap_at_the_first_open_edge_and_clear_by_side() {
    let tree = parse_html_document(r#"<style>
        #wrap { width:100px; overflow:hidden; font-size:0 } .tile { float:left; width:40px; height:60px; margin-right:2px; display:flex }
        #right { float:right; width:30px; height:20px } #third { height:10px }
        #inline { display:inline-block; vertical-align:top; width:50px; height:4px }
        #clear { clear:left; height:3px }
        </style><div id=wrap><div class=tile id=first></div><div id=right></div><div class=tile id=third><b id=child></b></div><span id=inline></span><div id=clear></div></div>"#,
        "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 300.);
    let xy = |id| {
        let r = rect(&tree, &layout, id);
        (r.x, r.y)
    };
    assert_eq!(xy("first"), (8., 8.));
    assert_eq!(xy("right"), (78., 8.));
    assert_eq!(xy("third"), (50., 28.));
    assert_eq!(xy("child"), xy("third"));
    assert_eq!(xy("inline"), (50., 38.));
    assert_eq!(xy("clear"), (8., 68.));
}

#[test]
fn floats_after_inline_content_move_only_the_current_line() {
    let tree = parse_html_document(r#"<style>
        body{margin:0} section{width:120px;font-size:0}
        i{display:inline-block;vertical-align:top;width:30px;height:10px}
        b{float:left;width:20px;height:20px} #right{float:right;width:15px}
        #large{float:left;width:80px;height:8px}
        </style><section><i id=a></i><b id=f></b><i id=c></i><b id=right></b><b id=large></b></section>"#,
        "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 300.);
    let points = ["a", "f", "c", "right", "large"].map(|id| {
        let r = rect(&tree, &layout, id);
        (r.x, r.y)
    });
    assert_eq!(
        points,
        [(20., 0.), (0., 0.), (50., 0.), (105., 0.), (20., 10.)]
    );
}

#[test]
fn auto_grid_rows_share_remaining_height_after_margins_and_gaps() {
    let tree = parse_html_document(r#"<style>
        body{margin:0} main{display:grid;height:150px;row-gap:10px}
        #a{margin:5px} #a>div{height:20px} #b>div{height:30px} #c{height:50%}
        </style><main><div id=a><div></div></div><div id=b><div id=inside></div></div><div id=c></div></main>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    // 70px left after the three natural sizes (30, 30, 0) and two gaps.
    let share = 70. / 3.;
    let near = |v: f32, expected: f32| assert!((v - expected).abs() < 0.001, "{v} != {expected}");
    near(rect(&tree, &layout, "a").height, 20. + share);
    near(rect(&tree, &layout, "b").y, 40. + share);
    near(rect(&tree, &layout, "inside").y, 40. + share);
    near(rect(&tree, &layout, "c").y, 80. + 2. * share);
    near(rect(&tree, &layout, "c").height, share / 2.);
}

#[test]
fn grid_fixed_and_flexible_rows_resolve_percent_children_against_their_area() {
    let tree = parse_html_document(
        r#"<style>
        body{margin:0} main{display:grid;height:200px;grid-template-rows:50px 1fr 2fr;row-gap:15px}
        main>div{height:50%}
        </style><main><div id=a></div><div id=b></div><div id=c></div></main>"#,
        "about:blank",
        None,
    )
    .unwrap();
    let layout = LayoutTree::compute(&tree, 200., 300.);
    for (id, y, h) in [("a", 0., 25.), ("b", 65., 20.), ("c", 120., 40.)] {
        let r = rect(&tree, &layout, id);
        assert_eq!((r.y, r.height), (y, h), "{id}");
    }
}

#[test]
fn reversed_grid_lanes_reserve_an_auto_fit_span_at_the_last_tracks() {
    let tree = parse_html_document(r#"<style>
        body{margin:0} main{display:grid-lanes;width:200px;grid-template-columns:repeat(auto-fit,40px);
        grid-lanes-direction:column track-reverse;fit-tolerance:infinite}
        #fixed{grid-column:5;height:10px} #wide{grid-column:span 2;height:20px}
        </style><main id=grid><div id=fixed></div><div id=wide></div></main>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 300., 200.);
    let grid = DocumentQueries::get_element_by_id(&tree, tree.root(), "grid")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.resolved_grid_columns(grid).as_deref(),
        Some("0px 0px 0px 40px 40px")
    );
    let r = rect(&tree, &layout, "wide");
    assert_eq!((r.x, r.y, r.width, r.height), (0., 10., 80., 20.));
}

#[test]
fn explicit_lines_extend_implicit_columns_and_wrap_the_auto_cursor() {
    let tree = parse_html_document(r#"<style>
        body{margin:0} main{display:grid;width:180px;grid-template-columns:20px;gap:10px}
        main>div{height:20px} #a{grid-column:2;width:40px;margin:0 5px}
        #b{grid-column:3;width:20px} #d{grid-column:2 / span 2}
        </style><main id=g><div id=a></div><div id=b></div><div id=c></div><div id=d></div></main>"#,"about:blank",None).unwrap();
    let layout = LayoutTree::compute(&tree, 300., 200.);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "g")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.resolved_grid_columns(id).as_deref(),
        Some("20px 85px 55px")
    );
    for (id, x, y, w) in [
        ("a", 35., 0., 40.),
        ("b", 125., 0., 20.),
        ("c", 0., 30., 20.),
        ("d", 30., 30., 150.),
    ] {
        let r = rect(&tree, &layout, id);
        assert_eq!((r.x, r.y, r.width), (x, y, w), "{id}");
    }
}

#[test]
fn grid_auto_placement_skips_spanning_items_and_reserved_rows() {
    let tree=parse_html_document(r#"<style>body{margin:0} main{display:grid;grid-template:repeat(3,30px) / repeat(3,40px);gap:5px}
    #b{grid-area:1 / 1 / 3 / 3} #c{grid-column:2} #d{grid-row:3} #half{height:50%}</style>
    <main><div id=a></div><div id=b><div id=half></div></div><div id=c></div><div id=d></div></main>"#,"about:blank",None).unwrap();
    let layout = LayoutTree::compute(&tree, 300., 200.);
    for (id, x, y, w, h) in [
        ("a", 90., 0., 40., 30.),
        ("b", 0., 0., 85., 65.),
        ("half", 0., 0., 85., 32.5),
        ("c", 45., 70., 40., 30.),
        ("d", 0., 70., 40., 30.),
    ] {
        let r = rect(&tree, &layout, id);
        assert_eq!((r.x, r.y, r.width, r.height), (x, y, w, h), "{id}");
    }
}

#[test]
fn grid_column_flow_extends_columns_after_filling_explicit_rows() {
    let tree=parse_html_document(r#"<style>body{margin:0}main{display:grid;grid-template-rows:20px 40px;grid-auto-flow:column;grid-auto-columns:30px;gap:5px}</style>
    <main><div></div><div id=b></div><div id=c></div></main>"#,"about:blank",None).unwrap();
    let layout = LayoutTree::compute(&tree, 300., 200.);
    for (id, x, y, h) in [("b", 0., 25., 40.), ("c", 35., 0., 20.)] {
        let r = rect(&tree, &layout, id);
        assert_eq!((r.x, r.y, r.width, r.height), (x, y, 30., h), "{id}");
    }
}

#[test]
fn nested_subgrids_contribute_to_the_named_ancestor_track_across_directions() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0 } #grid { display:grid; width:220px; grid-template-columns:1fr [start] auto [end] }
        #outer,#inner { display:grid; grid-column:1 / -1; grid-template-columns:subgrid }
        #outer { direction:rtl; padding-left:5px; padding-right:10px }
        #inner { direction:ltr }
        #item { grid-column:start / end; width:50px; border:5px solid }
        </style><div id="grid"><div id="outer"><div id="inner"><div id="item"></div></div></div></div>"#,
        "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 320., 200.);
    let item = rect(&tree, &layout, "item");
    assert_eq!((item.x, item.width), (150., 60.));
    let grid = DocumentQueries::get_element_by_id(&tree, tree.root(), "grid")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.resolved_grid_columns(grid).as_deref(),
        Some("150px [start] 70px [end]")
    );
}

#[test]
fn grid_atomic_baselines_clip_to_the_border_box_in_each_writing_mode() {
    // Geometry from upstream grid-align-baseline-overflow-001/002/003.
    for (mode, offsets) in [
        (
            "horizontal-tb",
            [
                (45., 20.),
                (55., 20.),
                (10., 30.),
                (10., 50.),
                (110., 20.),
                (90., 20.),
            ],
        ),
        (
            "vertical-rl",
            [
                (70., 20.),
                (60., 20.),
                (100., 20.),
                (120., 20.),
                (10., 40.),
                (10., 20.),
            ],
        ),
        (
            "vertical-lr",
            [
                (40., 20.),
                (50., 20.),
                (10., 20.),
                (10., 40.),
                (120., 20.),
                (100., 20.),
            ],
        ),
    ] {
        for (i, (first, second)) in offsets.into_iter().enumerate() {
            let align = if i % 2 == 0 {
                "first baseline"
            } else {
                "last baseline"
            };
            let margin = [0, -200, 200][i / 2];
            let tree = parse_html_document(
                &format!(
                    r#"<style>
                #grid {{display:grid;grid-auto-flow:column;position:relative;line-height:0;
                    font-size:20px;inline-size:300px;padding:10px;border:solid 3px;
                    writing-mode:{mode};align-items:{align}}}
                #b {{overflow:hidden;inline-size:100px;block-size:80px;margin:10px;
                    border:solid 5px;padding:10px;font-size:30px}}
                span {{display:inline-block;width:1em;height:1em;background:blue}}
                </style><div id="grid"><div id="a"><span></span><br><span></span></div>
                <div id="b"><div style="margin-block-start:{margin}px">
                <span></span><br><span></span></div></div></div>"#
                ),
                "about:blank",
                None,
            )
            .unwrap();
            let layout = LayoutTree::compute(&tree, 500., 500.);
            let grid = rect(&tree, &layout, "grid");
            for (id, expected) in [("a", first), ("b", second)] {
                let item = rect(&tree, &layout, id);
                let offset = if mode == "horizontal-tb" {
                    item.y - grid.y
                } else {
                    item.x - grid.x
                };
                assert_eq!(offset - 3., expected, "{mode} {align} margin={margin} {id}");
            }
            // The unclipped participant moves with its painted and hit-tested descendants.
            let span = DocumentQueries::query_selector(&tree, tree.root(), "#a span")
                .unwrap()
                .unwrap();
            let (x, y) = layout.rect_of(span).center();
            assert_eq!(layout.element_from_point(x, y), Some(span));
            let frame = render_page_to_framebuffer(&tree, &layout);
            assert_eq!(frame.get_pixel(x as u32, y as u32), Some([0, 0, 255, 255]));
        }
    }
}
#[test]
fn a_grid_item_without_last_baseline_peers_aligns_to_the_end_of_its_row() {
    let tree = parse_html_document(r#"<style>
        body {margin:0} #grid {display:grid; grid-template-columns:80px; grid-template-rows:100px 20px 100px}
        #grid > div {height:30px; align-self:last baseline} #c {writing-mode:vertical-lr;direction:rtl}
        </style><div id="grid"><div id="a"></div><div id="b"></div><div id="c"></div></div>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 320., 200.);
    assert_eq!(rect(&tree, &layout, "a").y, 70.);
    // Safe fallback does not move an overflowing item above its row.
    assert_eq!(rect(&tree, &layout, "b").y, 100.);
    assert_eq!(rect(&tree, &layout, "c").y, 120.);
}

#[test]
fn automatic_subgrids_contribute_to_each_lane_but_only_inherit_track_sizes() {
    let tree = parse_html_document(r#"<style>
        body {margin:0}
        main {display:grid-lanes;grid-template-columns:[edge] auto 200px; width:200px}
        section {display:grid;grid-template-columns:subgrid;grid-column:span 2;column-gap:100px}
        b {grid-column:edge;width:100px;height:20px}
        #fixed {grid-column:1 / span 2;column-gap:normal}
        </style><main id="lanes"><section><b id="auto"></b></section><section id="fixed"><b id="named"></b></section></main>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 200.);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "lanes")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.resolved_grid_columns(id).as_deref(),
        Some("[edge] 150px 200px")
    );
    assert_eq!(rect(&tree, &layout, "auto").x, 200.);
    assert_eq!(rect(&tree, &layout, "named").x, 0.);
}

#[test]
fn auto_placed_row_subgrid_edges_contribute_to_every_possible_parent_row() {
    let tree = parse_html_document(
        r#"<style>
        main {display:grid-lanes;grid-lanes-direction:row;grid-template-rows:repeat(4,auto)}
        section {display:grid;grid-template-rows:subgrid;grid-row:span 2;padding:50px 0 40px}
        </style><main id="lanes"><section></section></main>"#,
        "about:blank",
        None,
    )
    .unwrap();
    let layout = LayoutTree::compute(&tree, 400., 400.);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "lanes")
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.resolved_grid_tracks(id, true).as_deref(),
        Some("50px 50px 50px 50px")
    );
}

#[test]
fn automatic_spanners_size_each_possible_lane_window_before_placement() {
    let tree = parse_html_document(r#"<style>
        main {display:grid-lanes;grid-template-columns:40px max-content max-content}
        main > div {grid-column:span 2;width:180px;height:20px}
        </style><main id="lanes"><div></div></main>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree,400.,200.);
    let id = DocumentQueries::get_element_by_id(&tree,tree.root(),"lanes").unwrap().unwrap();
    // The first window has only one growing lane; the second splits across two.
    assert_eq!(layout.resolved_grid_columns(id).as_deref(),Some("40px 140px 90px"));
}

#[test]
fn intrinsic_lane_repeat_counts_use_unplaced_spans_before_final_placement() {
    let tree = parse_html_document(r#"<style>
        main{display:grid-lanes;width:250px;grid-template-columns:repeat(auto-fill,20px max-content)}
        main>div{grid-column:span 3;width:140px;height:10px}
        section{display:grid-lanes;grid-lanes-direction:row;height:110px;row-gap:10px;grid-template-rows:repeat(auto-fill,[r] auto)}
        b{display:block;height:30px}
        aside{display:grid;width:4px;grid-template-columns:repeat(auto-fill,0px)}
        </style><main id="columns"><div></div></main><section id="rows"><div><b></b></div></section><aside id="floor"></aside>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 400.);
    let tracks = |name, rows| {
        let id = DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap();
        layout.resolved_grid_tracks(id, rows).unwrap()
    };
    // A 140px item crosses fixed/auto/fixed or auto/fixed/auto. Use the
    // larger (100px) hypothetical auto track to count two repetitions.
    assert_eq!(tracks("columns", false), "20px 100px 20px 60px");
    assert_eq!(tracks("rows", true), "[r] 30px [r] 30px [r] 30px");
    assert_eq!(tracks("floor", false), "0px 0px 0px 0px");
}

#[test]
fn subgrid_area_names_stop_at_the_inherited_edge_during_track_sizing() {
    let tree = parse_html_document(r#"<style>
        main {display:grid;grid-template-columns:auto auto;justify-content:start}
        section {display:grid;grid-column:span 2;grid-template-columns:subgrid;grid-template-areas:'. a a a a'}
        b {grid-column:a-end -1;width:40px;height:10px}
        </style><main id="grid"><section><b></b></section></main>"#, "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 200.);
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "grid").unwrap().unwrap();
    assert_eq!(layout.resolved_grid_columns(id).as_deref(), Some("0px 40px"));
}

#[test]
fn shared_grid_templates_size_and_collapse_columns_for_each_elements_items() {
    let tree = parse_html_document(r#"<style>
        main,section{width:120px;display:grid;justify-content:start}
        main{grid-template-columns:[first] max-content auto}
        section{grid-template-columns:repeat(auto-fit,40px)}
        </style><main id="a"><i style="width:15px"></i></main>
        <main id="b"><i style="width:70px"></i></main>
        <section id="c"><i></i></section><section id="d"><i></i><i></i></section>"#,
        "about:blank", None).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 400.);
    for (id, expected) in [
        ("a", "[first] 15px 0px"), ("b", "[first] 70px 0px"),
        ("c", "40px 0px 0px"), ("d", "40px 40px 0px"),
    ] {
        let id = DocumentQueries::get_element_by_id(&tree, tree.root(), id).unwrap().unwrap();
        assert_eq!(layout.resolved_grid_columns(id).as_deref(), Some(expected));
    }
}
