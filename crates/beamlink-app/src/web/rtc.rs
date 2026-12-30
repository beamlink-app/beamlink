//! 브라우저 화면 보기의 영상 송신(WebRTC). 웹 접속 페이지가 만든 offer 에 답하고,
//! Host 에게 받은 H.264 액세스 단위를 다시 인코딩하지 않고 RTP 로 포장해 UDP 로 보낸다.
//!
//! - str0m 은 I/O 가 없는 상태 기계다. 송신 스레드 하나가 입력(UDP·프레임·시간)을 하나씩 넣고 출력을 Timeout
//!   까지 비운다(str0m 의 "변경 하나 → 출력 비우기" 규칙).
//! - Mac 은 ICE-lite 다. 브라우저가 보내는 STUN 요청으로 상대 주소를 안다(브라우저의 `.local` 후보는 쓰지
//!   않는다). 후보는 이 Mac 의 웹 접속 허용 범위(루프백·사설망·Tailscale) IPv4 주소마다 UDP 소켓 하나.
//! - 허용 범위 밖 출발지에서 온 UDP 는 버린다(웹 접속 TCP 와 같은 규칙, `policy::is_allowed_peer`).

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use super::policy;

/// 한 화면 보기가 여는 UDP 소켓 상한(후보 주소 수).
const MAX_SOCKETS: usize = 8;
/// 수신 스레드가 멈춤 표시를 보는 간격.
const READ_POLL: Duration = Duration::from_millis(200);
/// UDP 수신 버퍼(경로 MTU 보다 넉넉히).
const DATAGRAM_BYTES: usize = 2048;

/// 송신 쪽에서 중계에 알리는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtcEvent {
    /// 브라우저와 연결됐다(키프레임을 하나 달라고 할 때).
    Connected,
    /// 브라우저가 키프레임을 달라고 했다(PLI/FIR).
    KeyframeRequest,
    /// 로그에 남길 진행(첫 프레임을 보냄, 보내지 못함).
    Note(String),
    /// 연결이 끊겼다(사유).
    Ended(String),
}

enum Command {
    Packet {
        data: Vec<u8>,
        source: SocketAddr,
        destination: SocketAddr,
    },
    Frame(Vec<u8>),
    Stop,
}

/// 화면 보기 하나의 WebRTC 송신. 버리면 멈춘다.
pub struct RtcSender {
    commands: Sender<Command>,
    stopped: Arc<AtomicBool>,
}

impl RtcSender {
    /// offer(SDP 문자열)에 답하고 송신을 시작한다. `addresses` 마다 UDP 소켓을 열어 후보로 싣는다
    /// (허용 범위 밖 주소는 건너뛴다). 돌려주는 문자열이 answer SDP.
    pub fn start(
        offer: &str,
        addresses: &[IpAddr],
        on_event: impl Fn(RtcEvent) + Send + 'static,
    ) -> Result<(Self, String), String> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(|e| format!("offer: {e}"))?;
        let mut rtc = RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .build(Instant::now());
        let mut sockets = Vec::new();
        for ip in addresses
            .iter()
            .filter(|ip| ip.is_ipv4() && policy::is_allowed_peer(**ip))
            .take(MAX_SOCKETS)
        {
            let Ok(socket) = UdpSocket::bind(SocketAddr::new(*ip, 0)) else {
                continue;
            };
            let Ok(local) = socket.local_addr() else {
                continue;
            };
            let Ok(candidate) = Candidate::host(local, "udp") else {
                continue;
            };
            rtc.add_local_candidate(candidate);
            sockets.push(socket);
        }
        if sockets.is_empty() {
            return Err("no_address".into());
        }
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|e| format!("answer: {e}"))?
            .to_sdp_string();
        // 브라우저가 H.264 를 못 받으면 연결돼도 검은 화면뿐이라 여기서 끝낸다.
        if !answer.contains("H264/90000") {
            return Err("no_h264".into());
        }
        let (commands, inbox) = channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let mut senders = Vec::new();
        for socket in &sockets {
            let (Ok(reader), Ok(local)) = (socket.try_clone(), socket.local_addr()) else {
                continue;
            };
            let (commands, stopped) = (commands.clone(), Arc::clone(&stopped));
            let _ = std::thread::Builder::new()
                .name("com.getbeamlink.web.rtc.udp".into())
                .spawn(move || read_udp(reader, local, commands, stopped));
            senders.push((local, socket.try_clone().map_err(|e| e.to_string())?));
        }
        let loop_stopped = Arc::clone(&stopped);
        std::thread::Builder::new()
            .name("com.getbeamlink.web.rtc".into())
            .spawn(move || Pump::new(rtc, senders, on_event).run(inbox, loop_stopped))
            .map_err(|e| e.to_string())?;
        Ok((Self { commands, stopped }, answer))
    }

    /// Host 가 보낸 H.264 액세스 단위(Annex B). 연결 전에는 버린다.
    pub fn send_frame(&self, data: Vec<u8>) {
        let _ = self.commands.send(Command::Frame(data));
    }

    pub fn stop(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            let _ = self.commands.send(Command::Stop);
        }
    }
}

