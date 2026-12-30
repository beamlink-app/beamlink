//! 터미널 페인 엔티티(심 ①②④⑥): 터미널 하나의 화면을 그린다.
//!
//! 그리기는 현행 Swift `GhosttyTerminalView` 규칙 그대로(렌더 단위가 이 자리를 넓힌다):
//! - 글꼴 = 시스템 모노(`NSFont.monospacedSystemFont`, 없으면 Menlo), 크기 = 워크스페이스 터미널 글꼴 설정.
//! - 칸 너비 = "M" advance 올림, 칸 높이 = ascent+descent 올림, 기준선은 칸 바닥에서
//!   `((높이 − (ascent+descent)) / 2 + descent)` 반올림 위.
//! - 격자는 왼쪽 10·위 6 여백 안에서 왼쪽 위부터. 여백까지 터미널 바탕으로 칠한다. 다른 기기가 크기를 쥐어
//!   격자가 페인보다 작거나 커도 그 크기 그대로 왼쪽 위에(넘치면 잘린다).
//! - 글자는 런 단위로 모양을 잡되 글리프마다 자기 칸에 놓는다(폴백 글꼴·한글·이모지 유지, 좁은 글리프는
//!   칸 가운데). 밑줄 = 기준선 아래 1~2, 취소선 = 기준선 위 x-height 절반.
//! - 커서: 포커스면 채운 블록(밑 글자는 바탕색으로 다시), 아니면 외곽선. bar·underline 은 2pt. 프로그램이
//!   깜빡임을 청하면 0.53초마다.
//! - 벨: 1.25초 동안 `bell_flashing`(머리줄·탭 글리프가 벨로).
//! - 입력: 페인을 누르면 포커스를 잡고 키를 인코딩해 보낸다(T2-a). 붙여 넣기·포커스 알림(T2-b),
//!   마우스 보고·휠 3분기·OSC 8 링크 ⌘클릭(T2-c). 키·붙여 넣기·마우스·포커스 알림은 모두 한 길
//!   ([`TerminalPane::write_input`])로 나가고, 그때 크기 주도권을 잡는다(현행 `terminalViewDidSendInput`).
//!   IME 조합(T3)은 gpui 입력 처리기로 받고 커서 자리에 밑줄과 함께 그린다([`super::ime`]).
//!   선택·스크롤백 이동은 T4.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use ghostty_vt::ffi;
use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, Corners, CursorStyle, DispatchPhase,
    ElementInputHandler, EntityInputHandler, EventEmitter, Font, FontStyle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, RenderImage, ScrollDelta,
    ScrollWheelEvent, SharedString, Styled as _, Task, TextRun, UTF16Selection, Window, canvas,
    div, fill, outline, point, px, size,
};

use super::TerminalStream;
use super::frame::{CursorShape, Frame, FrameImage, Line, Placed, Rgb};
use super::ime;
use super::keys::{self, KeyInput};
use super::mouse::{self, MouseInput, WheelRoute};
use crate::text_field::{TextField, TextFieldEvent};
use crate::workspace::model::file_tree::terminal_drop_text;
use gpui::{AppContext as _, Entity, Focusable as _};

/// 키 입력을 터미널로 보내는 길(뷰가 세션 피드를 감싸 넘긴다).
pub type WriteSink = std::sync::Arc<dyn Fn(&str, &[u8]) + Send + Sync>;

/// 현행 시스템 모노 글꼴(`NSFont.monospacedSystemFont`)의 패밀리 이름.
const SYSTEM_MONO: &str = ".AppleSystemUIFontMonospaced";
const FALLBACK_MONO: &str = "Menlo";
/* 격자 둘레 여백.
 * 변경 전 정책: 좌우 10pt·상하 6pt 여백 안에 격자를 그리고, 칸 수 내림으로 남는 자투리가 오른쪽·아래에 몰렸다.
 * 변경 후 정책: 여백 0 — 격자가 페인 왼쪽 위 끝부터 채운다(자투리만 오른쪽·아래에 남는다).
 * 변경 이유: 사용자 요청(2026-12-08) — 탭 안 터미널 영역의 좌우·하단 여백 제거.
 * 영향 범위: 칸 수 계산(cell_count → 런타임 resize), 마우스 좌표→칸 변환, IME 커서 위치, 격자 그리기.
 */
const INSET_X: f32 = 0.0;
const INSET_Y: f32 = 0.0;
/// 벨 표시 시간.
const BELL_FLASH: Duration = Duration::from_millis(1250);
/// 커서 깜빡임 간격.
const CURSOR_BLINK: Duration = Duration::from_millis(530);
/// 동기화 출력(DEC 2026) 동안 직전 화면을 두는 최대 시간(Ghostty 기본과 같다).
const SYNC_HOLD_MAX: Duration = Duration::from_secs(1);
/// 원격 페인: 에코를 기다리는 확정 글자만큼 조합 글자를 미는 최대 시간(그 뒤엔 커서 자리로).
const UNECHOED_TTL: Duration = Duration::from_millis(500);

/// 머리줄·탭이 다시 그려야 하는 바뀜.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneEvent {
    BellChanged,
    /// 키보드 포커스가 이 터미널로 들어왔다 — 뷰가 이 페인을 활성 페인으로(현행 `onFocus`).
    FocusIn,
    /// 미리 채운 history 맨 위에 닿았고 더 오래된 행이 있다 — 뷰가 최대치로 다시 채운다.
    /// `from_bottom` = 지금 맨 아래에서 올라간 행 수(다시 채운 뒤 같은 자리로).
    OlderHistory {
        from_bottom: usize,
    },
    /// 페인 크기에서 잰 칸 수가 바뀌었다(뷰가 크기 주도권을 잡는다). `cell_px` = 칸 하나의 기기
    /// 픽셀(너비, 높이) — kitty 그림 크기·PTY 픽셀 크기용.
    Resized {
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
    },
    /// 끌기·두 번·세 번 클릭 선택을 마쳐 그 글자를 클립보드에 복사했다(뷰가 '복사됨' 을 띄운다).
    Copied,
    /// 원격 머신 페인에 파일·그림을 넣었다 — 뷰가 [`TerminalPane::take_outgoing`] 을 그 Mac 에 올리고 올린 경로를
    /// 붙여 넣는다(`workspace::terminal_files`).
    Outgoing,
    /// 원격 화면 프레임 모드의 휠(행 수, 음수 = 위로) — 뷰가 그 공급으로 `terminal.scroll` 을 보낸다.
    RemoteScroll {
        rows: i32,
    },
}

/// 원격 머신에 올려야 그쪽 프로그램이 읽을 수 있는 것 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    /// 이 Mac 의 파일.
    File(std::path::PathBuf),
    /// 클립보드 그림(파일 이름 확장자, 내용).
    Image {
        extension: &'static str,
        bytes: Vec<u8>,
    },
}

pub struct TerminalPane {
    terminal: String,
    stream: Arc<TerminalStream>,
    frame: Arc<Frame>,
    /// 동기화 출력 때문에 새 프레임을 미루기 시작한 때(최대 [`SYNC_HOLD_MAX`]).
    sync_hold: Option<std::time::Instant>,
    /// 미룸이 끝나는 때 다시 그리게 하는 타이머.
    sync_wake: Option<Task<()>>,
    font_size: f32,
    /// 레이아웃의 활성 페인인가(뷰가 알려 준다). 활성이 되는 순간 키보드 포커스를 가져온다.
    active: bool,
    /// 다음 그리기 뒤에 키보드 포커스를 가져온다(활성 페인이 됐다).
    claim_focus: bool,
    /// 키보드 포커스 들어옴·나감·창 활성 바뀜 구독(처음 그릴 때 건다 — Window 가 필요).
    focus_watch: Vec<gpui::Subscription>,
    bell_flashing: bool,
    bell_expiry: Option<Task<()>>,
    /// 깜빡이는 커서의 지금 상태.
    blink_on: bool,
    blink: Option<Task<()>>,
    /// 포커스(클릭·키 입력).
    focus: gpui::FocusHandle,
    /// 키 입력을 보내는 길.
    write: Option<WriteSink>,
    /// 지난번 그리기의 페인 자리(창 좌표 — 칸 수 계산·마우스 위치).
    bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// 마지막으로 알린 칸 수와 칸 픽셀(같으면 다시 알리지 않는다).
    reported: std::cell::Cell<crate::workspace::terminal_size::GridSize>,
    /// 마지막 그리기의 화면 배율(칸 pt → 기기 픽셀).
    scale: std::cell::Cell<f32>,
    /// 마지막 그리기의 칸 치수(입력 때 크기 계산에 쓴다).
    metrics: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// 휠 소수 잔여.
    wheel: mouse::Wheel,
    /// 이 페인에서 왼쪽 버튼을 눌렀고 아직 안 뗐다(끌기·놓기는 페인 밖에서도 받는다).
    left_down: bool,
    /// 원격 머신 터미널(마우스 움직임을 프로그램에 보내지 않는다 — [`Self::mouse_down`]).
    remote: bool,
    /// 원격 페인에서 프로그램이 마우스를 잡은 채 누른 왼쪽 버튼(떼기 때 움직이지 않았으면 클릭으로 보낸다).
    remote_click: Option<RemoteClick>,
    /// 뷰가 원격 머신에 올릴 것([`PaneEvent::Outgoing`]).
    outgoing: Vec<Outgoing>,
    /// 포인터가 OSC 8 링크 위에 있다(손가락 커서).
    over_link: bool,
    /// IME 가 조합 중인 글자(확정 전). 비면 조합 중이 아니다.
    marked: String,
    /// 원격 페인: 확정해 보냈지만 아직 에코가 오지 않은 글자의 칸 수, 보낼 때 커서(열, 행), 보낸 때
    /// (조합 글자를 그만큼 민다 — [`ime::unechoed_columns`]).
    unechoed: Option<(u16, (u16, u16), std::time::Instant)>,
    /// 선택 끌기 중(누른 뒤 놓기 전).
    selecting: Option<SelectDrag>,
    /// 선택 끌기가 페인 위·아래로 나갔을 때 도는 자동 스크롤(행 변화량, 타이머).
    autoscroll: Option<(isize, Task<()>)>,
    /// ⌘F 찾기 막대 입력칸(처음 열 때 만든다)과 열림 여부.
    find: Option<Entity<TextField>>,
    find_open: bool,
    /// 검색이 따라잡을 때까지 한 걸음씩 도는 중.
    search_pumping: bool,
    /// kitty 그림 화소 키 → GPU 그림(보이는 것만 둔다).
    gpu_images: std::collections::HashMap<u64, Arc<RenderImage>>,
    /// 움직이는 그림의 다음 프레임 타이머(재생 중일 때만).
    animation_timer: Option<Task<()>>,
    /// 이 터미널의 지금 폴더(상대 경로를 풀 때 — 뷰가 세션 목록에서 알려 준다).
    cwd: Option<String>,
    /// 이 Mac 의 터미널인가(원격 머신 터미널의 경로는 이 Mac 에 없어 열지 않는다).
    local: bool,
    /// ⌘ 를 누른 채 올린 링크·경로(줄, 칸 범위, 열 대상) — 밑줄을 긋는다.
    cmd_link: Option<(u16, Range<u16>, OpenTarget)>,
}

