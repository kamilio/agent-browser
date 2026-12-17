use agent_browser_layout::{Framebuffer, Rect};

#[test]
fn bitmap_alpha_scan_handles_partial_rows_and_transparent_pixels() {
    for width in [1, 3, 4, 7, 8, 15, 16, 17, 63, 64, 65] {
        for index in [0, width / 2, width - 1] {
            for alpha in [0, 1, 127, 128, 254, 255] {
                let mut source = Framebuffer::new(width, 1, [255, 0, 0, 255]);
                source.pixels[index as usize][3] = alpha;
                let mut target = Framebuffer::new(width, 1, [0, 0, 255, 255]);
                let rect = Rect {
                    x: 0.,
                    y: 0.,
                    width: width as f32,
                    height: 1.,
                };
                target.blit_scaled(&source, rect, rect);
                for x in 0..width {
                    let a = if x == index { alpha } else { 255 };
                    assert_eq!(
                        target.get_pixel(x, 0),
                        Some([a, 0, 255 - a, 255]),
                        "width={width} index={index} alpha={alpha} x={x}"
                    );
                }
            }
        }
    }
}

#[test]
fn png_rows_preserve_rgba_resizing_and_incomplete_row_fallback() {
    for incomplete in [false, true] {
        let mut source = Framebuffer {
            width: 3,
            height: 2,
            pixels: vec![
                [255, 0, 0, 255],
                [10, 20, 30, 128],
                [50, 60, 70, 0],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [12, 34, 56, 254],
            ],
        };
        if incomplete {
            source.pixels.pop();
        }
        for (width, height) in [(3, 2), (3, 4), (3, 1), (6, 2), (1, 1)] {
            let encoded = source.to_png_with_dimensions(width, height);
            let decoded = agent_browser_layout::decode_png(&encoded)
                .unwrap()
                .framebuffer;
            assert_eq!((decoded.width, decoded.height), (width, height));
            for y in 0..height {
                for x in 0..width {
                    let expected = source
                        .get_pixel(x * 3 / width, y * 2 / height)
                        .unwrap_or([255; 4]);
                    assert_eq!(
                        decoded.get_pixel(x, y),
                        Some(expected),
                        "{width}x{height} at {x},{y}, incomplete={incomplete}"
                    );
                }
            }
        }
    }
}

#[test]
fn unscaled_bitmap_rows_preserve_clipping_crops_and_source_over_alpha() {
    let source = Framebuffer {
        width: 4,
        height: 2,
        pixels: vec![
            [255, 0, 0, 255],
            [0, 0, 0, 0],
            [0, 0, 255, 128],
            [0, 255, 0, 255],
            [1, 2, 3, 255],
            [4, 5, 6, 255],
            [7, 8, 9, 255],
            [10, 11, 12, 255],
        ],
    };
    let mut clipped = Framebuffer::new(2, 2, [255, 255, 255, 255]);
    clipped.blit_scaled(
        &source,
        Rect {
            x: 0.,
            y: 0.,
            width: 4.,
            height: 2.,
        },
        Rect {
            x: -1.,
            y: 0.,
            width: 4.,
            height: 2.,
        },
    );
    assert_eq!(
        clipped.pixels,
        vec![
            [255, 255, 255, 255],
            [127, 127, 255, 255],
            [4, 5, 6, 255],
            [7, 8, 9, 255],
        ]
    );
    let mut cropped = Framebuffer::new(4, 3, [0, 0, 0, 0]);
    cropped.blit_scaled(
        &source,
        Rect {
            x: 1.,
            y: 0.,
            width: 2.,
            height: 2.,
        },
        Rect {
            x: 1.,
            y: 1.,
            width: 2.,
            height: 2.,
        },
    );
    assert_eq!(cropped.get_pixel(1, 1), Some([0, 0, 0, 0]));
    assert_eq!(cropped.get_pixel(2, 1), Some([0, 0, 255, 128]));
    assert_eq!(cropped.get_pixel(1, 2), Some([4, 5, 6, 255]));
    assert_eq!(cropped.get_pixel(2, 2), Some([7, 8, 9, 255]));
    assert_eq!(cropped.get_pixel(3, 2), Some([0, 0, 0, 0]));
    let mut partial = Framebuffer::new(2, 2, [255, 0, 0, 128]);
    partial.blit_scaled(
        &source,
        Rect {
            x: 1.,
            y: 0.,
            width: 2.,
            height: 2.,
        },
        Rect {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
        },
    );
    assert_eq!(partial.get_pixel(0, 0), Some([255, 0, 0, 128]));
    assert_eq!(partial.get_pixel(1, 0), Some([84, 0, 170, 192]));
}
