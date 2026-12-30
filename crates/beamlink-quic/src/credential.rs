//! 호스트 TLS credential (Swift `MsQuicCredentialFiles`).
//!
//! msquic(quictls)은 credential type 4(file)로 PEM 파일 경로를 받는다. 그래서
//! 인증서 DER 과 개인키를 임시 디렉토리 `beamlink-msquic-<UUID>` 에
//! `host_cert.pem`·`host_key.pem` 으로 쓰고, 서버를 닫을 때 지운다.
//!
//! 개인키는 호스트 신원 파일 `host_key.bin` 의 표현 3종을 받는다:
//! - 이미 DER(첫 바이트 0x30) → 그대로
//! - 97B x963(0x04 + X + Y + 스칼라 d) → 공개키 포함 SEC1
//! - 32B 스칼라 → 공개키 없는 SEC1
//!
//! 변환 바이트는 Swift 원본과 골든(`tests/golden/credential_v1.txt`)으로 비교한다.

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use beamlink_protocol::Uuid;

use crate::TransportError;
use crate::error::unavailable;
use crate::ffi::{
    QUIC_CREDENTIAL_FLAG_NONE, QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE, QuicCertificateFile,
    QuicCredentialConfig,
};

/// P-256 (prime256v1) OID 1.2.840.10045.3.1.7.
const P256_OID: [u64; 7] = [1, 2, 840, 10045, 3, 1, 7];

/// Swift `HostCertificate`: 인증서 DER 과 개인키 표현(`host_key.bin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCertificate {
    pub certificate_der: Vec<u8>,
    pub private_key_representation: Option<Vec<u8>>,
}

impl HostCertificate {
    pub fn new(certificate_der: Vec<u8>, private_key_representation: Option<Vec<u8>>) -> Self {
        Self {
            certificate_der,
            private_key_representation,
        }
    }
}

/// Swift `pemBlock`: base64 64자 줄바꿈(LF), 끝에 LF.
pub fn pem_block(name: &str, der: &[u8]) -> Vec<u8> {
    let encoded = base64(der);
    let mut lines = String::with_capacity(encoded.len() + encoded.len() / 64 + 1);
    for (index, chunk) in encoded.as_bytes().chunks(64).enumerate() {
        if index > 0 {
            lines.push('\n');
        }
        lines.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
    }
    format!("-----BEGIN {name}-----\n{lines}\n-----END {name}-----\n").into_bytes()
}

/// Swift `ecPrivateKeyDER(from:)`: 키 표현을 SEC1 `EC PRIVATE KEY` DER 로.
pub fn ec_private_key_der(representation: &[u8]) -> Result<Vec<u8>, TransportError> {
    if representation.first() == Some(&0x30) {
        return Ok(representation.to_vec());
    }
    let (scalar, public_key) = match representation {
        [0x04, ..] if representation.len() == 97 => {
            (&representation[65..], Some(&representation[..65]))
        }
        _ if representation.len() == 32 => (representation, None),
        _ => {
            return Err(unavailable(format!(
                "unsupported P-256 private key representation length {}; regenerate the host \
                 certificate",
                representation.len()
            )));
        }
    };

    let mut body = der_tagged(0x02, &[1]);
    body.extend(der_tagged(0x04, scalar));
    body.extend(der_tagged(0xa0, &der_object_identifier(&P256_OID)));
    if let Some(public_key) = public_key {
        let mut bit_string = vec![0x00];
        bit_string.extend_from_slice(public_key);
        body.extend(der_tagged(0xa1, &der_tagged(0x03, &bit_string)));
    }
    Ok(der_tagged(0x30, &body))
}

fn der_object_identifier(arcs: &[u64]) -> Vec<u8> {
    let mut bytes = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        bytes.extend(der_base128(arc));
    }
    der_tagged(0x06, &bytes)
}

fn der_base128(value: u64) -> Vec<u8> {
    let mut stack = vec![(value & 0x7f) as u8];
    let mut remaining = value >> 7;
    while remaining > 0 {
        stack.insert(0, (remaining & 0x7f) as u8 | 0x80);
        remaining >>= 7;
    }
    stack
}

