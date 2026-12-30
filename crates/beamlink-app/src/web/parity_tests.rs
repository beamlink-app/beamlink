//! Swift `BeamLinkWebTests` 16개를 같은 입력·단언으로 옮긴 행동 시험.

use std::collections::HashSet;
use std::net::IpAddr;

use beamlink_host::DeviceToken;
use beamlink_protocol::Json;

use super::http::{MAX_HEAD_BYTES, ParseError, Parser, Response};
use super::pairing::{
    BrowserStore, LINK_LIFETIME, MAX_PENDING, PairingBook, Poll, REQUEST_LIFETIME,
};
use super::policy::{is_allowed_host, is_allowed_peer, is_loopback, is_same_origin};
use super::server::{ASSET_TYPES, content_security_policy};
use super::websocket::{self, Decoder, Error, Message, Opcode};

// ── HTTPParserTests ──

#[test]
fn parses_head_query_and_body_across_chunks() {
    let mut parser = Parser::default();
    assert!(
        parser
            .feed(b"POST /api/pair?x=1&y=two HTTP/1.1\r\nHost: mac.local:8485\r\n")
            .unwrap()
            .is_none()
    );
    assert!(
        parser
            .feed(b"Content-Length: 12\r\nAuthorization: Bearer abc\r\n\r\n{\"name\":")
            .unwrap()
            .is_none()
    );
    let request = parser.feed(b"\"a\"}GET").unwrap().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/pair");
    assert_eq!(request.query.get("x").map(String::as_str), Some("1"));
    assert_eq!(request.query.get("y").map(String::as_str), Some("two"));
    assert_eq!(request.query.len(), 2);
    assert_eq!(request.header("HOST"), Some("mac.local:8485"));
    assert_eq!(request.bearer_token().as_deref(), Some("abc"));
    assert_eq!(
        request
            .json_body()
            .and_then(|j| j.get("name").and_then(Json::as_str).map(str::to_string))
            .as_deref(),
        Some("a")
    );
    // 다음 요청의 첫 바이트는 남는다.
    assert_eq!(parser.take_remainder(), b"GET");
}

