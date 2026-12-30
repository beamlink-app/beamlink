//! `git status --porcelain=v2 -z --branch` 파서와 화면이 쓰는 상태 규칙(현행 Swift `GitStatus.swift`).
//!
//! 레코드는 NUL 로 나뉜다.
//! - `# branch.oid|head|upstream|ab` 머리줄.
//! - `1 XY sub mH mI mW hH hI path` 보통 항목(경로의 공백은 그대로).
//! - `2 XY sub mH mI mW hH hI Xscore path` 다음 레코드가 원래 경로(이름 바꿈).
//! - `u XY sub m1 m2 m3 mW h1 h2 h3 path` 충돌, `? path` 추적 안 됨, `! path` 무시됨.

use std::collections::HashMap;

/// 화면이 색을 고르는 기준으로 줄인 파일 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileState {
    Conflicted,
    Deleted,
    Added,
    Untracked,
    Renamed,
    Modified,
    TypeChanged,
    Ignored,
}

impl FileState {
    /// 폴더가 자식 상태를 모을 때 큰 쪽이 이긴다.
    pub fn priority(self) -> u8 {
        match self {
            FileState::Conflicted => 7,
            FileState::Deleted => 6,
            FileState::Modified | FileState::TypeChanged => 5,
            FileState::Renamed => 4,
            FileState::Added => 3,
            FileState::Untracked => 2,
            FileState::Ignored => 0,
        }
    }

    /// 파일 이름 옆 한 글자 배지.
    pub fn badge(self) -> &'static str {
        match self {
            FileState::Conflicted => "!",
            FileState::Deleted => "D",
            FileState::Added => "A",
            FileState::Untracked => "U",
            FileState::Renamed => "R",
            FileState::Modified => "M",
            FileState::TypeChanged => "T",
            FileState::Ignored => "I",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Ordinary,
    Renamed,
    Unmerged,
    Untracked,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    /// 저장소 꼭대기 기준 경로.
    pub path: String,
    pub original_path: Option<String>,
    /// porcelain XY 글자. `.` 은 바뀌지 않음.
    pub index: char,
    pub worktree: char,
    pub kind: EntryKind,
}

impl StatusEntry {
    pub fn is_staged(&self) -> bool {
        match self.kind {
            EntryKind::Untracked | EntryKind::Ignored | EntryKind::Unmerged => false,
            _ => self.index != '.',
        }
    }

    pub fn has_unstaged_changes(&self) -> bool {
        match self.kind {
            EntryKind::Untracked | EntryKind::Unmerged => true,
            EntryKind::Ignored => false,
            _ => self.worktree != '.',
        }
    }

    pub fn state(&self) -> FileState {
        match self.kind {
            EntryKind::Unmerged => FileState::Conflicted,
            EntryKind::Untracked => FileState::Untracked,
            EntryKind::Ignored => FileState::Ignored,
            EntryKind::Renamed => FileState::Renamed,
            EntryKind::Ordinary => {
                let codes = [self.index, self.worktree];
                if codes.contains(&'D') {
                    FileState::Deleted
                } else if codes.contains(&'A') {
                    FileState::Added
                } else if codes.contains(&'T') {
                    FileState::TypeChanged
                } else {
                    FileState::Modified
                }
            }
        }
    }

    /// 스테이지된 절반(index 열)만의 상태.
    pub fn staged_state(&self) -> FileState {
        match self.index {
            'A' => FileState::Added,
            'D' => FileState::Deleted,
            'R' | 'C' => FileState::Renamed,
            'T' => FileState::TypeChanged,
            _ => FileState::Modified,
        }
    }

