#[test]
fn live_tcp_http_server_and_rfc6455_websocket_handshake_work() {
    use agent_browser_net::{
        HttpClient, IncomingHttpRequest, LiveHttpServer, LiveSocketTransport, LiveTcpWebSocket,
        RawHttpExchange, WebSocketOpcode, compute_websocket_accept_key, decode_client_frame,
        encode_server_frame,
    };
    use std::io::Write;
    use std::sync::Arc;

    assert_eq!(
        compute_websocket_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );

    let http_cb = Arc::new(|req: &IncomingHttpRequest| -> RawHttpExchange {
        if req.path == "/hello" {
            RawHttpExchange {
                status: 200,
                headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                body: b"live-socket-ok".to_vec(),
            }
        } else {
            RawHttpExchange {
                status: 404,
                headers: Vec::new(),
                body: b"not-found".to_vec(),
            }
        }
    });

    let ws_cb = Arc::new(
        |_req: &IncomingHttpRequest, mut stream: std::net::TcpStream| {
            let mut buf = [0u8; 512];
            if let Ok(n) = std::io::Read::read(&mut stream, &mut buf)
                && let Ok((frame, _)) = decode_client_frame(&buf[..n])
            {
                let reply = format!("echo:{}", String::from_utf8_lossy(&frame.payload));
                let wire = encode_server_frame(true, WebSocketOpcode::Text, reply.as_bytes());
                let _ = stream.write_all(&wire);
                let _ = stream.flush();
            }
        },
    );

    let ws_wire = Arc::new(
        |_req: &IncomingHttpRequest, client_wire: &[u8]| -> Vec<u8> {
            if let Ok((frame, _)) = decode_client_frame(client_wire) {
                let reply = format!("echo:{}", String::from_utf8_lossy(&frame.payload));
                encode_server_frame(true, WebSocketOpcode::Text, reply.as_bytes())
            } else {
                Vec::new()
            }
        },
    );
    let server = LiveHttpServer::start_with_wire_ws(http_cb, Some(ws_cb), Some(ws_wire))
        .expect("start server");
    let client = HttpClient::new_local_dev();
    let mut cookies = agent_browser_net::CookieJar::default();
    let mut transport = LiveSocketTransport::default();
    let resp = client
        .fetch(
            &mut transport,
            &mut cookies,
            "GET",
            &format!("{}/hello", server.base_url()),
            Vec::new(),
            None,
            0,
        )
        .expect("live socket HTTP fetch");
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body_text(), "live-socket-ok");

    let mut ws = LiveTcpWebSocket::connect(&server.ws_url("/ws")).expect("connect ws");
    ws.send_text("ping-over-tcp").expect("send text");
    let frame = ws.receive_frame().expect("receive frame");
    assert_eq!(frame.opcode, WebSocketOpcode::Text);
    assert_eq!(
        String::from_utf8_lossy(&frame.payload),
        "echo:ping-over-tcp"
    );
}
