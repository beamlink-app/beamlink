//! 통합 diff 파서와 hunk 하나짜리 패치(현행 Swift `UnifiedDiff.swift`).
//!
//! - `diff --git ` 이 새 파일을 연다. 첫 `@@` 앞의 줄은 전부 머리줄(index·모드·`---`/`+++`·이름 바꿈).
//! - `@@ -a,b +c,d @@` 범위의 개수가 빠지면 1. hunk 안에서 `+`·`-`·` `·`\` 만 줄로 본다.
//! - hunk 밖의 `Binary files …` 줄이 있으면 이진 파일.
//! - 경로는 `--- `/`+++ ` 줄에서 탭 앞까지, `/dev/null` 은 없음, `a/`·`b/` 는 뗀다.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// `\ No newline at end of file`.
    NoNewline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 앞 표시 글자를 뗀 내용(NoNewline 은 줄 전체).
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub header: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    pub fn added(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .count()
    }

    pub fn removed(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.kind == LineKind::Removed)
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// 첫 hunk 앞의 모든 줄(`diff --git`, index, `---`/`+++` …).
    pub header_lines: Vec<String>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub hunks: Vec<Hunk>,
    pub is_binary: bool,
    /// 충돌 중 파일의 결합 diff(`diff --cc`·`diff --combined`). hunk 는 읽지 않는다 — 한쪽 기준 패치로
    /// 적용할 수 없고 줄 표시가 두 칸이라, 화면은 먼저 충돌을 풀라는 안내만 보인다.
    pub is_combined: bool,
}

impl FileDiff {
    pub fn added(&self) -> usize {
        self.hunks.iter().map(Hunk::added).sum()
    }

    pub fn removed(&self) -> usize {
        self.hunks.iter().map(Hunk::removed).sum()
    }

    /// `index` 번째 hunk 만 담은 패치(`git apply --cached` 등에 넣는다). 없는 번호면 None.
    pub fn patch_for_hunk(&self, index: usize) -> Option<String> {
        let hunk = self.hunks.get(index)?;
        let mut lines: Vec<String> = self.header_lines.clone();
        lines.push(hunk.header.clone());
        for line in &hunk.lines {
            lines.push(match line.kind {
                LineKind::Context => format!(" {}", line.text),
                LineKind::Added => format!("+{}", line.text),
                LineKind::Removed => format!("-{}", line.text),
                LineKind::NoNewline => "\\ No newline at end of file".to_string(),
            });
        }
        Some(lines.join("\n") + "\n")
    }
}

#[derive(Default)]
struct Builder {
    files: Vec<FileDiff>,
    header: Vec<String>,
    hunks: Vec<Hunk>,
    hunk: Option<Hunk>,
    binary: bool,
    combined: bool,
    /// 결합 diff 의 본문을 건너뛰는 중(다음 `diff ` 줄까지).
    skipping: bool,
    old_line: u32,
    new_line: u32,
}

impl Builder {
    fn close_hunk(&mut self) {
        self.hunks.extend(self.hunk.take());
    }

    fn close_file(&mut self) {
        self.close_hunk();
        if self.header.is_empty() && self.hunks.is_empty() {
            return;
        }
        let header = std::mem::take(&mut self.header);
        self.files.push(FileDiff {
            old_path: header_path(&header, "--- "),
            new_path: header_path(&header, "+++ "),
            header_lines: header,
            hunks: std::mem::take(&mut self.hunks),
            is_binary: std::mem::take(&mut self.binary),
            is_combined: std::mem::take(&mut self.combined),
        });
        self.skipping = false;
    }

    fn push_line(&mut self, kind: LineKind, text: String, old: bool, new: bool) {
        let old_line = old.then_some(self.old_line);
        let new_line = new.then_some(self.new_line);
        if old {
            self.old_line += 1;
        }
        if new {
            self.new_line += 1;
        }
        if let Some(hunk) = &mut self.hunk {
            hunk.lines.push(DiffLine {
                kind,
                text,
                old_line,
                new_line,
            });
        }
    }
}

