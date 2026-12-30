//! 워크스페이스 컨텍스트 메뉴 데이터: 항목·하위 메뉴·체크·구분선·제목·위험·비활성,
//! 열린 단계마다의 하이라이트, 키·포인터 처리, 패널 크기·자리. 그리기와 무관한 순수 값이다.
//!
//! - 처음 열 때 아무것도 고르지 않는다. ↑↓ 는 가장 깊은 단계에서 고를 수 있는 항목(비활성·제목 제외)
//!   사이를 돌고, 고른 것이 없으면 ↓ = 첫 항목, ↑ = 끝 항목. → / Enter 는 하위 메뉴를 열며 그 첫 항목을
//!   고른다. ← 는 하위 메뉴를 닫는다. Escape 는 한 단계씩, 맨 위에서는 메뉴 전체를 닫는다.
//! - 포인터: 올라간 행을 고르고 더 깊은 단계는 닫는다. 하위 메뉴 행이면 그 메뉴를 바로 연다(안에서는
//!   아무것도 고르지 않음). 비활성·제목 행이면 그 단계의 하이라이트를 지운다.
//! - 자리(배율 곱): 행 24, 구분선 1+4+4, 행 사이 1, 안쪽 여백 4, 테두리 1, 최소 폭 180. 맨 위 메뉴는
//!   우클릭 지점에서 오른쪽 아래로 열고 창 가장자리 8 안으로 밀어 넣는다(뒤집지 않음). 하위 메뉴는
//!   부모 오른쪽에 4 겹쳐 붙고, 넘치면 부모 왼쪽에 붙는다. 첫 행이 여는 행과 같은 높이.

pub const ROW: f32 = 24.0;
pub const ROW_GAP: f32 = 1.0;
pub const PAD: f32 = 4.0;
pub const BORDER: f32 = 1.0;
/// 구분선 1 + 위아래 여백 4.
pub const SEPARATOR: f32 = 9.0;
pub const MIN_WIDTH: f32 = 180.0;
pub const EDGE: f32 = 8.0;
pub const OVERLAP: f32 = 4.0;
/// 행 좌우 여백·행 안 간격.
pub const ROW_PAD: f32 = 6.0;
/// 체크 표시 열.
pub const CHECK: f32 = 12.0;
/// 하위 메뉴 화살표 열.
pub const CHEVRON: f32 = 10.0;

#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem<A> {
    pub label: String,
    /// 오른쪽 끝 흐린 글자.
    pub shortcut: Option<String>,
    /// Some = 체크 열을 쓰는 항목(true 면 표시).
    pub checked: Option<bool>,
    pub disabled: bool,
    /// 위험한 동작(빨간 글자).
    pub destructive: bool,
    pub submenu: Option<Vec<MenuEntry<A>>>,
    /// 실행할 동작(하위 메뉴 행이면 쓰지 않는다).
    pub action: Option<A>,
    /// 내용을 불러오는 중인 행(앞에 도는 표시).
    pub loading: bool,
}

impl<A> MenuItem<A> {
    pub fn new(label: impl Into<String>, action: A) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            checked: None,
            disabled: false,
            destructive: false,
            submenu: None,
            action: Some(action),
            loading: false,
        }
    }

    pub fn submenu(label: impl Into<String>, entries: Vec<MenuEntry<A>>) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            checked: None,
            disabled: false,
            destructive: false,
            submenu: Some(entries),
            action: None,
            loading: false,
        }
    }

    fn actionable(&self) -> bool {
        !self.disabled
    }

    pub fn set_checked(&mut self, on: bool) -> &mut Self {
        self.checked = Some(on);
        self
    }

    pub fn set_disabled(&mut self, off: bool) -> &mut Self {
        self.disabled = off;
        self
    }

    pub fn set_destructive(&mut self) -> &mut Self {
        self.destructive = true;
        self
    }

    pub fn set_shortcut(&mut self, text: impl Into<String>) -> &mut Self {
        self.shortcut = Some(text.into());
        self
    }

    /// 불러오는 중 행: 누를 수 없고 앞에 도는 표시를 그린다.
    pub fn set_loading(&mut self) -> &mut Self {
        self.loading = true;
        self.disabled = true;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MenuEntry<A> {
    Item(MenuItem<A>),
    Separator,
    /// 고를 수 없는 섹션 제목.
    Heading(String),
}

impl<A> MenuEntry<A> {
    fn item(&self) -> Option<&MenuItem<A>> {
        match self {
            Self::Item(item) => Some(item),
            _ => None,
        }
    }

    fn actionable(&self) -> bool {
        self.item().is_some_and(MenuItem::actionable)
    }

    fn height(&self) -> f32 {
        match self {
            Self::Separator => SEPARATOR,
            _ => ROW,
        }
    }
}

/// 키·클릭의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuResult<A> {
    /// 아무 일 없음(하이라이트만 바뀜).
    None,
    /// 이 동작을 실행하고 메뉴 전체를 닫는다.
    Run(A),
    /// 메뉴 전체를 닫는다.
    Close,
}

