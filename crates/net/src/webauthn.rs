//! CTAP2 CBOR encoding/decoding and WebAuthn passkey credential synthesis (`src/ctap-*.ts`).

use crate::url::NetError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CborValue {
    Unsigned(u64),
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborValue>),
    Map(Vec<(CborValue, CborValue)>),
    Bool(bool),
}

pub fn encode_cbor(val: &CborValue) -> Vec<u8> {
    let mut out = Vec::new();
    encode_cbor_into(val, &mut out);
    out
}

fn encode_type_and_len(major: u8, len: u64, out: &mut Vec<u8>) {
    let prefix = major << 5;
    if len < 24 {
        out.push(prefix | (len as u8));
    } else if len <= u64::from(u8::MAX) {
        out.push(prefix | 24);
        out.push(len as u8);
    } else if len <= u64::from(u16::MAX) {
        out.push(prefix | 25);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else if len <= u64::from(u32::MAX) {
        out.push(prefix | 26);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&len.to_be_bytes());
    }
}

fn encode_cbor_into(val: &CborValue, out: &mut Vec<u8>) {
    match val {
        CborValue::Unsigned(n) => encode_type_and_len(0, *n, out),
        CborValue::Negative(n) => {
            let arg = (-1i64 - *n).max(0) as u64;
            encode_type_and_len(1, arg, out);
        }
        CborValue::Bytes(bytes) => {
            encode_type_and_len(2, bytes.len() as u64, out);
            out.extend_from_slice(bytes);
        }
        CborValue::Text(s) => {
            encode_type_and_len(3, s.len() as u64, out);
            out.extend_from_slice(s.as_bytes());
        }
        CborValue::Array(items) => {
            encode_type_and_len(4, items.len() as u64, out);
            for item in items {
                encode_cbor_into(item, out);
            }
        }
        CborValue::Map(entries) => {
            encode_type_and_len(5, entries.len() as u64, out);
            for (k, v) in entries {
                encode_cbor_into(k, out);
                encode_cbor_into(v, out);
            }
        }
        CborValue::Bool(b) => {
            out.push(if *b { 0xf5 } else { 0xf4 });
        }
    }
}

pub fn decode_cbor(bytes: &[u8]) -> Result<(CborValue, usize), NetError> {
    let mut pos = 0usize;
    let val = decode_cbor_at(bytes, &mut pos)?;
    Ok((val, pos))
}

fn read_cbor_len(bytes: &[u8], pos: &mut usize, info: u8) -> Result<u64, NetError> {
    if info < 24 {
        return Ok(u64::from(info));
    }
    match info {
        24 => {
            if *pos >= bytes.len() {
                return Err(NetError::InvalidUrl("Truncated CBOR u8".to_owned()));
            }
            let v = bytes[*pos];
            *pos += 1;
            Ok(u64::from(v))
        }
        25 => {
            if *pos + 2 > bytes.len() {
                return Err(NetError::InvalidUrl("Truncated CBOR u16".to_owned()));
            }
            let v = u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]);
            *pos += 2;
            Ok(u64::from(v))
        }
        26 => {
            if *pos + 4 > bytes.len() {
                return Err(NetError::InvalidUrl("Truncated CBOR u32".to_owned()));
            }
            let v = u32::from_be_bytes([
                bytes[*pos],
                bytes[*pos + 1],
                bytes[*pos + 2],
                bytes[*pos + 3],
            ]);
            *pos += 4;
            Ok(u64::from(v))
        }
        _ => Err(NetError::InvalidUrl(
            "Unsupported CBOR length info".to_owned(),
        )),
    }
}

