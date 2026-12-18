//! Native Zoom packet transport. SDP uses the meeting's existing signaling;
//! media stays in the SDK's existing encoded packet format.
mod dcep;
mod dtls;
mod sctp;

use is::{
    Candidate, IceAgent, IceAgentEvent, IceCreds, Protocol,
    stun::{StunMessage, StunPacket},
};
use sctp_proto::PayloadProtocolIdentifier as Ppi;
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    sync::mpsc,
    time::{Duration, Instant},
};

const LIMIT: usize = 32768;
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid data-channel protocol")
}
fn output(kind: u8, data: &[u8]) -> io::Result<()> {
    if data.len() > LIMIT {
        return Err(invalid());
    }
    let mut out = io::stdout().lock();
    out.write_all(&[kind])?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}

// Fixed phase IDs and elapsed milliseconds only; never include signaling data.
fn phase(id: u8, started: Instant) -> io::Result<()> {
    let mut bytes = [0; 5];
    bytes[0] = id;
    bytes[1..].copy_from_slice(&(started.elapsed().as_millis() as u32).to_le_bytes());
    output(4, &bytes)
}

fn receive_packet(
    ice: &mut IceAgent,
    dtls: &mut dtls::Peer,
    destination: Option<SocketAddr>,
    now: Instant,
    local: SocketAddr,
    source: SocketAddr,
    bytes: &[u8],
) {
    if bytes.first().is_some_and(|b| *b < 2) {
        if let Ok(message) = StunMessage::parse(bytes) {
            ice.handle_packet(
                now,
                StunPacket {
                    proto: Protocol::Udp,
                    source,
                    destination: local,
                    message,
                },
            );
        }
    } else if destination == Some(source) || ice.has_viable_remote_candidate(source) {
        // Connectivity can succeed earlier in this batch, before its queued
        // nomination event updates the send destination. Keep the peer's first
        // handshake packet instead of forcing a retransmission.
        dtls.receive(bytes);
    }
}

