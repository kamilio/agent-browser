use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn video_dimensions_follow_track_metadata_and_source_changes() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<video width=800 height=600></video>",
        "https://media.test/",
        None,
    )
    .unwrap();

    // A version-zero tkhd with a 17x11 fixed-point display size. This small
    // binary resource is also valid UTF-8, so the fetch bridge returns text.
    fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [
            ((body.len() + 8) as u32).to_be_bytes().as_slice(),
            name,
            body,
        ]
        .concat()
    }
    let mut track_header = [0; 84];
    track_header[3] = 3;
    track_header[41] = 1;
    track_header[57] = 1;
    track_header[72] = 64;
    track_header[77] = 17;
    track_header[81] = 11;
    let mut handler = [0; 24];
    handler[8..12].copy_from_slice(b"vide");
    let track = [
        atom(b"tkhd", &track_header),
        atom(b"mdia", &atom(b"hdlr", &handler)),
    ]
    .concat();
    // Top-level and track boxes can extend to the end of their parent.
    let file = [b"\0\0\0\0moov\0\0\0\0trak".as_slice(), &track].concat();
    assert!(std::str::from_utf8(&file).is_ok());
    page.register_virtual_response("/clip", 200, &file).unwrap();
    // A version-one header extends both timestamps and the duration. Place an
    // audio track first and rotate the video to exercise track selection.
    let mut rotated = Vec::from(track_header);
    rotated[0] = 1;
    rotated[40..76].fill(0);
    rotated[45] = 1;
    rotated[52..56].copy_from_slice(&(-65536i32).to_be_bytes());
    rotated[72] = 64;
    rotated.splice(4..4, [0; 12]);
    let rotated_track = [
        atom(b"tkhd", &rotated),
        atom(b"mdia", &atom(b"hdlr", &handler)),
    ]
    .concat();
    handler[8..12].copy_from_slice(b"soun");
    let tracks = [
        atom(
            b"trak",
            &[
                atom(b"tkhd", &track_header),
                atom(b"mdia", &atom(b"hdlr", &handler)),
            ]
            .concat(),
        ),
        atom(b"trak", &rotated_track),
    ]
    .concat();
    let extended = [
        b"\0\0\0\x01moov".as_slice(),
        &((tracks.len() + 16) as u64).to_be_bytes(),
        &tracks,
    ]
    .concat();
    page.register_virtual_response("/rotated", 200, extended)
        .unwrap();
    page.evaluate(
        r#"
        const v = document.querySelector('video');
        function check(w,h) {
            if (v.videoWidth !== w || v.videoHeight !== h)
                throw Error('expected '+w+'x'+h+' but got '+v.videoWidth+'x'+v.videoHeight);
        }
        check(0,0);
        v.src = '/clip'; check(17,11);
        const canvas = document.createElement('canvas');
        canvas.width = 37; canvas.height = 19;
        v.srcObject = canvas.captureStream(); check(37,19);
        v.srcObject = null; check(17,11);
        v.src = URL.createObjectURL(new Blob([Uint8Array.of(0,0,0,4,109,111,111,118)]));
        check(0,0);
        v.src = '/rotated'; check(11,17);
        v.src = '/clip'; check(17,11);
    "#,
        "video-metadata.js",
        Duration::from_secs(2),
    )
    .unwrap();
}
