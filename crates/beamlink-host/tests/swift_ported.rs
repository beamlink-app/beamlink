//! Swift 테스트 중 W4 범위를 1:1 로 옮겼다. 모듈·함수 이름은 Swift 클래스·테스트
//! 이름을 따른다(매핑).
//!
//! - Tests/BeamLinkTransportTests/InputLatencyStatsTests.swift 5개(전부)
//! - Tests/BeamLinkSecurityTests/TrustedDeviceStoreTests.swift 6개(전부)
//! - Tests/BeamLinkSecurityTests/BeamLinkSecurityTests.swift 중 PIN 2개
//!
//! 신뢰 파일은 임시 폴더에만 쓴다.
//!
//! 이관하지 않음:
//! - BeamLinkSecurityTests.testPlaceholderExportsExpectedPinFlag — 모듈 상수
//!   (`--expected-pin` 플래그 이름)는 CLI 옵션 파싱(W8) 소관.
//! - BeamLinkSecurityTests.testSHA256FingerprintFormattingUsesUppercaseColonSeparatedHex,
//!   testCertificateManagerCreatesAndReusesSelfSignedCertificate,
//!   testCertificateRotationChangesFingerprint — 호스트 신원·인증서.
//! - BeamLinkTransportTests.testTextFocusCheckIsDelayedAndRunsAfterMouseOrKeyboardFocusChanges
//!   — Swift 는 소스 문자열을 grep 했다. 같은 계약(80ms·mouse_up/key_up·
//!   TEXT_FOCUS_CHANGED)을 tests/session.rs
//!   `d1_015_text_focus_check_is_delayed_and_deduplicated` 가 동작으로 확인한다.

mod common;

use beamlink_host::{
    DeviceToken, FingerprintError, InputLatencySample, InputLatencyStats, SystemRandom,
    TrustedDeviceStore, verify_pin,
};
use common::TempDir;

mod input_latency_stats_tests {
    use super::*;

    fn sample(latency_ms: f64) -> InputLatencySample {
        InputLatencySample {
            event_type: "mouse_move".into(),
            latency_ms,
            send_time_us: 0,
            receive_time_us: 0,
            inject_time_us: 0,
        }
    }

    #[test]
    fn test_empty_stats_report_zero() {
        let stats = InputLatencyStats::default();
        assert_eq!(stats.count(), 0);
        assert_eq!(stats.average_ms(), 0.0);
        assert_eq!(stats.p95_ms(), 0.0);
    }

    #[test]
    fn test_average_and_count_accumulate() {
        let mut stats = InputLatencyStats::default();
        stats.record(&sample(10.0));
        stats.record(&sample(20.0));
        stats.record(&sample(30.0));
        assert_eq!(stats.count(), 3);
        assert!((stats.average_ms() - 20.0).abs() < 0.0001);
    }

    #[test]
    fn test_p95_uses_nearest_rank() {
        let mut stats = InputLatencyStats::default();
        for index in 1..=100 {
            stats.record(&sample(f64::from(index)));
        }
        assert!((stats.p95_ms() - 95.0).abs() < 0.0001);
    }

    #[test]
    fn test_window_caps_old_samples_but_count_keeps_accumulating() {
        let mut stats = InputLatencyStats::new(10);
        for _ in 0..20 {
            stats.record(&sample(100.0));
        }
        stats.record(&sample(1.0));
        assert_eq!(stats.count(), 21);
        assert!(stats.average_ms() < 100.0);
    }

    #[test]
    fn test_reset_clears_everything() {
        let mut stats = InputLatencyStats::default();
        stats.record(&sample(5.0));
        stats.reset();
        assert_eq!(stats.count(), 0);
        assert_eq!(stats.average_ms(), 0.0);
    }
}

mod trusted_device_store_tests {
    use super::*;

    fn load(dir: &TempDir, name: &str, json: &str) -> TrustedDeviceStore {
        TrustedDeviceStore::load(&dir.write(name, json))
    }