fn decode_cbor_at(bytes: &[u8], pos: &mut usize) -> Result<CborValue, NetError> {
    if *pos >= bytes.len() {
        return Err(NetError::InvalidUrl(
            "Unexpected end of CBOR input".to_owned(),
        ));
    }
    let initial = bytes[*pos];
    *pos += 1;
    let major = initial >> 5;
    let info = initial & 0x1f;
    match major {
        0 => Ok(CborValue::Unsigned(read_cbor_len(bytes, pos, info)?)),
        1 => {
            let n = read_cbor_len(bytes, pos, info)? as i64;
            Ok(CborValue::Negative(-1 - n))
        }
        2 => {
            let len = read_cbor_len(bytes, pos, info)? as usize;
            if *pos + len > bytes.len() {
                return Err(NetError::InvalidUrl(
                    "Truncated CBOR byte string".to_owned(),
                ));
            }
            let slice = bytes[*pos..*pos + len].to_vec();
            *pos += len;
            Ok(CborValue::Bytes(slice))
        }
        3 => {
            let len = read_cbor_len(bytes, pos, info)? as usize;
            if *pos + len > bytes.len() {
                return Err(NetError::InvalidUrl(
                    "Truncated CBOR text string".to_owned(),
                ));
            }
            let s = std::str::from_utf8(&bytes[*pos..*pos + len])
                .map_err(|_| NetError::InvalidUrl("Invalid UTF-8 in CBOR text".to_owned()))?
                .to_owned();
            *pos += len;
            Ok(CborValue::Text(s))
        }
        4 => {
            let len = read_cbor_len(bytes, pos, info)? as usize;
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(decode_cbor_at(bytes, pos)?);
            }
            Ok(CborValue::Array(items))
        }
        5 => {
            let len = read_cbor_len(bytes, pos, info)? as usize;
            let mut entries = Vec::with_capacity(len);
            for _ in 0..len {
                let k = decode_cbor_at(bytes, pos)?;
                let v = decode_cbor_at(bytes, pos)?;
                entries.push((k, v));
            }
            Ok(CborValue::Map(entries))
        }
        7 => match info {
            20 => Ok(CborValue::Bool(false)),
            21 => Ok(CborValue::Bool(true)),
            _ => Err(NetError::InvalidUrl(
                "Unsupported CBOR simple value".to_owned(),
            )),
        },
        _ => Err(NetError::InvalidUrl(
            "Unsupported CBOR major type".to_owned(),
        )),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebAuthnAttestation {
    pub credential_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub attestation_object_cbor: Vec<u8>,
}

pub fn synthesize_webauthn_credential(rp_id: &str, user_id: &[u8]) -> WebAuthnAttestation {
    let mut credential_id = b"cred-".to_vec();
    credential_id.extend_from_slice(rp_id.as_bytes());
    credential_id.push(b'-');
    credential_id.extend_from_slice(user_id);

    // 32-byte RP ID hash placeholder + flags (UP|UV|AT = 0x45) + 4-byte signCount (1)
    let mut auth_data = vec![0u8; 32];
    for (i, b) in rp_id.as_bytes().iter().take(32).enumerate() {
        auth_data[i] = *b;
    }
    auth_data.push(0x45);
    auth_data.extend_from_slice(&1u32.to_be_bytes());

    let cbor = encode_cbor(&CborValue::Map(vec![
        (
            CborValue::Text("fmt".to_owned()),
            CborValue::Text("none".to_owned()),
        ),
        (
            CborValue::Text("attStmt".to_owned()),
            CborValue::Map(Vec::new()),
        ),
        (
            CborValue::Text("authData".to_owned()),
            CborValue::Bytes(auth_data.clone()),
        ),
    ]));

    WebAuthnAttestation {
        credential_id,
        authenticator_data: auth_data,
        attestation_object_cbor: cbor,
    }
}

pub fn encode_ctap_hid_packets(cid: u32, cmd: u8, payload: &[u8]) -> Vec<[u8; 64]> {
    let mut packets = Vec::new();
    let total_len = payload.len() as u16;
    let mut init = [0u8; 64];
    init[0..4].copy_from_slice(&cid.to_be_bytes());
    init[4] = cmd | 0x80;
    init[5] = (total_len >> 8) as u8;
    init[6] = (total_len & 0xff) as u8;
    let first_chunk = payload.len().min(57);
    init[7..7 + first_chunk].copy_from_slice(&payload[..first_chunk]);
    packets.push(init);

    let mut offset = first_chunk;
    let mut seq = 0u8;
    while offset < payload.len() {
        let mut cont = [0u8; 64];
        cont[0..4].copy_from_slice(&cid.to_be_bytes());
        cont[4] = seq & 0x7f;
        let chunk = (payload.len() - offset).min(59);
        cont[5..5 + chunk].copy_from_slice(&payload[offset..offset + chunk]);
        packets.push(cont);
        offset += chunk;
        seq = seq.wrapping_add(1);
    }
    packets
}

pub fn decode_ctap_hid_packets(packets: &[[u8; 64]]) -> Result<(u32, u8, Vec<u8>), NetError> {
    let Some(first) = packets.first() else {
        return Err(NetError::InvalidUrl(
            "Empty CTAP HID packet list".to_owned(),
        ));
    };
    let cid = u32::from_be_bytes([first[0], first[1], first[2], first[3]]);
    if (first[4] & 0x80) == 0 {
        return Err(NetError::InvalidUrl("Missing CTAP HID init bit".to_owned()));
    }
    let cmd = first[4] & 0x7f;
    let total_len = u16::from_be_bytes([first[5], first[6]]) as usize;
    let mut payload = Vec::with_capacity(total_len);
    let first_take = total_len.min(57);
    payload.extend_from_slice(&first[7..7 + first_take]);

    for (expected_seq, pkt) in packets.iter().skip(1).enumerate() {
        let pkt_cid = u32::from_be_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]);
        if pkt_cid != cid {
            return Err(NetError::InvalidUrl(
                "CTAP HID channel ID mismatch".to_owned(),
            ));
        }
        if pkt[4] != (expected_seq as u8 & 0x7f) {
            return Err(NetError::InvalidUrl(
                "CTAP HID sequence number mismatch".to_owned(),
            ));
        }
        let rem = total_len.saturating_sub(payload.len());
        let take = rem.min(59);
        payload.extend_from_slice(&pkt[5..5 + take]);
    }
    if payload.len() != total_len {
        return Err(NetError::InvalidUrl(
            "Truncated CTAP HID message".to_owned(),
        ));
    }
    Ok((cid, cmd, payload))
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut o_key_pad = [0x5cu8; 64];
    let mut i_key_pad = [0x36u8; 64];
    for i in 0..64 {
        o_key_pad[i] ^= key_block[i];
        i_key_pad[i] ^= key_block[i];
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    inner.extend_from_slice(&i_key_pad);
    inner.extend_from_slice(message);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&o_key_pad);
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}
