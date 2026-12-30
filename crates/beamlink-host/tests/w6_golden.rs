//! Swift 원본에서 만든 W6 골든(`tools/parity/host-w6-golden`)과의 비교.
//!
//! - E: Host 가 보내는 클립보드·모니터·파일 메시지. 값을 손으로 만들지 않고 실제 Rust 코드
//!   경로(`FileService`·`ClipboardBridge`·`Monitors`)를 돌려 나온 메시지를 인코딩한다.
//!   파일 경로는 임시 홈을 골든의 `/Users/demo` 로 바꾼 뒤 비교한다.
//! - L/O/C: P-07 정렬. 골든을 만든 Mac 의 locale 로 `localizedStandardCompare` 와 같은
//!   비교를 하고 순서·쌍별 결과가 같아야 한다.
//!
//! 코덱 자체(W6 메시지 타입 전부)는 beamlink-protocol 의 wire 골든 G16~G28·G34 가 덮는다.

mod common;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamlink_host::files::{
    FileJob, FileRules, FileService, FileTaskExecutor, FileVolumes, NoTerminalRoots,
    current_locale_identifier, localized_standard_compare_in,
};
use beamlink_host::testing::{Recorder, ScriptedRandom};
use beamlink_host::{
    ClipboardBridge, DisplayEnumerator, FileTransport, HostTransport, ManualClock,
    MonitorDirectory, Monitors, Pasteboard, Rect, ScreenInfo, SelectedDisplayFrame,
    monitor_selected_message, shared_event_sink,
};
use beamlink_protocol::{
    ControlCodec, ControlMessage, ControlMessageType as T, FileChunk, FileChunkFlags,
    FileOperation, Uuid,
};
use beamlink_quic::TransportError;
use common::TempDir;

const GOLDEN: &str = include_str!("golden/host_w6_v1.txt");
const DEMO_HOME: &str = "/Users/demo";

struct Golden {
    frames: BTreeMap<String, String>,
    locale: String,
    sorted: Vec<String>,
    pairs: Vec<(String, String, i8)>,
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn unhex_string(text: &str) -> String {
    String::from_utf8(unhex(text)).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Golden {
    fn load() -> Self {
        let mut golden = Golden {
            frames: BTreeMap::new(),
            locale: String::new(),
            sorted: Vec::new(),
            pairs: Vec::new(),
        };
        for line in GOLDEN.lines().filter(|line| !line.starts_with('#')) {
            let fields: Vec<&str> = line.split(' ').collect();
            match fields[0] {
                "E" => {
                    golden
                        .frames
                        .insert(fields[1].to_string(), fields[2].to_string());
                }
                "L" => golden.locale = fields[1].to_string(),
                "O" => golden.sorted = fields[2].split(',').map(unhex_string).collect(),
                "C" => golden.pairs.push((
                    unhex_string(fields[1]),
                    unhex_string(fields[2]),
                    fields[3].parse().unwrap(),
                )),
                other => panic!("unknown record {other}"),
            }
        }
        golden
    }

    fn frame(&self, id: &str) -> &str {
        self.frames.get(id).unwrap_or_else(|| panic!("golden {id}"))
    }
}

/// 임시 홈을 골든의 `/Users/demo` 로 바꾼다(경로가 들어가는 필드만).
fn normalized(mut message: ControlMessage, home: &str) -> ControlMessage {
    let swap = |text: &mut String| *text = text.replace(home, DEMO_HOME);
    if let Some(path) = message.file_path.as_mut() {
        swap(path);
    }
    if let Some(path) = message.directory_path.as_mut() {
        swap(path);
    }
    if let Some(text) = message.error_message.as_mut() {
        swap(text);
    }
    if let Some(paths) = message.result_paths.as_mut() {
        paths.iter_mut().for_each(swap);
    }
    message
}

fn assert_frame(golden: &Golden, id: &str, message: &ControlMessage) {
    let bytes = ControlCodec::encode(message).expect("encodes");
    assert_eq!(hex(&bytes), golden.frame(id), "{id}: {message:?}");
}

// ---------------------------------------------------------------- 파일

#[derive(Default)]
struct Wire {
    sent: Mutex<Vec<ControlMessage>>,
}

impl Wire {
    fn take(&self) -> Vec<ControlMessage> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }
}

impl HostTransport for Wire {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        self.sent.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn receive_control(&self) -> Result<Option<ControlMessage>, TransportError> {
        Ok(None)
    }

    fn is_control_stream_ready(&self) -> bool {
        true
    }

