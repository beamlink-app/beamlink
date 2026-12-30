//! 시험: Host 세션 통합의 나머지 연결.
//!
//! - `beamlink_stats` 한 줄 — Swift 원본을 `swiftc` 로 컴파일해 만든 골든
//!   (`tools/parity/host-s2d-golden`, `golden/host_s2d_v1.txt`)과 바이트 비교.
//! - 디스플레이 전원: 규칙 + 세션 연동(가짜 [`PowerBackend`] — 실제 assertion·잠금·
//!   `pmset` 은 부르지 않는다).
//! - 자원 측정: 규칙(가짜 리더·수동 시계) + 이 프로세스 `task_info` 읽기(읽기 전용).
//! - `--capture-smoke`: 결과 JSON·고정값 골든, 흐름은 가짜 캡처·인코더·수동 실행기.
//!   Swift `BeamLinkCaptureTests` 의 남은 3개(플래그 상수·권한 거부 JSON·datagram 고정값) 이관.
//! - 모니터 전환·가상 디스플레이 재조준 뒤 실제 [`FlowVideoPipeline`] 재시작.
//! - stdout 직렬화: 품질 변경·오디오 선호·프라이버시·입력 주입 차단.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use beamlink_host::capture_smoke::{
    CAPTURE_SMOKE_FLAG, CaptureSmokeParts, CaptureSmokeResult, SMOKE_FRAME_LIMIT, fixture,
    run_capture_smoke, smoke_datagram_count, smoke_deadline, smoke_duration_seconds,
    smoke_encoder_config,
};
use beamlink_host::cli::events::{StdoutEventSink, format_stat_number, stats_line};
use beamlink_host::diag::{LogOutput, VerboseState};
use beamlink_host::power::{DisplayPowerControl, PowerBackend};
use beamlink_host::resources::{ProcessResourceMonitor, TaskUsage, TaskUsageReader};
use beamlink_host::testing::{ManualEncodeExecutor, RecordingHost, ScriptedRandom, open_config};
use beamlink_host::{
    CaptureStartError, CapturedFrame, ClientPlaybackStats, Clock, DisplayPower, EncodeExecutor,
    FrameSink, HostEvent, HostEventSink, HostResources, HostSession, MachTaskUsage, ManualClock,
    ResourceSampler, RouterFollowUp, ScreenCapture, StatsSnapshot, StatsWindow, VideoEncoder,
    VideoEncoderFactory, active_processor_count, shared_event_sink,
};
use beamlink_media::{EncodedAccessUnit, MediaError, VideoCodec, VideoEncoderConfig};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, ErrorCode};
use common::{SESSION, TempDir, WALL_START_US, start_video};

const GOLDEN: &str = include_str!("golden/host_s2d_v1.txt");

fn golden(kind: &str) -> Vec<Vec<&'static str>> {
    GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn unhex_text(text: &str) -> String {
    String::from_utf8(unhex(text)).unwrap()
}

fn double(token: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(token, 16).unwrap())
}

fn optional_double(token: &str) -> Option<f64> {
    (token != "-").then(|| double(token))
}

fn optional<T: std::str::FromStr>(token: &str) -> Option<T>
where
    T::Err: std::fmt::Debug,
{
    (token != "-").then(|| token.parse().unwrap())
}

// MARK: - beamlink_stats(골든)

