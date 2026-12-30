//! 사이드바 상태: 그룹·접힘·정렬·최근 활동.
//!
//! - 그룹 하나에 프로젝트(경로) 여러 개. 어느 그룹에도 없으면 "미분류". Home 은 그룹 밖 맨 위 고정.
//! - 그룹 순서 = 그룹 목록 순서, 그룹 안 프로젝트 순서 = 정렬 방식(수동이면 프로젝트 목록 순서).
//! - 검색: 이름·폴더 이름·브랜치(지금·워크트리) 부분 일치(대소문자 무시). 그룹 이름이 맞으면 그
//!   그룹 전체를 보인다. 검색 중에는 접힌 그룹도 편다. 결과 없는 그룹은 숨긴다.
//! - 저장: `workspace-sidebar.json`(이 앱만 쓰는 새 파일 — 기존 Mac 앱은 읽지 않아 되돌려도 무해).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use beamlink_protocol::{Json, Uuid, parse_json};

use super::projects::{Project, ProjectList};
use super::scan::RepoKind;

pub const FILE_NAME: &str = "workspace-sidebar.json";
/// 미분류 묶음의 접힘 키.
pub const UNGROUPED_KEY: &str = "ungrouped";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectOrder {
    #[default]
    Manual,
    Name,
    NameDescending,
    RecentlyActive,
    DateAdded,
}

impl ProjectOrder {
    pub const ALL: [Self; 5] = [
        Self::Manual,
        Self::Name,
        Self::NameDescending,
        Self::RecentlyActive,
        Self::DateAdded,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Name => "name",
            Self::NameDescending => "nameDescending",
            Self::RecentlyActive => "recentlyActive",
            Self::DateAdded => "dateAdded",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.key() == key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: Uuid,
    pub name: String,
    /// 프로젝트 경로(순서는 의미 없음 — 표시 순서는 정렬 방식).
    pub members: BTreeSet<String>,
}

/// 묶음 하나: 그룹 또는 미분류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Group(Uuid),
    Ungrouped,
}

impl Bucket {
    pub fn collapse_key(self) -> String {
        match self {
            Self::Group(id) => uuid_text(id),
            Self::Ungrouped => UNGROUPED_KEY.into(),
        }
    }
}

/// 화면에 그릴 묶음.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub bucket: Bucket,
    pub name: String,
    /// 보일 프로젝트(정렬·검색 반영, Home 제외).
    pub members: Vec<String>,
    /// 그룹 전체 멤버 수(검색과 무관).
    pub total: usize,
    /// 지금 펼쳐 그리는지(검색 중이면 항상).
    pub open: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarState {
    pub groups: Vec<Group>,
    /// 접힌 묶음 키.
    pub collapsed: BTreeSet<String>,
    pub order: ProjectOrder,
    /// 최근에 본 프로젝트(앞이 최근).
    pub recent: Vec<String>,
    /// 스캔으로 추가한 프로젝트: 종류와 그때 고른 폴더(계층 표시).
    pub kinds: BTreeMap<String, Scanned>,
    /// 프로젝트 색(팔레트 `#RRGGBB`).
    pub colors: BTreeMap<String, String>,
    /// 프로젝트 아이콘(SF Symbol 이름).
    pub icons: BTreeMap<String, String>,
    /// 사용자가 펼치거나 접은 행: `p:<프로젝트>`·`w:<워크트리 폴더>` → 펼침. 없으면 기본값.
    pub expanded: BTreeMap<String, bool>,
    /// Agents 섹션에서 사용자가 붙인 이름: 터미널 id → 이름.
    pub agent_aliases: BTreeMap<String, String>,
    /// Agents 섹션에 대기 중인 에이전트도 보인다(눈 단추).
    pub show_idle: bool,
    /// 아래 섹션의 끈 높이(기준 단위): 섹션 키 → 높이. 없으면 기본.
    pub section_heights: BTreeMap<String, f32>,
    /// Agents 섹션에서 "목록에서 정리"로 숨긴 XITA 하위 작업 id. 목록에서 사라진 id 는 거둔다.
    pub sub_hidden: BTreeSet<String>,
    /// 작업 완료 후 아직 확인하지 않은 에이전트(터미널 id → 완료 시각 epoch ms, 7일 보관).
    pub agent_unseen: BTreeMap<String, i64>,
}

