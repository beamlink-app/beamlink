//! 한 줄 텍스트 입력(U6i). 로그 필터·설정 포트/최대 로그 수가 쓴다.
//!
//! gpui 0.2.2 에는 기본 텍스트 필드가 없어 `EntityInputHandler` 로 직접 만든다. 구조는 gpui
//! `examples/input.rs` 를 따르되, 한글 IME 조합에서 문제가 되는 곳을 고쳤다.
//!
//! - 조합(marked) 중 키는 gpui 가 IME 에 먼저 보낸다(platform/mac/window.rs `is_composing`).
//!   그래서 Backspace·화살표가 조합을 깨지 않고, 여기 action 은 IME 가 넘긴 뒤에만 온다.
//! - `replace_and_mark_text_in_range` 의 새 선택 범위는 교체 시작점 기준이다(예제는 끝점을 더해
//!   조합 범위가 비어 있지 않을 때 커서가 어긋난다).
//! - 포커스를 잃거나 필드 안을 클릭하면 조합 글자를 그대로 확정하고, IME 쪽 조합은
//!   `discardMarkedText` 로 비운다 — 비우지 않으면 다음 입력 때 같은 글자가 한 번 더 들어간다.
//!   이 호출은 IME 가 `unmark_text` 로 되돌아 들어올 수 있어 앱 빌림 밖(다음 작업)에서 한다.
//! - 커서 이동 단위는 `char` 경계다(grapheme crate 를 새로 들이지 않음). 완성형 한글 음절은 한
//!   char 라 음절 단위로 움직인다. 결합 이모지 등은 [미확인].

use std::ops::Range;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render, ShapedLine,
    SharedString, Style, Styled, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div,
    fill, point, px, relative, size,
};
use gpui::{Hsla, InteractiveElement, Rgba, Task};

use crate::macos;
use crate::theme;

actions!(
    text_field,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Submit,
    ]
);

const KEY_CONTEXT: &str = "BeamLinkTextField";

/// 커서 깜빡임 반주기(macOS 기본 입력 칸과 비슷하게, 터미널 페인과 같은 값).
const CURSOR_BLINK: Duration = Duration::from_millis(530);

/// 키 바인딩(필드에 포커스가 있을 때만). 앱 시작 때 한 번 부른다.
pub fn init(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("cmd-left", Home, context),
        KeyBinding::new("cmd-right", End, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("cmd-x", Cut, context),
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("enter", Submit, context),
    ]);
}

/// 필드가 알리는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextFieldEvent {
    /// 내용이 바뀜(조합 중 글자 포함 — 필터처럼 즉시 반영하는 곳용).
    Changed,
    /// Enter.
    Submitted,
    /// 포커스를 잃음(조합은 이미 확정됨) — 설정 값 검증·저장 시점.
    Blurred,
}

pub struct TextField {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    /// UTF-8 바이트 범위.
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// IME 조합 중인 범위(UTF-8). 내용에는 이미 들어가 있다.
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// 가림(비밀번호) 칸: 글자 대신 `•` 를 그리고 복사·잘라내기를 막는다(AI 사용량 API 키 입력).
    masked: bool,
    /// 커서·자리표시 글 색(바탕이 테마와 다른 곳). 없으면 테마 색.
    ink: Option<Rgba>,
    /// 오른쪽 정렬(Swift `.multilineTextAlignment(.trailing)` — 설정 포트·최대 로그 항목 칸).
    trailing: bool,
    /// 커서를 지금 그리는가(깜빡임 켜진 반주기).
    blink_on: bool,
    /// 포커스가 있는 동안만 도는 깜빡임 타이머(놓으면 멈춘다).
    blink: Option<Task<()>>,
}

