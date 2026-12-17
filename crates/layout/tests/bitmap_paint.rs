use agent_browser_layout::{Framebuffer, Rect};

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