/// Swift `emitStats` 계산(창 → fps·bitrate)과 `printRawEvent` 한 줄이 골든과 바이트 단위로 같다.
#[test]
fn d2_040_stats_line_matches_the_swift_golden() {
    let records = golden("S");
    assert_eq!(records.len(), 5);
    for record in records {
        let id = record[1];
        let v = &record[2..record.len() - 1];
        assert_eq!(v.len(), 31, "{id}");
        let window = StatsWindow {
            session_active: true,
            control_messages: v[3].parse().unwrap(),
            video_frames: v[0].parse().unwrap(),
            video_bytes: v[1].parse().unwrap(),
            audio_bytes: v[2].parse().unwrap(),
            datagrams_sent: v[28].parse().unwrap(),
            input_latency_avg_ms: double(v[4]),
            input_latency_p95_ms: double(v[5]),
            input_latency_count: v[6].parse().unwrap(),
            client: ClientPlaybackStats {
                jitter_ms: optional(v[15]),
                dropped_frames: optional(v[16]),
                decode_latency_ms: optional(v[17]),
                render_latency_ms: optional(v[18]),
                rendered_fps: optional_double(v[19]),
                received_fps: optional_double(v[20]),
            },
        };
        let snapshot = StatsSnapshot {
            fps: window.fps(),
            video_bitrate_bps: window.video_bitrate_bps(),
            audio_bitrate_bps: window.audio_bitrate_bps(),
            datagrams_sent: window.datagrams_sent,
            datagrams_outstanding: v[29].parse().unwrap(),
            dropped_frames: v[30].parse().unwrap(),
            frame_ack: v[9] == "1",
            frame_window: v[10].parse().unwrap(),
            frames_in_flight: v[11].parse().unwrap(),
            frame_ack_min_rtt_ms: optional_double(v[12]),
            frame_ack_srtt_ms: optional_double(v[13]),
            flow_bitrate_bps: optional(v[14]),
            control_messages: window.control_messages,
            input_latency_avg_ms: window.input_latency_avg_ms,
            input_latency_p95_ms: window.input_latency_p95_ms,
            input_latency_count: window.input_latency_count,
            rtt_ms: double(v[7]),
            loss_pct: double(v[8]),
            client: window.client,
            host: HostResources {
                cpu_percent: double(v[21]),
                memory_mb: double(v[22]),
            },
            quality: VideoEncoderConfig {
                width: v[24].parse().unwrap(),
                height: v[25].parse().unwrap(),
                frames_per_second: v[26].parse().unwrap(),
                target_bitrate_bps: v[27].parse().unwrap(),
                keyframe_interval_seconds: 2,
                codec: if v[23] == "hevc" {
                    VideoCodec::Hevc
                } else {
                    VideoCodec::H264
                },
            },
        };
        assert_eq!(
            stats_line(&snapshot),
            unhex_text(record[record.len() - 1]),
            "{id}"
        );
    }
}

/// `%.2f` 의 NaN 은 `nan`(Rust `{:.2}` 는 `NaN`), 무한대는 같다.
#[test]
fn d2_040_stat_number_formats_like_printf() {
    assert_eq!(format_stat_number(f64::NAN), "nan");
    assert_eq!(format_stat_number(f64::INFINITY), "inf");
    assert_eq!(format_stat_number(-0.001), "-0.00");
    assert_eq!(format_stat_number(0.125), "0.12");
}

