// Derived from herdr v0.9.5 (2ecf19a) src/beamlink/tap.rs, Apache-2.0.
// Modified by BeamLink: the registry holds BeamLink sessions' panes and PTY
// handles (blt-pane/blt-pty) instead of herdr pane parts; publish is driven by
// the pane output observer.

//! Raw PTY stream tap for the native macOS workspace.
//!
//! 변경 전 정책 - 클라이언트는 herdr가 pane 화면을 다시 그린 TerminalAnsi diff만
//!   받았다. 그 프레임에는 입력 모드(?1049, 마우스, bracketed paste, 앱 커서 키,
//!   kitty 키보드)와 스크롤백이 없어서, 받는 쪽 에뮬레이터는 화면 거울일 뿐
//!   키·마우스를 올바르게 인코딩하거나 히스토리를 가질 수 없었다.
//! 변경 후 정책 - pane이 PTY에서 읽은 바이트를 에뮬레이터에 넣는 그 자리(코어
//!   잠금 안)에서 구독자에게도 그대로 넘긴다. 구독 시작 시에는 같은 잠금 안에서
//!   현재 화면과 터미널 상태 전체를 VT로 직렬화해 먼저 보내므로, 이어지는 원시
//!   바이트와 빈틈·중복 없이 이어진다. 입력은 PTY writer에 바로 쓴다(컨트롤러
//!   불필요).
//! 변경 이유 - Mac 워크스페이스 창은 실제 터미널 에뮬레이터(SwiftTerm)로 동작해야
//!   한다. 모드·응답·에이전트 감지의 기준은 계속 런타임의 ghostty가 갖는다.
//! 영향 범위 - 구독자가 있는 pane의 PTY 읽기 경로에 non-blocking try_send만 더한다.
//!   구독자가 없으면 원자적 카운터 하나만 보고 빠진다. 폰(TerminalAnsi) 경로 불변.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use bytes::Bytes;

use blt_pane::ghostty_vt::KittyReplayStep;
use blt_pane::{PaneTerminal, WheelRouting};
use blt_pty::PtyHandle;

/// Per-subscriber backlog. A GUI that falls this far behind is dropped and
/// re-subscribes (fresh snapshot) rather than ever blocking the PTY reader.
pub const SUBSCRIBER_QUEUE_DEPTH: usize = 1024;

/// Scrollback replayed into a GUI on attach. Keeps the sync frame far below
/// the 8 MiB BLT1 cap; older history stays in the runtime.
pub const SYNC_HISTORY_ROWS: usize = 2000;

/// One message for a GUI subscriber, in PTY order.
#[derive(Debug)]
pub enum TapEvent {
    /// Full terminal state at subscription time; feed before any output.
    Sync { cols: u16, rows: u16, vt: Vec<u8> },
    /// Like [`TapEvent::Sync`], but the subscriber already holds every kitty image (same graphics
    /// generation as it asked for), so no image replay follows — it re-places its own images.
    SyncKeepImages { cols: u16, rows: u16, vt: Vec<u8> },
    /// The kitty images on screen, right after a [`TapEvent::Sync`]. The stream forwarder encodes
    /// them into output messages (gui.rs), so neither base64 nor compression runs under the pane lock.
    Images(Vec<KittyReplayStep>),
    /// Raw PTY output, exactly as the emulator consumed it.
    Output(Vec<u8>),
    /// The PTY grid changed; resize before feeding the next output.
    Resize { cols: u16, rows: u16 },
}

#[derive(Debug, PartialEq, Eq)]
pub enum TapError {
    UnknownTerminal,
    TerminalGone,
    NoInputWriter,
    InputClosed,
    InputBusy,
    Snapshot(String),
}

impl std::fmt::Display for TapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TapError::UnknownTerminal => write!(f, "unknown terminal"),
            TapError::TerminalGone => write!(f, "terminal already closed"),
            TapError::NoInputWriter => write!(f, "terminal has no PTY writer"),
            TapError::InputClosed => write!(f, "PTY input closed"),
            TapError::InputBusy => write!(f, "PTY input queue full"),
            TapError::Snapshot(err) => write!(f, "state snapshot failed: {err}"),
        }
    }
}

