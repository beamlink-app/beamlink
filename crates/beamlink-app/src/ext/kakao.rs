//! KakaoTalk 대화 → 이슈. 카카오톡 데이터를 읽고 AI 초안을 만드는 일은 로컬 `kakao-linear` CLI
//! (KakaoToLinear)가 한다 — 이 모듈은 그 CLI 를 찾아 부르고, 결과(`--json` 봉투의 `data`)를 페이지에 넘긴다.
//!
//! - 페이지는 동작 이름과 값만 보낸다(`kakao.messages {room}` 등). CLI 인자는 여기서 만든다: id 는 정해진 글자만, 글은
//!   길이 제한. 페이지가 임의 하위 명령·옵션을 넣을 수 없다.
//! - 찾는 곳: PATH(+ 흔한 설치 위치) → `~/.local/bin` → `/opt/homebrew/bin` → `/usr/local/bin` → `(~)/Applications/
//!   KakaoToLinear.app/Contents/MacOS`. 없으면 오류 코드 `kakao-no-cli`(페이지가 설치 단추를 보인다).
//! - 카카오톡 데이터를 못 읽으면(CLI 오류에 "Full Disk Access") 오류 코드 `kakao-fda`(설정 열기 단추).
//! - 설치(`kakao.install`): 릴리스 zip 과 sha256 을 내려받아 맞춰 보고(받다 깨진 것만 잡는다), 실행 파일·프레임워크가
//!   기대한 Apple 팀으로 서명됐는지 `codesign` 으로 확인한 뒤에야 `~/.local/share/kakao-linear` 에 두고 `~/.local/bin`
//!   에 링크한다 — 서명이 파일과 만든 사람을 잇는 고리다.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use beamlink_git::run::run_process;
use beamlink_protocol::{Json, parse_json};

use super::bridge::BridgeError;

const NAME: &str = "kakao-linear";
const RELEASE: &str = "https://github.com/wjchoi87/KakaoToLinear/releases/latest/download/kakao-linear-macos-arm64.zip";
const TEAM: &str = "4N5S7KDZ56";
const FDA_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";
/// 시험용 CLI 경로(절대 경로의 실행 파일일 때만).
const CLI_ENV: &str = "BEAMLINK_KAKAO_CLI";
/// 우선순위 이름(Linear 0~4 순서).
const PRIORITIES: [&str; 5] = ["none", "urgent", "high", "medium", "low"];
/// 한 번에 불러오는 사진 수.
const IMAGE_BATCH: usize = 12;
/// 덧붙일 지시 글 한도.
const TEXT_LIMIT: usize = 4000;

const QUICK: Duration = Duration::from_secs(60);
/// AI 정리는 CLI 안에서 두 번(근거 분석 → 이슈 작성) 돌고 한 번에 10분까지 기다린다. 먼저 끊지 않게 그보다 길게 둔다.
const AI: Duration = Duration::from_secs(1260);
/// `compose` 가 덧붙일 말(`--instruction`)을 받는 첫 CLI 버전. 그 전 버전은 말없이 무시한다.
const COMPOSE_INSTRUCTION_SINCE: [u32; 3] = [0, 5, 4];

fn s(text: &str) -> Json {
    Json::String(text.to_string())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// CLI 위치(위 순서). 없으면 None.
pub fn locate_cli(home: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(CLI_ENV).map(PathBuf::from)
        && path.is_absolute()
        && is_executable(&path)
    {
        return Some(path);
    }
    let candidates = [
        beamlink_git::run::locate(NAME),
        Some(home.join(".local/bin").join(NAME)),
        Some(PathBuf::from("/opt/homebrew/bin").join(NAME)),
        Some(PathBuf::from("/usr/local/bin").join(NAME)),
        Some(PathBuf::from("/Applications/KakaoToLinear.app/Contents/MacOS").join(NAME)),
        Some(
            home.join("Applications/KakaoToLinear.app/Contents/MacOS")
                .join(NAME),
        ),
    ];
    candidates.into_iter().flatten().find(|p| is_executable(p))
}

/// CLI 에 넘길 id(방·메시지·초안·첨부·팀·프로젝트·상태·AI 제공자·모델): 영숫자와 `. _ : / -`, `-` 로 시작하지 않음.
pub fn token(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-')))
    .then_some(value)
}

fn arg<'a>(args: &'a Json, key: &str) -> Result<&'a str, BridgeError> {
    args.get(key)
        .and_then(Json::as_str)
        .and_then(token)
        .ok_or_else(|| BridgeError::bad_args(format!("{key} is invalid")))
}

