//! 파일 메시지 처리와 전송 — Swift `main.swift:888-938`(목록), `1039-1284`(다운로드·취소),
//! `1286-1415`(업로드), `1444-1490`(파일 작업), `1804-1817`(오류 송신), `2859-2879`(끊김
//! 정리), `3950-3989`(업로드 청크 폴링).
//!
//! 스레드:
//! - 메시지 처리·업로드 청크는 폴 루프(세션이 잠근 라우터)에서 돈다.
//! - 다운로드 송신과 파일 작업은 직렬 파일 전송 큐([`FileService`] 의 `file_queue`)에서
//!   돈다 — 큰 복사·전송이 폴 루프를 막지 않는다.
//! - 목록 응답 송신과 터미널 루트 해석은 배경 실행기(`background`)에서 돈다(Swift 의
//!   `DispatchQueue.global` 과 `Task`).
//!
//! 테스트는 두 실행기를 수동 실행기로 바꿔 순서를 직접 돌린다.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::{
    ControlMessage, ControlMessageType as T, FILE_CHANNEL_TAG, FileChunk, FileChunkFlags,
    FileOperation, Uuid,
};

use super::FileVolumes;
use super::cancel::{DownloadCancelState, DownloadCancellations};
use super::operations::perform_file_operation;
use super::rules::{
    DISK_HEADROOM_BYTES, FileRules, is_listable_path, list_directory, sanitized_name,
    unique_destination_path,
};
use crate::events::HostEvent;
use crate::macos::foundation;
use crate::seams::{FileTransport, SharedEventSink, emit_shared};
use crate::token::{RandomSource, uuid_string};

/// 폴 루프 한 번에 처리하는 업로드 청크 상한 — 업로드가 길어도 control 메시지에 제때
/// 답한다(Swift `maxUploadChunksPerPoll`).
pub const MAX_UPLOAD_CHUNKS_PER_POLL: usize = 64;
/// 파일 스트림 START_COMPLETE 대기 상한.
pub const FILE_STREAM_READY_TIMEOUT: Duration = Duration::from_millis(5_000);
const FILE_STREAM_READY_POLL: Duration = Duration::from_millis(5);
/// 마지막 청크까지 msquic 이 돌려줄 때까지 기다리는 상한.
pub const FILE_SEND_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

/// 실행기에 넘기는 작업 하나.
pub type FileJob = Box<dyn FnOnce() + Send>;

/// 작업 실행기. 파일 전송 큐는 넘긴 순서대로 하나씩 실행해야 한다.
pub trait FileTaskExecutor: Send + Sync {
    fn submit(&self, job: FileJob);
}

/// 스레드 하나로 순서대로 실행하는 큐(Swift 직렬 `DispatchQueue`).
pub struct SerialFileQueue {
    sender: Mutex<Sender<FileJob>>,
}

impl SerialFileQueue {
    pub fn new(name: &str) -> Arc<Self> {
        let (sender, receiver) = mpsc::channel::<FileJob>();
        let spawned = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job();
                }
            });
        if spawned.is_err() {
            // 스레드를 못 만들면 받는 쪽이 없어 submit 이 작업을 버린다.
        }
        Arc::new(Self {
            sender: Mutex::new(sender),
        })
    }
}

impl FileTaskExecutor for SerialFileQueue {
    fn submit(&self, job: FileJob) {
        let _ = self
            .sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(job);
    }
}

/// 작업마다 새 스레드(Swift `DispatchQueue.global`·`Task`).
#[derive(Debug, Default)]
pub struct ThreadPerJob;

impl FileTaskExecutor for ThreadPerJob {
    fn submit(&self, job: FileJob) {
        let _ = std::thread::Builder::new()
            .name("beamlink.host.file-background".into())
            .spawn(job);
    }
}

/// 터미널 범위 다운로드의 루트 해석 실패.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalRootError {
    /// 터미널 도구가 정한 코드·문구(Swift `TerminalHostToolError`) — 그대로 보낸다.
    Tool { code: String, message: String },
    /// 그 밖의 실패 — `TERMINAL_ROOT` 코드로 감싼다.
    Other(String),
}

pub type TerminalRootResult = Result<String, TerminalRootError>;

/// 터미널 cwd 아래로 다운로드 경로를 해석한다(W7 터미널 브리지 훅). 배경 실행기에서
/// 부르므로 기다려도 된다.
pub trait TerminalRootResolver: Send + Sync {
    fn resolve_download_path(&self, terminal_id: &str, requested_path: &str) -> TerminalRootResult;
}

