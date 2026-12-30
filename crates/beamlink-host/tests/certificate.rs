//! Host 인증서 생성기(Swift `SelfSignedCertificateGenerator`·`CertificateManager`·
//! `FileCertificateStore`) 시험.
//!
//! - Swift 이관: `BeamLinkSecurityTests` 의 인증서 2건(만들고 다시 쓰기·rotate).
//! - 골든(`tools/parity/host-certificate-golden`, Swift 원본을 `swiftc` 로 컴파일): T(tbs
//!   DER 조립)·C(서명까지 붙인 인증서 DER)·D(gregorian 달력 day 더하기, 서머타임 포함).
//!   키·서명·일련번호는 난수라 입력으로 고정하고 그 위의 바이트만 비교한다.
//! - 구조: 실제로 만든 인증서의 필드(버전·일련번호·알고리즘·이름·유효기간·공개키)와
//!   Security 가 그 DER 을 받아들이는지, msquic 서버가 그 인증서로 127.0.0.1:0 에서 열리는지.
//! - 파일: 이름·내용·기존 파일이 있을 때(키 없음 포함)·폴더 생성·저장 실패 문구.
//!
//! 키는 메모리 키(`kSecAttrIsPermanent = false`)라 키체인에 남지 않는다. 파일은 임시 폴더만.

mod common;

use beamlink_host::certificate::{
    CERTIFICATE_FILE, CertificateError, DEFAULT_COMMON_NAME, DEFAULT_VALIDITY_DAYS,
    PRIVATE_KEY_FILE, asn1, current_or_create, generate, load, rotate, save,
};
use beamlink_host::cli::{format_fingerprint, sha256_fingerprint};
use beamlink_host::macos::{certificate_is_parseable, gregorian_add_days};
use beamlink_host::verify_pin;
use beamlink_host::{RandomError, RandomSource, SystemRandom};
use beamlink_quic::{
    BeamLinkTransport, HostCertificate, MsQuicServer, ServerOptions, TransportConfiguration,
};
use common::TempDir;

const GOLDEN: &str = include_str!("golden/host_certificate_v1.txt");

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn time(bits: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(bits, 16).unwrap())
}

fn records(kind: &str) -> Vec<Vec<String>> {
    let rows: Vec<Vec<String>> = GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split(' ').map(str::to_string).collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect();
    assert!(!rows.is_empty(), "golden {kind} records");
    rows
}

/// Swift `testSHA256FingerprintFormattingUsesUppercaseColonSeparatedHex`: 대문자 hex 를
/// `:` 로 잇는다. 지문 함수가 같은 형식을 쓰는지 고정 입력의 SHA-256 으로도 본다.
#[test]
fn sha256_fingerprint_formatting_uses_uppercase_colon_separated_hex() {
    assert_eq!(format_fingerprint(&[0x00, 0x01, 0xab, 0xff]), "00:01:AB:FF");
    assert_eq!(
        sha256_fingerprint(&[0x00, 0x01, 0xab, 0xff]),
        "1C:DE:93:38:95:CD:9B:83:F4:78:C8:4F:CB:CD:5E:BC:\
         1C:84:09:BD:C2:19:E8:2B:43:7C:D5:A8:53:2F:F4:1D"
    );
    assert_eq!(
        sha256_fingerprint(&[]),
        "E3:B0:C4:42:98:FC:1C:14:9A:FB:F4:C8:99:6F:B9:24:\
         27:AE:41:E4:64:9B:93:4C:A4:95:99:1B:78:52:B8:55"
    );
}

// MARK: - 골든

#[test]
fn tbs_certificate_bytes_match_swift_golden() {
    let rows = records("T");
    assert_eq!(rows.len(), 6);
    for fields in rows {
        let common_name = if fields[2] == "-" {
            String::new()
        } else {
            String::from_utf8(unhex(&fields[2])).unwrap()
        };
        let tbs = asn1::tbs_certificate(
            &common_name,
            fields[3].parse().unwrap(),
            time(&fields[4]),
            time(&fields[5]),
            &unhex(&fields[6]),
        );
        assert_eq!(tbs, unhex(&fields[7]), "tbs {}", fields[1]);
    }
}

