use crate::dcep::{DcepAck, DcepOpen};
use bytes::Bytes;
use sctp_proto::{
    Association, AssociationHandle, ClientConfig, DatagramEvent, Endpoint, EndpointConfig, Event,
    Payload, PayloadProtocolIdentifier as Ppi, ReliabilityType, ServerConfig, StreamEvent,
    TransportConfig,
};
use std::{net::SocketAddr, sync::Arc, time::Instant};

pub struct Sctp {
    endpoint: Endpoint,
    association: Option<(AssociationHandle, Association)>,
    remote: SocketAddr,
    pub connected: bool,
    pub opened: Vec<u16>,
    pub messages: Vec<(u16, Ppi, Vec<u8>)>,
}
impl Sctp {
    pub fn new(client: bool) -> Self {
        let transport = Arc::new(
            TransportConfig::default()
                .with_max_init_retransmits(None)
                .with_max_send_message_size(32768)
                .with_max_receive_message_size(32768),
        );
        let mut config = EndpointConfig::default();
        config.max_payload_size(1100);
        let mut server = ServerConfig::default();
        server.transport = transport.clone();
        let mut endpoint = Endpoint::new(Arc::new(config), Some(Arc::new(server)));
        let remote = "127.0.0.1:5000".parse().unwrap();
        let association = client.then(|| {
            let mut config = ClientConfig::default();
            config.transport = transport;
            endpoint.connect(config, remote).unwrap()
        });
        Self {
            endpoint,
            association,
            remote,
            connected: false,
            opened: vec![],
            messages: vec![],
        }
    }
    pub fn receive(&mut self, data: Vec<u8>, now: Instant) {
        if let Some((id, event)) =
            self.endpoint
                .handle(now, self.remote, None, None, Bytes::from(data))
        {
            match event {
                DatagramEvent::NewAssociation(a) => {
                    if self.association.is_none() {
                        self.association = Some((id, a));
                    }
                }
                DatagramEvent::AssociationEvent(e) => {
                    self.association.as_mut().unwrap().1.handle_event(e)
                }
            }
        }
    }
    pub fn poll(&mut self, now: Instant) -> Vec<Bytes> {
        let mut packets = vec![];
        while let Some(t) = self.endpoint.poll_transmit() {
            if let Payload::RawEncode(p) = t.payload {
                packets.extend(p);
            }
        }
        let Some((id, a)) = &mut self.association else {
            return packets;
        };
        a.handle_timeout(now);
        while let Some(e) = a.poll_endpoint_event() {
            if let Some(e) = self.endpoint.handle_event(*id, e) {
                a.handle_event(e);
            }
        }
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
                                stream
                                    .set_reliability_params(true, ReliabilityType::Rexmit, 0)
                                    .unwrap();
                                self.opened.push(id);
                            }
                        } else {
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
        let mut stream = self
            .association
            .as_mut()
            .unwrap()
            .1
            .open_stream(id, Ppi::Binary)
            .unwrap();
        stream.write_with_ppi(&data[..len], Ppi::Dcep).unwrap();
    }
    pub fn write(&mut self, id: u16, ppi: Ppi, data: &[u8]) {
        self.association
            .as_mut()
            .unwrap()
            .1
            .stream(id)
            .unwrap()
            .write_with_ppi(data, ppi)
            .unwrap();
    }
}
