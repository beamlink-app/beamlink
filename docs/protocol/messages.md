# BeamLink Messages Contract

## Encoding

Control messages use UTF-8 JSON over the reliable QUIC stream. Every message is prefixed by a 32-bit unsigned big-endian byte length.

All control messages include:

| Field | Type | Rule |
|---|---|---|
| `type` | String | One of the message types in this document. |
| `protocol_version` | UInt16 | Must be `2`. |
| `session_id` | UUID string | Required after the host assigns a session. |
| `timestamp_us` | UInt64 | Sender wall or monotonic event time in microseconds. |

Unknown message types or wrong versions are fatal protocol errors.

## QR pairing payload

macOS renders the local-only pairing QR code as UTF-8 JSON. The connection coordinates do not grant trust by themselves. The on-screen QR also carries an optional single-use `pairing_secret`: whoever scanned it was in front of the Mac, so a pairing request that returns it is approved without the approval prompt.

```json
{
  "name": "MacBook Pro",
  "host": "192.168.0.9",
  "port": 49200,
  "fingerprint": "AB:CD:...",
  "protocol": "beamlink",
  "version": 1
}
```

| Field | Type | Rule |
|---|---|---|
| `name` | String | Human-readable macOS host name. |
| `host` | String | LAN host address or local DNS name. No relay/cloud endpoint. |
| `port` | UInt16 | QUIC UDP listen port. |
| `fingerprint` | String | SHA-256 public key/certificate fingerprint; user verification is mandatory. |
| `protocol` | String | Must be `beamlink`. |
| `version` | UInt16 | QR payload version, currently `1`. |
| `pairing_secret` | String | Optional. 32 random bytes, base64url without padding. Only in the QR drawn on the Mac screen (never in the copied pairing code or CLI output). Lives 10 minutes, single use: a new one replaces it after use or expiry. Clients that do not know the key ignore it. |

The Android client must verify the displayed fingerprint with explicit user approval before sending pairing messages. Trust On First Use is forbidden.

## `HELLO`

Direction: Android to macOS, then macOS to Android.

Android request fields:

| Field | Type | Rule |
|---|---|---|
| `type` | String | `HELLO` |
| `protocol_version` | UInt16 | `2` |
| `client_name` | String | Human-readable client label. |
| `supports_datagram` | Boolean | Must be `true`. |
| `requested_video_stream_id` | UInt16 | `1` for M1. |

macOS response fields:

| Field | Type | Rule |
|---|---|---|
| `type` | String | `HELLO` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | New session UUID. |
| `video_stream_id` | UInt16 | `1`. |
| `default_width` | UInt16 | `1280`. |
| `default_height` | UInt16 | `720`. |
| `default_fps` | UInt16 | `30`. |
| `target_bitrate_bps` | UInt32 | `4000000`. |

Version mismatch must return `ERROR` with `PROTOCOL_VERSION_MISMATCH` when possible and then close.

## `PAIRING_REQUEST`

Direction: Android to macOS.

Sent after scanning the QR payload and before `HELLO`. It requests explicit local pairing for a persistent Android device identity.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `PAIRING_REQUEST` |
| `protocol_version` | UInt16 | `2` |
| `device_name` | String | Human-readable Android device name; non-empty. |
| `device_id` | UUID string | Persistent Android device UUID. |
| `public_key_fingerprint` | String | SHA-256 public key fingerprint; non-empty and explicitly verified. |
| `pairing_secret` | String | Optional. The QR's `pairing_secret`, returned verbatim (QR path only). A match with the Mac's live offer burns the offer and pairs without the approval prompt; a missing, wrong or expired secret falls back to the prompt. A blocked device is rejected either way. |

Only a connection the user started may send `PAIRING_REQUEST`. Automatic reconnects without a stored token end with a re-pair notice instead, and a `PAIRING_REJECT` ends the attempt on every other address of the same Mac.

## `PAIRING_RESPONSE`

Direction: macOS to Android.

Accepts a valid local pairing request after user approval, or at once when the request carried the live QR `pairing_secret`.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `PAIRING_RESPONSE` |
| `protocol_version` | UInt16 | `2` |
| `accepted` | Boolean | `true` only after explicit macOS approval or a matching single-use QR secret. |
| `device_name` | String | Human-readable macOS host name; non-empty. |
| `message` | String | Stable user-safe status text; non-empty. |

