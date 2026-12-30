//! 워크스페이스 터미널 페인: 미러 에뮬레이터·화면 프레임·페인 엔티티.
//!
//! 흐름: gui.sock 읽기 스레드가 원시 스트림을 [`TerminalStream`] 의 미러에 바로 넣는다(UI 스레드를 거치지
//! 않는다). 화면이 바뀌었다는 알림은 UI 가 받을 때까지 한 번만 보낸다 — 출력이 몰려도 UI 일은 프레임마다
//! 한 번. 페인은 그릴 때 바뀐 경우에만 프레임을 뜬다.

pub mod attach;
pub mod frame;
pub mod ime;
pub mod keys;
pub mod links;
pub mod mirror;
pub mod mouse;
pub mod pane;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::gui_client::StreamEvent;

use super::settings::TerminalColor;
use super::style::scheme::TerminalScheme;

/// 터미널에 넣는 색: 기본 바탕·글자(프로그램이 OSC 10/11 로 바꾸지 않았을 때)와 256색 팔레트.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalColors {
    pub background: frame::Rgb,
    pub foreground: frame::Rgb,
    pub palette: [ghostty_vt::RgbColor; 256],
}

impl Default for TerminalColors {
    fn default() -> Self {
        Self {
            background: frame::DEFAULT_BACKGROUND,
            foreground: frame::DEFAULT_FOREGROUND,
            palette: ghostty_vt::default_palette(),
        }
    }
}

fn to_rgb(color: gpui::Rgba) -> frame::Rgb {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    frame::Rgb::new(byte(color.r), byte(color.g), byte(color.b))
}

fn hex_rgb(hex: u32) -> frame::Rgb {
    frame::Rgb::new((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/*
 * 터미널 색 설정 (사용자 요청 2026-12-14)
 *
 * 변경 전 정책 - 터미널은 고른 테마와 상관없이 고정 바탕(30,30,30)·글자(235,235,235)와 터미널 기본 16색으로
 *   그렸다. 테마는 워크스페이스 UI 색에만 쓰였다.
 * 변경 후 정책 - 설정 3개로 정한다: 바탕·기본 글자는 "테마 따르기"(테마에 없으면 기본값) 또는 고정 색, 16색
 *   (0~15)은 "테마 따르기"(테마에 있는 번호만 덮음) 또는 터미널 기본. 기본값은 바탕 검정·글자 흰색 고정·16색
 *   테마 따르기. 16번 이후(256색 확장)는 늘 터미널 기본.
 * 변경 이유 - 터미널 색이 테마를 전혀 따르지 않았다(사용자 지적). 바탕·글자는 고정하고 색만 테마를 따르는 쓰임을
 *   기본으로 두되 고를 수 있게.
 * 영향 범위 - 이 Mac·원격 머신의 모든 워크스페이스 터미널 페인·퀵 터미널의 기본 바탕·글자·16색. 프로그램이 직접
 *   정한 색(RGB·OSC)은 그대로. 폰 터미널은 무관.
 */
pub fn resolve_colors(
    background: TerminalColor,
    foreground: TerminalColor,
    palette_follows_theme: bool,
    scheme: Option<&TerminalScheme>,
) -> TerminalColors {
    let pick =
        |setting: TerminalColor, themed: Option<gpui::Rgba>, fallback: frame::Rgb| match setting {
            TerminalColor::Fixed(hex) => hex_rgb(hex),
            TerminalColor::Theme => themed.map_or(fallback, to_rgb),
        };
    let mut palette = ghostty_vt::default_palette();
    if palette_follows_theme && let Some(scheme) = scheme {
        for (index, slot) in palette.iter_mut().enumerate().take(16) {
            if let Some(color) = scheme.color(index) {
                let rgb = to_rgb(color);
                *slot = ghostty_vt::RgbColor {
                    r: rgb.r,
                    g: rgb.g,
                    b: rgb.b,
                };
            }
        }
    }
    TerminalColors {
        background: pick(
            background,
            scheme.and_then(|s| s.background),
            frame::DEFAULT_BACKGROUND,
        ),
        foreground: pick(
            foreground,
            scheme.and_then(|s| s.foreground),
            frame::DEFAULT_FOREGROUND,
        ),
        palette,
    }
}

/// 지금 터미널 색의 세대(바뀔 때마다 오른다 — 스트림이 자기 미러에 반영했는지 비교한다).
static COLORS_GENERATION: AtomicU64 = AtomicU64::new(1);

fn colors_cell() -> &'static Mutex<Arc<TerminalColors>> {
    static CELL: OnceLock<Mutex<Arc<TerminalColors>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Arc::new(TerminalColors::default())))
}

