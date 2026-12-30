//! 연결·스트림 세션 상태 기계. FFI 없는 순수 로직이다.
//!
//! Swift `MsQuicNativeServer` 가 NSLock 아래에서 다루던 상태를 옮긴 뒤, 연결 여러 개를
//! 동시에 받도록 넓혔다. 연결마다 [`ConnectionId`](단조 증가, 재사용 없음)를 붙이고
//! control·영상·파일·터미널 스트림 슬롯과 수신 버퍼를 연결별로 둔다. 핸들 타입 `H` 를
//! 제네릭으로 두어 msquic 없이 테스트한다 — 서버는 msquic 핸들 주소를, 테스트는 정수를
//! 넣는다. 메서드는 상태만 바꾸고, msquic 에 해야 할 일은 반환값으로 알린다.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::{self, Debug};
use std::hash::Hash;

use beamlink_protocol::{
    ControlCodec, ControlMessage, FILE_CHANNEL_TAG, FileChunk, PROTOCOL_VERSION,
    TERMINAL_CHANNEL_TAG,
};

use crate::TransportError;
use crate::diag::Diagnostics;
use crate::error::unavailable;
use crate::send::SendLedger;

/// control payload 상한 1 MiB.
pub(crate) const MAX_CONTROL_MESSAGE_BYTES: usize = 1024 * 1024;
/// Swift `maxFileFrameBytes` = headerSize + maxPayloadBytes. 길이 프리픽스
/// 값(자기 4바이트 제외)과 비교한다 — Swift 와 같은 판정.
pub(crate) const MAX_FILE_FRAME_BYTES: usize =
    FileChunk::HEADER_SIZE + FileChunk::MAX_PAYLOAD_BYTES;
/// 미완료 파일 송신 상한 8 (≈ 8 × 256 KiB). 연결마다 센다.
pub(crate) const MAX_PENDING_FILE_SENDS: usize = 8;
/// 인증된 연결 동시 상한. 넘는 연결의 인증은 거절된다.
pub const MAX_AUTHENTICATED_CONNECTIONS: usize = 8;
/// 인증 전(핸드셰이크 중 포함) 연결 동시 상한. 넘으면 새 연결을 수락하지 않는다.
pub const MAX_UNAUTHENTICATED_CONNECTIONS: usize = 4;
/// 기본 대상(업로드를 받는 연결)이 아닌 연결이 쌓아 둘 수 있는 업로드 청크 수.
/// 넘치는 청크는 버린다(≈ 16 × 256 KiB).
pub(crate) const MAX_QUEUED_FILE_CHUNKS_OFF_TARGET: usize = 16;

/// Host 가 받은 QUIC 연결 하나의 번호. 수락 순서대로 1부터 오르고 다시 쓰지 않는다 —
/// msquic 핸들(포인터)은 옛 연결이 닫힌 뒤 새 연결에 다시 쓰일 수 있어 대상 식별에 쓰지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionId(u64);

impl ConnectionId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ConnectionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// 폰이 연 bidi 스트림의 채널. 첫 바이트로 한 번 정하면 수명 내내 고정.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamChannel {
    Unknown,
    Control,
    File,
    Terminal,
}

/// 0x02 → file, 0x03 → terminal, 그 외 → control(첫 바이트는 4B BE
/// 길이의 상위 바이트라 1 MiB 상한 아래에서 늘 0x00).
pub(crate) fn classify_first_byte(first: u8) -> StreamChannel {
    match first {
        FILE_CHANNEL_TAG => StreamChannel::File,
        TERMINAL_CHANNEL_TAG => StreamChannel::Terminal,
        _ => StreamChannel::Control,
    }
}

/// START_COMPLETE 가 어느 스트림을 ready 로 만들었는지.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartCompleted {
    pub video: bool,
    pub file: bool,
    pub terminal: bool,
}

/// 수락 거절 사유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcceptRejection {
    /// 서버가 닫혔다.
    Closed,
    /// 인증 전 연결이 이미 상한이다.
    TooManyUnauthenticated,
    /// 전체 연결이 이미 상한이다.
    TooManyConnections,
}

impl AcceptRejection {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::TooManyUnauthenticated => "too_many_unauthenticated",
            Self::TooManyConnections => "too_many_connections",
        }
    }
}

/// SHUTDOWN_COMPLETE 로 지운 연결.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClosedConnection {
    pub id: ConnectionId,
    /// 아직 종료를 보고하지 않은 채택 연결이면 true(호출자가 한 번 보고한다).
    pub report: bool,
}

struct Connection<H> {
    handle: H,
    /// CONNECTED 를 받았다.
    ready: bool,
    /// Host 가 놓았다(DISCONNECT 수신·Host 주도 종료). 이후 송신 대상이 아니고 종료도 보고하지
    /// 않는다.
    released: bool,
    shutdown_reported: bool,
    authenticated: bool,
    pending_remote_address: Option<String>,
    /// 송신에 쓰는 control 스트림(Host 가 연 것이 우선).
    control_stream: Option<H>,
    control_streams: Vec<H>,
    /// 스트림별 재조립 버퍼 — 공유 버퍼는 옛 스트림 잔여가 새 스트림 길이
    /// 헤더를 오염시켰다(Swift 회귀).
    control_buffers: HashMap<H, Vec<u8>>,
    video_stream: Option<H>,
    video_ready: bool,
    file_buffers: HashMap<H, Vec<u8>>,
    inbound_file_chunks: VecDeque<FileChunk>,
    file_stream: Option<H>,
    file_ready: bool,
    terminal_stream: Option<H>,
    terminal_ready: bool,
    terminal_opening: bool,
    terminal_tagged: Option<H>,
    control_receive_error: Option<TransportError>,
    pending_version_mismatch: Option<u16>,
}

impl<H: Copy + Eq + Hash> Connection<H> {
    fn new(handle: H, remote_address: Option<String>) -> Self {
        Self {
            handle,
            ready: false,
            released: false,
            shutdown_reported: false,
            authenticated: false,
            pending_remote_address: remote_address,
            control_stream: None,
            control_streams: Vec::new(),
            control_buffers: HashMap::new(),
            video_stream: None,
            video_ready: false,
            file_buffers: HashMap::new(),
            inbound_file_chunks: VecDeque::new(),
            file_stream: None,
            file_ready: false,
            terminal_stream: None,
            terminal_ready: false,
            terminal_opening: false,
            terminal_tagged: None,
            control_receive_error: None,
            pending_version_mismatch: None,
        }
    }

    fn live(&self) -> bool {
        self.ready && !self.released
    }

    /// 스트림 범위 상태를 모두 버린다(연결 해제·종료).
    fn reset_streams(&mut self) {
        self.control_stream = None;
        self.control_streams.clear();
        self.control_buffers.clear();
        self.video_stream = None;
        self.video_ready = false;
        self.file_buffers.clear();
        self.inbound_file_chunks.clear();
        self.file_stream = None;
        self.file_ready = false;
        self.terminal_stream = None;
        self.terminal_ready = false;
        self.control_receive_error = None;
        self.pending_version_mismatch = None;
    }

    fn unregister_control_stream(&mut self, stream: H) {
        self.control_streams
            .retain(|candidate| *candidate != stream);
        self.control_buffers.remove(&stream);
        if self.control_stream == Some(stream) {
            self.control_stream = self.control_streams.first().copied();
        }
    }
}