    fn disconnect_client(&self, _reason: &str) {}

    fn close_file_stream(&self) {}

    fn outstanding_datagram_count(&self) -> usize {
        0
    }
}

impl FileTransport for Wire {
    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        HostTransport::send_control(self, message)
    }

    fn open_file_stream(&self) -> Result<(), TransportError> {
        Ok(())
    }

    fn is_file_stream_ready(&self) -> bool {
        true
    }

    fn send_channel_tag(&self, _tag: u8) -> Result<(), TransportError> {
        Ok(())
    }

    fn send_file_chunk(&self, _chunk: &FileChunk) -> Result<(), TransportError> {
        Ok(())
    }

    fn wait_for_file_sends_drained(
        &self,
        _timeout: Duration,
        _is_cancelled: &dyn Fn() -> bool,
    ) -> bool {
        true
    }

    fn close_file_stream(&self) {}

    fn receive_file_chunk(&self) -> Option<FileChunk> {
        None
    }
}

/// 휴지통은 임시 폴더 안으로 옮기기만 한다.
struct TempTrash(std::path::PathBuf);

impl FileVolumes for TempTrash {
    fn available_capacity(&self, _path: &str) -> Option<i64> {
        None
    }

    fn trash_item(&self, path: &str) -> Result<(), String> {
        let name = std::path::Path::new(path).file_name().unwrap();
        std::fs::rename(path, self.0.join(name)).map_err(|error| error.to_string())
    }
}

#[derive(Default)]
struct Queue(Mutex<VecDeque<FileJob>>);

impl Queue {
    fn run_all(&self) {
        loop {
            let job = self.0.lock().unwrap().pop_front();
            match job {
                Some(job) => job(),
                None => return,
            }
        }
    }
}

impl FileTaskExecutor for Queue {
    fn submit(&self, job: FileJob) {
        self.0.lock().unwrap().push_back(job);
    }
}

struct FileRig {
    dir: TempDir,
    home: String,
    wire: Arc<Wire>,
    queue: Arc<Queue>,
    service: FileService,
}

impl FileRig {
    fn new() -> Self {
        let dir = TempDir::new("w6-golden");
        let home = dir.path().to_str().unwrap().to_string();
        let trash = dir.file(".trash");
        std::fs::create_dir_all(&trash).unwrap();
        let wire = Arc::new(Wire::default());
        let queue = Arc::new(Queue::default());
        let service = FileService::new(
            FileRules::with_home(home.clone()),
            Arc::new(TempTrash(trash)),
            wire.clone(),
            shared_event_sink(Recorder::default().event_sink()),
            Box::new(ScriptedRandom::new([3; 16])),
            queue.clone(),
            queue.clone(),
            Arc::new(NoTerminalRoots),
        );
        Self {
            dir,
            home,
            wire,
            queue,
            service,
        }
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.home)
    }

    fn sent(&self) -> Vec<ControlMessage> {
        self.queue.run_all();
        self.wire
            .take()
            .into_iter()
            .map(|message| normalized(message, &self.home))
            .collect()
    }
}

fn id(last: u128) -> Option<Uuid> {
    Some(Uuid::from_u128(last))
}

fn upload(rig: &mut FileRig, transfer: u128, directory: &str, name: &str, total: u64) {
    rig.service.handle(&ControlMessage {
        request_id: id(transfer),
        directory_path: Some(directory.to_string()),
        file_name: Some(name.to_string()),
        total_bytes: Some(total),
        ..ControlMessage::new(T::FileUploadRequest)
    });
}

fn chunk(transfer: u128, total: u64, payload: &[u8]) -> FileChunk {
    FileChunk {
        transfer_id: Uuid::from_u128(transfer),
        offset: 0,
        total_length: total,
        flags: FileChunkFlags::END_OF_FILE,
        payload: payload.to_vec(),
    }
}

