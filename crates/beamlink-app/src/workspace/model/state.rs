//! 워크스페이스 탭 배치와 그 디스크 형식(상태 왕복).
//!
//! `workspace-layout.json` 은 기존 Mac 앱이 쓰던 파일 그대로다. 읽기는 Swift `JSONDecoder` 처럼
//! 엄격해서 한 군데라도 어긋나면 파일 전체를 빈 배치로 본다. 쓰기는 키를 정렬해 쓰고(Swift 는
//! 키로 읽으니 순서는 계약이 아니다), 값이 없는 선택 필드는 키째 뺀다.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use beamlink_protocol::{Json, Uuid, parse_json};

use super::layout::{Axis, Node, PaneContent};

pub const FILE_NAME: &str = "workspace-layout.json";

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: Uuid,
    pub title: Option<String>,
    pub root: Node,
    pub focused_pane: Option<Uuid>,
    pub zoomed_pane: Option<Uuid>,
    pub pinned: bool,
    /// 탭 칩 색 이름(쓰지 않는 필드, 읽은 값은 그대로 다시 쓴다).
    pub color: Option<String>,
    /// 소속 폴더(프로젝트·워크트리). None = 어느 프로젝트에도 속하지 않음("기타").
    pub scope: Option<String>,
}

impl Tab {
    pub fn new(id: Uuid, root: Node, scope: Option<String>) -> Self {
        Self {
            id,
            title: None,
            root,
            focused_pane: None,
            zoomed_pane: None,
            pinned: false,
            color: None,
            scope,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Arrangement {
    pub tabs: Vec<Tab>,
    /// 창이 보여 주는 폴더(다음 실행 때 복원, "" = 기타).
    pub active_scope: Option<String>,
    /// 폴더별 선택 탭(키는 [`scope_key`]).
    pub selection: Option<BTreeMap<String, Uuid>>,
    /// 이 Mac 에서 시작한 세션이 만들어진 폴더(터미널 id → 폴더).
    pub session_scopes: Option<BTreeMap<String, String>>,
    /// 프로젝트마다 마지막으로 본 폴더(프로젝트 경로 → 프로젝트 또는 워크트리 경로).
    pub recent_scopes: Option<BTreeMap<String, String>>,
    /// 탭은 닫았지만 계속 도는 세션(탭으로 다시 열지 않는다).
    pub dismissed_sessions: Option<Vec<String>>,
}

/// 탭 메뉴의 닫기 묶음.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseWhich {
    Others,
    Left,
    Right,
}

/// 선택 맵의 키(기타 = "").
pub fn scope_key(scope: Option<&str>) -> String {
    scope.unwrap_or_default().to_string()
}

impl Arrangement {
    pub fn tabs_in(&self, scope: Option<&str>) -> Vec<&Tab> {
        self.tabs
            .iter()
            .filter(|t| t.scope.as_deref() == scope)
            .collect()
    }

    /// 그 폴더의 선택 탭, 없으면 첫 탭.
    pub fn selected(&self, scope: Option<&str>) -> Option<&Tab> {
        let visible = self.tabs_in(scope);
        self.selection
            .as_ref()
            .and_then(|s| s.get(&scope_key(scope)))
            .and_then(|id| visible.iter().find(|t| t.id == *id).copied())
            .or_else(|| visible.first().copied())
    }

    pub fn select(&mut self, tab: Uuid, scope: Option<&str>) {
        self.selection
            .get_or_insert_with(BTreeMap::new)
            .insert(scope_key(scope), tab);
    }

    /// 제자리에서 다시 시작한 세션: `old` 를 보여 주던 페인을 모두 `new` 로.
    pub fn replace_terminal(&mut self, old: &str, new: &str) {
        for tab in &mut self.tabs {
            let panes: Vec<Uuid> = tab
                .root
                .leaves()
                .into_iter()
                .filter(|(_, c)| c.terminal_id() == Some(old))
                .map(|(id, _)| id)
                .collect();
            for pane in panes {
                tab.root
                    .set_content(pane, PaneContent::Terminal(new.into()));
            }
        }
    }

    /// 같은 폴더 탭들 사이에서 `tab` 을 `delta` 칸 옮긴다(끝을 넘으면 그 자리). 다른 폴더 탭의
    /// 자리는 그대로다.
    pub fn move_tab(&mut self, tab: Uuid, delta: isize) -> bool {
        let Some(scope) = self
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .map(|t| t.scope.clone())
        else {
            return false;
        };
        let slots: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| self.tabs[i].scope == scope)
            .collect();
        let Some(from) = slots.iter().position(|&i| self.tabs[i].id == tab) else {
            return false;
        };
        let to = (from as isize + delta).clamp(0, slots.len() as isize - 1) as usize;
        if to == from {
            return false;
        }
        let mut order: Vec<Tab> = slots.iter().map(|&i| self.tabs[i].clone()).collect();
        let moving = order.remove(from);
        order.insert(to, moving);
        for (slot, tab) in slots.into_iter().zip(order) {
            self.tabs[slot] = tab;
        }
        true
    }

    /// 끌어 놓기: `tab` 을 같은 폴더의 `target` 자리로 옮긴다([`Self::move_tab`] 규칙). 다른 폴더면 그대로.
    pub fn move_tab_to(&mut self, tab: Uuid, target: Uuid) -> bool {
        let scope_of = |id: Uuid| {
            self.tabs
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.scope.clone())
        };
        let Some(scope) = scope_of(tab).filter(|s| Some(s) == scope_of(target).as_ref()) else {
            return false;
        };
        let position = |id: Uuid| {
            self.tabs
                .iter()
                .filter(|t| t.scope == scope)
                .position(|t| t.id == id)
        };
        match (position(tab), position(target)) {
            (Some(from), Some(to)) => self.move_tab(tab, to as isize - from as isize),
            _ => false,
        }
    }

