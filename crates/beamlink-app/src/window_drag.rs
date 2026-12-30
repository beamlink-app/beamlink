//! 창 끌기를 앱이 정한 영역에서만 (기능 시험 피드백 2026-12-16 #1, gpui 패치 0006).
//!
//! 투명 제목 막대 창에서는 제목 막대 높이 안을 누르고 끌면 AppKit 이 그 자리가 단추든 탭이든 창을 옮겼다 —
//! 워크스페이스 탭을 끌어 옮기면 창 전체가 함께 움직였다. 이 표시를 붙인 창은 gpui 뷰가 AppKit 의 자동 끌기를
//! 거절하고(`mouseDownCanMoveWindow` = NO), 앱이 `drag_area` 로 고른 빈 자리만 `start_window_move` 로 창을
//! 옮긴다. 표시가 없는 창(메인 창 등)은 지금처럼 AppKit 이 끈다.

use std::ffi::c_void;

use gpui::Window;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSView;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

unsafe extern "C" {
    fn objc_setAssociatedObject(
        object: *mut AnyObject,
        key: *const c_void,
        value: *mut AnyObject,
        policy: usize,
    );
}

/// `OBJC_ASSOCIATION_ASSIGN` — 값은 창 자신이라 붙잡지 않는다.
const ASSOCIATION_ASSIGN: usize = 0;

/// 이 창의 끌기는 앱이 맡는다(gpui 패치 0006 이 같은 이름의 셀렉터 주소를 키로 읽는다).
pub fn manage_window_drag(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: gpui 의 AppKit 핸들은 창의 살아 있는 콘텐츠 NSView 다. 메인 스레드에서 이 호출 동안만 빌린다.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(ns_window) = view.window() else {
        return;
    };
    // SAFETY: Sel 은 SEL 포인터 하나를 감싼 repr(transparent) — 등록된 셀렉터 주소(gpui 쪽 키와 같다).
    let key: *const c_void = unsafe { std::mem::transmute(objc2::sel!(beamlinkManagesWindowDrag)) };
    let object = Retained::as_ptr(&ns_window).cast_mut().cast::<AnyObject>();
    // SAFETY: 살아 있는 NSWindow 에 같은 창 포인터를 붙잡지 않고 붙인다(창보다 오래 살 일이 없다).
    unsafe { objc_setAssociatedObject(object, key, object, ASSOCIATION_ASSIGN) };
    /*
     * 변경 전 정책 - (beta.57) 표시한 창은 gpui 뷰가 `mouseDownCanMoveWindow` = NO 로 AppKit 자동 끌기를 거절했다.
     *   macOS 27.0.x 는 제목 막대 띠의 끌기를 그 대답과 상관없이 처리해(같은 띠의 두 번 누르기 확대 버그와 같은
     *   류) 탭을 끌면 여전히 창이 움직였다(VM 재현 2026-12-16: 탭 끌기로 창 120,130 → 275,208).
     * 변경 후 정책 - 표시한 창을 `movable = NO` 로 둔다 — AppKit 은 어디를 끌어도 창을 옮기지 않는다. 빈 자리
     *   (`drag_area`)는 gpui `start_window_move` 가 마우스를 따라 창 위치를 직접 옮긴다(패치 0006 추적 루프).
     * 변경 이유 - OS 판단에 기대지 않고 탭 끌기에서 창이 움직이지 않게(여러 번 요청).
     * 영향 범위 - 워크스페이스 창. 빈 자리 끌기로는 화면 가장자리 타일 배치가 되지 않는다. 메인 창 등은 그대로.
     */
    ns_window.setMovable(false);
}
