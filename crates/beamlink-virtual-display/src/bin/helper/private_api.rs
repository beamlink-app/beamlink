//! CGVirtualDisplay 비공개 API 호출 — Swift `createVirtualDisplay`
//! (`VirtualDisplayHelper.swift:143-193`)와 같은 이름·타입·순서.
//!
//! 클래스 4개는 런타임에서 이름으로만 찾는다(새 바인딩 crate 없음). 속성은 전부 KVC
//! (`setValue:forKey:`·`valueForKey:`), 메서드는 셀렉터다. 순서: descriptor → settings →
//! mode → display init → applySettings → displayID 읽기.

use std::ffi::{CString, c_void};
use std::time::Duration;

use beamlink_virtual_display::{DescriptorValues, log, private_api as names};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{ClassType, msg_send};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSArray, NSNumber, NSString, NSValue};

// CGVirtualDisplay 는 CoreGraphics 안에 있다 — 프레임워크가 올라와 있어야 클래스가 보인다.
// Swift 헬퍼 타깃의 링크 설정(Package.swift: CoreGraphics·CoreVideo·Foundation)과 같게 둔다.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVGetCurrentHostTime() -> u64;
}

// KVC·NSNumber·NSValue·NSArray 는 Foundation 에 있다(objc2-foundation 도 링크한다).
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRun();
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: extern "C" fn(*mut c_void, *mut c_void),
        context: *mut c_void,
    ) -> *mut c_void;
    fn CFRunLoopAddTimer(run_loop: *mut c_void, timer: *mut c_void, mode: *const c_void);
    static kCFRunLoopDefaultMode: *const c_void;
}

/// 링커가 프레임워크 적재 명령을 지우지 않게 심볼 하나씩을 실제로 참조한다(호출은 하지
/// 않는다).
#[used]
static KEEP_FRAMEWORKS: [unsafe extern "C" fn() -> u64; 1] = [CVGetCurrentHostTime];
#[used]
static KEEP_CORE_GRAPHICS: unsafe extern "C" fn() -> u32 = CGMainDisplayID;

fn class(name: &str) -> Option<&'static AnyClass> {
    let name = CString::new(name).ok()?;
    AnyClass::get(&name)
}

/// Swift `NSClassFromString("CGVirtualDisplay") != nil`.
pub fn display_class_available() -> bool {
    class(names::DISPLAY_CLASS).is_some()
}

/// KVC `setValue:forKey:`.
///
/// SAFETY(호출자): `target` 은 살아 있는 객체, 키는 그 객체가 받는 KVC 키다.
unsafe fn set_value(target: &AnyObject, value: &AnyObject, key: &str) {
    let key = NSString::from_str(key);
    // SAFETY: NSObject 의 `setValue:forKey:`(void 반환, 인자 id·NSString).
    let () = unsafe { msg_send![target, setValue: value, forKey: &*key] };
}

fn number(value: u32) -> Retained<NSNumber> {
    // Swift 의 `UInt32` 브리징과 같은 `numberWithUnsignedInt:`.
    NSNumber::numberWithUnsignedInt(value)
}

/// Swift `display.value(forKey: "displayID") as? UInt32` — 정확히 UInt32 로 나타낼 수 있는
/// 숫자만.
fn display_id(display: &AnyObject) -> u32 {
    let key = NSString::from_str(names::KEY_DISPLAY_ID);
    // SAFETY: `valueForKey:` 는 id(또는 nil)를 돌려준다.
    let value: Option<Retained<AnyObject>> = unsafe { msg_send![display, valueForKey: &*key] };
    let Some(value) = value else {
        return 0;
    };
    let Ok(number) = value.downcast::<NSNumber>() else {
        return 0;
    };
    let integer = number.longLongValue();
    if !(0..=i64::from(u32::MAX)).contains(&integer) || number.doubleValue() != integer as f64 {
        return 0;
    }
    integer as u32
}

