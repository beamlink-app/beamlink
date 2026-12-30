//! deck 노트 저장소. 노트 하나 = 노트 폴더(기본 `~/.deck/notes`) 아래 Markdown 파일 하나라서
//! 어떤 에디터로도 열 수 있다. 파일이 원본이다.
//!
//! 형식:
//!
//! ```text
//! <!-- deck-note {"v":1,"id":"n…","scope":"global|ws:ID|proj:ID","scopeName":"…","created":"…"} -->
//! # 제목
//!
//! ## 2026-11-18 14:02 · m3k9x        메모 하나(본문은 다음 머리줄까지)
//! 메모 본문
//! <!-- thread {…} -->               에이전트 대화(원문 JSON 그대로 보존)
//! > 에이전트 이름                     요약의 읽기용 사본(읽을 때는 버린다)
//! <!-- issue {…} -->                연결한 이슈(원문 그대로 보존)
//! ```
//!
//! 머리줄·주석처럼 보이는 본문 줄은 앞에 역슬래시를 붙여 쓰고 읽을 때 뗀다. JSON 은 브라우저 `JSON.stringify` 와
//! 같은 바이트로 쓰고 `-->` 는 `--\u003e` 로 바꾼다. 읽을 때 머리 주석의 표시 이름은 `<소문자>-note` 면 다 받는다
//! (옛 노트 파일도 그대로 읽힌다). 쓰기는 늘 `deck-note`.

use std::path::{Path, PathBuf};

use beamlink_protocol::Json;

use super::bridge::BridgeError;

/// 노트 폴더 기본값(경로를 유지하면 이관이 필요 없다).
pub const DEFAULT_ROOT: &str = "~/.deck/notes";
/// 노트 파일 깊이 한도(폴더/파일 — 목록·읽기·쓰기 공통).
const MAX_DEPTH: usize = 3;
/// 노트 파일 크기 한도(페이지 메시지 한도와 같게).
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// `global`·`ws`·`proj`.
    pub kind: String,
    pub id: String,
    pub name: String,
}

impl Scope {
    pub fn global() -> Self {
        Self {
            kind: "global".into(),
            id: String::new(),
            name: String::new(),
        }
    }

    pub fn key(&self) -> String {
        if self.kind == "global" {
            "global".into()
        } else {
            format!("{}:{}", self.kind, self.id)
        }
    }

