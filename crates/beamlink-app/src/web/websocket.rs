//! RFC 6455 서버 쪽(Swift `WebSocket.swift`): 핸드셰이크 키, 마스크 없는 송신
//! 프레임, 마스크 필수 수신 프레임(단편 재조합·사이에 끼는 제어 프레임).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

pub const NORMAL_CLOSURE: u16 = 1000;
pub const GOING_AWAY: u16 = 1001;
pub const POLICY_VIOLATION: u16 = 1008;
pub const TOO_BIG: u16 = 1009;
/// Mac 에서 브라우저 접근을 지웠다(다시 승인해야 한다). 페이지가 아는 계약.
pub const ACCESS_REVOKED: u16 = 4001;
/// 제때 유효한 토큰이 없었다.
pub const UNAUTHORIZED: u16 = 4003;

pub const MAX_MESSAGE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl Opcode {
    fn from_bits(bits: u8) -> Option<Self> {
        Some(match bits {
            0x0 => Self::Continuation,
            0x1 => Self::Text,
            0x2 => Self::Binary,
            0x8 => Self::Close,
            0x9 => Self::Ping,
            0xA => Self::Pong,
            _ => return None,
        })
    }

    fn is_control(self) -> bool {
        self as u8 & 0x8 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unmasked,
    ReservedBits,
    BadOpcode,
    BadControlFrame,
    TooLarge,
    BadContinuation,
    InvalidText,
}

impl Error {
    /// 오류로 닫을 때 코드: 너무 큼 1009, 그 밖 1008.
    pub fn close_code(self) -> u16 {
        if self == Self::TooLarge {
            TOO_BIG
        } else {
            POLICY_VIOLATION
        }
    }
}

/// `Sec-WebSocket-Accept` = base64(SHA-1(key + 매직 GUID)).
pub fn accept_value(key: &str) -> String {
    let magic = format!(
        "{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11",
        key.trim_matches([' ', '\t'])
    );
    STANDARD.encode(sha1(magic.as_bytes()))
}

/// 서버 프레임(마스크 없음, FIN).
pub fn frame(opcode: Opcode, payload: &[u8]) -> Vec<u8> {
    let mut data = vec![0x80 | opcode as u8];
    let count = payload.len();
    if count < 126 {
        data.push(count as u8);
    } else if count <= 0xFFFF {
        data.push(126);
        data.extend_from_slice(&(count as u16).to_be_bytes());
    } else {
        data.push(127);
        data.extend_from_slice(&(count as u64).to_be_bytes());
    }
    data.extend_from_slice(payload);
    data
}

pub fn close_frame(code: u16) -> Vec<u8> {
    frame(Opcode::Close, &code.to_be_bytes())
}

/// 클라이언트 프레임 → 완성된 메시지.
#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
    fragments: Vec<u8>,
    fragment_opcode: Option<Opcode>,
}

impl Decoder {
    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<Message>, Error> {
        self.buffer.extend_from_slice(data);
        let mut messages = Vec::new();
        while let Some(message) = self.next_frame()? {
            if let Some(message) = message {
                messages.push(message);
            }
        }
        Ok(messages)
    }

    /// None: 바이트가 더 필요. Some(None): 단편 하나를 먹었고 메시지는 아직.
    fn next_frame(&mut self) -> Result<Option<Option<Message>>, Error> {
        let bytes = &self.buffer[..self.buffer.len().min(14)];
        if bytes.len() < 2 {
            return Ok(None);
        }
        let fin = bytes[0] & 0x80 != 0;
        if bytes[0] & 0x70 != 0 {
            return Err(Error::ReservedBits);
        }
        let opcode = Opcode::from_bits(bytes[0] & 0x0F).ok_or(Error::BadOpcode)?;
        if bytes[1] & 0x80 == 0 {
            return Err(Error::Unmasked);
        }
        let mut length = usize::from(bytes[1] & 0x7F);
        let mut offset = 2;
        if length == 126 {
            if bytes.len() < 4 {
                return Ok(None);
            }
            length = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
            offset = 4;
        } else if length == 127 {
            if bytes.len() < 10 {
                return Ok(None);
            }
            let value = u64::from_be_bytes(bytes[2..10].try_into().unwrap_or([0xFF; 8]));
            if value > MAX_MESSAGE_BYTES as u64 {
                return Err(Error::TooLarge);
            }
            length = value as usize;
            offset = 10;
        }
        if opcode.is_control() && (!fin || length > 125) {
            return Err(Error::BadControlFrame);
        }
        if length > MAX_MESSAGE_BYTES {
            return Err(Error::TooLarge);
        }
        if bytes.len() < offset + 4 {
            return Ok(None);
        }
        let mask = [
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ];
        let start = offset + 4;
        if self.buffer.len() < start + length {
            return Ok(None);
        }
        let payload: Vec<u8> = self.buffer[start..start + length]
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i & 3])
            .collect();
        self.buffer.drain(..start + length);

        Ok(Some(match opcode {
            Opcode::Ping => Some(Message::Ping(payload)),
            Opcode::Pong => Some(Message::Pong(payload)),
            Opcode::Close => Some(Message::Close(
                (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]])),
            )),
            Opcode::Text | Opcode::Binary => {
                if self.fragment_opcode.is_some() {
                    return Err(Error::BadContinuation);
                }
                if fin {
                    Some(message(opcode, payload)?)
                } else {
                    self.fragment_opcode = Some(opcode);
                    self.fragments = payload;
                    None
                }
            }
            Opcode::Continuation => {
                let first = self.fragment_opcode.ok_or(Error::BadContinuation)?;
                if self.fragments.len() + payload.len() > MAX_MESSAGE_BYTES {
                    return Err(Error::TooLarge);
                }
                self.fragments.extend_from_slice(&payload);
                if !fin {
                    None
                } else {
                    self.fragment_opcode = None;
                    Some(message(first, std::mem::take(&mut self.fragments))?)
                }
            }
        }))
    }
}

