//! [`HostEvent`] → stdout 한 줄(Swift 가 같은 시점에 `log`·`printRawEvent` 로 찍던 줄).
//!
//! 이름·필드·순서는 `Sources/BeamLinkHost/main.swift` 의 해당 호출을 대조한 것만 옮겼다:
//! 연결 수락(3803-3809), 종료(3814), 페어링 요청(2459-2464)·결과(2528-2554), 인증
//! (2357-2360·2406-2407), DISCONNECT(779-786), Host 주도 끊기(3045), 영상 스트림 시작
//! 실패(3741-3745), 경고(`level`·`message`), W6 로그, `beamlink_stats`(3098-3133 — 골든
//! `host_s2d_v1.txt`), 품질 변경(2649-2657), 오디오 선호(2174-2176), 프라이버시 요청
//! (2199-2201), 입력 주입 차단(`InputInjector.swift:234`).
//!
//! 줄을 내지 않는 것: Swift 에 없는 `PairingAbandoned`(Swift 에는 같은 시점의 줄이 없다 —
//! 승인 대기를 새 연결이 덮으면 Swift 는 아무것도 찍지 않았다).

use beamlink_protocol::Uuid;

use crate::HostEvent;
use crate::diag::{LogOutput, VerboseState, json_string, raw_event_line};
use crate::seams::HostEventSink;
use crate::stats::StatsSnapshot;

/// Swift `formatStatNumber`(`String(format: "%.2f")`). 유한값은 Rust `{:.2}` 와 같고
/// (골든 `rounding_ties`), NaN 만 C 처럼 `nan` 이다.
pub fn format_stat_number(value: f64) -> String {
    if value.is_nan() {
        if value.is_sign_negative() {
            "-nan".into()
        } else {
            "nan".into()
        }
    } else {
        format!("{value:.2}")
    }
}

fn optional_stat<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "null".into(), |value| value.to_string())
}

fn optional_stat_number(value: Option<f64>) -> String {
    value.map_or_else(|| "null".into(), format_stat_number)
}

/// `beamlink_stats` 한 줄(Swift `emitStats` 의 `printRawEvent`, 필드 순서 그대로).
pub fn stats_line(snapshot: &StatsSnapshot) -> String {
    let quality = &snapshot.quality;
    let quality_json = format!(
        "{{\"codec\":{},\"width\":{},\"height\":{},\"fps\":{},\"bitrateBps\":{}}}",
        json_string(quality.codec.as_str()),
        quality.width,
        quality.height,
        quality.frames_per_second,
        quality.target_bitrate_bps,
    );
    let client = &snapshot.client;
    raw_event_line(
        "beamlink_stats",
        &[
            ("fps", format_stat_number(snapshot.fps)),
            ("videoBitrateBps", snapshot.video_bitrate_bps.to_string()),
            ("audioBitrateBps", snapshot.audio_bitrate_bps.to_string()),
            ("datagramsSent", snapshot.datagrams_sent.to_string()),
            (
                "datagramsOutstanding",
                snapshot.datagrams_outstanding.to_string(),
            ),
            ("droppedFrames", snapshot.dropped_frames.to_string()),
            ("frameAck", snapshot.frame_ack.to_string()),
            ("frameWindow", snapshot.frame_window.to_string()),
            ("framesInFlight", snapshot.frames_in_flight.to_string()),
            (
                "frameAckMinRttMs",
                optional_stat_number(snapshot.frame_ack_min_rtt_ms),
            ),
            (
                "frameAckSrttMs",
                optional_stat_number(snapshot.frame_ack_srtt_ms),
            ),
            ("flowBitrateBps", optional_stat(snapshot.flow_bitrate_bps)),
            ("controlMessages", snapshot.control_messages.to_string()),
            (
                "inputLatencyAvgMs",
                format_stat_number(snapshot.input_latency_avg_ms),
            ),
            (
                "inputLatencyP95Ms",
                format_stat_number(snapshot.input_latency_p95_ms),
            ),
            (
                "inputLatencyCount",
                snapshot.input_latency_count.to_string(),
            ),
            ("rttMs", format_stat_number(snapshot.rtt_ms)),
            ("lossPct", format_stat_number(snapshot.loss_pct)),
            ("jitterMs", optional_stat(client.jitter_ms)),
            ("clientDroppedFrames", optional_stat(client.dropped_frames)),
            ("clientDecodeMs", optional_stat(client.decode_latency_ms)),
            ("clientRenderMs", optional_stat(client.render_latency_ms)),
            (
                "clientRenderedFps",
                optional_stat_number(client.rendered_fps),
            ),
            (
                "clientReceivedFps",
                optional_stat_number(client.received_fps),
            ),
            (
                "hostCpuPercent",
                format_stat_number(snapshot.host.cpu_percent),
            ),
            ("hostMemMB", format_stat_number(snapshot.host.memory_mb)),
            ("quality", quality_json),
        ],
    )
}

fn flag(value: bool) -> String {
    if value { "true" } else { "false" }.into()
}

/// Swift `uuidString`(대문자 하이픈).
pub(crate) fn uuid_string(value: &Uuid) -> String {
    value.hyphenated().to_string().to_uppercase()
}

/// stdout 으로 내는 [`HostEventSink`].
pub struct StdoutEventSink {
    output: LogOutput,
    verbose: VerboseState,
    listen_port: i64,
}

impl StdoutEventSink {
    pub fn new(output: LogOutput, verbose: VerboseState, listen_port: i64) -> Self {
        Self {
            output,
            verbose,
            listen_port,
        }
    }
}

