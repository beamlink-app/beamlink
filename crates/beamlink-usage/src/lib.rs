//! AI 사용량 수집 — 내장 ai-usage 기능의 순수 로직.
//!
//! 15개 제공자(Antigravity·Claude Code·Codex·Amp·Copilot·Cursor·Devin·Factory·Grok·OpenRouter·
//! OpenCode Go·Kimi·MiniMax·Z.ai·Alibaba)의 로컬 자격증명을 읽어 사용량 API 를 부르고, 결과를
//! [`Snapshot`]·[`Row`]로 만든다. 화면(팝오버·상태바)과 백그라운드 타이머는 앱이 붙이고, 이 crate 는
//! 그 둘이 함께 쓰는 판단만 갖는다:
//!
//! - 수집: [`collect`] — 허용 목록에 없는 제공자는 자격증명도 읽지 않고, 제공자마다 스레드로 병렬
//!   수집해 [`CATALOG`] 순서로 돌려준다.
//! - 표시: [`compose`]·[`select_preview`]·[`status_badge`]·[`row_display`]·[`pace`].
//! - 저장: [`cache`](status-cache.json, version 1)·[`keys`](api-keys.json, 폴더 700·파일 600).
//! - 백그라운드 한 회: [`background_tick`].
//!
//! 데이터 폴더는 `~/Library/Application Support/BeamLink/ai-usage/`다.
//!
//! # 보안
//!
//! 사용량 조회 CLI 를 제공하는 제공자(Antigravity·Codex·Copilot·OpenCode Go·Alibaba·Amp)는 해당
//! CLI 실행만으로 조회하고, CLI 가 없는 제공자는 사용자가 이 Mac 에 직접 입력한 API 키(`api-keys.json`,
//! 0600)만 사용한다. 키체인(`/usr/bin/security`)·sqlite DB·브라우저 쿠키·타 앱 자격 파일·로그인 셸은
//! 전혀 읽지 않는다. 토큰·키는 argv 에 넣지 않는다 — HTTP 는 url·header·data 를 curl `--config -`(stdin)로
//! 넘긴다. 오류 값([`http::HttpError`])과 상태 문구에는 요청 내용을 넣지 않고, 이 crate 는 로그를 남기지 않는다.
//!
//! # 동작 규칙
//!
//! - **행 라벨로 거르지 않는다.** 파서가 만든 행(Factory 의 `Standard`, Amp 의 `Free balance`, Codex 의
//!   `Reviews`, Copilot 의 `Chat`·`Completions`, MiniMax 의 `Requests` 등)은 [`compose`]가 모두 남긴다.
//! - retry-after 가 HTTP 날짜면 날짜를 끝까지 읽는다([`http::retry_after_ms`]).
//! - Claude·Kimi 자격증명 파일을 다시 쓸 때 0600 으로 쓴다.
//! - OpenRouter 키 파일은 JSON 이 아닐 때만 글자 그대로 키로 쓴다.
//! - 자격증명 후보는 순서대로 읽다가 찾으면 멈춘다 —
//!   필요 없는 키체인 접근을 하지 않는다. 같은 키체인 항목을 두 번 읽지도 않는다.
//! - `HH:MM`은 24시간 지역 시각이다.
//! - 캐시를 다시 쓸 때 알 수 없는 필드는 버린다.

#![deny(unsafe_code)]

pub mod background;
pub mod cache;
pub mod display;
pub mod fake;
pub mod http;
pub mod jsonw;
pub mod keys;
pub mod pace;
pub mod parsers;
pub mod prefs;
pub mod providers;
pub mod sys;
pub mod time;
pub mod values;

pub use background::{TickResult, background_tick};
pub use display::{RowDisplay, row_display};
pub use keys::ApiKeys;
pub use pace::{Pace, PaceStatus, pace, row_pace};
pub use prefs::{DisplayMode, Prefs};
pub use providers::collect;
pub use sys::{RealSys, RunOutput, Sys};

use beamlink_protocol::parse_json;

use crate::values::{V, clamp, non_empty};

/// 고정 문구.
pub const NO_USAGE_DATA: &str = "No usage data";
pub const UNABLE_TO_FETCH: &str = "Unable to fetch usage";
pub const API_KEY_NEEDED: &str = "API key needed";

/// 제공자 목록 항목. `accent`는 0xRRGGBB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
    pub accent: u32,
}

const fn provider_entry(id: &'static str, name: &'static str, accent: u32) -> Provider {
    Provider {
        id,
        name,
        icon: id,
        accent,
    }
}