#[test]
fn signed_certificate_bytes_match_swift_golden() {
    let rows = records("C");
    assert_eq!(rows.len(), 4);
    for fields in rows {
        assert_eq!(
            asn1::certificate(&unhex(&fields[2]), &unhex(&fields[3])),
            unhex(&fields[4]),
            "certificate {}",
            fields[1]
        );
    }
}

#[test]
fn validity_end_matches_swift_gregorian_calendar() {
    let rows = records("D");
    assert_eq!(rows.len(), 7);
    for fields in rows {
        let result = gregorian_add_days(
            time(&fields[3]),
            fields[4].parse().unwrap(),
            Some(&fields[2]),
        )
        .expect("calendar");
        assert_eq!(
            result.to_bits(),
            time(&fields[5]).to_bits(),
            "days {}",
            fields[1]
        );
    }
}

#[test]
fn utc_time_truncates_fractions_and_wraps_years() {
    // reference date 기준 초 → UTCTime. 원본 DateFormatter 는 초 미만을 버린다.
    assert_eq!(asn1::utc_time_text(0.0), "010101000000Z");
    assert_eq!(asn1::utc_time_text(-0.5), "001231235959Z");
    assert_eq!(asn1::utc_time_text(786_239_999.999), "251130235959Z");
    // 2050 년은 yy=50(원본도 연도 범위를 따지지 않는다).
    assert_eq!(asn1::utc_time_text(1_546_300_800.0), "500101000000Z");
}

// MARK: - Swift 이관(BeamLinkSecurityTests)

/// `testCertificateManagerCreatesAndReusesSelfSignedCertificate`.
#[test]
fn certificate_manager_creates_and_reuses_self_signed_certificate() {
    let dir = TempDir::new("certificate-reuse");
    let first =
        current_or_create(dir.path(), "BeamLink Test Host", 3650, &mut SystemRandom).unwrap();
    let second =
        current_or_create(dir.path(), "BeamLink Test Host", 3650, &mut SystemRandom).unwrap();

    assert_eq!(first, second);
    assert!(certificate_is_parseable(&first.certificate_der));
    let fingerprint = sha256_fingerprint(&first.certificate_der);
    assert!(!fingerprint.is_empty());
    verify_pin(&fingerprint, &sha256_fingerprint(&first.certificate_der)).unwrap();
}

/// `testCertificateRotationChangesFingerprint`.
#[test]
fn certificate_rotation_changes_fingerprint() {
    let dir = TempDir::new("certificate-rotate");
    let original =
        current_or_create(dir.path(), "BeamLink Test Host", 3650, &mut SystemRandom).unwrap();
    let rotated = rotate(dir.path(), "BeamLink Test Host", 3650, &mut SystemRandom).unwrap();

    assert_ne!(original.certificate_der, rotated.certificate_der);
    assert_ne!(
        sha256_fingerprint(&original.certificate_der),
        sha256_fingerprint(&rotated.certificate_der)
    );
    assert_eq!(load(dir.path()).unwrap(), Some(rotated));
}

// MARK: - 구조

/// DER TLV 하나: (태그, 내용, 나머지).
fn tlv(bytes: &[u8]) -> (u8, &[u8], &[u8]) {
    let tag = bytes[0];
    let (length, header) = if bytes[1] < 0x80 {
        (bytes[1] as usize, 2)
    } else {
        let count = (bytes[1] & 0x7f) as usize;
        let length = bytes[2..2 + count]
            .iter()
            .fold(0usize, |value, byte| value << 8 | *byte as usize);
        (length, 2 + count)
    };
    (
        tag,
        &bytes[header..header + length],
        &bytes[header + length..],
    )
}

fn children(mut bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut items = Vec::new();
    while !bytes.is_empty() {
        let (tag, content, rest) = tlv(bytes);
        items.push((tag, content));
        bytes = rest;
    }
    items
}

