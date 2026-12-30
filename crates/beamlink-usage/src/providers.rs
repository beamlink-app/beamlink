/*
 * AI 사용량 수집 경로 전환 (CLI 조회 + 비CLI 직접 API 키 입력)
 * - 변경 전 정책: 키체인(`/usr/bin/security`), sqlite DB(`state.vscdb`, `opencode.db`), 외부 CLI 자격 파일
 *   (`~/.claude/.credentials.json`, `~/.codex/auth.json`, `~/.config/gh/hosts.yml`, `~/.bailian/config.json` 등),
 *   로그인 셸(`$ZAI_API_KEY`)을 직접 읽어 API 를 호출하고 일부 OAuth 자격 파일을 갱신해 다시 썼다.
 * - 변경 후 정책: 사용량 조회 CLI 가 있는 제공자(Antigravity `agy`, Codex `codex`, Copilot `gh`, OpenCode Go
 *   `opencode`, Alibaba `bl`, Amp `amp`)는 CLI 실행 출력만 파싱하고, CLI 가 없는 제공자(Amp 미설치 포함)는
 *   사용자가 BeamLink 에 직접 저장한 `api-keys.json` 키만 사용한다. 키체인·sqlite·타 앱 자격 파일·셸 접근은
 *   모두 제거한다.
 * - 변경 이유: 민감한 개인정보·외부 자격증명 접근을 원천 차단하고, 각 제공자 공식 CLI 의 인증 경계를 존중하기 위해.
 * - 영향 범위: `beamlink-usage::providers::collect` 전체 15개 제공자 수집 경로 및 상태 문구.
 */
//! 제공자 수집기 — CLI 조회 또는 사용자가 직접 저장한 API 키로 사용량 [`Snapshot`]을 만든다.
//!
//! 키체인·브라우저 쿠키·sqlite DB·외부 앱 자격 파일·로그인 셸은 읽거나 쓰지 않는다.
//! 결과 문구는 고정이다: `Run …`, `API key needed`, `No usage data`, `Unable to fetch usage`,
//! `Rate limited until HH:MM` 등. 요청 내용이나 응답 본문을 문구에 넣지 않는다.

use beamlink_protocol::{Json, parse_json};

use crate::http::{self, HttpError, Request};
use crate::jsonw::{self, obj, s};
use crate::keys::ApiKeys;
use crate::parsers::{self, Parsed};
use crate::sys::Sys;
use crate::values::{V, format_number, format_plan_name, percent};
use crate::{CATALOG, NO_USAGE_DATA, Provider, Snapshot, State, UNABLE_TO_FETCH};

/// 외부 CLI 실행 제한 시간(ms).
pub const CLI_TIMEOUT_MS: u64 = 10_000;

const JSON: &str = "application/json";
const CODEIUM_SERVER: &str = "https://server.codeium.com";

const AGY_LOGIN: &str = "Run agy login";
const CODEX_LOGIN: &str = "Run codex login";
const GH_LOGIN: &str = "Run gh auth login";
const ALIBABA_LOGIN: &str = "Run bl auth login --console";
const OPENCODE_INSTALL: &str = "Install opencode CLI";
const CLAUDE_INSTALL: &str = "Install claude CLI";
const CLAUDE_LOGIN: &str = "Run claude auth login";
const CLAUDE_UPDATE: &str = "Update claude CLI";

/// 사용량을 모은다. `only`가 있으면 그 제공자만 실행한다. 제공자마다 스레드로
/// 병렬 수집하고 [`CATALOG`] 순서로 돌려준다.
pub fn collect(sys: &dyn Sys, keys: &ApiKeys, only: Option<&[&str]>) -> Vec<Snapshot> {
    let chosen: Vec<&Provider> = CATALOG
        .iter()
        .filter(|entry| only.is_none_or(|ids| ids.contains(&entry.id)))
        .collect();
    let ctx = Ctx { sys, keys };
    let ctx = &ctx;
    std::thread::scope(|scope| {
        let handles: Vec<_> = chosen
            .iter()
            .map(|&entry| (entry, scope.spawn(move || fetch(ctx, entry))))
            .collect();
        handles
            .into_iter()
            .map(|(entry, handle)| {
                handle
                    .join()
                    .unwrap_or_else(|_| Snapshot::error(entry, UNABLE_TO_FETCH, sys.now_ms()))
            })
            .collect()
    })
}