pub(crate) struct SessionState<H> {
    next_id: u64,
    connections: BTreeMap<ConnectionId, Connection<H>>,
    by_handle: HashMap<H, ConnectionId>,
    /// 스트림 → 소속 연결. 스트림 콜백은 스트림 핸들만 받는다.
    stream_owner: HashMap<H, ConnectionId>,
    channels: HashMap<H, StreamChannel>,
    /// 받은 control(도착 순서, 연결 번호 포함).
    inbound_control: VecDeque<(ConnectionId, ControlMessage)>,
    /// 가장 최근에 CONNECTED 된 살아 있는 연결.
    latest: Option<ConnectionId>,
    /// Host 가 정한 주 연결(화면·파일·클립보드 대상). `primary_managed` 가 서면 기본 대상은
    /// 이것뿐이다 — 주 연결이 없으면 단일 연결 API 는 보낼 곳이 없다.
    primary: Option<ConnectionId>,
    primary_managed: bool,
    pub(crate) sends: SendLedger,
    pub(crate) sent_video_frames: u64,
    pub(crate) sent_audio_packets: u64,
    closed: bool,
}

impl<H> Default for SessionState<H> {
    fn default() -> Self {
        Self {
            next_id: 0,
            connections: BTreeMap::new(),
            by_handle: HashMap::new(),
            stream_owner: HashMap::new(),
            channels: HashMap::new(),
            inbound_control: VecDeque::new(),
            latest: None,
            primary: None,
            primary_managed: false,
            sends: SendLedger::default(),
            sent_video_frames: 0,
            sent_audio_packets: 0,
            closed: false,
        }
    }
}

fn not_established() -> TransportError {
    unavailable("connection is not established yet")
}

impl<H: Copy + Eq + Hash + Debug> SessionState<H> {
    fn live(&self, id: ConnectionId) -> Option<&Connection<H>> {
        self.connections
            .get(&id)
            .filter(|connection| connection.live())
    }

    fn live_mut(&mut self, id: ConnectionId) -> Option<&mut Connection<H>> {
        self.connections
            .get_mut(&id)
            .filter(|connection| connection.live())
    }

    /// 단일 연결 API 의 대상: Host 가 주 연결을 정했으면 그것, 아니면 가장 최근 연결.
    pub(crate) fn default_target(&self) -> Option<ConnectionId> {
        let target = if self.primary_managed {
            self.primary
        } else {
            self.latest
        };
        target.filter(|id| self.live(*id).is_some())
    }

    /// `None` 이면 기본 대상.
    pub(crate) fn resolve(&self, target: Option<ConnectionId>) -> Option<ConnectionId> {
        match target {
            Some(id) => self.live(id).map(|_| id),
            None => self.default_target(),
        }
    }

