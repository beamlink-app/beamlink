//! 파일 목록·다운로드·업로드·파일 작업 시험.
//!
//! 파일은 전부 테스트마다 새로 만든 임시 폴더 안에서만 만들고 지운다. 그 폴더를 홈으로
//! 주입한다([`FileRules::with_home`]). 휴지통·디스크 여유는 fake 다 — 실제 휴지통은 건드리지
//! 않는다. 실행기는 수동이라 순서를 테스트가 직접 돌린다.
//!
//! Swift 테스트 1:1 이관:
//! - Tests/BeamLinkProtocolTests/FileTransferTests.swift 중
//!   testCopyIntoItselfIsRefusedButSiblingsAreNot, testWritesAreConfinedToHome(W1 에서 W6 로
//!   보류한 2개)
//! - Tests/BeamLinkHostTests/FileDownloadCancellationRegistryTests.swift 중
//!   testCancelMarksOnlyActiveTransferAndFinishClearsState
//!
//! 이관하지 않음:
//! - FileDownloadCancellationRegistryTests.testHostCancelAbortsTheBoundedFileStreamAndWaitsForDrain
//!   — Swift 는 소스 문자열을 grep 했다. 같은 계약을 동작으로 확인한다: 스트리밍 중 취소만
//!   스트림 abort 는 `download_cancel_*`, 드레인 대기는
//!   `download_waits_for_the_file_stream_to_drain_before_reporting_completion`, 미완료 송신
//!   8개 상한은 beamlink-quic `session.rs` 단위 시험.

mod common;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::files::{
    DISK_HEADROOM_BYTES, DownloadCancelState, DownloadCancellations, FileJob, FileRules,
    FileService, FileTaskExecutor, FileVolumes, MAX_LIST_ENTRIES, MAX_UNIQUE_NAME_ATTEMPTS,
    MAX_UPLOAD_CHUNKS_PER_POLL, NoTerminalRoots, is_listable_path, list_directory,
    perform_file_operation, sanitized_name, unique_destination_path, would_recurse,
};
use beamlink_host::testing::ScriptedRandom;
use beamlink_host::{FileTransport, HostEvent, HostEventSink, shared_event_sink};
use beamlink_protocol::{
    ControlMessage, ControlMessageType as T, FILE_CHANNEL_TAG, FileChunk, FileChunkFlags,
    FileOperation, Uuid,
};
use beamlink_quic::TransportError;
use common::TempDir;

