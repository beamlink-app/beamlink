//! Host 인증서 만들기·보관 — Swift `Sources/BeamLinkSecurity/CertificateManager.swift` 의
//! `FileCertificateStore`·`CertificateManager`·`SelfSignedCertificateGenerator`·
//! `CertificateASN1` 을 옮겼다.
//!
//! - 키: EC P-256, 메모리 키(키체인에 넣지 않음). 개인키는 `SecKeyCopyExternalRepresentation`
//!   그대로(97B `04‖X‖Y‖d`) — msquic credential 변환(`beamlink_quic::credential`)이 받는 형식.
//! - 인증서: X.509 v3 자체 서명, subject = issuer = `CN=<이름>`(UTF8String), 일련번호는
//!   1..=u64::MAX 난수, 유효기간은 지금부터 gregorian 달력으로 `validity_days` 일(기본
//!   3650), 시각은 UTCTime `yyMMddHHmmssZ`(초 미만 버림), 서명 `ecdsa-with-SHA256`. 확장
//!   필드는 없다.
//! - 파일: 폴더의 `host_cert.der`(DER)·`host_key.bin`(개인키 표현). 폴더는 중간 폴더까지
//!   만들고, 각 파일은 원자적으로 쓴다(권한은 umask 기본값 — 원본도 따로 정하지 않는다).
//!   인증서 파일이 있으면 그대로 쓰고(키 파일이 없으면 키 없이), 없으면 새로 만든다.
//! - 실패는 Swift `String(describing: BeamLinkSecurityError)` 모양의 문구
//!   (`certificateGenerationFailed("…")`·`certificateStorageFailed("…")`)로 낸다 — Host
//!   CLI 는 이것을 `beamlink_host_error` 에 넣고 종료 코드 2 로 끝낸다.
//!
//! 시각은 Swift `Date` 처럼 reference date(2001-01-01 UTC) 기준 초(`f64`)로 다룬다.

use std::fmt;
use std::path::Path;

use beamlink_quic::HostCertificate;

use crate::macos::foundation;
use crate::macos::security::{EcSigningKey, absolute_time_now, gregorian_add_days};
use crate::token::RandomSource;

/// 인증서 파일 이름(Swift `FileCertificateStore`).
pub const CERTIFICATE_FILE: &str = "host_cert.der";
pub const PRIVATE_KEY_FILE: &str = "host_key.bin";
/// Swift `CertificateManager` 기본값.
pub const DEFAULT_COMMON_NAME: &str = "BeamLink Host";
pub const DEFAULT_VALIDITY_DAYS: i32 = 3650;
/// reference date(2001-01-01T00:00:00Z)의 Unix 초.
pub const REFERENCE_DATE_UNIX_SECONDS: i64 = 978_307_200;

/// Swift `BeamLinkSecurityError` 중 인증서 갈래.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateError {
    GenerationFailed(String),
    StorageFailed(String),
}

impl CertificateError {
    /// Swift `BeamLinkSecurityError.code`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::GenerationFailed(_) => "CERTIFICATE_GENERATION_FAILED",
            Self::StorageFailed(_) => "CERTIFICATE_STORAGE_FAILED",
        }
    }
}

/// Swift 문자열 리터럴 이스케이프(`String(describing:)` 이 연관값을 debug 형식으로 쓸 때).
fn swift_debug_string(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 2);
    escaped.push('"');
    for character in text.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\0' => escaped.push_str("\\0"),
            other if other.is_control() => {
                escaped.push_str(&format!("\\u{{{:x}}}", u32::from(other)));
            }
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

impl fmt::Display for CertificateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (case, message) = match self {
            Self::GenerationFailed(message) => ("certificateGenerationFailed", message),
            Self::StorageFailed(message) => ("certificateStorageFailed", message),
        };
        write!(formatter, "{case}({})", swift_debug_string(message))
    }
}

impl std::error::Error for CertificateError {}

/// DER 조립(Swift `CertificateASN1`). 바이트는 Swift 골든과 같다.
pub mod asn1 {
    use super::REFERENCE_DATE_UNIX_SECONDS;

