//! 미러 에뮬레이터: 런타임과 같은 libghostty-vt(공유 `ghostty-vt` crate)로 원시 스트림을
//! 다시 재생하고, 그릴 때 [`Frame`] 을 뜬다. 원형은 Swift `GhosttyTerminalCore`.
//!
//! - sync = 새 에뮬레이터를 그 크기로 만들고 VT 를 넣는다(현행 reset → resize → feed 와 같은 결과).
//! - output = 넣기, resize = 크기만(셀 픽셀은 마우스 단위에서 준다).
//! - VT 질의 응답은 설치하지 않는다 — 데몬이 이미 답했다.
//! - 벨은 넣은 뒤 세어 둔다([`Mirror::take_bells`]).
//! - 스크롤백: 미러 자체 스크롤백이 저장소다. sync 앞에 런타임 `terminal.history` 페이지를
//!   미리 써서 페인을 열기 전 출력까지 올려 볼 수 있게 한다([`Mirror::set_prefill`]).

use ghostty_vt::{
    ActiveScreen, CellWide, CursorVisualStyle, KeyEncoder, KeyEvent, MouseEncoder, MouseEvent,
    RenderState, RowCells, RowIterator, Search, SearchStatus, Terminal,
};

use super::frame::{CellWidth, Cursor, CursorShape, Frame, Line, Rgb, Style};
use super::keys::{KeyInput, plain_text};
use super::mouse::MouseInput;
use crate::gui_client::StreamEvent;

/// 스크롤백 상한(바이트) — 런타임 터미널의 라이브 스크롤백(32MB)과 같게.
const SCROLLBACK_BYTES: usize = 32 * 1024 * 1024;
/// 미리 채운 history 와 sync 가 겹치는 자리를 찾을 때 맞춰 보는 sync 맨 위 줄 수.
const SYNC_MATCH_ROWS: usize = 4;
/// 예상 자리에서 앞뒤로 찾아보는 행 수(요청과 sync 사이에 끼어든 출력).
const SYNC_MATCH_WINDOW: usize = 400;
/// 첫 sync 전 크기(Swift `GhosttyTerminalCore(cols: 80, rows: 24)`).
const INITIAL_COLS: u16 = 80;
const INITIAL_ROWS: u16 = 24;
/// 터미널이 이미 소비한 수정키(Shift·CapsLock). 그래야 Shift+글자가 글자 하나로 인코딩된다.
const CONSUMED_MODS: u16 =
    (ghostty_vt::ffi::GHOSTTY_MODS_SHIFT | ghostty_vt::ffi::GHOSTTY_MODS_CAPS_LOCK) as u16;

/// 화면이 켜 달라고 하는 입력 관련 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    pub bracketed_paste: bool,
    pub focus_reporting: bool,
}

/// 뷰포트가 스크롤백 어디쯤인가(행 단위).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollPosition {
    /// 스크롤백 + 화면 행.
    pub total: usize,
    /// 뷰포트 맨 윗줄의 위치(0 = 가장 오래된 행).
    pub offset: usize,
    /// 뷰포트 높이.
    pub len: usize,
}

impl ScrollPosition {
    /// 맨 아래(라이브)에서 위로 올라간 행 수.
    pub fn scrolled_up(self) -> usize {
        self.total.saturating_sub(self.offset + self.len)
    }

    /// 가장 오래된 행까지 올라왔나(올라갈 스크롤백이 있을 때만).
    pub fn at_top(self) -> bool {
        self.offset == 0 && self.total > self.len
    }
}

/*
 * 열기 전 출력 미리 채우기
 *
 * 변경 전 정책 - 스크롤백은 sync 가 싣는 것(런타임 `SYNC_HISTORY_ROWS` = 최근 2,000행)과 그 뒤 출력뿐이었다
 *   (현행 Swift 도 같음). 그보다 오래된 행·런타임 재시작 전 아카이브는 볼 수 없었다.
 * 변경 후 정책 - 런타임 `terminal.history`(recent·ansi·offset 0) 페이지에서 sync 가 이미 싣는 행(과 화면)을
 *   잘라내고, 그보다 오래된 행만 sync VT 앞에 써서 스크롤백 맨 위에 둔다. 자를 자리는 sync VT 를 시험용
 *   터미널에 써서 그 맨 위 몇 줄(글자)이 페이지 어디에 있는지로 찾는다(행 수 예상 자리부터 가까운 순) —
 *   화면 크기·sync 행 수를 몰라도 되고, 요청과 sync 사이에 출력이 끼어도 겹치지 않는다. 못 찾으면 페이지
 *   아래에서 sync 행 수만큼 자른다. 남긴 줄은 줄마다 CR LF 로 쓴 뒤 `rows - 1` 번 더 CR LF 로 모두 스크롤백에
 *   밀어 올리고(줄 수와 상관없이 정확히 그 줄들이 스크롤백이 된다) 커서를 맨 위로 보낸다. 줄마다 스타일을
 *   되돌려 다음 줄로 새지 않게 한다.
 * 변경 이유 - 사용자 결정(2026-12-04, 최대 기능): 최근 2,000행보다 오래된 출력·재시작 전 아카이브까지 위로
 *   스크롤해 보고, 같은 스크롤백에서 선택·검색한다.
 * 영향 범위 - sync 때의 미러 스크롤백 맨 위만. sync 가 싣는 스크롤백·화면·모드는 그대로다. 미리 채운 줄에는
 *   소프트 줄바꿈 정보가 없다(페이지가 화면 행 단위 — 아카이브와 같음).
 */
fn older_than_sync<'a>(page: &'a [u8], cols: u16, rows: u16, vt: &[u8]) -> Vec<&'a [u8]> {
    let mut lines: Vec<&[u8]> = page.split(|&byte| byte == b'\n').collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    // sync 가 싣는 행: 시험용 터미널에 VT 를 써서 행 수와 맨 위 몇 줄을 읽는다.
    let Ok(mut probe) = Terminal::new(cols, rows, SCROLLBACK_BYTES) else {
        return Vec::new();
    };
    probe.write(vt);
    let synced = probe.total_rows().unwrap_or(usize::from(rows));
    let head: Vec<String> = (0..synced.min(SYNC_MATCH_ROWS))
        .map(|y| {
            probe
                .read_text_screen((0, y as u32), (cols.saturating_sub(1), y as u32), false)
                .unwrap_or_default()
                .trim_end()
                .to_string()
        })
        .collect();
    let expected = lines.len().saturating_sub(synced);
    let keep = sync_overlap(&lines, &head, expected).unwrap_or(expected);
    lines.truncate(keep);
    lines
}

/// sync 맨 위 줄들이 페이지에서 시작하는 자리. `expected`(= 페이지 줄 수 − sync 행 수)부터 가까운 순으로
/// 찾는다. 빈 줄뿐이면 판단하지 않는다(어디서나 맞는다).
fn sync_overlap(lines: &[&[u8]], head: &[String], expected: usize) -> Option<usize> {
    if head.is_empty() || head.iter().all(String::is_empty) || lines.len() < head.len() {
        return None;
    }
    let plain: Vec<String> = lines.iter().map(|line| plain_row(line)).collect();
    let last = plain.len() - head.len();
    let matches = |at: usize| plain[at..at + head.len()] == *head;
    (0..=SYNC_MATCH_WINDOW)
        .flat_map(|d| [expected.checked_sub(d), Some(expected + d)])
        .flatten()
        .filter(|&at| at <= last)
        .find(|&at| matches(at))
}

