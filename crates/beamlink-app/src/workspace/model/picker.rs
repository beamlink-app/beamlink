//! 모달 피커 데이터: 항목·검색·섹션·선택 이동. 그리기와 무관한 순수 값이다.
//!
//! - 검색: 제목·키워드·배지를 이어 소문자로, 검색어를 공백으로 나눈 단어가 모두 들어 있으면 통과
//!   (부분 일치 AND, 점수 없음 — 원래 순서 유지).
//! - 섹션 머리는 그 아래에 보이는 항목이 있을 때만 보인다.
//! - 선택은 항목 id 로 기억한다. 선택 가능한(비활성 아님) 항목 사이를 위·아래로 오가며 양 끝에서 돈다.
//!   선택이 없을 때 아래 = 첫 항목, 위 = 끝 항목. 항목·검색어가 바뀌면 같은 id 가 남아 있으면 그대로,
//!   아니면 첫 선택 가능 항목.
//! - 확인: 선택이 있으면 그 항목, 없으면 입력한 검색어(제출).

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PickerItem {
    pub id: String,
    pub title: String,
    /// 제목 오른쪽(또는 아래)의 흐린 글자(경로·단축키 등).
    pub detail: Option<String>,
    /// 검색에만 쓰는 말.
    pub keywords: Vec<String>,
    /// 제목 옆 작은 배지(검색에도 쓴다).
    pub badge: Option<String>,
    /// 섹션 이름. 같은 섹션 항목은 붙어 있어야 한다(순서대로 머리를 넣는다).
    pub section: Option<String>,
    /// 보이지만 고를 수 없다.
    pub disabled: bool,
    /// 지금 값 표시(체크).
    pub checked: bool,
}

impl PickerItem {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            ..Self::default()
        }
    }

    fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return true;
        }
        let mut hay = self.title.to_lowercase();
        for extra in self.keywords.iter().chain(self.badge.iter()) {
            hay.push(' ');
            hay.push_str(&extra.to_lowercase());
        }
        words.iter().all(|w| hay.contains(w.as_str()))
    }
}

/// 화면 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    Section(String),
    /// `items` 의 순번.
    Item(usize),
}

/// Enter 의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOutcome {
    /// 선택한 항목 id.
    Confirmed(String),
    /// 선택이 없을 때 입력한 글자.
    Submitted(String),
}

#[derive(Debug, Clone, Default)]
pub struct PickerState {
    items: Vec<PickerItem>,
    query: String,
    rows: Vec<PickerRow>,
    selected: Option<String>,
    /// 항목을 부르는 쪽이 이미 걸러·순위 매겨 준다(빠른 열기의 퍼지 순위) — 글자 포함 거르기를 하지 않는다.
    prefiltered: bool,
}

impl PickerState {
    pub fn new(items: Vec<PickerItem>) -> Self {
        let mut state = Self::default();
        state.set_items(items);
        state
    }

    pub fn items(&self) -> &[PickerItem] {
        &self.items
    }