fn der_tagged(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(der_length(value.len()));
    out.extend_from_slice(value);
    out
}

fn der_length(count: usize) -> Vec<u8> {
    if count < 128 {
        return vec![count as u8];
    }
    let mut bytes = Vec::new();
    let mut remaining = count;
    while remaining > 0 {
        bytes.insert(0, (remaining & 0xff) as u8);
        remaining >>= 8;
    }
    let mut out = vec![0x80 | bytes.len() as u8];
    out.extend(bytes);
    out
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 0x3f] as char);
        out.push(TABLE[(triple >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// 임시 PEM 파일 쌍. [`CredentialFiles::remove`] 로 디렉토리째 지운다.
pub(crate) struct CredentialFiles {
    directory: PathBuf,
    certificate_path: CString,
    private_key_path: CString,
}

impl CredentialFiles {
    pub(crate) fn create(certificate: &HostCertificate) -> Result<Self, TransportError> {
        Self::create_in(&std::env::temp_dir(), certificate)
    }

    pub(crate) fn create_in(
        root: &Path,
        certificate: &HostCertificate,
    ) -> Result<Self, TransportError> {
        let private_key = certificate
            .private_key_representation
            .as_deref()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| {
                unavailable(
                    "host certificate private key is unavailable; regenerate it with \
                     CertificateManager.currentOrCreate()",
                )
            })?;
        let key_der = ec_private_key_der(private_key)?;

        let directory = root.join(format!("beamlink-msquic-{}", unique_uuid()));
        let io_error = |what: &str, error: std::io::Error| unavailable(format!("{what}: {error}"));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .map_err(|error| io_error("create credential directory", error))?;

        let files = (|| {
            let certificate_path = directory.join("host_cert.pem");
            let private_key_path = directory.join("host_key.pem");
            write_private(
                &certificate_path,
                &pem_block("CERTIFICATE", &certificate.certificate_der),
            )
            .map_err(|error| io_error("write host_cert.pem", error))?;
            write_private(&private_key_path, &pem_block("EC PRIVATE KEY", &key_der))
                .map_err(|error| io_error("write host_key.pem", error))?;
            Ok(Self {
                directory: directory.clone(),
                certificate_path: path_cstring(&certificate_path)?,
                private_key_path: path_cstring(&private_key_path)?,
            })
        })();
        if files.is_err() {
            let _ = fs::remove_dir_all(&directory);
        }
        files
    }

    #[cfg(test)]
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// type 4(file), flags 0 credential 로 `body` 를 부른다. 포인터들은 `body`
    /// 동안만 유효하다(LoadCredential 은 동기 — async 플래그 없음).
    pub(crate) fn with_credential_config<T>(
        &self,
        body: impl FnOnce(&QuicCredentialConfig) -> T,
    ) -> T {
        let mut certificate_file = QuicCertificateFile {
            private_key_file: self.private_key_path.as_ptr(),
            certificate_file: self.certificate_path.as_ptr(),
        };
        let credential = QuicCredentialConfig {
            credential_type: QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE,
            flags: QUIC_CREDENTIAL_FLAG_NONE,
            certificate: (&mut certificate_file as *mut QuicCertificateFile).cast(),
            principal: std::ptr::null(),
            reserved: std::ptr::null_mut(),
            async_handler: std::ptr::null(),
            allowed_cipher_suites: 0,
            ca_certificate_file: std::ptr::null(),
        };
        body(&credential)
    }

    pub(crate) fn remove(&self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// 0600 으로 임시 이름에 쓴 뒤 rename(Swift `.atomic` 쓰기).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

fn path_cstring(path: &Path) -> Result<CString, TransportError> {
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| unavailable(format!("credential path contains NUL: {}", path.display())))
}

/// Swift `UUID().uuidString`(대문자 36자) 모양의 고유 이름. 이름일 뿐이라
/// 난수원 없이 시각·pid·순번을 섞는다.
fn unique_uuid() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let sequence = u128::from(COUNTER.fetch_add(1, Ordering::Relaxed));
    let pid = u128::from(std::process::id());
    let mixed =
        nanos ^ (pid << 96) ^ (sequence << 64) ^ (sequence.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    Uuid::from_u128(mixed)
        .hyphenated()
        .to_string()
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn pem_wraps_at_64_characters() {
        let pem = String::from_utf8(pem_block("CERTIFICATE", &[0u8; 96])).unwrap();
        let lines: Vec<&str> = pem.lines().collect();
        assert_eq!(lines[0], "-----BEGIN CERTIFICATE-----");
        assert_eq!(lines[1].len(), 64);
        assert_eq!(lines[2].len(), 64);
        assert_eq!(lines[3], "-----END CERTIFICATE-----");
        assert!(pem.ends_with("-----\n"));
    }

    #[test]
    fn scalar_only_key_has_no_public_key_field() {
        let der = ec_private_key_der(&[0x11; 32]).unwrap();
        // SEQ{ INT 1, OCTET[32], [0]{OID P-256} }
        assert_eq!(der[0], 0x30);
        assert_eq!(der[1] as usize, der.len() - 2);
        assert_eq!(&der[2..5], [0x02, 0x01, 0x01]);
        assert_eq!(&der[5..7], [0x04, 0x20]);
        assert_eq!(
            &der[39..],
            [
                0xa0, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07
            ]
        );
    }

    #[test]
    fn x963_key_carries_public_key() {
        let mut x963 = vec![0x04];
        x963.extend([0x22; 64]);
        x963.extend([0x33; 32]);
        let der = ec_private_key_der(&x963).unwrap();
        assert_eq!(&der[..2], [0x30, 0x77]);
        assert_eq!(&der[7..39], [0x33; 32]);
        assert_eq!(&der[51..56], [0xa1, 0x44, 0x03, 0x42, 0x00]);
        assert_eq!(&der[56..], &x963[..65]);
    }

    #[test]
    fn rejects_unknown_representation_lengths() {
        for length in [0usize, 1, 31, 33, 96, 98] {
            let input = vec![0x05; length];
            assert!(ec_private_key_der(&input).is_err(), "length {length}");
        }
        assert_eq!(ec_private_key_der(&[0x30, 0x01]).unwrap(), [0x30, 0x01]);
    }

    #[test]
    fn credential_files_are_written_and_removed() {
        let root = std::env::temp_dir().join(format!("beamlink-quic-unit-{}", unique_uuid()));
        let certificate =
            HostCertificate::new(vec![0x30, 0x03, 0x02, 0x01, 0x00], Some(vec![0x44; 32]));
        let files = CredentialFiles::create_in(&root, &certificate).unwrap();
        let directory = files.directory().to_path_buf();
        assert!(
            directory
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("beamlink-msquic-")
        );
        let cert = fs::read(directory.join("host_cert.pem")).unwrap();
        assert_eq!(cert, pem_block("CERTIFICATE", &certificate.certificate_der));
        let key = fs::read(directory.join("host_key.pem")).unwrap();
        assert_eq!(
            key,
            pem_block("EC PRIVATE KEY", &ec_private_key_der(&[0x44; 32]).unwrap())
        );
        files.with_credential_config(|config| {
            assert_eq!(config.credential_type, 4);
            assert_eq!(config.flags, 0);
        });
        files.remove();
        assert!(!directory.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_private_key_is_refused() {
        let certificate = HostCertificate::new(vec![0x30, 0x00], None);
        let Err(TransportError::MsquicUnavailable(message)) =
            CredentialFiles::create_in(&std::env::temp_dir(), &certificate)
        else {
            panic!("expected MsquicUnavailable");
        };
        assert!(message.contains("private key is unavailable"));
    }

    #[test]
    fn unique_names_are_uppercase_uuid_shaped() {
        let first = unique_uuid();
        let second = unique_uuid();
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        assert_eq!(first, first.to_uppercase());
    }
}