    #[test]
    fn test_load_parses_devices_from_shared_schema() {
        let dir = TempDir::new("ported-schema");
        let store = load(
            &dir,
            "store.json",
            r#"{
              "devices": [
                {
                  "id": "device-1",
                  "name": "Pixel 8",
                  "fingerprint": "AA:BB:CC:DD",
                  "blocked": false,
                  "addedAt": "2026-07-01T09:00:00Z",
                  "lastConnectedAt": null
                },
                {
                  "id": "device-2",
                  "name": "Galaxy Tab",
                  "fingerprint": "11:22:33:44",
                  "blocked": true,
                  "addedAt": "2026-07-02T09:00:00Z",
                  "lastConnectedAt": "2026-07-03T10:00:00Z"
                }
              ]
            }"#,
        );
        assert_eq!(store.devices.len(), 2);
        assert_eq!(store.devices[0].id, "device-1");
        assert_eq!(store.devices[0].name, "Pixel 8");
        assert!(!store.devices[0].blocked);
        assert_eq!(store.devices[0].last_connected_at, None);
        assert_eq!(
            store.devices[1].last_connected_at.as_deref(),
            Some("2026-07-03T10:00:00Z")
        );
    }

    #[test]
    fn test_load_tolerates_missing_and_malformed_files() {
        let dir = TempDir::new("ported-malformed");
        assert!(
            TrustedDeviceStore::load(&dir.file("missing.json"))
                .devices
                .is_empty()
        );
        assert!(
            load(&dir, "malformed.json", "{ not json")
                .devices
                .is_empty()
        );
        assert!(
            load(&dir, "shape.json", r#"{"devices":"nope"}"#)
                .devices
                .is_empty()
        );
    }

    #[test]
    fn test_load_skips_entries_missing_required_fields() {
        let dir = TempDir::new("ported-skip");
        let store = load(
            &dir,
            "store.json",
            r#"{
              "devices": [
                { "id": "x", "blocked": false },
                { "id": "y", "name": "", "fingerprint": "AA:BB" },
                { "id": "z", "name": "OK", "fingerprint": "AA:BB" }
              ]
            }"#,
        );
        assert_eq!(store.devices.len(), 1);
        assert_eq!(store.devices[0].id, "z");
        assert!(!store.devices[0].blocked);
    }

    #[test]
    fn test_trust_lookups_normalize_fingerprints() {
        let dir = TempDir::new("ported-lookup");
        let store = load(
            &dir,
            "store.json",
            r#"{
              "devices": [
                { "id": "a", "name": "Trusted", "fingerprint": "AA:BB:CC", "blocked": false },
                { "id": "b", "name": "Blocked", "fingerprint": "DD:EE:FF", "blocked": true }
              ]
            }"#,
        );
        assert!(store.is_trusted("AA:BB:CC"));
        assert!(store.is_trusted("aabbcc"));
        assert!(!store.is_blocked("aabbcc"));
        assert!(store.is_blocked("dd-ee-ff"));
        assert!(!store.is_trusted("DD:EE:FF"));
        assert!(!store.is_trusted("00:11:22"));
        assert!(!store.is_blocked("00:11:22"));
    }

    #[test]
    fn test_issued_tokens_are_unique_and_only_their_hash_is_comparable() {
        let first = DeviceToken::issue(&mut SystemRandom).unwrap();
        let second = DeviceToken::issue(&mut SystemRandom).unwrap();
        assert_ne!(first.token, second.token);
        assert_eq!(first.hash, DeviceToken::hash(&first.token));
        assert_eq!(first.hash.len(), 64, "SHA-256 hex");
        assert!(!first.token.contains('='), "base64url without padding");
        assert!(first.token.len() >= 43, "32 random bytes");
    }

    #[test]
    fn test_token_lookup_finds_only_the_issued_device_and_keeps_blocked_ones() {
        let paired = DeviceToken::issue(&mut SystemRandom).unwrap();
        let blocked = DeviceToken::issue(&mut SystemRandom).unwrap();
        let dir = TempDir::new("ported-token");
        let store = load(
            &dir,
            "store.json",
            &format!(
                r#"{{
                  "devices": [
                    {{"id": "phone-1", "name": "Pixel 8", "fingerprint": "AA", "blocked": false,
                     "addedAt": "2026-10-01T09:00:00Z", "lastConnectedAt": null, "tokenHash": "{}"}},
                    {{"id": "phone-2", "name": "Galaxy", "fingerprint": "BB", "blocked": true,
                     "addedAt": "2026-10-01T09:00:00Z", "lastConnectedAt": null, "tokenHash": "{}"}},
                    {{"id": "phone-3", "name": "Old pairing", "fingerprint": "CC", "blocked": false,
                     "addedAt": "2026-01-01T09:00:00Z", "lastConnectedAt": null}}
                  ]
                }}"#,
                paired.hash, blocked.hash
            ),
        );
        assert_eq!(
            store
                .device_presenting(&paired.token)
                .map(|d| d.id.as_str()),
            Some("phone-1")
        );
        assert_eq!(
            store.device_presenting(&blocked.token).map(|d| d.blocked),
            Some(true)
        );
        let unknown = DeviceToken::issue(&mut SystemRandom).unwrap();
        assert!(
            store.device_presenting(&unknown.token).is_none(),
            "an unknown token matches nothing"
        );
        assert!(
            store.device_presenting(&paired.hash).is_none(),
            "the stored hash is not itself a valid token"
        );
    }
}

mod beam_link_security_tests {
    use super::*;

    #[test]
    fn test_pin_verifier_normalizes_separators_and_case() {
        verify_pin("aa:bb-cc dd", "AABBCCDD").unwrap();
    }

    /// Swift 는 오류 코드 `PIN_MISMATCH` 도 확인했다 — 그 코드는 W8 CLI 오류
    /// 보고에서 쓰고, 여기서는 정규화된 두 값을 담은 변형인지 확인한다.
    #[test]
    fn test_pin_mismatch_reports_required_error_code() {
        assert_eq!(
            verify_pin("AA:BB", "CC:DD"),
            Err(FingerprintError::PinMismatch {
                expected: "AABB".into(),
                actual: "CCDD".into()
            })
        );
    }
}