    /// 그 연결의 msquic 핸들(살아 있을 때만).
    pub(crate) fn handle_of(&self, id: ConnectionId) -> Option<H> {
        self.live(id).map(|connection| connection.handle)
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    #[cfg(test)]
    pub(crate) fn connection_count(&self) -> usize {
        self.connections.len()
    }

    // MARK: - 연결 채택

    /*
     * 변경 전 정책 - NEW_CONNECTION 이 오면 세션 상태를 모두 버리고 새 핸들을 채택했고, 이전 연결은
     *   돌려줘 shutdown 했다(연결은 늘 하나). 인증 전 연결도 인증된 연결을 밀어냈다.
     * 변경 후 정책 - 연결마다 새 번호로 따로 둔다. 기존 연결은 건드리지 않는다. 인증 전(핸드셰이크
     *   중 포함) 연결이 [`MAX_UNAUTHENTICATED_CONNECTIONS`] 이거나 전체가 인증 상한 + 미인증 상한이면
     *   새 연결을 거절한다.
     * 변경 이유 - 사용자 결정: Host 다중 연결(폰 + 다른 Mac), 미인증 접속이 기존 연결을 끊거나 대체하지
     *   못하게 하는 보안 보강, 동시 연결 자원 상한.
     * 영향 범위 - 모든 QUIC 수락. 혼자 붙은 폰은 전처럼 채택된다. 폰 재연결로 남은 옛 연결은 Host
     *   세션이 같은 기기 인증 때 닫는다.
     */
    /// NEW_CONNECTION: 새 연결을 등록한다.
    pub(crate) fn accept(
        &mut self,
        connection: H,
        remote_address: Option<String>,
    ) -> Result<ConnectionId, AcceptRejection> {
        if self.closed {
            return Err(AcceptRejection::Closed);
        }
        let unauthenticated = self
            .connections
            .values()
            .filter(|connection| !connection.authenticated)
            .count();
        if unauthenticated >= MAX_UNAUTHENTICATED_CONNECTIONS {
            return Err(AcceptRejection::TooManyUnauthenticated);
        }
        if self.connections.len() >= MAX_AUTHENTICATED_CONNECTIONS + MAX_UNAUTHENTICATED_CONNECTIONS
        {
            return Err(AcceptRejection::TooManyConnections);
        }
        self.next_id += 1;
        let id = ConnectionId(self.next_id);
        // 같은 핸들 값이 남아 있다면(닫힘 알림 전 재사용은 msquic 이 하지 않는다) 새 연결이 이긴다.
        self.by_handle.insert(connection, id);
        self.connections
            .insert(id, Connection::new(connection, remote_address));
        Ok(id)
    }

    /// CONNECTED: 그 연결을 채택한다. 처음이면 `Some((id, remote))`(원격 주소는 1회만).
    pub(crate) fn connection_ready(
        &mut self,
        connection: H,
    ) -> Option<(ConnectionId, Option<String>)> {
        let id = *self.by_handle.get(&connection)?;
        let state = self.connections.get_mut(&id)?;
        if state.released {
            return None;
        }
        state.ready = true;
        let remote = state.pending_remote_address.take();
        self.latest = Some(id);
        Some((id, remote))
    }

    pub(crate) fn connection_of(&self, connection: H) -> Option<ConnectionId> {
        self.by_handle.get(&connection).copied()
    }

    /// SHUTDOWN_INITIATED_*: 채택된 연결의 첫 종료 알림만 보고한다. Host 가 놓은 연결은 보고하지
    /// 않는다(Host 가 이미 정리했다).
    pub(crate) fn take_shutdown_report(&mut self, connection: H) -> Option<ConnectionId> {
        let id = *self.by_handle.get(&connection)?;
        let state = self.connections.get_mut(&id)?;
        if !state.ready || state.released || state.shutdown_reported {
            return None;
        }
        state.shutdown_reported = true;
        Some(id)
    }

    /// 버전 불일치처럼 Host 가 대신 보고하는 종료. 이미 보고했으면 `false`.
    pub(crate) fn mark_shutdown_reported(&mut self, id: ConnectionId) -> bool {
        match self.connections.get_mut(&id) {
            Some(state) if state.ready && !state.released && !state.shutdown_reported => {
                state.shutdown_reported = true;
                true
            }
            _ => false,
        }
    }

    /// 인증 표시. 인증 상한이면 `false`(호출자가 그 연결을 거절한다). 이미 인증이면 `true`.
    pub(crate) fn mark_authenticated(&mut self, id: ConnectionId) -> bool {
        let authenticated = self
            .connections
            .iter()
            .filter(|(other, connection)| **other != id && connection.authenticated)
            .count();
        let Some(state) = self.connections.get_mut(&id) else {
            return false;
        };
        if state.authenticated {
            return true;
        }
        if authenticated >= MAX_AUTHENTICATED_CONNECTIONS {
            return false;
        }
        state.authenticated = true;
        true
    }

    /// 주 연결을 정한다. 한 번이라도 부르면 그 뒤 기본 대상은 주 연결뿐이다.
    pub(crate) fn set_primary(&mut self, id: Option<ConnectionId>) {
        self.primary_managed = true;
        self.primary = id;
    }

    fn recompute_latest(&mut self) {
        self.latest = self
            .connections
            .iter()
            .rev()
            .find(|(_, connection)| connection.live())
            .map(|(id, _)| *id);
    }

    /// DISCONNECT 수신·Host 주도 종료: 그 연결의 스트림 상태를 버리고 핸들을 돌려준다(처음
    /// 한 번만). 호출자가 silent shutdown 한다(close 는 SHUTDOWN_COMPLETE 에서).
    pub(crate) fn release_connection(&mut self, id: ConnectionId) -> Option<H> {
        let state = self.connections.get_mut(&id)?;
        if state.released {
            return None;
        }
        state.released = true;
        state.reset_streams();
        let handle = state.handle;
        self.sends.forget_connection(id);
        if self.latest == Some(id) {
            self.recompute_latest();
        }
        Some(handle)
    }

    /// 연결 SHUTDOWN_COMPLETE: 그 연결과 스트림을 모두 지운다.
    pub(crate) fn connection_closed(&mut self, connection: H) -> Option<ClosedConnection> {
        let id = self.by_handle.remove(&connection)?;
        let state = self.connections.remove(&id)?;
        let owned: Vec<H> = self
            .stream_owner
            .iter()
            .filter(|(_, owner)| **owner == id)
            .map(|(stream, _)| *stream)
            .collect();
        for stream in owned {
            self.stream_owner.remove(&stream);
            self.channels.remove(&stream);
        }
        self.sends.forget_connection(id);
        if self.latest == Some(id) {
            self.recompute_latest();
        }
        if self.primary == Some(id) {
            self.primary = None;
        }
        Some(ClosedConnection {
            id,
            report: state.ready && !state.released && !state.shutdown_reported,
        })
    }

    /// 서버 종료: 이후 accept 를 거절하고 모든 연결 핸들을 돌려준다.
    pub(crate) fn close_all(&mut self) -> Vec<H> {
        self.closed = true;
        let mut handles = Vec::new();
        for state in self.connections.values_mut() {
            if !state.released {
                state.released = true;
                state.reset_streams();
                handles.push(state.handle);
            }
        }
        self.latest = None;
        handles
    }

    // MARK: - 스트림 등록·분류

    /// PEER_STREAM_STARTED: 첫 바이트 전까지는 unknown.
    pub(crate) fn register_peer_stream(&mut self, connection: H, stream: H) {
        let Some(id) = self.connection_of(connection) else {
            return;
        };
        self.stream_owner.insert(stream, id);
        self.channels.insert(stream, StreamChannel::Unknown);
    }

    #[cfg(test)]
    pub(crate) fn channel(&self, stream: H) -> Option<StreamChannel> {
        self.channels.get(&stream).copied()
    }

    pub(crate) fn register_control_stream(
        &mut self,
        id: ConnectionId,
        stream: H,
        prefer_for_send: bool,
    ) {
        let Some(state) = self.connections.get_mut(&id) else {
            return;
        };
        self.stream_owner.insert(stream, id);
        if !state.control_streams.contains(&stream) {
            state.control_streams.push(stream);
        }
        if prefer_for_send || state.control_stream.is_none() {
            state.control_stream = Some(stream);
        }
    }

    /// 스트림 SHUTDOWN_COMPLETE(Swift `closeStream` 의 상태 부분).
    pub(crate) fn stream_closed(&mut self, stream: H) {
        self.channels.remove(&stream);
        let Some(id) = self.stream_owner.remove(&stream) else {
            return;
        };
        let Some(state) = self.connections.get_mut(&id) else {
            return;
        };
        state.unregister_control_stream(stream);
        if state.video_stream == Some(stream) {
            state.video_stream = None;
            state.video_ready = false;
        }
        if state.file_stream == Some(stream) {
            state.file_stream = None;
            state.file_ready = false;
            self.sends.forget_file_sends(id);
        }
        if state.terminal_stream == Some(stream) {
            state.terminal_stream = None;
            state.terminal_ready = false;
        }
        state.file_buffers.remove(&stream);
    }

    /// START_COMPLETE. 비동기 시작이 실패했으면(`succeeded == false`) ready 로
    /// 만들지 않는다 — 뒤따르는 SHUTDOWN_COMPLETE 가 핸들을 정리한다.
    pub(crate) fn stream_start_completed(&mut self, stream: H, succeeded: bool) -> StartCompleted {
        let Some(state) = self
            .stream_owner
            .get(&stream)
            .and_then(|id| self.connections.get_mut(id))
        else {
            return StartCompleted::default();
        };
        let completed = StartCompleted {
            video: state.video_stream == Some(stream),
            file: state.file_stream == Some(stream),
            terminal: state.terminal_stream == Some(stream),
        };
        if !succeeded {
            return StartCompleted::default();
        }
        if completed.video {
            state.video_ready = true;
        }
        if completed.file {
            state.file_ready = true;
        }
        if completed.terminal {
            state.terminal_ready = true;
        }
        completed
    }

    // MARK: - 수신

    /// RECEIVE 바이트를 분류·재조립한다. 실패하면 오류를 그 연결에 기록하고
    /// (다음 [`Self::take_control`] 에서 1회 던짐) 그 연결의 control 버퍼를 비운다.
    pub(crate) fn receive(
        &mut self,
        stream: H,
        bytes: &[u8],
        diagnostics: &Diagnostics,
    ) -> Result<(), TransportError> {
        let Some(id) = self.stream_owner.get(&stream).copied() else {
            // 소속을 모르는 스트림(정리 뒤 늦은 RECEIVE)은 버린다.
            return Ok(());
        };
        let result = self.route(id, stream, bytes, diagnostics);
        if let Err(error) = &result
            && let Some(state) = self.connections.get_mut(&id)
        {
            state.control_receive_error = Some(error.clone());
            state.control_buffers.clear();
        }
        result
    }

    fn route(
        &mut self,
        id: ConnectionId,
        stream: H,
        bytes: &[u8],
        diagnostics: &Diagnostics,
    ) -> Result<(), TransportError> {
        let Some(&first) = bytes.first() else {
            return Ok(());
        };
        match self
            .channels
            .get(&stream)
            .copied()
            .unwrap_or(StreamChannel::Unknown)
        {
            StreamChannel::Unknown => {
                // 임시 진단(Swift 와 같음): 분류마다 한 줄.
                diagnostics.always(&format!(
                    "{{\"event\":\"beamlink_msquic_stream_classified\",\"first_byte\":\"0x{first:02x}\",\"bytes\":\"{}\"}}",
                    bytes.len()
                ));
                let channel = classify_first_byte(first);
                self.channels.insert(stream, channel);
                match channel {
                    StreamChannel::File => self.append_file_bytes(id, stream, &bytes[1..]),
                    // Host 는 터미널 프레임을 받지 않는다 — 안전하게 버린다.
                    StreamChannel::Terminal | StreamChannel::Unknown => Ok(()),
                    StreamChannel::Control => {
                        self.register_control_stream(id, stream, false);
                        self.append_control_bytes(id, stream, bytes, diagnostics)
                    }
                }
            }
            StreamChannel::Control => self.append_control_bytes(id, stream, bytes, diagnostics),
            StreamChannel::File => self.append_file_bytes(id, stream, bytes),
            StreamChannel::Terminal => Ok(()),
        }
    }

    fn append_control_bytes(
        &mut self,
        id: ConnectionId,
        stream: H,
        bytes: &[u8],
        diagnostics: &Diagnostics,
    ) -> Result<(), TransportError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let Some(state) = self.connections.get_mut(&id) else {
            return Ok(());
        };
        let mut buffer = state.control_buffers.remove(&stream).unwrap_or_default();
        buffer.extend_from_slice(bytes);
        let result = self.drain_control_frames(id, &mut buffer, diagnostics);
        if let Some(state) = self.connections.get_mut(&id) {
            state.control_buffers.insert(stream, buffer);
        }
        result
    }