/// 미확인 완료 에이전트 표시 보관 기간(7일, ms).
pub const UNSEEN_KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// 프로젝트 행 펼침 키.
pub fn project_key(path: &str) -> String {
    format!("p:{path}")
}

/// 워크트리 행 펼침 키.
pub fn worktree_key(path: &str) -> String {
    format!("w:{path}")
}

/// 스캔으로 추가된 프로젝트의 종류와 고른 폴더.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scanned {
    pub kind: RepoKind,
    /// 그 폴더 묶음 아래에 보인다. 다른 묶음으로 옮기면 지운다.
    pub root: Option<String>,
}

/// 프로젝트 색 팔레트(빨강·주황·노랑·초록·파랑·보라·분홍·회색).
pub const PALETTE: [&str; 8] = [
    "#FF5F57", "#FF9F0A", "#FEBC2E", "#30D158", "#0A84FF", "#BF5AF2", "#FF375F", "#808080",
];

/// 묶음 안 한 줄: 프로젝트(들여쓰기 단계) 또는 고른 폴더.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Project {
        path: String,
        depth: usize,
    },
    Folder {
        root: String,
        name: String,
        count: usize,
    },
}

/// 폴더 행의 접힘 키.
pub fn folder_key(root: &str) -> String {
    format!("f:{root}")
}

fn uuid_text(id: Uuid) -> String {
    id.hyphenated().to_string().to_uppercase()
}

/// 숫자 덩어리는 수로, 나머지는 대소문자 무시로 비교한다(Finder 와 비슷한 자연 정렬).
pub fn natural_compare(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(ch) = it.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(ch);
                        it.next();
                    }
                    digits
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

impl SidebarState {
    pub fn group_of(&self, path: &str) -> Option<Uuid> {
        self.groups
            .iter()
            .find(|g| g.members.contains(path))
            .map(|g| g.id)
    }

