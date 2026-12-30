/*
 * msquic v2.6.4 헤더의 구조체 레이아웃·상수를 C 컴파일러로 직접 재서 출력한다.
 *
 * crates/beamlink-quic/src/ffi.rs 의 #[repr(C)] 선언이 헤더와 같은지
 * tests/ffi_layout.rs 가 이 출력(골든)과 비교한다. 코어 dylib 은
 * QUIC_API_ENABLE_PREVIEW_FEATURES 를 켜고 빌드되므로 같은 매크로로 잰다.
 *
 * 출력 형식(한 줄 한 레코드):
 *   size <TYPE> <bytes>
 *   offset <TYPE>.<FIELD> <bytes>
 *   bit <TYPE>.<FIELD> <byte offset> <mask>   (bitfield: 1로 세운 바이트 위치)
 *   const <NAME> <signed decimal>
 */
#define QUIC_API_ENABLE_PREVIEW_FEATURES 1
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <msquic.h>

#define SIZE(T) printf("size %s %zu\n", #T, sizeof(T))
#define OFF(T, F) printf("offset %s.%s %zu\n", #T, #F, offsetof(T, F))
#define CONST(N) printf("const %s %lld\n", #N, (long long)(N))

/* bitfield 하나만 1로 세우고 0이 아닌 바이트 위치·값을 찾는다. */
#define BIT(T, F)                                                          \
    do {                                                                   \
        T probe;                                                           \
        memset(&probe, 0, sizeof(probe));                                  \
        probe.F = 1;                                                       \
        const unsigned char *raw = (const unsigned char *)&probe;          \
        for (size_t i = 0; i < sizeof(probe); i++) {                       \
            if (raw[i] != 0) {                                             \
                printf("bit %s.%s %zu 0x%02x\n", #T, #F, i, raw[i]);       \
            }                                                              \
        }                                                                  \
    } while (0)

int main(void) {
    SIZE(QUIC_BUFFER);
    OFF(QUIC_BUFFER, Length);
    OFF(QUIC_BUFFER, Buffer);

    SIZE(QUIC_REGISTRATION_CONFIG);
    OFF(QUIC_REGISTRATION_CONFIG, AppName);
    OFF(QUIC_REGISTRATION_CONFIG, ExecutionProfile);

    SIZE(QUIC_CERTIFICATE_FILE);
    OFF(QUIC_CERTIFICATE_FILE, PrivateKeyFile);
    OFF(QUIC_CERTIFICATE_FILE, CertificateFile);

    SIZE(QUIC_CREDENTIAL_CONFIG);
    OFF(QUIC_CREDENTIAL_CONFIG, Type);
    OFF(QUIC_CREDENTIAL_CONFIG, Flags);
    OFF(QUIC_CREDENTIAL_CONFIG, CertificateFile);
    OFF(QUIC_CREDENTIAL_CONFIG, Principal);
    OFF(QUIC_CREDENTIAL_CONFIG, Reserved);
    OFF(QUIC_CREDENTIAL_CONFIG, AsyncHandler);
    OFF(QUIC_CREDENTIAL_CONFIG, AllowedCipherSuites);
    OFF(QUIC_CREDENTIAL_CONFIG, CaCertificateFile);

    SIZE(QUIC_SETTINGS);
    OFF(QUIC_SETTINGS, IsSetFlags);
    OFF(QUIC_SETTINGS, MaxBytesPerKey);
    OFF(QUIC_SETTINGS, HandshakeIdleTimeoutMs);
    OFF(QUIC_SETTINGS, IdleTimeoutMs);
    OFF(QUIC_SETTINGS, MtuDiscoverySearchCompleteTimeoutUs);
    OFF(QUIC_SETTINGS, TlsClientMaxSendBuffer);
    OFF(QUIC_SETTINGS, TlsServerMaxSendBuffer);
    OFF(QUIC_SETTINGS, StreamRecvWindowDefault);
    OFF(QUIC_SETTINGS, StreamRecvBufferDefault);
    OFF(QUIC_SETTINGS, ConnFlowControlWindow);
    OFF(QUIC_SETTINGS, MaxWorkerQueueDelayUs);
    OFF(QUIC_SETTINGS, MaxStatelessOperations);
    OFF(QUIC_SETTINGS, InitialWindowPackets);
    OFF(QUIC_SETTINGS, SendIdleTimeoutMs);
    OFF(QUIC_SETTINGS, InitialRttMs);
    OFF(QUIC_SETTINGS, MaxAckDelayMs);
    OFF(QUIC_SETTINGS, DisconnectTimeoutMs);
    OFF(QUIC_SETTINGS, KeepAliveIntervalMs);
    OFF(QUIC_SETTINGS, CongestionControlAlgorithm);
    OFF(QUIC_SETTINGS, PeerBidiStreamCount);
    OFF(QUIC_SETTINGS, PeerUnidiStreamCount);
    OFF(QUIC_SETTINGS, MaxBindingStatelessOperations);
    OFF(QUIC_SETTINGS, StatelessOperationExpirationMs);
    OFF(QUIC_SETTINGS, MinimumMtu);
    OFF(QUIC_SETTINGS, MaximumMtu);
    OFF(QUIC_SETTINGS, MaxOperationsPerDrain);
    OFF(QUIC_SETTINGS, MtuDiscoveryMissingProbeCount);
    OFF(QUIC_SETTINGS, DestCidUpdateIdleTimeoutMs);
    OFF(QUIC_SETTINGS, Flags);
    OFF(QUIC_SETTINGS, StreamRecvWindowBidiLocalDefault);
    OFF(QUIC_SETTINGS, StreamRecvWindowBidiRemoteDefault);
    OFF(QUIC_SETTINGS, StreamRecvWindowUnidiDefault);
    BIT(QUIC_SETTINGS, IsSet.IdleTimeoutMs);
    BIT(QUIC_SETTINGS, IsSet.StreamRecvWindowDefault);
    BIT(QUIC_SETTINGS, IsSet.ConnFlowControlWindow);
    BIT(QUIC_SETTINGS, IsSet.KeepAliveIntervalMs);
    BIT(QUIC_SETTINGS, IsSet.CongestionControlAlgorithm);
    BIT(QUIC_SETTINGS, IsSet.PeerBidiStreamCount);
    BIT(QUIC_SETTINGS, IsSet.MaximumMtu);
    BIT(QUIC_SETTINGS, IsSet.DatagramReceiveEnabled);
    BIT(QUIC_SETTINGS, DatagramReceiveEnabled);

    SIZE(QUIC_ADDR);
    OFF(QUIC_ADDR, Ipv4.sin_port);
    OFF(QUIC_ADDR, Ipv4.sin_addr);
    OFF(QUIC_ADDR, Ipv6.sin6_port);
    OFF(QUIC_ADDR, Ipv6.sin6_addr);

    OFF(QUIC_NEW_CONNECTION_INFO, QuicVersion);
    OFF(QUIC_NEW_CONNECTION_INFO, LocalAddress);
    OFF(QUIC_NEW_CONNECTION_INFO, RemoteAddress);

    OFF(QUIC_LISTENER_EVENT, Type);
    OFF(QUIC_LISTENER_EVENT, NEW_CONNECTION.Info);
    OFF(QUIC_LISTENER_EVENT, NEW_CONNECTION.Connection);

    OFF(QUIC_CONNECTION_EVENT, Type);
    OFF(QUIC_CONNECTION_EVENT, SHUTDOWN_INITIATED_BY_TRANSPORT.Status);
    OFF(QUIC_CONNECTION_EVENT, SHUTDOWN_INITIATED_BY_TRANSPORT.ErrorCode);
    OFF(QUIC_CONNECTION_EVENT, SHUTDOWN_INITIATED_BY_PEER.ErrorCode);
    OFF(QUIC_CONNECTION_EVENT, PEER_STREAM_STARTED.Stream);
    OFF(QUIC_CONNECTION_EVENT, PEER_STREAM_STARTED.Flags);
    OFF(QUIC_CONNECTION_EVENT, DATAGRAM_RECEIVED.Buffer);
    OFF(QUIC_CONNECTION_EVENT, DATAGRAM_RECEIVED.Flags);
    OFF(QUIC_CONNECTION_EVENT, DATAGRAM_SEND_STATE_CHANGED.ClientContext);
    OFF(QUIC_CONNECTION_EVENT, DATAGRAM_SEND_STATE_CHANGED.State);
    BIT(QUIC_CONNECTION_EVENT, SHUTDOWN_COMPLETE.HandshakeCompleted);
    BIT(QUIC_CONNECTION_EVENT, SHUTDOWN_COMPLETE.AppCloseInProgress);

    OFF(QUIC_STREAM_EVENT, Type);
    OFF(QUIC_STREAM_EVENT, START_COMPLETE.Status);
    OFF(QUIC_STREAM_EVENT, START_COMPLETE.ID);
    OFF(QUIC_STREAM_EVENT, RECEIVE.AbsoluteOffset);
    OFF(QUIC_STREAM_EVENT, RECEIVE.TotalBufferLength);
    OFF(QUIC_STREAM_EVENT, RECEIVE.Buffers);
    OFF(QUIC_STREAM_EVENT, RECEIVE.BufferCount);
    OFF(QUIC_STREAM_EVENT, RECEIVE.Flags);
    OFF(QUIC_STREAM_EVENT, SEND_COMPLETE.Canceled);
    OFF(QUIC_STREAM_EVENT, SEND_COMPLETE.ClientContext);
    OFF(QUIC_STREAM_EVENT, SHUTDOWN_COMPLETE.ConnectionShutdown);
    BIT(QUIC_STREAM_EVENT, SHUTDOWN_COMPLETE.AppCloseInProgress);

    OFF(QUIC_API_TABLE, SetContext);
    OFF(QUIC_API_TABLE, GetContext);
    OFF(QUIC_API_TABLE, SetCallbackHandler);
    OFF(QUIC_API_TABLE, SetParam);
    OFF(QUIC_API_TABLE, GetParam);
    OFF(QUIC_API_TABLE, RegistrationOpen);
    OFF(QUIC_API_TABLE, RegistrationClose);
    OFF(QUIC_API_TABLE, RegistrationShutdown);
    OFF(QUIC_API_TABLE, ConfigurationOpen);
    OFF(QUIC_API_TABLE, ConfigurationClose);
    OFF(QUIC_API_TABLE, ConfigurationLoadCredential);
    OFF(QUIC_API_TABLE, ListenerOpen);
    OFF(QUIC_API_TABLE, ListenerClose);
    OFF(QUIC_API_TABLE, ListenerStart);
    OFF(QUIC_API_TABLE, ListenerStop);
    OFF(QUIC_API_TABLE, ConnectionOpen);
    OFF(QUIC_API_TABLE, ConnectionClose);
    OFF(QUIC_API_TABLE, ConnectionShutdown);
    OFF(QUIC_API_TABLE, ConnectionStart);
    OFF(QUIC_API_TABLE, ConnectionSetConfiguration);
    OFF(QUIC_API_TABLE, ConnectionSendResumptionTicket);
    OFF(QUIC_API_TABLE, StreamOpen);
    OFF(QUIC_API_TABLE, StreamClose);
    OFF(QUIC_API_TABLE, StreamStart);
    OFF(QUIC_API_TABLE, StreamShutdown);
    OFF(QUIC_API_TABLE, StreamSend);
    OFF(QUIC_API_TABLE, StreamReceiveComplete);
    OFF(QUIC_API_TABLE, StreamReceiveSetEnabled);
    OFF(QUIC_API_TABLE, DatagramSend);

    CONST(QUIC_API_VERSION_2);
    CONST(QUIC_STATUS_SUCCESS);
    CONST(QUIC_STATUS_PENDING);
    CONST(QUIC_STATUS_INVALID_PARAMETER);
    CONST(QUIC_STATUS_INTERNAL_ERROR);
    CONST(QUIC_STATUS_PROTOCOL_ERROR);
    CONST(QUIC_STATUS_NOT_SUPPORTED);
    CONST(QUIC_STATUS_HANDSHAKE_FAILURE);
    CONST(QUIC_EXECUTION_PROFILE_TYPE_REAL_TIME);
    CONST(QUIC_CREDENTIAL_TYPE_NONE);
    CONST(QUIC_CREDENTIAL_TYPE_CERTIFICATE_FILE);
    CONST(QUIC_CREDENTIAL_FLAG_CLIENT);
    CONST(QUIC_CREDENTIAL_FLAG_NO_CERTIFICATE_VALIDATION);
    CONST(QUIC_CONNECTION_SHUTDOWN_FLAG_NONE);
    CONST(QUIC_CONNECTION_SHUTDOWN_FLAG_SILENT);
    CONST(QUIC_STREAM_OPEN_FLAG_NONE);
    CONST(QUIC_STREAM_OPEN_FLAG_UNIDIRECTIONAL);
    CONST(QUIC_STREAM_START_FLAG_IMMEDIATE);
    CONST(QUIC_STREAM_SHUTDOWN_FLAG_GRACEFUL);
    CONST(QUIC_STREAM_SHUTDOWN_FLAG_ABORT);
    CONST(QUIC_SEND_FLAG_NONE);
    CONST(QUIC_DATAGRAM_SEND_LOST_DISCARDED);
    CONST(QUIC_CONGESTION_CONTROL_ALGORITHM_BBR);
    CONST(QUIC_PARAM_STREAM_PRIORITY);
    CONST(QUIC_PARAM_LISTENER_LOCAL_ADDRESS);
    CONST(QUIC_LISTENER_EVENT_NEW_CONNECTION);
    CONST(QUIC_CONNECTION_EVENT_CONNECTED);
    CONST(QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_TRANSPORT);
    CONST(QUIC_CONNECTION_EVENT_SHUTDOWN_INITIATED_BY_PEER);
    CONST(QUIC_CONNECTION_EVENT_SHUTDOWN_COMPLETE);
    CONST(QUIC_CONNECTION_EVENT_PEER_STREAM_STARTED);
    CONST(QUIC_CONNECTION_EVENT_DATAGRAM_RECEIVED);
    CONST(QUIC_CONNECTION_EVENT_DATAGRAM_SEND_STATE_CHANGED);
    CONST(QUIC_STREAM_EVENT_START_COMPLETE);
    CONST(QUIC_STREAM_EVENT_RECEIVE);
    CONST(QUIC_STREAM_EVENT_SEND_COMPLETE);
    CONST(QUIC_STREAM_EVENT_PEER_SEND_ABORTED);
    CONST(QUIC_STREAM_EVENT_PEER_RECEIVE_ABORTED);
    CONST(QUIC_STREAM_EVENT_SHUTDOWN_COMPLETE);
    CONST(QUIC_STREAM_EVENT_IDEAL_SEND_BUFFER_SIZE);
    return 0;
}
