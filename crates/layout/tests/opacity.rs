use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

#[test]
fn transparent_boxes_keep_constraints_flow_and_hit_targets_without_painting_descendants() {
    // Compared with Chrome using both inline and stylesheet declarations.
    for parent in [
        "",
        "display:flex",
        "display:grid;grid-template-columns:repeat(2,100px)",
    ] {
        let mut tree = parse_html_document(&format!(
            "<!doctype html><body style='margin:0;background:white'><div id=p style='width:200px;{parent}'><div id=c class=menu style='opacity:0;width:100px;height:60px;max-width:40px;max-height:20px;padding:4px;border:3px solid red;background:green'><div id=child style='width:4px;height:4px;background:black'>Hidden</div></div><div id=after style='width:8px;height:5px;background:blue'></div></div>"
        ), "https://opacity.test/", None).unwrap();
        let id = |name| {
            DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap()
        };
        let (p, c, child, after) = (id("p"), id("c"), id("child"), id("after"));
        let layout = LayoutTree::compute(&tree, 240., 160.);
        let rect = layout.rect_of(c);
        assert_eq!((rect.width, rect.height), (54., 34.), "{parent}");
        let next = layout.rect_of(after);
        assert_eq!(
            (next.x, next.y),
            match parent {
                "" => (0., 34.),
                "display:flex" => (54., 0.),
                _ => (100., 0.),
            }
        );
        assert_eq!(layout.element_from_point(1., 1.), Some(c));
        assert_eq!(layout.element_from_point(8., 8.), Some(child));
        assert!(!layout.is_visible(c));
        assert!(!layout.is_visible(child));
        let image = render_page_to_framebuffer(&tree, &layout);
        assert_eq!(image.get_pixel(1, 1), Some([255, 255, 255, 255]));
        assert_eq!(image.get_pixel(8, 8), Some([255, 255, 255, 255]));
        assert_eq!(image.get_pixel(8, 12), Some([255, 255, 255, 255]));
        assert_eq!(
            image.get_pixel(next.x as u32 + 1, next.y as u32 + 1),
            Some([0, 0, 255, 255])
        );

        // An explicit child override restores hits, but not the ancestor's paint.
        tree.set_attribute(
            p,
            "style",
            &format!("width:200px;{parent};pointer-events:none"),
        )
        .unwrap();
        assert_ne!(
            LayoutTree::compute(&tree, 240., 160.).element_from_point(8., 8.),
            Some(child)
        );
        tree.set_attribute(
            child,
            "style",
            "width:4px;height:4px;background:black;pointer-events:auto;opacity:1",
        )
        .unwrap();
        let layout = LayoutTree::compute(&tree, 240., 160.);
        assert_eq!(layout.element_from_point(8., 8.), Some(child));
        assert_eq!(
            render_page_to_framebuffer(&tree, &layout).get_pixel(8, 8),
            Some([255, 255, 255, 255])
        );
    }
}

#[test]
fn changing_ancestor_opacity_rebuilds_paint_without_moving_its_descendants() {
    let mut tree = parse_html_document(
        "<!doctype html><body style='margin:0;background:white'><main id=p style='opacity:0'><div id=c style='width:40px;height:20px;background:green'></div></main><div id=after style='width:8px;height:5px;background:blue'></div>",
        "https://opacity.test/", None,
    ).unwrap();
    let p = DocumentQueries::get_element_by_id(&tree, tree.root(), "p")
        .unwrap()
        .unwrap();
    let c = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
        .unwrap()
        .unwrap();
    let after = DocumentQueries::get_element_by_id(&tree, tree.root(), "after")
        .unwrap()
        .unwrap();
    for (css, visible) in [
        ("opacity:0", false),
        ("opacity:1", true),
        ("opacity:0", false),
    ] {
        tree.set_attribute(p, "style", css).unwrap();
        let layout = LayoutTree::compute(&tree, 240., 160.);
        assert_eq!(layout.rect_of(c).width, 40.);
        assert_eq!(layout.rect_of(after).y, 20.);
        assert_eq!(layout.element_from_point(8., 8.), Some(c));
        assert_eq!(layout.is_visible(c), visible);
        assert_eq!(
            render_page_to_framebuffer(&tree, &layout).get_pixel(8, 8),
            Some(if visible {
                [0, 128, 0, 255]
            } else {
                [255, 255, 255, 255]
            })
        );
    }
}