/// 세션이 2초마다 내는 Stats 이벤트가 stdout 에 골든 형식 그대로 한 줄로 나간다.
#[test]
fn d2_040_stdout_sink_writes_the_stats_line() {
    let (output, lines) = LogOutput::memory();
    let mut sink = StdoutEventSink::new(output, VerboseState::new(false), 8484);
    let snapshot = StatsSnapshot {
        fps: 29.5,
        video_bitrate_bps: 1,
        audio_bitrate_bps: 2,
        datagrams_sent: 3,
        datagrams_outstanding: 4,
        dropped_frames: 5,
        frame_ack: true,
        frame_window: 6,
        frames_in_flight: 7,
        frame_ack_min_rtt_ms: Some(1.0),
        frame_ack_srtt_ms: None,
        flow_bitrate_bps: Some(8),
        control_messages: 9,
        input_latency_avg_ms: 0.0,
        input_latency_p95_ms: 0.0,
        input_latency_count: 0,
        rtt_ms: 0.0,
        loss_pct: 0.0,
        client: ClientPlaybackStats::default(),
        host: HostResources::default(),
        quality: VideoEncoderConfig::default(),
    };
    sink.emit(HostEvent::Stats(Box::new(snapshot.clone())));
    let lines = lines.lock().unwrap().clone();
    assert_eq!(lines, [stats_line(&snapshot)]);
    assert!(lines[0].starts_with(r#"{"event":"beamlink_stats","fps":29.50,"#));
}

/// 품질 변경·오디오 선호·프라이버시·입력 주입 차단 줄(`main.swift:2174-2176,2199-2201,
/// 2649-2657`, `InputInjector.swift:234`).
#[test]
fn session_events_are_serialized_like_swift() {
    let (output, lines) = LogOutput::memory();
    let mut sink = StdoutEventSink::new(output, VerboseState::new(false), 8484);
    sink.emit(HostEvent::QualityChanged {
        level: "medium".into(),
        reason: "rtt \"high\"".into(),
        config: VideoEncoderConfig {
            width: 960,
            height: 540,
            frames_per_second: 30,
            target_bitrate_bps: 2_000_000,
            keyframe_interval_seconds: 2,
            codec: VideoCodec::Hevc,
        },
    });
    sink.emit(HostEvent::AudioPreferenceChanged { enabled: true });
    sink.emit(HostEvent::PrivacyModeRequested { enabled: false });
    sink.emit(HostEvent::InputInjectionBlocked { operation: "mouse" });
    sink.emit(HostEvent::PairingAbandoned {
        request_id: "R".into(),
        device_name: "P".into(),
    });
    assert_eq!(
        *lines.lock().unwrap(),
        [
            r#"{"event":"beamlink_real_msquic_quality_changed","level":"medium","reason":"rtt \"high\"","width":"960","height":"540","fps":"30","bitrate_bps":"2000000","codec":"hevc"}"#,
            r#"{"event":"beamlink_real_msquic_audio_preference_changed","enabled":"true"}"#,
            r#"{"event":"beamlink_privacy_mode_requested","enabled":"false"}"#,
            r#"{"event":"beamlink_input_injection_blocked","operation":"mouse","reason":"accessibility_permission_missing"}"#,
        ]
    );
}

// MARK: - 디스플레이 전원

#[derive(Clone, Default)]
struct FakePower {
    calls: Arc<Mutex<Vec<String>>>,
    next_ids: Arc<Mutex<VecDeque<Option<u32>>>>,
    lock_status: Option<i32>,
    sleep_error: Option<String>,
}

impl FakePower {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

impl PowerBackend for FakePower {
    fn create_display_assertion(&mut self) -> Option<u32> {
        let id = self
            .next_ids
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Some(41));
        self.record(format!("create -> {id:?}"));
        id
    }

    fn release_assertion(&mut self, assertion_id: u32) {
        self.record(format!("release {assertion_id}"));
    }

    fn declare_user_activity(&mut self) {
        self.record("activity".into());
    }

    fn lock_screen_immediate(&mut self) -> Option<i32> {
        self.record("lock".into());
        self.lock_status
    }

    fn spawn_display_sleep(&mut self) -> Result<(), String> {
        self.record("pmset".into());
        self.sleep_error.clone().map_or(Ok(()), Err)
    }
}

#[derive(Clone, Default)]
struct EventLog(Arc<Mutex<Vec<HostEvent>>>);

impl HostEventSink for EventLog {
    fn emit(&mut self, event: HostEvent) {
        self.0.lock().unwrap().push(event);
    }
}

impl EventLog {
    fn logs(&self) -> Vec<(String, Vec<(&'static str, String)>)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                HostEvent::Log { event, fields, .. } => Some((event.to_string(), fields.clone())),
                _ => None,
            })
            .collect()
    }
}

fn power(backend: FakePower) -> (DisplayPowerControl<FakePower>, EventLog) {
    let log = EventLog::default();
    let control = DisplayPowerControl::new(backend, shared_event_sink(Box::new(log.clone())));
    (control, log)
}

/// assertion 은 하나만 보유하고(이미 있으면 다시 만들지 않는다), 놓으면 다음 보유가 새로 만든다.
/// 생성 실패면 보유하지 않고 해제도 부르지 않는다(`main.swift:2891-2914`).
#[test]
fn d2_039_assertion_is_held_once_and_released_once() {
    let backend = FakePower::default();
    backend
        .next_ids
        .lock()
        .unwrap()
        .extend([Some(7), None, Some(9)]);
    let (mut control, _) = power(backend.clone());
    control.begin_assertion();
    control.begin_assertion();
    assert_eq!(control.assertion_id(), 7);
    control.end_assertion();
    control.end_assertion();
    control.begin_assertion();
    assert_eq!(control.assertion_id(), 0, "creation failed");
    control.end_assertion();
    control.begin_assertion();
    drop(control);
    assert_eq!(
        backend.calls(),
        [
            "create -> Some(7)",
            "release 7",
            "create -> None",
            "create -> Some(9)",
            "release 9",
        ]
    );
}

/// 잠금은 `beamlink_screen_locked`(status) 를 남기고 status 0 일 때만 성공, 함수가 없으면 로그 없이
/// 실패. 화면 끄기 성공·실패 줄 이름은 잠금 여부로 갈린다(`main.swift:2929-2959`).
#[test]
fn d2_039_lock_and_sleep_log_like_swift() {
    let (mut control, log) = power(FakePower {
        lock_status: Some(0),
        ..FakePower::default()
    });
    assert!(control.lock_screen());
    control.sleep_displays(true);
    let (mut failing, failing_log) = power(FakePower {
        lock_status: Some(-1),
        sleep_error: Some("boom".into()),
        ..FakePower::default()
    });
    assert!(!failing.lock_screen());
    failing.sleep_displays(false);
    failing.sleep_displays(true);
    let (mut missing, missing_log) = power(FakePower::default());
    assert!(!missing.lock_screen());

    let fields = |pairs: &[(&'static str, &str)]| {
        pairs
            .iter()
            .map(|(key, value)| (*key, value.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        log.logs(),
        [
            (
                "beamlink_screen_locked".to_string(),
                fields(&[("status", "0")])
            ),
            (
                "beamlink_display_slept".to_string(),
                fields(&[("method", "displaysleepnow"), ("locked_separately", "true")])
            ),
        ]
    );
    assert_eq!(
        failing_log.logs(),
        [
            (
                "beamlink_screen_locked".to_string(),
                fields(&[("status", "-1")])
            ),
            (
                "beamlink_screen_lock_failed".to_string(),
                fields(&[("level", "warning"), ("message", "boom")])
            ),
            (
                "beamlink_display_sleep_failed".to_string(),
                fields(&[("level", "warning"), ("message", "boom")])
            ),
        ]
    );
    assert!(missing_log.logs().is_empty());
}

struct PowerRig {
    session: HostSession,
    clock: ManualClock,
    backend: FakePower,
    _dir: TempDir,
}

impl PowerRig {
    fn new() -> Self {
        let dir = TempDir::new("s2d-power");
        let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
        let backend = FakePower {
            lock_status: Some(0),
            ..FakePower::default()
        };
        host.services.display = Box::new(DisplayPowerControl::new(
            backend.clone(),
            shared_event_sink(Box::new(EventLog::default())),
        ));
        let session =
            HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
        Self {
            session,
            clock: host.clock,
            backend,
            _dir: dir,
        }
    }

    fn advance(&mut self, by: Duration) {
        self.clock.advance(by);
        self.session.tick();
    }

    fn activities(&self) -> usize {
        self.backend
            .calls()
            .iter()
            .filter(|call| *call == "activity")
            .count()
    }
}

/// 실제 전원 구현을 낀 세션: 수락에서 사용자 활동 1회, assertion 은 START_VIDEO 뒤에만, 깨우기는
/// 0.5초 간격 6회(세션이 살아 있을 때만), 폰이 끝내면 해제 → 잠금 → 화면 끄기 순서.
#[test]
fn d2_039_session_holds_and_releases_the_real_power_control() {
    let mut rig = PowerRig::new();
    rig.session
        .note_client_connected(Some("127.0.0.1:50000".into()));
    assert_eq!(rig.backend.calls(), ["activity"]);
    rig.session.handle(start_video(Some(SESSION)));
    rig.session.run_deferred();
    rig.session.tick();
    assert_eq!(rig.backend.calls()[1], "create -> Some(41)");
    for _ in 0..5 {
        rig.advance(Duration::from_millis(500));
    }
    assert_eq!(rig.activities(), 1 + 6);
    rig.advance(Duration::from_secs(5));
    assert_eq!(rig.activities(), 7, "bounded to six wakes");

    rig.session.handle_client_initiated_disconnect(None, None);
    let calls = rig.backend.calls();
    assert_eq!(calls[calls.len() - 3..], ["release 41", "lock", "pmset"]);
    rig.advance(Duration::from_secs(3));
    assert_eq!(rig.activities(), 7);
}

/// 터미널 전용 연결(START_VIDEO 없음)은 assertion 을 만들지 않고, 끊긴 뒤 남은 깨우기도 없다.
#[test]
fn d2_039_terminal_only_connection_never_holds_the_display() {
    let mut rig = PowerRig::new();
    rig.session
        .note_client_connected(Some("127.0.0.1:50000".into()));
    rig.advance(Duration::from_secs(4));
    rig.session.connection_shutdown("transport_shutdown");
    rig.advance(Duration::from_secs(4));
    assert_eq!(rig.backend.calls(), ["activity"]);
}

// MARK: - 자원 측정(HostResourceMonitor)

struct ScriptedUsage(Arc<Mutex<VecDeque<Option<TaskUsage>>>>);

impl TaskUsageReader for ScriptedUsage {
    fn read(&mut self) -> Option<TaskUsage> {
        self.0.lock().unwrap().pop_front().flatten()
    }
}

fn usage(cpu_time_us: u64, resident_bytes: u64) -> Option<TaskUsage> {
    Some(TaskUsage {
        cpu_time_us,
        resident_bytes,
    })
}

/// 첫 표본 CPU 0, 다음부터 CPU 시간 차/경과 ×100, 상한 100×코어, 감소·경과 0 은 0, 읽기 실패는
/// (0,0) 이고 직전 표본을 지키며, reset 은 직전 표본을 잊는다(`HostResources.swift:11-37`).
#[test]
fn resource_monitor_follows_the_swift_formula() {
    let clock = ManualClock::new(WALL_START_US);
    let script = Arc::new(Mutex::new(VecDeque::from([
        usage(1_000_000, 50 * 1_048_576),
        usage(1_500_000, 50 * 1_048_576 + 524_288),
        None,
        usage(9_500_000, 0),
        usage(9_000_000, 0),
        usage(9_100_000, 0),
        usage(9_200_000, 0),
        usage(9_900_000, 0),
    ])));
    let mut monitor = ProcessResourceMonitor::new(
        Box::new(ScriptedUsage(Arc::clone(&script))),
        Arc::new(clock.clone()),
        2,
    );
    let first = monitor.sample();
    assert_eq!((first.cpu_percent, first.memory_mb), (0.0, 50.0));
    clock.advance(Duration::from_secs(2));
    let second = monitor.sample();
    assert_eq!((second.cpu_percent, second.memory_mb), (25.0, 50.5));
    assert_eq!(monitor.sample(), HostResources::default(), "read failure");
    clock.advance(Duration::from_secs(2));
    // 실패는 직전 표본을 바꾸지 않았다: 8초 CPU / 4초 = 200% (상한 200% 그대로).
    assert_eq!(monitor.sample().cpu_percent, 200.0);
    clock.advance(Duration::from_secs(1));
    assert_eq!(monitor.sample().cpu_percent, 0.0, "cpu time went backwards");
    assert_eq!(monitor.sample().cpu_percent, 0.0, "no time elapsed");
    monitor.reset();
    assert_eq!(monitor.sample().cpu_percent, 0.0, "reset forgets the base");
    clock.advance(Duration::from_millis(100));
    assert_eq!(monitor.sample().cpu_percent, 200.0, "capped at 100 x cores");
}

/// 이 프로세스의 `task_info` 를 실제로 읽는다(읽기 전용).
#[test]
fn mach_task_usage_reads_this_process() {
    let mut reader = MachTaskUsage;
    let first = reader.read().expect("task_info");
    assert!(first.resident_bytes > 1_048_576);
    let mut spin = 0u64;
    for value in 0..2_000_000u64 {
        spin = spin.wrapping_add(value * value);
    }
    assert_ne!(spin, 1);
    let second = reader.read().expect("task_info");
    assert!(second.cpu_time_us >= first.cpu_time_us);
    assert!(active_processor_count() >= 1);
}

// MARK: - --capture-smoke

/// Swift `testPlaceholderExportsCaptureSmokeFlag` 이관(+ 골든 F).
#[test]
fn swift_test_placeholder_exports_capture_smoke_flag() {
    assert_eq!(CAPTURE_SMOKE_FLAG, "--capture-smoke");
    assert_eq!(golden("F"), [["F", CAPTURE_SMOKE_FLAG]]);
}

/// Swift `testIntegrationCaptureSmokePermissionDeniedResultIsCodable` 이관.
#[test]
fn swift_test_integration_capture_smoke_permission_denied_result_is_codable() {
    assert_eq!(
        CaptureSmokeResult::permission_denied().to_json(),
        "{\"datagram_count\":0,\"encoded_bytes\":0,\"error_code\":\"SCREEN_RECORDING_PERMISSION_DENIED\",\"frame_count\":0,\"result\":\"permission_denied\"}"
    );
}

/// Swift `testIntegrationWritesCrossPlatformDatagramFixture` 이관 — 원본은 저장소의
/// `.sisyphus/evidence/` 에 썼고, 여기서는 임시 폴더에 쓴다. 글 전체는 골든 X 와 같다.
#[test]
fn swift_test_integration_writes_cross_platform_datagram_fixture() {
    let dir = TempDir::new("s2d-fixture");
    let output = dir.file("evidence/task-10-cross-platform-fixture.txt");
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::write(&output, fixture::text()).unwrap();
    let text = std::fs::read_to_string(&output).unwrap();
    assert!(text.contains("session_id=00112233-4455-6677-8899-aabbccddeeff"));
    assert!(text.contains("annex_b_hex=000000016742001fe50000000168ce3c8000000165888421"));
    assert!(text.contains("datagram_hex=000300112233445566778899aabbccddeeff000100000000000000010000000100000000000003e8000f0018000000016742001fe50000000168ce3c8000000165888421"));
    assert_eq!(text, unhex_text(golden("X")[0][1]));
}

/// 결과 JSON(키 정렬·`error_code` 없으면 생략·슬래시 그대로·C0 `\u00xx`)이 Swift
/// `DiagnosticsLogger.encode` 골든과 같다.
#[test]
fn d2_008_result_json_matches_the_swift_golden() {
    let expected = |id: &str| {
        let record = golden("J")
            .into_iter()
            .find(|record| record[1] == id)
            .unwrap();
        unhex_text(record[2])
    };
    assert_eq!(
        CaptureSmokeResult::permission_denied().to_json(),
        expected("permission_denied")
    );
    assert_eq!(
        CaptureSmokeResult::timed_out().to_json(),
        expected("timed_out")
    );
    assert_eq!(
        CaptureSmokeResult::no_frames().to_json(),
        expected("no_frames")
    );
    let captured = CaptureSmokeResult {
        datagram_count: 1234,
        encoded_bytes: 1_480_000,
        error_code: None,
        frame_count: 90,
        result: "captured".into(),
    };
    assert_eq!(captured.to_json(), expected("captured"));
    assert_eq!(
        CaptureSmokeResult::failed("a/b \"c\" \\ \n\t\u{1}\u{2028}원").to_json(),
        expected("failed_escape")
    );
}

/// Swift `testIntegrationDiagnosticsLoggerWritesDeterministicJSON`: 결과 파일 내용은
/// 인코딩 결과 그대로(끝 LF 없음)다. 중간 폴더를 만들고, 있던 파일은 원자적으로 바꿔
/// 임시 파일을 남기지 않는다.
#[test]
fn d2_008_result_file_is_written_atomically_without_trailing_newline() {
    let dir = common::TempDir::new("s2d-result-file");
    let path = dir.path().join("nested").join("deeper").join("result.json");
    let first = CaptureSmokeResult::no_frames();
    beamlink_host::cli::write_smoke_result(&path, &first).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first.to_json());

    let second = CaptureSmokeResult {
        datagram_count: 2,
        encoded_bytes: 10,
        error_code: None,
        frame_count: 1,
        result: "ok".into(),
    };
    beamlink_host::cli::write_smoke_result(&path, &second).unwrap();
    let written = std::fs::read(&path).unwrap();
    assert_eq!(written, second.to_json().into_bytes());
    assert!(written.starts_with(b"{\"datagram_count\":2,"));
    assert_ne!(written.last(), Some(&b'\n'));
    let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [std::ffi::OsString::from("result.json")]);
}

#[test]
fn d2_008_constants_follow_swift() {
    assert_eq!(smoke_duration_seconds(0), 3);
    assert_eq!(smoke_duration_seconds(5), 5);
    assert_eq!(smoke_deadline(0), Duration::from_secs(10));
    assert_eq!(smoke_deadline(3), Duration::from_secs(13));
    assert_eq!(
        (
            smoke_datagram_count(0),
            smoke_datagram_count(1200),
            smoke_datagram_count(1201)
        ),
        (0, 1, 2)
    );
    let config = smoke_encoder_config();
    assert_eq!(
        (
            config.width,
            config.height,
            config.frames_per_second,
            config.target_bitrate_bps
        ),
        (1280, 720, 30, 4_000_000)
    );
    assert_eq!(SMOKE_FRAME_LIMIT, 90);
}

/// 스모크용 가짜 캡처: 시작 결과를 고르고, 받은 손잡이를 시험에 넘긴다.
#[derive(Clone, Default)]
struct SmokeCapture {
    sinks: Arc<Mutex<Vec<FrameSink>>>,
    start_error: Option<CaptureStartError>,
    calls: Arc<Mutex<Vec<&'static str>>>,
}

impl ScreenCapture for SmokeCapture {
    fn start(
        &mut self,
        _config: &VideoEncoderConfig,
        frames: FrameSink,
    ) -> Result<(), CaptureStartError> {
        self.calls.lock().unwrap().push("start");
        if let Some(error) = self.start_error.clone() {
            return Err(error);
        }
        self.sinks.lock().unwrap().push(frames);
        Ok(())
    }

    fn stop(&mut self) {
        self.calls.lock().unwrap().push("stop");
    }

    fn stop_and_wait(&mut self) {
        self.calls.lock().unwrap().push("stop_and_wait");
    }
}

/// 프레임 id 마다 `payload` 바이트를 내는 가짜 인코더.
struct SmokeEncoders {
    payload: usize,
    configs: Arc<Mutex<Vec<VideoEncoderConfig>>>,
}

struct SmokeEncoder(usize);

impl VideoEncoder for SmokeEncoder {
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_keyframe: bool,
    ) -> Result<EncodedAccessUnit, MediaError> {
        Ok(EncodedAccessUnit {
            frame_id: frame.frame_id,
            timestamp_us: frame.timestamp_us,
            data: vec![0xAB; self.0],
            is_idr: force_keyframe,
            includes_configuration: force_keyframe,
            codec: VideoCodec::H264,
        })
    }

    fn update_target_bitrate(&mut self, _bitrate_bps: i64) -> Result<(), MediaError> {
        Ok(())
    }

    fn finish(&mut self) {}
}

impl VideoEncoderFactory for SmokeEncoders {
    fn create(
        &mut self,
        config: &VideoEncoderConfig,
    ) -> Result<Box<dyn VideoEncoder>, CaptureStartError> {
        self.configs.lock().unwrap().push(*config);
        Ok(Box::new(SmokeEncoder(self.payload)))
    }
}

fn smoke_frame(frame_id: u64) -> CapturedFrame {
    CapturedFrame {
        frame_id,
        timestamp_us: frame_id * 33_333,
        image: Arc::new(()),
    }
}

struct SmokeRun {
    result: CaptureSmokeResult,
    capture_calls: Vec<&'static str>,
    encoder_configs: Vec<VideoEncoderConfig>,
    waited: Option<Duration>,
}

/// `frames` 장을 기다리는 동안(가짜 대기) 한 장씩 내고 인코드 실행기를 비운다.
fn smoke(
    preflight: bool,
    start_error: Option<CaptureStartError>,
    frames: u64,
    payload: usize,
    duration: u64,
) -> SmokeRun {
    let capture = SmokeCapture {
        start_error,
        ..SmokeCapture::default()
    };
    let configs = Arc::new(Mutex::new(Vec::new()));
    let executor = ManualEncodeExecutor::new();
    let waited = Arc::new(Mutex::new(None));
    let sinks = Arc::clone(&capture.sinks);
    let wait_executor = Arc::clone(&executor);
    let wait_record = Arc::clone(&waited);
    let executor_handle: Arc<dyn EncodeExecutor> = executor;
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(WALL_START_US));
    let parts = CaptureSmokeParts {
        clock,
        executor: executor_handle,
        capture: Box::new(capture.clone()),
        encoders: Box::new(SmokeEncoders {
            payload,
            configs: Arc::clone(&configs),
        }),
        preflight: Box::new(move || preflight),
        wait: Box::new(move |duration| {
            *wait_record.lock().unwrap() = Some(duration);
            let sink = sinks.lock().unwrap().last().cloned().expect("started");
            for frame_id in 1..=frames {
                sink.deliver(smoke_frame(frame_id));
                wait_executor.run_pending();
            }
        }),
    };
    let result = run_capture_smoke(parts, duration);
    let capture_calls = capture.calls.lock().unwrap().clone();
    let encoder_configs = configs.lock().unwrap().clone();
    let waited = *waited.lock().unwrap_or_else(PoisonError::into_inner);
    SmokeRun {
        result,
        capture_calls,
        encoder_configs,
        waited,
    }
}

