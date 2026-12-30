//! AppKit(objc2-app-kit·objc2) 연결: NSPasteboard, NSScreen.
//!
//! NSScreen 은 objc2-app-kit 이 메인 스레드 전용으로 묶어 두었지만 Swift Host CLI 는 메인이
//! 아닌 폴 큐(`main.swift:3954`)에서 `NSScreen.screens` 를 읽었다(`main.swift:3404-3406`
//! `screen(for:)`, `3506-3516` `activeDisplayIDs` 의 대체 경로). 같은 자리(폴 루프)에서
//! 부르려고 타입 바인딩 대신 동적 `msg_send!` 로 읽는다.

use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use crate::clipboard::Pasteboard;
use crate::geometry::Rect;

/// `NSRect`(= `CGRect`)를 `msg_send!` 로 값 반환받기 위한 같은 배치의 구조체.
#[repr(C)]
#[derive(Clone, Copy)]
struct ObjcRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

// SAFETY: 배치가 `struct CGRect { CGPoint origin; CGSize size; }`(double 4개)와 같고,
// 인코딩도 그 구조체 이름·필드 순서 그대로다.
unsafe impl Encode for ObjcRect {
    const ENCODING: Encoding = Encoding::Struct(
        "CGRect",
        &[
            Encoding::Struct("CGPoint", &[Encoding::Double, Encoding::Double]),
            Encoding::Struct("CGSize", &[Encoding::Double, Encoding::Double]),
        ],
    );
}

/// `NSPasteboard` 하나. [`MacPasteboard::general`] 은 사용자의 일반 클립보드다 — 테스트는
/// [`MacPasteboard::with_unique_name`] 만 쓴다(끝나면 `releaseGlobally`).
pub struct MacPasteboard {
    board: Retained<NSPasteboard>,
    release_on_drop: bool,
}

// SAFETY: [`crate::clipboard::ClipboardBridge`] 가 이 값을 Mutex 안에 두고 한 번에 한
// 스레드만 부른다. Swift 도 같은 pasteboard 를 메인이 아닌 큐에서 읽고 썼다.
unsafe impl Send for MacPasteboard {}

impl MacPasteboard {
    /// `NSPasteboard.general` — 실제 클립보드.
    pub fn general() -> Self {
        Self {
            board: NSPasteboard::generalPasteboard(),
            release_on_drop: false,
        }
    }

    /// `NSPasteboard.withUniqueName()` — 다른 앱과 겹치지 않는 시험용 pasteboard.
    pub fn with_unique_name() -> Self {
        Self {
            board: NSPasteboard::pasteboardWithUniqueName(),
            release_on_drop: true,
        }
    }
}

impl Drop for MacPasteboard {
    fn drop(&mut self) {
        if self.release_on_drop {
            // SAFETY: `releaseGlobally` 는 인자·반환이 없는 NSPasteboard 메서드다.
            unsafe {
                let _: () = msg_send![&*self.board, releaseGlobally];
            }
        }
    }
}

impl Pasteboard for MacPasteboard {
    fn change_count(&mut self) -> i64 {
        self.board.changeCount() as i64
    }

    fn string(&mut self) -> Option<String> {
        autoreleasepool(|_| {
            // SAFETY: AppKit 이 내보내는 상수 타입 이름을 읽는다.
            let string_type = unsafe { NSPasteboardTypeString };
            self.board
                .stringForType(string_type)
                .map(|text| text.to_string())
        })
    }

    fn write_string(&mut self, text: &str) {
        autoreleasepool(|_| {
            // SAFETY: 위와 같음.
            let string_type = unsafe { NSPasteboardTypeString };
            self.board.clearContents();
            self.board
                .setString_forType(&NSString::from_str(text), string_type);
        });
    }
}

/// `NSScreen` 한 개에서 읽은 값.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScreenRecord {
    /// `deviceDescription["NSScreenNumber"]`.
    pub display_id: Option<u32>,
    pub localized_name: String,
    pub backing_scale_factor: f64,
}

fn screen_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"NSScreen")
}

fn screen_record(screen: &AnyObject) -> ScreenRecord {
    // SAFETY: NSScreen 인스턴스에 NSScreen 의 인자 없는 접근자만 보낸다. 반환 타입은
    // 헤더 선언(NSDictionary*·NSString*·CGFloat)과 같다.
    unsafe {
        let description: Option<Retained<NSDictionary<NSString, AnyObject>>> =
            msg_send![screen, deviceDescription];
        let display_id = description
            .and_then(|description| description.objectForKey(&NSString::from_str("NSScreenNumber")))
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .map(|number| number.unsignedIntValue());
        let name: Option<Retained<NSString>> = msg_send![screen, localizedName];
        let backing_scale_factor: f64 = msg_send![screen, backingScaleFactor];
        ScreenRecord {
            display_id,
            localized_name: name.map(|name| name.to_string()).unwrap_or_default(),
            backing_scale_factor,
        }
    }
}

/// `NSScreen.screens`.
pub(crate) fn screens() -> Vec<ScreenRecord> {
    autoreleasepool(|_| {
        let Some(class) = screen_class() else {
            return Vec::new();
        };
        // SAFETY: 클래스 메서드 `screens` 는 NSArray<NSScreen*>* 를 돌려준다.
        let screens: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![class, screens] };
        screens
            .map(|screens| {
                screens
                    .to_vec()
                    .iter()
                    .map(|screen| screen_record(screen))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// `NSScreen.main?.frame`.
pub(crate) fn main_screen_frame() -> Option<Rect> {
    autoreleasepool(|_| {
        let class = screen_class()?;
        // SAFETY: 클래스 메서드 `mainScreen` 은 NSScreen* 또는 nil, `frame` 은 NSRect 값.
        unsafe {
            let screen: Option<Retained<AnyObject>> = msg_send![class, mainScreen];
            let screen = screen?;
            let frame: ObjcRect = msg_send![&*screen, frame];
            Some(Rect::new(frame.x, frame.y, frame.width, frame.height))
        }
    })
}
