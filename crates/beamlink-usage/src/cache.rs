//! 상태 캐시 — `~/Library/Application Support/BeamLink/ai-usage/status-cache.json`.
//!
//! 형식(version 1): `{"version":1,"displayMode","pinnedPreview","autoRefreshSeconds",
//! "popoverHeartbeat"?,"trackedProviderIDs"?,"snapshots":[…]}`. 팝오버가 쓸 때는 하트비트(ms)를 넣고,
//! 백그라운드가 쓸 때는 빼서 둘을 구분한다. 쓰기는 tmp 에 쓰고 이름을 바꾸는 원자적 쓰기다.
//! 앱이 다시 켜지면 이 파일로 상태바 배지를 바로 복원한다.
//!
//! 스냅숏 목록만 담는 `{"version":1,"storedAt","snapshots"}` 꼴([`serialize_snapshots`])도 같은 스냅숏
//! 직렬화를 쓴다.

use beamlink_protocol::{Json, parse_json};

use crate::jsonw::{n, obj, opt_n, opt_s, s};
use crate::prefs::{DEFAULT_REFRESH_SECS, DisplayMode, Prefs};
use crate::sys::Sys;
use crate::values::{V, clamp, non_empty};
use crate::{NO_USAGE_DATA, Row, Snapshot, State, data_dir, time};

/// 형식 버전.
pub const VERSION: i128 = 1;

/// 파일 이름.
pub const FILE_NAME: &str = "status-cache.json";

/// 상태 캐시 내용.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusCache {
    pub display_mode: DisplayMode,
    pub pinned: String,
    /// 갱신 주기(초). 백그라운드 하트비트 판정과 타이머에 쓴다.
    pub auto_refresh_secs: u32,
    /// 팝오버가 쓴 시각(ms). 백그라운드가 쓴 캐시에는 없다.
    pub heartbeat_ms: Option<i64>,
    /// 추적 제공자. 없으면 모두 추적하는 것으로 본다(옛 캐시 호환).
    pub tracked: Option<Vec<String>>,
    pub snapshots: Vec<Snapshot>,
}

impl StatusCache {
    /// 팝오버가 쓸 캐시(하트비트 = 지금).
    pub fn from_popover(snapshots: &[Snapshot], prefs: &Prefs, now_ms: i64) -> StatusCache {
        StatusCache {
            display_mode: prefs.display_mode,
            pinned: prefs.pinned.clone(),
            auto_refresh_secs: prefs.auto_refresh_secs,
            heartbeat_ms: Some(now_ms),
            tracked: Some(prefs.tracked.clone()),
            snapshots: snapshots.to_vec(),
        }
    }
}

/// 캐시 파일 경로(HOME 을 모르면 `None`).
pub fn path(sys: &dyn Sys) -> Option<String> {
    data_dir(sys).map(|dir| format!("{dir}/{FILE_NAME}"))
}

/// 캐시를 읽는다. 없거나 version 1 이 아니거나 `snapshots` 배열이 없으면 `None`.
pub fn read(sys: &dyn Sys) -> Option<StatusCache> {
    let text = sys.read_file(&path(sys)?)?;
    parse(&text, sys.now_ms())
}

/// 캐시를 원자적으로 쓴다(폴더가 없으면 만든다).
pub fn write(sys: &dyn Sys, cache: &StatusCache) -> std::io::Result<()> {
    let dir = data_dir(sys).ok_or_else(|| std::io::Error::other("home folder unknown"))?;
    sys.ensure_dir(&dir, None)?;
    sys.write_file_atomic(&format!("{dir}/{FILE_NAME}"), &to_json(cache), None)
}

/// 캐시 글자를 읽는다. 날짜가 없는 스냅숏은 `now_ms`로 채운다.
pub fn parse(text: &str, now_ms: i64) -> Option<StatusCache> {
    let json = parse_json(text.trim().as_bytes()).ok()?;
    let root = V::of(&json);
    if root.get("version").0.and_then(Json::integer) != Some(VERSION) {
        return None;
    }
    let snapshots = root.get("snapshots").as_array()?;
    let refresh = root
        .get("autoRefreshSeconds")
        .num()
        .filter(|secs| *secs > 0.0 && *secs <= f64::from(u32::MAX));
    let tracked = root.get("trackedProviderIDs").as_array().map(|items| {
        items
            .iter()
            .filter_map(Json::as_str)
            .map(str::to_string)
            .collect()
    });
    Some(StatusCache {
        display_mode: DisplayMode::parse(root.get("displayMode").as_str()),
        pinned: root
            .get("pinnedPreview")
            .as_str()
            .unwrap_or_default()
            .to_string(),
        auto_refresh_secs: refresh.map_or(DEFAULT_REFRESH_SECS, |secs| secs as u32),
        heartbeat_ms: root
            .get("popoverHeartbeat")
            .num()
            .filter(|value| *value != 0.0)
            .map(|value| value as i64),
        tracked,
        snapshots: snapshots
            .iter()
            .filter_map(|item| hydrate_snapshot(V::of(item), now_ms))
            .collect(),
    })
}

