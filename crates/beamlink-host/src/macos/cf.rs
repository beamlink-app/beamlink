//! CoreFoundation C API 자체 FFI: CFString 왕복, `CFStringCompareWithOptionsAndLocale`,
//! CFLocale, CFDictionary(권한 프롬프트 옵션).

use std::cmp::Ordering;
use std::ffi::c_void;

pub(crate) type CFTypeRef = *const c_void;
pub(crate) type CFStringRef = *const c_void;
pub(crate) type CFLocaleRef = *const c_void;
pub(crate) type CFDictionaryRef = *const c_void;
pub(crate) type CFIndex = isize;
pub(crate) type CFTypeID = usize;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CFRange {
    pub location: CFIndex,
    pub length: CFIndex,
}

/// `CFDictionaryKeyCallBacks`·`CFDictionaryValueCallBacks` 는 주소만 넘긴다.
#[repr(C)]
pub(crate) struct OpaqueCallBacks {
    _private: [u8; 0],
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

/// `kCFCompareCaseInsensitive | kCFCompareNonliteral | kCFCompareNumerically |
/// kCFCompareWidthInsensitive | kCFCompareForcedOrdering`.
///
/// Swift `localizedStandardCompare` 의 옵션 집합: swift-corelibs-foundation
/// `Sources/Foundation/NSString.swift` 의 `localizedStandardCompare` 가
/// `[.caseInsensitive, .numeric, .widthInsensitive, .forcedOrdering]` + `Locale.current` 로
/// `compare(_:options:range:locale:)` 를 부르고, 그 함수가 `.literal` 이 없으면
/// `kCFCompareNonliteral` 을 더해 `CFStringCompareWithOptionsAndLocale` 로 넘긴다. Apple
/// Foundation 과 같은지는 swiftc 골든(`tools/parity/host-w6-golden`, P-07 레코드)으로 대조한다.
pub(crate) const LOCALIZED_STANDARD_COMPARE_FLAGS: usize = 1 | 16 | 64 | 256 | 512;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub(crate) fn CFRelease(cf: CFTypeRef);
    pub(crate) fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        length: CFIndex,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFStringRef;
    fn CFStringGetLength(string: CFStringRef) -> CFIndex;
    fn CFStringGetBytes(
        string: CFStringRef,
        range: CFRange,
        encoding: u32,
        loss_byte: u8,
        is_external_representation: u8,
        buffer: *mut u8,
        max_buffer_length: CFIndex,
        used_buffer_length: *mut CFIndex,
    ) -> CFIndex;
    fn CFStringCompareWithOptionsAndLocale(
        first: CFStringRef,
        second: CFStringRef,
        range: CFRange,
        options: usize,
        locale: CFLocaleRef,
    ) -> CFIndex;
    fn CFLocaleCopyCurrent() -> CFLocaleRef;
    fn CFLocaleCreate(allocator: *const c_void, identifier: CFStringRef) -> CFLocaleRef;
    fn CFLocaleGetIdentifier(locale: CFLocaleRef) -> CFStringRef;
    pub(crate) fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: CFIndex,
        key_callbacks: *const OpaqueCallBacks,
        value_callbacks: *const OpaqueCallBacks,
    ) -> CFDictionaryRef;
    pub(crate) static kCFBooleanTrue: CFTypeRef;
    pub(crate) static kCFTypeDictionaryKeyCallBacks: OpaqueCallBacks;
    pub(crate) static kCFTypeDictionaryValueCallBacks: OpaqueCallBacks;
}

/// Create/Copy 로 받은 CF 객체 하나(`Drop` 에서 CFRelease).
pub(crate) struct CfOwned(CFTypeRef);

impl CfOwned {
    /// `value` 가 null 이면 `None`.
    ///
    /// # Safety
    /// `value` 는 호출자가 소유권(+1)을 가진 CF 객체여야 한다.
    pub(crate) unsafe fn from_create(value: CFTypeRef) -> Option<Self> {
        // then_some 은 null 이어도 Self 를 먼저 만들어 버리고, 그 Drop 이 CFRelease(NULL) 로 프로세스를 끝낸다.
        (!value.is_null()).then(|| Self(value))
    }

