//! 루프백 msquic 클라이언트 — 폰 역할. Swift `MsQuicLoopbackClient`(+ C shim)의 자리를
//! crate 의 수제 FFI(`ffi`·`api`·`loader`)로 대신한다. Swift 처럼 서버 인증서는
//! 검증하지 않는다(NO_CERTIFICATE_VALIDATION) — 127.0.0.1 스모크·시험 전용이다.
//!
//! 쓰는 곳: Host CLI `--real-quic-smoke`(beamlink-host, 디버그 빌드)와 각 crate 의
//! 루프백 시험(`tests/support`). 수신 바이트는 스트림별로 그대로 모은다 — 호출자가
//! 태그·프레임 바이트를 직접 확인한다.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use beamlink_protocol::{ControlCodec, ControlMessage};

use crate::ALPN;
use crate::api::MsQuicApi;
use crate::ffi::*;
use crate::loader::Library;

/// 기다리는 동작의 기본 상한.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// 서버가 연 스트림.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerStream {
    pub handle: usize,
    pub unidirectional: bool,
}

#[derive(Default)]
struct State {
    connected: bool,
    shutdown_by_peer: bool,
    shutdown_complete: bool,
    peer_streams: Vec<PeerStream>,
    received: HashMap<usize, Vec<u8>>,
    /// 받은 QUIC datagram(도착 순서, 바이트 그대로).
    datagrams: Vec<Vec<u8>>,
}

struct Inner {
    api: MsQuicApi,
    state: Mutex<State>,
    changed: Condvar,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, body: impl FnOnce(&mut State)) {
        body(&mut self.state());
        self.changed.notify_all();
    }
}

struct SendBuffer {
    buffer: QuicBuffer,
    _bytes: Vec<u8>,
}

/// 127.0.0.1 로 붙는 msquic 클라이언트 연결 하나.
pub struct LoopbackClient {
    inner: Box<Inner>,
    registration: HQuic,
    configuration: HQuic,
    connection: HQuic,
    closed: bool,
    timeout: Duration,
}

// SAFETY: 핸들은 msquic 이 스레드 안전하게 다루고, 상태는 Mutex 로 보호한다.
unsafe impl Send for LoopbackClient {}

impl LoopbackClient {
    /// `library` 의 msquic 으로 127.0.0.1:`port` 에 붙고 핸드셰이크를 기다린다.
    pub fn connect(library: &Path, port: u16) -> Result<Self, String> {
        Self::connect_with_alpn(library, port, ALPN)
    }

    pub fn connect_with_alpn(library: &Path, port: u16, alpn: &[u8]) -> Result<Self, String> {
        Self::connect_with(library, port, alpn, DEFAULT_TIMEOUT)
    }

    /// `timeout` 은 핸드셰이크와 이후 모든 대기에 쓴다.
    pub fn connect_with(
        library: &Path,
        port: u16,
        alpn: &[u8],
        timeout: Duration,
    ) -> Result<Self, String> {
        let library = Library::load(Some(library)).map_err(|error| error.to_string())?;
        let api = MsQuicApi::open(library).map_err(|error| error.to_string())?;
        let inner = Box::new(Inner {
            api,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
        });
        let mut client = Self {
            inner,
            registration: std::ptr::null_mut(),
            configuration: std::ptr::null_mut(),
            connection: std::ptr::null_mut(),
            closed: false,
            timeout,
        };
        client.open(port, alpn)?;
        if !client.wait(|state| state.connected || state.shutdown_complete)
            || !client.inner.state().connected
        {
            return Err("loopback client did not complete the TLS handshake".into());
        }
        Ok(client)
    }

    fn context(&self) -> *mut c_void {
        (&*self.inner as *const Inner).cast_mut().cast()
    }

