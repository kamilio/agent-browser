use crate::dcep::{DcepAck, DcepOpen};
use bytes::Bytes;
use sctp_proto::{
    Association, ClientConfig, Endpoint, EndpointConfig, Event, Payload,
    PayloadProtocolIdentifier as Ppi, ReliabilityType, StreamEvent, TransportConfig,
};
use std::{sync::Arc, time::Instant};

pub struct Sctp {
    association: Association,
    awaiting_ack: Vec<u16>,
    pub connected: bool,
    pub opened: Vec<u16>,
    pub messages: Vec<(u16, Ppi, Vec<u8>)>,
}

impl Sctp {
    pub fn new() -> Self {
        let transport = Arc::new(
            TransportConfig::default()
                .with_max_init_retransmits(None)
                .with_max_send_message_size(32768)
                .with_max_receive_message_size(32768),
        );
        let mut config = EndpointConfig::default();
        config.max_payload_size(1100);
        let mut endpoint = Endpoint::new(Arc::new(config), None);
        let mut config = ClientConfig::default();
        config.transport = transport;
        // RFC 8841 section 9.3: both peers initiate SCTP, regardless of DTLS role.
        let (_, association) = endpoint
            .connect(config, "127.0.0.1:5000".parse().unwrap())
            .unwrap();
        Self {
            association,
            awaiting_ack: vec![],
            connected: false,
            opened: vec![],
            messages: vec![],
        }
    }
    pub fn receive(&mut self, data: Vec<u8>, now: Instant) {
        self.association.handle_datagram(now, Bytes::from(data));
    }
    pub fn poll(&mut self, now: Instant) -> Vec<Bytes> {
        let mut packets = vec![];
        let a = &mut self.association;
        a.handle_timeout(now);
        while a.poll_endpoint_event().is_some() {}
        while let Some(e) = a.poll() {
            match e {
                Event::Connected => self.connected = true,
                Event::HandshakeFailed { reason } | Event::AssociationLost { reason } => {
                    panic!("SCTP failed: {reason:?}")
                }
                Event::Stream(StreamEvent::Readable { id } | StreamEvent::Opened { id }) => {
                    let mut stream = a.stream(id).unwrap();
                    while let Some(chunks) = stream.read().unwrap() {
                        let mut data = vec![0; chunks.len()];
                        chunks.read(&mut data).unwrap();
                        if chunks.ppi == Ppi::Dcep {
                            if data.first() == Some(&3) {
                                let open = DcepOpen::try_from(data.as_slice()).unwrap();
                                let mut ack = [0];
                                DcepAck.marshal_to(&mut ack);
                                stream.write_with_ppi(&ack, Ppi::Dcep).unwrap();
                                stream
                                    .set_reliability_params(
                                        open.unordered,
                                        open.channel_type,
                                        open.reliability_parameter,
                                    )
                                    .unwrap();
                                self.opened.push(id);
                            } else {
                                DcepAck::try_from(data.as_slice()).unwrap();
                            }
                        }
                        // RFC 8832 section 6: ACK or peer data permits unordered
                        // sends. Receiving data can overtake the reliable ACK.
                        if (chunks.ppi != Ppi::Dcep || data.first() == Some(&2))
                            && let Some(index) =
                                self.awaiting_ack.iter().position(|pending| *pending == id)
                        {
                            self.awaiting_ack.swap_remove(index);
                            stream
                                .set_reliability_params(true, ReliabilityType::Rexmit, 0)
                                .unwrap();
                        }
                        if chunks.ppi != Ppi::Dcep {
                            self.messages.push((id, chunks.ppi, data));
                        }
                    }
                }
                _ => {}
            }
        }
        while let Some(t) = a.poll_transmit(now) {
            if let Payload::RawEncode(p) = t.payload {
                packets.extend(p);
            }
        }
        packets
    }
    pub fn open(&mut self, id: u16, label: &str) {
        let open = DcepOpen {
            unordered: true,
            channel_type: ReliabilityType::Rexmit,
            priority: 256,
            reliability_parameter: 0,
            label: label.into(),
            protocol: "".into(),
        };
        let mut data = [0; 100];
        let len = open.marshal_to(&mut data);
        let mut stream = self.association.open_stream(id, Ppi::Binary).unwrap();
        stream.write_with_ppi(&data[..len], Ppi::Dcep).unwrap();
        // RFC 8832 section 6 allows sending immediately after OPEN, ordered
        // until ACK or peer data confirms it. OPEN itself remains reliable.
        stream
            .set_reliability_params(false, ReliabilityType::Rexmit, 0)
            .unwrap();
        self.awaiting_ack.push(id);
        self.opened.push(id);
    }
    pub fn write(&mut self, id: u16, ppi: Ppi, data: &[u8]) {
        self.association
            .stream(id)
            .unwrap()
            .write_with_ppi(data, ppi)
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_channel_sends_ordered_data_before_ack_then_unordered_data() {
        let mut left = Sctp::new();
        let mut right = Sctp::new();
        let now = Instant::now();
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        left.open(0, "early send");
        assert_eq!(left.opened, [0], "local OPEN must not wait a round trip");
        for packet in left.poll(now) {
            right.receive(packet.to_vec(), now);
        }
        let delayed_ack = right.poll(now);
        assert_eq!(right.opened, [0]);
        // Inspect the wire DATA chunk's U bit. Before ACK, messages must stay
        // ordered behind OPEN; after ACK this channel is unordered.
        for confirmed in [false, true] {
            if confirmed {
                for packet in &delayed_ack {
                    left.receive(packet.to_vec(), now);
                }
                left.poll(now);
            }
            left.write(0, Ppi::Binary, b"media");
            let mut data_chunks = 0;
            for packet in left.poll(now) {
                let mut offset = 12; // SCTP common header
                while offset < packet.len() {
                    let len = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]) as usize;
                    assert!(len >= 4 && offset + len <= packet.len());
                    if packet[offset] == 0 {
                        assert_eq!(packet[offset + 1] & 4 != 0, confirmed);
                        data_chunks += 1;
                    }
                    offset += (len + 3) & !3;
                }
                right.receive(packet.to_vec(), now);
            }
            assert_eq!(data_chunks, 1);
            right.poll(now);
            assert_eq!(
                right.messages.pop(),
                Some((0, Ppi::Binary, b"media".to_vec()))
            );
        }
        assert_eq!(left.opened, [0], "ACK must not emit another opening");
    }

    #[test]
    fn data_before_channel_ack_opens_once_and_preserves_the_message() {
        let mut left = Sctp::new();
        let mut right = Sctp::new();
        let now = Instant::now();
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        assert!(left.connected && right.connected);
        left.open(0, "reordered");
        for packet in left.poll(now) {
            right.receive(packet.to_vec(), now);
        }
        let delayed_ack = right.poll(now);
        assert_eq!(right.opened, [0]);
        right.write(0, Ppi::Binary, b"before ack");
        for packet in right.poll(now) {
            left.receive(packet.to_vec(), now);
        }
        left.poll(now);
        assert_eq!(left.opened, [0], "peer data must preserve the open channel");
        assert_eq!(left.messages, [(0, Ppi::Binary, b"before ack".to_vec())]);
        left.write(0, Ppi::Binary, b"reply");
        for packet in left.poll(now) {
            right.receive(packet.to_vec(), now);
        }
        right.poll(now);
        assert_eq!(right.messages, [(0, Ppi::Binary, b"reply".to_vec())]);
        for packet in delayed_ack {
            left.receive(packet.to_vec(), now);
        }
        left.poll(now);
        assert_eq!(left.opened, [0], "late ACK must not reopen the channel");
    }

    #[test]
    fn delayed_initial_packet_does_not_close_an_established_channel() {
        let mut left = Sctp::new();
        let mut right = Sctp::new();
        let now = Instant::now();
        let delayed_init = right.poll(now);
        assert_eq!(delayed_init.len(), 1);
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        assert!(left.connected && right.connected);
        for packet in delayed_init {
            left.receive(packet.to_vec(), now);
        }
        left.open(0, "delayed");
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        assert!(left.opened.contains(&0) && right.opened.contains(&0));
    }

    #[test]
    fn simultaneous_initiators_open_channels_and_exchange_messages() {
        let mut left = Sctp::new();
        let mut right = Sctp::new();
        let now = Instant::now();
        // Poll both before delivery so their INIT packets cross in flight.
        for _ in 0..8 {
            let a = left.poll(now);
            let b = right.poll(now);
            for packet in a {
                right.receive(packet.to_vec(), now);
            }
            for packet in b {
                left.receive(packet.to_vec(), now);
            }
        }
        assert!(
            left.connected && right.connected,
            "simultaneous INIT stalled"
        );
        left.open(0, "even");
        right.open(1, "odd");
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        assert!(left.opened.contains(&0) && left.opened.contains(&1));
        assert!(right.opened.contains(&0) && right.opened.contains(&1));
        left.write(0, Ppi::Binary, b"left");
        right.write(1, Ppi::Binary, b"right");
        for _ in 0..8 {
            for packet in left.poll(now) {
                right.receive(packet.to_vec(), now);
            }
            for packet in right.poll(now) {
                left.receive(packet.to_vec(), now);
            }
        }
        assert_eq!(left.messages, [(1, Ppi::Binary, b"right".to_vec())]);
        assert_eq!(right.messages, [(0, Ppi::Binary, b"left".to_vec())]);
    }
}