fn text(path: &Path) -> String {
    path.to_str().expect("utf-8 temp path").to_string()
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------- fakes

/// 휴지통은 임시 폴더 안의 `.trash` 로 옮기기만 한다.
struct FakeVolumes {
    available: Mutex<Option<i64>>,
    trash: std::path::PathBuf,
    trashed: Mutex<Vec<String>>,
}

impl FakeVolumes {
    fn new(dir: &TempDir) -> Arc<Self> {
        let trash = dir.file(".trash");
        std::fs::create_dir_all(&trash).unwrap();
        Arc::new(Self {
            available: Mutex::new(None),
            trash,
            trashed: Mutex::new(Vec::new()),
        })
    }

    fn set_available(&self, bytes: Option<i64>) {
        *self.available.lock().unwrap() = bytes;
    }
}

impl FileVolumes for FakeVolumes {
    fn available_capacity(&self, _path: &str) -> Option<i64> {
        *self.available.lock().unwrap()
    }

    fn trash_item(&self, path: &str) -> Result<(), String> {
        let target = self.trash.join(file_name(path));
        std::fs::rename(path, target).map_err(|error| error.to_string())?;
        self.trashed.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

#[derive(Default)]
struct TransportState {
    sent: Vec<ControlMessage>,
    opens: usize,
    ready: bool,
    tags: Vec<u8>,
    chunks: Vec<FileChunk>,
    closes: usize,
    inbound: VecDeque<FileChunk>,
    /// 드레인 대기 호출: (시간 한도, 그때까지 보낸 조각 수, 그때까지 보낸 제어 메시지 수).
    drains: Vec<(Duration, usize, usize)>,
    /// 참이면 드레인이 시간 안에 끝나지 않은 것으로 답한다.
    drain_stalls: bool,
}

#[derive(Default)]
struct FakeTransport(Mutex<TransportState>);

impl FakeTransport {
    fn sent(&self) -> Vec<ControlMessage> {
        self.0.lock().unwrap().sent.clone()
    }

    fn sent_types(&self) -> Vec<T> {
        self.sent()
            .iter()
            .map(|message| message.message_type)
            .collect()
    }

    fn chunks(&self) -> Vec<FileChunk> {
        self.0.lock().unwrap().chunks.clone()
    }

    fn push_inbound(&self, chunk: FileChunk) {
        self.0.lock().unwrap().inbound.push_back(chunk);
    }
}

impl FileTransport for FakeTransport {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        self.0.lock().unwrap().sent.push(message.clone());
        Ok(())
    }

    fn open_file_stream(&self) -> Result<(), TransportError> {
        let mut state = self.0.lock().unwrap();
        state.opens += 1;
        state.ready = true;
        Ok(())
    }

    fn is_file_stream_ready(&self) -> bool {
        self.0.lock().unwrap().ready
    }

    fn send_channel_tag(&self, tag: u8) -> Result<(), TransportError> {
        self.0.lock().unwrap().tags.push(tag);
        Ok(())
    }

    fn send_file_chunk(&self, chunk: &FileChunk) -> Result<(), TransportError> {
        self.0.lock().unwrap().chunks.push(chunk.clone());
        Ok(())
    }

    fn wait_for_file_sends_drained(
        &self,
        timeout: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> bool {
        let stalls = {
            let mut state = self.0.lock().unwrap();
            let record = (timeout, state.chunks.len(), state.sent.len());
            state.drains.push(record);
            state.drain_stalls
        };
        !stalls && !is_cancelled()
    }

    fn close_file_stream(&self) {
        let mut state = self.0.lock().unwrap();
        state.closes += 1;
        state.ready = false;
    }

    fn receive_file_chunk(&self) -> Option<FileChunk> {
        self.0.lock().unwrap().inbound.pop_front()
    }
}

/// 넘긴 작업을 모아 두고 테스트가 돌린다.
#[derive(Default)]
struct ManualExecutor(Mutex<VecDeque<FileJob>>);

impl ManualExecutor {
    fn pending(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// 작업이 새 작업을 넣어도 빌 때까지.
    fn run_all(&self) -> usize {
        let mut ran = 0;
        loop {
            let job = self.0.lock().unwrap().pop_front();
            let Some(job) = job else { return ran };
            job();
            ran += 1;
        }
    }
}

impl FileTaskExecutor for ManualExecutor {
    fn submit(&self, job: FileJob) {
        self.0.lock().unwrap().push_back(job);
    }
}

/// 로그 이벤트 하나(이름, 필드).
type LogEntry = (String, Vec<(String, String)>);

/// 로그 이벤트 이름과 필드만 모은다.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<LogEntry>>>);

impl Logs {
    fn names(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn field(&self, name: &str, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(event, _)| event == name)
            .and_then(|(_, fields)| {
                fields
                    .iter()
                    .find(|(field, _)| field == key)
                    .map(|(_, value)| value.clone())
            })
    }
}

impl HostEventSink for Logs {
    fn emit(&mut self, event: HostEvent) {
        if let HostEvent::Log { event, fields, .. } = event {
            self.0.lock().unwrap().push((
                event.to_string(),
                fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            ));
        }
    }
}

struct Rig {
    dir: TempDir,
    home: String,
    volumes: Arc<FakeVolumes>,
    transport: Arc<FakeTransport>,
    file_queue: Arc<ManualExecutor>,
    background: Arc<ManualExecutor>,
    logs: Logs,
    service: FileService,
}

impl Rig {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        let home = text(dir.path());
        let volumes = FakeVolumes::new(&dir);
        let transport = Arc::new(FakeTransport::default());
        let file_queue = Arc::new(ManualExecutor::default());
        let background = Arc::new(ManualExecutor::default());
        let logs = Logs::default();
        let service = FileService::new(
            FileRules::with_home(home.clone()),
            volumes.clone(),
            transport.clone(),
            shared_event_sink(Box::new(logs.clone())),
            Box::new(ScriptedRandom::new([0xAB; 16])),
            file_queue.clone(),
            background.clone(),
            Arc::new(NoTerminalRoots),
        );
        Self {
            dir,
            home,
            volumes,
            transport,
            file_queue,
            background,
            logs,
            service,
        }
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.home)
    }
}

fn download_request(id: u128, path: &str) -> ControlMessage {
    ControlMessage {
        request_id: Some(Uuid::from_u128(id)),
        file_path: Some(path.to_string()),
        ..ControlMessage::new(T::FileDownloadRequest)
    }
}

fn download_cancel(id: u128) -> ControlMessage {
    ControlMessage {
        request_id: Some(Uuid::from_u128(id)),
        direction: Some("download".to_string()),
        transfer_code: Some("CANCELLED".to_string()),
        error_message: Some("cancelled".to_string()),
        ..ControlMessage::new(T::FileTransferError)
    }
}

fn upload_request(id: u128, directory: &str, name: &str, total: u64) -> ControlMessage {
    ControlMessage {
        request_id: Some(Uuid::from_u128(id)),
        directory_path: Some(directory.to_string()),
        file_name: Some(name.to_string()),
        total_bytes: Some(total),
        ..ControlMessage::new(T::FileUploadRequest)
    }
}

fn chunk(id: u128, offset: u64, total: u64, flags: FileChunkFlags, payload: &[u8]) -> FileChunk {
    FileChunk {
        transfer_id: Uuid::from_u128(id),
        offset,
        total_length: total,
        flags,
        payload: payload.to_vec(),
    }
}

fn operation(kind: FileOperation, edit: impl FnOnce(&mut ControlMessage)) -> ControlMessage {
    let mut message = ControlMessage {
        request_id: Some(Uuid::from_u128(0x77)),
        file_operation: Some(kind),
        ..ControlMessage::new(T::FileOperationRequest)
    };
    edit(&mut message);
    message
}

fn run_operation(rig: &Rig, message: &ControlMessage) -> Result<Vec<String>, String> {
    perform_file_operation(
        message.file_operation.unwrap(),
        message,
        &FileRules::with_home(rig.home.clone()),
        rig.volumes.as_ref(),
        &mut ScriptedRandom::new([0xAB; 16]),
    )
    .map_err(|failure| failure.message)
}

// ------------------------------------------------- Swift 테스트 1:1 이관

mod file_transfer_tests {
    use super::*;

    #[test]
    fn test_copy_into_itself_is_refused_but_siblings_are_not() {
        // 둘 다 디스크가 찰 때까지 재귀한다.
        assert!(would_recurse("/tmp/x/a", "/tmp/x/a"));
        assert!(would_recurse("/tmp/x/a", "/tmp/x/a/sub"));
        // 평범한 작업은 통과해야 한다. 끝의 구분자가 "ab" 를 "a" 접두와 구분한다.
        assert!(!would_recurse("/tmp/x/a", "/tmp/x/ab"));
        assert!(!would_recurse("/tmp/x/a", "/tmp/x"));
    }

    /// Swift 는 실제 홈으로 확인했다. 경로를 풀어 비교만 하고 아무것도 만들지 않는다.
    #[test]
    fn test_writes_are_confined_to_home() {
        let rules = FileRules::for_current_user();
        let home = rules.home().to_string();
        assert!(rules.is_within_home(&home));
        assert!(rules.is_within_home(&format!("{home}/Downloads/a.zip")));
        // 홈 밖, 그리고 ".." 로 빠져나가는 길.
        assert!(!rules.is_within_home("/"));
        assert!(!rules.is_within_home("/etc/passwd"));
        assert!(!rules.is_within_home("/Applications"));
        assert!(!rules.is_within_home(&format!("{home}/..")));
        assert!(!rules.is_within_home(&format!("{home}/../other")));
    }
}

mod file_download_cancellation_registry_tests {
    use super::*;

    #[test]
    fn test_cancel_marks_only_active_transfer_and_finish_clears_state() {
        let registry = DownloadCancellations::new();
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);

        assert_eq!(registry.cancel(first), DownloadCancelState::Missing);
        registry.begin(first);
        registry.begin(second);
        assert_eq!(registry.cancel(second), DownloadCancelState::Queued);
        assert!(registry.is_cancelled(second));
        assert!(!registry.is_cancelled(first));

        assert!(registry.begin_streaming(first));
        assert_eq!(registry.cancel(first), DownloadCancelState::Streaming);
        assert!(registry.is_cancelled(first));
        registry.finish(first);
        assert!(!registry.is_cancelled(first));
        assert_eq!(registry.cancel(first), DownloadCancelState::Missing);

        registry.cancel_all();
        assert!(registry.is_cancelled(second));
        registry.finish(second);
        assert!(!registry.is_cancelled(second));
    }
}

// ------------------------------------------------------ 경로·이름 규칙

#[test]
fn d1_044_resolve_expands_tilde_and_normalizes() {
    let rules = FileRules::with_home("/Users/demo");
    assert_eq!(rules.resolve_file_path(""), "/Users/demo");
    assert_eq!(rules.resolve_file_path("~"), "/Users/demo");
    assert_eq!(rules.resolve_file_path("~/a/../b//c"), "/Users/demo/b/c");
    assert_eq!(rules.resolve_file_path("/Users/demo/./x/"), "/Users/demo/x");
}

#[test]
fn d1_044_system_roots_are_not_listable_but_volumes_are() {
    for blocked in [
        "/",
        "/System",
        "/usr",
        "/bin",
        "/sbin",
        "/private",
        "/var",
        "/etc",
        "/usr/local",
        "/System/Library",
    ] {
        assert!(!is_listable_path(blocked), "{blocked}");
    }
    assert!(is_listable_path("/Volumes"));
    assert!(is_listable_path("/Applications"));
    assert!(is_listable_path("/Users"));
}

#[test]
fn d1_048_sanitized_name_trims_and_rejects() {
    assert_eq!(sanitized_name("  a.txt \n").unwrap(), "a.txt");
    // Swift whitespacesAndNewlines 에는 U+200B 도 들어 있다.
    assert_eq!(sanitized_name("\u{200B}x\u{200B}").unwrap(), "x");
    assert_eq!(sanitized_name(&"a".repeat(255)).unwrap().len(), 255);
    for bad in [
        "",
        "   ",
        ".",
        "..",
        "a/b",
        "a\0b",
        "a\u{7}b",
        "\u{202E}gpj.exe",
        "a\u{2066}b",
    ] {
        let error = sanitized_name(bad).unwrap_err();
        assert_eq!(error.message, format!("invalid name: {bad}"));
    }
    assert!(sanitized_name(&"a".repeat(256)).is_err());
    // 한글 85자 = 255바이트, 86자는 넘는다.
    assert!(sanitized_name(&"가".repeat(85)).is_ok());
    assert!(sanitized_name(&"가".repeat(86)).is_err());
}

#[test]
fn d1_046_unique_destination_adds_finder_suffixes() {
    let dir = TempDir::new("unique");
    let home = text(dir.path());
    let mut random = ScriptedRandom::new([0xAB; 16]);
    assert_eq!(
        file_name(&unique_destination_path(&home, "a.txt", &mut random)),
        "a.txt"
    );
    dir.write("a.txt", "");
    assert_eq!(
        file_name(&unique_destination_path(&home, "a.txt", &mut random)),
        "a (1).txt"
    );
    dir.write("a (1).txt", "");
    assert_eq!(
        file_name(&unique_destination_path(&home, "a.txt", &mut random)),
        "a (2).txt"
    );
    dir.write("notes", "");
    assert_eq!(
        file_name(&unique_destination_path(&home, "notes", &mut random)),
        "notes (1)"
    );
}

#[test]
fn d1_046_unique_destination_gives_up_after_1000_and_uses_a_uuid_prefix() {
    let dir = TempDir::new("unique-limit");
    let home = text(dir.path());
    dir.write("a.txt", "");
    for index in 1..MAX_UNIQUE_NAME_ATTEMPTS {
        dir.write(&format!("a ({index}).txt"), "");
    }
    // 999 까지 있으면 1000 이 마지막 번호다.
    assert_eq!(
        file_name(&unique_destination_path(
            &home,
            "a.txt",
            &mut ScriptedRandom::new([0xAB; 16])
        )),
        "a (1000).txt"
    );
    dir.write("a (1000).txt", "");
    assert_eq!(
        file_name(&unique_destination_path(
            &home,
            "a.txt",
            &mut ScriptedRandom::new([0xAB; 16])
        )),
        "a (ABABABAB).txt"
    );
}

#[test]
fn d1_048_symlink_out_of_home_is_outside_home() {
    let dir = TempDir::new("escape");
    let home = text(dir.path());
    std::os::unix::fs::symlink("/etc", dir.file("escape")).unwrap();
    let rules = FileRules::with_home(home.clone());
    assert!(rules.is_within_home(&format!("{home}/plain")));
    assert!(!rules.is_within_home(&format!("{home}/escape")));
    assert!(!rules.is_within_home(&format!("{home}/escape/hosts")));
}

#[test]
fn d1_048_protected_paths_are_the_folders_themselves() {
    let rules = FileRules::with_home("/Users/demo");
    for protected in [
        "/",
        "/Applications",
        "/Users",
        "/Users/demo",
        "/Users/demo/Documents",
        "/Users/demo/Library",
    ] {
        assert!(rules.is_protected_path(protected), "{protected}");
    }
    assert!(!rules.is_protected_path("/Users/demo/Documents/a.txt"));
    assert!(!rules.is_protected_path("/Users/demo/project"));
}

// ------------------------------------------------------------ 목록

#[test]
fn d1_044_listing_puts_directories_first_in_finder_order() {
    let dir = TempDir::new("list-order");
    for name in ["file10", "b", "file2", "A"] {
        dir.write(name, "x");
    }
    std::fs::create_dir(dir.file("zdir")).unwrap();
    std::os::unix::fs::symlink(dir.file("missing"), dir.file("broken")).unwrap();
    let entries = list_directory(&text(dir.path())).unwrap();
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    // 끊긴 링크는 빠진다(fileExists 가 false).
    assert_eq!(names, ["zdir", "A", "b", "file2", "file10"]);
    assert!(entries[0].is_directory);
    assert_eq!(entries[1].size_bytes, 1);
    assert!(entries[1].is_readable);
    assert!(entries[1].modified_at_us.is_some());
}

#[test]
fn d1_044_listing_accepts_5000_and_refuses_5001() {
    let dir = TempDir::new("list-limit");
    for index in 0..MAX_LIST_ENTRIES {
        dir.write(&format!("f{index}"), "");
    }
    assert_eq!(
        list_directory(&text(dir.path())).unwrap().len(),
        MAX_LIST_ENTRIES
    );
    dir.write("one-more", "");
    let error = list_directory(&text(dir.path())).unwrap_err();
    assert!(
        error.starts_with("directory listing exceeded 5000 entries"),
        "{error}"
    );
}

#[test]
fn d1_044_blocked_listing_is_answered_with_list_error() {
    // 임시 폴더는 /private/var 아래라 Swift 와 똑같이 막힌다.
    let mut rig = Rig::new("list-blocked");
    rig.service.handle(&ControlMessage {
        request_id: Some(Uuid::from_u128(5)),
        directory_path: Some(rig.home.clone()),
        ..ControlMessage::new(T::FileListRequest)
    });
    let sent = rig.transport.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].message_type, T::FileListError);
    assert_eq!(
        sent[0].error_message.as_deref(),
        Some(format!("listing blocked for protected system path: {}", rig.home).as_str())
    );
    assert_eq!(rig.logs.names(), ["beamlink_file_list_failed"]);
    assert_eq!(rig.background.pending(), 0);
}

