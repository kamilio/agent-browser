use agent_browser::BrowserSession;

fn images(pdf: &[u8]) -> Vec<Vec<u8>> {
    let marker = b"/Subtype /Image";
    let mut remaining = pdf;
    let mut result = Vec::new();
    while let Some(start) = remaining.windows(marker.len()).position(|w| w == marker) {
        remaining = &remaining[start..];
        let stream = remaining.windows(7).position(|w| w == b"stream\n").unwrap();
        let header = std::str::from_utf8(&remaining[..stream]).unwrap();
        let length: usize = header
            .split("/Length ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let data = &remaining[stream + 7..stream + 7 + length];
        let mut decoder = jpeg_decoder::Decoder::new(data);
        let pixels = decoder.decode().unwrap();
        assert_eq!(decoder.info().unwrap().width, 816);
        result.push(pixels);
        remaining = &remaining[stream + 7 + length..];
    }
    result
}

#[test]
fn pdf_paints_svg_canvas_and_content_beyond_first_page() {
    let mut browser = BrowserSession::default();
    browser.navigate_html("https://report.example/", r##"
        <style>body{margin:0}svg,canvas{display:block}</style>
        <svg width="100" height="100"><rect width="100" height="100" fill="#008000"/></svg>
        <canvas id="chart" width="100" height="100"></canvas>
        <div style="height:2400px"></div>
        <div style="width:100px;height:100px;background:#ff00ff">Final row</div>
        <script>let c=document.getElementById('chart').getContext('2d');c.fillStyle='#ff8000';c.fillRect(0,0,100,100)</script>
    "##).unwrap();
    let pdf = browser.export_pdf().unwrap();
    let pages = images(&pdf);
    assert_eq!(pages.len(), 3);
    let count = |page: &[u8], color: [u8; 3]| {
        page.chunks_exact(3)
            .filter(|p| p.iter().zip(color).all(|(&a, b)| a.abs_diff(b) < 15))
            .count()
    };
    assert!(count(&pages[0], [0, 128, 0]) > 8000, "SVG missing");
    assert!(count(&pages[0], [255, 128, 0]) > 8000, "canvas missing");
    assert!(count(&pages[2], [255, 0, 255]) > 8000, "final page missing");
    assert_eq!(
        pdf,
        browser.export_pdf().unwrap(),
        "render must not accumulate scroll offsets"
    );
    // Validate byte offsets in the PDF cross-reference table, including binary streams.
    let tail = String::from_utf8_lossy(&pdf[pdf.len() - 100..]);
    let xref: usize = tail
        .split("startxref\n")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(&pdf[xref..xref + 5], b"xref\n");
    let xref_text = std::str::from_utf8(&pdf[xref..]).unwrap();
    for (i, line) in xref_text.lines().skip(3).take(11).enumerate() {
        let offset: usize = line[..10].parse().unwrap();
        assert!(pdf[offset..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()));
    }
}

#[test]
fn oversized_pdf_returns_error_instead_of_partial_document() {
    let mut browser = BrowserSession::default();
    browser
        .navigate_html(
            "https://report.example/",
            "<div style='height:1000000px'></div>",
        )
        .unwrap();
    assert!(browser.export_pdf().is_err());
}