    fn open(&mut self, port: u16, alpn: &[u8]) -> Result<(), String> {
        let api = &self.inner.api;
        let name = CString::new("BeamLinkLoopbackClient").expect("no interior NUL");
        let config = QuicRegistrationConfig {
            app_name: name.as_ptr(),
            execution_profile: QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME,
        };
        let check = |status: QuicStatus, what: &str| {
            if status_failed(status) {
                Err(format!("{what} failed: {}", status_hex(status)))
            } else {
                Ok(())
            }
        };
        // SAFETY: config 는 호출 동안 유효, out 은 self 의 필드.
        check(
            unsafe { api.registration_open(&config, &mut self.registration) },
            "RegistrationOpen",
        )?;

        // 서버가 여는 control·file·terminal(bidi)과 video(unidi)를 받을 수 있게.
        let settings = QuicSettings {
            // 1 << 19 = IsSet.PeerUnidiStreamCount(헤더 bitfield 순서).
            is_set_flags: is_set::DATAGRAM_RECEIVE_ENABLED
                | is_set::PEER_BIDI_STREAM_COUNT
                | (1 << 19),
            feature_flags: SETTINGS_FEATURE_DATAGRAM_RECEIVE_ENABLED,
            peer_bidi_stream_count: 8,
            peer_unidi_stream_count: 2,
            ..QuicSettings::default()
        };
        let alpn_buffer = [QuicBuffer {
            length: alpn.len() as u32,
            buffer: alpn.as_ptr().cast_mut(),
        }];
        // SAFETY: registration 은 방금 열었고, alpn·settings 는 호출 동안 유효.
        check(
            unsafe {
                api.configuration_open(
                    self.registration,
                    &alpn_buffer,
                    Some(&settings),
                    &mut self.configuration,
                )
            },
            "ConfigurationOpen",
        )?;
        let credential = QuicCredentialConfig {
            credential_type: QUIC_CREDENTIAL_TYPE_NONE,
            flags: QUIC_CREDENTIAL_FLAG_CLIENT | QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION,
            certificate: std::ptr::null_mut(),
            principal: std::ptr::null(),
            reserved: std::ptr::null_mut(),
            async_handler: std::ptr::null(),
            allowed_cipher_suites: 0,
            ca_certificate_file: std::ptr::null(),
        };
        // SAFETY: configuration 은 방금 열었다.
        check(
            unsafe { api.configuration_load_credential(self.configuration, &credential) },
            "ConfigurationLoadCredential",
        )?;
        let context = self.context();
        // SAFETY: context 는 Box 안 Inner 로, 연결이 닫힐 때까지(Drop) 살아 있다.
        check(
            unsafe {
                self.inner.api.connection_open(
                    self.registration,
                    client_connection_callback,
                    context,
                    &mut self.connection,
                )
            },
            "ConnectionOpen",
        )?;
        let host = CString::new("127.0.0.1").expect("no interior NUL");
        // SAFETY: 방금 연 연결·configuration, host 는 C 문자열.
        check(
            unsafe {
                self.inner.api.connection_start(
                    self.connection,
                    self.configuration,
                    libc::AF_INET as libc::sa_family_t,
                    host.as_ptr(),
                    port,
                )
            },
            "ConnectionStart",
        )
    }

