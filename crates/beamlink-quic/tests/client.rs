//! 원격 머신 클라이언트 E2E: 실제 서버(127.0.0.1, OS 가 고른 포트)에 지문을 고정해 붙는다.
//! 실제 Host 포트는 바인드하지 않는다. dylib 이 없으면 사유를 출력하고 통과한다.

mod support;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use beamlink_protocol::{ControlMessage, ControlMessageType as T};
use beamlink_quic::client::{
    ClientError, ClientEvent, ClientOptions, DEFAULT_CONNECT_TIMEOUT, MsQuicClient, ServerPin,
};
use beamlink_quic::{BeamLinkTransport, MsQuicServer, ServerOptions, TransportConfiguration};
use support::{TIMEOUT, library_or_skip, test_identity, wait_until};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn start_server(library: &std::path::Path) -> (Arc<MsQuicServer>, u16) {
    let server = Arc::new(MsQuicServer::new(
        TransportConfiguration::loopback_ephemeral(),
        test_identity(),
        ServerOptions {
            library_path: Some(library.to_path_buf()),
            verbose_transport_logging: false,
            diagnostics_sink: None,
        },
    ));
    server
        .start_listening()
        .expect("server starts on 127.0.0.1:0");
    let port = server.bound_port().expect("bound port");
    (server, port)
}

fn options(library: &std::path::Path, port: u16, pin: ServerPin) -> ClientOptions {
    ClientOptions {
        host: "127.0.0.1".into(),
        port,
        pin,
        library: Some(library.to_path_buf()),
        connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        receive_video: false,
    }
}

fn ping(sequence: u64) -> ControlMessage {
    ControlMessage {
        sequence: Some(sequence),
        timestamp_us: Some(10),
        ..ControlMessage::new(T::Ping)
    }
}

#[test]
fn pinned_client_round_trips_control_with_the_real_server() {
    let _guard = serial();
    let Some(library) = library_or_skip("pinned client") else {
        return;
    };
    let (server, port) = start_server(&library);
    let pin = ServerPin::of_certificate(&test_identity().certificate_der);
    let (client, events) =
        MsQuicClient::connect(options(&library, port, pin)).expect("pinned connect");
    assert!(client.is_open());
    assert!(wait_until(TIMEOUT, || server.is_control_stream_ready()));

    client.send_control(&ping(7)).expect("send ping");
    let mut received = None;
    assert!(wait_until(TIMEOUT, || {
        received = server.receive_control().expect("receive");
        received.is_some()
    }));
    let received = received.unwrap();
    assert_eq!(received.message_type, T::Ping);
    assert_eq!(received.sequence, Some(7));

    server
        .send_control(&ControlMessage {
            sequence: Some(7),
            ..ControlMessage::new(T::Pong)
        })
        .expect("server pong");
    let event = events
        .recv_timeout(TIMEOUT)
        .expect("client receives the pong");
    assert!(
        matches!(&event, ClientEvent::Control(m) if m.message_type == T::Pong && m.sequence == Some(7)),
        "{event:?}"
    );

    drop(client);
    server.stop();
}

/// 클라이언트가 연 0x02 파일 스트림의 청크를 실제 서버가 폰 업로드와 같은 경로(`receive_file_chunk`)로 받는다.
#[test]
fn client_file_stream_chunks_reach_the_server_upload_path() {
    use beamlink_protocol::{FileChunk, FileChunkFlags, Uuid};
    let _guard = serial();
    let Some(library) = library_or_skip("client file stream") else {
        return;
    };
    let (server, port) = start_server(&library);
    let pin = ServerPin::of_certificate(&test_identity().certificate_der);
    let (client, _events) =
        MsQuicClient::connect(options(&library, port, pin)).expect("pinned connect");
    assert!(wait_until(TIMEOUT, || server.is_control_stream_ready()));
    let id = Uuid::from_bytes([7; 16]);
    let big = vec![0xAB; FileChunk::MAX_PAYLOAD_BYTES];
    let chunks = [
        FileChunk {
            transfer_id: id,
            offset: 0,
            total_length: big.len() as u64 + 3,
            flags: FileChunkFlags::empty(),
            payload: big.clone(),
        },
        FileChunk {
            transfer_id: id,
            offset: big.len() as u64,
            total_length: big.len() as u64 + 3,
            flags: FileChunkFlags::END_OF_FILE,
            payload: b"end".to_vec(),
        },
    ];
    for chunk in &chunks {
        client.send_file_bytes(chunk.encode()).expect("send chunk");
    }
    let mut received = Vec::new();
    assert!(wait_until(TIMEOUT, || {
        while let Some(chunk) = server.receive_file_chunk() {
            received.push(chunk);
        }
        received.len() == chunks.len()
    }));
    assert_eq!(
        received,
        chunks.to_vec(),
        "same chunks, same order, one tag"
    );
    drop(client);
    server.stop();
}

#[test]
fn wrong_fingerprint_is_refused_before_anything_is_exchanged() {
    let _guard = serial();
    let Some(library) = library_or_skip("wrong fingerprint") else {
        return;
    };
    let (server, port) = start_server(&library);
    let wrong = ServerPin::of_certificate(b"some other certificate");
    let result = MsQuicClient::connect(options(&library, port, wrong));
    assert!(
        matches!(result, Err(ClientError::FingerprintMismatch)),
        "{:?}",
        result.as_ref().err()
    );
    // 거부된 연결로는 control 이 하나도 오지 않는다.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.receive_control(), Ok(None));
    server.stop();
}

#[test]
fn unreachable_host_times_out_quietly() {
    let _guard = serial();
    let Some(library) = library_or_skip("unreachable") else {
        return;
    };
    // 서버 없는 루프백 포트.
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    let mut opts = options(&library, port, ServerPin::of_certificate(b"x"));
    opts.connect_timeout = Duration::from_secs(2);
    let started = std::time::Instant::now();
    let result = MsQuicClient::connect(opts);
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(6), "bounded wait");
}