    pub(crate) fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: from_create 로 받은 +1 소유권을 한 번 놓는다.
        unsafe { CFRelease(self.0) };
    }
}

/// UTF-8 → CFString. 만들지 못하면 `None`.
pub(crate) fn cf_string(text: &str) -> Option<CfOwned> {
    // SAFETY: 바이트 포인터·길이는 호출 동안 유효하고, 반환값은 Create 규칙(+1)이다.
    unsafe {
        CfOwned::from_create(CFStringCreateWithBytes(
            std::ptr::null(),
            text.as_ptr(),
            text.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        ))
    }
}

/// CFString → UTF-8. CFString 이 아니면 `None`.
///
/// # Safety
/// `value` 는 살아 있는 CF 객체(또는 null)여야 한다.
pub(crate) unsafe fn string_from_cf(value: CFTypeRef) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: 호출자가 살아 있는 객체를 보장한다.
    unsafe {
        if CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let range = CFRange {
            location: 0,
            length: CFStringGetLength(value),
        };
        let mut needed: CFIndex = 0;
        CFStringGetBytes(
            value,
            range,
            K_CF_STRING_ENCODING_UTF8,
            0,
            0,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        let mut buffer = vec![0u8; needed.max(0) as usize];
        let mut used: CFIndex = 0;
        CFStringGetBytes(
            value,
            range,
            K_CF_STRING_ENCODING_UTF8,
            0,
            0,
            buffer.as_mut_ptr(),
            buffer.len() as CFIndex,
            &mut used,
        );
        buffer.truncate(used.max(0) as usize);
        String::from_utf8(buffer).ok()
    }
}

fn ordering(result: CFIndex) -> Ordering {
    result.cmp(&0)
}

/// Swift `localizedStandardCompare`(현재 locale).
pub(crate) fn localized_standard_compare(first: &str, second: &str) -> Ordering {
    // SAFETY: Copy 규칙(+1) 반환을 CfOwned 가 놓는다.
    let locale = unsafe { CfOwned::from_create(CFLocaleCopyCurrent()) };
    compare_with_locale(first, second, locale.as_ref())
}

/// 같은 옵션을 정해진 locale(예: `ko_KR`)로. 골든 대조용.
pub(crate) fn localized_standard_compare_in(first: &str, second: &str, locale: &str) -> Ordering {
    let locale = cf_string(locale).and_then(|identifier| {
        // SAFETY: identifier 는 살아 있는 CFString, 반환은 Create 규칙(+1).
        unsafe { CfOwned::from_create(CFLocaleCreate(std::ptr::null(), identifier.as_ptr())) }
    });
    compare_with_locale(first, second, locale.as_ref())
}

/// 현재 locale 식별자(`CFLocaleGetIdentifier(CFLocaleCopyCurrent())`).
pub(crate) fn current_locale_identifier() -> Option<String> {
    // SAFETY: Copy 규칙(+1) 반환을 CfOwned 가 놓는다. Get 규칙 반환은 locale 이 살아 있는
    // 동안만 읽는다.
    unsafe {
        let locale = CfOwned::from_create(CFLocaleCopyCurrent())?;
        string_from_cf(CFLocaleGetIdentifier(locale.as_ptr()))
    }
}

fn compare_with_locale(first: &str, second: &str, locale: Option<&CfOwned>) -> Ordering {
    let (Some(left), Some(right)) = (cf_string(first), cf_string(second)) else {
        return first.cmp(second);
    };
    // SAFETY: 두 CFString 과 locale(또는 null)은 호출 동안 살아 있다. 범위는 첫 문자열
    // 전체(UTF-16 길이)다.
    let result = unsafe {
        let range = CFRange {
            location: 0,
            length: CFStringGetLength(left.as_ptr()),
        };
        CFStringCompareWithOptionsAndLocale(
            left.as_ptr(),
            right.as_ptr(),
            range,
            LOCALIZED_STANDARD_COMPARE_FLAGS,
            locale.map_or(std::ptr::null(), CfOwned::as_ptr),
        )
    };
    ordering(result)
}