#[test]
fn rejects_traversal_chunked_and_oversized_requests() {
    assert!(
        Parser::default()
            .feed(b"GET /assets/../x HTTP/1.1\r\n\r\n")
            .is_err()
    );
    assert!(
        Parser::default()
            .feed(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
            .is_err()
    );
    assert_eq!(
        Parser::default()
            .feed(b"POST / HTTP/1.1\r\nContent-Length: 999999\r\n\r\n")
            .err(),
        Some(ParseError::TooLarge)
    );
    assert!(
        Parser::default()
            .feed(&vec![0x41; MAX_HEAD_BYTES + 1])
            .is_err()
    );
}

#[test]
fn responses_carry_security_headers_and_length() {
    let text =
        String::from_utf8(Response::json(200, "{\"ok\":true}".into()).serialized(false)).unwrap();
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(text.contains("X-Content-Type-Options: nosniff"));
    assert!(text.contains("X-Frame-Options: DENY"));
    assert!(text.contains("Cache-Control: no-store"));
    assert!(text.contains("Content-Length: 11\r\n"));
    assert!(text.contains("Connection: close"));
    assert!(text.ends_with("{\"ok\":true}"));
}

// ── WebSocketTests ──

#[test]
fn handshake_matches_the_rfc_example() {
    assert_eq!(
        websocket::accept_value("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

fn client_frame(opcode: u8, payload: &[u8], fin: bool) -> Vec<u8> {
    let mask = [0x37, 0xFA, 0x21, 0x3D];
    let mut data = vec![if fin { 0x80 } else { 0 } | opcode];
    if payload.len() < 126 {
        data.push(0x80 | payload.len() as u8);
    } else {
        data.push(0x80 | 126);
        data.push((payload.len() >> 8) as u8);
        data.push((payload.len() & 0xFF) as u8);
    }
    data.extend_from_slice(&mask);
    data.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    data
}

#[test]
fn decodes_masked_frames_split_anywhere() {
    let mut decoder = Decoder::default();
    let mut bytes = client_frame(0x1, b"Hello", true);
    bytes.extend(client_frame(0x2, &[7; 300], true));
    let mut messages = Vec::new();
    for byte in bytes {
        messages.extend(decoder.feed(&[byte]).unwrap());
    }
    assert_eq!(
        messages,
        [Message::Text("Hello".into()), Message::Binary(vec![7; 300])]
    );
}

#[test]
fn reassembles_fragments_around_a_ping() {
    let mut decoder = Decoder::default();
    let mut bytes = client_frame(0x1, b"Hel", false);
    bytes.extend(client_frame(0x9, &[1, 2], true));
    bytes.extend(client_frame(0x0, b"lo", true));
    bytes.extend(client_frame(0x8, &[0x03, 0xE8], true));
    assert_eq!(
        decoder.feed(&bytes).unwrap(),
        [
            Message::Ping(vec![1, 2]),
            Message::Text("Hello".into()),
            Message::Close(Some(1000))
        ]
    );
}

#[test]
fn rejects_unmasked_and_oversized_frames() {
    assert_eq!(
        Decoder::default().feed(&[0x81, 0x01, 0x41]),
        Err(Error::Unmasked)
    );
    let header = [0x82, 0x80 | 127, 0, 0, 0, 0, 0x10, 0, 0, 0];
    assert_eq!(Decoder::default().feed(&header), Err(Error::TooLarge));
}

#[test]
fn server_frames_use_the_shortest_length() {
    assert_eq!(websocket::frame(Opcode::Text, b"hi"), [0x81, 2, 0x68, 0x69]);
    assert_eq!(
        websocket::frame(Opcode::Binary, &[0; 300])[..4],
        [0x82, 126, 0x01, 0x2C]
    );
    assert_eq!(
        websocket::frame(Opcode::Binary, &vec![0; 70_000])[..10],
        [0x82, 127, 0, 0, 0, 0, 0, 0x01, 0x11, 0x70]
    );
    assert_eq!(websocket::close_frame(4001), [0x88, 2, 0x0F, 0xA1]);
}

// ── WebAccessPolicyTests ──

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn peers_are_limited_to_this_mac_private_networks_and_tailscale() {
    for allowed in [
        "127.0.0.1",
        "10.0.0.5",
        "172.20.1.1",
        "192.168.0.10",
        "169.254.3.3",
        "100.96.0.10",
        "::1",
        "fe80::1",
        "fd7a:115c:a1e0::1",
        "::ffff:192.168.1.2",
    ] {
        assert!(is_allowed_peer(ip(allowed)), "{allowed}");
    }
    for blocked in [
        "8.8.8.8",
        "172.32.0.1",
        "100.128.0.1",
        "2001:4860::8888",
        "::ffff:8.8.8.8",
    ] {
        assert!(!is_allowed_peer(ip(blocked)), "{blocked}");
    }
    assert!(is_loopback(ip("127.0.0.1")));
    assert!(is_loopback(ip("::1")));
    assert!(!is_loopback(ip("192.168.0.10")));
}

#[test]
fn host_header_must_name_this_mac() {
    let names: HashSet<String> = ["studio".to_string(), "studio.lan".to_string()].into();
    for allowed in [
        "192.168.0.3:8485",
        "[fe80::1]:8485",
        "localhost:8485",
        "Studio.local:8485",
        "office.example.ts.net",
        "studio.lan.",
        "STUDIO",
    ] {
        assert!(is_allowed_host(Some(allowed), &names), "{allowed}");
    }
    for blocked in [
        None,
        Some(""),
        Some("evil.example:8485"),
        Some("studio.example.com"),
        Some("localhost.evil.com"),
    ] {
        assert!(!is_allowed_host(blocked, &names), "{blocked:?}");
    }
}

#[test]
fn origin_must_match_host() {
    let host = Some("studio.local:8485");
    assert!(is_same_origin(Some("http://studio.local:8485"), host));
    assert!(is_same_origin(
        Some("http://[fe80::1]:8485"),
        Some("[fe80::1]:8485")
    ));
    assert!(!is_same_origin(Some("http://evil.example"), host));
    assert!(!is_same_origin(Some("http://studio.local:9999"), host));
    assert!(!is_same_origin(None, host));
    assert!(!is_same_origin(Some("null"), host));
}

// ── WebPairingTests ──

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
fn approval_hands_the_token_out_once_to_the_ticket_holder() {
    let mut book = PairingBook::default();
    let now = now();
    let request = book.open("Safari · iPad", "100.1.2.3", now).unwrap();
    assert_eq!(request.code.chars().count(), 6);
    assert_eq!(
        book.pending()
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>(),
        std::slice::from_ref(&request.id)
    );
    assert_eq!(book.poll("guess", now), Poll::Unknown);
    assert!(matches!(book.poll(&request.id, now), Poll::Pending { .. }));
    assert!(book.decide(&request.id, Some("tok".into()), now));
    assert!(
        !book.decide(&request.id, Some("other".into()), now),
        "first answer wins"
    );
    assert!(book.pending().is_empty());
    assert_eq!(
        book.poll(&request.id, now),
        Poll::Approved {
            token: "tok".into()
        }
    );
    assert_eq!(book.poll(&request.id, now), Poll::Unknown);
}

#[test]
fn rejection_expiry_and_pending_limit() {
    let mut book = PairingBook::default();
    let now = now();
    let rejected = book.open("A", "x", now).unwrap();
    book.decide(&rejected.id, None, now);
    assert_eq!(book.poll(&rejected.id, now), Poll::Rejected);

    let requests: Vec<_> = (0..MAX_PENDING)
        .filter_map(|_| book.open("B", "x", now))
        .collect();
    assert_eq!(requests.len(), MAX_PENDING);
    assert!(book.open("C", "x", now).is_none(), "too many waiting");

    let later = now + REQUEST_LIFETIME + 1.0;
    let pruned: HashSet<String> = book.prune(later).into_iter().map(|r| r.id).collect();
    assert_eq!(
        pruned,
        requests
            .iter()
            .map(|r| r.id.clone())
            .collect::<HashSet<_>>()
    );
    assert_eq!(book.poll(&requests[0].id, later), Poll::Unknown);
    assert!(book.open("D", "x", later).is_some());
}

#[test]
fn sign_in_links_are_single_use_and_expire() {
    let mut book = PairingBook::default();
    let now = now();
    let code = book.issue_link(now);
    assert!(!book.redeem_link("wrong", now));
    assert!(book.redeem_link(&code, now));
    assert!(!book.redeem_link(&code, now));
    let stale = book.issue_link(now);
    assert!(!book.redeem_link(&stale, now + LINK_LIFETIME + 1.0));
}

#[test]
fn store_keeps_only_the_token_hash_and_finds_the_browser() {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::temp_dir().join(format!("web-browsers-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut store = BrowserStore::load(path.clone());
    let (browser, token) = store
        .add("  Chrome\n· Windows  ", Some("192.168.0.9"), now() as i64)
        .unwrap();
    assert_eq!(browser.name, "Chrome· Windows");
    assert_eq!(browser.token_hash, DeviceToken::hash(&token));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(&token), "the token itself is never stored");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let mut reloaded = BrowserStore::load(path.clone());
    assert_eq!(
        reloaded.presenting(&token).map(|b| b.id.clone()),
        Some(browser.id.clone())
    );
    assert!(reloaded.presenting(&format!("{token}x")).is_none());
    assert!(reloaded.presenting("").is_none());
    reloaded.remove(&browser.id);
    assert!(
        BrowserStore::load(path.clone())
            .presenting(&token)
            .is_none()
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn only_allowlisted_assets_and_a_strict_policy() {
    let asset = |name: &str| {
        ASSET_TYPES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, t)| *t)
    };
    assert_eq!(asset("index.html"), Some("text/html; charset=utf-8"));
    assert_eq!(asset("keys.js"), Some("text/javascript; charset=utf-8"));
    assert_eq!(asset("../Info.plist"), None);
    let policy = content_security_policy(Some("studio.local:8485"));
    assert!(policy.contains("script-src 'self'"));
    assert!(policy.contains("connect-src 'self' ws://studio.local:8485"));
    assert!(policy.contains("frame-ancestors 'none'"));
}