    /// 노트 폴더 안 하위 폴더 이름.
    pub fn dir(&self) -> String {
        if self.kind == "global" {
            "global".into()
        } else {
            format!("{}-{}", self.kind, slug(&self.name))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// `YYYY-MM-DD HH:MM`.
    pub ts: String,
    pub text: String,
    /// thread 주석 안 JSON 원문.
    pub thread: Option<String>,
    /// issue 주석 안 JSON 원문.
    pub issue: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    /// 노트 폴더 기준 상대 경로(아직 저장 안 했으면 None).
    pub file: Option<String>,
    pub title: String,
    pub created: String,
    pub scope: Scope,
    pub entries: Vec<Entry>,
}

/// 브라우저 `JSON.stringify` 와 같은 문자열 바이트.
fn js_string(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 주석 안에 넣을 JSON 한 줄(`-->` 가 주석을 닫지 않게).
fn comment_json(raw: &str) -> String {
    raw.replace("-->", "--\\u003e")
}

fn header_json(note: &Note) -> String {
    let mut out = String::from("{\"v\":1,\"id\":");
    js_string(&note.id, &mut out);
    out.push_str(",\"scope\":");
    js_string(&note.scope.key(), &mut out);
    out.push_str(",\"scopeName\":");
    js_string(&note.scope.name, &mut out);
    out.push_str(",\"created\":");
    js_string(&note.created, &mut out);
    out.push('}');
    comment_json(&out)
}

/// 머리줄(`## 2026-…`)이나 주석(`<!-- `)으로 읽힐 줄 앞에 역슬래시를 하나 더한다(이미 붙은 것까지 포함).
fn is_special(rest: &str) -> bool {
    rest.starts_with("<!-- ")
        || (rest.starts_with("## ") && rest[3..].chars().next().is_some_and(|c| c.is_ascii_digit()))
}

pub fn escape(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let rest = line.trim_start_matches('\\');
            if is_special(rest) {
                format!("\\{line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn unescape(text: &str) -> String {
    text.split('\n')
        .map(|line| match line.strip_prefix('\\') {
            Some(after) if is_special(after.trim_start_matches('\\')) => after.to_string(),
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 파일 이름용: 소문자, 글자·숫자 아닌 것은 `-` 로 묶고 앞뒤 `-` 를 떼고 40자까지. 비면 `note`.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in text.to_lowercase().chars() {
        if c.is_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    // 앞뒤 `-` 는 위에서 이미 만들지 않았다. 자른 끝에 `-` 가 남을 수 있다(다시 다듬지 않는다).
    let out: String = out.chars().take(40).collect();
    if out.is_empty() { "note".into() } else { out }
}

pub fn serialize(note: &Note) -> String {
    let mut out = vec![
        format!("<!-- deck-note {} -->", header_json(note)),
        format!("# {}", note.title),
        String::new(),
    ];
    for entry in &note.entries {
        out.push(format!("## {} · {}", entry.ts, entry.id));
        out.push(escape(&entry.text));
        if let Some(thread) = &entry.thread {
            out.push(format!("<!-- thread {} -->", comment_json(thread)));
            let parsed = beamlink_protocol::parse_json(thread.as_bytes()).ok();
            let field = |key: &str| {
                parsed
                    .as_ref()
                    .and_then(|v| v.get(key))
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let summary = field("summary");
            let summary = summary.trim();
            if !summary.is_empty() {
                out.push(format!("> {}", field("agent")));
                out.extend(summary.split('\n').map(|l| format!("> {l}")));
            }
        }
        if let Some(issue) = &entry.issue {
            out.push(format!("<!-- issue {} -->", comment_json(issue)));
        }
        out.push(String::new());
    }
    out.join("\n")
}

/// `## YYYY-MM-DD HH:MM[ · id]` → (시각, id).
fn heading(line: &str) -> Option<(String, Option<String>)> {
    let rest = line.strip_prefix("## ")?.trim_end();
    let (ts, tail) = rest.split_at(rest.len().min(16));
    let b = ts.as_bytes();
    let shape = b.len() == 16
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b' ',
            13 => *c == b':',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    if tail.is_empty() {
        return Some((ts.to_string(), None));
    }
    let id = tail.strip_prefix(" · ")?;
    (!id.is_empty() && !id.contains(char::is_whitespace))
        .then(|| (ts.to_string(), Some(id.to_string())))
}

fn comment_body<'a>(line: &'a str, tag: &str) -> Option<&'a str> {
    line.strip_prefix(&format!("<!-- {tag} "))?
        .strip_suffix(" -->")
}

/// 머리 주석 `<!-- <이름>-note {…} -->`(이름은 영문 소문자) → JSON 원문.
fn header_body(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("<!-- ")?.strip_suffix(" -->")?;
    let (tag, json) = rest.split_once(' ')?;
    let name = tag.strip_suffix("-note")?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase())).then_some(json)
}

pub fn parse(
    text: &str,
    file: Option<&str>,
    new_id: &mut dyn FnMut(&str) -> String,
    now: &str,
    quick_title: &str,
) -> Note {
    let text = text.replace('\r', "");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut i = 0;
    let mut meta = Json::Null;
    if let Some(json) = lines.first().and_then(|l| header_body(l)) {
        meta = beamlink_protocol::parse_json(json.as_bytes()).unwrap_or(Json::Null);
        i = 1;
    }
    let mut title = String::new();
    if let Some(line) = lines.get(i).and_then(|l| l.strip_prefix("# ")) {
        title = line.trim().to_string();
        i += 1;
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut current: Option<Entry> = None;
    let mut body: Vec<&str> = Vec::new();
    let mut after_thread = false;
    let finish = |current: &mut Option<Entry>, body: &mut Vec<&str>, entries: &mut Vec<Entry>| {
        if let Some(mut entry) = current.take() {
            entry.text = unescape(&body.join("\n")).trim_end().to_string();
            entries.push(entry);
        }
        body.clear();
    };
    for line in &lines[i..] {
        if let Some((ts, id)) = heading(line) {
            finish(&mut current, &mut body, &mut entries);
            after_thread = false;
            current = Some(Entry {
                id: id.unwrap_or_else(|| new_id("m")),
                ts,
                text: String::new(),
                thread: None,
                issue: None,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(json) = comment_body(line, "thread") {
            entry.thread = Some(json.replace("--\\u003e", "-->"));
            after_thread = true;
            continue;
        }
        if let Some(json) = comment_body(line, "issue") {
            entry.issue = Some(json.replace("--\\u003e", "-->"));
            continue;
        }
        if after_thread && (line.starts_with('>') || line.trim().is_empty()) {
            continue;
        }
        after_thread = false;
        body.push(line);
    }
    finish(&mut current, &mut body, &mut entries);
    let field = |key: &str| meta.get(key).and_then(Json::as_str).map(str::to_string);
    let key = field("scope").unwrap_or_else(|| "global".into());
    let scope = match key.split_once(':') {
        Some((kind, id)) if key != "global" => Scope {
            kind: kind.into(),
            id: id.into(),
            name: field("scopeName").unwrap_or_default(),
        },
        _ => Scope::global(),
    };
    Note {
        id: field("id").unwrap_or_else(|| new_id("n")),
        file: file.map(str::to_string),
        title: if title.is_empty() {
            quick_title.to_string()
        } else {
            title
        },
        created: field("created").unwrap_or_else(|| now.to_string()),
        scope,
        entries,
    }
}

/// `p` + 영숫자 5자(소문자 36진).
pub fn new_id(prefix: &str) -> String {
    use beamlink_host::RandomSource as _;
    let mut bytes = [0u8; 8];
    let _ = beamlink_host::SystemRandom.fill(&mut bytes);
    let mut n = u64::from_le_bytes(bytes);
    let mut out = String::from(prefix);
    for _ in 0..5 {
        out.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    out
}

// ── 페이지 왕복(JSON) ──

fn s(text: &str) -> Json {
    Json::String(text.to_string())
}

pub fn note_json(note: &Note) -> Json {
    let opt = |v: &Option<String>| v.as_deref().map_or(Json::Null, s);
    Json::Object(vec![
        ("id".into(), s(&note.id)),
        ("file".into(), opt(&note.file)),
        ("title".into(), s(&note.title)),
        ("created".into(), s(&note.created)),
        (
            "scope".into(),
            Json::Object(vec![
                ("kind".into(), s(&note.scope.kind)),
                ("id".into(), s(&note.scope.id)),
                ("name".into(), s(&note.scope.name)),
            ]),
        ),
        (
            "entries".into(),
            Json::Array(
                note.entries
                    .iter()
                    .map(|e| {
                        Json::Object(vec![
                            ("id".into(), s(&e.id)),
                            ("ts".into(), s(&e.ts)),
                            ("text".into(), s(&e.text)),
                            ("thread".into(), opt(&e.thread)),
                            ("issue".into(), opt(&e.issue)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn text_of(value: &Json, key: &str) -> Option<String> {
    value.get(key).and_then(Json::as_str).map(str::to_string)
}

pub fn scope_from(value: &Json) -> Result<Scope, BridgeError> {
    let kind = text_of(value, "kind").unwrap_or_else(|| "global".into());
    if kind == "global" {
        return Ok(Scope::global());
    }
    if !matches!(kind.as_str(), "ws" | "proj") {
        return Err(BridgeError::bad_args(
            "scope kind must be global, ws or proj",
        ));
    }
    Ok(Scope {
        kind,
        id: text_of(value, "id")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| BridgeError::bad_args("scope id is required"))?,
        name: text_of(value, "name").unwrap_or_default(),
    })
}

pub fn note_from(value: &Json) -> Result<Note, BridgeError> {
    let bad = |what: &str| BridgeError::bad_args(format!("note.{what} is required"));
    let entries = match value.get("entries") {
        Some(Json::Array(items)) => items
            .iter()
            .map(|e| {
                let one_line = |key: &str| text_of(e, key).filter(|v| !v.contains('\n'));
                Ok(Entry {
                    id: one_line("id")
                        .filter(|v| !v.is_empty() && !v.contains(' '))
                        .ok_or_else(|| bad("entries.id"))?,
                    ts: one_line("ts")
                        .filter(|v| heading(&format!("## {v}")).is_some())
                        .ok_or_else(|| bad("entries.ts"))?,
                    text: text_of(e, "text").unwrap_or_default(),
                    thread: one_line("thread"),
                    issue: one_line("issue"),
                })
            })
            .collect::<Result<Vec<_>, BridgeError>>()?,
        _ => Vec::new(),
    };
    let title = text_of(value, "title")
        .unwrap_or_default()
        .replace('\n', " ");
    Ok(Note {
        id: text_of(value, "id")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| bad("id"))?,
        file: text_of(value, "file"),
        title: title.trim().to_string(),
        created: text_of(value, "created").ok_or_else(|| bad("created"))?,
        scope: scope_from(value.get("scope").unwrap_or(&Json::Null))?,
        entries,
    })
}

// ── 파일 ──

/// 노트 폴더 기준 상대 파일 경로 검사: 평범한 이름만, `.md`, 깊이 한도, 숨김 이름 금지.
pub fn check_file(file: &str) -> Result<PathBuf, BridgeError> {
    // Path::components 는 `.` 를 조용히 지우므로 글자 그대로 나눠 본다.
    let parts: Vec<&str> = file.split('/').collect();
    let ok = !file.is_empty()
        && file.ends_with(".md")
        && !file.contains('\0')
        && !file.contains('\\')
        && parts.len() <= MAX_DEPTH
        && parts.iter().all(|p| !p.is_empty() && !p.starts_with('.'));
    if ok {
        Ok(PathBuf::from(file))
    } else {
        Err(BridgeError::new(
            "bad-path",
            format!("not a note file: {file}"),
        ))
    }
}

/// `~` 를 홈으로 편 노트 폴더.
pub fn resolve_root(root: &str, home: &str) -> PathBuf {
    match root.strip_prefix('~') {
        Some(rest) => PathBuf::from(format!("{home}{rest}")),
        None => PathBuf::from(root),
    }
}

/// 노트 폴더 하나에 묶인 저장소.
pub struct Store {
    pub root: PathBuf,
    pub quick_title: String,
}

fn io(error: std::io::Error) -> BridgeError {
    BridgeError::new("io-failed", error.to_string())
}

impl Store {
    fn path(&self, file: &str) -> Result<PathBuf, BridgeError> {
        Ok(self.root.join(check_file(file)?))
    }

    pub fn read(&self, file: &str) -> Result<Option<String>, BridgeError> {
        let path = self.path(file)?;
        match path.metadata() {
            Err(_) => Ok(None),
            Ok(meta) if meta.len() > MAX_BYTES => {
                Err(BridgeError::new("too-large", "note file is too large"))
            }
            Ok(_) => std::fs::read_to_string(&path).map(Some).map_err(io),
        }
    }

    pub fn load(&self, file: &str) -> Result<Note, BridgeError> {
        let text = self
            .read(file)?
            .ok_or_else(|| BridgeError::new("not-found", format!("no note {file}")))?;
        let now = beamlink_host::macos::clock::local_minute_stamp();
        Ok(parse(
            &text,
            Some(file),
            &mut |p| new_id(p),
            &now,
            &self.quick_title,
        ))
    }

    /// 저장(파일 이름이 없으면 `<scope dir>/<YYYYMMDD>-<제목>-<id>.md`). 임시 파일에 쓴 뒤 바꿔 넣는다.
    pub fn save(&self, mut note: Note) -> Result<Note, BridgeError> {
        if note.file.is_none() {
            let day: String =
                beamlink_host::macos::clock::local_minute_stamp()[..10].replace('-', "");
            note.file = Some(format!(
                "{}/{day}-{}-{}.md",
                note.scope.dir(),
                slug(&note.title),
                note.id
            ));
        }
        let file = note.file.clone().unwrap_or_default();
        let path = self.path(&file)?;
        let parent = path.parent().unwrap_or(&self.root).to_path_buf();
        std::fs::create_dir_all(&parent).map_err(io)?;
        let temp = path.with_extension("md.tmp");
        std::fs::write(&temp, serialize(&note)).map_err(io)?;
        std::fs::rename(&temp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            io(e)
        })?;
        Ok(note)
    }

    /// 그 범위의 "빠른 메모" 노트(`<scope dir>/quick.md`, 없으면 만든다)에 메모 하나를 더한다.
    pub fn quick_add(&self, scope: Scope, text: &str) -> Result<Note, BridgeError> {
        let file = format!("{}/quick.md", scope.dir());
        let now = beamlink_host::macos::clock::local_minute_stamp();
        let mut note = match self.read(&file)? {
            Some(existing) => parse(
                &existing,
                Some(&file),
                &mut |p| new_id(p),
                &now,
                &self.quick_title,
            ),
            None => Note {
                id: new_id("n"),
                file: Some(file),
                title: self.quick_title.clone(),
                created: now.clone(),
                scope,
                entries: Vec::new(),
            },
        };
        note.entries.push(Entry {
            id: new_id("m"),
            ts: now,
            text: text.trim_end().to_string(),
            thread: None,
            issue: None,
        });
        self.save(note)
    }

    /// 노트 목록(최근 수정 먼저): 파일·수정 시각(ms)·메모 수·id·제목·범위.
    pub fn list(&self) -> Vec<Json> {
        let mut rows: Vec<(u128, Json)> = Vec::new();
        let mut stack = vec![(self.root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() && depth + 1 < MAX_DEPTH {
                    stack.push((path, depth + 1));
                    continue;
                }
                if !kind.is_file() || !name.ends_with(".md") {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(&self.root) else {
                    continue;
                };
                let file = rel.to_string_lossy().into_owned();
                let Ok(Some(text)) = self.read(&file) else {
                    continue;
                };
                let metadata = entry.metadata().ok();
                let millis = |time: Option<std::time::SystemTime>| {
                    time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis())
                };
                let mtime = millis(metadata.as_ref().and_then(|m| m.modified().ok()));
                // 헤더에 만든 시각이 없는 수기 노트는 파일이 생긴 시각으로 정렬한다(목록 정렬 "만든 날짜").
                let birth = millis(metadata.as_ref().and_then(|m| m.created().ok()));
                let note = parse(
                    &text,
                    Some(&file),
                    &mut |p| new_id(p),
                    "",
                    &self.quick_title,
                );
                let row = Json::Object(vec![
                    ("file".into(), s(&file)),
                    ("mtime".into(), Json::Number(mtime.to_string())),
                    ("created".into(), s(&note.created)),
                    ("birth".into(), Json::Number(birth.to_string())),
                    ("count".into(), Json::Number(note.entries.len().to_string())),
                    ("id".into(), s(&note.id)),
                    ("title".into(), s(&note.title)),
                    (
                        "scope".into(),
                        note_json(&note).get("scope").cloned().unwrap_or(Json::Null),
                    ),
                ]);
                rows.push((mtime, row));
            }
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.0));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// 노트 파일을 휴지통으로(되돌릴 수 있다).
    pub fn trash(
        &self,
        file: &str,
        mover: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), BridgeError> {
        let path = self.path(file)?;
        if !path.is_file() {
            return Err(BridgeError::new("not-found", format!("no note {file}")));
        }
        mover(&path).map_err(|e| BridgeError::new("trash-failed", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> impl FnMut(&str) -> String {
        let mut n = 0;
        move |p: &str| {
            n += 1;
            format!("{p}{n:05}")
        }
    }

    fn sample() -> Note {
        Note {
            id: "nabc12".into(),
            file: None,
            title: "Plan / 계획".into(),
            created: "2026-12-05 10:00".into(),
            scope: Scope { kind: "proj".into(), id: "/p/hub".into(), name: "hub".into() },
            entries: vec![
                Entry {
                    id: "m1".into(),
                    ts: "2026-12-05 10:01".into(),
                    text: "first\n## 2026 looks like a heading\n<!-- looks like a comment\n\\## 2026 already escaped".into(),
                    thread: Some(r#"{"agent":"Claude Code","summary":"did a\nand b","note":"a --> b"}"#.into()),
                    issue: None,
                },
                Entry {
                    id: "m2".into(),
                    ts: "2026-12-05 10:02".into(),
                    text: "second".into(),
                    thread: None,
                    issue: Some(r#"{"label":"ACM-1","url":"https://x/1"}"#.into()),
                },
            ],
        }
    }

    #[test]
    fn writes_the_documented_layout() {
        let text = serialize(&sample());
        let expected = [
            r#"<!-- deck-note {"v":1,"id":"nabc12","scope":"proj:/p/hub","scopeName":"hub","created":"2026-12-05 10:00"} -->"#,
            "# Plan / 계획",
            "",
            "## 2026-12-05 10:01 · m1",
            "first",
            "\\## 2026 looks like a heading",
            "\\<!-- looks like a comment",
            "\\\\## 2026 already escaped",
            r#"<!-- thread {"agent":"Claude Code","summary":"did a\nand b","note":"a --\u003e b"} -->"#,
            "> Claude Code",
            "> did a",
            "> and b",
            "## 2026-12-05 10:02 · m2",
            "second",
            r#"<!-- issue {"label":"ACM-1","url":"https://x/1"} -->"#,
            "",
        ]
        .join("\n");
        // 메모 사이 빈 줄 하나.
        let expected = expected.replace("> and b\n## ", "> and b\n\n## ");
        assert_eq!(text, expected);
    }

    #[test]
    fn parse_round_trips_and_accepts_other_header_names() {
        let note = sample();
        let text = serialize(&note);
        let back = parse(&text, Some("proj-hub/x.md"), &mut ids(), "now", "Quick");
        assert_eq!(
            back.entries, note.entries,
            "본문 이스케이프·thread·issue 원문 그대로"
        );
        assert_eq!(
            (back.id.as_str(), back.title.as_str(), back.scope.clone()),
            ("nabc12", "Plan / 계획", note.scope.clone())
        );
        assert_eq!(serialize(&back), text, "다시 써도 같은 바이트");
        // 다른 표시 이름의 머리 주석(옛 파일)도 읽는다. 머리 주석이 없거나 깨져도 메모는 남는다.
        let other = text.replacen("<!-- deck-note ", "<!-- oldtool-note ", 1);
        assert_eq!(parse(&other, None, &mut ids(), "now", "Quick").id, "nabc12");
        let bare = "# T\n\n## 2026-01-02 03:04\nhello\r\n";
        let parsed = parse(bare, None, &mut ids(), "now", "Quick");
        assert_eq!(
            (
                parsed.entries[0].id.as_str(),
                parsed.entries[0].text.as_str()
            ),
            ("m00001", "hello"),
            "메모 id 를 먼저 만들고 노트 id 는 머리 주석이 없을 때 끝에 만든다"
        );
        assert_eq!(
            (
                parsed.id.as_str(),
                parsed.created.as_str(),
                parsed.scope.kind.as_str()
            ),
            ("n00002", "now", "global")
        );
        assert_eq!(parse("", None, &mut ids(), "now", "Quick").title, "Quick");
    }

    #[test]
    fn slugs_and_paths() {
        assert_eq!(slug("Plan / 계획 v2!"), "plan-계획-v2");
        assert_eq!(slug("  ---  "), "note");
        assert_eq!(slug(&"a".repeat(60)).len(), 40);
        assert_eq!(Scope::global().dir(), "global");
        assert_eq!(sample().scope.dir(), "proj-hub");
        for good in ["global/quick.md", "proj-hub/20261205-a-n1.md"] {
            assert!(check_file(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "../x.md",
            "/abs.md",
            "a/b/c/d.md",
            "a.txt",
            ".threads/x.md",
            "a/./b.md",
        ] {
            assert!(check_file(bad).is_err(), "{bad}");
        }
        assert_eq!(
            resolve_root("~/.deck/notes", "/Users/k"),
            PathBuf::from("/Users/k/.deck/notes")
        );
        assert!(new_id("m").starts_with('m') && new_id("m").len() == 6);
    }

    #[test]
    fn store_saves_lists_quick_adds_and_trashes() {
        let dir = std::env::temp_dir().join(format!("bl-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store {
            root: dir.clone(),
            quick_title: "Quick".into(),
        };
        let saved = store.save(sample()).unwrap();
        let file = saved.file.clone().unwrap();
        assert!(
            file.starts_with("proj-hub/") && file.ends_with("-plan-계획-nabc12.md"),
            "{file}"
        );
        assert_eq!(store.load(&file).unwrap().entries.len(), 2);
        let scope = Scope::global();
        store.quick_add(scope.clone(), "one").unwrap();
        let note = store.quick_add(scope, "two\n").unwrap();
        assert_eq!(
            (
                note.file.as_deref(),
                note.entries.len(),
                note.title.as_str()
            ),
            (Some("global/quick.md"), 2, "Quick")
        );
        assert_eq!(note.entries[1].text, "two");
        let listed = store.list();
        assert_eq!(listed.len(), 2);
        // 정렬용: 헤더의 만든 시각과 파일이 생긴 시각(ms)도 싣는다.
        assert!(listed.iter().all(|r| {
            r.get("created").and_then(Json::as_str).is_some()
                && r.get("birth")
                    .and_then(Json::integer)
                    .is_some_and(|b| b > 0)
        }));
        assert!(
            listed
                .iter()
                .any(|r| r.get("count").and_then(Json::integer) == Some(2))
        );
        assert!(
            !std::fs::read_dir(dir.join("global"))
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        );
        let mut moved = None;
        store
            .trash("global/quick.md", |p| {
                moved = Some(p.to_path_buf());
                Ok(())
            })
            .unwrap();
        assert_eq!(moved, Some(dir.join("global/quick.md")));
        assert_eq!(
            store.trash("global/none.md", |_| Ok(())).unwrap_err().code,
            "not-found"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_json_round_trips_and_rejects_bad_fields() {
        let note = sample();
        assert_eq!(note_from(&note_json(&note)).unwrap(), note);
        let mut bad = note_json(&note);
        if let Json::Object(fields) = &mut bad {
            fields.retain(|(k, _)| k != "created");
        }
        assert_eq!(note_from(&bad).unwrap_err().code, "bad-args");
        let scope = beamlink_protocol::parse_json(br#"{"kind":"etc","id":"x"}"#).unwrap();
        assert!(scope_from(&scope).is_err());
    }
}