/// Private child-process protocol used by the Zoom media publisher. No page or
/// browser engine is started. The parent owns signaling, lifetime and fallback.
pub fn run(gateway: &str) -> io::Result<()> {
    let started = Instant::now();
    let route = (gateway, 443)
        .to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(invalid)?;
    let routing = UdpSocket::bind("0.0.0.0:0")?;
    routing.connect(route)?;
    let socket = UdpSocket::bind(SocketAddr::new(routing.local_addr()?.ip(), 0))?;
    drop(routing);
    socket.set_nonblocking(true)?;
    let local = socket.local_addr()?;
    phase(0, started)?;
    let mut ice = IceAgent::new(IceCreds::new());
    ice.set_controlling(true);
    let candidate = Candidate::host(local, "udp").map_err(|_| invalid())?;
    ice.add_local_candidate(candidate.clone());
    let mut dtls = dtls::Peer::new(false);
    let fingerprint = dtls
        .fingerprint
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let creds = ice.local_credentials();
    let offer = format!(
        "v=0\r\no=- 1 1 IN IP4 {}\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\nm=application {} UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 {}\r\na=mid:0\r\na=ice-ufrag:{}\r\na=ice-pwd:{}\r\na=ice-options:trickle\r\na=fingerprint:sha-256 {}\r\na=setup:actpass\r\na=sctp-port:5000\r\na=max-message-size:{LIMIT}\r\na={}\r\na=end-of-candidates\r\n",
        local.ip(),
        local.port(),
        local.ip(),
        creds.ufrag,
        creds.pass,
        fingerprint,
        candidate.to_sdp_string()
    );
    output(3, offer.as_bytes())?;
    phase(1, started)?;
    let mut header = [0; 5];
    let mut stdin = io::stdin().lock();
    stdin.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
    if header[0] != 3 || size == 0 || size > LIMIT {
        return Err(invalid());
    }
    let mut answer = vec![0; size];
    stdin.read_exact(&mut answer)?;
    phase(2, started)?;
    drop(stdin);
    let answer = std::str::from_utf8(&answer).map_err(|_| invalid())?;
    let field = |name: &str| {
        answer
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .ok_or_else(invalid)
    };
    let active = match field("a=setup:")? {
        "active" => false,
        "passive" => true,
        _ => return Err(invalid()),
    };
    dtls.client(active);
    ice.set_remote_credentials(IceCreds {
        ufrag: field("a=ice-ufrag:")?.into(),
        pass: field("a=ice-pwd:")?.into(),
    });
    let fingerprint: [u8; 32] = field("a=fingerprint:sha-256 ")?
        .split(':')
        .map(|b| u8::from_str_radix(b, 16).map_err(|_| invalid()))
        .collect::<io::Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| invalid())?;
    for c in answer
        .lines()
        .filter_map(|l| l.strip_prefix("a=candidate:"))
    {
        if let Ok(candidate) = Candidate::from_sdp_string(&format!("candidate:{c}")) {
            ice.add_remote_candidate(candidate);
        }
    }
    let (sender, receiver) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut header = [0; 5];
            if input.read_exact(&mut header).is_err() {
                break;
            }
            let size = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
            if header[0] != 1 || size > LIMIT {
                break;
            }
            let mut data = vec![0; size];
            if input.read_exact(&mut data).is_err() || sender.send(data).is_err() {
                break;
            }
        }
    });
    let mut destination = None;
    let mut sctp = None;
    let stream_id = if active { 0 } else { 1 };
    let mut channel_requested = false;
    let mut opened = false;
    let mut received = false;
    let mut buf = [0; 65536];
    let start = Instant::now();
    loop {
        let now = Instant::now();
        if !opened && start.elapsed() > Duration::from_secs(15) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Data-channel connection timed out",
            ));
        }
        for _ in 0..256 {
            let (len, source) = match socket.recv_from(&mut buf) {
                Ok(v) => v,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            };
            receive_packet(
                &mut ice,
                &mut dtls,
                destination,
                now,
                local,
                source,
                &buf[..len],
            );
        }
        ice.handle_timeout(now);
        while let Some(p) = ice.poll_transmit() {
            socket.send_to(&p.contents, p.destination)?;
        }
        while let Some(event) = ice.poll_event() {
            match event {
                IceAgentEvent::NominatedSend {
                    destination: remote,
                    ..
                } => {
                    if destination.is_none() {
                        phase(3, started)?;
                    }
                    destination = Some(remote);
                }
                IceAgentEvent::IceConnectionStateChange(state) if state.is_disconnected() => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Data channel disconnected",
                    ));
                }
                _ => {}
            }
        }
        if let Some(destination) = destination {
            dtls.timeout();
            if !dtls.ready() {
                dtls.handshake();
            }
            if dtls.ready() {
                if sctp.is_none() {
                    dtls.check_peer(fingerprint);
                    phase(4, started)?;
                    sctp = Some(sctp::Sctp::new(active));
                }
                let s = sctp.as_mut().unwrap();
                while let Some(packet) = dtls.read() {
                    s.receive(packet, now);
                }
                for packet in s.poll(now) {
                    dtls.write(&packet);
                }
                if s.connected && !channel_requested {
                    phase(5, started)?;
                    s.open(stream_id, "ZoomWebclientVideoDataChannel");
                    channel_requested = true;
                }
                if !opened && s.opened.contains(&stream_id) {
                    phase(6, started)?;
                    opened = true;
                    output(2, b"open")?;
                }
                if opened {
                    for _ in 0..256 {
                        match receiver.try_recv() {
                            Ok(data) => s.write(stream_id, Ppi::Binary, &data),
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                        }
                    }
                }
                for (id, ppi, data) in std::mem::take(&mut s.messages) {
                    if id != stream_id || ppi != Ppi::Binary {
                        return Err(invalid());
                    }
                    if !received {
                        phase(7, started)?;
                        received = true;
                    }
                    output(1, &data)?;
                }
            }
            for packet in dtls.drain() {
                socket.send_to(&packet, destination)?;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_follows_ice_response_in_the_same_receive_batch() {
        let local = "127.0.0.1:10000".parse().unwrap();
        let remote = "127.0.0.1:10001".parse().unwrap();
        let mut ice = IceAgent::new(IceCreds::new());
        let mut peer = IceAgent::new(IceCreds::new());
        ice.set_controlling(true);
        peer.set_controlling(false);
        ice.set_remote_credentials(peer.local_credentials().clone());
        peer.set_remote_credentials(ice.local_credentials().clone());
        let ours = Candidate::host(local, "udp").unwrap();
        let theirs = Candidate::host(remote, "udp").unwrap();
        ice.add_local_candidate(ours.clone());
        ice.add_remote_candidate(theirs.clone());
        peer.add_local_candidate(theirs);
        peer.add_remote_candidate(ours);
        let now = Instant::now();
        ice.handle_timeout(now);
        let check = ice.poll_transmit().expect("initial connectivity check");
        peer.handle_packet(
            now,
            StunPacket {
                proto: Protocol::Udp,
                source: local,
                destination: remote,
                message: StunMessage::parse(&check.contents).unwrap(),
            },
        );
        let reply = peer.poll_transmit().expect("connectivity response");
        let mut server = dtls::Peer::new(false);
        let mut client = dtls::Peer::new(true);
        client.handshake();
        let hello = client.drain();
        assert!(!hello.is_empty());

        // A UDP receive batch can contain the connectivity response followed
        // immediately by ClientHello. NominatedSend is still queued until the
        // batch has drained, so the application has not set its destination.
        receive_packet(
            &mut ice,
            &mut server,
            None,
            now,
            local,
            remote,
            &reply.contents,
        );
        assert!(ice.has_viable_remote_candidate(remote));
        for packet in hello {
            receive_packet(&mut ice, &mut server, None, now, local, remote, &packet);
        }
        assert!(
            std::iter::from_fn(|| ice.poll_event())
                .any(|event| matches!(event, IceAgentEvent::NominatedSend { .. }))
        );
        server.handshake();
        assert!(
            !server.drain().is_empty(),
            "ClientHello was discarded before nomination was polled"
        );
    }

    #[test]
    fn native_channel_preserves_fragmented_messages_and_datagram_boundaries() {
        let mut client = dtls::Peer::new(true);
        let mut server = dtls::Peer::new(false);
        for _ in 0..100 {
            client.handshake();
            for packet in client.drain() {
                server.receive(&packet);
            }
            server.handshake();
            for packet in server.drain() {
                client.receive(&packet);
            }
            if client.ready() && server.ready() {
                break;
            }
        }
        assert!(client.ready() && server.ready());
        client.check_peer(server.fingerprint);
        server.check_peer(client.fingerprint);
        let mut send = sctp::Sctp::new(true);
        let mut recv = sctp::Sctp::new(false);
        let mut requested = false;
        let mut wrote = false;
        let mut lengths = vec![];
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(5) {
            let now = Instant::now();
            for packet in send.poll(now) {
                client.write(&packet);
            }
            for packet in client.drain() {
                server.receive(&packet);
            }
            while let Some(packet) = server.read() {
                recv.receive(packet, now);
            }
            for packet in recv.poll(now) {
                server.write(&packet);
            }
            for packet in server.drain() {
                client.receive(&packet);
            }
            while let Some(packet) = client.read() {
                send.receive(packet, now);
            }
            if send.connected && !requested {
                send.open(0, "test");
                requested = true;
            }
            if send.opened.contains(&0) && !wrote {
                for len in [1, 300, 1100, 4096, LIMIT] {
                    send.write(0, Ppi::Binary, &vec![(len % 251) as u8; len]);
                }
                wrote = true;
            }
            for (id, ppi, data) in std::mem::take(&mut recv.messages) {
                recv.write(id, ppi, &data);
            }
            for (_, ppi, data) in std::mem::take(&mut send.messages) {
                assert_eq!(ppi, Ppi::Binary);
                assert!(data.iter().all(|b| *b == (data.len() % 251) as u8));
                lengths.push(data.len());
            }
            if lengths.len() == 5 {
                lengths.sort_unstable();
                assert_eq!(lengths, [1, 300, 1100, 4096, LIMIT]);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("Data channel did not echo every complete message");
    }
}