/// 가림 칸에서 한 글자를 대신 그리는 점(UTF-8 3바이트).
const MASK: &str = "•";

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        cx.on_blur(&focus_handle, window, |this, _, cx| {
            this.commit_composition(cx);
            this.is_selecting = false;
            this.blink = None;
            this.blink_on = true;
            cx.emit(TextFieldEvent::Blurred);
            cx.notify();
        })
        .detach();
        cx.on_focus(&focus_handle, window, |this, _, cx| this.restart_blink(cx))
            .detach();
        Self {
            focus_handle,
            content: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            masked: false,
            ink: None,
            trailing: false,
            blink_on: true,
            blink: None,
        }
    }

    /*
     * 커서 깜빡임
     *
     * 변경 전 정책 - 포커스가 있으면 커서를 늘 그렸다(깜빡이지 않음).
     * 변경 후 정책 - 포커스를 받으면 530ms 마다 켜고 끈다. 입력·커서 이동·선택이 있으면 켠 채로 다시 센다(치는
     *   동안은 보이게). 포커스를 잃으면 타이머를 멈춘다(그리지 않는 칸은 깨우지 않음).
     * 변경 이유 - 사용자 지적 2026-12-12: 워크스페이스 모달 입력 칸 커서가 깜빡이지 않는다(macOS 기본 칸은 깜빡임).
     * 영향 범위 - 모든 TextField(워크스페이스 모달·설정·로그 검색)의 커서 그리기.
     */
    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_on = true;
        self.blink = Some(cx.spawn(async move |field, cx| {
            loop {
                cx.background_executor().timer(CURSOR_BLINK).await;
                let alive = field.update(cx, |field, cx| {
                    field.blink_on = !field.blink_on;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// 입력·이동이 있었다: 포커스 중이면 커서를 켠 채로 깜빡임을 다시 센다.
    fn keep_cursor_visible(&mut self, cx: &mut Context<Self>) {
        if self.blink.is_some() {
            self.restart_blink(cx);
        }
    }

    /// 글자를 칸 오른쪽 끝에 맞춘다(만든 직후 한 번).
    pub fn set_trailing(&mut self, trailing: bool) {
        self.trailing = trailing;
    }

    /// 커서·자리표시 글 색을 정한다(바탕이 테마와 다를 때).
    pub fn set_ink(&mut self, ink: Option<Rgba>) {
        self.ink = ink;
    }

    /// 가림 칸으로 만든다(만든 직후 한 번).
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        self.masked = masked;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// 내용 바이트 위치 → 그린 줄의 바이트 위치(가림 칸이면 글자 수 × 점 길이).
    fn display_offset(&self, offset: usize) -> usize {
        if self.masked {
            self.content[..offset.min(self.content.len())]
                .chars()
                .count()
                * MASK.len()
        } else {
            offset
        }
    }

    /// 그린 줄의 바이트 위치 → 내용 바이트 위치.
    fn content_offset(&self, index: usize) -> usize {
        if self.masked {
            self.content
                .char_indices()
                .nth(index / MASK.len())
                .map_or(self.content.len(), |(at, _)| at)
        } else {
            index
        }
    }

    /// 바깥에서 값을 넣는다(저장된 설정 표시·검증 실패 시 되돌리기). 조합은 버린다.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        if self.marked_range.take().is_some() {
            discard_ime_composition(cx);
        }
        cx.notify();
    }

    /// 내용의 `range`(UTF-8 바이트, 글자 경계로 맞춘다)를 고른다 — 이름 편집 칸이 확장자 앞까지 고를 때.
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let fit = |at: usize| {
            let mut at = at.min(self.content.len());
            while !self.content.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let (start, end) = (fit(range.start), fit(range.end));
        self.selected_range = start.min(end)..start.max(end);
        self.selection_reversed = false;
        cx.notify();
    }

    /// 조합 글자를 그대로 확정하고 IME 쪽 조합을 비운다.
    ///
    /// 한글 2벌식은 조합 음절을 marked text 없이 교체 범위 붙은 `insertText` 로 보낼 때가 있다
    /// (VM macOS 27 에서 확인). 그때 `marked_range` 는 비어 있어도 IME 는 직전 음절을 쥐고 있어,
    /// 클릭 뒤 받침 하나가 확정된 글자를 바꾼다("아" → "안"). 그래서 marked 여부와 상관없이 비운다.
    fn commit_composition(&mut self, cx: &mut Context<Self>) {
        self.marked_range = None;
        discard_ime_composition(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextFieldEvent::Changed);
        self.keep_cursor_visible(cx);
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.commit_composition(cx);
        cx.emit(TextFieldEvent::Submitted);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace('\n', " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // gpui 는 클릭만으로 포커스를 주지 않는다(VM 에서 확인) — 여기서 직접 잡는다.
        window.focus(&self.focus_handle);
        // 조합 중 클릭: 지금 글자로 확정한 뒤 커서를 옮긴다(macOS 기본 필드와 같은 결과).
        self.commit_composition(cx);
        let index = self.index_for_mouse_position(event.position);
        /* 두 번·세 번 클릭
         * 변경 전 정책 - 클릭 횟수와 상관없이 누른 자리로 커서만 옮겼다.
         * 변경 후 정책 - 두 번 클릭은 그 자리 단어(글자·숫자·_ 와 한글이 이어진 덩어리, 공백·기호는 같은 종류끼리),
         *   세 번 이상은 칸 전체를 고른다(macOS 기본 칸). 가림 칸은 두 번 클릭도 전체. 이때는 끌어서 넓히지 않는다.
         * 변경 이유 - 사용자 지적 2026-12-12: 세 번 클릭으로 전체 선택이 안 된다.
         * 영향 범위 - 모든 TextField 의 마우스 누름. 한 번 클릭·Shift 클릭·끌기 선택은 그대로. */
        if event.click_count >= 2 {
            self.is_selecting = false;
            let range = if event.click_count == 2 && !self.masked {
                word_range(&self.content, index)
            } else {
                0..self.content.len()
            };
            self.selected_range = range;
            self.selection_reversed = false;
            self.keep_cursor_visible(cx);
            cx.notify();
            return;
        }
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(index, cx);
        } else {
            self.move_to(index, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.keep_cursor_visible(cx);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.content_offset(line.closest_index_for_x(position.x - bounds.left()))
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.keep_cursor_visible(cx);
        cx.notify()
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        previous_char_boundary(&self.content, offset)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        next_char_boundary(&self.content, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf8_to_utf16(&self.content, range.start)..utf8_to_utf16(&self.content, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_utf8(&self.content, range.start)..utf16_to_utf8(&self.content, range.end)
    }
}

/// IME 의 조합 상태를 비운다. IME 가 `unmark_text` 로 되돌아 들어올 수 있어 다음 작업에서 부른다.
fn discard_ime_composition(cx: &mut Context<TextField>) {
    cx.spawn(async move |_, _| macos::discard_marked_text())
        .detach();
}

/// 두 번 클릭으로 고를 범위: `offset` 자리 글자(끝이면 바로 앞 글자)와 같은 종류가 이어진 덩어리.
/// 종류는 단어(글자·숫자·`_`, 한글 포함)·공백·그 밖의 기호 셋.
fn word_range(text: &str, offset: usize) -> Range<usize> {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Space,
        Other,
    }
    let kind = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Kind::Word
        } else if c.is_whitespace() {
            Kind::Space
        } else {
            Kind::Other
        }
    };
    if text.is_empty() {
        return 0..0;
    }
    let offset = offset.min(text.len());
    // 누른 자리 글자: 그 뒤 글자, 끝이면 앞 글자.
    let (at, c) = match text[offset..].chars().next() {
        Some(c) => (offset, c),
        None => {
            let start = previous_char_boundary(text, offset);
            (start, text[start..].chars().next().unwrap_or(' '))
        }
    };
    let want = kind(c);
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| kind(*c) == want)
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| kind(*c) != want)
        .map_or(text.len(), |(i, _)| at + i);
    start..end
}

fn previous_char_boundary(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_char_boundary(text: &str, offset: usize) -> usize {
    text[offset.min(text.len())..]
        .chars()
        .next()
        .map_or(text.len(), |ch| offset + ch.len_utf8())
}

fn utf16_to_utf8(text: &str, offset: usize) -> usize {
    let mut utf8 = 0;
    let mut utf16 = 0;
    for ch in text.chars() {
        if utf16 >= offset {
            break;
        }
        utf16 += ch.len_utf16();
        utf8 += ch.len_utf8();
    }
    utf8
}

fn utf8_to_utf16(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    let mut utf8 = 0;
    for ch in text.chars() {
        if utf8 >= offset {
            break;
        }
        utf8 += ch.len_utf8();
        utf16 += ch.len_utf16();
    }
    utf16
}

/// `range` 를 `new_text` 로 바꾼 문자열과, 바뀐 범위의 시작.
fn splice(text: &str, range: &Range<usize>, new_text: &str) -> String {
    let mut out = String::with_capacity(text.len() + new_text.len());
    out.push_str(&text[..range.start]);
    out.push_str(new_text);
    out.push_str(&text[range.end..]);
    out
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    /// 확정 입력(`insertText`). 범위가 없으면 조합 범위 → 선택 범위 순으로 바꾼다 — 한글 조합의
    /// 마지막 음절이 조합 글자를 대신해 한 번만 들어간다.
    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = splice(&self.content, &range, new_text);
        let caret = range.start + new_text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.changed(cx);
    }

    /// 조합 입력(`setMarkedText`). 빈 문자열이면 조합이 끝난 것(예: 자모를 모두 지움).
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = splice(&self.content, &range, new_text);
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        // 새 선택 범위는 조합 글자 안의 UTF-16 위치다 — 교체 시작점에 더한다.
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                let start = range.start + utf16_to_utf8(new_text, sel.start);
                let end = range.start + utf16_to_utf8(new_text, sel.end);
                start..end
            })
            .unwrap_or_else(|| {
                let caret = range.start + new_text.len();
                caret..caret
            });
        self.selection_reversed = false;
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + layout.x_for_index(self.display_offset(range.start)),
                bounds.top(),
            ),
            point(
                bounds.left() + layout.x_for_index(self.display_offset(range.end)),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        // 빈 필드는 placeholder 가 그려져 있어 레이아웃과 내용이 다르다(예제의 assert 는 여기서 패닉).
        if self.content.is_empty() {
            return Some(0);
        }
        let bounds = self.last_bounds?;
        let layout = self.last_layout.as_ref()?;
        let index = self.content_offset(layout.index_for_x(point.x - bounds.left())?);
        Some(utf8_to_utf16(&self.content, index))
    }
}

