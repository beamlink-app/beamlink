//! Swift `FakeTransport`: 세션 계층 테스트용 메모리 전송.
//!
//! 연결 번호가 없는 옛 메서드(`enqueue_inbound_control`·`send_control`)는 연결
//! [`FakeTransport::DEFAULT_CONNECTION`] 하나를 쓴다. 다중 연결 시험은 `*_from`·`*_to` 를 쓴다.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use beamlink_protocol::{AudioDatagram, ControlMessage, VideoDatagram};

use crate::{
    BeamLinkTransport, ConnectionId, TransportConfiguration, TransportError, TransportState,
};

#[derive(Default)]
struct Inner {
    state: Option<TransportState>,
    sent_control: Vec<(Option<ConnectionId>, ControlMessage)>,
    sent_video: Vec<VideoDatagram>,
    sent_audio: Vec<AudioDatagram>,
    inbound_control: VecDeque<(ConnectionId, ControlMessage)>,
    inbound_video: VecDeque<VideoDatagram>,
}

pub struct FakeTransport {
    listen_port: u16,
    supports_datagram: bool,
    inner: Mutex<Inner>,
}

impl FakeTransport {
    /// 연결 번호 없는 옛 메서드가 쓰는 연결.
    pub const DEFAULT_CONNECTION: ConnectionId = ConnectionId::new(1);

    pub fn new(configuration: TransportConfiguration) -> Self {
        Self {
            listen_port: configuration.listen_port(),
            supports_datagram: configuration.enable_datagram(),
            inner: Mutex::new(Inner::default()),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn listening(inner: &Inner) -> Result<(), TransportError> {
        match inner.state {
            Some(TransportState::Listening { .. }) => Ok(()),
            _ => Err(TransportError::NotListening),
        }
    }

    /// 보낸 control 전부(대상 연결과 무관하게 보낸 순서).
    pub fn sent_control_messages(&self) -> Vec<ControlMessage> {
        self.inner()
            .sent_control
            .iter()
            .map(|(_, message)| message.clone())
            .collect()
    }

    /// 이 연결로 보낸 control(`send_control_to`). 연결 없는 `send_control` 은 기본 연결로 센다.
    pub fn sent_control_to(&self, connection: ConnectionId) -> Vec<ControlMessage> {
        self.inner()
            .sent_control
            .iter()
            .filter(|(target, _)| target.unwrap_or(Self::DEFAULT_CONNECTION) == connection)
            .map(|(_, message)| message.clone())
            .collect()
    }

    pub fn sent_video_datagrams(&self) -> Vec<VideoDatagram> {
        self.inner().sent_video.clone()
    }

    pub fn sent_audio_datagrams(&self) -> Vec<AudioDatagram> {
        self.inner().sent_audio.clone()
    }

    pub fn enqueue_inbound_control(&self, message: ControlMessage) {
        self.enqueue_inbound_control_from(Self::DEFAULT_CONNECTION, message);
    }

    pub fn enqueue_inbound_control_from(&self, connection: ConnectionId, message: ControlMessage) {
        self.inner()
            .inbound_control
            .push_back((connection, message));
    }

    pub fn enqueue_inbound_video_datagram(
        &self,
        datagram: VideoDatagram,
    ) -> Result<(), TransportError> {
        if !self.supports_datagram {
            return Err(TransportError::DatagramDisabled);
        }
        self.inner().inbound_video.push_back(datagram);
        Ok(())
    }
}

impl Default for FakeTransport {
    fn default() -> Self {
        Self::new(TransportConfiguration::default())
    }
}

impl BeamLinkTransport for FakeTransport {
    fn state(&self) -> TransportState {
        self.inner().state.unwrap_or(TransportState::Idle)
    }

    fn listen_port(&self) -> u16 {
        self.listen_port
    }

    fn supports_datagram(&self) -> bool {
        self.supports_datagram
    }

    fn start_listening(&self) -> Result<(), TransportError> {
        self.inner().state = Some(TransportState::Listening {
            port: self.listen_port,
        });
        Ok(())
    }

    fn stop(&self) {
        self.inner().state = Some(TransportState::Stopped);
    }

    fn send_control(&self, message: &ControlMessage) -> Result<(), TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        inner.sent_control.push((None, message.clone()));
        Ok(())
    }

    fn send_control_to(
        &self,
        connection: ConnectionId,
        message: &ControlMessage,
    ) -> Result<(), TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        inner.sent_control.push((Some(connection), message.clone()));
        Ok(())
    }

    fn send_video_datagram(&self, datagram: &VideoDatagram) -> Result<(), TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        if !self.supports_datagram {
            return Err(TransportError::DatagramDisabled);
        }
        inner.sent_video.push(datagram.clone());
        Ok(())
    }

    fn send_audio_datagram(&self, datagram: &AudioDatagram) -> Result<(), TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        if !self.supports_datagram {
            return Err(TransportError::DatagramDisabled);
        }
        inner.sent_audio.push(datagram.clone());
        Ok(())
    }

    fn receive_control_from(
        &self,
    ) -> Result<Option<(ConnectionId, ControlMessage)>, TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        Ok(inner.inbound_control.pop_front())
    }

    fn receive_video_datagram(&self) -> Result<Option<VideoDatagram>, TransportError> {
        let mut inner = self.inner();
        Self::listening(&inner)?;
        if !self.supports_datagram {
            return Err(TransportError::DatagramDisabled);
        }
        Ok(inner.inbound_video.pop_front())
    }

    /// 실제 입력 상태가 없다.
    fn reset_input_state(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::ControlMessageType;

    #[test]
    fn per_connection_queues_keep_their_origin() {
        let fake = FakeTransport::default();
        fake.start_listening().unwrap();
        let other = ConnectionId::new(7);
        fake.enqueue_inbound_control(ControlMessage::new(ControlMessageType::Ping));
        fake.enqueue_inbound_control_from(other, ControlMessage::new(ControlMessageType::Hello));
        let (first, _) = fake.receive_control_from().unwrap().unwrap();
        assert_eq!(first, FakeTransport::DEFAULT_CONNECTION);
        let second = fake.receive_control().unwrap().unwrap();
        assert_eq!(second.message_type, ControlMessageType::Hello);

        fake.send_control_to(other, &ControlMessage::new(ControlMessageType::Pong))
            .unwrap();
        fake.send_control(&ControlMessage::new(ControlMessageType::Pong))
            .unwrap();
        assert_eq!(fake.sent_control_to(other).len(), 1);
        assert_eq!(
            fake.sent_control_to(FakeTransport::DEFAULT_CONNECTION)
                .len(),
            1
        );
        assert_eq!(fake.sent_control_messages().len(), 2);
    }
}
