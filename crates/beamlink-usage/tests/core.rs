//! 표시·캐시 시험. 행 라벨 필터는 재현하지 않으므로
//! 그 필터에 기대던 기대값은 "모든 행을 남긴다"로 바꿨다.

mod common;

use beamlink_usage::cache::{self, StatusCache};
use beamlink_usage::fake::FakeSys;
use beamlink_usage::time::{parse_iso, utc_ms};
use beamlink_usage::{
    Badge, CATALOG, DisplayMode, PaceStatus, Prefs, Row, Snapshot, State, compose,
    keep_cached_on_rate_limit, pace, parse_fixture, row_display, row_pace, select_preview,
    status_badge,
};
use common::*;

fn row(label: &str, percent: Option<f64>, detail: &str) -> Row {
    Row {
        id: label.into(),
        label: label.into(),
        percent,
        reset_at: None,
        detail: Some(detail.into()),
        period_secs: None,
    }
}

fn snapshot(id: &str, rows: Vec<Row>) -> Snapshot {
    let entry = beamlink_usage::provider(id).unwrap();
    Snapshot::available(entry, rows, "", now())
}

fn tracked(ids: &[&str]) -> Prefs {
    Prefs {
        tracked: ids.iter().map(|id| id.to_string()).collect(),
        ..Prefs::default()
    }
}

#[test]
fn fixture_snapshots_compose_into_status_badge() {
    let fixture = parse_fixture(
        r#"{"providers":[{"id":"codex","name":"Codex","icon":"codex","state":"available","fetchedAt":"2026-06-04T08:00:00.000Z","rows":[{"label":"5h","percent":42.4,"resetAt":"2026-06-04T13:00:00.000Z","detail":"42.4/100","periodDuration":18000}]},{"id":"claude_code","name":"Claude Code","icon":"claude","state":"available","fetchedAt":"2026-06-04T08:00:00.000Z","rows":[{"label":"Session","percent":71.6,"detail":"71.6% used"}]}]}"#,
        now(),
    );
    let snapshots = compose(&fixture, &Prefs::default(), now());
    let preview = select_preview(&snapshots, "");
    assert_eq!(snapshots.len(), CATALOG.len());
    assert_eq!(snapshots[0].id, "antigravity");
    assert_eq!(preview.unwrap().snapshot.id, "claude");
    assert_eq!(
        status_badge(preview, DisplayMode::Used),
        Some(Badge {
            icon: "claude".into(),
            text: "72%".into()
        })
    );
    assert_eq!(
        fixture[0].fetched_at,
        parse_iso("2026-06-04T08:00:00Z").unwrap()
    );
}

#[test]
fn fixture_plan_name_is_kept() {
    let fixture = parse_fixture(
        r#"{"providers":[{"id":"codex","planName":"Max_5.1","state":"available","rows":[{"label":"5h","percent":42}]}]}"#,
        now(),
    );
    assert_eq!(fixture[0].plan_name.as_deref(), Some("Max_5.1"));
    assert_eq!(fixture[0].id, "codex");
}

#[test]
fn status_badge_is_empty_without_usage() {
    assert_eq!(status_badge(None, DisplayMode::Used), None);
    let empty = [snapshot("codex", vec![])];
    assert_eq!(
        status_badge(select_preview(&empty, ""), DisplayMode::Used),
        None
    );
    let no_percent = [snapshot("codex", vec![row("Credits", None, "$5")])];
    assert_eq!(
        status_badge(select_preview(&no_percent, ""), DisplayMode::Used),
        None
    );
}