#[test]
fn d1_044_list_response_is_sent_off_the_poll_loop() {
    let mut rig = Rig::new("list-ok");
    rig.service.handle(&ControlMessage {
        request_id: Some(Uuid::from_u128(6)),
        directory_path: Some("/Applications".to_string()),
        ..ControlMessage::new(T::FileListRequest)
    });
    assert!(rig.transport.sent().is_empty(), "not sent on the poll loop");
    assert_eq!(rig.background.run_all(), 1);
    let sent = rig.transport.sent();
    assert_eq!(sent[0].message_type, T::FileListResponse);
    assert_eq!(sent[0].directory_path.as_deref(), Some("/Applications"));
    assert!(sent[0].file_entries.is_some());
}

// ------------------------------------------------------- 다운로드

#[test]
fn d1_045_download_streams_256k_chunks_and_completes() {
    let mut rig = Rig::new("download");
    let bytes: Vec<u8> = (0..600_000u32).map(|i| i as u8).collect();
    std::fs::write(rig.path("big.bin"), &bytes).unwrap();
    rig.service
        .handle(&download_request(1, &rig.path("big.bin")));
    assert_eq!(rig.transport.sent_types(), [T::FileDownloadBegin]);
    assert_eq!(rig.transport.sent()[0].total_bytes, Some(600_000));
    assert_eq!(rig.file_queue.run_all(), 1);

    let chunks = rig.transport.chunks();
    let sizes: Vec<usize> = chunks.iter().map(|chunk| chunk.payload.len()).collect();
    assert_eq!(sizes, [262_144, 262_144, 75_712]);
    assert_eq!(
        chunks.iter().map(|chunk| chunk.offset).collect::<Vec<_>>(),
        [0, 262_144, 524_288]
    );
    assert!(
        chunks[..2]
            .iter()
            .all(|chunk| !chunk.flags.contains(FileChunkFlags::END_OF_FILE))
    );
    assert!(chunks[2].flags.contains(FileChunkFlags::END_OF_FILE));
    let joined: Vec<u8> = chunks
        .iter()
        .flat_map(|chunk| chunk.payload.clone())
        .collect();
    assert_eq!(joined, bytes);

    let state = rig.transport.0.lock().unwrap();
    assert_eq!(
        (state.opens, state.tags.as_slice()),
        (1, &[FILE_CHANNEL_TAG][..])
    );
    drop(state);
    let sent = rig.transport.sent();
    assert_eq!(sent[1].message_type, T::FileTransferComplete);
    assert_eq!(sent[1].bytes_transferred, Some(600_000));
    assert!(!rig.service.cancellations().is_cancelled(Uuid::from_u128(1)));
}

