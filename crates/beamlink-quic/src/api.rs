//! `MsQuicOpenVersion(2)` 로 얻은 API 테이블의 얇은 래퍼.
//!
//! 테이블 슬롯은 열 때 한 번 검사하고, 이후 각 메서드는 해당 C 함수를 그대로
//! 부른다. 핸들 유효성은 호출자 책임이라 메서드는 `unsafe fn` 이다 — 공통
//! 계약: 넘기는 핸들은 msquic 이 돌려준 뒤 아직 Close 하지 않은 것이어야 하고,
//! 포인터 인자는 호출 동안(Send 계열은 SEND_COMPLETE 까지) 유효해야 한다.
#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void};

use crate::TransportError;
use crate::ffi::{
    ConnectionCallback, HQuic, ListenerCallback, MsQuicCloseFn, MsQuicOpenVersionFn,
    QUIC_API_VERSION_2, QuicAddr, QuicApiTable, QuicBuffer, QuicCredentialConfig,
    QuicRegistrationConfig, QuicSettings, QuicStatus, StreamCallback, status_failed, status_hex,
};
use crate::loader::Library;

/// 열린 msquic API 테이블. Drop 에서 `MsQuicClose` 를 부르므로, 이 값으로 연
/// 모든 registration 이 닫힌 뒤에 버려야 한다.
pub struct MsQuicApi {
    table: *const QuicApiTable,
    close: MsQuicCloseFn,
    _library: Library,
}

// SAFETY: msquic API 테이블은 프로세스 전역 읽기 전용 구조체이고, 그 함수들은
// 어느 스레드에서 불러도 된다(msquic 문서: API 는 스레드 안전). 테이블은
// MsQuicClose(Drop) 전까지 유효하다.
unsafe impl Send for MsQuicApi {}
// SAFETY: 위와 같음 — 공유 참조로는 테이블을 읽고 함수만 부른다.
unsafe impl Sync for MsQuicApi {}

macro_rules! slot {
    ($self:ident, $name:ident) => {
        $self
            .table()
            .$name
            .expect(concat!("validated slot ", stringify!($name)))
    };
}

impl MsQuicApi {
    fn table(&self) -> &QuicApiTable {
        // SAFETY: table 은 open 에서 null 아님과 필요한 슬롯을 확인했고
        // MsQuicClose(Drop) 전까지 msquic 이 유지한다.
        unsafe { &*self.table }
    }

    /// `MsQuicOpenVersion(2)` 로 테이블을 열고 이 crate 가 쓰는 슬롯을 검사한다.
    pub fn open(library: Library) -> Result<Self, TransportError> {
        let open_symbol = library.symbol("MsQuicOpenVersion")?;
        let close_symbol = library.symbol("MsQuicClose")?;
        // SAFETY: 두 심볼은 msquic.h 의 MsQuicOpenVersion·MsQuicClose 이고
        // 시그니처가 MsQuicOpenVersionFn·MsQuicCloseFn 과 같다.
        let (open_version, close) = unsafe {
            (
                std::mem::transmute::<*mut c_void, MsQuicOpenVersionFn>(open_symbol),
                std::mem::transmute::<*mut c_void, MsQuicCloseFn>(close_symbol),
            )
        };
        let mut raw: *const c_void = std::ptr::null();
        // SAFETY: raw 는 쓰기 가능한 지역 포인터 슬롯이다.
        let status = unsafe { open_version(QUIC_API_VERSION_2, &mut raw) };
        ensure(status, "MsQuicOpenVersion(2)")?;
        if raw.is_null() {
            return Err(TransportError::MsquicUnavailable(
                "MsQuicOpenVersion(2) returned a nil API table".to_string(),
            ));
        }
        let table = raw.cast::<QuicApiTable>();
        // SAFETY: raw 는 MsQuicOpenVersion(2) 가 돌려준 QUIC_API_TABLE 이다.
        let missing = unsafe { first_missing_slot(&*table) };
        if let Some(name) = missing {
            // SAFETY: 방금 연 테이블을 한 번 닫는다.
            unsafe { close(raw) };
            return Err(TransportError::MsquicUnavailable(format!(
                "libmsquic API table does not expose {name}"
            )));
        }
        Ok(Self {
            table,
            close,
            _library: library,
        })
    }