    fn drain_control_frames(
        &mut self,
        id: ConnectionId,
        buffer: &mut Vec<u8>,
        diagnostics: &Diagnostics,
    ) -> Result<(), TransportError> {
        let mut consumed = 0;
        let result = loop {
            let rest = &buffer[consumed..];
            let Some(payload_length) = read_length(rest) else {
                break Ok(());
            };
            if payload_length > MAX_CONTROL_MESSAGE_BYTES {
                buffer.clear();
                return Err(unavailable(format!(
                    "control message exceeds {MAX_CONTROL_MESSAGE_BYTES} bytes"
                )));
            }
            let frame_length = 4 + payload_length;
            if rest.len() < frame_length {
                break Ok(());
            }
            let frame = &rest[..frame_length];
            // strict decode 전 버전 pre-check: 다른 버전 프레임은 드롭하고
            // 상대 버전을 기록한다(폴 루프가 응답·정리).
            if let Some(peeked) = ControlCodec::peek_protocol_version(frame)
                && peeked != PROTOCOL_VERSION
            {
                diagnostics.always(&format!(
                    "{{\"event\":\"beamlink_msquic_control_frame_dropped\",\"peeked_version\":\"{peeked}\"}}"
                ));
                if let Some(state) = self.connections.get_mut(&id)
                    && state.pending_version_mismatch.is_none()
                {
                    state.pending_version_mismatch = Some(peeked);
                }
                consumed += frame_length;
                continue;
            }
            match ControlCodec::decode(frame) {
                Ok(message) => {
                    diagnostics.verbose(
                        "beamlink_msquic_control_decoded",
                        &[
                            ("type", message.message_type.as_str().to_string()),
                            ("bytes", frame_length.to_string()),
                        ],
                    );
                    self.inbound_control.push_back((id, message));
                    consumed += frame_length;
                }
                Err(error) => break Err(TransportError::Protocol(error)),
            }
        };
        buffer.drain(..consumed);
        result
    }

    fn append_file_bytes(
        &mut self,
        id: ConnectionId,
        stream: H,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let on_target = self.default_target() == Some(id);
        let Some(state) = self.connections.get_mut(&id) else {
            return Ok(());
        };
        let mut buffer = state.file_buffers.remove(&stream).unwrap_or_default();
        buffer.extend_from_slice(bytes);
        let mut consumed = 0;
        let result = loop {
            let rest = &buffer[consumed..];
            let Some(payload_length) = read_length(rest) else {
                break Ok(());
            };
            if payload_length > MAX_FILE_FRAME_BYTES {
                break Err(unavailable(format!(
                    "file chunk frame exceeds {MAX_FILE_FRAME_BYTES} bytes"
                )));
            }
            let frame_length = 4 + payload_length;
            if rest.len() < frame_length {
                break Ok(());
            }
            match FileChunk::decode(&rest[..frame_length]) {
                Ok(chunk) => {
                    // 업로드를 받는 연결(기본 대상)이 아니면 쌓는 양을 묶는다 — 인증 전 연결이
                    // 파일 스트림으로 Host 메모리를 채우지 못하게.
                    if on_target
                        || state.inbound_file_chunks.len() < MAX_QUEUED_FILE_CHUNKS_OFF_TARGET
                    {
                        state.inbound_file_chunks.push_back(chunk);
                    }
                    consumed += frame_length;
                }
                Err(error) => break Err(TransportError::Protocol(error)),
            }
        };
        if result.is_ok() {
            buffer.drain(..consumed);
            state.file_buffers.insert(stream, buffer);
        }
        // 실패하면 그 스트림의 파일 버퍼를 버린다(Swift 는 디코드 실패 프레임을
        // 버퍼에 남겨 다음 수신마다 같은 오류를 냈다 — 계약 밖 결함이라 고침).
        result
    }

    /// Swift `receiveControl`: 기록된 수신 오류를 1회 던지고 지운다. 없으면 도착 순서대로
    /// 다음 메시지와 그 연결.
    pub(crate) fn take_control(
        &mut self,
    ) -> Result<Option<(ConnectionId, ControlMessage)>, TransportError> {
        for state in self.connections.values_mut() {
            if let Some(error) = state.control_receive_error.take() {
                return Err(error);
            }
        }
        Ok(self.inbound_control.pop_front())
    }

    pub(crate) fn take_file_chunk(&mut self, id: ConnectionId) -> Option<FileChunk> {
        self.connections
            .get_mut(&id)?
            .inbound_file_chunks
            .pop_front()
    }

    /// 연결에 기록된 상대 버전을 1회 소비한다(연결 번호순 첫 것).
    pub(crate) fn take_version_mismatch(&mut self) -> Option<(ConnectionId, u16)> {
        self.connections.iter_mut().find_map(|(id, state)| {
            state
                .pending_version_mismatch
                .take()
                .map(|version| (*id, version))
        })
    }

    // MARK: - control 송신

    /// 기록된 수신 오류가 있으면 그것을(소비하지 않고), 아니면 송신 스트림.
    pub(crate) fn control_send_target(
        &self,
        id: ConnectionId,
    ) -> Result<Option<H>, TransportError> {
        let Some(state) = self.live(id) else {
            return Ok(None);
        };
        if let Some(error) = &state.control_receive_error {
            return Err(error.clone());
        }
        Ok(state.control_stream)
    }

    pub(crate) fn control_stream(&self, id: ConnectionId) -> Option<H> {
        self.live(id)?.control_stream
    }

    // MARK: - video

    /// 이미 있으면 `Ok(None)`(재개설 안 함), 아니면 연결 핸들.
    pub(crate) fn video_open_target(&self, id: ConnectionId) -> Result<Option<H>, TransportError> {
        let state = self.live(id).ok_or_else(not_established)?;
        if state.video_stream.is_some() {
            return Ok(None);
        }
        Ok(Some(state.handle))
    }

    /// StreamStart **전에** 채택한다(파일 스트림과 같은 이유 — Swift 는 시작 뒤에
    /// 채택해, START_COMPLETE 가 먼저 오면 ready 를 놓칠 수 있었다).
    pub(crate) fn adopt_video_stream(&mut self, id: ConnectionId, stream: H, ready: bool) {
        let Some(state) = self.live_mut(id) else {
            return;
        };
        state.video_stream = Some(stream);
        state.video_ready = ready;
        self.stream_owner.insert(stream, id);
    }

    pub(crate) fn video_start_failed(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.video_stream == Some(stream)
        {
            state.video_stream = None;
            state.video_ready = false;
        }
        self.stream_owner.remove(&stream);
    }

    /// 동기 성공(PENDING 아님)이면 START_COMPLETE 가 오지 않는다.
    pub(crate) fn video_started_synchronously(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.video_stream == Some(stream)
        {
            state.video_ready = true;
        }
    }

    /// START_COMPLETE 전 송신 금지(INVALID_STATE 로 첫 프레임 유실 회귀).
    pub(crate) fn video_send_target(&self, id: ConnectionId) -> Result<H, TransportError> {
        match self.live(id) {
            Some(Connection {
                video_stream: Some(stream),
                video_ready: true,
                ..
            }) => Ok(*stream),
            _ => Err(unavailable("video stream is not ready yet")),
        }
    }

    // MARK: - file

    pub(crate) fn file_open_target(&self, id: ConnectionId) -> Result<H, TransportError> {
        self.handle_of(id).ok_or_else(not_established)
    }

    /// StreamStart **전에** 채택한다 — START_COMPLETE 가 워커에서 바로 올 수 있다.
    pub(crate) fn adopt_file_stream(&mut self, id: ConnectionId, stream: H) {
        let Some(state) = self.live_mut(id) else {
            return;
        };
        state.file_stream = Some(stream);
        state.file_ready = false;
        self.stream_owner.insert(stream, id);
    }

    pub(crate) fn file_start_failed(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.file_stream == Some(stream)
        {
            state.file_stream = None;
        }
        self.stream_owner.remove(&stream);
    }

    /// 동기 성공(PENDING 아님)이면 START_COMPLETE 가 오지 않는다.
    pub(crate) fn file_started_synchronously(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.file_stream == Some(stream)
        {
            state.file_ready = true;
        }
    }

    pub(crate) fn file_tag_target(&self, id: ConnectionId) -> Result<H, TransportError> {
        self.live(id)
            .and_then(|state| state.file_stream)
            .ok_or_else(|| unavailable("file stream is not open"))
    }