/// 지금 터미널 색.
pub fn current_colors() -> Arc<TerminalColors> {
    colors_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 터미널 색을 바꾼다. 바뀌었으면 true(부르는 쪽이 터미널 페인을 다시 그리게 한다).
pub fn set_colors(colors: TerminalColors) -> bool {
    let mut current = colors_cell().lock().unwrap_or_else(|e| e.into_inner());
    if **current == colors {
        return false;
    }
    *current = Arc::new(colors);
    COLORS_GENERATION.fetch_add(1, Ordering::AcqRel);
    true
}

/// 창 하나에서 터미널 하나의 화면(그 터미널을 보이는 페인들이 함께 쓴다).
pub struct TerminalStream {
    mirror: Mutex<mirror::Mirror>,
    /// 화면 바뀜 알림이 아직 UI 에 닿지 않았다.
    notice_pending: AtomicBool,
    /// 다른 기기가 크기를 바꿨다(스트림 resize 마커 — ⑤: 크기 주도권을 넘긴다).
    remote_resize: AtomicBool,
    /// 미리 채운 history 위에 더 오래된 행이 있다(마지막 페이지의 `hasMore`).
    history_more: AtomicBool,
    /// 최대치로 다시 채우기를 이미 청했다(맨 위·검색 — 한 번만).
    history_full: AtomicBool,
    /// 미러에 반영한 터미널 색 세대([`set_colors`]).
    colors_generation: AtomicU64,
    /// 원격 화면 프레임 모드로 받는다(스크롤백 없음 — 휠은 원격 런타임이 굴린다).
    frames: AtomicBool,
    /// 프레임 모드: 이 화면이 아직 전체 화면(snapshot)을 받지 못했다 — 그 전 delta 는 버린다.
    awaiting_sync: AtomicBool,
    /// 프레임 모드: 마지막으로 새 화면을 청한 때(ms, 너무 자주 청하지 않게).
    resync_asked_ms: AtomicU64,
}

/// 프레임 모드에서 새 화면 요청 사이 최소 간격.
const FRAME_RESYNC_MIN_MS: u64 = 300;

impl TerminalStream {
    pub fn new() -> Option<Arc<Self>> {
        let generation = COLORS_GENERATION.load(Ordering::Acquire);
        Some(Arc::new(Self {
            mirror: Mutex::new(mirror::Mirror::with_colors(&current_colors())?),
            notice_pending: AtomicBool::new(false),
            remote_resize: AtomicBool::new(false),
            history_more: AtomicBool::new(false),
            history_full: AtomicBool::new(false),
            colors_generation: AtomicU64::new(generation),
            frames: AtomicBool::new(false),
            awaiting_sync: AtomicBool::new(false),
            resync_asked_ms: AtomicU64::new(0),
        }))
    }

    /// 공급이 알린다: 이 화면은 원격 프레임 모드다. 켜면 전체 화면을 받을 때까지 delta 를 버린다.
    pub fn set_frames(&self, on: bool) {
        self.frames.store(on, Ordering::Release);
        self.awaiting_sync.store(on, Ordering::Release);
    }

    /*
     * 프레임 모드: 전체 화면 전 delta 버리기 (2026-12-16)
     *
     * 변경 전 정책 - 받은 delta 는 늘 미러에 넣었다. 탭을 가렸다 돌아오면 새 페인은 빈 미러인데, 떠나 있는 동안
     *   원격 seq 가 이어져 있으면 첫 delta(바뀐 칸만)가 그대로 들어가 화면이 일부만 그려졌다.
     * 변경 후 정책 - 프레임 모드 화면은 sync(snapshot)를 받기 전 delta 를 버리고 새 화면을 청한다(최소 간격
     *   FRAME_RESYNC_MIN_MS). sync 를 받으면 그 뒤 delta 는 그대로.
     * 변경 이유 - delta 는 직전 화면 위에서만 맞다("다른 탭 보다가 돌아오면 출력이 올바르게 표시되지 않는다").
     * 영향 범위 - 프레임 모드 원격 페인. 원본 출력 경로는 그대로.
     */
    /// 읽기 스레드에서: 이 사건을 미러에 넣어도 되나. 버린 delta 이고 새 화면을 청할 때면 `(false, true)`.
    pub fn frame_gate(&self, event: &StreamEvent) -> (bool, bool) {
        if !self.frames() {
            return (true, false);
        }
        match event {
            StreamEvent::Sync { .. } | StreamEvent::SyncKeepImages { .. } => {
                self.awaiting_sync.store(false, Ordering::Release);
                (true, false)
            }
            StreamEvent::Output(_) if self.awaiting_sync.load(Ordering::Acquire) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let last = self.resync_asked_ms.load(Ordering::Acquire);
                let ask = now.saturating_sub(last) >= FRAME_RESYNC_MIN_MS
                    && self
                        .resync_asked_ms
                        .compare_exchange(last, now, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok();
                (false, ask)
            }
            _ => (true, false),
        }
    }

    pub fn frames(&self) -> bool {
        self.frames.load(Ordering::Acquire)
    }

    /// 읽기 스레드에서(sync 앞): 다음 sync 에 미리 쓸 history 페이지.
    pub fn set_prefill(&self, page: Vec<u8>, restore: Option<usize>, has_more: bool) {
        self.history_more.store(has_more, Ordering::Release);
        self.mirror().set_prefill(page, restore);
    }

    /// 페인이 잰 칸 픽셀(kitty 그림 배치 크기).
    pub fn set_cell_pixels(&self, width: u32, height: u32) {
        self.mirror().set_cell_pixels(width, height);
    }

    /// 움직이는 그림의 다음 프레임 변경까지(ms). 없으면 재생 중인 그림이 없다.
    pub fn animation_delay(&self) -> Option<u64> {
        self.mirror().animation_delay()
    }

    /// 움직이는 그림을 지금 시각까지 진행한다. 프레임이 바뀌었으면 true(다음 그리기가 새 프레임을 뜬다).
    pub fn advance_animation(&self) -> bool {
        self.mirror().advance_animation()
    }

    /// 미리 채우지 않고 연 화면: 더 오래된 행이 있을 수 있다고 둔다(맨 위에 닿으면 최대치로 채우게).
    pub fn assume_older_history(&self) {
        self.history_more.store(true, Ordering::Release);
    }

    /// 더 오래된 history 를 최대치로 다시 채워야 하나 — 처음 한 번만 true.
    pub fn take_older_history_request(&self) -> bool {
        self.history_more.load(Ordering::Acquire) && !self.history_full.swap(true, Ordering::AcqRel)
    }

    /// 뷰포트 위치.
    pub fn scroll_position(&self) -> mirror::ScrollPosition {
        self.mirror().scroll_position()
    }

    /// 뷰포트를 `delta` 행 옮긴다(− = 위로). 움직였으면 true.
    pub fn scroll(&self, delta: isize) -> bool {
        self.mirror().scroll(delta)
    }

    /// 맨 아래(라이브)로. 움직였으면 true.
    pub fn scroll_to_bottom(&self) -> bool {
        self.mirror().scroll_to_bottom()
    }

    /// 뷰포트 칸 → 화면 좌표(선택 끝점 — 스크롤해도 내용에 붙는다).
    pub fn screen_point(&self, column: u16, row: u16) -> (u16, u32) {
        self.mirror().screen_point(column, row)
    }

    /// 두 화면 좌표 사이를 선택(끌기).
    pub fn select(&self, start: (u16, u32), end: (u16, u32)) {
        self.mirror().select(start, end);
    }

    /// 그 칸의 단어(더블 클릭).
    pub fn select_word(&self, at: (u16, u32)) -> bool {
        self.mirror().select_word(at)
    }

    /// 그 칸의 줄(트리플 클릭).
    pub fn select_line(&self, at: (u16, u32)) -> bool {
        self.mirror().select_line(at)
    }

    pub fn clear_selection(&self) {
        self.mirror().clear_selection();
    }

    /// 선택한 글자(없으면 None).
    pub fn selection_text(&self) -> Option<String> {
        self.mirror().selection_text()
    }

    /// 찾을 글자(빈 글자 = 검색 끝).
    pub fn set_search(&self, needle: &str) {
        self.mirror().set_search(needle);
    }

    /// 검색 한 걸음. 더 할 일이 남았으면 true.
    pub fn search_step(&self) -> bool {
        self.mirror().search_step()
    }

    /// 다음(`older` = 위쪽)·이전 일치로. 일치가 없으면 false.
    pub fn search_select(&self, older: bool) -> bool {
        self.mirror().search_select(older)
    }

    /// (일치 수, 고른 일치 순번 — 0 = 가장 새 것). 검색 중이 아니면 None.
    pub fn search_status(&self) -> Option<(usize, Option<usize>)> {
        self.mirror().search_status()
    }

    /// 스크롤백 + 화면 전체 글자(시험).
    #[cfg(test)]
    pub fn all_text(&self) -> String {
        self.mirror().all_text()
    }

    /// 미러(잠금). 터미널 색이 바뀌었으면 먼저 반영한다 — 모든 접근이 여기를 지나므로 다음 그리기가 새 색이다.
    fn mirror(&self) -> MutexGuard<'_, mirror::Mirror> {
        let mut mirror = self.mirror.lock().unwrap_or_else(|e| e.into_inner());
        let generation = COLORS_GENERATION.load(Ordering::Acquire);
        if self.colors_generation.swap(generation, Ordering::AcqRel) != generation {
            mirror.set_colors(&current_colors());
        }
        mirror
    }

    /// 읽기 스레드에서: 넣고, UI 에 알려야 하면 true(알림이 이미 가 있으면 false).
    pub fn apply(&self, event: &StreamEvent) -> bool {
        if matches!(event, StreamEvent::Resize { .. }) {
            self.remote_resize.store(true, Ordering::Release);
        }
        self.mirror().apply(event);
        !self.notice_pending.swap(true, Ordering::AcqRel)
    }

    /// UI 가 알림을 받았다: 이후 바뀜은 다시 알린다.
    pub fn notice_seen(&self) {
        self.notice_pending.store(false, Ordering::Release);
    }

    pub fn seq(&self) -> u64 {
        self.mirror().seq()
    }

    pub fn frame(&self) -> frame::Frame {
        self.mirror().frame()
    }

    /// 프로그램이 동기화 출력(DEC 2026)을 켜 두었는지.
    pub fn synchronized_output(&self) -> bool {
        self.mirror().synchronized_output()
    }

    /// 그릴 수 있는 프레임 — 동기화 출력(DEC 2026) 중이거나 렌더에 실패하면 `None`.
    pub fn ready_frame(&self, hold_sync: bool) -> Option<frame::Frame> {
        let mut mirror = self.mirror();
        if hold_sync && mirror.synchronized_output() {
            return None;
        }
        mirror.complete_frame()
    }

    pub fn take_bells(&self) -> u32 {
        self.mirror().take_bells()
    }

    /// 키 하나를 터미널 바이트로. 입력소스·단축키와 무관하게 물리 키로 인코딩한다.
    pub fn encode_key(&self, input: &keys::KeyInput) -> Vec<u8> {
        self.mirror().encode_key(input)
    }

    /// 붙여 넣기 바이트(괄호 붙여넣기면 감싼다).
    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        self.mirror().encode_paste(text)
    }

    /// 지금 입력 모드(붙여넣기·포커스 알림).
    pub fn modes(&self) -> mirror::Modes {
        self.mirror().modes()
    }

    /// OSC52 로 클립보드에 쓴 것들(읽기 조회는 오지 않는다).
    pub fn take_clipboard_writes(&self) -> Vec<Vec<u8>> {
        self.mirror().take_clipboard_writes()
    }

    /// 마우스 트래킹 중인가·대체 화면인가(휠 3분기).
    pub fn pointer_modes(&self) -> (bool, bool) {
        let mirror = self.mirror();
        (mirror.mouse_tracking(), mirror.alternate_screen())
    }

    /// 마우스 사건 바이트(칸 치수 pt 를 함께).
    pub fn encode_mouse(&self, input: &mouse::MouseInput, cell: (f32, f32)) -> Vec<u8> {
        self.mirror().encode_mouse(input, cell)
    }

    /// 화면 칸의 OSC 8 링크.
    pub fn hyperlink_at(&self, x: u16, y: u16) -> Option<String> {
        self.mirror().hyperlink_at(x, y)
    }

    /// 다른 기기가 크기를 바꿨나(스트림 resize 마커가 왔나). 왔으면 표시를 지우고 true.
    pub fn take_remote_resize(&self) -> bool {
        self.remote_resize.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 프레임 모드 새 화면: sync 전 delta 는 버리고 새 화면을 한 번 청한다(간격 안에서는 다시 청하지 않는다).
    /// sync 뒤로는 delta 를 넣는다. 원본 출력 화면은 늘 넣는다.
    #[test]
    fn frame_streams_drop_deltas_until_the_first_full_screen() {
        let stream = TerminalStream::new().unwrap();
        let delta = StreamEvent::Output(b"x".to_vec());
        assert_eq!(stream.frame_gate(&delta), (true, false), "raw streams pass");
        stream.set_frames(true);
        assert_eq!(stream.frame_gate(&delta), (false, true));
        assert_eq!(
            stream.frame_gate(&delta),
            (false, false),
            "asked a moment ago"
        );
        let sync = StreamEvent::Sync {
            cols: 80,
            rows: 24,
            vt: b"S".to_vec(),
        };
        assert_eq!(stream.frame_gate(&sync), (true, false));
        assert_eq!(stream.frame_gate(&delta), (true, false));
    }

    #[test]
    fn changes_are_announced_once_until_seen() {
        let stream = TerminalStream::new().unwrap();
        let output = StreamEvent::Output(b"a".to_vec());
        assert!(stream.apply(&output));
        // UI 가 아직 안 봤으면 더 알리지 않는다(넣기는 한다).
        assert!(!stream.apply(&output));
        assert_eq!(stream.seq(), 2);
        stream.notice_seen();
        assert!(stream.apply(&output));
    }

    /// 설정 + 테마 → 터미널 색: 고정은 그 색, 테마 따르기는 테마 값(없으면 기본), 16색은 테마에 있는 번호만.
    #[test]
    fn colors_follow_the_settings_and_the_theme() {
        let scheme = TerminalScheme::parse(
            "background = #102030\nforeground = #a0b0c0\npalette = 1=#ff0000\npalette = 20=#00ff00\n",
        );
        let base = ghostty_vt::default_palette();
        let red = ghostty_vt::RgbColor { r: 255, g: 0, b: 0 };

        // 기본 설정: 바탕 검정·글자 흰색 고정, 16색만 테마(1번). 16번 이후는 터미널 기본 그대로.
        let fixed = resolve_colors(
            TerminalColor::Fixed(0x000000),
            TerminalColor::Fixed(0xFFFFFF),
            true,
            Some(&scheme),
        );
        assert_eq!(fixed.background, frame::Rgb::new(0, 0, 0));
        assert_eq!(fixed.foreground, frame::Rgb::new(255, 255, 255));
        assert_eq!(fixed.palette[1], red);
        assert_eq!(fixed.palette[2], base[2]);
        assert_eq!(fixed.palette[20], base[20]);

        // 모두 테마 따르기.
        let themed = resolve_colors(
            TerminalColor::Theme,
            TerminalColor::Theme,
            true,
            Some(&scheme),
        );
        assert_eq!(themed.background, frame::Rgb::new(0x10, 0x20, 0x30));
        assert_eq!(themed.foreground, frame::Rgb::new(0xa0, 0xb0, 0xc0));

        // 16색 고정(터미널 기본), 테마에 바탕이 없으면 기본 바탕.
        let plain = resolve_colors(
            TerminalColor::Theme,
            TerminalColor::Fixed(0x123456),
            false,
            Some(&TerminalScheme::default()),
        );
        assert_eq!(plain.background, frame::DEFAULT_BACKGROUND);
        assert_eq!(plain.foreground, frame::Rgb::new(0x12, 0x34, 0x56));
        assert_eq!(plain.palette, base);
    }

    /// 미러: 설정한 바탕·글자가 프레임에, 16색이 칸 색에 들어가고 sync 로 터미널을 새로 만들어도 남는다.
    #[test]
    fn the_mirror_paints_with_the_configured_colors() {
        let mut colors = TerminalColors {
            background: frame::Rgb::new(1, 2, 3),
            foreground: frame::Rgb::new(200, 201, 202),
            ..TerminalColors::default()
        };
        colors.palette[1] = ghostty_vt::RgbColor { r: 9, g: 8, b: 7 };
        let mut mirror = mirror::Mirror::with_colors(&TerminalColors::default()).unwrap();
        let before = mirror.seq();
        mirror.set_colors(&colors);
        assert!(mirror.seq() > before, "a color change asks for a new frame");
        let sync = StreamEvent::Sync {
            cols: 10,
            rows: 2,
            vt: b"\x1b[31mR".to_vec(),
        };
        mirror.apply(&sync);
        let frame = mirror.frame();
        assert_eq!(frame.background, colors.background);
        assert_eq!(frame.foreground, colors.foreground);
        assert_eq!(
            frame.lines[0].cells[0].style.fg,
            Some(frame::Rgb::new(9, 8, 7))
        );
    }
}