    pub unsafe fn set_callback_handler(
        &self,
        handle: HQuic,
        handler: *mut c_void,
        context: *mut c_void,
    ) {
        // SAFETY: 모듈 계약(핸들 유효).
        unsafe { slot!(self, set_callback_handler)(handle, handler, context) }
    }

    pub unsafe fn set_param(
        &self,
        handle: HQuic,
        param: u32,
        length: u32,
        buffer: *const c_void,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(핸들 유효, buffer 는 length 바이트 읽기 가능).
        unsafe { slot!(self, set_param)(handle, param, length, buffer) }
    }

    pub unsafe fn get_param(
        &self,
        handle: HQuic,
        param: u32,
        length: *mut u32,
        buffer: *mut c_void,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(핸들 유효, buffer 는 *length 바이트 쓰기 가능).
        unsafe { slot!(self, get_param)(handle, param, length, buffer) }
    }

    pub unsafe fn registration_open(
        &self,
        config: *const QuicRegistrationConfig,
        out: *mut HQuic,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(config 는 null 이거나 유효, out 은 쓰기 가능).
        unsafe { slot!(self, registration_open)(config, out) }
    }

    pub unsafe fn registration_close(&self, registration: HQuic) {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, registration_close)(registration) }
    }

    /// settings 크기는 항상 `size_of::<QuicSettings>()`(=C sizeof, 144) 다 —
    /// Swift 의 size(140)/stride(144) 혼동이 생길 자리가 없다.
    pub unsafe fn configuration_open(
        &self,
        registration: HQuic,
        alpn: &[QuicBuffer],
        settings: Option<&QuicSettings>,
        out: *mut HQuic,
    ) -> QuicStatus {
        let (settings_ptr, settings_size) = match settings {
            Some(settings) => (
                settings as *const QuicSettings,
                std::mem::size_of::<QuicSettings>() as u32,
            ),
            None => (std::ptr::null(), 0),
        };
        // SAFETY: 모듈 계약. alpn·settings 는 호출 동안 살아 있는 참조다.
        unsafe {
            slot!(self, configuration_open)(
                registration,
                alpn.as_ptr(),
                alpn.len() as u32,
                settings_ptr,
                settings_size,
                std::ptr::null_mut(),
                out,
            )
        }
    }

    pub unsafe fn configuration_close(&self, configuration: HQuic) {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, configuration_close)(configuration) }
    }

    pub unsafe fn configuration_load_credential(
        &self,
        configuration: HQuic,
        credential: *const QuicCredentialConfig,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(credential 과 그 안의 경로 문자열이 호출 동안 유효).
        unsafe { slot!(self, configuration_load_credential)(configuration, credential) }
    }

    pub unsafe fn listener_open(
        &self,
        registration: HQuic,
        handler: ListenerCallback,
        context: *mut c_void,
        out: *mut HQuic,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(context 는 리스너가 닫힐 때까지 유효해야 함).
        unsafe { slot!(self, listener_open)(registration, Some(handler), context, out) }
    }

    pub unsafe fn listener_close(&self, listener: HQuic) {
        // SAFETY: 모듈 계약. 리스너 콜백 안에서 부르면 안 된다.
        unsafe { slot!(self, listener_close)(listener) }
    }

    pub unsafe fn listener_start(
        &self,
        listener: HQuic,
        alpn: &[QuicBuffer],
        address: *const QuicAddr,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, listener_start)(listener, alpn.as_ptr(), alpn.len() as u32, address) }
    }

    pub unsafe fn connection_open(
        &self,
        registration: HQuic,
        handler: ConnectionCallback,
        context: *mut c_void,
        out: *mut HQuic,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, connection_open)(registration, Some(handler), context, out) }
    }

    /// 콜백이 다 빠질 때까지 막는다 — msquic 워커(콜백) 안에서는 SHUTDOWN_COMPLETE
    /// 처리 중 그 연결 자신에 대해서만 부른다.
    pub unsafe fn connection_close(&self, connection: HQuic) {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, connection_close)(connection) }
    }

    /// 종료를 시작만 한다(비차단). 콜백 안에서도 안전하다.
    pub unsafe fn connection_shutdown(&self, connection: HQuic, flags: u32, error_code: u64) {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, connection_shutdown)(connection, flags, error_code) }
    }

    pub unsafe fn connection_start(
        &self,
        connection: HQuic,
        configuration: HQuic,
        family: libc::sa_family_t,
        server_name: *const c_char,
        port: u16,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약(server_name 은 NUL 종료 문자열).
        unsafe {
            slot!(self, connection_start)(connection, configuration, family, server_name, port)
        }
    }

    pub unsafe fn connection_set_configuration(
        &self,
        connection: HQuic,
        configuration: HQuic,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, connection_set_configuration)(connection, configuration) }
    }

    pub unsafe fn stream_open(
        &self,
        connection: HQuic,
        flags: u32,
        handler: StreamCallback,
        context: *mut c_void,
        out: *mut HQuic,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, stream_open)(connection, flags, Some(handler), context, out) }
    }

    pub unsafe fn stream_close(&self, stream: HQuic) {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, stream_close)(stream) }
    }

    pub unsafe fn stream_start(&self, stream: HQuic, flags: u32) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, stream_start)(stream, flags) }
    }

    pub unsafe fn stream_shutdown(&self, stream: HQuic, flags: u32, error_code: u64) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, stream_shutdown)(stream, flags, error_code) }
    }

    /// `buffer` 와 그 바이트는 SEND_COMPLETE 까지 살아 있어야 한다.
    pub unsafe fn stream_send(
        &self,
        stream: HQuic,
        buffer: *const QuicBuffer,
        flags: u32,
        context: *mut c_void,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, stream_send)(stream, buffer, 1, flags, context) }
    }

    /// `buffer` 와 그 바이트는 datagram 최종 상태 알림까지 살아 있어야 한다.
    pub unsafe fn datagram_send(
        &self,
        connection: HQuic,
        buffer: *const QuicBuffer,
        flags: u32,
        context: *mut c_void,
    ) -> QuicStatus {
        // SAFETY: 모듈 계약.
        unsafe { slot!(self, datagram_send)(connection, buffer, 1, flags, context) }
    }
}