/// 권한 preflight 가 거짓이면 캡처를 시작하지 않고 `permission_denied`.
#[test]
fn d2_008_smoke_without_permission_never_starts_the_capture() {
    let run = smoke(false, None, 0, 0, 3);
    assert_eq!(run.result, CaptureSmokeResult::permission_denied());
    assert!(run.capture_calls.is_empty());
    assert!(run.encoder_configs.is_empty());
}

/// 리스너와 같은 경로로 인코딩해 보낸 프레임을 세고, 1200바이트 조각 수·바이트를 더한다. 끝에서
/// 정지를 기다린다. 인코더 설정은 1280×720 30fps 4 Mbps.
#[test]
fn d2_008_smoke_counts_sent_frames_and_datagrams() {
    let run = smoke(true, None, 4, 2_500, 3);
    assert_eq!(
        run.result,
        CaptureSmokeResult {
            datagram_count: 4 * 3,
            encoded_bytes: 4 * 2_500,
            error_code: None,
            frame_count: 4,
            result: "captured".into(),
        }
    );
    assert_eq!(run.waited, Some(Duration::from_secs(3)));
    assert_eq!(run.capture_calls, ["start", "stop_and_wait"]);
    assert_eq!(run.encoder_configs, [smoke_encoder_config()]);
}

