//! 디스플레이 전원·잠금의 macOS 호출: IOKit IOPMAssertion 자체 FFI,
//! 비공개 `login.framework` 의 `SACLockScreenImmediate`(dlopen — Swift 와 같은 경로),
//! `/usr/bin/pmset displaysleepnow`. 시험은 부르지 않는다(가짜 [`PowerBackend`]).

use std::ffi::{CStr, c_void};
use std::process::{Command, Stdio};

use super::cf::{CFTypeRef, cf_string};
use crate::power::{
    DISPLAY_ASSERTION_NAME, PMSET_ARGS, PMSET_PATH, PowerBackend, USER_ACTIVITY_NAME,
};

/// `kIOPMAssertionTypePreventUserIdleDisplaySleep`.
const ASSERTION_TYPE_PREVENT_USER_IDLE_DISPLAY_SLEEP: &str = "PreventUserIdleDisplaySleep";
/// `kIOPMAssertionLevelOn`.
const ASSERTION_LEVEL_ON: u32 = 255;
/// `kIOPMUserActiveLocal`.
const USER_ACTIVE_LOCAL: u32 = 0;
/// `kIOReturnSuccess`.
const IO_RETURN_SUCCESS: i32 = 0;

const LOGIN_FRAMEWORK: &CStr =
    c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
const LOCK_SYMBOL: &CStr = c"SACLockScreenImmediate";

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: CFTypeRef,
        level: u32,
        name: CFTypeRef,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
    fn IOPMAssertionDeclareUserActivity(
        name: CFTypeRef,
        user_type: u32,
        assertion_id: *mut u32,
    ) -> i32;
}

/// [`PowerBackend`] 의 macOS 구현.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacPowerBackend;

impl PowerBackend for MacPowerBackend {
    fn create_display_assertion(&mut self) -> Option<u32> {
        let assertion_type = cf_string(ASSERTION_TYPE_PREVENT_USER_IDLE_DISPLAY_SLEEP)?;
        let name = cf_string(DISPLAY_ASSERTION_NAME)?;
        let mut id = 0u32;
        // SAFETY: CFString 두 개는 호출 동안 살아 있고, id 는 유효한 출력 자리다.
        let status = unsafe {
            IOPMAssertionCreateWithName(
                assertion_type.as_ptr(),
                ASSERTION_LEVEL_ON,
                name.as_ptr(),
                &mut id,
            )
        };
        (status == IO_RETURN_SUCCESS).then_some(id)
    }

    fn release_assertion(&mut self, assertion_id: u32) {
        // SAFETY: create 가 준 id 를 한 번 놓는다.
        unsafe { IOPMAssertionRelease(assertion_id) };
    }

    fn declare_user_activity(&mut self) {
        let Some(name) = cf_string(USER_ACTIVITY_NAME) else {
            return;
        };
        // SAFETY: Swift 처럼 assertion id 출력 자리 없이(nil) 부른다.
        unsafe {
            IOPMAssertionDeclareUserActivity(name.as_ptr(), USER_ACTIVE_LOCAL, std::ptr::null_mut())
        };
    }

    fn lock_screen_immediate(&mut self) -> Option<i32> {
        // SAFETY: 고정 경로 dlopen, 찾은 심볼은 Swift 와 같은 `() -> Int32` 로 부르고 닫는다.
        unsafe {
            let handle = libc::dlopen(LOGIN_FRAMEWORK.as_ptr(), libc::RTLD_LAZY);
            if handle.is_null() {
                return None;
            }
            let symbol: *mut c_void = libc::dlsym(handle, LOCK_SYMBOL.as_ptr());
            let status = if symbol.is_null() {
                None
            } else {
                let lock: extern "C" fn() -> i32 = std::mem::transmute(symbol);
                Some(lock())
            };
            libc::dlclose(handle);
            status
        }
    }

    fn spawn_display_sleep(&mut self) -> Result<(), String> {
        let mut child = Command::new(PMSET_PATH)
            .args(PMSET_ARGS)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        // Swift 처럼 기다리지 않는다 — 끝난 자식은 따로 거둔다(좀비 방지).
        let _ = std::thread::Builder::new()
            .name("beamlink-pmset-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}