impl Drop for RtcSender {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_udp(
    socket: UdpSocket,
    local: SocketAddr,
    commands: Sender<Command>,
    stopped: Arc<AtomicBool>,
) {
    let _ = socket.set_read_timeout(Some(READ_POLL));
    let mut buffer = vec![0u8; DATAGRAM_BYTES];
    while !stopped.load(Ordering::SeqCst) {
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                if !policy::is_allowed_peer(source.ip()) {
                    continue;
                }
                let packet = Command::Packet {
                    data: buffer[..length].to_vec(),
                    source,
                    destination: local,
                };
                if commands.send(packet).is_err() {
                    return;
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

/// 송신 스레드의 상태.
struct Pump<F: Fn(RtcEvent)> {
    rtc: Rtc,
    sockets: Vec<(SocketAddr, UdpSocket)>,
    on_event: F,
    mid: Option<Mid>,
    connected: bool,
    /// 고른 페이로드 타입과 그때의 profile_idc.
    payload: Option<(Pt, u8)>,
    clock: RtpClock,
    /// 첫 프레임을 보냈다고·못 보냈다고 알렸나(로그 한 번씩).
    reported: bool,
    failed: bool,
}

impl<F: Fn(RtcEvent)> Pump<F> {
    fn new(rtc: Rtc, sockets: Vec<(SocketAddr, UdpSocket)>, on_event: F) -> Self {
        Self {
            rtc,
            sockets,
            on_event,
            mid: None,
            connected: false,
            payload: None,
            clock: RtpClock::default(),
            reported: false,
            failed: false,
        }
    }

    fn run(mut self, inbox: Receiver<Command>, stopped: Arc<AtomicBool>) {
        loop {
            let deadline = match self.drain() {
                Ok(deadline) => deadline,
                Err(reason) => return (self.on_event)(RtcEvent::Ended(reason)),
            };
            if stopped.load(Ordering::SeqCst) {
                return;
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            let command = match inbox.recv_timeout(wait) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => {
                    let _ = self.rtc.handle_input(Input::Timeout(Instant::now()));
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            match command {
                Command::Stop => return,
                Command::Packet {
                    data,
                    source,
                    destination,
                } => {
                    let Ok(contents) = data.as_slice().try_into() else {
                        continue;
                    };
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination,
                            contents,
                        },
                    );
                    let _ = self.rtc.handle_input(input);
                }
                Command::Frame(data) => self.write(data),
            }
        }
    }

    /// Timeout 이 나올 때까지 출력을 비운다(보내기·이벤트). Err 는 끝낼 사유.
    fn drain(&mut self) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|e| e.to_string())? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(transmit) => {
                    if let Some((_, socket)) = self
                        .sockets
                        .iter()
                        .find(|(local, _)| *local == transmit.source)
                    {
                        let _ = socket.send_to(&transmit.contents, transmit.destination);
                    }
                }
                Output::Event(event) => match event {
                    Event::MediaAdded(media) if media.kind == MediaKind::Video => {
                        self.mid = Some(media.mid);
                    }
                    Event::Connected => {
                        self.connected = true;
                        (self.on_event)(RtcEvent::Connected);
                    }
                    Event::KeyframeRequest(_) => (self.on_event)(RtcEvent::KeyframeRequest),
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return Err("disconnected".into());
                    }
                    _ => {}
                },
            }
        }
    }

    fn write(&mut self, data: Vec<u8>) {
        let (true, Some(mid)) = (self.connected, self.mid) else {
            return;
        };
        let profile = sps_profile_idc(&data);
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        // SPS 가 실린 키프레임마다 프로파일에 맞는 페이로드 타입을 다시 고른다(인코더 재시작 대비).
        if let Some(profile) = profile.filter(|p| self.payload.is_none_or(|(_, q)| q != *p)) {
            let types: Vec<(Pt, Option<u32>)> = writer
                .payload_params()
                .filter(|p| {
                    p.spec().codec == Codec::H264 && p.spec().format.packetization_mode == Some(1)
                })
                .map(|p| (p.pt(), p.spec().format.profile_level_id))
                .collect();
            if let Some(pt) = pick_payload_type(&types, profile) {
                self.payload = Some((pt, profile));
            }
        }
        let Some((pt, _)) = self.payload else { return };
        let now = Instant::now();
        let rtp_time = MediaTime::from_90khz(self.clock.next(now));
        let written = writer.write(pt, now, rtp_time, data);
        match written {
            Ok(()) if !self.reported => {
                self.reported = true;
                (self.on_event)(RtcEvent::Note(format!(
                    "first frame sent to the browser (payload type {pt})"
                )));
            }
            Err(error) if !self.failed => {
                self.failed = true;
                (self.on_event)(RtcEvent::Note(format!("frame not sent: {error}")));
            }
            _ => {}
        }
    }
}

