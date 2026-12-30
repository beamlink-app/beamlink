//! stdin 줄 단위 JSON 명령 — Swift `startStdinCommandReader`
//! (`Sources/BeamLinkHost/main.swift:4041-4116`).
//!
//! 줄은 LF 로 자르고 앞뒤 공백류를 잘라 비면 건너뛴다. JSON 객체가 아니거나 `command`
//! 문자열이 없거나 모르는 명령·필드가 맞지 않는 명령은 조용히 버린다(GUI 의 잘못된 쓰기로
//! 리스너가 죽지 않게). EOF 는 부모(GUI·터미널)가 사라진 것 — 종료 신호다.

use std::io::Read;
use std::sync::mpsc::Sender;

use beamlink_protocol::{Json, parse_json};

use crate::trust::is_swift_whitespace;

/// stdin 명령.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinCommand {
    /// `count` 는 0~4 로 자른 값. `width`·`height` 가 함께 오면(폰 맞춤) 그 크기로 만든다.
    SetVirtualDisplays {
        count: i64,
        size: Option<(i64, i64)>,
    },
    SetVideoConfig {
        codec: String,
        width: i64,
        height: i64,
        fps: i64,
        bitrate_bps: i64,
    },
    SetVerbose {
        enabled: bool,
    },
    PairingRespond {
        request_id: String,
        approve: bool,
    },
    /// GUI QR 의 1회용 비밀 해시(SHA-256 소문자 hex 64자)와 수명. 새 offer 가 옛 것을 대체한다.
    PairingOffer {
        secret_hash: String,
        lifetime_ms: u64,
    },
    ReloadCertificate,
    /// `reason` 이 없거나 문자열이 아니면 `host_requested`.
    DisconnectClient {
        reason: String,
    },
    /// `reason` 이 없거나 문자열이 아니면 `device_revoked`.
    RevokeDevice {
        device_id: String,
        reason: String,
    },
    /// 부모 앱이 `beamlink_app_call` 에 답했다 — 응답 봉투 원문(원격 머신 3단계 C).
    AppCallReply {
        call_id: String,
        envelope: String,
    },
    /// 이 Mac 의 웹 접속 주소(빈 목록이면 꺼짐). `host.capabilities` 로 폰에 알린다.
    SetWebUrls {
        urls: Vec<String>,
    },
}

/// `pairingOffer` 의 `ttlMs` 가 없을 때 수명(10분)과 받는 범위(1초~1시간).
pub const PAIRING_OFFER_DEFAULT_MS: u64 = 10 * 60 * 1000;
const PAIRING_OFFER_MAX_MS: u64 = 60 * 60 * 1000;

/// SHA-256 소문자 hex 64자만.
fn secret_hash_field(json: &Json) -> Option<String> {
    let hash = string_field(json, "secretHash")?;
    (hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| hash.to_string())
}

/// `setWebUrls` 가 받는 주소 수·길이 상한.
const MAX_WEB_URLS: usize = 8;
const MAX_WEB_URL_BYTES: usize = 256;

/// `http(s)://` 로 시작하고 공백·제어 문자가 없는 짧은 주소만 남긴다. 배열이 아니면 None.
fn web_urls_field(json: &Json) -> Option<Vec<String>> {
    let Json::Array(items) = json.get("urls")? else {
        return None;
    };
    Some(
        items
            .iter()
            .filter_map(Json::as_str)
            .filter(|url| {
                (url.starts_with("http://") || url.starts_with("https://"))
                    && url.len() <= MAX_WEB_URL_BYTES
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control())
            })
            .take(MAX_WEB_URLS)
            .map(str::to_string)
            .collect(),
    )
}

/// 리더가 폴 루프에 넘기는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinEvent {
    Command(StdinCommand),
    /// EOF(또는 읽기 오류).
    Closed,
}

/// Swift `json["…"] as? Int` 를 정수 JSON 숫자로 좁힌 것.
fn int_field(json: &Json, key: &str) -> Option<i64> {
    i64::try_from(json.get(key)?.integer()?).ok()
}

fn bool_field(json: &Json, key: &str) -> Option<bool> {
    match json.get(key)? {
        Json::Bool(value) => Some(*value),
        _ => None,
    }
}

fn string_field<'a>(json: &'a Json, key: &str) -> Option<&'a str> {
    json.get(key)?.as_str()
}

/*
 * 변경 전 정책 - stdin 명령은 화면·페어링·인증서·연결 관리 8가지였다.
 * 변경 후 정책 - `appCallReply {callId, ok, data | code, message}` 를 더한다(형식이 틀리면 다른 명령처럼 버린다).
 * 변경 이유 - 원격 머신 3단계 C: 부모 앱이 `beamlink_app_call` 에 답하는 길.
 * 영향 범위 - 새 명령 이름만. 기존 명령의 해석은 그대로.
 *
 * 변경 전 정책 - 웹 접속 주소는 부모 앱만 알았다.
 * 변경 후 정책 - `setWebUrls {urls: [..]}` 를 더한다. `urls` 가 배열이 아니면 버리고, 배열 안의 맞지 않는
 *   항목(http(s) 아님·공백·너무 김)은 빼고 최대 8개만 받는다. 빈 배열은 "꺼짐".
 * 변경 이유 - 폰 앱 기기 관리에서 Mac 의 웹 접속 주소를 보이게.
 * 영향 범위 - 새 명령 이름만.
 *
 * 변경 전 정책 - 페어링 쪽 stdin 명령은 승인 응답(`pairingRespond`)뿐이었다.
 * 변경 후 정책 - `pairingOffer {secretHash, ttlMs?}` 를 더한다. `secretHash` 가 소문자 hex 64자가 아니면 버리고,
 *   `ttlMs` 는 1초~1시간으로 자르며 없거나 정수가 아니면 10분.
 * 변경 이유 - GUI 가 QR 에 실은 1회용 비밀을 Host 가 확인하게(원문 대신 해시만 넘긴다).
 * 영향 범위 - 새 명령 이름만.
 */
