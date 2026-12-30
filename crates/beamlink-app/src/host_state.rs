//! 메인 창이 읽는 호스트 상태(U6 의 컨트롤러 스텁).
//!
//! Swift `HostController` 의 `@Published` 값 중 화면이 쓰는 것만 모았다. 값을 채우는 쪽(Host CLI
//! IPC·TrustStore·웹 접근)은 컨트롤러가 채운다 — 그 전까지는 리스너 꺼짐·기기 없음 상태다(U2 골든과
//! 같은 상태). 포맷 함수는 Swift 와 같은 문자열을 낸다.

use std::time::SystemTime;

use gpui::Global;

/// 로그 레벨(`LogLevel` 원시값 그대로).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
    Debug,
    Success,
}

impl LogLevel {
    pub const ALL: [Self; 5] = [
        Self::Info,
        Self::Warning,
        Self::Error,
        Self::Debug,
        Self::Success,
    ];

    pub fn raw(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Error => "ERROR",
            Self::Debug => "DEBUG",
            Self::Success => "OK",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub id: u64,
    /// 로컬 시각 `HH:mm:ss.SSS`(Swift `formattedTime`).
    pub time: String,
    pub level: LogLevel,
    pub message: String,
}

impl LogEntry {
    /// 클릭 복사 문자열(Swift `copyLogEntry`).
    pub fn copy_text(&self) -> String {
        format!("[{}] {} {}", self.time, self.level.raw(), self.message)
    }
}

/// 입력 지연 통계(Swift `InputLatencyStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LatencyStats {
    pub count: u64,
    pub average_ms: f64,
    pub p95_ms: f64,
}

impl LatencyStats {
    pub fn summary(&self) -> String {
        if self.count == 0 {
            return "No input latency samples".into();
        }
        format!(
            "avg {:.1} ms · p95 {:.1} ms · n={}",
            self.average_ms, self.p95_ms, self.count
        )
    }