/// 첫 90장까지만 센다(Swift frameLimit 90).
#[test]
fn d2_008_smoke_counts_at_most_ninety_frames() {
    let run = smoke(true, None, 120, 10, 1);
    assert_eq!(run.result.frame_count, 90);
    assert_eq!(run.result.encoded_bytes, 900);
    assert_eq!(run.result.datagram_count, 90);
}

#[test]
fn d2_008_smoke_without_frames_is_no_frames() {
    assert_eq!(
        smoke(true, None, 0, 10, 1).result,
        CaptureSmokeResult::no_frames()
    );
}

/// 시작 실패: 권한 거부 코드면 `permission_denied`, 그 밖은 `failed` + 문구.
#[test]
fn d2_008_smoke_start_errors_map_to_results() {
    let denied = smoke(
        true,
        Some(CaptureStartError {
            message: "Screen recording permission denied.".into(),
            code: Some(ErrorCode::ScreenRecordingPermissionDenied),
        }),
        0,
        0,
        3,
    );
    assert_eq!(denied.result, CaptureSmokeResult::permission_denied());
    assert_eq!(denied.waited, None);
    let failed = smoke(
        true,
        Some(CaptureStartError {
            message: "No display available for capture.".into(),
            code: None,
        }),
        0,
        0,
        3,
    );
    assert_eq!(
        failed.result,
        CaptureSmokeResult::failed("No display available for capture.")
    );
}