    fn unsigned_bytes(value: u64) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let first = bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(bytes.len() - 1);
        bytes[first..].to_vec()
    }

    fn length(count: usize) -> Vec<u8> {
        if count < 128 {
            return vec![count as u8];
        }
        let bytes = unsigned_bytes(count as u64);
        let mut encoded = vec![0x80 | bytes.len() as u8];
        encoded.extend(bytes);
        encoded
    }

    fn tagged(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut encoded = vec![tag];
        encoded.extend(length(value.len()));
        encoded.extend_from_slice(value);
        encoded
    }

    pub fn sequence(value: &[u8]) -> Vec<u8> {
        tagged(0x30, value)
    }

    fn set(value: &[u8]) -> Vec<u8> {
        tagged(0x31, value)
    }

    fn utf8_string(value: &str) -> Vec<u8> {
        tagged(0x0c, value.as_bytes())
    }

    /// DER INTEGER: 앞의 불필요한 0 을 떼고, 최상위 비트가 서 있으면 0 을 붙인다.
    fn integer(value: &[u8]) -> Vec<u8> {
        let mut bytes = if value.is_empty() {
            vec![0]
        } else {
            value.to_vec()
        };
        while bytes.len() > 1 && bytes[0] == 0 && bytes[1] < 0x80 {
            bytes.remove(0);
        }
        if bytes[0] >= 0x80 {
            bytes.insert(0, 0);
        }
        tagged(0x02, &bytes)
    }

    pub fn bit_string(value: &[u8]) -> Vec<u8> {
        let mut content = vec![0x00];
        content.extend_from_slice(value);
        tagged(0x03, &content)
    }

    fn base128(value: u64) -> Vec<u8> {
        let mut stack = vec![(value & 0x7f) as u8];
        let mut remaining = value >> 7;
        while remaining > 0 {
            stack.insert(0, (remaining & 0x7f) as u8 | 0x80);
            remaining >>= 7;
        }
        stack
    }

    fn object_identifier(parts: &[u64]) -> Vec<u8> {
        let mut bytes = vec![(parts[0] * 40 + parts[1]) as u8];
        for value in &parts[2..] {
            bytes.extend(base128(*value));
        }
        tagged(0x06, &bytes)
    }

    fn explicit(tag: u8, value: &[u8]) -> Vec<u8> {
        tagged(0xa0 + tag, value)
    }

    /// `SEQUENCE { OID 1.2.840.10045.4.3.2 }`(ecdsa-with-SHA256).
    pub fn ecdsa_with_sha256_algorithm_identifier() -> Vec<u8> {
        sequence(&object_identifier(&[1, 2, 840, 10045, 4, 3, 2]))
    }

    fn subject_public_key_info(public_key: &[u8]) -> Vec<u8> {
        let mut algorithm = object_identifier(&[1, 2, 840, 10045, 2, 1]);
        algorithm.extend(object_identifier(&[1, 2, 840, 10045, 3, 1, 7]));
        let mut info = sequence(&algorithm);
        info.extend(bit_string(public_key));
        sequence(&info)
    }

    fn name(common_name: &str) -> Vec<u8> {
        let mut attribute = object_identifier(&[2, 5, 4, 3]);
        attribute.extend(utf8_string(common_name));
        sequence(&set(&sequence(&attribute)))
    }

    /// 그레고리력 일 수 → (연, 월, 일). 1970-01-01 이 0.
    fn civil_from_days(days: i64) -> (i64, i64, i64) {
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        (year, month, day)
    }

    /// Swift `DateFormatter`(`en_US_POSIX`, UTC, `yyMMddHHmmss'Z'`) 문자열. 초 미만은 버린다.
    pub fn utc_time_text(reference_seconds: f64) -> String {
        let unix = reference_seconds.floor() as i64 + REFERENCE_DATE_UNIX_SECONDS;
        let days = unix.div_euclid(86_400);
        let seconds = unix.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            year.rem_euclid(100),
            month,
            day,
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }

    fn utc_time(reference_seconds: f64) -> Vec<u8> {
        tagged(0x17, utc_time_text(reference_seconds).as_bytes())
    }

    /// Swift `CertificateASN1.tbsCertificate`.
    pub fn tbs_certificate(
        common_name: &str,
        serial_number: u64,
        not_before: f64,
        not_after: f64,
        public_key: &[u8],
    ) -> Vec<u8> {
        let mut body = explicit(0, &integer(&[0x02]));
        body.extend(integer(&unsigned_bytes(serial_number)));
        body.extend(ecdsa_with_sha256_algorithm_identifier());
        body.extend(name(common_name));
        let mut validity = utc_time(not_before);
        validity.extend(utc_time(not_after));
        body.extend(sequence(&validity));
        body.extend(name(common_name));
        body.extend(subject_public_key_info(public_key));
        sequence(&body)
    }

    /// 서명까지 붙인 인증서(`SEQUENCE { tbs, algorithm, BIT STRING signature }`).
    pub fn certificate(tbs: &[u8], signature: &[u8]) -> Vec<u8> {
        let mut body = tbs.to_vec();
        body.extend(ecdsa_with_sha256_algorithm_identifier());
        body.extend(bit_string(signature));
        sequence(&body)
    }
}