## `PAIRING_REJECT`

Direction: macOS to Android.

Rejects a pairing request without creating trust state.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `PAIRING_REJECT` |
| `protocol_version` | UInt16 | `2` |
| `reason` | String | Stable user-safe rejection reason; non-empty. |

## `START_VIDEO`

Direction: Android to macOS.

Starts video datagrams for the active session.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `START_VIDEO` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `stream_id` | UInt16 | `1`. |

The host must start with an IDR frame containing SPS/PPS.

## `STOP_VIDEO`

Direction: Android to macOS.

Stops video datagrams without closing the control stream.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `STOP_VIDEO` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `reason` | String | Stable diagnostic text. |

## `REQUEST_KEYFRAME`

Direction: Android to macOS.

Requests the next encoded frame to be an IDR access unit with SPS/PPS.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `REQUEST_KEYFRAME` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `reason` | String | `startup`, `incomplete_frame`, `decoder_reset`, or `reconnect`. |
| `last_complete_frame_id` | UInt64 | Last frame assembled by Android, or `0`. |

The host should satisfy this on the next available frame and continue monotonic `frame_id` numbering.

## `TELEMETRY_REPORT`

Direction: Android to macOS.

Reports receive/decode state for diagnostics.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `TELEMETRY_REPORT` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `last_complete_frame_id` | UInt64 | Last assembled frame. |
| `complete_queue_depth` | UInt16 | `0...3`. |
| `inflight_frame_count` | UInt16 | `0...8`. |
| `dropped_incomplete_count` | UInt64 | Count since session start. |
| `rendered_frame_count` | UInt64 | Count since session start. |
| `decoder_ready` | Boolean | Whether MediaCodec can accept frames. |
| `rtt_ms` | UInt32 | Optional. Latest ping RTT measured by the client. |
| `jitter_ms` | UInt32 | Optional. Latest ping jitter measured by the client. |
| `packet_loss_percent` | Double | Optional. Chunk loss percent over the last report window (`-1` when unknown). |
| `decode_latency_ms` | UInt64 | Optional. Latest frame decode latency. |
| `render_latency_ms` | UInt64 | Optional. Latest frame render latency. |
| `rendered_fps` | Double | Optional. Rendered frames per second. |
| `received_fps` | Double | Optional. Received frames per second. |

## `INPUT_EVENT`

Direction: Android to macOS.

Transmits normalized remote-control input from Android. Coordinates are normalized to the current streamed screen, where `0.0,0.0` is the top-left and `1.0,1.0` is the bottom-right.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `INPUT_EVENT` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `timestamp_us` | UInt64 | Event timestamp in microseconds since epoch. |
| `event_type` | String | `mouse_move`, `mouse_down`, `mouse_up`, `mouse_scroll`, `key_down`, or `key_up`. |
| `x` | Float64 | Normalized screen x coordinate `0.0...1.0`; required for mouse events. |
| `y` | Float64 | Normalized screen y coordinate `0.0...1.0`; required for mouse events. |
| `button` | Int | Optional mouse button: `0=left`, `1=right`, `2=middle`; required for `mouse_down` and `mouse_up`. |
| `scroll_delta_x` | Float64 | Horizontal scroll delta; required for `mouse_scroll`. |
| `scroll_delta_y` | Float64 | Vertical scroll delta; required for `mouse_scroll`. |
| `key_code` | Int | Android key code; required for `key_down` and `key_up`. |
| `modifier_flags` | Int | Bitmask: bit 0 shift, bit 1 ctrl, bit 2 alt, bit 3 cmd/meta; required for key events. |

Event-specific required fields:

| `event_type` | Required fields |
|---|---|
| `mouse_move` | `x`, `y` |
| `mouse_down` | `x`, `y`, `button` |
| `mouse_up` | `x`, `y`, `button` |
| `mouse_scroll` | `x`, `y`, `scroll_delta_x`, `scroll_delta_y` |
| `key_down` | `key_code`, `modifier_flags` |
| `key_up` | `key_code`, `modifier_flags` |

## `ERROR`

