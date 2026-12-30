//! CFBundle 자체 FFI — Swift `Bundle(url:)?.executableURL`(`TerminalRuntimeHost.hostExecutable`
//! 이 `.app` 폴더의 메인 실행 파일을 찾을 때 쓰는 값). 읽기만 한다.

use std::ffi::{OsStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::cf::{CFIndex, CFTypeRef, CfOwned};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: *const c_void,
        buffer: *const u8,
        length: CFIndex,
        is_directory: u8,
    ) -> CFTypeRef;
    fn CFURLGetFileSystemRepresentation(
        url: CFTypeRef,
        resolve_against_base: u8,
        buffer: *mut u8,
        max_length: CFIndex,
    ) -> u8;
    fn CFBundleCreate(allocator: *const c_void, bundle_url: CFTypeRef) -> CFTypeRef;
    fn CFBundleCopyExecutableURL(bundle: CFTypeRef) -> CFTypeRef;
}

/// `Bundle(url: app)?.executableURL?.path`. 번들이 아니거나 실행 파일 항목이 없으면 `None`.
pub fn bundle_executable(app: &Path) -> Option<PathBuf> {
    let bytes = app.as_os_str().as_bytes();
    // SAFETY: 바이트 포인터·길이는 호출 동안 유효하고, 반환값은 Create 규칙(+1)이다.
    let url = unsafe {
        CfOwned::from_create(CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as CFIndex,
            1,
        ))
    }?;
    // SAFETY: 살아 있는 CFURL, Create 규칙(+1).
    let bundle = unsafe { CfOwned::from_create(CFBundleCreate(std::ptr::null(), url.as_ptr())) }?;
    // SAFETY: 살아 있는 CFBundle, Copy 규칙(+1).
    let executable = unsafe { CfOwned::from_create(CFBundleCopyExecutableURL(bundle.as_ptr())) }?;
    let mut buffer = vec![0u8; 4096];
    // SAFETY: 버퍼 길이를 그대로 넘기고, 성공하면 NUL 로 끝난 경로가 들어 있다.
    let ok = unsafe {
        CFURLGetFileSystemRepresentation(
            executable.as_ptr(),
            1,
            buffer.as_mut_ptr(),
            buffer.len() as CFIndex,
        )
    };
    if ok == 0 {
        return None;
    }
    let length = buffer.iter().position(|byte| *byte == 0)?;
    Some(PathBuf::from(OsStr::from_bytes(&buffer[..length])))
}
