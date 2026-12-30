//! 파일 목록·다운로드·업로드·파일 작업 — Swift `main.swift:14-77`,
//! `888-1443`, `1444-1817`, `2859-2879` 를 옮긴 것.
//!
//! - [`rules`]: 경로 정규화·홈 경계·목록 차단·이름 정리·충돌 이름·정렬.
//! - [`cancel`]: 다운로드 취소 레지스트리.
//! - [`operations`]: FILE_OPERATION 7종.
//! - [`service`]: 메시지 처리와 전송(파일 전송 큐·업로드 청크).
//!
//! 실제 사용자 상태를 바꾸는 두 가지(볼륨 여유 조회·휴지통 이동)는 [`FileVolumes`] 뒤에
//! 있다. macOS 구현은 [`crate::MacVolumes`], 테스트는 임시 폴더 안에서만 움직이는 fake 다.
//! 홈 폴더는 [`FileRules::with_home`] 으로 주입한다.

pub mod cancel;
pub mod operations;
pub mod rules;
pub mod service;

pub use cancel::{DownloadCancelState, DownloadCancellations};
pub use operations::{FileOperationFailure, perform_file_operation};
pub use rules::{
    BLOCKED_LIST_PREFIXES, DISK_HEADROOM_BYTES, FileOperationError, FileRules, MAX_LIST_ENTRIES,
    MAX_NAME_BYTES, MAX_UNIQUE_NAME_ATTEMPTS, SIZE_WALK_LIMIT, current_locale_identifier,
    is_listable_path, list_directory, localized_standard_compare, localized_standard_compare_in,
    sanitized_name, size_of_item, unique_destination_path, would_recurse,
};
pub use service::{
    FILE_SEND_DRAIN_TIMEOUT, FILE_STREAM_READY_TIMEOUT, FileJob, FileService, FileTaskExecutor,
    MAX_UPLOAD_CHUNKS_PER_POLL, NoTerminalRoots, SerialFileQueue, TerminalRootError,
    TerminalRootResolver, TerminalRootResult,
};

/// 볼륨 여유 공간과 휴지통(실제 사용자 상태).
pub trait FileVolumes: Send + Sync {
    /// Swift `availableCapacity(at:)` — 읽지 못하면 `None`(검사를 건너뛴다).
    fn available_capacity(&self, path: &str) -> Option<i64>;
    /// Swift `trashItem(at:resultingItemURL:)` — 실패하면 오류 문구.
    fn trash_item(&self, path: &str) -> Result<(), String>;
}
