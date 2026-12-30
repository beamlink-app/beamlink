//! Tests/BeamLinkProtocolTests (69 Swift tests) ported one to one; module and
//! function names follow the Swift class and test names.
//! Random `UUID()`s became fixed ids.
//!
//! Not ported here (2): FileTransferTests.testCopyIntoItselfIsRefusedButSiblingsAreNot
//! and testWritesAreConfinedToHome exercise helpers defined inside the Swift
//! test file that mirror Host file-operation rules; they move with the real
//! Host code.

use beamlink_protocol::{
    ControlCodec, ControlMessage, ControlMessageType as T, InputEventType as I, ProtocolError, Uuid,
};

const SESSION: Uuid = Uuid::from_u128(0x00112233_4455_6677_8899_AABBCCDDEEFF);
const REQUEST: Uuid = Uuid::from_u128(0x11112222_3333_4444_5555_666677778888);
const OTHER: Uuid = Uuid::from_u128(0x6F9619FF_8B86_D011_B42D_00C04FC964FF);

fn m(message_type: T) -> ControlMessage {
    ControlMessage::new(message_type)
}

fn s(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn round_trip(message: &ControlMessage) -> ControlMessage {
    ControlCodec::decode(&ControlCodec::encode(message).unwrap()).unwrap()
}

fn framed(json: &str) -> Vec<u8> {
    let mut data = (json.len() as u32).to_be_bytes().to_vec();
    data.extend_from_slice(json.as_bytes());
    data
}

fn hex(text: &str) -> Vec<u8> {
    let text = text.trim();
    assert!(text.len().is_multiple_of(2));
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

mod beam_link_protocol_tests {
    use super::*;
    use beamlink_protocol::{
        DATAGRAM_HEADER_SIZE, DatagramFlags, FrameReassembler, INCOMPLETE_FRAME_TIMEOUT_US,
        MonitorInfo, VideoDatagram,
    };

    struct GoldenVectorFixture {
        session_id: Uuid,
        assembled: Vec<u64>,
        dropped: Vec<u64>,
        datagrams: Vec<Vec<u8>>,
        input_event_control: Vec<u8>,
    }

    /// Frozen wire bytes; `scripts/fake-lan-smoke.sh` reads the same file.
    fn fixture() -> GoldenVectorFixture {
        let text = include_str!("golden/golden_vectors.txt");
        let ids = |value: &str| {
            value
                .split(',')
                .filter_map(|v| v.trim().parse().ok())
                .collect::<Vec<u64>>()
        };
        let mut fixture = GoldenVectorFixture {
            session_id: Uuid::nil(),
            assembled: vec![],
            dropped: vec![],
            datagrams: vec![],
            input_event_control: vec![],
        };
        for line in text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "session_id" => fixture.session_id = Uuid::try_parse(value).unwrap(),
                "assembled_frame_ids" => fixture.assembled = ids(value),
                "dropped_frame_ids" => fixture.dropped = ids(value),
                "datagram_hex" => fixture.datagrams.push(hex(value)),
                "control_input_event_hex" => fixture.input_event_control = hex(value),
                _ => {}
            }
        }
        fixture
    }

    #[test]
    fn datagram_header_round_trip_uses_big_endian_binary_format() {
        let datagram = VideoDatagram::new(
            SESSION,
            42,
            1,
            2,
            1_234_567,
            DatagramFlags::KEYFRAME | DatagramFlags::FRAME_END,
            vec![0xde, 0xad, 0xbe, 0xef],
        )
        .unwrap();
        let encoded = datagram.encode();
        assert_eq!(encoded.len(), DATAGRAM_HEADER_SIZE + 4);
        assert_eq!(&encoded[..2], &[0x00, 0x03]);
        assert_eq!(&encoded[20..28], &[0, 0, 0, 0, 0, 0, 0, 42]);
        assert_eq!(VideoDatagram::decode(&encoded).unwrap(), datagram);
    }

    #[test]
    fn control_messages_are_length_prefixed_and_round_trip() {
        let request = ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(9_000),
            reason: s("incomplete_frame"),
            last_complete_frame_id: Some(3),
            ..m(T::RequestKeyframe)
        };
        let encoded = ControlCodec::encode(&request).unwrap();
        assert!(encoded.len() > 4);
        let length = u32::from_be_bytes([encoded[0], encoded[1], encoded[2], encoded[3]]) as usize;
        assert_eq!(length, encoded.len() - 4);
        assert_eq!(ControlCodec::decode(&encoded).unwrap(), request);
    }

    #[test]
    fn input_event_control_message_round_trip() {
        let event = ControlMessage {
            session_id: Some(SESSION),
            timestamp_us: Some(123_456_789),
            event_type: Some(I::MouseDown),
            x: Some(0.25),
            y: Some(0.75),
            button: Some(1),
            click_count: Some(2),
            ..m(T::InputEvent)
        };
        let decoded = round_trip(&event);
        assert_eq!(decoded, event);
        assert_eq!(decoded.click_count, Some(2));
    }

    #[test]
    fn text_focus_changed_control_message_round_trip() {
        let event = ControlMessage {
            session_id: Some(SESSION),
            text_focused: Some(true),
            ..m(T::TextFocusChanged)
        };
        assert_eq!(round_trip(&event), event);
    }

    #[test]
    fn clipboard_control_messages_round_trip() {
        let set = ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s("hello clipboard"),
            clipboard_byte_count: Some(15),
            ..m(T::ClipboardSet)
        };
        let get = ControlMessage {
            request_id: Some(REQUEST),
            ..m(T::ClipboardGet)
        };
        let value = ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s(""),
            clipboard_byte_count: Some(0),
            ..m(T::ClipboardValue)
        };
        let error = ControlMessage {
            request_id: Some(REQUEST),
            error_message: s("clipboard too large"),
            ..m(T::ClipboardError)
        };
        for message in [set, get, value, error] {
            assert_eq!(round_trip(&message), message);
        }
    }

    #[test]
    fn clipboard_control_messages_round_trip_utf8_byte_count() {
        let text = "맥 클립보드";
        let value = ControlMessage {
            request_id: Some(REQUEST),
            clipboard_text: s(text),
            clipboard_byte_count: Some(text.len() as u32),
            ..m(T::ClipboardValue)
        };
        assert_eq!(round_trip(&value), value);
    }

    #[test]
    fn clipboard_validation_rejects_missing_required_fields() {
        assert!(m(T::ClipboardGet).validated().is_err());
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                clipboard_text: s("missing byte count"),
                ..m(T::ClipboardSet)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                clipboard_byte_count: Some(1),
                ..m(T::ClipboardValue)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                ..m(T::ClipboardError)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn clipboard_validation_rejects_mismatched_byte_count() {
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                clipboard_text: s("맥"),
                clipboard_byte_count: Some(1),
                ..m(T::ClipboardValue)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn clipboard_validation_rejects_oversized_text() {
        let oversized = "a".repeat(64 * 1024 + 1);
        let count = oversized.len() as u32;
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                clipboard_text: Some(oversized),
                clipboard_byte_count: Some(count),
                ..m(T::ClipboardSet)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn monitor_control_messages_round_trip() {
        let monitor = ControlMessage {
            monitor_id: s("69733251"),
            monitor_name: s("Built-in Display"),
            monitor_width: Some(3024),
            monitor_height: Some(1964),
            monitor_x: Some(0),
            monitor_y: Some(0),
            monitor_scale: Some(2.0),
            monitor_primary: Some(true),
            monitor_selected: Some(true),
            ..m(T::MonitorList)
        };
        let snapshot = ControlMessage {
            monitors: Some(vec![
                MonitorInfo {
                    id: "69733251".into(),
                    name: "Built-in Display".into(),
                    width: 3024,
                    height: 1964,
                    x: 0,
                    y: 0,
                    scale: 2.0,
                    primary: true,
                    selected: true,
                },
                MonitorInfo {
                    id: ControlMessage::ALL_MONITORS_ID.into(),
                    name: "All monitors".into(),
                    width: 3024,
                    height: 1964,
                    x: 0,
                    y: 0,
                    scale: 1.0,
                    primary: false,
                    selected: false,
                },
            ]),
            ..m(T::MonitorList)
        };
        let select = ControlMessage {
            monitor_id: s("69733251"),
            ..m(T::MonitorSelect)
        };
        let selected = ControlMessage {
            monitor_id: s("69733251"),
            ..m(T::MonitorSelected)
        };
        let error = ControlMessage {
            error_message: s("display not found"),
            monitor_id: s("missing"),
            ..m(T::MonitorError)
        };
        for message in [monitor, snapshot, select, selected, error] {
            assert_eq!(round_trip(&message), message);
        }
    }

    #[test]
    fn monitor_list_snapshot_requires_valid_entries() {
        let invalid = MonitorInfo {
            id: String::new(),
            name: "Invalid".into(),
            width: 1,
            height: 1,
            x: 0,
            y: 0,
            scale: 1.0,
            primary: false,
            selected: false,
        };
        assert!(
            ControlMessage {
                monitors: Some(vec![invalid]),
                ..m(T::MonitorList)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn input_event_golden_vector_decodes() {
        let message = ControlCodec::decode(&fixture().input_event_control).unwrap();
        assert_eq!(message.message_type, T::InputEvent);
        assert_eq!(message.session_id, Some(SESSION));
        assert_eq!(message.timestamp_us, Some(123_456_789));
        assert_eq!(message.event_type, Some(I::MouseDown));
        assert_eq!(message.x, Some(0.25));
        assert_eq!(message.y, Some(0.75));
        assert_eq!(message.button, Some(1));
    }

    #[test]
    fn golden_vectors_assemble_frames_one_and_three_and_drop_frame_two() {
        let fixture = fixture();
        assert_eq!(fixture.session_id, SESSION);
        let mut reassembler = FrameReassembler::new();
        let mut assembled = Vec::new();
        for datagram in &fixture.datagrams {
            assembled.extend(
                reassembler
                    .accept_bytes(datagram, 0)
                    .unwrap()
                    .iter()
                    .map(|f| f.frame_id),
            );
        }
        let dropped = reassembler.drop_expired(INCOMPLETE_FRAME_TIMEOUT_US + 1);
        assert_eq!(assembled, fixture.assembled);
        assert_eq!(
            dropped.iter().map(|d| d.frame_id).collect::<Vec<_>>(),
            fixture.dropped
        );
        assert_eq!(
            reassembler
                .complete_frames()
                .iter()
                .map(|f| f.frame_id)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(
            reassembler
                .complete_frames()
                .iter()
                .map(|f| f.payload.clone())
                .collect::<Vec<_>>(),
            vec![b"F1-OK".to_vec(), b"F3-OK".to_vec()]
        );
        assert_eq!(reassembler.dropped_incomplete_count(), 1);
    }

    #[test]
    fn malformed_datagrams_are_rejected() {
        let valid = VideoDatagram::new(
            SESSION,
            1,
            0,
            1,
            1,
            DatagramFlags::FRAME_START | DatagramFlags::FRAME_END,
            vec![1, 2, 3],
        )
        .unwrap()
        .encode();

        let mut wrong_version = valid.clone();
        wrong_version[1] = 0x02;
        assert_eq!(
            VideoDatagram::decode(&wrong_version),
            Err(ProtocolError::ProtocolVersionMismatch(2))
        );

        let mut zero_chunk_count = valid.clone();
        zero_chunk_count[31] = 0x00;
        zero_chunk_count[32] = 0x00;
        assert_eq!(
            VideoDatagram::decode(&zero_chunk_count),
            Err(ProtocolError::ChunkCountZero)
        );

        let mut payload_mismatch = valid;
        payload_mismatch[43] = 0x04;
        assert_eq!(
            VideoDatagram::decode(&payload_mismatch),
            Err(ProtocolError::PayloadLengthMismatch {
                expected: 4,
                actual: 3
            })
        );
    }

    #[test]
    fn pairing_request_round_trip() {
        let device = Uuid::from_u128(0xAABBCCDD_1122_3344_5566_778899AABBCC);
        let request = ControlMessage {
            device_name: s("Pixel 8"),
            device_id: Some(device),
            public_key_fingerprint: s("AB:CD:EF:12:34:56"),
            ..m(T::PairingRequest)
        };
        let decoded = round_trip(&request);
        assert_eq!(decoded.message_type, T::PairingRequest);
        assert_eq!(decoded.device_name.as_deref(), Some("Pixel 8"));
        assert_eq!(decoded.device_id, Some(device));
        assert_eq!(
            decoded.public_key_fingerprint.as_deref(),
            Some("AB:CD:EF:12:34:56")
        );
    }

    #[test]
    fn pairing_response_round_trip() {
        let response = ControlMessage {
            message: s("Pairing accepted"),
            device_name: s("MacBook Pro"),
            accepted: Some(true),
            ..m(T::PairingResponse)
        };
        let decoded = round_trip(&response);
        assert_eq!(decoded.message_type, T::PairingResponse);
        assert_eq!(decoded.accepted, Some(true));
        assert_eq!(decoded.device_name.as_deref(), Some("MacBook Pro"));
        assert_eq!(decoded.message.as_deref(), Some("Pairing accepted"));
    }

    #[test]
    fn pairing_reject_round_trip() {
        let decoded = round_trip(&ControlMessage {
            reason: s("User declined"),
            ..m(T::PairingReject)
        });
        assert_eq!(decoded.message_type, T::PairingReject);
        assert_eq!(decoded.reason.as_deref(), Some("User declined"));
    }

    #[test]
    fn pairing_request_validation_rejects_empty_fields() {
        assert!(
            ControlMessage {
                device_name: s(""),
                device_id: Some(OTHER),
                public_key_fingerprint: s("AB:CD"),
                ..m(T::PairingRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                device_name: s("Pixel"),
                device_id: None,
                public_key_fingerprint: s("AB:CD"),
                ..m(T::PairingRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                device_name: s("Pixel"),
                device_id: Some(OTHER),
                public_key_fingerprint: s(""),
                ..m(T::PairingRequest)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn pairing_response_validation_rejects_empty_fields() {
        assert!(
            ControlMessage {
                message: s("OK"),
                device_name: s(""),
                accepted: Some(true),
                ..m(T::PairingResponse)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                message: s(""),
                device_name: s("Mac"),
                accepted: Some(false),
                ..m(T::PairingResponse)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn pairing_reject_validation_rejects_empty_reason() {
        assert!(
            ControlMessage {
                reason: s(""),
                ..m(T::PairingReject)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn device_auth_round_trips_and_requires_a_token() {
        let decoded = round_trip(&ControlMessage {
            auth_token: s("abc_DEF-123"),
            ..m(T::DeviceAuth)
        });
        assert_eq!(decoded.message_type, T::DeviceAuth);
        assert_eq!(decoded.auth_token.as_deref(), Some("abc_DEF-123"));
        assert!(m(T::DeviceAuth).validated().is_err());
        assert!(
            ControlMessage {
                auth_token: s(""),
                ..m(T::DeviceAuth)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn pairing_response_carries_the_issued_token() {
        let response = ControlMessage {
            message: s("Pairing accepted"),
            device_name: s("Mac"),
            accepted: Some(true),
            auth_token: s("issued-token"),
            ..m(T::PairingResponse)
        };
        assert_eq!(
            round_trip(&response).auth_token.as_deref(),
            Some("issued-token")
        );
    }
}

mod file_transfer_tests {
    use super::*;
    use beamlink_protocol::{FileChunk, FileChunkFlags, FileEntry, FileOperation};

    fn be_u32(data: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
    }

    fn be_u64(data: &[u8], at: usize) -> u64 {
        u64::from_be_bytes(data[at..at + 8].try_into().unwrap())
    }

    fn chunk(offset: u64, total: u64, flags: FileChunkFlags, payload: Vec<u8>) -> FileChunk {
        FileChunk {
            transfer_id: SESSION,
            offset,
            total_length: total,
            flags,
            payload,
        }
    }

    #[test]
    fn file_chunk_round_trip_big_endian() {
        let payload = vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0x01];
        let chunk = chunk(
            0x0102030405060708,
            0x1112131415161718,
            FileChunkFlags::empty(),
            payload.clone(),
        );
        let encoded = chunk.encode();
        assert_eq!(encoded.len(), FileChunk::HEADER_SIZE + payload.len());
        assert_eq!(
            be_u32(&encoded, 0) as usize,
            FileChunk::HEADER_SIZE - 4 + payload.len()
        );
        assert_eq!(&encoded[4..6], &[0x00, 0x03]);
        assert_eq!(be_u64(&encoded, 22), 0x0102030405060708);
        assert_eq!(be_u64(&encoded, 30), 0x1112131415161718);
        assert_eq!(&encoded[40..], &payload[..]);
        assert_eq!(FileChunk::decode(&encoded).unwrap(), chunk);
    }

    #[test]
    fn file_chunk_end_of_file_and_error_flags_round_trip() {
        let eof = chunk(96, 100, FileChunkFlags::END_OF_FILE, vec![1, 2, 3, 4]);
        let eof_decoded = FileChunk::decode(&eof.encode()).unwrap();
        assert_eq!(eof_decoded.flags, FileChunkFlags::END_OF_FILE);
        assert_eq!(eof_decoded, eof);

        let error = chunk(0, 0, FileChunkFlags::ERROR, vec![]);
        assert_eq!(
            FileChunk::decode(&error.encode()).unwrap().flags,
            FileChunkFlags::ERROR
        );
    }

    #[test]
    fn file_chunk_decode_rejects_unknown_flags() {
        let mut encoded = chunk(0, 0, FileChunkFlags::empty(), vec![]).encode();
        encoded[38] = 0x00;
        encoded[39] = 0x04; // reserved bit
        assert!(FileChunk::decode(&encoded).is_err());
    }

    #[test]
    fn file_chunk_decode_rejects_version_mismatch() {
        let mut encoded = chunk(0, 0, FileChunkFlags::empty(), vec![0xaa]).encode();
        encoded[4] = 0xff;
        encoded[5] = 0xff;
        assert!(FileChunk::decode(&encoded).is_err());
    }

    #[test]
    fn file_chunk_decode_rejects_truncated_header() {
        assert!(FileChunk::decode(&[0x00, 0x01, 0x02]).is_err());
    }

    #[test]
    fn file_entry_round_trip() {
        let entry = FileEntry {
            name: "report.pdf".into(),
            is_directory: false,
            size_bytes: 2048,
            modified_at_us: Some(1_700_000_000_000_000),
            is_readable: true,
            is_truncated: false,
        };
        let response = ControlMessage {
            request_id: Some(REQUEST),
            file_entries: Some(vec![entry.clone()]),
            ..m(T::FileListResponse)
        };
        assert_eq!(round_trip(&response).file_entries, Some(vec![entry]));
    }

    #[test]
    fn file_entry_round_trip_without_modified_at() {
        let entry = FileEntry {
            name: "empty".into(),
            is_directory: true,
            size_bytes: 0,
            modified_at_us: None,
            is_readable: false,
            is_truncated: false,
        };
        let response = ControlMessage {
            request_id: Some(REQUEST),
            file_entries: Some(vec![entry.clone()]),
            ..m(T::FileListResponse)
        };
        let encoded = ControlCodec::encode(&response).unwrap();
        assert!(!String::from_utf8_lossy(&encoded).contains("modified_at_us"));
        assert_eq!(
            ControlCodec::decode(&encoded).unwrap().file_entries,
            Some(vec![entry])
        );
    }

    #[test]
    fn file_list_request_round_trip() {
        let request = ControlMessage {
            request_id: Some(REQUEST),
            directory_path: s("/Users/demo/Downloads"),
            ..m(T::FileListRequest)
        };
        let decoded = round_trip(&request);
        assert_eq!(decoded, request);
        assert_eq!(
            decoded.directory_path.as_deref(),
            Some("/Users/demo/Downloads")
        );
    }

    #[test]
    fn file_list_response_round_trip() {
        let entries = vec![
            FileEntry {
                name: "Docs".into(),
                is_directory: true,
                size_bytes: 0,
                modified_at_us: None,
                is_readable: true,
                is_truncated: false,
            },
            FileEntry {
                name: "notes.txt".into(),
                is_directory: false,
                size_bytes: 12,
                modified_at_us: Some(123),
                is_readable: true,
                is_truncated: false,
            },
        ];
        let response = ControlMessage {
            request_id: Some(REQUEST),
            file_entries: Some(entries.clone()),
            ..m(T::FileListResponse)
        };
        assert_eq!(round_trip(&response).file_entries, Some(entries));
    }

    #[test]
    fn file_download_begin_and_complete_round_trip() {
        let begin = ControlMessage {
            request_id: Some(REQUEST),
            file_path: s("/Users/demo/file.bin"),
            total_bytes: Some(1_000_000),
            direction: s("download"),
            ..m(T::FileDownloadBegin)
        };
        assert_eq!(round_trip(&begin), begin);
        let complete = ControlMessage {
            request_id: Some(REQUEST),
            bytes_transferred: Some(1_000_000),
            transfer_status: s("ok"),
            ..m(T::FileTransferComplete)
        };
        assert_eq!(round_trip(&complete), complete);
    }

    #[test]
    fn client_download_cancel_uses_transfer_error_envelope() {
        let cancel = ControlMessage {
            request_id: Some(OTHER),
            error_message: s("cancelled by client"),
            direction: s("download"),
            transfer_code: s("CANCELLED"),
            ..m(T::FileTransferError)
        };
        let decoded = round_trip(&cancel);
        assert_eq!(decoded.message_type, T::FileTransferError);
        assert_eq!(decoded.direction.as_deref(), Some("download"));
        assert_eq!(decoded.transfer_code.as_deref(), Some("CANCELLED"));
    }

    #[test]
    fn terminal_scoped_download_keeps_the_established_file_request_wire() {
        let request = ControlMessage {
            request_id: Some(OTHER),
            file_path: s("/Users/demo/project/archive.tar"),
            terminal_id: s("w-terminal"),
            ..m(T::FileDownloadRequest)
        };
        let decoded = round_trip(&request);
        assert_eq!(decoded.message_type, T::FileDownloadRequest);
        assert_eq!(decoded.file_path, request.file_path);
        assert_eq!(decoded.terminal_id.as_deref(), Some("w-terminal"));
    }

    #[test]
    fn file_upload_request_round_trip() {
        let request = ControlMessage {
            request_id: Some(REQUEST),
            directory_path: s("/Users/demo/Pictures"),
            file_name: s("photo.jpg"),
            total_bytes: Some(55_000),
            ..m(T::FileUploadRequest)
        };
        assert_eq!(round_trip(&request), request);
    }

    #[test]
    fn file_validation_rejects_missing_required_fields() {
        let id = Some(OTHER);
        assert!(
            ControlMessage {
                directory_path: s("/x"),
                ..m(T::FileListRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                ..m(T::FileListRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                directory_path: s("/x"),
                ..m(T::FileListResponse)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                ..m(T::FileDownloadRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                ..m(T::FileDownloadBegin)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                directory_path: s("/x"),
                file_name: s("a"),
                ..m(T::FileUploadRequest)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                ..m(T::FileTransferComplete)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: id,
                ..m(T::FileTransferError)
            }
            .validated()
            .is_err()
        );
    }

    fn op(operation: FileOperation) -> ControlMessage {
        ControlMessage {
            request_id: Some(REQUEST),
            file_operation: Some(operation),
            ..m(T::FileOperationRequest)
        }
    }

    fn paths(items: &[&str]) -> Option<Vec<String>> {
        Some(items.iter().map(|p| p.to_string()).collect())
    }

    #[test]
    fn file_operation_requests_round_trip() {
        let rename = ControlMessage {
            source_paths: paths(&["/Users/demo/a.txt"]),
            new_name: s("b.txt"),
            ..op(FileOperation::Rename)
        };
        assert_eq!(round_trip(&rename), rename);

        let copy = ControlMessage {
            source_paths: paths(&["/Users/demo/a.txt", "/Users/demo/b.txt"]),
            destination_path: s("/Users/demo/Archive"),
            ..op(FileOperation::Copy)
        };
        let decoded_copy = round_trip(&copy);
        assert_eq!(decoded_copy.source_paths.map(|p| p.len()), Some(2));
        assert_eq!(decoded_copy.file_operation, Some(FileOperation::Copy));

        let mkdir = ControlMessage {
            destination_path: s("/Users/demo"),
            new_name: s("New Folder"),
            ..op(FileOperation::CreateDirectory)
        };
        assert_eq!(round_trip(&mkdir), mkdir);
    }

    #[test]
    fn file_operation_result_round_trip() {
        let result = ControlMessage {
            request_id: Some(OTHER),
            transfer_status: s("ok"),
            file_operation: Some(FileOperation::Move),
            result_paths: paths(&["/Users/demo/Archive/a.txt"]),
            ..m(T::FileOperationResult)
        };
        assert_eq!(round_trip(&result), result);
    }

    #[test]
    fn file_operation_validation_rejects_missing_fields() {
        assert!(
            ControlMessage {
                source_paths: paths(&["/a"]),
                ..op(FileOperation::Rename)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                source_paths: paths(&["/a", "/b"]),
                new_name: s("c"),
                ..op(FileOperation::Rename)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                source_paths: paths(&[]),
                ..op(FileOperation::Delete)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                source_paths: paths(&["/a"]),
                ..op(FileOperation::Copy)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                source_paths: paths(&["/a"]),
                ..op(FileOperation::Move)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                destination_path: s("/a"),
                ..op(FileOperation::CreateDirectory)
            }
            .validated()
            .is_err()
        );
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                file_operation: Some(FileOperation::Delete),
                ..m(T::FileOperationResult)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn inline_text_file_write_round_trip_and_limit() {
        let content = "한글 편집\n";
        let request = ControlMessage {
            text: s(content),
            source_paths: paths(&["/Users/demo/project/notes.txt"]),
            ..op(FileOperation::WriteFile)
        };
        let decoded = round_trip(&request);
        assert_eq!(decoded.file_operation, Some(FileOperation::WriteFile));
        assert_eq!(decoded.text.as_deref(), Some(content));

        assert!(
            ControlMessage {
                destination_path: s("/Users/demo/project"),
                new_name: s("new.txt"),
                ..op(FileOperation::CreateFile)
            }
            .validated()
            .is_ok()
        );
        let too_long = "x".repeat(ControlMessage::MAX_INLINE_FILE_TEXT_BYTES + 1);
        assert!(
            ControlMessage {
                text: Some(too_long),
                source_paths: paths(&["/Users/demo/project/notes.txt"]),
                ..op(FileOperation::WriteFile)
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn file_operation_rejects_oversized_selection() {
        let too_many: Vec<String> = (0..=1_001)
            .map(|i| format!("/Users/demo/file{i}"))
            .collect();
        assert!(
            ControlMessage {
                source_paths: Some(too_many),
                ..op(FileOperation::Delete)
            }
            .validated()
            .is_err()
        );
        let at_limit: Vec<String> = (0..1_000).map(|i| format!("/Users/demo/file{i}")).collect();
        assert!(
            ControlMessage {
                source_paths: Some(at_limit),
                ..op(FileOperation::Delete)
            }
            .validated()
            .is_ok()
        );
    }
}

mod frame_ack_tests {
    use super::*;

    #[test]
    fn frame_ack_decodes_the_android_wire_format() {
        let decoded = ControlCodec::decode(&framed(r#"{"type":"FRAME_ACK","protocol_version":3,"session_id":"6F9619FF-8B86-D011-B42D-00C04FC964FF","frame_id":4242}"#)).unwrap();
        assert_eq!(decoded.message_type, T::FrameAck);
        assert_eq!(decoded.frame_id, Some(4242));
    }

    #[test]
    fn frame_ack_without_a_frame_id_is_rejected() {
        assert!(m(T::FrameAck).validated().is_err());
        assert!(
            ControlCodec::decode(&framed(r#"{"type":"FRAME_ACK","protocol_version":3}"#)).is_err()
        );
    }

    #[test]
    fn video_config_carries_the_frame_ack_capability_under_snake_case() {
        let message = ControlMessage {
            default_width: Some(1280),
            default_height: Some(720),
            default_fps: Some(60),
            target_bitrate_bps: Some(1_000_000),
            frame_ack: Some(true),
            ..m(T::VideoConfig)
        };
        let encoded = ControlCodec::encode(&message).unwrap();
        let json = String::from_utf8(encoded[4..].to_vec()).unwrap();
        assert!(json.contains(r#""frame_ack":true"#), "{json}");
        assert_eq!(
            ControlCodec::decode(&encoded).unwrap().frame_ack,
            Some(true)
        );
    }

    #[test]
    fn video_config_from_an_older_client_has_no_capability() {
        let decoded = ControlCodec::decode(&framed(r#"{"type":"VIDEO_CONFIG","protocol_version":3,"default_width":1280,"default_height":720,"default_fps":60,"target_bitrate_bps":1000000}"#)).unwrap();
        assert_eq!(decoded.frame_ack, None);
    }
}

mod newline_delimited_buffer_tests {
    use beamlink_protocol::NewlineDelimitedBuffer;

    #[test]
    fn two_events_in_one_read_come_out_as_two_lines() {
        let buffer = NewlineDelimitedBuffer::new();
        let read = "{\"event\":\"beamlink_real_msquic_audio_preference_changed\",\"enabled\":\"true\"}\n{\"event\":\"beamlink_privacy_mode_requested\",\"enabled\":\"true\"}\n";
        assert_eq!(
            buffer.append(read.as_bytes()),
            vec![
                r#"{"event":"beamlink_real_msquic_audio_preference_changed","enabled":"true"}"#,
                r#"{"event":"beamlink_privacy_mode_requested","enabled":"true"}"#,
            ]
        );
    }

    #[test]
    fn line_split_across_reads_is_joined() {
        let buffer = NewlineDelimitedBuffer::new();
        assert!(buffer.append(br#"{"event":"beamlink_virtual_"#).is_empty());
        assert_eq!(
            buffer.append(b"displays_changed\",\"count\":\"1\"}\n{\"event\":"),
            vec![r#"{"event":"beamlink_virtual_displays_changed","count":"1"}"#]
        );
        assert_eq!(
            buffer.append(b"\"beamlink_client_disconnected\"}\n"),
            vec![r#"{"event":"beamlink_client_disconnected"}"#]
        );
    }

    #[test]
    fn multibyte_character_split_across_reads_survives() {
        let buffer = NewlineDelimitedBuffer::new();
        let bytes = "가리기\n".as_bytes();
        assert!(buffer.append(&bytes[..4]).is_empty());
        assert_eq!(buffer.append(&bytes[4..]), vec!["가리기"]);
    }

    #[test]
    fn blank_lines_and_carriage_returns_are_skipped() {
        let buffer = NewlineDelimitedBuffer::new();
        assert_eq!(
            buffer.append(b"\n  \nfirst\r\n\nsecond\n"),
            vec!["first", "second"]
        );
    }

    #[test]
    fn flush_returns_unterminated_tail_once() {
        let buffer = NewlineDelimitedBuffer::new();
        assert_eq!(buffer.append(b"done\ntail"), vec!["done"]);
        assert_eq!(buffer.flush(), vec!["tail"]);
        assert!(buffer.flush().is_empty());
    }
}

mod ping_telemetry_tests {
    use super::*;

    #[test]
    fn pong_echoes_ping_timestamp_and_sequence() {
        let ping = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(1_234_567),
            sequence: Some(42),
            ..m(T::Ping)
        };
        let pong = ControlMessage {
            session_id: ping.session_id,
            timestamp_us: ping.timestamp_us,
            sequence: ping.sequence,
            ..m(T::Pong)
        }
        .validated()
        .unwrap();
        assert_eq!(pong.message_type, T::Pong);
        assert_eq!(pong.session_id, Some(OTHER));
        assert_eq!(pong.timestamp_us, Some(1_234_567));
        assert_eq!(pong.sequence, Some(42));
        assert_eq!(round_trip(&pong), pong);
    }

    #[test]
    fn ping_round_trips_through_codec() {
        let ping = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(99),
            sequence: Some(7),
            ..m(T::Ping)
        };
        assert_eq!(round_trip(&ping), ping);
    }

    #[test]
    fn telemetry_echo_carries_timestamp_only() {
        let echo = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(555_000),
            ..m(T::TelemetryReport)
        };
        let decoded = round_trip(&echo);
        assert_eq!(decoded.message_type, T::TelemetryReport);
        assert_eq!(decoded.session_id, Some(OTHER));
        assert_eq!(decoded.timestamp_us, Some(555_000));
        assert_eq!(decoded.rtt_ms, None);
        assert_eq!(decoded.packet_loss_percent, None);
    }

    #[test]
    fn telemetry_report_with_network_metrics_round_trips() {
        let report = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(1_000),
            rtt_ms: Some(210),
            jitter_ms: Some(12),
            packet_loss_percent: Some(6.5),
            ..m(T::TelemetryReport)
        };
        let decoded = round_trip(&report);
        assert_eq!(decoded.rtt_ms, Some(210));
        assert!((decoded.packet_loss_percent.unwrap() - 6.5).abs() < 0.0001);
    }

    #[test]
    fn telemetry_report_with_client_playback_metrics_round_trips() {
        let report = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(2_000),
            dropped_incomplete_count: Some(7),
            rtt_ms: Some(32),
            jitter_ms: Some(4),
            packet_loss_percent: Some(1.5),
            decode_latency_ms: Some(9),
            render_latency_ms: Some(3),
            rendered_fps: Some(59.7),
            received_fps: Some(58.2),
            ..m(T::TelemetryReport)
        };
        let decoded = round_trip(&report);
        assert_eq!(decoded, report);
        assert_eq!(decoded.dropped_incomplete_count, Some(7));
        assert_eq!(decoded.jitter_ms, Some(4));
        assert_eq!(decoded.decode_latency_ms, Some(9));
        assert_eq!(decoded.render_latency_ms, Some(3));
        assert!((decoded.rendered_fps.unwrap() - 59.7).abs() < 0.0001);
        assert!((decoded.received_fps.unwrap() - 58.2).abs() < 0.0001);
    }

    #[test]
    fn telemetry_report_without_client_playback_metrics_decodes_tolerantly() {
        let report = ControlMessage {
            session_id: Some(OTHER),
            timestamp_us: Some(3_000),
            rtt_ms: Some(25),
            packet_loss_percent: Some(0.5),
            ..m(T::TelemetryReport)
        };
        let decoded = round_trip(&report);
        assert_eq!(decoded.jitter_ms, None);
        assert_eq!(decoded.dropped_incomplete_count, None);
        assert_eq!(decoded.decode_latency_ms, None);
        assert_eq!(decoded.render_latency_ms, None);
        assert_eq!(decoded.rendered_fps, None);
        assert_eq!(decoded.received_fps, None);
    }

    #[test]
    fn telemetry_report_decodes_snake_case_playback_keys() {
        let payload = "{\"type\":\"TELEMETRY_REPORT\",\"protocol_version\":3,\"timestamp_us\":4000,\n\"jitter_ms\":5,\"dropped_incomplete_count\":11,\"rtt_ms\":18,\"packet_loss_percent\":0.5,\n\"decode_latency_ms\":8,\"render_latency_ms\":2,\"rendered_fps\":60.0,\"received_fps\":59.5}";
        let decoded = ControlCodec::decode(&framed(payload)).unwrap();
        assert_eq!(decoded.message_type, T::TelemetryReport);
        assert_eq!(decoded.jitter_ms, Some(5));
        assert_eq!(decoded.dropped_incomplete_count, Some(11));
        assert_eq!(decoded.decode_latency_ms, Some(8));
        assert_eq!(decoded.render_latency_ms, Some(2));
        assert!((decoded.rendered_fps.unwrap() - 60.0).abs() < 0.0001);
        assert!((decoded.received_fps.unwrap() - 59.5).abs() < 0.0001);
    }
}

mod terminal_protocol_v3_tests {
    use super::*;
    use beamlink_protocol::{
        FILE_CHANNEL_TAG, PROTOCOL_VERSION, TERMINAL_CHANNEL_TAG, TerminalFrameKind,
        TerminalStreamFrame,
    };

    #[test]
    fn protocol_version_is_three() {
        assert_eq!(PROTOCOL_VERSION, 3);
    }

    #[test]
    fn channel_tags_do_not_collide() {
        assert_eq!(FILE_CHANNEL_TAG, 0x02);
        assert_eq!(TERMINAL_CHANNEL_TAG, 0x03);
    }

    #[test]
    fn terminal_stream_frame_golden_vector() {
        let frame = TerminalStreamFrame::new(
            "w1",
            TerminalFrameKind::Delta,
            9,
            80,
            24,
            vec![0x1b, 0x5b, 0x32, 0x4a, 0x68, 0x69],
        )
        .unwrap();
        let encoded = frame.encode();
        let expected: [u8; 32] = [
            0x00, 0x00, 0x00, 0x1c, // recordLength = fixed(20) + id(2) + payload(6)
            0x00, 0x03, // version
            0x01, // kind delta
            0x02, // id len
            0x77, 0x31, // "w1"
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, // seq
            0x00, 0x50, // cols 80
            0x00, 0x18, // rows 24
            0x00, 0x00, 0x00, 0x06, // payload len
            0x1b, 0x5b, 0x32, 0x4a, 0x68, 0x69,
        ];
        assert_eq!(encoded, expected);
        assert_eq!(TerminalStreamFrame::decode(&encoded).unwrap(), frame);
    }

    #[test]
    fn terminal_stream_frame_snapshot_kind() {
        let frame = TerminalStreamFrame::new(
            "term_7",
            TerminalFrameKind::Snapshot,
            1,
            72,
            32,
            b"x".to_vec(),
        )
        .unwrap();
        let decoded = TerminalStreamFrame::decode(&frame.encode()).unwrap();
        assert_eq!(decoded.kind, TerminalFrameKind::Snapshot);
        assert_eq!(decoded.terminal_id(), "term_7");
    }

    #[test]
    fn control_terminal_request_requires_payload() {
        assert_eq!(
            ControlMessage {
                request_id: Some(OTHER),
                ..m(T::TerminalRequest)
            }
            .validated(),
            Err(ProtocolError::InvalidControlMessage)
        );
        assert!(
            ControlMessage {
                request_id: Some(OTHER),
                terminal_payload: s(r#"{"type":"terminal.list"}"#),
                ..m(T::TerminalRequest)
            }
            .validated()
            .is_ok()
        );
    }

    #[test]
    fn control_terminal_event_needs_no_request_id() {
        assert!(
            ControlMessage {
                terminal_payload: s(r#"{"type":"agent.status"}"#),
                ..m(T::TerminalEvent)
            }
            .validated()
            .is_ok()
        );
    }

    #[test]
    fn terminal_messages_round_trip_through_codec() {
        let payload = format!(
            "{{\"id\":\"{}\",\"type\":\"terminal.create\",\"cols\":80}}",
            OTHER.hyphenated().to_string().to_uppercase()
        );
        let request = ControlMessage {
            request_id: Some(OTHER),
            terminal_payload: Some(payload.clone()),
            ..m(T::TerminalRequest)
        };
        let decoded = round_trip(&request);
        assert_eq!(decoded, request);
        assert_eq!(decoded.terminal_payload, Some(payload));
    }

    #[test]
    fn peek_version_reads_foreign_versions_without_throwing() {
        let framed = framed(r#"{"code":"PING","protocol_version":2,"type":"PING"}"#);
        assert_eq!(ControlCodec::peek_protocol_version(&framed), Some(2));
        assert_eq!(ControlCodec::peek_protocol_version(&[0x00]), None);
    }

    #[test]
    fn version_mismatch_error_is_encoded_in_peer_version() {
        let data = ControlCodec::encode_version_mismatch_error(2, 3);
        let length = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        assert_eq!(length, data.len() - 4);
        // Our own decoder rejects it (peer version), but peek reads it.
        assert_eq!(
            ControlCodec::peek_protocol_version(&data),
            Some(2),
            "must carry the PEER version"
        );
        let json = String::from_utf8(data[4..].to_vec()).unwrap();
        assert!(json.contains(r#""type":"ERROR""#));
        assert!(json.contains(r#""code":"PROTOCOL_VERSION_MISMATCH""#));
        assert!(json.contains(r#""fatal":true"#));
    }

    #[test]
    fn terminal_stream_start_needs_no_fields() {
        assert!(m(T::TerminalStreamStart).validated().is_ok());
        assert!(m(T::TerminalStreamStop).validated().is_ok());
    }
}
