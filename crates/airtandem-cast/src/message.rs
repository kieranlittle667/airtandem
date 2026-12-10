//! The one protobuf message Cast uses, `CastMessage`, encoded by hand. Only string payloads are
//! used, so the binary fields are skipped when reading.

/// A message with a JSON payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub source: String,
    pub destination: String,
    pub namespace: String,
    pub payload: String,
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_string(out: &mut Vec<u8>, field: u8, text: &str) {
    out.push((field << 3) | 2);
    put_varint(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

fn get_varint(data: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *data.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

impl Message {
    /// The message with its four-byte big-endian length in front, ready to send.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(64 + self.payload.len());
        // protocol_version: CASTV2_1_0.
        body.extend_from_slice(&[0x08, 0x00]);
        put_string(&mut body, 2, &self.source);
        put_string(&mut body, 3, &self.destination);
        put_string(&mut body, 4, &self.namespace);
        // payload_type: STRING.
        body.extend_from_slice(&[0x28, 0x00]);
        put_string(&mut body, 6, &self.payload);
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend(body);
        frame
    }

    /// Reads a message body, without its length.
    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut message = Self {
            source: String::new(),
            destination: String::new(),
            namespace: String::new(),
            payload: String::new(),
        };
        let mut at = 0;
        while at < data.len() {
            let key = get_varint(data, &mut at)?;
            let (field, kind) = (key >> 3, key & 7);
            match kind {
                0 => {
                    get_varint(data, &mut at)?;
                }
                2 => {
                    let length = usize::try_from(get_varint(data, &mut at)?).ok()?;
                    let bytes = data.get(at..at.checked_add(length)?)?;
                    at += length;
                    let text = || String::from_utf8_lossy(bytes).into_owned();
                    match field {
                        2 => message.source = text(),
                        3 => message.destination = text(),
                        4 => message.namespace = text(),
                        6 => message.payload = text(),
                        _ => {}
                    }
                }
                _ => return None,
            }
        }
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_survives_encoding() {
        let message = Message {
            source: "sender-0".into(),
            destination: "receiver-0".into(),
            namespace: "urn:x-cast:com.google.cast.tp.heartbeat".into(),
            payload: format!("{{\"type\":\"PING\",\"pad\":\"{}\"}}", "x".repeat(300)),
        };
        let frame = message.encode();
        let length = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(length, frame.len() - 4);
        assert_eq!(Message::decode(&frame[4..]), Some(message));
    }

    #[test]
    fn the_layout_matches_the_protobuf_definition() {
        let frame = Message { source: "a".into(), destination: "b".into(), namespace: "c".into(), payload: "d".into() }
            .encode();
        assert_eq!(&frame[4..], &[0x08, 0, 0x12, 1, b'a', 0x1a, 1, b'b', 0x22, 1, b'c', 0x28, 0, 0x32, 1, b'd']);
    }

    #[test]
    fn rubbish_is_refused() {
        assert_eq!(Message::decode(&[0x12, 0x20, b'a']), None);
        assert_eq!(Message::decode(&[0x0f]), None);
    }
}
