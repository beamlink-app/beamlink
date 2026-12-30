//! Security·CoreFoundation 자체 FFI — Swift `SelfSignedCertificateGenerator.generate`
//! (`Sources/BeamLinkSecurity/CertificateManager.swift:105-154`)가 부르는 시스템 API 와
//! `Calendar(identifier: .gregorian).date(byAdding: .day, ...)` 자리.
//!
//! - 키: `SecKeyCreateRandomKey`(EC P-256, `kSecAttrIsPermanent = false` — 키체인에 넣지
//!   않는 메모리 키), 공개키·개인키 외부 표현(`SecKeyCopyExternalRepresentation`: 공개 65B
//!   `04‖X‖Y`, 개인 97B `04‖X‖Y‖d`).
//! - 서명: `kSecKeyAlgorithmECDSASignatureMessageX962SHA256`(메시지를 SHA-256 으로 해시해
//!   DER ECDSA 서명).
//! - 날짜: CFCalendar(gregorian)에 day 를 더한다. 시간대는 기본(시스템) 시간대이고, 시험만
//!   이름으로 고른다.
//!
//! 오류 문구는 Swift 와 같다: CFError 가 있으면 `CFErrorCopyDescription`, 없으면
//! `unknown Security.framework error`, 공개키를 못 꺼내면 `public key unavailable`.

use std::ffi::{c_char, c_int, c_void};

use super::cf::{
    CFDictionaryCreate, CFDictionaryRef, CFIndex, CFStringRef, CFTypeRef, CfOwned, cf_string,
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, string_from_cf,
};

type CFErrorRef = *const c_void;
type CFDataRef = *const c_void;
type SecKeyRef = *const c_void;

/// `kCFNumberSInt64Type`.
const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFNumberCreate(allocator: *const c_void, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: CFIndex) -> CFDataRef;
    fn CFDataGetLength(data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    fn CFErrorCopyDescription(error: CFErrorRef) -> CFStringRef;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFCalendarCreateWithIdentifier(
        allocator: *const c_void,
        identifier: CFStringRef,
    ) -> CFTypeRef;
    fn CFCalendarSetTimeZone(calendar: CFTypeRef, zone: CFTypeRef);
    fn CFTimeZoneCreateWithName(
        allocator: *const c_void,
        name: CFStringRef,
        try_abbreviation: u8,
    ) -> CFTypeRef;
    fn CFCalendarAddComponents(
        calendar: CFTypeRef,
        at: *mut f64,
        options: usize,
        component_description: *const c_char,
        ...
    ) -> u8;
    static kCFBooleanFalse: CFTypeRef;
    static kCFGregorianCalendar: CFStringRef;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrKeyType: CFStringRef;
    static kSecAttrKeyTypeECSECPrimeRandom: CFStringRef;
    static kSecAttrKeySizeInBits: CFStringRef;
    static kSecAttrIsPermanent: CFStringRef;
    static kSecKeyAlgorithmECDSASignatureMessageX962SHA256: CFStringRef;
    fn SecKeyCreateRandomKey(parameters: CFDictionaryRef, error: *mut CFErrorRef) -> SecKeyRef;
    fn SecKeyCopyPublicKey(key: SecKeyRef) -> SecKeyRef;
    fn SecKeyCopyExternalRepresentation(key: SecKeyRef, error: *mut CFErrorRef) -> CFDataRef;
    fn SecKeyCreateSignature(
        key: SecKeyRef,
        algorithm: CFStringRef,
        data: CFDataRef,
        error: *mut CFErrorRef,
    ) -> CFDataRef;
    fn SecCertificateCreateWithData(allocator: *const c_void, data: CFDataRef) -> CFTypeRef;
}

