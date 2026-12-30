//! 파일 트리 모델 — 화면과 떨어진 순수 상태.
//!
//! 현행 Swift `FileTreeModel` 과 같이 폴더는 펼칠 때 읽고, git 상태(폴더는 하위에서 가장 강한 상태)를 칠하며
//! 무시된 항목은 숨길 수 있다. 여기에 스펙 요구를 더했다:
//! - 보이는 행을 평탄화해 화면은 보이는 범위만 그린다(가상화).
//! - 변경 파일만 보기(더티 필터).
//! - 다중 선택(⌘ 토글·⇧ 범위)·타입 점프.
//! - 폴더 감시 변경을 폴더 단위로 나눠 펼친 폴더만 다시 읽고, git 상태는 필요할 때만 다시 읽는다
//!   (`.git` 안 변경은 git 만, 무시 폴더 안 변경은 트리만 — "무시 폴더 변경은 git 상태 갱신 안 함").
//!
//! 경로는 모두 루트 기준 상대(`/` 로 잇고 루트는 ""). 루트는 실제 경로(심볼릭 링크 푼 것)여야 감시 경로와 맞는다.

use std::collections::{HashMap, HashSet};

use beamlink_git::files::Entry;
use beamlink_git::status::FileState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

impl From<&Entry> for Node {
    fn from(entry: &Entry) -> Self {
        Self {
            path: entry.path.clone(),
            name: entry.name.clone(),
            is_dir: entry.is_dir,
        }
    }
}

/// 화면 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
    pub state: Option<FileState>,
}

/// 감시 변경을 나눈 결과.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refresh {
    /// 다시 읽을 (이미 읽어 둔) 폴더.
    pub folders: Vec<String>,
    /// git 상태를 다시 읽어야 한다.
    pub git: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FileTree {
    /// 루트 절대 경로(끝 `/` 없음).
    pub root: String,
    children: HashMap<String, Vec<Node>>,
    pub expanded: HashSet<String>,
    decorations: HashMap<String, FileState>,
    pub show_ignored: bool,
    pub dirty_only: bool,
    /// 고른 순서대로(마지막이 포커스).
    pub selection: Vec<String>,
    /// ⇧ 범위의 기준.
    pub anchor: Option<String>,
}

fn parent_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

fn is_under(path: &str, folder: &str) -> bool {
    folder.is_empty() || path == folder || path.starts_with(&format!("{folder}/"))
}

/// 끌어 놓은 자리의 폴더: 폴더 행이면 그 폴더, 파일 행이면 그 부모, 빈 곳이면 루트("").
pub fn drop_folder(row: Option<&Row>) -> String {
    match row {
        Some(r) if r.is_dir => r.path.clone(),
        Some(r) => parent_of(&r.path).to_string(),
        None => String::new(),
    }
}

/// 고른 것 가운데 다른 고른 폴더 안에 든 것은 뺀다(폴더를 옮기면 안의 것도 같이 간다).
pub fn outermost(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| {
            !paths
                .iter()
                .any(|other| other != *p && p.starts_with(&format!("{other}/")))
        })
        .cloned()
        .collect()
}

/*
 * 끌어 놓아 옮길 수 있는 항목
 *
 * 변경 전 정책 - (없음) 트리 끌어 옮기기가 없었다.
 * 변경 후 정책 - `folder` 로 옮길 수 있는 것만 남긴다: 이미 그 폴더에 있는 것, 그 폴더 자신, 그 폴더의 조상
 *   (폴더를 자기 안으로 넣기)은 뺀다. 하나도 안 남으면 놓을 수 없는 자리다(강조도 안 한다).
 * 변경 이유 - 프로젝트 루트 밖이나 자기 안으로는 놓지 않는다.
 * 영향 범위 - 파일 패널 끌어 놓기 강조와 실제 옮기기.
 */
pub fn movable(paths: &[String], folder: &str) -> Vec<String> {
    outermost(paths)
        .into_iter()
        .filter(|p| parent_of(p) != folder && !is_under(folder, p))
        .collect()
}

/// 이름 편집 칸에서 처음 고를 범위의 끝(바이트): 파일은 확장자 앞까지, 폴더·숨김 파일은 끝까지.
pub fn rename_selection_end(name: &str, is_dir: bool) -> usize {
    if is_dir {
        return name.len();
    }
    match name.rfind('.') {
        Some(i) if i > 0 => i,
        _ => name.len(),
    }
}

