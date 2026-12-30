//! 여러 줄 텍스트 입력(퀵 메모 본문). 구조는 한 줄 입력(`text_field.rs`)을 따르고, 줄 바꿈·
//! 감싸기·위아래 이동·세로 스크롤을 더했다.
//!
//! - 한글 IME 처리는 한 줄 입력과 같다: 조합 중 키는 IME 가 먼저 받고, 포커스를 잃거나 안을 누르면 조합을
//!   확정하고 IME 쪽 조합을 비운다.
//! - 줄 감싸기는 gpui `shape_text`(줄마다 `WrappedLine`). 높이는 감싼 줄 수 × 줄 높이로 재고, 바깥이
//!   `max_height` 를 주면 그 위로는 스크롤한다. 커서를 옮기면 커서가 보이게 스크롤을 맞춘다.
//! - 규칙 훅([`Rules`]): Enter(수정키 없음)·글자 입력 뒤·클릭 뒤에 부르는 순수 함수. 결과가 있으면 글 전체와
//!   커서를 바꾼다(체크리스트·목록 이어 가기 등). ⇧Enter 는 늘 보통 줄 바꿈.
//! - 커서 이동 단위는 `char` 경계(한 줄 입력과 같음).

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    ParentElement as _, Pixels, Point, Render, ScrollHandle, SharedString, Size,
    StatefulInteractiveElement as _, Style, Styled as _, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, div, fill, point, px, size,
};

use crate::macos;

actions!(
    text_area,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        LineStart,
        LineEnd,
        DocumentStart,
        DocumentEnd,
        Paste,
        Cut,
        Copy,
        Newline,
        PlainNewline,
    ]
);

const KEY_CONTEXT: &str = "BeamLinkTextArea";

/// 키 바인딩(입력칸에 포커스가 있을 때만). 앱 시작 때·묶음을 다시 걸 때 부른다.
pub fn init(cx: &mut App) {
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-left", LineStart, c),
        KeyBinding::new("cmd-right", LineEnd, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("cmd-up", DocumentStart, c),
        KeyBinding::new("cmd-down", DocumentEnd, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("shift-enter", PlainNewline, c),
    ]);
}

/// 규칙 하나: (글 전체, 커서 바이트) → 바뀐 글과 커서. 없으면 기본 동작.
pub type Rule = fn(&str, usize) -> Option<(String, usize)>;

/// 입력 규칙 훅.
#[derive(Clone, Copy, Default)]
pub struct Rules {
    /// 수정키 없는 Enter(없거나 None 이면 줄 바꿈).
    pub enter: Option<Rule>,
    /// 글자를 넣은 뒤(조합 확정 포함).
    pub input: Option<Rule>,
    /// 선택 없이 누른 뒤.
    pub click: Option<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextAreaEvent {
    /// 내용이 바뀜(조합 중 글자 포함).
    Changed,
    /// 포커스를 잃음.
    Blurred,
}

/// 지난 그리기의 줄 하나(논리 줄 = `\n` 사이).
struct LaidLine {
    /// 내용에서 이 줄의 시작 바이트.
    start: usize,
    /// 입력칸 위에서부터의 y.
    top: Pixels,
    line: WrappedLine,
}

impl LaidLine {
    fn height(&self, line_height: Pixels) -> Pixels {
        line_height * (self.line.wrap_boundaries().len() + 1) as f32
    }
}

pub struct TextArea {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    /// UTF-8 바이트 범위.
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    lines: Vec<LaidLine>,
    line_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// 위아래로 움직일 때 지키는 x(입력칸 기준).
    goal_x: Option<Pixels>,
    rules: Rules,
    scroll: ScrollHandle,
    max_height: Option<Pixels>,
    /// 다음 그리기에서 커서가 보이게 스크롤한다.
    reveal: bool,
    /// 커서·자리표시 글 색(없으면 글 색 / 흐린 글 색).
    ink: Option<Hsla>,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl TextArea {
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        cx.on_blur(&focus_handle, window, |this, _, cx| {
            this.commit_composition(cx);
            this.is_selecting = false;
            cx.emit(TextAreaEvent::Blurred);
            cx.notify();
        })
        .detach();
        Self {
            focus_handle,
            content: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            lines: Vec::new(),
            line_height: px(18.0),
            last_bounds: None,
            is_selecting: false,
            goal_x: None,
            rules: Rules::default(),
            scroll: ScrollHandle::new(),
            max_height: None,
            reveal: false,
            ink: None,
        }
    }

