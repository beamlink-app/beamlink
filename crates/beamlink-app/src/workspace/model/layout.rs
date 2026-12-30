//! 탭 하나의 분할 트리.
//!
//! - 잎은 페인(id + 보여 주는 것), 분할은 축·비율·두 자식. 디스크 형식은 기존 Mac 앱의
//!   `workspace-layout.json` 과 같다([`super::state`]).
//! - 분할 동작은 워크스페이스 UI 기준: 비율 0.15~0.85, 방향 이웃은 맞닿은 변·겹침이 있는 것 중
//!   가운데가 가장 가까운 것, 가장자리에 붙이기(dock)는 같은 축으로 이어진 분할을 한 줄로 보고
//!   그 줄에 끼우며, 바뀐 줄만 균형 있게 다시 접는다.

use beamlink_protocol::Uuid;

pub const MIN_RATIO: f64 = 0.15;
pub const MAX_RATIO: f64 = 0.85;

/// 가로(나란히, 세로 구분선) / 세로(위아래).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Up | Self::Down => Axis::Vertical,
        }
    }

    /// 오른쪽·아래면 뒤쪽.
    fn after(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

/// 페인이 보여 주는 것.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PaneContent {
    Terminal(String),
    /// 원격 머신(`workspace-machines.json` 의 머신 id)의 터미널. 레이아웃 파일에는 `terminal` 에 선택 키 `machine` 을
    /// 더해 쓴다(키가 없으면 이 Mac 터미널 — 옛 파일 그대로).
    RemoteTerminal {
        machine: String,
        id: String,
    },
    Editor {
        path: String,
    },
    Diff {
        root: String,
        path: String,
        staged: bool,
    },
    /// 내장 deck 탭: `view` = issues·deploys·cleanup·notes·board, `root` = 그 폴더.
    /// 레이아웃 파일에는 쓰지 않는다(현행 Swift 가 모르는 종류라 왕복 계약을 깨므로 — `Arrangement::persistable`).
    Deck {
        view: String,
        root: String,
    },
}

impl PaneContent {
    pub fn terminal_id(&self) -> Option<&str> {
        match self {
            Self::Terminal(id) => Some(id),
            _ => None,
        }
    }

    /// 에디터·diff 가 여는 파일 경로.
    pub fn file_path(&self) -> Option<String> {
        match self {
            Self::Editor { path } => Some(path.clone()),
            Self::Diff { root, path, .. } => {
                Some(std::path::Path::new(root).join(path).display().to_string())
            }
            Self::Terminal(_) | Self::RemoteTerminal { .. } | Self::Deck { .. } => None,
        }
    }

    /// 원격 터미널이면 (머신 id, 터미널 id). 이 Mac 터미널은 [`Self::terminal_id`].
    pub fn remote_terminal(&self) -> Option<(&str, &str)> {
        match self {
            Self::RemoteTerminal { machine, id } => Some((machine, id)),
            _ => None,
        }
    }