    /// 탭 메뉴의 "다른·왼쪽·오른쪽 탭 닫기"가 닫을 탭들(같은 폴더, 고정 탭은 뺀다).
    pub fn tabs_to_close(&self, tab: Uuid, which: CloseWhich) -> Vec<Uuid> {
        let Some(scope) = self
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .map(|t| t.scope.clone())
        else {
            return Vec::new();
        };
        let row: Vec<&Tab> = self.tabs.iter().filter(|t| t.scope == scope).collect();
        let Some(at) = row.iter().position(|t| t.id == tab) else {
            return Vec::new();
        };
        row.iter()
            .enumerate()
            .filter(|(i, t)| {
                !t.pinned
                    && match which {
                        CloseWhich::Others => *i != at,
                        CloseWhich::Left => *i < at,
                        CloseWhich::Right => *i > at,
                    }
            })
            .map(|(_, t)| t.id)
            .collect()
    }

    /// 탭을 지운다. 선택돼 있었으면 같은 폴더의 이웃(오른쪽, 없으면 왼쪽)을 고른다.
    pub fn remove_tab(&mut self, tab: Uuid) -> Option<Tab> {
        let index = self.tabs.iter().position(|t| t.id == tab)?;
        let scope = self.tabs[index].scope.clone();
        let row: Vec<Uuid> = self
            .tabs
            .iter()
            .filter(|t| t.scope == scope)
            .map(|t| t.id)
            .collect();
        let at = row.iter().position(|id| *id == tab)?;
        let was_selected = self.selected(scope.as_deref()).map(|t| t.id) == Some(tab);
        let removed = self.tabs.remove(index);
        if was_selected {
            let next = row
                .get(at + 1)
                .or_else(|| at.checked_sub(1).and_then(|i| row.get(i)));
            match next {
                Some(next) => self.select(*next, scope.as_deref()),
                None => {
                    if let Some(selection) = &mut self.selection {
                        selection.remove(&scope_key(scope.as_deref()));
                    }
                }
            }
        }
        Some(removed)
    }

    /// 어느 페인이든 보여 주는 터미널.
    pub fn shown_terminals(&self) -> HashSet<String> {
        self.tabs
            .iter()
            .flat_map(|t| t.root.leaves())
            .filter_map(|(_, c)| c.terminal_id().map(str::to_string))
            .collect()
    }

    /// 없어진 세션의 터미널 페인을 빼고, 비게 된 탭은 지운다. 포커스·확대·선택·세션 폴더·
    /// 닫은 세션 기록도 살아 있는 것만 남긴다.
    pub fn prune(&mut self, alive: &HashSet<String>) {
        self.remove_panes(|c| c.terminal_id().is_some_and(|t| !alive.contains(t)));
        if let Some(scopes) = &mut self.session_scopes {
            scopes.retain(|terminal, _| alive.contains(terminal));
        }
        if let Some(dismissed) = &mut self.dismissed_sessions {
            dismissed.retain(|terminal| alive.contains(terminal));
        }
    }

    /*
     * 원격에서 끝난 세션의 탭 정리 (원격 머신 5단계 남은 위험)
     *
     * 변경 전 정책 - 끝난 세션 정리(`prune`)는 이 Mac 터미널 페인만 봤다. 원격 머신에서 끝난 세션의 페인은 빈 화면으로
     *   남았다.
     * 변경 후 정책 - 그 머신의 세션 목록(붙어 있고 목록을 받은 때만)에 없는 그 머신의 원격 터미널 페인을 로컬과 같은
     *   규칙으로 뺀다(비게 된 탭은 지우고, 포커스·확대·선택을 고친다). 다른 머신·이 Mac 페인은 그대로.
     * 변경 이유 - 원격 탭도 로컬과 같은 수명(끝나면 사라짐).
     * 영향 범위 - 그 머신의 원격 터미널 페인. 끊긴 동안(목록 없음)에는 부르지 않는다.
     */
    pub fn prune_remote(&mut self, machine: &str, alive: &HashSet<String>) {
        self.remove_panes(|c| {
            c.remote_terminal()
                .is_some_and(|(m, id)| m == machine && !alive.contains(id))
        });
    }