    /// 송신 슬롯: ready 가 아니면 오류, 미완료 < 8 이면 스트림, 아니면 `None`(대기).
    pub(crate) fn file_send_slot(&self, id: ConnectionId) -> Result<Option<H>, TransportError> {
        match self.live(id) {
            Some(Connection {
                file_stream: Some(stream),
                file_ready: true,
                ..
            }) => {
                Ok((self.sends.pending_file_sends(id) < MAX_PENDING_FILE_SENDS).then_some(*stream))
            }
            _ => Err(unavailable("file stream is not ready yet")),
        }
    }

    pub(crate) fn is_file_stream_ready(&self, id: ConnectionId) -> bool {
        self.live(id).is_some_and(|state| state.file_ready)
    }

    /// 취소: 핸들을 떼고 파일 송신 계수를 비운다. 호출자가 abort(0x6) 한다.
    pub(crate) fn take_file_stream(&mut self, id: ConnectionId) -> Option<H> {
        let state = self.connections.get_mut(&id)?;
        let stream = state.file_stream.take();
        state.file_ready = false;
        self.sends.forget_file_sends(id);
        stream
    }

    // MARK: - terminal

    /// 개설 가드: 이미 있거나 여는 중이면 `Ok(None)`. 성공하면 opening 이 켜지고
    /// 호출자는 끝에 [`Self::end_terminal_open`] 을 부른다.
    pub(crate) fn begin_terminal_open(
        &mut self,
        id: ConnectionId,
    ) -> Result<Option<H>, TransportError> {
        let state = self.live_mut(id).ok_or_else(not_established)?;
        if state.terminal_stream.is_some() || state.terminal_opening {
            return Ok(None);
        }
        state.terminal_opening = true;
        Ok(Some(state.handle))
    }

    pub(crate) fn end_terminal_open(&mut self, id: ConnectionId) {
        if let Some(state) = self.connections.get_mut(&id) {
            state.terminal_opening = false;
        }
    }

    pub(crate) fn adopt_terminal_stream(&mut self, id: ConnectionId, stream: H) {
        let Some(state) = self.connections.get_mut(&id) else {
            return;
        };
        state.terminal_stream = Some(stream);
        state.terminal_ready = false;
        state.terminal_tagged = None;
        self.stream_owner.insert(stream, id);
        self.sends.reset_terminal_bytes(id);
    }

    pub(crate) fn terminal_start_failed(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.terminal_stream == Some(stream)
        {
            state.terminal_stream = None;
        }
        self.stream_owner.remove(&stream);
    }

    pub(crate) fn terminal_started_synchronously(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id)
            && state.terminal_stream == Some(stream)
        {
            state.terminal_ready = true;
        }
    }

    /// 태그 대상: 이미 태그된 스트림이면 `Ok(None)`(no-op).
    pub(crate) fn terminal_tag_target(
        &self,
        id: ConnectionId,
    ) -> Result<Option<H>, TransportError> {
        let state = self
            .live(id)
            .ok_or_else(|| unavailable("terminal stream is not open"))?;
        let stream = state
            .terminal_stream
            .ok_or_else(|| unavailable("terminal stream is not open"))?;
        Ok((state.terminal_tagged != Some(stream)).then_some(stream))
    }

    pub(crate) fn mark_terminal_tagged(&mut self, id: ConnectionId, stream: H) {
        if let Some(state) = self.connections.get_mut(&id) {
            state.terminal_tagged = Some(stream);
        }
    }

    /// 프레임 송신은 ready + 태그 완료 전제.
    pub(crate) fn terminal_frame_target(&self, id: ConnectionId) -> Result<H, TransportError> {
        match self.live(id) {
            Some(state) => match state.terminal_stream {
                Some(stream) if state.terminal_ready && state.terminal_tagged == Some(stream) => {
                    Ok(stream)
                }
                _ => Err(unavailable("terminal stream is not ready yet")),
            },
            None => Err(unavailable("terminal stream is not ready yet")),
        }
    }

    pub(crate) fn is_terminal_stream_ready(&self, id: ConnectionId) -> bool {
        self.live(id).is_some_and(|state| state.terminal_ready)
    }

    pub(crate) fn take_terminal_stream(&mut self, id: ConnectionId) -> Option<H> {
        let state = self.connections.get_mut(&id)?;
        state.terminal_ready = false;
        state.terminal_stream.take()
    }
}

fn read_length(bytes: &[u8]) -> Option<usize> {
    let header: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(u32::from_be_bytes(header) as usize)
}

#[cfg(test)]
mod tests {
    use beamlink_protocol::{ControlMessageType as T, FileChunkFlags, ProtocolError, Uuid};

    use super::*;
    use crate::diag::capture;
    use crate::send::SendKind;

    type State = SessionState<u32>;

    const FIRST: ConnectionId = ConnectionId(1);
    const SECOND: ConnectionId = ConnectionId(2);

    fn quiet() -> Diagnostics {
        let (sink, _) = capture::sink();
        Diagnostics::new(false, Some(sink))
    }

    fn ping(sequence: u64) -> Vec<u8> {
        ControlCodec::encode(&ControlMessage {
            sequence: Some(sequence),
            timestamp_us: Some(1),
            ..ControlMessage::new(T::Ping)
        })
        .unwrap()
    }

    fn framed(json: &str) -> Vec<u8> {
        let mut data = (json.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(json.as_bytes());
        data
    }

    /// 연결 `handle` 을 받아 채택하고 그 번호를 돌려준다.
    fn adopt(state: &mut State, handle: u32) -> ConnectionId {
        let id = state
            .accept(handle, Some("10.0.0.2:5000".into()))
            .expect("accepted");
        assert_eq!(
            state.connection_ready(handle),
            Some((id, Some("10.0.0.2:5000".into())))
        );
        id
    }

    fn connected(handle: u32) -> State {
        let mut state = State::default();
        adopt(&mut state, handle);
        state
    }

    /// 시험 스트림을 연결 `handle` 에 붙인다.
    fn peer_stream(state: &mut State, handle: u32, stream: u32) {
        state.register_peer_stream(handle, stream);
    }

    fn sequence(
        taken: Result<Option<(ConnectionId, ControlMessage)>, TransportError>,
    ) -> Option<u64> {
        taken.unwrap().and_then(|(_, message)| message.sequence)
    }

    // MARK: 분류기

    #[test]
    fn classifier_maps_tags_and_defaults_to_control() {
        assert_eq!(classify_first_byte(0x02), StreamChannel::File);
        assert_eq!(classify_first_byte(0x03), StreamChannel::Terminal);
        assert_eq!(classify_first_byte(0x00), StreamChannel::Control);
        assert_eq!(classify_first_byte(0x01), StreamChannel::Control);
        assert_eq!(classify_first_byte(0xff), StreamChannel::Control);
    }

    #[test]
    fn classification_is_sticky_and_logged_once() {
        let (sink, lines) = capture::sink();
        let diagnostics = Diagnostics::new(false, Some(sink));
        let mut state = connected(1);
        peer_stream(&mut state, 1, 10);
        // 0x03 으로 시작한 스트림은 이후 0x00 바이트가 와도 terminal 이다.
        state.receive(10, &[0x03, 0xaa], &diagnostics).unwrap();
        state.receive(10, &ping(1), &diagnostics).unwrap();
        assert_eq!(state.channel(10), Some(StreamChannel::Terminal));
        assert_eq!(state.take_control().unwrap(), None);
        assert_eq!(
            lines.lock().unwrap().as_slice(),
            [r#"{"event":"beamlink_msquic_stream_classified","first_byte":"0x03","bytes":"2"}"#]
        );
    }

    #[test]
    fn control_classification_keeps_first_byte_and_registers_stream() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 10);
        state.receive(10, &ping(7), &diagnostics).unwrap();
        assert_eq!(state.channel(10), Some(StreamChannel::Control));
        let (from, message) = state.take_control().unwrap().unwrap();
        assert_eq!((from, message.sequence), (FIRST, Some(7)));
        // Host 가 연 스트림이 없으니 폰 스트림이 송신 대상이 된다.
        assert_eq!(state.control_send_target(FIRST).unwrap(), Some(10));
    }

