//! 로컬 입력 감지 tap(Swift `LocalInputMonitor`). GUI 가 쓴다.
//!
//! 전용 스레드의 CFRunLoop 에 HID 위치·tail·listen-only CGEvent tap 을 걸고, 이벤트 출처가 실제
//! 하드웨어(`kCGEventSourceStateHIDSystemState`)일 때만 채널로 알린다. 원격 입력 주입은 combined
//! session state 로 태깅돼 걸리지 않는다. 이벤트는 소비하지 않는다.

use std::ffi::c_void;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// `kCGHIDEventTap`·`kCGTailAppendEventTap`·`kCGEventTapOptionListenOnly`.
const HID_EVENT_TAP: u32 = 0;
const TAIL_APPEND: u32 = 1;
const LISTEN_ONLY: u32 = 1;
/// `kCGEventSourceStateID` 필드, `kCGEventSourceStateHIDSystemState`.
const FIELD_SOURCE_STATE_ID: u32 = 45;
const HID_SYSTEM_STATE: i64 = 1;
/// keyDown·keyUp·flagsChanged, left/right/other Down·Up, mouseMoved, left/right/other Dragged,
/// scrollWheel, tabletPointer, tabletProximity(`CGEventType` 원시값).
const EVENT_TYPES: [u32; 16] = [10, 11, 12, 1, 2, 3, 4, 25, 26, 5, 6, 7, 27, 22, 23, 24];

type CFMachPortRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CGEventRef = *mut c_void;
type TapCallback = extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
    fn CFMachPortInvalidate(port: CFMachPortRef);
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: CFRunLoopRef);
    fn CFRelease(cf: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

/// tap 스레드가 세운 것들(disarm 이 끈다).
struct Loop {
    tap: CFMachPortRef,
    source: CFRunLoopSourceRef,
    run_loop: CFRunLoopRef,
}

// SAFETY: CGEventTapEnable·CFRunLoopRemoveSource·CFRunLoopStop 은 다른 스레드에서 불러도 되는
// API 다. 객체는 tap 스레드가 런루프를 끝낸 뒤에야 놓는다.
unsafe impl Send for Loop {}

#[derive(Default)]
struct Shared {
    armed: bool,
    running: Option<Loop>,
}

/// arm/disarm 은 어느 스레드에서든 부를 수 있다(앱은 메인 스레드에서 부른다).
#[derive(Default, Clone)]
pub struct LocalInputTap {
    shared: Arc<Mutex<Shared>>,
}

extern "C" fn on_event(
    _proxy: *mut c_void,
    _kind: u32,
    event: CGEventRef,
    refcon: *mut c_void,
) -> CGEventRef {
    // SAFETY: refcon 은 tap 스레드가 끝날 때까지 살아 있는 Sender. 이벤트는 빌려 읽기만 한다.
    unsafe {
        if !refcon.is_null()
            && !event.is_null()
            && CGEventGetIntegerValueField(event, FIELD_SOURCE_STATE_ID) == HID_SYSTEM_STATE
        {
            let _ = (*(refcon as *const Sender<()>)).send(());
        }
    }
    // listen-only: 그대로 통과.
    event
}

impl LocalInputTap {
    /// 켠다. 이미 켜져 있거나 스레드를 못 띄우면 None. 실제 하드웨어 입력마다 `()` 가 오고, tap
    /// 스레드가 끝나면 채널이 닫힌다.
    pub fn arm(&self) -> Option<Receiver<()>> {
        {
            let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if state.armed {
                return None;
            }
            state.armed = true;
        }
        let (tx, rx) = channel();
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("BeamLink.LocalInputMonitor".into())
            .spawn(move || run_tap_loop(shared, tx));
        if spawned.is_err() {
            self.shared.lock().unwrap_or_else(|e| e.into_inner()).armed = false;
            return None;
        }
        Some(rx)
    }

    /// Swift `disarm`: tap 끄기 → 소스 제거 → 런루프 정지. 스레드는 스스로 정리하고 끝난다.
    pub fn disarm(&self) {
        let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !state.armed {
            return;
        }
        state.armed = false;
        if let Some(running) = state.running.take() {
            // SAFETY: tap 스레드가 세운 살아 있는 객체들(그 스레드는 런루프가 멈춰야 놓는다).
            unsafe {
                CGEventTapEnable(running.tap, false);
                CFRunLoopRemoveSource(running.run_loop, running.source, kCFRunLoopCommonModes);
                CFRunLoopStop(running.run_loop);
            }
        }
    }
}

fn event_mask() -> u64 {
    EVENT_TYPES.iter().fold(0u64, |m, t| m | (1u64 << t))
}

fn run_tap_loop(shared: Arc<Mutex<Shared>>, tx: Sender<()>) {
    let sender = Box::new(tx);
    let refcon = (&*sender as *const Sender<()>).cast_mut().cast::<c_void>();
    // SAFETY: 콜백은 정적 함수, refcon 은 이 함수가 끝날 때까지 살아 있는 Box.
    let tap = unsafe {
        CGEventTapCreate(
            HID_EVENT_TAP,
            TAIL_APPEND,
            LISTEN_ONLY,
            event_mask(),
            on_event,
            refcon,
        )
    };
    if tap.is_null() {
        // Swift 와 같이 조용히 끝난다(감지 없음, armed 는 유지 — 결함).
        return;
    }
    // SAFETY: 이 스레드에서 만든 tap 으로 소스를 만들어 현재 런루프에 단다.
    unsafe {
        let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
        let run_loop = CFRunLoopGetCurrent();
        {
            let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
            if !state.armed {
                // 세우는 사이에 disarm 됐다 — 런루프를 돌리지 않는다.
                drop(state);
                CFMachPortInvalidate(tap);
                CFRelease(source);
                CFRelease(tap);
                return;
            }
            // 잠금 안에서 단다: disarm 이 끼어들면 소스를 떼고 멈추므로 아래 Run 은 곧바로 돌아온다
            // (소스가 없는 런루프는 바로 끝난다).
            CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            state.running = Some(Loop {
                tap,
                source,
                run_loop,
            });
        }
        CFRunLoopRun();
        CFMachPortInvalidate(tap);
        CFRelease(source);
        CFRelease(tap);
    }
    drop(sender);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_covers_the_sixteen_swift_event_types() {
        let mask = event_mask();
        assert_eq!(mask.count_ones(), 16);
        assert!(mask & (1 << 10) != 0 && mask & (1 << 22) != 0 && mask & (1 << 27) != 0);
        assert_eq!(mask & ((1 << 0) | (1 << 8) | (1 << 9)), 0);
    }

    /// 켜지 않은 채 disarm, 두 번 arm 은 두 번째가 None — 상태 전이만 본다(tap 은 띄우지 않는다).
    #[test]
    fn arm_twice_returns_none_and_disarm_is_idempotent() {
        let tap = LocalInputTap::default();
        tap.disarm();
        tap.shared.lock().unwrap().armed = true;
        assert!(tap.arm().is_none());
        tap.disarm();
        assert!(!tap.shared.lock().unwrap().armed);
        tap.disarm();
    }
}