#[test]
fn d1_045_empty_file_sends_one_eof_sentinel() {
    let mut rig = Rig::new("download-empty");
    rig.dir.write("empty", "");
    rig.service.handle(&download_request(2, &rig.path("empty")));
    rig.file_queue.run_all();
    let chunks = rig.transport.chunks();
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].payload.is_empty());
    assert_eq!(chunks[0].total_length, 0);
    assert!(chunks[0].flags.contains(FileChunkFlags::END_OF_FILE));
    assert_eq!(
        rig.transport.sent_types(),
        [T::FileDownloadBegin, T::FileTransferComplete]
    );
}

#[test]
fn d1_045_second_download_reuses_the_file_stream() {
    let mut rig = Rig::new("download-reuse");
    rig.dir.write("a", "aa");
    rig.dir.write("b", "bbb");
    rig.service.handle(&download_request(3, &rig.path("a")));
    rig.service.handle(&download_request(4, &rig.path("b")));
    rig.file_queue.run_all();
    let state = rig.transport.0.lock().unwrap();
    assert_eq!(state.opens, 1);
    assert_eq!(state.tags, [FILE_CHANNEL_TAG]);
    assert_eq!(state.chunks.len(), 2);
}

#[test]
fn d1_045_download_errors_use_the_swift_codes() {
    let mut rig = Rig::new("download-errors");
    std::fs::create_dir(rig.dir.file("folder")).unwrap();
    rig.service
        .handle(&download_request(5, &rig.path("missing")));
    rig.service
        .handle(&download_request(6, &rig.path("folder")));
    let messages: Vec<String> = rig
        .transport
        .sent()
        .iter()
        .map(|message| message.error_message.clone().unwrap_or_default())
        .collect();
    assert_eq!(
        messages,
        [
            format!("NOT_FOUND: file not found: {}", rig.path("missing")),
            format!("IS_DIRECTORY: not a regular file: {}", rig.path("folder")),
        ]
    );
    assert!(
        rig.transport
            .sent_types()
            .iter()
            .all(|kind| *kind == T::FileTransferError)
    );
    assert_eq!(rig.file_queue.pending(), 0);
}