#[test]
fn par_2_w6_file_messages_match_swift() {
    let golden = Golden::load();
    let mut rig = FileRig::new();

    rig.service.handle(&ControlMessage {
        request_id: id(0x21),
        file_path: Some(rig.path("missing")),
        ..ControlMessage::new(T::FileDownloadRequest)
    });
    assert_frame(&golden, "F.transfer_error.not_found", &rig.sent()[0]);

    let home = rig.home.clone();
    upload(&mut rig, 0x22, &home, "short", 5);
    rig.service.handle_upload_chunk(&chunk(0x22, 5, b"abc"));
    assert_frame(&golden, "F.transfer_error.upload_size", &rig.sent()[1]);

    upload(&mut rig, 0x23, "/etc", "x", 1);
    assert_frame(&golden, "F.transfer_error.read_only", &rig.sent()[0]);

    std::fs::write(rig.dir.file("big.bin"), vec![7u8; 600_000]).unwrap();
    rig.service.handle(&ControlMessage {
        request_id: id(0x24),
        file_path: Some(rig.path("big.bin")),
        ..ControlMessage::new(T::FileDownloadRequest)
    });
    let sent = rig.sent();
    assert_frame(&golden, "F.download_begin", &sent[0]);
    assert_frame(&golden, "F.download_complete", &sent[1]);

    upload(&mut rig, 0x25, &home, "photo.jpg", 5);
    rig.service.handle_upload_chunk(&chunk(0x25, 5, b"hello"));
    let sent = rig.sent();
    assert_frame(&golden, "F.upload_begin", &sent[0]);
    assert_frame(&golden, "F.upload_complete", &sent[1]);

    // 임시 폴더는 /private/var 아래라 Swift 와 똑같이 목록이 막힌다.
    rig.service.handle(&ControlMessage {
        request_id: id(0x26),
        directory_path: Some(home.clone()),
        ..ControlMessage::new(T::FileListRequest)
    });
    assert_frame(&golden, "F.list_error.blocked", &rig.sent()[0]);

    let operation = |request: u128, kind: FileOperation, edit: &dyn Fn(&mut ControlMessage)| {
        let mut message = ControlMessage {
            request_id: id(request),
            file_operation: Some(kind),
            ..ControlMessage::new(T::FileOperationRequest)
        };
        edit(&mut message);
        message
    };
    rig.service
        .handle(&operation(0x27, FileOperation::CreateFile, &|m| {
            m.destination_path = Some(home.clone());
            m.new_name = Some("x.txt".into());
        }));
    assert_frame(&golden, "F.operation_result.ok", &rig.sent()[0]);

    rig.service
        .handle(&operation(0x28, FileOperation::Delete, &|m| {
            m.source_paths = Some(vec![home.clone()]);
        }));
    assert_frame(&golden, "F.operation_result.failed", &rig.sent()[0]);

    rig.dir.write("a.txt", "1");
    rig.service
        .handle(&operation(0x29, FileOperation::Delete, &|m| {
            m.source_paths = Some(vec![format!("{home}/a.txt"), home.clone()]);
        }));
    assert_frame(&golden, "F.operation_result.partial", &rig.sent()[0]);
}

// ---------------------------------------------------------- 클립보드

struct Board(Option<String>);

impl Pasteboard for Board {
    fn change_count(&mut self) -> i64 {
        0
    }

    fn string(&mut self) -> Option<String> {
        self.0.clone()
    }

    fn write_string(&mut self, text: &str) {
        self.0 = Some(text.to_string());
    }
}

fn clipboard(text: Option<String>) -> (Arc<Wire>, ClipboardBridge) {
    let wire = Arc::new(Wire::default());
    let bridge = ClipboardBridge::new(
        Box::new(Board(text)),
        wire.clone(),
        shared_event_sink(Recorder::default().event_sink()),
        Arc::new(ManualClock::new(0)),
        Box::new(ScriptedRandom::new([4; 16])),
    );
    (wire, bridge)
}

fn clipboard_get(request: u128) -> ControlMessage {
    ControlMessage {
        request_id: id(request),
        ..ControlMessage::new(T::ClipboardGet)
    }
}

#[test]
fn par_2_w6_clipboard_messages_match_swift() {
    let golden = Golden::load();
    for (golden_id, request, text) in [
        ("C.value.korean", 0x31, Some("한글 text".to_string())),
        ("C.value.empty", 0x32, None),
        (
            "C.value.truncated",
            0x33,
            Some("가".repeat(64 * 1024 / 3 + 1)),
        ),
    ] {
        let (wire, bridge) = clipboard(text);
        bridge.handle_get(&clipboard_get(request));
        assert_frame(&golden, golden_id, &wire.take()[0]);
    }

    let (wire, bridge) = clipboard(None);
    bridge.handle_set(&ControlMessage {
        request_id: id(0x34),
        clipboard_text: Some("한".into()),
        clipboard_byte_count: Some(1),
        ..ControlMessage::new(T::ClipboardSet)
    });
    let over = "a".repeat(64 * 1024 + 1);
    bridge.handle_set(&ControlMessage {
        request_id: id(0x35),
        clipboard_byte_count: Some(over.len() as u32),
        clipboard_text: Some(over),
        ..ControlMessage::new(T::ClipboardSet)
    });
    let sent = wire.take();
    assert_frame(&golden, "C.error.invalid", &sent[0]);
    assert_frame(&golden, "C.error.too_large", &sent[1]);
}

