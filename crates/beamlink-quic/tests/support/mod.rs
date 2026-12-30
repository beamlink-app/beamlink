//! 루프백 E2E 용 도우미. msquic 클라이언트(폰 역할) 본체는 crate 의
//! [`beamlink_quic::loopback`] 하나뿐이다 — Host CLI `--real-quic-smoke` 도 같은 것을
//! 쓴다. 여기서는 시험이 쓰기 편하게 실패를 panic 으로 바꾸는 얇은 감싸기만 둔다.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use beamlink_protocol::ControlMessage;
use beamlink_quic::HostCertificate;
use beamlink_quic::loopback;

pub use beamlink_quic::loopback::PeerStream;

/// 4B BE 길이 프리픽스 단위로 자른다(마지막 미완성 프레임은 버림).
pub fn split_frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    loopback::split_frames(bytes)
}

pub const TIMEOUT: Duration = loopback::DEFAULT_TIMEOUT;

/// 워크트리의 pinned dylib 경로(있는지 확인하지 않는다).
pub fn library_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/msquic/install/lib/libmsquic.dylib")
}

/// 워크트리에서 pinned dylib 을 찾는다. 없으면 skip 사유를 출력하고 None.
pub fn library_or_skip(test: &str) -> Option<PathBuf> {
    let path = library_path();
    if path.exists() {
        Some(path)
    } else {
        eprintln!(
            "SKIP {test}: libmsquic 2.6.4 not found at {} (run scripts/fetch-msquic.sh && \
             scripts/build-msquic-macos.sh)",
            path.display()
        );
        None
    }
}

/// `tests/fixtures/test_identity.txt` 의 테스트 전용 신원.
pub fn test_identity() -> HostCertificate {
    let text = include_str!("../fixtures/test_identity.txt");
    let field = |name: &str| {
        let line = text
            .lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .expect("fixture field");
        hex(&line[name.len() + 1..])
    };
    HostCertificate::new(field("cert"), Some(field("key")))
}

pub fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

/// 조건이 참이 될 때까지 짧게 폴링한다.
pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

/// [`loopback::LoopbackClient`] 를 감싸 실패를 panic 으로 바꾼다.
pub struct LoopbackClient(loopback::LoopbackClient);

impl LoopbackClient {
    pub fn connect(library: &Path, port: u16) -> Result<Self, String> {
        loopback::LoopbackClient::connect(library, port).map(Self)
    }

    pub fn connect_with_alpn(library: &Path, port: u16, alpn: &[u8]) -> Result<Self, String> {
        loopback::LoopbackClient::connect_with_alpn(library, port, alpn).map(Self)
    }

    pub fn is_connected(&self) -> bool {
        self.0.is_connected()
    }

    pub fn wait_for_shutdown(&self) -> bool {
        self.0.wait_for_shutdown()
    }

    pub fn peer_streams(&self) -> Vec<PeerStream> {
        self.0.peer_streams()
    }

    pub fn wait_for_peer_streams(&self, count: usize) -> Vec<PeerStream> {
        self.0.wait_for_peer_streams(count)
    }

    pub fn server_control_stream(&self) -> usize {
        self.0
            .server_control_stream()
            .expect("server control stream")
    }

    pub fn received(&self, stream: usize) -> Vec<u8> {
        self.0.received(stream)
    }

    pub fn wait_for_bytes(&self, stream: usize, count: usize) -> Vec<u8> {
        self.0.wait_for_bytes(stream, count)
    }

    pub fn wait_for_control(&self, stream: usize, count: usize) -> Vec<ControlMessage> {
        self.0
            .wait_for_control(stream, count)
            .expect("server control frame decodes")
    }

    pub fn wait_for_datagrams(&self, count: usize) -> Vec<Vec<u8>> {
        self.0.wait_for_datagrams(count)
    }

    pub fn open_stream_and_send(&self, bytes: &[u8]) -> usize {
        self.0
            .open_stream_and_send(bytes)
            .expect("client stream open")
    }

    pub fn send(&self, stream: usize, bytes: &[u8]) {
        self.0.send(stream, bytes).expect("client StreamSend");
    }

    pub fn send_control(&self, stream: usize, message: &ControlMessage) {
        self.0
            .send_control(stream, message)
            .expect("client control send");
    }

    pub fn close(self) {
        self.0.close();
    }
}