#[test]
fn d1_045_terminal_scoped_download_without_a_bridge_fails_with_terminal_root() {
    let mut rig = Rig::new("download-terminal");
    let mut request = download_request(7, "notes.txt");
    request.terminal_id = Some("pane-1".to_string());
    rig.service.handle(&request);
    // 취소 등록이 루트 해석보다 먼저다.
    assert_eq!(
        rig.service.cancellations().cancel(Uuid::from_u128(7)),
        DownloadCancelState::Queued
    );
    rig.service.cancellations().begin(Uuid::from_u128(7));
    assert_eq!(rig.background.run_all(), 1);
    assert_eq!(
        rig.transport.sent()[0].error_message.as_deref(),
        Some(
            "TERMINAL_ROOT: could not resolve this terminal's directory: terminal bridge is not \
             available"
        )
    );
}

#[test]
fn download_cancel_while_queued_never_opens_the_stream_or_aborts_others() {
    let mut rig = Rig::new("cancel-queued");
    rig.dir.write("a", "aaaa");
    rig.dir.write("b", "bbbb");
    rig.service.handle(&download_request(10, &rig.path("a")));
    rig.service.handle(&download_request(11, &rig.path("b")));
    rig.service.handle(&download_cancel(11));
    assert_eq!(
        rig.transport.0.lock().unwrap().closes,
        0,
        "queued cancel keeps the stream"
    );
    rig.file_queue.run_all();
    let chunks = rig.transport.chunks();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].transfer_id, Uuid::from_u128(10));
    assert_eq!(
        rig.logs
            .field("beamlink_file_download_cancel_requested", "state")
            .as_deref(),
        Some("queued")
    );
    assert!(
        rig.logs
            .names()
            .contains(&"beamlink_file_download_cancelled".to_string())
    );
    assert_eq!(
        rig.transport.sent_types(),
        [
            T::FileDownloadBegin,
            T::FileDownloadBegin,
            T::FileTransferComplete
        ]
    );
}

#[test]
fn download_cancel_while_streaming_aborts_the_shared_stream() {
    let mut rig = Rig::new("cancel-streaming");
    rig.dir.write("a", "aaaa");
    rig.service.handle(&download_request(12, &rig.path("a")));
    // 직렬 송신자가 이 전송을 잡은 순간을 만든다.
    assert!(
        rig.service
            .cancellations()
            .begin_streaming(Uuid::from_u128(12))
    );
    rig.service.handle(&download_cancel(12));
    assert_eq!(rig.transport.0.lock().unwrap().closes, 1);
    assert_eq!(
        rig.logs
            .field("beamlink_file_download_cancel_requested", "state")
            .as_deref(),
        Some("streaming")
    );
    rig.file_queue.run_all();
    assert!(rig.transport.chunks().is_empty());
    assert_eq!(rig.transport.sent_types(), [T::FileDownloadBegin]);
}

