//! 로그인 키체인의 일반 암호(generic password) 저장·읽기·지우기(Linear API 키).
//!
//! 비밀값은 프로세스 인자(`security` CLI)로 넘기지 않으려고 Security 프레임워크를 직접 부른다. 값은 이 모듈 밖으로
//! 로그·오류 문장에 실리지 않는다 — 오류는 OSStatus 숫자만 돌려준다.

use std::ffi::c_void;

use super::cf::{
    CFDictionaryCreate, CFDictionaryRef, CFIndex, CFTypeRef, CfOwned, cf_string, kCFBooleanTrue,
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
};

type OSStatus = i32;
const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFTypeRef;
    static kSecClassGenericPassword: CFTypeRef;
    static kSecAttrService: CFTypeRef;
    static kSecAttrAccount: CFTypeRef;
    static kSecValueData: CFTypeRef;
    static kSecReturnData: CFTypeRef;
    static kSecMatchLimit: CFTypeRef;
    static kSecMatchLimitOne: CFTypeRef;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemUpdate(query: CFDictionaryRef, attributes: CFDictionaryRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: CFIndex) -> CFTypeRef;
    fn CFDataGetLength(data: CFTypeRef) -> CFIndex;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFDataGetTypeID() -> usize;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
}

/// 키체인 오류(OSStatus 숫자만).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeychainError(pub i32);

impl std::fmt::Display for KeychainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "keychain error {}", self.0)
    }
}

impl std::error::Error for KeychainError {}

fn dictionary(pairs: &[(CFTypeRef, CFTypeRef)]) -> Result<CfOwned, KeychainError> {
    let keys: Vec<*const c_void> = pairs.iter().map(|(k, _)| *k).collect();
    let values: Vec<*const c_void> = pairs.iter().map(|(_, v)| *v).collect();
    // SAFETY: 키·값은 살아 있는 CF 객체이고, 콜백은 CF 표준(retain/release)이라 사전이 따로 붙잡는다.
    unsafe {
        CfOwned::from_create(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ))
    }
    .ok_or(KeychainError(-1))
}

/// (서비스, 계정)으로 고르는 기본 질의 항목.
fn base(service: &CfOwned, account: &CfOwned) -> Vec<(CFTypeRef, CFTypeRef)> {
    // SAFETY: Security 상수는 프로세스 동안 살아 있는 전역 객체다.
    unsafe {
        vec![
            (kSecClass, kSecClassGenericPassword),
            (kSecAttrService, service.as_ptr()),
            (kSecAttrAccount, account.as_ptr()),
        ]
    }
}

fn names(service: &str, account: &str) -> Result<(CfOwned, CfOwned), KeychainError> {
    Ok((
        cf_string(service).ok_or(KeychainError(-1))?,
        cf_string(account).ok_or(KeychainError(-1))?,
    ))
}

/// 저장(있으면 바꾼다).
pub fn set_password(service: &str, account: &str, secret: &[u8]) -> Result<(), KeychainError> {
    let (service, account) = names(service, account)?;
    // SAFETY: 바이트 포인터·길이는 호출 동안 유효하고, 반환값은 Create 규칙(+1)이다.
    let data = unsafe {
        CfOwned::from_create(CFDataCreate(
            std::ptr::null(),
            secret.as_ptr(),
            secret.len() as CFIndex,
        ))
    }
    .ok_or(KeychainError(-1))?;
    let mut add = base(&service, &account);
    // SAFETY: 전역 상수.
    add.push((unsafe { kSecValueData }, data.as_ptr()));
    let add = dictionary(&add)?;
    // SAFETY: 사전은 살아 있고 결과는 받지 않는다(null).
    let status = unsafe { SecItemAdd(add.as_ptr(), std::ptr::null_mut()) };
    if status == ERR_SEC_SUCCESS {
        return Ok(());
    }
    if status != ERR_SEC_DUPLICATE_ITEM {
        return Err(KeychainError(status));
    }
    let query = dictionary(&base(&service, &account))?;
    // SAFETY: 전역 상수.
    let change = dictionary(&[(unsafe { kSecValueData }, data.as_ptr())])?;
    // SAFETY: 두 사전 모두 살아 있다.
    match unsafe { SecItemUpdate(query.as_ptr(), change.as_ptr()) } {
        ERR_SEC_SUCCESS => Ok(()),
        other => Err(KeychainError(other)),
    }
}

/// 읽기. 없으면 `Ok(None)`.
pub fn get_password(service: &str, account: &str) -> Result<Option<Vec<u8>>, KeychainError> {
    let (service, account) = names(service, account)?;
    let mut query = base(&service, &account);
    // SAFETY: 전역 상수.
    unsafe {
        query.push((kSecReturnData, kCFBooleanTrue));
        query.push((kSecMatchLimit, kSecMatchLimitOne));
    }
    let query = dictionary(&query)?;
    let mut result: CFTypeRef = std::ptr::null();
    // SAFETY: 질의 사전은 살아 있고, 성공하면 result 에 Copy 규칙(+1) 객체가 들어온다.
    let status = unsafe { SecItemCopyMatching(query.as_ptr(), &mut result) };
    if status == ERR_SEC_ITEM_NOT_FOUND {
        return Ok(None);
    }
    if status != ERR_SEC_SUCCESS {
        return Err(KeychainError(status));
    }
    // SAFETY: 위에서 받은 +1 객체를 맡는다(Drop 에서 놓는다).
    let owned = unsafe { CfOwned::from_create(result) }.ok_or(KeychainError(-1))?;
    // SAFETY: owned 는 살아 있다. CFData 인지 먼저 본다.
    unsafe {
        if CFGetTypeID(owned.as_ptr()) != CFDataGetTypeID() {
            return Err(KeychainError(-1));
        }
        let len = CFDataGetLength(owned.as_ptr()).max(0) as usize;
        let ptr = CFDataGetBytePtr(owned.as_ptr());
        if ptr.is_null() {
            return Ok(Some(Vec::new()));
        }
        Ok(Some(std::slice::from_raw_parts(ptr, len).to_vec()))
    }
}

/// 지우기. 없어도 성공.
pub fn delete_password(service: &str, account: &str) -> Result<(), KeychainError> {
    let (service, account) = names(service, account)?;
    let query = dictionary(&base(&service, &account))?;
    // SAFETY: 질의 사전은 살아 있다.
    match unsafe { SecItemDelete(query.as_ptr()) } {
        ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(()),
        other => Err(KeychainError(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 로그인 키체인에 쓰므로 기본으로는 돌리지 않는다 — 시험 VM 에서만 `--ignored` 로.
    #[test]
    #[ignore = "writes the login keychain; run on the test VM only"]
    fn stores_reads_replaces_and_deletes() {
        let service = format!("com.beamlink.test.keychain.{}", std::process::id());
        assert_eq!(get_password(&service, "a").unwrap(), None);
        set_password(&service, "a", b"first").unwrap();
        assert_eq!(
            get_password(&service, "a").unwrap().as_deref(),
            Some(&b"first"[..])
        );
        set_password(&service, "a", "둘째 값".as_bytes()).unwrap();
        assert_eq!(
            get_password(&service, "a").unwrap().as_deref(),
            Some("둘째 값".as_bytes())
        );
        delete_password(&service, "a").unwrap();
        assert_eq!(get_password(&service, "a").unwrap(), None);
        delete_password(&service, "a").unwrap();
    }
}