    pub fn set_rules(&mut self, rules: Rules) {
        self.rules = rules;
    }

    /// 이 높이를 넘으면 스크롤한다.
    pub fn set_max_height(&mut self, height: Option<Pixels>, cx: &mut Context<Self>) {
        if self.max_height != height {
            self.max_height = height;
            cx.notify();
        }
    }

    /// 커서·자리표시 글 색(바탕이 테마와 다를 때).
    pub fn set_ink(&mut self, ink: Option<Hsla>) {
        self.ink = ink;
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// 바깥에서 값을 넣는다(조합은 버린다). 커서는 `caret`(None 이면 끝), 스크롤은 맨 위.
    pub fn set_text(
        &mut self,
        text: impl Into<String>,
        caret: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.content = text.into();
        let at = caret.unwrap_or(self.content.len()).min(self.content.len());
        let at = previous_char_boundary(&self.content, next_char_boundary(&self.content, at));
        let at = if self.content.is_char_boundary(at) {
            at
        } else {
            0
        };
        self.selected_range = at..at;
        self.selection_reversed = false;
        self.goal_x = None;
        if self.marked_range.take().is_some() {
            discard_ime_composition(cx);
        }
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.reveal = caret.is_some();
        cx.notify();
    }

    /// 커서를 `offset`(바이트)에 둔다.
    pub fn move_caret(&mut self, offset: usize, cx: &mut Context<Self>) {
        let at = offset.min(self.content.len());
        if self.content.is_char_boundary(at) {
            self.move_to(at, cx);
        }
    }

    fn commit_composition(&mut self, cx: &mut Context<Self>) {
        self.marked_range = None;
        discard_ime_composition(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.reveal = true;
        cx.emit(TextAreaEvent::Changed);
        cx.notify();
    }

    /// 규칙 결과를 넣는다(조합은 이미 끝난 상태).
    fn apply_edit(&mut self, (text, caret): (String, usize), cx: &mut Context<Self>) {
        self.content = text;
        let caret = caret.min(self.content.len());
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.changed(cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.reveal = true;
        cx.notify()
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
        self.reveal = true;
        cx.notify()
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(
                previous_char_boundary(&self.content, self.cursor_offset()),
                cx,
            );
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.move_to(
                next_char_boundary(&self.content, self.selected_range.end),
                cx,
            );
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(
            previous_char_boundary(&self.content, self.cursor_offset()),
            cx,
        );
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(next_char_boundary(&self.content, self.cursor_offset()), cx);
    }

    /// 한 줄(감싼 줄 기준) 위·아래의 위치. 맨 위·아래에서는 문서 처음·끝.
    fn vertical_target(&mut self, down: bool) -> usize {
        let caret = self.cursor_offset();
        let Some(at) = self.position_for(caret) else {
            return if down { self.content.len() } else { 0 };
        };
        let x = *self.goal_x.get_or_insert(at.x);
        let y = if down {
            at.y + self.line_height * 1.5
        } else {
            at.y - self.line_height * 0.5
        };
        if y < px(0.0) {
            return 0;
        }
        let total = self
            .lines
            .last()
            .map_or(px(0.0), |l| l.top + l.height(self.line_height));
        if y >= total {
            return self.content.len();
        }
        self.index_for_local(point(x, y))
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(false);
        self.move_to(target, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(true);
        self.move_to(target, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(false);
        self.select_to(target, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(true);
        self.select_to(target, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        let at = line_bounds(&self.content, self.cursor_offset()).start;
        self.move_to(at, cx);
    }

    fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        let at = line_bounds(&self.content, self.cursor_offset()).end;
        self.move_to(at, cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.select_to(
                previous_char_boundary(&self.content, self.cursor_offset()),
                cx,
            )
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        if self.selected_range.is_empty() {
            self.select_to(next_char_boundary(&self.content, self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_composition(cx);
        if self.selected_range.is_empty()
            && let Some(edit) = self
                .rules
                .enter
                .and_then(|rule| rule(&self.content, self.selected_range.start))
        {
            self.apply_edit(edit, cx);
            return;
        }
        self.insert_plain("\n", window, cx);
    }

    fn plain_newline(&mut self, _: &PlainNewline, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_composition(cx);
        self.insert_plain("\n", window, cx);
    }

    /// 규칙 없이 넣는다.
    fn insert_plain(&mut self, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range.clone();
        self.content = splice(&self.content, &range, text);
        let caret = range.start + text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.changed(cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.commit_composition(cx);
            self.insert_plain(&text.replace("\r\n", "\n"), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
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
        window.focus(&self.focus_handle);
        self.commit_composition(cx);
        self.is_selecting = true;
        self.goal_x = None;
        let index = self.index_for_mouse(event.position);
        if event.modifiers.shift {
            self.select_to(index, cx);
        } else {
            self.move_to(index, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let was = std::mem::take(&mut self.is_selecting);
        if was
            && self.selected_range.is_empty()
            && let Some(edit) = self
                .rules
                .click
                .and_then(|rule| rule(&self.content, self.selected_range.start))
        {
            self.apply_edit(edit, cx);
        }
    }

    fn on_mouse_up_out(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse(event.position), cx);
        }
    }

    /// 창 좌표 → 내용 위치.
    fn index_for_mouse(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return self.content.len();
        };
        if position.y < bounds.top() {
            return 0;
        }
        self.index_for_local(position - bounds.origin)
    }

    /// 입력칸 좌표 → 내용 위치(줄 밖이면 그 줄의 처음·끝, 모든 줄 아래면 끝).
    fn index_for_local(&self, local: Point<Pixels>) -> usize {
        let lh = self.line_height;
        for laid in &self.lines {
            let bottom = laid.top + laid.height(lh);
            if local.y < bottom {
                let inner = point(local.x.max(px(0.0)), (local.y - laid.top).max(px(0.0)));
                let i = match laid.line.closest_index_for_position(inner, lh) {
                    Ok(i) | Err(i) => i,
                };
                return (laid.start + i).min(self.content.len());
            }
        }
        self.content.len()
    }

    /// 내용 위치 → 입력칸 좌표(그 글자 줄의 위).
    fn position_for(&self, offset: usize) -> Option<Point<Pixels>> {
        let laid = self.lines.iter().rev().find(|l| l.start <= offset)?;
        let local = offset - laid.start;
        let p = laid
            .line
            .position_for_index(local.min(laid.line.len()), self.line_height)?;
        Some(point(p.x, laid.top + p.y))
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf8_to_utf16(&self.content, range.start)..utf8_to_utf16(&self.content, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_utf8(&self.content, range.start)..utf16_to_utf8(&self.content, range.end)
    }
}

fn discard_ime_composition(cx: &mut Context<TextArea>) {
    cx.spawn(async move |_, _| macos::discard_marked_text())
        .detach();
}

/// `offset` 이 든 논리 줄의 바이트 범위(`\n` 제외).
fn line_bounds(text: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    start..end
}

fn previous_char_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_char_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    text[at..]
        .chars()
        .next()
        .map_or(text.len(), |ch| at + ch.len_utf8())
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

fn splice(text: &str, range: &Range<usize>, new_text: &str) -> String {
    let mut out = String::with_capacity(text.len() + new_text.len());
    out.push_str(&text[..range.start]);
    out.push_str(new_text);
    out.push_str(&text[range.end..]);
    out
}

impl EntityInputHandler for TextArea {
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

    /// 확정 입력. 범위가 없으면 조합 범위 → 선택 범위 순. 넣은 뒤 입력 규칙을 한 번 부른다.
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
        self.goal_x = None;
        if !new_text.is_empty()
            && let Some(edit) = self.rules.input.and_then(|rule| rule(&self.content, caret))
        {
            self.apply_edit(edit, cx);
            return;
        }
        self.changed(cx);
    }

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
        self.goal_x = None;
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start = self.position_for(range.start)?;
        let end = self.position_for(range.end).unwrap_or(start);
        let end_x = if end.y == start.y { end.x } else { start.x };
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end_x.max(start.x), start.y + self.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        if self.content.is_empty() {
            return Some(0);
        }
        let index = self.index_for_mouse(point);
        Some(utf8_to_utf16(&self.content, index))
    }
}

/// 본문 글 요소: 감싼 줄을 재고 그린다.
struct TextBlock {
    area: Entity<TextArea>,
}

struct BlockPaint {
    lines: Vec<LaidLine>,
    placeholder: Option<WrappedLine>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    caret_top: Option<Pixels>,
    line_height: Pixels,
}

impl IntoElement for TextBlock {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// 지금 내용(비었으면 자리표시)과 색 구간.
fn display_runs(area: &TextArea, window: &Window) -> (SharedString, Vec<TextRun>, bool) {
    let style = window.text_style();
    let empty = area.content.is_empty();
    let (text, color) = if empty {
        let mut faint = area.ink.unwrap_or(style.color);
        faint.a *= 0.45;
        (
            SharedString::from(crate::l10n::tr(&area.placeholder)),
            faint,
        )
    } else {
        (SharedString::from(area.content.clone()), style.color)
    };
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = match area.marked_range.as_ref() {
        Some(marked) if !empty => [
            TextRun {
                len: marked.start,
                ..run.clone()
            },
            TextRun {
                len: marked.end - marked.start,
                underline: Some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.),
                    wavy: false,
                }),
                ..run.clone()
            },
            TextRun {
                len: text.len() - marked.end,
                ..run
            },
        ]
        .into_iter()
        .filter(|r| r.len > 0)
        .collect(),
        _ => vec![run],
    };
    (text, runs, empty)
}

impl Element for TextBlock {
    type RequestLayoutState = ();
    type PrepaintState = BlockPaint;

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
        let (text, runs, _) = display_runs(self.area.read(cx), window);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let mut layout_style = Style::default();
        layout_style.size.width = gpui::relative(1.).into();
        let id = window.request_measured_layout(
            layout_style,
            move |known: Size<Option<Pixels>>, available: Size<AvailableSpace>, window, _| {
                let width = known.width.unwrap_or(match available.width {
                    AvailableSpace::Definite(w) => w,
                    _ => px(10_000.0),
                });
                let rows: usize = window
                    .text_system()
                    .shape_text(text.clone(), font_size, &runs, Some(width), None)
                    .map(|lines| lines.iter().map(|l| l.wrap_boundaries().len() + 1).sum())
                    .unwrap_or(1);
                size(width, line_height * rows.max(1) as f32)
            },
        );
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> BlockPaint {
        let area = self.area.read(cx);
        let (text, runs, empty) = display_runs(area, window);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let lh = window.line_height();
        let shaped = window
            .text_system()
            .shape_text(text, font_size, &runs, Some(bounds.size.width), None)
            .unwrap_or_default();
        let mut lines = Vec::new();
        let mut placeholder = None;
        if empty {
            placeholder = shaped.into_iter().next();
            lines.push(LaidLine {
                start: 0,
                top: px(0.0),
                line: WrappedLine::default(),
            });
        } else {
            let mut start = 0;
            let mut top = px(0.0);
            for line in shaped {
                let laid = LaidLine { start, top, line };
                top += laid.height(lh);
                start += laid.line.len() + 1;
                lines.push(laid);
            }
        }
        // 선택·커서는 이번 줄 배치로 계산한다(엔티티 값은 그린 뒤에 바꾼다).
        let position = |offset: usize| -> Option<Point<Pixels>> {
            let laid = lines.iter().rev().find(|l| l.start <= offset)?;
            let p = laid
                .line
                .position_for_index((offset - laid.start).min(laid.line.len()), lh)?;
            Some(point(p.x, laid.top + p.y))
        };
        let caret_color = area.ink.unwrap_or(style.color);
        let selected = area.selected_range.clone();
        let mut selections = Vec::new();
        let mut cursor = None;
        let caret_top = position(area.cursor_offset()).map(|p| p.y);
        if selected.is_empty() {
            let at = position(area.cursor_offset()).unwrap_or(point(px(0.0), px(0.0)));
            cursor = Some(fill(
                Bounds::new(bounds.origin + at, size(px(1.5), lh)),
                caret_color,
            ));
        } else {
            let mut tint = caret_color;
            tint.a = 0.22;
            let width = bounds.size.width;
            for laid in &lines {
                let end_of_line = laid.start + laid.line.len();
                let a = selected.start.max(laid.start);
                let b = selected.end.min(end_of_line + 1);
                if a > end_of_line || b <= laid.start || a >= b {
                    continue;
                }
                let pa = position(a).unwrap_or_default();
                let pb = position(b.min(end_of_line)).unwrap_or_default();
                // 줄 끝 줄 바꿈까지 고르면 조금 더 칠한다.
                let tail = if b > end_of_line { px(6.0) } else { px(0.0) };
                if pa.y == pb.y {
                    selections.push(fill(
                        Bounds::from_corners(
                            bounds.origin + pa,
                            bounds.origin + point(pb.x + tail, pb.y + lh),
                        ),
                        tint,
                    ));
                } else {
                    selections.push(fill(
                        Bounds::from_corners(
                            bounds.origin + pa,
                            bounds.origin + point(width, pa.y + lh),
                        ),
                        tint,
                    ));
                    if pb.y > pa.y + lh {
                        selections.push(fill(
                            Bounds::from_corners(
                                bounds.origin + point(px(0.0), pa.y + lh),
                                bounds.origin + point(width, pb.y),
                            ),
                            tint,
                        ));
                    }
                    selections.push(fill(
                        Bounds::from_corners(
                            bounds.origin + point(px(0.0), pb.y),
                            bounds.origin + point(pb.x + tail, pb.y + lh),
                        ),
                        tint,
                    ));
                }
            }
        }
        BlockPaint {
            lines,
            placeholder,
            selections,
            cursor,
            caret_top,
            line_height: lh,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        paint: &mut BlockPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.area.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.area.clone()),
            cx,
        );
        for quad in paint.selections.drain(..) {
            window.paint_quad(quad);
        }
        let lh = paint.line_height;
        if let Some(placeholder) = paint.placeholder.take() {
            placeholder
                .paint(bounds.origin, lh, TextAlign::Left, None, window, cx)
                .ok();
        }
        for laid in &paint.lines {
            laid.line
                .paint(
                    bounds.origin + point(px(0.0), laid.top),
                    lh,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
        }
        let focused = focus_handle.is_focused(window);
        if focused && let Some(cursor) = paint.cursor.take() {
            window.paint_quad(cursor);
        }
        let lines = std::mem::take(&mut paint.lines);
        let caret_top = paint.caret_top;
        let needs_frame = self.area.update(cx, |area, _| {
            area.lines = lines;
            area.line_height = lh;
            area.last_bounds = Some(bounds);
            if !std::mem::take(&mut area.reveal) || !focused {
                return false;
            }
            // 커서가 보이게 스크롤(바깥 스크롤 칸 기준). 그리는 중 바꾼 값은 다음 그리기에 반영된다.
            let Some(top) = caret_top else {
                return false;
            };
            let view = area.scroll.bounds();
            if view.size.height <= px(0.0) {
                return false;
            }
            let caret_top = bounds.top() + top;
            let caret_bottom = caret_top + lh;
            let mut offset = area.scroll.offset();
            if caret_top < view.top() {
                offset.y += view.top() - caret_top;
            } else if caret_bottom > view.bottom() {
                offset.y -= caret_bottom - view.bottom();
            } else {
                return false;
            }
            offset.y = offset.y.min(px(0.0));
            area.scroll.set_offset(offset);
            true
        });
        if needs_frame {
            window.on_next_frame(|window, _| window.refresh());
        }
    }
}

impl Render for TextArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let max_height = self.max_height;
        let mut scroller = div()
            .id("text-area")
            .w_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::plain_newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_move(cx.listener(Self::on_mouse_move));
        if let Some(max) = max_height {
            scroller = scroller.max_h(max);
        }
        scroller.child(TextBlock { area: cx.entity() })
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_bounds_exclude_the_newline() {
        let text = "ab\ncd\n";
        assert_eq!(line_bounds(text, 0), 0..2);
        assert_eq!(line_bounds(text, 2), 0..2);
        assert_eq!(line_bounds(text, 3), 3..5);
        assert_eq!(line_bounds(text, 6), 6..6);
        assert_eq!(line_bounds(text, 99), 6..6);
    }

    #[test]
    fn boundaries_never_split_a_character() {
        let text = "☐ 한";
        assert_eq!(next_char_boundary(text, 0), 3);
        assert_eq!(next_char_boundary(text, 1), 4, "from inside a char");
        assert_eq!(previous_char_boundary(text, 4), 3);
        assert_eq!(previous_char_boundary(text, 2), 0);
        assert_eq!(previous_char_boundary(text, 0), 0);
        assert_eq!(utf16_to_utf8(text, 2), 4);
        assert_eq!(utf8_to_utf16(text, 7), 3);
    }
}