fn message(opcode: Opcode, data: Vec<u8>) -> Result<Message, Error> {
    if opcode == Opcode::Binary {
        return Ok(Message::Binary(data));
    }
    String::from_utf8(data)
        .map(Message::Text)
        .map_err(|_| Error::InvalidText)
}

/// SHA-1(RFC 3174) — 핸드셰이크 수락 값에만 쓴다. 워크스페이스에 직접 의존할 SHA-1 crate 가 없다.
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(first: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1, 2, 3, 4];
        let mut out = vec![first];
        if payload.len() < 126 {
            out.push(0x80 | payload.len() as u8);
        } else {
            out.push(0x80 | 126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
        out
    }

    #[test]
    fn sha1_and_accept_match_rfc_vectors() {
        let hex: String = sha1(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        // RFC 6455 §1.3 예.
        assert_eq!(
            accept_value("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn server_frames_are_unmasked_with_extended_lengths() {
        assert_eq!(frame(Opcode::Text, b"hi"), [0x81, 2, b'h', b'i']);
        let mid = frame(Opcode::Binary, &[0; 300]);
        assert_eq!(&mid[..4], &[0x82, 126, 1, 44]);
        let big = frame(Opcode::Binary, &vec![0; 70_000]);
        assert_eq!(&big[..10], &[0x82, 127, 0, 0, 0, 0, 0, 1, 0x11, 0x70]);
        assert_eq!(close_frame(ACCESS_REVOKED), [0x88, 2, 0x0F, 0xA1]);
    }

    #[test]
    fn decodes_fragments_with_interleaved_ping() {
        let mut d = Decoder::default();
        let mut bytes = masked(0x01, b"he");
        bytes.extend(masked(0x89, b"p"));
        bytes.extend(masked(0x80, b"llo"));
        let split = 3;
        assert!(d.feed(&bytes[..split]).unwrap().is_empty());
        assert_eq!(
            d.feed(&bytes[split..]).unwrap(),
            vec![Message::Ping(b"p".to_vec()), Message::Text("hello".into())]
        );
        assert_eq!(
            d.feed(&masked(0x88, &[0x03, 0xE8])).unwrap(),
            vec![Message::Close(Some(1000))]
        );
    }

    #[test]
    fn protocol_errors() {
        assert_eq!(Decoder::default().feed(&[0x81, 0x00]), Err(Error::Unmasked));
        assert_eq!(
            Decoder::default().feed(&masked(0xC1, b"")),
            Err(Error::ReservedBits)
        );
        assert_eq!(
            Decoder::default().feed(&masked(0x83, b"")),
            Err(Error::BadOpcode)
        );
        assert_eq!(
            Decoder::default().feed(&masked(0x09, b"")),
            Err(Error::BadControlFrame)
        );
        assert_eq!(
            Decoder::default().feed(&masked(0x80, b"x")),
            Err(Error::BadContinuation)
        );
        assert_eq!(
            Decoder::default().feed(&masked(0x81, &[0xFF])),
            Err(Error::InvalidText)
        );
        let mut huge = vec![0x82, 0xFF];
        huge.extend_from_slice(&((MAX_MESSAGE_BYTES as u64) + 1).to_be_bytes());
        assert_eq!(Decoder::default().feed(&huge), Err(Error::TooLarge));
        assert_eq!(Error::TooLarge.close_code(), 1009);
        assert_eq!(Error::Unmasked.close_code(), 1008);
    }
}