    pub fn rows(&self) -> &[PickerRow] {
        &self.rows
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// 보이는 항목이 하나도 없다("No matches").
    pub fn is_empty(&self) -> bool {
        !self.rows.iter().any(|r| matches!(r, PickerRow::Item(_)))
    }

    pub fn set_items(&mut self, items: Vec<PickerItem>) {
        self.items = items;
        self.refresh();
    }

    pub fn set_query(&mut self, query: &str) {
        if self.query != query {
            self.query = query.to_string();
            self.refresh();
        }
    }

    /// 이미 걸러 준 항목과 그 검색어(순서 그대로 보이고, 첫 항목이 선택된다).
    pub fn set_ranked(&mut self, query: &str, items: Vec<PickerItem>) {
        self.prefiltered = true;
        self.query = query.to_string();
        self.selected = None;
        self.items = items;
        self.refresh();
    }

    fn refresh(&mut self) {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.rows.clear();
        let mut last_section: Option<&str> = None;
        for (index, item) in self.items.iter().enumerate() {
            if !self.prefiltered && !item.matches(&words) {
                continue;
            }
            if let Some(section) = item.section.as_deref()
                && last_section != Some(section)
            {
                self.rows.push(PickerRow::Section(section.to_string()));
            }
            last_section = item.section.as_deref();
            self.rows.push(PickerRow::Item(index));
        }
        let keep = self
            .selected
            .as_ref()
            .is_some_and(|id| self.selectable().any(|i| self.items[i].id == *id));
        if !keep {
            let first = self.selectable().next().map(|i| self.items[i].id.clone());
            self.selected = first;
        }
    }

    /// 보이고 고를 수 있는 항목 순번(화면 순서).
    fn selectable(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().filter_map(|r| match r {
            PickerRow::Item(i) if !self.items[*i].disabled => Some(*i),
            _ => None,
        })
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn selected_item(&self) -> Option<&PickerItem> {
        let id = self.selected.as_deref()?;
        self.items.iter().find(|i| i.id == id)
    }

    /// 선택 항목의 화면 줄 번호(보이게 스크롤할 때).
    pub fn selected_row(&self) -> Option<usize> {
        let id = self.selected.as_deref()?;
        self.rows
            .iter()
            .position(|r| matches!(r, PickerRow::Item(i) if self.items[*i].id == id))
    }

    /// 위(-1)·아래(+1)로. 양 끝에서 돈다.
    pub fn move_selection(&mut self, step: i32) {
        let order: Vec<usize> = self.selectable().collect();
        if order.is_empty() {
            self.selected = None;
            return;
        }
        let len = order.len() as i32;
        let current = self
            .selected
            .as_ref()
            .and_then(|id| order.iter().position(|i| self.items[*i].id == *id));
        let next = match current {
            Some(at) => (at as i32 + step).rem_euclid(len),
            None if step < 0 => len - 1,
            None => 0,
        };
        self.selected = Some(self.items[order[next as usize]].id.clone());
    }

    /// 포인터가 올라간 항목을 고른다(비활성·안 보이는 항목은 무시).
    pub fn hover(&mut self, id: &str) -> bool {
        let ok = self.selectable().any(|i| self.items[i].id == id);
        if ok && self.selected.as_deref() != Some(id) {
            self.selected = Some(id.to_string());
            return true;
        }
        false
    }

    /// 처음 선택을 정한다(예: 지금 테마). 보이고 고를 수 있는 항목만 — 됐으면 true.
    pub fn select(&mut self, id: &str) -> bool {
        self.hover(id) || self.selected.as_deref() == Some(id)
    }

    pub fn confirm(&self) -> PickerOutcome {
        match &self.selected {
            Some(id) => PickerOutcome::Confirmed(id.clone()),
            None => PickerOutcome::Submitted(self.query.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, section: Option<&str>) -> PickerItem {
        PickerItem {
            section: section.map(str::to_string),
            ..PickerItem::new(id, id)
        }
    }

    fn ids(state: &PickerState) -> Vec<String> {
        state
            .rows()
            .iter()
            .map(|r| match r {
                PickerRow::Section(s) => format!("#{s}"),
                PickerRow::Item(i) => state.items()[*i].id.clone(),
            })
            .collect()
    }

    #[test]
    fn search_matches_every_word_in_title_keywords_and_badge() {
        let mut toggle = PickerItem::new("toggle", "Toggle Sidebar");
        toggle.keywords = vec!["panel".into()];
        let mut theme = PickerItem::new("theme", "Select Theme");
        theme.badge = Some("⇧⌘K".into());
        let mut state = PickerState::new(vec![toggle, theme]);
        state.set_query("SIDE tog");
        assert_eq!(ids(&state), ["toggle"]);
        state.set_query("panel");
        assert_eq!(ids(&state), ["toggle"]);
        state.set_query("⌘k");
        assert_eq!(ids(&state), ["theme"]);
        state.set_query("sidebar theme");
        assert!(state.is_empty());
        assert_eq!(state.selected_id(), None);
        state.set_query("  ");
        assert_eq!(ids(&state).len(), 2);
    }

    #[test]
    fn section_heads_appear_only_above_visible_items() {
        let mut state = PickerState::new(vec![
            item("a1", Some("A")),
            item("a2", Some("A")),
            item("b1", Some("B")),
            item("loose", None),
        ]);
        assert_eq!(ids(&state), ["#A", "a1", "a2", "#B", "b1", "loose"]);
        state.set_query("b1");
        assert_eq!(ids(&state), ["#B", "b1"]);
        assert_eq!(state.selected_row(), Some(1));
    }

    #[test]
    fn moving_wraps_and_skips_disabled_items() {
        let mut off = item("b", None);
        off.disabled = true;
        let mut state = PickerState::new(vec![item("a", Some("S")), off, item("c", None)]);
        assert_eq!(state.selected_id(), Some("a"));
        state.move_selection(1);
        assert_eq!(state.selected_id(), Some("c"));
        state.move_selection(1);
        assert_eq!(state.selected_id(), Some("a"));
        state.move_selection(-1);
        assert_eq!(state.selected_id(), Some("c"));
        assert!(!state.hover("b"), "disabled rows ignore the pointer");
        assert!(state.hover("a"));
        assert!(!state.hover("a"), "already selected");
    }

    #[test]
    fn with_nothing_selected_down_goes_first_and_up_goes_last() {
        let mut state = PickerState::new(vec![item("a", None), item("b", None)]);
        state.set_query("zzz");
        state.set_query("");
        // 검색어가 바뀌면 첫 항목을 다시 고른다 — 선택 없음은 직접 만든다.
        state.selected = None;
        state.move_selection(-1);
        assert_eq!(state.selected_id(), Some("b"));
        state.selected = None;
        state.move_selection(1);
        assert_eq!(state.selected_id(), Some("a"));
    }

    #[test]
    fn replacing_items_keeps_the_selection_by_id_or_selects_the_first() {
        let mut state = PickerState::new(vec![item("a", None), item("b", None)]);
        state.move_selection(1);
        assert_eq!(state.selected_id(), Some("b"));
        state.set_items(vec![item("x", None), item("b", None)]);
        assert_eq!(state.selected_id(), Some("b"));
        state.set_items(vec![item("x", None), item("y", None)]);
        assert_eq!(state.selected_id(), Some("x"));
        assert!(state.select("y"));
        assert!(state.select("y"), "already selected still counts");
        assert!(!state.select("gone"));
        assert_eq!(state.selected_id(), Some("y"));
    }

    #[test]
    fn enter_confirms_the_selection_or_submits_the_text() {
        let mut state = PickerState::new(vec![item("alpha", None)]);
        assert_eq!(state.confirm(), PickerOutcome::Confirmed("alpha".into()));
        state.set_query("new-branch");
        assert_eq!(
            state.confirm(),
            PickerOutcome::Submitted("new-branch".into())
        );
        let mut only_disabled = item("d", None);
        only_disabled.disabled = true;
        let state = PickerState::new(vec![only_disabled]);
        assert_eq!(state.selected_id(), None);
        assert!(!state.is_empty(), "a disabled row is still shown");
    }
}