fn fetch(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    match provider.id {
        "antigravity" => antigravity(ctx, provider),
        "amp" => amp(ctx, provider),
        "claude" => claude(ctx, provider),
        "codex" => codex(ctx, provider),
        "copilot" => copilot(ctx, provider),
        "cursor" => cursor(ctx, provider),
        "devin" => devin(ctx, provider),
        "factory" => factory(ctx, provider),
        "grok" => grok(ctx, provider),
        "openrouter" => openrouter(ctx, provider),
        "opencode-go" => opencode_go(ctx, provider),
        "kimi" => kimi(ctx, provider),
        "minimax" => minimax(ctx, provider),
        "zai" => zai(ctx, provider),
        "alibaba" => alibaba(ctx, provider),
        _ => Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now()),
    }
}

struct Ctx<'a> {
    sys: &'a dyn Sys,
    keys: &'a ApiKeys,
}

impl Ctx<'_> {
    fn now(&self) -> i64 {
        self.sys.now_ms()
    }

    fn find_bin(&self, name: &str) -> Option<String> {
        self.sys.find_bin(name)
    }

    fn cli(&self, argv: &[&str]) -> Option<crate::sys::RunOutput> {
        self.sys.run(argv, None, CLI_TIMEOUT_MS)
    }

    fn http(&self, request: &Request) -> Result<Json, HttpError> {
        http::send(self.sys, request)
    }

    fn rate_limited(&self, provider: &Provider, until_ms: i64) -> Snapshot {
        Snapshot::rate_limited(
            provider,
            until_ms,
            self.now(),
            self.sys.utc_offset_secs(until_ms),
        )
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// 사용자가 저장한 API 키로 HTTP 사용량 엔드포인트를 조회한다.
fn fetch_with_key(
    ctx: &Ctx<'_>,
    provider: &Provider,
    unauthenticated: &str,
    request: impl FnOnce(&str) -> Request,
    parse: impl FnOnce(&Json) -> Parsed,
) -> Snapshot {
    let Some(token) = ctx.keys.get(provider.id) else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    match ctx.http(&request(token)) {
        Ok(json) => {
            let parsed = parse(&json);
            if parsed.rows.is_empty() {
                return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
            }
            Snapshot::available(
                provider,
                parsed.rows,
                &format_plan_name(&parsed.plan),
                ctx.now(),
            )
        }
        Err(HttpError::RateLimited { until_ms }) => ctx.rate_limited(provider, until_ms),
        Err(HttpError::Auth) => Snapshot::unavailable(provider, unauthenticated, ctx.now()),
        Err(HttpError::Failed) => Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now()),
    }
}

// ── CLI 기반 제공자 ──

/// Antigravity: `agy usage --json`.
fn antigravity(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(bin) = ctx.find_bin("agy") else {
        return Snapshot::unavailable(provider, AGY_LOGIN, ctx.now());
    };
    let Some(output) = ctx.cli(&[&bin, "usage", "--json"]) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    if output.status != 0 {
        return Snapshot::unavailable(provider, AGY_LOGIN, ctx.now());
    }
    let Ok(json) = parse_json(output.stdout.as_bytes()) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    let rows = parsers::antigravity(&json);
    if rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(provider, rows, "", ctx.now())
}

/// Codex: `codex app-server --stdio` JSON-RPC `account/rateLimits/read`.
fn codex(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(bin) = ctx.find_bin("codex") else {
        return Snapshot::unavailable(provider, CODEX_LOGIN, ctx.now());
    };
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"beamlink","version":"0.1.0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read","params":{}}"#,
    ];
    let Some(line) = ctx.sys.run_jsonrpc(
        &[&bin, "app-server", "--stdio"],
        &requests,
        2,
        CLI_TIMEOUT_MS,
    ) else {
        return Snapshot::unavailable(provider, CODEX_LOGIN, ctx.now());
    };
    let Ok(json) = parse_json(line.as_bytes()) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    if V::of(&json).get("error").truthy() {
        return Snapshot::unavailable(provider, CODEX_LOGIN, ctx.now());
    }
    let parsed = parsers::codex_rpc(&json);
    if parsed.rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(
        provider,
        parsed.rows,
        &format_plan_name(&parsed.plan),
        ctx.now(),
    )
}