/// Swift `testHostCancelAbortsTheBoundedFileStreamAndWaitsForDrain` 의 드레인 대기: 마지막
/// 조각을 넣은 뒤, 완료를 알리기 전에 30초 한도로 한 번 기다린다. 시간 안에 비지 않으면
/// 완료 대신 `SEND_STALLED` 오류를 보낸다.
#[test]
fn download_waits_for_the_file_stream_to_drain_before_reporting_completion() {
    let mut rig = Rig::new("drain");
    rig.dir.write("a", "aaaa");
    rig.service.handle(&download_request(14, &rig.path("a")));
    rig.file_queue.run_all();
    let chunks = rig.transport.chunks().len();
    assert!(chunks >= 1);
    assert_eq!(
        rig.transport.0.lock().unwrap().drains,
        // 모든 조각 뒤, FileDownloadBegin 하나만 나간 시점(완료 전).
        [(beamlink_host::files::FILE_SEND_DRAIN_TIMEOUT, chunks, 1)]
    );
    assert_eq!(
        beamlink_host::files::FILE_SEND_DRAIN_TIMEOUT,
        Duration::from_secs(30)
    );
    assert_eq!(
        rig.transport.sent_types(),
        [T::FileDownloadBegin, T::FileTransferComplete]
    );

    let mut rig = Rig::new("drain-stall");
    rig.dir.write("a", "aaaa");
    rig.transport.0.lock().unwrap().drain_stalls = true;
    rig.service.handle(&download_request(15, &rig.path("a")));
    rig.file_queue.run_all();
    assert_eq!(rig.transport.0.lock().unwrap().drains.len(), 1);
    let sent = rig.transport.sent();
    assert_eq!(
        sent.iter().map(|m| m.message_type).collect::<Vec<_>>(),
        [T::FileDownloadBegin, T::FileTransferError]
    );
    assert!(
        sent[1]
            .error_message
            .as_deref()
            .is_some_and(|message| message.starts_with("SEND_STALLED"))
    );
}

#[test]
fn download_cancel_for_unknown_transfer_is_ignored() {
    let mut rig = Rig::new("cancel-unknown");
    rig.service.handle(&download_cancel(99));
    assert!(rig.logs.names().is_empty());
    assert_eq!(rig.transport.0.lock().unwrap().closes, 0);
}

#[test]
fn disconnect_cancels_downloads_that_have_not_streamed() {
    let mut rig = Rig::new("cancel-all");
    rig.dir.write("a", "aaaa");
    rig.service.handle(&download_request(13, &rig.path("a")));
    rig.service.cancel_downloads();
    rig.file_queue.run_all();
    assert!(rig.transport.chunks().is_empty());
    assert_eq!(
        rig.logs
            .field("beamlink_file_download_cancelled", "bytes")
            .as_deref(),
        Some("0")
    );
}

// --------------------------------------------------------- 업로드

#[test]
fn d1_046_upload_writes_into_home_and_completes() {
    let mut rig = Rig::new("upload");
    rig.service
        .handle(&upload_request(20, &rig.home, "../../photo.jpg", 5));
    let begin = &rig.transport.sent()[0];
    assert_eq!(begin.message_type, T::FileUploadBegin);
    let destination = begin.file_path.clone().unwrap();
    // lastPathComponent 만 쓴다 — 올리는 폴더 밖으로 못 나간다.
    assert_eq!(file_name(&destination), "photo.jpg");
    assert_eq!(rig.service.active_upload_count(), 1);
    rig.service
        .handle_upload_chunk(&chunk(20, 0, 5, FileChunkFlags::empty(), b"hel"));
    rig.service
        .handle_upload_chunk(&chunk(20, 3, 5, FileChunkFlags::END_OF_FILE, b"lo"));
    assert_eq!(std::fs::read(&destination).unwrap(), b"hello");
    let done = &rig.transport.sent()[1];
    assert_eq!(done.message_type, T::FileTransferComplete);
    assert_eq!(done.bytes_transferred, Some(5));
    assert_eq!(rig.service.active_upload_count(), 0);
}

#[test]
fn d1_046_upload_name_collision_gets_a_suffix() {
    let mut rig = Rig::new("upload-collision");
    rig.dir.write("a.txt", "old");
    rig.service
        .handle(&upload_request(21, &rig.home, "a.txt", 1));
    let destination = rig.transport.sent()[0].file_path.clone().unwrap();
    assert_eq!(file_name(&destination), "a (1).txt");
    assert_eq!(
        std::fs::read_to_string(rig.dir.file("a.txt")).unwrap(),
        "old"
    );
}

#[test]
fn d1_046_upload_is_refused_outside_home_and_through_symlinks() {
    let mut rig = Rig::new("upload-outside");
    std::os::unix::fs::symlink("/etc", rig.dir.file("escape")).unwrap();
    rig.service.handle(&upload_request(22, "/etc", "x", 1));
    rig.service
        .handle(&upload_request(23, &rig.path("escape"), "x", 1));
    let messages: Vec<String> = rig
        .transport
        .sent()
        .iter()
        .map(|message| message.error_message.clone().unwrap())
        .collect();
    assert_eq!(
        messages,
        [
            "READ_ONLY: 홈 폴더 밖은 읽기 전용입니다: /etc".to_string(),
            format!(
                "READ_ONLY: 홈 폴더 밖은 읽기 전용입니다: {}",
                rig.path("escape")
            ),
        ]
    );
    assert_eq!(rig.service.active_upload_count(), 0);
}

#[test]
fn d1_046_upload_rejects_bad_names_and_missing_folders() {
    let mut rig = Rig::new("upload-bad");
    rig.service.handle(&upload_request(24, &rig.home, "..", 1));
    rig.service
        .handle(&upload_request(25, &rig.path("nope"), "x", 1));
    let messages: Vec<String> = rig
        .transport
        .sent()
        .iter()
        .map(|message| message.error_message.clone().unwrap())
        .collect();
    assert_eq!(
        messages,
        [
            "INVALID_NAME: invalid file name: ..".to_string(),
            format!("NO_SUCH_DIR: no such directory: {}", rig.path("nope")),
        ]
    );
}