    /// `dead` 페인을 빼고 비게 된 탭은 지운다. 포커스·확대·선택을 고친다.
    fn remove_panes(&mut self, dead: impl Fn(&super::layout::PaneContent) -> bool) {
        self.tabs.retain_mut(|tab| {
            let dead: Vec<Uuid> = tab
                .root
                .leaves()
                .into_iter()
                .filter(|(_, c)| dead(c))
                .map(|(id, _)| id)
                .collect();
            let mut root = Some(tab.root.clone());
            for pane in dead {
                root = root.and_then(|r| r.removing(pane));
            }
            let Some(root) = root else {
                return false;
            };
            if tab.focused_pane.is_some_and(|f| !root.contains(f)) {
                tab.focused_pane = root.leaves().first().map(|(id, _)| *id);
            }
            if tab.zoomed_pane.is_some_and(|z| !root.contains(z)) {
                tab.zoomed_pane = None;
            }
            tab.root = root;
            true
        });
        let tab_ids: HashSet<Uuid> = self.tabs.iter().map(|t| t.id).collect();
        if let Some(selection) = &mut self.selection {
            selection.retain(|_, id| tab_ids.contains(id));
        }
    }
}

// ── 디스크 형식 ─────────────────────────────────────────────────────────────

fn uuid_text(id: Uuid) -> String {
    id.hyphenated().to_string().to_uppercase()
}

fn s(text: &str) -> Json {
    Json::String(text.into())
}

/// 키를 정렬한 객체.
fn object(fields: Vec<(&str, Json)>) -> Json {
    let mut sorted: Vec<(String, Json)> = fields
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    Json::Object(sorted)
}

fn number(value: f64) -> Json {
    Json::Number(format!("{value}"))
}

/*
 * 원격 터미널 페인 저장 (원격 머신 5단계)
 *
 * 변경 전 정책 - 터미널 페인은 `{"terminal":{"_0":id}}` 하나뿐이었다(이 Mac 런타임의 세션).
 * 변경 후 정책 - 원격 머신의 세션은 같은 `terminal` 에 선택 키 `machine`(머신 id)을 더해 쓴다. 읽을 때 `machine` 이
 *   없거나 비면 이 Mac 터미널이다. 이 Mac 터미널의 바이트는 그대로다(골든 시험 유지).
 * 변경 이유 - 원격 세션을 탭으로 두고 재실행 뒤에도 복원하면서, 옛 파일과 옛 판(키 하나 더한 것만 무시)이 그대로 읽게.
 * 영향 범위 - `workspace-layout.json` 의 원격 터미널 페인만.
 */
fn content_json(content: &PaneContent) -> Json {
    match content {
        PaneContent::Terminal(id) => object(vec![("terminal", object(vec![("_0", s(id))]))]),
        PaneContent::RemoteTerminal { machine, id } => object(vec![(
            "terminal",
            object(vec![("_0", s(id)), ("machine", s(machine))]),
        )]),
        PaneContent::Editor { path } => object(vec![("editor", object(vec![("path", s(path))]))]),
        PaneContent::Diff { root, path, staged } => object(vec![(
            "diff",
            object(vec![
                ("path", s(path)),
                ("root", s(root)),
                ("staged", Json::Bool(*staged)),
            ]),
        )]),
        // `to_json` 이 먼저 빼므로 여기까지 오지 않는다.
        PaneContent::Deck { .. } => Json::Null,
    }
}

fn node_json(node: &Node) -> Json {
    match node {
        Node::Leaf { id, content } => object(vec![(
            "leaf",
            object(vec![
                ("content", content_json(content)),
                ("id", s(&uuid_text(*id))),
            ]),
        )]),
        Node::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => object(vec![(
            "split",
            object(vec![
                (
                    "axis",
                    s(match axis {
                        Axis::Horizontal => "horizontal",
                        Axis::Vertical => "vertical",
                    }),
                ),
                ("first", node_json(first)),
                ("id", s(&uuid_text(*id))),
                ("ratio", number(*ratio)),
                ("second", node_json(second)),
            ]),
        )]),
    }
}

fn tab_json(tab: &Tab) -> Json {
    let mut fields = vec![
        ("id", s(&uuid_text(tab.id))),
        ("pinned", Json::Bool(tab.pinned)),
        ("root", node_json(&tab.root)),
    ];
    if let Some(title) = &tab.title {
        fields.push(("title", s(title)));
    }
    if let Some(pane) = tab.focused_pane {
        fields.push(("focusedPane", s(&uuid_text(pane))));
    }
    if let Some(pane) = tab.zoomed_pane {
        fields.push(("zoomedPane", s(&uuid_text(pane))));
    }
    if let Some(color) = &tab.color {
        fields.push(("color", s(color)));
    }
    if let Some(scope) = &tab.scope {
        fields.push(("scope", s(scope)));
    }
    object(fields)
}