fn image_extension(format: gpui::ImageFormat) -> &'static str {
    match format {
        gpui::ImageFormat::Png => "png",
        gpui::ImageFormat::Jpeg => "jpg",
        gpui::ImageFormat::Webp => "webp",
        gpui::ImageFormat::Gif => "gif",
        gpui::ImageFormat::Svg => "svg",
        gpui::ImageFormat::Bmp => "bmp",
        gpui::ImageFormat::Tiff => "tiff",
    }
}

/// ⌘클릭으로 열 것.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OpenTarget {
    Url(String),
    Folder(std::path::PathBuf),
    File(std::path::PathBuf),
}

/// 원격 페인에서 미뤄 둔 누름 하나.
#[derive(Debug, Clone, Copy)]
struct RemoteClick {
    position: Point<Pixels>,
    modifiers: Modifiers,
    /// 누른 칸 — 다른 칸으로 끌면 클릭이 아니라 선택이다.
    cell: (u16, u16),
    moved: bool,
}

/// 선택 끌기 하나.
#[derive(Debug, Clone, Copy)]
struct SelectDrag {
    /// 누른 칸(화면 좌표 — 스크롤해도 내용에 붙는다).
    anchor: (u16, u32),
    /// 누른 횟수(1 = 범위, 2 = 단어, 3 = 줄).
    clicks: usize,
    /// 마지막 포인터 위치(자동 스크롤 때 끝점).
    pointer: Point<Pixels>,
}

/// 자동 스크롤 시작 경계(페인 위·아래 밖 pt)·주기·한 번에 움직일 행(현행 18pt·0.05초·2행).
const AUTOSCROLL_EDGE: f32 = 18.0;
const AUTOSCROLL_EVERY: std::time::Duration = std::time::Duration::from_millis(50);
const AUTOSCROLL_ROWS: isize = 2;

impl EventEmitter<PaneEvent> for TerminalPane {}

pub fn rgb_hsla(color: Rgb, alpha: f32) -> Hsla {
    gpui::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: alpha,
    }
    .into()
}

impl TerminalPane {
    pub fn new(
        terminal: String,
        stream: Arc<TerminalStream>,
        font_size: f32,
        focus: gpui::FocusHandle,
    ) -> Self {
        Self {
            terminal,
            stream,
            frame: Arc::new(Frame::default()),
            sync_hold: None,
            sync_wake: None,
            font_size,
            active: false,
            claim_focus: false,
            focus_watch: Vec::new(),
            bell_flashing: false,
            bell_expiry: None,
            blink_on: true,
            blink: None,
            focus,
            write: None,
            bounds: Default::default(),
            reported: std::cell::Cell::new((0, 0, None)),
            scale: std::cell::Cell::new(1.0),
            metrics: Default::default(),
            wheel: mouse::Wheel::default(),
            left_down: false,
            remote: false,
            remote_click: None,
            outgoing: Vec::new(),
            over_link: false,
            marked: String::new(),
            unechoed: None,
            selecting: None,
            autoscroll: None,
            find: None,
            find_open: false,
            search_pumping: false,
            gpu_images: Default::default(),
            animation_timer: None,
            cwd: None,
            local: true,
            cmd_link: None,
        }
    }

    /// 뷰가 알려 주는 터미널 위치(⌘클릭 경로를 풀 때 쓴다).
    pub fn set_location(&mut self, cwd: Option<String>, local: bool) {
        self.cwd = cwd;
        self.local = local;
    }

    /// 심 ⑦: 키 입력을 보낼 곳(뷰가 세션 피드로).
    pub fn set_writer(&mut self, write: WriteSink) {
        self.write = Some(write);
    }

    /// 원격 머신의 터미널이다(마우스는 클릭만 프로그램에 보낸다).
    pub fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    pub fn focus_handle(&self) -> gpui::FocusHandle {
        self.focus.clone()
    }

    /// 페인 크기와 칸 치수로 지금 칸 수(여백 `INSET_X`·`INSET_Y` 안).
    pub fn cell_count(&self) -> Option<(u16, u16)> {
        let size = self.bounds.get()?.size;
        let (cell_width, cell_height) = self.metrics.get()?;
        let cols = ((f32::from(size.width) - 2.0 * INSET_X) / cell_width.max(1.0)).floor();
        let rows = ((f32::from(size.height) - 2.0 * INSET_Y) / cell_height.max(1.0)).floor();
        if cols < 1.0 || rows < 1.0 {
            return None;
        }
        Some((
            (cols.min(f32::from(u16::MAX)) as u16).max(1),
            (rows.min(f32::from(u16::MAX)) as u16).max(1),
        ))
    }

    /// 칸 하나의 기기 픽셀(칸 pt × 화면 배율, 1~1000 — 런타임 `cellWidthPx`·`cellHeightPx` 범위).
    pub fn cell_pixels(&self) -> Option<(u32, u32)> {
        let (cell_width, cell_height) = self.metrics.get()?;
        let scale = self.scale.get().max(1.0);
        let device = |pt: f32| ((pt * scale).round() as u32).clamp(1, 1000);
        Some((device(cell_width), device(cell_height)))
    }

    /*
     * 데스크탑으로 돌아오면 크기 되찾기
     *
     * 변경 전 정책 - 칸 수가 바뀔 때만 크기를 알렸다. 탭이 보이는 채로 폰이 크기를 바꾸면, 데스크탑으로 돌아와
     *   창·탭·페인을 눌러도 칸 수가 같아 아무것도 보내지 않았다(글자를 치거나 사이드바로 페인 크기가 바뀌어야
     *   맞춰졌다).
     * 변경 후 정책 - 창이 활성이 되거나 페인이 키보드 포커스를 받으면 다음 그리기에서 지금 크기를 다시 알린다.
     *   크기 주도권(`SizeDrive`)이 걸러서, 다른 기기가 바꾼 뒤일 때만 resize 가 나가고 아니면 아무것도 안 보낸다.
     * 변경 이유 - 사용자 요청 2026-12-12: 폰에서 쓰던 세션을 데스크탑에서 열면 바로 데스크탑 크기로 맞춰지게.
     * 영향 범위 - 워크스페이스·퀵 터미널의 이 Mac·원격 머신 터미널 페인. 보이는 동안 폰이 크기를 바꿔도 데스크탑이
     *   다시 활성·포커스되기 전에는 가져오지 않는다(폰과 다투지 않음). 가려졌던 탭을 다시 여는 경우(새 페인)는
     *   `SizeDrive::forget` 이 맡는다.
     */
    pub fn report_size_again(&mut self, cx: &mut Context<Self>) {
        self.reported.set((0, 0, None));
        cx.notify();
    }

    /*
     * 칸 수·칸 픽셀 알리기
     *
     * 변경 전 정책 - 칸 수가 바뀔 때만 뷰에 알렸다(런타임 PTY 픽셀 크기는 늘 0).
     * 변경 후 정책 - 칸 수나 칸 픽셀(글꼴 크기·화면 배율)이 바뀌면 둘 다 알리고, 미러에도 같은 칸 픽셀을 준다
     *   — 런타임과 미러가 같은 픽셀 크기로 kitty 그림 배치를 계산한다.
     * 변경 이유 - 터미널 그림 지원: 그림 크기와 프로그램이 읽는 화면 픽셀 크기가 칸 픽셀에 달려 있다.
     * 영향 범위 - 크기 주도권 요청(칸 수는 그대로, 칸 픽셀만 더해짐)과 미러 터미널의 픽셀 크기.
     */
    fn report_size(&mut self, cx: &mut Context<Self>) {
        let Some(cells) = self.cell_count() else {
            return;
        };
        let cell_px = self.cell_pixels();
        if self.reported.get() == (cells.0, cells.1, cell_px) {
            return;
        }
        self.reported.set((cells.0, cells.1, cell_px));
        if let Some((width, height)) = cell_px {
            self.stream.set_cell_pixels(width, height);
        }
        cx.emit(PaneEvent::Resized {
            cols: cells.0,
            rows: cells.1,
            cell_px,
        });
    }

