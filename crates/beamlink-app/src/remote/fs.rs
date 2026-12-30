//! 원격 파일·git 공급자(원격 머신 6단계).
//!
//! - 범위(탭 scope) → 공급: 이 Mac 폴더는 직접(`beamlink_git::files::Root`·로컬 git), 원격 머신 폴더
//!   (`machine:<id>:<폴더>`)는 그 머신 링크의 `app.call ext.dispatch`.
//! - 네이티브 파일 트리는 [`ProjectFs`] 하나만 본다. 원격 공급의 호출은 모두 막는(blocking) 호출이라 UI 스레드에서
//!   부르지 않는다(트리는 원격이면 목록을 백그라운드에서 읽는다).
//! - 웹 표면(에디터·git 패널·diff 탭)은 문맥의 `remote` 값([`RemoteSource::tag`])으로 원격을 안다
//!   ([`dispatch_surface`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use beamlink_git::files::{Entry, EntryKind, FileError, Root};
use beamlink_git::status::FileState;
use beamlink_protocol::Json;

use crate::ext::bridge::BridgeError;

/// 원격 공급 출처.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RemoteSource {
    /// BeamLink 가 깔린 다른 Mac(머신 id).
    Machine(String),
}

impl RemoteSource {
    /// 탭 범위 → (출처, 그 출처의 폴더). 이 Mac 범위면 None.
    pub fn from_scope(scope: &str) -> Option<(Self, String)> {
        crate::workspace::machine_hub::parse_remote_scope(scope)
            .map(|(machine, folder)| (Self::Machine(machine.to_string()), folder.to_string()))
    }

    /// 웹 표면 문맥에 싣는 값(`machine:<id>`).
    pub fn tag(&self) -> String {
        let Self::Machine(id) = self;
        format!("machine:{id}")
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        tag.strip_prefix("machine:")
            .filter(|id| !id.is_empty())
            .map(|id| Self::Machine(id.to_string()))
    }
}

/// 원격 머신 앱 호출(`ext.dispatch` 한 번) — (extension, verb, args, 확인 받음) → 그 verb 의 결과. 막는다.
/// 확인 받음은 요청한 Mac 에서 확인 시트를 거쳤을 때만 true(params 의 `confirmed`).
pub type MachineCall =
    Arc<dyn Fn(&str, &str, Json, bool) -> Result<Json, BridgeError> + Send + Sync>;

/// 원격 머신 파일 올리기 — (그 Mac 의 폴더, 이름, 바이트) → 그 Mac 이 받은 파일 경로. 막는다.
pub type MachineUpload =
    Arc<dyn Fn(&str, &str, &[u8]) -> Result<String, BridgeError> + Send + Sync>;

/// 이 크기를 넘는 원격 저장은 파일 스트림으로 올린다(앱 호출 요청 256 KiB 상한 아래로 여유를 둔 값).
pub const STREAM_WRITE_THRESHOLD: usize = 192 * 1024;

/// 원격 머신 앱 호출 하나(`app.call {method, params}`) — 답 `data`. 막는다.
pub type MachineApp = Arc<dyn Fn(&str, Json) -> Result<Json, BridgeError> + Send + Sync>;

/// 원격 출처(원격 머신)의 실행 수단: 그 머신의 그 root 에 묶인 `ext.dispatch`, 파일 올리기, 그 밖의 앱 호출(검색).
#[derive(Clone)]
pub struct Backend {
    pub call: MachineCall,
    /// 없으면(시험 등) 큰 저장도 `files.write` 한 번으로 보낸다.
    pub upload: Option<MachineUpload>,
    pub app: MachineApp,
}

/// 페이지를 이어 받을 때의 상한(서버가 `next` 를 잘못 줘도 끝나게).
const MAX_PAGES: usize = 256;

/// 다음 쪽 시작(`next`). 없거나 앞으로 가지 않으면 끝.
fn next_cursor(answer: &Json, cursor: usize) -> Option<usize> {
    answer
        .get("next")
        .and_then(Json::integer)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > cursor)
}

/*
 * 원격 범위 ⌘P·전체 검색 (사용자 승인 B3)
 *
 * 변경 전 정책 - 빠른 열기·전체 검색은 지금 폴더 값을 이 Mac 경로로 보고 찾았다(원격 범위는 결과가 없었다).
 * 변경 후 정책 - 범위가 원격 머신이면 그 Mac 에 `search.files`·`search.text` 를 보내 `next` 가 없을 때까지 쪽을 이어
 *   받는다(이 Mac 피커·검색 화면은 받은 목록·결과를 로컬과 같은 규칙으로 보인다). 취소 표지가 서면 다음 쪽을 받지
 *   않는다. 쪽 수는 [`MAX_PAGES`] 까지.
 * 변경 이유 - 원격 범위에서도 ⌘P·전체 검색이 로컬과 같게.
 * 영향 범위 - 원격 범위의 ⌘P 목록·전체 검색 결과.
 */