    fn wait(&self, mut ready: impl FnMut(&State) -> bool) -> bool {
        let deadline = Instant::now() + self.timeout;
        let mut state = self.inner.state();
        while !ready(&state) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .inner
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    pub fn is_connected(&self) -> bool {
        let state = self.inner.state();
        state.connected && !state.shutdown_complete
    }

    /// 서버(또는 전송 계층)가 종료를 시작했는지.
    pub fn shutdown_by_peer(&self) -> bool {
        self.inner.state().shutdown_by_peer
    }

    /// 연결이 (서버 쪽 사유로) 끝날 때까지 기다린다.
    pub fn wait_for_shutdown(&self) -> bool {
        self.wait(|state| state.shutdown_complete)
    }

    pub fn peer_streams(&self) -> Vec<PeerStream> {
        self.inner.state().peer_streams.clone()
    }

    /// 서버가 연 스트림이 `count` 개 이상 될 때까지(상한 안에서).
    pub fn wait_for_peer_streams(&self, count: usize) -> Vec<PeerStream> {
        self.wait(|state| state.peer_streams.len() >= count);
        self.peer_streams()
    }

    /// 서버가 CONNECTED 에서 연 control 스트림(첫 번째 bidi).
    pub fn server_control_stream(&self) -> Option<usize> {
        self.wait(|state| {
            state
                .peer_streams
                .iter()
                .any(|stream| !stream.unidirectional)
        });
        self.peer_streams()
            .iter()
            .find(|stream| !stream.unidirectional)
            .map(|stream| stream.handle)
    }

    pub fn received(&self, stream: usize) -> Vec<u8> {
        self.inner
            .state()
            .received
            .get(&stream)
            .cloned()
            .unwrap_or_default()
    }

    pub fn wait_for_bytes(&self, stream: usize, count: usize) -> Vec<u8> {
        self.wait(|state| {
            state
                .received
                .get(&stream)
                .is_some_and(|bytes| bytes.len() >= count)
        });
        self.received(stream)
    }

    /// 스트림에 쌓인 바이트를 control 프레임으로 잘라 디코드한다(`count` 개까지
    /// 기다린 뒤 지금까지 온 것 전부).
    pub fn wait_for_control(
        &self,
        stream: usize,
        count: usize,
    ) -> Result<Vec<ControlMessage>, String> {
        self.wait(|state| {
            state
                .received
                .get(&stream)
                .is_some_and(|bytes| split_frames(bytes).len() >= count)
        });
        split_frames(&self.received(stream))
            .into_iter()
            .map(|frame| ControlCodec::decode(&frame).map_err(|error| error.to_string()))
            .collect()
    }

    /// datagram 이 `count` 개 이상 올 때까지 기다린 뒤 지금까지 받은 것 전부.
    pub fn wait_for_datagrams(&self, count: usize) -> Vec<Vec<u8>> {
        self.wait(|state| state.datagrams.len() >= count);
        self.inner.state().datagrams.clone()
    }

    /// 새 bidi 스트림을 열어 `bytes` 를 첫 송신으로 보낸다.
    pub fn open_stream_and_send(&self, bytes: &[u8]) -> Result<usize, String> {
        let mut stream: HQuic = std::ptr::null_mut();
        // SAFETY: 연결은 Drop 전까지 살아 있고 context 는 Inner.
        let status = unsafe {
            self.inner.api.stream_open(
                self.connection,
                QUIC_STREAM_OPEN_FLAG_NONE,
                client_stream_callback,
                self.context(),
                &mut stream,
            )
        };
        if status_failed(status) {
            return Err(format!("client StreamOpen {}", status_hex(status)));
        }
        // SAFETY: 방금 연 스트림.
        let status = unsafe {
            self.inner
                .api
                .stream_start(stream, QUIC_STREAM_START_FLAG_IMMEDIATE)
        };
        if status_failed(status) {
            return Err(format!("client StreamStart {}", status_hex(status)));
        }
        self.send(stream as usize, bytes)?;
        Ok(stream as usize)
    }

    pub fn send(&self, stream: usize, bytes: &[u8]) -> Result<(), String> {
        let mut send = Box::new(SendBuffer {
            buffer: QuicBuffer {
                length: 0,
                buffer: std::ptr::null_mut(),
            },
            _bytes: bytes.to_vec(),
        });
        send.buffer = QuicBuffer {
            length: send._bytes.len() as u32,
            buffer: send._bytes.as_mut_ptr(),
        };
        let raw = Box::into_raw(send);
        // SAFETY: stream 은 이 클라이언트가 연(또는 받은) 살아 있는 스트림, 버퍼는
        // SEND_COMPLETE 에서 해제할 때까지 힙에 있다.
        let status = unsafe {
            self.inner.api.stream_send(
                stream as HQuic,
                &(*raw).buffer,
                QUIC_SEND_FLAG_NONE,
                raw.cast(),
            )
        };
        if status_failed(status) {
            // SAFETY: 실패한 송신은 완료 이벤트가 없다.
            drop(unsafe { Box::from_raw(raw) });
            return Err(format!("client StreamSend {}", status_hex(status)));
        }
        Ok(())
    }

    pub fn send_control(&self, stream: usize, message: &ControlMessage) -> Result<(), String> {
        let bytes = ControlCodec::encode(message).map_err(|error| error.to_string())?;
        self.send(stream, &bytes)
    }

    /// 정상 종료(graceful) 후 핸들을 닫는다.
    pub fn close(mut self) {
        self.shutdown_and_close();
    }

    fn shutdown_and_close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let api = &self.inner.api;
        // SAFETY: 이 클라이언트가 연 핸들을 한 번씩 닫는다. ConnectionClose 는
        // 남은 콜백이 끝날 때까지 기다린다.
        unsafe {
            if !self.connection.is_null() {
                api.connection_shutdown(self.connection, QUIC_CONNECTION_SHUTDOWN_FLAG_NONE, 0);
                api.connection_close(self.connection);
            }
            if !self.configuration.is_null() {
                api.configuration_close(self.configuration);
            }
            if !self.registration.is_null() {
                api.registration_close(self.registration);
            }
        }
    }
}