/// 제공자 목록(화면·결과 순서).
pub const CATALOG: [Provider; 15] = [
    provider_entry("antigravity", "Antigravity", 0x4285f4),
    provider_entry("amp", "Amp", 0x00b894),
    provider_entry("claude", "Claude Code", 0xd97742),
    provider_entry("codex", "Codex", 0x2f80ed),
    provider_entry("copilot", "Copilot", 0x7c3aed),
    provider_entry("cursor", "Cursor", 0xf5c542),
    provider_entry("devin", "Devin", 0x0ea5e9),
    provider_entry("factory", "Factory", 0x00a6a6),
    provider_entry("grok", "Grok", 0xa78bfa),
    provider_entry("openrouter", "OpenRouter", 0xf97316),
    provider_entry("opencode-go", "OpenCode Go", 0xe879f9),
    provider_entry("kimi", "Kimi", 0x4f7cff),
    provider_entry("minimax", "MiniMax", 0xff6b6b),
    provider_entry("zai", "Z.ai", 0x22c55e),
    provider_entry("alibaba", "Alibaba", 0xff6a00),
];

/// id 로 목록 항목을 찾는다.
pub fn provider(id: &str) -> Option<&'static Provider> {
    CATALOG.iter().find(|entry| entry.id == id)
}

/// 제공자 id 정규화: 소문자·공백 제거, `claude_code` → `claude`.
pub fn canonical_id(value: &str) -> String {
    let normalized = value.trim().to_lowercase();
    if normalized == "claude_code" {
        "claude".to_string()
    } else {
        normalized
    }
}

/// 스냅숏 상태.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Available,
    /// 자격증명 없음·로그인 필요·데이터 없음.
    Unavailable(String),
    /// 요청 실패·429.
    Error(String),
}

impl State {
    /// 캐시의 `kind` 값.
    pub fn kind(&self) -> &'static str {
        match self {
            State::Available => "available",
            State::Unavailable(_) => "unavailable",
            State::Error(_) => "error",
        }
    }

    pub fn message(&self) -> Option<&str> {
        match self {
            State::Available => None,
            State::Unavailable(message) | State::Error(message) => Some(message),
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, State::Available)
    }
}

/// 사용량 행 하나.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub label: String,
    /// 사용률 0~100.
    pub percent: Option<f64>,
    /// 리셋 시각(epoch ms).
    pub reset_at: Option<i64>,
    pub detail: Option<String>,
    /// 창 길이(초).
    pub period_secs: Option<f64>,
}

/// 제공자 하나의 수집 결과.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// 수집 시각(epoch ms).
    pub fetched_at: i64,
    pub plan_name: Option<String>,
    pub state: State,
    pub rows: Vec<Row>,
    /// 카드에 덧붙이는 안내(토큰 갱신·429 동안 캐시 표시). 캐시에는 쓰지 않는다.
    pub refresh_message: Option<String>,
    /// 429 쿨다운 끝 시각(epoch ms). 캐시에는 쓰지 않는다.
    pub rate_limited_until: Option<i64>,
    /// API 키가 없어 "API key needed"인 경우(OpenRouter·Z.ai·MiniMax) — 화면이 키 입력 버튼을 띄운다.
    pub api_key_missing: bool,
}

impl Snapshot {
    fn base(
        provider: &Provider,
        state: State,
        rows: Vec<Row>,
        plan: &str,
        now_ms: i64,
    ) -> Snapshot {
        Snapshot {
            id: provider.id.to_string(),
            name: provider.name.to_string(),
            icon: provider.icon.to_string(),
            fetched_at: now_ms,
            plan_name: non_empty(plan),
            state,
            rows,
            refresh_message: None,
            rate_limited_until: None,
            api_key_missing: false,
        }
    }

    pub fn available(provider: &Provider, rows: Vec<Row>, plan: &str, now_ms: i64) -> Snapshot {
        Snapshot::base(provider, State::Available, rows, plan, now_ms)
    }

    pub fn unavailable(provider: &Provider, message: &str, now_ms: i64) -> Snapshot {
        Snapshot::base(
            provider,
            State::Unavailable(message.to_string()),
            Vec::new(),
            "",
            now_ms,
        )
    }

    pub fn error(provider: &Provider, message: &str, now_ms: i64) -> Snapshot {
        Snapshot::base(
            provider,
            State::Error(message.to_string()),
            Vec::new(),
            "",
            now_ms,
        )
    }

    /// "Rate limited until HH:MM" 오류.
    pub fn rate_limited(
        provider: &Provider,
        until_ms: i64,
        now_ms: i64,
        offset_secs: i32,
    ) -> Snapshot {
        let mut snapshot = Snapshot::error(
            provider,
            &format!(
                "Rate limited until {}",
                time::format_clock(until_ms, offset_secs)
            ),
            now_ms,
        );
        snapshot.rate_limited_until = Some(until_ms);
        snapshot
    }

