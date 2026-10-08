use agent_browser_layout::Framebuffer;
use jpeg_decoder::{Decoder, PixelFormat};

fn decode(frame: &Framebuffer, width: u32, height: u32) -> Vec<u8> {
    let bytes = frame.to_jpeg_with_dimensions(width, height);
    let mut decoder = Decoder::new(bytes.as_slice());
    let pixels = decoder
        .decode()
        .expect("standard JPEG decoder accepts frame");
    let info = decoder.info().unwrap();
    assert_eq!(
        (u32::from(info.width), u32::from(info.height)),
        (width, height)
    );
    assert_eq!(info.pixel_format, PixelFormat::RGB24);
    assert_eq!(pixels.len(), (width * height * 3) as usize);
    pixels
}

#[test]
fn jpeg_frames_decode_with_standard_decoder_at_odd_and_resized_dimensions() {
    for (width, height) in [(1, 1), (17, 13), (320, 180), (1440, 1000)] {
        let frame = Framebuffer::new(23, 19, [34, 126, 210, 255]);
        let pixels = decode(&frame, width, height);
        for pixel in pixels.chunks_exact(3) {
            for (actual, expected) in pixel.iter().zip([34_u8, 126, 210]) {
                assert!(actual.abs_diff(expected) <= 3, "{pixel:?}");
            }
        }
    }
}

#[test]
fn jpeg_frames_preserve_content_beyond_the_old_private_payload_limit() {
    let mut frame = Framebuffer::new(257, 129, [0, 0, 0, 255]);
    for y in 0..frame.height {
        for x in 0..frame.width {
            frame.set_pixel(x, y, [x as u8, (y * 2) as u8, ((x + y) / 2) as u8, 255]);
        }
    }
    let pixels = decode(&frame, frame.width, frame.height);
    for (x, y) in [(20, 10), (120, 60), (240, 120)] {
        let offset = ((y * frame.width + x) * 3) as usize;
        for (actual, expected) in pixels[offset..offset + 3]
            .iter()
            .zip(frame.get_pixel(x, y).unwrap())
        {
            assert!(actual.abs_diff(expected) <= 8, "pixel at {x},{y}");
        }
    }
}

#[test]
fn jpeg_composites_transparency_onto_white() {
    let frame = Framebuffer::new(8, 8, [255, 0, 0, 128]);
    let pixels = decode(&frame, 8, 8);
    for pixel in pixels.chunks_exact(3) {
        for (actual, expected) in pixel.iter().zip([255_u8, 127, 127]) {
            assert!(actual.abs_diff(expected) <= 3, "{pixel:?}");
        }
    }
}