pub fn remote_files(app: &MachineApp, root: &str) -> Result<Vec<String>, BridgeError> {
    let mut files = Vec::new();
    let mut cursor = 0usize;
    for _ in 0..MAX_PAGES {
        let answer = app(
            "search.files",
            Json::Object(vec![
                ("root".into(), Json::String(root.to_string())),
                ("cursor".into(), Json::Number(cursor.to_string())),
            ]),
        )?;
        if let Some(Json::Array(items)) = answer.get("files") {
            files.extend(items.iter().filter_map(Json::as_str).map(str::to_string));
        }
        match next_cursor(&answer, cursor) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(files)
}

/// 원격 전체 검색(쪽을 이어 받아 로컬 결과와 같은 `Found`). 취소되면 받은 데까지 `cancelled`.
pub fn remote_search(
    app: &MachineApp,
    root: &str,
    query: &str,
    options: &beamlink_git::search::Options,
    cancel: &beamlink_git::search::Cancel,
) -> Result<beamlink_git::search::Found, BridgeError> {
    use beamlink_git::search::{Engine, Found, Match};
    let mut found = Found {
        engine: Engine::Grep,
        matches: Vec::new(),
        truncated: false,
        cancelled: false,
    };
    let mut cursor = 0usize;
    let number = |value: &Json| value.integer().and_then(|n| usize::try_from(n).ok());
    for _ in 0..MAX_PAGES {
        if cancel.is_cancelled() {
            found.cancelled = true;
            return Ok(found);
        }
        let answer = app(
            "search.text",
            Json::Object(vec![
                ("root".into(), Json::String(root.to_string())),
                ("query".into(), Json::String(query.to_string())),
                (
                    "options".into(),
                    Json::Object(vec![
                        ("caseSensitive".into(), Json::Bool(options.case_sensitive)),
                        ("wholeWord".into(), Json::Bool(options.whole_word)),
                        ("regex".into(), Json::Bool(options.regex)),
                    ]),
                ),
                ("cursor".into(), Json::Number(cursor.to_string())),
            ]),
        )?;
        found.engine = match answer.get("engine").and_then(Json::as_str) {
            Some("rg") => Engine::Ripgrep,
            Some("git grep") => Engine::GitGrep,
            _ => Engine::Grep,
        };
        found.truncated = matches!(answer.get("truncated"), Some(Json::Bool(true)));
        if let Some(Json::Array(items)) = answer.get("matches") {
            found.matches.extend(items.iter().filter_map(|item| {
                let ranges = match item.get("ranges") {
                    Some(Json::Array(ranges)) => ranges
                        .iter()
                        .filter_map(|range| match range {
                            Json::Array(pair) if pair.len() == 2 => {
                                Some((number(&pair[0])?, number(&pair[1])?))
                            }
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Some(Match {
                    path: item.get("path").and_then(Json::as_str)?.to_string(),
                    line: item
                        .get("line")
                        .and_then(Json::integer)
                        .and_then(|l| u64::try_from(l).ok())?,
                    preview: item
                        .get("preview")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    ranges,
                })
            }));
        }
        match next_cursor(&answer, cursor) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(found)
}

// ── 트리 git 색 ─────────────────────────────────────────────────────────

fn state_code(state: FileState) -> &'static str {
    match state {
        FileState::Conflicted => "conflicted",
        FileState::Deleted => "deleted",
        FileState::Added => "added",
        FileState::Untracked => "untracked",
        FileState::Renamed => "renamed",
        FileState::Modified => "modified",
        FileState::TypeChanged => "typeChanged",
        FileState::Ignored => "ignored",
    }
}

fn state_from_code(code: &str) -> Option<FileState> {
    Some(match code {
        "conflicted" => FileState::Conflicted,
        "deleted" => FileState::Deleted,
        "added" => FileState::Added,
        "untracked" => FileState::Untracked,
        "renamed" => FileState::Renamed,
        "modified" => FileState::Modified,
        "typeChanged" => FileState::TypeChanged,
        "ignored" => FileState::Ignored,
        _ => return None,
    })
}

/// 트리 git 색 → `{states:{경로:상태}}`.
pub fn decorations_json(decorations: &HashMap<String, FileState>) -> Json {
    let mut pairs: Vec<(String, Json)> = decorations
        .iter()
        .map(|(path, state)| (path.clone(), Json::String(state_code(*state).into())))
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    Json::Object(vec![("states".into(), Json::Object(pairs))])
}

pub fn decorations_from_json(value: &Json) -> HashMap<String, FileState> {
    match value.get("states") {
        Some(Json::Object(pairs)) => pairs
            .iter()
            .filter_map(|(path, code)| Some((path.clone(), state_from_code(code.as_str()?)?)))
            .collect(),
        _ => HashMap::new(),
    }
}

/// `root` 기준 트리 git 색(저장소 꼭대기 아래 하위 폴더면 접두어를 뗀다). 저장소가 아니면 None.
fn decorations_for(
    git: &beamlink_git::Git,
    root_prefix: &str,
) -> Option<HashMap<String, FileState>> {
    let status = git.status(true).ok()?;
    Some(
        status
            .decorations()
            .into_iter()
            .filter_map(|(key, state)| {
                if root_prefix.is_empty() {
                    return Some((key, state));
                }
                key.strip_prefix(&format!("{root_prefix}/"))
                    .map(|rest| (rest.to_string(), state))
            })
            .collect(),
    )
}

/// 이 Mac 폴더의 트리 git 색(파일 패널·원격 머신 `files.gitStatus` 가 같은 규칙).
pub fn local_decorations(root: &Path) -> Option<HashMap<String, FileState>> {
    let repo = beamlink_git::repository_root(root)?;
    let prefix = root
        .strip_prefix(&repo)
        .ok()?
        .to_string_lossy()
        .trim_matches('/')
        .to_string();
    decorations_for(&beamlink_git::Git::new(&repo), &prefix)
}

// ── 파일 트리 공급 ──────────────────────────────────────────────────────

/// 원격 파일 트리 하나(루트에 묶임). 모든 호출은 막는다 — UI 스레드에서 부르지 않는다.
pub trait RemoteTree: Send + Sync {
    fn list(&self, rel: &str) -> Result<Vec<Entry>, FileError>;
    fn create_file(&self, rel: &str) -> Result<(), FileError>;
    fn create_dir(&self, rel: &str) -> Result<(), FileError>;
    fn rename(&self, from: &str, to: &str) -> Result<(), FileError>;
    fn duplicate(&self, rel: &str) -> Result<String, FileError>;
    fn move_into(&self, from: &str, folder: &str) -> Result<String, FileError>;
    fn exists(&self, rel: &str) -> bool;
    /// 지우기(그 Mac 의 휴지통).
    fn remove(&self, rel: &str) -> Result<(), FileError>;
    fn decorations(&self) -> Option<HashMap<String, FileState>>;
}

/*
 * 파일 트리 공급 경계 (원격 머신 6단계)
 *
 * 변경 전 정책 - 파일 패널은 늘 이 Mac 폴더를 `Root` 로 직접 읽었다.
 * 변경 후 정책 - 패널은 `ProjectFs` 하나를 본다: 이 Mac 은 `Local(Root)`(전과 같음 — UI 스레드에서 바로 읽기·FSEvents
 *   감시), 원격 머신은 `Remote`(막는 호출 — 패널이 백그라운드에서 부르고, 감시 대신 보일 때만 짧게 다시
 *   읽는다).
 * 변경 이유 - 원격에서도 파일 트리가 로컬과 같게(사용자 확정), 원격 호출은 UI 스레드 밖에서.
 * 영향 범위 - 오른쪽 파일 패널의 목록·파일 작업.
 */
#[derive(Clone)]
pub enum ProjectFs {
    Local(Root),
    Remote(Arc<dyn RemoteTree>),
}

impl ProjectFs {
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub fn list(&self, rel: &str) -> Result<Vec<Entry>, FileError> {
        match self {
            Self::Local(root) => root.list(rel),
            Self::Remote(tree) => tree.list(rel),
        }
    }

    pub fn create_file(&self, rel: &str) -> Result<(), FileError> {
        match self {
            Self::Local(root) => root.create_file(rel),
            Self::Remote(tree) => tree.create_file(rel),
        }
    }

    pub fn create_dir(&self, rel: &str) -> Result<(), FileError> {
        match self {
            Self::Local(root) => root.create_dir(rel),
            Self::Remote(tree) => tree.create_dir(rel),
        }
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<(), FileError> {
        match self {
            Self::Local(root) => root.rename(from, to),
            Self::Remote(tree) => tree.rename(from, to),
        }
    }

    pub fn duplicate(&self, rel: &str) -> Result<String, FileError> {
        match self {
            Self::Local(root) => root.duplicate(rel),
            Self::Remote(tree) => tree.duplicate(rel),
        }
    }

    pub fn move_into(&self, from: &str, folder: &str) -> Result<String, FileError> {
        match self {
            Self::Local(root) => root.move_into(from, folder),
            Self::Remote(tree) => tree.move_into(from, folder),
        }
    }

    pub fn exists(&self, rel: &str) -> bool {
        match self {
            Self::Local(root) => root.entry_path(rel).is_ok(),
            Self::Remote(tree) => tree.exists(rel),
        }
    }

    /// 지우기: 이 Mac 은 휴지통(`mover`), 원격은 그 공급의 규칙.
    pub fn remove(
        &self,
        rel: &str,
        mover: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), FileError> {
        match self {
            Self::Local(root) => root.trash(rel, mover),
            Self::Remote(tree) => tree.remove(rel),
        }
    }

    pub fn decorations(&self) -> Option<HashMap<String, FileState>> {
        match self {
            Self::Local(root) => local_decorations(root.path()),
            Self::Remote(tree) => tree.decorations(),
        }
    }
}

/// 상대 경로 검사(빈 값 = 루트). 절대·`..`·NUL 은 거절.
fn checked_rel(rel: &str) -> Result<&str, FileError> {
    let rel = rel.trim_matches('/');
    if rel.contains('\0') || rel.split('/').any(|p| p == "..") || rel.starts_with('/') {
        return Err(FileError::Escape(rel.to_string()));
    }
    Ok(rel)
}

/// 원격 머신의 등록 폴더 하나에 묶인 트리(`ext.dispatch` files 트리 verb).
pub struct MachineTree {
    pub call: MachineCall,
}

/// 원격이 보낸 오류 코드 → 페이지가 아는 코드(모르는 것은 `remote-failed`). 페이지는 코드로 갈래를 나눈다
/// (`changed-on-disk` → 덮어쓸지 묻기 등).
pub fn bridge_code(code: &str) -> &'static str {
    const KNOWN: &[&str] = &[
        "FORBIDDEN",
        "NOT_FOUND",
        "EXISTS",
        "CONFIRM_REQUIRED",
        "LOCAL_ONLY",
        "BAD_ARGS",
        "FILE_FAILED",
        "UNAVAILABLE",
        "UNKNOWN_EXTENSION",
        "UNKNOWN_VERB",
        "changed-on-disk",
        "read-failed",
        "write-failed",
        "not-a-file",
        "not-found",
        "too-large",
        "bad-path",
        "bad-args",
        "unknown-verb",
        "git-failed",
        "not-a-repository",
        "rejected",
        "timed-out",
        "launch-failed",
        "stale",
        "untracked",
        "denied",
        "unsupported",
        "disconnected",
    ];
    KNOWN
        .iter()
        .find(|known| **known == code)
        .copied()
        .unwrap_or("remote-failed")
}

fn bridge_file_error(error: BridgeError) -> FileError {
    match error.code {
        "FORBIDDEN" => FileError::Escape(error.message),
        "NOT_FOUND" => FileError::NotFound(error.message),
        "EXISTS" => FileError::Exists(error.message),
        _ => FileError::Io(error.message),
    }
}

impl MachineTree {
    fn verb(&self, verb: &str, args: Vec<(&str, &str)>) -> Result<Json, FileError> {
        let args = Json::Object(
            args.into_iter()
                .map(|(k, v)| (k.to_string(), Json::String(v.to_string())))
                .collect(),
        );
        (self.call)("files", verb, args, false).map_err(bridge_file_error)
    }

    fn path_of(value: &Json) -> Result<String, FileError> {
        value
            .get("path")
            .and_then(Json::as_str)
            .map(str::to_string)
            .ok_or_else(|| FileError::Io("no path in the answer".into()))
    }
}

impl RemoteTree for MachineTree {
    fn list(&self, rel: &str) -> Result<Vec<Entry>, FileError> {
        let rel = checked_rel(rel)?;
        let answer = self.verb("files.list", vec![("path", rel)])?;
        let Some(Json::Array(items)) = answer.get("entries") else {
            return Err(FileError::Io("no entries in the answer".into()));
        };
        Ok(items
            .iter()
            .filter_map(|item| {
                let name = item.get("name").and_then(Json::as_str)?.to_string();
                let path = item.get("path").and_then(Json::as_str)?.to_string();
                let is_dir = matches!(item.get("dir"), Some(Json::Bool(true)));
                let link = matches!(item.get("link"), Some(Json::Bool(true)));
                Some(Entry {
                    name,
                    path,
                    kind: if link {
                        EntryKind::Symlink
                    } else if is_dir {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                    is_dir,
                    size: item
                        .get("size")
                        .and_then(Json::integer)
                        .and_then(|s| u64::try_from(s).ok())
                        .unwrap_or(0),
                    modified: 0,
                })
            })
            .collect())
    }

    fn create_file(&self, rel: &str) -> Result<(), FileError> {
        self.verb("files.create", vec![("path", checked_rel(rel)?)])
            .map(|_| ())
    }

    fn create_dir(&self, rel: &str) -> Result<(), FileError> {
        self.verb("files.mkdir", vec![("path", checked_rel(rel)?)])
            .map(|_| ())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), FileError> {
        self.verb(
            "files.rename",
            vec![("path", checked_rel(from)?), ("to", checked_rel(to)?)],
        )
        .map(|_| ())
    }

    fn duplicate(&self, rel: &str) -> Result<String, FileError> {
        Self::path_of(&self.verb("files.duplicate", vec![("path", checked_rel(rel)?)])?)
    }

    fn move_into(&self, from: &str, folder: &str) -> Result<String, FileError> {
        Self::path_of(&self.verb(
            "files.move",
            vec![
                ("path", checked_rel(from)?),
                ("folder", checked_rel(folder)?),
            ],
        )?)
    }

    fn exists(&self, rel: &str) -> bool {
        checked_rel(rel)
            .ok()
            .and_then(|rel| self.verb("files.exists", vec![("path", rel)]).ok())
            .is_some_and(|v| v == Json::Bool(true))
    }

    fn remove(&self, rel: &str) -> Result<(), FileError> {
        self.verb("files.trash", vec![("path", checked_rel(rel)?)])
            .map(|_| ())
    }

    fn decorations(&self) -> Option<HashMap<String, FileState>> {
        self.verb("files.gitStatus", Vec::new())
            .ok()
            .filter(|v| *v != Json::Null)
            .map(|v| decorations_from_json(&v))
    }
}

/// 출처 → 트리 공급.
pub fn remote_tree(backend: &Backend) -> ProjectFs {
    ProjectFs::Remote(Arc::new(MachineTree {
        call: backend.call.clone(),
    }))
}

// ── 웹 표면(에디터·git 패널) ───────────────────────────────────────────

/// 원격 에디터에서 받지 않는 files verb(이 Mac 화면·클립보드에 작용하거나 그 파일이 이 Mac 에 없음).
const SCREEN_FILE_VERBS: [&str; 4] = [
    "files.openExternal",
    "files.reveal",
    "files.copyPath",
    "files.openWith",
];

fn not_here(verb: &str) -> BridgeError {
    BridgeError::new(
        "unsupported",
        crate::l10n::trf("'%@' is not available for remote files.", &[verb]),
    )
}

/// 원격 머신 파일 읽기: `files.readChunk` 를 이어 읽어 로컬과 같은 답 모양으로.
fn machine_read(call: &MachineCall, path: &str) -> Result<Json, BridgeError> {
    use crate::ext::files_api::CHUNK_LIMIT;
    let chunk = |offset: u64| -> Result<(u64, u64, Vec<u8>), BridgeError> {
        let args = Json::Object(vec![
            ("path".into(), Json::String(path.to_string())),
            ("offset".into(), Json::Number(offset.to_string())),
            ("length".into(), Json::Number(CHUNK_LIMIT.to_string())),
        ]);
        let value = call("files", "files.readChunk", args, false)?;
        let number = |key: &str| {
            value
                .get(key)
                .and_then(Json::integer)
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0)
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(
                value
                    .get("base64")
                    .and_then(Json::as_str)
                    .unwrap_or_default(),
            )
            .map_err(|e| BridgeError::new("read-failed", e.to_string()))?;
        Ok((number("size"), number("mtime"), bytes))
    };
    let (size, mtime, first) = match chunk(0) {
        Ok(found) => found,
        Err(e) if e.code == "NOT_FOUND" || e.code == "read-failed" => {
            return Ok(crate::ext::files_api::missing());
        }
        Err(e) => return Err(e),
    };
    let mut cache = first;
    crate::ext::files_api::read_with(Path::new(path), size, mtime, &mut |limit| {
        let want = limit.min(size);
        while (cache.len() as u64) < want {
            let (_, _, more) = chunk(cache.len() as u64)?;
            if more.is_empty() {
                break;
            }
            cache.extend_from_slice(&more);
        }
        Ok(cache[..cache.len().min(want as usize)].to_vec())
    })
}

/// 큰 저장: 시작(검사·임시 이름) → 올리기 → 마무리(검사·원자적 교체). `fields` 는 `path`·`mtime`·`force`.
fn streamed_write(
    call: &MachineCall,
    upload: &MachineUpload,
    fields: Vec<(String, Json)>,
    bytes: &[u8],
) -> Result<Json, BridgeError> {
    let begin = call(
        "files",
        "files.uploadBegin",
        Json::Object(fields.clone()),
        false,
    )?;
    let text = |key: &str| {
        begin
            .get(key)
            .and_then(Json::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .ok_or_else(|| BridgeError::new("write-failed", "no upload place in the answer"))
    };
    let (directory, name) = (text("directory")?, text("name")?);
    let uploaded = upload(&directory, &name, bytes)?;
    let mut commit = fields;
    commit.push(("upload".into(), Json::String(uploaded)));
    call("files", "files.uploadCommit", Json::Object(commit), false)
}

/// 파일 경로가 그 출처 폴더(`root`) 아래인가(원격 에디터는 범위 폴더 밖 파일을 열지 않는다).
fn inside(root: &str, path: &str) -> bool {
    let root = root.trim_end_matches('/');
    !root.is_empty()
        && path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
        && !path.split('/').any(|p| p == "..")
}

/*
 * 원격 웹 표면 요청 (원격 머신 6단계)
 *
 * 변경 전 정책 - 에디터·git 패널·diff 탭 요청은 늘 이 Mac 파일·git 으로 처리했다(원격 범위에서는 패널을 껐다).
 * 변경 후 정책 - 표면 문맥에 `remote`(출처)와 `remoteRoot`(그 출처의 범위 폴더)가 있으면 이 함수로 보낸다.
 *   원격 머신: files 는 `ext.dispatch {files, root, verb, args+path}`(읽기는 `files.readChunk` 를 이어 받아 256 KiB
 *   응답 상한을 넘지 않게), git 은 `ext.dispatch {git, root, verb, args}`. 에디터 경로는 범위 폴더 아래여야 한다.
 *   이 Mac 화면·클립보드에 작용하는 verb 는 `unsupported`.
 * 변경 이유 - 원격에서도 에디터·git 패널이 로컬과 같게(사용자 확정).
 * 영향 범위 - 원격 범위 탭의 에디터·git 패널·diff 탭. 이 Mac 범위는 그대로.
 *
 * 확인·큰 저장 (사용자 승인 B1·B2)
 * 변경 전 정책 - 확인이 필요한 git verb 는 그 Mac 이 `CONFIRM_REQUIRED` 로 막았고, 저장은 크기와 상관없이 `files.write`
 *   한 번(요청 256 KiB 상한)이었다.
 * 변경 후 정책 - `confirmed` 는 이 Mac 에서 확인 시트를 거친 git 요청일 때만 true 로 실어 보낸다. 글자 수가
 *   [`STREAM_WRITE_THRESHOLD`] 를 넘는 `files.write` 는 `files.uploadBegin`(그 Mac 이 경로·디스크 변경 검사 후 임시 이름)
 *   → 파일 스트림 올리기 → `files.uploadCommit`(다시 검사 후 원자적 이름 바꾸기)으로 보낸다. 답은 로컬 `files.write` 와
 *   같은 `{mtime}`. 편집 상한(1 MiB)·`changed-on-disk` 갈래는 그대로.
 * 변경 이유 - 원격에서도 확인 뒤 되돌리기 어려운 git 작업을, 큰 파일도 저장할 수 있게.
 * 영향 범위 - 원격 범위의 git 확인 verb·큰 파일 저장.
 */
pub fn dispatch_surface(
    backend: &Backend,
    root: &str,
    extension: &str,
    verb: &str,
    args: &Json,
    path: Option<&str>,
    confirmed: bool,
) -> Result<Json, BridgeError> {
    let call = &backend.call;
    match extension {
        "files" => {
            let path = path.ok_or_else(|| BridgeError::new("no-file", "no file is shown"))?;
            if !inside(root, path) {
                return Err(BridgeError::new(
                    "bad-path",
                    "the file is outside the folder",
                ));
            }
            if SCREEN_FILE_VERBS.contains(&verb) {
                return Err(not_here(verb));
            }
            if verb == "files.read" {
                return machine_read(call, path);
            }
            let mut fields = match args {
                Json::Object(fields) => fields.clone(),
                _ => Vec::new(),
            };
            fields.retain(|(k, _)| k != "path");
            fields.push(("path".into(), Json::String(path.to_string())));
            if verb == "files.write"
                && let Some(upload) = &backend.upload
                && let Some(text) = args.get("text").and_then(Json::as_str)
                // 요청에 실리는 크기(JSON 이스케이프 포함 — 줄바꿈·따옴표는 두 배)로 판단한다.
                && (text.len() > STREAM_WRITE_THRESHOLD
                    || Json::String(text.to_string()).to_compact_string().len() > STREAM_WRITE_THRESHOLD)
            {
                if text.len() as u64 > crate::ext::files_api::EDIT_LIMIT {
                    return Err(BridgeError::new(
                        "too-large",
                        "file is too large to edit here",
                    ));
                }
                fields.retain(|(k, _)| k != "text");
                return streamed_write(call, upload, fields, text.as_bytes());
            }
            call("files", verb, Json::Object(fields), false)
        }
        "git" => call("git", verb, args.clone(), confirmed),
        other => Err(BridgeError::new(
            "unsupported",
            format!("unknown extension '{other}'"),
        )),
    }
}

/// 원격 상태바 git 칩 한 번 읽기: (브랜치, 변경 수). 저장소가 아니면 None.
pub fn branch_summary(backend: &Backend, root: &str) -> Option<(Option<String>, usize)> {
    let value =
        dispatch_surface(backend, root, "git", "git.status", &Json::Null, None, false).ok()?;
    if value.get("repository") != Some(&Json::Bool(true)) {
        return None;
    }
    let branch = value
        .get("branch")
        .and_then(|b| b.get("head"))
        .and_then(Json::as_str)
        .map(str::to_string);
    let changes = match value.get("entries") {
        Some(Json::Array(items)) => items
            .iter()
            .filter(|e| e.get("kind").and_then(Json::as_str) != Some("ignored"))
            .count(),
        _ => 0,
    };
    Some((branch, changes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-remote-fs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// 원격 머신 앱 호출을 이 Mac 의 `run_ext`(원격 쪽 처리 그대로)로 대신한다.
    fn machine_call(root: &Path) -> MachineCall {
        let root = root.display().to_string();
        Arc::new(
            move |extension: &str, verb: &str, args: Json, confirmed: bool| {
                let mut fields = vec![
                    ("extension".into(), Json::String(extension.into())),
                    ("root".into(), Json::String(root.clone())),
                    ("verb".into(), Json::String(verb.into())),
                    ("args".into(), args),
                ];
                if confirmed {
                    fields.push(("confirmed".into(), Json::Bool(true)));
                }
                let params = Json::Object(fields);
                let folders = vec![root.clone()];
                crate::workspace::remote_calls::run_ext(
                    &params,
                    &folders,
                    &folders,
                    &|_| Vec::new(),
                    &|_| Err("no trash in tests".into()),
                )
                .map(|v| v.get("result").cloned().unwrap_or(Json::Null))
                .map_err(|(code, message)| BridgeError::new(bridge_code(&code), message))
            },
        )
    }

    /// 원격 머신의 일반 앱 호출(`search.*`)을 이 Mac 의 `run_search`(원격 쪽 처리 그대로)로 대신한다. 받은 호출을 적는다.
    fn machine_app(folders: Vec<String>, seen: Arc<std::sync::Mutex<Vec<Json>>>) -> MachineApp {
        Arc::new(move |method: &str, params: Json| {
            seen.lock().unwrap().push(params.clone());
            crate::workspace::remote_calls::run_search(method, &params, &folders, &folders, &|_| {
                Vec::new()
            })
            .map_err(|(code, message)| BridgeError::new(bridge_code(&code), message))
        })
    }

    fn machine(root: &Path) -> Backend {
        Backend {
            call: machine_call(root),
            upload: None,
            app: machine_app(vec![root.display().to_string()], Arc::default()),
        }
    }

    /// B3: 원격 ⌘P 목록·전체 검색은 그 Mac 의 같은 엔진 결과를 쪽(256 KiB 안)으로 이어 받아 로컬과 같은 답이 되고,
    /// 등록 폴더 밖 root 는 거절된다.
    #[test]
    fn remote_search_pages_match_the_local_engine() {
        use beamlink_git::search::{self, Cancel, Options};
        let root = temp("search");
        std::fs::create_dir_all(root.join("src")).unwrap();
        // 긴 이름 파일이 많아 목록이 여러 쪽이 된다.
        let long = "n".repeat(200);
        for i in 0..1200 {
            std::fs::write(
                root.join("src").join(format!("{long}{i}.txt")),
                format!("needle {i}\n"),
            )
            .unwrap();
        }
        let r = root.display().to_string();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = machine_app(vec![r.clone()], seen.clone());

        let files = remote_files(&app, &r).unwrap();
        let mut local = search::list_files(&root);
        let mut remote = files.clone();
        local.sort();
        remote.sort();
        assert_eq!(remote, local);
        let pages = seen.lock().unwrap().len();
        assert!(pages > 1, "listed in pages: {pages}");

        let options = Options::default();
        let found = remote_search(&app, &r, "needle", &options, &Cancel::new()).unwrap();
        let expected = search::search(&root, "needle", &options, &Cancel::new()).unwrap();
        assert_eq!(found.matches.len(), expected.matches.len());
        assert_eq!(found.matches.len(), 1200);
        assert!(!found.cancelled);
        let mut got: Vec<_> = found
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line, m.ranges.clone()))
            .collect();
        let mut want: Vec<_> = expected
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line, m.ranges.clone()))
            .collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);

        // 취소 표지가 서 있으면 쪽을 받지 않는다.
        let cancel = Cancel::new();
        cancel.cancel();
        let before = seen.lock().unwrap().len();
        assert!(
            remote_search(&app, &r, "needle", &options, &cancel)
                .unwrap()
                .cancelled
        );
        assert_eq!(seen.lock().unwrap().len(), before);

        // 등록 폴더 밖 root 는 거절.
        let outside = remote_files(&app, "/etc").unwrap_err();
        assert_eq!(outside.code, "FORBIDDEN");
        let outside = remote_search(&app, "/etc", "x", &options, &Cancel::new()).unwrap_err();
        assert_eq!(outside.code, "FORBIDDEN");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 그 Mac 의 Host 업로드를 대신한다: Host 와 같은 규칙으로 겹치지 않는 이름에 받아 그 경로를 돌려준다.
    fn host_upload(calls: Arc<std::sync::Mutex<Vec<String>>>) -> MachineUpload {
        Arc::new(move |directory: &str, name: &str, bytes: &[u8]| {
            let mut random = beamlink_host::SystemRandom;
            let path = beamlink_host::files::unique_destination_path(directory, name, &mut random);
            std::fs::write(&path, bytes)
                .map_err(|e| BridgeError::new("write-failed", e.to_string()))?;
            calls.lock().unwrap().push(path.clone());
            Ok(path)
        })
    }

    /// 큰 저장(B2): 192 KiB 를 넘으면 시작 → 올리기 → 마무리로 원자적으로 바뀌고, 답은 로컬 `files.write` 와 같은
    /// `{mtime}`. 디스크 변경은 시작에서 거절(올리지 않음), 임시 이름이 겹쳐도(` (1)`) 마무리가 받는다.
    #[test]
    fn large_saves_stream_then_swap_atomically() {
        let root = temp("big-save");
        let path = root.join("big.txt");
        std::fs::write(&path, "old").unwrap();
        let p = path.display().to_string();
        let r = root.display().to_string();
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = Backend {
            call: machine_call(&root),
            upload: Some(host_upload(calls.clone())),
            app: machine_app(vec![root.display().to_string()], Arc::default()),
        };
        let read = dispatch_surface(
            &backend,
            &r,
            "files",
            "files.read",
            &Json::Null,
            Some(&p),
            false,
        )
        .unwrap();
        let mtime = read.get("mtime").and_then(Json::integer).unwrap();
        // 줄바꿈이 많아 JSON 으로 두 배가 되는 글: 글자 수는 문턱 아래지만 요청은 넘는다.
        let big: String = "\n".repeat(STREAM_WRITE_THRESHOLD - 10);
        // 앞서 끊긴 업로드가 남긴 임시 파일 — Host 는 겹치지 않는 이름(` (1)`)에 받는다.
        std::fs::write(root.join(".big.txt.beamlink-upload"), "stale").unwrap();
        let write = |text: &str, mtime: i128| {
            let args = Json::Object(vec![
                ("text".into(), Json::String(text.into())),
                ("mtime".into(), Json::Number(mtime.to_string())),
            ]);
            dispatch_surface(&backend, &r, "files", "files.write", &args, Some(&p), false)
        };
        let saved = write(&big, mtime).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), big);
        let uploaded = calls.lock().unwrap().clone();
        assert_eq!(uploaded.len(), 1, "streamed, not one big request");
        assert!(
            uploaded[0].ends_with(".big.txt (1).beamlink-upload"),
            "{uploaded:?}"
        );
        assert!(
            !Path::new(&uploaded[0]).exists(),
            "the upload became the file"
        );
        assert_eq!(
            saved.get("mtime").and_then(Json::integer),
            Some(i128::from(
                std::fs::metadata(&path)
                    .unwrap()
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64
            )),
        );
        // 그 사이 디스크에서 바뀌었으면 시작에서 거절 — 올리지 않는다.
        let error = write(&big, 1000).unwrap_err();
        assert_eq!(error.code, "changed-on-disk");
        assert_eq!(calls.lock().unwrap().len(), 1);
        // 작은 저장은 지금처럼 한 번에(올리기 없음).
        let fresh = saved.get("mtime").and_then(Json::integer).unwrap();
        write("small", fresh).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "small");
        assert_eq!(calls.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 범위 → 출처: 이 Mac·머신이 서로 섞이지 않고, 웹 표면 꼬리표로 왕복한다.
    #[test]
    fn scopes_route_to_their_source() {
        assert_eq!(RemoteSource::from_scope("/Users/me/app"), None);
        assert_eq!(
            RemoteSource::from_scope("machine:M1:/Users/me/app"),
            Some((RemoteSource::Machine("M1".into()), "/Users/me/app".into()))
        );
        let source = RemoteSource::Machine("M1".into());
        assert_eq!(RemoteSource::from_tag(&source.tag()), Some(source.clone()));
        assert_eq!(RemoteSource::from_tag("/Users/me"), None);
        assert_eq!(RemoteSource::from_tag("machine:"), None);
    }

    /// 같은 트리 동작이 두 공급(이 Mac·원격 머신)에서 같은 결과: 목록(숨김 규칙·정렬)·새 파일·폴더·
    /// 이름 바꾸기·복제·옮기기·git 색.
    #[test]
    fn every_supply_gives_the_same_tree() {
        for kind in ["local", "machine"] {
            let root = temp(kind);
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::create_dir_all(root.join(".git")).unwrap();
            std::fs::write(root.join("b.txt"), "b").unwrap();
            std::fs::write(root.join("A10.txt"), "a").unwrap();
            std::fs::write(root.join("A9.txt"), "a").unwrap();
            let fs = match kind {
                "local" => ProjectFs::Local(Root::open(&root).unwrap()),
                _ => remote_tree(&machine(&root)),
            };
            assert_eq!(fs.is_remote(), kind != "local");
            let names: Vec<String> = fs.list("").unwrap().into_iter().map(|e| e.name).collect();
            assert_eq!(names, vec!["src", "A9.txt", "A10.txt", "b.txt"], "{kind}");
            fs.create_file("src/new.rs").unwrap();
            fs.create_dir("docs").unwrap();
            assert!(fs.exists("src/new.rs"), "{kind}");
            assert!(fs.create_dir("docs").is_err(), "{kind}: no overwrite");
            fs.rename("b.txt", "c.txt").unwrap();
            assert!(fs.rename("c.txt", "A9.txt").is_err(), "{kind}: no clobber");
            assert_eq!(fs.duplicate("c.txt").unwrap(), "c copy.txt", "{kind}");
            assert_eq!(
                fs.move_into("c copy.txt", "docs").unwrap(),
                "docs/c copy.txt",
                "{kind}"
            );
            let src: Vec<String> = fs
                .list("src")
                .unwrap()
                .into_iter()
                .map(|e| e.path)
                .collect();
            assert_eq!(src, vec!["src/new.rs"], "{kind}");
            assert!(fs.list("../").is_err(), "{kind}: escape refused");
            assert!(fs.decorations().is_none(), "{kind}: not a repository");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// 원격 머신 에디터 읽기는 조각을 이어 받아 로컬 `files.read` 와 같은 답(큰 파일도 256 KiB 응답 상한 안).
    #[test]
    fn machine_reads_stitch_chunks_into_the_local_answer() {
        let root = temp("chunks");
        let big: String = (0..90_000).map(|i| format!("{i}\n")).collect();
        assert!(big.len() as u64 > crate::ext::files_api::CHUNK_LIMIT * 2);
        std::fs::write(root.join("big.txt"), &big).unwrap();
        let path = root.join("big.txt").display().to_string();
        let backend = machine(&root);
        let remote = dispatch_surface(
            &backend,
            root.to_str().unwrap(),
            "files",
            "files.read",
            &Json::Null,
            Some(&path),
            false,
        )
        .unwrap();
        let local =
            crate::ext::files_api::dispatch(Path::new(&path), "files.read", &Json::Null).unwrap();
        assert_eq!(remote, local);
        assert_eq!(
            remote.get("text").and_then(Json::as_str),
            Some(big.as_str())
        );
        // 범위 폴더 밖 파일·화면 동작은 받지 않는다.
        let outside = dispatch_surface(
            &backend,
            root.to_str().unwrap(),
            "files",
            "files.read",
            &Json::Null,
            Some("/etc/hosts"),
            false,
        );
        assert_eq!(outside.unwrap_err().code, "bad-path");
        let reveal = dispatch_surface(
            &backend,
            root.to_str().unwrap(),
            "files",
            "files.reveal",
            &Json::Null,
            Some(&path),
            false,
        );
        assert_eq!(reveal.unwrap_err().code, "unsupported");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// git 색 왕복(원격 머신 `files.gitStatus` 답).
    #[test]
    fn decorations_round_trip_as_json() {
        let mut map = HashMap::new();
        map.insert("src".to_string(), FileState::Modified);
        map.insert("new.rs".to_string(), FileState::Untracked);
        assert_eq!(decorations_from_json(&decorations_json(&map)), map);
    }
}