Direction: either peer.

Reports a stable protocol or runtime error code.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `ERROR` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Required when known. |
| `code` | String | One of the documented error codes. |
| `message` | String | Diagnostic text safe for logs. |
| `fatal` | Boolean | `true` if the session closes after this message. |
| `frame_id` | UInt64 | Optional frame related to the error. |

## `DISCONNECT`

Direction: either peer.

Gracefully closes the active session.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `DISCONNECT` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `reason` | String | Stable diagnostic text. |

After `DISCONNECT`, peers must stop sending video chunks for the session.

## Video datagram header

Video chunks are not JSON. Each QUIC DATAGRAM starts with this fixed binary header followed by payload bytes.

All integer fields are unsigned big-endian.

| Field | Type | Bytes | Rule |
|---|---:|---:|---|
| `protocol_version` | UInt16 | 2 | Must equal `2`. |
| `session_id` | UUID/16 bytes | 16 | Active session UUID bytes. |
| `stream_id` | UInt16 | 2 | `1` for video. |
| `frame_id` | UInt64 | 8 | Strictly increasing per access unit. |
| `chunk_index` | UInt16 | 2 | Zero-based chunk index. |
| `chunk_count` | UInt16 | 2 | Total chunk count; must be `>= 1`. |
| `timestamp_us` | UInt64 | 8 | Capture timestamp in microseconds. |
| `flags` | UInt16 | 2 | Bitset: keyframe/start/end/config. |
| `payload_len` | UInt16 | 2 | Payload byte length. |

Header size is 44 bytes. `payload_len` must match the bytes after the header.

Flag bits:

| Bit | Name | Rule |
|---:|---|---|
| 0 | `KEYFRAME` | Set for IDR access units. |
| 1 | `FRAME_START` | Set on `chunk_index=0`. |
| 2 | `FRAME_END` | Set on `chunk_index=chunk_count-1`. |
| 3 | `CONFIG` | Set when payload includes SPS/PPS. |

## Audio datagram header

Audio packets are not JSON. Each QUIC DATAGRAM starts with this fixed binary header followed by AAC-LC payload bytes.

All integer fields are unsigned big-endian.

| Field | Type | Bytes | Rule |
|---|---:|---:|---|
| `protocol_version` | UInt16 | 2 | Must equal `2`. |
| `stream_id` | UInt16 | 2 | `2` for audio. |
| `packet_id` | UInt64 | 8 | Strictly increasing per AAC packet. |
| `timestamp_us` | UInt64 | 8 | Capture timestamp in microseconds. |

Header size is 20 bytes. Payload is raw AAC-LC (48 kHz stereo, 128 kbps) as advertised by `AUDIO_CONFIG`.

## `AUDIO_CONFIG`

Direction: macOS to Android.

Advertises the audio stream format. Sent with `VIDEO_CONFIG` on `HELLO` and `START_VIDEO`; audio datagrams start and stop with the video stream.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `AUDIO_CONFIG` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `stream_id` | UInt16 | `2`. |
| `codec` | String | `aac`. |
| `sample_rate` | UInt32 | `48000`. |
| `channels` | UInt16 | `2`. |
| `target_bitrate_bps` | UInt32 | `128000`. |

## `PING` / `PONG`

Direction: Android to macOS, then macOS to Android.

Latency probe. The host replies to every `PING` with a `PONG` echoing `timestamp_us` and `sequence` so the client can compute RTT.

| Field | Type | Rule |
|---|---|---|
| `type` | String | `PING` or `PONG` |
| `protocol_version` | UInt16 | `2` |
| `session_id` | UUID string | Active session. |
| `timestamp_us` | UInt64 | Echoed from the `PING`. |
| `sequence` | UInt64 | Echoed from the `PING`. |

# Host CLI IPC contract

The GUI wrapper spawns `BeamLinkHost --listen` as a child process. stdin carries newline-delimited JSON commands; stdout carries newline-delimited JSON events.

## stdin commands

### `setVirtualDisplays`

```json
{"command":"setVirtualDisplays","count":1}
```

Creates/destroys virtual displays (0–4). Each one is sized after the physical monitor at the same position (left to right), falling back to 1920x1080 once the monitors run out. Result events: `beamlink_virtual_displays_changed`, `beamlink_virtual_displays_removed`, `beamlink_virtual_displays_failed`.