/// Copilot: `gh api /copilot_internal/user`.
fn copilot(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(bin) = ctx.find_bin("gh") else {
        return Snapshot::unavailable(provider, GH_LOGIN, ctx.now());
    };
    let Some(output) = ctx.cli(&[&bin, "api", "/copilot_internal/user"]) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    if output.status != 0 {
        return Snapshot::unavailable(provider, GH_LOGIN, ctx.now());
    }
    let Ok(json) = parse_json(output.stdout.as_bytes()) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    let parsed = parsers::copilot(&json);
    if parsed.rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(
        provider,
        parsed.rows,
        &format_plan_name(&parsed.plan),
        ctx.now(),
    )
}

/// Alibaba: `bl usage token-plan --output json`.
fn alibaba(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(bin) = ctx.find_bin("bl") else {
        return Snapshot::unavailable(provider, ALIBABA_LOGIN, ctx.now());
    };
    let Some(output) = ctx.cli(&[&bin, "usage", "token-plan", "--output", "json"]) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    if output.status != 0 {
        return Snapshot::unavailable(provider, ALIBABA_LOGIN, ctx.now());
    }
    let Ok(json) = parse_json(output.stdout.as_bytes()) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    let result = parsers::alibaba(&json);
    if result.unauthenticated {
        Snapshot::unavailable(provider, ALIBABA_LOGIN, ctx.now())
    } else if result.parsed.rows.is_empty() {
        Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now())
    } else {
        Snapshot::available(provider, result.parsed.rows, &result.parsed.plan, ctx.now())
    }
}

/// OpenCode Go: `opencode stats --days 7|30 --models --cost --json`.
fn opencode_go(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    const WEEKLY: f64 = 30.0;
    const MONTHLY: f64 = 60.0;
    let Some(bin) = ctx.find_bin("opencode") else {
        return Snapshot::unavailable(provider, OPENCODE_INSTALL, ctx.now());
    };
    let query = |days: &str| -> Option<f64> {
        let output = ctx.cli(&[
            &bin, "stats", "--days", days, "--models", "--cost", "--json",
        ])?;
        if output.status != 0 {
            return None;
        }
        let json = parse_json(output.stdout.as_bytes()).ok()?;
        parsers::opencode_go_stats_cost(&json)
    };
    let weekly = query("7");
    let monthly = query("30");
    let mut rows = Vec::new();
    if let Some(cost) = weekly {
        rows.push(parsers::row(
            "Weekly",
            percent(Some(cost), Some(WEEKLY)),
            None,
            Some(format!("{} / 30 credits", format_number(cost))),
            Some(604_800.0),
        ));
    }
    if let Some(cost) = monthly {
        rows.push(parsers::row(
            "Monthly",
            percent(Some(cost), Some(MONTHLY)),
            None,
            Some(format!("{} / 60 credits", format_number(cost))),
            Some(2_592_000.0),
        ));
    }
    if rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(provider, rows, "Go", ctx.now())
}

/// Amp: CLI(`amp usage`) 우선, 없으면 직접 입력한 API 키로 조회.
fn amp(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    if let Some(bin) = ctx.find_bin("amp")
        && let Some(output) = ctx.cli(&[&bin, "usage"])
        && output.status == 0
    {
        let rows = parsers::amp_text(&output.stdout);
        if !rows.is_empty() {
            return Snapshot::available(provider, rows, "", ctx.now());
        }
    }
    fetch_with_key(
        ctx,
        provider,
        "Sign in to Amp",
        |token| {
            let body = obj(vec![
                ("method", s("userDisplayBalanceInfo")),
                ("params", obj(vec![])),
            ]);
            Request::post("https://ampcode.com/api/internal", jsonw::compact(&body))
                .header("Authorization", bearer(token))
                .header("Content-Type", JSON)
                .header("Accept", JSON)
        },
        parsers::amp,
    )
}