    /*
     * 키 입력
     *
     * 변경 전 정책 - (T2-a) 모든 키를 물리 키 이름으로 인코딩해 보냈다. ⌘ 키도 인코더에 넘겼다(글자 없이).
     *   IME 조합(한글 등)은 없었다.
     * 변경 후 정책 - 현행 Swift `keyDown` 결정 트리. ⌘ 조합은 터미널로 보내지 않는다(⌘V 만 붙여넣기).
     *   조합 중이 아니고 조합할 수 있는 글자 키는 여기서 보내지 않고 IME 로 넘긴다 — IME 가 확정하면
     *   [`EntityInputHandler::replace_text_in_range`] 가 글자를 보내고, 조합이면 표시만 한다. 그 밖의 키
     *   (Enter·방향·Ctrl/Option 조합, 조합 중 IME 가 명령으로 돌려준 키)는 인코딩해 보내고 전파를 멈춘다.
     * 변경 이유 - 한글 조합 입력. 일반 글자도 현행처럼 IME 를 거쳐 글자로 보낸다(같은 바이트, 키 길게
     *   누르기도 macOS 동작 그대로).
     * 영향 범위 - 포커스된 터미널 페인의 키 입력. 워크스페이스 단축키는 gpui 가 키 리스너보다 먼저 처리한다.
     */
    pub fn key_down(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.platform {
            // ⌘V: 클립보드에서 붙여넣기.
            if keystroke.key == "v" {
                self.paste_clipboard(cx);
                cx.stop_propagation();
            }
            /* ⌘C 복사 알림
             * 변경 전 정책 - 선택이 있으면 클립보드에 넣기만 하고 알림은 없었다(끌기 복사만 '복사됨').
             * 변경 후 정책 - ⌘C 로 넣었을 때도 '복사됨' 알림을 띄운다. 선택이 없으면 전처럼 아무것도 안 하고 넘긴다.
             * 변경 이유 - 끌기·⌘C 어느 쪽으로 복사해도 토스트가 떠야 한다(원격 머신 터미널 포함).
             * 영향 범위 - 이 Mac·원격 머신 터미널 페인의 ⌘C. 클립보드에 넣는 내용은 그대로.
             */
            if keystroke.key == "c"
                && !keystroke.modifiers.shift
                && let Some(text) = self.stream.selection_text()
            {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                cx.emit(PaneEvent::Copied);
                cx.stop_propagation();
            }
            return;
        }
        if self.marked.is_empty()
            && ime::is_composable(keystroke.key_char.as_deref(), &keystroke.modifiers)
        {
            return;
        }
        let Some(input) = keys::input(
            &keystroke.key,
            keystroke.key_char.as_deref(),
            &keystroke.modifiers,
            event.is_held,
        ) else {
            return;
        };
        self.send(&input, cx);
        cx.stop_propagation();
    }