struct TextLine {
    field: Entity<TextField>,
}

struct LinePaint {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    /// 글자 줄이 놓이는 칸(오른쪽 정렬이면 줄 폭만큼 오른쪽으로 옮긴 칸). 그리기·클릭 위치 계산의 기준.
    text_bounds: Bounds<Pixels>,
}

impl IntoElement for TextLine {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = LinePaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> LinePaint {
        let palette = theme::palette(cx);
        let field = self.field.read(cx);
        let style = window.text_style();
        let (display, color) = if field.content.is_empty() {
            /* placeholder 색
             * 변경 전 정책: ink 가 없으면 secondary_text 에 투명도 0.6(흰 바탕 위 #AEADAD).
             * 변경 후 정책: ink 가 없으면 palette.placeholder_text(NSColor.placeholderTextColor 실측
             *   #BFBFBF / #575757) 불투명. ink 를 준 필드는 전처럼 ink × 0.45.
             * 변경 이유: 로그 검색 칸 자리 글이 골든보다 진해 줄 폭·덩어리가 났다.
             * 영향 범위: ink 없이 만든 모든 TextField 의 빈 칸 자리 글 색만. 입력 글자·레이아웃은 그대로. */
            let faint: Rgba = match field.ink {
                Some(mut ink) => {
                    ink.a *= 0.45;
                    ink
                }
                None => palette.placeholder_text,
            };
            // placeholder 는 영어 키로 받아 그릴 때 지역화한다(언어 전환 즉시 반영).
            (
                SharedString::from(crate::l10n::tr(&field.placeholder)),
                faint.into(),
            )
        } else if field.masked {
            (
                SharedString::from(MASK.repeat(field.content.chars().count())),
                style.color,
            )
        } else {
            (SharedString::from(field.content.clone()), style.color)
        };
        let run = TextRun {
            len: display.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // 조합 중인 글자는 밑줄(macOS 기본 표시).
        let runs = match field.marked_range.as_ref() {
            Some(marked) if !field.content.is_empty() => [
                TextRun {
                    len: field.display_offset(marked.start),
                    ..run.clone()
                },
                TextRun {
                    len: field.display_offset(marked.end) - field.display_offset(marked.start),
                    underline: Some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display.len() - field.display_offset(marked.end),
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect(),
            _ => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display, font_size, &runs, None);
        /* 글자 줄 기준점
         * 변경 전 정책: 글자는 항상 칸 왼쪽 끝에서 시작했다.
         * 변경 후 정책: trailing 칸은 기준점을 (칸 폭 − 줄 폭)만큼 오른쪽으로 옮긴다(넘치면 왼쪽 끝). 빈 칸의
         *   커서는 오른쪽 끝. 커서·선택·그리기·클릭 위치·IME 칸은 모두 이 기준점으로 계산한다.
         * 변경 이유: Swift 설정의 포트·최대 로그 항목 칸이 `.multilineTextAlignment(.trailing)` 이다(화면 대조
         *   2026-12-06 스크롤 채집 — 값 x 1698 대 1583px).
         * 영향 범위: set_trailing(true) 한 칸만. 다른 TextField 는 그대로. */
        let shift = if field.trailing {
            (bounds.size.width - line.width).max(px(0.))
        } else {
            px(0.)
        };
        let text_bounds = Bounds::new(
            point(bounds.left() + shift, bounds.top()),
            size(bounds.size.width - shift, bounds.size.height),
        );
        let bounds = text_bounds;
        let selected = field.selected_range.clone();
        let (selection, cursor) = if selected.is_empty() || field.content.is_empty() {
            let x = if field.content.is_empty() {
                if field.trailing {
                    (bounds.size.width - px(1.)).max(px(0.))
                } else {
                    px(0.)
                }
            } else {
                line.x_for_index(field.display_offset(field.cursor_offset()))
            };
            /* 커서 색
             * 변경 전 정책 - ink 가 없으면 앱 팔레트 글자색(palette.text). 워크스페이스는 자기 테마로 글자를 그리는데
             *   커서만 앱 테마 색이라, 다크 워크스페이스에서 검은 커서가 어두운 바탕에 묻혔다.
             * 변경 후 정책 - ink 가 없으면 지금 칸에 그리는 글자색(창 글 스타일 = 그 화면 테마)과 같은 색.
             * 변경 이유 - 사용자 지적 2026-12-12: 라이트·다크에 따라 커서가 검은색이라 잘 안 보인다.
             * 영향 범위 - ink 없이 만든 모든 TextField 의 커서 색. 글자·선택 색은 그대로. */
            let caret_color: Hsla = field.ink.map(Hsla::from).unwrap_or(style.color);
            let caret = fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top()),
                    size(px(1.), bounds.bottom() - bounds.top()),
                ),
                caret_color,
            );
            (None, Some(caret))
        } else {
            // 선택 색 [미확인].
            let mut tint = palette.accent;
            tint.a = 0.3;
            let area = fill(
                Bounds::from_corners(
                    point(
                        bounds.left() + line.x_for_index(field.display_offset(selected.start)),
                        bounds.top(),
                    ),
                    point(
                        bounds.left() + line.x_for_index(field.display_offset(selected.end)),
                        bounds.bottom(),
                    ),
                ),
                tint,
            );
            (Some(area), None)
        };
        LinePaint {
            line: Some(line),
            cursor,
            selection,
            text_bounds,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        paint: &mut LinePaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, blink_on) = {
            let field = self.field.read(cx);
            (field.focus_handle.clone(), field.blink_on)
        };
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        if let Some(selection) = paint.selection.take() {
            window.paint_quad(selection)
        }
        let Some(line) = paint.line.take() else {
            return;
        };
        line.paint(paint.text_bounds.origin, window.line_height(), window, cx)
            .ok();
        // 깜빡임 켜진 반주기에만, 그리고 창이 활성일 때만(비활성 창의 칸은 macOS 처럼 커서를 숨긴다).
        if focus_handle.is_focused(window)
            && blink_on
            && window.is_window_active()
            && let Some(cursor) = paint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.field.update(cx, |field, _| {
            field.last_layout = Some(line);
            // 클릭 위치·IME 칸은 글자 줄 기준(오른쪽 정렬이면 옮긴 칸)으로 계산한다.
            field.last_bounds = Some(paint.text_bounds);
        });
    }
}