### `disconnectClient`

```json
{"command":"disconnectClient","reason":"host_local_input"}
```

Ends the current client session and leaves the listener running, so the client can reconnect without the host restarting it. Unlike a client-initiated `DISCONNECT` this does not lock the Mac. Result event: `beamlink_client_disconnected` carrying the given reason.

### `setVideoConfig`

```json
{"command":"setVideoConfig","codec":"h264","width":1920,"height":1080,"fps":60,"bitrateBps":12000000}
```

Replaces the configured video preset (the adaptive-quality ceiling) and restarts the stream if one is active. `codec` is `h264` or `hevc`. Ack event: `beamlink_video_config_changed` with the applied `codec`, `width`, `height`, `fps`, `bitrateBps` fields. Invalid field sets are rejected with `beamlink_video_config_change_failed`.

### `setVerbose`

```json
{"command":"setVerbose","enabled":true}
```

Toggles verbose logging at runtime (equivalent of `--verbose`, no restart needed). Ack event: `beamlink_verbose_changed` with `enabled` (boolean).

### `pairingRespond`

```json
{"command":"pairingRespond","requestId":"uuid","approve":true}
```

Answers a pending `beamlink_pairing_request`. Only meaningful when the CLI runs with `--require-pairing-approval`.

### `pairingOffer`

```json
{"command":"pairingOffer","secretHash":"<64 lowercase hex>","ttlMs":600000}
```

Opens the pairing offer for the QR the GUI draws: `secretHash` is the SHA-256 (lowercase hex) of the QR's `pairing_secret`; the raw secret never reaches the CLI. A new offer replaces the previous one. `ttlMs` is clamped to 1 s – 1 h and defaults to 10 minutes. A `PAIRING_REQUEST` whose `pairing_secret` matches burns the offer and is approved without `beamlink_pairing_request` (result reason `offer`). A wrong secret leaves the offer open. Lines with a malformed hash are ignored. Nothing about the offer is logged.

### `reloadCertificate`

```json
{"command":"reloadCertificate"}
```

Re-reads the host certificate/key from disk and emits `beamlink_certificate_reloaded` with the current `fingerprint`. The active listener keeps its current TLS credential until the listener restarts; failures emit `beamlink_certificate_reload_failed`.

## stdout events

All events are single-line JSON objects with an `event` key. Legacy `beamlink_real_msquic_*` events render values as strings; the contract events below render numbers/booleans as real JSON values.

### `beamlink_stats`

Emitted every 2 seconds while a client session is active.

```json
{"event":"beamlink_stats","fps":29.50,"videoBitrateBps":4100000,"audioBitrateBps":127000,"datagramsSent":512,"controlMessages":37,"inputLatencyAvgMs":8.42,"inputLatencyP95Ms":15.03,"inputLatencyCount":64,"rttMs":42.00,"lossPct":0.50,"jitterMs":4,"clientDroppedFrames":7,"clientDecodeMs":9,"clientRenderMs":3,"clientRenderedFps":59.70,"clientReceivedFps":58.20,"hostCpuPercent":12.30,"hostMemMB":184.50,"quality":{"codec":"h264","width":1280,"height":720,"fps":30,"bitrateBps":4000000}}
```