#[derive(Debug, Clone)]
pub struct MenuState<A> {
    root: Vec<MenuEntry<A>>,
    /// 열린 단계마다의 하이라이트(0 = 맨 위). 길이 = 열린 단계 수.
    highlights: Vec<Option<usize>>,
    /// 단계 i+1 을 연 단계 i 의 항목 순번.
    openers: Vec<usize>,
}

impl<A: Clone> MenuState<A> {
    pub fn new(root: Vec<MenuEntry<A>>) -> Self {
        Self {
            root,
            highlights: vec![None],
            openers: Vec::new(),
        }
    }

    /// 열린 단계 수.
    pub fn depth(&self) -> usize {
        self.highlights.len()
    }

    pub fn entries(&self, level: usize) -> &[MenuEntry<A>] {
        let mut entries = &self.root[..];
        for &opener in &self.openers[..level.min(self.openers.len())] {
            entries = entries[opener]
                .item()
                .and_then(|i| i.submenu.as_deref())
                .unwrap_or(&[]);
        }
        entries
    }

    pub fn highlight(&self, level: usize) -> Option<usize> {
        self.highlights.get(level).copied().flatten()
    }

    /// 단계 `level` 의 하위 메뉴를 연 행.
    pub fn opener(&self, level: usize) -> Option<usize> {
        self.openers.get(level).copied()
    }

    fn truncate(&mut self, level: usize) {
        self.highlights.truncate(level + 1);
        self.openers.truncate(level);
    }

    fn first_actionable(&self, level: usize) -> Option<usize> {
        self.entries(level).iter().position(MenuEntry::actionable)
    }

    /// 단계 `level` 의 `index` 항목 하위 메뉴를 연다.
    fn open_submenu(&mut self, level: usize, index: usize, select_first: bool) -> bool {
        let opens = self.entries(level)[index]
            .item()
            .is_some_and(|i| i.actionable() && i.submenu.is_some());
        if !opens {
            return false;
        }
        self.truncate(level);
        self.highlights[level] = Some(index);
        self.openers.push(index);
        self.highlights.push(None);
        if select_first {
            let first = self.first_actionable(level + 1);
            self.highlights[level + 1] = first;
        }
        true
    }

    /// ↑(-1)·↓(+1): 가장 깊은 단계에서 돈다.
    pub fn move_highlight(&mut self, step: i32) {
        let level = self.depth() - 1;
        let order: Vec<usize> = self
            .entries(level)
            .iter()
            .enumerate()
            .filter(|(_, e)| e.actionable())
            .map(|(i, _)| i)
            .collect();
        if order.is_empty() {
            return;
        }
        let len = order.len() as i32;
        let current = self
            .highlight(level)
            .and_then(|h| order.iter().position(|&i| i == h));
        let next = match current {
            Some(at) => (at as i32 + step).rem_euclid(len),
            None if step < 0 => len - 1,
            None => 0,
        };
        self.highlights[level] = Some(order[next as usize]);
    }