/*
 * RTP 시각
 *
 * 변경 전 정책 - Host 가 준 캡처 시각에서 첫 프레임 시각을 뺐다. 캡처 시각은 새 화면이면 부팅 기준, 멈춘 화면을 다시
 *   보내는 프레임이면 벽시계 기준이라 서로 섞였다. 멈춘 화면이 먼저 오면 그 뒤 프레임의 시각이 모두 0 이 되고, 반대면
 *   수십 년을 건너뛰어 브라우저가 그림을 그리지 못했다.
 * 변경 후 정책 - 보내는 순간의 단조 시계로 만들고 프레임마다 반드시 늘어난다.
 * 변경 이유 - 브라우저 화면 보기가 검게만 나오는 문제를 고친다.
 * 영향 범위 - 웹 접속의 화면 영상. Host 와 폰 앱의 영상 시각은 그대로다.
 */
#[derive(Default)]
struct RtpClock {
    start: Option<Instant>,
    last: Option<u64>,
}

impl RtpClock {
    /// `now` 의 RTP 시각(90kHz). 앞 값보다 늘 크다.
    fn next(&mut self, now: Instant) -> u64 {
        let start = *self.start.get_or_insert(now);
        let ticks = now.saturating_duration_since(start).as_micros() as u64 * 9 / 100;
        let ticks = self.last.map_or(ticks, |last| ticks.max(last + 1));
        self.last = Some(ticks);
        ticks
    }
}

