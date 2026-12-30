//! BeamLink-only: the native macOS workspace's connection to the runtime.
//!
//! 변경 전 정책 - 런타임 제어면은 BLT1 소켓 하나뿐이었고 Host(폰 중계) 한 명만
//!   받았다. Mac GUI가 세션을 보려면 herdr TUI 클라이언트를 통째로 띄워야 했다.
//! 변경 후 정책 - `gui.sock`(0600, 같은 BLT1 프레이밍)을 따로 열어 GUI 피어를
//!   여러 개 받는다. GUI 요청은 Host와 같은 디스패처로 들어가고 응답은 요청한
//!   피어에게만, 이벤트는 모든 피어에게 간다. 원시 PTY 스트림(tap)은
//!   TYPE_TERMINAL_RAW 프레임으로 보낸다.
//! 변경 이유 - Host 단일 피어 불변식(PeerSlot/generation)을 건드리지 않고 GUI를
//!   두 번째 클라이언트로 붙이기 위해서다.
//! 영향 범위 - gui.sock 신규. 피어마다 송신 큐와 writer 스레드를 둬서 느린 GUI가
//!   디스패처(=폰 경로)를 막지 않는다. Host 소켓·stdio 경로 불변.

use std::collections::HashMap;
use std::io::{BufReader, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;

use blt_pane::ghostty_vt::{kitty_replay_messages, KittyReplayStep};
use serde_json::Value;

use crate::beamlink::protocol::{read_message, write_message, TYPE_CONTROL_JSON};
use crate::beamlink::tap::TapEvent;

/// Raw PTY stream frame (GUI only). Payload (LE like every BLT1 frame):
/// kind u8, terminal id (u16 length + UTF-8), cols u16, rows u16, then bytes
/// to the end.
pub const TYPE_TERMINAL_RAW: u8 = 0x04;
pub const RAW_KIND_SYNC: u8 = 1;
pub const RAW_KIND_OUTPUT: u8 = 2;
pub const RAW_KIND_RESIZE: u8 = 3;
/// Sync whose subscriber keeps its own kitty images (asked with `keepImages`; only clients that
/// announced `rawResync` get it — older ones never ask).
pub const RAW_KIND_SYNC_KEEP_IMAGES: u8 = 4;

/// kitty 그림 다시 보내기 메시지 하나의 상한(BLT1 한 메시지 8 MiB 안).
const IMAGE_REPLAY_MESSAGE_BYTES: usize = 1024 * 1024;

/// Outbound backlog per GUI peer. The dispatcher never waits on it.
const PEER_QUEUE_DEPTH: usize = 4096;

pub type PeerId = u64;

/// What the GUI side hands the dispatcher loop.
pub enum GuiInbound {
    Request(PeerId, Value),
    Gone(PeerId),
}

struct Peer {
    tx: SyncSender<(u8, Vec<u8>)>,
    stream: UnixStream,
}

#[derive(Default)]
pub struct GuiHub {
    peers: Mutex<HashMap<PeerId, Peer>>,
    next_id: AtomicU64,
}

impl GuiHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Accepts GUI connections forever; each gets a reader and a writer thread.
    pub fn start_accept_loop(
        self: &Arc<Self>,
        listener: UnixListener,
        inbound: Sender<GuiInbound>,
    ) {
        let hub = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let id = hub.next_id.fetch_add(1, Ordering::Relaxed) + 1;
                let (Ok(read_half), Ok(write_half)) = (stream.try_clone(), stream.try_clone())
                else {
                    eprintln!("beamlink-runtime: gui stream clone failed");
                    continue;
                };
                let (tx, rx) = mpsc::sync_channel(PEER_QUEUE_DEPTH);
                hub.peers
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(id, Peer { tx, stream });
                spawn_writer(write_half, rx);
                let hub_for_reader = hub.clone();
                let inbound = inbound.clone();
                thread::spawn(move || read_peer(id, read_half, hub_for_reader, inbound));
                eprintln!("beamlink-runtime: gui peer {id} connected");
            }
        });
    }

    /// Non-blocking send for the dispatcher thread. A peer whose queue is full
    /// is disconnected instead of stalling every terminal.
    pub fn send(&self, peer: PeerId, msg_type: u8, payload: Vec<u8>) {
        let mut peers = self
            .peers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = peers.get(&peer) else {
            return;
        };
        match entry.tx.try_send((msg_type, payload)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                eprintln!("beamlink-runtime: gui peer {peer} not draining; disconnecting");
                let _ = entry.stream.shutdown(std::net::Shutdown::Both);
                peers.remove(&peer);
            }
        }
    }

    pub fn broadcast(&self, msg_type: u8, payload: &[u8]) {
        let ids: Vec<PeerId> = self
            .peers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .copied()
            .collect();
        for id in ids {
            self.send(id, msg_type, payload.to_vec());
        }
    }

    /// Blocking send for a dedicated stream forwarder thread. Returns false
    /// once the peer is gone so the forwarder can stop.
    fn send_blocking(&self, peer: PeerId, msg_type: u8, payload: Vec<u8>) -> bool {
        let tx = {
            let peers = self
                .peers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match peers.get(&peer) {
                Some(entry) => entry.tx.clone(),
                None => return false,
            }
        };
        tx.send((msg_type, payload)).is_ok()
    }

    fn remove(&self, peer: PeerId) {
        self.peers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&peer);
    }

    /*
     * 그림 다시 보내기의 압축
     *
     * 변경 전 정책 - 화소를 압축하지 않고 base64 로만 보냈다. 화면 갈무리 14장이 있는 세션은 구독할 때마다 87 MB 였다.
     * 변경 후 정책 - 구독이 `compressImages` 를 청하면 RGB·RGBA 를 zlib(`o=z`)로 줄여 보낸다. 압축은 이 스레드가
     *   하므로 터미널 출력은 기다리지 않고, 끝난 그림부터 차례로 나간다. 청하지 않으면 전과 같은 바이트다.
     * 변경 이유 - 원격 Mac 연결은 회선으로 나간다. 몰림 상한(32 MiB)보다 큰 그림은 끝까지 보내지지 못하고 처음부터
     *   되풀이됐다.
     * 영향 범위 - `compressImages` 를 붙이는 구독(원격 Mac 연결의 Host)만. 이 Mac 창·브라우저는 그대로.
     */
    /// Pumps one tap subscription to `peer` until either side ends, then
    /// tells the peer the stream stopped (it re-subscribes for a fresh sync).
    pub fn start_stream_forwarder(
        self: &Arc<Self>,
        peer: PeerId,
        terminal_id: String,
        events: Receiver<TapEvent>,
        compress_images: bool,
    ) {
        let hub = self.clone();
        thread::spawn(move || {
            let send = |event: &TapEvent| {
                hub.send_blocking(peer, TYPE_TERMINAL_RAW, encode_raw_payload(&terminal_id, event))
            };
            while let Ok(event) = events.recv() {
                let sent = match event {
                    TapEvent::Images(steps) => image_messages(steps, compress_images)
                        .all(|message| send(&TapEvent::Output(message))),
                    event => send(&event),
                };
                if !sent {
                    return;
                }
            }
            let ended = serde_json::json!({
                "type": "terminal.stream.ended",
                "terminalId": terminal_id,
            });
            hub.send(
                peer,
                crate::beamlink::protocol::TYPE_EVENT_JSON,
                ended.to_string().into_bytes(),
            );
        });
    }
}

