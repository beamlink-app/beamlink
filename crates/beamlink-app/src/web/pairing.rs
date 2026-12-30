//! 승인된 브라우저와 승인 절차(Swift `WebPairing.swift`).
//!
//! - `web_browsers.json`: 토큰은 SHA-256 해시만, 비교는 상수 시간. 쓰기 형식은 Swift
//!   `JSONEncoder(.iso8601, [.prettyPrinted, .sortedKeys])` 와 같다(nil 인 선택 키는 생략 — 이
//!   파일은 Codable 기본 인코딩이라 TrustStore 와 다르다).
//! - 승인 요청: 수명 120초, 동시 3개, ticket 은 브라우저만 아는 24바이트 비밀, 6자리 확인 코드.
//!   결정은 폴링으로 한 번만 넘긴다.
//! - 로그인 링크: 24바이트 코드의 해시만 600초 보관, 한 번 쓰면 사라진다.

use std::collections::HashMap;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use beamlink_host::{DeviceToken, RandomSource, SystemRandom, constant_time_eq};
use beamlink_protocol::{Json, parse_json};

use crate::trust_store::{iso8601, parse_iso8601, quoted};

pub const FILE_NAME: &str = "web_browsers.json";
pub const REQUEST_LIFETIME: f64 = 120.0;
pub const LINK_LIFETIME: f64 = 600.0;
pub const MAX_PENDING: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Browser {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    /// 유닉스 초(저장은 초 단위로 버린다).
    pub added_at: i64,
    pub last_seen_at: Option<i64>,
    pub last_address: Option<String>,
}

/// Swift `WebBrowserStore.clean`: 앞뒤 공백·줄바꿈 제거, 줄바꿈과 ASCII 제어문자 제거, 60자,
/// 비면 "Browser". (Swift 의 60자는 문자소 단위 — 여기서는 char 단위라 결합 문자열에서 다를 수
/// 있다.)
pub fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|c| !is_newline(*c) && !(c.is_ascii() && (*c as u32) < 0x20))
        .collect();
    if cleaned.is_empty() {
        "Browser".into()
    } else {
        cleaned.chars().take(60).collect()
    }
}

/// `Character.isNewline`.
fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

pub struct BrowserStore {
    path: PathBuf,
    browsers: Vec<Browser>,
}

impl BrowserStore {
    /// 읽기 실패·모양이 다르면 빈 목록(Swift 와 같다).
    pub fn load(path: PathBuf) -> Self {
        let browsers = std::fs::read(&path)
            .ok()
            .and_then(|bytes| parse_browsers(&bytes))
            .unwrap_or_default();
        Self { path, browsers }
    }

    pub fn browsers(&self) -> &[Browser] {
        &self.browsers
    }

    /// 등록하고 토큰 원문(유일한 사본)을 돌려준다. 난수 실패면 None.
    pub fn add(
        &mut self,
        name: &str,
        address: Option<&str>,
        now: i64,
    ) -> Option<(Browser, String)> {
        let mut random = SystemRandom;
        let issued = DeviceToken::issue(&mut random).ok()?;
        let browser = Browser {
            id: beamlink_host::random_uuid(&mut random)
                .to_string()
                .to_uppercase(),
            name: clean_name(name),
            token_hash: issued.hash,
            added_at: now,
            last_seen_at: Some(now),
            last_address: address.map(str::to_string),
        };
        self.browsers.push(browser.clone());
        self.save();
        Some((browser, issued.token))
    }

    /// 토큰을 가진 브라우저(빈 토큰·256자 초과는 거부).
    pub fn presenting(&self, token: &str) -> Option<&Browser> {
        if token.is_empty() || token.chars().count() > 256 {
            return None;
        }
        let hash = DeviceToken::hash(token);
        self.browsers.iter().find(|b| {
            b.token_hash.len() == hash.len()
                && constant_time_eq(b.token_hash.as_bytes(), hash.as_bytes())
        })
    }

    pub fn remove(&mut self, id: &str) {
        self.browsers.retain(|b| b.id != id);
        self.save();
    }

    pub fn remove_all(&mut self) {
        self.browsers.clear();
        self.save();
    }