fn optional<'a>(args: &'a Json, key: &str) -> Result<Option<&'a str>, BridgeError> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(v)) if v.is_empty() => Ok(None),
        Some(_) => arg(args, key).map(Some),
    }
}

/// 덧붙일 지시 글(앞뒤 공백 제거, NUL 없음, 4000자 이하). 비면 None.
pub fn text_arg(args: &Json, key: &str) -> Result<Option<String>, BridgeError> {
    let text = args
        .get(key)
        .and_then(Json::as_str)
        .unwrap_or_default()
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.contains('\0') || text.chars().count() > TEXT_LIMIT {
        return Err(BridgeError::bad_args(format!("{key} is too long")));
    }
    Ok(Some(text.to_string()))
}

/// AI 제공자·모델 인자(없으면 앱 설정).
fn ai_args(args: &Json) -> Result<Vec<String>, BridgeError> {
    let mut out = Vec::new();
    if let Some(provider) = optional(args, "provider")? {
        out.extend(["--provider".into(), provider.into()]);
    }
    if let Some(model) = optional(args, "model")? {
        out.extend(["--model".into(), model.into()]);
    }
    Ok(out)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// CLI 한 번 부를 인자와 시간 제한(여러 번 부르는 동작은 따로).
pub fn command(verb: &str, args: &Json) -> Result<(Vec<String>, Duration), BridgeError> {
    Ok(match verb {
        "kakao.favorite" => {
            let on = matches!(args.get("on"), Some(Json::Bool(true)));
            let room = arg(args, "room")?;
            (
                strings(&[
                    "rooms",
                    if on { "favorite" } else { "unfavorite" },
                    "--room",
                    room,
                ]),
                QUICK,
            )
        }
        "kakao.messages" => {
            let mut out = strings(&[
                "messages",
                "list",
                "--room",
                arg(args, "room")?,
                "--limit",
                "100",
            ]);
            if let Some(before) = optional(args, "before")? {
                out.extend(strings(&["--before", before]));
            }
            (out, QUICK)
        }
        "kakao.providers" => (strings(&["ai", "providers"]), QUICK),
        "kakao.models" => (
            strings(&["ai", "models", "--provider", arg(args, "provider")?]),
            QUICK,
        ),
        "kakao.revise" => {
            let instruction = text_arg(args, "instruction")?
                .ok_or_else(|| BridgeError::bad_args("instruction is required"))?;
            let mut out = strings(&["revise", "--draft", arg(args, "draft")?, "--instruction"]);
            out.push(instruction);
            out.extend(ai_args(args)?);
            (out, AI)
        }
        "kakao.linearPreview" => (
            strings(&[
                "linear",
                "create",
                "--draft",
                arg(args, "draft")?,
                "--team",
                arg(args, "team")?,
                "--dry-run",
            ]),
            QUICK,
        ),
        "kakao.linearCreate" => {
            let priority = args
                .get("priority")
                .and_then(Json::integer)
                .and_then(|p| usize::try_from(p).ok())
                .and_then(|p| PRIORITIES.get(p))
                .copied()
                .unwrap_or("none");
            let mut out = strings(&[
                "linear",
                "create",
                "--draft",
                arg(args, "draft")?,
                "--team",
                arg(args, "team")?,
                "--priority",
                priority,
            ]);
            if let Some(project) = optional(args, "project")? {
                out.extend(strings(&["--project", project]));
            }
            if let Some(status) = optional(args, "status")? {
                out.extend(strings(&["--status", status]));
            }
            if let Some(assignee) = optional(args, "assignee")? {
                out.extend(strings(&["--assignee", assignee]));
            }
            (out, Duration::from_secs(180))
        }
        other => return Err(BridgeError::unknown_verb(other)),
    })
}

/// CLI 하나 부르기 → 봉투의 `data`. 실패하면 오류 문장(카카오톡 권한 문제는 `kakao-fda`).
pub fn run(bin: &Path, args: &[String], timeout: Duration) -> Result<Json, BridgeError> {
    let mut full = args.to_vec();
    full.push("--json".into());
    let out = run_process(bin, &full, None, None, &[], timeout)
        .map_err(|e| BridgeError::new("kakao-failed", e.to_string()))?;
    if !out.succeeded() {
        let message = if out.stderr.trim().is_empty() {
            out.text()
        } else {
            out.stderr.clone()
        };
        let message = message.trim().chars().take(600).collect::<String>();
        let message = if message.is_empty() {
            format!("exit {}", out.status)
        } else {
            message
        };
        if message.to_lowercase().contains("full disk access") {
            return Err(BridgeError::new("kakao-fda", message));
        }
        return Err(BridgeError::new("kakao-failed", message));
    }
    let value = parse_json(&out.stdout).map_err(|_| {
        BridgeError::new(
            "kakao-failed",
            "kakao-linear printed something that is not JSON",
        )
    })?;
    Ok(value.get("data").cloned().unwrap_or(value))
}

fn home() -> Result<PathBuf, BridgeError> {
    std::env::var("HOME")
        .ok()
        .filter(|h| h.starts_with('/'))
        .map(PathBuf::from)
        .ok_or_else(|| BridgeError::new("no-home", "HOME is not set"))
}

fn cli(home: &Path) -> Result<PathBuf, BridgeError> {
    locate_cli(home)
        .ok_or_else(|| BridgeError::new("kakao-no-cli", "kakao-linear is not installed"))
}

/// 대화방 목록과 즐겨찾기 id(즐겨찾기는 없어도 된다).
fn rooms(bin: &Path) -> Result<Json, BridgeError> {
    let list = run(bin, &strings(&["rooms", "list", "--limit", "200"]), QUICK)?;
    let favorites = run(
        bin,
        &strings(&["rooms", "favorites", "--limit", "1000"]),
        QUICK,
    )
    .ok()
    .and_then(|f| match f {
        Json::Array(items) => Some(items),
        _ => None,
    })
    .unwrap_or_default()
    .iter()
    .filter_map(|r| r.get("id").and_then(Json::as_str).map(s))
    .collect();
    Ok(Json::Object(vec![
        ("rooms".into(), list),
        ("favorites".into(), Json::Array(favorites)),
    ]))
}

/// 글에 처음 나오는 `x.y.z` 가 `least` 이상인가(못 찾으면 아니다).
fn version_at_least(text: &str, least: [u32; 3]) -> bool {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find_map(|word| {
            let parts: Vec<u32> = word
                .split('.')
                .map(|p| p.parse().ok())
                .collect::<Option<_>>()?;
            <[u32; 3]>::try_from(parts).ok()
        })
        .is_some_and(|version| version >= least)
}

fn composes_with_instruction(bin: &Path) -> bool {
    run_process(bin, &strings(&["--version"]), None, None, &[], QUICK).is_ok_and(|out| {
        out.succeeded() && version_at_least(&out.text(), COMPOSE_INSTRUCTION_SINCE)
    })
}

/*
 * 덧붙일 말이 있는 초안
 *
 * 변경 전 정책 - 초안을 만든 뒤 덧붙일 말로 고치기(`revise`)를 한 번 더 불러 AI 가 세 번 돌았다.
 * 변경 후 정책 - 초안을 만들 때 함께 넘긴다(`compose --instruction`). 받지 못하는 옛 CLI 에서만 지금까지처럼 고친다.
 * 변경 이유 - AI 정리가 오래 걸렸다.
 * 영향 범위 - 덧붙일 말을 쓴 카카오톡 초안.
 */
/// 고른 메시지로 초안 만들기: source create → compose(옛 CLI 에서 덧붙일 말이 있으면 → revise).
fn compose(bin: &Path, args: &Json) -> Result<Json, BridgeError> {
    let room = arg(args, "room")?;
    let Some(Json::Array(ids)) = args.get("messages") else {
        return Err(BridgeError::bad_args("messages is required"));
    };
    if ids.is_empty() || ids.len() > 1000 {
        return Err(BridgeError::bad_args("pick 1 to 1000 messages"));
    }
    let mut source = strings(&["source", "create", "--room", room]);
    for id in ids {
        let id = id
            .as_str()
            .and_then(token)
            .ok_or_else(|| BridgeError::bad_args("a message id is invalid"))?;
        source.extend(strings(&["--message", id]));
    }
    let ai = ai_args(args)?;
    let extra = text_arg(args, "extra")?;
    let made = run(bin, &source, Duration::from_secs(120))?;
    let source_id = made
        .get("sourceId")
        .and_then(Json::as_str)
        .and_then(token)
        .ok_or_else(|| BridgeError::new("kakao-failed", "kakao-linear returned no source id"))?
        .to_string();
    let mut compose = strings(&["compose", "--source", &source_id]);
    let mut later = extra;
    if later.is_some() && composes_with_instruction(bin) {
        compose.push("--instruction".into());
        compose.extend(later.take());
    }
    compose.extend(ai.clone());
    let mut draft = run(bin, &compose, AI)?;
    if let Some(extra) = later {
        let id = draft
            .get("id")
            .and_then(Json::as_str)
            .and_then(token)
            .ok_or_else(|| BridgeError::new("kakao-failed", "kakao-linear returned no draft id"))?
            .to_string();
        let mut revise = strings(&["revise", "--draft", &id, "--instruction"]);
        revise.push(extra);
        revise.extend(ai);
        draft = run(bin, &revise, AI)?;
    }
    Ok(draft)
}

/// 전용 임시 폴더(0700, 끝나면 지운다).
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Result<Self, BridgeError> {
        use std::os::unix::fs::DirBuilderExt as _;
        let dir =
            std::env::temp_dir().join(format!("bl-{tag}-{}", super::delegate_api::new_token()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| BridgeError::new("io-failed", e.to_string()))?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 사진(첨부 id → 520px JPEG data URL, 못 불러오면 null). 한 번에 12장까지.
fn images(bin: &Path, args: &Json) -> Result<Json, BridgeError> {
    let Some(Json::Array(ids)) = args.get("ids") else {
        return Err(BridgeError::bad_args("ids is required"));
    };
    let ids: Vec<&str> = ids
        .iter()
        .filter_map(|v| v.as_str().and_then(token))
        .filter(|id| !id.contains('/') && !id.contains(".."))
        .take(IMAGE_BATCH)
        .collect();
    let scratch = Scratch::new("klimg")?;
    let mut out = Vec::new();
    for id in ids {
        let folder = scratch.0.join(id);
        let picture = (|| {
            std::fs::create_dir(&folder).ok()?;
            let folder_text = folder.display().to_string();
            run(
                bin,
                &strings(&["attachment", "get", "--id", id, "--output", &folder_text]),
                QUICK,
            )
            .ok()?;
            let original = std::fs::read_dir(&folder)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.is_file())?;
            let small = scratch.0.join(format!("{id}.jpg"));
            let shrunk = run_process(
                Path::new("/usr/bin/sips"),
                &[
                    "-Z".to_string(),
                    "520".into(),
                    "-s".into(),
                    "format".into(),
                    "jpeg".into(),
                    original.display().to_string(),
                    "--out".into(),
                    small.display().to_string(),
                ],
                None,
                None,
                &[],
                QUICK,
            )
            .ok()?;
            if !shrunk.succeeded() {
                return None;
            }
            let bytes = std::fs::read(&small).ok()?;
            Some(format!("data:image/jpeg;base64,{}", STANDARD.encode(bytes)))
        })();
        out.push((id.to_string(), picture.map_or(Json::Null, |p| s(&p))));
    }
    Ok(Json::Object(out))
}

fn step(exe: &str, args: &[String], timeout: Duration) -> Result<String, BridgeError> {
    let out = run_process(Path::new(exe), args, None, None, &[], timeout)
        .map_err(|e| BridgeError::new("kakao-install-failed", e.to_string()))?;
    if !out.succeeded() {
        let name = Path::new(exe)
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(BridgeError::new(
            "kakao-install-failed",
            format!(
                "{name}: {}",
                out.stderr.trim().chars().take(300).collect::<String>()
            ),
        ));
    }
    Ok(format!("{}{}", out.text(), out.stderr))
}

/// 서명이 유효하고 기대한 팀인가.
fn signed_by_team(path: &Path) -> Result<(), BridgeError> {
    let p = path.display().to_string();
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    step(
        "/usr/bin/codesign",
        &strings(&["--verify", "--strict", &p]),
        QUICK,
    )
    .map_err(|_| {
        BridgeError::new(
            "kakao-install-failed",
            format!("signature check failed: {name}"),
        )
    })?;
    let details = step("/usr/bin/codesign", &strings(&["-dvv", &p]), QUICK)?;
    let team = details
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .unwrap_or_default();
    if team.trim() != TEAM {
        return Err(BridgeError::new(
            "kakao-install-failed",
            format!("unexpected signer: {name}"),
        ));
    }
    Ok(())
}

/// 최신 릴리스를 내려받아 확인한 뒤 설치한다. 버전 문장을 돌려준다.
fn install(home: &Path) -> Result<Json, BridgeError> {
    let scratch = Scratch::new("klinstall")?;
    let zip = scratch.0.join("cli.zip");
    let sum = scratch.0.join("cli.sha256");
    for (url, to) in [
        (RELEASE.to_string(), &zip),
        (format!("{RELEASE}.sha256"), &sum),
    ] {
        step(
            "/usr/bin/curl",
            &strings(&[
                "-fsSL",
                "--max-time",
                "120",
                "-o",
                &to.display().to_string(),
                &url,
            ]),
            Duration::from_secs(150),
        )?;
    }
    let want = std::fs::read_to_string(&sum)
        .map_err(|e| BridgeError::new("kakao-install-failed", e.to_string()))?;
    let want = want
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let got = step(
        "/usr/bin/shasum",
        &strings(&["-a", "256", &zip.display().to_string()]),
        QUICK,
    )?;
    let got = got
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if want.is_empty() || want != got {
        return Err(BridgeError::new(
            "kakao-install-failed",
            "checksum mismatch",
        ));
    }
    let unpacked = scratch.0.join("x");
    step(
        "/usr/bin/unzip",
        &strings(&[
            "-oq",
            &zip.display().to_string(),
            "-d",
            &unpacked.display().to_string(),
        ]),
        QUICK,
    )?;
    let binary = unpacked.join(NAME);
    if !binary.is_file() {
        return Err(BridgeError::new(
            "kakao-install-failed",
            "kakao-linear missing from the download",
        ));
    }
    signed_by_team(&binary)?;
    for entry in std::fs::read_dir(&unpacked)
        .map_err(|e| BridgeError::new("io-failed", e.to_string()))?
        .flatten()
    {
        if entry.path().extension().is_some_and(|x| x == "framework") {
            signed_by_team(&entry.path())?;
        }
    }
    let target = home.join(".local/share/kakao-linear");
    let bin_dir = home.join(".local/bin");
    for dir in [&target, &bin_dir] {
        std::fs::create_dir_all(dir).map_err(|e| BridgeError::new("io-failed", e.to_string()))?;
    }
    step(
        "/bin/cp",
        &strings(&[
            "-R",
            &format!("{}/.", unpacked.display()),
            &format!("{}/", target.display()),
        ]),
        QUICK,
    )?;
    let installed = target.join(NAME);
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755));
    }
    let link = bin_dir.join(NAME);
    if link.symlink_metadata().is_ok() {
        std::fs::remove_file(&link).map_err(|e| BridgeError::new("io-failed", e.to_string()))?;
    }
    std::os::unix::fs::symlink(&installed, &link)
        .map_err(|e| BridgeError::new("io-failed", e.to_string()))?;
    let version = step(
        &installed.display().to_string(),
        &strings(&["--version"]),
        QUICK,
    )?;
    Ok(Json::Object(vec![("version".into(), s(version.trim()))]))
}

