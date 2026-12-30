//! 보안·저장·백그라운드 시험 — 키 파일 권한, argv 에 비밀 없음, 캐시 위치, 백그라운드 갱신 규칙.

mod common;

use std::os::unix::fs::PermissionsExt;

use beamlink_usage::cache::{self, StatusCache};
use beamlink_usage::fake::{FakeSys, config_url, http_reply};
use beamlink_usage::http::CURL;
use beamlink_usage::keys::{self, KeyError};
use beamlink_usage::sys::{RealSys, RunOutput, Sys};
use beamlink_usage::{DisplayMode, Prefs, Row, Snapshot, State, background_tick, provider};
use common::*;

const SECRET: &str = "sk-or-v1-supersecret-1234";

#[test]
fn api_keys_are_written_owner_only_without_any_process() {
    let sys = sys().file(
        &format!("{}/api-keys.json", data_dir()),
        r#"{"version":1,"keys":{"zai":"zai-existing"}}"#,
    );
    let saved = keys::save(&sys, "openrouter", SECRET).unwrap();
    assert_eq!(saved.get("openrouter"), Some(SECRET));
    assert_eq!(saved.get("zai"), Some("zai-existing"));
    assert!(sys.calls().is_empty(), "key save must not spawn processes");
    assert_eq!(sys.dirs(), [(data_dir(), Some(0o700))]);
    let writes = sys.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].path, format!("{}/api-keys.json", data_dir()));
    assert_eq!(writes[0].mode, Some(0o600));
    assert_eq!(
        writes[0].contents,
        format!(r#"{{"version":1,"keys":{{"openrouter":"{SECRET}","zai":"zai-existing"}}}}"#)
    );
    assert_eq!(keys::load(&sys).get("openrouter"), Some(SECRET));
    assert_eq!(keys::mask(SECRET), "••••1234");

    let removed = keys::save(&sys, "openrouter", "  ").unwrap();
    assert_eq!(removed.get("openrouter"), None);
    assert_eq!(keys::load(&sys).get("zai"), Some("zai-existing"));
    assert_eq!(
        keys::save(&sys, "codex", SECRET),
        Err(KeyError::Unsupported)
    );
    let homeless = FakeSys::new("", now()).without_env("HOME");
    assert_eq!(
        keys::save(&homeless, "zai", "zai-new-secret"),
        Err(KeyError::NoHome)
    );
    sys.fail_writes(true);
    let failed = keys::save(&sys, "zai", "zai-new-secret");
    assert_eq!(failed, Err(KeyError::Write));
    assert!(!format!("{failed:?} {}", KeyError::Write).contains("zai-new-secret"));
}

