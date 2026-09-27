use crate::url::NetError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WebSocketOpcode {
    Continuation = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

impl WebSocketOpcode {
    pub fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Continuation),
            1 => Some(Self::Text),
            2 => Some(Self::Binary),
            8 => Some(Self::Close),
            9 => Some(Self::Ping),
            10 => Some(Self::Pong),
            _ => None,
        }
    }

    pub fn is_control(self) -> bool {
        (self as u8) >= 8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSocketFrame {
    pub fin: bool,
    pub opcode: WebSocketOpcode,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebSocketServerFrameHeader {
    pub fin: bool,
    pub opcode: WebSocketOpcode,
    pub payload_length: usize,
    pub header_length: usize,
}

fn validate_control_frame(
    fin: bool,
    opcode: WebSocketOpcode,
    payload_len: usize,
) -> Result<(), NetError> {
    if opcode.is_control() && (!fin || payload_len > 125) {
        return Err(NetError::BlockedOrigin(
            "WebSocket control frames must be final and at most 125 bytes".to_owned(),
        ));
    }
    if opcode == WebSocketOpcode::Close && payload_len == 1 {
        return Err(NetError::BlockedOrigin(
            "WebSocket close payload must not contain exactly one byte".to_owned(),
        ));
    }
    Ok(())
}

pub fn inspect_server_frame_header(
    input: &[u8],
    max_frame_payload_bytes: usize,
) -> Result<Option<WebSocketServerFrameHeader>, NetError> {
    if max_frame_payload_bytes == 0 {
        return Err(NetError::BlockedOrigin(
            "WebSocket frame payload bound must be positive".to_owned(),
        ));
    }
    if input.is_empty() {
        return Ok(None);
    }
    let first = input[0];
    if (first & 0x70) != 0 {
        return Err(NetError::BlockedOrigin(
            "WebSocket extensions are not supported: RSV bits must be zero".to_owned(),
        ));
    }
    let fin = (first & 0x80) != 0;
    let opcode = WebSocketOpcode::from_u8(first & 0x0f)
        .ok_or_else(|| NetError::BlockedOrigin("Invalid WebSocket opcode".to_owned()))?;
    validate_control_frame(fin, opcode, 0)?;

    if input.len() < 2 {
        return Ok(None);
    }
    let second = input[1];
    if (second & 0x80) != 0 {
        return Err(NetError::BlockedOrigin(
            "Server frames must be unmasked".to_owned(),
        ));
    }
    let length_marker = (second & 0x7f) as usize;
    validate_control_frame(fin, opcode, length_marker)?;
    let header_length = match length_marker {
        127 => 10,
        126 => 4,
        _ => 2,
    };
    if length_marker == 127 && input.len() >= 3 && (input[2] & 0x80) != 0 {
        return Err(NetError::BlockedOrigin(
            "WebSocket 64-bit length must have its high bit clear".to_owned(),
        ));
    }
    if input.len() < header_length {
        return Ok(None);
    }
    let payload_length = if length_marker == 126 {
        let len = usize::from(input[2]) * 256 + usize::from(input[3]);
        if len < 126 {
            return Err(NetError::BlockedOrigin(
                "Nonminimal WebSocket length".to_owned(),
            ));
        }
        len
    } else if length_marker == 127 {
        let mut declared = 0u64;
        for &b in &input[2..10] {
            declared = (declared << 8) | u64::from(b);
        }
        if declared < 65536 {
            return Err(NetError::BlockedOrigin(
                "Nonminimal WebSocket length".to_owned(),
            ));
        }
        if declared > max_frame_payload_bytes as u64 {
            return Err(NetError::BlockedOrigin(
                "WebSocket frame payload exceeds bound".to_owned(),
            ));
        }
        declared as usize
    } else {
        length_marker
    };

    if payload_length > max_frame_payload_bytes {
        return Err(NetError::BlockedOrigin(
            "WebSocket frame payload exceeds bound".to_owned(),
        ));
    }

    Ok(Some(WebSocketServerFrameHeader {
        fin,
        opcode,
        payload_length,
        header_length,
    }))
}

pub fn decode_server_frame(
    input: &[u8],
    max_frame_payload_bytes: usize,
) -> Result<Option<(WebSocketFrame, usize)>, NetError> {
    let Some(header) = inspect_server_frame_header(input, max_frame_payload_bytes)? else {
        return Ok(None);
    };
    if header.payload_length > input.len() - header.header_length {
        return Ok(None);
    }
    let end = header.header_length + header.payload_length;
    let payload = input[header.header_length..end].to_vec();
    Ok(Some((
        WebSocketFrame {
            fin: header.fin,
            opcode: header.opcode,
            payload,
        },
        end,
    )))
}

pub fn encode_client_frame(
    frame: &WebSocketFrame,
    masking_key: [u8; 4],
    max_frame_payload_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    if max_frame_payload_bytes == 0 {
        return Err(NetError::BlockedOrigin(
            "WebSocket frame payload bound must be positive".to_owned(),
        ));
    }
    let payload_len = frame.payload.len();
    validate_control_frame(frame.fin, frame.opcode, payload_len)?;
    if payload_len > max_frame_payload_bytes {
        return Err(NetError::BlockedOrigin(
            "WebSocket frame payload exceeds bound".to_owned(),
        ));
    }
    let header_len = if payload_len > 65535 {
        10
    } else if payload_len > 125 {
        4
    } else {
        2
    };
    let mut out = Vec::with_capacity(header_len + 4 + payload_len);
    out.push((if frame.fin { 0x80 } else { 0 }) | (frame.opcode as u8));
    out.push(
        0x80 | match header_len {
            10 => 127,
            4 => 126,
            _ => payload_len as u8,
        },
    );
    if header_len == 4 {
        out.extend_from_slice(&(payload_len as u16).to_be_bytes());
    } else if header_len == 10 {
        out.extend_from_slice(&(payload_len as u64).to_be_bytes());
    }
    out.extend_from_slice(&masking_key);
    for (i, &b) in frame.payload.iter().enumerate() {
        out.push(b ^ masking_key[i % 4]);
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebSocketIncomingEvent {
    TextMessage(String),
    BinaryMessage(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: Option<u16>, reason: String },
}

pub struct WebSocketReceiver {
    max_frame_bytes: usize,
    max_message_bytes: usize,
    max_frames_per_push: usize,
    buffer: Vec<u8>,
    fragmented_opcode: Option<WebSocketOpcode>,
    fragmented_payload: Vec<u8>,
    closed: bool,
}

impl WebSocketReceiver {
    pub fn new(
        max_frame_bytes: usize,
        max_message_bytes: usize,
        max_frames_per_push: usize,
    ) -> Result<Self, NetError> {
        if max_frame_bytes == 0
            || max_message_bytes == 0
            || max_frames_per_push == 0
            || max_frame_bytes > max_message_bytes
        {
            return Err(NetError::BlockedOrigin(
                "Invalid WebSocket receiver limits".to_owned(),
            ));
        }
        Ok(Self {
            max_frame_bytes,
            max_message_bytes,
            max_frames_per_push,
            buffer: Vec::new(),
            fragmented_opcode: None,
            fragmented_payload: Vec::new(),
            closed: false,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<WebSocketIncomingEvent>, NetError> {
        if self.closed {
            return Ok(Vec::new());
        }
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut frames_processed = 0usize;

        while let Some((frame, consumed)) = decode_server_frame(&self.buffer, self.max_frame_bytes)?
        {
            frames_processed += 1;
            if frames_processed > self.max_frames_per_push {
                return Err(NetError::BlockedOrigin(
                    "Exceeded max WebSocket frames per push".to_owned(),
                ));
            }
            self.buffer.drain(..consumed);

            match frame.opcode {
                WebSocketOpcode::Ping => events.push(WebSocketIncomingEvent::Ping(frame.payload)),
                WebSocketOpcode::Pong => events.push(WebSocketIncomingEvent::Pong(frame.payload)),
                WebSocketOpcode::Close => {
                    let close_ev = decode_close_payload(&frame.payload)?;
                    self.closed = true;
                    events.push(close_ev);
                    break;
                }
                WebSocketOpcode::Text | WebSocketOpcode::Binary => {
                    if self.fragmented_opcode.is_some() {
                        return Err(NetError::BlockedOrigin(
                            "Received new data frame while fragmented message is in progress"
                                .to_owned(),
                        ));
                    }
                    if frame.fin {
                        events.push(finalize_data_message(frame.opcode, frame.payload)?);
                    } else {
                        if frame.payload.len() > self.max_message_bytes {
                            return Err(NetError::BlockedOrigin(
                                "WebSocket message exceeds bound".to_owned(),
                            ));
                        }
                        self.fragmented_opcode = Some(frame.opcode);
                        self.fragmented_payload = frame.payload;
                    }
                }
                WebSocketOpcode::Continuation => {
                    let Some(orig_op) = self.fragmented_opcode else {
                        return Err(NetError::BlockedOrigin(
                            "Unexpected WebSocket continuation frame".to_owned(),
                        ));
                    };
                    if self.fragmented_payload.len() + frame.payload.len() > self.max_message_bytes
                    {
                        return Err(NetError::BlockedOrigin(
                            "WebSocket fragmented message exceeds bound".to_owned(),
                        ));
                    }
                    self.fragmented_payload.extend_from_slice(&frame.payload);
                    if frame.fin {
                        let full = std::mem::take(&mut self.fragmented_payload);
                        self.fragmented_opcode = None;
                        events.push(finalize_data_message(orig_op, full)?);
                    }
                }
            }
        }
        Ok(events)
    }
}

fn finalize_data_message(
    opcode: WebSocketOpcode,
    payload: Vec<u8>,
) -> Result<WebSocketIncomingEvent, NetError> {
    if opcode == WebSocketOpcode::Text {
        let text = String::from_utf8(payload)
            .map_err(|_| NetError::BlockedOrigin("Invalid WebSocket UTF-8".to_owned()))?;
        Ok(WebSocketIncomingEvent::TextMessage(text))
    } else {
        Ok(WebSocketIncomingEvent::BinaryMessage(payload))
    }
}

fn decode_close_payload(payload: &[u8]) -> Result<WebSocketIncomingEvent, NetError> {
    if payload.is_empty() {
        return Ok(WebSocketIncomingEvent::Close {
            code: None,
            reason: String::new(),
        });
    }
    if payload.len() == 1 {
        return Err(NetError::BlockedOrigin(
            "WebSocket close payload must not contain exactly one byte".to_owned(),
        ));
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let valid_code = ((1000..=1014).contains(&code) && !matches!(code, 1004..=1006))
        || (3000..=4999).contains(&code);
    if !valid_code {
        return Err(NetError::BlockedOrigin(
            "Invalid WebSocket close code".to_owned(),
        ));
    }
    let reason = std::str::from_utf8(&payload[2..])
        .map_err(|_| NetError::BlockedOrigin("Invalid WebSocket UTF-8".to_owned()))?
        .to_owned();
    Ok(WebSocketIncomingEvent::Close {
        code: Some(code),
        reason,
    })
}
