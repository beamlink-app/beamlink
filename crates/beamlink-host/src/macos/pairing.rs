//! [`PairingEnvironment`] 의 macOS 구현 — Swift `TerminalPairingQR` 의 시스템 조회.
//!
//! - Mac 이름: `NSHost.currentHost.localizedName`, 없으면 `NSProcessInfo.hostName`.
//! - IPv4 인터페이스: `getifaddrs` + `getnameinfo(NI_NUMERICHOST)`.
//! - Tailscale 대체: `/sbin/ifconfig` 표준 출력.
//! - QR 모듈: CoreImage `CIQRCodeGenerator`(오류 정정 M) 출력 범위를 흰 배경 위에 합성해
//!   RGBA8 로 그린 뒤 화소마다 R+G+B < 384 를 어두운 모듈로 본다(Swift `isDark`).
//!
//! 모두 읽기만 한다(시스템 상태를 바꾸지 않는다).

use std::ffi::{CStr, c_char, c_int, c_void};
use std::process::{Command, Stdio};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSData, NSString};

use crate::pairing_qr::{Ipv4Interface, LinkAddress, PairingEnvironment, QrMatrix};

#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {
    /// `CIFormat kCIFormatRGBA8`.
    static kCIFormatRGBA8: c_int;
}

/// `CGRect` 와 같은 배치(값 반환·인자용).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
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

/// `CGColorSpaceRef` 자리에 null 을 넘기기 위한 불투명 타입.
#[repr(C)]
struct CgColorSpace {
    _private: [u8; 0],
}

// SAFETY: 실제 값을 만들지 않고 포인터(null)로만 쓴다. 인코딩은 `struct CGColorSpace`.
unsafe impl RefEncode for CgColorSpace {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGColorSpace", &[]));
}

/// macOS 조회.
#[derive(Debug, Default)]
pub struct MacPairingEnvironment;

impl MacPairingEnvironment {
    pub fn new() -> Self {
        Self
    }
}

/// `getifaddrs` 의 AF_LINK 항목(인터페이스 이름·플래그·하드웨어 주소). 읽기만 한다.
fn link_addresses() -> Vec<LinkAddress> {
    let mut result = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs 가 연결 목록을 만들고, 끝에 freeifaddrs 로 놓는다.
    if unsafe { libc::getifaddrs(&mut list) } != 0 || list.is_null() {
        return result;
    }
    let mut cursor = list;
    while !cursor.is_null() {
        // SAFETY: cursor 는 getifaddrs 목록의 원소다(free 전까지 유효).
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        if entry.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: ifa_addr 는 null 이 아닌 sockaddr 다.
        if c_int::from(unsafe { (*entry.ifa_addr).sa_family }) != libc::AF_LINK {
            continue;
        }
        // SAFETY: AF_LINK 항목의 ifa_addr 는 sockaddr_dl 이고, 주소 바이트는 sdl_data 의
        // 이름(sdl_nlen) 뒤에 sdl_alen 만큼 있다(LLADDR). 구조체는 sdl_len 바이트까지 유효하다.
        let (name, bytes) = unsafe {
            let dl = &*entry.ifa_addr.cast::<libc::sockaddr_dl>();
            let start = usize::from(dl.sdl_nlen);
            let len = usize::from(dl.sdl_alen);
            let data_offset = std::mem::offset_of!(libc::sockaddr_dl, sdl_data);
            let bytes = if data_offset + start + len <= usize::from(dl.sdl_len) {
                let data = (dl as *const libc::sockaddr_dl)
                    .cast::<u8>()
                    .add(data_offset + start);
                std::slice::from_raw_parts(data, len).to_vec()
            } else {
                Vec::new()
            };
            (
                CStr::from_ptr(entry.ifa_name)
                    .to_string_lossy()
                    .into_owned(),
                bytes,
            )
        };
        result.push(LinkAddress {
            name,
            flags: entry.ifa_flags,
            bytes,
        });
    }
    // SAFETY: 위 getifaddrs 가 만든 목록을 한 번 놓는다.
    unsafe { libc::freeifaddrs(list) };
    result
}

fn ns_string(value: *mut AnyObject) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: value 는 NSString 을 돌려주는 메서드의 결과(살아 있는 객체)다.
    let string = unsafe { &*value.cast::<NSString>() };
    Some(string.to_string())
}

impl PairingEnvironment for MacPairingEnvironment {
    fn device_name(&self) -> String {
        autoreleasepool(|_| {
            if let Some(class) = AnyClass::get(c"NSHost") {
                // SAFETY: `+[NSHost currentHost]`·`-localizedName` 은 인자가 없고 객체를
                // 돌려준다(nil 가능).
                let name = unsafe {
                    let host: *mut AnyObject = msg_send![class, currentHost];
                    if host.is_null() {
                        None
                    } else {
                        let name: *mut AnyObject = msg_send![host, localizedName];
                        ns_string(name)
                    }
                };
                if let Some(name) = name {
                    return name;
                }
            }
            let Some(class) = AnyClass::get(c"NSProcessInfo") else {
                return String::new();
            };
            // SAFETY: `+[NSProcessInfo processInfo]`·`-hostName` 은 인자가 없고 객체를
            // 돌려준다.
            unsafe {
                let info: *mut AnyObject = msg_send![class, processInfo];
                let name: *mut AnyObject = msg_send![info, hostName];
                ns_string(name).unwrap_or_default()
            }
        })
    }