/// W7 전의 기본값: 터미널 브리지가 없어 언제나 실패한다.
#[derive(Debug, Default)]
pub struct NoTerminalRoots;

impl TerminalRootResolver for NoTerminalRoots {
    fn resolve_download_path(
        &self,
        _terminal_id: &str,
        _requested_path: &str,
    ) -> TerminalRootResult {
        Err(TerminalRootError::Other(
            "terminal bridge is not available".to_string(),
        ))
    }
}

struct UploadState {
    transfer_id: Uuid,
    destination_path: String,
    file: Option<File>,
    total_bytes: u64,
    received: u64,
}

/// 실행기 사이에서 공유하는 부분.
struct Shared {
    rules: FileRules,
    volumes: Arc<dyn FileVolumes>,
    transport: Arc<dyn FileTransport>,
    events: SharedEventSink,
    cancellations: DownloadCancellations,
    file_queue: Arc<dyn FileTaskExecutor>,
    random: Mutex<Box<dyn RandomSource>>,
}

impl Shared {
    fn emit(&self, event: HostEvent) {
        emit_shared(&self.events, event);
    }

    fn log(&self, event: &'static str, fields: Vec<(&'static str, String)>) {
        self.emit(HostEvent::log(event, fields));
    }

    fn random(&self) -> MutexGuard<'_, Box<dyn RandomSource>> {
        self.random.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: ControlMessage) -> Result<(), String> {
        let message = message.validated().map_err(|error| error.to_string())?;
        self.transport
            .send_control(&message)
            .map_err(|error| error.to_string())
    }

    /// Swift `sendFileTransferError`: `error_message` 는 `"CODE: message"`.
    fn send_transfer_error(&self, transfer_id: Uuid, code: &str, message: &str) {
        self.log(
            "beamlink_file_transfer_error",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                ("code", code.to_string()),
                ("message", message.to_string()),
            ],
        );
        let _ = self.send(ControlMessage {
            request_id: Some(transfer_id),
            error_message: Some(format!("{code}: {message}")),
            ..ControlMessage::new(T::FileTransferError)
        });
    }

    fn log_download_cancelled(&self, transfer_id: Uuid, bytes: u64) {
        self.log(
            "beamlink_file_download_cancelled",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                ("bytes", bytes.to_string()),
            ],
        );
    }

    /// Swift `beginFileDownload`: 검사 → FILE_DOWNLOAD_BEGIN → 파일 전송 큐에 송신을 넣는다.
    fn begin_file_download(self: &Arc<Self>, transfer_id: Uuid, resolved: String) {
        let failure = match foundation::file_exists(&resolved) {
            None => Some(("NOT_FOUND", format!("file not found: {resolved}"))),
            Some(true) => Some(("IS_DIRECTORY", format!("not a regular file: {resolved}"))),
            Some(false) if !foundation::is_readable_file(&resolved) => {
                Some(("UNREADABLE", format!("file is not readable: {resolved}")))
            }
            Some(false) => None,
        };
        if let Some((code, message)) = failure {
            self.cancellations.finish(transfer_id);
            self.send_transfer_error(transfer_id, code, &message);
            return;
        }
        if self.cancellations.is_cancelled(transfer_id) {
            self.cancellations.finish(transfer_id);
            self.log_download_cancelled(transfer_id, 0);
            return;
        }
        // Swift 는 `attributesOfItem` 으로 크기를 읽는다(심링크면 링크 자체).
        let total_bytes = foundation::attributes_of_item(&resolved)
            .and_then(|attributes| attributes.size)
            .unwrap_or(0);
        let begin = ControlMessage {
            request_id: Some(transfer_id),
            file_path: Some(resolved.clone()),
            total_bytes: Some(total_bytes),
            direction: Some("download".to_string()),
            ..ControlMessage::new(T::FileDownloadBegin)
        };
        if let Err(message) = self.send(begin) {
            self.cancellations.finish(transfer_id);
            self.log(
                "beamlink_file_download_begin_failed",
                vec![
                    ("transfer_id", uuid_string(transfer_id)),
                    ("path", resolved),
                    ("message", message),
                ],
            );
            return;
        }
        self.log(
            "beamlink_file_download_started",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                ("path", resolved.clone()),
                ("total_bytes", total_bytes.to_string()),
            ],
        );
        let shared = Arc::clone(self);
        self.file_queue.submit(Box::new(move || {
            shared.stream_file_download(transfer_id, &resolved, total_bytes);
        }));
    }

    /// 파일 스트림이 없으면 열고 START_COMPLETE 를 기다린 뒤 태그를 보낸다. 연결마다 한
    /// 번만 열어 재사용한다. 실패면 보낼 오류(코드, 문구), 취소면 `Err(None)`.
    fn ensure_file_stream(&self, transfer_id: Uuid) -> Result<(), Option<(&'static str, String)>> {
        if self.transport.is_file_stream_ready() {
            return Ok(());
        }
        self.transport
            .open_file_stream()
            .map_err(|error| Some(("STREAM_OPEN", error.to_string())))?;
        let mut waited = Duration::ZERO;
        while !self.transport.is_file_stream_ready() && waited < FILE_STREAM_READY_TIMEOUT {
            if self.cancellations.is_cancelled(transfer_id) {
                return Err(None);
            }
            std::thread::sleep(FILE_STREAM_READY_POLL);
            waited += FILE_STREAM_READY_POLL;
        }
        if !self.transport.is_file_stream_ready() {
            return Err(Some((
                "STREAM_NOT_READY",
                "file stream did not become ready".to_string(),
            )));
        }
        self.transport
            .send_channel_tag(FILE_CHANNEL_TAG)
            .map_err(|error| Some(("TAG_SEND", error.to_string())))
    }

    /// Swift `streamFileDownload`. 파일 전송 큐에서만 부른다.
    fn stream_file_download(&self, transfer_id: Uuid, path: &str, total_bytes: u64) {
        if !self.cancellations.begin_streaming(transfer_id) {
            self.cancellations.finish(transfer_id);
            self.log_download_cancelled(transfer_id, 0);
            return;
        }
        self.stream_claimed(transfer_id, path, total_bytes);
        self.cancellations.finish(transfer_id);
    }

    fn stream_claimed(&self, transfer_id: Uuid, path: &str, total_bytes: u64) {
        if self.cancellations.is_cancelled(transfer_id) {
            self.log_download_cancelled(transfer_id, 0);
            return;
        }
        match self.ensure_file_stream(transfer_id) {
            Ok(()) => {}
            Err(None) => {
                self.log_download_cancelled(transfer_id, 0);
                return;
            }
            Err(Some((code, message))) => {
                self.send_transfer_error(transfer_id, code, &message);
                return;
            }
        }
        let Ok(mut file) = File::open(path) else {
            self.send_transfer_error(transfer_id, "READ_FAILED", "cannot open input stream");
            return;
        };
        let mut buffer = vec![0u8; FileChunk::MAX_PAYLOAD_BYTES];
        let mut offset: u64 = 0;
        loop {
            if self.cancellations.is_cancelled(transfer_id) {
                self.log_download_cancelled(transfer_id, offset);
                return;
            }
            let read = match read_full(&mut file, &mut buffer) {
                Ok(read) => read,
                Err(error) => {
                    self.send_transfer_error(transfer_id, "READ_FAILED", &error.to_string());
                    return;
                }
            };
            if read == 0 {
                break;
            }
            if self.cancellations.is_cancelled(transfer_id) {
                self.log_download_cancelled(transfer_id, offset);
                return;
            }
            let chunk_offset = offset;
            offset += read as u64;
            let chunk = FileChunk {
                transfer_id,
                offset: chunk_offset,
                total_length: total_bytes,
                flags: if offset >= total_bytes {
                    FileChunkFlags::END_OF_FILE
                } else {
                    FileChunkFlags::empty()
                },
                payload: buffer[..read].to_vec(),
            };
            if let Err(error) = self.transport.send_file_chunk(&chunk) {
                if self.cancellations.is_cancelled(transfer_id) {
                    self.log_download_cancelled(transfer_id, offset);
                } else {
                    self.send_transfer_error(transfer_id, "SEND_FAILED", &error.to_string());
                }
                return;
            }
        }
        if self.cancellations.is_cancelled(transfer_id) {
            self.log_download_cancelled(transfer_id, offset);
            return;
        }
        // 빈 파일은 루프에 들어가지 않는다 — EOF 표시를 따로 보낸다.
        if total_bytes == 0 {
            let eof = FileChunk {
                transfer_id,
                offset: 0,
                total_length: 0,
                flags: FileChunkFlags::END_OF_FILE,
                payload: Vec::new(),
            };
            let _ = self.transport.send_file_chunk(&eof);
        }
        // msquic 이 마지막 페이로드를 놓을 때까지 취소 토큰을 살려 둔다 — EOF 를 넣은 뒤
        // 끝나기 전에 온 취소도 남은 바이트를 막는다.
        let is_cancelled = || self.cancellations.is_cancelled(transfer_id);
        let drained = self
            .transport
            .wait_for_file_sends_drained(FILE_SEND_DRAIN_TIMEOUT, &is_cancelled);
        if self.cancellations.is_cancelled(transfer_id) {
            self.log_download_cancelled(transfer_id, offset);
            return;
        }
        if !drained {
            self.send_transfer_error(transfer_id, "SEND_STALLED", "file stream did not drain");
            return;
        }
        let _ = self.send(ControlMessage {
            request_id: Some(transfer_id),
            bytes_transferred: Some(offset),
            transfer_status: Some("ok".to_string()),
            ..ControlMessage::new(T::FileTransferComplete)
        });
        self.log(
            "beamlink_file_download_completed",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                ("bytes", offset.to_string()),
            ],
        );
    }

    /// Swift `handleFileOperationRequest` 의 큐 안 부분.
    fn run_file_operation(
        &self,
        request_id: Uuid,
        operation: FileOperation,
        control: &ControlMessage,
    ) {
        let outcome = {
            let mut random = self.random();
            perform_file_operation(
                operation,
                control,
                &self.rules,
                self.volumes.as_ref(),
                random.as_mut(),
            )
        };
        match outcome {
            Ok(written) => {
                self.log(
                    "beamlink_file_operation_completed",
                    vec![
                        ("request_id", uuid_string(request_id)),
                        ("operation", operation.as_str().to_string()),
                        ("count", written.len().to_string()),
                    ],
                );
                let _ = self.send(ControlMessage {
                    request_id: Some(request_id),
                    transfer_status: Some("ok".to_string()),
                    file_operation: Some(operation),
                    result_paths: Some(written),
                    ..ControlMessage::new(T::FileOperationResult)
                });
            }
            Err(failure) => {
                self.log(
                    "beamlink_file_operation_failed",
                    vec![
                        ("request_id", uuid_string(request_id)),
                        ("operation", operation.as_str().to_string()),
                        ("completed", failure.completed.len().to_string()),
                        ("message", failure.message.clone()),
                    ],
                );
                // 이미 끝난 것은 함께 보낸다 — 폰이 디스크와 다른 목록을 보이지 않게.
                let result_paths = (!failure.completed.is_empty()).then_some(failure.completed);
                let _ = self.send(ControlMessage {
                    request_id: Some(request_id),
                    error_message: Some(failure.message),
                    transfer_status: Some("error".to_string()),
                    file_operation: Some(operation),
                    result_paths,
                    ..ControlMessage::new(T::FileOperationResult)
                });
            }
        }
    }
}