fn string_map(map: &BTreeMap<String, String>) -> Json {
    Json::Object(map.iter().map(|(k, v)| (k.clone(), s(v))).collect())
}

impl Arrangement {
    /*
     * 파일에 쓸 배치
     *
     * 변경 전 정책 - 모든 탭·페인을 그대로 썼다(페인 종류는 터미널·에디터·diff 뿐이었다).
     * 변경 후 정책 - deck 페인(일시 탭)은 빼고 쓴다: 분할이면 남은 쪽으로 접고, deck 페인만 있는 탭은 통째로 뺀다.
     *   그에 따라 포커스·확대 페인이 사라졌으면 비우고, 선택이 사라진 탭을 가리키면 그 항목을 뺀다.
     * 변경 이유 - 현행 Swift 의 PaneContent 는 자동 Codable 이라 모르는 종류가 하나라도 있으면 파일 전체를 버린다.
     * 영향 범위 - workspace-layout.json 쓰기뿐. 메모리의 배치(화면)는 그대로라 deck 탭은 실행 중에만 남는다.
     */
    pub fn persistable(&self) -> Self {
        let mut out = self.clone();
        out.tabs = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let mut root = tab.root.clone();
                loop {
                    let deck = root
                        .leaves()
                        .into_iter()
                        .find(|(_, c)| !c.is_persisted())
                        .map(|(id, _)| id);
                    match deck {
                        Some(id) => root = root.removing(id)?,
                        None => break,
                    }
                }
                let mut tab = tab.clone();
                if tab.focused_pane.is_some_and(|p| !root.contains(p)) {
                    tab.focused_pane = None;
                }
                if tab.zoomed_pane.is_some_and(|p| !root.contains(p)) {
                    tab.zoomed_pane = None;
                }
                tab.root = root;
                Some(tab)
            })
            .collect();
        let alive: HashSet<Uuid> = out.tabs.iter().map(|t| t.id).collect();
        if let Some(selection) = &mut out.selection {
            selection.retain(|_, tab| alive.contains(tab));
        }
        out
    }

    /// 파일 형식(deck 페인은 뺀다 — [`Self::persistable`]).
    pub fn to_json(&self) -> String {
        if self
            .tabs
            .iter()
            .any(|t| t.root.leaves().iter().any(|(_, c)| !c.is_persisted()))
        {
            return self.persistable().to_json();
        }
        let mut fields = vec![(
            "tabs",
            Json::Array(self.tabs.iter().map(tab_json).collect()),
        )];
        if let Some(scope) = &self.active_scope {
            fields.push(("activeScope", s(scope)));
        }
        if let Some(selection) = &self.selection {
            fields.push((
                "selection",
                Json::Object(
                    selection
                        .iter()
                        .map(|(k, v)| (k.clone(), s(&uuid_text(*v))))
                        .collect(),
                ),
            ));
        }
        if let Some(map) = &self.session_scopes {
            fields.push(("sessionScopes", string_map(map)));
        }
        if let Some(map) = &self.recent_scopes {
            fields.push(("recentScopes", string_map(map)));
        }
        if let Some(list) = &self.dismissed_sessions {
            fields.push((
                "dismissedSessions",
                Json::Array(list.iter().map(|t| s(t)).collect()),
            ));
        }
        object(fields).to_compact_string()
    }

    /// 형식이 어긋나면 None(호출자는 빈 배치로 시작한다 — Swift `try? decode`).
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let root = parse_json(bytes).ok()?;
        let Json::Object(_) = root else { return None };
        let tabs = match root.get("tabs")? {
            Json::Array(items) => items.iter().map(read_tab).collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        Some(Self {
            tabs,
            active_scope: optional(&root, "activeScope", read_string)?,
            selection: optional(&root, "selection", |v| read_map(v, read_uuid))?,
            session_scopes: optional(&root, "sessionScopes", |v| read_map(v, read_string))?,
            recent_scopes: optional(&root, "recentScopes", |v| read_map(v, read_string))?,
            dismissed_sessions: optional(&root, "dismissedSessions", |v| match v {
                Json::Array(items) => items.iter().map(read_string).collect(),
                _ => None,
            })?,
        })
    }
}

/// 없거나 null 이면 Some(None), 있는데 형식이 틀리면 None.
fn optional<T>(object: &Json, key: &str, read: impl Fn(&Json) -> Option<T>) -> Option<Option<T>> {
    match object.get(key) {
        None | Some(Json::Null) => Some(None),
        Some(value) => read(value).map(Some),
    }
}

fn read_string(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        _ => None,
    }
}

fn read_uuid(value: &Json) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn read_map<T>(value: &Json, read: impl Fn(&Json) -> Option<T>) -> Option<BTreeMap<String, T>> {
    let Json::Object(fields) = value else {
        return None;
    };
    fields
        .iter()
        .map(|(k, v)| Some((k.clone(), read(v)?)))
        .collect()
}