/// 캐시 글자를 만든다.
pub fn to_json(cache: &StatusCache) -> String {
    let mut fields = vec![
        ("version", n(1.0)),
        ("displayMode", s(cache.display_mode.as_str())),
        ("pinnedPreview", s(cache.pinned.as_str())),
        ("autoRefreshSeconds", n(f64::from(cache.auto_refresh_secs))),
    ];
    if let Some(heartbeat) = cache.heartbeat_ms {
        fields.push(("popoverHeartbeat", n(heartbeat as f64)));
    }
    if let Some(tracked) = &cache.tracked {
        fields.push((
            "trackedProviderIDs",
            Json::Array(tracked.iter().map(|id| s(id.as_str())).collect()),
        ));
    }
    fields.push((
        "snapshots",
        Json::Array(cache.snapshots.iter().map(snapshot_json).collect()),
    ));
    crate::jsonw::compact(&obj(fields))
}

/// 스냅숏 목록 직렬화(`{"version":1,"storedAt","snapshots"}`).
pub fn serialize_snapshots(snapshots: &[Snapshot], stored_at_ms: i64) -> String {
    crate::jsonw::compact(&obj(vec![
        ("version", n(1.0)),
        ("storedAt", s(time::to_iso(stored_at_ms))),
        (
            "snapshots",
            Json::Array(snapshots.iter().map(snapshot_json).collect()),
        ),
    ]))
}

/// 스냅숏 목록 역직렬화. 깨졌거나 version 1 이 아니면 빈 목록.
pub fn parse_snapshots(raw: &str, now_ms: i64) -> Vec<Snapshot> {
    let Ok(json) = parse_json(raw.as_bytes()) else {
        return Vec::new();
    };
    let root = V::of(&json);
    if root.get("version").0.and_then(Json::integer) != Some(VERSION) {
        return Vec::new();
    }
    root.get("snapshots")
        .items()
        .into_iter()
        .filter_map(|item| hydrate_snapshot(item, now_ms))
        .collect()
}

fn snapshot_json(snapshot: &Snapshot) -> Json {
    let mut fields = vec![
        ("id", s(snapshot.id.as_str())),
        ("name", s(snapshot.name.as_str())),
        ("icon", s(snapshot.icon.as_str())),
        ("fetchedAt", s(time::to_iso(snapshot.fetched_at))),
    ];
    if let Some(plan) = &snapshot.plan_name {
        fields.push(("planName", s(plan.as_str())));
    }
    let state = match snapshot.state.message() {
        None => obj(vec![("kind", s(snapshot.state.kind()))]),
        Some(message) => obj(vec![
            ("kind", s(snapshot.state.kind())),
            ("message", s(message)),
        ]),
    };
    fields.push(("state", state));
    fields.push((
        "rows",
        Json::Array(snapshot.rows.iter().map(row_json).collect()),
    ));
    obj(fields)
}

fn row_json(row: &Row) -> Json {
    obj(vec![
        ("id", s(row.id.as_str())),
        ("label", s(row.label.as_str())),
        ("percent", opt_n(row.percent)),
        (
            "resetAt",
            row.reset_at.map_or(Json::Null, |at| s(time::to_iso(at))),
        ),
        ("detail", opt_s(row.detail.as_deref())),
        ("periodDuration", opt_n(row.period_secs)),
    ])
}

/// 문자열이면 앞뒤 공백을 자른 값, 아니면 빈 문자열.
fn string_value(value: V<'_>) -> String {
    value
        .as_str()
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// 캐시 날짜: ISO 문자열 또는 ms 숫자(초 환산 없이 그대로, 0·빈 값은 없음).
fn date_value(value: V<'_>) -> Option<i64> {
    if !value.truthy() {
        return None;
    }
    match value.0? {
        Json::Number(_) => value
            .num()
            .filter(|ms| ms.abs() <= 8.64e15)
            .map(|ms| ms.trunc() as i64),
        Json::String(text) => time::parse_date_text(text),
        _ => None,
    }
}

fn hydrate_snapshot(item: V<'_>, now_ms: i64) -> Option<Snapshot> {
    let id = string_value(item.get("id"));
    let name = string_value(item.get("name"));
    let icon = string_value(item.get("icon"));
    if id.is_empty() || name.is_empty() || icon.is_empty() {
        return None;
    }
    let state_value = item.get("state");
    let message = || {
        non_empty(&string_value(state_value.get("message")))
            .unwrap_or_else(|| NO_USAGE_DATA.to_string())
    };
    let state = match state_value.get("kind").as_str() {
        Some("available") => State::Available,
        Some("error") => State::Error(message()),
        _ => State::Unavailable(message()),
    };
    let rows = if state.is_available() {
        item.get("rows")
            .items()
            .into_iter()
            .filter_map(hydrate_row)
            .collect()
    } else {
        Vec::new()
    };
    Some(Snapshot {
        id,
        name,
        icon,
        fetched_at: date_value(item.get("fetchedAt")).unwrap_or(now_ms),
        plan_name: non_empty(&string_value(item.get("planName"))),
        state,
        rows,
        refresh_message: None,
        rate_limited_until: None,
        api_key_missing: false,
    })
}

fn hydrate_row(row: V<'_>) -> Option<Row> {
    let label = string_value(row.get("label"));
    if label.is_empty() {
        return None;
    }
    let id = non_empty(&string_value(row.get("id"))).unwrap_or_else(|| label.clone());
    let percent = if row.get("percent").is_nullish() {
        None
    } else {
        row.get("percent")
            .num()
            .map(|value| clamp(value, 0.0, 100.0))
    };
    Some(Row {
        id,
        label,
        percent,
        reset_at: date_value(row.get("resetAt")),
        detail: non_empty(&string_value(row.get("detail"))),
        period_secs: row.get("periodDuration").num().filter(|value| *value > 0.0),
    })
}