    fn ipv4_interfaces(&self) -> Vec<Ipv4Interface> {
        let mut result = Vec::new();
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: getifaddrs 가 연결 목록을 만들고, 끝에 freeifaddrs 로 놓는다.
        if unsafe { libc::getifaddrs(&mut list) } != 0 || list.is_null() {
            return result;
        }
        let mut cursor = list;
        while !cursor.is_null() {
            // SAFETY: cursor 는 getifaddrs 목록의 원소다(free 전까지 유효).
            let entry = unsafe { &*cursor };
            cursor = entry.ifa_next;
            if entry.ifa_addr.is_null() {
                continue;
            }
            // SAFETY: ifa_addr 는 null 이 아닌 sockaddr 다.
            let address = unsafe { &*entry.ifa_addr };
            if c_int::from(address.sa_family) != libc::AF_INET {
                continue;
            }
            let mut host = [0 as c_char; libc::NI_MAXHOST as usize];
            // SAFETY: address 는 sa_len 바이트의 sockaddr, host 는 그만한 버퍼다.
            let status = unsafe {
                libc::getnameinfo(
                    entry.ifa_addr,
                    libc::socklen_t::from(address.sa_len),
                    host.as_mut_ptr(),
                    host.len() as libc::socklen_t,
                    std::ptr::null_mut(),
                    0,
                    libc::NI_NUMERICHOST,
                )
            };
            if status != 0 {
                continue;
            }
            // SAFETY: getnameinfo 성공은 NUL 로 끝난 문자열을 남긴다. ifa_name 도 C 문자열.
            let (name, address) = unsafe {
                (
                    CStr::from_ptr(entry.ifa_name)
                        .to_string_lossy()
                        .into_owned(),
                    CStr::from_ptr(host.as_ptr()).to_string_lossy().into_owned(),
                )
            };
            result.push(Ipv4Interface {
                name,
                flags: entry.ifa_flags,
                address,
            });
        }
        // SAFETY: 위 getifaddrs 가 만든 목록을 한 번 놓는다.
        unsafe { libc::freeifaddrs(list) };
        result
    }

    fn wake_mac_addresses(&self) -> Vec<String> {
        crate::pairing_qr::wake_macs_from_links(&link_addresses())
    }

    fn ifconfig_output(&self) -> Option<String> {
        let output = Command::new("/sbin/ifconfig")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        String::from_utf8(output.stdout).ok()
    }

    fn qr_matrix(&self, payload: &str) -> Option<QrMatrix> {
        autoreleasepool(|_| qr_matrix(payload))
    }
}

fn class(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

fn qr_matrix(payload: &str) -> Option<QrMatrix> {
    let filter_class = class(c"CIFilter")?;
    let image_class = class(c"CIImage")?;
    let color_class = class(c"CIColor")?;
    let context_class = class(c"CIContext")?;
    let data = NSData::with_bytes(payload.as_bytes());
    let filter_name = NSString::from_str("CIQRCodeGenerator");
    let message_key = NSString::from_str("inputMessage");
    let level_key = NSString::from_str("inputCorrectionLevel");
    let level = NSString::from_str("M");
    // SAFETY: 아래 메시지는 모두 CoreImage 공개 메서드이고 인자 타입이 선언과 같다.
    // 반환 객체는 autoreleasepool 안에서만 쓴다. 화소 버퍼는 bounds 크기 × 4 바이트다.
    unsafe {
        let filter: *mut AnyObject = msg_send![filter_class, filterWithName: &*filter_name];
        if filter.is_null() {
            return None;
        }
        let _: () = msg_send![filter, setValue: &*data, forKey: &*message_key];
        let _: () = msg_send![filter, setValue: &*level, forKey: &*level_key];
        let output: *mut AnyObject = msg_send![filter, outputImage];
        if output.is_null() {
            return None;
        }
        let extent: ObjcRect = msg_send![output, extent];
        // CGRect.integral.
        let x0 = extent.x.floor();
        let y0 = extent.y.floor();
        let x1 = (extent.x + extent.width).ceil();
        let y1 = (extent.y + extent.height).ceil();
        let bounds = ObjcRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let width = bounds.width as usize;
        let height = bounds.height as usize;
        if width == 0 || height == 0 {
            return None;
        }
        let white: *mut AnyObject = msg_send![color_class, whiteColor];
        let background: *mut AnyObject = msg_send![image_class, imageWithColor: white];
        let background: *mut AnyObject = msg_send![background, imageByCroppingToRect: bounds];
        let composed: *mut AnyObject = msg_send![output, imageByCompositingOverImage: background];
        let context: Option<Retained<AnyObject>> = msg_send![context_class, context];
        let context = context?;
        let row_bytes = width * 4;
        let mut pixels = vec![0u8; row_bytes * height];
        let color_space: *mut CgColorSpace = std::ptr::null_mut();
        let _: () = msg_send![
            &*context,
            render: composed,
            toBitmap: pixels.as_mut_ptr().cast::<c_void>(),
            rowBytes: row_bytes as isize,
            bounds: bounds,
            format: kCIFormatRGBA8,
            colorSpace: color_space
        ];
        let dark = pixels
            .chunks_exact(4)
            .map(|pixel| u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]) < 384)
            .collect();
        Some(QrMatrix {
            width,
            height,
            dark,
        })
    }
}