/// 셸에 그대로 쳐도 안전하게: 안전한 글자뿐이면 그대로, 아니면 작은따옴표로 감싸고 안의 `'` 는 `'\''`.
/// 줄바꿈 같은 제어 글자가 있으면 붙여 넣기만으로 줄이 넘어가지 않게 `$'…'`(bash·zsh)로 `\xHH` 를 쓴다.
pub fn shell_quote(text: &str) -> String {
    let safe = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+@%:,=".contains(c));
    if safe {
        return text.to_string();
    }
    if text.chars().any(char::is_control) {
        let mut out = String::from("$'");
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                // C0·DEL 은 바이트 그대로 `\xHH`, C1(U+0080~U+009F)은 UTF-8 이 되도록 `\uHHHH`.
                c if c.is_control() && c.is_ascii() => {
                    out.push_str(&format!("\\x{:02x}", c as u32))
                }
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('\'');
        return out;
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// 터미널에 끌어 놓은 경로들 → 입력할 글(따옴표 처리, 공백으로 잇는다, 줄바꿈 없음 — 실행하지 않는다).
pub fn terminal_drop_text(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| shell_quote(p))
        .collect::<Vec<_>>()
        .join(" ")
}

impl FileTree {
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into().trim_end_matches('/').to_string(),
            show_ignored: true,
            ..Self::default()
        }
    }

    pub fn is_loaded(&self, folder: &str) -> bool {
        self.children.contains_key(folder)
    }

    /// 읽어 둔 폴더들(루트 포함).
    pub fn loaded_folders(&self) -> Vec<String> {
        let mut folders: Vec<String> = self.children.keys().cloned().collect();
        folders.sort();
        folders
    }

    /// 폴더 내용을 넣는다(없어진 폴더면 지우고, 그 아래 펼침·선택도 정리).
    pub fn set_children(&mut self, folder: &str, nodes: Option<Vec<Node>>) {
        match nodes {
            Some(nodes) => {
                // 사라진 하위 폴더의 읽은 내용·펼침을 지운다.
                let alive: HashSet<&str> = nodes
                    .iter()
                    .filter(|n| n.is_dir)
                    .map(|n| n.path.as_str())
                    .collect();
                let gone: Vec<String> = self
                    .children
                    .keys()
                    .filter(|k| {
                        !k.is_empty() && parent_of(k) == folder && !alive.contains(k.as_str())
                    })
                    .cloned()
                    .collect();
                for path in gone {
                    self.forget(&path);
                }
                self.children.insert(folder.to_string(), nodes);
            }
            None => self.forget(folder),
        }
        self.prune_selection();
    }

    fn forget(&mut self, folder: &str) {
        self.children
            .retain(|k, _| !is_under(k, folder) || (folder.is_empty() && k.is_empty()));
        self.expanded.retain(|k| !is_under(k, folder));
    }

    fn prune_selection(&mut self) {
        let known: HashSet<String> = self
            .children
            .values()
            .flatten()
            .map(|n| n.path.clone())
            .collect();
        self.selection.retain(|p| known.contains(p));
        if self.anchor.as_ref().is_some_and(|a| !known.contains(a)) {
            self.anchor = None;
        }
    }

    /// git 상태를 넣는다(무시 폴더는 `dir/` 로 오므로 끝 `/` 를 뗀다).
    pub fn set_decorations(&mut self, decorations: HashMap<String, FileState>) {
        self.decorations = decorations
            .into_iter()
            .map(|(k, v)| (k.trim_end_matches('/').to_string(), v))
            .collect();
    }

    /// 그 경로의 상태. 무시 폴더 안 항목은 무시로 본다.
    pub fn state(&self, path: &str) -> Option<FileState> {
        if let Some(state) = self.decorations.get(path) {
            return Some(*state);
        }
        let mut folder = parent_of(path);
        while !folder.is_empty() {
            if self.decorations.get(folder) == Some(&FileState::Ignored) {
                return Some(FileState::Ignored);
            }
            folder = parent_of(folder);
        }
        None
    }

    fn visible(&self, node: &Node) -> bool {
        let state = self.state(&node.path);
        if !self.show_ignored && state == Some(FileState::Ignored) {
            return false;
        }
        if self.dirty_only {
            return state.is_some_and(|s| s != FileState::Ignored);
        }
        true
    }

    /// 펼친 대로 평탄화한 행. 더티 필터면 변경이 있는 폴더는 저절로 펼친 것처럼 보인다(읽어 둔 것만).
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        self.push_rows("", 0, &mut out);
        out
    }

    fn push_rows(&self, folder: &str, depth: usize, out: &mut Vec<Row>) {
        let Some(nodes) = self.children.get(folder) else {
            return;
        };
        for node in nodes.iter().filter(|n| self.visible(n)) {
            let expanded = node.is_dir
                && (self.expanded.contains(&node.path)
                    || (self.dirty_only && self.is_loaded(&node.path)));
            out.push(Row {
                path: node.path.clone(),
                name: node.name.clone(),
                depth,
                is_dir: node.is_dir,
                expanded,
                state: self.state(&node.path),
            });
            if expanded {
                self.push_rows(&node.path, depth + 1, out);
            }
        }
    }

    /// 펼침 토글. 펼쳤는데 아직 안 읽었으면 그 폴더를 돌려준다(읽으라는 뜻).
    pub fn toggle(&mut self, path: &str) -> Option<String> {
        if self.expanded.remove(path) {
            return None;
        }
        self.expanded.insert(path.to_string());
        (!self.is_loaded(path)).then(|| path.to_string())
    }

    /// 옮기거나 이름을 바꾼 폴더의 펼침을 새 경로로 옮긴다(옛 경로의 읽은 내용은 버린다 — 다시 읽는다).
    pub fn move_expanded(&mut self, from: &str, to: &str) {
        let moved: Vec<String> = self
            .expanded
            .iter()
            .filter(|p| is_under(p, from) && !from.is_empty())
            .cloned()
            .collect();
        for path in moved {
            self.expanded.remove(&path);
            self.expanded.insert(format!("{to}{}", &path[from.len()..]));
        }
        if !from.is_empty() {
            self.children
                .retain(|k, _| k.is_empty() || !is_under(k, from));
        }
    }

    /// 펼쳐 두었는데 아직 안 읽은 폴더(얕은 것부터) — 옮긴 뒤 다시 읽을 것.
    pub fn unloaded_expanded(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .expanded
            .iter()
            .filter(|p| !self.is_loaded(p))
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.matches('/').count(), p.clone()));
        out
    }

    /// 모두 접기.
    pub fn collapse_all(&mut self) {
        self.expanded.clear();
    }

    /// 그 항목이 보이도록 조상 폴더를 펼친다. 아직 안 읽은 조상 목록을 돌려준다(위에서부터).
    pub fn reveal(&mut self, path: &str) -> Vec<String> {
        let mut ancestors = Vec::new();
        let mut folder = parent_of(path);
        while !folder.is_empty() {
            ancestors.push(folder.to_string());
            folder = parent_of(folder);
        }
        ancestors.reverse();
        let mut missing = Vec::new();
        for folder in ancestors {
            if !self.is_loaded(&folder) {
                missing.push(folder.clone());
            }
            self.expanded.insert(folder);
        }
        missing
    }

    /// 클릭: `toggle`(⌘) 은 넣고 빼기, `range`(⇧) 는 기준부터 보이는 행 범위, 아니면 하나만.
    pub fn click(&mut self, path: &str, toggle: bool, range: bool) {
        if range && let Some(anchor) = self.anchor.clone() {
            let rows = self.rows();
            let at = |p: &str| rows.iter().position(|r| r.path == p);
            if let (Some(a), Some(b)) = (at(&anchor), at(path)) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                self.selection = rows[lo..=hi].iter().map(|r| r.path.clone()).collect();
                // 포커스는 누른 쪽.
                if let Some(i) = self.selection.iter().position(|p| p == path) {
                    let focus = self.selection.remove(i);
                    self.selection.push(focus);
                }
                return;
            }
        }
        if toggle {
            if let Some(i) = self.selection.iter().position(|p| p == path) {
                self.selection.remove(i);
            } else {
                self.selection.push(path.to_string());
            }
        } else {
            self.selection = vec![path.to_string()];
        }
        self.anchor = Some(path.to_string());
    }

    pub fn focused(&self) -> Option<&str> {
        self.selection.last().map(String::as_str)
    }

    /// 위·아래 화살표: 보이는 행에서 하나 옮겨 그것만 고른다.
    pub fn step(&mut self, delta: isize) -> Option<usize> {
        let rows = self.rows();
        if rows.is_empty() {
            return None;
        }
        let current = self
            .focused()
            .and_then(|f| rows.iter().position(|r| r.path == f));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None => 0,
        };
        let path = rows[next].path.clone();
        self.selection = vec![path.clone()];
        self.anchor = Some(path);
        Some(next)
    }

    /// 타입 점프: 포커스 다음부터 이름이 `prefix` 로 시작하는 첫 행(대소문자 무시, 끝에서 처음으로 돈다).
    pub fn jump(&mut self, prefix: &str) -> Option<usize> {
        if prefix.is_empty() {
            return None;
        }
        let prefix = prefix.to_lowercase();
        let rows = self.rows();
        let start = self
            .focused()
            .and_then(|f| rows.iter().position(|r| r.path == f))
            .unwrap_or(0);
        // 같은 글자를 이어 치면 지금 것부터(그 줄이 여전히 맞으면 그대로).
        let order = (0..rows.len()).map(|i| (start + i) % rows.len());
        let found = order
            .into_iter()
            .find(|&i| rows[i].name.to_lowercase().starts_with(&prefix))?;
        let path = rows[found].path.clone();
        self.selection = vec![path.clone()];
        self.anchor = Some(path);
        Some(found)
    }

    /// 감시 변경(절대 경로들) → 다시 읽을 폴더·git 갱신 여부. `rescan` 이면 읽어 둔 폴더 전부.
    pub fn refresh_for(&self, paths: &[String], rescan: bool) -> Refresh {
        if rescan {
            return Refresh {
                folders: self.loaded_folders(),
                git: true,
            };
        }
        let prefix = format!("{}/", self.root);
        let mut folders: Vec<String> = Vec::new();
        let mut git = false;
        for path in paths {
            let rel = if *path == self.root {
                ""
            } else if let Some(rel) = path.strip_prefix(&prefix) {
                rel.trim_end_matches('/')
            } else {
                continue;
            };
            if rel == ".git" || rel.starts_with(".git/") {
                // 인덱스·HEAD·참조가 바뀌면 상태가 바뀐다. 트리에는 .git 이 없다.
                git = true;
                continue;
            }
            if self.state(rel) != Some(FileState::Ignored) {
                git = true;
            }
            for folder in [rel, parent_of(rel)] {
                if self.is_loaded(folder) && !folders.iter().any(|f| f == folder) {
                    folders.push(folder.to_string());
                }
            }
        }
        folders.sort();
        Refresh { folders, git }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(path: &str, is_dir: bool) -> Node {
        Node {
            path: path.into(),
            name: path.rsplit('/').next().unwrap().into(),
            is_dir,
        }
    }

    fn tree() -> FileTree {
        let mut tree = FileTree::new("/r/");
        tree.set_children(
            "",
            Some(vec![
                node("src", true),
                node("node_modules", true),
                node("README.md", false),
                node("a.txt", false),
            ]),
        );
        tree.set_children(
            "src",
            Some(vec![node("src/lib", true), node("src/main.rs", false)]),
        );
        tree
    }

    fn paths(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.path.as_str()).collect()
    }

    #[test]
    fn rows_follow_expansion_and_load_on_first_open() {
        let mut tree = tree();
        assert_eq!(tree.root, "/r");
        assert_eq!(
            paths(&tree.rows()),
            ["src", "node_modules", "README.md", "a.txt"]
        );
        assert_eq!(tree.toggle("src"), None, "이미 읽음");
        let rows = tree.rows();
        assert_eq!(
            paths(&rows),
            [
                "src",
                "src/lib",
                "src/main.rs",
                "node_modules",
                "README.md",
                "a.txt"
            ]
        );
        assert_eq!((rows[1].depth, rows[0].expanded), (1, true));
        assert_eq!(
            tree.toggle("src/lib"),
            Some("src/lib".into()),
            "처음 펼치면 읽으라고 한다"
        );
        tree.toggle("src");
        assert_eq!(tree.rows().len(), 4);
        tree.expanded.insert("src".into());
        tree.collapse_all();
        assert_eq!(tree.rows().len(), 4);
    }

    #[test]
    fn decorations_hide_ignored_and_filter_dirty() {
        let mut tree = tree();
        tree.expanded.insert("src".into());
        tree.set_decorations(HashMap::from([
            ("src/main.rs".to_string(), FileState::Modified),
            ("src".to_string(), FileState::Modified),
            ("node_modules/".to_string(), FileState::Ignored),
            ("a.txt".to_string(), FileState::Untracked),
        ]));
        assert_eq!(tree.state("node_modules"), Some(FileState::Ignored));
        assert_eq!(
            tree.state("node_modules/x/y.js"),
            Some(FileState::Ignored),
            "무시 폴더 안"
        );
        tree.show_ignored = false;
        assert!(!paths(&tree.rows()).contains(&"node_modules"));
        tree.dirty_only = true;
        assert_eq!(paths(&tree.rows()), ["src", "src/main.rs", "a.txt"]);
    }

    #[test]
    fn selection_supports_toggle_range_step_and_jump() {
        let mut tree = tree();
        tree.toggle("src");
        tree.click("src/main.rs", false, false);
        tree.click("README.md", false, true);
        assert_eq!(tree.selection, ["src/main.rs", "node_modules", "README.md"]);
        assert_eq!(tree.focused(), Some("README.md"));
        tree.click("node_modules", true, false);
        assert_eq!(tree.selection, ["src/main.rs", "README.md"]);
        tree.click("a.txt", false, false);
        assert_eq!(tree.selection, ["a.txt"]);
        assert_eq!(tree.step(-1), Some(4));
        assert_eq!(tree.focused(), Some("README.md"));
        assert_eq!(tree.step(100), Some(5));
        assert_eq!(tree.jump("SR"), Some(0));
        assert_eq!(tree.jump("zz"), None);
    }

    #[test]
    fn reveal_opens_ancestors_and_lists_unloaded_ones() {
        let mut tree = tree();
        assert_eq!(
            tree.reveal("src/lib/deep/x.rs"),
            ["src/lib", "src/lib/deep"]
        );
        assert!(tree.expanded.contains("src") && tree.expanded.contains("src/lib/deep"));
    }

    #[test]
    fn removed_folders_drop_their_state() {
        let mut tree = tree();
        tree.toggle("src");
        tree.click("src/main.rs", false, false);
        tree.set_children("", Some(vec![node("a.txt", false)]));
        assert!(!tree.is_loaded("src") && !tree.expanded.contains("src"));
        assert!(tree.selection.is_empty() && tree.anchor.is_none());
        assert!(tree.is_loaded(""), "루트는 남는다");
    }

    #[test]
    fn drop_rules_refuse_same_folder_and_self_nesting() {
        let tree = tree();
        let rows = tree.rows();
        let row = |p: &str| rows.iter().find(|r| r.path == p).cloned();
        assert_eq!(drop_folder(row("src").as_ref()), "src");
        assert_eq!(drop_folder(row("a.txt").as_ref()), "");
        assert_eq!(drop_folder(None), "");
        let picked = vec![
            "src".to_string(),
            "src/main.rs".to_string(),
            "a.txt".to_string(),
        ];
        assert_eq!(outermost(&picked), ["src", "a.txt"]);
        assert_eq!(
            movable(&picked, "src/lib"),
            ["a.txt"],
            "폴더를 자기 안으로는 못 넣는다"
        );
        assert_eq!(movable(&picked, "src"), ["a.txt"], "src 자신은 뺀다");
        assert!(movable(&["a.txt".into()], "").is_empty(), "이미 그 폴더");
        assert_eq!(movable(&["src/main.rs".into()], ""), ["src/main.rs"]);
        assert_eq!(
            movable(&["node_modules".into()], "node_modules_old"),
            ["node_modules"],
            "이름 앞부분이 같을 뿐인 폴더는 자기 안이 아니다"
        );
    }

    #[test]
    fn rename_range_and_shell_quoting() {
        assert_eq!(rename_selection_end("main.rs", false), 4);
        assert_eq!(rename_selection_end("a.tar.gz", false), 5);
        assert_eq!(rename_selection_end(".env", false), 4);
        assert_eq!(rename_selection_end("v1.2", true), 4);
        assert_eq!(rename_selection_end("한글.md", false), "한글".len());
        assert_eq!(shell_quote("/tmp/a-b_c.txt"), "/tmp/a-b_c.txt");
        assert_eq!(shell_quote("/tmp/my file"), "'/tmp/my file'");
        assert_eq!(shell_quote("/tmp/it's"), "'/tmp/it'\\''s'");
        assert_eq!(shell_quote("/tmp/$(rm -rf ~)"), "'/tmp/$(rm -rf ~)'");
        assert_eq!(shell_quote("/tmp/a\nb'\\"), "$'/tmp/a\\x0ab\\'\\\\'");
        assert_eq!(shell_quote("/x\u{85}"), "$'/x\\u0085'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(
            terminal_drop_text(&["/a b".into(), "/c".into()]),
            "'/a b' /c"
        );
    }

    #[test]
    fn moving_a_folder_carries_its_expansion() {
        let mut tree = tree();
        tree.expanded.insert("src".into());
        tree.expanded.insert("src/lib".into());
        tree.expanded.insert("srcx".into());
        tree.move_expanded("src", "node_modules/src");
        assert!(tree.expanded.contains("node_modules/src"));
        assert!(tree.expanded.contains("node_modules/src/lib"));
        assert!(tree.expanded.contains("srcx") && !tree.expanded.contains("src"));
        assert!(!tree.is_loaded("src") && tree.is_loaded(""));
        assert_eq!(
            tree.unloaded_expanded(),
            ["srcx", "node_modules/src", "node_modules/src/lib"]
        );
    }

    #[test]
    fn watch_changes_split_into_folders_and_git() {
        let mut tree = tree();
        tree.set_decorations(HashMap::from([(
            "node_modules/".to_string(),
            FileState::Ignored,
        )]));
        let r = tree.refresh_for(&["/r/src/main.rs".into(), "/r/src/new".into()], false);
        assert_eq!(
            r,
            Refresh {
                folders: vec!["src".into()],
                git: true
            }
        );
        let r = tree.refresh_for(&["/r/node_modules/pkg/a.js".into()], false);
        assert!(!r.git, "무시 폴더 안 변경은 git 갱신 안 함");
        let r = tree.refresh_for(&["/r/.git/index".into()], false);
        assert_eq!(
            r,
            Refresh {
                folders: vec![],
                git: true
            }
        );
        let r = tree.refresh_for(&["/r/README.md".into(), "/elsewhere/x".into()], false);
        assert_eq!(r.folders, [""]);
        let r = tree.refresh_for(&[], true);
        assert_eq!(r.folders, ["", "src"]);
    }

    // ── 파일 트리 시험 ──
    //
    // 목록(`beamlink_git::files::Root::list`)은 처음부터 보여 준 경로 아래 이름으로 주므로 끝 `/` 없이 같은 모양을 본다.

    use beamlink_git::files::Root;

    struct Disk(std::path::PathBuf);

    impl Disk {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bl-tree-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn file(&self, rel: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn load(tree: &mut FileTree, root: &Root, folder: &str) {
        let nodes = root.list(folder).unwrap().iter().map(Node::from).collect();
        tree.set_children(folder, Some(nodes));
    }

    const TARGET: &str = "cache/is-number@6.0.0@@@1";
    const LINK: &str = "cache/is-number/6.0.0@@@1";

    fn linked_project(tag: &str) -> (Disk, Root) {
        let disk = Disk::new(tag);
        for name in ["index.js", "LICENSE", "package.json", "README.md"] {
            disk.file(&format!("{TARGET}/{name}"));
        }
        std::fs::create_dir_all(disk.0.join("cache/is-number")).unwrap();
        std::os::unix::fs::symlink("../is-number@6.0.0@@@1", disk.0.join(LINK)).unwrap();
        let root = Root::open(&disk.0).unwrap();
        (disk, root)
    }

    /// 링크와 그 대상을 펼치면 각자 맞는 깊이의 행으로 따로 나온다.
    #[test]
    fn a_link_and_its_target_are_separate_rows() {
        let (_disk, root) = linked_project("link");
        let mut tree = FileTree::new(root.path().display().to_string());
        for folder in ["", "cache", "cache/is-number", LINK, TARGET] {
            load(&mut tree, &root, folder);
            if !folder.is_empty() {
                tree.expanded.insert(folder.to_string());
            }
        }
        let names = ["index.js", "LICENSE", "package.json", "README.md"];
        let mut want = vec!["cache".to_string(), "cache/is-number".into(), LINK.into()];
        want.extend(names.iter().map(|n| format!("{LINK}/{n}")));
        want.push(TARGET.into());
        want.extend(names.iter().map(|n| format!("{TARGET}/{n}")));
        let rows = tree.rows();
        assert_eq!(
            paths(&rows),
            want.iter().map(String::as_str).collect::<Vec<_>>()
        );
        let depth = |p: &str| rows.iter().find(|r| r.path == p).unwrap().depth;
        for name in names {
            assert_eq!(depth(&format!("{LINK}/{name}")), 3);
            assert_eq!(depth(&format!("{TARGET}/{name}")), 2);
        }
        tree.expanded.remove(LINK);
        assert_eq!(tree.rows().len(), 8);
        tree.expanded.insert(LINK.into());
        assert_eq!(tree.rows().len(), 12);
    }

    /// 링크 아래 폴더를
    /// 읽어 둔 뒤 링크 폴더를 다시 읽어도 그 아래 읽은 내용·깊이가 남는다.
    #[test]
    fn nested_listings_under_a_link_survive_a_refresh() {
        let (disk, root) = linked_project("nested");
        disk.file(&format!("{TARGET}/lib/a.js"));
        let mut tree = FileTree::new(root.path().display().to_string());
        for folder in ["", "cache", "cache/is-number", LINK] {
            load(&mut tree, &root, folder);
            tree.expanded.insert(folder.to_string());
        }
        let lib = format!("{LINK}/lib");
        load(&mut tree, &root, &lib);
        tree.expanded.insert(lib.clone());
        let file = format!("{lib}/a.js");
        let depth = |tree: &FileTree| tree.rows().iter().find(|r| r.path == file).map(|r| r.depth);
        assert_eq!(depth(&tree), Some(4));
        load(&mut tree, &root, LINK);
        assert!(tree.is_loaded(&lib), "다시 읽어도 아래 읽은 내용 유지");
        assert_eq!(depth(&tree), Some(4));
    }

    /// 목록 순서(폴더 먼저, 대소문자
    /// 무시 자연 순서)를 실제 폴더로.
    #[test]
    fn listings_put_folders_first_in_case_insensitive_order() {
        let disk = Disk::new("order");
        for rel in [
            "src/Zeta.js",
            "src/alpha.js",
            "src/main.js",
            "src/aaa/x",
            "src/lib/y",
        ] {
            disk.file(rel);
        }
        let root = Root::open(&disk.0).unwrap();
        let names: Vec<String> = root
            .list("src")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["aaa", "lib", "alpha.js", "main.js", "Zeta.js"]);
    }

    /// 펼친 폴더의 자식만 보이고(접은 부모 아래 펼친 폴더는 기억), 목록에서 사라진 항목은 그 아래도 함께 사라진다.
    /// 드러내기의 조상 목록(`ancestors_of`).
    #[test]
    fn collapsed_parents_remember_children_and_vanished_folders_forget() {
        let mut tree = tree();
        tree.set_children("src/lib", Some(vec![node("src/lib/a.js", false)]));
        tree.expanded.insert("src".into());
        tree.expanded.insert("src/lib".into());
        assert_eq!(
            paths(&tree.rows())[..4],
            ["src", "src/lib", "src/lib/a.js", "src/main.rs"]
        );
        tree.toggle("src");
        assert_eq!(tree.rows().len(), 4);
        assert!(
            tree.expanded.contains("src/lib"),
            "접은 부모 아래 펼침은 기억"
        );
        tree.set_children("src", Some(vec![node("src/main.rs", false)]));
        assert!(!tree.is_loaded("src/lib") && !tree.expanded.contains("src/lib"));
        let mut fresh = FileTree::new("/r");
        assert_eq!(fresh.reveal("a/b/c.txt"), ["a", "a/b"]);
    }

    /// 감시 변경 → 다시 읽을 폴더. 루트 자신은
    /// 루트, 다른 프로젝트·이름 앞부분만 같은 옆 폴더는 무시.
    /// 트리 루트가 터미널 폴더면 그 밖 변경은 무시.
    #[test]
    fn watch_paths_map_into_the_tree_root_only() {
        let mut tree = FileTree::new("/Users/me/project");
        tree.set_children("", Some(vec![node("src", true)]));
        tree.set_children("src", Some(vec![node("src/a.js", false)]));
        let folders = |paths: &[&str]| {
            let owned: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
            tree.refresh_for(&owned, false).folders
        };
        assert_eq!(folders(&["/Users/me/project/src/a.js"]), ["src"]);
        assert_eq!(folders(&["/Users/me/project/src/"]), ["", "src"]);
        assert_eq!(folders(&["/Users/me/project"]), [""]);
        assert!(folders(&["/Users/me/other/src/a.js"]).is_empty());
        assert!(folders(&["/Users/me/project-2/a.js"]).is_empty());
        let mut sub = FileTree::new("/work/app/src");
        sub.set_children("", Some(vec![node("lib", true)]));
        let outside = sub.refresh_for(&["/work/app/README.md".into()], false);
        assert!(outside.folders.is_empty() && !outside.git);
        assert_eq!(
            sub.refresh_for(&["/work/app/src/x.js".into()], false)
                .folders,
            [""]
        );
    }

    /// 이름 편집 칸의 처음 고를 범위.
    #[test]
    fn rename_selects_up_to_the_extension_like_finder() {
        use beamlink_git::files::split_name;
        assert_eq!(split_name("index.test.js", false), ("index.test", ".js"));
        assert_eq!(split_name(".gitignore", false), (".gitignore", ""));
        assert_eq!(split_name("my.folder", true), ("my.folder", ""));
        assert_eq!(
            rename_selection_end("index.test.js", false),
            "index.test".len()
        );
        assert_eq!(
            rename_selection_end(".gitignore", false),
            ".gitignore".len()
        );
    }

    /// 같은 목록을 다시 넣어도 행·펼침·선택이
    /// 그대로다(행이 값이라 같은 값으로 본다).
    #[test]
    fn an_identical_listing_keeps_rows_expansion_and_selection() {
        let mut tree = tree();
        tree.toggle("src");
        tree.click("src/main.rs", false, false);
        let before = paths(&tree.rows()).join(",");
        let same = tree.children.get("src").cloned();
        tree.set_children("src", same);
        assert_eq!(paths(&tree.rows()).join(","), before);
        assert_eq!(tree.focused(), Some("src/main.rs"));
    }

    /// 무시 폴더 아래 항목은 깊이와 상관없이 무시.
    /// 이름 앞부분만 같은 옆 폴더(`node_modules2`)는 아니다.
    #[test]
    fn items_under_an_ignored_folder_are_ignored() {
        let mut tree = FileTree::new("/r");
        tree.set_decorations(HashMap::from([(
            "node_modules/".to_string(),
            FileState::Ignored,
        )]));
        assert_eq!(tree.state("node_modules"), Some(FileState::Ignored));
        assert_eq!(
            tree.state("node_modules/a/b/c.js"),
            Some(FileState::Ignored)
        );
        assert_eq!(tree.state("node_modules2/x.js"), None);
        assert_eq!(tree.state("src/node_modules"), None);
    }

    /// 펼쳤는데 안 읽은 폴더를 얕은
    /// 것부터. 접힌 부모 아래 펼침도 함께 낸다(옮긴 뒤 한 번에 다시 읽기,
    /// `move_expanded` 짝).
    #[test]
    fn expanded_folders_without_a_listing_are_reported_shallow_first() {
        let mut tree = tree();
        assert_eq!(
            tree.toggle("node_modules"),
            Some("node_modules".to_string())
        );
        tree.toggle("src");
        assert_eq!(tree.toggle("src/deep"), Some("src/deep".to_string()));
        assert_eq!(tree.unloaded_expanded(), ["node_modules", "src/deep"]);
        tree.set_children("node_modules", Some(vec![]));
        assert_eq!(tree.unloaded_expanded(), ["src/deep"]);
    }

    /// 읽어 둔
    /// 폴더는 접혀 화면에 없어도 변경 때 다시 읽는다. 읽은 적 없는 폴더는 펼칠 때 처음 읽으므로 따로 기억할 것이
    /// 없다. 트리 루트가 바뀌면(터미널을 따라 이동) 새 트리가 처음부터 읽는다.
    #[test]
    fn collapsed_loaded_folders_still_refresh_on_change() {
        let mut tree = tree();
        tree.toggle("src");
        tree.toggle("src");
        assert!(!paths(&tree.rows()).contains(&"src/main.rs"));
        assert_eq!(
            tree.refresh_for(&["/r/src/new.rs".into()], false).folders,
            ["src"]
        );
        assert!(
            tree.refresh_for(&["/r/node_modules/x/y.js".into()], false)
                .folders
                .is_empty()
        );
        assert_eq!(
            tree.toggle("node_modules"),
            Some("node_modules".to_string())
        );
    }
}