// MARK: - 모니터 전환·재조준 뒤 실제 파이프라인 재시작

struct FlowRig {
    session: HostSession,
    recorder: beamlink_host::testing::Recorder,
    media: beamlink_host::testing::MediaRecorder,
    executor: Arc<ManualEncodeExecutor>,
    _dir: TempDir,
}

impl FlowRig {
    fn streaming() -> Self {
        let dir = TempDir::new("s2d-flow");
        let mut host = RecordingHost::new(WALL_START_US, ScriptedRandom::new(0..=255));
        let (media, executor) = host.use_flow_video();
        let mut session =
            HostSession::new(open_config(dir.file("trusted_devices.json")), host.services);
        session.note_client_connected(Some("127.0.0.1:50000".into()));
        session.handle(start_video(Some(SESSION)));
        session.run_deferred();
        let rig = Self {
            session,
            recorder: host.recorder,
            media,
            executor,
            _dir: dir,
        };
        rig.media.deliver(1_000).expect("capture running");
        rig.executor.run_pending();
        rig.recorder.take_sent();
        rig
    }

    fn assert_restarted_cleanly(&self) {
        assert_eq!(self.media.capture_starts(), 2);
        // 옛 캡처가 늦게 낸 화면은 버리고, 새 캡처의 첫 화면은 IDR 이다.
        self.media.deliver_from(0, 900, 2_000);
        self.executor.run_pending();
        let before = self.media.sent_frames().len();
        self.media.deliver(3_000).expect("new capture running");
        self.executor.run_pending();
        let sent = self.media.sent_frames();
        assert_eq!(sent.len(), before + 1, "stale frame dropped");
        let last = sent.last().unwrap();
        assert_ne!(last.frame_id, 900);
        assert_eq!(last.flags.0 & 0x1, 0x1, "first frame after restart is IDR");
    }
}