struct Subscriber {
    id: u64,
    tx: SyncSender<TapEvent>,
}

struct PaneTap {
    terminal_id: String,
    terminal: Weak<PaneTerminal>,
    input: Option<Arc<PtyHandle>>,
    /// The pane's shell pid (0 until spawned / after exit).
    child_pid: Arc<AtomicU32>,
    subscribers: Vec<Subscriber>,
}

#[derive(Default)]
struct Registry {
    /// Keyed by raw pane id: the PTY reader only knows its pane.
    panes: HashMap<u32, PaneTap>,
    /// Runtime terminal id (`w…`) → raw pane id.
    by_terminal: HashMap<String, u32>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
static SUBSCRIBER_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT_SUBSCRIBER: AtomicU64 = AtomicU64::new(1);

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY
        .get_or_init(|| Mutex::new(Registry::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Parts of a live session the tap needs. Called by the session on creation.
pub struct TapParts {
    pub pane_id: u32,
    pub terminal_id: String,
    pub terminal: Arc<PaneTerminal>,
    pub input: Option<Arc<PtyHandle>>,
    pub child_pid: Arc<AtomicU32>,
}

/// Called when the runtime gains a terminal.
pub fn register(parts: TapParts) {
    let TapParts {
        pane_id,
        terminal_id,
        terminal,
        input,
        child_pid,
    } = parts;
    let mut reg = registry();
    let previous = reg.panes.insert(
        pane_id,
        PaneTap {
            terminal_id: terminal_id.clone(),
            terminal: Arc::downgrade(&terminal),
            input,
            child_pid,
            subscribers: Vec::new(),
        },
    );
    if let Some(previous) = previous {
        SUBSCRIBER_COUNT.fetch_sub(previous.subscribers.len(), Ordering::AcqRel);
        reg.by_terminal.remove(&previous.terminal_id);
    }
    reg.by_terminal.insert(terminal_id, pane_id);
}

/// Called when the runtime drops a terminal. Dropping the senders ends every
/// subscriber's stream.
pub fn unregister(terminal_id: &str) {
    let mut reg = registry();
    if let Some(pane) = reg.by_terminal.remove(terminal_id) {
        if let Some(tap) = reg.panes.remove(&pane) {
            SUBSCRIBER_COUNT.fetch_sub(tap.subscribers.len(), Ordering::AcqRel);
        }
    }
}

/// PTY output for `pane_id`, called with the pane's emulator core locked
/// (the pane output observer runs there).
pub fn publish(pane_id: u32, bytes: &[u8]) {
    if SUBSCRIBER_COUNT.load(Ordering::Acquire) == 0 || bytes.is_empty() {
        return;
    }
    deliver(pane_id, || TapEvent::Output(bytes.to_vec()));
}

/// PTY grid change for `pane_id`.
pub fn publish_resize(pane_id: u32, cols: u16, rows: u16) {
    if SUBSCRIBER_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    deliver(pane_id, || TapEvent::Resize { cols, rows });
}

fn deliver(pane_id: u32, event: impl Fn() -> TapEvent) {
    let mut reg = registry();
    let Some(tap) = reg.panes.get_mut(&pane_id) else {
        return;
    };
    let before = tap.subscribers.len();
    tap.subscribers
        .retain(|subscriber| match subscriber.tx.try_send(event()) {
            Ok(()) => true,
            // Too far behind, or gone: drop it. The GUI sees its stream end and
            // re-subscribes for a fresh snapshot; the PTY reader never waits.
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        });
    let dropped = before - tap.subscribers.len();
    if dropped > 0 {
        SUBSCRIBER_COUNT.fetch_sub(dropped, Ordering::AcqRel);
    }
}

/// Subscribe to a terminal's raw stream. The first event is always
/// [`TapEvent::Sync`]; output follows from the same instant.
pub fn subscribe(terminal_id: &str) -> Result<(u64, Receiver<TapEvent>), TapError> {
    subscribe_with(terminal_id, None).map(|(id, rx, _)| (id, rx))
}

/*
 * 그림을 이미 가진 구독자에게 그림 다시 보내기 생략
 *
 * 변경 전 정책 - 구독할 때마다 sync 뒤에 보이는 kitty 그림 전부를 다시 보냈다(그림 있는 xita 세션 5.8 MB).
 * 변경 후 정책 - `keep_images` 로 구독자가 가진 그림 세대를 받아, 지금 세대와 같으면 그림을 보내지 않고 첫
 *   이벤트를 [`TapEvent::SyncKeepImages`] 로 한다(구독자가 자기 그림을 다시 놓는다). 다르거나 없으면 지금처럼.
 *   돌려주는 세 번째 값은 이 구독 시점의 그림 세대.
 * 변경 이유 - 원격 Mac 재동기 때 수 MB 몰림이 같은 스트림의 입력 에코를 늦췄다(사용자 "반응성이 조금이라도 늦으면
 *   안 된다").
 * 영향 범위 - `keep_images` 를 주는 구독(원격 Mac Host 의 재동기)만. 보통 구독은 그대로.
 */
pub fn subscribe_with(
    terminal_id: &str,
    keep_images: Option<u64>,
) -> Result<(u64, Receiver<TapEvent>, u64), TapError> {
    let terminal = live_terminal(terminal_id)?;

    // Lock order everywhere: pane core, then registry (publish runs inside
    // the PTY reader with the core held). Holding the core across snapshot
    // and registration is what makes the stream gap- and duplicate-free.
    /*
     * 구독 시작 때 kitty 그림 다시 보내기
     *
     * 변경 전 정책 - sync 는 글자 상태만 실어, 나중에 붙은 GUI(창을 나중에 연 Mac·다시 연결)는 이미 화면에 있던
     *   그림을 받지 못했다.
     * 변경 후 정책 - 같은 잠금 안에서 보이는 그림의 화소를 떠서(`kitty_replay`) sync 바로 뒤에 Images 로 넣는다.
     *   VT 로 만들어 나누는 일은 보내는 스레드가 한다. 뜨지 못하면 그림 없이 전과 같다.
     * 변경 이유 - 터미널 그림 지원(사용자 "다 넣어줘").
     * 영향 범위 - 그림이 있는 터미널의 GUI 구독 시작만. 폰 경로·런타임 터미널 상태는 그대로.
     */
    let (cols, rows, vt, images, generation, keep) = terminal.with_terminal(|term| {
        let vt = term
            .format_state_vt(SYNC_HISTORY_ROWS)
            .map_err(|err| TapError::Snapshot(format!("{err:?}")))?;
        let generation = term.kitty_graphics_generation().unwrap_or(0);
        // 세대를 읽지 못하면(0) 늘 보낸다 — 그림을 잃는 것보다 다시 보내는 편이 낫다.
        let keep = generation != 0 && keep_images == Some(generation);
        let images = if keep {
            Vec::new()
        } else {
            term.kitty_replay().unwrap_or_default()
        };
        Ok((
            term.cols().unwrap_or(80),
            term.rows().unwrap_or(24),
            vt.into_bytes(),
            images,
            generation,
            keep,
        ))
    })?;

    let (tx, rx) = mpsc::sync_channel(SUBSCRIBER_QUEUE_DEPTH);
    let first = if keep {
        TapEvent::SyncKeepImages { cols, rows, vt }
    } else {
        TapEvent::Sync { cols, rows, vt }
    };
    tx.try_send(first)
        .map_err(|_| TapError::Snapshot("subscriber queue rejected snapshot".into()))?;
    if !images.is_empty() {
        tx.try_send(TapEvent::Images(images))
            .map_err(|_| TapError::Snapshot("subscriber queue rejected images".into()))?;
    }

    let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
    {
        let mut reg = registry();
        let pane = *reg
            .by_terminal
            .get(terminal_id)
            .ok_or(TapError::UnknownTerminal)?;
        let tap = reg.panes.get_mut(&pane).ok_or(TapError::UnknownTerminal)?;
        tap.subscribers.push(Subscriber { id, tx });
        SUBSCRIBER_COUNT.fetch_add(1, Ordering::AcqRel);
    }
    Ok((id, rx, generation))
}

/// Stop one subscription (its stream ends).
pub fn unsubscribe(terminal_id: &str, subscriber_id: u64) {
    let mut reg = registry();
    let Some(&pane) = reg.by_terminal.get(terminal_id) else {
        return;
    };
    if let Some(tap) = reg.panes.get_mut(&pane) {
        let before = tap.subscribers.len();
        tap.subscribers
            .retain(|subscriber| subscriber.id != subscriber_id);
        let removed = before - tap.subscribers.len();
        if removed > 0 {
            SUBSCRIBER_COUNT.fetch_sub(removed, Ordering::AcqRel);
        }
    }
}

/// Write raw input to the terminal's PTY, alongside any other client.
pub fn write_input(terminal_id: &str, bytes: Vec<u8>) -> Result<(), TapError> {
    let input = {
        let reg = registry();
        let pane = reg
            .by_terminal
            .get(terminal_id)
            .ok_or(TapError::UnknownTerminal)?;
        reg.panes
            .get(pane)
            .ok_or(TapError::UnknownTerminal)?
            .input
            .clone()
            .ok_or(TapError::NoInputWriter)?
    };
    input
        .try_write_user_input(Bytes::from(bytes))
        .map_err(|err| match err {
            blt_pty::InputError::Full(_) => TapError::InputBusy,
            blt_pty::InputError::Closed(_) => TapError::InputClosed,
        })
}

/// The pane's shell pid (0 before spawn / after exit).
pub fn child_pid(terminal_id: &str) -> Option<u32> {
    let reg = registry();
    let pane = reg.by_terminal.get(terminal_id)?;
    Some(reg.panes.get(pane)?.child_pid.load(Ordering::Acquire))
}

/// Name of the program in the terminal's foreground (the job leader).
pub fn foreground_program(terminal_id: &str) -> Option<String> {
    let pid = child_pid(terminal_id)?;
    if pid == 0 {
        return None;
    }
    // Looks through nested terminals (kiro-cli shell integration, script …).
    crate::beamlink::process::foreground_program(pid)
}

/// Live input modes of a terminal's pane, as the phone needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputModes {
    pub alternate_screen: bool,
    pub mouse_reporting: bool,
    pub wheel_routing: Option<WheelRouting>,
}

/// Result of a touch tap request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchTapOutcome {
    Delivered,
    NoMouseReporting,
    /// Mouse reporting is on but the pane's encoder produced nothing for the
    /// cell (e.g. outside the grid).
    Unencodable,
}

pub fn input_modes(terminal_id: &str) -> Result<InputModes, TapError> {
    let terminal = live_terminal(terminal_id)?;
    Ok(modes_of(&terminal))
}

/// Whether the pane's viewport sits above its newest row, when the Host owns
/// the scroll position. `None` when the program in the pane owns it.
pub fn scrolled_up(terminal_id: &str) -> Option<bool> {
    let terminal = live_terminal(terminal_id).ok()?;
    scrolled_up_of(&terminal)
}

fn scrolled_up_of(terminal: &PaneTerminal) -> Option<bool> {
    // Same test the scroll routing uses: only then does the viewport move.
    if terminal.plain_page_keys_use_host_scrollback() != Some(true) {
        return None;
    }
    Some(
        terminal
            .scroll_metrics()
            .is_some_and(|metrics| metrics.offset_from_bottom > 0),
    )
}

/// Left click (press + release) at a 0-based cell of the PTY grid.
pub fn touch_tap(terminal_id: &str, column: u16, row: u16) -> Result<TouchTapOutcome, TapError> {
    let terminal = live_terminal(terminal_id)?;
    if !terminal.mouse_reporting_enabled() {
        return Ok(TouchTapOutcome::NoMouseReporting);
    }
    let Some(bytes) = terminal.encode_left_click(column, row) else {
        return Ok(TouchTapOutcome::Unencodable);
    };
    write_input(terminal_id, bytes)?;
    Ok(TouchTapOutcome::Delivered)
}

/// One history page read straight from the live pane (see read_cap). The
/// core lock is held only for the row reads. `prefix` carries rows persisted
/// before a runtime restart (see `scrollback.rs`); they are served as the
/// logical rows above the live buffer.
pub fn history_page(
    terminal_id: &str,
    prefix: &[String],
    request: &crate::beamlink::read_cap::PageRequest,
) -> Result<crate::beamlink::read_cap::PageRows, TapError> {
    let terminal = live_terminal(terminal_id)?;
    terminal
        .with_terminal(|term| {
            crate::beamlink::read_cap::read_page_rows_with_prefix(term, prefix, request)
        })
        .map_err(|err| TapError::Snapshot(format!("{err:?}")))
}

/// Newest text rows of a pane (scrollback snapshot payload for
/// `scrollback.rs`). Same lock contract as the page reads.
pub fn read_recent_rows(terminal_id: &str, max_rows: usize) -> Result<Vec<String>, TapError> {
    let terminal = live_terminal(terminal_id)?;
    terminal
        .with_terminal(|term| crate::beamlink::read_cap::read_recent_rows(term, max_rows))
        .map_err(|err| TapError::Snapshot(format!("{err:?}")))
}

fn modes_of(terminal: &PaneTerminal) -> InputModes {
    InputModes {
        alternate_screen: terminal.alternate_screen_active(),
        mouse_reporting: terminal.mouse_reporting_enabled(),
        wheel_routing: terminal.wheel_routing(),
    }
}

fn live_terminal(terminal_id: &str) -> Result<Arc<PaneTerminal>, TapError> {
    let terminal = {
        let reg = registry();
        let pane = reg
            .by_terminal
            .get(terminal_id)
            .ok_or(TapError::UnknownTerminal)?;
        reg.panes
            .get(pane)
            .ok_or(TapError::UnknownTerminal)?
            .terminal
            .clone()
    };
    terminal.upgrade().ok_or(TapError::TerminalGone)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane_with(bytes: &[u8]) -> Arc<PaneTerminal> {
        let mut terminal = blt_pane::ghostty_vt::Terminal::new(20, 6, 100).expect("terminal");
        terminal.write(bytes);
        let pane = PaneTerminal::from_terminal(terminal).expect("pane");
        Arc::new(pane)
    }

    #[test]
    fn unknown_terminal_is_reported() {
        assert_eq!(
            subscribe("term_missing").err(),
            Some(TapError::UnknownTerminal)
        );
        assert_eq!(
            write_input("term_missing", b"x".to_vec()).err(),
            Some(TapError::UnknownTerminal)
        );
    }

    #[test]
    fn publish_without_subscribers_is_a_no_op() {
        publish(u32::MAX, b"ignored");
        publish_resize(u32::MAX, 80, 24);
    }

    #[test]
    fn unknown_terminal_modes_and_tap_are_reported() {
        assert_eq!(
            input_modes("term_missing").err(),
            Some(TapError::UnknownTerminal)
        );
        assert_eq!(
            touch_tap("term_missing", 0, 0).err(),
            Some(TapError::UnknownTerminal)
        );
    }

    #[test]
    fn plain_shell_reports_no_mouse_and_host_scroll() {
        let pane = pane_with(b"$ ");
        let modes = modes_of(&pane);
        assert!(!modes.alternate_screen);
        assert!(!modes.mouse_reporting);
        assert_eq!(modes.wheel_routing, Some(WheelRouting::HostScroll));
    }

    #[test]
    fn mouse_tui_reports_alternate_screen_and_mouse() {
        let pane = pane_with(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        let modes = modes_of(&pane);
        assert!(modes.alternate_screen);
        assert!(modes.mouse_reporting);
        assert_eq!(modes.wheel_routing, Some(WheelRouting::MouseReport));
    }

    fn shell_with_scrollback() -> Arc<PaneTerminal> {
        let output: String = (1..=40).map(|n| format!("line {n}\r\n")).collect();
        pane_with(format!("{output}$ ").as_bytes())
    }

    #[test]
    fn shell_viewport_reports_whether_it_left_the_newest_row() {
        let pane = shell_with_scrollback();
        assert_eq!(
            scrolled_up_of(&pane),
            Some(false),
            "fresh output sits at the bottom"
        );
        pane.set_scroll_offset_from_bottom(5);
        assert_eq!(scrolled_up_of(&pane), Some(true), "scrolled into history");
        pane.set_scroll_offset_from_bottom(0);
        assert_eq!(scrolled_up_of(&pane), Some(false), "back at the newest row");
    }

    #[test]
    fn program_owned_scroll_position_is_unknown() {
        // Alternate screen (full-screen TUI) and mouse-reporting panes get the
        // touch scroll as keys/wheel: only the program knows where it is.
        assert_eq!(scrolled_up_of(&pane_with(b"\x1b[?1049h")), None);
        assert_eq!(scrolled_up_of(&pane_with(b"\x1b[?1000h\x1b[?1006h")), None);
        assert_eq!(scrolled_up("term_missing"), None);
    }

    /// 원격 재동기: 구독자가 지금과 같은 그림 세대를 알리면 그림 없이 SyncKeepImages, 아니면 Sync + 그림 전송.
    #[test]
    fn a_subscriber_with_the_current_images_gets_no_image_replay() {
        let mut terminal = blt_pane::ghostty_vt::Terminal::new(20, 6, 1000).expect("terminal");
        terminal
            .enable_kitty_graphics_with_media(false)
            .expect("kitty graphics");
        terminal.resize(20, 6, 8, 16).expect("cell pixels");
        // 1×1 RGBA 그림을 직접 전송하고 한 칸에 놓는다(a=T).
        terminal.write(b"\x1b_Ga=T,f=32,t=d,i=5,s=1,v=1,c=1,r=1,q=2;AAAA/w==\x1b\\");
        let pane = Arc::new(PaneTerminal::from_terminal(terminal).expect("pane"));
        let terminal_id = "w_keep_images";
        register(TapParts {
            pane_id: u32::MAX - 7,
            terminal_id: terminal_id.to_owned(),
            terminal: pane.clone(),
            input: None,
            child_pid: Arc::new(AtomicU32::new(0)),
        });

        let (first, rx, generation) = subscribe_with(terminal_id, None).expect("subscribe");
        assert_ne!(generation, 0, "the image bumped the graphics generation");
        assert!(matches!(rx.try_recv(), Ok(TapEvent::Sync { .. })));
        let Ok(TapEvent::Images(steps)) = rx.try_recv() else {
            panic!("a fresh subscriber gets the image");
        };
        assert!(steps.iter().any(|step| matches!(
            step,
            KittyReplayStep::Image { data, .. } if data == &[0, 0, 0, 255]
        )));
        unsubscribe(terminal_id, first);

        let (second, rx, same) = subscribe_with(terminal_id, Some(generation)).expect("keep");
        assert_eq!(same, generation);
        assert!(matches!(rx.try_recv(), Ok(TapEvent::SyncKeepImages { .. })));
        assert!(rx.try_recv().is_err(), "no image replay for a subscriber that has them");
        unsubscribe(terminal_id, second);

        let (third, rx, _) = subscribe_with(terminal_id, Some(generation + 1)).expect("stale");
        assert!(matches!(rx.try_recv(), Ok(TapEvent::Sync { .. })), "other generation: full sync");
        assert!(matches!(rx.try_recv(), Ok(TapEvent::Images(_))), "and the images again");
        unsubscribe(terminal_id, third);
    }

    #[test]
    fn left_click_encodes_sgr_press_and_release_at_one_based_cell() {
        let pane = pane_with(b"\x1b[?1000h\x1b[?1006h");
        let bytes = pane.encode_left_click(3, 2).expect("encoded");
        assert_eq!(bytes, b"\x1b[<0;4;3M\x1b[<0;4;3m".to_vec());
    }
}
