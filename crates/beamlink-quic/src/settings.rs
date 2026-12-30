//! Host QUIC settings (Swift `QuicSettings(datagramReceiveEnabled:peerBidiStreamCount:)`).

use crate::ffi::{
    QUIC_CONGESTION_CONTROL_ALGORITHM_BBR, QuicSettings, SETTINGS_FEATURE_DATAGRAM_RECEIVE_ENABLED,
    is_set,
};

/// control + 폰 업로드 스트림 + 여유. 세션 앞에서 연 다운로드 스트림도 이
/// 한도에 들어가므로 빡빡하면 업로드 스트림이 STREAM_LIMIT 로 거절됐다.
pub(crate) const PEER_BIDI_STREAM_COUNT: u16 = 8;
/// 업로드는 몇 분간 한 방향 트래픽이라 기본 30초 idle 로는 ~40초에 끊겼다.
pub(crate) const IDLE_TIMEOUT_MS: u64 = 300_000;
pub(crate) const KEEP_ALIVE_INTERVAL_MS: u32 = 1_000;
/// macOS 에는 IP_DONTFRAG 가 없어 1500 경로 탐색이 Tailscale(MTU 1280)에서
/// IP 조각으로 통과한다 — 1280 으로 묶어 모든 패킷을 조각 없이 보낸다.
pub(crate) const MAXIMUM_MTU: u16 = 1_280;
/// 업로드 수신 창(연결·스트림 기본).
pub(crate) const CONN_FLOW_CONTROL_WINDOW: u32 = 64 * 1024 * 1024;
pub(crate) const STREAM_RECV_WINDOW_DEFAULT: u32 = 16 * 1024 * 1024;

/// 서버 configuration 에 넘기는 settings. isSet 비트가 선 항목만 msquic 이
/// 적용한다. 크기는 `size_of::<QuicSettings>()` = 144(C sizeof)로 넘긴다
/// ([`crate::api::MsQuicApi::configuration_open`]).
pub(crate) fn host_settings() -> QuicSettings {
    QuicSettings {
        is_set_flags: is_set::DATAGRAM_RECEIVE_ENABLED
            | is_set::PEER_BIDI_STREAM_COUNT
            | is_set::IDLE_TIMEOUT_MS
            | is_set::KEEP_ALIVE_INTERVAL_MS
            | is_set::MAXIMUM_MTU
            | is_set::CONN_FLOW_CONTROL_WINDOW
            | is_set::STREAM_RECV_WINDOW_DEFAULT
            | is_set::CONGESTION_CONTROL_ALGORITHM,
        feature_flags: SETTINGS_FEATURE_DATAGRAM_RECEIVE_ENABLED,
        peer_bidi_stream_count: PEER_BIDI_STREAM_COUNT,
        idle_timeout_ms: IDLE_TIMEOUT_MS,
        keep_alive_interval_ms: KEEP_ALIVE_INTERVAL_MS,
        maximum_mtu: MAXIMUM_MTU,
        conn_flow_control_window: CONN_FLOW_CONTROL_WINDOW,
        stream_recv_window_default: STREAM_RECV_WINDOW_DEFAULT,
        // CUBIC 은 손실을 혼잡으로 봐 Wi-Fi·셀룰러·Tailscale 에서 영상 송신이
        // 들쭉날쭉했다. 헤더에선 preview 매크로 안이지만 코어는 켜고 빌드된다.
        congestion_control_algorithm: QUIC_CONGESTION_CONTROL_ALGORITHM_BBR,
        ..QuicSettings::default()
    }
}

/// 클라이언트 핸드셰이크 상한. 사설망·Tailscale 에서 정상 핸드셰이크는 수백 ms 라, 꺼진 머신을
/// 오래 기다리지 않게 짧게 둔다.
pub(crate) const CLIENT_HANDSHAKE_IDLE_TIMEOUT_MS: u64 = 5_000;

/*
 * 원격 머신 클라이언트 settings
 *
 * 변경 전 정책 - (새 기능) 이 crate 는 서버 settings 만 있었다.
 * 변경 후 정책 - Mac 이 다른 Mac 의 Host 에 붙을 때 쓴다. idle·keepalive·MTU·BBR·흐름 창은 서버와
 *   같은 값이고, 서버가 여는 bidi(control·파일·터미널)만 받는다. 영상(datagram·unidi)은 받지 않는다
 *   — 원격 워크스페이스는 화면을 쓰지 않으므로 수신 버퍼를 만들지 않는다.
 * 변경 이유 - 원격 머신 작업(사용자 결정 2026-12-11·12).
 * 영향 범위 - 새 클라이언트 연결만. 서버 settings 는 그대로.
 */
pub(crate) fn client_settings() -> QuicSettings {
    QuicSettings {
        is_set_flags: is_set::PEER_BIDI_STREAM_COUNT
            | is_set::HANDSHAKE_IDLE_TIMEOUT_MS
            | is_set::IDLE_TIMEOUT_MS
            | is_set::KEEP_ALIVE_INTERVAL_MS
            | is_set::MAXIMUM_MTU
            | is_set::CONN_FLOW_CONTROL_WINDOW
            | is_set::STREAM_RECV_WINDOW_DEFAULT
            | is_set::CONGESTION_CONTROL_ALGORITHM,
        peer_bidi_stream_count: PEER_BIDI_STREAM_COUNT,
        handshake_idle_timeout_ms: CLIENT_HANDSHAKE_IDLE_TIMEOUT_MS,
        idle_timeout_ms: IDLE_TIMEOUT_MS,
        keep_alive_interval_ms: KEEP_ALIVE_INTERVAL_MS,
        maximum_mtu: MAXIMUM_MTU,
        conn_flow_control_window: CONN_FLOW_CONTROL_WINDOW,
        stream_recv_window_default: STREAM_RECV_WINDOW_DEFAULT,
        congestion_control_algorithm: QUIC_CONGESTION_CONTROL_ALGORITHM_BBR,
        ..QuicSettings::default()
    }
}

