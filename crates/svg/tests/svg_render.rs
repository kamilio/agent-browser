use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_svg::{
    SvgGradientStop, SvgLinearGradient, SvgPathCommand, SvgRadialGradient, SvgRect,
    SvgSpreadMethod, SvgSurface, flatten_svg_path, parse_svg_path, parse_svg_points,
    rasterize_svg_tree, svg_path_bounds,
};

struct TestSurface {
    width: u32,
    height: u32,
    pixels: Vec<[u8; 4]>,
}

impl TestSurface {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0, 0, 0, 0]; (width * height) as usize],
        }
    }

    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        self.pixels[(y * self.width + x) as usize]
    }
}

impl SvgSurface for TestSurface {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize] = rgba;
        }
    }
}

#[test]
fn parses_flattens_and_rasterizes_standalone_svg_shapes_and_gradients() {
    let cmds = parse_svg_path("M 0 0 L 20 0 L 20 10 L 0 10 Z");
    assert_eq!(cmds.len(), 5);
    assert_eq!(cmds[0], SvgPathCommand::MoveTo(0.0, 0.0));
    let subpaths = flatten_svg_path(&cmds);
    assert_eq!(subpaths.len(), 1);
    let bounds = svg_path_bounds(&cmds).expect("bounds");
    assert_eq!(bounds.width, 20.0);
    assert_eq!(bounds.height, 10.0);

    let grad = SvgLinearGradient {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 0.0,
        stops: vec![
            SvgGradientStop {
                offset: 0.0,
                color: [255, 0, 0, 255],
            },
            SvgGradientStop {
                offset: 1.0,
                color: [0, 0, 255, 255],
            },
        ],
        spread_method: SvgSpreadMethod::Pad,
    };
    assert_eq!(grad.sample(0.0, 0.5), [255, 0, 0, 255]);
    assert_eq!(grad.sample(1.0, 0.5), [0, 0, 255, 255]);

    let tree = parse_html_document(
        r##"<svg viewBox="0 0 40 20">
            <defs>
                <linearGradient id="g1" x1="0%" y1="0%" x2="100%" y2="0%">
                    <stop offset="0%" stop-color="#ff0000"/>
                    <stop offset="100%" stop-color="#0000ff"/>
                </linearGradient>
            </defs>
            <rect x="0" y="0" width="40" height="20" fill="url(#g1)"/>
        </svg>"##,
        "https://example.local/icon.svg",
        None,
    )
    .expect("parse svg document");
    let svg_id = DocumentQueries::query_selector(&tree, tree.root(), "svg")
        .unwrap()
        .expect("svg element");
    let mut surface = TestSurface::new(40, 20);
    rasterize_svg_tree(
        &tree,
        svg_id,
        SvgRect {
            x: 0.0,
            y: 0.0,
            width: 40.0,
            height: 20.0,
        },
        &mut surface,
    );
    assert!(surface.pixel(2, 10)[0] > 200);
    assert!(surface.pixel(38, 10)[2] > 200);

    // Radial gradient & polygon points
    let rgrad = SvgRadialGradient {
        cx: 0.5,
        cy: 0.5,
        r: 0.5,
        stops: vec![
            SvgGradientStop {
                offset: 0.0,
                color: [0, 255, 0, 255],
            },
            SvgGradientStop {
                offset: 1.0,
                color: [0, 0, 0, 255],
            },
        ],
        spread_method: SvgSpreadMethod::Pad,
    };
    assert_eq!(rgrad.sample(0.5, 0.5), [0, 255, 0, 255]);
    let pts = parse_svg_points("0,0 10,0 10,10");
    assert_eq!(pts.len(), 3);
}

#[test]
fn parses_and_applies_svg_transforms() {
    use agent_browser_svg::{parse_svg_transform, transform_svg_point};
    let m = parse_svg_transform("translate(10, 20) scale(2)");
    let (x, y) = transform_svg_point((5.0, 3.0), m);
    assert!((x - 20.0).abs() < 1e-4);
    assert!((y - 26.0).abs() < 1e-4);
}