/// 첫 SPS(NAL 7)의 profile_idc.
pub fn sps_profile_idc(data: &[u8]) -> Option<u8> {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if data[i + 3] & 0x1f == 7 {
                return Some(data[i + 4]);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    None
}

/// answer 에 H.264 High(packetization-mode 1)가 남았나. 브라우저가 받겠다고 한 것만 answer 에 남는다.
pub fn high_profile_agreed(answer: &str) -> bool {
    answer
        .lines()
        .filter(|line| line.starts_with("a=fmtp:"))
        .map(str::to_ascii_lowercase)
        .any(|line| line.contains("profile-level-id=64") && line.contains("packetization-mode=1"))
}

/// 협상된 H.264 페이로드 타입 중 profile_idc 가 같은 것, 없으면 첫 것.
pub fn pick_payload_type<P: Copy>(types: &[(P, Option<u32>)], profile_idc: u8) -> Option<P> {
    types
        .iter()
        .find(|(_, id)| id.map(|v| (v >> 16) as u8) == Some(profile_idc))
        .or_else(|| types.first())
        .map(|(pt, _)| *pt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use str0m::media::Direction;

    #[test]
    fn profile_comes_from_the_sps() {
        let high = [
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xac, 0, 0, 0, 1, 0x68, 0xee,
        ];
        assert_eq!(sps_profile_idc(&high), Some(0x64));
        assert_eq!(
            sps_profile_idc(&[0, 0, 1, 0x67, 0x42, 0xc0, 0x1f]),
            Some(0x42)
        );
        assert_eq!(sps_profile_idc(&[0, 0, 0, 1, 0x41, 1, 2, 3]), None);
    }

    #[test]
    fn payload_type_follows_the_profile() {
        let types = [
            (108u8, Some(0x42e01f)),
            (118, Some(0x64001f)),
            (116, Some(0x4d001f)),
        ];
        assert_eq!(pick_payload_type(&types, 0x64), Some(118));
        assert_eq!(pick_payload_type(&types, 0x4d), Some(116));
        assert_eq!(pick_payload_type(&types, 0x7a), Some(108));
        assert_eq!(pick_payload_type::<u8>(&[], 0x64), None);
    }

    #[test]
    fn high_is_agreed_only_when_the_browser_offers_it() {
        let answer_to = |high: bool| {
            let mut config = RtcConfig::new()
                .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
                .clear_codecs();
            config
                .codec_config()
                .add_h264(108.into(), Some(109.into()), true, 0x42e01f);
            if high {
                config
                    .codec_config()
                    .add_h264(114.into(), Some(115.into()), true, 0x64001f);
            }
            let mut rtc = config.build(Instant::now());
            let mut change = rtc.sdp_api();
            change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            let (offer, _pending) = change.apply().unwrap();
            RtcSender::start(
                &offer.to_sdp_string(),
                &["127.0.0.1".parse().unwrap()],
                |_| {},
            )
            .expect("answer")
            .1
        };
        assert!(high_profile_agreed(&answer_to(true)));
        assert!(!high_profile_agreed(&answer_to(false)));
    }

    #[test]
    fn a_browser_without_h264_is_refused() {
        let mut rtc = RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_vp8(true)
            .build(Instant::now());
        let mut change = rtc.sdp_api();
        change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, _pending) = change.apply().unwrap();
        let offer = offer.to_sdp_string();
        assert!(RtcSender::start(&offer, &["127.0.0.1".parse().unwrap()], |_| {}).is_err());
    }

    #[test]
    fn an_offer_with_no_allowed_address_is_refused() {
        let error = RtcSender::start("v=0\r\n", &[], |_| {}).err();
        assert!(error.is_some());
        // 공인 주소는 후보가 되지 않는다.
        let client = Client::new();
        let error = RtcSender::start(&client.offer, &["8.8.8.8".parse().unwrap()], |_| {}).err();
        assert_eq!(error.as_deref(), Some("no_address"));
    }

    /// 브라우저 대신 str0m 클라이언트(recvonly 영상 offer)가 실제 UDP 루프백으로 붙는다.
    struct Client {
        rtc: Rtc,
        socket: UdpSocket,
        offer: String,
        pending: Option<str0m::change::SdpPendingOffer>,
    }

    impl Client {
        fn new() -> Self {
            let mut rtc = RtcConfig::new()
                .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
                .clear_codecs()
                .enable_h264(true)
                .build(Instant::now());
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
            let mut change = rtc.sdp_api();
            change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            let (offer, pending) = change.apply().unwrap();
            Self {
                rtc,
                socket,
                offer: offer.to_sdp_string(),
                pending: Some(pending),
            }
        }

        fn accept(&mut self, answer: &str) {
            let answer = str0m::change::SdpAnswer::from_sdp_string(answer).unwrap();
            let pending = self.pending.take().unwrap();
            self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
        }

        /// `until` 까지, 또는 `enough` 장을 받을 때까지 돌며 받은 영상 프레임 수.
        fn run(
            &mut self,
            until: Instant,
            enough: usize,
            mut each: impl FnMut(&mut Rtc, Mid, usize),
        ) -> usize {
            let mut frames = 0;
            let mut buffer = vec![0u8; DATAGRAM_BYTES];
            while Instant::now() < until && frames < enough {
                let deadline = loop {
                    match self.rtc.poll_output().unwrap() {
                        Output::Timeout(at) => break at,
                        Output::Transmit(t) => {
                            let _ = self.socket.send_to(&t.contents, t.destination);
                        }
                        Output::Event(Event::MediaData(data)) => {
                            frames += 1;
                            each(&mut self.rtc, data.mid, frames);
                        }
                        Output::Event(_) => {}
                    }
                };
                let wait = deadline
                    .min(until)
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1));
                self.socket.set_read_timeout(Some(wait)).unwrap();
                let input = match self.socket.recv_from(&mut buffer) {
                    Ok((n, source)) => Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: self.socket.local_addr().unwrap(),
                            contents: buffer[..n].try_into().unwrap(),
                        },
                    ),
                    Err(_) => Input::Timeout(Instant::now()),
                };
                self.rtc.handle_input(input).unwrap();
            }
            frames
        }
    }

    /// High 프로파일 키프레임(SPS·PPS·IDR) 하나와 그 뒤 P 프레임 모양의 액세스 단위.
    fn access_unit(key: bool, n: u8) -> Vec<u8> {
        let mut out = Vec::new();
        if key {
            out.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40]);
            out.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xeb, 0xe3, 0xcb]);
            out.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, n]);
        } else {
            out.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9a, n]);
        }
        out.extend(std::iter::repeat_n(n, 3000)); // 여러 RTP 패킷으로 나뉘는 크기
        out
    }

    #[test]
    fn frame_times_always_grow_at_the_real_pace() {
        let start = Instant::now();
        let mut clock = RtpClock::default();
        assert_eq!(clock.next(start), 0);
        // 같은 순간이나 앞선 순간에 와도 늘어난다.
        assert_eq!(clock.next(start), 1);
        assert_eq!(clock.next(start), 2);
        assert_eq!(clock.next(start + Duration::from_secs(1)), 90_000);
        assert_eq!(clock.next(start + Duration::from_millis(500)), 90_001);
    }

    #[test]
    fn a_browser_offer_is_answered_and_frames_arrive_over_udp() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut client = Client::new();
        let seen = Arc::clone(&events);
        let (sender, answer) =
            RtcSender::start(&client.offer, &["127.0.0.1".parse().unwrap()], move |e| {
                seen.lock().unwrap().push(e)
            })
            .expect("answer");
        assert!(answer.contains("a=ice-lite"), "Mac answers as ICE-lite");
        assert!(answer.contains("H264"));
        client.accept(&answer);

        // 33ms 마다 프레임을 넣는다(연결 전 프레임은 버려진다). 디버그 빌드는 DTLS 키 생성이 느려 연결까지
        // 수 초 걸릴 수 있어, 클라이언트가 다 받을 때까지 계속 넣는다.
        let done = Arc::new(AtomicBool::new(false));
        let feeding = Arc::clone(&done);
        let feeder = std::thread::spawn(move || {
            let mut n = 0u64;
            while !feeding.load(Ordering::SeqCst) {
                sender.send_frame(access_unit(n % 30 == 0, n as u8));
                n += 1;
                std::thread::sleep(Duration::from_millis(33));
            }
            sender
        });
        let mut asked = false;
        let deadline = Instant::now() + Duration::from_secs(30);
        let frames = client.run(deadline, 30, |rtc, mid, count| {
            // 몇 장 받은 뒤 브라우저처럼 키프레임을 달라고 한다(PLI).
            if count == 5 && !asked {
                asked = true;
                if let Some(mut writer) = rtc.writer(mid) {
                    let _ = writer.request_keyframe(None, str0m::media::KeyframeRequestKind::Pli);
                }
            }
        });
        // 키프레임 요청(RTCP)이 Mac 쪽에 닿을 시간을 조금 더 준다.
        let _ = client.run(
            Instant::now() + Duration::from_millis(500),
            usize::MAX,
            |_, _, _| {},
        );
        done.store(true, Ordering::SeqCst);
        let sender = feeder.join().unwrap();
        let events = events.lock().unwrap().clone();
        assert!(events.contains(&RtcEvent::Connected), "{events:?}");
        assert!(frames >= 20, "frames arrive over UDP: {frames}");
        assert!(
            events.contains(&RtcEvent::KeyframeRequest),
            "the browser's keyframe request reaches the relay: {events:?}"
        );
        sender.stop();
    }
}
