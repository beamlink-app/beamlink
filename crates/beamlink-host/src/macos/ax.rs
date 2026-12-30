//! ApplicationServices(손쉬운 사용) C API 자체 FFI: 권한 확인·프롬프트, 포커스 요소의
//! role·subrole.

use std::ffi::c_void;

use super::cf::{
    CFDictionaryCreate, CFGetTypeID, CFStringRef, CFTypeID, CFTypeRef, CfOwned, cf_string,
    kCFBooleanTrue, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, string_from_cf,
};
use crate::input::FocusedElement;

type AXUIElementRef = *const c_void;

/// `kAXErrorSuccess`.
const AX_ERROR_SUCCESS: i32 = 0;
/// `kAXFocusedUIElementAttribute`·`kAXRoleAttribute`·`kAXSubroleAttribute` 값(골든으로
/// SDK 상수와 대조).
pub(crate) const FOCUSED_UI_ELEMENT_ATTRIBUTE: &str = "AXFocusedUIElement";
pub(crate) const ROLE_ATTRIBUTE: &str = "AXRole";
pub(crate) const SUBROLE_ATTRIBUTE: &str = "AXSubrole";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetTypeID() -> CFTypeID;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

/// `AXIsProcessTrusted()`.
pub(crate) fn is_process_trusted() -> bool {
    // SAFETY: 인자 없는 조회.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])` — 시스템 권한
/// 프롬프트를 띄운다.
pub(crate) fn prompt_for_trust() -> bool {
    // SAFETY: 키·값은 프로세스 수명 동안 살아 있는 CF 상수, 사전은 Create 규칙(+1)이라
    // CfOwned 가 놓는다.
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let Some(options) = CfOwned::from_create(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )) else {
            return false;
        };
        AXIsProcessTrustedWithOptions(options.as_ptr()) != 0
    }
}

/// 요소의 속성 하나를 CF 객체로(+1).
fn copy_attribute(element: CFTypeRef, attribute: &str) -> Option<CfOwned> {
    let name = cf_string(attribute)?;
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: element 는 살아 있는 AXUIElement, out 포인터는 지역 변수. 성공하면 value 는
    // Copy 규칙(+1).
    unsafe {
        let status = AXUIElementCopyAttributeValue(element, name.as_ptr(), &mut value);
        if status != AX_ERROR_SUCCESS {
            return None;
        }
        CfOwned::from_create(value)
    }
}

fn string_attribute(element: CFTypeRef, attribute: &str) -> Option<String> {
    let value = copy_attribute(element, attribute)?;
    // SAFETY: value 는 살아 있는 CF 객체.
    unsafe { string_from_cf(value.as_ptr()) }
}

/// 시스템 전체 포커스 요소의 role·subrole. 포커스 요소를 못 읽거나 AXUIElement 가
/// 아니면 `None`.
pub(crate) fn focused_element() -> Option<FocusedElement> {
    // SAFETY: Create 규칙(+1) 반환을 CfOwned 가 놓는다.
    let system_wide = unsafe { CfOwned::from_create(AXUIElementCreateSystemWide())? };
    let focused = copy_attribute(system_wide.as_ptr(), FOCUSED_UI_ELEMENT_ATTRIBUTE)?;
    // SAFETY: focused 는 살아 있는 CF 객체.
    if unsafe { CFGetTypeID(focused.as_ptr()) != AXUIElementGetTypeID() } {
        return None;
    }
    Some(FocusedElement {
        role: string_attribute(focused.as_ptr(), ROLE_ATTRIBUTE),
        subrole: string_attribute(focused.as_ptr(), SUBROLE_ATTRIBUTE),
    })
}
