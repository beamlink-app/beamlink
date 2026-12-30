//! 내장 웹 표면의 격리 규칙. WebKit 없이 시험한다.
//!
//! - 스킴 `beamlink-ext://<주인>/<경로>` — 주인(내장 기능 이름)마다 origin 이 다르다. 표면은 자기 주인의
//!   자산만 읽고(스킴 핸들러가 주인을 검사), 다른 origin 으로 내비게이션하지 못한다.
//! - 경로는 내장 자산 표의 이름만: 영문·숫자·`._-`·`/`, 빈 조각·`.`·`..`·점으로 시작하는 조각 거부.
//! - 응답 머리: MIME, CSP(자기 origin·data·blob 만, 인라인 스크립트·eval 없음), 캐시 끔.
//! - 페이지→앱 메시지는 1 MiB 이하, 표면마다 답을 기다리는 요청 128개까지.

/// 내장 표면 URL 스킴.
pub const SCHEME: &str = "beamlink-ext";
/// 페이지가 보내는 메시지 하나의 상한(바이트).
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// 표면 하나가 답을 기다리게 할 수 있는 요청 수.
pub const MAX_PENDING: usize = 128;

/// 주인 이름: 소문자·숫자·`-`, 1~32자.
pub fn valid_owner(owner: &str) -> bool {
    (1..=32).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `beamlink-ext://<주인>/<경로>[?…][#…]` → (주인, 정규화된 경로). 경로가 비거나 `/` 로 끝나면 `index.html`.
/// 규칙에 맞지 않으면 None.
pub fn parse_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix(SCHEME)?.strip_prefix("://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (owner, path) = match rest.split_once('/') {
        Some((owner, path)) => (owner, path),
        None => (rest, ""),
    };
    let owner = owner.to_ascii_lowercase();
    if !valid_owner(&owner) {
        return None;
    }
    Some((owner, normalize_path(path)?))
}

/// 자산 경로 정규화. 빈 경로·`/` 로 끝나는 경로는 그 폴더의 `index.html`.
pub fn normalize_path(path: &str) -> Option<String> {
    let mut path = path.to_string();
    if path.is_empty() || path.ends_with('/') {
        path.push_str("index.html");
    }
    if path.len() > 512 || path.starts_with('/') {
        return None;
    }
    let ok_bytes = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    let ok_parts = path
        .split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.'));
    (ok_bytes && ok_parts).then_some(path)
}

/// 확장자로 MIME. 모르는 것은 `application/octet-stream`.
pub fn mime(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// 내장 페이지 CSP: 자기 origin·data·blob 만. 스크립트는 자기 파일만(인라인·eval 없음), 스타일은 인라인 허용,
/// 외부 연결 없음(바깥 요청은 앱 http 프록시로). 프레임은 없다 — files 에디터의 PDF 도 프레임으로 띄우지 않고
/// 기본 앱으로 연다(VM 에서 blob 프레임 PDF 가 그려지지 않아 정책을 넓히지 않기로 함).
pub fn content_security_policy(owner: &str) -> String {
    let me = format!("{SCHEME}://{owner}");
    format!(
        "default-src {me}; script-src {me}; style-src {me} 'unsafe-inline'; \
         img-src {me} data: blob:; font-src {me} data:; connect-src {me}; \
         media-src {me} data: blob:; object-src 'none'; base-uri 'none'; \
         form-action 'none'; frame-src 'none'; frame-ancestors 'none'"
    )
}

/// 표면 `owner` 의 내비게이션을 허용하나: 같은 주인의 내장 URL 과 `about:blank` 만.
pub fn allows_navigation(owner: &str, url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    parse_url(url).is_some_and(|(to, _)| to == owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_resolve_to_owner_and_clean_path() {
        let at = |owner: &str, path: &str| Some((owner.to_string(), path.to_string()));
        assert_eq!(
            parse_url("beamlink-ext://git/index.html"),
            at("git", "index.html")
        );
        assert_eq!(parse_url("beamlink-ext://git"), at("git", "index.html"));
        assert_eq!(parse_url("beamlink-ext://git/"), at("git", "index.html"));
        assert_eq!(
            parse_url("beamlink-ext://Deck/app/"),
            at("deck", "app/index.html")
        );
        assert_eq!(
            parse_url("beamlink-ext://files/js/main.js?v=2#top"),
            at("files", "js/main.js")
        );
        for bad in [
            "https://git/index.html",
            "beamlink-ext:git/index.html",
            "beamlink-ext:///index.html",
            "beamlink-ext://git/../deck/index.html",
            "beamlink-ext://git/./a.js",
            "beamlink-ext://git/.hidden",
            "beamlink-ext://git//a.js",
            "beamlink-ext://git/a%2e%2e/b",
            "beamlink-ext://git/a\\b",
            "beamlink-ext://g_t/a.js",
            "beamlink-ext://git/a b.js",
        ] {
            assert_eq!(parse_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn navigation_stays_on_the_owner() {
        assert!(allows_navigation("git", "beamlink-ext://git/diff.html"));
        assert!(allows_navigation("git", "about:blank"));
        assert!(!allows_navigation("git", "beamlink-ext://deck/index.html"));
        assert!(!allows_navigation("git", "https://example.com/"));
        assert!(!allows_navigation("git", "file:///etc/passwd"));
        // blob 주소로도 나가지 못한다(files 포함).
        assert!(!allows_navigation(
            "files",
            "blob:beamlink-ext://files/0f2c"
        ));
    }

    #[test]
    fn headers_name_the_type_and_lock_the_origin() {
        assert_eq!(mime("index.html"), "text/html; charset=utf-8");
        assert_eq!(mime("a/b.MJS"), "text/javascript; charset=utf-8");
        assert_eq!(mime("noext"), "application/octet-stream");
        let csp = content_security_policy("git");
        assert!(csp.starts_with("default-src beamlink-ext://git;"));
        assert!(csp.contains("script-src beamlink-ext://git;"));
        assert!(!csp.contains("unsafe-eval"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("frame-src 'none'"));
        assert!(
            content_security_policy("files").contains("frame-src 'none'"),
            "files 도 프레임 없음"
        );
        assert!(valid_owner("ai-usage") && !valid_owner("") && !valid_owner("Git"));
    }
}