impl Render for TextField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // flex_1(기준 폭 0 + 늘림): flex_grow 만 주면 줄 요소의 100% 폭이 0 으로 풀려 클릭이 안
        // 닿는다(VM 에서 확인).
        div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextLine { field: cx.entity() })
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 두 번 클릭 단어 범위: 단어·공백·기호 덩어리, 한글, 끝자리, 빈 칸.
    #[test]
    fn double_click_selects_the_word_under_the_pointer() {
        let text = "ssh dev-box 한글_이름 ";
        let pick = |at: usize| &text[word_range(text, at)];
        assert_eq!(pick(0), "ssh");
        assert_eq!(pick(2), "ssh");
        assert_eq!(pick(3), " ", "space run");
        assert_eq!(pick(4), "dev");
        assert_eq!(pick(7), "-", "punctuation alone");
        assert_eq!(pick(8), "box");
        let hangul = text.find('한').unwrap();
        assert_eq!(
            pick(hangul + 3),
            "한글_이름",
            "hangul and underscore stay one word"
        );
        assert_eq!(
            &"abc"[word_range("abc", 3)],
            "abc",
            "end of text picks the last word"
        );
        assert_eq!(word_range("", 0), 0..0);
    }

    #[test]
    fn char_boundaries_move_by_hangul_syllable() {
        let text = "a한글b";
        assert_eq!(next_char_boundary(text, 0), 1);
        assert_eq!(next_char_boundary(text, 1), 4);
        assert_eq!(next_char_boundary(text, 4), 7);
        assert_eq!(next_char_boundary(text, text.len()), text.len());
        assert_eq!(previous_char_boundary(text, 7), 4);
        assert_eq!(previous_char_boundary(text, 4), 1);
        assert_eq!(previous_char_boundary(text, 0), 0);
    }

    #[test]
    fn utf16_round_trip_with_hangul_and_emoji() {
        let text = "한a😀b";
        // 한=3/1, a=1/1, 😀=4/2, b=1/1 (UTF-8/UTF-16)
        assert_eq!(utf8_to_utf16(text, 3), 1);
        assert_eq!(utf8_to_utf16(text, 8), 4);
        assert_eq!(utf16_to_utf8(text, 4), 8);
        assert_eq!(utf16_to_utf8(text, 5), 9);
    }

    #[test]
    fn splice_replaces_marked_syllable_once() {
        // "가" 뒤에서 "ㄴ" 조합 중 → 확정 "나": 조합 범위를 한 번만 바꾼다.
        let text = "가ㄴ";
        assert_eq!(splice(text, &(3..6), "나"), "가나");
        assert_eq!(splice(text, &(3..6), ""), "가");
    }
}