/// verb 하나(막는다 — 호스트가 백그라운드에서 부른다).
pub fn dispatch(verb: &str, args: &Json) -> Result<Json, BridgeError> {
    let home = home()?;
    match verb {
        "kakao.status" => Ok(Json::Object(vec![(
            "installed".into(),
            Json::Bool(locate_cli(&home).is_some()),
        )])),
        "kakao.install" => install(&home),
        "kakao.openFda" => step("/usr/bin/open", &strings(&[FDA_URL]), QUICK).map(|_| Json::Null),
        "kakao.rooms" => rooms(&cli(&home)?),
        "kakao.compose" => compose(&cli(&home)?, args),
        "kakao.images" => images(&cli(&home)?, args),
        "kakao.linearCreate" => {
            let mut args = args.clone();
            if matches!(args.get("assignToMe"), Some(Json::Bool(true)))
                && let Json::Object(fields) = &mut args
            {
                fields.push(("assignee".into(), s(&super::linear::my_id()?)));
            }
            let (cli_args, timeout) = command(verb, &args)?;
            run(&cli(&home)?, &cli_args, timeout)
        }
        _ => {
            let (cli_args, timeout) = command(verb, args)?;
            run(&cli(&home)?, &cli_args, timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json {
        parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn tokens_and_commands_are_built_by_the_app() {
        assert!(token("room-12").is_some() && token("a/b:c.d_e").is_some());
        assert!(
            token("-x").is_none()
                && token("").is_none()
                && token("a b").is_none()
                && token("a;b").is_none()
        );
        let (args, _) = command("kakao.messages", &json(r#"{"room":"r1","before":"m9"}"#)).unwrap();
        assert_eq!(
            args,
            [
                "messages", "list", "--room", "r1", "--limit", "100", "--before", "m9"
            ]
        );
        let (args, timeout) =
            command("kakao.revise", &json(r#"{"draft":"d1","instruction":"  -drop PC\nkeep tablet ","provider":"openai","model":""}"#))
                .unwrap();
        assert_eq!(
            args,
            [
                "revise",
                "--draft",
                "d1",
                "--instruction",
                "-drop PC\nkeep tablet",
                "--provider",
                "openai"
            ]
        );
        assert_eq!(timeout, AI);
        let (args, _) = command(
            "kakao.linearCreate",
            &json(r#"{"draft":"d1","team":"ENG","priority":2,"project":"p1","status":"","assignee":"u1"}"#),
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "linear",
                "create",
                "--draft",
                "d1",
                "--team",
                "ENG",
                "--priority",
                "high",
                "--project",
                "p1",
                "--assignee",
                "u1"
            ]
        );
        let (args, _) = command(
            "kakao.linearPreview",
            &json(r#"{"draft":"d1","team":"ENG"}"#),
        )
        .unwrap();
        assert_eq!(args.last().map(String::as_str), Some("--dry-run"));
        for bad in [
            ("kakao.messages", r#"{"room":"--all"}"#),
            ("kakao.revise", r#"{"draft":"d1","instruction":" "}"#),
            ("kakao.models", r#"{"provider":"a b"}"#),
            (
                "kakao.linearCreate",
                r#"{"draft":"d1","team":"ENG","project":"x;y"}"#,
            ),
        ] {
            assert_eq!(
                command(bad.0, &json(bad.1)).unwrap_err().code,
                "bad-args",
                "{bad:?}"
            );
        }
        assert!(command("kakao.whatever", &Json::Null).is_err());
        assert!(text_arg(&json(&format!(r#"{{"t":"{}"}}"#, "a".repeat(4001))), "t").is_err());
    }

    #[test]
    fn cli_versions_compare_by_number() {
        let least = COMPOSE_INSTRUCTION_SINCE;
        assert!(version_at_least("kakao-linear 0.5.4", least));
        assert!(version_at_least("0.10.0 (12)", least));
        assert!(!version_at_least("kakao-linear 0.5.3", least));
        assert!(!version_at_least("unknown", least));
    }

    /// 가짜 CLI(셸 스크립트)로: 봉투 풀기, 오류·권한 오류 구분, 초안 만들기 순서, 사진 줄이기.
    #[test]
    fn runs_a_fake_cli() {
        let scratch = Scratch::new("kltest").unwrap();
        let log = scratch.0.join("log");
        let bin = scratch.0.join("kakao-linear");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
case "$1 $2" in
  "rooms list") echo '{{"data":[{{"id":"r1","title":"Team"}}]}}';;
  "rooms favorites") echo '{{"data":[{{"id":"r1"}}]}}';;
  "source create") echo '{{"data":{{"sourceId":"s1"}}}}';;
  "compose --source") echo '{{"data":{{"id":"d1","title":"First"}}}}';;
  "revise --draft") echo '{{"data":{{"id":"d2","title":"Second"}}}}';;
  "messages list") echo 'Full Disk Access is required' >&2; exit 2;;
  "attachment get") cp /System/Library/CoreServices/CoreTypes.bundle/Contents/Resources/GenericDocumentIcon.icns "$6/x.icns"; echo '{{"data":{{}}}}';;
  *) echo nope >&2; exit 1;;
esac
"#,
            log = log.display()
        );
        std::fs::write(&bin, script).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let got = rooms(&bin).unwrap();
        assert_eq!(got.get("favorites"), Some(&json(r#"["r1"]"#)));
        let draft = compose(
            &bin,
            &json(r#"{"room":"r1","messages":["m1","m2"],"provider":"openai","extra":"urgent"}"#),
        )
        .unwrap();
        assert_eq!(
            draft.get("id").and_then(Json::as_str),
            Some("d2"),
            "덧붙일 말이 있으면 revise 결과"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("source create --room r1 --message m1 --message m2 --json"),
            "{calls}"
        );
        assert!(
            calls.contains("compose --source s1 --provider openai --json"),
            "{calls}"
        );
        assert!(
            calls.contains("revise --draft d1 --instruction urgent --provider openai --json"),
            "{calls}"
        );
        // 덧붙일 말을 받는 CLI 면 한 번에 넘기고 고치기를 부르지 않는다.
        let script = std::fs::read_to_string(&bin).unwrap();
        let newer = script.replace(
            "case \"$1 $2\" in",
            "[ \"$1\" = --version ] && { echo 'kakao-linear 0.5.4'; exit 0; }\ncase \"$1 $2\" in",
        );
        assert_ne!(script, newer);
        std::fs::write(&bin, newer).unwrap();
        std::fs::write(&log, "").unwrap();
        let draft = compose(
            &bin,
            &json(r#"{"room":"r1","messages":["m1"],"provider":"openai","extra":"urgent"}"#),
        )
        .unwrap();
        assert_eq!(draft.get("id").and_then(Json::as_str), Some("d1"));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("compose --source s1 --instruction urgent --provider openai --json")
                && !calls.contains("revise"),
            "{calls}"
        );
        let error = run(&bin, &strings(&["messages", "list"]), QUICK).unwrap_err();
        assert_eq!(error.code, "kakao-fda");
        assert_eq!(
            run(&bin, &strings(&["bogus", "x"]), QUICK)
                .unwrap_err()
                .code,
            "kakao-failed"
        );
        let pictures = images(&bin, &json(r#"{"ids":["a1","../x","b/2"]}"#)).unwrap();
        let Json::Object(items) = pictures else {
            panic!()
        };
        assert_eq!(items.len(), 1, "경로처럼 보이는 id 는 뺀다");
        assert!(
            items[0]
                .1
                .as_str()
                .is_some_and(|u| u.starts_with("data:image/jpeg;base64,")),
            "{items:?}"
        );
    }
}
