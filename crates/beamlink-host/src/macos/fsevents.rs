//! 폴더 감시(FSEvents) — 파일 트리·검색·git 상태 갱신에 쓴다(현행 Swift `DirectoryWatcher`).
//!
//! 현행과 같이 파일 단위 이벤트(`FileEvents`)·지연 없음(`NoDefer`)·0.3초 묶기로 만든다. 현행은 "바뀌었다"만
//! 알렸지만 여기서는 바뀐 경로와 "하위를 다시 훑어야 함"(`MustScanSubDirs`·이벤트 유실) 표시를 함께 넘긴다 —
//! 트리가 펼친 폴더만 부분 갱신할 수 있게.
//!
//! 수명: 콜백 정보는 `Arc` 로 넘기고 FSEvents 컨텍스트의 retain/release 로 스트림이 직접 붙잡는다. 감시기를
//! 버리면 스트림을 멈추고 무효화·해제하며, 이미 큐에 올라간 콜백이 와도 정보는 살아 있다(멈춘 뒤 온 이벤트는
//! `stopped` 표시로 버린다). 콜백은 전용 직렬 큐(백그라운드)에서 불린다 — 받는 쪽이 메인 스레드로 넘긴다.

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::cf::{CFIndex, CFTypeRef, CfOwned, OpaqueCallBacks, cf_string};

type FSEventStreamRef = *mut c_void;
type DispatchQueue = *mut c_void;

const EVENT_ID_SINCE_NOW: u64 = 0xFFFF_FFFF_FFFF_FFFF;
const CREATE_FLAG_NO_DEFER: u32 = 0x0000_0002;
const CREATE_FLAG_FILE_EVENTS: u32 = 0x0000_0010;
const EVENT_FLAG_MUST_SCAN_SUB_DIRS: u32 = 0x0000_0001;
const EVENT_FLAG_USER_DROPPED: u32 = 0x0000_0002;
const EVENT_FLAG_KERNEL_DROPPED: u32 = 0x0000_0004;
const EVENT_FLAG_ROOT_CHANGED: u32 = 0x0000_0020;

#[repr(C)]
struct FSEventStreamContext {
    version: CFIndex,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFTypeRef>,
}

type Callback = unsafe extern "C" fn(
    stream: FSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    ids: *const u64,
);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayCreate(
        allocator: *const c_void,
        values: *const *const c_void,
        count: CFIndex,
        callbacks: *const OpaqueCallBacks,
    ) -> CFTypeRef;
    static kCFTypeArrayCallBacks: OpaqueCallBacks;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: Callback,
        context: *const FSEventStreamContext,
        paths: CFTypeRef,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, queue: DispatchQueue);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
}

// libdispatch 는 libSystem 에 있다.
unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
    fn dispatch_release(object: *mut c_void);
}

/// 묶어서 한 번에 오는 변경.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderChanges {
    /// 바뀐 항목의 절대 경로(파일 또는 폴더).
    pub paths: Vec<String>,
    /// 하위 전체를 다시 훑어야 한다(이벤트 유실·감시 루트 변경).
    pub rescan: bool,
}

type Handler = dyn Fn(FolderChanges) + Send + Sync;

struct Shared {
    handler: Box<Handler>,
    stopped: AtomicBool,
}

unsafe extern "C" fn retain_shared(info: *const c_void) -> *const c_void {
    // SAFETY: info 는 Arc::into_raw 로 만든 포인터다 — 강한 참조를 하나 늘린다.
    unsafe { Arc::increment_strong_count(info as *const Shared) };
    info
}

unsafe extern "C" fn release_shared(info: *const c_void) {
    // SAFETY: retain_shared(또는 처음 into_raw)로 늘린 참조 하나를 놓는다.
    unsafe { Arc::decrement_strong_count(info as *const Shared) };
}

unsafe extern "C" fn on_events(
    _stream: FSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    _ids: *const u64,
) {
    if info.is_null() {
        return;
    }
    // SAFETY: info 는 스트림이 붙잡고 있는 Shared(위 retain/release) — 콜백 동안 살아 있다.
    let shared = unsafe { &*(info as *const Shared) };
    if shared.stopped.load(Ordering::SeqCst) {
        return;
    }
    let mut changes = FolderChanges::default();
    // SAFETY: UseCFTypes 를 켜지 않았으므로 paths 는 `count` 개의 C 문자열 배열이고 flags 도 같은 길이다.
    unsafe {
        let paths = paths as *const *const c_char;
        for i in 0..count {
            let flag = *flags.add(i);
            if flag
                & (EVENT_FLAG_MUST_SCAN_SUB_DIRS
                    | EVENT_FLAG_USER_DROPPED
                    | EVENT_FLAG_KERNEL_DROPPED
                    | EVENT_FLAG_ROOT_CHANGED)
                != 0
            {
                changes.rescan = true;
            }
            let path = *paths.add(i);
            if !path.is_null() {
                changes
                    .paths
                    .push(CStr::from_ptr(path).to_string_lossy().into_owned());
            }
        }
    }
    (shared.handler)(changes);
}