/// 유효기간 끝(Swift: 달력 계산이 실패하면 `days × 86400` 초).
pub fn not_after(now: f64, validity_days: i32) -> f64 {
    gregorian_add_days(now, validity_days, None)
        .unwrap_or(now + f64::from(validity_days) * 86_400.0)
}

/// Swift `UInt64.random(in: 1...UInt64.max)`.
fn random_serial(random: &mut dyn RandomSource) -> Result<u64, CertificateError> {
    loop {
        let mut bytes = [0u8; 8];
        random
            .fill(&mut bytes)
            .map_err(|error| CertificateError::GenerationFailed(error.0))?;
        let serial = u64::from_be_bytes(bytes);
        if serial != 0 {
            return Ok(serial);
        }
    }
}

/// Swift `SelfSignedCertificateGenerator.generate(commonName:validityDays:)`.
pub fn generate(
    common_name: &str,
    validity_days: i32,
    random: &mut dyn RandomSource,
) -> Result<HostCertificate, CertificateError> {
    let key = EcSigningKey::generate().map_err(CertificateError::GenerationFailed)?;
    let now = absolute_time_now();
    let tbs = asn1::tbs_certificate(
        common_name,
        random_serial(random)?,
        now,
        not_after(now, validity_days),
        &key.public_key,
    );
    let signature = key.sign(&tbs).map_err(CertificateError::GenerationFailed)?;
    Ok(HostCertificate::new(
        asn1::certificate(&tbs, &signature),
        Some(key.private_key.clone()),
    ))
}

/// Swift `FileCertificateStore.loadCertificate` — 인증서가 없으면 `None`.
pub fn load(dir: &Path) -> Result<Option<HostCertificate>, String> {
    let certificate_path = dir.join(CERTIFICATE_FILE);
    if !certificate_path.exists() {
        return Ok(None);
    }
    let der = std::fs::read(&certificate_path).map_err(|error| error.to_string())?;
    let key_path = dir.join(PRIVATE_KEY_FILE);
    let key = if key_path.exists() {
        Some(std::fs::read(&key_path).map_err(|error| error.to_string())?)
    } else {
        None
    };
    Ok(Some(HostCertificate::new(der, key)))
}

/// Swift `FileCertificateStore.saveCertificate`: 폴더(중간 폴더 포함) → 인증서 → 키 순서로
/// 원자적으로 쓴다. 실패 문구는 Foundation 의 `localizedDescription` 그대로.
pub fn save(dir: &Path, certificate: &HostCertificate) -> Result<(), CertificateError> {
    let storage = CertificateError::StorageFailed;
    let dir_text = dir.to_string_lossy();
    foundation::create_directory_with_intermediates(&dir_text).map_err(storage)?;
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    foundation::write_atomically(&path(CERTIFICATE_FILE), &certificate.certificate_der)
        .map_err(storage)?;
    if let Some(key) = &certificate.private_key_representation {
        foundation::write_atomically(&path(PRIVATE_KEY_FILE), key).map_err(storage)?;
    }
    Ok(())
}

/// Swift `CertificateManager.currentOrCreate`: 있으면 읽고, 없으면 만들어 저장한다.
pub fn current_or_create(
    dir: &Path,
    common_name: &str,
    validity_days: i32,
    random: &mut dyn RandomSource,
) -> Result<HostCertificate, String> {
    if let Some(certificate) = load(dir)? {
        return Ok(certificate);
    }
    let certificate =
        generate(common_name, validity_days, random).map_err(|error| error.to_string())?;
    save(dir, &certificate).map_err(|error| error.to_string())?;
    Ok(certificate)
}

/// Swift `CertificateManager.rotate`: 늘 새로 만들어 덮어쓴다.
pub fn rotate(
    dir: &Path,
    common_name: &str,
    validity_days: i32,
    random: &mut dyn RandomSource,
) -> Result<HostCertificate, CertificateError> {
    let certificate = generate(common_name, validity_days, random)?;
    save(dir, &certificate)?;
    Ok(certificate)
}