    #[test]
    fn file_tag_is_consumed_then_chunks_reassemble() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 11);
        let chunk = FileChunk {
            transfer_id: Uuid::from_u128(5),
            offset: 0,
            total_length: 3,
            flags: FileChunkFlags::END_OF_FILE,
            payload: vec![1, 2, 3],
        };
        let mut bytes = vec![FILE_CHANNEL_TAG];
        bytes.extend(chunk.encode());
        let (head, tail) = bytes.split_at(10);
        state.receive(11, head, &diagnostics).unwrap();
        assert_eq!(state.take_file_chunk(FIRST), None);
        state.receive(11, tail, &diagnostics).unwrap();
        assert_eq!(state.channel(11), Some(StreamChannel::File));
        assert_eq!(state.take_file_chunk(FIRST), Some(chunk));
    }

    #[test]
    fn unknown_stream_bytes_are_dropped() {
        let diagnostics = quiet();
        let mut state = connected(1);
        state.receive(99, &ping(1), &diagnostics).unwrap();
        assert_eq!(state.take_control().unwrap(), None);
    }

    // MARK: framer

    #[test]
    fn truncated_frame_waits_for_the_rest() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let frame = ping(1);
        for byte in &frame[..frame.len() - 1] {
            state
                .receive(20, std::slice::from_ref(byte), &diagnostics)
                .unwrap();
            assert_eq!(state.take_control().unwrap(), None);
        }
        state
            .receive(20, &frame[frame.len() - 1..], &diagnostics)
            .unwrap();
        assert_eq!(sequence(state.take_control()), Some(1));
    }

    #[test]
    fn several_frames_in_one_receive_all_decode() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let mut bytes = ping(1);
        bytes.extend(ping(2));
        bytes.extend(&ping(3)[..5]);
        state.receive(20, &bytes, &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(1));
        assert_eq!(sequence(state.take_control()), Some(2));
        assert_eq!(state.take_control().unwrap(), None);
        state.receive(20, &ping(3)[5..], &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(3));
    }

    #[test]
    fn oversized_length_clears_buffer_and_errors_once() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let header = ((MAX_CONTROL_MESSAGE_BYTES + 1) as u32).to_be_bytes();
        let error = state.receive(20, &header, &diagnostics).unwrap_err();
        assert_eq!(
            error,
            TransportError::MsquicUnavailable("control message exceeds 1048576 bytes".into())
        );
        // 송신은 오류를 보는 동안 실패하고, 수신이 1회 소비하면 회복한다.
        assert_eq!(state.control_send_target(FIRST), Err(error.clone()));
        assert_eq!(state.take_control(), Err(error));
        assert_eq!(state.take_control(), Ok(None));
        assert!(state.control_send_target(FIRST).is_ok());
        // 버퍼는 비워져 다음 정상 프레임이 그대로 읽힌다.
        state.receive(20, &ping(9), &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(9));
    }

    #[test]
    fn exactly_one_mebibyte_is_not_oversized() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let header = (MAX_CONTROL_MESSAGE_BYTES as u32).to_be_bytes();
        state.receive(20, &header, &diagnostics).unwrap();
        assert_eq!(state.take_control(), Ok(None));
    }

    #[test]
    fn streams_do_not_contaminate_each_other() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        peer_stream(&mut state, 1, 21);
        let first = ping(1);
        let second = ping(2);
        // 스트림 20 에 반쪽 프레임을 남겨도 스트림 21 의 프레임은 온전히 읽힌다.
        state.receive(20, &first[..6], &diagnostics).unwrap();
        state.receive(21, &second, &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(2));
        state.receive(20, &first[6..], &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(1));
    }

    #[test]
    fn decode_error_is_reported_once_and_clears_control_buffers() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        peer_stream(&mut state, 1, 21);
        state.receive(21, &ping(5)[..6], &diagnostics).unwrap();
        let bad = framed(r#"{"type":"PING","protocol_version":3,"sequence":"x"}"#);
        let error = state.receive(20, &bad, &diagnostics).unwrap_err();
        assert!(matches!(error, TransportError::Protocol(_)), "{error:?}");
        assert_eq!(state.take_control(), Err(error));
        assert_eq!(state.take_control(), Ok(None));
        // 같은 연결 다른 스트림의 잔여도 함께 버려졌다(Swift setControlReceiveError).
        state.receive(21, &ping(6), &diagnostics).unwrap();
        assert_eq!(sequence(state.take_control()), Some(6));
    }

    #[test]
    fn frames_decoded_before_an_error_are_kept() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let mut bytes = ping(1);
        bytes.extend(framed("{}"));
        assert!(state.receive(20, &bytes, &diagnostics).is_err());
        assert!(state.take_control().is_err());
        assert_eq!(sequence(state.take_control()), Some(1));
    }

    #[test]
    fn version_mismatch_is_dropped_and_recorded_until_consumed() {
        let (sink, lines) = capture::sink();
        let diagnostics = Diagnostics::new(false, Some(sink));
        let mut state = connected(1);
        peer_stream(&mut state, 1, 20);
        let v2 = framed(r#"{"protocol_version":2,"type":"HELLO"}"#);
        let v4 = framed(r#"{"protocol_version":4,"type":"HELLO"}"#);
        let mut bytes = v2.clone();
        bytes.extend(&v4);
        bytes.extend(ping(3));
        state.receive(20, &bytes, &diagnostics).unwrap();
        // 다른 버전 프레임은 큐에 들어가지 않고 오류도 남기지 않는다.
        assert_eq!(sequence(state.take_control()), Some(3));
        assert_eq!(state.take_control(), Ok(None));
        // 처음 기록된 상대 버전 하나만, 1회 소비.
        assert_eq!(state.take_version_mismatch(), Some((FIRST, 2)));
        assert_eq!(state.take_version_mismatch(), None);
        let lines = lines.lock().unwrap();
        assert!(
            lines.contains(
                &r#"{"event":"beamlink_msquic_control_frame_dropped","peeked_version":"2"}"#
                    .to_string()
            )
        );
        assert!(
            lines.contains(
                &r#"{"event":"beamlink_msquic_control_frame_dropped","peeked_version":"4"}"#
                    .to_string()
            )
        );
    }

    #[test]
    fn file_frame_over_limit_is_an_error() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 11);
        let mut bytes = vec![FILE_CHANNEL_TAG];
        bytes.extend(((MAX_FILE_FRAME_BYTES + 1) as u32).to_be_bytes());
        let error = state.receive(11, &bytes, &diagnostics).unwrap_err();
        assert_eq!(
            error,
            TransportError::MsquicUnavailable("file chunk frame exceeds 262184 bytes".into())
        );
    }

    #[test]
    fn bad_file_chunk_is_dropped_not_replayed() {
        let diagnostics = quiet();
        let mut state = connected(1);
        peer_stream(&mut state, 1, 11);
        let mut bad = FileChunk {
            transfer_id: Uuid::from_u128(1),
            offset: 0,
            total_length: 0,
            flags: FileChunkFlags::empty(),
            payload: vec![],
        }
        .encode();
        bad[5] = 9; // protocol_version 하위 바이트
        let mut bytes = vec![FILE_CHANNEL_TAG];
        bytes.extend(&bad);
        let error = state.receive(11, &bytes, &diagnostics).unwrap_err();
        assert_eq!(
            error,
            TransportError::Protocol(ProtocolError::ProtocolVersionMismatch(9))
        );
        let good = FileChunk {
            transfer_id: Uuid::from_u128(2),
            offset: 0,
            total_length: 0,
            flags: FileChunkFlags::END_OF_FILE,
            payload: vec![],
        };
        state.receive(11, &good.encode(), &diagnostics).unwrap();
        assert_eq!(state.take_file_chunk(FIRST), Some(good));
    }

    // MARK: 연결 여러 개(다중 연결)

    /*
     * 옛 시험 `replacement_resets_session_and_returns_previous_for_shutdown`·
     * `late_handshake_of_replaced_connection_cannot_take_over`·
     * `shutdown_reports_only_for_the_active_connection` 은 "두 번째 연결이 첫 연결을 대체한다"는 옛
     * 정책을 고정했다. 새 정책(사용자 결정: 다중 연결, 미인증 접속은 기존 연결을 끊지 못함)에 맞게
     * "두 연결이 공존하고 각자 상태를 가진다"로 고쳤다.
     */
    #[test]
    fn second_connection_coexists_with_its_own_state() {
        let diagnostics = quiet();
        let mut state = connected(1);
        state.register_control_stream(FIRST, 100, true);
        state.receive(100, &ping(1), &diagnostics).unwrap();
        state.adopt_video_stream(FIRST, 101, true);
        state.adopt_file_stream(FIRST, 102);
        state.sends.register(7, SendKind::File, 10, FIRST);

        // 두 번째 클라이언트가 들어와도 첫 연결은 그대로다(돌려줄 shutdown 대상 없음).
        let second = adopt(&mut state, 2);
        assert_eq!(second, SECOND);
        assert_eq!(state.connection_count(), 2);
        assert_eq!(state.control_send_target(FIRST), Ok(Some(100)));
        assert_eq!(state.video_send_target(FIRST), Ok(101));
        assert_eq!(state.sends.pending_file_sends(FIRST), 1);
        // 첫 연결이 보낸 메시지는 그 번호로 나온다.
        let (from, message) = state.take_control().unwrap().unwrap();
        assert_eq!((from, message.sequence), (FIRST, Some(1)));
        // 두 번째 연결은 빈 상태로 시작한다.
        assert_eq!(state.control_send_target(SECOND), Ok(None));
        assert!(state.video_send_target(SECOND).is_err());
        assert!(state.file_send_slot(SECOND).is_err());
    }

    #[test]
    fn two_connections_receive_control_independently() {
        let diagnostics = quiet();
        let mut state = State::default();
        adopt(&mut state, 1);
        adopt(&mut state, 2);
        peer_stream(&mut state, 1, 10);
        peer_stream(&mut state, 2, 20);
        state.receive(10, &ping(1)[..6], &diagnostics).unwrap();
        state.receive(20, &ping(2), &diagnostics).unwrap();
        state.receive(10, &ping(1)[6..], &diagnostics).unwrap();
        let first = state.take_control().unwrap().unwrap();
        let second = state.take_control().unwrap().unwrap();
        assert_eq!((first.0, first.1.sequence), (SECOND, Some(2)));
        assert_eq!((second.0, second.1.sequence), (FIRST, Some(1)));
        // 한 연결의 디코드 오류는 그 연결의 송신만 막는다.
        let bad = framed(r#"{"type":"PING","protocol_version":3,"sequence":"x"}"#);
        assert!(state.receive(20, &bad, &diagnostics).is_err());
        assert!(state.control_send_target(SECOND).is_err());
        assert_eq!(state.control_send_target(FIRST), Ok(Some(10)));
    }

    #[test]
    fn unauthenticated_connections_are_capped_but_never_displace_others() {
        let mut state = State::default();
        let phone = adopt(&mut state, 1);
        assert!(state.mark_authenticated(phone));
        for handle in 2..2 + MAX_UNAUTHENTICATED_CONNECTIONS as u32 {
            state
                .accept(handle, None)
                .expect("within the unauthenticated cap");
        }
        assert_eq!(
            state.accept(99, None),
            Err(AcceptRejection::TooManyUnauthenticated)
        );
        // 인증된 연결은 그대로다.
        assert_eq!(state.handle_of(phone), Some(1));
        assert_eq!(
            state.connection_count(),
            1 + MAX_UNAUTHENTICATED_CONNECTIONS
        );
        // 미인증 연결이 닫히면 자리가 난다.
        state.connection_closed(2);
        assert!(state.accept(100, None).is_ok());
    }

    #[test]
    fn authenticated_connections_are_capped() {
        let mut state = State::default();
        for handle in 1..=MAX_AUTHENTICATED_CONNECTIONS as u32 {
            let id = adopt(&mut state, handle);
            assert!(state.mark_authenticated(id));
        }
        let extra = adopt(&mut state, 50);
        assert!(
            !state.mark_authenticated(extra),
            "ninth authentication is refused"
        );
        // 이미 인증된 연결의 재표시는 그대로 성공.
        assert!(state.mark_authenticated(FIRST));
        let total = MAX_AUTHENTICATED_CONNECTIONS + MAX_UNAUTHENTICATED_CONNECTIONS;
        for handle in 51..(51 + (MAX_UNAUTHENTICATED_CONNECTIONS - 1) as u32) {
            state
                .accept(handle, None)
                .expect("room for unauthenticated");
        }
        assert_eq!(state.connection_count(), total);
        assert!(state.accept(200, None).is_err());
    }

    #[test]
    fn shutdown_is_reported_once_per_adopted_connection() {
        let mut state = connected(1);
        let second = adopt(&mut state, 2);
        assert_eq!(state.take_shutdown_report(1), Some(FIRST));
        assert_eq!(state.take_shutdown_report(1), None);
        // 이미 보고한 연결은 닫힘에서 다시 보고하지 않는다.
        assert_eq!(
            state.connection_closed(1),
            Some(ClosedConnection {
                id: FIRST,
                report: false
            })
        );
        // 보고 없이 닫힌 채택 연결은 닫힘에서 한 번 보고한다.
        assert_eq!(
            state.connection_closed(2),
            Some(ClosedConnection {
                id: second,
                report: true
            })
        );
        // 채택 전(핸드셰이크 중) 연결의 종료는 보고하지 않는다.
        state.accept(3, None).unwrap();
        assert_eq!(state.take_shutdown_report(3), None);
        assert_eq!(
            state.connection_closed(3).map(|closed| closed.report),
            Some(false)
        );
    }

    #[test]
    fn released_connection_is_not_a_target_and_never_reported() {
        let mut state = connected(1);
        state.register_control_stream(FIRST, 100, true);
        assert_eq!(state.release_connection(FIRST), Some(1));
        assert_eq!(state.release_connection(FIRST), None);
        assert_eq!(state.control_send_target(FIRST), Ok(None));
        assert_eq!(state.default_target(), None);
        assert_eq!(state.take_shutdown_report(1), None);
        // 늦은 CONNECTED 도 놓은 연결을 다시 살리지 않는다.
        assert_eq!(state.connection_ready(1), None);
        assert_eq!(
            state.connection_closed(1).map(|closed| closed.report),
            Some(false)
        );
    }

    #[test]
    fn handle_reuse_after_close_gets_a_new_id() {
        let mut state = connected(1);
        state.connection_closed(1);
        let reused = adopt(&mut state, 1);
        assert_eq!(reused, SECOND, "ids are never reused");
        assert_eq!(state.release_connection(FIRST), None);
        assert_eq!(state.handle_of(reused), Some(1));
    }

    #[test]
    fn default_target_follows_latest_until_primary_is_managed() {
        let mut state = connected(1);
        let second = adopt(&mut state, 2);
        assert_eq!(state.default_target(), Some(second));
        state.set_primary(Some(FIRST));
        assert_eq!(state.default_target(), Some(FIRST));
        assert_eq!(state.resolve(None), Some(FIRST));
        assert_eq!(state.resolve(Some(second)), Some(second));
        // 주 연결이 닫히면 단일 연결 API 는 대상이 없다(다른 연결로 새지 않는다).
        state.connection_closed(1);
        assert_eq!(state.default_target(), None);
        assert_eq!(state.resolve(Some(second)), Some(second));
    }

    #[test]
    fn off_target_upload_chunks_are_bounded() {
        let diagnostics = quiet();
        let mut state = State::default();
        let phone = adopt(&mut state, 1);
        let other = adopt(&mut state, 2);
        state.set_primary(Some(phone));
        peer_stream(&mut state, 2, 21);
        let chunk = FileChunk {
            transfer_id: Uuid::from_u128(1),
            offset: 0,
            total_length: 1,
            flags: FileChunkFlags::empty(),
            payload: vec![7],
        };
        let mut bytes = vec![FILE_CHANNEL_TAG];
        for _ in 0..MAX_QUEUED_FILE_CHUNKS_OFF_TARGET + 5 {
            bytes.extend(chunk.encode());
        }
        state.receive(21, &bytes, &diagnostics).unwrap();
        let mut queued = 0;
        while state.take_file_chunk(other).is_some() {
            queued += 1;
        }
        assert_eq!(queued, MAX_QUEUED_FILE_CHUNKS_OFF_TARGET);
    }

    #[test]
    fn closing_the_server_hands_back_every_connection_once() {
        let mut state = connected(1);
        adopt(&mut state, 2);
        let mut handles = state.close_all();
        handles.sort_unstable();
        assert_eq!(handles, [1, 2]);
        assert!(state.is_closed());
        assert!(state.close_all().is_empty());
        assert_eq!(state.accept(3, None), Err(AcceptRejection::Closed));
    }

    // MARK: control 송신 우선

    #[test]
    fn host_opened_control_stream_stays_preferred() {
        let diagnostics = quiet();
        let mut state = connected(1);
        state.register_control_stream(FIRST, 100, true);
        peer_stream(&mut state, 1, 10);
        state.receive(10, &ping(1), &diagnostics).unwrap();
        assert_eq!(state.control_send_target(FIRST), Ok(Some(100)));
        // 송신 스트림이 닫히면 목록 첫 번째로 폴백.
        state.stream_closed(100);
        assert_eq!(state.control_send_target(FIRST), Ok(Some(10)));
        state.stream_closed(10);
        assert_eq!(state.control_send_target(FIRST), Ok(None));
    }

    // MARK: video·file·terminal 수명

    #[test]
    fn video_is_lazy_and_waits_for_start_complete() {
        let mut state = connected(1);
        // 연결만으로는 영상 스트림이 없다(터미널 전용 세션).
        assert!(state.video_send_target(FIRST).is_err());
        assert_eq!(state.video_open_target(FIRST), Ok(Some(1)));
        state.adopt_video_stream(FIRST, 30, false);
        assert_eq!(state.video_open_target(FIRST), Ok(None));
        assert!(state.video_send_target(FIRST).is_err());
        assert_eq!(
            state.stream_start_completed(30, true),
            StartCompleted {
                video: true,
                file: false,
                terminal: false
            }
        );
        assert_eq!(state.video_send_target(FIRST), Ok(30));
        state.stream_closed(30);
        assert_eq!(state.video_open_target(FIRST), Ok(Some(1)));
    }

    #[test]
    fn failed_async_start_does_not_mark_ready() {
        let mut state = connected(1);
        state.adopt_video_stream(FIRST, 30, false);
        assert_eq!(
            state.stream_start_completed(30, false),
            StartCompleted::default()
        );
        assert!(state.video_send_target(FIRST).is_err());
    }

    #[test]
    fn file_stream_paces_at_eight_and_cancel_resets() {
        let mut state = connected(1);
        assert_eq!(state.file_open_target(FIRST), Ok(1));
        state.adopt_file_stream(FIRST, 40);
        assert!(state.file_send_slot(FIRST).is_err());
        state.stream_start_completed(40, true);
        for context in 0..MAX_PENDING_FILE_SENDS {
            assert_eq!(state.file_send_slot(FIRST), Ok(Some(40)));
            state.sends.register(context, SendKind::File, 1, FIRST);
        }
        assert_eq!(state.file_send_slot(FIRST), Ok(None));
        assert!(state.sends.unregister(0, false));
        assert_eq!(state.file_send_slot(FIRST), Ok(Some(40)));
        assert_eq!(state.take_file_stream(FIRST), Some(40));
        assert!(!state.is_file_stream_ready(FIRST));
        assert_eq!(state.sends.pending_file_sends(FIRST), 0);
        assert!(state.file_tag_target(FIRST).is_err());
    }

    #[test]
    fn synchronous_file_start_is_ready_without_event() {
        let mut state = connected(1);
        state.adopt_file_stream(FIRST, 40);
        state.file_started_synchronously(FIRST, 40);
        assert!(state.is_file_stream_ready(FIRST));
        state.adopt_file_stream(FIRST, 41);
        state.file_start_failed(FIRST, 41);
        assert!(state.file_tag_target(FIRST).is_err());
    }

    #[test]
    fn terminal_open_is_guarded_and_tag_sent_once() {
        let mut state = connected(1);
        assert_eq!(state.begin_terminal_open(FIRST), Ok(Some(1)));
        // 여는 중 두 번째 요청은 no-op.
        assert_eq!(state.begin_terminal_open(FIRST), Ok(None));
        state.adopt_terminal_stream(FIRST, 50);
        state.end_terminal_open(FIRST);
        assert_eq!(state.begin_terminal_open(FIRST), Ok(None));

        assert_eq!(state.terminal_tag_target(FIRST), Ok(Some(50)));
        assert!(state.terminal_frame_target(FIRST).is_err());
        state.mark_terminal_tagged(FIRST, 50);
        assert_eq!(state.terminal_tag_target(FIRST), Ok(None));
        // ready 전에는 태그가 있어도 프레임 금지.
        assert!(state.terminal_frame_target(FIRST).is_err());
        state.stream_start_completed(50, true);
        assert_eq!(state.terminal_frame_target(FIRST), Ok(50));

        // 재개설은 태그·in-flight 계수를 새로 시작한다.
        state.sends.register(1, SendKind::Terminal, 64, FIRST);
        assert_eq!(state.take_terminal_stream(FIRST), Some(50));
        assert_eq!(state.begin_terminal_open(FIRST), Ok(Some(1)));
        state.adopt_terminal_stream(FIRST, 51);
        state.end_terminal_open(FIRST);
        assert_eq!(state.sends.terminal_bytes_in_flight(FIRST), 0);
        assert_eq!(state.terminal_tag_target(FIRST), Ok(Some(51)));
    }

    #[test]
    fn two_connections_have_separate_terminal_streams() {
        let mut state = State::default();
        adopt(&mut state, 1);
        adopt(&mut state, 2);
        for (id, stream) in [(FIRST, 50), (SECOND, 60)] {
            assert!(state.begin_terminal_open(id).unwrap().is_some());
            state.adopt_terminal_stream(id, stream);
            state.end_terminal_open(id);
            state.mark_terminal_tagged(id, stream);
            state.stream_start_completed(stream, true);
        }
        assert_eq!(state.terminal_frame_target(FIRST), Ok(50));
        assert_eq!(state.terminal_frame_target(SECOND), Ok(60));
        state.sends.register(1, SendKind::Terminal, 600_000, FIRST);
        assert_eq!(state.sends.terminal_bytes_in_flight(SECOND), 0);
        // 한 연결이 닫혀도 다른 연결의 스트림은 그대로.
        state.connection_closed(1);
        assert!(state.terminal_frame_target(FIRST).is_err());
        assert_eq!(state.terminal_frame_target(SECOND), Ok(60));
    }

    #[test]
    fn terminal_open_without_connection_fails_and_resets_guard() {
        let mut state = State::default();
        assert_eq!(state.begin_terminal_open(FIRST), Err(not_established()));
        let mut state = connected(1);
        assert_eq!(state.begin_terminal_open(FIRST), Ok(Some(1)));
        state.end_terminal_open(FIRST);
        assert_eq!(state.begin_terminal_open(FIRST), Ok(Some(1)));
    }
}