    /// 점 색 구간: <50 좋음, <100 보통, 그 외 느림.
    pub fn grade(&self) -> Option<LatencyGrade> {
        let grade = if self.average_ms < 50.0 {
            LatencyGrade::Good
        } else if self.average_ms < 100.0 {
            LatencyGrade::Noticeable
        } else {
            LatencyGrade::Slow
        };
        (self.count > 0).then_some(grade)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyGrade {
    Good,
    Noticeable,
    Slow,
}

#[derive(Debug, Clone)]
pub struct TrustedDevice {
    pub id: String,
    pub name: String,
    pub blocked: bool,
    /// 워크스페이스에 접근한 Mac 클라이언트(신뢰 파일 `kind:"mac"`).
    pub is_mac: bool,
    pub last_connected: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct WebBrowser {
    pub id: String,
    pub name: String,
    pub last_seen: Option<SystemTime>,
    pub last_address: Option<String>,
}

/// 메인 창 상태. gpui Global — 바뀌면 `cx.set_global`/`global_mut` 로 알린다.
#[derive(Debug, Clone)]
pub struct HostState {
    pub host_name: String,
    pub host_address: String,
    pub port: u16,
    pub is_listening: bool,
    /// CLI 인증서 지문. 비면 QR 을 만들지 않는다(Swift `refreshPairingQRCode` guard).
    pub fingerprint: String,
    /// 페어링 연결 정보 JSON(`qr::payload`, 1회용 비밀 없음). "Copy Pairing Code"·CLI 상태가 이 값을 쓴다. 비면
    /// 카드 대신 안내문.
    pub pairing_payload: String,
    /// 화면 QR 그림에만 쓰는 JSON — `pairing_payload` 에 1회용 페어링 비밀을 더한 것. 비밀은 화면 밖(클립보드·
    /// 상태 출력)으로 내보내지 않는다.
    pub pairing_qr_payload: String,
    pub connection_active: bool,
    pub connected_device_id: Option<String>,
    /// 라이브 품질 라벨(`1080p30 HEVC`), 없으면 설정 화질 표시명을 쓴다.
    pub live_quality: Option<String>,
    pub video_fps: f64,
    pub video_bitrate_bps: u64,
    pub audio_bitrate_bps: u64,
    pub round_trip_ms: f64,
    pub packet_loss_percent: f64,
    pub datagram_count: u64,
    pub control_message_count: u64,
    pub client_jitter_ms: Option<f64>,
    pub client_rendered_fps: Option<f64>,
    pub client_received_fps: Option<f64>,
    pub client_dropped_frames: Option<u64>,
    pub client_decode_ms: Option<f64>,
    pub client_render_ms: Option<f64>,
    pub host_cpu_percent: f64,
    pub host_mem_mb: f64,
    pub latency: LatencyStats,
    pub logs: Vec<LogEntry>,
    pub devices: Vec<TrustedDevice>,
    pub alerts_registered: Vec<String>,
    pub web_enabled: bool,
    pub browsers: Vec<WebBrowser>,
    pub connected_browser_ids: Vec<String>,
    /// Swift `errorMessage` — Start 사전 검사·CLI 돌연 종료 문구.
    pub error_message: Option<String>,
}

impl Global for HostState {}

impl HostState {
    pub fn new(host_name: String, port: u16) -> Self {
        Self {
            host_name,
            host_address: String::new(),
            port,
            is_listening: false,
            fingerprint: String::new(),
            pairing_payload: String::new(),
            pairing_qr_payload: String::new(),
            connection_active: false,
            connected_device_id: None,
            live_quality: None,
            video_fps: 0.0,
            video_bitrate_bps: 0,
            audio_bitrate_bps: 0,
            round_trip_ms: 0.0,
            packet_loss_percent: 0.0,
            datagram_count: 0,
            control_message_count: 0,
            client_jitter_ms: None,
            client_rendered_fps: None,
            client_received_fps: None,
            client_dropped_frames: None,
            client_decode_ms: None,
            client_render_ms: None,
            host_cpu_percent: 0.0,
            host_mem_mb: 0.0,
            latency: LatencyStats::default(),
            logs: Vec::new(),
            devices: Vec::new(),
            alerts_registered: Vec::new(),
            web_enabled: false,
            browsers: Vec::new(),
            connected_browser_ids: Vec::new(),
            error_message: None,
        }
    }

    /// Swift `resetSessionState` — 필드 전수 동일.
    pub fn reset_session(&mut self) {
        self.connection_active = false;
        self.control_message_count = 0;
        self.datagram_count = 0;
        self.video_fps = 0.0;
        self.video_bitrate_bps = 0;
        self.audio_bitrate_bps = 0;
        self.round_trip_ms = 0.0;
        self.packet_loss_percent = 0.0;
        self.client_jitter_ms = None;
        self.client_dropped_frames = None;
        self.client_decode_ms = None;
        self.client_render_ms = None;
        self.client_rendered_fps = None;
        self.client_received_fps = None;
        self.live_quality = None;
        self.host_cpu_percent = 0.0;
        self.host_mem_mb = 0.0;
        self.latency = LatencyStats::default();
    }

    /// StatusCard 부제.
    pub fn address_line(&self) -> String {
        if self.host_address.is_empty() {
            format!("{} · :{}", self.host_name, self.port)
        } else {
            format!("{} · {}:{}", self.host_name, self.host_address, self.port)
        }
    }

    /// 연결 페이지 "Frame rate (shown / received)".
    pub fn client_fps_text(&self) -> String {
        if self.client_rendered_fps.is_none() && self.client_received_fps.is_none() {
            return "—".into();
        }
        let part =
            |v: Option<f64>| v.map_or_else(|| "—".to_string(), |v| format!("{}", v.round() as i64));
        format!(
            "{} / {} fps",
            part(self.client_rendered_fps),
            part(self.client_received_fps)
        )
    }
}

/// `StatsFormat.bitrate`.
pub fn bitrate(bps: u64) -> String {
    if bps >= 1_000_000 {
        format!("{:.1} Mbps", bps as f64 / 1_000_000.0)
    } else if bps >= 1_000 {
        format!("{:.0} Kbps", bps as f64 / 1_000.0)
    } else {
        format!("{bps} bps")
    }
}

/// `StatsFormat.milliseconds`.
pub fn milliseconds(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.0} ms"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_unit_boundaries() {
        assert_eq!(bitrate(999), "999 bps");
        assert_eq!(bitrate(1_000), "1 Kbps");
        assert_eq!(bitrate(999_999), "1000 Kbps");
        assert_eq!(bitrate(1_000_000), "1.0 Mbps");
        assert_eq!(bitrate(12_345_678), "12.3 Mbps");
    }

    #[test]
    fn milliseconds_dash_when_missing() {
        assert_eq!(milliseconds(None), "—");
        assert_eq!(milliseconds(Some(12.4)), "12 ms");
    }

    #[test]
    fn latency_summary_and_grade_boundaries() {
        assert_eq!(
            LatencyStats::default().summary(),
            "No input latency samples"
        );
        assert_eq!(LatencyStats::default().grade(), None);
        let s = |avg| LatencyStats {
            count: 3,
            average_ms: avg,
            p95_ms: 80.25,
        };
        assert_eq!(s(12.34).summary(), "avg 12.3 ms · p95 80.2 ms · n=3");
        assert_eq!(s(49.9).grade(), Some(LatencyGrade::Good));
        assert_eq!(s(50.0).grade(), Some(LatencyGrade::Noticeable));
        assert_eq!(s(99.9).grade(), Some(LatencyGrade::Noticeable));
        assert_eq!(s(100.0).grade(), Some(LatencyGrade::Slow));
    }

    #[test]
    fn address_line_and_fps_text() {
        let mut state = HostState::new("Mac".into(), 8484);
        assert_eq!(state.address_line(), "Mac · :8484");
        state.host_address = "192.168.0.2".into();
        assert_eq!(state.address_line(), "Mac · 192.168.0.2:8484");
        assert_eq!(state.client_fps_text(), "—");
        state.client_received_fps = Some(59.6);
        assert_eq!(state.client_fps_text(), "— / 60 fps");
    }

    #[test]
    fn log_copy_text() {
        let entry = LogEntry {
            id: 1,
            time: "12:00:00.123".into(),
            level: LogLevel::Warning,
            message: "hi".into(),
        };
        assert_eq!(entry.copy_text(), "[12:00:00.123] WARN hi");
    }
}
