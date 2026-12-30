//! 송신 컨텍스트 수명 (Swift `MsQuicSendContext` + 등록 집합).
//!
//! 송신마다 페이로드 복사본을 [`SendContext`] 에 담아 힙에 두고, 그 주소를
//! msquic 의 ClientSendContext 로 넘긴다. 해제는 스트림 SEND_COMPLETE 또는
//! datagram 최종 상태(state ≥ 3)에서만 한다. [`SendLedger`] 는 아직 msquic 이
//! 소유한 컨텍스트 주소 집합이라, 같은 주소를 두 번 해제하지 않게 막는
//! 관문이자 연결별 파일 페이싱(≤8)·터미널 in-flight 바이트의 계수기다.

use std::collections::{HashMap, HashSet};

use crate::ffi::QuicBuffer;
use crate::session::ConnectionId;

/// msquic 에 넘긴 페이로드 하나. `buffer.buffer` 는 `bytes` 의 힙 영역을
/// 가리키고, 그 Vec 은 다시 자라지 않으므로 해제 전까지 유효하다. (Box<[u8]>
/// 대신 Vec 을 쓰는 것은 이동 때 noalias 재태깅으로 포인터가 무효화되지
/// 않게 하기 위해서다.)
pub(crate) struct SendContext {
    buffer: QuicBuffer,
    bytes: Vec<u8>,
}

impl SendContext {
    pub(crate) fn new(mut bytes: Vec<u8>) -> Box<Self> {
        let buffer = QuicBuffer {
            length: bytes.len() as u32,
            buffer: bytes.as_mut_ptr(),
        };
        Box::new(Self { buffer, bytes })
    }

    pub(crate) fn buffer(&self) -> *const QuicBuffer {
        &self.buffer
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// 송신 종류. 파일·터미널은 스트림 송신의 하위 집합이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SendKind {
    Stream,
    File,
    Terminal,
    Datagram,
}

/*
 * 변경 전 정책 - 파일 페이싱 계수(미완료 ≤ 8)와 터미널 in-flight 바이트를 서버 전체 하나로 셌다.
 * 변경 후 정책 - 두 계수를 연결별로 센다. 컨텍스트 소유 집합(이중 해제 방지)과 datagram 계수는
 *   그대로 서버 전체 하나다.
 * 변경 이유 - Host 가 여러 연결을 동시에 받는다(사용자 결정). 한 연결의 느린 링크가 다른 연결의
 *   파일 송신을 막거나 터미널 혼잡 판단을 오염시키면 안 된다.
 * 영향 범위 - 파일 송신 대기·터미널 delta 버림 판단. 연결이 하나면 값은 전과 같다.
 */
/// 아직 msquic 이 소유한 송신 컨텍스트(주소) 집합.
#[derive(Debug, Default)]
pub(crate) struct SendLedger {
    /// Swift `activeControlSendContexts` — 모든 스트림 송신.
    stream: HashSet<usize>,
    /// 파일 송신만(컨텍스트 → 연결). closeFileStream 이 비워도 `stream` 쪽 소유는 남는다.
    file: HashMap<usize, ConnectionId>,
    datagram: HashSet<usize>,
    terminal_bytes: HashMap<usize, (ConnectionId, usize)>,
    terminal_pending: HashMap<ConnectionId, usize>,
}

impl SendLedger {
    /// StreamSend/DatagramSend 를 부르기 **전에** 등록한다 — 완료 이벤트가
    /// 호출이 돌아오기 전에 워커에서 올 수 있다.
    pub(crate) fn register(
        &mut self,
        context: usize,
        kind: SendKind,
        byte_count: usize,
        connection: ConnectionId,
    ) {
        match kind {
            SendKind::Datagram => {
                self.datagram.insert(context);
            }
            SendKind::Stream => {
                self.stream.insert(context);
            }
            SendKind::File => {
                self.stream.insert(context);
                self.file.insert(context, connection);
            }
            SendKind::Terminal => {
                self.stream.insert(context);
                self.terminal_bytes
                    .insert(context, (connection, byte_count));
                *self.terminal_pending.entry(connection).or_default() += byte_count;
            }
        }
    }

    /// 등록돼 있었으면 true — 그때만 호출자가 컨텍스트를 해제한다.
    pub(crate) fn unregister(&mut self, context: usize, datagram: bool) -> bool {
        if datagram {
            return self.datagram.remove(&context);
        }
        self.file.remove(&context);
        if let Some((connection, bytes)) = self.terminal_bytes.remove(&context)
            && let Some(pending) = self.terminal_pending.get_mut(&connection)
        {
            *pending = pending.saturating_sub(bytes);
        }
        self.stream.remove(&context)
    }

    pub(crate) fn pending_file_sends(&self, connection: ConnectionId) -> usize {
        self.file
            .values()
            .filter(|owner| **owner == connection)
            .count()
    }

    pub(crate) fn outstanding_datagrams(&self) -> usize {
        self.datagram.len()
    }

    pub(crate) fn terminal_bytes_in_flight(&self, connection: ConnectionId) -> usize {
        self.terminal_pending.get(&connection).copied().unwrap_or(0)
    }