    /// →: 고른 행이 하위 메뉴면 열고 첫 항목을 고른다.
    pub fn right(&mut self) {
        let level = self.depth() - 1;
        if let Some(index) = self.highlight(level) {
            self.open_submenu(level, index, true);
        }
    }

    /// ←: 하위 메뉴를 닫는다(맨 위에서는 아무 일 없음).
    pub fn left(&mut self) {
        if self.depth() > 1 {
            let level = self.depth() - 2;
            self.truncate(level);
        }
    }

    /// Escape: 한 단계씩, 맨 위면 전체 닫기.
    pub fn escape(&mut self) -> MenuResult<A> {
        if self.depth() > 1 {
            self.left();
            MenuResult::None
        } else {
            MenuResult::Close
        }
    }

    /// Enter: 고른 행을 실행(하위 메뉴면 열고 첫 항목 고름).
    pub fn activate(&mut self) -> MenuResult<A> {
        let level = self.depth() - 1;
        match self.highlight(level) {
            Some(index) => self.press(level, index, true),
            None => MenuResult::None,
        }
    }

    /// 포인터가 단계 `level` 의 `index` 행에 올라갔다.
    pub fn hover(&mut self, level: usize, index: usize) {
        if level >= self.depth() {
            return;
        }
        if !self
            .entries(level)
            .get(index)
            .is_some_and(MenuEntry::actionable)
        {
            self.truncate(level);
            self.highlights[level] = None;
            return;
        }
        if self.highlight(level) == Some(index) && self.opener(level) == Some(index) {
            return; // 이미 그 하위 메뉴가 열려 있다.
        }
        if !self.open_submenu(level, index, false) {
            self.truncate(level);
            self.highlights[level] = Some(index);
        }
    }

    /// 포인터가 단계 `level` 의 `index` 행을 떠났다: 가장 깊은 단계의 하이라이트면 지운다.
    pub fn unhover(&mut self, level: usize, index: usize) {
        if level + 1 == self.depth() && self.highlight(level) == Some(index) {
            self.highlights[level] = None;
        }
    }

    /// 행을 눌렀다.
    pub fn click(&mut self, level: usize, index: usize) -> MenuResult<A> {
        if level >= self.depth() || self.entries(level).get(index).is_none() {
            return MenuResult::None;
        }
        self.press(level, index, false)
    }

    fn press(&mut self, level: usize, index: usize, select_first: bool) -> MenuResult<A> {
        let Some(item) = self.entries(level)[index].item() else {
            return MenuResult::None;
        };
        if !item.actionable() {
            return MenuResult::None;
        }
        if item.submenu.is_some() {
            self.open_submenu(level, index, select_first);
            return MenuResult::None;
        }
        match item.action.clone() {
            Some(action) => MenuResult::Run(action),
            None => MenuResult::None,
        }
    }
}

/// 패널 높이(배율 1): 여백·행·구분선·행 사이·테두리.
pub fn panel_height<A>(entries: &[MenuEntry<A>]) -> f32 {
    let rows: f32 = entries.iter().map(MenuEntry::height).sum();
    let gaps = ROW_GAP * entries.len().saturating_sub(1) as f32;
    PAD * 2.0 + rows + gaps + BORDER * 2.0
}

/// 각 행의 패널 위에서부터의 위치(배율 1).
pub fn row_tops<A>(entries: &[MenuEntry<A>]) -> Vec<f32> {
    let mut y = BORDER + PAD;
    entries
        .iter()
        .map(|e| {
            let top = y;
            y += e.height() + ROW_GAP;
            top
        })
        .collect()
}

/// 패널 폭(배율 1). 글자 폭은 재서 넘긴다(가장 긴 라벨·가장 긴 단축키).
pub fn panel_width(label: f32, shortcut: f32, has_check: bool, has_submenu: bool) -> f32 {
    let mut width = label + ROW_PAD * 2.0 + PAD * 2.0 + BORDER * 2.0;
    if has_check {
        width += CHECK + ROW_PAD;
    }
    if shortcut > 0.0 {
        width += ROW_PAD + shortcut;
    }
    if has_submenu {
        width += ROW_PAD + CHEVRON;
    }
    width.max(MIN_WIDTH).ceil()
}