#[test]
fn d1_046_upload_needs_total_plus_2_gib_headroom() {
    let mut rig = Rig::new("upload-space");
    rig.volumes.set_available(Some(DISK_HEADROOM_BYTES + 4));
    rig.service.handle(&upload_request(26, &rig.home, "big", 5));
    assert_eq!(
        rig.transport.sent()[0].error_message.as_deref(),
        Some("NO_SPACE: 디스크 여유 공간이 부족합니다")
    );
    rig.service
        .handle(&upload_request(27, &rig.home, "fits", 4));
    assert_eq!(rig.transport.sent()[1].message_type, T::FileUploadBegin);
}

#[test]
fn d1_046_size_mismatch_and_client_abort_delete_the_partial_file() {
    let mut rig = Rig::new("upload-mismatch");
    rig.service
        .handle(&upload_request(28, &rig.home, "short", 5));
    rig.service
        .handle(&upload_request(29, &rig.home, "aborted", 5));
    rig.service
        .handle_upload_chunk(&chunk(28, 0, 5, FileChunkFlags::END_OF_FILE, b"abc"));
    rig.service
        .handle_upload_chunk(&chunk(29, 0, 5, FileChunkFlags::empty(), b"ab"));
    rig.service
        .handle_upload_chunk(&chunk(29, 2, 5, FileChunkFlags::ERROR, b""));
    assert!(!rig.dir.file("short").exists());
    assert!(!rig.dir.file("aborted").exists());
    let errors: Vec<String> = rig
        .transport
        .sent()
        .iter()
        .filter(|message| message.message_type == T::FileTransferError)
        .map(|message| message.error_message.clone().unwrap())
        .collect();
    assert_eq!(
        errors,
        [
            "UPLOAD_FAILED: size mismatch: got 3 of 5",
            "UPLOAD_FAILED: client aborted the transfer"
        ]
    );
}

#[test]
fn d1_046_disconnect_discards_unfinished_uploads() {
    let mut rig = Rig::new("upload-disconnect");
    rig.service
        .handle(&upload_request(30, &rig.home, "partial", 10));
    rig.service
        .handle_upload_chunk(&chunk(30, 0, 10, FileChunkFlags::empty(), b"12345"));
    assert!(rig.dir.file("partial").exists());
    rig.service.discard_uploads();
    assert!(!rig.dir.file("partial").exists());
    assert_eq!(rig.service.active_upload_count(), 0);
    assert!(
        rig.logs
            .names()
            .contains(&"beamlink_file_upload_aborted".to_string())
    );
}

#[test]
fn d1_046_poll_handles_at_most_64_upload_chunks() {
    let mut rig = Rig::new("upload-poll");
    rig.service
        .handle(&upload_request(31, &rig.home, "many", 70));
    for index in 0..70u64 {
        let flags = if index == 69 {
            FileChunkFlags::END_OF_FILE
        } else {
            FileChunkFlags::empty()
        };
        rig.transport
            .push_inbound(chunk(31, index, 70, flags, b"x"));
    }
    assert_eq!(MAX_UPLOAD_CHUNKS_PER_POLL, 64);
    assert_eq!(rig.service.poll_upload_chunks(), 64);
    assert_eq!(rig.service.active_upload_count(), 1);
    assert_eq!(rig.service.poll_upload_chunks(), 6);
    assert_eq!(rig.service.poll_upload_chunks(), 0);
    assert_eq!(std::fs::read(rig.dir.file("many")).unwrap().len(), 70);
    assert_eq!(rig.service.active_upload_count(), 0);
}

// ------------------------------------------------------- 파일 작업

#[test]
fn d1_048_write_file_within_home_and_size_limit() {
    let rig = Rig::new("op-write");
    rig.dir.write("notes.txt", "old");
    let path = rig.path("notes.txt");
    let written = run_operation(
        &rig,
        &operation(FileOperation::WriteFile, |m| {
            m.source_paths = Some(vec![path.clone()]);
            m.text = Some("한글 편집\n".to_string());
        }),
    )
    .unwrap();
    assert_eq!(written, std::slice::from_ref(&path));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "한글 편집\n");

    let limit = ControlMessage::MAX_INLINE_FILE_TEXT_BYTES;
    let at_limit = run_operation(
        &rig,
        &operation(FileOperation::WriteFile, |m| {
            m.source_paths = Some(vec![path.clone()]);
            m.text = Some("a".repeat(limit));
        }),
    );
    assert!(at_limit.is_ok());
    let over = run_operation(
        &rig,
        &operation(FileOperation::WriteFile, |m| {
            m.source_paths = Some(vec![path.clone()]);
            m.text = Some("a".repeat(limit + 1));
        }),
    );
    assert_eq!(over.unwrap_err(), "text file is too large to edit");

    let outside = run_operation(
        &rig,
        &operation(FileOperation::WriteFile, |m| {
            m.source_paths = Some(vec!["/etc/hosts".to_string()]);
            m.text = Some("x".to_string());
        }),
    );
    assert_eq!(
        outside.unwrap_err(),
        "홈 폴더 밖 또는 보호된 위치는 편집할 수 없습니다: /etc/hosts"
    );
}