impl Drop for LoopbackClient {
    fn drop(&mut self) {
        self.shutdown_and_close();
    }
}

/// 4B BE 길이 프리픽스 단위로 자른다(마지막 미완성 프레임은 버림).
pub fn split_frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut offset = 0;
    while bytes.len() >= offset + 4 {
        let mut prefix = [0u8; 4];
        prefix.copy_from_slice(&bytes[offset..offset + 4]);
        let length = u32::from_be_bytes(prefix) as usize;
        if bytes.len() < offset + 4 + length {
            break;
        }
        frames.push(bytes[offset..offset + 4 + length].to_vec());
        offset += 4 + length;
    }
    frames
}

unsafe extern "C" fn client_connection_callback(
    _connection: HQuic,
    context: *mut c_void,
    event: *mut QuicConnectionEvent,
) -> QuicStatus {
    // SAFETY: context 는 connection_open 에 넘긴 Inner, event 는 콜백 동안 유효.
    let (inner, event) = unsafe { (&*context.cast::<Inner>(), &*event) };
    match event.event_type {
        QUIC_CONNECTION_EVENT_CONNECTED => inner.update(|state| state.connected = true),
        QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let started = unsafe { event.payload.peer_stream_started };
            // SAFETY: 콜백으로 받은 스트림에 자기 콜백을 단다.
            unsafe {
                inner.api.set_callback_handler(
                    started.stream,
                    client_stream_callback as *mut c_void,
                    context,
                )
            };
            inner.update(|state| {
                state.peer_streams.push(PeerStream {
                    handle: started.stream as usize,
                    unidirectional: started.flags & QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL != 0,
                })
            });
        }
        QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER
        | QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT => {
            inner.update(|state| state.shutdown_by_peer = true)
        }
        QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE => {
            inner.update(|state| state.shutdown_complete = true)
        }
        QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED => {
            // SAFETY: 이벤트 종류에 맞는 변형. buffer 는 콜백 동안만 유효해 바로 복사한다.
            let bytes = unsafe {
                let received = event.payload.datagram_received;
                let buffer = &*received.buffer;
                std::slice::from_raw_parts(buffer.buffer, buffer.length as usize).to_vec()
            };
            inner.update(|state| state.datagrams.push(bytes));
        }
        _ => {}
    }
    QUIC_STATUS_SUCCESS
}

unsafe extern "C" fn client_stream_callback(
    stream: HQuic,
    context: *mut c_void,
    event: *mut QuicStreamEvent,
) -> QuicStatus {
    // SAFETY: 위와 같음.
    let (inner, event) = unsafe { (&*context.cast::<Inner>(), &*event) };
    match event.event_type {
        QUIC_STREAM_EVENT_RECEIVE => {
            // SAFETY: 이벤트 종류에 맞는 변형, 버퍼 배열은 콜백 동안 유효.
            let receive = unsafe { event.payload.receive };
            let mut bytes = Vec::new();
            for index in 0..receive.buffer_count as usize {
                // SAFETY: 위와 같음.
                let buffer = unsafe { *receive.buffers.add(index) };
                if !buffer.buffer.is_null() && buffer.length > 0 {
                    // SAFETY: 위와 같음.
                    bytes.extend_from_slice(unsafe {
                        std::slice::from_raw_parts(buffer.buffer, buffer.length as usize)
                    });
                }
            }
            inner.update(|state| {
                state
                    .received
                    .entry(stream as usize)
                    .or_default()
                    .extend(bytes)
            });
        }
        QUIC_STREAM_EVENT_SEND_COMPLETE => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let context = unsafe { event.payload.send_complete.client_context };
            if !context.is_null() {
                // SAFETY: send() 가 Box::into_raw 로 넘긴 버퍼를 한 번 되찾는다.
                drop(unsafe { Box::from_raw(context.cast::<SendBuffer>()) });
            }
        }
        QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE => {
            // SAFETY: 이벤트 종류에 맞는 변형.
            let flags = unsafe { event.payload.shutdown_complete.flags };
            if flags & STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS == 0 {
                // SAFETY: SHUTDOWN_COMPLETE 는 핸들을 닫아도 되는 시점이다.
                unsafe { inner.api.stream_close(stream) };
            }
        }
        _ => {}
    }
    QUIC_STATUS_SUCCESS
}