/// 열거형 하나: 키가 정확히 하나인 객체.
fn single_case(value: &Json) -> Option<(&str, &Json)> {
    let Json::Object(fields) = value else {
        return None;
    };
    let keys: BTreeSet<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    if keys.len() != 1 {
        return None;
    }
    let (key, inner) = fields.first()?;
    Some((key, inner))
}

fn read_content(value: &Json) -> Option<PaneContent> {
    let (case, body) = single_case(value)?;
    Some(match case {
        "terminal" => {
            let id = read_string(body.get("_0")?)?;
            match body.get("machine") {
                // 옛 파일·이 Mac 터미널: `machine` 이 없다.
                None => PaneContent::Terminal(id),
                Some(machine) => match read_string(machine)? {
                    machine if machine.is_empty() => PaneContent::Terminal(id),
                    machine => PaneContent::RemoteTerminal { machine, id },
                },
            }
        }
        "editor" => PaneContent::Editor {
            path: read_string(body.get("path")?)?,
        },
        "diff" => PaneContent::Diff {
            root: read_string(body.get("root")?)?,
            path: read_string(body.get("path")?)?,
            staged: match body.get("staged")? {
                Json::Bool(b) => *b,
                _ => return None,
            },
        },
        _ => return None,
    })
}

fn read_node(value: &Json) -> Option<Node> {
    let (case, body) = single_case(value)?;
    match case {
        "leaf" => Some(Node::Leaf {
            id: read_uuid(body.get("id")?)?,
            content: read_content(body.get("content")?)?,
        }),
        "split" => Some(Node::Split {
            id: read_uuid(body.get("id")?)?,
            axis: match body.get("axis")?.as_str()? {
                "horizontal" => Axis::Horizontal,
                "vertical" => Axis::Vertical,
                _ => return None,
            },
            ratio: body.get("ratio")?.double()?,
            first: Box::new(read_node(body.get("first")?)?),
            second: Box::new(read_node(body.get("second")?)?),
        }),
        _ => None,
    }
}