impl HostEventSink for StdoutEventSink {
    fn emit(&mut self, event: HostEvent) {
        let out = &self.output;
        match event {
            HostEvent::ConnectionAccepted { remote_address } => out.log(
                "beamlink_real_msquic_connection_accepted",
                vec![
                    ("listen_port", self.listen_port.to_string()),
                    ("remote_address", remote_address.unwrap_or_default()),
                    ("device_name", String::new()),
                    ("tls_handshake", "complete".into()),
                ],
            ),
            HostEvent::QuicShutdown { reason } => {
                out.log("beamlink_quic_shutdown", vec![("reason", reason)])
            }
            HostEvent::ConnectionPeers { others } => out.line(&format!(
                "{{\"event\":\"beamlink_connection_peers\",\"others\":{others}}}"
            )),
            HostEvent::PairingRequest {
                request_id,
                device_name,
                fingerprint,
            } => out.raw(
                "beamlink_pairing_request",
                &[
                    ("requestId", json_string(&request_id)),
                    ("deviceName", json_string(&device_name)),
                    ("fingerprint", json_string(&fingerprint)),
                ],
            ),
            HostEvent::PairingResult {
                device_name,
                approved,
                reason,
                device_id,
                fingerprint,
                token_hash,
            } => {
                if approved {
                    out.log(
                        "beamlink_real_msquic_pairing_accepted",
                        vec![("device_name", device_name.clone())],
                    );
                    out.raw(
                        "beamlink_pairing_result",
                        &[
                            ("deviceName", json_string(&device_name)),
                            ("approved", "true".into()),
                            ("reason", json_string(&reason)),
                            ("deviceId", json_string(&device_id.unwrap_or_default())),
                            ("fingerprint", json_string(&fingerprint.unwrap_or_default())),
                            ("tokenHash", json_string(&token_hash.unwrap_or_default())),
                        ],
                    );
                } else {
                    out.raw(
                        "beamlink_pairing_result",
                        &[
                            ("deviceName", json_string(&device_name)),
                            ("approved", "false".into()),
                            ("reason", json_string(&reason)),
                        ],
                    );
                }
            }
            HostEvent::DeviceAuthenticated {
                device_id,
                device_name,
            } => out.raw(
                "beamlink_device_authenticated",
                &[
                    ("deviceId", json_string(&device_id)),
                    ("deviceName", json_string(&device_name)),
                ],
            ),
            HostEvent::DeviceAuthFailed { reason } => {
                out.log(
                    "beamlink_device_auth_rejected",
                    vec![("reason", reason.clone())],
                );
                out.raw(
                    "beamlink_device_auth_failed",
                    &[("reason", json_string(&reason))],
                );
            }
            HostEvent::ClientDisconnected { session_id, reason } => {
                let session_id = session_id.as_ref().map(uuid_string).unwrap_or_default();
                let reason = reason.unwrap_or_default();
                out.log(
                    "beamlink_real_msquic_client_disconnected",
                    vec![
                        ("session_id", session_id.clone()),
                        ("reason", reason.clone()),
                    ],
                );
                out.raw(
                    "beamlink_client_disconnected",
                    &[
                        ("session_id", json_string(&session_id)),
                        ("reason", json_string(&reason)),
                    ],
                );
            }
            HostEvent::HostDisconnectedClient { reason } => {
                out.log("beamlink_client_disconnected", vec![("reason", reason)])
            }
            HostEvent::VideoStreamStartFailed {
                session_id,
                message,
                code,
            } => out.log(
                "beamlink_real_msquic_video_stream_start_failed",
                vec![
                    ("session_id", uuid_string(&session_id)),
                    ("message", message),
                    (
                        "error_code",
                        code.map(|code| code.as_str().to_string())
                            .unwrap_or_default(),
                    ),
                ],
            ),
            HostEvent::Warning { event, message } => out.log(
                event,
                vec![("level", "warning".into()), ("message", message)],
            ),
            HostEvent::Log {
                event,
                verbose,
                fields,
            } => {
                if !verbose || self.verbose.value() {
                    out.log(event, fields);
                }
            }
            HostEvent::Stats(snapshot) => out.line(&stats_line(&snapshot)),
            HostEvent::QualityChanged {
                level,
                reason,
                config,
            } => out.log(
                "beamlink_real_msquic_quality_changed",
                vec![
                    ("level", level),
                    ("reason", reason),
                    ("width", config.width.to_string()),
                    ("height", config.height.to_string()),
                    ("fps", config.frames_per_second.to_string()),
                    ("bitrate_bps", config.target_bitrate_bps.to_string()),
                    ("codec", config.codec.as_str().to_string()),
                ],
            ),
            HostEvent::AudioPreferenceChanged { enabled } => out.log(
                "beamlink_real_msquic_audio_preference_changed",
                vec![("enabled", flag(enabled))],
            ),
            HostEvent::PrivacyModeRequested { enabled } => out.log(
                "beamlink_privacy_mode_requested",
                vec![("enabled", flag(enabled))],
            ),
            HostEvent::DisplayFitRequested { width, height } => out.log(
                "beamlink_display_fit_requested",
                vec![("width", width.to_string()), ("height", height.to_string())],
            ),
            HostEvent::ScreenSessionEnded => out.log("beamlink_screen_session_ended", Vec::new()),
            // Swift 는 operation 을 이스케이프 없이 끼워 넣었다 — 값은 고정 문자열뿐이다.
            HostEvent::InputInjectionBlocked { operation } => out.line(&format!(
                "{{\"event\":\"beamlink_input_injection_blocked\",\"operation\":\"{operation}\",\"reason\":\"accessibility_permission_missing\"}}"
            )),
            HostEvent::PairingAbandoned { .. } => {}
        }
    }
}
