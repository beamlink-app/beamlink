//! 통합 테스트 공용 도우미. 신뢰 파일은 OS 임시 폴더 아래 테스트마다 새로 만든
//! 폴더에만 쓴다(실제 `~/Library/Application Support/BeamLink` 는 읽지 않는다).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use beamlink_host::testing::{Recorder, RecordingHost, ScriptedRandom, open_config};
use beamlink_host::{HostEvent, HostSession, HostSessionConfig, ManualClock, SharedPairingInbox};
use beamlink_protocol::{ControlMessage, ControlMessageType as T, Uuid};

pub const SESSION: Uuid = Uuid::from_u128(0x00112233_4455_6677_8899_AABBCCDDEEFF);
pub const DEVICE: Uuid = Uuid::from_u128(0xAABBCCDD_1122_3344_5566_778899AABBCC);
/// 고정 벽시계 시작값(µs).
pub const WALL_START_US: u64 = 1_700_000_000_000_000;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// 지워지는 임시 폴더.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "beamlink-host-test-{label}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.file(name);
        std::fs::write(&path, contents).expect("write temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 기록 fake 로 조립한 세션과 손잡이.
pub struct Rig {
    pub session: HostSession,
    pub recorder: Recorder,
    pub clock: ManualClock,
    pub inbox: SharedPairingInbox,
    pub dir: TempDir,
}

impl Rig {
    /// 게이트 끔(도구·스모크 CLI 모드).
    pub fn open() -> Self {
        Self::with(|_| {}, ScriptedRandom::new(0..=255))
    }

    /// `--require-pairing-approval` 모드. 신뢰 파일은 처음엔 없다.
    pub fn gated() -> Self {
        Self::with(
            |config| config.require_pairing_approval = true,
            ScriptedRandom::new(0..=255),
        )
    }

    pub fn with(edit: impl FnOnce(&mut HostSessionConfig), random: ScriptedRandom) -> Self {
        let dir = TempDir::new("rig");
        let mut config = open_config(dir.file("trusted_devices.json"));
        edit(&mut config);
        let host = RecordingHost::new(WALL_START_US, random);
        let session = HostSession::new(config, host.services);
        Self {
            session,
            recorder: host.recorder,
            clock: host.clock,
            inbox: host.inbox,
            dir,
        }
    }

    pub fn trust_file(&self) -> PathBuf {
        self.dir.file("trusted_devices.json")
    }

    pub fn write_trust(&self, json: &str) {
        std::fs::write(self.trust_file(), json).expect("write trust file");
    }

    /// 새 연결 수락 후 기록을 비운다.
    pub fn connect(&mut self) {
        self.session
            .note_client_connected(Some("127.0.0.1:50000".into()));
        self.recorder.clear_calls();
        self.recorder.take_events();
        self.recorder.take_sent();
    }

    /// 드라이버처럼: 처리 + 미룬 일 실행.
    pub fn feed(&mut self, message: ControlMessage) {
        self.session.handle(message);
        self.session.run_deferred();
    }

    pub fn advance(&mut self, by: std::time::Duration) {
        self.clock.advance(by);
        self.session.tick();
    }

    pub fn sent_types(&self) -> Vec<&'static str> {
        self.recorder
            .sent()
            .iter()
            .map(|message| message.message_type.as_str())
            .collect()
    }

    pub fn events(&self) -> Vec<HostEvent> {
        self.recorder.events()
    }
}

pub fn hello() -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        client_name: Some("Galaxy S25".into()),
        supports_datagram: Some(true),
        ..ControlMessage::new(T::Hello)
    }
}

pub fn pairing_request(fingerprint: &str) -> ControlMessage {
    ControlMessage {
        device_name: Some("Galaxy S25".into()),
        device_id: Some(DEVICE),
        public_key_fingerprint: Some(fingerprint.into()),
        ..ControlMessage::new(T::PairingRequest)
    }
}

pub fn device_auth(token: &str) -> ControlMessage {
    ControlMessage {
        auth_token: Some(token.into()),
        ..ControlMessage::new(T::DeviceAuth)
    }
}

pub fn ping(sequence: u64) -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        timestamp_us: Some(1_000 + sequence),
        sequence: Some(sequence),
        ..ControlMessage::new(T::Ping)
    }
}

pub fn disconnect(lock_screen: Option<bool>, sleep_display: Option<bool>) -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        reason: Some("user".into()),
        lock_screen,
        sleep_display,
        ..ControlMessage::new(T::Disconnect)
    }
}

pub fn video_config(width: u16, height: u16, frame_ack: Option<bool>) -> ControlMessage {
    ControlMessage {
        default_width: Some(width),
        default_height: Some(height),
        default_fps: Some(60),
        target_bitrate_bps: Some(8_000_000),
        frame_ack,
        ..ControlMessage::new(T::VideoConfig)
    }
}

pub fn start_video(session_id: Option<Uuid>) -> ControlMessage {
    ControlMessage {
        session_id,
        requested_video_stream_id: Some(1),
        ..ControlMessage::new(T::StartVideo)
    }
}

pub fn telemetry(timestamp_us: Option<u64>, loss: Option<f64>) -> ControlMessage {
    ControlMessage {
        session_id: Some(SESSION),
        timestamp_us,
        rtt_ms: Some(40),
        packet_loss_percent: loss,
        ..ControlMessage::new(T::TelemetryReport)
    }
}

pub fn input(event_type: beamlink_protocol::InputEventType, timestamp_us: u64) -> ControlMessage {
    use beamlink_protocol::InputEventType as E;
    let mut message = ControlMessage {
        session_id: Some(SESSION),
        timestamp_us: Some(timestamp_us),
        event_type: Some(event_type),
        ..ControlMessage::new(T::InputEvent)
    };
    match event_type {
        E::KeyDown | E::KeyUp => {
            message.key_code = Some(36);
            message.modifier_flags = Some(0);
        }
        _ => {
            message.x = Some(0.5);
            message.y = Some(0.5);
            message.button = Some(0);
        }
    }
    message
}

pub fn terminal_request() -> ControlMessage {
    ControlMessage {
        request_id: Some(Uuid::from_u128(7)),
        terminal_payload: Some(r#"{"type":"terminal.list"}"#.into()),
        ..ControlMessage::new(T::TerminalRequest)
    }
}

/// 신뢰 파일 JSON 한 항목.
pub fn trust_entry(
    id: &str,
    name: &str,
    fingerprint: &str,
    blocked: bool,
    hash: Option<&str>,
) -> String {
    let hash = hash.map_or(String::new(), |hash| format!(r#","tokenHash":"{hash}""#));
    format!(
        r#"{{"id":"{id}","name":"{name}","fingerprint":"{fingerprint}","blocked":{blocked},"addedAt":"2026-11-30T00:00:00Z","lastConnectedAt":null{hash}}}"#
    )
}

pub fn trust_file(entries: &[String]) -> String {
    format!(r#"{{"devices":[{}]}}"#, entries.join(","))
}
