//! dnssd C API 로 Bonjour 등록 — Swift `BonjourAdvertiser` 와 같은 호출 순서:
//! `DNSServiceRegister` → `DNSServiceSetDispatchQueue`(자체 직렬 큐, CFRunLoop 불필요) →
//! 내릴 때 `DNSServiceRefDeallocate`. 함수는 모두 libSystem 에 있어 링크 지정이 없다.
//!
//! 시험은 이 등록기를 부르지 않는다(실제 광고가 같은 LAN 에 보인다). 컴파일과 생성까지만
//! 확인한다.

use std::ffi::{CStr, CString, c_char, c_void};

use crate::bonjour::{Registration, RegistrationCallback, ServiceRegistrar};

type DnsServiceRef = *mut c_void;
type DispatchQueue = *mut c_void;

/// `kDNSServiceErr_NoError`.
const DNS_SERVICE_ERR_NO_ERROR: i32 = 0;

type RegisterReply = unsafe extern "C" fn(
    sd_ref: DnsServiceRef,
    flags: u32,
    error_code: i32,
    name: *const c_char,
    regtype: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
);

unsafe extern "C" {
    fn DNSServiceRegister(
        sd_ref: *mut DnsServiceRef,
        flags: u32,
        interface_index: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port_network_order: u16,
        txt_len: u16,
        txt_record: *const c_void,
        callback: Option<RegisterReply>,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceSetDispatchQueue(sd_ref: DnsServiceRef, queue: DispatchQueue) -> i32;
    fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
    fn dispatch_sync_f(
        queue: DispatchQueue,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    fn dispatch_release(object: *mut c_void);
}

/// [`ServiceRegistrar`] 의 macOS 구현.
#[derive(Debug, Default)]
pub struct DnsSdRegistrar;

impl DnsSdRegistrar {
    pub fn new() -> Self {
        Self
    }
}

struct DnsSdRegistration {
    service: DnsServiceRef,
    queue: DispatchQueue,
    context: *mut RegistrationCallback,
}

// SAFETY: 핸들은 dnssd·libdispatch 가 스레드 안전하게 다루고, 해제는 Drop 한 곳에서만
// 한다(콜백 context 는 해제 뒤에 놓는다).
unsafe impl Send for DnsSdRegistration {}

impl Registration for DnsSdRegistration {}

unsafe extern "C" fn deallocate_on_queue(service: *mut c_void) {
    // SAFETY: Drop 이 넘긴 살아 있는 DNSServiceRef 를 한 번 놓는다.
    unsafe { DNSServiceRefDeallocate(service) };
}

impl Drop for DnsSdRegistration {
    fn drop(&mut self) {
        // SAFETY: service·queue 는 register 가 만든 것이다. 콜백 큐에서 해제해 진행 중
        // 콜백과 겹치지 않게 하고(dispatch_sync_f 는 끝날 때까지 기다린다), 그 뒤에는
        // 콜백이 오지 않으므로 context 를 되찾아 놓는다.
        unsafe {
            dispatch_sync_f(self.queue, self.service, deallocate_on_queue);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.context));
        }
    }
}

unsafe extern "C" fn register_reply(
    _sd_ref: DnsServiceRef,
    _flags: u32,
    error_code: i32,
    name: *const c_char,
    _regtype: *const c_char,
    _domain: *const c_char,
    context: *mut c_void,
) {
    if context.is_null() {
        return;
    }
    // SAFETY: context 는 register 가 넘긴 Box<RegistrationCallback> 로, 등록을 내린 뒤에만
    // 해제된다. name 은 콜백 동안 유효한 C 문자열(또는 null)이다.
    let (callback, name) = unsafe {
        let callback = &*context.cast::<RegistrationCallback>();
        let name = (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned());
        (callback, name)
    };
    if error_code == DNS_SERVICE_ERR_NO_ERROR {
        callback(Ok(name.unwrap_or_default()));
    } else {
        callback(Err(format!(
            "bonjour registration failed with status {error_code}"
        )));
    }
}

impl ServiceRegistrar for DnsSdRegistrar {
    fn register(
        &self,
        service_name: &str,
        service_type: &str,
        port: u16,
        txt: &[u8],
        callback: RegistrationCallback,
    ) -> Result<Box<dyn Registration>, String> {
        let name = CString::new(service_name).map_err(|error| error.to_string())?;
        let regtype = CString::new(service_type).map_err(|error| error.to_string())?;
        let label = CString::new("beamlink.bonjour-advertiser").expect("no interior NUL");
        let txt_len = u16::try_from(txt.len()).map_err(|_| "TXT record too long".to_string())?;
        let context = Box::into_raw(Box::new(callback));
        let mut service: DnsServiceRef = std::ptr::null_mut();
        // SAFETY: 문자열·TXT 버퍼는 호출 동안 유효하다(dnssd 가 복사한다). context 는
        // 등록을 내릴 때까지 살아 있다.
        let status = unsafe {
            DNSServiceRegister(
                &mut service,
                0,
                0,
                name.as_ptr(),
                regtype.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                port.to_be(),
                txt_len,
                txt.as_ptr().cast(),
                Some(register_reply),
                context.cast(),
            )
        };
        if status != DNS_SERVICE_ERR_NO_ERROR || service.is_null() {
            // SAFETY: 등록이 만들어지지 않아 콜백이 오지 않는다.
            drop(unsafe { Box::from_raw(context) });
            return Err(format!("DNSServiceRegister failed with status {status}"));
        }
        // SAFETY: label 은 C 문자열, attr null = 직렬 큐.
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        // SAFETY: service 는 방금 만든 등록, queue 는 방금 만든 큐.
        let queue_status = unsafe { DNSServiceSetDispatchQueue(service, queue) };
        if queue_status != DNS_SERVICE_ERR_NO_ERROR {
            // SAFETY: 큐에 붙지 않아 콜백이 오지 않는다 — 바로 놓는다.
            unsafe {
                DNSServiceRefDeallocate(service);
                dispatch_release(queue);
                drop(Box::from_raw(context));
            }
            return Err(format!(
                "DNSServiceSetDispatchQueue failed with status {queue_status}"
            ));
        }
        Ok(Box::new(DnsSdRegistration {
            service,
            queue,
            context,
        }))
    }
}