#[test]
fn cached_snapshots_hydrate_dates_for_instant_restore() {
    let fetched_at = parse_iso("2026-06-04T08:00:00.000Z").unwrap();
    let reset_at = parse_iso("2026-06-04T13:00:00.000Z").unwrap();
    let mut original = snapshot(
        "codex",
        vec![Row {
            reset_at: Some(reset_at),
            period_secs: Some(18_000.0),
            ..row("5h", Some(42.0), "42% used")
        }],
    );
    original.fetched_at = fetched_at;
    let raw = cache::serialize_snapshots(std::slice::from_ref(&original), fetched_at);
    assert_eq!(
        raw,
        r#"{"version":1,"storedAt":"2026-06-04T08:00:00.000Z","snapshots":[{"id":"codex","name":"Codex","icon":"codex","fetchedAt":"2026-06-04T08:00:00.000Z","state":{"kind":"available"},"rows":[{"id":"5h","label":"5h","percent":42,"resetAt":"2026-06-04T13:00:00.000Z","detail":"42% used","periodDuration":18000}]}]}"#
    );
    let cached = cache::parse_snapshots(&raw, 0);
    assert_eq!(cached, vec![original]);
    assert_eq!(cached[0].fetched_at, fetched_at);
    assert_eq!(cached[0].rows[0].reset_at, Some(reset_at));
    assert_eq!(
        status_badge(select_preview(&cached, ""), DisplayMode::Used)
            .unwrap()
            .text,
        "42%"
    );
}

#[test]
fn cache_round_trip_keeps_plan_name_only_when_present() {
    let mut with_plan = snapshot("codex", vec![row("5h", Some(42.0), "42% used")]);
    with_plan.plan_name = Some("Pro".into());
    let cached = cache::parse_snapshots(&cache::serialize_snapshots(&[with_plan], now()), 0);
    assert_eq!(cached[0].plan_name.as_deref(), Some("Pro"));
    let without = snapshot("codex", vec![row("5h", Some(42.0), "42% used")]);
    let raw = cache::serialize_snapshots(&[without], now());
    assert!(!raw.contains("planName"));
    assert_eq!(cache::parse_snapshots(&raw, 0)[0].plan_name, None);
}