impl Drop for MsQuicApi {
    fn drop(&mut self) {
        // SAFETY: table 은 open 이 돌려준 것이고, 여기서 정확히 한 번 닫는다.
        unsafe { (self.close)(self.table.cast()) };
    }
}

/// Swift `ensure`: 실패 상태면 안내 문구를 붙인 `MsquicUnavailable`.
pub(crate) fn ensure(status: QuicStatus, operation: &str) -> Result<(), TransportError> {
    if status_failed(status) {
        Err(TransportError::MsquicUnavailable(format!(
            "{operation} failed with QUIC_STATUS {}; run scripts/check-msquic.sh and verify the \
             host certificate/key are valid",
            status_hex(status)
        )))
    } else {
        Ok(())
    }
}

fn first_missing_slot(table: &QuicApiTable) -> Option<&'static str> {
    let slots: [(&'static str, bool); 22] = [
        ("SetCallbackHandler", table.set_callback_handler.is_some()),
        ("SetParam", table.set_param.is_some()),
        ("GetParam", table.get_param.is_some()),
        ("RegistrationOpen", table.registration_open.is_some()),
        ("RegistrationClose", table.registration_close.is_some()),
        ("ConfigurationOpen", table.configuration_open.is_some()),
        ("ConfigurationClose", table.configuration_close.is_some()),
        (
            "ConfigurationLoadCredential",
            table.configuration_load_credential.is_some(),
        ),
        ("ListenerOpen", table.listener_open.is_some()),
        ("ListenerClose", table.listener_close.is_some()),
        ("ListenerStart", table.listener_start.is_some()),
        ("ConnectionOpen", table.connection_open.is_some()),
        ("ConnectionClose", table.connection_close.is_some()),
        ("ConnectionShutdown", table.connection_shutdown.is_some()),
        ("ConnectionStart", table.connection_start.is_some()),
        (
            "ConnectionSetConfiguration",
            table.connection_set_configuration.is_some(),
        ),
        ("StreamOpen", table.stream_open.is_some()),
        ("StreamClose", table.stream_close.is_some()),
        ("StreamStart", table.stream_start.is_some()),
        ("StreamShutdown", table.stream_shutdown.is_some()),
        ("StreamSend", table.stream_send.is_some()),
        ("DatagramSend", table.datagram_send.is_some()),
    ];
    slots
        .iter()
        .find(|(_, present)| !present)
        .map(|(name, _)| *name)
}