/// 한 축을 창 안(가장자리 `edge`)으로 밀어 넣는다. 창보다 크면 앞 가장자리에.
fn clamp_axis(start: f32, size: f32, window: f32, edge: f32) -> f32 {
    start.min(window - edge - size).max(edge)
}

/// 맨 위 메뉴 자리: 지점에서 오른쪽 아래로, 창 안으로 밀어 넣는다. (x, y)
pub fn place_root(at: (f32, f32), size: (f32, f32), window: (f32, f32), factor: f32) -> (f32, f32) {
    let edge = EDGE * factor;
    (
        clamp_axis(at.0, size.0, window.0, edge),
        clamp_axis(at.1, size.1, window.1, edge),
    )
}

/// 하위 메뉴 자리: 부모 오른쪽에 겹쳐(넘치면 왼쪽에), 첫 행을 여는 행 높이에. (x, y)
pub fn place_submenu(
    parent: (f32, f32, f32),
    opener_top: f32,
    size: (f32, f32),
    window: (f32, f32),
    factor: f32,
) -> (f32, f32) {
    let (parent_x, parent_y, parent_w) = parent;
    let edge = EDGE * factor;
    let overlap = OVERLAP * factor;
    let right = parent_x + parent_w - overlap;
    let x = if right + size.0 > window.0 - edge {
        parent_x - size.0 + overlap
    } else {
        right
    };
    let y = parent_y + opener_top - (PAD + BORDER) * factor;
    (
        clamp_axis(x, size.0, window.0, edge),
        clamp_axis(y, size.1, window.1, edge),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, action: u8) -> MenuEntry<u8> {
        MenuEntry::Item(MenuItem::new(label, action))
    }

    fn disabled(label: &str) -> MenuEntry<u8> {
        MenuEntry::Item(MenuItem {
            disabled: true,
            ..MenuItem::new(label, 0)
        })
    }

    fn sample() -> MenuState<u8> {
        MenuState::new(vec![
            MenuEntry::Heading("Manage".into()),
            item("New Tab", 1),
            MenuEntry::Separator,
            disabled("Off"),
            MenuEntry::Item(MenuItem::submenu(
                "Move to Group",
                vec![
                    item("Work", 10),
                    MenuEntry::Separator,
                    item("Ungrouped", 11),
                ],
            )),
            item("Remove", 2),
        ])
    }

    /// 불러오는 중 행은 표시만 한다: 화살표가 건너뛰고 눌러도 실행하지 않는다.
    #[test]
    fn a_loading_row_is_shown_but_never_runs() {
        let mut loading = MenuItem::new("Loading…", 7u8);
        loading.set_loading();
        assert!(loading.loading && loading.disabled);
        let mut m = MenuState::new(vec![item("Current", 1), MenuEntry::Item(loading)]);
        m.move_highlight(1);
        m.move_highlight(1);
        assert_eq!(m.highlight(0), Some(0), "arrows skip the loading row");
        assert!(!matches!(m.click(0, 1), MenuResult::Run(_)));
    }

    #[test]
    fn arrows_cycle_over_actionable_items_starting_from_nothing() {
        let mut m = sample();
        assert_eq!(m.highlight(0), None);
        m.move_highlight(1);
        assert_eq!(m.highlight(0), Some(1));
        m.move_highlight(1);
        assert_eq!(
            m.highlight(0),
            Some(4),
            "skips the separator and the disabled row"
        );
        m.move_highlight(1);
        m.move_highlight(1);
        assert_eq!(m.highlight(0), Some(1), "wraps");
        let mut m = sample();
        m.move_highlight(-1);
        assert_eq!(m.highlight(0), Some(5), "up from nothing = last");
    }

    #[test]
    fn right_and_enter_open_submenus_with_the_first_item_left_and_escape_close_one_level() {
        let mut m = sample();
        m.move_highlight(1);
        m.move_highlight(1);
        m.right();
        assert_eq!(m.depth(), 2);
        assert_eq!(m.highlight(1), Some(0));
        m.move_highlight(1);
        assert_eq!(m.highlight(1), Some(2), "arrows move inside the submenu");
        assert_eq!(m.activate(), MenuResult::Run(11));
        m.left();
        assert_eq!(m.depth(), 1);
        assert_eq!(m.highlight(0), Some(4), "parent row stays highlighted");
        assert_eq!(m.activate(), MenuResult::None);
        assert_eq!(m.depth(), 2);
        assert_eq!(m.escape(), MenuResult::None);
        assert_eq!(m.depth(), 1);
        assert_eq!(m.escape(), MenuResult::Close);
        m.left();
        assert_eq!(m.depth(), 1, "left at the top does nothing");
    }

    #[test]
    fn pointer_opens_submenus_without_selecting_inside_and_clears_on_inert_rows() {
        let mut m = sample();
        m.hover(0, 4);
        assert_eq!((m.depth(), m.highlight(1)), (2, None));
        m.hover(1, 2);
        assert_eq!(m.highlight(1), Some(2));
        m.hover(0, 4);
        assert_eq!(
            m.highlight(1),
            Some(2),
            "re-hovering the opener keeps the submenu"
        );
        m.hover(0, 1);
        assert_eq!(
            (m.depth(), m.highlight(0)),
            (1, Some(1)),
            "another row closes the submenu"
        );
        m.hover(0, 3);
        assert_eq!(m.highlight(0), None, "disabled rows clear the highlight");
        m.hover(0, 5);
        m.unhover(0, 5);
        assert_eq!(m.highlight(0), None);
        assert_eq!(m.click(0, 3), MenuResult::None, "disabled");
        assert_eq!(m.click(0, 0), MenuResult::None, "heading");
        assert_eq!(m.click(0, 5), MenuResult::Run(2));
        assert_eq!(m.click(0, 4), MenuResult::None);
        assert_eq!(
            (m.depth(), m.highlight(1)),
            (2, None),
            "click opens without selecting"
        );
        assert_eq!(m.click(1, 0), MenuResult::Run(10));
        assert_eq!(m.entries(1).len(), 3);
    }

    #[test]
    fn panel_geometry() {
        let m = sample();
        let entries = m.entries(0);
        // 4×2 + 행 5×24 + 구분선 9 + 행 사이 5 + 테두리 2.
        assert_eq!(panel_height(entries), 8.0 + 120.0 + 9.0 + 5.0 + 2.0);
        assert_eq!(row_tops(entries), [5.0, 30.0, 55.0, 65.0, 90.0, 115.0]);
        assert_eq!(panel_width(40.0, 0.0, false, false), MIN_WIDTH);
        // 200 + 12 + 8 + 2 + (12+6) + (6+30) + (6+10)
        assert_eq!(panel_width(200.0, 30.0, true, true), 292.0);
    }

    #[test]
    fn placement_stays_inside_the_window() {
        let window = (800.0, 600.0);
        assert_eq!(
            place_root((100.0, 100.0), (200.0, 150.0), window, 1.0),
            (100.0, 100.0)
        );
        assert_eq!(
            place_root((700.0, 500.0), (200.0, 150.0), window, 1.0),
            (592.0, 442.0)
        );
        assert_eq!(
            place_root((5.0, 5.0), (200.0, 150.0), window, 1.0),
            (8.0, 8.0)
        );
        // 하위 메뉴: 오른쪽에 4 겹침, 첫 행은 여는 행 높이(여백+테두리만큼 위로).
        assert_eq!(
            place_submenu((100.0, 100.0, 200.0), 90.0, (180.0, 100.0), window, 1.0),
            (296.0, 185.0)
        );
        // 오른쪽이 넘치면 왼쪽에.
        assert_eq!(
            place_submenu((500.0, 100.0, 200.0), 30.0, (180.0, 100.0), window, 1.0),
            (324.0, 125.0)
        );
        // 배율 2: 가장자리 16.
        assert_eq!(
            place_root((0.0, 0.0), (10.0, 10.0), window, 2.0),
            (16.0, 16.0)
        );
    }
}