/// 한 줄(LF 제외)을 명령으로. 버릴 줄이면 None.
pub fn parse_command_line(line: &[u8]) -> Option<StdinCommand> {
    let text = std::str::from_utf8(line).ok()?;
    let text = text.trim_matches(is_swift_whitespace);
    if text.is_empty() {
        return None;
    }
    let json = parse_json(text.as_bytes()).ok()?;
    if !matches!(json, Json::Object(_)) {
        return None;
    }
    let command = string_field(&json, "command")?;
    match command {
        "setVirtualDisplays" => Some(StdinCommand::SetVirtualDisplays {
            count: int_field(&json, "count")?.clamp(0, 4),
            // 둘 다 있고 화면으로 말이 되는 크기만(짝수 화소·한 변 320~4096). 아니면 모니터 크기.
            size: match (int_field(&json, "width"), int_field(&json, "height")) {
                (Some(w), Some(h))
                    if (320..=4096).contains(&w)
                        && (320..=4096).contains(&h)
                        && w % 2 == 0
                        && h % 2 == 0 =>
                {
                    Some((w, h))
                }
                _ => None,
            },
        }),
        "setVideoConfig" => Some(StdinCommand::SetVideoConfig {
            codec: string_field(&json, "codec")?.to_string(),
            width: int_field(&json, "width")?,
            height: int_field(&json, "height")?,
            fps: int_field(&json, "fps")?,
            bitrate_bps: int_field(&json, "bitrateBps")?,
        }),
        "setVerbose" => Some(StdinCommand::SetVerbose {
            enabled: bool_field(&json, "enabled")?,
        }),
        "pairingRespond" => Some(StdinCommand::PairingRespond {
            request_id: string_field(&json, "requestId")?.to_string(),
            approve: bool_field(&json, "approve")?,
        }),
        "pairingOffer" => Some(StdinCommand::PairingOffer {
            secret_hash: secret_hash_field(&json)?,
            lifetime_ms: int_field(&json, "ttlMs")
                .and_then(|ms| u64::try_from(ms).ok())
                .unwrap_or(PAIRING_OFFER_DEFAULT_MS)
                .clamp(1_000, PAIRING_OFFER_MAX_MS),
        }),
        "reloadCertificate" => Some(StdinCommand::ReloadCertificate),
        "disconnectClient" => Some(StdinCommand::DisconnectClient {
            reason: string_field(&json, "reason")
                .unwrap_or("host_requested")
                .to_string(),
        }),
        "revokeDevice" => {
            let device_id = string_field(&json, "deviceId")?;
            if device_id.is_empty() {
                return None;
            }
            Some(StdinCommand::RevokeDevice {
                device_id: device_id.to_string(),
                reason: string_field(&json, "reason")
                    .unwrap_or("device_revoked")
                    .to_string(),
            })
        }
        crate::terminal::app_call::APP_CALL_REPLY_COMMAND => {
            let (call_id, envelope) = crate::terminal::app_call::reply_from_command(&json)?;
            Some(StdinCommand::AppCallReply { call_id, envelope })
        }
        "setWebUrls" => Some(StdinCommand::SetWebUrls {
            urls: web_urls_field(&json)?,
        }),
        _ => None,
    }
}

/// LF 로 끊어 명령을 꺼내는 버퍼(덜 온 줄은 남겨 둔다).
#[derive(Debug, Default)]
pub struct CommandBuffer {
    pending: Vec<u8>,
}

impl CommandBuffer {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<StdinCommand> {
        self.pending.extend_from_slice(bytes);
        let mut commands = Vec::new();
        while let Some(newline) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=newline).collect();
            if let Some(command) = parse_command_line(&line[..line.len() - 1]) {
                commands.push(command);
            }
        }
        commands
    }
}

/// `input` 을 끝까지 읽으며 명령을 `events` 로 보낸다. EOF·읽기 오류면 `Closed` 를 한 번
/// 보내고 끝난다. 받는 쪽이 사라졌으면 그냥 끝난다.
pub fn read_commands(mut input: impl Read, events: Sender<StdinEvent>) {
    let mut buffer = CommandBuffer::default();
    let mut chunk = [0u8; 4096];
    loop {
        match input.read(&mut chunk) {
            Ok(0) | Err(_) => {
                let _ = events.send(StdinEvent::Closed);
                return;
            }
            Ok(count) => {
                for command in buffer.push(&chunk[..count]) {
                    if events.send(StdinEvent::Command(command)).is_err() {
                        return;
                    }
                }
            }
        }
    }
}