fn read_tab(value: &Json) -> Option<Tab> {
    Some(Tab {
        id: read_uuid(value.get("id")?)?,
        root: read_node(value.get("root")?)?,
        pinned: match value.get("pinned")? {
            Json::Bool(b) => *b,
            _ => return None,
        },
        title: optional(value, "title", read_string)?,
        focused_pane: optional(value, "focusedPane", read_uuid)?,
        zoomed_pane: optional(value, "zoomedPane", read_uuid)?,
        color: optional(value, "color", read_string)?,
        scope: optional(value, "scope", read_string)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    /// Swift `WorkspaceLayout` 을 swiftc 로 그대로 컴파일해 `.sortedKeys` 로 인코딩한 바이트
    /// (/tmp/bl-layout/main.swift, 2026-12-03).
    const SWIFT_SORTED: &str = r#"{"activeScope":"\/p","dismissedSessions":["w9"],"selection":{"\/p":"00000000-0000-0000-0000-0000000000E1"},"sessionScopes":{"w5":"\/p"},"tabs":[{"focusedPane":"00000000-0000-0000-0000-00000000000B","id":"00000000-0000-0000-0000-0000000000E1","pinned":true,"root":{"split":{"axis":"horizontal","first":{"leaf":{"content":{"terminal":{"_0":"w5"}},"id":"00000000-0000-0000-0000-00000000000A"}},"id":"00000000-0000-0000-0000-0000000000F1","ratio":0.25,"second":{"split":{"axis":"vertical","first":{"leaf":{"content":{"editor":{"path":"\/tmp\/a b.rs"}},"id":"00000000-0000-0000-0000-00000000000B"}},"id":"00000000-0000-0000-0000-0000000000F2","ratio":0.5,"second":{"leaf":{"content":{"diff":{"path":"x\/y","root":"\/r","staged":true}},"id":"00000000-0000-0000-0000-00000000000C"}}}}}},"scope":"\/p","title":"T"}]}"#;
    /// 기본 인코더(키 순서 미정) — 실제 앱이 쓰는 형태.
    const SWIFT_DEFAULT_TAB: &str = r#"{"tabs":[{"pinned":false,"id":"00000000-0000-0000-0000-0000000000E1","root":{"leaf":{"id":"00000000-0000-0000-0000-00000000000A","content":{"terminal":{"_0":"w1"}}}}}]}"#;

    fn sample() -> Arrangement {
        let root = Node::Split {
            id: id(0xF1),
            axis: Axis::Horizontal,
            ratio: 0.25,
            first: Box::new(Node::leaf(id(0xA), PaneContent::Terminal("w5".into()))),
            second: Box::new(Node::Split {
                id: id(0xF2),
                axis: Axis::Vertical,
                ratio: 0.5,
                first: Box::new(Node::leaf(
                    id(0xB),
                    PaneContent::Editor {
                        path: "/tmp/a b.rs".into(),
                    },
                )),
                second: Box::new(Node::leaf(
                    id(0xC),
                    PaneContent::Diff {
                        root: "/r".into(),
                        path: "x/y".into(),
                        staged: true,
                    },
                )),
            }),
        };
        let mut tab = Tab::new(id(0xE1), root, Some("/p".into()));
        tab.title = Some("T".into());
        tab.focused_pane = Some(id(0xB));
        tab.pinned = true;
        Arrangement {
            tabs: vec![tab],
            active_scope: Some("/p".into()),
            selection: Some([("/p".to_string(), id(0xE1))].into()),
            session_scopes: Some([("w5".to_string(), "/p".to_string())].into()),
            recent_scopes: None,
            dismissed_sessions: Some(vec!["w9".into()]),
        }
    }

    #[test]
    fn writes_the_same_bytes_as_swift_sorted_keys() {
        assert_eq!(sample().to_json(), SWIFT_SORTED);
        assert_eq!(Arrangement::default().to_json(), r#"{"tabs":[]}"#);
    }

    /// 원격 터미널 페인(원격 머신 5단계): 옛 파일(machine 없음)은 이 Mac 터미널로, 새 필드는 왕복한다. 빈 machine 은
    /// 이 Mac, 문자열이 아닌 machine 은 깨진 파일(Swift 처럼 전체를 버린다).
    #[test]
    fn remote_terminal_panes_round_trip_and_old_files_stay_local() {
        let old = Arrangement::from_json(SWIFT_DEFAULT_TAB.as_bytes()).unwrap();
        assert_eq!(
            old.tabs[0].root.leaves()[0].1,
            &PaneContent::Terminal("w1".into())
        );
        let mut state = sample();
        let remote = Tab::new(
            id(0xE2),
            Node::leaf(
                id(0xD),
                PaneContent::RemoteTerminal {
                    machine: "M1".into(),
                    id: "w5".into(),
                },
            ),
            Some("machine:M1:/Users/me/app".into()),
        );
        state.tabs.push(remote);
        let json = state.to_json();
        assert!(
            json.contains(r#"{"terminal":{"_0":"w5","machine":"M1"}}"#),
            "{json}"
        );
        // 이 Mac 탭의 바이트는 그대로(앞부분이 Swift 골든과 같다).
        assert!(json.contains(r#"{"terminal":{"_0":"w5"}}"#));
        assert_eq!(Arrangement::from_json(json.as_bytes()), Some(state));
        let empty = SWIFT_DEFAULT_TAB.replace(r#""_0":"w1""#, r#""_0":"w1","machine":"""#);
        assert_eq!(
            Arrangement::from_json(empty.as_bytes()).unwrap().tabs[0]
                .root
                .leaves()[0]
                .1,
            &PaneContent::Terminal("w1".into())
        );
        let broken = SWIFT_DEFAULT_TAB.replace(r#""_0":"w1""#, r#""_0":"w1","machine":5"#);
        assert_eq!(Arrangement::from_json(broken.as_bytes()), None);
    }

    /// 원격에서 끝난 세션: 그 머신의 그 페인만 빠지고(빈 탭은 사라짐), 다른 머신·이 Mac 페인은 남는다.
    #[test]
    fn remote_panes_of_ended_sessions_are_pruned_per_machine() {
        let mut state = sample();
        let before = state.tabs.len();
        let remote = |machine: &str, terminal: &str| PaneContent::RemoteTerminal {
            machine: machine.into(),
            id: terminal.into(),
        };
        state.tabs.push(Tab::new(
            id(0xC1),
            Node::leaf(id(0xA1), remote("M1", "w1")),
            None,
        ));
        state.tabs.push(Tab::new(
            id(0xC2),
            Node::leaf(id(0xA2), remote("M1", "live")),
            None,
        ));
        state.tabs.push(Tab::new(
            id(0xC3),
            Node::leaf(id(0xA3), remote("M2", "w1")),
            None,
        ));
        let alive: HashSet<String> = ["live".to_string()].into_iter().collect();
        state.prune_remote("M1", &alive);
        let ids: Vec<Uuid> = state.tabs.iter().map(|t| t.id).collect();
        assert!(!ids.contains(&id(0xC1)), "ended M1 session tab goes");
        assert!(ids.contains(&id(0xC2)));
        assert!(
            ids.contains(&id(0xC3)),
            "another machine with the same id stays"
        );
        assert_eq!(state.tabs.len(), before + 2, "this Mac tabs untouched");
    }

    #[test]
    fn deck_panes_never_reach_the_file() {
        // 샘플 탭 옆에 deck 페인을 붙이고(포커스도 그리로), deck 만 있는 탭과 그 탭을 고른 선택을 더한다.
        let mut state = sample();
        let deck = |view: &str| PaneContent::Deck {
            view: view.into(),
            root: "/p".into(),
        };
        let old = state.tabs[0].root.clone();
        state.tabs[0].root = Node::Split {
            id: id(0xF9),
            axis: Axis::Horizontal,
            ratio: 0.5,
            first: Box::new(old),
            second: Box::new(Node::leaf(id(0xD1), deck("cleanup"))),
        };
        state.tabs[0].zoomed_pane = Some(id(0xD1));
        let mut only = Tab::new(
            id(0xE2),
            Node::leaf(id(0xD2), deck("issues")),
            Some("/q".into()),
        );
        only.focused_pane = Some(id(0xD2));
        state.tabs.push(only);
        state
            .selection
            .as_mut()
            .unwrap()
            .insert("/q".into(), id(0xE2));
        // 화면에는 그대로, 파일은 Swift 가 쓰는 바이트와 같다(확대 페인이 사라져 비워짐).
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.to_json(), SWIFT_SORTED);
        assert!(Arrangement::from_json(state.to_json().as_bytes()).is_some());
    }

    #[test]
    fn reads_swift_output_in_any_key_order() {
        assert_eq!(
            Arrangement::from_json(SWIFT_SORTED.as_bytes()),
            Some(sample())
        );
        let plain = Arrangement::from_json(SWIFT_DEFAULT_TAB.as_bytes()).unwrap();
        assert_eq!(plain.tabs.len(), 1);
        assert_eq!(plain.tabs[0].root.terminal_id(id(0xA)), Some("w1"));
        assert_eq!(plain.tabs[0].scope, None);
        // 왕복.
        let again = Arrangement::from_json(sample().to_json().as_bytes()).unwrap();
        assert_eq!(again, sample());
    }

    #[test]
    fn any_mismatch_drops_the_whole_file_like_swift() {
        for broken in [
            r#"{}"#,
            r#"{"tabs":[{"id":"x","pinned":false,"root":{"leaf":{"id":"00000000-0000-0000-0000-00000000000A","content":{"terminal":{"_0":"w1"}}}}}]}"#,
            r#"{"tabs":[{"id":"00000000-0000-0000-0000-0000000000E1","root":{"leaf":{"id":"00000000-0000-0000-0000-00000000000A","content":{"terminal":{"_0":"w1"}}}}}]}"#,
            r#"{"tabs":[],"activeScope":5}"#,
            r#"{"tabs":[{"id":"00000000-0000-0000-0000-0000000000E1","pinned":false,"root":{"leaf":{"id":"00000000-0000-0000-0000-00000000000A","content":{"terminal":{"_0":"w1"},"editor":{"path":"/a"}}}}}]}"#,
        ] {
            assert_eq!(Arrangement::from_json(broken.as_bytes()), None, "{broken}");
        }
    }

    #[test]
    fn selection_falls_back_to_the_first_tab_of_the_folder() {
        let mut state = sample();
        let other = Tab::new(
            id(0xE2),
            Node::leaf(id(0xD), PaneContent::Terminal("w7".into())),
            None,
        );
        state.tabs.push(other);
        assert_eq!(state.selected(Some("/p")).map(|t| t.id), Some(id(0xE1)));
        assert_eq!(state.selected(None).map(|t| t.id), Some(id(0xE2)));
        state.select(id(0xE2), None);
        assert_eq!(state.selection.as_ref().unwrap().get(""), Some(&id(0xE2)));
        assert_eq!(state.tabs_in(Some("/p")).len(), 1);
    }

    #[test]
    fn prune_drops_dead_terminals_and_empty_tabs() {
        let mut state = sample();
        state.tabs[0].zoomed_pane = Some(id(0xA));
        state.tabs[0].focused_pane = Some(id(0xA));
        state.tabs.push(Tab::new(
            id(0xE2),
            Node::leaf(id(0xD), PaneContent::Terminal("w7".into())),
            None,
        ));
        state.select(id(0xE2), None);
        state.prune(&HashSet::new());
        // 첫 탭은 에디터·diff 가 남고, 둘째 탭은 비어 사라진다.
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.tabs[0].root.leaves().len(), 2);
        assert_eq!(state.tabs[0].zoomed_pane, None);
        assert_eq!(state.tabs[0].focused_pane, Some(id(0xB)));
        assert_eq!(state.selection.as_ref().unwrap().len(), 1);
        assert!(state.session_scopes.as_ref().unwrap().is_empty());
        assert!(state.dismissed_sessions.as_ref().unwrap().is_empty());
    }

    #[test]
    fn restarted_sessions_keep_their_panes() {
        let mut state = sample();
        state.replace_terminal("w5", "w6");
        assert_eq!(state.tabs[0].root.terminal_id(id(0xA)), Some("w6"));
        assert!(state.shown_terminals().contains("w6"));
    }

    /// 폴더 /p 에 탭 1,2,3, 기타에 탭 9 를 사이사이 끼운 배치.
    fn row() -> Arrangement {
        let tab = |n: u128, scope: Option<&str>| {
            Tab::new(
                id(n),
                Node::leaf(id(100 + n), PaneContent::Terminal(format!("w{n}"))),
                scope.map(str::to_string),
            )
        };
        Arrangement {
            tabs: vec![
                tab(1, Some("/p")),
                tab(9, None),
                tab(2, Some("/p")),
                tab(3, Some("/p")),
            ],
            ..Arrangement::default()
        }
    }

    fn order(state: &Arrangement) -> Vec<u128> {
        state.tabs.iter().map(|t| t.id.as_u128()).collect()
    }

    #[test]
    fn moving_a_tab_keeps_other_folders_in_place() {
        let mut state = row();
        assert!(state.move_tab(id(3), -2));
        assert_eq!(order(&state), [3, 9, 1, 2]);
        assert!(!state.move_tab(id(3), -1), "already first");
        assert!(state.move_tab(id(3), 10));
        assert_eq!(order(&state), [1, 9, 2, 3]);
        assert!(!state.move_tab(id(9), 1), "alone in its folder");
    }

    #[test]
    fn dropping_a_tab_on_another_takes_its_place_in_the_same_folder() {
        let mut state = row(); // [1, 9, 2, 3] — 9 만 다른 폴더
        assert!(state.move_tab_to(id(3), id(1)));
        assert_eq!(order(&state), [3, 9, 1, 2]);
        assert!(state.move_tab_to(id(3), id(2)));
        assert_eq!(order(&state), [1, 9, 2, 3]);
        assert!(!state.move_tab_to(id(1), id(9)), "another folder");
        assert!(!state.move_tab_to(id(1), id(1)), "itself");
    }

    #[test]
    fn close_groups_skip_pinned_tabs_and_other_folders() {
        let mut state = row();
        state.tabs[2].pinned = true; // 탭 2
        assert_eq!(
            state.tabs_to_close(id(2), CloseWhich::Others),
            [id(1), id(3)]
        );
        assert_eq!(state.tabs_to_close(id(3), CloseWhich::Left), [id(1)]);
        assert_eq!(state.tabs_to_close(id(1), CloseWhich::Right), [id(3)]);
        assert!(state.tabs_to_close(id(42), CloseWhich::Others).is_empty());
    }

    #[test]
    fn closing_the_selected_tab_selects_the_one_in_its_place() {
        let mut state = row();
        state.select(id(2), Some("/p"));
        state.remove_tab(id(2));
        assert_eq!(state.selected(Some("/p")).map(|t| t.id), Some(id(3)));
        state.remove_tab(id(3));
        assert_eq!(state.selected(Some("/p")).map(|t| t.id), Some(id(1)));
        // 선택이 아닌 탭을 닫으면 선택은 그대로.
        state.select(id(1), Some("/p"));
        state.remove_tab(id(9));
        assert_eq!(state.selected(Some("/p")).map(|t| t.id), Some(id(1)));
        state.remove_tab(id(1));
        assert!(state.selected(Some("/p")).is_none());
        assert!(state.selection.as_ref().unwrap().is_empty());
    }

    /// 현행 Swift `JSONEncoder()`(기본 설정 — 앱 저장과 같음)가 실제로 낸 파일. 생성기는
    /// `fixtures/swift_golden_generator.swift.txt`. 실제 사용자 파일에는 없는 분할·편집기·diff·확대·제목·색·
    /// scope 없는 탭·탭만 닫은 세션·한글 경로를 다 담았다. 다시 쓴 파일을 Swift 가 같게 읽는지는 T9 에서
    /// 같은 생성기 타입으로 확인했다(기록).
    #[test]
    fn reads_and_rewrites_the_swift_encoder_golden() {
        let golden = include_str!("fixtures/swift_layout_golden.json");
        let layout = Arrangement::from_json(golden.as_bytes()).expect("swift golden parses");
        assert_eq!(layout.tabs.len(), 2);
        let tab = &layout.tabs[0];
        assert_eq!(tab.title.as_deref(), Some("제목 \"따옴표\""));
        assert_eq!(tab.color.as_deref(), Some("blue"));
        assert_eq!(tab.scope.as_deref(), Some("/tmp/프로젝트"));
        assert!(tab.pinned);
        assert!(tab.zoomed_pane.is_some() && tab.focused_pane.is_some());
        let Node::Split {
            axis,
            ratio,
            second,
            ..
        } = &tab.root
        else {
            panic!("split root");
        };
        assert_eq!((*axis, *ratio), (Axis::Vertical, 0.375));
        let contents: Vec<&PaneContent> = second.leaves().into_iter().map(|(_, c)| c).collect();
        assert_eq!(
            contents,
            [
                &PaneContent::Editor {
                    path: "/tmp/프로젝트/main.rs".into()
                },
                &PaneContent::Diff {
                    root: "/tmp/프로젝트".into(),
                    path: "src/a b.rs".into(),
                    staged: true
                }
            ]
        );
        assert_eq!(layout.tabs[1].scope, None);
        assert_eq!(layout.active_scope.as_deref(), Some(""));
        assert_eq!(
            layout.dismissed_sessions,
            Some(vec!["w7".to_string(), "w8".to_string()])
        );
        // 다시 쓰고 다시 읽어도 같다(키 순서만 정렬로 바뀐다).
        assert_eq!(
            Arrangement::from_json(layout.to_json().as_bytes()),
            Some(layout)
        );
    }
}