/// ANSI 페이지 한 줄의 글자(이스케이프를 빼고 뒤 공백을 지운다).
fn plain_row(line: &[u8]) -> String {
    let mut text = Vec::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        if line[i] == 0x1b {
            i += 1;
            match line.get(i) {
                // CSI: 매개변수 뒤 마지막 바이트(0x40..=0x7e)까지.
                Some(b'[') => {
                    i += 1;
                    while i < line.len() && !(0x40..=0x7e).contains(&line[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                // OSC: BEL 이나 ESC \ 까지.
                Some(b']') => {
                    while i < line.len() && line[i] != 0x07 && line[i] != 0x1b {
                        i += 1;
                    }
                    i += if line.get(i) == Some(&0x1b) { 2 } else { 1 };
                }
                _ => i += 1,
            }
            continue;
        }
        if line[i] != b'\r' {
            text.push(line[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&text).trim_end().to_string()
}

/// 줄들을 새 터미널의 스크롤백으로: 줄마다 CR LF, 그 뒤 `rows - 1` 번 CR LF 로 모두 밀어 올리고 커서를 맨 위로.
fn scrollback_bytes(lines: &[&[u8]], rows: u16) -> Vec<u8> {
    if lines.is_empty() {
        return Vec::new();
    }
    let size: usize = lines.iter().map(|line| line.len() + 6).sum();
    let mut bytes = Vec::with_capacity(size + usize::from(rows) * 2 + 8);
    for line in lines {
        bytes.extend_from_slice(line);
        bytes.extend_from_slice(b"\x1b[0m\r\n");
    }
    for _ in 1..rows.max(1) {
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"\x1b[0m\x1b[H");
    bytes
}

pub struct Mirror {
    terminal: Terminal,
    render: RenderState,
    rows: RowIterator,
    cells: RowCells,
    seq: u64,
    bells: u32,
    /// 마지막 `frame()` 이 렌더 실패로 빈 프레임을 냈나([`Mirror::complete_frame`]).
    frame_failed: bool,
    /// 첫 sync 를 받았나(그 전 화면은 빈 80×24).
    synced: bool,
    /// 키 인코더(처음 입력 때 만든다)와 마지막 입력 인코딩 결과(시험·진단).
    encoder: Option<KeyEncoder>,
    /// 마우스 인코더(처음 마우스 보고 때 만든다).
    mouse_encoder: Option<MouseEncoder>,
    /// 다음 sync 앞에 쓸 history 페이지와, 다시 채운 뒤 되돌릴 "맨 아래에서 올라간 행 수".
    prefill: Option<(Vec<u8>, Option<usize>)>,
    /// 터미널 검색. 바늘이 비면 없다. 터미널과 같은 잠금 안에서만 쓴다.
    search: Option<Search>,
    needle: String,
    /// 페인이 알린 칸 픽셀(너비, 높이). 0 = 아직 모름. kitty 그림 배치 크기 계산에 쓴다.
    cell_px: (u32, u32),
    /// kitty 그림 원본 화소(지문별)와 잘라 낸 BGRA((지문, 영역) 키별) — 보이는 것만 둔다.
    image_data: std::collections::HashMap<u64, std::sync::Arc<Vec<u8>>>,
    image_crops: std::collections::HashMap<u64, std::sync::Arc<super::frame::ImagePixels>>,
    /// 움직이는 그림의 다음 프레임 변경까지(ms, 마지막 진행 기준). 없으면 재생 중인 그림이 없다.
    animation_delay: Option<u64>,
    /// 마지막으로 건 선택(화면 좌표). sync 로 터미널이 새로 생겨도 같은 내용에 다시 건다.
    selection_mark: Option<SelectionMark>,
    /// 터미널 색(기본 바탕·글자·팔레트) — sync 로 터미널을 새로 만들 때도 다시 넣는다.
    colors: super::TerminalColors,
}

/// 미러에 건 선택 요청 하나(끝점은 화면 좌표 — 스크롤백 맨 위 행이 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionMark {
    Range((u16, u32), (u16, u32)),
    Word((u16, u32)),
    Line((u16, u32)),
}

impl SelectionMark {
    /// 위에 `added` 행이 늘어난(음수면 줄어든) 새 터미널의 좌표로. 맨 위 밖으로 밀리면 0 행.
    fn shifted(self, added: i64) -> Self {
        let row = |(column, row): (u16, u32)| {
            let moved = (i64::from(row) + added).clamp(0, i64::from(u32::MAX));
            (column, moved as u32)
        };
        match self {
            Self::Range(start, end) => Self::Range(row(start), row(end)),
            Self::Word(at) => Self::Word(row(at)),
            Self::Line(at) => Self::Line(row(at)),
        }
    }
}

/// 움직이는 그림 시계(프로세스 안 단조 ms — 미러마다 같은 시계를 쓴다).
fn animation_clock_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let epoch = EPOCH.get_or_init(std::time::Instant::now);
    u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 그림을 유지하는 재동기에서 옛 미러 그림을 새 미러로 옮길 때 메시지 하나의 크기(로컬이라 상한 의미뿐).
const LOCAL_IMAGE_REPLAY_BYTES: usize = 1 << 20;

/*
 * 미러 터미널 만들기
 *
 * 변경 전 정책 - 미러는 kitty 그래픽을 켜지 않았고 칸 픽셀 크기를 0 으로 두었다 — 스트림에 그림이 와도 버렸다.
 * 변경 후 정책 - 만들 때마다(처음·sync) 그래픽을 직접 전송만으로 켜고(런타임과 같은 규칙) 알고 있는 칸 픽셀로
 *   크기를 맞춘다. 켜지 못하면 그림 없이 전처럼 동작한다.
 * 변경 이유 - 터미널 그림 지원: 런타임과 같은 바이트를 같은 규칙·픽셀 크기로 해석해야 배치가 같다.
 * 영향 범위 - 미러 터미널(그림 저장 한도 64 MiB — 그림을 쓰는 세션만 차지).
 */
fn mirror_terminal(
    cols: u16,
    rows: u16,
    cell_px: (u32, u32),
    colors: &super::TerminalColors,
) -> Option<Terminal> {
    let mut terminal = Terminal::new(cols, rows, SCROLLBACK_BYTES).ok()?;
    let _ = terminal.enable_kitty_graphics_with_media(false);
    if cell_px.0 > 0 && cell_px.1 > 0 {
        let _ = terminal.resize(cols, rows, cell_px.0, cell_px.1);
    }
    apply_colors(&mut terminal, colors);
    Some(terminal)
}

/// 터미널 색 설정(기본 바탕·글자·팔레트)을 터미널에 넣는다. 못 넣으면 그 터미널 기본색으로 둔다.
fn apply_colors(terminal: &mut Terminal, colors: &super::TerminalColors) {
    let rgb = |c: Rgb| ghostty_vt::RgbColor {
        r: c.r,
        g: c.g,
        b: c.b,
    };
    let _ = terminal.set_default_colors(rgb(colors.background), rgb(colors.foreground));
    let _ = terminal.set_default_palette(&colors.palette);
}

/// 검색 한 걸음에 돌리는 tick 수(각 tick 은 제한된 일 — UI 를 막지 않게).
const SEARCH_TICKS: usize = 64;

fn rgb(color: ghostty_vt::RgbColor) -> Rgb {
    Rgb::new(color.r, color.g, color.b)
}

impl Mirror {
    /// 기본 터미널 색으로(시험).
    #[cfg(test)]
    pub fn new() -> Option<Self> {
        Self::with_colors(&super::TerminalColors::default())
    }

    pub fn with_colors(colors: &super::TerminalColors) -> Option<Self> {
        Some(Self {
            terminal: mirror_terminal(INITIAL_COLS, INITIAL_ROWS, (0, 0), colors)?,
            render: RenderState::new().ok()?,
            rows: RowIterator::new().ok()?,
            cells: RowCells::new().ok()?,
            seq: 0,
            bells: 0,
            frame_failed: false,
            synced: false,
            encoder: None,
            mouse_encoder: None,
            prefill: None,
            search: None,
            needle: String::new(),
            cell_px: (0, 0),
            image_data: Default::default(),
            image_crops: Default::default(),
            animation_delay: None,
            selection_mark: None,
            colors: colors.clone(),
        })
    }

    /// 터미널 색이 바뀌었다: 지금 터미널에 넣고 다음 그리기가 새 프레임을 뜨게 한다.
    pub fn set_colors(&mut self, colors: &super::TerminalColors) {
        if self.colors == *colors {
            return;
        }
        self.colors = colors.clone();
        apply_colors(&mut self.terminal, colors);
        self.seq += 1;
    }

    /// 움직이는 그림의 다음 프레임 변경까지(ms). 없으면 재생 중인 그림이 없다.
    pub fn animation_delay(&self) -> Option<u64> {
        self.animation_delay
    }

    /*
     * 움직이는 kitty 그림 재생 (libghostty 패치 0008)
     *
     * 변경 전 정책 - (없음) 움직이는 그림은 처음 프레임에 멈춰 있었다(시계를 돌리는 곳이 없었다).
     * 변경 후 정책 - 미러가 재생 시계를 돌린다: 지금 시각까지 진행하고 프레임이 바뀌었으면(그림 세대가 오름) seq 를
     *   올려 다음 그리기가 새 프레임을 뜨게 한다. 런타임은 시계를 돌리지 않는다(폰엔 그림이 가지 않고, 원시 바이트
     *   스트림과 미러가 어긋나지 않게).
     * 변경 이유 - 터미널 그림 지원(움직이는 그림 포함).
     * 영향 범위 - 재생 중인 그림이 있는 미러만. 바뀌었으면 true.
     */
    pub fn advance_animation(&mut self) -> bool {
        let before = self.terminal.kitty_graphics_generation().unwrap_or(0);
        self.animation_delay = self.terminal.kitty_animation_tick(animation_clock_ms());
        let changed = self.terminal.kitty_graphics_generation().unwrap_or(0) != before;
        if changed {
            self.seq += 1;
        }
        changed
    }

    /// 페인이 잰 칸 픽셀. 바뀌면 지금 칸 수 그대로 픽셀 크기만 맞춘다(그림 배치 크기).
    pub fn set_cell_pixels(&mut self, width: u32, height: u32) {
        if self.cell_px == (width, height) || width == 0 || height == 0 {
            return;
        }
        self.cell_px = (width, height);
        if let (Ok(cols), Ok(rows)) = (self.terminal.cols(), self.terminal.rows()) {
            let _ = self.terminal.resize(cols, rows, width, height);
        }
        self.seq += 1;
    }

    /// 다음 sync 앞에 쓸 history 페이지(런타임 `terminal.history` recent·ansi·offset 0 의 `text`).
    /// `restore` 가 있으면 다시 채운 뒤 맨 아래에서 그만큼 올라간 자리로 돌아간다.
    pub fn set_prefill(&mut self, page: Vec<u8>, restore: Option<usize>) {
        self.prefill = Some((page, restore));
    }

    /// 스트림 사건 하나(PTY 순서).
    pub fn apply(&mut self, event: &StreamEvent) {
        match event {
            event @ (StreamEvent::Sync { cols, rows, vt }
            | StreamEvent::SyncKeepImages { cols, rows, vt }) => {
                /*
                 * 그림을 유지하는 재동기
                 *
                 * 변경 전 정책 - sync 는 늘 새 터미널을 만들어 kitty 그림이 모두 사라졌고, 런타임이 뒤이어 다시
                 *   보내는 그림 전송(수 MB)으로만 되살았다.
                 * 변경 후 정책 - `SyncKeepImages`(원격 Host 가 혼잡 뒤 다시 구독했고 그림 세대가 그대로)면 옛
                 *   터미널의 보이는 그림을 바꾸기 전에 다시 놓는 VT 로 뽑아 두었다가, sync 를 넣은 뒤 새 터미널에
                 *   그대로 놓는다. 보통 `Sync` 는 그대로.
                 * 변경 이유 - 재동기 때 그림을 네트워크로 다시 받지 않아 입력 에코가 늦지 않게("반응성").
                 * 영향 범위 - `rawResync` 를 알린 원격 Mac 연결의 재동기만.
                 */
                let keep_images = matches!(event, StreamEvent::SyncKeepImages { .. }).then(|| {
                    self.terminal
                        .kitty_replay_vt(LOCAL_IMAGE_REPLAY_BYTES)
                        .unwrap_or_default()
                });
                // 새로 만들 수 없으면(메모리) 옛 화면에 이어 넣지 않고 그대로 둔다.
                let Some(fresh) =
                    mirror_terminal((*cols).max(1), (*rows).max(1), self.cell_px, &self.colors)
                else {
                    return;
                };
                /* sync 뒤 선택 유지 (T4)
                 * 변경 전 정책: sync 로 터미널을 새로 만들면 선택이 사라졌다 — 선택한 채 휠로 맨 위에 닿아
                 *   history 를 다시 채우면 선택이 풀렸다.
                 * 변경 후 정책: 옛 터미널에 선택이 살아 있으면, 새 터미널에서 위로 늘어난 행 수만큼 끝점을 옮겨
                 *   같은 요청(범위·단어·줄)으로 다시 건다. 맨 아래 내용을 기준으로 맞춘다.
                 * 변경 이유: 지난 출력을 고르며 위로 올리는 동작에서 선택이 사라졌다(이월 항목).
                 * 영향 범위: 미러 선택만. 옛 터미널에서 이미 풀린 선택은 되살리지 않는다. */
                let carried = self
                    .selection_mark
                    .filter(|_| self.terminal.selection_text().is_some())
                    .map(|mark| (mark, self.terminal.total_rows().unwrap_or(0)));
                // 검색은 옛 터미널을 빌려 쓰니 터미널을 바꾸기 전에 놓고, 새 터미널에 다시 건다.
                self.search = None;
                self.terminal = fresh;
                self.selection_mark = None;
                let (cols, rows) = ((*cols).max(1), (*rows).max(1));
                let restore = match self.prefill.take() {
                    Some((page, restore)) => {
                        let older = older_than_sync(&page, cols, rows, vt);
                        self.terminal.write(&scrollback_bytes(&older, rows));
                        restore
                    }
                    None => None,
                };
                self.terminal.write(vt);
                for message in keep_images.into_iter().flatten() {
                    self.terminal.write(&message);
                }
                if let Some(back) = restore.filter(|back| *back > 0) {
                    self.terminal
                        .scroll_viewport_delta(-isize::try_from(back).unwrap_or(isize::MAX));
                }
                self.synced = true;
                if let Some((mark, old_total)) = carried {
                    let new_total = self.terminal.total_rows().unwrap_or(0);
                    let added = i64::try_from(new_total).unwrap_or(i64::MAX)
                        - i64::try_from(old_total).unwrap_or(i64::MAX);
                    self.apply_selection(mark.shifted(added));
                }
                if !self.needle.is_empty() {
                    let needle = std::mem::take(&mut self.needle);
                    self.set_search(&needle);
                }
            }
            StreamEvent::Output(bytes) => self.terminal.write(bytes),
            StreamEvent::Resize { cols, rows } => {
                let (cell_w, cell_h) = self.cell_px;
                let _ = self
                    .terminal
                    .resize((*cols).max(1), (*rows).max(1), cell_w, cell_h);
            }
        }
        self.bells = self
            .bells
            .saturating_add(u32::from(self.terminal.take_bell_count()));
        self.seq += 1;
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn synced(&self) -> bool {
        self.synced
    }

    /// 뷰포트 위치.
    pub fn scroll_position(&self) -> ScrollPosition {
        self.terminal
            .scrollbar()
            .map(|bar| ScrollPosition {
                total: bar.total,
                offset: bar.offset,
                len: bar.len,
            })
            .unwrap_or_default()
    }

    /// 뷰포트를 `delta` 행 옮긴다(− = 위로). 실제로 움직였으면 true(다시 그린다).
    pub fn scroll(&mut self, delta: isize) -> bool {
        let before = self.scroll_position();
        self.terminal.scroll_viewport_delta(delta);
        self.moved_since(before)
    }

    /// 맨 아래(라이브)로. 움직였으면 true.
    pub fn scroll_to_bottom(&mut self) -> bool {
        let before = self.scroll_position();
        if before.scrolled_up() == 0 {
            return false;
        }
        self.terminal.scroll_viewport_bottom();
        self.moved_since(before)
    }

    fn moved_since(&mut self, before: ScrollPosition) -> bool {
        let moved = self.scroll_position().offset != before.offset;
        if moved {
            self.seq += 1;
        }
        moved
    }

    /// 뷰포트 칸 → 화면 좌표(스크롤백 맨 위 행이 0). 선택 끝점을 이 좌표로 잡아 두면 스크롤해도 내용에 붙어 있다.
    pub fn screen_point(&self, column: u16, row: u16) -> (u16, u32) {
        let offset = self.scroll_position().offset;
        (
            column,
            (offset + usize::from(row)).min(u32::MAX as usize) as u32,
        )
    }

    /*
     * 선택 (현행 `GhosttyTerminalCore` 선택)
     *
     * 변경 전 정책 - 선택이 없었다.
     * 변경 후 정책 - 선택은 libghostty 가 든다(현행과 같음): 끌기 = 두 칸 사이, 더블 = 단어(단어 경계 패치
     *   0005), 트리플 = 줄. 끝점은 화면 좌표(스크롤백 포함 절대 행)로 잡아 스크롤해도 내용에서 밀리지 않는다
     *   (현행은 뷰포트 좌표라 자동 스크롤 때 시작점이 밀렸다 — 외부 계약이 아닌 결함이라 재현하지 않는다).
     *   바뀌면 다시 그린다. 그리기는 행마다 선택 범위로 바탕을 선택색으로.
     * 변경 이유 - 현행과 같은 선택·복사.
     * 영향 범위 - 미러의 선택 상태와 그리기만. 런타임·다른 기기에는 알리지 않는다.
     */
    pub fn select(&mut self, start: (u16, u32), end: (u16, u32)) {
        self.apply_selection(SelectionMark::Range(start, end));
    }

    pub fn select_word(&mut self, at: (u16, u32)) -> bool {
        self.apply_selection(SelectionMark::Word(at))
    }

    pub fn select_line(&mut self, at: (u16, u32)) -> bool {
        self.apply_selection(SelectionMark::Line(at))
    }

    /// 선택을 걸고 기억한다(sync 뒤 다시 걸 때 쓴다). 걸렸으면 true.
    fn apply_selection(&mut self, mark: SelectionMark) -> bool {
        let selected = match mark {
            SelectionMark::Range(start, end) => self.terminal.select_screen(start, end).is_ok(),
            SelectionMark::Word(at) => self.terminal.select_word_screen(at).unwrap_or(false),
            SelectionMark::Line(at) => self.terminal.select_line_screen(at).unwrap_or(false),
        };
        self.selection_mark = selected.then_some(mark);
        self.seq += 1;
        selected
    }

    pub fn clear_selection(&mut self) {
        self.selection_mark = None;
        if self.terminal.clear_selection().is_ok() {
            self.seq += 1;
        }
    }

    /// 선택한 글자(없으면 None — ⌘C 를 앱 메뉴로 넘긴다).
    pub fn selection_text(&self) -> Option<String> {
        self.terminal.selection_text()
    }

    /*
     * 터미널 검색
     *
     * 변경 전 정책 - 터미널 검색이 없었다(현행 Swift 도 없음).
     * 변경 후 정책 - libghostty 검색 엔진으로 미러 스크롤백 + 화면 전체에서 찾는다(영문 대소문자 무시, 나머지는
     *   바이트 그대로). 바늘이 바뀌면 처음부터, 같으면 이어서. 다음 = 더 오래된 쪽(위), 이전 = 더 새 쪽, 끝에서
     *   돌아간다. 고른 일치가 안 보이면 뷰포트를 그리로 옮긴다. sync 로 터미널이 새로 생기면 같은 바늘로 다시 건다.
     *   일은 한 걸음씩(제한된 tick) — 큰 스크롤백도 UI 를 막지 않는다.
     * 변경 이유 - 최대 기능 결정: 터미널 안에서 지난 출력을 찾는다.
     * 영향 범위 - 미러 검색 상태와 그리기(일치 칸 바탕)만. 런타임·다른 기기와 무관하다.
     */
    pub fn set_search(&mut self, needle: &str) {
        if needle == self.needle && (needle.is_empty() || self.search.is_some()) {
            return;
        }
        self.needle = needle.to_string();
        self.seq += 1;
        if needle.is_empty() {
            self.search = None;
            return;
        }
        if self.search.is_none() {
            self.search = Search::new(&mut self.terminal).ok();
        }
        if let Some(search) = self.search.as_mut() {
            let _ = search.set_needle(&mut self.terminal, needle);
        }
        self.search_step();
    }

    /// 검색 한 걸음(터미널 따라잡기 + 제한된 tick). 더 할 일이 남았으면 true.
    pub fn search_step(&mut self) -> bool {
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        let before = (search.total(), search.selected_index());
        let _ = search.feed(&mut self.terminal);
        let mut pending = true;
        for _ in 0..SEARCH_TICKS {
            match search.tick() {
                SearchStatus::Running => {}
                SearchStatus::FeedRequired => break,
                SearchStatus::Complete => {
                    pending = false;
                    break;
                }
            }
        }
        if (search.total(), search.selected_index()) != before {
            self.seq += 1;
        }
        pending
    }

    /// 다음(`older` = 위쪽)·이전 일치를 고르고 안 보이면 그리로 스크롤. 일치가 없으면 false.
    pub fn search_select(&mut self, older: bool) -> bool {
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        let found = search.select(&mut self.terminal, older).unwrap_or(false);
        // 스크롤했으면 뷰포트 일치 목록을 새로.
        let _ = search.feed(&mut self.terminal);
        self.seq += 1;
        found
    }

    /// (일치 수, 고른 일치의 순번 — 0 = 가장 새 것). 검색 중이 아니면 None.
    pub fn search_status(&self) -> Option<(usize, Option<usize>)> {
        let search = self.search.as_ref()?;
        Some((search.total(), search.selected_index()))
    }

    /// 스크롤백 + 화면 전체 글자(시험·검색 확인용).
    #[cfg(test)]
    pub fn all_text(&self) -> String {
        let total = self.terminal.total_rows().unwrap_or(0);
        let cols = self.terminal.cols().unwrap_or(1);
        if total == 0 {
            return String::new();
        }
        self.terminal
            .read_text_screen((0, 0), (cols - 1, total as u32 - 1), false)
            .unwrap_or_default()
    }

    /// 지난번 이후 울린 벨 수.
    pub fn take_bells(&mut self) -> u32 {
        std::mem::take(&mut self.bells)
    }

    /// 프로그램이 동기화 출력(DEC 2026)을 켜 두었는지 — 켜져 있는 동안의 화면은 다 그려지지 않은 중간 상태다.
    pub fn synchronized_output(&self) -> bool {
        self.terminal.mode_get(2026).unwrap_or(false)
    }

    /// [`Self::frame`] 이 렌더 실패로 빈 프레임을 냈으면 `None`(직전 화면을 그대로 두게).
    pub fn complete_frame(&mut self) -> Option<Frame> {
        self.frame_failed = false;
        let frame = self.frame();
        (!self.frame_failed).then_some(frame)
    }

    /// DEC 모드(번호 그대로): 괄호 붙여넣기(2004)·포커스 알림(1004).
    pub fn modes(&self) -> Modes {
        Modes {
            bracketed_paste: self.terminal.mode_get(2004).unwrap_or(false),
            focus_reporting: self.terminal.mode_get(1004).unwrap_or(false),
        }
    }

    /*
     * 붙여 넣기
     *
     * 변경 전 정책 - 붙여 넣기가 없었다.
     * 변경 후 정책 - 프로그램이 괄호 붙여넣기(DEC 2004)를 켰으면 ESC[200~ … ESC[201~ 로 감싸 보낸다.
     *   내용은 손대지 않는다(개행 정규화 없음 — 현행 Swift 와 같은 바이트, 2026-12-03 확정).
     * 변경 이유 - 여러 줄 붙여넣기가 명령으로 실행되는 것을 프로그램이 막을 수 있게(터미널 표준).
     * 영향 범위 - 붙여 넣기 바이트만.
     */
    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        if self.modes().bracketed_paste {
            let mut bytes = Vec::with_capacity(text.len() + 12);
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            bytes
        } else {
            text.as_bytes().to_vec()
        }
    }

    /// OSC52 로 클립보드에 쓴 것들(조회는 libghostty 가 답하지 않는다 — 읽기 금지).
    pub fn take_clipboard_writes(&mut self) -> Vec<Vec<u8>> {
        self.terminal.take_clipboard_writes()
    }

    /// 프로그램이 마우스 트래킹(X10·normal·button·any)을 켰나.
    pub fn mouse_tracking(&self) -> bool {
        self.terminal.mouse_tracking_enabled().unwrap_or(false)
    }

    /// 대체 화면(less·vim 등 전체 화면 프로그램)인가.
    pub fn alternate_screen(&self) -> bool {
        matches!(self.terminal.active_screen(), Ok(ActiveScreen::Alternate))
    }

    /// 화면 칸(x, y)의 OSC 8 링크.
    pub fn hyperlink_at(&self, x: u16, y: u16) -> Option<String> {
        self.terminal
            .viewport_hyperlink_uri(x, u32::from(y))
            .ok()
            .flatten()
    }

    /*
     * 마우스 인코딩
     *
     * 변경 전 정책 - 마우스 사건을 프로그램에 보고하지 않았다.
     * 변경 후 정책 - 사건마다 지금 터미널 모드(트래킹 종류·SGR 등 형식)로 인코더를 맞추고, 화면·칸 크기는
     *   그때의 페인 칸 치수(pt)로 준다. 트래킹이 꺼졌거나 인코더가 아무것도 안 내면 빈 바이트.
     * 변경 이유 - 현행 Swift 와 같은 보고. 칸 크기를 사건마다 주지 않으면 글꼴·크기가 바뀐 뒤 클릭이 다른
     *   칸으로 가는 결함이 있었다(현행 주석).
     * 영향 범위 - 마우스 입력 경로만. 미러의 화면 재생에는 영향이 없다.
     */
    pub fn encode_mouse(&mut self, input: &MouseInput, cell: (f32, f32)) -> Vec<u8> {
        if self.mouse_encoder.is_none() {
            self.mouse_encoder = MouseEncoder::new().ok();
        }
        let Some(encoder) = self.mouse_encoder.as_mut() else {
            return Vec::new();
        };
        let Ok(mut event) = MouseEvent::new() else {
            return Vec::new();
        };
        encoder.set_from_terminal(&self.terminal);
        let cell_width = cell.0.max(1.0) as u32;
        let cell_height = cell.1.max(1.0) as u32;
        let cols = u32::from(self.terminal.cols().unwrap_or(INITIAL_COLS));
        let rows = u32::from(self.terminal.rows().unwrap_or(INITIAL_ROWS));
        encoder.set_size(
            cols * cell_width,
            rows * cell_height,
            cell_width,
            cell_height,
        );
        event.set_action(input.action);
        match input.button {
            Some(button) => event.set_button(button),
            None => event.clear_button(),
        }
        event.set_mods(input.mods);
        event.set_position(input.x.max(0.0), input.y.max(0.0));
        encoder.encode(&event).unwrap_or_default()
    }

    /*
     * 키 인코딩
     *
     * 변경 전 정책 - 터미널에 키보드 입력을 보내지 않았다(화면만 그렸다).
     * 변경 후 정책 - 키마다 지금 터미널 상태로 인코더 옵션을 새로 맞추고(괄호 붙여넣기·응용 커서 모드 등),
     *   macOS Option 은 늘 Alt 로, Shift·CapsLock 은 터미널이 이미 소비한 수정키로 표시해 인코딩한다.
     *   인코더가 아무것도 못 냈고 Ctrl·Alt 가 없으면 글자를 그대로 쓴다(현행 Swift 와 같음).
     * 변경 이유 - 현행 앱과 같은 입력 동작. 단축키·입력소스와 무관하게 물리 키 이름으로 인코딩한다.
     * 영향 범위 - 입력 경로만. 미러의 화면 재생에는 영향이 없다.
     */
    pub fn encode_key(&mut self, input: &KeyInput) -> Vec<u8> {
        if self.encoder.is_none() {
            self.encoder = KeyEncoder::new().ok();
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return plain_text(input).unwrap_or_default().to_vec();
        };
        encoder.set_from_terminal(&self.terminal);
        encoder.set_macos_option_as_alt(true);
        let Ok(mut event) = KeyEvent::new() else {
            return plain_text(input).unwrap_or_default().to_vec();
        };
        event.set_action(input.action);
        event.set_key(input.key);
        event.set_mods(input.mods);
        event.set_consumed_mods(CONSUMED_MODS);
        if let Some(codepoint) = input.unshifted {
            event.set_unshifted_codepoint(codepoint);
        }
        event.set_utf8(&input.text);
        let encoded = encoder.encode(&event).unwrap_or_default();
        if encoded.is_empty()
            && let Some(plain) = plain_text(input)
        {
            return plain.to_vec();
        }
        encoded
    }

    /// 지금 화면 전체(Swift 정책: 바뀐 줄만 읽던 방식은 윗줄이 빈 줄로 그려지는 결함이 있어 늘 전체).
    pub fn frame(&mut self) -> Frame {
        // 검색 중이면 그리기 전에 따라잡는다(스크롤·출력 뒤 뷰포트 일치 목록 갱신 — seq 를 담기 전에).
        self.search_step();
        let mut frame = Frame {
            seq: self.seq,
            // 기본 글자는 프로그램이 OSC 10 으로 바꿨으면 그것, 아니면 터미널 색 설정. 바탕은 설정 그대로.
            foreground: self
                .terminal
                .effective_foreground_color()
                .ok()
                .flatten()
                .map_or(self.colors.foreground, rgb),
            background: self.colors.background,
            ..Frame::default()
        };
        if self.render.update(&self.terminal).is_err() {
            self.frame_failed = true;
            return frame;
        }
        frame.cols = self.render.cols().unwrap_or(0);
        frame.rows = self.render.rows().unwrap_or(0);
        frame.cursor = self.render.cursor().ok().and_then(|c| {
            let at = c.viewport?;
            Some(Cursor {
                x: at.x,
                y: at.y,
                shape: match c.visual_style {
                    CursorVisualStyle::Bar => CursorShape::Bar,
                    CursorVisualStyle::Block => CursorShape::Block,
                    CursorVisualStyle::Underline => CursorShape::Underline,
                    CursorVisualStyle::BlockHollow => CursorShape::Hollow,
                },
                visible: c.visible,
                blinking: c.blinking,
                wide_tail: at.wide_tail,
            })
        });
        let Ok(mut rows) = self.render.populate_row_iterator(&mut self.rows) else {
            self.frame_failed = true;
            return frame;
        };
        let mut bytes = Vec::new();
        let mut text = String::new();
        while rows.next() {
            let mut line = Line {
                selected: rows
                    .selection()
                    .ok()
                    .flatten()
                    .map(|range| (range.start_x, range.end_x)),
                ..Line::default()
            };
            if let Ok(mut cells) = rows.populate_cells(&mut self.cells) {
                while cells.next() {
                    if cells.is_default_blank().unwrap_or(false) {
                        line.push("", CellWidth::Narrow, Style::default());
                        continue;
                    }
                    let data = cells.basic_data().unwrap_or_default();
                    let style = Style {
                        fg: cells.fg_color().ok().flatten().map(rgb),
                        bg: cells.bg_color().ok().flatten().map(rgb),
                        bold: data.style.bold,
                        italic: data.style.italic,
                        faint: data.style.faint,
                        inverse: data.style.inverse,
                        invisible: data.style.invisible,
                        strikethrough: data.style.strikethrough,
                        overline: data.style.overline,
                        underline: data.style.underline,
                    };
                    let wide = match data.wide {
                        CellWide::Narrow => CellWidth::Narrow,
                        CellWide::Wide => CellWidth::Wide,
                        CellWide::SpacerTail => CellWidth::SpacerTail,
                        CellWide::SpacerHead => CellWidth::SpacerHead,
                    };
                    // 그림 자리표시 글자는 그리지 않는다 — 그림은 위에 따로 놓이고, 그림이 없으면 빈칸이다.
                    if cells.grapheme_text_into(&mut bytes, &mut text).is_err()
                        || text.chars().next().map(u32::from)
                            == Some(ghostty_vt::KITTY_UNICODE_PLACEHOLDER)
                    {
                        text.clear();
                    }
                    line.push(&text, wide, style);
                }
            }
            frame.lines.push(line);
        }
        self.mark_found(&mut frame);
        frame.images = self.visible_images();
        frame
    }

    /*
     * 보이는 kitty 그림
     *
     * 변경 전 정책 - (없음) 미러는 그림을 프레임에 싣지 않았다.
     * 변경 후 정책 - 화면에 보이는 배치(래퍼가 화면 밖을 거른다)를 z 순서로 싣는다. 원본 화소는 처음 보는
     *   지문일 때만 꺼내(필터) 지문별로 두고, 잘라 낸 BGRA 는 (지문, 영역)별로 둔다 — 매 프레임 복사하지 않는다.
     *   이번 프레임에 없는 지문은 캐시에서 지운다(메모리는 보이는 그림만큼). 원본이 PNG 그대로면(시험 전용 보존
     *   모드) 그리지 않는다.
     * 변경 이유 - 터미널 그림 지원. 움직이는 그림은 현재 프레임이 같은 이미지의 새 지문으로 온다.
     * 영향 범위 - 그림이 있는 터미널의 프레임만. 그림이 없으면 빠른 판정 하나로 끝난다.
     */
    fn visible_images(&mut self) -> Vec<super::frame::FrameImage> {
        use super::frame::{FrameImage, ImagePixels, PixelLayout, crop_to_bgra};
        use std::hash::{Hash, Hasher};
        if !self
            .terminal
            .kitty_graphics_may_have_placements()
            .unwrap_or(false)
        {
            self.image_data.clear();
            self.image_crops.clear();
            self.animation_delay = None;
            return Vec::new();
        }
        // 움직이는 그림은 지금 시각의 프레임으로(처음 재생도 여기서 시계가 걸린다).
        self.animation_delay = self.terminal.kitty_animation_tick(animation_clock_ms());
        let known = &self.image_data;
        let Ok(placements) = self
            .terminal
            .kitty_image_placements_with_data_filter(|d| !known.contains_key(&d.data_fingerprint))
        else {
            return Vec::new();
        };
        let mut seen_data = std::collections::HashSet::new();
        let mut seen_crops = std::collections::HashSet::new();
        let mut images = Vec::new();
        for placement in placements {
            let layout = match placement.format {
                ghostty_vt::KittyImageFormat::Rgb => PixelLayout::Rgb,
                ghostty_vt::KittyImageFormat::Rgba => PixelLayout::Rgba,
                ghostty_vt::KittyImageFormat::Png => continue,
            };
            let fingerprint = placement.data_fingerprint;
            if !placement.data.is_empty() {
                self.image_data
                    .insert(fingerprint, std::sync::Arc::new(placement.data));
            }
            let Some(data) = self.image_data.get(&fingerprint).cloned() else {
                continue;
            };
            seen_data.insert(fingerprint);
            let render = placement.render;
            let source = (
                render.source_x,
                render.source_y,
                render.source_width,
                render.source_height,
            );
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (
                fingerprint,
                source,
                placement.image_width,
                placement.image_height,
            )
                .hash(&mut hasher);
            let key = hasher.finish();
            let pixels = match self.image_crops.get(&key) {
                Some(pixels) => pixels.clone(),
                None => {
                    let Some(bgra) = crop_to_bgra(
                        &data,
                        layout,
                        placement.image_width,
                        placement.image_height,
                        source,
                    ) else {
                        continue;
                    };
                    let width = source.2.min(placement.image_width.saturating_sub(source.0));
                    let height = source
                        .3
                        .min(placement.image_height.saturating_sub(source.1));
                    let pixels = std::sync::Arc::new(ImagePixels {
                        key,
                        width,
                        height,
                        bgra,
                    });
                    self.image_crops.insert(key, pixels.clone());
                    pixels
                }
            };
            seen_crops.insert(key);
            images.push(FrameImage {
                pixels,
                column: render.viewport_col,
                row: render.viewport_row,
                x_offset: placement.x_offset,
                y_offset: placement.y_offset,
                width_px: render.pixel_width,
                height_px: render.pixel_height,
                z: placement.z,
            });
        }
        self.image_data.retain(|fp, _| seen_data.contains(fp));
        self.image_crops.retain(|key, _| seen_crops.contains(key));
        images
    }

    /// 뷰포트 행마다 검색 일치 칸(화면 좌표 → 뷰포트 행, 여러 줄 일치는 줄마다 나눈다).
    fn mark_found(&self, frame: &mut Frame) {
        let Some(search) = &self.search else {
            return;
        };
        let offset = self.scroll_position().offset;
        let last_column = frame.cols.saturating_sub(1);
        let current = search.selected_match(&self.terminal);
        let matches = search.viewport_matches(&self.terminal);
        for found in &matches {
            let is_current = current == Some(*found);
            for y in found.start.1..=found.end.1 {
                let Some(row) = (y as usize)
                    .checked_sub(offset)
                    .and_then(|row| frame.lines.get_mut(row))
                else {
                    continue;
                };
                let start = if y == found.start.1 { found.start.0 } else { 0 };
                let end = if y == found.end.1 {
                    found.end.0
                } else {
                    last_column
                };
                row.found.push((start, end, is_current));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::terminal::frame::{DEFAULT_BACKGROUND, DEFAULT_FOREGROUND};

    fn sync(cols: u16, rows: u16, vt: &[u8]) -> StreamEvent {
        StreamEvent::Sync {
            cols,
            rows,
            vt: vt.to_vec(),
        }
    }

    fn row_text(frame: &Frame, y: usize) -> String {
        let line = &frame.lines[y];
        line.cells
            .iter()
            .map(|c| {
                let t = line.text_of(c);
                if t.is_empty() && !c.wide.is_spacer() {
                    " "
                } else {
                    t
                }
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn sync_replays_the_screen_and_output_follows() {
        let mut mirror = Mirror::new().unwrap();
        assert!(!mirror.synced());
        mirror.apply(&sync(20, 4, b"hello\r\nworld"));
        mirror.apply(&StreamEvent::Output(b"!".to_vec()));
        let frame = mirror.frame();
        assert!(mirror.synced());
        assert_eq!((frame.cols, frame.rows), (20, 4));
        assert_eq!(frame.lines.len(), 4);
        assert_eq!(row_text(&frame, 0), "hello");
        assert_eq!(row_text(&frame, 1), "world!");
        assert_eq!(frame.lines[0].cells.len(), 20);
        let cursor = frame.cursor.unwrap();
        assert_eq!((cursor.x, cursor.y), (6, 1));
        assert!(cursor.visible);
        assert_eq!(frame.seq, 2);
        assert_eq!(frame.background, DEFAULT_BACKGROUND);
        assert_eq!(frame.foreground, DEFAULT_FOREGROUND);
    }

    #[test]
    fn a_second_sync_starts_from_a_clean_screen() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b"old text"));
        mirror.apply(&sync(12, 3, b"new"));
        let frame = mirror.frame();
        assert_eq!((frame.cols, frame.rows), (12, 3));
        assert_eq!(row_text(&frame, 0), "new");
    }

    #[test]
    fn resize_changes_the_grid() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b"ab"));
        mirror.apply(&StreamEvent::Resize { cols: 30, rows: 5 });
        let frame = mirror.frame();
        assert_eq!((frame.cols, frame.rows), (30, 5));
        assert_eq!(row_text(&frame, 0), "ab");
    }

    #[test]
    fn colours_styles_and_wide_cells_reach_the_frame() {
        let mut mirror = Mirror::new().unwrap();
        // 빨강 글자(팔레트 1), 초록 바탕(RGB), 굵게·밑줄, 그리고 한글 두 칸.
        mirror.apply(&sync(
            20,
            2,
            b"\x1b[31mR\x1b[0m\x1b[48;2;0;128;0mG\x1b[0m\x1b[1;4mB\x1b[0m\xed\x95\x9c\x1b[7mI\x1b[0m",
        ));
        let frame = mirror.frame();
        let line = &frame.lines[0];
        // 팔레트 색은 libghostty 기본 팔레트로 풀린다(현행도 팔레트를 따로 주지 않는다).
        assert_eq!(
            line.cells[0].style.fg,
            Some(rgb(ghostty_vt::default_palette()[1]))
        );
        assert_eq!(line.cells[0].style.bg, None);
        assert_eq!(line.cells[1].style.bg, Some(Rgb::new(0, 128, 0)));
        assert_eq!(line.cells[1].style.fg, None);
        assert!(line.cells[2].style.bold);
        assert_eq!(line.cells[2].style.underline, 1);
        assert_eq!(line.cells[3].wide, CellWidth::Wide);
        assert_eq!(line.text_of(&line.cells[3]), "한");
        assert_eq!(line.cells[4].wide, CellWidth::SpacerTail);
        assert!(line.cells[5].style.inverse);
        assert_eq!(line.text_of(&line.cells[5]), "I");
        // 쓰지 않은 칸은 빈 칸.
        assert_eq!(line.text_of(&line.cells[6]), "");
        assert_eq!(line.cells[6].style, Style::default());
    }

    #[test]
    fn bells_are_counted_once() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b""));
        mirror.apply(&StreamEvent::Output(b"\x07a\x07".to_vec()));
        assert_eq!(mirror.take_bells(), 2);
        assert_eq!(mirror.take_bells(), 0);
    }

    #[test]
    fn keys_encode_like_a_real_terminal() {
        use super::super::keys;
        use gpui::Modifiers;
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b""));
        let encode = |mirror: &mut Mirror, key: &str, text: Option<&str>, mods: &Modifiers| {
            mirror.encode_key(&keys::input(key, text, mods, false).unwrap())
        };
        // 글자·Enter·Backspace·Ctrl+C·방향키(보통 커서 모드)·한글 글자.
        assert_eq!(
            encode(&mut mirror, "a", Some("a"), &Modifiers::default()),
            b"a"
        );
        assert_eq!(
            encode(&mut mirror, "enter", None, &Modifiers::default()),
            b"\r"
        );
        assert_eq!(
            encode(&mut mirror, "backspace", None, &Modifiers::default()),
            b"\x7f"
        );
        assert_eq!(encode(&mut mirror, "c", Some("c"), &ctrl), b"\x03");
        assert_eq!(
            encode(&mut mirror, "up", None, &Modifiers::default()),
            b"\x1b[A"
        );
        assert_eq!(
            encode(&mut mirror, "d", Some("ㅇ"), &Modifiers::default()),
            "ㅇ".as_bytes()
        );
        // Option 은 Meta(ESC 접두): Option+B 는 단어 뒤로(`1b 62`). Tab·Shift+Tab·Escape·Space.
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(encode(&mut mirror, "b", Some("b"), &alt), b"\x1bb");
        assert_eq!(
            encode(&mut mirror, "tab", None, &Modifiers::default()),
            b"\t"
        );
        assert_eq!(encode(&mut mirror, "tab", None, &shift), b"\x1b[Z");
        assert_eq!(
            encode(&mut mirror, "escape", None, &Modifiers::default()),
            b"\x1b"
        );
        assert_eq!(
            encode(&mut mirror, "space", Some(" "), &Modifiers::default()),
            b" "
        );
        // gpui 는 Enter·Tab 에 제어 글자("\n"·"\t")를 붙여 준다 — 그래도 같은 바이트이고 수정키가 산다.
        assert_eq!(
            encode(&mut mirror, "enter", Some("\n"), &Modifiers::default()),
            b"\r"
        );
        assert_eq!(encode(&mut mirror, "tab", Some("\t"), &shift), b"\x1b[Z");
        // 응용 커서 모드로 바뀌면 방향키가 달라진다(인코더 옵션을 키마다 새로 맞추기 때문).
        mirror.apply(&StreamEvent::Output(b"\x1b[?1h".to_vec()));
        assert_eq!(
            encode(&mut mirror, "up", None, &Modifiers::default()),
            b"\x1bOA"
        );
        // 프로그램이 kitty 키보드 모드를 켜면 ⇧Enter 가 Enter 와 구별된다(TUI 입력창의 줄바꿈).
        mirror.apply(&StreamEvent::Output(b"\x1b[>1u".to_vec()));
        assert_eq!(
            encode(&mut mirror, "enter", Some("\n"), &shift),
            b"\x1b[13;2u"
        );
        // 그 모드에서도 Ctrl+글자는 Ctrl 이 살아 있어야 한다 — 글자만 가면 TUI 가 Ctrl+C 를 'c' 로 받는다
        // (사용자 보고 2026-12-12: xita 의 Ctrl+C 두 번 종료가 안 됨). 일반 글자는 그대로 글자.
        assert_eq!(encode(&mut mirror, "c", Some("c"), &ctrl), b"\x1b[99;5u");
        assert_eq!(
            encode(&mut mirror, "a", Some("a"), &Modifiers::default()),
            b"a"
        );
    }

    fn viewport_rows(mirror: &mut Mirror) -> Vec<String> {
        mirror
            .frame()
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_string())
            .collect()
    }

    #[test]
    fn history_page_becomes_the_scrollback_above_the_synced_screen() {
        // 페이지 아래 3줄(s1..s3)은 그때의 화면이라 버린다.
        let page = b"\x1b[0mh1\x1b[0m\n\x1b[0m\x1b[31mh2\x1b[0m\nh3\nh4\nh5\ns1\ns2\ns3\n";
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page.to_vec(), None);
        mirror.apply(&sync(10, 3, b"S1\r\nS2\r\nS3"));
        let lines: Vec<String> = mirror
            .all_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(lines, ["h1", "h2", "h3", "h4", "h5", "S1", "S2", "S3"]);
        let position = mirror.scroll_position();
        assert_eq!(
            (position.total, position.len, position.scrolled_up()),
            (8, 3, 0)
        );
        assert_eq!(viewport_rows(&mut mirror), ["S1", "S2", "S3"]);
        // 줄마다 스타일을 되돌린다: h2 의 빨강이 h3 으로 새지 않는다.
        mirror.scroll(-8);
        let frame = mirror.frame();
        assert!(frame.lines[1].cells[0].style.fg.is_some(), "h2 빨강");
        assert!(frame.lines[2].cells[0].style.fg.is_none(), "h3 기본색");
        // 페이지는 한 번만 쓴다(다음 sync 는 화면만).
        mirror.apply(&sync(10, 3, b"T"));
        assert_eq!(mirror.scroll_position().total, 3);
    }

    #[test]
    fn rows_the_sync_already_carries_are_cut_from_the_history_page() {
        // 런타임 sync 는 최근 스크롤백(h4·h5)과 화면을 싣는다 — 페이지에서 그 앞(h1..h3)만 남긴다.
        let page = b"h1\nh2\nh3\nh4\nh5\nS1\nS2\nS3\n";
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page.to_vec(), None);
        mirror.apply(&sync(10, 3, b"h4\r\nh5\r\nS1\r\nS2\r\nS3"));
        let lines: Vec<String> = mirror
            .all_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(lines, ["h1", "h2", "h3", "h4", "h5", "S1", "S2", "S3"]);
        // 요청과 sync 사이에 출력이 끼어(S4) sync 가 한 줄 더 내려가 있어도 겹치지 않는다.
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page.to_vec(), None);
        mirror.apply(&sync(10, 3, b"h4\r\nh5\r\nS1\r\nS2\r\nS3\r\nS4"));
        let lines: Vec<String> = mirror
            .all_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(
            lines,
            ["h1", "h2", "h3", "h4", "h5", "S1", "S2", "S3", "S4"]
        );
    }

    #[test]
    fn ansi_rows_compare_by_their_text() {
        assert_eq!(plain_row(b"\x1b[0m\x1b[1;31mred\x1b[0m  "), "red");
        assert_eq!(
            plain_row(b"\x1b]8;;https://x\x07link\x1b]8;;\x1b\\ok"),
            "linkok"
        );
        assert_eq!(plain_row(b"a\rb"), "ab");
    }

    #[test]
    fn a_short_history_page_still_lands_entirely_in_the_scrollback() {
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(b"only\na\nb\nc\nd\ne\n".to_vec(), None);
        mirror.apply(&sync(10, 5, b"S1"));
        let lines: Vec<String> = mirror
            .all_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(lines.first().map(String::as_str), Some("only"));
        assert_eq!(lines.get(1).map(String::as_str), Some("S1"));
        assert_eq!(mirror.scroll_position().total, 6);
        // 화면보다 짧은(화면 줄뿐인) 페이지는 아무것도 채우지 않는다.
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(b"a\nb\n".to_vec(), None);
        mirror.apply(&sync(10, 5, b"S"));
        assert_eq!(mirror.scroll_position().total, 5);
    }

    #[test]
    fn scrolling_holds_its_place_while_output_arrives_and_returns_to_the_bottom() {
        let page: Vec<u8> = (1..=20)
            .map(|n| format!("h{n}\n"))
            .chain(["x\n".into(), "y\n".into(), "z\n".into()])
            .collect::<String>()
            .into_bytes();
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page.clone(), None);
        mirror.apply(&sync(10, 3, b"S1\r\nS2\r\nS3"));
        let seq = mirror.seq();
        assert!(mirror.scroll(-2));
        assert!(mirror.seq() > seq, "움직이면 다시 그린다");
        assert_eq!(viewport_rows(&mut mirror), ["h19", "h20", "S1"]);
        assert!(!mirror.scroll(0), "그대로면 false");
        // 위로 올려 둔 동안 출력이 와도 보던 줄은 그대로.
        mirror.apply(&StreamEvent::Output(b"\r\nnew".to_vec()));
        assert_eq!(viewport_rows(&mut mirror)[0], "h19");
        // 맨 위까지 올라가면 at_top.
        mirror.scroll(-1000);
        assert!(mirror.scroll_position().at_top());
        assert!(mirror.scroll_to_bottom());
        assert_eq!(mirror.scroll_position().scrolled_up(), 0);
        assert!(!mirror.scroll_to_bottom(), "이미 맨 아래");
        // 다시 채우면 맨 아래에서 같은 거리로 돌아온다.
        mirror.set_prefill(page, Some(4));
        mirror.apply(&sync(10, 3, b"S1\r\nS2\r\nS3"));
        assert_eq!(mirror.scroll_position().scrolled_up(), 4);
        let before = mirror.scroll_position();
        let moved = mirror.scroll_to_bottom();
        assert!(
            moved,
            "before {before:?} after {:?}",
            mirror.scroll_position()
        );
    }

    #[test]
    fn word_line_and_drag_selections_copy_their_text() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(20, 3, b"hello world\r\nsecond line"));
        assert_eq!(mirror.selection_text(), None);
        let at = mirror.screen_point(7, 0);
        assert!(mirror.select_word(at));
        assert_eq!(mirror.selection_text().as_deref(), Some("world"));
        assert!(mirror.select_line(mirror.screen_point(2, 1)));
        assert_eq!(mirror.selection_text().as_deref(), Some("second line"));
        let (start, end) = (mirror.screen_point(6, 0), mirror.screen_point(5, 1));
        mirror.select(start, end);
        assert_eq!(mirror.selection_text().as_deref(), Some("world\nsecond"));
        // 그리기: 행마다 선택 범위, 그 칸 바탕은 선택색(빈 칸까지).
        let frame = mirror.frame();
        assert_eq!(frame.lines[0].selected, Some((6, 19)));
        assert_eq!(frame.lines[1].selected, Some((0, 5)));
        assert_eq!(frame.lines[2].selected, None);
        let spans = frame.backgrounds(&frame.lines[0]);
        assert_eq!(
            (spans[0].start, spans[0].end, spans[0].color),
            (
                6,
                20,
                crate::workspace::terminal::frame::SELECTION_BACKGROUND
            )
        );
        mirror.clear_selection();
        assert_eq!(mirror.selection_text(), None);
        assert_eq!(mirror.frame().lines[0].selected, None);
    }

    #[test]
    fn a_selection_stays_on_its_content_while_the_viewport_scrolls() {
        let page: Vec<u8> = (1..=10)
            .map(|n| format!("row{n}\n"))
            .chain(["a\n".into(), "b\n".into(), "c\n".into()])
            .collect::<String>()
            .into_bytes();
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page, None);
        mirror.apply(&sync(10, 3, b"S1\r\nS2\r\nS3"));
        // 맨 아래 화면 첫 줄(S1)을 고른 뒤 2행 올려도 선택은 S1 에 남는다(뷰포트에선 셋째 줄).
        let at = mirror.screen_point(0, 0);
        let end = mirror.screen_point(1, 0);
        mirror.select(at, end);
        assert!(mirror.scroll(-2));
        let frame = mirror.frame();
        assert_eq!(frame.lines[2].text.trim_end(), "S1");
        assert_eq!(frame.lines[2].selected, Some((0, 1)));
        assert_eq!(frame.lines[0].selected, None);
        assert_eq!(mirror.selection_text().as_deref(), Some("S1"));
    }

    #[test]
    fn search_marks_matches_scrolls_to_older_ones_and_survives_a_new_sync() {
        let page: Vec<u8> = (1..=10)
            .map(|n| {
                if n == 2 {
                    "old Needle\n".to_string()
                } else {
                    format!("row{n}\n")
                }
            })
            .chain(["a\n".into(), "b\n".into(), "c\n".into()])
            .collect::<String>()
            .into_bytes();
        let mut mirror = Mirror::new().unwrap();
        mirror.set_prefill(page.clone(), None);
        mirror.apply(&sync(20, 3, b"x needle y\r\nS2\r\nS3"));
        assert_eq!(mirror.search_status(), None);
        mirror.set_search("needle");
        while mirror.search_step() {}
        assert_eq!(mirror.search_status(), Some((2, None)));
        // 화면의 일치는 그 칸들에 표시(아직 고른 일치 없음).
        let frame = mirror.frame();
        assert_eq!(frame.lines[0].found, vec![(2, 7, false)]);
        assert_eq!(
            frame.backgrounds(&frame.lines[0])[0].color,
            crate::workspace::terminal::frame::FOUND_BACKGROUND
        );
        // 다음 = 가장 새 것(화면), 한 번 더 = 스크롤백의 더 오래된 것으로 스크롤.
        assert!(mirror.search_select(true));
        assert_eq!(mirror.frame().lines[0].found, vec![(2, 7, true)]);
        assert!(mirror.search_select(true));
        assert_eq!(mirror.search_status(), Some((2, Some(1))));
        assert!(
            mirror.scroll_position().scrolled_up() > 0,
            "올라가서 보여 준다"
        );
        let frame = mirror.frame();
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.starts_with("old Needle"))
            .expect("old match visible");
        assert_eq!(frame.lines[row].found, vec![(4, 9, true)]);
        // 다시 채우기(새 sync)로 터미널이 새로 생겨도 같은 바늘로 다시 찾는다.
        mirror.set_prefill(page, None);
        mirror.apply(&sync(20, 3, b"x needle y\r\nS2\r\nS3"));
        while mirror.search_step() {}
        assert_eq!(mirror.search_status().map(|s| s.0), Some(2));
        // 끝내면 표시가 사라진다.
        mirror.set_search("");
        assert_eq!(mirror.search_status(), None);
        mirror.scroll_to_bottom();
        assert!(mirror.frame().lines[0].found.is_empty());
    }

    #[test]
    fn committed_text_is_sent_as_its_own_bytes() {
        // IME 확정 글자(현행 `sendText`): 키 이름 없이 글자만 — 그 글자 바이트 그대로.
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b""));
        for text in ["a", " ", "한", "한글"] {
            let input = KeyInput {
                key: ghostty_vt::ffi::GhosttyKey_GHOSTTY_KEY_UNIDENTIFIED,
                mods: 0,
                text: text.to_string(),
                unshifted: None,
                action: ghostty_vt::ffi::GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS,
            };
            assert_eq!(mirror.encode_key(&input), text.as_bytes(), "{text}");
        }
    }

    #[test]
    fn paste_is_framed_only_when_the_program_asked() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b""));
        assert_eq!(mirror.encode_paste("ls\nrm -rf x\n"), b"ls\nrm -rf x\n");
        mirror.apply(&StreamEvent::Output(b"\x1b[?2004h".to_vec()));
        assert_eq!(
            mirror.encode_paste("ls\n"),
            b"\x1b[200~ls\n\x1b[201~",
            "bracketed paste"
        );
        assert!(mirror.modes().bracketed_paste);
        mirror.apply(&StreamEvent::Output(b"\x1b[?2004l\x1b[?1004h".to_vec()));
        assert_eq!(mirror.encode_paste("ls\n"), b"ls\n");
        assert!(mirror.modes().focus_reporting);
    }

    fn click(
        action: ghostty_vt::ffi::GhosttyMouseAction,
        button: u32,
        x: f32,
        y: f32,
    ) -> MouseInput {
        MouseInput {
            action,
            button: Some(button as ghostty_vt::ffi::GhosttyMouseButton),
            mods: 0,
            x,
            y,
        }
    }

    #[test]
    fn mouse_reports_follow_the_tracking_mode_and_format() {
        use ghostty_vt::ffi::{
            GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS as PRESS,
            GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_RELEASE as RELEASE,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FOUR as FOUR,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT as LEFT,
        };
        let cell = (8.0, 16.0);
        // 4번째 칸·3번째 줄 안쪽(0부터 3, 2) → 보고는 1부터 4;3.
        let (x, y) = (8.0 * 3.0 + 1.0, 16.0 * 2.0 + 1.0);
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(20, 5, b""));
        assert!(!mirror.mouse_tracking());
        assert!(
            mirror
                .encode_mouse(&click(PRESS, LEFT as u32, x, y), cell)
                .is_empty(),
            "트래킹이 꺼져 있으면 아무것도"
        );
        // X10 형식(normal 트래킹): ESC [ M, 버튼+32, 칸+32(1부터).
        mirror.apply(&StreamEvent::Output(b"\x1b[?1000h".to_vec()));
        assert!(mirror.mouse_tracking());
        assert_eq!(
            mirror.encode_mouse(&click(PRESS, LEFT as u32, x, y), cell),
            b"\x1b[M $#"
        );
        // SGR 형식: 누름 M, 놓기 m, 휠 위 = 64.
        mirror.apply(&StreamEvent::Output(b"\x1b[?1006h".to_vec()));
        assert_eq!(
            mirror.encode_mouse(&click(PRESS, LEFT as u32, x, y), cell),
            b"\x1b[<0;4;3M"
        );
        assert_eq!(
            mirror.encode_mouse(&click(RELEASE, LEFT as u32, x, y), cell),
            b"\x1b[<0;4;3m"
        );
        assert_eq!(
            mirror.encode_mouse(&click(PRESS, FOUR as u32, 0.0, 0.0), cell),
            b"\x1b[<64;1;1M"
        );
        // 칸 치수를 사건마다 반영(글꼴이 커지면 같은 pt 가 앞 칸).
        assert_eq!(
            mirror.encode_mouse(&click(PRESS, LEFT as u32, x, y), (16.0, 32.0)),
            b"\x1b[<0;2;2M"
        );
        mirror.apply(&StreamEvent::Output(b"\x1b[?1000l".to_vec()));
        assert!(!mirror.mouse_tracking());
    }

    #[test]
    fn alternate_screen_and_links_are_read_from_the_mirror() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(20, 3, b""));
        assert!(!mirror.alternate_screen());
        mirror.apply(&StreamEvent::Output(
            b"ab\x1b]8;;https://example.com/x\x1b\\link\x1b]8;;\x1b\\".to_vec(),
        ));
        assert_eq!(mirror.hyperlink_at(0, 0), None);
        assert_eq!(
            mirror.hyperlink_at(3, 0).as_deref(),
            Some("https://example.com/x")
        );
        mirror.apply(&StreamEvent::Output(b"\x1b[?1049h".to_vec()));
        assert!(mirror.alternate_screen());
        mirror.apply(&StreamEvent::Output(b"\x1b[?1049l".to_vec()));
        assert!(!mirror.alternate_screen());
    }

    #[test]
    fn osc52_writes_reach_the_clipboard_and_reads_never_come_back() {
        let mut mirror = Mirror::new().unwrap();
        mirror.apply(&sync(10, 2, b""));
        // 쓰기: base64("abc") = YWJj. 읽기 조회(?)는 아무것도 오지 않는다.
        mirror.apply(&StreamEvent::Output(
            b"\x1b]52;c;YWJj\x07\x1b]52;c;?\x07".to_vec(),
        ));
        assert_eq!(mirror.take_clipboard_writes(), vec![b"abc".to_vec()]);
        assert!(mirror.take_clipboard_writes().is_empty());
    }

    #[test]
    fn cursor_style_and_visibility_follow_the_program() {
        let mut mirror = Mirror::new().unwrap();
        // DECSCUSR 6 = 깜빡이지 않는 bar, DECTCEM 끄기.
        mirror.apply(&sync(10, 2, b"\x1b[6 q"));
        let cursor = mirror.frame().cursor.unwrap();
        assert_eq!(cursor.shape, CursorShape::Bar);
        assert!(!cursor.blinking);
        mirror.apply(&StreamEvent::Output(b"\x1b[?25l".to_vec()));
        assert!(!mirror.frame().cursor.unwrap().visible);
    }

    /// 움직이는 kitty 그림(패치 0008): 재생 중이면 다음 변경까지의 지연이 있고, 시간이
    /// 지나 진행하면 seq 가 오르고 프레임의 화소가 다음 프레임으로 바뀐다.
    #[test]
    fn running_kitty_animation_advances_the_frame() {
        let mut mirror = Mirror::new().unwrap();
        mirror.set_cell_pixels(8, 16);
        mirror.apply(&sync(10, 5, b""));
        mirror.apply(&StreamEvent::Output(
            b"\x1b_Ga=T,f=32,t=d,i=9,s=1,v=1,c=1,r=1,q=2;/wAA/w==\x1b\\\
              \x1b_Ga=f,i=9,f=32,s=1,v=1,z=20,q=2;AP8A/w==\x1b\\\
              \x1b_Ga=a,i=9,r=1,z=20,q=2\x1b\\\
              \x1b_Ga=a,i=9,s=3,v=1,q=2\x1b\\"
                .to_vec(),
        ));
        let first = mirror.frame();
        assert_eq!(first.images[0].pixels.bgra, [0, 0, 255, 255], "red first");
        assert!(mirror.animation_delay().is_some(), "running");
        let mut green = false;
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            let seq = mirror.seq();
            if mirror.advance_animation() {
                assert!(mirror.seq() > seq);
                if mirror.frame().images[0].pixels.bgra == [0, 255, 0, 255] {
                    green = true;
                    break;
                }
            }
        }
        assert!(green, "animation never reached the green frame");
    }

    /// kitty 그림: 스트림으로 온 직접 전송 그림이 프레임에 실린다 — 커서 칸 자리,
    /// 칸 픽셀 × 차지 칸 수 크기, BGRA 화소. 지우면 사라지고, sync 로 새로 만든 미러도 칸 픽셀을 지킨다.
    #[test]
    fn kitty_images_ride_on_the_frame() {
        let mut mirror = Mirror::new().unwrap();
        mirror.set_cell_pixels(8, 16);
        mirror.apply(&sync(10, 5, b""));
        // 2×1 RGBA(빨강, 초록)를 3열 2행에 2칸×1행으로.
        mirror.apply(&StreamEvent::Output(
            b"\x1b[2;3H\x1b_Ga=T,f=32,t=d,i=5,s=2,v=1,c=2,r=1;/wAA/wD/AP8=\x1b\\".to_vec(),
        ));
        let frame = mirror.frame();
        assert_eq!(frame.images.len(), 1, "{:?}", frame.images);
        let image = &frame.images[0];
        assert_eq!((image.column, image.row), (2, 1));
        assert_eq!((image.width_px, image.height_px), (16, 16));
        assert_eq!((image.pixels.width, image.pixels.height), (2, 1));
        assert_eq!(image.pixels.bgra, [0, 0, 255, 255, 0, 255, 0, 255]);
        // 같은 그림을 다시 그려도 캐시된 화소를 그대로 쓴다.
        let again = mirror.frame();
        assert!(std::sync::Arc::ptr_eq(
            &again.images[0].pixels,
            &frame.images[0].pixels
        ));
        mirror.apply(&StreamEvent::Output(b"\x1b_Ga=d,d=A\x1b\\".to_vec()));
        assert!(mirror.frame().images.is_empty());

        mirror.apply(&sync(10, 5, b""));
        mirror.apply(&StreamEvent::Output(
            b"\x1b_Ga=T,f=32,t=d,i=6,s=2,v=1,c=1,r=2;/wAA/wD/AP8=\x1b\\".to_vec(),
        ));
        let frame = mirror.frame();
        assert_eq!(
            (frame.images[0].width_px, frame.images[0].height_px),
            (8, 32)
        );
    }

    /// 그림 유지 재동기: 그림 없이 온 sync 뒤에도 미러가 가진 그림이 같은 자리에
    /// 남는다. 보통 sync 는 전처럼 그림을 비운다.
    #[test]
    fn a_sync_that_keeps_images_re_places_the_mirror_images() {
        let mut mirror = Mirror::new().unwrap();
        mirror.set_cell_pixels(8, 16);
        mirror.apply(&sync(10, 5, b""));
        mirror.apply(&StreamEvent::Output(
            b"\x1b[2;3H\x1b_Ga=T,f=32,t=d,i=5,s=2,v=1,c=2,r=1;/wAA/wD/AP8=\x1b\\".to_vec(),
        ));
        assert_eq!(mirror.frame().images.len(), 1);

        mirror.apply(&StreamEvent::SyncKeepImages {
            cols: 10,
            rows: 5,
            vt: b"after".to_vec(),
        });
        let frame = mirror.frame();
        assert_eq!(frame.images.len(), 1, "the image survives the resync");
        assert_eq!((frame.images[0].column, frame.images[0].row), (2, 1));
        assert_eq!(
            frame.images[0].pixels.bgra,
            [0, 0, 255, 255, 0, 255, 0, 255]
        );

        mirror.apply(&sync(10, 5, b""));
        assert!(
            mirror.frame().images.is_empty(),
            "a plain sync still starts clean"
        );
    }
}
