//! 내장 기능 호스트.
//!
//! 외부 확장은 없다. 내장 4종(git·files·deck·ai-usage) 중 웹 표면을 쓰는 기능이 올라앉을 뼈대:
//! - `rules`   — `beamlink-ext://<주인>/` 스킴 격리 규칙(경로·MIME·CSP·내비게이션·상한).
//! - `bridge`  — 페이지↔앱 요청·답·이벤트 형식과 페이지 쪽 스크립트(`bridge.js`).
//! - `builtin` — 내장 목록과 실행 파일에 넣은 웹 자산.
//! - `storage` — 주인별 키-값 저장소.
//! - `gate`    — 파괴적·바깥 발송 작업 확인과 "항상 허용" 기억.
//! - `audit`   — 확인을 거친 작업 기록.
//! - `http`    — 바깥 요청 대행 전 주소 검사.
//! - `canvas`  — 라이브 캔버스(개발 서버 페이지)의 주소 규칙과 에이전트에게 보낼 글. 표면은 `surface/dev.rs`.
//! - `git_api` — 내장 git 페이지의 `git.*` 요청을 `beamlink-git` 으로.
//!
//! 모두 동작 요구(§1.3~1.7)를 보고 새로 썼다.

pub mod audit;
pub mod bridge;
pub mod builtin;
pub mod canvas;
pub mod deck_api;
pub mod delegate_api;
pub mod files_api;
pub mod forge_api;
pub mod gate;
pub mod git_api;
pub mod helper;
pub mod host;
pub mod http;
pub mod kakao;
pub mod linear;
pub mod notes;
pub mod outbox;
pub mod rules;
pub mod storage;
// WebKit FFI(objc2) — 이 crate 에서 unsafe 를 허용하는 두 번째 모듈(첫째는 `macos`).
#[allow(unsafe_code)]
pub mod surface;