    /// 이름이 비면 만들지 않는다.
    pub fn create_group(&mut self, name: &str, id: Uuid) -> Option<Uuid> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        self.groups.push(Group {
            id,
            name: name.into(),
            members: BTreeSet::new(),
        });
        Some(id)
    }

    pub fn rename_group(&mut self, id: Uuid, name: &str) -> bool {
        let name = name.trim();
        match self.groups.iter_mut().find(|g| g.id == id) {
            Some(g) if !name.is_empty() => {
                g.name = name.into();
                true
            }
            _ => false,
        }
    }

    /// 그룹만 지운다. 안의 프로젝트는 미분류로 빠진다(프로젝트·폴더는 그대로).
    pub fn delete_group(&mut self, id: Uuid) -> usize {
        let Some(index) = self.groups.iter().position(|g| g.id == id) else {
            return 0;
        };
        let removed = self.groups.remove(index);
        self.collapsed.remove(&uuid_text(id));
        removed.members.len()
    }

    /// 프로젝트를 다른 묶음으로 옮기고, `anchor` 가 있으면 수동 순서에서 그 앞(뒤)에 둔다. 순서를 바꾸면
    /// 정렬은 수동이 된다. Home 은 순서를 바꾸지 않는다(항상 맨 위).
    pub fn move_project(
        &mut self,
        path: &str,
        to: Bucket,
        anchor: Option<(&str, bool)>,
        projects: &mut ProjectList,
        home: &str,
    ) {
        if projects.is_home(path, home) {
            return;
        }
        let from_bucket = self.group_of(path).map_or(Bucket::Ungrouped, Bucket::Group);
        if from_bucket != to
            && let Some(scanned) = self.kinds.get_mut(path)
        {
            // 고른 폴더 묶음을 떠났다: 그 폴더 행 아래에 더는 보이지 않는다.
            scanned.root = None;
        }
        for group in &mut self.groups {
            group.members.remove(path);
        }
        if let Bucket::Group(id) = to
            && let Some(group) = self.groups.iter_mut().find(|g| g.id == id)
        {
            group.members.insert(path.into());
        }
        let Some((anchor, after)) = anchor.filter(|(a, _)| *a != path) else {
            return;
        };
        let Some(from) = projects.projects.iter().position(|p| p.path == path) else {
            return;
        };
        let moving = projects.projects.remove(from);
        let at = projects
            .projects
            .iter()
            .position(|p| p.path == anchor)
            .map_or(projects.projects.len(), |i| i + usize::from(after));
        // Home 보다 앞으로는 가지 않는다.
        let first = usize::from(
            projects
                .projects
                .first()
                .is_some_and(|p| projects.is_home(&p.path, home)),
        );
        projects.projects.insert(at.max(first), moving);
        self.order = ProjectOrder::Manual;
    }

    /// 목록에서 지운 프로젝트의 흔적을 치운다.
    pub fn forget(&mut self, path: &str) {
        for group in &mut self.groups {
            group.members.remove(path);
        }
        self.recent.retain(|p| p != path);
        self.kinds.remove(path);
        self.colors.remove(path);
        self.icons.remove(path);
        self.expanded.remove(&project_key(path));
    }

    /// 묶음의 프로젝트를 줄로: 스캔으로 추가한 것만 계층을 쓴다 — 같은 묶음의 다른 프로젝트
    /// 안에 있으면 그 아래 한 단계 들여쓰고, 그런 부모가 없고 고른 폴더가 그 자신이 아니면 폴더 행 아래에
    /// 둔다. 다른 방법으로 추가한 프로젝트는 평평하게(`~` 같은 넓은 프로젝트가 나머지를 삼키지 않게).
    /// 검색 중이면 접힌 폴더도 편다.
    pub fn rows(&self, members: &[String], searching: bool) -> Vec<Row> {
        let under = |p: &str, q: &str| p.starts_with(&format!("{q}/"));
        let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
        let mut folder: BTreeMap<&str, &str> = BTreeMap::new();
        for p in members {
            let Some(scanned) = self.kinds.get(p) else {
                continue;
            };
            let best = members
                .iter()
                .filter(|q| *q != p && under(p, q))
                .max_by_key(|q| q.len());
            if let Some(q) = best {
                parent.insert(p, q);
            } else if let Some(root) = scanned.root.as_deref().filter(|r| r != p) {
                folder.insert(p, root);
            }
        }
        fn walk(
            path: &str,
            depth: usize,
            members: &[String],
            parent: &BTreeMap<&str, &str>,
            out: &mut Vec<Row>,
        ) {
            out.push(Row::Project {
                path: path.into(),
                depth,
            });
            for child in members
                .iter()
                .filter(|m| parent.get(m.as_str()) == Some(&path))
            {
                walk(child, depth + 1, members, parent, out);
            }
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for p in members {
            if parent.contains_key(p.as_str()) {
                continue;
            }
            let Some(root) = folder.get(p.as_str()).copied() else {
                walk(p, 0, members, &parent, &mut out);
                continue;
            };
            if !seen.insert(root) {
                continue;
            }
            let kids: Vec<&String> = members
                .iter()
                .filter(|m| {
                    !parent.contains_key(m.as_str()) && folder.get(m.as_str()) == Some(&root)
                })
                .collect();
            out.push(Row::Folder {
                root: root.into(),
                name: root
                    .rsplit('/')
                    .find(|s| !s.is_empty())
                    .unwrap_or(root)
                    .into(),
                count: kids.len(),
            });
            if searching || !self.collapsed.contains(&folder_key(root)) {
                for kid in kids {
                    walk(kid, 1, members, &parent, &mut out);
                }
            }
        }
        out
    }

    /// 프로젝트를 봤다(최근 활동 정렬).
    pub fn touch(&mut self, path: &str) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.into());
        self.recent.truncate(200);
    }

    pub fn toggle_collapsed(&mut self, key: &str) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.into());
        }
    }

    /// 정렬 방식대로(Home 제외).
    pub fn sorted<'a>(&self, projects: &'a ProjectList, home: &str) -> Vec<&'a Project> {
        let mut list: Vec<&Project> = projects
            .projects
            .iter()
            .filter(|p| !projects.is_home(&p.path, home))
            .collect();
        match self.order {
            ProjectOrder::Manual => {}
            ProjectOrder::Name => list.sort_by(|a, b| natural_compare(&a.name, &b.name)),
            ProjectOrder::NameDescending => {
                list.sort_by(|a, b| natural_compare(&b.name, &a.name));
            }
            ProjectOrder::RecentlyActive => list.sort_by_key(|p| {
                self.recent
                    .iter()
                    .position(|r| *r == p.path)
                    .unwrap_or(usize::MAX)
            }),
            ProjectOrder::DateAdded => {
                list.sort_by(|a, b| a.added_at.total_cmp(&b.added_at));
            }
        }
        list
    }

    /// 화면 묶음. `branches` 는 프로젝트의 브랜치들(지금·워크트리).
    pub fn sections(
        &self,
        projects: &ProjectList,
        home: &str,
        query: &str,
        branches: &dyn Fn(&str) -> Vec<String>,
        ungrouped_name: &str,
    ) -> Vec<Section> {
        let query = query.trim().to_lowercase();
        let searching = !query.is_empty();
        let matches = |p: &Project| {
            !searching
                || [p.name.clone(), base_name(&p.path).to_string()]
                    .into_iter()
                    .chain(branches(&p.path))
                    .any(|v| v.to_lowercase().contains(&query))
        };
        let sorted = self.sorted(projects, home);
        let mut out = Vec::new();
        for group in &self.groups {
            let all: Vec<&Project> = sorted
                .iter()
                .copied()
                .filter(|p| group.members.contains(&p.path))
                .collect();
            let whole = searching && group.name.to_lowercase().contains(&query);
            let members: Vec<String> = all
                .iter()
                .filter(|p| !searching || whole || matches(p))
                .map(|p| p.path.clone())
                .collect();
            if searching && members.is_empty() {
                continue;
            }
            let bucket = Bucket::Group(group.id);
            out.push(Section {
                bucket,
                name: group.name.clone(),
                members,
                total: all.len(),
                open: searching || !self.collapsed.contains(&bucket.collapse_key()),
            });
        }
        let loose: Vec<&Project> = sorted
            .iter()
            .copied()
            .filter(|p| self.group_of(&p.path).is_none())
            .collect();
        let shown: Vec<String> = loose
            .iter()
            .filter(|p| matches(p))
            .map(|p| p.path.clone())
            .collect();
        if !shown.is_empty() || (!searching && self.groups.is_empty()) {
            out.push(Section {
                bucket: Bucket::Ungrouped,
                name: ungrouped_name.into(),
                members: shown,
                total: loose.len(),
                open: searching || !self.collapsed.contains(UNGROUPED_KEY),
            });
        }
        out
    }

    pub fn to_json(&self) -> String {
        let s = |t: &str| Json::String(t.into());
        let groups = self
            .groups
            .iter()
            .map(|g| {
                Json::Object(vec![
                    ("id".into(), s(&uuid_text(g.id))),
                    (
                        "members".into(),
                        Json::Array(g.members.iter().map(|m| s(m)).collect()),
                    ),
                    ("name".into(), s(&g.name)),
                ])
            })
            .collect();
        let map = |m: &BTreeMap<String, String>| {
            Json::Object(m.iter().map(|(k, v)| (k.clone(), s(v))).collect())
        };
        let kinds = Json::Object(
            self.kinds
                .iter()
                .map(|(path, scanned)| {
                    let mut fields = vec![("kind".to_string(), s(scanned.kind.key()))];
                    if let Some(root) = &scanned.root {
                        fields.push(("root".into(), s(root)));
                    }
                    (path.clone(), Json::Object(fields))
                })
                .collect(),
        );
        Json::Object(vec![
            ("agentAliases".into(), map(&self.agent_aliases)),
            (
                "agentUnseen".into(),
                Json::Object(
                    self.agent_unseen
                        .iter()
                        .map(|(k, ts)| (k.clone(), Json::Number(ts.to_string())))
                        .collect(),
                ),
            ),
            (
                "collapsed".into(),
                Json::Array(self.collapsed.iter().map(|c| s(c)).collect()),
            ),
            ("colors".into(), map(&self.colors)),
            (
                "expanded".into(),
                Json::Object(
                    self.expanded
                        .iter()
                        .map(|(k, v)| (k.clone(), Json::Bool(*v)))
                        .collect(),
                ),
            ),
            ("groups".into(), Json::Array(groups)),
            ("icons".into(), map(&self.icons)),
            ("kinds".into(), kinds),
            ("order".into(), s(self.order.key())),
            (
                "recent".into(),
                Json::Array(self.recent.iter().map(|r| s(r)).collect()),
            ),
            (
                "sectionHeights".into(),
                Json::Object(
                    self.section_heights
                        .iter()
                        .map(|(k, h)| (k.clone(), Json::Number(format!("{}", h.round()))))
                        .collect(),
                ),
            ),
            ("showIdle".into(), Json::Bool(self.show_idle)),
            (
                "subHidden".into(),
                Json::Array(self.sub_hidden.iter().map(|c| s(c)).collect()),
            ),
        ])
        .to_compact_string()
    }

    /// 읽을 수 있는 만큼 읽는다(모르는 값·틀린 항목은 건너뛴다 — 이 파일은 우리만 쓴다).
    pub fn from_json(bytes: &[u8]) -> Self {
        let Ok(root) = parse_json(bytes) else {
            return Self::default();
        };
        let strings = |key: &str| -> Vec<String> {
            match root.get(key) {
                Some(Json::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let groups = match root.get("groups") {
            Some(Json::Array(items)) => items
                .iter()
                .filter_map(|g| {
                    Some(Group {
                        id: Uuid::parse_str(g.get("id")?.as_str()?).ok()?,
                        name: g.get("name")?.as_str()?.to_string(),
                        members: match g.get("members") {
                            Some(Json::Array(m)) => m
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect(),
                            _ => BTreeSet::new(),
                        },
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            groups,
            collapsed: strings("collapsed").into_iter().collect(),
            order: root
                .get("order")
                .and_then(Json::as_str)
                .and_then(ProjectOrder::from_key)
                .unwrap_or_default(),
            recent: strings("recent"),
            kinds: match root.get("kinds") {
                Some(Json::Object(items)) => items
                    .iter()
                    .filter_map(|(path, v)| {
                        Some((
                            path.clone(),
                            Scanned {
                                kind: RepoKind::from_key(v.get("kind")?.as_str()?)?,
                                root: v.get("root").and_then(Json::as_str).map(str::to_string),
                            },
                        ))
                    })
                    .collect(),
                _ => BTreeMap::new(),
            },
            colors: string_map(root.get("colors")),
            icons: string_map(root.get("icons")),
            expanded: match root.get("expanded") {
                Some(Json::Object(items)) => items
                    .iter()
                    .filter_map(|(k, v)| match v {
                        Json::Bool(b) => Some((k.clone(), *b)),
                        _ => None,
                    })
                    .collect(),
                _ => BTreeMap::new(),
            },
            agent_aliases: string_map(root.get("agentAliases")),
            show_idle: matches!(root.get("showIdle"), Some(Json::Bool(true))),
            section_heights: match root.get("sectionHeights") {
                Some(Json::Object(items)) => items
                    .iter()
                    .filter_map(|(k, v)| match v {
                        Json::Number(n) => n
                            .parse::<f32>()
                            .ok()
                            .filter(|h| h.is_finite() && *h > 0.0)
                            .map(|h| (k.clone(), h)),
                        _ => None,
                    })
                    .collect(),
                _ => BTreeMap::new(),
            },
            sub_hidden: strings("subHidden").into_iter().collect(),
            agent_unseen: match root.get("agentUnseen") {
                Some(Json::Object(items)) => items
                    .iter()
                    .filter_map(|(k, v)| match v {
                        Json::Number(n) => n
                            .parse::<i64>()
                            .ok()
                            .filter(|ts| *ts > 0)
                            .map(|ts| (k.clone(), ts)),
                        _ => None,
                    })
                    .collect(),
                _ => BTreeMap::new(),
            },
        }
    }
}

fn string_map(value: Option<&Json>) -> BTreeMap<String, String> {
    match value {
        Some(Json::Object(items)) => items
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect(),
        _ => BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/h";

    fn projects() -> ProjectList {
        let mut list = ProjectList::default();
        for (path, added) in [
            ("/r/beta", 3.0),
            ("/r/alpha10", 1.0),
            ("/r/alpha2", 2.0),
            ("/r/gamma", 4.0),
        ] {
            list.add(path, HOME, added);
        }
        list.ensure_home(HOME, 0.0);
        list
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn names(list: &[&Project]) -> Vec<String> {
        list.iter().map(|p| p.name.clone()).collect()
    }

    #[test]
    fn five_orders_keep_home_out() {
        let list = projects();
        let mut state = SidebarState::default();
        assert_eq!(
            names(&state.sorted(&list, HOME)),
            ["beta", "alpha10", "alpha2", "gamma"]
        );
        state.order = ProjectOrder::Name;
        assert_eq!(
            names(&state.sorted(&list, HOME)),
            ["alpha2", "alpha10", "beta", "gamma"]
        );
        state.order = ProjectOrder::NameDescending;
        assert_eq!(
            names(&state.sorted(&list, HOME)),
            ["gamma", "beta", "alpha10", "alpha2"]
        );
        state.order = ProjectOrder::DateAdded;
        assert_eq!(
            names(&state.sorted(&list, HOME)),
            ["alpha10", "alpha2", "beta", "gamma"]
        );
        state.order = ProjectOrder::RecentlyActive;
        state.touch("/r/beta");
        state.touch("/r/gamma");
        assert_eq!(
            names(&state.sorted(&list, HOME)),
            ["gamma", "beta", "alpha10", "alpha2"]
        );
    }

    #[test]
    fn natural_order_compares_numbers_as_numbers() {
        assert_eq!(natural_compare("file2", "file10"), Ordering::Less);
        assert_eq!(natural_compare("Beta", "alpha"), Ordering::Greater);
        assert_eq!(natural_compare("a", "ab"), Ordering::Less);
        assert_eq!(natural_compare("x007", "x7"), Ordering::Less);
    }

    #[test]
    fn groups_ungrouped_and_search() {
        let list = projects();
        let mut state = SidebarState::default();
        let work = state.create_group(" Work ", id(1)).unwrap();
        assert!(state.create_group("  ", id(2)).is_none());
        let mut list2 = list.clone();
        state.move_project("/r/beta", Bucket::Group(work), None, &mut list2, HOME);
        state.move_project("/r/gamma", Bucket::Group(work), None, &mut list2, HOME);
        let no_branches = |_: &str| Vec::new();
        let sections = state.sections(&list2, HOME, "", &no_branches, "미분류");
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].name, "Work");
        assert_eq!(sections[0].members, ["/r/beta", "/r/gamma"]);
        assert_eq!(sections[1].bucket, Bucket::Ungrouped);
        assert_eq!(sections[1].members, ["/r/alpha10", "/r/alpha2"]);
        // 이름 검색: 미분류만 남는다.
        let found = state.sections(&list2, HOME, "ALPHA2", &no_branches, "미분류");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].members, ["/r/alpha2"]);
        // 그룹 이름이 맞으면 그 그룹 전체.
        let whole = state.sections(&list2, HOME, "wor", &no_branches, "미분류");
        assert_eq!(whole[0].members.len(), 2);
        // 브랜치 검색, 접힌 그룹도 검색 중에는 편다.
        state.toggle_collapsed(&Bucket::Group(work).collapse_key());
        let branch = |p: &str| {
            if p == "/r/gamma" {
                vec!["feature/login".to_string()]
            } else {
                Vec::new()
            }
        };
        let by_branch = state.sections(&list2, HOME, "login", &branch, "미분류");
        assert_eq!(by_branch.len(), 1);
        assert!(by_branch[0].open);
        assert!(!state.sections(&list2, HOME, "", &branch, "미분류")[0].open);
        assert!(
            state
                .sections(&list2, HOME, "zzz", &branch, "미분류")
                .is_empty()
        );
        // 그룹이 없으면 빈 미분류라도 보인다.
        assert_eq!(
            SidebarState::default()
                .sections(&ProjectList::default(), HOME, "", &no_branches, "미분류")
                .len(),
            1
        );
    }

    #[test]
    fn moving_reorders_manually_but_never_above_home() {
        let mut list = projects();
        let mut state = SidebarState {
            order: ProjectOrder::Name,
            ..SidebarState::default()
        };
        state.move_project(
            "/r/gamma",
            Bucket::Ungrouped,
            Some(("/r/beta", false)),
            &mut list,
            HOME,
        );
        assert_eq!(state.order, ProjectOrder::Manual);
        let paths: Vec<&str> = list.projects.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            ["/h", "/r/gamma", "/r/beta", "/r/alpha10", "/r/alpha2"]
        );
        // Home 은 움직이지 않는다.
        state.move_project(
            "/h",
            Bucket::Ungrouped,
            Some(("/r/alpha2", true)),
            &mut list,
            HOME,
        );
        assert_eq!(list.projects[0].path, "/h");
        // Home 앞으로 넣으려 해도 Home 뒤.
        state.move_project(
            "/r/alpha2",
            Bucket::Ungrouped,
            Some(("/h", false)),
            &mut list,
            HOME,
        );
        assert_eq!(list.projects[0].path, "/h");
        assert_eq!(list.projects[1].path, "/r/alpha2");
    }

    #[test]
    fn deleting_a_group_keeps_its_projects() {
        let mut list = projects();
        let mut state = SidebarState::default();
        let g = state.create_group("G", id(7)).unwrap();
        state.move_project("/r/beta", Bucket::Group(g), None, &mut list, HOME);
        state.toggle_collapsed(&Bucket::Group(g).collapse_key());
        assert_eq!(state.delete_group(g), 1);
        assert!(state.groups.is_empty());
        assert!(state.collapsed.is_empty());
        assert_eq!(list.projects.len(), 5);
        assert!(state.group_of("/r/beta").is_none());
        assert!(!state.rename_group(g, "x"));
    }

    #[test]
    fn state_round_trips_and_tolerates_junk() {
        let mut state = SidebarState::default();
        let g = state.create_group("팀 / 2", id(3)).unwrap();
        state.groups[0].members.insert("/r/a".into());
        state.collapsed.insert(Bucket::Group(g).collapse_key());
        state.order = ProjectOrder::DateAdded;
        state.touch("/r/a");
        state.kinds.insert(
            "/r/a".into(),
            Scanned {
                kind: RepoKind::Submodule,
                root: Some("/r".into()),
            },
        );
        state.kinds.insert(
            "/r/b".into(),
            Scanned {
                kind: RepoKind::Repo,
                root: None,
            },
        );
        state.colors.insert("/r/a".into(), PALETTE[4].into());
        state.icons.insert("/r/a".into(), "star".into());
        state.expanded.insert(project_key("/r/a"), false);
        state
            .expanded
            .insert(worktree_key("/r/a.worktrees/x"), true);
        state.agent_aliases.insert("w3".into(), "리뷰 봇".into());
        state.show_idle = true;
        state.section_heights.insert("agents".into(), 120.0);
        state.sub_hidden.insert("1a242bf8fc1-f7bc02".into());
        assert_eq!(SidebarState::from_json(state.to_json().as_bytes()), state);
        let junk = SidebarState::from_json(br#"{"order":"weird","groups":[{"id":"no"},{"id":"00000000-0000-0000-0000-000000000001","name":"ok"}],"sectionHeights":{"agents":"x","other":-3,"ok":90.4},"showIdle":1}"#);
        assert_eq!(junk.order, ProjectOrder::Manual);
        assert_eq!(junk.groups.len(), 1);
        assert_eq!(
            junk.section_heights.into_iter().collect::<Vec<_>>(),
            [("ok".to_string(), 90.4)]
        );
        assert!(!junk.show_idle);
        assert_eq!(
            SidebarState::from_json(b"not json"),
            SidebarState::default()
        );
    }

    fn scanned(state: &mut SidebarState, path: &str, root: &str) {
        state.kinds.insert(
            path.into(),
            Scanned {
                kind: RepoKind::Repo,
                root: Some(root.into()),
            },
        );
    }

    #[test]
    fn scanned_projects_nest_under_parents_and_folders() {
        let mut state = SidebarState::default();
        // /w 를 골라 스캔: /w/app 과 그 서브모듈, /w/lib. /x 는 손으로 추가(계층 없음).
        scanned(&mut state, "/w/app", "/w");
        scanned(&mut state, "/w/app/libs/core", "/w");
        scanned(&mut state, "/w/lib", "/w");
        let members: Vec<String> = ["/w/app", "/w/app/libs/core", "/w/lib", "/x"]
            .map(String::from)
            .to_vec();
        let rows = state.rows(&members, false);
        assert_eq!(
            rows,
            [
                Row::Folder {
                    root: "/w".into(),
                    name: "w".into(),
                    count: 2
                },
                Row::Project {
                    path: "/w/app".into(),
                    depth: 1
                },
                Row::Project {
                    path: "/w/app/libs/core".into(),
                    depth: 2
                },
                Row::Project {
                    path: "/w/lib".into(),
                    depth: 1
                },
                Row::Project {
                    path: "/x".into(),
                    depth: 0
                },
            ]
        );
        // 폴더를 접으면 안은 숨지만, 검색 중이면 편다.
        state.toggle_collapsed(&folder_key("/w"));
        assert_eq!(state.rows(&members, false).len(), 2);
        assert_eq!(state.rows(&members, true).len(), 5);
        // 손으로 추가한 /w 자신은 평평하게 남고, 스캔한 /w/app 만 그 아래로 들어간다.
        let with_root: Vec<String> = ["/w", "/w/app"].map(String::from).to_vec();
        let mut flat = SidebarState::default();
        scanned(&mut flat, "/w/app", "/w");
        assert_eq!(
            flat.rows(&with_root, false),
            [
                Row::Project {
                    path: "/w".into(),
                    depth: 0
                },
                Row::Project {
                    path: "/w/app".into(),
                    depth: 1
                },
            ]
        );
    }

    #[test]
    fn moving_out_of_the_group_drops_the_folder_and_forget_clears_everything() {
        let mut list = projects();
        let mut state = SidebarState::default();
        let g = state.create_group("G", id(1)).unwrap();
        state.move_project("/r/beta", Bucket::Group(g), None, &mut list, HOME);
        scanned(&mut state, "/r/beta", "/r");
        state.move_project(
            "/r/beta",
            Bucket::Group(g),
            Some(("/r/gamma", false)),
            &mut list,
            HOME,
        );
        assert_eq!(
            state.kinds["/r/beta"].root.as_deref(),
            Some("/r"),
            "same group keeps it"
        );
        state.move_project("/r/beta", Bucket::Ungrouped, None, &mut list, HOME);
        assert_eq!(state.kinds["/r/beta"].root, None);
        state.colors.insert("/r/beta".into(), PALETTE[0].into());
        state.forget("/r/beta");
        assert!(state.kinds.is_empty() && state.colors.is_empty());
    }
}