/// Swift `errorDescription(_:)`: 받은 CFError 를 놓으면서 설명을 꺼낸다.
///
/// # Safety
/// `error` 는 null 이거나 호출자가 소유권(+1)을 가진 CFError 여야 한다.
unsafe fn error_description(error: CFErrorRef) -> String {
    // SAFETY: 호출자 보장대로 +1 소유권을 CfOwned 가 넘겨받아 한 번 놓는다.
    let Some(error) = (unsafe { CfOwned::from_create(error) }) else {
        return "unknown Security.framework error".into();
    };
    // SAFETY: 살아 있는 CFError, Copy 규칙(+1) 반환을 CfOwned 가 놓는다.
    unsafe { CfOwned::from_create(CFErrorCopyDescription(error.as_ptr())) }
        .and_then(|description| {
            // SAFETY: 살아 있는 CFString.
            unsafe { string_from_cf(description.as_ptr()) }
        })
        .unwrap_or_default()
}

/// CFData → 바이트 사본.
fn data_bytes(data: &CfOwned) -> Vec<u8> {
    // SAFETY: 살아 있는 CFData 의 길이·포인터는 data 가 살아 있는 동안 유효하다.
    unsafe {
        let length = CFDataGetLength(data.as_ptr()).max(0) as usize;
        let pointer = CFDataGetBytePtr(data.as_ptr());
        if length == 0 || pointer.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts(pointer, length).to_vec()
    }
}

fn cf_data(bytes: &[u8]) -> Option<CfOwned> {
    // SAFETY: 바이트를 복사해 새 CFData 를 만든다(Create 규칙 +1).
    unsafe {
        CfOwned::from_create(CFDataCreate(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as CFIndex,
        ))
    }
}

/// 메모리에만 있는 EC P-256 키 쌍과 그 외부 표현.
pub(crate) struct EcSigningKey {
    key: CfOwned,
    pub(crate) public_key: Vec<u8>,
    pub(crate) private_key: Vec<u8>,
}

impl EcSigningKey {
    /// Swift `generate` 의 키 부분(`CertificateManager.swift:107-124`).
    pub(crate) fn generate() -> Result<Self, String> {
        let size: i64 = 256;
        // SAFETY: 정수 값 하나로 CFNumber 를 만든다(Create 규칙 +1).
        let bits = unsafe {
            CfOwned::from_create(CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_SINT64_TYPE,
                (&size as *const i64).cast(),
            ))
        }
        .ok_or("unknown Security.framework error")?;
        // SAFETY: Security 상수는 프레임워크가 소유한 불변 CFString 이다. 키·값 배열은
        // 호출 동안 살아 있고, 사전은 kCFType 콜백으로 원소를 retain 한다(Create 규칙 +1).
        let attributes = unsafe {
            let keys = [kSecAttrKeyType, kSecAttrKeySizeInBits, kSecAttrIsPermanent];
            let values = [
                kSecAttrKeyTypeECSECPrimeRandom,
                bits.as_ptr(),
                kCFBooleanFalse,
            ];
            CfOwned::from_create(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                keys.len() as CFIndex,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            ))
        }
        .ok_or("unknown Security.framework error")?;

        let mut error: CFErrorRef = std::ptr::null();
        // SAFETY: 살아 있는 속성 사전, error 는 실패 때만 +1 로 채워진다.
        let key =
            unsafe { CfOwned::from_create(SecKeyCreateRandomKey(attributes.as_ptr(), &mut error)) };
        let Some(key) = key else {
            // SAFETY: 실패 때 받은 error(+1 또는 null).
            return Err(unsafe { error_description(error) });
        };
        // SAFETY: 살아 있는 개인키, Copy 규칙(+1).
        let public = unsafe { CfOwned::from_create(SecKeyCopyPublicKey(key.as_ptr())) }
            .ok_or("public key unavailable")?;
        let public_key = Self::external_representation(&public)?;
        let private_key = Self::external_representation(&key)?;
        Ok(Self {
            key,
            public_key,
            private_key,
        })
    }

    fn external_representation(key: &CfOwned) -> Result<Vec<u8>, String> {
        let mut error: CFErrorRef = std::ptr::null();
        // SAFETY: 살아 있는 SecKey, Copy 규칙(+1), error 는 실패 때만 채워진다.
        let data = unsafe {
            CfOwned::from_create(SecKeyCopyExternalRepresentation(key.as_ptr(), &mut error))
        };
        match data {
            Some(data) => Ok(data_bytes(&data)),
            // SAFETY: 실패 때 받은 error(+1 또는 null).
            None => Err(unsafe { error_description(error) }),
        }
    }

    /// Swift `SecKeyCreateSignature(privateKey, .ecdsaSignatureMessageX962SHA256, ...)`.
    pub(crate) fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        let data = cf_data(message).ok_or("unknown Security.framework error")?;
        let mut error: CFErrorRef = std::ptr::null();
        // SAFETY: 살아 있는 키·CFData, 알고리즘 상수는 프레임워크 소유, Create 규칙(+1).
        let signature = unsafe {
            CfOwned::from_create(SecKeyCreateSignature(
                self.key.as_ptr(),
                kSecKeyAlgorithmECDSASignatureMessageX962SHA256,
                data.as_ptr(),
                &mut error,
            ))
        };
        match signature {
            Some(signature) => Ok(data_bytes(&signature)),
            // SAFETY: 실패 때 받은 error(+1 또는 null).
            None => Err(unsafe { error_description(error) }),
        }
    }
}