fn temp_home(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("beamlink-usage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn real_key_file_has_owner_only_permissions() {
    let home = temp_home("keys");
    let sys = RealSys::with_home(home.to_string_lossy());
    keys::save(&sys, "minimax", "mm-secret-5678").unwrap();
    let dir = home.join("Library/Application Support/BeamLink/ai-usage");
    let file = dir.join("api-keys.json");
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!dir.join("api-keys.json.tmp").exists());
    assert_eq!(keys::load(&sys).get("minimax"), Some("mm-secret-5678"));
    // 넓은 권한의 tmp 가 남아 있어도 비밀을 쓰기 전에 0600 으로 맞춘다.
    std::fs::write(dir.join("api-keys.json.tmp"), "old").unwrap();
    std::fs::set_permissions(
        dir.join("api-keys.json.tmp"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    keys::save(&sys, "zai", "zai-secret").unwrap();
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(keys::load(&sys).get("zai"), Some("zai-secret"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn real_status_cache_writes_atomically_under_application_support() {
    let home = temp_home("cache");
    let sys = RealSys::with_home(home.to_string_lossy());
    assert_eq!(
        cache::path(&sys).unwrap(),
        format!(
            "{}/Library/Application Support/BeamLink/ai-usage/status-cache.json",
            home.to_string_lossy()
        )
    );
    let prefs = Prefs::default();
    let snapshot = Snapshot::available(provider("codex").unwrap(), vec![], "", 1_000);
    cache::write(&sys, &StatusCache::from_popover(&[snapshot], &prefs, 5)).unwrap();
    let read = cache::read(&sys).unwrap();
    assert_eq!(read.heartbeat_ms, Some(5));
    assert_eq!(read.snapshots[0].id, "codex");
    assert!(
        !home
            .join("Library/Application Support/BeamLink/ai-usage/status-cache.json.tmp")
            .exists()
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn status_cache_path_never_uses_a_project_folder() {
    let sys = sys();
    assert_eq!(
        cache::path(&sys).unwrap(),
        format!("{}/status-cache.json", data_dir())
    );
    assert_eq!(
        keys::path(&sys).unwrap(),
        format!("{}/api-keys.json", data_dir())
    );
    let homeless = FakeSys::new("", 0).without_env("HOME");
    assert_eq!(cache::path(&homeless), None);
    assert!(
        cache::write(
            &homeless,
            &StatusCache::from_popover(&[], &Prefs::default(), 0)
        )
        .is_err()
    );
    cache::write(&sys, &StatusCache::from_popover(&[], &Prefs::default(), 0)).unwrap();
    for written in sys.writes() {
        assert!(written.path.starts_with(&data_dir()));
    }
    for (dir, _) in sys.dirs() {
        assert_eq!(dir, data_dir());
    }
}

#[test]
fn real_run_respects_timeout_and_passes_stdin() {
    let sys = RealSys::new();
    assert_eq!(sys.run(&["/bin/sleep", "5"], None, 200), None);
    let echoed = sys
        .run(&["/bin/cat"], Some("secret via stdin"), 3000)
        .unwrap();
    assert_eq!(echoed, RunOutput::ok("secret via stdin"));
    assert_eq!(sys.run(&["/usr/bin/false"], None, 3000).unwrap().status, 1);
    assert_eq!(sys.run(&["/no/such/binary"], None, 3000), None);
}

// ── 백그라운드 ──

fn stale(id: &str) -> Snapshot {
    let mut snapshot = Snapshot::available(
        provider(id).unwrap(),
        vec![Row {
            id: "old".into(),
            label: "old".into(),
            percent: Some(1.0),
            reset_at: None,
            detail: None,
            period_secs: None,
        }],
        "",
        beamlink_usage::time::utc_ms(2026, 1, 1, 0, 0, 0, 0),
    );
    snapshot.name = provider(id).unwrap().name.to_string();
    snapshot
}

fn background_fixture(popover_active: bool, fail_codex: bool) -> FakeSys {
    let cache_value = StatusCache {
        display_mode: DisplayMode::Used,
        pinned: String::new(),
        auto_refresh_secs: 300,
        heartbeat_ms: popover_active.then(now),
        tracked: None,
        snapshots: ["codex", "kimi", "factory", "claude", "minimax", "alibaba"]
            .into_iter()
            .map(stale)
            .collect(),
    };
    let responses = vec![
        (
            "api.kimi.com/coding/v1/usages",
            r#"{"data":{"limits":[{"window":{"duration":5,"timeUnit":"HOUR"},"detail":{"limit":100,"used":50}}]}}"#,
        ),
        (
            "api.factory.ai/api/organization/subscription/usage",
            r#"{"usage":{"startDate":"2026-06-01T00:00:00.000Z","endDate":"2026-07-01T00:00:00.000Z","standard":{"totalAllowance":1000,"orgTotalTokensUsed":250},"premium":{"totalAllowance":100,"orgTotalTokensUsed":80}}}"#,
        ),
        (
            "api.minimax.io/v1/api/openplatform/coding_plan/remains",
            r#"{"data":{"result":{"modelRemains":[{"currentIntervalTotalCount":100,"currentIntervalRemainingCount":25}]}}}"#,
        ),
    ];
    let sys = sys()
        .bin("codex", "/usr/local/bin/codex")
        .bin("bl", "/usr/local/bin/bl")
        .bin("claude", "/usr/local/bin/claude")
        .file(
            &format!("{}/api-keys.json", data_dir()),
            r#"{"version":1,"keys":{"factory":"factory-token","kimi":"kimi-token","minimax":"minimax-token"}}"#,
        )
        .on_run(move |argv, stdin| {
            if argv[0] == "/usr/local/bin/codex" {
                if fail_codex {
                    return Some(RunOutput::fail());
                }
                return Some(RunOutput::ok(
                    r#"{"id":2,"result":{"rateLimits":{"planType":"prolite","primary":{"usedPercent":44.4,"windowDurationMins":300},"secondary":{"usedPercent":12,"windowDurationMins":10080}}}}"#,
                ));
            }
            if argv[0] == "/usr/local/bin/claude" {
                return Some(RunOutput::ok(
                    r#"{"num_turns":0,"total_cost_usd":0,"result":"Current session: 67.8% used"}"#,
                ));
            }
            if argv[0] == "/usr/local/bin/bl" {
                return Some(RunOutput::ok(
                    r#"{"per5HourPercentage":0.5,"per1WeekPercentage":0.25,"hasQuotaData":true}"#,
                ));
            }
            if argv[0] != CURL {
                return Some(RunOutput::fail());
            }
            let url = config_url(stdin.unwrap_or_default()).unwrap_or_default();
            match responses.iter().find(|(needle, _)| url.contains(needle)) {
                Some((_, body)) => http_reply(body, 200),
                None => http_reply("{}", 500),
            }
        });
    sys.put_file(&cache::path(&sys).unwrap(), &cache::to_json(&cache_value));
    sys
}

fn written_cache(sys: &FakeSys) -> StatusCache {
    let path = cache::path(sys).unwrap();
    let last = sys
        .writes()
        .into_iter()
        .rfind(|written| written.path == path)
        .expect("cache write");
    cache::parse(&last.contents, 0).unwrap()
}

fn by_id(cache: &StatusCache, id: &str) -> Snapshot {
    cache
        .snapshots
        .iter()
        .find(|snapshot| snapshot.id == id)
        .cloned()
        .unwrap()
}

fn pairs(snapshot: &Snapshot) -> Vec<(String, Option<f64>)> {
    snapshot
        .rows
        .iter()
        .map(|row| (row.label.clone(), row.percent))
        .collect()
}

#[test]
fn background_refreshes_every_cached_provider() {
    let sys = background_fixture(false, false);
    let result = background_tick(&sys).unwrap();
    assert!(!result.popover_active);
    assert!(result.written);
    assert_eq!(result.interval_secs, 300);
    assert_eq!(
        result.refreshed,
        ["codex", "kimi", "factory", "claude", "minimax", "alibaba"]
    );
    let written = written_cache(&sys);
    assert_eq!(written, result.cache);
    assert_eq!(written.heartbeat_ms, None);
    assert!(
        !sys.writes()
            .last()
            .unwrap()
            .contents
            .contains("popoverHeartbeat")
    );
    assert_eq!(
        pairs(&by_id(&written, "codex")),
        [("5h".into(), Some(44.4)), ("7d".into(), Some(12.0))]
    );
    assert_eq!(
        pairs(&by_id(&written, "kimi")),
        [("Session".into(), Some(50.0))]
    );
    assert_eq!(
        pairs(&by_id(&written, "factory")),
        [
            ("Standard".into(), Some(25.0)),
            ("Premium".into(), Some(80.0))
        ]
    );
    assert_eq!(
        pairs(&by_id(&written, "claude")),
        [("5h".into(), Some(67.8))]
    );
    assert_eq!(
        pairs(&by_id(&written, "minimax")),
        [("Session".into(), Some(75.0))]
    );
    assert_eq!(
        pairs(&by_id(&written, "alibaba")),
        [("5h".into(), Some(50.0)), ("7d".into(), Some(25.0))]
    );
    for snapshot in &written.snapshots {
        assert_eq!(
            snapshot.fetched_at,
            now(),
            "{} was not refreshed",
            snapshot.id
        );
        assert_eq!(snapshot.state, State::Available);
    }
    assert_no_secret_in_argv(
        &sys,
        &[
            "codex-token",
            "kimi-token",
            "factory-token",
            "claude-token",
            "minimax-token",
            "console-token",
        ],
    );
}

#[test]
fn background_keeps_previous_snapshot_on_provider_failure() {
    let sys = background_fixture(true, true);
    let before = cache::read(&sys).unwrap();
    let result = background_tick(&sys).unwrap();
    assert!(result.popover_active);
    assert_eq!(
        result.refreshed,
        ["codex", "kimi", "factory", "claude", "minimax", "alibaba"]
    );
    let written = written_cache(&sys);
    assert_eq!(by_id(&written, "codex"), by_id(&before, "codex"));
    assert_ne!(
        by_id(&written, "factory").fetched_at,
        by_id(&before, "factory").fetched_at
    );
}

#[test]
fn background_heartbeat_expires_after_one_and_a_half_intervals() {
    let sys = background_fixture(true, false);
    sys.set_now(now() + 449_999);
    assert!(background_tick(&sys).unwrap().popover_active);
    // 위 회차가 하트비트 없이 다시 썼으므로 하트비트를 되돌려 넣는다.
    let sys = background_fixture(true, false);
    sys.set_now(now() + 450_000);
    assert!(!background_tick(&sys).unwrap().popover_active);
}

#[test]
fn background_skips_untracked_and_unavailable_providers() {
    let sys = background_fixture(false, false);
    let mut cache_value = cache::read(&sys).unwrap();
    cache_value.tracked = Some(vec!["codex".into(), "zai".into()]);
    cache_value.snapshots.push(Snapshot::unavailable(
        provider("zai").unwrap(),
        "API key needed",
        1,
    ));
    sys.put_file(&cache::path(&sys).unwrap(), &cache::to_json(&cache_value));
    let result = background_tick(&sys).unwrap();
    assert_eq!(result.refreshed, ["codex"]);
    let ids: Vec<&str> = result
        .cache
        .snapshots
        .iter()
        .map(|snapshot| snapshot.id.as_str())
        .collect();
    assert_eq!(ids, ["codex", "zai"]);
    assert_eq!(
        result.cache.tracked.as_deref(),
        Some(&["codex".to_string(), "zai".to_string()][..])
    );
    assert!(
        sys.reads()
            .iter()
            .all(|path| !path.contains(".claude") && !path.contains(".kimi"))
    );
}

#[test]
fn background_without_cache_does_nothing() {
    let sys = sys().on_run(|_, _| panic!("no process expected"));
    assert_eq!(background_tick(&sys), None);
    assert!(sys.writes().is_empty());
}

#[test]
fn background_reports_write_failure() {
    let sys = background_fixture(false, false);
    sys.fail_writes(true);
    let result = background_tick(&sys).unwrap();
    assert!(!result.written);
}
