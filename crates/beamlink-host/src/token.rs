//! 기기 토큰(Swift `BeamLinkSecurity/TrustedDeviceStore.swift` 의 `DeviceToken`).
//!
//! 승인하면 32바이트 난수를 base64url(패딩 제거, `+`→`-`, `/`→`_`)로 폰에 한 번
//! 보내고, Mac 은 토큰 UTF-8 바이트의 SHA-256 소문자 hex 만 보관한다.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::{Builder, Uuid};

/// 발급 토큰의 난수 바이트 수.
pub const TOKEN_RANDOM_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("random source failed: {0}")]
pub struct RandomError(pub String);

/// 난수 seam. 실제는 [`SystemRandom`], 테스트는 고정 바이트를 낸다.
pub trait RandomSource: Send {
    fn fill(&mut self, bytes: &mut [u8]) -> Result<(), RandomError>;
}

/// OS 난수(`getrandom`). Swift 는 `SecRandomCopyBytes` 였다.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRandom;

impl RandomSource for SystemRandom {
    fn fill(&mut self, bytes: &mut [u8]) -> Result<(), RandomError> {
        getrandom::fill(bytes).map_err(|error| RandomError(error.to_string()))
    }
}

/// 발급한 토큰과 Mac 이 보관할 해시.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedToken {
    pub token: String,
    pub hash: String,
}

pub struct DeviceToken;

impl DeviceToken {
    /// 새 토큰. 난수 실패는 오류로 돌려준다 — Swift 는 SecRandom 실패 시
    /// `SystemRandomNumberGenerator` 로 대체했다. 여기서는 [`SystemRandom`] 이
    /// 이미 OS 난수원이라 두 번째 경로를 두지 않고 발급을 포기한다.
    pub fn issue(random: &mut dyn RandomSource) -> Result<IssuedToken, RandomError> {
        let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
        random.fill(&mut bytes)?;
        Ok(Self::from_random_bytes(&bytes))
    }

    /// 정해진 난수 바이트로 만든 토큰(골든·테스트용).
    pub fn from_random_bytes(bytes: &[u8; TOKEN_RANDOM_BYTES]) -> IssuedToken {
        let token = URL_SAFE_NO_PAD.encode(bytes);
        let hash = Self::hash(&token);
        IssuedToken { token, hash }
    }

    /// 토큰 UTF-8 바이트의 SHA-256, 소문자 hex 64자.
    pub fn hash(token: &str) -> String {
        let digest = Sha256::digest(token.as_bytes());
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        out
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// 길이가 같을 때만 비교하고, 첫 차이에서 멈추지 않는다(Swift
/// `device(presenting:)` 의 OR-누적 비교).
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// 무작위 v4 UUID(Swift `UUID()`). 난수가 실패하면 표준 라이브러리 해시 키로
/// 만든 값으로 대신한다 — 요청·세션 식별자라 비밀값이 아니다.
pub fn random_uuid(random: &mut dyn RandomSource) -> Uuid {
    let mut bytes = [0u8; 16];
    if random.fill(&mut bytes).is_err() {
        bytes = fallback_bytes();
    }
    Builder::from_random_bytes(bytes).into_uuid()
}

/// Swift `UUID.uuidString`: 하이픈 36자, 대문자.
pub(crate) fn uuid_string(uuid: Uuid) -> String {
    uuid.hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_string()
}

fn fallback_bytes() -> [u8; 16] {
    use std::hash::{BuildHasher, Hasher};
    let state = std::collections::hash_map::RandomState::new();
    let mut out = [0u8; 16];
    for (index, chunk) in out.chunks_mut(8).enumerate() {
        let mut hasher = state.build_hasher();
        hasher.write_usize(index);
        chunk.copy_from_slice(&hasher.finish().to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing;
    impl RandomSource for Failing {
        fn fill(&mut self, _bytes: &mut [u8]) -> Result<(), RandomError> {
            Err(RandomError("no entropy".into()))
        }
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        // FIPS 180-2 부록의 "abc" 와 빈 문자열.
        assert_eq!(
            DeviceToken::hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            DeviceToken::hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn token_is_base64url_without_padding() {
        let issued = DeviceToken::from_random_bytes(&[0xFB; 32]);
        assert_eq!(issued.token.len(), 43);
        assert!(!issued.token.contains(['=', '+', '/']));
        assert!(issued.token.starts_with("-_v7"));
        assert_eq!(issued.hash, DeviceToken::hash(&issued.token));
    }

    #[test]
    fn system_random_issues_distinct_tokens() {
        let first = DeviceToken::issue(&mut SystemRandom).unwrap();
        let second = DeviceToken::issue(&mut SystemRandom).unwrap();
        assert_ne!(first.token, second.token);
    }

    #[test]
    fn failing_random_refuses_to_issue_but_uuid_falls_back() {
        assert!(DeviceToken::issue(&mut Failing).is_err());
        let uuid = random_uuid(&mut Failing);
        assert_eq!(uuid.get_version_num(), 4);
    }

    #[test]
    fn constant_time_eq_requires_equal_length() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }
}
