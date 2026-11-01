use agent_browser_net::{LiveHttpServer, RawHttpExchange};
use agent_browser_page_runtime::{Limits, PageRuntime};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

#[test]
fn request_uploads_copy_exact_bytes_before_running_user_code() {
    let (tx, rx) = mpsc::channel();
    let server = LiveHttpServer::start(
        Arc::new(move |req| {
            if req.path == "/custom-method" {
                assert_eq!(req.method, "paTch");
            }
            tx.send((
                req.body.clone(),
                req.header("content-type").map(str::to_owned),
            ))
            .unwrap();
            RawHttpExchange {
                status: 200,
                headers: vec![],
                body: vec![],
            }
        }),
        None,
    )
    .unwrap();
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        &server.base_url(),
        None,
    )
    .unwrap();
    page.set_live_socket_enabled(true).unwrap();
    let timeout = Duration::from_secs(3);
    let mut run = |js: &str| {
        page.evaluate(js, "upload.js", timeout).unwrap();
        rx.recv_timeout(timeout).unwrap()
    };
    assert_eq!(
        run(r#"
        const req = new XMLHttpRequest(), bytes = Uint8Array.of(0,255,0,128,0);
        const view = new DataView(bytes.buffer,1,3);
        Object.defineProperty(view,'buffer',{get(){throw Error('shadowed buffer')}});
        req.open('POST','/echo');
        req.onloadstart = () => bytes.fill(9);
        req.send(view);
    "#),
        (vec![255, 0, 128], None)
    );
    assert_eq!(
        run(r#"
        const sync = new XMLHttpRequest();
        sync.open('POST','/echo',false);
        const rab = new ArrayBuffer(0,{maxByteLength:4});
        for (const body of [rab,new Uint8Array(rab),new DataView(rab)]) {
            let threw = false;
            try { sync.send(body); } catch(e) { threw=e instanceof TypeError; }
            if (!threw || sync.readyState!==1) throw Error('request was dispatched');
        }
        sync.send('__B64_BODY__:YQ==\uD800');
    "#),
        (
            "__B64_BODY__:YQ==�".as_bytes().to_vec(),
            Some("text/plain;charset=UTF-8".into())
        )
    );
    assert_eq!(
        run(r#"
        const fetchBytes = Uint8Array.of(1,127,255,3);
        const request = new Request('/custom-method',{method:'paTch',body:fetchBytes.subarray(1,3)});
        Object.defineProperty(request,'method',{get(){throw Error('shadowed request method')}});
        fetchBytes.fill(0);
        const observed = request.body;
        fetch(request);
        if (!observed.locked || !request.bodyUsed) throw Error('upload did not consume the exposed stream');
    "#),
        (vec![127, 255], None)
    );
    assert_eq!(
        run(r#"
        const again = new XMLHttpRequest();
        again.open('POST','/echo',false);
        const body = {toString(){ again.open('GET','/other',false); return 'discarded'; }};
        again.send(body);
    "#),
        (vec![], None)
    );
    let mut boundaries = Vec::new();
    for upload in [
        "const upload = new XMLHttpRequest(); upload.open('POST','/echo'); \
         upload.onloadstart = () => form.delete('item'); upload.send(form);",
        "fetch('/echo', {method:'POST', body:form}); form.delete('item');",
        "const r = new Request('/echo', {method:'POST', body:form}); form.delete('item'); \
         const clone = r.clone(); \
         if (r.headers.get('content-type') !== clone.headers.get('content-type')) throw Error('boundary changed'); \
         fetch(clone);",
    ] {
        let (bytes, header) = run(&format!(
            r#"{{const form = new FormData();
                form.append('item','line\nnext');
                form.append('item',new Blob([Uint8Array.of(0xff,0x00,0x80)]),'a"\nb');
                form.entries = () => {{ throw Error('shadowed entries') }};
                {upload}
            }}"#
        ));
        let header = header.unwrap();
        let boundary = header
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let mut expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"item\"\r\n\r\nline\r\nnext\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"item\"; filename=\"a%22%0Ab\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        ).into_bytes();
        expected.extend([0xff, 0x00, 0x80]);
        expected.extend(format!("\r\n--{boundary}--\r\n").bytes());
        assert_eq!(bytes, expected);
        boundaries.push(boundary.to_owned());
    }
    assert_ne!(boundaries[0], boundaries[1]);
}

#[test]
fn inherited_upload_checks_mode_before_transfer_and_aborts_the_producer() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://upload.fixture.test/",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(2);
    page.evaluate(r#"
        globalThis.uploadResult = 'pending';
        (async () => {
            let cancelled;
            const controller = new AbortController();
            const body = new ReadableStream({cancel(reason) { cancelled = reason; }});
            const req = new Request('/echo', {method:'POST', body, duplex:'half', signal:controller.signal});
            for (const init of [{keepalive:true}, {mode:'no-cors'}]) {
                try { await fetch(req, init); throw Error('invalid stream accepted'); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
                if (req.bodyUsed) throw Error('rejected init consumed the body');
            }
            const upload = fetch(req);
            controller.abort(false);
            try { await upload; throw Error('aborted upload fulfilled'); }
            catch (e) { if (e !== false) throw e; }
            if (cancelled !== false) throw Error('producer did not receive the abort reason');
            uploadResult = 'ok';
        })().catch(e => { uploadResult = String(e); });
    "#, "upload-abort.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("uploadResult", "result.js", timeout)
            .unwrap(),
        "ok"
    );
}
