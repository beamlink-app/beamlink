//! 워크스페이스 화면의 바탕: 터미널 색 구성에서 유도한 UI 색, 그림자, 크기 체계,
//! 전환 곡선·타이밍. 메인 창의 [`crate::theme`] 과는 따로 간다.

pub mod catalog;
pub mod colors;
pub mod elevation;
pub mod metrics;
pub mod motion;
pub mod scheme;

/// 워크스페이스 UI 글꼴(시스템 글꼴)과 줄 높이 배율.
pub const UI_FONT_FAMILY: &str = ".SystemUIFont";
pub const UI_LINE_HEIGHT: f32 = 1.2;
