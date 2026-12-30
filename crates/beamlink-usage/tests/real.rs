//! 실제 시스템 호출 시험 — 네트워크·CLI 를 실제로 부른다. 기본 실행에서는 빠지고
//! `cargo test -p beamlink-usage --test real -- --ignored`로만 돈다. 비밀값은 출력하지 않는다.

use beamlink_usage::http::{self, HttpError, Request};
use beamlink_usage::keys;
use beamlink_usage::sys::{RealSys, Sys};
use beamlink_usage::{State, collect};

#[test]
#[ignore = "실제 네트워크"]
fn real_curl_reports_status_through_write_out() {
    let sys = RealSys::new();
    let result = http::send(
        &sys,
        &Request::get("https://api.github.com/copilot_internal/user")
            .header("Accept", "application/json"),
    );
    // 토큰 없이 부르면 인증 실패로 판정돼야 한다.
    assert!(
        matches!(
            result,
            Err(HttpError::Auth) | Err(HttpError::RateLimited { .. })
        ),
        "{result:?}"
    );
}

#[test]
#[ignore = "실제 CLI·네트워크(이 Mac 의 실제 계정)"]
fn real_collect_summary() {
    let sys = RealSys::new();
    let snapshots = collect(&sys, &keys::load(&sys), None);
    assert_eq!(snapshots.len(), 15);
    for snapshot in &snapshots {
        let rows: Vec<String> = snapshot
            .rows
            .iter()
            .map(|row| format!("{}={:?}", row.label, row.percent))
            .collect();
        let state = match &snapshot.state {
            State::Available => "available".to_string(),
            other => format!("{} ({})", other.kind(), other.message().unwrap_or_default()),
        };
        println!("{:<12} {state} {}", snapshot.id, rows.join(", "));
    }
    println!("utc offset: {}s", sys.utc_offset_secs(sys.now_ms()));
}
