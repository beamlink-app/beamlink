//! `src/ffi.rs` 의 `#[repr(C)]` 선언이 pinned msquic v2.6.4 헤더와 같은지,
//! clang 이 잰 골든(`tools/parity/msquic-layout`)과 양방향으로 비교한다.

use std::collections::BTreeMap;
use std::mem::{offset_of, size_of};

use beamlink_quic::ffi::*;

const GOLDEN: &str = include_str!("golden/msquic_layout.txt");

fn golden() -> BTreeMap<String, String> {
    let mut records = BTreeMap::new();
    for line in GOLDEN
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let mut parts = line.splitn(3, ' ');
        let kind = parts.next().unwrap();
        let name = parts.next().unwrap();
        let value = parts.next().unwrap();
        records.insert(format!("{kind} {name}"), value.to_string());
    }
    records
}

fn bit(byte: usize, mask: u8) -> String {
    format!("{byte} 0x{mask:02x}")
}

fn is_set_bit(flag: u64) -> String {
    let index = flag.trailing_zeros() as usize;
    bit(index / 8, 1 << (index % 8))
}

fn rust() -> BTreeMap<String, String> {
    let mut records = BTreeMap::new();
    let mut put = |key: &str, value: String| {
        records.insert(key.to_string(), value);
    };
    let size = |value: usize| value.to_string();

    put("size QUIC_BUFFER", size(size_of::<QuicBuffer>()));
    put(
        "offset QUIC_BUFFER.Length",
        size(offset_of!(QuicBuffer, length)),
    );
    put(
        "offset QUIC_BUFFER.Buffer",
        size(offset_of!(QuicBuffer, buffer)),
    );

    put(
        "size QUIC_REGISTRATION_CONFIG",
        size(size_of::<QuicRegistrationConfig>()),
    );
    put(
        "offset QUIC_REGISTRATION_CONFIG.AppName",
        size(offset_of!(QuicRegistrationConfig, app_name)),
    );
    put(
        "offset QUIC_REGISTRATION_CONFIG.ExecutionProfile",
        size(offset_of!(QuicRegistrationConfig, execution_profile)),
    );

    put(
        "size QUIC_CERTIFICATE_FILE",
        size(size_of::<QuicCertificateFile>()),
    );
    put(
        "offset QUIC_CERTIFICATE_FILE.PrivateKeyFile",
        size(offset_of!(QuicCertificateFile, private_key_file)),
    );
    put(
        "offset QUIC_CERTIFICATE_FILE.CertificateFile",
        size(offset_of!(QuicCertificateFile, certificate_file)),
    );

    put(
        "size QUIC_CREDENTIAL_CONFIG",
        size(size_of::<QuicCredentialConfig>()),
    );
    for (field, offset) in [
        ("Type", offset_of!(QuicCredentialConfig, credential_type)),
        ("Flags", offset_of!(QuicCredentialConfig, flags)),
        (
            "CertificateFile",
            offset_of!(QuicCredentialConfig, certificate),
        ),
        ("Principal", offset_of!(QuicCredentialConfig, principal)),
        ("Reserved", offset_of!(QuicCredentialConfig, reserved)),
        (
            "AsyncHandler",
            offset_of!(QuicCredentialConfig, async_handler),
        ),
        (
            "AllowedCipherSuites",
            offset_of!(QuicCredentialConfig, allowed_cipher_suites),
        ),
        (
            "CaCertificateFile",
            offset_of!(QuicCredentialConfig, ca_certificate_file),
        ),
    ] {
        put(
            &format!("offset QUIC_CREDENTIAL_CONFIG.{field}"),
            size(offset),
        );
    }

    put("size QUIC_SETTINGS", size(size_of::<QuicSettings>()));
    for (field, offset) in [
        ("IsSetFlags", offset_of!(QuicSettings, is_set_flags)),
        (
            "MaxBytesPerKey",
            offset_of!(QuicSettings, max_bytes_per_key),
        ),
        (
            "HandshakeIdleTimeoutMs",
            offset_of!(QuicSettings, handshake_idle_timeout_ms),
        ),
        ("IdleTimeoutMs", offset_of!(QuicSettings, idle_timeout_ms)),
        (
            "MtuDiscoverySearchCompleteTimeoutUs",
            offset_of!(QuicSettings, mtu_discovery_search_complete_timeout_us),
        ),
        (
            "TlsClientMaxSendBuffer",
            offset_of!(QuicSettings, tls_client_max_send_buffer),
        ),
        (
            "TlsServerMaxSendBuffer",
            offset_of!(QuicSettings, tls_server_max_send_buffer),
        ),
        (
            "StreamRecvWindowDefault",
            offset_of!(QuicSettings, stream_recv_window_default),
        ),
        (
            "StreamRecvBufferDefault",
            offset_of!(QuicSettings, stream_recv_buffer_default),
        ),
        (
            "ConnFlowControlWindow",
            offset_of!(QuicSettings, conn_flow_control_window),
        ),
        (
            "MaxWorkerQueueDelayUs",
            offset_of!(QuicSettings, max_worker_queue_delay_us),
        ),
        (
            "MaxStatelessOperations",
            offset_of!(QuicSettings, max_stateless_operations),
        ),
        (
            "InitialWindowPackets",
            offset_of!(QuicSettings, initial_window_packets),
        ),
        (
            "SendIdleTimeoutMs",
            offset_of!(QuicSettings, send_idle_timeout_ms),
        ),
        ("InitialRttMs", offset_of!(QuicSettings, initial_rtt_ms)),
        ("MaxAckDelayMs", offset_of!(QuicSettings, max_ack_delay_ms)),
        (
            "DisconnectTimeoutMs",
            offset_of!(QuicSettings, disconnect_timeout_ms),
        ),
        (
            "KeepAliveIntervalMs",
            offset_of!(QuicSettings, keep_alive_interval_ms),
        ),
        (
            "CongestionControlAlgorithm",
            offset_of!(QuicSettings, congestion_control_algorithm),
        ),
        (
            "PeerBidiStreamCount",
            offset_of!(QuicSettings, peer_bidi_stream_count),
        ),
        (
            "PeerUnidiStreamCount",
            offset_of!(QuicSettings, peer_unidi_stream_count),
        ),
        (
            "MaxBindingStatelessOperations",
            offset_of!(QuicSettings, max_binding_stateless_operations),
        ),
        (
            "StatelessOperationExpirationMs",
            offset_of!(QuicSettings, stateless_operation_expiration_ms),
        ),
        ("MinimumMtu", offset_of!(QuicSettings, minimum_mtu)),
        ("MaximumMtu", offset_of!(QuicSettings, maximum_mtu)),
        (
            "MaxOperationsPerDrain",
            offset_of!(QuicSettings, max_operations_per_drain),
        ),
        (
            "MtuDiscoveryMissingProbeCount",
            offset_of!(QuicSettings, mtu_discovery_missing_probe_count),
        ),
        (
            "DestCidUpdateIdleTimeoutMs",
            offset_of!(QuicSettings, dest_cid_update_idle_timeout_ms),
        ),
        ("Flags", offset_of!(QuicSettings, flags)),
        (
            "StreamRecvWindowBidiLocalDefault",
            offset_of!(QuicSettings, stream_recv_window_bidi_local_default),
        ),
        (
            "StreamRecvWindowBidiRemoteDefault",
            offset_of!(QuicSettings, stream_recv_window_bidi_remote_default),
        ),
        (
            "StreamRecvWindowUnidiDefault",
            offset_of!(QuicSettings, stream_recv_window_unidi_default),
        ),
    ] {
        put(&format!("offset QUIC_SETTINGS.{field}"), size(offset));
    }
    for (field, flag) in [
        ("IdleTimeoutMs", is_set::IDLE_TIMEOUT_MS),
        (
            "StreamRecvWindowDefault",
            is_set::STREAM_RECV_WINDOW_DEFAULT,
        ),
        ("ConnFlowControlWindow", is_set::CONN_FLOW_CONTROL_WINDOW),
        ("KeepAliveIntervalMs", is_set::KEEP_ALIVE_INTERVAL_MS),
        (
            "CongestionControlAlgorithm",
            is_set::CONGESTION_CONTROL_ALGORITHM,
        ),
        ("PeerBidiStreamCount", is_set::PEER_BIDI_STREAM_COUNT),
        ("MaximumMtu", is_set::MAXIMUM_MTU),
        ("DatagramReceiveEnabled", is_set::DATAGRAM_RECEIVE_ENABLED),
    ] {
        put(
            &format!("bit QUIC_SETTINGS.IsSet.{field}"),
            is_set_bit(flag),
        );
    }
    // feature_flags 는 MaximumMtu 바로 뒤 bitfield 바이트.
    put(
        "bit QUIC_SETTINGS.DatagramReceiveEnabled",
        bit(
            offset_of!(QuicSettings, feature_flags),
            SETTINGS_FEATURE_DATAGRAM_RECEIVE_ENABLED,
        ),
    );

    put("size QUIC_ADDR", size(size_of::<QuicAddr>()));
    put(
        "offset QUIC_ADDR.Ipv4.sin_port",
        size(offset_of!(QuicAddr, ipv4) + offset_of!(libc::sockaddr_in, sin_port)),
    );
    put(
        "offset QUIC_ADDR.Ipv4.sin_addr",
        size(offset_of!(QuicAddr, ipv4) + offset_of!(libc::sockaddr_in, sin_addr)),
    );
    put(
        "offset QUIC_ADDR.Ipv6.sin6_port",
        size(offset_of!(QuicAddr, ipv6) + offset_of!(libc::sockaddr_in6, sin6_port)),
    );
    put(
        "offset QUIC_ADDR.Ipv6.sin6_addr",
        size(offset_of!(QuicAddr, ipv6) + offset_of!(libc::sockaddr_in6, sin6_addr)),
    );

    put(
        "offset QUIC_NEW_CONNECTION_INFO.QuicVersion",
        size(offset_of!(QuicNewConnectionInfo, quic_version)),
    );
    put(
        "offset QUIC_NEW_CONNECTION_INFO.LocalAddress",
        size(offset_of!(QuicNewConnectionInfo, local_address)),
    );
    put(
        "offset QUIC_NEW_CONNECTION_INFO.RemoteAddress",
        size(offset_of!(QuicNewConnectionInfo, remote_address)),
    );

    let listener = offset_of!(QuicListenerEvent, new_connection);
    put(
        "offset QUIC_LISTENER_EVENT.Type",
        size(offset_of!(QuicListenerEvent, event_type)),
    );
    put(
        "offset QUIC_LISTENER_EVENT.NEW_CONNECTION.Info",
        size(listener + offset_of!(ListenerNewConnection, info)),
    );
    put(
        "offset QUIC_LISTENER_EVENT.NEW_CONNECTION.Connection",
        size(listener + offset_of!(ListenerNewConnection, connection)),
    );

    let connection = offset_of!(QuicConnectionEvent, payload);
    put(
        "offset QUIC_CONNECTION_EVENT.Type",
        size(offset_of!(QuicConnectionEvent, event_type)),
    );
    for (field, offset) in [
        (
            "SHUTDOWN_INITIATED_BY_TRANSPORT.Status",
            offset_of!(ConnectionShutdownByTransport, status),
        ),
        (
            "SHUTDOWN_INITIATED_BY_TRANSPORT.ErrorCode",
            offset_of!(ConnectionShutdownByTransport, error_code),
        ),
        (
            "SHUTDOWN_INITIATED_BY_PEER.ErrorCode",
            offset_of!(ConnectionShutdownByPeer, error_code),
        ),
        (
            "PEER_STREAM_STARTED.Stream",
            offset_of!(ConnectionPeerStreamStarted, stream),
        ),
        (
            "PEER_STREAM_STARTED.Flags",
            offset_of!(ConnectionPeerStreamStarted, flags),
        ),
        (
            "DATAGRAM_RECEIVED.Buffer",
            offset_of!(ConnectionDatagramReceived, buffer),
        ),
        (
            "DATAGRAM_RECEIVED.Flags",
            offset_of!(ConnectionDatagramReceived, flags),
        ),
        (
            "DATAGRAM_SEND_STATE_CHANGED.ClientContext",
            offset_of!(ConnectionDatagramSendStateChanged, client_context),
        ),
        (
            "DATAGRAM_SEND_STATE_CHANGED.State",
            offset_of!(ConnectionDatagramSendStateChanged, state),
        ),
    ] {
        put(
            &format!("offset QUIC_CONNECTION_EVENT.{field}"),
            size(connection + offset),
        );
    }
    let connection_flags = connection + offset_of!(ConnectionShutdownComplete, flags);
    put(
        "bit QUIC_CONNECTION_EVENT.SHUTDOWN_COMPLETE.HandshakeCompleted",
        bit(
            connection_flags,
            CONNECTION_SHUTDOWN_COMPLETE_HANDSHAKE_COMPLETED,
        ),
    );
    put(
        "bit QUIC_CONNECTION_EVENT.SHUTDOWN_COMPLETE.AppCloseInProgress",
        bit(
            connection_flags,
            CONNECTION_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS,
        ),
    );

    let stream = offset_of!(QuicStreamEvent, payload);
    put(
        "offset QUIC_STREAM_EVENT.Type",
        size(offset_of!(QuicStreamEvent, event_type)),
    );
    for (field, offset) in [
        (
            "START_COMPLETE.Status",
            offset_of!(StreamStartComplete, status),
        ),
        ("START_COMPLETE.ID", offset_of!(StreamStartComplete, id)),
        (
            "RECEIVE.AbsoluteOffset",
            offset_of!(StreamReceive, absolute_offset),
        ),
        (
            "RECEIVE.TotalBufferLength",
            offset_of!(StreamReceive, total_buffer_length),
        ),
        ("RECEIVE.Buffers", offset_of!(StreamReceive, buffers)),
        (
            "RECEIVE.BufferCount",
            offset_of!(StreamReceive, buffer_count),
        ),
        ("RECEIVE.Flags", offset_of!(StreamReceive, flags)),
        (
            "SEND_COMPLETE.Canceled",
            offset_of!(StreamSendComplete, canceled),
        ),
        (
            "SEND_COMPLETE.ClientContext",
            offset_of!(StreamSendComplete, client_context),
        ),
        (
            "SHUTDOWN_COMPLETE.ConnectionShutdown",
            offset_of!(StreamShutdownComplete, connection_shutdown),
        ),
    ] {
        put(
            &format!("offset QUIC_STREAM_EVENT.{field}"),
            size(stream + offset),
        );
    }
    put(
        "bit QUIC_STREAM_EVENT.SHUTDOWN_COMPLETE.AppCloseInProgress",
        bit(
            stream + offset_of!(StreamShutdownComplete, flags),
            STREAM_SHUTDOWN_COMPLETE_APP_CLOSE_IN_PROGRESS,
        ),
    );

    for (field, offset) in [
        ("SetContext", offset_of!(QuicApiTable, set_context)),
        ("GetContext", offset_of!(QuicApiTable, get_context)),
        (
            "SetCallbackHandler",
            offset_of!(QuicApiTable, set_callback_handler),
        ),
        ("SetParam", offset_of!(QuicApiTable, set_param)),
        ("GetParam", offset_of!(QuicApiTable, get_param)),
        (
            "RegistrationOpen",
            offset_of!(QuicApiTable, registration_open),
        ),
        (
            "RegistrationClose",
            offset_of!(QuicApiTable, registration_close),
        ),
        (
            "RegistrationShutdown",
            offset_of!(QuicApiTable, registration_shutdown),
        ),
        (
            "ConfigurationOpen",
            offset_of!(QuicApiTable, configuration_open),
        ),
        (
            "ConfigurationClose",
            offset_of!(QuicApiTable, configuration_close),
        ),
        (
            "ConfigurationLoadCredential",
            offset_of!(QuicApiTable, configuration_load_credential),
        ),
        ("ListenerOpen", offset_of!(QuicApiTable, listener_open)),
        ("ListenerClose", offset_of!(QuicApiTable, listener_close)),
        ("ListenerStart", offset_of!(QuicApiTable, listener_start)),
        ("ListenerStop", offset_of!(QuicApiTable, listener_stop)),
        ("ConnectionOpen", offset_of!(QuicApiTable, connection_open)),
        (
            "ConnectionClose",
            offset_of!(QuicApiTable, connection_close),
        ),
        (
            "ConnectionShutdown",
            offset_of!(QuicApiTable, connection_shutdown),
        ),
        (
            "ConnectionStart",
            offset_of!(QuicApiTable, connection_start),
        ),
        (
            "ConnectionSetConfiguration",
            offset_of!(QuicApiTable, connection_set_configuration),
        ),
        (
            "ConnectionSendResumptionTicket",
            offset_of!(QuicApiTable, connection_send_resumption_ticket),
        ),
        ("StreamOpen", offset_of!(QuicApiTable, stream_open)),
        ("StreamClose", offset_of!(QuicApiTable, stream_close)),
        ("StreamStart", offset_of!(QuicApiTable, stream_start)),
        ("StreamShutdown", offset_of!(QuicApiTable, stream_shutdown)),
        ("StreamSend", offset_of!(QuicApiTable, stream_send)),
        (
            "StreamReceiveComplete",
            offset_of!(QuicApiTable, stream_receive_complete),
        ),
        (
            "StreamReceiveSetEnabled",
            offset_of!(QuicApiTable, stream_receive_set_enabled),
        ),
        ("DatagramSend", offset_of!(QuicApiTable, datagram_send)),
    ] {
        put(&format!("offset QUIC_API_TABLE.{field}"), size(offset));
    }

    for (name, value) in [
        ("QUIC_API_VERSION_2", i64::from(QUIC_API_VERSION_2)),
        ("QUIC_STATUS_SUCCESS", i64::from(QUIC_STATUS_SUCCESS)),
        ("QUIC_STATUS_PENDING", i64::from(QUIC_STATUS_PENDING)),
        (
            "QUIC_STATUS_INVALID_PARAMETER",
            i64::from(QUIC_STATUS_INVALID_PARAMETER),
        ),
        (
            "QUIC_STATUS_INTERNAL_ERROR",
            i64::from(QUIC_STATUS_INTERNAL_ERROR),
        ),
        (
            "QUIC_STATUS_PROTOCOL_ERROR",
            i64::from(QUIC_STATUS_PROTOCOL_ERROR),
        ),
        (
            "QUIC_STATUS_NOT_SUPPORTED",
            i64::from(QUIC_STATUS_NOT_SUPPORTED),
        ),
        (
            "QUIC_STATUS_HANDSHAKE_FAILURE",
            i64::from(QUIC_STATUS_HANDSHAKE_FAILURE),
        ),
        (
            "QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME",
            i64::from(QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME),
        ),
        (
            "QUIC_CREDENTIAL_TYPE_NONE",
            i64::from(QUIC_CREDENTIAL_TYPE_NONE),
        ),
        (
            "QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE",
            i64::from(QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE),
        ),
        (
            "QUIC_CREDENTIAL_FLAG_CLIENT",
            i64::from(QUIC_CREDENTIAL_FLAG_CLIENT),
        ),
        (
            "QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION",
            i64::from(QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION),
        ),
        (
            "QUIC_CONNECTION_SHUTDOWN_FLAG_NONE",
            i64::from(QUIC_CONNECTION_SHUTDOWN_FLAG_NONE),
        ),
        (
            "QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT",
            i64::from(QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT),
        ),
        (
            "QUIC_STREAM_OPEN_FLAG_NONE",
            i64::from(QUIC_STREAM_OPEN_FLAG_NONE),
        ),
        (
            "QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL",
            i64::from(QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL),
        ),
        (
            "QUIC_STREAM_START_FLAG_IMMEDIATE",
            i64::from(QUIC_STREAM_START_FLAG_IMMEDIATE),
        ),
        (
            "QUIC_STREAM_SHUTDOWN_FLAG_GRACEFUL",
            i64::from(QUIC_STREAM_SHUTDOWN_FLAG_GRACEFUL),
        ),
        (
            "QUIC_STREAM_SHUTDOWN_FLAG_ABORT",
            i64::from(QUIC_STREAM_SHUTDOWN_FLAG_ABORT),
        ),
        ("QUIC_SEND_FLAG_NONE", i64::from(QUIC_SEND_FLAG_NONE)),
        (
            "QUIC_DATAGRAM_SEND_LOST_DISCARDED",
            i64::from(QUIC_DATAGRAM_SEND_LOST_DISCARDED),
        ),
        (
            "QUIC_CONGESTION_CONTROL_ALGORITHM_BBR",
            i64::from(QUIC_CONGESTION_CONTROL_ALGORITHM_BBR),
        ),
        (
            "QUIC_PARAM_STREAM_PRIORITY",
            i64::from(QUIC_PARAM_STREAM_PRIORITY),
        ),
        (
            "QUIC_PARAM_LISTENER_LOCAL_ADDRESS",
            i64::from(QUIC_PARAM_LISTENER_LOCAL_ADDRESS),
        ),
        (
            "QUIC_LISTENER_EVENT_NEW_CONNECTION",
            i64::from(QUIC_LISTENER_EVENT_NEW_CONNECTION),
        ),
        (
            "QUIC_CONNECTION_EVENT_CONNECTED",
            i64::from(QUIC_CONNECTION_EVENT_CONNECTED),
        ),
        (
            "QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT",
            i64::from(QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT),
        ),
        (
            "QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER",
            i64::from(QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER),
        ),
        (
            "QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE",
            i64::from(QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE),
        ),
        (
            "QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED",
            i64::from(QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED),
        ),
        (
            "QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED",
            i64::from(QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED),
        ),
        (
            "QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED",
            i64::from(QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED),
        ),
        (
            "QUIC_STREAM_EVENT_START_COMPLETE",
            i64::from(QUIC_STREAM_EVENT_START_COMPLETE),
        ),
        (
            "QUIC_STREAM_EVENT_RECEIVE",
            i64::from(QUIC_STREAM_EVENT_RECEIVE),
        ),
        (
            "QUIC_STREAM_EVENT_SEND_COMPLETE",
            i64::from(QUIC_STREAM_EVENT_SEND_COMPLETE),
        ),
        (
            "QUIC_STREAM_EVENT_PEER_SEND_ABORTED",
            i64::from(QUIC_STREAM_EVENT_PEER_SEND_ABORTED),
        ),
        (
            "QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED",
            i64::from(QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED),
        ),
        (
            "QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE",
            i64::from(QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE),
        ),
        (
            "QUIC_STREAM_EVENT_IDEAL_SEND_BUFFER_SIZE",
            i64::from(QUIC_STREAM_EVENT_IDEAL_SEND_BUFFER_SIZE),
        ),
    ] {
        put(&format!("const {name}"), value.to_string());
    }
    records
}

#[test]
fn rust_declarations_match_the_msquic_header_golden() {
    let golden = golden();
    let rust = rust();
    let mut mismatches = Vec::new();
    for (key, expected) in &golden {
        match rust.get(key) {
            Some(actual) if actual == expected => {}
            Some(actual) => mismatches.push(format!("{key}: header {expected}, rust {actual}")),
            None => mismatches.push(format!("{key}: not checked on the Rust side")),
        }
    }
    for key in rust.keys().filter(|key| !golden.contains_key(*key)) {
        mismatches.push(format!("{key}: missing from the golden"));
    }
    assert!(
        mismatches.is_empty(),
        "layout mismatches:\n{}",
        mismatches.join("\n")
    );
    assert_eq!(golden.len(), 164);
}

#[test]
fn status_helpers_follow_quic_failed() {
    assert!(!status_failed(QUIC_STATUS_SUCCESS));
    assert!(!status_failed(QUIC_STATUS_PENDING));
    assert!(status_failed(QUIC_STATUS_INVALID_PARAMETER));
    assert_eq!(status_hex(QUIC_STATUS_PENDING), "0xfffffffe");
    assert_eq!(status_hex(QUIC_STATUS_PROTOCOL_ERROR), "0x64");
}