/// 한 디스플레이를 만들고 id 를 돌려준다(0 이면 None). 만든 디스플레이 객체는 놓지 않는다 —
/// 놓으면 디스플레이가 사라진다(Swift `Unmanaged.passRetained`, 프로세스가 끝날 때까지).
pub fn create_virtual_display(values: &DescriptorValues) -> Option<u32> {
    autoreleasepool(|_| {
        let (Some(descriptor_class), Some(display_class), Some(mode_class), Some(settings_class)) = (
            class(names::DESCRIPTOR_CLASS),
            class(names::DISPLAY_CLASS),
            class(names::MODE_CLASS),
            class(names::SETTINGS_CLASS),
        ) else {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                format!("{}\n", log::CLASSES_NOT_LOADED).as_bytes(),
            );
            return None;
        };

        // SAFETY: 아래 호출은 모두 위 표의 이름·타입 그대로다. 객체는 이 블록 안에서만
        // 쓰고, display 만 끝에 일부러 놓지 않는다.
        unsafe {
            let descriptor: Retained<AnyObject> = msg_send![descriptor_class, new];
            set_value(
                &descriptor,
                &NSString::from_str(&values.name),
                names::KEY_NAME,
            );
            set_value(&descriptor, &number(values.vendor_id), names::KEY_VENDOR_ID);
            set_value(
                &descriptor,
                &number(values.product_id),
                names::KEY_PRODUCT_ID,
            );
            set_value(
                &descriptor,
                &number(values.serial_num),
                names::KEY_SERIAL_NUM,
            );
            set_value(
                &descriptor,
                &number(values.max_pixels_wide),
                names::KEY_MAX_PIXELS_WIDE,
            );
            set_value(
                &descriptor,
                &number(values.max_pixels_high),
                names::KEY_MAX_PIXELS_HIGH,
            );
            let physical = CGSize {
                width: values.size_in_millimeters.0,
                height: values.size_in_millimeters.1,
            };
            let size_value: Retained<NSValue> =
                msg_send![NSValue::class(), valueWithSize: physical];
            set_value(&descriptor, &size_value, names::KEY_SIZE_IN_MILLIMETERS);

            let settings: Retained<AnyObject> = msg_send![settings_class, new];
            set_value(&settings, &number(values.hidpi), names::KEY_HIDPI);

            let mode_allocation: Allocated<AnyObject> = msg_send![mode_class, alloc];
            let (mode_width, mode_height, refresh_rate) = values.mode;
            let mode: Option<Retained<AnyObject>> = msg_send![
                mode_allocation,
                initWithWidth: mode_width,
                height: mode_height,
                refreshRate: refresh_rate
            ];
            let mode = mode?;
            let modes = NSArray::from_retained_slice(&[mode]);
            set_value(&settings, &modes, names::KEY_MODES);

            let display_allocation: Allocated<AnyObject> = msg_send![display_class, alloc];
            let display: Option<Retained<AnyObject>> =
                msg_send![display_allocation, initWithDescriptor: &*descriptor];
            let display = display?;
            let _: bool = msg_send![&*display, applySettings: &*settings];

            let id = display_id(&display);
            std::mem::forget(display);
            (id > 0).then_some(id)
        }
    })
}

extern "C" fn exit_success(_signal: libc::c_int) {
    // SAFETY: `_exit` 는 시그널 처리기 안에서 불러도 되는 함수다.
    unsafe { libc::_exit(0) };
}

/// SIGTERM·SIGINT → 종료 코드 0(디스플레이는 프로세스와 함께 사라진다).
pub fn install_exit_on_termination_signals() {
    let handler = exit_success as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: 처리기는 async-signal-safe 한 `_exit` 만 부른다.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

static ORPHAN_CHECK: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

extern "C" fn orphan_timer_fired(_timer: *mut c_void, _info: *mut c_void) {
    if let Some(check) = ORPHAN_CHECK.get() {
        check();
    }
}

/// 메인 run loop 에 `interval` 반복 타이머를 걸고 돈다(Swift `Timer.scheduledTimer` +
/// `RunLoop.main.run()`). run loop 가 돌아오면 그대로 돌아간다.
pub fn run_main_loop_with_orphan_check(interval: Duration, check: fn()) {
    let seconds = interval.as_secs_f64();
    let _ = ORPHAN_CHECK.set(check);
    // SAFETY: CF 함수들. 타이머는 run loop 가 붙잡고 프로세스가 끝날 때까지 놓지 않는다.
    unsafe {
        let timer = CFRunLoopTimerCreate(
            std::ptr::null(),
            CFAbsoluteTimeGetCurrent() + seconds,
            seconds,
            0,
            0,
            orphan_timer_fired,
            std::ptr::null_mut(),
        );
        if !timer.is_null() {
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
        }
        CFRunLoopRun();
    }
}