    /// 작업 트리 절반만의 상태.
    pub fn unstaged_state(&self) -> FileState {
        match self.kind {
            EntryKind::Untracked => FileState::Untracked,
            EntryKind::Unmerged => FileState::Conflicted,
            _ => match self.worktree {
                'D' => FileState::Deleted,
                'T' => FileState::TypeChanged,
                _ => FileState::Modified,
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchInfo {
    pub head: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

impl BranchInfo {
    pub fn is_detached(&self) -> bool {
        self.head.as_deref() == Some("(detached)")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: BranchInfo,
    pub entries: Vec<StatusEntry>,
}

impl Status {
    pub fn staged(&self) -> Vec<&StatusEntry> {
        self.entries.iter().filter(|e| e.is_staged()).collect()
    }

    pub fn unstaged(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.has_unstaged_changes())
            .collect()
    }

    pub fn conflicted(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.kind == EntryKind::Unmerged)
            .collect()
    }

    /// 무시된 것을 뺀 바뀐 항목이 있는지(워크트리 삭제 전 확인, Swift `isDirty`).
    pub fn is_dirty(&self) -> bool {
        self.entries.iter().any(|e| e.kind != EntryKind::Ignored)
    }

    /// 경로 → 상태. 바뀐(또는 무시된) 파일마다, 그리고 그 위 폴더마다 아래에서 가장 센 상태.
    /// 무시된 파일은 폴더로 올리지 않는다.
    pub fn decorations(&self) -> HashMap<String, FileState> {
        let mut result: HashMap<String, FileState> = HashMap::new();
        for entry in &self.entries {
            let state = entry.state();
            let slot = result.entry(entry.path.clone()).or_insert(state);
            if state.priority() > slot.priority() {
                *slot = state;
            }
            if state == FileState::Ignored {
                continue;
            }
            let mut folder = parent_of(&entry.path);
            while !folder.is_empty() {
                if result
                    .get(folder)
                    .is_some_and(|existing| existing.priority() >= state.priority())
                {
                    break;
                }
                result.insert(folder.to_string(), state);
                folder = parent_of(folder);
            }
        }
        result
    }
}

/// 마지막 경로 조각을 뗀 것(`a/b/c` → `a/b`, `a` → ``). 끝의 `/` 는 먼저 뗀다(무시된 폴더 `x/`).
fn parent_of(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.rfind('/').map_or("", |i| &path[..i])
}

fn xy(field: &str) -> Option<(char, char)> {
    let mut chars = field.chars();
    Some((chars.next()?, chars.next()?))
}

/// porcelain v2 `-z` 출력을 읽는다. 모르는 레코드·모양이 틀린 레코드는 건너뛴다.
pub fn parse_status(data: &[u8]) -> Status {
    let mut status = Status::default();
    let records: Vec<String> = data
        .split(|&b| b == 0)
        .map(|r| String::from_utf8_lossy(r).into_owned())
        .collect();
    let mut index = 0;
    while index < records.len() {
        let record = &records[index];
        index += 1;
        let Some(tag) = record.chars().next() else {
            continue;
        };
        let entry = |fields: &[&str], path: &str, original: Option<String>, kind| {
            xy(fields[1]).map(|(i, w)| StatusEntry {
                path: path.to_string(),
                original_path: original,
                index: i,
                worktree: w,
                kind,
            })
        };
        match tag {
            '#' => parse_header(record, &mut status.branch),
            '1' => {
                let fields: Vec<&str> = record.splitn(9, ' ').collect();
                if fields.len() == 9 {
                    status
                        .entries
                        .extend(entry(&fields, fields[8], None, EntryKind::Ordinary));
                }
            }
            '2' => {
                let fields: Vec<&str> = record.splitn(10, ' ').collect();
                if fields.len() == 10 {
                    let original = records.get(index).cloned();
                    index += 1;
                    status
                        .entries
                        .extend(entry(&fields, fields[9], original, EntryKind::Renamed));
                }
            }
            'u' => {
                let fields: Vec<&str> = record.splitn(11, ' ').collect();
                if fields.len() == 11 {
                    status
                        .entries
                        .extend(entry(&fields, fields[10], None, EntryKind::Unmerged));
                }
            }
            '?' | '!' => {
                let (code, kind) = if tag == '?' {
                    ('?', EntryKind::Untracked)
                } else {
                    ('!', EntryKind::Ignored)
                };
                status.entries.push(StatusEntry {
                    path: record.get(2..).unwrap_or_default().to_string(),
                    original_path: None,
                    index: code,
                    worktree: code,
                    kind,
                });
            }
            _ => {}
        }
    }
    status
}

fn parse_header(record: &str, branch: &mut BranchInfo) {
    let parts: Vec<&str> = record.splitn(3, ' ').collect();
    if parts.len() < 3 {
        return;
    }
    let value = parts[2].to_string();
    match parts[1] {
        "branch.oid" => branch.oid = Some(value),
        "branch.head" => branch.head = Some(value),
        "branch.upstream" => branch.upstream = Some(value),
        "branch.ab" => {
            for token in value.split(' ') {
                if let Some(n) = token.strip_prefix('+') {
                    branch.ahead = n.parse().unwrap_or(0);
                }
                if let Some(n) = token.strip_prefix('-') {
                    branch.behind = n.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(lines: &[&str]) -> Vec<u8> {
        let mut data = lines.join("\0").into_bytes();
        data.push(0);
        data
    }

    /// Swift `testParsesBranchOrdinaryRenamedUnmergedUntrackedIgnored` 가 확인하던 것.
    #[test]
    fn parses_branch_ordinary_renamed_unmerged_untracked_ignored() {
        let status = parse_status(&records(&[
            "# branch.oid 1234abcd",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 .M N... 100644 100644 100644 aaa bbb Sources/App.swift",
            "1 A. N... 000000 100644 100644 000 ccc new file.txt",
            "2 R. N... 100644 100644 100644 ddd eee R100 docs/new.md",
            "docs/old.md",
            "u UU N... 100644 100644 100644 100644 f1 f2 f3 conflict.c",
            "? notes/todo.md",
            "! build/out.o",
        ]));
        assert_eq!(status.branch.oid.as_deref(), Some("1234abcd"));
        assert_eq!(status.branch.head.as_deref(), Some("main"));
        assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.branch.ahead, status.branch.behind), (2, 1));
        assert!(!status.branch.is_detached());
        assert_eq!(status.entries.len(), 6);

        let modified = &status.entries[0];
        assert_eq!(modified.path, "Sources/App.swift");
        assert!(!modified.is_staged());
        assert!(modified.has_unstaged_changes());
        assert_eq!(modified.state(), FileState::Modified);

        assert_eq!(
            status.entries[1].path, "new file.txt",
            "공백 있는 경로 유지"
        );
        assert!(status.entries[1].is_staged());
        assert_eq!(status.entries[1].state(), FileState::Added);

        assert_eq!(status.entries[2].path, "docs/new.md");
        assert_eq!(
            status.entries[2].original_path.as_deref(),
            Some("docs/old.md")
        );
        assert_eq!(status.entries[2].state(), FileState::Renamed);
        assert_eq!(status.entries[2].staged_state(), FileState::Renamed);

        assert_eq!(status.entries[3].state(), FileState::Conflicted);
        assert_eq!(status.entries[3].unstaged_state(), FileState::Conflicted);
        assert!(!status.entries[3].is_staged());
        assert_eq!(status.entries[4].state(), FileState::Untracked);
        assert_eq!(status.entries[5].state(), FileState::Ignored);
        assert!(!status.entries[5].has_unstaged_changes());
        let staged: Vec<&str> = status.staged().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(staged, ["new file.txt", "docs/new.md"]);
        assert_eq!(status.conflicted().len(), 1);
        assert!(status.is_dirty());
    }

    #[test]
    fn detached_head_and_malformed_records() {
        let status = parse_status(&records(&[
            "# branch.oid (initial)",
            "# branch.head (detached)",
            "1 .M too few fields",
            "x unknown",
            "",
            "! only/ignored/",
        ]));
        assert!(status.branch.is_detached());
        assert_eq!(status.entries.len(), 1);
        assert!(!status.is_dirty(), "무시된 것만 있으면 깨끗함");
        assert_eq!(parse_status(b""), Status::default());
    }

    /// Swift `testFolderDecorationsRollUpStrongestState` 가 확인하던 것.
    #[test]
    fn folder_decorations_roll_up_strongest_state() {
        let entry = |path: &str, index, worktree, kind| StatusEntry {
            path: path.into(),
            original_path: None,
            index,
            worktree,
            kind,
        };
        let status = Status {
            branch: BranchInfo::default(),
            entries: vec![
                entry("a/b/new.txt", '?', '?', EntryKind::Untracked),
                entry("a/c.txt", '.', 'M', EntryKind::Ordinary),
                entry("x/ignored.o", '!', '!', EntryKind::Ignored),
            ],
        };
        let d = status.decorations();
        assert_eq!(d["a/b"], FileState::Untracked);
        assert_eq!(d["a"], FileState::Modified, "수정이 추적 안 됨보다 셈");
        assert_eq!(d["x/ignored.o"], FileState::Ignored);
        assert!(!d.contains_key("x"), "무시된 파일은 폴더 색을 바꾸지 않음");
    }

    #[test]
    fn ordinary_states_and_halves() {
        let entry = |index, worktree| StatusEntry {
            path: "f".into(),
            original_path: None,
            index,
            worktree,
            kind: EntryKind::Ordinary,
        };
        assert_eq!(entry('M', 'D').state(), FileState::Deleted);
        assert_eq!(entry('A', 'M').state(), FileState::Added);
        assert_eq!(entry('T', '.').state(), FileState::TypeChanged);
        assert_eq!(entry('M', 'D').staged_state(), FileState::Modified);
        assert_eq!(entry('M', 'D').unstaged_state(), FileState::Deleted);
        assert_eq!(entry('M', 'T').unstaged_state(), FileState::TypeChanged);
        let badges: String = [
            FileState::Conflicted,
            FileState::Deleted,
            FileState::Added,
            FileState::Untracked,
            FileState::Renamed,
            FileState::Modified,
            FileState::TypeChanged,
            FileState::Ignored,
        ]
        .iter()
        .map(|s| s.badge())
        .collect();
        assert_eq!(badges, "!DAURMTI");
    }
}