    /// 확정된 글자(타자·IME 음절·받아쓰기)를 키 이름 없이 글자로 보낸다(현행 `sendText`).
    fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let input = KeyInput {
            key: ffi::GhosttyKey_GHOSTTY_KEY_UNIDENTIFIED,
            mods: 0,
            text: text.to_string(),
            unshifted: None,
            action: ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS,
        };
        self.send(&input, cx);
    }

    /// 붙여 넣기: 괄호 붙여넣기면 감싸서, 아니면 그대로(내용 정규화 없음).
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let bytes = self.stream.encode_paste(text);
        self.follow_typing(&bytes, cx);
        self.write_input(&bytes, cx);
    }

    /*
     * ⌘V 로 파일·그림도 넣기 (사용자 요청 2026-12-23)
     *
     * 변경 전 정책 - 클립보드의 글만 붙여 넣었다. 그림이면 아무 일도 없었고, Finder 에서 복사한 파일은 이름만
     *   들어갔다.
     * 변경 후 정책 - 파일이면 그 경로를(셸에 안전하게 따옴표 처리), 글이면 전처럼 글을 붙여 넣는다. 그림이면 이 Mac
     *   터미널에는 ⌃V 를 보내 프로그램(xita·Claude Code 등)이 클립보드를 직접 읽게 하고, 원격 머신 터미널은 그 Mac 이
     *   이 Mac 클립보드를 볼 수 없으므로 그림을 올린 뒤 경로를 붙여 넣는다.
     * 변경 이유 - 화면 캡처와 파일을 글처럼 ⌘V 로 넣게.
     * 영향 범위 - 터미널 페인(퀵 터미널 포함)의 ⌘V. 클립보드에 글만 있을 때는 그대로다.
     */
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let files = crate::macos::clipboard_file_paths();
        if !files.is_empty() {
            self.insert_files(files, cx);
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            self.paste(&text, cx);
            return;
        }
        let image = item.entries().iter().find_map(|entry| match entry {
            gpui::ClipboardEntry::Image(image) if !image.bytes.is_empty() => Some(image),
            _ => None,
        });
        let Some(image) = image else { return };
        if self.remote {
            self.outgoing.push(Outgoing::Image {
                extension: image_extension(image.format),
                bytes: image.bytes.clone(),
            });
            cx.emit(PaneEvent::Outgoing);
        } else if let Some(input) = keys::input("v", None, &Modifiers::control(), false) {
            self.send(&input, cx);
        }
    }

    /// 파일들을 이 터미널에 넣는다(Finder 끌어 놓기·⌘V): 이 Mac 이면 경로를 붙여 넣고, 원격 머신이면 뷰가 올린 뒤
    /// 그쪽 경로를 붙여 넣는다.
    pub fn insert_files(&mut self, files: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        if self.remote {
            self.outgoing.extend(files.into_iter().map(Outgoing::File));
            cx.emit(PaneEvent::Outgoing);
            return;
        }
        let paths: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
        self.paste(&terminal_drop_text(&paths), cx);
    }

    /// 원격 머신에 올릴 것을 가져간다.
    pub fn take_outgoing(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outgoing)
    }

    /// 키 하나를 인코딩해서 보낸다.
    pub fn send(&mut self, input: &KeyInput, cx: &mut Context<Self>) {
        let bytes = self.stream.encode_key(input);
        self.follow_typing(&bytes, cx);
        self.write_input(&bytes, cx);
    }

    /*
     * 입력하면 맨 아래로
     *
     * 변경 전 정책 - 위로 스크롤한 채 타자를 쳐도 보던 자리에 머물렀다(현행 Swift 도 같음).
     * 변경 후 정책 - 키·붙여 넣기·IME 글자를 보내면 맨 아래(라이브)로 돌아간다. 마우스 보고·포커스 알림은
     *   움직이지 않는다.
     * 변경 이유 - 스크롤백이 페인을 열기 전 출력까지 길어져(최대 기능 결정), 친 글자가 안 보이는 일을 막는다
     *   (Ghostty·Terminal.app 기본 동작).
     * 영향 범위 - 스크롤해 둔 페인에서 입력할 때만.
     */
    fn follow_typing(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if !bytes.is_empty() && self.stream.scroll_to_bottom() {
            cx.notify();
        }
    }

    /*
     * 입력 쓰기 (현행 `terminalViewDidSendInput`)
     *
     * 변경 전 정책 - 키 입력만 크기 주도권을 잡았고, 붙여 넣기·포커스 알림은 바이트만 썼다.
     * 변경 후 정책 - 키·붙여 넣기·포커스 알림·마우스·휠이 모두 이 길로 나가고, 보낼 때마다 이 페인의 칸 수로
     *   크기 주도권을 잡는다(같은 크기 재요청은 뷰의 SizeDrive 가 거른다). 빈 바이트는 아무것도 안 한다.
     * 변경 이유 - 현행은 어떤 입력이든 같은 delegate 로 보내 "여기서 친 기기가 크기를 쥔다". T2-b 가 붙여
     *   넣기·포커스 알림에서 이 단계를 빠뜨렸다.
     * 영향 범위 - 이 페인에서 보내는 모든 입력. 다른 기기가 크기를 쥔 터미널에 붙여 넣으면 이제 이 Mac 이
     *   크기를 가져온다(현행과 같음).
     */
    fn write_input(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(write) = &self.write {
            write(&self.terminal, bytes);
        }
        if let Some((cols, rows)) = self.cell_count() {
            cx.emit(PaneEvent::Resized {
                cols,
                rows,
                cell_px: self.cell_pixels(),
            });
        }
    }

    /// 창 좌표 → 격자 왼쪽 위부터의 pt(격자 위 가장자리는 그리기처럼 내림).
    fn grid_point(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let bounds = self.bounds.get()?;
        let left = f32::from(bounds.origin.x) + INSET_X;
        let top = f32::from((bounds.origin.y + px(INSET_Y)).floor());
        Some((f32::from(position.x) - left, f32::from(position.y) - top))
    }

    /// 포인터 아래 칸의 OSC 8 링크.
    fn link_under(&self, position: Point<Pixels>) -> Option<String> {
        let (x, y) = self.grid_point(position)?;
        let (column, row) = mouse::cell_at(x, y, self.metrics.get()?, self.cell_count()?);
        self.stream.hyperlink_at(column, row)
    }

    /*
     * 글자 속 링크·경로 (⌘ 올리기·⌘클릭)
     *
     * 변경 전 정책 - ⌘클릭은 프로그램이 OSC 8 로 붙인 링크만 열었다. 출력에 그냥 찍힌 URL·경로는 ⌘ 를 눌러도
     *   밑줄도 없고 열리지도 않았다.
     * 변경 후 정책 - 포인터 칸의 낱말에서 URL(`scheme://`·`www.`)과 경로(`/`·`~/`·`./`·`../`·`a/b`)를 찾는다
     *   ([`super::links`]). 경로는 이 Mac 터미널일 때만, 터미널의 지금 폴더(상대)·홈(`~`) 기준으로 풀어 실제로
     *   있을 때만 링크로 본다. URL 은 기본 브라우저, 폴더는 Finder 로 열고, 파일은 Finder 에서 골라 보여 준다.
     * 변경 이유 - 사용자 요청 2026-12-12: ⌘ 를 누르고 링크·경로에 올리면 밑줄이 뜨고 눌러서 열려야 한다.
     * 영향 범위 - ⌘ 를 누른 동안의 터미널 페인 마우스(올리기·클릭). ⌘ 없는 마우스·키 입력은 그대로.
     */
    fn cmd_link_at(&self, position: Point<Pixels>) -> Option<(u16, Range<u16>, OpenTarget)> {
        use super::frame::CellWidth;
        use super::links::{self, CONTINUATION, LinkTarget};
        let (column, row) = self.pointer_cell(position)?;
        let line = self.frame.lines.get(usize::from(row))?;
        let columns: Vec<String> = line
            .cells
            .iter()
            .map(|cell| match cell.wide {
                CellWidth::SpacerTail => CONTINUATION.to_string(),
                _ => {
                    let text = line.text_of(cell);
                    if text.is_empty() {
                        " ".to_string()
                    } else {
                        text.to_string()
                    }
                }
            })
            .collect();
        let hit = links::hit_at(&columns, usize::from(column))?;
        let target = match hit.target {
            LinkTarget::Url(url) => OpenTarget::Url(url),
            LinkTarget::Path(raw) => {
                if !self.local {
                    return None;
                }
                let home = std::env::var("HOME").unwrap_or_default();
                let path = links::resolve(&raw, self.cwd.as_deref(), &home)?;
                let meta = std::fs::metadata(&path).ok()?;
                if meta.is_dir() {
                    OpenTarget::Folder(path)
                } else {
                    OpenTarget::File(path)
                }
            }
        };
        Some((row, hit.columns, target))
    }

    /// ⌘ 상태·포인터가 바뀌었다: 밑줄 그을 링크를 다시 정한다. 바뀌었으면 다시 그린다.
    fn update_cmd_link(&mut self, position: Point<Pixels>, command: bool, cx: &mut Context<Self>) {
        let inside = self
            .bounds
            .get()
            .is_some_and(|bounds| bounds.contains(&position));
        let found = (command && inside)
            .then(|| self.cmd_link_at(position))
            .flatten();
        if found != self.cmd_link {
            self.cmd_link = found;
            cx.notify();
        }
    }

    fn open_target(target: &OpenTarget, cx: &mut Context<Self>) {
        match target {
            OpenTarget::Url(url) => cx.open_url(url),
            OpenTarget::Folder(path) => {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg(path)
                    .spawn();
            }
            OpenTarget::File(path) => {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg("-R")
                    .arg(path)
                    .spawn();
            }
        }
    }

    /// 마우스 사건 하나를 인코딩해서 보낸다(트래킹이 꺼졌으면 인코더가 아무것도 안 낸다).
    fn report_mouse(
        &mut self,
        action: ffi::GhosttyMouseAction,
        button: Option<ffi::GhosttyMouseButton>,
        modifiers: &Modifiers,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (Some((x, y)), Some(cell)) = (self.grid_point(position), self.metrics.get()) else {
            return;
        };
        let input = MouseInput {
            action,
            button,
            mods: mouse::mods(modifiers),
            x: x.max(0.0),
            y: y.max(0.0),
        };
        let bytes = self.stream.encode_mouse(&input, cell);
        self.write_input(&bytes, cx);
    }

    /*
     * 마우스
     *
     * 변경 전 정책 - 마우스는 누르면 포커스를 잡는 것뿐이었다.
     * 변경 후 정책 - ⌘클릭은 그 칸의 OSC 8 링크를 기본 앱으로 연다(링크가 없으면 아래로 이어진다).
     *   프로그램이 트래킹을 켰고 Shift·Option 이 없으면 왼쪽 누름·끌기·놓기를 보고한다(끌기·놓기는 페인
     *   밖에서도). 버튼 없는 움직임은 트래킹 중이면 보고하고, 아니면 링크 위에서 손가락 커서.
     *   오른쪽·가운데 버튼은 보고하지 않는다(현행이 받지 않는다). 보고하지 않는 왼쪽 누름·끌기는 선택이다
     *   (T4, 현행과 같음): 1번 = 선택 해제 뒤 끌면 범위, 2번 = 단어(끌면 포인터 칸의 단어), 3번 = 줄.
     *   끌다가 페인 위·아래 18pt 밖으로 나가면 0.05초마다 2행씩 스크롤하며 선택을 늘린다(기본 화면만).
     * 변경 이유 - 현행 Swift 와 같은 동작(vim·tmux·htop 마우스, 터미널 링크, 글자 선택).
     * 영향 범위 - 터미널 페인 위 마우스 사건만.
     */
    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if event.modifiers.platform
            && let Some(url) = self
                .link_under(event.position)
                .and_then(|uri| mouse::link_url(&uri))
        {
            cx.open_url(&url);
            return;
        }
        // 글자 속 URL·경로(⌘클릭) — 마우스를 잡는 TUI 안에서도 ⌘ 가 먼저다.
        if event.modifiers.platform
            && let Some((_, _, target)) = self.cmd_link_at(event.position)
        {
            Self::open_target(&target, cx);
            return;
        }
        self.left_down = true;
        let (tracking, _) = self.stream.pointer_modes();
        /*
         * 원격 머신 터미널의 마우스 (결함 beamlink-mac-mxoqvkor659, 2026-12-15)
         *
         * 변경 전 정책 - 이 Mac 터미널과 같았다: 프로그램이 마우스를 잡으면 누름·끌기 움직임·놓기를 모두 보내고,
         *   이 Mac 선택은 ⇧/⌥ 를 누른 끌기에서만 했다.
         * 변경 후 정책 - 원격 머신 터미널은 마우스 움직임(끌기·버튼 없는 움직임)을 보내지 않는다. 끌면 늘 이 Mac 이
         *   선택하고 놓을 때 복사한다(⇧/⌥ 구분 없음). 프로그램이 마우스를 잡은 상태의 한 번 클릭은 누른 칸에서
         *   움직이지 않고 놓았을 때 누름·놓기로 보낸다. 두 번·세 번 클릭은 단어·줄 선택이다.
         * 변경 이유 - 원격은 움직임마다 망 왕복이라 끌기가 느렸고, 이 Mac 에 선택이 없어 복사가 안 됐다. TUI 에는
         *   클릭만 넘기면 충분하다.
         * 영향 범위 - 원격 머신 탭의 터미널 페인 마우스. 이 Mac 터미널·휠은 그대로.
         */
        if self.remote {
            self.remote_click = tracking
                .then(|| self.pointer_cell(event.position))
                .flatten()
                .map(|cell| RemoteClick {
                    position: event.position,
                    modifiers: event.modifiers,
                    cell,
                    moved: false,
                });
        } else if mouse::reports_mouse(tracking, &event.modifiers) {
            self.report_mouse(
                ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS,
                Some(ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT),
                &event.modifiers,
                event.position,
                cx,
            );
            return;
        }
        let Some((column, row)) = self.pointer_cell(event.position) else {
            return;
        };
        let anchor = self.stream.screen_point(column, row);
        let clicks = event.click_count.clamp(1, 3);
        self.selecting = Some(SelectDrag {
            anchor,
            clicks,
            pointer: event.position,
        });
        match clicks {
            2 => {
                self.stream.select_word(anchor);
            }
            3 => {
                self.stream.select_line(anchor);
            }
            _ => self.stream.clear_selection(),
        }
        cx.notify();
    }

    /// 포인터 아래 칸(격자 밖이면 가장 가까운 칸).
    fn pointer_cell(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let (x, y) = self.grid_point(position)?;
        Some(mouse::cell_at(
            x,
            y,
            self.metrics.get()?,
            self.cell_count()?,
        ))
    }

    /// 선택 끌기: 끝점을 포인터 칸으로, 페인 밖이면 자동 스크롤(현행 `mouseDragged`).
    fn drag_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.selecting.as_mut() else {
            return;
        };
        drag.pointer = position;
        let drag = *drag;
        self.update_autoscroll(position, cx);
        self.extend_selection(drag, cx);
    }

    fn extend_selection(&mut self, drag: SelectDrag, cx: &mut Context<Self>) {
        let Some((column, row)) = self.pointer_cell(drag.pointer) else {
            return;
        };
        let end = self.stream.screen_point(column, row);
        match drag.clicks {
            1 => self.stream.select(drag.anchor, end),
            2 => {
                self.stream.select_word(end);
            }
            _ => return,
        }
        cx.notify();
    }

    /// 끌기가 페인 위·아래 경계 밖이면 자동 스크롤을 켜고, 안쪽이면 끈다(대체 화면은 스크롤백이 없어 안 함).
    fn update_autoscroll(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (_, alternate) = self.stream.pointer_modes();
        let Some(bounds) = self.bounds.get() else {
            return;
        };
        let y = f32::from(position.y);
        let top = f32::from(bounds.origin.y);
        let bottom = top + f32::from(bounds.size.height);
        let delta = if alternate || self.selecting.is_none() {
            0
        } else if y < top - AUTOSCROLL_EDGE {
            -AUTOSCROLL_ROWS
        } else if y > bottom + AUTOSCROLL_EDGE {
            AUTOSCROLL_ROWS
        } else {
            0
        };
        if delta == 0 {
            self.autoscroll = None;
            return;
        }
        if self.autoscroll.as_ref().is_some_and(|(d, _)| *d == delta) {
            return;
        }
        let task = cx.spawn(async move |pane, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_EVERY).await;
                let alive = pane.update(cx, |pane, cx| pane.autoscroll_tick(delta, cx));
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        });
        self.autoscroll = Some((delta, task));
    }

    /// 자동 스크롤 한 번: 스크롤하고 선택 끝을 포인터 칸(격자 안으로 고정)까지. 끌기가 끝났으면 false.
    fn autoscroll_tick(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.selecting else {
            return false;
        };
        if self.stream.scroll(delta) {
            cx.notify();
        }
        self.extend_selection(drag, cx);
        true
    }

    fn end_selection_drag(&mut self) {
        self.selecting = None;
        self.autoscroll = None;
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left || !self.left_down {
            return;
        }
        self.left_down = false;
        /* 선택하면 복사
         * 변경 전 정책 - 끌기·두 번·세 번 클릭으로 고른 글자는 ⌘C 를 눌러야 복사됐다.
         * 변경 후 정책 - 선택 끌기(트래킹이 아닌 선택)를 마쳤을 때 고른 글자가 있으면 클립보드에 넣고 '복사됨'
         *   알림을 띄우게 한다. 한 번 클릭(선택 해제)은 아무것도 복사하지 않는다.
         * 변경 이유 - 사용자 요청 2026-12-12: 터미널에서 드래그해 복사하면 '복사됨' 토스트가 떠야 한다.
         * 영향 범위 - 터미널 페인의 선택 끝(마우스 놓기). 프로그램이 마우스를 잡은 동안의 끌기는 그대로 보고만.
         */
        let clicks = self.selecting.map(|drag| drag.clicks);
        let was_selecting = clicks.is_some();
        self.end_selection_drag();
        // 원격: 움직이지 않은 한 번 클릭은 프로그램의 클릭이다(이 Mac 선택·복사 없이 누름·놓기를 보낸다).
        if let Some(click) = self.remote_click.take()
            && !click.moved
            && clicks == Some(1)
        {
            self.stream.clear_selection();
            for action in [
                ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS,
                ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_RELEASE,
            ] {
                self.report_mouse(
                    action,
                    Some(ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT),
                    &click.modifiers,
                    click.position,
                    cx,
                );
            }
            cx.notify();
            return;
        }
        if was_selecting && let Some(text) = self.stream.selection_text().filter(|t| !t.is_empty())
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            cx.emit(PaneEvent::Copied);
        }
        let (tracking, _) = self.stream.pointer_modes();
        if !self.remote && mouse::reports_mouse(tracking, &event.modifiers) {
            self.report_mouse(
                ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_RELEASE,
                Some(ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT),
                &event.modifiers,
                event.position,
                cx,
            );
        }
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (tracking, _) = self.stream.pointer_modes();
        if self.left_down {
            if event.pressed_button != Some(MouseButton::Left) {
                // 놓기를 못 받았다(창 밖에서 뗌 등): 끌기를 끝낸 것으로.
                self.left_down = false;
                self.remote_click = None;
                self.end_selection_drag();
            } else {
                if self.remote {
                    // 원격: 움직임은 보내지 않고 이 Mac 선택만 늘린다. 다른 칸으로 가면 클릭이 아니다.
                    let cell = self.pointer_cell(event.position);
                    if let Some(click) = self.remote_click.as_mut()
                        && cell.is_some_and(|cell| cell != click.cell)
                    {
                        click.moved = true;
                    }
                    self.drag_selection(event.position, cx);
                } else if mouse::reports_mouse(tracking, &event.modifiers) {
                    self.report_mouse(
                        ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_MOTION,
                        Some(ffi::GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT),
                        &event.modifiers,
                        event.position,
                        cx,
                    );
                } else {
                    self.drag_selection(event.position, cx);
                }
                return;
            }
        }
        let inside = self
            .bounds
            .get()
            .is_some_and(|bounds| bounds.contains(&event.position));
        // ⌘ 를 누른 채 올리면 글자 속 링크·경로에 밑줄(트래킹 중이어도 ⌘ 동안은 보고하지 않는다).
        self.update_cmd_link(
            event.position,
            event.modifiers.platform && event.pressed_button.is_none(),
            cx,
        );
        if !inside || event.pressed_button.is_some() {
            if self.over_link && !inside {
                self.over_link = false;
                cx.notify();
            }
            return;
        }
        if event.modifiers.platform && self.cmd_link.is_some() {
            return;
        }
        // 원격 머신 터미널은 버튼 없는 움직임도 보내지 않는다(클릭만 — mouse_down 정책).
        if tracking && !self.remote {
            self.report_mouse(
                ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_MOTION,
                None,
                &event.modifiers,
                event.position,
                cx,
            );
            return;
        }
        let over_link = self.link_under(event.position).is_some();
        if over_link != self.over_link {
            self.over_link = over_link;
            cx.notify();
        }
    }

    /*
     * 휠
     *
     * 변경 전 정책 - 휠을 받지 않았다.
     * 변경 후 정책 - 트랙패드 pt 는 칸 높이로 나눠 행으로(소수 잔여 누적). 트래킹 중이면 휠 버튼 4/5 를,
     *   대체 화면이면 방향키를 최대 20번 보낸다. 그 밖(셸 등 기본 화면)은 미러 스크롤백을 그만큼 움직인다
     *   (T4, 제한 없음). 맨 위에 닿았는데 더 오래된 history 가 있으면 최대치로 다시 채우게 한다(한 번).
     * 변경 이유 - 현행과 같은 휠 동작(vim·less·man 에서 휠로 움직이기, 셸에서 스크롤백).
     * 영향 범위 - 터미널 페인 위 휠 사건만.
     */
    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(cell) = self.metrics.get() else {
            return;
        };
        let (delta, precise) = match event.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.y), true),
            ScrollDelta::Lines(delta) => (delta.y, false),
        };
        let steps = self.wheel.rows(delta, precise, cell.1);
        /* 원격 화면 프레임 모드 휠
         * 변경 전 정책: 휠은 미러 상태(마우스 추적·대체 화면)로 나눠 보내거나 미러 스크롤백을 굴렸다.
         * 변경 후 정책: 프레임 모드 화면이면 그 행 수를 원격 런타임에 보낸다(`terminal.scroll`) — 프레임에는 입력
         *   모드가 실리지 않고 스크롤백도 없어, 마우스 보고·방향키·셸 스크롤은 원격 런타임이 나눈다.
         * 변경 이유: 폰 방식 화면에서도 휠로 셸·TUI 를 굴릴 수 있어야 한다.
         * 영향 범위: 프레임 모드 원격 페인의 휠만. */
        if self.stream.frames() {
            // steps 는 + 가 위쪽, 이벤트는 음수가 위쪽(Scrollback 과 같게).
            let rows = -steps;
            if rows != 0 {
                cx.emit(PaneEvent::RemoteScroll { rows });
            }
            return;
        }
        let (tracking, alternate) = self.stream.pointer_modes();
        match mouse::route(steps, tracking, alternate) {
            None => {}
            Some(WheelRoute::Buttons { button, count }) => {
                let Some((x, y)) = self.grid_point(event.position) else {
                    return;
                };
                let input = MouseInput {
                    action: ffi::GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS,
                    button: Some(button),
                    mods: mouse::mods(&event.modifiers),
                    x: x.max(0.0),
                    y: y.max(0.0),
                };
                let mut bytes = Vec::new();
                for _ in 0..count {
                    bytes.extend(self.stream.encode_mouse(&input, cell));
                }
                self.write_input(&bytes, cx);
            }
            Some(WheelRoute::Arrows { key, count }) => {
                let input = KeyInput {
                    key,
                    mods: 0,
                    text: String::new(),
                    unshifted: None,
                    action: ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS,
                };
                let mut bytes = Vec::new();
                for _ in 0..count {
                    bytes.extend(self.stream.encode_key(&input));
                }
                self.write_input(&bytes, cx);
            }
            Some(WheelRoute::Scrollback(rows)) => {
                if self.stream.scroll(rows as isize) {
                    cx.notify();
                }
                let position = self.stream.scroll_position();
                if rows < 0 && position.at_top() && self.stream.take_older_history_request() {
                    cx.emit(PaneEvent::OlderHistory {
                        from_bottom: position.scrolled_up(),
                    });
                }
            }
        }
    }

    /// 이 페인이 보여 주는 터미널 id.
    pub fn terminal_id(&self) -> &str {
        &self.terminal
    }

    pub fn bell_flashing(&self) -> bool {
        self.bell_flashing
    }

    /// 머리줄 바탕·글자.
    pub fn header_colors(&self) -> (Rgb, Rgb) {
        self.frame.header_colors()
    }

    /*
     * 활성 페인 → 키보드 포커스 (현행 `WorkspaceTerminalPane.updateNSView` → `focusTerminal`)
     *
     * 변경 전 정책 - 활성 페인 여부가 곧 커서 모양·포커스 알림 기준이었고, 키보드 포커스는 페인을 눌러야만
     *   들어왔다(⌘T 직후 바로 칠 수 없었다).
     * 변경 후 정책 - 활성 페인이 되는 순간 이 터미널이 키보드 포커스를 가져온다. 커서 모양·깜빡임 재시작·
     *   포커스 알림(DEC 1004)은 키보드 포커스(그리고 창 활성) 기준 — [`Self::keyboard_focus_changed`].
     * 변경 이유 - 현행과 같은 동작: 새 탭·분할·페인 이동 뒤 곧바로 입력, 검색칸 등 다른 곳에 포커스가 가면
     *   커서가 외곽선이 되고 프로그램에 ESC[O.
     * 영향 범위 - 터미널 페인의 포커스. 활성이 아닌 페인은 포커스를 가져오지 않는다.
     */
    pub fn set_focused(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active != active {
            self.active = active;
            if active {
                self.claim_focus = true;
                cx.notify();
            }
        }
    }

    /// 심 ⑥: 키보드 포커스가 들어오거나 나갔다 — 깜빡임은 켜진 상태부터 다시, 프로그램이 포커스 알림
    /// (DEC 1004)을 켰으면 들어옴 ESC[I·나감 ESC[O(현행 become/resignFirstResponder).
    fn keyboard_focus_changed(&mut self, gained: bool, cx: &mut Context<Self>) {
        self.blink_on = true;
        self.blink = None;
        // 조합 중이던 글자는 버리지 않고 확정해 보낸다(현행 resignFirstResponder).
        if !gained && !self.marked.is_empty() {
            let marked = std::mem::take(&mut self.marked);
            self.send_text(&marked, cx);
            cx.spawn(async move |_, _| crate::macos::discard_marked_text())
                .detach();
        }
        if self.stream.modes().focus_reporting {
            self.write_input(if gained { b"\x1b[I" } else { b"\x1b[O" }, cx);
        }
        if gained {
            cx.emit(PaneEvent::FocusIn);
        }
        cx.notify();
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        if (self.font_size - size).abs() > 0.01 {
            self.font_size = size;
            cx.notify();
        }
    }

    /// 심 ②: 화면이 바뀌었다(다음 그리기에서 프레임을 뜬다).
    pub fn screen_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// 심 ④: 벨.
    pub fn ring(&mut self, cx: &mut Context<Self>) {
        // 이어 울리면 표시 시간을 처음부터(옛 타이머는 버린다).
        drop(self.bell_expiry.take());
        self.bell_flashing = true;
        self.bell_expiry = Some(cx.spawn(async move |pane, cx| {
            cx.background_executor().timer(BELL_FLASH).await;
            let _ = pane.update(cx, |pane, cx| {
                pane.bell_flashing = false;
                cx.emit(PaneEvent::BellChanged);
                cx.notify();
            });
        }));
        cx.emit(PaneEvent::BellChanged);
    }

    /*
     * 그릴 프레임 고르기 (사용자 보고 2026-12-07 "터미널 입력할 때 자꾸 깜빡거린다")
     *
     * 변경 전 정책 - 미러 순서 번호가 바뀌면 그 순간의 화면을 바로 떴다. 출력 청크 사이(화면을 지운 뒤 다시
     *   쓰기 전, 커서를 숨긴 동안)에 그리면 중간 상태가 한 프레임 보였고, 렌더 실패면 빈 화면을 그렸다.
     * 변경 후 정책 - 프로그램이 동기화 출력(DEC 2026)을 켠 동안은 직전 화면을 그대로 둔다(Ghostty 와 같은
     *   규칙, 최대 1초 — 켠 채 멈춘 프로그램에 화면이 굳지 않게). 끄면(`?2026l`) 순서 번호가 바뀌어 곧바로
     *   다시 그린다. 렌더 실패로 빈 프레임이 나오면 받지 않는다.
     * 변경 이유 - Claude Code·zsh 처럼 입력마다 화면을 다시 그리는 프로그램은 2026 으로 감싸 보내는데, 미러가
     *   이를 무시해 깜빡였다.
     * 영향 범위 - 워크스페이스·퀵 터미널 페인의 그리기 시점만. 미러·런타임·폰 동작은 그대로.
     */
    fn refresh_frame(&mut self, cx: &mut Context<Self>) {
        let seq = self.stream.seq();
        if seq == self.frame.seq {
            return;
        }
        let hold = match self.sync_hold {
            Some(since) => since.elapsed() < SYNC_HOLD_MAX,
            None => true,
        };
        match self.stream.ready_frame(hold) {
            Some(frame) => {
                self.sync_hold = None;
                self.sync_wake = None;
                self.frame = Arc::new(frame);
            }
            None if hold && self.sync_hold.is_none() && self.stream.synchronized_output() => {
                self.sync_hold = Some(std::time::Instant::now());
                // 더 출력이 없어도 최대 시간이 지나면 다시 그린다.
                self.sync_wake = Some(cx.spawn(async move |pane, cx| {
                    cx.background_executor().timer(SYNC_HOLD_MAX).await;
                    let _ = pane.update(cx, |_, cx| cx.notify());
                }));
            }
            None => {}
        }
    }

    /*
     * kitty 그림을 GPU 그림으로
     *
     * 변경 전 정책 - (없음) 페인은 그림을 그리지 않았다.
     * 변경 후 정책 - 프레임의 그림마다 화소 키로 `RenderImage` 를 한 번 만들어 재사용하고, 이번 프레임에 없는
     *   그림은 `drop_image` 로 GPU 아틀라스에서 내린다(움직이는 그림은 프레임마다 새 키라 내리지 않으면 샌다).
     * 변경 이유 - 터미널 그림 지원.
     * 영향 범위 - 그림이 있는 페인의 그리기만.
     */
    fn render_images(&mut self, window: &mut Window) -> Vec<(FrameImage, Arc<RenderImage>)> {
        let mut painted = Vec::with_capacity(self.frame.images.len());
        let mut keep = std::collections::HashSet::new();
        for image in &self.frame.images {
            let key = image.pixels.key;
            keep.insert(key);
            let gpu = match self.gpu_images.get(&key) {
                Some(gpu) => gpu.clone(),
                None => {
                    let Some(buffer) = image::RgbaImage::from_raw(
                        image.pixels.width,
                        image.pixels.height,
                        image.pixels.bgra.clone(),
                    ) else {
                        continue;
                    };
                    let gpu = Arc::new(RenderImage::new([image::Frame::new(buffer)]));
                    self.gpu_images.insert(key, gpu.clone());
                    gpu
                }
            };
            painted.push((image.clone(), gpu));
        }
        let stale: Vec<u64> = self
            .gpu_images
            .keys()
            .filter(|key| !keep.contains(key))
            .copied()
            .collect();
        for key in stale {
            if let Some(gpu) = self.gpu_images.remove(&key) {
                let _ = window.drop_image(gpu);
            }
        }
        painted
    }

    /// 프로그램이 깜빡임을 청하는 동안만 타이머를 돌린다.
    fn update_blink(&mut self, cx: &mut Context<Self>) {
        let blinking = self.frame.cursor.is_some_and(|c| c.visible && c.blinking);
        if !blinking {
            self.blink = None;
            self.blink_on = true;
            return;
        }
        if self.blink.is_some() {
            return;
        }
        self.blink = Some(cx.spawn(async move |pane, cx| {
            loop {
                cx.background_executor().timer(CURSOR_BLINK).await;
                let alive = pane.update(cx, |pane, cx| {
                    pane.blink_on = !pane.blink_on;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// 움직이는 kitty 그림: 다음 프레임 변경 때 깨어나 미러를 진행하고 다시 그린다.
    /// 타이머는 하나만 둔다. 그리기 중 다시 그리기 요청은 버려지므로 타이머로 미룬다.
    fn schedule_animation(&mut self, cx: &mut Context<Self>) {
        if self.animation_timer.is_some() {
            return;
        }
        let Some(delay) = self.stream.animation_delay() else {
            return;
        };
        self.animation_timer = Some(cx.spawn(async move |pane, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay.max(1)))
                .await;
            let _ = pane.update(cx, |pane, cx| {
                pane.animation_timer = None;
                pane.stream.advance_animation();
                cx.notify();
            });
        }));
    }
}

/*
 * IME 입력 처리기 (현행 `NSTextInputClient`)
 *
 * 변경 전 정책 - 터미널 페인에 입력 처리기가 없어 조합 입력(한글 등)을 받지 못했다.
 * 변경 후 정책 - 확정(`insertText`)은 조합을 지우고 그 글자를 보낸다(키를 누르는 중이 아니어도 —
 *   문자 팔레트·받아쓰기). 조합(`setMarkedText`)은 표시만 바꾼다(빈 글자 = 조합 끝, 보내지 않음).
 *   `unmarkText` 는 보내지 않고 지운다. 조합 범위는 0..조합 길이, 선택은 조합 끝. 글자 조회는 답하지
 *   않는다. 후보 창은 커서 칸 아래.
 * 변경 이유 - 현행과 같은 조합 입력.
 * 영향 범위 - 포커스된 터미널 페인의 IME 입력만(범위 인자는 현행처럼 쓰지 않는다 — 조합은 늘 커서 자리).
 */
impl EntityInputHandler for TerminalPane {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !self.marked.is_empty() {
            self.marked.clear();
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.marked.is_empty() {
            self.marked.clear();
            cx.notify();
        }
        // 원격: 에코가 올 때까지 다음 조합 글자를 이 글자들 뒤에 그린다(ime::unechoed_columns).
        if self.remote
            && let Some((cursor, x, _)) = self.frame.cursor_cells()
        {
            let span = ime::text_span(text);
            let now = std::time::Instant::now();
            self.unechoed = match self.unechoed.take() {
                Some((pending, sent, _)) => {
                    let left = ime::unechoed_columns(pending, sent, (x, cursor.y));
                    Some((left.saturating_add(span), (x, cursor.y), now))
                }
                None => Some((span, (x, cursor.y), now)),
            };
        }
        self.send_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked != text {
            self.marked = text.to_string();
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (cell_width, cell_height) = self.metrics.get()?;
        let cursor = self.frame.cursor?;
        let left = bounds.origin.x + px(INSET_X + f32::from(cursor.x) * cell_width);
        let top = (bounds.origin.y + px(INSET_Y)).floor() + px(f32::from(cursor.y) * cell_height);
        Some(Bounds::new(
            point(left, top),
            size(px(cell_width), px(cell_height)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/*
 * 터미널 찾기 막대 (Swift 앱에 없던 기능)
 *
 * 변경 전 정책 - 터미널 안에서 찾을 수 없었다.
 * 변경 후 정책 - ⌘F 로 페인 오른쪽 위에 찾기 막대를 연다(입력칸 포커스). 처음 열 때 history 를 최대치(20,000행)로
 *   다시 채워 오래된 출력까지 찾는다. 글자를 바꾸면 바로 찾고(영문 대소문자 무시) 첫 일치(가장 새 것)를 고른다.
 *   Enter·⌘G = 다음(위쪽, 더 오래된 것), ⇧Enter·⇧⌘G = 이전(아래쪽), 끝에서 돌아간다. 고른 일치가 안 보이면
 *   그리로 스크롤. 막대에 "순번/전체". Esc·닫기 = 검색을 끄고 표시를 지운 뒤 터미널로 포커스. 큰 스크롤백은
 *   16ms 마다 한 걸음씩 따라잡아 UI 를 막지 않는다.
 * 변경 이유 - 최대 기능 결정: 지난 출력(열기 전 출력·재시작 전 아카이브 포함)을 터미널 안에서 찾는다.
 * 영향 범위 - 이 페인의 표시와 포커스만. 런타임·다른 기기와 무관. ⌘F·⌘G 는 워크스페이스 단축키에 없다.
 */
const SEARCH_PUMP_EVERY: Duration = Duration::from_millis(16);

impl TerminalPane {
    /// 페인 키 리스너에서 먼저: ⌘F(열기)·⌘G/⇧⌘G(막대가 열렸을 때 다음/이전). 처리했으면 true.
    fn find_shortcut(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        if !modifiers.platform || modifiers.control || modifiers.alt {
            return false;
        }
        match (keystroke.key.as_str(), modifiers.shift) {
            ("f", false) => self.open_find(window, cx),
            ("g", shift) if self.find_open => self.find_select(!shift, cx),
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match &self.find {
            Some(field) => field.clone(),
            None => {
                let field = cx.new(|cx| TextField::new("Find in Terminal", window, cx));
                cx.subscribe(&field, |pane, _, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed => pane.find_changed(cx),
                    TextFieldEvent::Submitted => pane.find_select(true, cx),
                    TextFieldEvent::Blurred => {}
                })
                .detach();
                self.find = Some(field.clone());
                field
            }
        };
        self.find_open = true;
        window.focus(&field.focus_handle(cx));
        // 찾는 범위를 history 최대치까지(한 번 — 다시 채운 뒤에도 미러가 같은 바늘로 다시 찾는다).
        if self.stream.take_older_history_request() {
            cx.emit(PaneEvent::OlderHistory {
                from_bottom: self.stream.scroll_position().scrolled_up(),
            });
        }
        cx.notify();
    }

    fn find_changed(&mut self, cx: &mut Context<Self>) {
        let needle = self
            .find
            .as_ref()
            .map(|field| field.read(cx).text().to_string())
            .unwrap_or_default();
        self.stream.set_search(&needle);
        self.select_first_match();
        self.pump_search(cx);
        cx.notify();
    }

    /// 새 바늘의 첫 일치(가장 새 것)를 고른다 — 아직 고른 것이 없을 때만.
    fn select_first_match(&mut self) {
        if self.find_open
            && let Some((total, None)) = self.stream.search_status()
            && total > 0
        {
            self.stream.search_select(true);
        }
    }

    fn find_select(&mut self, older: bool, cx: &mut Context<Self>) {
        self.stream.search_select(older);
        cx.notify();
    }

    /// 검색이 다 따라잡을 때까지 한 걸음씩(타이머 하나만).
    fn pump_search(&mut self, cx: &mut Context<Self>) {
        if self.search_pumping || self.stream.search_status().is_none() {
            return;
        }
        self.search_pumping = true;
        cx.spawn(async move |pane, cx| {
            loop {
                cx.background_executor().timer(SEARCH_PUMP_EVERY).await;
                let more = pane.update(cx, |pane, cx| {
                    let more = pane.stream.search_step();
                    pane.select_first_match();
                    cx.notify();
                    if !more {
                        pane.search_pumping = false;
                    }
                    more
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        self.stream.set_search("");
        if let Some(field) = &self.find {
            field.update(cx, |field, cx| field.set_text("", cx));
        }
        window.focus(&self.focus);
        cx.notify();
    }

    /// 찾기 막대(열렸을 때만): 입력칸 · 순번/전체 · 이전 · 다음 · 닫기. 색은 터미널 글자·바탕에서.
    fn find_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.find_open {
            return None;
        }
        let field = self.find.clone()?;
        let fg = self.frame.foreground;
        let bg = self.frame.background;
        let count = match self.stream.search_status() {
            Some((total, Some(index))) => format!("{}/{}", index + 1, total),
            Some((total, None)) => format!("0/{total}"),
            None => String::new(),
        };
        let button = |id: &'static str, glyph: &'static str| {
            div()
                .id(id)
                .w(px(22.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(rgb_hsla(fg, 0.12)))
                .child(glyph)
        };
        Some(
            div()
                .absolute()
                .top(px(6.0))
                .right(px(12.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .pl(px(10.0))
                .pr(px(4.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(super::super::style::colors::over(
                    rgb_hsla(fg, 0.10),
                    rgb_hsla(bg, 1.0),
                ))
                .border_1()
                .border_color(rgb_hsla(fg, 0.22))
                .text_color(rgb_hsla(fg, 1.0))
                .text_size(px(12.0))
                .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                    let keystroke = &event.keystroke;
                    if keystroke.key == "escape" {
                        pane.close_find(window, cx);
                        cx.stop_propagation();
                    } else if keystroke.key == "enter" && keystroke.modifiers.shift {
                        pane.find_select(false, cx);
                        cx.stop_propagation();
                    } else {
                        pane.find_shortcut(event, window, cx);
                    }
                }))
                .child(
                    div()
                        .w(px(180.0))
                        .h(px(18.0))
                        .flex()
                        .items_center()
                        .child(field),
                )
                .child(
                    div()
                        .min_w(px(44.0))
                        .text_color(rgb_hsla(fg, 0.6))
                        .child(count),
                )
                .child(button("terminal-find-newer", "↓").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|pane, _, _, cx| {
                        pane.find_select(false, cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(button("terminal-find-older", "↑").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|pane, _, _, cx| {
                        pane.find_select(true, cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(button("terminal-find-close", "✕").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|pane, _, window, cx| {
                        pane.close_find(window, cx);
                        cx.stop_propagation();
                    }),
                ))
                .into_any_element(),
        )
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_watch.is_empty() {
            let focus = self.focus.clone();
            self.focus_watch = vec![
                cx.on_focus(&focus, window, |pane, _, cx| {
                    pane.keyboard_focus_changed(true, cx);
                    pane.report_size_again(cx);
                }),
                cx.on_blur(&focus, window, |pane, _, cx| {
                    pane.keyboard_focus_changed(false, cx)
                }),
                // 창이 활성/비활성이 되면 커서 모양이 바뀐다(현행: 키 창이어야 채운 블록). 활성이 되면 다른
                // 기기가 바꿨을 수 있는 크기를 되찾는다([`TerminalPane::report_size_again`]).
                cx.observe_window_activation(window, |pane, window, cx| {
                    if window.is_window_active() {
                        pane.report_size_again(cx);
                    } else {
                        cx.notify();
                    }
                }),
            ];
        }
        if std::mem::take(&mut self.claim_focus) {
            cx.defer_in(window, |pane, window, _| window.focus(&pane.focus));
        }
        self.scale.set(window.scale_factor());
        self.refresh_frame(cx);
        self.update_blink(cx);
        self.schedule_animation(cx);
        self.report_size(cx);
        let images = self.render_images(window);
        // 원격: 에코를 기다리는 확정 글자 칸만큼 조합 글자를 민다. 커서가 따라오거나 0.5초 지나면 잊는다.
        let composition_shift = match (self.unechoed, self.frame.cursor_cells()) {
            (Some((pending, sent, at)), Some((cursor, x, _))) if at.elapsed() < UNECHOED_TTL => {
                let left = ime::unechoed_columns(pending, sent, (x, cursor.y));
                if left == 0 {
                    self.unechoed = None;
                }
                left
            }
            _ => {
                self.unechoed = None;
                0
            }
        };
        let look = Look {
            frame: self.frame.clone(),
            font_size: self.font_size,
            focused: window.is_window_active() && self.focus.is_focused(window),
            blink_on: self.blink_on,
            composition: self.marked.clone(),
            composition_shift,
            images,
            cell_px: self.cell_pixels(),
            link_underline: self
                .cmd_link
                .as_ref()
                .map(|(row, columns, _)| (*row, columns.clone())),
        };
        let background = rgb_hsla(self.frame.background, 1.0);
        let pane_bounds = self.bounds.clone();
        let metrics = self.metrics.clone();
        let focus = self.focus.clone();
        let input_focus = self.focus.clone();
        let entity = cx.entity();
        let weak = entity.downgrade();
        let grid = div()
            .size_full()
            .bg(background)
            .cursor(if self.over_link || self.cmd_link.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .track_focus(&focus)
            // ⌘ 를 누르거나 떼면 포인터 아래 링크 밑줄을 바로 켜고 끈다(움직이지 않아도).
            .on_modifiers_changed(cx.listener(
                |pane, event: &gpui::ModifiersChangedEvent, window, cx| {
                    pane.update_cmd_link(window.mouse_position(), event.modifiers.platform, cx);
                },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, event: &MouseDownEvent, window, cx| {
                    window.focus(&pane.focus);
                    pane.mouse_down(event, cx);
                    cx.stop_propagation();
                }),
            )
            .on_scroll_wheel(cx.listener(|pane, event: &ScrollWheelEvent, _, cx| {
                pane.scroll_wheel(event, cx);
            }))
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if !pane.find_shortcut(event, window, cx) {
                    pane.key_down(event, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        pane_bounds.set(Some(bounds));
                        let measured = Metrics::measure(look.font_size, window);
                        metrics.set(Some((measured.cell_width, measured.cell_height)));
                    },
                    move |bounds, (), window, cx| {
                        look.paint(bounds, window, cx);
                        // IME 입력 처리기(포커스가 있을 때만 gpui 가 쓴다).
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                        // 끌기·놓기·움직임은 페인 밖에서도 받는다(현행 NSView 끌기와 같음).
                        let pane = weak.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = pane.update(cx, |pane, cx| pane.mouse_moved(event, cx));
                            }
                        });
                        let pane = weak;
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = pane.update(cx, |pane, cx| pane.mouse_up(event, cx));
                            }
                        });
                    },
                )
                .size_full(),
            );
        // 찾기 막대는 격자의 형제로 둔다: 막대에서 친 키가 격자의 키 리스너(터미널 입력)로 올라가지 않게.
        let bar = self.find_bar(cx);
        div().relative().size_full().child(grid).children(bar)
    }
}

/// 한 번 그리는 데 필요한 것.
struct Look {
    frame: Arc<Frame>,
    font_size: f32,
    focused: bool,
    blink_on: bool,
    /// IME 조합 중 글자(비면 없음).
    composition: String,
    /// 조합 글자를 커서에서 오른쪽으로 미는 칸 수(원격 — 에코를 기다리는 확정 글자).
    composition_shift: u16,
    /// 이번 프레임의 kitty 그림(z 오름차순)과 그 GPU 그림.
    images: Vec<(FrameImage, Arc<RenderImage>)>,
    /// 칸 하나의 기기 픽셀(그림 픽셀 → pt 환산). 없으면 화면 배율로 나눈다.
    cell_px: Option<(u32, u32)>,
    /// ⌘ 를 누른 채 올린 글자 속 링크(줄, 칸 범위) — 밑줄.
    link_underline: Option<(u16, Range<u16>)>,
}

/// 글꼴 셋과 칸 치수.
struct Metrics {
    family: SharedString,
    font_size: Pixels,
    cell_width: f32,
    cell_height: f32,
    /// 칸 바닥에서 기준선까지.
    baseline: f32,
    x_height: f32,
}

fn mono(family: &SharedString, bold: bool, italic: bool) -> Font {
    Font {
        family: family.clone(),
        features: Default::default(),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

impl Metrics {
    fn measure(font_size: f32, window: &Window) -> Self {
        let text = window.text_system();
        // 시스템 모노가 잡히지 않으면(이름으로 못 찾으면 gpui 는 기본 글꼴로 넘어간다) Menlo.
        let system: SharedString = SYSTEM_MONO.into();
        let id = text.resolve_font(&mono(&system, false, false));
        let family = match text.get_font_for_id(id) {
            Some(font) if font.family == system => system,
            _ => FALLBACK_MONO.into(),
        };
        let id = text.resolve_font(&mono(&family, false, false));
        let size = px(font_size);
        let advance = text
            .advance(id, size, 'M')
            .map_or(font_size * 0.6, |s| f32::from(s.width));
        let ascent = f32::from(text.ascent(id, size)).abs();
        let descent = f32::from(text.descent(id, size)).abs();
        let cell_height = (ascent + descent).ceil().max(1.0);
        Self {
            family,
            font_size: size,
            cell_width: advance.ceil().max(1.0),
            cell_height,
            baseline: ((cell_height - (ascent + descent)) / 2.0 + descent).round(),
            x_height: f32::from(text.x_height(id, size)).abs(),
        }
    }
}

impl Look {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let frame = &self.frame;
        let metrics = Metrics::measure(self.font_size, window);
        window.paint_quad(fill(bounds, rgb_hsla(frame.background, 1.0)));
        let origin = point(
            bounds.origin.x + px(INSET_X),
            (bounds.origin.y + px(INSET_Y)).floor(),
        );
        let cell = |column: u16, row: u16, span: u16| {
            Bounds::new(
                point(
                    origin.x + px(f32::from(column) * metrics.cell_width),
                    origin.y + px(f32::from(row) * metrics.cell_height),
                ),
                size(
                    px(f32::from(span) * metrics.cell_width),
                    px(metrics.cell_height),
                ),
            )
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // 바탕 → 글자 아래 그림(z<0) → 글자 → 글자 위 그림 → 커서(kitty z 규칙).
            for (y, line) in frame.lines.iter().enumerate() {
                let y = y as u16;
                for span in frame.backgrounds(line) {
                    window.paint_quad(fill(
                        cell(span.start, y, span.end - span.start),
                        rgb_hsla(span.color, 1.0),
                    ));
                }
            }
            self.paint_images(origin, &metrics, |z| z < 0, window);
            for (y, line) in frame.lines.iter().enumerate() {
                let y = y as u16;
                for run in frame.text_runs(line) {
                    let color = rgb_hsla(run.fg, run.fg_alpha);
                    let font = mono(&metrics.family, run.bold, run.italic);
                    paint_glyphs(
                        line,
                        &run.glyphs,
                        &font,
                        color,
                        y,
                        &cell,
                        &metrics,
                        window,
                        cx,
                    );
                    let Some((start, end)) = run.columns() else {
                        continue;
                    };
                    let area = cell(start, y, end - start);
                    let baseline = area.bottom() - px(metrics.baseline);
                    if run.underline {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(area.left(), baseline + px(1.0)),
                                size(area.size.width, px(1.0)),
                            ),
                            color,
                        ));
                    }
                    if run.strikethrough {
                        let rise = (metrics.x_height / 2.0).round();
                        window.paint_quad(fill(
                            Bounds::new(
                                point(area.left(), baseline - px(rise) - px(1.0)),
                                size(area.size.width, px(1.0)),
                            ),
                            color,
                        ));
                    }
                }
            }
            // ⌘ 를 누른 채 올린 링크·경로: 글자색 1px 밑줄(글자 밑줄과 같은 자리).
            if let Some((row, columns)) = &self.link_underline
                && columns.end > columns.start
            {
                let area = cell(columns.start, *row, columns.end - columns.start);
                let baseline = area.bottom() - px(metrics.baseline);
                window.paint_quad(fill(
                    Bounds::new(
                        point(area.left(), baseline + px(1.0)),
                        size(area.size.width, px(1.0)),
                    ),
                    rgb_hsla(frame.foreground, 1.0),
                ));
            }
            self.paint_images(origin, &metrics, |z| z >= 0, window);
            self.paint_cursor(&cell, &metrics, window, cx);
        });
    }

    /// kitty 그림(z 조건에 맞는 것만): 뷰포트 칸 + 칸 안 오프셋에 표시 크기로. 기기 픽셀 → pt 는 칸 픽셀 대비 칸
    /// pt 비율로(반올림한 칸 픽셀과 칸 pt 가 어긋나도 격자에 맞는다).
    fn paint_images(
        &self,
        origin: Point<Pixels>,
        metrics: &Metrics,
        wanted: impl Fn(i32) -> bool,
        window: &mut Window,
    ) {
        let (to_pt_x, to_pt_y) = match self.cell_px {
            Some((w, h)) => (
                metrics.cell_width / w as f32,
                metrics.cell_height / h as f32,
            ),
            None => {
                let scale = window.scale_factor().max(1.0);
                (1.0 / scale, 1.0 / scale)
            }
        };
        for (image, gpu) in &self.images {
            if !wanted(image.z) {
                continue;
            }
            let left = image.column as f32 * metrics.cell_width + image.x_offset as f32 * to_pt_x;
            let top = image.row as f32 * metrics.cell_height + image.y_offset as f32 * to_pt_y;
            let area = Bounds::new(
                point(origin.x + px(left), origin.y + px(top)),
                size(
                    px(image.width_px as f32 * to_pt_x),
                    px(image.height_px as f32 * to_pt_y),
                ),
            );
            let _ = window.paint_image(area, Corners::default(), gpu.clone(), 0, false);
        }
    }

    fn paint_cursor(
        &self,
        cell: &dyn Fn(u16, u16, u16) -> Bounds<Pixels>,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut App,
    ) {
        let frame = &self.frame;
        let Some((cursor, x, span)) = frame.cursor_cells() else {
            return;
        };
        if !self.composition.is_empty() {
            // 원격: 에코가 아직 오지 않은 확정 글자 뒤에 그린다(줄 끝을 넘지 않게).
            let last = frame.cols.saturating_sub(1);
            let at = x.saturating_add(self.composition_shift).min(last.max(x));
            self.paint_composition(at, cursor.y, cell, metrics, window, cx);
            return;
        }
        if !cursor.visible || (cursor.blinking && !self.blink_on) {
            return;
        }
        let rect = cell(x, cursor.y, span);
        let color = rgb_hsla(frame.foreground, 1.0);
        match cursor.shape {
            CursorShape::Block if self.focused => {
                window.paint_quad(fill(rect, color));
                // 블록 아래 글자는 바탕색으로 다시 그려 읽히게.
                let line = &frame.lines[usize::from(cursor.y)];
                if let Some(under) = line.cells.get(usize::from(x))
                    && under.start != under.end
                    && !under.wide.is_spacer()
                {
                    let placed = [Placed {
                        start: under.start,
                        end: under.end,
                        column: x,
                        span,
                    }];
                    let font = mono(&metrics.family, under.style.bold, under.style.italic);
                    paint_glyphs(
                        line,
                        &placed,
                        &font,
                        rgb_hsla(frame.background, 1.0),
                        cursor.y,
                        cell,
                        metrics,
                        window,
                        cx,
                    );
                }
            }
            CursorShape::Block | CursorShape::Hollow => {
                let inset = Bounds::new(
                    rect.origin + point(px(0.5), px(0.5)),
                    size(rect.size.width - px(1.0), rect.size.height - px(1.0)),
                );
                window.paint_quad(outline(inset, color, BorderStyle::Solid));
            }
            CursorShape::Bar => {
                window.paint_quad(fill(
                    Bounds::new(rect.origin, size(px(2.0), rect.size.height)),
                    color,
                ));
            }
            CursorShape::Underline => {
                window.paint_quad(fill(
                    Bounds::new(
                        point(rect.left(), rect.bottom() - px(2.0)),
                        size(rect.size.width, px(2.0)),
                    ),
                    color,
                ));
            }
        }
    }
}

impl Look {
    /// IME 조합 중 글자를 커서 자리에(현행 `drawComposition`): 바탕을 칠하고 글자를 그린 뒤, 칸 바닥 위
    /// 1pt 에 밑줄, 끝에 2pt 막대. 커서는 그리지 않는다(깜빡임·숨김과 상관없이 조합이 보인다).
    #[allow(
        clippy::too_many_arguments,
        reason = "one painting step with its geometry"
    )]
    fn paint_composition(
        &self,
        x: u16,
        y: u16,
        cell: &dyn Fn(u16, u16, u16) -> Bounds<Pixels>,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut App,
    ) {
        let frame = &self.frame;
        let (line, placed, width) = ime::composition_line(&self.composition, x);
        let rect = cell(x, y, width.max(1));
        let foreground = rgb_hsla(frame.foreground, 1.0);
        window.paint_quad(fill(rect, rgb_hsla(frame.background, 1.0)));
        let font = mono(&metrics.family, false, false);
        paint_glyphs(
            &line, &placed, &font, foreground, y, cell, metrics, window, cx,
        );
        window.paint_quad(fill(
            Bounds::new(
                point(rect.left(), rect.bottom() - px(2.0)),
                size(rect.size.width, px(1.0)),
            ),
            foreground,
        ));
        window.paint_quad(fill(
            Bounds::new(
                point(rect.right(), rect.top()),
                size(px(2.0), rect.size.height),
            ),
            foreground,
        ));
    }
}

/// 글자들을 한 번에 모양 잡고 글리프마다 자기 칸에 놓는다(Swift `draw(_:y:context:)`).
#[allow(
    clippy::too_many_arguments,
    reason = "one painting step with its geometry"
)]
fn paint_glyphs(
    line: &Line,
    placed: &[Placed],
    font: &Font,
    color: Hsla,
    row: u16,
    cell: &dyn Fn(u16, u16, u16) -> Bounds<Pixels>,
    metrics: &Metrics,
    window: &mut Window,
    _cx: &mut App,
) {
    // 런 글자와, 글자마다 런 안의 바이트 시작.
    let mut text = String::new();
    let mut starts = Vec::with_capacity(placed.len());
    for p in placed {
        starts.push(text.len());
        text.push_str(
            line.text
                .get(p.start as usize..p.end as usize)
                .unwrap_or(""),
        );
    }
    if text.is_empty() {
        return;
    }
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text.into(), metrics.font_size, &[run], None);
    // 글리프 → 그 글자(바이트 위치로).
    let owner = |index: usize| starts.partition_point(|&s| s <= index).saturating_sub(1);
    let glyphs: Vec<(usize, gpui::FontId, &gpui::ShapedGlyph)> = shaped
        .runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(move |g| (owner(g.index), r.font_id, g)))
        .collect();
    // 글자마다 첫 글리프의 x 와 그 글자가 차지한 폭(다음 글자 첫 글리프까지).
    let mut first_x: Vec<Option<f32>> = vec![None; placed.len()];
    for (who, _, glyph) in &glyphs {
        let x = f32::from(glyph.position.x);
        first_x[*who] = Some(first_x[*who].map_or(x, |f: f32| f.min(x)));
    }
    let width = f32::from(shaped.width);
    let extent = |who: usize| {
        let start = first_x[who].unwrap_or(0.0);
        let next = first_x[who + 1..]
            .iter()
            .flatten()
            .copied()
            .next()
            .unwrap_or(width);
        (next - start).max(0.0)
    };
    for (who, font_id, glyph) in glyphs {
        let p = placed[who];
        let area = cell(p.column, row, p.span);
        let indent = ((f32::from(area.size.width) - extent(who)) / 2.0).max(0.0);
        let origin = point(
            area.left() + px(indent + f32::from(glyph.position.x) - first_x[who].unwrap_or(0.0)),
            area.bottom() - px(metrics.baseline) + glyph.position.y,
        );
        let _ = if glyph.is_emoji {
            window.paint_emoji(origin, font_id, glyph.id, metrics.font_size)
        } else {
            window.paint_glyph(origin, font_id, glyph.id, metrics.font_size, color)
        };
    }
}