/// MONITOR_SELECT 성공 → MONITOR_SELECTED·VIDEO_CONFIG 뒤 실제 파이프라인이 정지를 기다리고
/// 다시 시작한다(`main.swift:3309-3323`).
#[test]
fn d2_037_monitor_switch_restarts_the_real_pipeline() {
    let mut rig = FlowRig::streaming();
    rig.recorder
        .push_router_follow_up(RouterFollowUp::MonitorSelected {
            monitor_id: "2".into(),
        });
    rig.session.handle(ControlMessage {
        monitor_id: Some("2".into()),
        ..ControlMessage::new(T::MonitorSelect)
    });
    rig.session.run_deferred();
    let types: Vec<T> = rig
        .recorder
        .take_sent()
        .iter()
        .map(|message| message.message_type)
        .collect();
    assert_eq!(types[..2], [T::MonitorSelected, T::VideoConfig]);
    rig.assert_restarted_cleanly();
}

/// 가상 디스플레이가 바뀌어 대상이 옮겨지면 실제 파이프라인이 재시작한다(`main.swift:2112-2145`).
#[test]
fn d2_038_virtual_display_retarget_restarts_the_real_pipeline() {
    let mut rig = FlowRig::streaming();
    rig.recorder.set_virtual_retarget(Some(7));
    rig.session.virtual_displays_changed(&[7]);
    rig.assert_restarted_cleanly();
    assert_eq!(rig.recorder.take_sent()[0].monitor_id.as_deref(), Some("7"));
}
