//! 제공자 수집 시험 — CLI 기반 조회, 비CLI 직접 API 키 입력, 키체인·외부 파일 무접근 검증.

mod common;

use beamlink_usage::fake::{FakeSys, config_url};
use beamlink_usage::http::{CURL, CURL_ARGV};
use beamlink_usage::keys::ApiKeys;
use beamlink_usage::sys::RunOutput;
use beamlink_usage::time::parse_iso;
use beamlink_usage::{Snapshot, State, collect};
use common::*;

fn one(sys: &FakeSys, keys: &ApiKeys, id: &str) -> Snapshot {
    let mut result = collect(sys, keys, Some(&[id]));
    assert_eq!(result.len(), 1);
    result.remove(0)
}

fn labels(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.rows.iter().map(|row| row.label.as_str()).collect()
}

fn keys_with(pairs: &[(&str, &str)]) -> ApiKeys {
    let mut keys = ApiKeys::default();
    for (id, key) in pairs {
        keys.set(id, key);
    }
    keys
}

#[test]
fn collect_without_cli_or_keys_never_reads_external_files_or_keychain() {
    let sys = sys()
        .file(
            &home(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"secret"}}"#,
        )
        .file(
            &home(".codex/auth.json"),
            r#"{"tokens":{"access_token":"secret"}}"#,
        )
        .file(&home(".config/gh/hosts.yml"), "oauth_token: secret\n")
        .file(
            &home(".bailian/config.json"),
            r#"{"access_token":"secret"}"#,
        )
        .file(&home(".grok/auth.json"), r#"{"a":{"key":"secret"}}"#)
        .file(&home(".factory/auth.json"), r#"{"access_token":"secret"}"#)
        .file(
            &home(".kimi-code/credentials/kimi-code.json"),
            r#"{"access_token":"secret"}"#,
        )
        .file(&home(".mmx/config.json"), r#"{"api_key":"secret"}"#)
        .file(
            &home(".config/openrouter/key.json"),
            r#"{"apiKey":"secret"}"#,
        )
        .file(
            &home(".local/share/amp/secrets.json"),
            r#"{"apiKey":"secret"}"#,
        )
        .file(
            &home(".local/share/devin/credentials.toml"),
            "windsurf_api_key = \"secret\"\n",
        )
        .file(
            &home(".local/share/opencode/auth.json"),
            r#"{"opencode-go":{"key":"secret"}}"#,
        );
    let all = collect(&sys, &ApiKeys::default(), None);
    let ids: Vec<&str> = all.iter().map(|snapshot| snapshot.id.as_str()).collect();
    let expected: Vec<&str> = beamlink_usage::CATALOG
        .iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, expected);
    assert!(
        sys.reads().is_empty(),
        "unexpected reads: {:?}",
        sys.reads()
    );
    assert!(
        sys.calls().is_empty(),
        "unexpected calls: {:?}",
        sys.calls()
    );
    let messages: Vec<(&str, &str)> = all
        .iter()
        .map(|snapshot| (snapshot.id.as_str(), snapshot.state.message().unwrap_or("")))
        .collect();
    assert_eq!(
        messages,
        [
            ("antigravity", "Run agy login"),
            ("amp", "API key needed"),
            ("claude", "Install claude CLI"),
            ("codex", "Run codex login"),
            ("copilot", "Run gh auth login"),
            ("cursor", "API key needed"),
            ("devin", "API key needed"),
            ("factory", "API key needed"),
            ("grok", "API key needed"),
            ("openrouter", "API key needed"),
            ("opencode-go", "Install opencode CLI"),
            ("kimi", "API key needed"),
            ("minimax", "API key needed"),
            ("zai", "API key needed"),
            ("alibaba", "Run bl auth login --console"),
        ]
    );
    for id in [
        "amp",
        "cursor",
        "devin",
        "factory",
        "grok",
        "openrouter",
        "kimi",
        "minimax",
        "zai",
    ] {
        let snap = all.iter().find(|s| s.id == id).unwrap();
        assert!(snap.api_key_missing, "{id} should request API key");
    }
}

#[test]
fn cli_providers_parse_official_cli_outputs() {
    let sys = sys()
        .bin("agy", "/usr/local/bin/agy")
        .bin("codex", "/usr/local/bin/codex")
        .bin("gh", "/opt/homebrew/bin/gh")
        .bin("bl", "/usr/local/bin/bl")
        .bin("opencode", "/usr/local/bin/opencode")
        .bin("amp", "/usr/local/bin/amp")
        .on_run(|argv, _| match argv[0] {
            "/usr/local/bin/agy" => {
                assert_eq!(argv, ["/usr/local/bin/agy", "usage", "--json"]);
                Some(RunOutput::ok(
                    r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","remaining_fraction":0.35,"reset_time":"2026-12-20T09:09:42Z"},{"id":"gemini-5h","remaining_fraction":0.34,"reset_time":"2026-12-16T13:22:53Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-5h","remaining_fraction":1.0}]}]}}}"#,
                ))
            }
            "/usr/local/bin/codex" => {
                assert_eq!(argv, ["/usr/local/bin/codex", "app-server", "--stdio"]);
                Some(RunOutput::ok(concat!(
                    r#"{"id":1,"result":{"userAgent":"beamlink"}}"#,
                    "\n",
                    r#"{"id":2,"result":{"rateLimits":{"planType":"prolite","primary":{"usedPercent":44.4,"windowDurationMins":300,"resetsAt":1780578000},"secondary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":1781182800}}}}"#
                )))
            }
            "/opt/homebrew/bin/gh" => {
                assert_eq!(argv, ["/opt/homebrew/bin/gh", "api", "/copilot_internal/user"]);
                Some(RunOutput::ok(
                    r#"{"copilot_plan":"pro","quota_reset_date":"2026-07-01T00:00:00Z","quota_snapshots":{"premium_interactions":{"entitlement":300,"remaining":210,"percent_remaining":70}}}"#,
                ))
            }
            "/usr/local/bin/bl" => {
                assert_eq!(argv, ["/usr/local/bin/bl", "usage", "token-plan", "--output", "json"]);
                Some(RunOutput::ok(
                    r#"{"per5HourPercentage":0.4,"per1WeekPercentage":0.2,"per1MonthPercentage":1,"per1MonthResetTime":1797782400000,"hasQuotaData":true}"#,
                ))
            }
            "/usr/local/bin/opencode" => {
                let cost = if argv.contains(&"7") { 6.0 } else { 18.0 };
                Some(RunOutput::ok(format!(
                    r#"{{"models":[{{"model":{{"id":"m1","providerID":"opencode-go"}},"cost":{cost}}},{{"model":{{"id":"m2","providerID":"opencode"}},"cost":99}}]}}"#
                )))
            }
            "/usr/local/bin/amp" => {
                assert_eq!(argv, ["/usr/local/bin/amp", "usage"]);
                Some(RunOutput::ok(
                    "Amp Free: $7.50/$10.00 remaining\nIndividual credits: $12.50 remaining\n",
                ))
            }
            _ => Some(RunOutput::fail()),
        });

    let agy = one(&sys, &ApiKeys::default(), "antigravity");
    assert_eq!(agy.state, State::Available);
    assert_eq!(labels(&agy), ["Session", "Weekly", "Claude"]);
    assert_eq!(agy.rows[0].percent, Some(66.0));
    assert_eq!(agy.rows[1].percent, Some(65.0));
    assert_eq!(agy.rows[0].reset_at, parse_iso("2026-12-16T13:22:53Z"));

    let codex = one(&sys, &ApiKeys::default(), "codex");
    assert_eq!(codex.state, State::Available);
    assert_eq!(codex.plan_name.as_deref(), Some("Pro 5x"));
    assert_eq!(labels(&codex), ["5h", "7d"]);
    assert_eq!(codex.rows[0].percent, Some(44.4));
    assert_eq!(codex.rows[0].period_secs, Some(18_000.0));

    let copilot = one(&sys, &ApiKeys::default(), "copilot");
    assert_eq!(copilot.state, State::Available);
    assert_eq!(copilot.plan_name.as_deref(), Some("Pro"));
    assert_eq!(labels(&copilot), ["Premium"]);
    assert_eq!(copilot.rows[0].percent, Some(30.0));

    let alibaba = one(&sys, &ApiKeys::default(), "alibaba");
    assert_eq!(alibaba.state, State::Available);
    assert_eq!(alibaba.plan_name.as_deref(), Some("Token Plan"));
    assert_eq!(labels(&alibaba), ["5h", "7d", "Monthly"]);
    assert_eq!(alibaba.rows[2].percent, Some(100.0));

    let opencode = one(&sys, &ApiKeys::default(), "opencode-go");
    assert_eq!(opencode.state, State::Available);
    assert_eq!(labels(&opencode), ["Weekly", "Monthly"]);
    assert_eq!(opencode.rows[0].percent, Some(20.0));
    assert_eq!(opencode.rows[1].percent, Some(30.0));

    let amp = one(&sys, &ApiKeys::default(), "amp");
    assert_eq!(amp.state, State::Available);
    assert_eq!(labels(&amp), ["Free balance", "Credits"]);
    assert_eq!(amp.rows[0].percent, Some(25.0));
    assert_eq!(amp.rows[1].detail.as_deref(), Some("$12.5"));

    assert!(sys.reads().is_empty());
}

#[test]
fn api_key_providers_use_stored_keys_only_and_never_leak_into_argv() {
    let sys = sys().on_run(router(vec![
        ok(
            "api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
            r#"{"planInfo":{"planName":"Pro"},"planUsage":{"limit":2000,"totalSpend":500}}"#,
        ),
        ok(
            "server.codeium.com/exa.seat_management_pb.SeatManagementService/GetUserStatus",
            r#"{"userStatus":{"planStatus":{"planInfo":{"planName":"Core"},"dailyQuotaRemainingPercent":60}}}"#,
        ),
        ok(
            "api.factory.ai/api/organization/subscription/usage",
            r#"{"usage":{"standard":{"totalAllowance":1000,"orgTotalTokensUsed":300}}}"#,
        ),
        ok(
            "cli-chat-proxy.grok.com/v1/billing",
            r#"{"config":{"used":{"val":25},"monthlyLimit":{"val":100}}}"#,
        ),
        ok(
            "cli-chat-proxy.grok.com/v1/settings",
            r#"{"subscription_tier_display":"superGrok"}"#,
        ),
        ok(
            "openrouter.ai/api/v1/credits",
            r#"{"data":{"total_credits":20,"total_usage":5}}"#,
        ),
        ok(
            "openrouter.ai/api/v1/key",
            r#"{"data":{"is_free_tier":false,"usage_daily":1.5}}"#,
        ),
        ok(
            "api.kimi.com/coding/v1/usages",
            r#"{"data":{"limits":[{"window":{"duration":5,"timeUnit":"HOUR"},"detail":{"limit":100,"used":40}}]}}"#,
        ),
        ok(
            "api.minimax.io/v1/api/openplatform/coding_plan/remains",
            r#"{"data":{"result":{"modelRemains":[{"currentIntervalTotalCount":100,"currentIntervalRemainingCount":70}]}}}"#,
        ),
        ok(
            "api.z.ai/api/biz/subscription/list",
            r#"{"data":[{"productName":"Pro"}]}"#,
        ),
        ok(
            "api.z.ai/api/monitor/usage/quota/limit",
            r#"{"data":{"limits":[{"limitType":"TOKENS_LIMIT","unit":3,"percentage":35}]}}"#,
        ),
        ok(
            "ampcode.com/api/internal",
            r#"{"result":{"displayText":"Amp Free: $6/$10 remaining"}}"#,
        ),
    ]));
    let keys = keys_with(&[
        ("amp", "amp-secret"),
        ("cursor", "cursor-secret"),
        ("devin", "devin-secret"),
        ("factory", "factory-secret"),
        ("grok", "grok-secret"),
        ("openrouter", "or-secret"),
        ("kimi", "kimi-secret"),
        ("minimax", "mm-secret"),
        ("zai", "zai-secret"),
    ]);

    for id in [
        "amp",
        "cursor",
        "devin",
        "factory",
        "grok",
        "openrouter",
        "kimi",
        "minimax",
        "zai",
    ] {
        let snap = one(&sys, &keys, id);
        assert_eq!(
            snap.state,
            State::Available,
            "{id} failed: {:?}",
            snap.state
        );
        assert!(!snap.rows.is_empty(), "{id} had no rows");
    }

    assert!(sys.calls().iter().all(|call| call.argv == CURL_ARGV));
    assert_no_secret_in_argv(
        &sys,
        &[
            "amp-secret",
            "cursor-secret",
            "devin-secret",
            "factory-secret",
            "grok-secret",
            "or-secret",
            "kimi-secret",
            "mm-secret",
            "zai-secret",
        ],
    );
    let configs = sys.curl_configs();
    assert!(configs.iter().any(|c| config_url(c).as_deref()
        == Some("https://api.factory.ai/api/organization/subscription/usage")));
    assert!(sys.reads().is_empty());
}

#[test]
fn rate_limit_429_respects_cooldown_per_host() {
    let sys = sys().on_run(|argv, _| {
        if argv[0] == CURL {
            Some(RunOutput::ok("retry-after: 120\r\n\r\n{}\n429"))
        } else {
            Some(RunOutput::fail())
        }
    });
    let keys = keys_with(&[("factory", "factory-secret")]);
    let snap = one(&sys, &keys, "factory");
    assert!(snap.rate_limited_until.is_some());
    assert!(matches!(snap.state, State::Error(ref m) if m.starts_with("Rate limited until ")));
}

#[test]
fn claude_reads_the_cli_usage_text_and_stops_when_it_costs_tokens() {
    let sys = sys()
        .bin("claude", "/usr/local/bin/claude")
        .on_run(|argv, _| {
            assert_eq!(argv[..3], ["/usr/local/bin/claude", "-p", "/usage"]);
            Some(RunOutput::ok(
                r#"{"is_error":false,"num_turns":0,"total_cost_usd":0,"result":"You are using your subscription\n\nCurrent session: 54% used · 4h 49m of 5h · resets Jun 4 at 11:40pm (UTC)\nCurrent week (all models): 66% used\nCurrent week (Sonnet only): 7% used\n\nLast 24h · 383 requests\n  94%  Start fresh"}"#,
            ))
        });
    let snap = one(&sys, &ApiKeys::default(), "claude");
    assert_eq!(snap.state, State::Available);
    assert_eq!(labels(&snap), ["5h", "7d", "7d Sonnet"]);
    assert_eq!(snap.rows[0].percent, Some(54.0));
    assert!(snap.rows[0].reset_at.is_some() && snap.rows[1].reset_at.is_none());
    assert!(sys.reads().is_empty());

    let signed_out = common::sys()
        .bin("claude", "/signed-out/claude")
        .on_run(|_, _| {
            Some(RunOutput::ok(
                r#"{"is_error":true,"num_turns":0,"result":"Not logged in"}"#,
            ))
        });
    let snap = one(&signed_out, &ApiKeys::default(), "claude");
    assert_eq!(snap.state.message(), Some("Run claude auth login"));

    // 질문으로 받아 토큰을 쓴 CLI 는 한 번만 부른다.
    let old = common::sys()
        .bin("claude", "/old/claude")
        .on_run(|_, _| {
            Some(RunOutput::ok(
                r#"{"is_error":false,"num_turns":1,"total_cost_usd":0.01,"result":"Current session: 1% used"}"#,
            ))
        });
    for _ in 0..2 {
        let snap = one(&old, &ApiKeys::default(), "claude");
        assert_eq!(snap.state.message(), Some("Update claude CLI"));
    }
    assert_eq!(old.calls().len(), 1);
}

#[test]
fn claude_reset_times_use_the_local_zone_and_the_nearest_year() {
    let seoul = |_: i64| 9 * 3600;
    let now = parse_iso("2026-12-23T03:00:00Z").unwrap();
    let reset = |at: &str| {
        let text = format!("Current session: 1% used · resets {at} (Asia/Seoul)");
        beamlink_usage::parsers::claude_usage_text(&text, now, &seoul)[0].reset_at
    };
    assert_eq!(reset("Dec 23 at 4:40pm"), parse_iso("2026-12-23T07:40:00Z"));
    assert_eq!(reset("Dec 25, 1am"), parse_iso("2026-12-24T16:00:00Z"));
    assert_eq!(reset("Jan 1 at 12am"), parse_iso("2026-12-31T15:00:00Z"));
    assert_eq!(reset("12pm"), parse_iso("2026-12-23T03:00:00Z"));
    assert_eq!(reset("11am"), parse_iso("2026-12-24T02:00:00Z"));
    assert_eq!(reset("soon"), None);
}