#[test]
fn status_cache_stores_selection_for_background_restore() {
    let prefs = Prefs {
        display_mode: DisplayMode::Remaining,
        pinned: "codex::Monthly".into(),
        ..tracked(&["codex"])
    };
    let snapshots = [snapshot(
        "codex",
        vec![row("Monthly", Some(75.0), "75% used")],
    )];
    let text = cache::to_json(&StatusCache::from_popover(&snapshots, &prefs, now()));
    let parsed = cache::parse(&text, 0).unwrap();
    assert_eq!(parsed.display_mode, DisplayMode::Remaining);
    assert_eq!(parsed.pinned, "codex::Monthly");
    assert_eq!(parsed.heartbeat_ms, Some(now()));
    assert_eq!(parsed.auto_refresh_secs, 300);
    assert_eq!(parsed.tracked.as_deref(), Some(&["codex".to_string()][..]));
    assert_eq!(parsed.snapshots[0].rows[0].percent, Some(75.0));
    assert!(text.starts_with(r#"{"version":1,"displayMode":"remaining","pinnedPreview":"codex::Monthly","autoRefreshSeconds":300,"popoverHeartbeat":"#));
    let badge = status_badge(
        select_preview(&parsed.snapshots, &parsed.pinned),
        parsed.display_mode,
    );
    assert_eq!(badge.unwrap().text, "25%");
}

#[test]
fn cache_parser_rejects_bad_payloads_and_normalizes_values() {
    assert!(cache::parse("{", 0).is_none());
    assert!(cache::parse(r#"{"version":"1","snapshots":[]}"#, 0).is_none());
    assert!(cache::parse(r#"{"version":2,"snapshots":[]}"#, 0).is_none());
    assert!(cache::parse(r#"{"version":1}"#, 0).is_none());
    let parsed = cache::parse(
        r#"{"version":1,"displayMode":"odd","autoRefreshSeconds":900,"snapshots":[{"id":" codex ","name":"Codex","icon":"codex","fetchedAt":1780560000000,"state":{"kind":"available"},"rows":[{"label":"5h","percent":140,"periodDuration":0},{"label":" "}]},{"id":"x","name":"","icon":"x"},{"id":"kimi","name":"Kimi","icon":"kimi","state":{"kind":"weird"},"rows":[{"label":"Session","percent":1}]}]}"#,
        42,
    )
    .unwrap();
    assert_eq!(parsed.display_mode, DisplayMode::Used);
    assert_eq!(parsed.auto_refresh_secs, 900);
    assert_eq!(parsed.tracked, None);
    assert_eq!(parsed.snapshots.len(), 2);
    let codex = &parsed.snapshots[0];
    assert_eq!(codex.id, "codex");
    assert_eq!(codex.fetched_at, 1_780_560_000_000);
    assert_eq!(codex.rows.len(), 1);
    assert_eq!(codex.rows[0].percent, Some(100.0));
    assert_eq!(codex.rows[0].period_secs, None);
    let kimi = &parsed.snapshots[1];
    assert_eq!(kimi.state, State::Unavailable("No usage data".into()));
    assert!(kimi.rows.is_empty());
    assert_eq!(kimi.fetched_at, 42);
}

#[test]
fn malformed_fixture_degrades_and_all_rows_are_kept() {
    assert!(parse_fixture("{", now()).is_empty());
    let fixture = parse_fixture(
        r#"{"providers":[{"id":"codex","state":"available","rows":[{"label":"  ","percent":200,"detail":""},{"label":"Monthly","percent":-20,"detail":"120/100 left"}]}]}"#,
        now(),
    );
    let snapshots = compose(&fixture, &tracked(&["codex"]), now());
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].id, "codex");
    // 'Monthly' 행도 남는다.
    assert_eq!(snapshots[0].state, State::Available);
    assert_eq!(snapshots[0].rows.len(), 1);
    assert_eq!(snapshots[0].rows[0].percent, Some(0.0));
    let empty = parse_fixture(
        r#"{"providers":[{"id":"codex","state":"available","rows":[{"label":"  ","percent":200}]}]}"#,
        now(),
    );
    let snapshots = compose(&empty, &tracked(&["codex"]), now());
    assert_eq!(
        snapshots[0].state,
        State::Unavailable("No usage data".into())
    );
}

#[test]
fn compose_keeps_rows_the_reference_filter_dropped() {
    let fetched = vec![
        snapshot(
            "factory",
            vec![
                row("Standard", Some(25.0), ""),
                row("Premium", Some(80.0), ""),
            ],
        ),
        snapshot("amp", vec![row("Free balance", Some(75.0), "")]),
        snapshot("codex", vec![row("Reviews", Some(5.0), "")]),
    ];
    let snapshots = compose(&fetched, &tracked(&["factory", "amp", "codex"]), now());
    let shown: Vec<(&str, usize)> = snapshots
        .iter()
        .map(|snapshot| (snapshot.id.as_str(), snapshot.rows.len()))
        .collect();
    assert_eq!(shown, [("amp", 1), ("codex", 1), ("factory", 2)]);
    assert!(
        snapshots
            .iter()
            .all(|snapshot| snapshot.state == State::Available)
    );
}

#[test]
fn compose_disabled_or_missing_providers_show_no_usage() {
    let fetched = vec![snapshot("codex", vec![row("5h", Some(1.0), "")]), {
        let mut error = Snapshot::error(
            beamlink_usage::provider("kimi").unwrap(),
            "Unable to fetch usage",
            7,
        );
        error.rows.clear();
        error
    }];
    let prefs = Prefs {
        enabled: vec!["kimi".into()],
        ..tracked(&["codex", "kimi", "zai"])
    };
    let snapshots = compose(&fetched, &prefs, 99);
    let states: Vec<(&str, &State, i64)> = snapshots
        .iter()
        .map(|snapshot| (snapshot.id.as_str(), &snapshot.state, snapshot.fetched_at))
        .collect();
    assert_eq!(
        states,
        [
            ("codex", &State::Unavailable("No usage data".into()), 99),
            ("kimi", &State::Error("Unable to fetch usage".into()), 7),
            ("zai", &State::Unavailable("No usage data".into()), 99),
        ]
    );
}

#[test]
fn fixture_icons_are_limited_to_catalog_assets() {
    let fixture = parse_fixture(
        r#"{"providers":[{"id":"codex","icon":"../popovers/usage","state":"available","rows":[{"label":"5h","percent":42}]},{"id":"unknown","icon":"../x","state":"available","rows":[{"label":"5h","percent":1}]}]}"#,
        now(),
    );
    assert_eq!(fixture[0].icon, "codex");
    assert_eq!(fixture[1].icon, "sparkles");
    let snapshots = compose(&fixture, &tracked(&["codex"]), now());
    assert_eq!(
        status_badge(select_preview(&snapshots, ""), DisplayMode::Used)
            .unwrap()
            .icon,
        "codex"
    );
}

#[test]
fn remaining_display_pinning_and_pace_match_reference() {
    let reset_at = parse_iso("2026-06-04T13:00:00.000Z").unwrap();
    let session = Row {
        reset_at: Some(reset_at),
        period_secs: Some(18_000.0),
        ..row("Session", Some(64.0), "64/100")
    };
    let monthly = row("Monthly", Some(75.0), "75% used");
    assert_eq!(
        row_display(&session, DisplayMode::Remaining)
            .percent_text
            .as_deref(),
        Some("36%")
    );
    assert_eq!(
        row_display(&monthly, DisplayMode::Remaining)
            .detail
            .as_deref(),
        Some("25.0% left")
    );

    let computed = pace(64.0, reset_at, 18_000.0, now()).unwrap();
    assert_eq!(computed.status, PaceStatus::Ahead);
    assert_eq!(computed.detail, "80% used at reset");
    assert_eq!(row_pace(&session, now()), Some(computed));
    assert_eq!(row_pace(&monthly, now()), None);

    let snapshots = [snapshot("codex", vec![session, monthly])];
    let preview = select_preview(&snapshots, "codex::Monthly").unwrap();
    assert_eq!(preview.row.unwrap().label, "Monthly");
    assert_eq!(
        status_badge(Some(preview), DisplayMode::Remaining),
        Some(Badge {
            icon: "codex".into(),
            text: "25%".into()
        })
    );
}

#[test]
fn select_preview_falls_back_to_highest_usage() {
    let snapshots = [
        snapshot("codex", vec![row("5h", Some(30.0), "")]),
        snapshot("kimi", vec![row("Session", Some(90.0), "")]),
        snapshot("zai", vec![row("Session", Some(90.0), "")]),
        Snapshot::error(
            beamlink_usage::provider("claude").unwrap(),
            "Unable to fetch usage",
            0,
        ),
    ];
    // 핀 대상이 없거나 사용률이 없으면 최대값으로, 같으면 앞 순서.
    assert_eq!(
        select_preview(&snapshots, "claude::5h")
            .unwrap()
            .snapshot
            .id,
        "kimi"
    );
    assert_eq!(
        select_preview(&snapshots, "codex::nope")
            .unwrap()
            .snapshot
            .id,
        "kimi"
    );
    let pinned = select_preview(&snapshots, " codex ").unwrap();
    assert_eq!((pinned.snapshot.id.as_str(), pinned.row), ("codex", None));
    assert_eq!(select_preview(&snapshots[3..], ""), None);
}

#[test]
fn rate_limited_provider_keeps_last_cached_usage_with_notice() {
    let cached_at = utc_ms(2026, 10, 11, 10, 0, 0, 0);
    let claude_entry = beamlink_usage::provider("claude").unwrap();
    let mut cached = Snapshot::available(
        claude_entry,
        vec![row("5h", Some(40.0), "40% used")],
        "Max",
        cached_at,
    );
    cached.fetched_at = cached_at;
    let limited = Snapshot::rate_limited(claude_entry, utc_ms(2026, 10, 11, 10, 5, 0, 0), now(), 0);
    let codex_error = Snapshot::error(
        beamlink_usage::provider("codex").unwrap(),
        "Unable to fetch usage",
        now(),
    );
    let sys = FakeSys::new(HOME, now()).offset(9 * 3600);

    let kept = keep_cached_on_rate_limit(
        vec![limited.clone(), codex_error.clone()],
        std::slice::from_ref(&cached),
        &sys,
    );
    assert_eq!(kept[0].state, State::Available);
    assert_eq!(kept[0].rows[0].percent, Some(40.0));
    assert_eq!(kept[0].fetched_at, cached_at);
    assert_eq!(
        kept[0].refresh_message.as_deref(),
        Some("Rate limited · showing 19:00 data until 19:05")
    );
    assert_eq!(kept[1], codex_error);
    assert_eq!(
        keep_cached_on_rate_limit(vec![limited.clone()], &[], &sys)[0],
        limited
    );
    assert_eq!(
        limited.state,
        State::Error("Rate limited until 10:05".into())
    );
}