/// `/usage` 를 명령이 아니라 질문으로 받아 토큰을 쓴 claude CLI 의 경로. 앱을 다시 켤 때까지 부르지 않는다.
static CLAUDE_SPENDS: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/*
 * Claude 사용량 조회
 *
 * 변경 전 정책 - 사용량을 묻는 CLI 명령이 없다고 보고 OAuth token 을 직접 입력받아 API 를 불렀다.
 * 변경 후 정책 - `claude -p /usage` 의 글을 읽는다. 모델을 부르지 않아 토큰을 쓰지 않는다. 로그인은 CLI 것을 쓰고,
 *   hook 과 MCP 는 띄우지 않는다. 답에 turn 이나 비용이 있으면(명령을 모르는 옛 CLI) 다시 부르지 않는다.
 * 변경 이유 - 다른 제공자처럼 CLI 만 있으면 되게.
 * 영향 범위 - AI 사용량의 Claude. 저장해 둔 Claude token 은 더 쓰지 않는다.
 */
fn claude(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(bin) = ctx.find_bin("claude") else {
        return Snapshot::unavailable(provider, CLAUDE_INSTALL, ctx.now());
    };
    let spends = || CLAUDE_SPENDS.lock().unwrap_or_else(|e| e.into_inner());
    if spends().as_deref() == Some(bin.as_str()) {
        return Snapshot::unavailable(provider, CLAUDE_UPDATE, ctx.now());
    }
    let Some(output) = ctx.cli(&[
        &bin,
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ]) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    let Ok(json) = parse_json(output.stdout.as_bytes()) else {
        return Snapshot::unavailable(provider, CLAUDE_LOGIN, ctx.now());
    };
    let answer = V::of(&json);
    if ["num_turns", "total_cost_usd"]
        .iter()
        .any(|key| answer.get(key).num().unwrap_or(0.0) > 0.0)
    {
        *spends() = Some(bin);
        return Snapshot::unavailable(provider, CLAUDE_UPDATE, ctx.now());
    }
    if output.status != 0 || answer.get("is_error").truthy() {
        return Snapshot::unavailable(provider, CLAUDE_LOGIN, ctx.now());
    }
    let rows = parsers::claude_usage_text(
        answer.get("result").as_str().unwrap_or_default(),
        ctx.now(),
        &|at| ctx.sys.utc_offset_secs(at),
    );
    if rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(provider, rows, "", ctx.now())
}

// ── API 키 직접 입력 제공자 (사용량 조회 CLI 없음) ──

fn cursor(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    fetch_with_key(
        ctx,
        provider,
        "Sign in to Cursor",
        |token| {
            Request::post(
                "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
                "{}",
            )
            .header("Authorization", bearer(token))
            .header("Content-Type", JSON)
            .header("Connect-Protocol-Version", "1")
        },
        parsers::cursor,
    )
}

fn devin(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(api_key) = ctx.keys.get("devin") else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    let body = obj(vec![(
        "metadata",
        obj(vec![
            ("apiKey", s(api_key)),
            ("ideName", s("devin")),
            ("ideVersion", s("1.108.2")),
            ("extensionName", s("devin")),
            ("extensionVersion", s("1.108.2")),
            ("locale", s("en")),
        ]),
    )]);
    let request = Request::post(
        format!("{CODEIUM_SERVER}/exa.seat_management_pb.SeatManagementService/GetUserStatus"),
        jsonw::compact(&body),
    )
    .header("Content-Type", JSON)
    .header("Connect-Protocol-Version", "1");
    match ctx.http(&request) {
        Ok(json) => {
            let parsed = parsers::devin(&json);
            if parsed.rows.is_empty() {
                Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now())
            } else {
                Snapshot::available(provider, parsed.rows, &parsed.plan, ctx.now())
            }
        }
        Err(HttpError::RateLimited { until_ms }) => ctx.rate_limited(provider, until_ms),
        Err(HttpError::Auth) => Snapshot::unavailable(provider, "Sign in to Devin", ctx.now()),
        Err(HttpError::Failed) => Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now()),
    }
}

fn factory(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    fetch_with_key(
        ctx,
        provider,
        "Sign in to Factory",
        |token| {
            Request::post(
                "https://api.factory.ai/api/organization/subscription/usage",
                "{}",
            )
            .header("Authorization", bearer(token))
            .header("Accept", JSON)
            .header("Content-Type", JSON)
        },
        parsers::factory,
    )
}