fn spawn_writer(mut stream: UnixStream, rx: Receiver<(u8, Vec<u8>)>) {
    thread::spawn(move || {
        while let Ok((msg_type, payload)) = rx.recv() {
            if write_message(&mut stream, msg_type, &payload).is_err() {
                return;
            }
        }
    });
}

fn read_peer(id: PeerId, stream: UnixStream, hub: Arc<GuiHub>, inbound: Sender<GuiInbound>) {
    let mut reader = BufReader::new(stream);
    loop {
        match read_message(&mut reader) {
            Ok(Some(message)) if message.msg_type == TYPE_CONTROL_JSON => {
                let request =
                    serde_json::from_slice::<Value>(&message.payload).unwrap_or_else(|err| {
                        serde_json::json!({
                            "type": "invalid",
                            "error": format!("control payload is not valid json: {err}"),
                        })
                    });
                if inbound.send(GuiInbound::Request(id, request)).is_err() {
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    eprintln!("beamlink-runtime: gui peer {id} disconnected");
    hub.remove(id);
    let _ = inbound.send(GuiInbound::Gone(id));
}

/// 그림 다시 보내기 단계들 → 출력 메시지들. 압축할 때는 한 단계씩 만들어 끝난 것부터 내보낸다.
fn image_messages(
    steps: Vec<KittyReplayStep>,
    compress: bool,
) -> Box<dyn Iterator<Item = Vec<u8>>> {
    if !compress {
        return Box::new(kitty_replay_messages(steps, IMAGE_REPLAY_MESSAGE_BYTES).into_iter());
    }
    Box::new(steps.into_iter().flat_map(|step| {
        kitty_replay_messages(vec![compressed(step)], IMAGE_REPLAY_MESSAGE_BYTES)
    }))
}

/// RGB·RGBA 화소를 zlib 로 줄인다(`o=z`). PNG 와 줄지 않는 그림은 그대로.
fn compressed(step: KittyReplayStep) -> KittyReplayStep {
    let KittyReplayStep::Image { control, data } = step else {
        return step;
    };
    if control.split(',').any(|field| matches!(field, "f=24" | "f=32")) {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        if let Ok(small) = encoder.write_all(&data).and_then(|()| encoder.finish()) {
            if small.len() < data.len() {
                return KittyReplayStep::Image {
                    control: format!("{control},o=z"),
                    data: small,
                };
            }
        }
    }
    KittyReplayStep::Image { control, data }
}

pub fn encode_raw_payload(terminal_id: &str, event: &TapEvent) -> Vec<u8> {
    let (kind, cols, rows, bytes): (u8, u16, u16, &[u8]) = match event {
        TapEvent::Sync { cols, rows, vt } => (RAW_KIND_SYNC, *cols, *rows, vt),
        TapEvent::SyncKeepImages { cols, rows, vt } => {
            (RAW_KIND_SYNC_KEEP_IMAGES, *cols, *rows, vt)
        }
        TapEvent::Output(bytes) => (RAW_KIND_OUTPUT, 0, 0, bytes),
        // 보내는 스레드가 Output 들로 바꿔 보낸다(`image_messages`).
        TapEvent::Images(_) => (RAW_KIND_OUTPUT, 0, 0, &[]),
        TapEvent::Resize { cols, rows } => (RAW_KIND_RESIZE, *cols, *rows, &[]),
    };
    let id = terminal_id.as_bytes();
    let mut out = Vec::with_capacity(1 + 2 + id.len() + 4 + bytes.len());
    out.push(kind);
    out.extend_from_slice(&(id.len() as u16).to_le_bytes());
    out.extend_from_slice(id);
    out.extend_from_slice(&cols.to_le_bytes());
    out.extend_from_slice(&rows.to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 압축한 다시 보내기를 받은 터미널은 원본과 같은 화소·프레임을 갖고, 단색에 가까운 화면은 크게 줄어든다.
    #[test]
    fn compressed_images_rebuild_the_same_pixels() {
        use base64::Engine as _;
        use blt_pane::ghostty_vt::Terminal;

        let fresh = || {
            let mut terminal = Terminal::new(40, 20, 1_000_000).expect("terminal");
            terminal
                .enable_kitty_graphics_with_media(false)
                .expect("kitty graphics");
            terminal.resize(40, 20, 8, 16).expect("cell pixels");
            terminal
        };
        let (width, height) = (200usize, 150usize);
        let picture = |shade: u8| -> Vec<u8> {
            (0..width * height)
                .flat_map(|i| [shade, (i % width / 40) as u8, (i / width / 30) as u8, 255])
                .collect()
        };
        let mut source = fresh();
        for (head, shade) in [
            ("a=T,f=32,t=d,i=7,c=20,r=9,q=2", 10),
            ("a=f,f=32,t=d,i=7,z=100,q=2", 200),
        ] {
            let encoded = base64::engine::general_purpose::STANDARD.encode(picture(shade));
            let chunks: Vec<&[u8]> = encoded.as_bytes().chunks(4096).collect();
            for (index, chunk) in chunks.iter().enumerate() {
                let more = u8::from(index + 1 < chunks.len());
                let control = if index == 0 {
                    format!("{head},s={width},v={height},m={more}")
                } else {
                    format!("m={more}")
                };
                source.write(format!("\x1b_G{control};").as_bytes());
                source.write(chunk);
                source.write(b"\x1b\\");
            }
        }
        source.write(b"\x1b_Ga=a,i=7,r=1,z=100,c=2,q=2\x1b\\");
        let shown = |terminal: &Terminal| {
            let placements = terminal.kitty_image_placements().expect("placements");
            assert_eq!(placements.len(), 1);
            placements[0].data.clone()
        };
        assert_eq!(shown(&source), picture(200), "the second frame is showing");

        let steps = source.kitty_replay().expect("steps");
        let plain: Vec<Vec<u8>> = image_messages(steps.clone(), false).collect();
        assert_eq!(
            plain,
            source
                .kitty_replay_vt(IMAGE_REPLAY_MESSAGE_BYTES)
                .expect("vt"),
            "subscribers that do not ask get the same bytes as before"
        );
        let small: Vec<Vec<u8>> = image_messages(steps, true).collect();
        let size = |messages: &[Vec<u8>]| messages.iter().map(Vec::len).sum::<usize>();
        assert!(size(&small) * 10 < size(&plain), "{} vs {}", size(&small), size(&plain));

        let mut target = fresh();
        target.write(source.format_state_vt(100).expect("sync").as_bytes());
        for message in &small {
            target.write(message);
        }
        assert_eq!(shown(&target), picture(200));
        target.write(b"\x1b_Ga=a,i=7,c=1,q=2\x1b\\");
        assert_eq!(shown(&target), picture(10), "the first frame came through too");
    }

    #[test]
    fn raw_payload_layout_is_stable() {
        let payload = encode_raw_payload(
            "w_1",
            &TapEvent::Sync {
                cols: 80,
                rows: 24,
                vt: b"\x1b[H".to_vec(),
            },
        );
        assert_eq!(
            payload,
            [
                &[RAW_KIND_SYNC, 3, 0][..],
                b"w_1",
                &[80, 0, 24, 0],
                b"\x1b[H",
            ]
            .concat()
        );
        let resize = encode_raw_payload(
            "w_1",
            &TapEvent::Resize {
                cols: 100,
                rows: 30,
            },
        );
        assert_eq!(
            resize,
            [&[RAW_KIND_RESIZE, 3, 0][..], b"w_1", &[100, 0, 30, 0]].concat()
        );
    }
}