/// `InputStream.read` 처럼 버퍼를 채울 때까지(또는 EOF) 읽는다.
fn read_full(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// 파일 메시지 처리기. 라우터가 폴 루프에서 부른다.
pub struct FileService {
    shared: Arc<Shared>,
    background: Arc<dyn FileTaskExecutor>,
    terminal_roots: Arc<dyn TerminalRootResolver>,
    uploads: HashMap<Uuid, UploadState>,
}

impl FileService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rules: FileRules,
        volumes: Arc<dyn FileVolumes>,
        transport: Arc<dyn FileTransport>,
        events: SharedEventSink,
        random: Box<dyn RandomSource>,
        file_queue: Arc<dyn FileTaskExecutor>,
        background: Arc<dyn FileTaskExecutor>,
        terminal_roots: Arc<dyn TerminalRootResolver>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                rules,
                volumes,
                transport,
                events,
                cancellations: DownloadCancellations::new(),
                file_queue,
                random: Mutex::new(random),
            }),
            background,
            terminal_roots,
            uploads: HashMap::new(),
        }
    }

    /// 실제 실행기(직렬 큐 스레드 + 작업별 스레드)와 W7 전의 터미널 훅으로 만든다.
    pub fn with_default_executors(
        rules: FileRules,
        volumes: Arc<dyn FileVolumes>,
        transport: Arc<dyn FileTransport>,
        events: SharedEventSink,
        random: Box<dyn RandomSource>,
    ) -> Self {
        Self::new(
            rules,
            volumes,
            transport,
            events,
            random,
            SerialFileQueue::new("beamlink.host.file-transfer"),
            Arc::new(ThreadPerJob),
            Arc::new(NoTerminalRoots),
        )
    }

    pub fn rules(&self) -> &FileRules {
        &self.shared.rules
    }

    pub fn cancellations(&self) -> &DownloadCancellations {
        &self.shared.cancellations
    }

    pub fn active_upload_count(&self) -> usize {
        self.uploads.len()
    }

    /// 이 처리기가 맡는 메시지인지.
    pub fn handles(message_type: T) -> bool {
        matches!(
            message_type,
            T::FileListRequest
                | T::FileDownloadRequest
                | T::FileUploadRequest
                | T::FileTransferError
                | T::FileOperationRequest
        )
    }

    pub fn handle(&mut self, message: &ControlMessage) {
        match message.message_type {
            T::FileListRequest => self.handle_list_request(message),
            T::FileDownloadRequest => self.handle_download_request(message),
            T::FileUploadRequest => self.handle_upload_request(message),
            T::FileTransferError => self.handle_download_cancel(message),
            T::FileOperationRequest => self.handle_operation_request(message),
            _ => {}
        }
    }

    /// FILE_LIST_REQUEST. 응답 송신은 배경 실행기에서(큰 목록이 폴 루프를 막지
    /// 않게).
    fn handle_list_request(&mut self, message: &ControlMessage) {
        let (Some(directory_path), Some(request_id)) =
            (message.directory_path.as_deref(), message.request_id)
        else {
            return;
        };
        let shared = &self.shared;
        let resolved = shared.rules.resolve_file_path(directory_path);
        let list_error = |message: String, logged: String| {
            shared.log(
                "beamlink_file_list_failed",
                vec![("path", resolved.clone()), ("message", logged)],
            );
            let _ = shared.send(ControlMessage {
                request_id: Some(request_id),
                error_message: Some(message),
                ..ControlMessage::new(T::FileListError)
            });
        };
        if !is_listable_path(&resolved) {
            let text = format!("listing blocked for protected system path: {resolved}");
            list_error(text.clone(), text);
            return;
        }
        let response = list_directory(&resolved).and_then(|entries| {
            ControlMessage {
                request_id: Some(request_id),
                directory_path: Some(resolved.clone()),
                file_entries: Some(entries),
                ..ControlMessage::new(T::FileListResponse)
            }
            .validated()
            .map_err(|error| error.to_string())
        });
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                list_error(format!("cannot list {resolved}: {error}"), error);
                return;
            }
        };
        let shared = Arc::clone(&self.shared);
        self.background.submit(Box::new(move || {
            if let Err(error) = shared.transport.send_control(&response) {
                shared.log(
                    "beamlink_file_list_send_failed",
                    vec![("path", resolved), ("message", error.to_string())],
                );
            }
        }));
    }

    /// FILE_DOWNLOAD_REQUEST. 취소 등록을 루트 해석보다 먼저 한다 — 해석을
    /// 기다리는 동안에도 사용자 취소가 올 수 있다.
    fn handle_download_request(&mut self, message: &ControlMessage) {
        let (Some(file_path), Some(transfer_id)) = (message.file_path.clone(), message.request_id)
        else {
            return;
        };
        self.shared.cancellations.begin(transfer_id);
        if let Some(terminal_id) = message.terminal_id.clone() {
            let shared = Arc::clone(&self.shared);
            let roots = Arc::clone(&self.terminal_roots);
            self.background.submit(Box::new(move || {
                match roots.resolve_download_path(&terminal_id, &file_path) {
                    Ok(resolved) => shared.begin_file_download(transfer_id, resolved),
                    Err(error) => {
                        let was_cancelled = shared.cancellations.is_cancelled(transfer_id);
                        shared.cancellations.finish(transfer_id);
                        if was_cancelled {
                            return;
                        }
                        let (code, text) = match error {
                            TerminalRootError::Tool { code, message } => (code, message),
                            TerminalRootError::Other(message) => (
                                "TERMINAL_ROOT".to_string(),
                                format!("could not resolve this terminal's directory: {message}"),
                            ),
                        };
                        shared.send_transfer_error(transfer_id, &code, &text);
                    }
                }
            }));
            return;
        }
        let resolved = self.shared.rules.resolve_file_path(&file_path);
        self.shared.begin_file_download(transfer_id, resolved);
    }

    /// 폰의 FILE_TRANSFER_ERROR(direction=download, transfer_code=CANCELLED). 지금 공유
    /// 스트림을 쓰는 전송만 스트림을 abort 한다 — 뒤에 대기 중인 전송을 취소해도 앞의
    /// 전송이 잘리면 안 된다.
    fn handle_download_cancel(&mut self, message: &ControlMessage) {
        let (Some("download"), Some("CANCELLED"), Some(transfer_id)) = (
            message.direction.as_deref(),
            message.transfer_code.as_deref(),
            message.request_id,
        ) else {
            return;
        };
        let state = self.shared.cancellations.cancel(transfer_id);
        if state == DownloadCancelState::Missing {
            return;
        }
        if state == DownloadCancelState::Streaming {
            self.shared.transport.close_file_stream();
        }
        self.shared.log(
            "beamlink_file_download_cancel_requested",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                (
                    "state",
                    if state == DownloadCancelState::Streaming {
                        "streaming"
                    } else {
                        "queued"
                    }
                    .to_string(),
                ),
            ],
        );
    }

    /// FILE_UPLOAD_REQUEST.
    fn handle_upload_request(&mut self, message: &ControlMessage) {
        let (Some(directory_path), Some(file_name), Some(transfer_id), Some(total_bytes)) = (
            message.directory_path.as_deref(),
            message.file_name.as_deref(),
            message.request_id,
            message.total_bytes,
        ) else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let fail = |code: &str, text: String| shared.send_transfer_error(transfer_id, code, &text);
        // 이름은 폰이 준다 — 올리는 폴더 밖으로 나가지 못하게 이름 바꾸기·만들기와 같은
        // 규칙을 쓴다.
        let Ok(safe_name) = sanitized_name(&foundation::last_path_component(file_name)) else {
            fail("INVALID_NAME", format!("invalid file name: {file_name}"));
            return;
        };
        let resolved_dir = shared.rules.resolve_file_path(directory_path);
        if !shared.rules.is_within_home(&resolved_dir) {
            fail(
                "READ_ONLY",
                format!("홈 폴더 밖은 읽기 전용입니다: {resolved_dir}"),
            );
            return;
        }
        if foundation::file_exists(&resolved_dir) != Some(true) {
            fail("NO_SUCH_DIR", format!("no such directory: {resolved_dir}"));
            return;
        }
        // 부팅 볼륨이 차면 기계 전체가 흔들린다 — 들어가지 않을 업로드는 처음에 거절한다.
        if let Some(available) = shared.volumes.available_capacity(&resolved_dir)
            && total_bytes > 0
            && available
                < i64::try_from(total_bytes)
                    .unwrap_or(i64::MAX)
                    .saturating_add(DISK_HEADROOM_BYTES)
        {
            fail("NO_SPACE", "디스크 여유 공간이 부족합니다".to_string());
            return;
        }
        if !foundation::is_writable_file(&resolved_dir) {
            fail(
                "NOT_WRITABLE",
                format!("directory is not writable: {resolved_dir}"),
            );
            return;
        }
        let destination = {
            let mut random = shared.random();
            unique_destination_path(&resolved_dir, &safe_name, random.as_mut())
        };
        if !foundation::create_file(&destination, None) {
            fail("CREATE_FAILED", format!("cannot create {destination}"));
            return;
        }
        let file = match std::fs::OpenOptions::new().write(true).open(&destination) {
            Ok(file) => file,
            Err(_) => {
                let _ = foundation::remove_item(&destination);
                fail(
                    "OPEN_FAILED",
                    format!("cannot open {destination} for writing"),
                );
                return;
            }
        };
        self.uploads.insert(
            transfer_id,
            UploadState {
                transfer_id,
                destination_path: destination.clone(),
                file: Some(file),
                total_bytes,
                received: 0,
            },
        );
        shared.log(
            "beamlink_file_upload_started",
            vec![
                ("transfer_id", uuid_string(transfer_id)),
                ("path", destination.clone()),
                ("total_bytes", total_bytes.to_string()),
            ],
        );
        let _ = shared.send(ControlMessage {
            request_id: Some(transfer_id),
            file_path: Some(destination),
            total_bytes: Some(total_bytes),
            direction: Some("upload".to_string()),
            ..ControlMessage::new(T::FileUploadBegin)
        });
    }

    /// 업로드 청크 하나(Swift `handleUploadChunk`). 모르는 전송이면 버린다.
    pub fn handle_upload_chunk(&mut self, chunk: &FileChunk) {
        let Some(upload) = self.uploads.get_mut(&chunk.transfer_id) else {
            return;
        };
        if chunk.flags.contains(FileChunkFlags::ERROR) {
            self.finish_upload(
                chunk.transfer_id,
                false,
                "client aborted the transfer".into(),
            );
            return;
        }
        if !chunk.payload.is_empty() {
            let written = match upload.file.as_mut() {
                Some(file) => file.write_all(&chunk.payload),
                None => Err(std::io::Error::other("upload file is closed")),
            };
            match written {
                Ok(()) => upload.received += chunk.payload.len() as u64,
                Err(error) => {
                    self.finish_upload(chunk.transfer_id, false, error.to_string());
                    return;
                }
            }
        }
        if chunk.flags.contains(FileChunkFlags::END_OF_FILE) {
            let (received, total) = (upload.received, upload.total_bytes);
            let complete = received == total;
            let reason = if complete {
                String::new()
            } else {
                format!("size mismatch: got {received} of {total}")
            };
            self.finish_upload(chunk.transfer_id, complete, reason);
        }
    }

    /// Swift `finishUpload`: 실패면 부분 파일을 지운다(없는 것보다 나쁘다).
    fn finish_upload(&mut self, transfer_id: Uuid, success: bool, reason: String) {
        let Some(mut upload) = self.uploads.remove(&transfer_id) else {
            return;
        };
        drop(upload.file.take());
        let shared = &self.shared;
        if success {
            shared.log(
                "beamlink_file_upload_completed",
                vec![
                    ("transfer_id", uuid_string(upload.transfer_id)),
                    ("path", upload.destination_path.clone()),
                    ("bytes", upload.received.to_string()),
                ],
            );
            let _ = shared.send(ControlMessage {
                request_id: Some(upload.transfer_id),
                bytes_transferred: Some(upload.received),
                transfer_status: Some("ok".to_string()),
                ..ControlMessage::new(T::FileTransferComplete)
            });
        } else {
            let _ = foundation::remove_item(&upload.destination_path);
            let reason = if reason.is_empty() {
                "upload failed".to_string()
            } else {
                reason
            };
            shared.send_transfer_error(upload.transfer_id, "UPLOAD_FAILED", &reason);
        }
    }

    /// 폴 루프 한 번: 업로드 청크를 최대 64개(Swift `maxUploadChunksPerPoll`).
    pub fn poll_upload_chunks(&mut self) -> usize {
        let mut handled = 0;
        while handled < MAX_UPLOAD_CHUNKS_PER_POLL {
            let Some(chunk) = self.shared.transport.receive_file_chunk() else {
                break;
            };
            self.handle_upload_chunk(&chunk);
            handled += 1;
        }
        handled
    }

    /// FILE_OPERATION_REQUEST: 파일 전송 큐에서 실행한다(큰 복사가 폴 루프를
    /// 막지 않게).
    fn handle_operation_request(&mut self, message: &ControlMessage) {
        let (Some(request_id), Some(operation)) = (message.request_id, message.file_operation)
        else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let control = message.clone();
        self.shared.file_queue.submit(Box::new(move || {
            shared.run_file_operation(request_id, operation, &control);
        }));
    }

    /// 연결 끊김: 진행 중인 다운로드 전부 취소.
    pub fn cancel_downloads(&mut self) {
        self.shared.cancellations.cancel_all();
    }

    /// 연결 끊김: 끝날 수 없는 업로드의 부분 파일을 지운다.
    pub fn discard_uploads(&mut self) {
        let abandoned: Vec<UploadState> = self.uploads.drain().map(|(_, upload)| upload).collect();
        for mut upload in abandoned {
            drop(upload.file.take());
            let _ = foundation::remove_item(&upload.destination_path);
            self.shared.log(
                "beamlink_file_upload_aborted",
                vec![
                    ("transfer_id", uuid_string(upload.transfer_id)),
                    ("path", upload.destination_path),
                ],
            );
        }
    }
}