fn grok(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(token) = ctx.keys.get("grok") else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    let request = |url: &str| {
        Request::get(url)
            .header("Authorization", bearer(token))
            .header("X-XAI-Token-Auth", "xai-grok-cli")
            .header("Accept", JSON)
    };
    match ctx.http(&request(
        "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
    )) {
        Ok(json) => {
            let rows = parsers::grok(&json);
            if rows.is_empty() {
                return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
            }
            let plan = ctx
                .http(&request("https://cli-chat-proxy.grok.com/v1/settings"))
                .ok()
                .and_then(|json| V::of(&json).get("subscription_tier_display").non_empty())
                .map(|plan| format_plan_name(&plan))
                .unwrap_or_default();
            Snapshot::available(provider, rows, &plan, ctx.now())
        }
        Err(HttpError::RateLimited { until_ms }) => ctx.rate_limited(provider, until_ms),
        Err(HttpError::Auth) => Snapshot::unavailable(provider, "Sign in to Grok", ctx.now()),
        Err(HttpError::Failed) => Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now()),
    }
}

fn openrouter(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(key) = ctx.keys.get("openrouter") else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    let request = |url: &str| {
        Request::get(url)
            .header("Authorization", bearer(key))
            .header("Accept", JSON)
    };
    let credits = match ctx.http(&request("https://openrouter.ai/api/v1/credits")) {
        Ok(json) => json,
        Err(HttpError::RateLimited { until_ms }) => return ctx.rate_limited(provider, until_ms),
        Err(HttpError::Auth) => {
            return Snapshot::unavailable(provider, "Sign in to OpenRouter", ctx.now());
        }
        Err(HttpError::Failed) => return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now()),
    };
    let key_info = ctx
        .http(&request("https://openrouter.ai/api/v1/key"))
        .ok()
        .map(|json| parsers::openrouter_key(&json))
        .unwrap_or_default();
    let mut rows = parsers::openrouter_credits(&credits);
    rows.extend(key_info.rows);
    if rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(provider, rows, &key_info.plan, ctx.now())
}

fn kimi(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    fetch_with_key(
        ctx,
        provider,
        "Sign in to Kimi",
        |token| {
            Request::get("https://api.kimi.com/coding/v1/usages")
                .header("Authorization", bearer(token))
                .header("Accept", JSON)
        },
        parsers::kimi,
    )
}

fn minimax(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(token) = ctx.keys.get("minimax") else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    for host in ["api.minimax.io", "www.minimax.io"] {
        let snapshot = match ctx.http(
            &Request::get(format!(
                "https://{host}/v1/api/openplatform/coding_plan/remains"
            ))
            .header("Authorization", bearer(token))
            .header("Accept", JSON),
        ) {
            Ok(json) => {
                let parsed = parsers::minimax(&json);
                if parsed.rows.is_empty() {
                    Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now())
                } else {
                    Snapshot::available(
                        provider,
                        parsed.rows,
                        &format_plan_name(&parsed.plan),
                        ctx.now(),
                    )
                }
            }
            Err(HttpError::RateLimited { until_ms }) => ctx.rate_limited(provider, until_ms),
            Err(HttpError::Auth) => {
                Snapshot::unavailable(provider, "Sign in to MiniMax", ctx.now())
            }
            Err(HttpError::Failed) => Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now()),
        };
        if !matches!(snapshot.state, State::Error(_)) {
            return snapshot;
        }
    }
    Snapshot::unavailable(provider, UNABLE_TO_FETCH, ctx.now())
}

fn zai(ctx: &Ctx<'_>, provider: &Provider) -> Snapshot {
    let Some(token) = ctx.keys.get("zai") else {
        return Snapshot::api_key_missing(provider, ctx.now());
    };
    let authorization = if token
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("bearer "))
    {
        token.to_string()
    } else {
        bearer(token)
    };
    let request = |path: &str| {
        Request::get(format!("https://api.z.ai{path}"))
            .header("Authorization", authorization.clone())
            .header("Accept", JSON)
    };
    let subscription = ctx.http(&request("/api/biz/subscription/list"));
    let quota = ctx.http(&request("/api/monitor/usage/quota/limit"));
    let (Ok(subscription), Ok(quota)) = (subscription, quota) else {
        return Snapshot::error(provider, UNABLE_TO_FETCH, ctx.now());
    };
    let plan = parsers::zai_plan(&subscription);
    let rows = parsers::zai(&quota, ctx.now());
    if rows.is_empty() {
        return Snapshot::unavailable(provider, NO_USAGE_DATA, ctx.now());
    }
    Snapshot::available(provider, rows, &plan, ctx.now())
}