/// 영상을 받는 클라이언트가 동시에 받을 수 있는 서버 단방향 스트림 수. 서버는 화면을 다시 시작할 때 새 스트림을
/// 열므로 앞 스트림이 닫히는 동안 겹칠 수 있다.
pub(crate) const VIDEO_CLIENT_UNIDI_STREAM_COUNT: u16 = 4;

/*
 * 영상을 받는 클라이언트 settings (웹 화면 보기)
 *
 * 변경 전 정책 - 클라이언트는 서버가 여는 단방향 스트림(영상)을 0개만 허용했다(원격 워크스페이스 전용).
 * 변경 후 정책 - `ClientOptions::receive_video` 를 켠 연결만 단방향 스트림을 [`VIDEO_CLIENT_UNIDI_STREAM_COUNT`] 개
 *   허용한다. 나머지 값은 [`client_settings`] 와 같다. 원격 머신 연결은 지금 그대로(0개).
 * 변경 이유 - 웹 접속이 이 Mac 의 Host 에 붙어 화면을 브라우저로 넘긴다(사용자 요청 2026-12-14). 허용하지 않으면
 *   서버가 영상 스트림을 열지 못한다.
 * 영향 범위 - `receive_video` 를 켠 클라이언트 연결만.
 */
pub(crate) fn video_client_settings() -> QuicSettings {
    let mut settings = client_settings();
    settings.is_set_flags |= is_set::PEER_UNIDI_STREAM_COUNT;
    settings.peer_unidi_stream_count = VIDEO_CLIENT_UNIDI_STREAM_COUNT;
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_clients_also_take_server_unidirectional_streams() {
        let video = video_client_settings();
        let plain = client_settings();
        assert_eq!(
            video.peer_unidi_stream_count,
            VIDEO_CLIENT_UNIDI_STREAM_COUNT
        );
        assert_eq!(
            video.is_set_flags,
            plain.is_set_flags | is_set::PEER_UNIDI_STREAM_COUNT
        );
        assert_eq!(video.peer_bidi_stream_count, plain.peer_bidi_stream_count);
        assert_eq!(plain.peer_unidi_stream_count, 0);
    }

    #[test]
    fn client_settings_take_server_streams_but_no_video() {
        let settings = client_settings();
        assert_eq!(
            settings.is_set_flags,
            (1 << 18)
                | (1 << 1)
                | (1 << 2)
                | (1 << 16)
                | (1 << 23)
                | (1 << 8)
                | (1 << 6)
                | (1 << 17)
        );
        assert_eq!(settings.is_set_flags & is_set::DATAGRAM_RECEIVE_ENABLED, 0);
        assert_eq!(settings.feature_flags, 0);
        assert_eq!(settings.peer_unidi_stream_count, 0);
        assert_eq!(settings.handshake_idle_timeout_ms, 5_000);
        assert_eq!(settings.congestion_control_algorithm, 1);
    }

    #[test]
    fn host_settings_match_swift_values_and_bits() {
        let settings = host_settings();
        // Swift: 1<<27 | 1<<18 | 1<<2 | 1<<16 | 1<<23 | 1<<8 | 1<<6 | 1<<17.
        let swift_bits: u64 = (1 << 27)
            | (1 << 18)
            | (1 << 2)
            | (1 << 16)
            | (1 << 23)
            | (1 << 8)
            | (1 << 6)
            | (1 << 17);
        assert_eq!(settings.is_set_flags, swift_bits);
        assert_eq!(settings.feature_flags, 1 << 3);
        assert_eq!(settings.peer_bidi_stream_count, 8);
        assert_eq!(settings.idle_timeout_ms, 300_000);
        assert_eq!(settings.keep_alive_interval_ms, 1_000);
        assert_eq!(settings.maximum_mtu, 1_280);
        assert_eq!(settings.conn_flow_control_window, 64 * 1024 * 1024);
        assert_eq!(settings.stream_recv_window_default, 16 * 1024 * 1024);
        assert_eq!(settings.congestion_control_algorithm, 1);
        // 나머지는 0(미설정).
        let untouched = QuicSettings {
            is_set_flags: 0,
            feature_flags: 0,
            peer_bidi_stream_count: 0,
            idle_timeout_ms: 0,
            keep_alive_interval_ms: 0,
            maximum_mtu: 0,
            conn_flow_control_window: 0,
            stream_recv_window_default: 0,
            congestion_control_algorithm: 0,
            ..settings
        };
        assert_eq!(untouched, QuicSettings::default());
    }

    #[test]
    fn settings_block_size_is_the_c_sizeof_not_140() {
        // Swift 가 MemoryLayout.size(140)를 넘겨 msquic 이 settings 를 거절했던
        // 회귀: C sizeof 는 꼬리 패딩 포함 144 다.
        assert_eq!(std::mem::size_of::<QuicSettings>(), 144);
    }
}
