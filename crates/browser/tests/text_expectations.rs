use agent_browser::PlaywrightPage;

#[test]
fn text_containment_waits_for_a_replacement_element() {
    let page = PlaywrightPage::new();
    page.set_content("<div id='result'>Pending</div>").unwrap();
    page.evaluate("setTimeout(()=>{document.getElementById('result').outerHTML='<p id=\"result\">Ready after replacement</p>'},60)").unwrap();
    page.expect(&page.locator("#result"))
        .to_contain_text("Ready")
        .unwrap();
}

#[test]
fn negated_text_containment_waits_for_the_text_to_change() {
    let page = PlaywrightPage::new();
    page.set_content("<div id='result'>Pending</div>").unwrap();
    page.evaluate("setTimeout(()=>{document.getElementById('result').textContent='Ready'},60)")
        .unwrap();
    page.expect(&page.locator("#result"))
        .not()
        .to_contain_text("Pending")
        .unwrap();
}

#[test]
fn text_containment_times_out_and_does_not_accept_missing_or_closed_pages() {
    let mut page = PlaywrightPage::new();
    page.set_content("<div id='result'>Pending</div>").unwrap();
    let start = std::time::Instant::now();
    let error = page
        .expect(&page.locator("#result"))
        .to_contain_text_with_timeout("Ready", 40)
        .unwrap_err();
    assert!(error.to_string().contains("within 40ms"));
    assert!(error.to_string().contains("Pending"));
    assert!(start.elapsed() >= std::time::Duration::from_millis(40));
    assert!(
        page.expect(&page.locator("#absent"))
            .not()
            .to_contain_text_with_timeout("Ready", 0)
            .is_err()
    );
    let assertion = page.expect(&page.locator("#result"));
    page.close();
    assert!(
        assertion
            .not()
            .to_contain_text_with_timeout("Ready", 0)
            .is_err()
    );
}

#[test]
fn text_containment_waits_for_a_delayed_live_response() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let (release_tx, release_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        for request_index in 0..2 {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "Missing request {request_index}");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0; 4096];
            let count = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..count]);
            let body = if request_index == 0 {
                assert!(request.starts_with("GET / "));
                "<button id='start'>Start</button><div id='result'>Pending</div><script>document.getElementById('start').addEventListener('click',()=>{fetch('/slow').then(r=>r.text()).then(t=>{document.getElementById('result').textContent=t})})</script>"
            } else {
                assert!(request.starts_with("GET /slow "));
                release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                "Network result"
            };
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let mut page = PlaywrightPage::new();
    page.goto(&url).unwrap();
    page.locator("#start").click().unwrap();
    assert_eq!(page.locator("#result").text_content().unwrap(), "Pending");
    release_tx.send(()).unwrap();
    page.expect(&page.locator("#result"))
        .to_contain_text_with_timeout("Network result", 2000)
        .unwrap();
    page.close();
    server.join().unwrap();
}