/*
 * 통합 diff 읽기 — 결합 diff
 *
 * 변경 전 정책 - `diff --git` 만 파일 경계로 봤다. 충돌 중 파일의 `diff --cc <경로>` 는 앞 파일의 hunk 안에서
 *   버려지고, 그 `@@@` 머리줄이 앞 파일의 새 hunk 로 읽혀 앞 파일에 가짜 hunk 가 붙었다. 결합 diff 하나뿐이면
 *   두 칸 표시 줄(`++`·`- `)이 보통 줄로 읽혀 화면에 깨진 diff 와 적용되지 않는 hunk 단추가 나왔다.
 * 변경 후 정책 - `diff --cc `·`diff --combined ` 도 새 파일을 연다. 그 파일은 `is_combined` 로 표시하고 머리줄
 *   (경로)만 읽으며 본문은 다음 `diff ` 줄까지 건너뛴다(hunk 없음). 보통 파일은 그대로다.
 * 변경 이유 - 결합 diff 는 hunk 를 적용할 수 없는 diff 를
 *   보이지 않게 한다(외부 계약 아닌 결함).
 * 영향 범위 - 충돌 중인 파일의 diff 탭(작업 트리 쪽), 그 hunk 단추. 커밋 상세(머지는 첫 부모 diff)는 영향 없음.
 */
pub fn parse_diff(text: &str) -> Vec<FileDiff> {
    let mut b = Builder::default();
    for line in text.split('\n') {
        if line.starts_with("diff --git ") {
            b.close_file();
            b.header.push(line.to_string());
        } else if line.starts_with("diff --cc ") || line.starts_with("diff --combined ") {
            b.close_file();
            b.header.push(line.to_string());
            b.combined = true;
        } else if b.skipping {
            // 결합 diff 본문.
        } else if b.combined && line.starts_with("@@") {
            b.skipping = true;
        } else if line.starts_with("@@") {
            b.close_hunk();
            let (old_start, old_count, new_start, new_count) = parse_range(line);
            b.old_line = old_start;
            b.new_line = new_start;
            b.hunk = Some(Hunk {
                header: line.to_string(),
                old_start,
                old_count,
                new_start,
                new_count,
                lines: Vec::new(),
            });
        } else if b.hunk.is_some() {
            if let Some(rest) = line.strip_prefix('+') {
                b.push_line(LineKind::Added, rest.to_string(), false, true);
            } else if let Some(rest) = line.strip_prefix('-') {
                b.push_line(LineKind::Removed, rest.to_string(), true, false);
            } else if line.starts_with('\\') {
                b.push_line(LineKind::NoNewline, line.to_string(), false, false);
            } else if let Some(rest) = line.strip_prefix(' ') {
                b.push_line(LineKind::Context, rest.to_string(), true, true);
            }
            // 빈 줄(전체 diff 끝의 개행)과 그 밖의 줄은 버린다.
        } else if line.is_empty() && b.header.is_empty() {
            // 파일 앞의 빈 줄(빈 diff 전체 포함)은 가짜 파일을 만들지 않는다. 현행 Swift 파서는 빈
            // 입력에서 머리줄 하나짜리 파일을 돌려줬다 — 외부 계약이 아닌 결함이라 재현하지 않는다.
        } else {
            if line.starts_with("Binary files ") {
                b.binary = true;
            }
            b.header.push(line.to_string());
        }
    }
    b.close_file();
    b.files
}

fn header_path(header: &[String], prefix: &str) -> Option<String> {
    let line = header.iter().find(|l| l.starts_with(prefix))?;
    let raw = line[prefix.len()..].split('\t').next().unwrap_or_default();
    if raw == "/dev/null" {
        return None;
    }
    Some(
        raw.strip_prefix("a/")
            .or_else(|| raw.strip_prefix("b/"))
            .unwrap_or(raw)
            .to_string(),
    )
}