fn utc_seconds(text: &[u8]) -> i64 {
    let text = std::str::from_utf8(text).unwrap();
    assert_eq!(text.len(), 13);
    assert!(text.ends_with('Z'));
    let field = |range: std::ops::Range<usize>| text[range].parse::<i64>().unwrap();
    let (year, month, day) = (2000 + field(0..2), field(2..4), field(4..6));
    // 1970-01-01 기준 일 수(그레고리력).
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = shifted_year.div_euclid(400);
    let year_of_era = shifted_year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    days * 86_400 + field(6..8) * 3600 + field(8..10) * 60 + field(10..12)
}

#[test]
fn generated_certificate_has_swift_fields_and_key_representation() {
    let certificate = generate(
        DEFAULT_COMMON_NAME,
        DEFAULT_VALIDITY_DAYS,
        &mut SystemRandom,
    )
    .unwrap();
    let key = certificate.private_key_representation.clone().unwrap();
    assert_eq!(key.len(), 97, "x963 04|X|Y|d");
    assert_eq!(key[0], 0x04);

    let (tag, body, rest) = tlv(&certificate.certificate_der);
    assert_eq!((tag, rest.len()), (0x30, 0));
    let parts = children(body);
    assert_eq!(parts.len(), 3);
    assert_eq!(
        parts[1],
        (0x30, &asn1::ecdsa_with_sha256_algorithm_identifier()[2..])
    );
    assert_eq!(parts[2].0, 0x03);
    assert_eq!(parts[2].1[0], 0x00, "no unused bits");

    let tbs = children(parts[0].1);
    assert_eq!(
        tbs.len(),
        7,
        "version serial alg issuer validity subject spki — no extensions"
    );
    assert_eq!(tbs[0], (0xa0, &[0x02, 0x01, 0x02][..]), "v3");
    assert_eq!(tbs[1].0, 0x02);
    assert!(!tbs[1].1.iter().all(|byte| *byte == 0), "serial > 0");
    assert_eq!(tbs[3], tbs[5], "issuer == subject");
    assert_eq!(
        tbs[3].1,
        &[
            0x31, 0x16, 0x30, 0x14, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0d, b'B', b'e', b'a',
            b'm', b'L', b'i', b'n', b'k', b' ', b'H', b'o', b's', b't'
        ][..]
    );
    let validity = children(tbs[4].1);
    assert_eq!((validity[0].0, validity[1].0), (0x17, 0x17), "UTCTime");
    let span = utc_seconds(validity[1].1) - utc_seconds(validity[0].1);
    // 3650일, 시간대의 서머타임 차이(±1시간)만 허용.
    assert!((span - 3650 * 86_400).abs() <= 3600, "span {span}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(
        (utc_seconds(validity[0].1) - now).abs() <= 5,
        "notBefore is now"
    );

    let spki = children(tbs[6].1);
    assert_eq!(spki[1].0, 0x03);
    assert_eq!(
        &spki[1].1[1..],
        &key[..65],
        "public key = first 65 bytes of the key"
    );

    assert!(certificate_is_parseable(&certificate.certificate_der));
}

/// 새로 만든 인증서·키로 실제 msquic 서버가 열린다(127.0.0.1 임의 포트, SKIP 없음).
#[test]
fn generated_certificate_loads_into_msquic_server() {
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/msquic/install/lib/libmsquic.dylib");
    assert!(library.exists(), "needs libmsquic 2.6.4");
    let certificate = generate(
        DEFAULT_COMMON_NAME,
        DEFAULT_VALIDITY_DAYS,
        &mut SystemRandom,
    )
    .unwrap();
    let server = MsQuicServer::new(
        TransportConfiguration::loopback_ephemeral(),
        certificate,
        ServerOptions {
            library_path: Some(library),
            verbose_transport_logging: false,
            diagnostics_sink: Some(std::sync::Arc::new(|_: &str| {})),
        },
    );
    server.start_listening().expect("credential accepted");
    assert_ne!(
        server.bound_port(),
        Some(beamlink_quic::DEFAULT_LISTEN_PORT)
    );
    server.stop();
}

// MARK: - 파일