#[test]
fn d1_048_create_and_rename() {
    let rig = Rig::new("op-create");
    let created = run_operation(
        &rig,
        &operation(FileOperation::CreateDirectory, |m| {
            m.destination_path = Some(rig.home.clone());
            m.new_name = Some("새 폴더".to_string());
        }),
    )
    .unwrap();
    assert!(Path::new(&created[0]).is_dir());
    let file = run_operation(
        &rig,
        &operation(FileOperation::CreateFile, |m| {
            m.destination_path = Some(rig.home.clone());
            m.new_name = Some("a.txt".to_string());
        }),
    )
    .unwrap();
    assert_eq!(std::fs::read(&file[0]).unwrap(), b"");
    let again = run_operation(
        &rig,
        &operation(FileOperation::CreateFile, |m| {
            m.destination_path = Some(rig.home.clone());
            m.new_name = Some("a.txt".to_string());
        }),
    );
    assert_eq!(again.unwrap_err(), "already exists: a.txt");

    let renamed = run_operation(
        &rig,
        &operation(FileOperation::Rename, |m| {
            m.source_paths = Some(vec![file[0].clone()]);
            m.new_name = Some("b.txt".to_string());
        }),
    )
    .unwrap();
    assert_eq!(file_name(&renamed[0]), "b.txt");
    assert!(!rig.dir.file("a.txt").exists());
    let bad = run_operation(
        &rig,
        &operation(FileOperation::Rename, |m| {
            m.source_paths = Some(vec![renamed[0].clone()]);
            m.new_name = Some("../x".to_string());
        }),
    );
    assert_eq!(bad.unwrap_err(), "invalid name: ../x");
}

#[test]
fn d1_048_copy_refuses_itself_and_suffixes_collisions() {
    let rig = Rig::new("op-copy");
    std::fs::create_dir_all(rig.dir.file("a/sub")).unwrap();
    rig.dir.write("a.txt", "1");
    let into_itself = run_operation(
        &rig,
        &operation(FileOperation::Copy, |m| {
            m.source_paths = Some(vec![rig.path("a")]);
            m.destination_path = Some(rig.path("a/sub"));
        }),
    );
    assert_eq!(
        into_itself.unwrap_err(),
        "폴더를 자기 안으로 옮길 수 없습니다"
    );

    let copied = run_operation(
        &rig,
        &operation(FileOperation::Copy, |m| {
            m.source_paths = Some(vec![rig.path("a.txt")]);
            m.destination_path = Some(rig.home.clone());
        }),
    )
    .unwrap();
    assert_eq!(file_name(&copied[0]), "a (1).txt");
    assert_eq!(std::fs::read_to_string(&copied[0]).unwrap(), "1");

    // 같은 폴더로 이동은 할 일이 없다("(1)" 을 만들지 않는다).
    let moved = run_operation(
        &rig,
        &operation(FileOperation::Move, |m| {
            m.source_paths = Some(vec![rig.path("a.txt")]);
            m.destination_path = Some(rig.home.clone());
        }),
    )
    .unwrap();
    assert!(moved.is_empty());
    assert!(rig.dir.file("a.txt").exists());
}

#[test]
fn d1_048_copy_needs_room_and_writes_only_inside_home() {
    let rig = Rig::new("op-copy-room");
    rig.dir.write("a.txt", "12345");
    std::fs::create_dir(rig.dir.file("to")).unwrap();
    rig.volumes.set_available(Some(DISK_HEADROOM_BYTES + 4));
    let no_room = run_operation(
        &rig,
        &operation(FileOperation::Copy, |m| {
            m.source_paths = Some(vec![rig.path("a.txt")]);
            m.destination_path = Some(rig.path("to"));
        }),
    );
    assert_eq!(no_room.unwrap_err(), "디스크 여유 공간이 부족합니다");
    rig.volumes.set_available(Some(DISK_HEADROOM_BYTES + 5));
    assert!(
        run_operation(
            &rig,
            &operation(FileOperation::Copy, |m| {
                m.source_paths = Some(vec![rig.path("a.txt")]);
                m.destination_path = Some(rig.path("to"));
            }),
        )
        .is_ok()
    );
    let outside = run_operation(
        &rig,
        &operation(FileOperation::Copy, |m| {
            m.source_paths = Some(vec![rig.path("a.txt")]);
            m.destination_path = Some("/tmp".to_string());
        }),
    );
    assert_eq!(outside.unwrap_err(), "홈 폴더 밖은 읽기 전용입니다: /tmp");
}

#[test]
fn d1_048_delete_moves_to_trash_and_skips_missing() {
    let rig = Rig::new("op-delete");
    rig.dir.write("a.txt", "1");
    let removed = run_operation(
        &rig,
        &operation(FileOperation::Delete, |m| {
            m.source_paths = Some(vec![rig.path("a.txt"), rig.path("missing")]);
        }),
    )
    .unwrap();
    assert_eq!(removed, [rig.path("a.txt")]);
    assert!(!rig.dir.file("a.txt").exists());
    assert!(rig.dir.file(".trash/a.txt").exists());
    let protected = run_operation(
        &rig,
        &operation(FileOperation::Delete, |m| {
            m.source_paths = Some(vec![rig.home.clone()]);
        }),
    );
    assert_eq!(
        protected.unwrap_err(),
        format!("보호된 위치는 삭제할 수 없습니다: {}", rig.home)
    );
}

#[test]
fn d1_048_operation_runs_on_the_file_queue_and_reports_result_paths() {
    let mut rig = Rig::new("op-service");
    rig.service
        .handle(&operation(FileOperation::CreateFile, |m| {
            m.destination_path = Some(rig.home.clone());
            m.new_name = Some("x.txt".to_string());
        }));
    assert!(rig.transport.sent().is_empty(), "not on the poll loop");
    assert_eq!(rig.file_queue.run_all(), 1);
    let result = &rig.transport.sent()[0];
    assert_eq!(result.message_type, T::FileOperationResult);
    assert_eq!(result.transfer_status.as_deref(), Some("ok"));
    assert_eq!(result.file_operation, Some(FileOperation::CreateFile));
    assert_eq!(
        result
            .result_paths
            .as_deref()
            .map(|paths| file_name(&paths[0])),
        Some("x.txt".to_string())
    );
}