    /// 취소·교체된 파일 스트림 세대를 다음 스트림이 기다리지 않게 한다.
    /// 컨텍스트 소유(`stream`)는 SEND_COMPLETE 까지 그대로 둔다.
    pub(crate) fn forget_file_sends(&mut self, connection: ConnectionId) {
        self.file.retain(|_, owner| *owner != connection);
    }

    /// 새 터미널 스트림이 옛 스트림의 계수에 막히지 않게 한다.
    pub(crate) fn reset_terminal_bytes(&mut self, connection: ConnectionId) {
        self.terminal_bytes
            .retain(|_, (owner, _)| *owner != connection);
        self.terminal_pending.remove(&connection);
    }

    /// 연결이 끝났다: 그 연결의 계수를 지운다(소유 집합은 완료 알림까지 둔다).
    pub(crate) fn forget_connection(&mut self, connection: ConnectionId) {
        self.forget_file_sends(connection);
        self.reset_terminal_bytes(connection);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: ConnectionId = ConnectionId::new(1);
    const B: ConnectionId = ConnectionId::new(2);

    #[test]
    fn context_buffer_points_at_its_own_copy() {
        let context = SendContext::new(vec![1, 2, 3, 4]);
        // SAFETY: buffer 는 context 가 살아 있는 동안 유효한 자기 필드다.
        let buffer = unsafe { &*context.buffer() };
        assert_eq!(buffer.length, 4);
        assert_eq!(buffer.buffer.cast_const(), context.bytes().as_ptr());
        assert_eq!(context.bytes(), [1, 2, 3, 4]);

        let empty = SendContext::new(Vec::new());
        assert_eq!(empty.len(), 0);
        // SAFETY: 위와 같음.
        assert_eq!(unsafe { (*empty.buffer()).length }, 0);
    }

    #[test]
    fn raw_context_survives_until_completion_then_frees_once() {
        let mut ledger = SendLedger::default();
        let raw = Box::into_raw(SendContext::new(vec![9; 16]));
        ledger.register(raw as usize, SendKind::Stream, 16, A);

        // SEND_COMPLETE: 등록돼 있으면 정확히 한 번 해제한다.
        assert!(ledger.unregister(raw as usize, false));
        // SAFETY: register 로 소유를 넘긴 Box 를 등록 해제한 지금 한 번만 되찾는다.
        let restored = unsafe { Box::from_raw(raw) };
        assert_eq!(restored.len(), 16);
        drop(restored);
        // 같은 주소의 두 번째 완료 알림은 해제하지 않는다.
        assert!(!ledger.unregister(raw as usize, false));
    }

    #[test]
    fn file_sends_count_for_pacing_and_cancel_keeps_ownership() {
        let mut ledger = SendLedger::default();
        for context in 1..=8 {
            ledger.register(context, SendKind::File, 100, A);
        }
        assert_eq!(ledger.pending_file_sends(A), 8);
        ledger.forget_file_sends(A);
        assert_eq!(ledger.pending_file_sends(A), 0);
        // 취소 뒤에도 SEND_COMPLETE 는 여전히 해제를 허락한다.
        assert!(ledger.unregister(3, false));
        assert!(!ledger.unregister(3, false));
    }

    #[test]
    fn terminal_bytes_follow_completion_and_reset() {
        let mut ledger = SendLedger::default();
        ledger.register(10, SendKind::Terminal, 300, A);
        ledger.register(11, SendKind::Terminal, 200, A);
        assert_eq!(ledger.terminal_bytes_in_flight(A), 500);
        assert!(ledger.unregister(10, false));
        assert_eq!(ledger.terminal_bytes_in_flight(A), 200);
        ledger.reset_terminal_bytes(A);
        assert_eq!(ledger.terminal_bytes_in_flight(A), 0);
        // 재개설 뒤 옛 완료 알림이 계수를 음수로 만들지 않는다.
        assert!(ledger.unregister(11, false));
        assert_eq!(ledger.terminal_bytes_in_flight(A), 0);
    }

    /// 한 연결의 미완료 송신이 다른 연결의 페이싱·혼잡 계수에 섞이지 않는다.
    #[test]
    fn counters_are_per_connection() {
        let mut ledger = SendLedger::default();
        for context in 1..=8 {
            ledger.register(context, SendKind::File, 1, A);
        }
        ledger.register(20, SendKind::Terminal, 700, A);
        ledger.register(21, SendKind::Terminal, 50, B);
        assert_eq!(ledger.pending_file_sends(B), 0);
        assert_eq!(ledger.terminal_bytes_in_flight(A), 700);
        assert_eq!(ledger.terminal_bytes_in_flight(B), 50);
        ledger.forget_connection(A);
        assert_eq!(ledger.pending_file_sends(A), 0);
        assert_eq!(ledger.terminal_bytes_in_flight(A), 0);
        assert_eq!(ledger.terminal_bytes_in_flight(B), 50);
        // 소유는 남아 완료 알림이 해제한다.
        assert!(ledger.unregister(20, false));
    }

    #[test]
    fn datagram_contexts_are_tracked_separately() {
        let mut ledger = SendLedger::default();
        ledger.register(20, SendKind::Datagram, 0, A);
        assert_eq!(ledger.outstanding_datagrams(), 1);
        assert!(!ledger.unregister(20, false));
        assert!(ledger.unregister(20, true));
        assert_eq!(ledger.outstanding_datagrams(), 0);
    }
}