/// Swift `HostCertificate.secCertificate != nil` — Security 가 DER 인증서로 받아들이는지.
/// 주의: 잘린 DER 을 넣은 시험 프로세스는 SIGTRAP 으로 끝났다(원인 미확인) — 온전한 DER
/// 점검에만 쓴다.
pub fn certificate_is_parseable(der: &[u8]) -> bool {
    let Some(data) = cf_data(der) else {
        return false;
    };
    // SAFETY: 살아 있는 CFData, Create 규칙(+1) 반환을 CfOwned 가 놓는다.
    unsafe {
        CfOwned::from_create(SecCertificateCreateWithData(
            std::ptr::null(),
            data.as_ptr(),
        ))
    }
    .is_some()
}

/// Swift `Date()`(reference date 2001-01-01 UTC 기준 초).
pub(crate) fn absolute_time_now() -> f64 {
    // SAFETY: 인자 없는 시각 조회.
    unsafe { CFAbsoluteTimeGetCurrent() }
}

/// `Calendar(identifier: .gregorian).date(byAdding: .day, value: days, to: at)`.
/// `time_zone` 이 `None` 이면 기본(시스템) 시간대 — Swift 원본이 쓰는 값이다. 계산하지
/// 못하면 `None`(원본은 그때 `days × 86400` 초를 더한다).
pub fn gregorian_add_days(at: f64, days: i32, time_zone: Option<&str>) -> Option<f64> {
    // SAFETY: 상수 식별자로 달력을 만든다(Create 규칙 +1).
    let calendar = unsafe {
        CfOwned::from_create(CFCalendarCreateWithIdentifier(
            std::ptr::null(),
            kCFGregorianCalendar,
        ))
    }?;
    if let Some(name) = time_zone {
        let name = cf_string(name)?;
        // SAFETY: 살아 있는 CFString, Create 규칙(+1).
        let zone = unsafe {
            CfOwned::from_create(CFTimeZoneCreateWithName(std::ptr::null(), name.as_ptr(), 0))
        }?;
        // SAFETY: 살아 있는 달력·시간대(달력이 retain 한다).
        unsafe { CFCalendarSetTimeZone(calendar.as_ptr(), zone.as_ptr()) };
    }
    let mut result = at;
    // SAFETY: 형식 문자열 "d" 에 맞춰 int 하나를 넘긴다. result 는 살아 있는 지역 변수다.
    let added = unsafe {
        CFCalendarAddComponents(
            calendar.as_ptr(),
            &mut result,
            0,
            c"d".as_ptr(),
            days as c_int,
        )
    };
    (added != 0).then_some(result)
}