#[test]
fn store_writes_swift_file_names_and_reads_existing_files_as_is() {
    let dir = TempDir::new("certificate-files");
    let nested = dir.file("a/b/BeamLink");
    let created = current_or_create(&nested, DEFAULT_COMMON_NAME, 30, &mut SystemRandom).unwrap();
    assert_eq!(
        std::fs::read(nested.join(CERTIFICATE_FILE)).unwrap(),
        created.certificate_der
    );
    assert_eq!(
        std::fs::read(nested.join(PRIVATE_KEY_FILE)).unwrap(),
        created.private_key_representation.clone().unwrap()
    );
    let mut names: Vec<String> = std::fs::read_dir(&nested)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [CERTIFICATE_FILE, PRIVATE_KEY_FILE],
        "no temp files left"
    );

    // 인증서 파일이 있으면 내용과 무관하게 그대로 쓴다(키 파일이 없으면 키 없이).
    let existing = TempDir::new("certificate-existing");
    std::fs::write(existing.file(CERTIFICATE_FILE), b"not checked").unwrap();
    assert_eq!(
        current_or_create(existing.path(), DEFAULT_COMMON_NAME, 30, &mut SystemRandom).unwrap(),
        HostCertificate::new(b"not checked".to_vec(), None)
    );
    assert!(!existing.file(PRIVATE_KEY_FILE).exists());

    // 키 없는 인증서는 키 파일을 쓰지 않는다.
    let keyless = TempDir::new("certificate-keyless");
    save(keyless.path(), &HostCertificate::new(vec![1, 2, 3], None)).unwrap();
    assert!(keyless.file(CERTIFICATE_FILE).exists());
    assert!(!keyless.file(PRIVATE_KEY_FILE).exists());
}

#[test]
fn storage_and_generation_failures_use_swift_error_text() {
    let dir = TempDir::new("certificate-blocked");
    let blocked = dir.file("file");
    std::fs::write(&blocked, b"x").unwrap();
    let error = save(
        &blocked.join("BeamLink"),
        &HostCertificate::new(vec![1], None),
    )
    .unwrap_err();
    assert_eq!(error.code(), "CERTIFICATE_STORAGE_FAILED");
    assert!(
        error.to_string().starts_with("certificateStorageFailed(\""),
        "{error}"
    );
    assert!(error.to_string().ends_with("\")"), "{error}");

    assert_eq!(
        CertificateError::GenerationFailed("public key unavailable".into()).to_string(),
        r#"certificateGenerationFailed("public key unavailable")"#
    );
    assert_eq!(
        CertificateError::GenerationFailed("a\"b\\c\nd".into()).to_string(),
        r#"certificateGenerationFailed("a\"b\\c\nd")"#
    );
    assert_eq!(
        CertificateError::GenerationFailed(String::new()).code(),
        "CERTIFICATE_GENERATION_FAILED"
    );

    struct Broken;
    impl RandomSource for Broken {
        fn fill(&mut self, _bytes: &mut [u8]) -> Result<(), RandomError> {
            Err(RandomError("no entropy".into()))
        }
    }
    assert_eq!(
        generate(DEFAULT_COMMON_NAME, 1, &mut Broken).unwrap_err(),
        CertificateError::GenerationFailed("no entropy".into())
    );
}

/// 일련번호는 0 을 건너뛴다(Swift `1...UInt64.max`).
#[test]
fn serial_number_is_never_zero() {
    struct ZeroThenOne(u8);
    impl RandomSource for ZeroThenOne {
        fn fill(&mut self, bytes: &mut [u8]) -> Result<(), RandomError> {
            bytes.fill(0);
            if self.0 > 0 {
                bytes[7] = 1;
            }
            self.0 += 1;
            Ok(())
        }
    }
    let certificate = generate(DEFAULT_COMMON_NAME, 1, &mut ZeroThenOne(0)).unwrap();
    let (_, body, _) = tlv(&certificate.certificate_der);
    let tbs = children(children(body)[0].1);
    assert_eq!(tbs[1], (0x02, &[0x01][..]));
}