#[test]
fn decodes_standalone_svg_xml_and_evaluates_clip_shapes() {
    use agent_browser_svg::{SvgClipShape, decode_svg_xml_to_rgba, parse_svg_clip_path};
    let (w, h, rgba) = decode_svg_xml_to_rgba(
        r##"<svg width="20" height="20" viewBox="0 0 20 20"><rect x="0" y="0" width="20" height="20" fill="#ff0000"/></svg>"##,
        20,
        20,
    )
    .expect("decodes SVG XML");
    assert_eq!((w, h), (20, 20));
    assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);

    assert_eq!(
        parse_svg_clip_path("url(#avatar-clip)").as_deref(),
        Some("avatar-clip")
    );
    let circle_clip = SvgClipShape::Circle {
        cx: 10.0,
        cy: 10.0,
        r: 5.0,
    };
    assert!(circle_clip.contains(10.0, 10.0));
    assert!(!circle_clip.contains(0.0, 0.0));
}

#[test]
fn svg_stroke_width_paint_servers_and_clip_path_values_normalize_per_spec() {
    use agent_browser_svg::{
        SvgPaintValue, compute_svg_stroke_width_px, normalize_svg_clip_path, normalize_svg_fill,
        normalize_svg_stroke_width, parse_svg_fill, serialize_svg_fill,
    };

    assert_eq!(normalize_svg_stroke_width("2.5"), Some("2.5px".to_owned()));
    assert!((compute_svg_stroke_width_px("72pt").unwrap() - 96.0).abs() < 1e-3);

    assert_eq!(
        normalize_svg_fill("url('#grad-1') #ff0000"),
        Some(r##"url("#grad-1") #ff0000"##.to_owned())
    );
    let parsed = parse_svg_fill("url(#grad-1) currentColor").unwrap();
    assert_eq!(
        serialize_svg_fill(&parsed, [10, 20, 30, 255]),
        r##"url("#grad-1") rgb(10, 20, 30)"##
    );
    assert_eq!(
        parsed,
        SvgPaintValue::Reference {
            id: "grad-1".to_owned(),
            fallback: Some(Box::new(SvgPaintValue::CurrentColor)),
        }
    );

    assert_eq!(
        normalize_svg_clip_path("url(#clip-a)"),
        Some(r##"url("#clip-a")"##.to_owned())
    );
    assert_eq!(normalize_svg_clip_path("url(#clip-a) #ff0000"), None);
}

#[test]
fn svg_presentation_declarations_respect_default_overflow_and_smil_fill() {
    use agent_browser_svg::svg_presentation_declarations;

    let svg_decls = svg_presentation_declarations(
        "svg",
        &[
            ("width".to_owned(), "240".to_owned()),
            ("height".to_owned(), "120".to_owned()),
            ("fill".to_owned(), "#112233".to_owned()),
        ],
    )
    .unwrap();
    assert!(svg_decls.contains(&("overflow-x".to_owned(), "hidden".to_owned())));
    assert!(svg_decls.contains(&("overflow-y".to_owned(), "hidden".to_owned())));
    assert!(svg_decls.contains(&("width".to_owned(), "240px".to_owned())));
    assert!(svg_decls.contains(&("fill".to_owned(), "#112233".to_owned())));

    let smil_decls =
        svg_presentation_declarations("animate", &[("fill".to_owned(), "freeze".to_owned())])
            .unwrap();
    assert!(smil_decls.is_empty());
}

#[test]
fn stroke_svg_contours_generates_quad_outlines_with_butt_and_square_caps() {
    use agent_browser_svg::{SvgLineCap, SvgLineJoin, SvgStrokeGeometry, stroke_svg_contours};

    let contours = vec![vec![(10.0, 20.0), (30.0, 20.0)]];
    let butt = stroke_svg_contours(
        &contours,
        false,
        &SvgStrokeGeometry {
            width: 4.0,
            line_cap: SvgLineCap::Butt,
            line_join: SvgLineJoin::Miter,
            miter_limit: 4.0,
        },
    )
    .unwrap();
    assert_eq!(butt.len(), 1);
    assert_eq!(butt[0][0], (10.0, 22.0));
    assert_eq!(butt[0][1], (30.0, 22.0));

    let square = stroke_svg_contours(
        &contours,
        false,
        &SvgStrokeGeometry {
            width: 4.0,
            line_cap: SvgLineCap::Square,
            line_join: SvgLineJoin::Miter,
            miter_limit: 4.0,
        },
    )
    .unwrap();
    assert_eq!(square[0][0], (8.0, 22.0));
    assert_eq!(square[0][1], (32.0, 22.0));
}

#[test]
fn svg_linear_gradient_sampler_interpolates_stops_and_spread_modes() {
    use agent_browser_svg::{SvgLinearGradientSampler, SvgLinearGradientStop};

    let sampler = SvgLinearGradientSampler::new(
        0.0,
        0.0,
        100.0,
        0.0,
        "reflect",
        1.0,
        vec![
            SvgLinearGradientStop {
                offset: 0.0,
                color: [0, 0, 0, 255],
            },
            SvgLinearGradientStop {
                offset: 1.0,
                color: [200, 100, 50, 255],
            },
        ],
    )
    .unwrap();
    assert_eq!(sampler.sample(50.0, 0.0), [100, 50, 25, 255]);
    assert_eq!(sampler.sample(150.0, 0.0), [100, 50, 25, 255]);
}

#[test]
fn svg_cubic_bezier_bounds_2d_captures_curve_extrema() {
    use agent_browser_svg::svg_cubic_bezier_bounds_2d;

    let bounds = svg_cubic_bezier_bounds_2d((0.0, 0.0), (0.0, 100.0), (100.0, 100.0), (100.0, 0.0));
    assert!((bounds.x - 0.0).abs() < 1e-6);
    assert!((bounds.width - 100.0).abs() < 1e-6);
    assert!((bounds.height - 75.0).abs() < 1e-6);
}

#[test]
fn svg_intrinsic_size_and_gradient_units_matrix_resolve() {
    use agent_browser_svg::{
        SvgBounds, resolve_svg_gradient_units_matrix, resolve_svg_intrinsic_size,
    };

    let size = resolve_svg_intrinsic_size(None, None, Some((100.0, 50.0)));
    assert_eq!(size.width, 300.0);
    assert_eq!(size.height, 150.0);
    assert!(size.has_ratio);

    let fallback = resolve_svg_intrinsic_size(None, None, None);
    assert_eq!(fallback.width, 300.0);
    assert_eq!(fallback.height, 150.0);
    assert!(!fallback.has_ratio);

    let mat = resolve_svg_gradient_units_matrix(
        Some("objectBoundingBox"),
        Some(SvgBounds {
            x: 10.0,
            y: 20.0,
            width: 80.0,
            height: 40.0,
        }),
    )
    .unwrap()
    .unwrap();
    assert_eq!(mat, [80.0, 0.0, 0.0, 40.0, 10.0, 20.0]);
}

#[test]
fn svg_image_xml_limits_and_root_namespace_validate() {
    use agent_browser_svg::{
        SVG_IMAGE_XML_MAX_INPUT_BYTES, SVG_XML_NAMESPACE, is_valid_svg_xml_root,
        validate_svg_image_xml_limits,
    };

    assert_eq!(SVG_IMAGE_XML_MAX_INPUT_BYTES, 1_048_576);
    assert!(validate_svg_image_xml_limits(2048, 1024, 16, 4).is_ok());
    assert!(validate_svg_image_xml_limits(2_000_000, 1024, 16, 4).is_err());
    assert!(is_valid_svg_xml_root("svg", Some(SVG_XML_NAMESPACE)));
    assert!(!is_valid_svg_xml_root(
        "svg",
        Some("http://www.w3.org/1999/xhtml")
    ));
}