/// `@@ -a,b +c,d @@ …`(개수가 빠지면 1).
fn parse_range(header: &str) -> (u32, u32, u32, u32) {
    let parts: Vec<&str> = header.split(' ').filter(|p| !p.is_empty()).collect();
    let pair = |token: Option<&&str>| -> (u32, u32) {
        let Some(token) = token else {
            return (0, 0);
        };
        let mut numbers = token.get(1..).unwrap_or_default().split(',');
        let start = numbers.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let count = numbers.next().map_or(1, |n| n.parse().unwrap_or(1));
        (start, count)
    };
    let old = pair(parts.get(1));
    let new = pair(parts.get(2));
    (old.0, old.1, new.0, new.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = concat!(
        "diff --git a/f.txt b/f.txt\n",
        "index 1111111..2222222 100644\n",
        "--- a/f.txt\n",
        "+++ b/f.txt\n",
        "@@ -1,3 +1,3 @@\n",
        " one\n",
        "-two\n",
        "+TWO\n",
        " three\n",
        "@@ -10,2 +10,3 @@ func x()\n",
        " ten\n",
        "+ten and a half\n",
        " eleven\n",
    );

    /// Swift `testParsesHunksAndLineNumbers` 가 확인하던 것.
    #[test]
    fn parses_hunks_and_line_numbers() {
        let files = parse_diff(SAMPLE);
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.old_path.as_deref(), Some("f.txt"));
        assert_eq!(file.new_path.as_deref(), Some("f.txt"));
        assert_eq!(file.hunks.len(), 2);
        assert_eq!((file.added(), file.removed()), (2, 1));
        let second = &file.hunks[1];
        assert_eq!((second.old_start, second.old_count), (10, 2));
        assert_eq!((second.new_start, second.new_count), (10, 3));
        assert_eq!(second.lines[1].kind, LineKind::Added);
        assert_eq!(second.lines[1].new_line, Some(11));
        assert_eq!(second.lines[1].old_line, None);
        assert_eq!(second.lines[2].old_line, Some(11));
        assert!(!file.is_binary);
    }

    /// Swift `testSingleHunkPatchKeepsFileHeader` 가 확인하던 것.
    #[test]
    fn single_hunk_patch_keeps_file_header() {
        let file = &parse_diff(SAMPLE)[0];
        let patch = file.patch_for_hunk(1).unwrap();
        assert!(patch.starts_with("diff --git a/f.txt b/f.txt\n"));
        assert!(patch.contains("@@ -10,2 +10,3 @@ func x()\n ten\n+ten and a half\n eleven\n"));
        assert!(!patch.contains("TWO"), "다른 hunk 는 빠짐");
        assert!(file.patch_for_hunk(2).is_none());
    }

    /// Swift `testNewFileHasNoOldPath` 가 확인하던 것.
    #[test]
    fn new_file_has_no_old_path() {
        let diff = "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+hello";
        let file = &parse_diff(diff)[0];
        assert_eq!(file.old_path, None);
        assert_eq!(file.new_path.as_deref(), Some("n.txt"));
        assert_eq!(file.hunks[0].new_count, 1);
        assert_eq!(file.hunks[0].lines[0].new_line, Some(1));
    }

    #[test]
    fn binary_no_newline_and_several_files() {
        let diff = "diff --git a/img.png b/img.png\nindex 1..2 100644\nBinary files a/img.png and b/img.png differ\n\
diff --git a/t.txt b/t.txt\n--- a/t.txt\n+++ b/t.txt\t\n@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+b\n\\ No newline at end of file\n";
        let files = parse_diff(diff);
        assert_eq!(files.len(), 2);
        assert!(files[0].is_binary && files[0].hunks.is_empty());
        assert!(!files[1].is_binary);
        assert_eq!(files[1].new_path.as_deref(), Some("t.txt"), "탭 뒤는 버림");
        let kinds: Vec<LineKind> = files[1].hunks[0].lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Removed,
                LineKind::NoNewline,
                LineKind::Added,
                LineKind::NoNewline
            ]
        );
        assert!(
            files[1]
                .patch_for_hunk(0)
                .unwrap()
                .ends_with("+b\n\\ No newline at end of file\n")
        );
        assert!(parse_diff("").is_empty());
    }

    /// 충돌 중 결합 diff 는 파일로 남기되 hunk 없이 `is_combined`, 보통 diff 는 그대로.
    #[test]
    fn combined_diffs_become_their_own_file_without_hunks() {
        let patch = "diff --git a/a b/a\n@@ -1 +1 @@\n-a\n+b\ndiff --cc c.js\n@@@ -1,1 -1,1 +1,1 @@@\ndiff --git a/d b/d\n+x\n";
        let files = parse_diff(patch);
        assert_eq!(files.len(), 3);
        assert_eq!(
            files[0].hunks.len(),
            1,
            "결합 diff 머리줄이 앞 파일 hunk 가 되지 않는다"
        );
        assert!(!files[0].is_combined && !files[2].is_combined);
        assert!(files[1].is_combined && files[1].hunks.is_empty());
        assert_eq!(files[1].header_lines[0], "diff --cc c.js");
        assert!(files[1].patch_for_hunk(0).is_none());
        // 실제 git 의 결합 diff 하나(충돌 파일 diff 탭이 받는 모양).
        let conflict = "diff --cc f.txt\nindex 1,2..0000000\n--- a/f.txt\n+++ b/f.txt\n@@@ -1,1 -1,1 +1,5 @@@\n++<<<<<<< HEAD\n +ours\n++=======\n+ theirs\n++>>>>>>> side\n";
        let files = parse_diff(conflict);
        assert_eq!(files.len(), 1);
        assert!(files[0].is_combined && files[0].hunks.is_empty());
        assert_eq!(files[0].new_path.as_deref(), Some("f.txt"));
        assert_eq!((files[0].added(), files[0].removed()), (0, 0));
    }
}