    /// "API key needed".
    pub fn api_key_missing(provider: &Provider, now_ms: i64) -> Snapshot {
        let mut snapshot = Snapshot::unavailable(provider, API_KEY_NEEDED, now_ms);
        snapshot.api_key_missing = true;
        snapshot
    }

    /// 행 중 가장 큰 사용률(없으면 `None`).
    pub fn max_percent(&self) -> Option<f64> {
        self.rows
            .iter()
            .filter_map(|row| row.percent)
            .reduce(f64::max)
    }
}

/// 추적 목록·켜진 제공자로 화면에 그릴 스냅숏을 만든다(CATALOG 순서). 추적하지 않는 제공자는 빼고,
/// 꺼졌거나 결과가 없는 제공자는 "No usage data"로 둔다. available 인데 행이 없으면 "No usage data".
/// 행 라벨로 거르지 않는다(모듈 설명 참고).
pub fn compose(fetched: &[Snapshot], prefs: &Prefs, now_ms: i64) -> Vec<Snapshot> {
    CATALOG
        .iter()
        .filter(|entry| prefs.is_tracked(entry.id))
        .map(|entry| {
            if !prefs.is_enabled(entry.id) {
                return Snapshot::unavailable(entry, NO_USAGE_DATA, now_ms);
            }
            let Some(found) = fetched
                .iter()
                .find(|snapshot| canonical_id(&snapshot.id) == entry.id)
            else {
                return Snapshot::unavailable(entry, NO_USAGE_DATA, now_ms);
            };
            if found.state.is_available() && found.rows.is_empty() {
                return Snapshot::unavailable(entry, NO_USAGE_DATA, found.fetched_at);
            }
            found.clone()
        })
        .collect()
}

/// 429 를 받은 제공자는 직전 캐시(available 이고 행이 있는 것)를 그대로 보여 주고
/// "Rate limited · showing HH:MM data until HH:MM"을 덧붙인다. 캐시가 없으면 받은 오류 그대로.
pub fn keep_cached_on_rate_limit(
    fetched: Vec<Snapshot>,
    cached: &[Snapshot],
    sys: &dyn Sys,
) -> Vec<Snapshot> {
    fetched
        .into_iter()
        .map(|snapshot| {
            let Some(until) = snapshot.rate_limited_until else {
                return snapshot;
            };
            let id = canonical_id(&snapshot.id);
            let Some(previous) = cached.iter().find(|item| {
                item.state.is_available() && !item.rows.is_empty() && canonical_id(&item.id) == id
            }) else {
                return snapshot;
            };
            let mut kept = previous.clone();
            kept.refresh_message = Some(format!(
                "Rate limited · showing {} data until {}",
                time::format_clock(
                    previous.fetched_at,
                    sys.utc_offset_secs(previous.fetched_at)
                ),
                time::format_clock(until, sys.utc_offset_secs(until))
            ));
            kept
        })
        .collect()
}

/// 상태바 미리보기 선택 결과.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview<'a> {
    pub snapshot: &'a Snapshot,
    /// 핀으로 고른 행(없으면 스냅숏의 최대값을 쓴다).
    pub row: Option<&'a Row>,
}

/// 핀 문자열 `<provider>::<row label>`(라벨 생략 가능)을 나눈다.
pub fn parse_pin(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.split_once("::") {
        Some((id, label)) => Some((
            canonical_id(id),
            (!label.is_empty()).then(|| label.to_string()),
        )),
        None => Some((canonical_id(trimmed), None)),
    }
}

/// 핀 문자열을 만든다.
pub fn pin_value(provider_id: &str, row_label: &str) -> String {
    format!("{provider_id}::{row_label}")
}