/// 폴더 하나(하위 포함)를 감시한다. 버리면 멈춘다.
pub struct DirectoryWatcher {
    stream: FSEventStreamRef,
    queue: DispatchQueue,
    shared: Arc<Shared>,
}

// SAFETY: 스트림·큐 포인터는 만들 때와 버릴 때만 쓰고, 그 API 들은 어느 스레드에서 불러도 된다.
unsafe impl Send for DirectoryWatcher {}

impl DirectoryWatcher {
    /// `root` 감시를 시작한다. 만들지 못하면 None(없는 폴더 등).
    pub fn start(
        root: &str,
        latency: Duration,
        handler: impl Fn(FolderChanges) + Send + Sync + 'static,
    ) -> Option<Self> {
        if !std::path::Path::new(root).is_dir() {
            return None;
        }
        let shared = Arc::new(Shared {
            handler: Box::new(handler),
            stopped: AtomicBool::new(false),
        });
        let path = cf_string(root)?;
        let values = [path.as_ptr()];
        // SAFETY: 배열 하나짜리 CFArray 를 Create 규칙(+1)으로 만든다. 값은 CF 타입 콜백으로 붙잡힌다.
        let paths = unsafe {
            CfOwned::from_create(CFArrayCreate(
                std::ptr::null(),
                values.as_ptr(),
                1,
                &kCFTypeArrayCallBacks,
            ))
        }?;
        let context = FSEventStreamContext {
            version: 0,
            info: Arc::as_ptr(&shared) as *mut c_void,
            retain: Some(retain_shared),
            release: Some(release_shared),
            copy_description: None,
        };
        // SAFETY: 컨텍스트는 Create 가 복사하고 retain 을 부른다. 경로 배열은 호출 동안 살아 있다.
        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                on_events,
                &context,
                paths.as_ptr(),
                EVENT_ID_SINCE_NOW,
                latency.as_secs_f64(),
                CREATE_FLAG_FILE_EVENTS | CREATE_FLAG_NO_DEFER,
            )
        };
        if stream.is_null() {
            return None;
        }
        // SAFETY: 이름은 NUL 로 끝나는 정적 문자열, attr null = 직렬 큐. 스트림에 큐를 붙이고 시작한다.
        unsafe {
            let queue = dispatch_queue_create(c"beamlink.files.watch".as_ptr(), std::ptr::null());
            if queue.is_null() {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                return None;
            }
            FSEventStreamSetDispatchQueue(stream, queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                return None;
            }
            Some(Self {
                stream,
                queue,
                shared,
            })
        }
    }
}

impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        // SAFETY: start 에서 만든 스트림·큐를 한 번씩 정리한다. 스트림이 붙잡은 Shared 는 release 콜백이 놓는다.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            dispatch_release(self.queue);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn reports_changed_paths_and_stops_when_dropped() {
        let dir = std::env::temp_dir().join(format!("bl-fsevents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let watcher = DirectoryWatcher::start(
            dir.to_str().unwrap(),
            Duration::from_millis(100),
            move |changes| {
                let _ = tx.lock().unwrap().send(changes);
            },
        )
        .expect("감시 시작");
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(dir.join("sub/new.txt"), "x").unwrap();
        let target = dir.join("sub/new.txt").display().to_string();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        while std::time::Instant::now() < deadline {
            if let Ok(changes) = rx.recv_timeout(Duration::from_millis(200))
                && changes.paths.contains(&target)
            {
                seen = true;
                break;
            }
        }
        assert!(seen, "새 파일 경로가 와야 한다");
        drop(watcher);
        while rx.try_recv().is_ok() {}
        std::fs::write(dir.join("after.txt"), "y").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(800)).is_err(),
            "버린 뒤에는 오지 않는다"
        );
        assert!(
            DirectoryWatcher::start("/nonexistent/bl", Duration::from_millis(100), |_| {})
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