    /// 터미널 페인인가(이 Mac·원격).
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal(_) | Self::RemoteTerminal { .. })
    }

    /// 레이아웃 파일에 남기는 페인인가(deck 탭은 일시 탭).
    pub fn is_persisted(&self) -> bool {
        !matches!(self, Self::Deck { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Leaf {
        id: Uuid,
        content: PaneContent,
    },
    Split {
        id: Uuid,
        axis: Axis,
        ratio: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// 단위 정사각형 안의 사각형 [x, y, w, h].
pub type Rect = [f64; 4];

impl Node {
    pub fn leaf(id: Uuid, content: PaneContent) -> Self {
        Self::Leaf { id, content }
    }

    pub fn id(&self) -> Uuid {
        match self {
            Self::Leaf { id, .. } | Self::Split { id, .. } => *id,
        }
    }

    /// 잎(페인 id, 내용)을 왼쪽·위부터.
    pub fn leaves(&self) -> Vec<(Uuid, &PaneContent)> {
        let mut out = Vec::new();
        self.each_leaf(&mut |id, content| out.push((id, content)));
        out
    }

    fn each_leaf<'a>(&'a self, f: &mut impl FnMut(Uuid, &'a PaneContent)) {
        match self {
            Self::Leaf { id, content } => f(*id, content),
            Self::Split { first, second, .. } => {
                first.each_leaf(f);
                second.each_leaf(f);
            }
        }
    }

    pub fn contains(&self, pane: Uuid) -> bool {
        self.content(pane).is_some()
    }

    pub fn content(&self, pane: Uuid) -> Option<&PaneContent> {
        match self {
            Self::Leaf { id, content } => (*id == pane).then_some(content),
            Self::Split { first, second, .. } => {
                first.content(pane).or_else(|| second.content(pane))
            }
        }
    }

    pub fn terminal_id(&self, pane: Uuid) -> Option<&str> {
        self.content(pane)?.terminal_id()
    }

    /// `pane` 을 둘로 나눠 `edge` 쪽에 새 페인을 둔다(왼쪽·위면 앞, 아니면 뒤). 없으면 그대로.
    pub fn split(&mut self, pane: Uuid, edge: Direction, new_leaf: Node, split_id: Uuid) -> bool {
        match self {
            Self::Leaf { id, .. } if *id == pane => {
                let old = std::mem::replace(self, new_leaf.clone());
                let (first, second) = if edge.after() {
                    (old, new_leaf)
                } else {
                    (new_leaf, old)
                };
                *self = Self::Split {
                    id: split_id,
                    axis: edge.axis(),
                    ratio: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split(pane, edge, new_leaf.clone(), split_id)
                    || second.split(pane, edge, new_leaf, split_id)
            }
        }
    }

    /// `pane` 을 뺀다. 형제가 부모 자리를 차지한다. 트리에 그 페인뿐이면 None.
    pub fn removing(&self, pane: Uuid) -> Option<Node> {
        match self {
            Self::Leaf { id, .. } => (*id != pane).then(|| self.clone()),
            Self::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => match (first.removing(pane), second.removing(pane)) {
                (Some(a), Some(b)) => Some(Self::Split {
                    id: *id,
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    pub fn set_content(&mut self, pane: Uuid, new: PaneContent) {
        self.each_leaf_mut(&mut |id, content| {
            if id == pane {
                *content = new.clone();
            }
        });
    }

    fn each_leaf_mut(&mut self, f: &mut impl FnMut(Uuid, &mut PaneContent)) {
        match self {
            Self::Leaf { id, content } => f(*id, content),
            Self::Split { first, second, .. } => {
                first.each_leaf_mut(f);
                second.each_leaf_mut(f);
            }
        }
    }

    /// 두 페인이 보여 주는 것을 바꾼다(페인 자리·id 는 그대로).
    pub fn swap_contents(&mut self, a: Uuid, b: Uuid) {
        let (Some(ca), Some(cb)) = (self.content(a).cloned(), self.content(b).cloned()) else {
            return;
        };
        self.each_leaf_mut(&mut |id, content| {
            if id == a {
                *content = cb.clone();
            } else if id == b {
                *content = ca.clone();
            }
        });
    }

    /// 분할 하나의 비율(0.15~0.85 로 자른다). 그 분할이 없거나 값이 유한하지 않으면 false.
    pub fn set_ratio(&mut self, split: Uuid, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                id,
                ratio,
                first,
                second,
                ..
            } => {
                if *id == split {
                    *ratio = value.clamp(MIN_RATIO, MAX_RATIO);
                    return true;
                }
                first.set_ratio(split, value) || second.set_ratio(split, value)
            }
        }
    }

    /// 키보드 크기 조절: `pane` 을 감싼 가장 가까운 같은 축 분할의 비율을 `step` 만큼 옮긴다
    /// (왼쪽·위는 줄이고 오른쪽·아래는 늘린다). 실제로 움직였으면 true.
    pub fn resize(&mut self, pane: Uuid, direction: Direction, step: f64) -> bool {
        self.resize_inner(pane, direction, step) == Some(true)
    }

    fn resize_inner(&mut self, pane: Uuid, direction: Direction, step: f64) -> Option<bool> {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } = self
        else {
            return None;
        };
        let inside = if first.contains(pane) {
            first
        } else if second.contains(pane) {
            second
        } else {
            return None;
        };
        if let Some(done) = inside.resize_inner(pane, direction, step) {
            return Some(done);
        }
        if *axis != direction.axis() {
            return None;
        }
        if !step.is_finite() {
            return Some(false);
        }
        let delta = if direction.after() { step } else { -step };
        let next = (*ratio + delta).clamp(MIN_RATIO, MAX_RATIO);
        let moved = (next - *ratio).abs() > f64::from(f32::EPSILON);
        *ratio = next;
        Some(moved)
    }

    /// 비율이 모두 유한하고 범위 안이다.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Leaf { .. } => true,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                ratio.is_finite()
                    && (MIN_RATIO..=MAX_RATIO).contains(ratio)
                    && first.is_valid()
                    && second.is_valid()
            }
        }
    }

    /// 잎마다 단위 정사각형 안의 사각형.
    pub fn frames(&self) -> Vec<(Uuid, Rect)> {
        let mut out = Vec::new();
        self.lay_out([0.0, 0.0, 1.0, 1.0], &mut out);
        out
    }

    fn lay_out(&self, rect: Rect, out: &mut Vec<(Uuid, Rect)>) {
        match self {
            Self::Leaf { id, .. } => out.push((*id, rect)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let [x, y, w, h] = rect;
                let (a, b) = match axis {
                    Axis::Horizontal => (
                        [x, y, w * ratio, h],
                        [x + w * ratio, y, w * (1.0 - ratio), h],
                    ),
                    Axis::Vertical => (
                        [x, y, w, h * ratio],
                        [x, y + h * ratio, w, h * (1.0 - ratio)],
                    ),
                };
                first.lay_out(a, out);
                second.lay_out(b, out);
            }
        }
    }

    /// `direction` 쪽 이웃: 그쪽 변에 맞닿고 옆 방향으로 겹치는 페인 중 가운데가 가장 가까운 것.
    pub fn neighbor(&self, pane: Uuid, direction: Direction) -> Option<Uuid> {
        const TOUCH: f64 = 1e-5;
        let frames = self.frames();
        let &(_, [x, y, w, h]) = frames.iter().find(|(id, _)| *id == pane)?;
        frames
            .iter()
            .filter(|(id, _)| *id != pane)
            .filter_map(|&(id, [ox, oy, ow, oh])| {
                let (gap, overlap, offset) = match direction {
                    Direction::Left => (
                        x - (ox + ow),
                        (y + h).min(oy + oh) - y.max(oy),
                        (y + h / 2.0 - oy - oh / 2.0).abs(),
                    ),
                    Direction::Right => (
                        ox - (x + w),
                        (y + h).min(oy + oh) - y.max(oy),
                        (y + h / 2.0 - oy - oh / 2.0).abs(),
                    ),
                    Direction::Up => (
                        y - (oy + oh),
                        (x + w).min(ox + ow) - x.max(ox),
                        (x + w / 2.0 - ox - ow / 2.0).abs(),
                    ),
                    Direction::Down => (
                        oy - (y + h),
                        (x + w).min(ox + ow) - x.max(ox),
                        (x + w / 2.0 - ox - ow / 2.0).abs(),
                    ),
                };
                (gap.abs() < TOUCH && overlap > 0.0).then_some((id, offset))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    /// 닫힌 페인 대신 갈 곳: 오른쪽 → 왼쪽 → 아래 → 위 순으로 처음 있는 이웃.
    pub fn nearest(&self, pane: Uuid) -> Option<Uuid> {
        [
            Direction::Right,
            Direction::Left,
            Direction::Down,
            Direction::Up,
        ]
        .into_iter()
        .find_map(|d| self.neighbor(pane, d))
    }
}

// ── 가장자리에 붙이기·균등 분배 ─────────────────────────────────────────────
//
// 같은 축으로 이어진 분할을 한 "줄"(members, 각자 크기 비율)로 편다. 손대지 않은 줄은 원래
// 이진 모양(분할 id·비율)으로 되돌리고, 바뀐 줄은 누적 크기가 절반에 가장 가까운 곳에서 나눠
// 균형 있게 다시 접는다(새 분할에는 새 id).

enum Row {
    Pane(Node),
    Line(Line),
}

struct Line {
    axis: Axis,
    members: Vec<(f64, Row)>,
    /// 원래 이진 모양(바뀌면 None).
    shape: Option<Shape>,
}

enum Shape {
    Member,
    Split {
        id: Uuid,
        ratio: f64,
        first: Box<Shape>,
        second: Box<Shape>,
    },
}

impl Row {
    fn from_node(node: &Node) -> Self {
        match node {
            Node::Leaf { .. } => Self::Pane(node.clone()),
            Node::Split { axis, .. } => {
                let mut members = Vec::new();
                let shape = Shape::flatten(node, *axis, 1.0, &mut members);
                Self::Line(Line {
                    axis: *axis,
                    members,
                    shape: Some(shape),
                })
            }
        }
    }

    fn into_node(self, new_id: &mut dyn FnMut() -> Uuid) -> Option<Node> {
        match self {
            Self::Pane(node) => Some(node),
            Self::Line(Line {
                axis,
                members,
                shape: Some(shape),
            }) => shape.fold(axis, &mut members.into_iter(), new_id),
            Self::Line(Line {
                axis,
                members,
                shape: None,
            }) => fold_balanced(axis, members, new_id),
        }
    }

    fn is_pane(&self, pane: Uuid) -> bool {
        matches!(self, Self::Pane(node) if node.id() == pane)
    }

    fn axis(&self) -> Option<Axis> {
        match self {
            Self::Pane(_) => None,
            Self::Line(line) => Some(line.axis),
        }
    }

    fn path_to(&self, pane: Uuid) -> Option<Vec<usize>> {
        match self {
            Self::Pane(node) => (node.id() == pane).then(Vec::new),
            Self::Line(line) => line.members.iter().enumerate().find_map(|(i, (_, row))| {
                let mut path = row.path_to(pane)?;
                path.insert(0, i);
                Some(path)
            }),
        }
    }

    fn at(&self, path: &[usize]) -> Option<&Self> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => match self {
                Self::Line(line) => line.members.get(*i)?.1.at(rest),
                Self::Pane(_) => None,
            },
        }
    }

    fn at_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => match self {
                Self::Line(line) => line.members.get_mut(*i)?.1.at_mut(rest),
                Self::Pane(_) => None,
            },
        }
    }

    /// `axis` 방향으로 늘어선 칸 수(`without` 은 세지 않는다).
    fn lanes(&self, axis: Axis, without: Uuid) -> f64 {
        match self {
            Self::Pane(node) => f64::from(u8::from(node.id() != without)),
            Self::Line(line) => {
                let each = line.members.iter().map(|(_, row)| row.lanes(axis, without));
                if line.axis == axis {
                    each.sum()
                } else {
                    each.fold(0.0, f64::max)
                }
            }
        }
    }

    /// 붙일 수 있는 깊이들: 기준 페인 자신, 그리고 바깥으로 나가며 다른 축 줄(그 줄의 바깥쪽
    /// 가장자리까지 막힘 없이 닿는 동안).
    fn levels(&self, anchor: Uuid, edge: Direction) -> Vec<Vec<usize>> {
        let Some(path) = self.path_to(anchor) else {
            return Vec::new();
        };
        let mut levels = vec![path.clone()];
        for depth in (0..path.len()).rev() {
            let Some(Self::Line(line)) = self.at(&path[..depth]) else {
                break;
            };
            if line.axis != edge.axis() {
                levels.push(path[..depth].to_vec());
                continue;
            }
            let end = if edge.after() {
                line.members.len().checked_sub(1)
            } else {
                Some(0)
            };
            if Some(path[depth]) != end {
                break;
            }
        }
        levels
    }

    /// 다른 축 두 칸 줄이고 그중 하나가 `pane` 이면, `pane` 이 빠질 때 그 줄이 없어진다.
    fn dissolves_without(&self, path: &[usize], pane: Uuid, axis: Axis) -> bool {
        matches!(self.at(path), Some(Self::Line(line))
            if line.axis != axis
                && line.members.len() == 2
                && line.members.iter().any(|(_, row)| row.is_pane(pane)))
    }

    fn wrap(&mut self, axis: Axis) {
        let inner = std::mem::replace(
            self,
            Self::Line(Line {
                axis,
                members: Vec::new(),
                shape: None,
            }),
        );
        if let Self::Line(line) = self {
            line.members.push((1.0, inner));
        }
    }

    /// 경로의 칸을 뺀다. 한 칸 남은 줄은 그 칸으로 바뀌고, 아니면 크기를 다시 맞춘다.
    fn remove_at(&mut self, path: &[usize]) -> Option<Row> {
        let (index, parent) = path.split_last()?;
        let node = self.at_mut(parent)?;
        let Self::Line(line) = node else {
            return None;
        };
        if *index >= line.members.len() {
            return None;
        }
        let (_, removed) = line.members.remove(*index);
        if line.members.len() == 1 {
            let (_, only) = line.members.pop()?;
            *node = only;
        } else {
            let total: f64 = line.members.iter().map(|(size, _)| size).sum();
            for (size, _) in &mut line.members {
                *size /= total;
            }
            line.shape = None;
        }
        Some(removed)
    }

    /// `moving` 을 `target` 의 `edge` 쪽에 붙인다. 이미 트리 안의 페인이면 옮긴다.
    /// 아무것도 바뀌지 않으면 Some(false), 붙일 수 없으면 None.
    fn dock(&mut self, moving: Node, target: &[usize], edge: Direction) -> Option<bool> {
        let pane = moving.id();
        let axis = edge.axis();
        let after = usize::from(edge.after());
        if self.at(target)?.is_pane(pane) {
            return None;
        }
        let target = match target.split_last() {
            Some((_, parent)) if self.dissolves_without(parent, pane, axis) => parent,
            _ => target,
        };
        let (container, index) = match self.at(target)? {
            Self::Line(line) if line.axis == axis => (target.to_vec(), line.members.len() * after),
            _ => match target.split_last() {
                Some((i, parent)) if self.at(parent).and_then(Self::axis) == Some(axis) => {
                    (parent.to_vec(), i + after)
                }
                _ => {
                    self.at_mut(target)?.wrap(axis);
                    (target.to_vec(), after)
                }
            },
        };
        let source = self.path_to(pane);
        let share = 1.0 / (self.at(&container)?.lanes(axis, pane) + 1.0);
        let Self::Line(line) = self.at_mut(&container)? else {
            return None;
        };
        // 같은 줄 안에서 자리만 바꾸는 경우.
        if let Some(source) = &source
            && source.len() == container.len() + 1
            && source.starts_with(&container)
        {
            let from = source[container.len()];
            let to = if from < index { index - 1 } else { index };
            if from == to {
                return Some(false);
            }
            let member = line.members.remove(from);
            line.members.insert(to, member);
            line.shape = None;
            return Some(true);
        }
        for (size, _) in &mut line.members {
            *size *= 1.0 - share;
        }
        line.members.insert(index, (share, Self::Pane(moving)));
        line.shape = None;
        if let Some(mut source) = source {
            if source.starts_with(&container) && source[container.len()] >= index {
                source[container.len()] += 1;
            }
            self.remove_at(&source)?;
        }
        Some(true)
    }

    fn equalize(&mut self) {
        let Self::Line(line) = self else {
            return;
        };
        let share = 1.0 / line.members.len() as f64;
        for (size, row) in &mut line.members {
            *size = share;
            row.equalize();
        }
        line.shape = None;
    }
}

impl Shape {
    fn flatten(node: &Node, axis: Axis, size: f64, members: &mut Vec<(f64, Row)>) -> Self {
        match node {
            Node::Split {
                id,
                axis: split_axis,
                ratio,
                first,
                second,
            } if *split_axis == axis => Self::Split {
                id: *id,
                ratio: *ratio,
                first: Box::new(Self::flatten(first, axis, size * ratio, members)),
                second: Box::new(Self::flatten(second, axis, size * (1.0 - ratio), members)),
            },
            _ => {
                members.push((size, Row::from_node(node)));
                Self::Member
            }
        }
    }

    fn fold(
        self,
        axis: Axis,
        members: &mut impl Iterator<Item = (f64, Row)>,
        new_id: &mut dyn FnMut() -> Uuid,
    ) -> Option<Node> {
        match self {
            Self::Member => members.next()?.1.into_node(new_id),
            Self::Split {
                id,
                ratio,
                first,
                second,
            } => Some(Node::Split {
                id,
                axis,
                ratio,
                first: Box::new(first.fold(axis, members, new_id)?),
                second: Box::new(second.fold(axis, members, new_id)?),
            }),
        }
    }
}

/// 크기를 지키며 줄을 이진 트리로: 누적 비율이 0.5 에 가장 가까운 경계에서 나눈다.
fn fold_balanced(
    axis: Axis,
    mut members: Vec<(f64, Row)>,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Option<Node> {
    if members.len() < 2 {
        return members.pop()?.1.into_node(new_id);
    }
    let total: f64 = members.iter().map(|(size, _)| size).sum();
    let mut running = 0.0;
    let (cut, ratio) = members[..members.len() - 1]
        .iter()
        .map(|(size, _)| {
            running += size;
            running / total
        })
        .enumerate()
        .min_by(|a, b| (a.1 - 0.5).abs().total_cmp(&(b.1 - 0.5).abs()))?;
    let second = members.split_off(cut + 1);
    let id = new_id();
    Some(Node::Split {
        id,
        axis,
        ratio: ratio.clamp(MIN_RATIO, MAX_RATIO),
        first: Box::new(fold_balanced(axis, members, new_id)?),
        second: Box::new(fold_balanced(axis, second, new_id)?),
    })
}

impl Node {
    /// `anchor` 의 `edge` 쪽에 붙일 수 있는 깊이 수(0 = 페인 바로 옆, 클수록 바깥 줄).
    pub fn dock_depths(&self, anchor: Uuid, edge: Direction) -> usize {
        Row::from_node(self).levels(anchor, edge).len()
    }

    /// 트리 안의 `pane` 을 `anchor` 의 `edge` 쪽 `level` 깊이로 옮긴 새 트리. 옮길 수 없으면 None,
    /// 자리가 같으면 그대로.
    pub fn docked(
        &self,
        pane: Uuid,
        anchor: Uuid,
        edge: Direction,
        level: usize,
        new_id: &mut dyn FnMut() -> Uuid,
    ) -> Option<Node> {
        let moving = Node::leaf(pane, self.content(pane)?.clone());
        let mut root = Row::from_node(self);
        let target = root.levels(anchor, edge).into_iter().nth(level)?;
        if root.dock(moving, &target, edge)? {
            root.into_node(new_id)
        } else {
            Some(self.clone())
        }
    }

    /// 새 페인을 `anchor` 의 `edge` 쪽 `level` 깊이에 넣은 새 트리.
    pub fn inserted(
        &self,
        leaf: Node,
        anchor: Uuid,
        edge: Direction,
        level: usize,
        new_id: &mut dyn FnMut() -> Uuid,
    ) -> Option<Node> {
        if self.contains(leaf.id()) {
            return None;
        }
        let mut root = Row::from_node(self);
        let target = root.levels(anchor, edge).into_iter().nth(level)?;
        root.dock(leaf, &target, edge)?;
        root.into_node(new_id)
    }

    /// 줄마다 칸을 같은 크기로.
    pub fn equalized(&self, new_id: &mut dyn FnMut() -> Uuid) -> Option<Node> {
        let mut root = Row::from_node(self);
        root.equalize();
        root.into_node(new_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn term(n: u128) -> Node {
        Node::leaf(id(n), PaneContent::Terminal(format!("w{n}")))
    }

    fn ids() -> impl FnMut() -> Uuid {
        let mut next = 1000;
        move || {
            next += 1;
            id(next)
        }
    }

    fn split(a: u128, axis: Axis, ratio: f64, first: Node, second: Node) -> Node {
        Node::Split {
            id: id(a),
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// 왼쪽 1, 오른쪽 위 2 / 아래 3.
    fn three() -> Node {
        split(
            100,
            Axis::Horizontal,
            0.5,
            term(1),
            split(101, Axis::Vertical, 0.5, term(2), term(3)),
        )
    }

    fn order(node: &Node) -> Vec<u128> {
        node.leaves().iter().map(|(id, _)| id.as_u128()).collect()
    }

    #[test]
    fn split_puts_the_new_pane_on_the_named_side() {
        let mut node = term(1);
        assert!(node.split(id(1), Direction::Right, term(2), id(100)));
        assert_eq!(order(&node), [1, 2]);
        let mut node = term(1);
        node.split(id(1), Direction::Up, term(2), id(100));
        assert_eq!(order(&node), [2, 1]);
        assert!(matches!(node, Node::Split { axis: Axis::Vertical, ratio, .. } if ratio == 0.5));
        assert!(!node.split(id(9), Direction::Left, term(3), id(101)));
    }

    #[test]
    fn removing_lets_the_sibling_take_the_place() {
        let node = three();
        let after = node.removing(id(2)).unwrap();
        assert_eq!(order(&after), [1, 3]);
        assert!(matches!(
            after,
            Node::Split {
                axis: Axis::Horizontal,
                ..
            }
        ));
        assert_eq!(term(1).removing(id(1)), None);
    }

    #[test]
    fn ratios_are_clamped_and_resize_moves_the_nearest_same_axis_split() {
        let mut node = three();
        assert!(node.set_ratio(id(101), 0.01));
        assert!(
            matches!(&node, Node::Split { second, .. } if matches!(**second, Node::Split { ratio, .. } if ratio == MIN_RATIO))
        );
        assert!(!node.set_ratio(id(101), f64::NAN));
        assert!(!node.set_ratio(id(999), 0.5));
        let mut node = three();
        // 2 를 오른쪽으로 늘리려면 바깥 가로 분할이 움직인다.
        assert!(node.resize(id(2), Direction::Right, 0.1));
        assert!(matches!(node, Node::Split { ratio, .. } if (ratio - 0.6).abs() < 1e-9));
        // 위아래는 안쪽 세로 분할.
        assert!(node.resize(id(2), Direction::Down, 0.5));
        assert!(
            !node.clone().resize(id(2), Direction::Down, 0.5),
            "already at the limit"
        );
        assert!(node.is_valid());
    }

    #[test]
    fn neighbors_touch_and_overlap_and_prefer_the_closest_centre() {
        let node = three();
        assert_eq!(node.neighbor(id(1), Direction::Right), Some(id(2)));
        assert_eq!(node.neighbor(id(3), Direction::Left), Some(id(1)));
        assert_eq!(node.neighbor(id(2), Direction::Down), Some(id(3)));
        assert_eq!(node.neighbor(id(2), Direction::Up), None);
        assert_eq!(node.nearest(id(1)), Some(id(2)));
        assert_eq!(node.nearest(id(3)), Some(id(1)));
        let frames = node.frames();
        assert_eq!(frames[2].1, [0.5, 0.5, 0.5, 0.5]);
    }

    #[test]
    fn swap_and_set_content_keep_pane_ids() {
        let mut node = three();
        node.swap_contents(id(1), id(3));
        assert_eq!(node.terminal_id(id(1)), Some("w3"));
        assert_eq!(node.terminal_id(id(3)), Some("w1"));
        node.set_content(id(2), PaneContent::Editor { path: "/a".into() });
        assert_eq!(
            node.content(id(2))
                .and_then(PaneContent::file_path)
                .as_deref(),
            Some("/a")
        );
        assert_eq!(
            PaneContent::Diff {
                root: "/r".into(),
                path: "x/y".into(),
                staged: false
            }
            .file_path()
            .as_deref(),
            Some("/r/x/y")
        );
    }

    #[test]
    fn docking_beside_a_pane_in_the_same_row_reorders_it() {
        // 1 | 2 | 3 가로 한 줄.
        let row = split(
            100,
            Axis::Horizontal,
            0.5,
            term(1),
            split(101, Axis::Horizontal, 0.5, term(2), term(3)),
        );
        let moved = row
            .docked(id(3), id(1), Direction::Left, 0, &mut ids())
            .unwrap();
        assert_eq!(order(&moved), [3, 1, 2]);
        // 이미 그 자리면 그대로(분할 id 도 그대로).
        let same = row
            .docked(id(1), id(2), Direction::Left, 0, &mut ids())
            .unwrap();
        assert_eq!(same, row);
        // 자기 자신 옆에는 못 붙인다.
        assert_eq!(
            row.docked(id(1), id(1), Direction::Left, 0, &mut ids()),
            None
        );
    }

    #[test]
    fn docking_across_axes_and_at_outer_levels() {
        let node = three();
        // 3 은 가로 줄 안 세로 줄의 아래 끝: 아래쪽으로는 자기 자리, 바깥 가로 줄 두 단계.
        assert_eq!(node.dock_depths(id(3), Direction::Down), 2);
        assert_eq!(node.dock_depths(id(2), Direction::Down), 1);
        // 1 을 3 의 아래에 바로 붙이면 오른쪽 세로 줄이 2,3,1 이 된다.
        let docked = node
            .docked(id(1), id(3), Direction::Down, 0, &mut ids())
            .unwrap();
        assert_eq!(order(&docked), [2, 3, 1]);
        assert!(matches!(
            docked,
            Node::Split {
                axis: Axis::Vertical,
                ..
            }
        ));
        assert!(docked.is_valid());
        // 새 페인을 전체 바깥(1 단계) 아래에 넣으면 맨 아래 한 줄을 차지한다.
        let inserted = node
            .inserted(term(4), id(3), Direction::Down, 1, &mut ids())
            .unwrap();
        assert_eq!(order(&inserted), [1, 2, 3, 4]);
        let bottom = inserted
            .frames()
            .into_iter()
            .find(|(p, _)| *p == id(4))
            .unwrap()
            .1;
        assert!(
            (bottom[2] - 1.0).abs() < 1e-9,
            "spans the full width: {bottom:?}"
        );
        assert_eq!(
            node.inserted(term(2), id(3), Direction::Down, 0, &mut ids()),
            None
        );
    }

    #[test]
    fn equalize_gives_every_member_the_same_share() {
        let row = split(
            100,
            Axis::Horizontal,
            0.2,
            term(1),
            split(101, Axis::Horizontal, 0.7, term(2), term(3)),
        );
        let even = row.equalized(&mut ids()).unwrap();
        let widths: Vec<f64> = even.frames().iter().map(|(_, r)| r[2]).collect();
        for w in widths {
            assert!((w - 1.0 / 3.0).abs() < 1e-9, "{w}");
        }
        assert!(even.is_valid());
        assert_eq!(order(&even), [1, 2, 3]);
    }
}