    pub fn touch(&mut self, id: &str, address: Option<&str>, now: i64) {
        let Some(browser) = self.browsers.iter_mut().find(|b| b.id == id) else {
            return;
        };
        browser.last_seen_at = Some(now);
        if let Some(address) = address {
            browser.last_address = Some(address.to_string());
        }
        self.save();
    }

    /// 실패는 조용히(Swift `try?`). 폴더 생성 → 같은 폴더 임시 파일 → rename → 0600.
    fn save(&self) {
        use std::os::unix::fs::PermissionsExt;
        let Some(dir) = self.path.parent() else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        let tmp = dir.join(format!(".{FILE_NAME}.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, encode(&self.browsers)).is_ok()
            && std::fs::rename(&tmp, &self.path).is_ok()
        {
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

/// `JSONDecoder(.iso8601)` 는 소수 초 없는 인터넷 날짜만 받는다. 한 항목이라도 틀리면 전체 실패.
fn strict_date(value: Option<&Json>) -> Option<i64> {
    let text = value?.as_str()?;
    if text.contains('.') {
        return None;
    }
    parse_iso8601(text)
}

fn parse_browsers(bytes: &[u8]) -> Option<Vec<Browser>> {
    let root = parse_json(bytes).ok()?;
    let Some(Json::Array(entries)) = root.get("browsers") else {
        return None;
    };
    entries
        .iter()
        .map(|entry| {
            let text = |key| entry.get(key).and_then(Json::as_str).map(str::to_string);
            let optional_text = |key| match entry.get(key) {
                None | Some(Json::Null) => Some(None),
                Some(Json::String(s)) => Some(Some(s.clone())),
                _ => None,
            };
            let last_seen_at = match entry.get("lastSeenAt") {
                None | Some(Json::Null) => None,
                other => Some(strict_date(other)?),
            };
            Some(Browser {
                id: text("id")?,
                name: text("name")?,
                token_hash: text("tokenHash")?,
                added_at: strict_date(entry.get("addedAt"))?,
                last_seen_at,
                last_address: optional_text("lastAddress")?,
            })
        })
        .collect()
}

pub fn encode(browsers: &[Browser]) -> String {
    if browsers.is_empty() {
        return "{\n  \"browsers\" : [\n\n  ]\n}".into();
    }
    let items: Vec<String> = browsers
        .iter()
        .map(|b| {
            // sortedKeys: addedAt, id, lastAddress, lastSeenAt, name, tokenHash (nil 은 생략).
            let mut fields = vec![
                ("addedAt", quoted(&iso8601(b.added_at))),
                ("id", quoted(&b.id)),
            ];
            if let Some(address) = &b.last_address {
                fields.push(("lastAddress", quoted(address)));
            }
            if let Some(seen) = b.last_seen_at {
                fields.push(("lastSeenAt", quoted(&iso8601(seen))));
            }
            fields.push(("name", quoted(&b.name)));
            fields.push(("tokenHash", quoted(&b.token_hash)));
            let body: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("      \"{k}\" : {v}"))
                .collect();
            format!("    {{\n{}\n    }}", body.join(",\n"))
        })
        .collect();
    format!("{{\n  \"browsers\" : [\n{}\n  ]\n}}", items.join(",\n"))
}

// ---- 승인 요청·로그인 링크 -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct PairingRequest {
    /// 브라우저만 아는 ticket(폴링에 쓴다).
    pub id: String,
    /// 양쪽 화면에 같은 6자리.
    pub code: String,
    pub browser_name: String,
    pub address: String,
    pub expires_at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Poll {
    Pending { expires_in: f64 },
    Approved { token: String },
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
enum Decision {
    Pending,
    Approved(String),
    Rejected,
}

#[derive(Default)]
pub struct PairingBook {
    requests: HashMap<String, (PairingRequest, Decision)>,
    /// 링크 코드 해시 → 만료 시각.
    links: HashMap<String, f64>,
}

impl PairingBook {
    /// 결정 대기 중인 요청(만료 빠른 순).
    pub fn pending(&self) -> Vec<PairingRequest> {
        let mut list: Vec<PairingRequest> = self
            .requests
            .values()
            .filter(|(_, d)| *d == Decision::Pending)
            .map(|(r, _)| r.clone())
            .collect();
        list.sort_by(|a, b| a.expires_at.total_cmp(&b.expires_at));
        list
    }

    /// 결정이 났지만 아직 폴링하지 않은 요청도 자리를 차지한다(Swift 와 같다).
    pub fn open(&mut self, browser_name: &str, address: &str, now: f64) -> Option<PairingRequest> {
        self.prune(now);
        if self.requests.len() >= MAX_PENDING {
            return None;
        }
        let request = PairingRequest {
            id: random_token(),
            code: random_code(),
            browser_name: clean_name(browser_name),
            address: address.to_string(),
            expires_at: now + REQUEST_LIFETIME,
        };
        self.requests
            .insert(request.id.clone(), (request.clone(), Decision::Pending));
        Some(request)
    }

    /// Mac 의 답. `token` 은 승인 시 브라우저가 받을 값.
    pub fn decide(&mut self, id: &str, approved_token: Option<String>, now: f64) -> bool {
        self.prune(now);
        let Some(entry) = self.requests.get_mut(id) else {
            return false;
        };
        if entry.1 != Decision::Pending {
            return false;
        }
        entry.1 = approved_token.map_or(Decision::Rejected, Decision::Approved);
        true
    }

    pub fn request(&self, id: &str) -> Option<&PairingRequest> {
        self.requests.get(id).map(|(r, _)| r)
    }

    /// 결정은 한 번만 넘긴다.
    pub fn poll(&mut self, id: &str, now: f64) -> Poll {
        self.prune(now);
        let Some((request, decision)) = self.requests.get(id).cloned() else {
            return Poll::Unknown;
        };
        match decision {
            Decision::Pending => Poll::Pending {
                expires_in: (request.expires_at - now).max(0.0),
            },
            Decision::Approved(token) => {
                self.requests.remove(id);
                Poll::Approved { token }
            }
            Decision::Rejected => {
                self.requests.remove(id);
                Poll::Rejected
            }
        }
    }

    /// 만료된 것을 지우고, 그중 아직 대기 중이던 요청을 돌려준다(앱에 closed 통지).
    pub fn prune(&mut self, now: f64) -> Vec<PairingRequest> {
        let expired: Vec<String> = self
            .requests
            .iter()
            .filter(|(_, (r, _))| r.expires_at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let mut waiting = Vec::new();
        for id in expired {
            if let Some((request, decision)) = self.requests.remove(&id)
                && decision == Decision::Pending
            {
                waiting.push(request);
            }
        }
        self.links.retain(|_, expires| *expires > now);
        waiting
    }

    pub fn issue_link(&mut self, now: f64) -> String {
        self.prune(now);
        let code = random_token();
        self.links
            .insert(DeviceToken::hash(&code), now + LINK_LIFETIME);
        code
    }

    /// 한 번 쓰면 사라진다. 빈 값·128자 초과 거부.
    pub fn redeem_link(&mut self, code: &str, now: f64) -> bool {
        self.prune(now);
        if code.is_empty() || code.chars().count() > 128 {
            return false;
        }
        self.links.remove(&DeviceToken::hash(code)).is_some()
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    let _ = SystemRandom.fill(&mut bytes);
    bytes
}

/// 24바이트 base64url(패딩 없음).
fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<24>())
}

/// 4바이트 big-endian mod 10^6, 6자리.
fn random_code() -> String {
    format!("{:06}", u32::from_be_bytes(random_bytes::<4>()) % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned_like_swift() {
        assert_eq!(
            clean_name("  Safari\u{1}\non Mac \u{2028} "),
            "Safarion Mac"
        );
        assert_eq!(clean_name("a\u{7f}b"), "a\u{7f}b");
        assert_eq!(clean_name(" \n "), "Browser");
        assert_eq!(clean_name(&"가".repeat(70)).chars().count(), 60);
    }

    #[test]
    fn store_round_trips_and_omits_nil_keys() {
        let dir = std::env::temp_dir().join(format!("bl-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(FILE_NAME);
        let mut store = BrowserStore::load(path.clone());
        let (browser, token) = store
            .add("Safari", Some("192.168.0.5"), 1_700_000_000)
            .unwrap();
        assert_eq!(
            store.presenting(&token).map(|b| b.id.clone()),
            Some(browser.id.clone())
        );
        assert!(store.presenting("nope").is_none() && store.presenting(&"x".repeat(257)).is_none());
        let reloaded = BrowserStore::load(path.clone());
        assert_eq!(reloaded.browsers(), store.browsers());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"addedAt\" : \"2023-11-14T22:13:20Z\",\n      \"id\""));
        let bare = Browser {
            id: "I".into(),
            name: "N".into(),
            token_hash: "H".into(),
            added_at: 0,
            last_seen_at: None,
            last_address: None,
        };
        assert_eq!(
            encode(&[bare]),
            "{\n  \"browsers\" : [\n    {\n      \"addedAt\" : \"1970-01-01T00:00:00Z\",\n      \"id\" : \"I\",\n      \"name\" : \"N\",\n      \"tokenHash\" : \"H\"\n    }\n  ]\n}"
        );
        // 소수 초가 있으면 Swift .iso8601 처럼 전체 실패 → 빈 목록.
        assert!(parse_browsers(br#"{"browsers":[{"id":"a","name":"n","tokenHash":"h","addedAt":"2023-11-14T22:13:20.5Z"}]}"#).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2026-12-02 swiftc 로 WebBrowserStore.save 와 같은 인코더에서 뽑은 출력(/tmp/bl-trust/web_golden.swift).
    #[test]
    fn encodes_like_swift_golden() {
        let golden = "{\n  \"browsers\" : [\n    {\n      \"addedAt\" : \"1970-01-01T00:00:00Z\",\n      \"id\" : \"I\",\n      \"name\" : \"N\",\n      \"tokenHash\" : \"H\"\n    },\n    {\n      \"addedAt\" : \"2023-11-14T22:13:20Z\",\n      \"id\" : \"J\",\n      \"lastAddress\" : \"192.168.0.5\",\n      \"lastSeenAt\" : \"2023-11-14T22:13:21Z\",\n      \"name\" : \"M\\/2\",\n      \"tokenHash\" : \"K\"\n    }\n  ]\n}";
        let browsers = parse_browsers(golden.as_bytes()).unwrap();
        assert_eq!(browsers[1].last_seen_at, Some(1_700_000_001));
        assert_eq!(encode(&browsers), golden);
    }

    #[test]
    fn pairing_book_flow() {
        let mut book = PairingBook::default();
        let a = book.open("A", "1.1.1.1", 0.0).unwrap();
        assert_eq!(a.code.len(), 6);
        assert!(a.code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(a.id.len(), 32);
        let b = book.open("B", "x", 1.0).unwrap();
        book.open("C", "x", 2.0).unwrap();
        assert!(book.open("D", "x", 3.0).is_none());
        assert_eq!(book.poll(&a.id, 10.0), Poll::Pending { expires_in: 110.0 });
        assert!(book.decide(&a.id, Some("tok".into()), 11.0));
        assert!(!book.decide(&a.id, None, 12.0));
        assert_eq!(book.pending().len(), 2);
        assert_eq!(
            book.poll(&a.id, 13.0),
            Poll::Approved {
                token: "tok".into()
            }
        );
        assert_eq!(book.poll(&a.id, 14.0), Poll::Unknown);
        assert!(book.decide(&b.id, None, 15.0));
        assert_eq!(book.poll(&b.id, 16.0), Poll::Rejected);
        let expired = book.prune(200.0);
        assert_eq!(expired.len(), 1);
        assert!(book.pending().is_empty());
    }

    #[test]
    fn links_are_single_use_and_expire() {
        let mut book = PairingBook::default();
        let code = book.issue_link(0.0);
        assert!(book.redeem_link(&code, 1.0));
        assert!(!book.redeem_link(&code, 2.0));
        let late = book.issue_link(0.0);
        assert!(!book.redeem_link(&late, 600.0));
        assert!(!book.redeem_link(&"x".repeat(129), 0.0));
    }
}