/// 상태바 미리보기: 핀이 가리키는 available 스냅숏(행 라벨이 있으면 그 행, 사용률이 있어야 함)을 먼저,
/// 아니면 available 중 최대 사용률이 가장 큰 스냅숏(같으면 앞 순서).
pub fn select_preview<'a>(snapshots: &'a [Snapshot], pinned: &str) -> Option<Preview<'a>> {
    if let Some((provider_id, label)) = parse_pin(pinned)
        && let Some(snapshot) = snapshots
            .iter()
            .find(|item| item.id == provider_id && item.state.is_available())
    {
        match label {
            Some(label) => {
                if let Some(row) = snapshot
                    .rows
                    .iter()
                    .find(|row| row.label == label && row.percent.is_some())
                {
                    return Some(Preview {
                        snapshot,
                        row: Some(row),
                    });
                }
            }
            None if snapshot.rows.iter().any(|row| row.percent.is_some()) => {
                return Some(Preview {
                    snapshot,
                    row: None,
                });
            }
            None => {}
        }
    }
    let mut best: Option<(&Snapshot, f64)> = None;
    for snapshot in snapshots.iter().filter(|item| item.state.is_available()) {
        let value = snapshot.max_percent().unwrap_or(0.0);
        if best.is_none_or(|(_, top)| value > top) {
            best = Some((snapshot, value));
        }
    }
    best.map(|(snapshot, _)| Preview {
        snapshot,
        row: None,
    })
}

/// 상태바 배지(아이콘 이름 + `72%`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub icon: String,
    pub text: String,
}

/// 미리보기를 배지로. 보여 줄 사용률이 없으면 `None`(기본 아이콘만 둔다).
pub fn status_badge(preview: Option<Preview<'_>>, mode: DisplayMode) -> Option<Badge> {
    let preview = preview?;
    let value = match preview.row {
        Some(row) => row.percent?,
        None => preview.snapshot.max_percent()?,
    };
    let shown = display::display_percent(Some(value), mode)?;
    Some(Badge {
        icon: preview.snapshot.icon.clone(),
        text: format!("{}%", values::js_number_string(values::js_round(shown))),
    })
}

/// 사용률이 있는 available 행이 하나라도 있으면 참(캐시를 쓸지 판단).
pub fn has_available_usage(snapshots: &[Snapshot]) -> bool {
    snapshots.iter().any(|snapshot| {
        snapshot.state.is_available() && snapshot.rows.iter().any(|row| row.percent.is_some())
    })
}

/// 시험·화면 확인용 fixture: `{"providers":[{id,name,state,fetchedAt,planName,message,rows:[…]}]}`.
/// 아이콘은 CATALOG 것만 쓴다(목록 밖 경로를 받지 않는다).
pub fn parse_fixture(raw: &str, now_ms: i64) -> Vec<Snapshot> {
    let Ok(json) = parse_json(raw.as_bytes()) else {
        return Vec::new();
    };
    let root = V::of(&json);
    root.get("providers")
        .items()
        .into_iter()
        .filter_map(|item| {
            let id = canonical_id(&item.get("id").js_string().unwrap_or_default());
            if id.is_empty() {
                return None;
            }
            let entry = provider(&id);
            let rows: Vec<Row> = item
                .get("rows")
                .items()
                .into_iter()
                .filter_map(fixture_row)
                .collect();
            let kind = item.get("state").as_str().unwrap_or("");
            let message = item
                .get("message")
                .js_string()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| NO_USAGE_DATA.to_string());
            let state = match kind {
                "available" if !rows.is_empty() => State::Available,
                "error" => State::Error(message),
                _ => State::Unavailable(message),
            };
            let name = item.get("name").js_string().filter(|text| !text.is_empty());
            Some(Snapshot {
                name: name
                    .or_else(|| entry.map(|entry| entry.name.to_string()))
                    .unwrap_or_else(|| id.clone()),
                icon: entry.map_or("sparkles", |entry| entry.icon).to_string(),
                id,
                fetched_at: item.get("fetchedAt").date().unwrap_or(now_ms),
                plan_name: item.get("planName").non_empty(),
                state,
                rows,
                refresh_message: None,
                rate_limited_until: None,
                api_key_missing: false,
            })
        })
        .collect()
}

fn fixture_row(row: V<'_>) -> Option<Row> {
    let label = row
        .get("label")
        .js_string()
        .unwrap_or_default()
        .trim()
        .to_string();
    if label.is_empty() {
        return None;
    }
    let percent = row.get("percent").num();
    let detail = row.get("detail").non_empty();
    let reset_at = row.get("resetAt").or(row.get("resetDate")).date();
    if percent.is_none() && detail.is_none() && reset_at.is_none() {
        return None;
    }
    Some(Row {
        id: label.clone(),
        label,
        percent: percent.map(|value| clamp(value, 0.0, 100.0)),
        reset_at,
        detail,
        period_secs: row.get("periodDuration").num(),
    })
}

/// 데이터 폴더(`~/Library/Application Support/BeamLink/ai-usage`). HOME 을 모르면 `None`.
pub fn data_dir(sys: &dyn Sys) -> Option<String> {
    let home = sys.env("HOME")?;
    Some(format!(
        "{home}/Library/Application Support/BeamLink/ai-usage"
    ))
}