// ------------------------------------------------------------ 모니터

struct Displays {
    active: Vec<u32>,
    bounds: HashMap<u32, Rect>,
}

impl DisplayEnumerator for Displays {
    fn active_display_ids(&self) -> Vec<u32> {
        self.active.clone()
    }

    fn display_bounds(&self, display_id: u32) -> Rect {
        self.bounds.get(&display_id).copied().unwrap_or(Rect::NULL)
    }

    fn main_display_id(&self) -> u32 {
        1
    }

    fn screen(&self, display_id: u32) -> Option<ScreenInfo> {
        (display_id == 1).then(|| ScreenInfo {
            localized_name: "Built-in Retina Display".into(),
            backing_scale_factor: 2.0,
        })
    }
}

fn monitors(active: Vec<u32>, virtual_ids: Vec<u32>) -> (Arc<Wire>, Monitors) {
    let wire = Arc::new(Wire::default());
    let displays = Displays {
        active,
        bounds: HashMap::from([
            (1, Rect::new(0.0, 0.0, 1920.0, 1080.0)),
            (2, Rect::new(-1280.5, 0.0, 1279.5, 1024.25)),
            (7, Rect::new(1920.0, 0.0, 1440.0, 900.0)),
            (8, Rect::new(3360.0, 0.0, 1440.0, 900.0)),
        ]),
    };
    let monitors = Monitors::new(
        Arc::new(displays),
        Arc::new(move || virtual_ids.clone()),
        wire.clone(),
        shared_event_sink(Recorder::default().event_sink()),
        SelectedDisplayFrame::new(),
    );
    (wire, monitors)
}

#[test]
fn par_2_w6_monitor_messages_match_swift() {
    let golden = Golden::load();
    assert_frame(&golden, "M.selected.single", &monitor_selected_message("2"));
    assert_frame(&golden, "M.selected.all", &monitor_selected_message("ALL"));

    let (wire, mut physical) = monitors(vec![1, 2], Vec::new());
    for monitor_id in [Some("9"), None] {
        physical.select(&ControlMessage {
            monitor_id: monitor_id.map(String::from),
            ..ControlMessage::new(T::MonitorSelect)
        });
    }
    let sent = wire.take();
    assert_frame(&golden, "M.error.not_found", &sent[0]);
    assert_frame(&golden, "M.error.missing", &sent[1]);

    physical.send_monitor_list();
    assert_frame(&golden, "M.list.physical", &wire.take()[0]);

    let (wire, mut private) = monitors(vec![1, 2, 7, 8], vec![7, 8]);
    private.send_monitor_list();
    assert_frame(&golden, "M.list.private", &wire.take()[0]);
}

// ------------------------------------------------------------ 정렬

fn swift_raw(ordering: Ordering) -> i8 {
    match ordering {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[test]
fn p_07_finder_order_matches_swift_for_the_recorded_locale() {
    let golden = Golden::load();
    assert_eq!(golden.pairs.len(), 36 * 35 / 2);
    for (first, second, expected) in &golden.pairs {
        let actual = swift_raw(localized_standard_compare_in(first, second, &golden.locale));
        assert_eq!(
            actual, *expected,
            "[{first}] vs [{second}] in {}",
            golden.locale
        );
    }
    let mut names = golden.sorted.clone();
    names.reverse();
    names.sort_by(|a, b| localized_standard_compare_in(a, b, &golden.locale));
    assert_eq!(names, golden.sorted);
}

/// 이 Mac 의 locale 이 골든과 같으면 현재 locale 비교(`list_directory` 가 쓰는 것)도 같다.
#[test]
fn p_07_current_locale_compare_matches_when_locales_agree() {
    let golden = Golden::load();
    if current_locale_identifier().as_deref() != Some(golden.locale.as_str()) {
        eprintln!("locale differs from the golden; covered by the recorded-locale test");
        return;
    }
    for (first, second, expected) in &golden.pairs {
        let actual = swift_raw(beamlink_host::files::localized_standard_compare(
            first, second,
        ));
        assert_eq!(actual, *expected, "[{first}] vs [{second}]");
    }
}
