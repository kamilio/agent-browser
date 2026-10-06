use agent_browser_net::{
    IncomingHttpRequest, LiveHttpServer, LiveTcpWebSocket, RawHttpExchange, WebSocketOpcode,
    decode_client_frame, encode_server_frame,
};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn server_ping_is_answered_before_waiting_for_another_application_message() {
    for payload in [vec![], b"keepalive".to_vec(), vec![42; 125]] {
        let expected = payload.clone();
        let replies = Arc::new(Mutex::new(Vec::new()));
        let observed = replies.clone();
        let wire = Arc::new(move |_: &IncomingHttpRequest, bytes: &[u8]| {
            let (frame, _) = decode_client_frame(bytes).unwrap();
            if frame.opcode == WebSocketOpcode::Text {
                encode_server_frame(true, WebSocketOpcode::Ping, &payload)
            } else {
                observed.lock().unwrap().push((frame.opcode, frame.payload));
                encode_server_frame(true, WebSocketOpcode::Text, b"still connected")
            }
        });
        let wire_tcp = wire.clone();
        let server = LiveHttpServer::start_with_wire_ws(
            Arc::new(|_| RawHttpExchange {
                status: 404,
                headers: vec![],
                body: vec![],
            }),
            Some(Arc::new(move |request, mut socket| {
                socket
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                for _ in 0..2 {
                    let mut header = [0; 6];
                    if socket.read_exact(&mut header).is_err() {
                        return;
                    }
                    let mut bytes = header.to_vec();
                    bytes.resize(6 + (header[1] & 0x7f) as usize, 0);
                    socket.read_exact(&mut bytes[6..]).unwrap();
                    socket.write_all(&wire_tcp(request, &bytes)).unwrap();
                }
            })),
            Some(wire),
        )
        .unwrap();
        let mut client = LiveTcpWebSocket::connect(&server.ws_url("/keepalive")).unwrap();
        client.send_text("connected").unwrap();
        let ping = client.receive_frame().unwrap();
        assert_eq!(ping.opcode, WebSocketOpcode::Ping);
        // Existing callers may ignore control frames; transport owns their reply.
        let next = client
            .receive_frame()
            .expect("peer closed after unanswered ping");
        assert_eq!(next.payload, b"still connected");
        assert_eq!(
            *replies.lock().unwrap(),
            vec![(WebSocketOpcode::Pong, expected)]
        );
    }
}