| Field | Type | Rule |
|---|---|---|
| `fps` | Double | Encoded video frames per second over the last interval. |
| `videoBitrateBps` | Int | Video datagram bitrate over the last interval. |
| `audioBitrateBps` | Int | Audio datagram bitrate over the last interval. |
| `datagramsSent` | Int | Cumulative video+audio datagrams sent. |
| `controlMessages` | Int | Cumulative control messages handled this connection. |
| `inputLatencyAvgMs` | Double | Rolling-window average remote-input latency. |
| `inputLatencyP95Ms` | Double | Rolling-window p95 remote-input latency. |
| `inputLatencyCount` | Int | Total latency samples this connection. |
| `rttMs` | Double | Smoothed RTT from client telemetry (0 when unknown). |
| `lossPct` | Double | Smoothed packet loss percent (0 when unknown). |
| `jitterMs` | Int or null | Latest client-reported jitter from `TELEMETRY_REPORT`; `null` until reported. |
| `clientDroppedFrames` | Int or null | Latest client-reported cumulative dropped incomplete frames; `null` until reported. |
| `clientDecodeMs` | Int or null | Latest client-reported decode latency; `null` until reported (older clients never report). |
| `clientRenderMs` | Int or null | Latest client-reported render latency; `null` until reported (older clients never report). |
| `clientRenderedFps` | Double or null | Latest client-reported rendered FPS; `null` until reported (older clients never report). |
| `clientReceivedFps` | Double or null | Latest client-reported received FPS; `null` until reported (older clients never report). |
| `hostCpuPercent` | Double | Host process CPU usage (delta between samples). |
| `hostMemMB` | Double | Host process resident memory in MB. |
| `quality` | Object | Currently applied (adaptive) encoder settings: `codec`, `width`, `height`, `fps`, `bitrateBps`. |

### `beamlink_pairing_request`

```json
{"event":"beamlink_pairing_request","requestId":"uuid","deviceName":"Pixel 8","fingerprint":"AA:BB:..."}
```

Emitted when `--require-pairing-approval` is set and an unknown device requests pairing. The CLI waits up to 30 seconds for `pairingRespond`; on timeout the request is rejected with reason `timeout`.

### `beamlink_pairing_result`

```json
{"event":"beamlink_pairing_result","deviceName":"Pixel 8","approved":true,"reason":"approved"}
```

Always emitted for every pairing request. `reason` is one of `approved`, `offer`, `trusted`, `blocked`, `rejected`, `timeout`, `pinMismatch`. `offer` means the request carried the live QR `pairing_secret` (see `pairingOffer`); the GUI then draws a new QR. `trusted` means the fingerprint was found in the shared trust file and is not blocked; `blocked` means it is listed as blocked. The trust file lives at `~/Library/Application Support/BeamLink/trusted_devices.json` (schema: `{"devices":[{"id","name","fingerprint","blocked","addedAt","lastConnectedAt"}]}`) and is read-only on the CLI side. Without `--require-pairing-approval` every request is auto-approved (`approved`) for standalone terminal use. When `--expected-pin` is set, the device fingerprint is verified first and a mismatch is rejected with `pinMismatch`.

### `beamlink_client_disconnected`

```json
{"event":"beamlink_client_disconnected","session_id":"uuid","reason":"user_closed"}
```

Emitted when the client sends `DISCONNECT` (the legacy `beamlink_real_msquic_client_disconnected` event is emitted alongside it).

### `beamlink_quic_shutdown`

```json
{"event":"beamlink_quic_shutdown","reason":"transport_shutdown"}
```

Emitted on abnormal QUIC connection close. `reason` is `transport_shutdown` (error/idle timeout) or `peer_shutdown` (unrequested peer close).

### `beamlink_real_msquic_connection_accepted`

Emitted once per accepted connection after the TLS handshake completes, including `remote_address` when known and `device_name` when known (empty otherwise).

### `beamlink_privacy_mode_requested`

```json
{"event":"beamlink_privacy_mode_requested","enabled":"true"}
```

Emitted when the client's `VIDEO_CONFIG` carries `privacy_enabled`, i.e. the remote user flipped the private-session switch. The GUI wrapper owns virtual displays and the privacy shield, so it acts on this: on means create the session's virtual displays and black out the physical monitors, off means the reverse. The client's choice overrides the host's own Display Mode for the duration of the session.

### `beamlink_video_config_changed` / `beamlink_verbose_changed` / `beamlink_certificate_reloaded`

Ack events for the stdin commands above.

## Adaptive quality

The CLI tracks smoothed RTT/loss from `TELEMETRY_REPORT`. Sustained congestion (RTT ≥ 200 ms or loss ≥ 5%, or severe RTT ≥ 300 ms / loss ≥ 10%) steps quality down (high → medium → low: 720p30/4 Mbps, then 540p30/2 Mbps, never above the configured preset); sustained recovery steps it back up. Every change is logged via `beamlink_real_msquic_quality_changed` and reflected in `beamlink_stats.quality`. Loss ≥ 5% also forces a keyframe on the next encoded frame.
