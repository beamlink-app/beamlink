//! 루트에 묶인 파일 작업(루트 밖 경로는 거절).
//!
//! 현행 Swift FileExplorer 의 작업(목록·새 파일·새 폴더·이름 바꾸기·휴지통)에 읽기·쓰기를 더하고,
//! 모든 경로를 열린 루트 안으로 묶는다.
//!
//! 경로 규칙
//! - 입력은 루트 기준 상대 경로뿐이다. 절대 경로·NUL·`..` 조각은 거절한다(`.` 은 무시).
//! - 이미 있는 대상(읽기·쓰기·목록)은 심볼릭 링크를 끝까지 푼 실제 경로가 루트 안이어야 한다.
//! - 대상 자체를 다루는 작업(이름 바꾸기·휴지통)은 마지막 조각을 따라가지 않는다: 부모의 실제 경로가
//!   루트 안이면 링크 자신을 옮긴다(링크가 가리키는 바깥 파일은 건드리지 않는다).
//! - 새로 만들 대상은 이미 있는 가장 깊은 조상의 실제 경로가 루트 안이어야 하고, 남은 이름은 비지 않고
//!   `/`·NUL 이 없으며 255 바이트 이하다.
//!
//! 남는 위험: 검사와 사용 사이에 누가 경로를 링크로 바꾸면(TOCTOU) 막지 못한다. `openat` 체인은
//! unsafe FFI 가 필요해 이 crate 에 두지 않는다 — 사용자 한 명이 쓰는 로컬 앱이라 받아들인다.
//! 단, 데이터를 잃는 경합(검사 뒤 생긴 같은 이름을 이름 바꾸기·옮기기가 덮어쓰기)은 커널이 한 번에 판정하는
//! `renamex_np(RENAME_EXCL)` 로 막는다([`rename_no_clobber`]). 새 파일·복제는 원래 "없을 때만 만들기"다.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 이름 하나의 최대 바이트(APFS).
pub const MAX_NAME_BYTES: usize = 255;

/// 목록에서 빼는 이름(현행 FileExplorer).
const HIDDEN: &[&str] = &[".git", ".DS_Store"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// 루트 밖으로 나가는 경로(절대 경로·`..`·바깥을 가리키는 링크).
    Escape(String),
    /// 쓸 수 없는 이름·경로(NUL·빈 이름·너무 긴 이름·루트 자신).
    Invalid(String),
    NotFound(String),
    Exists(String),
    NotAFile(String),
    NotADirectory(String),
    TooLarge {
        path: String,
        limit: u64,
    },
    Io(String),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Escape(p) => write!(f, "프로젝트 밖 경로라 열 수 없어요: {p}"),
            FileError::Invalid(p) => write!(f, "쓸 수 없는 이름이에요: {p}"),
            FileError::NotFound(p) => write!(f, "찾을 수 없어요: {p}"),
            FileError::Exists(p) => write!(f, "이미 있어요: {p}"),
            FileError::NotAFile(p) => write!(f, "파일이 아니에요: {p}"),
            FileError::NotADirectory(p) => write!(f, "폴더가 아니에요: {p}"),
            FileError::TooLarge { path, limit } => {
                write!(f, "파일이 너무 커요({limit}바이트 넘음): {path}")
            }
            FileError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for FileError {}

/// `from` 을 `to` 로 옮기되 `to` 가 이미 있으면 덮어쓰지 않고 `AlreadyExists` 로 실패한다(판정·옮기기가 한 번에).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let c_path = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
    };
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: 두 인자는 이 호출 동안 살아 있는 NUL 로 끝나는 C 문자열이다.
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

fn io_error(path: &Path, error: std::io::Error) -> FileError {
    match error.kind() {
        std::io::ErrorKind::NotFound => FileError::NotFound(path.display().to_string()),
        std::io::ErrorKind::AlreadyExists => FileError::Exists(path.display().to_string()),
        _ => FileError::Io(format!("{}: {error}", path.display())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    /// 심볼릭 링크. 가리키는 것이 폴더인지는 [`Entry::is_dir`].
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// 루트 기준 상대 경로(`/` 로 이음).
    pub path: String,
    pub kind: EntryKind,
    /// 폴더이거나 루트 안 폴더를 가리키는 링크.
    pub is_dir: bool,
    pub size: u64,
    /// 수정 시각(유닉스 초, 모르면 0).
    pub modified: i64,
}

/// 열린 루트 하나. 루트 자체는 열 때 실제 경로로 푼다.
#[derive(Debug, Clone)]
pub struct Root {
    root: PathBuf,
}

impl Root {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, FileError> {
        let path = path.as_ref();
        let root = path.canonicalize().map_err(|e| io_error(path, e))?;
        if !root.is_dir() {
            return Err(FileError::NotADirectory(path.display().to_string()));
        }
        Ok(Self { root })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    fn inside(&self, real: &Path) -> bool {
        real.starts_with(&self.root)
    }

    /// 글자만 보고 루트 아래 경로로 바꾼다(파일 시스템을 보지 않는다).
    fn lexical(&self, rel: &str) -> Result<PathBuf, FileError> {
        if rel.contains('\0') {
            return Err(FileError::Invalid(rel.replace('\0', "\\0")));
        }
        let mut out = self.root.clone();
        for part in Path::new(rel).components() {
            match part {
                Component::Normal(name) => out.push(name),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FileError::Escape(rel.to_string()));
                }
            }
        }
        Ok(out)
    }

    /// 이미 있는 대상의 실제 경로(링크를 끝까지 따라간 뒤 루트 안인지).
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, FileError> {
        let path = self.lexical(rel)?;
        let real = path
            .canonicalize()
            .map_err(|e| io_error(Path::new(rel), e))?;
        if self.inside(&real) {
            Ok(real)
        } else {
            Err(FileError::Escape(rel.to_string()))
        }
    }

    /// 대상 자체(마지막 조각은 따라가지 않음). 부모의 실제 경로가 루트 안이어야 한다. 루트 자신은 안 된다.
    pub fn entry_path(&self, rel: &str) -> Result<PathBuf, FileError> {
        let path = self.lexical(rel)?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(FileError::Invalid(rel.to_string()));
        };
        if path == self.root {
            return Err(FileError::Invalid(rel.to_string()));
        }
        let real_parent = parent
            .canonicalize()
            .map_err(|e| io_error(Path::new(rel), e))?;
        if !self.inside(&real_parent) {
            return Err(FileError::Escape(rel.to_string()));
        }
        let target = real_parent.join(name);
        target
            .symlink_metadata()
            .map_err(|e| io_error(Path::new(rel), e))?;
        Ok(target)
    }

    /// 새로 만들 경로. 이미 있는 가장 깊은 조상이 루트 안 폴더여야 하고, 남은 이름(1개 이상)은 쓸 수
    /// 있어야 한다. 돌려주는 것은 (실제 조상, 그 아래 만들 이름들).
    fn fresh(&self, rel: &str) -> Result<(PathBuf, Vec<OsString>), FileError> {
        let mut base = self.lexical(rel)?;
        if base == self.root {
            return Err(FileError::Invalid(rel.to_string()));
        }
        let mut rest = Vec::new();
        while base.symlink_metadata().is_err() {
            let Some(name) = base.file_name() else {
                return Err(FileError::Invalid(rel.to_string()));
            };
            rest.push(name.to_os_string());
            base.pop();
        }
        if rest.is_empty() {
            return Err(FileError::Exists(rel.to_string()));
        }
        let real = base.canonicalize().map_err(|e| io_error(&base, e))?;
        if !self.inside(&real) {
            return Err(FileError::Escape(rel.to_string()));
        }
        if !real.is_dir() {
            return Err(FileError::NotADirectory(rel.to_string()));
        }
        rest.reverse();
        for name in &rest {
            let bytes = name.as_encoded_bytes();
            if bytes.is_empty() || bytes.len() > MAX_NAME_BYTES {
                return Err(FileError::Invalid(rel.to_string()));
            }
        }
        Ok((real, rest))
    }

    fn join(base: &Path, names: &[OsString]) -> PathBuf {
        names.iter().fold(base.to_path_buf(), |p, n| p.join(n))
    }

    /// 폴더 내용: `.git`·`.DS_Store` 빼고, 폴더 먼저, 이름은 Finder 처럼(대소문자 무시, 숫자는 값으로).
    pub fn list(&self, rel: &str) -> Result<Vec<Entry>, FileError> {
        let dir = self.resolve(rel)?;
        if !dir.is_dir() {
            return Err(FileError::NotADirectory(rel.to_string()));
        }
        let prefix = rel_join(rel, "");
        let mut entries: Vec<Entry> = std::fs::read_dir(&dir)
            .map_err(|e| io_error(&dir, e))?
            .flatten()
            .filter_map(|item| {
                let name = item.file_name().to_string_lossy().into_owned();
                if HIDDEN.contains(&name.as_str()) {
                    return None;
                }
                let meta = item.path().symlink_metadata().ok()?;
                let kind = if meta.file_type().is_symlink() {
                    EntryKind::Symlink
                } else if meta.is_dir() {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                };
                // 링크는 루트 안 폴더를 가리킬 때만 폴더로 본다(바깥을 펼칠 수 있는 것처럼 보이지 않게).
                let is_dir = match kind {
                    EntryKind::Directory => true,
                    EntryKind::Symlink => item
                        .path()
                        .canonicalize()
                        .is_ok_and(|real| self.inside(&real) && real.is_dir()),
                    EntryKind::File => false,
                };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                Some(Entry {
                    path: format!("{prefix}{name}"),
                    name,
                    kind,
                    is_dir,
                    size: meta.len(),
                    modified,
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| natural(&a.name, &b.name))
        });
        Ok(entries)
    }

    /// 파일 내용(`limit` 바이트를 넘으면 [`FileError::TooLarge`]).
    pub fn read(&self, rel: &str, limit: u64) -> Result<Vec<u8>, FileError> {
        let path = self.resolve(rel)?;
        let meta = path.metadata().map_err(|e| io_error(&path, e))?;
        if !meta.is_file() {
            return Err(FileError::NotAFile(rel.to_string()));
        }
        if meta.len() > limit {
            return Err(FileError::TooLarge {
                path: rel.to_string(),
                limit,
            });
        }
        std::fs::read(&path).map_err(|e| io_error(&path, e))
    }

    /// 파일에 쓴다. 있는 파일은 같은 폴더의 임시 파일에 쓰고 바꿔 끼운다(권한 유지). 없으면 부모 폴더가
    /// 있을 때만 새로 만든다.
    pub fn write(&self, rel: &str, bytes: &[u8]) -> Result<(), FileError> {
        match self.resolve(rel) {
            Ok(path) => {
                let meta = path.metadata().map_err(|e| io_error(&path, e))?;
                if !meta.is_file() {
                    return Err(FileError::NotAFile(rel.to_string()));
                }
                let parent = path.parent().unwrap_or(&self.root);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                let temp = parent.join(format!(
                    ".{}.beamlink-{}.tmp",
                    name.unwrap_or_default(),
                    std::process::id()
                ));
                let result = (|| {
                    let mut file = std::fs::File::create_new(&temp)?;
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    std::fs::set_permissions(&temp, meta.permissions())?;
                    std::fs::rename(&temp, &path)
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&temp);
                }
                result.map_err(|e| io_error(&path, e))
            }
            Err(FileError::NotFound(_)) => {
                let (base, names) = self.fresh(rel)?;
                if names.len() != 1 {
                    return Err(FileError::NotFound(rel.to_string()));
                }
                let path = Self::join(&base, &names);
                let mut file = std::fs::File::create_new(&path).map_err(|e| io_error(&path, e))?;
                file.write_all(bytes).map_err(|e| io_error(&path, e))
            }
            Err(other) => Err(other),
        }
    }

    /// 새 빈 파일(중간 폴더도 만든다). 이미 파일이 있으면 그대로 둔다(현행과 같음).
    pub fn create_file(&self, rel: &str) -> Result<(), FileError> {
        if let Ok(path) = self.resolve(rel) {
            return if path.is_file() {
                Ok(())
            } else {
                Err(FileError::Exists(rel.to_string()))
            };
        }
        let (base, names) = self.fresh(rel)?;
        let path = Self::join(&base, &names);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
        }
        std::fs::File::create_new(&path)
            .map(|_| ())
            .map_err(|e| io_error(&path, e))
    }

    /// 새 폴더(중간 폴더도 만든다).
    pub fn create_dir(&self, rel: &str) -> Result<(), FileError> {
        let (base, names) = self.fresh(rel)?;
        let path = Self::join(&base, &names);
        std::fs::create_dir_all(&path).map_err(|e| io_error(&path, e))
    }

    /*
     * 이름 바꾸기·옮기기. 옮길 대상 자체(링크면 링크)를, 이미 있는 폴더 안 새 이름으로.
     *
     * 변경 전 정책 - 대상이 없음을 확인한 뒤 `std::fs::rename` 으로 옮겼다. 확인과 옮기기 사이에 같은 이름이
     *   생기면 그 파일을 덮어써 잃었다(TOCTOU, 이월 항목).
     * 변경 후 정책 - 커널이 한 번에 "대상이 없을 때만" 옮긴다. 그 사이 생겼으면 `FileError::Exists` 로 거절한다.
     * 변경 이유 - 파일 패널 이름 바꾸기·끌어 옮기기가 다른 프로그램이 막 만든 파일을 지우지 않게.
     * 영향 범위 - `rename`·`move_into`(파일 패널). 정상 흐름(대상 없음)은 결과가 같다.
     */
    pub fn rename(&self, from: &str, to: &str) -> Result<(), FileError> {
        let source = self.entry_path(from)?;
        let (base, names) = self.fresh(to)?;
        if names.len() != 1 {
            return Err(FileError::NotFound(to.to_string()));
        }
        let target = Self::join(&base, &names);
        if target.starts_with(&source) && source.is_dir() {
            return Err(FileError::Invalid(to.to_string()));
        }
        rename_no_clobber(&source, &target).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => FileError::Exists(to.to_string()),
            _ => io_error(&source, e),
        })
    }

    /*
     * 폴더로 옮기기 (트리 끌어 옮기기)
     *
     * 변경 전 정책 - (없음) 트리에서 항목을 다른 폴더로 옮기는 길이 없었다(이름 바꾸기만).
     * 변경 후 정책 - `from` 자체(링크면 링크)를 이미 있는 폴더 `folder`("" = 루트) 안 같은 이름으로 옮긴다.
     *   같은 이름이 이미 있으면 거절(덮어쓰기 없음), 폴더를 자기 안·자기 자신으로 넣기는 거절, 이미 그 폴더에
     *   있으면 거절한다. 돌려주는 것은 새 상대 경로.
     * 변경 이유 - 끌어 옮기기(같은 이름 충돌·자기 안 넣기 거절)를 루트 묶기 규칙 안에서 한다.
     * 영향 범위 - 파일 패널 끌어 놓기. 검사와 옮기기 사이에 누가 같은 이름을 만들면 `rename` 이 덮어쓰지 않고
     *   `Exists` 로 거절한다.
     */
    pub fn move_into(&self, from: &str, folder: &str) -> Result<String, FileError> {
        let name = Path::new(from)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| FileError::Invalid(from.to_string()))?;
        let from_clean = from.trim_matches('/');
        let folder_clean = folder.trim_matches('/');
        if parent_rel(from_clean) == folder_clean {
            return Err(FileError::Exists(from.to_string()));
        }
        if folder_clean == from_clean || folder_clean.starts_with(&format!("{from_clean}/")) {
            return Err(FileError::Invalid(folder.to_string()));
        }
        if !folder_clean.is_empty() && !self.resolve(folder_clean)?.is_dir() {
            return Err(FileError::NotADirectory(folder.to_string()));
        }
        let to = rel_join(folder_clean, &name);
        self.rename(from_clean, &to)?;
        Ok(to)
    }

    /*
     * 복제 (우클릭 Duplicate)
     *
     * 변경 전 정책 - (없음) 복제가 없었다.
     * 변경 후 정책 - 같은 폴더에 `이름 copy.확장자`(겹치면 `copy 2`, `copy 3` …, 폴더는 확장자 없이)로 복사한다.
     *   폴더는 통째로, 링크는 링크로(가리키는 곳은 따라가지 않음), 권한은 유지. 어떤 대상도 덮어쓰지 않는다
     *   (새 파일·폴더·링크는 "없을 때만 만들기"로). 돌려주는 것은 새 상대 경로.
     * 변경 이유 - Duplicate 는 '이름 copy' 규칙을 쓴다(셸 `cp -R` 대신 덮어쓰기 없는 복사).
     * 영향 범위 - 파일 패널 우클릭 메뉴.
     */
    pub fn duplicate(&self, rel: &str) -> Result<String, FileError> {
        let source = self.entry_path(rel)?;
        let meta = source
            .symlink_metadata()
            .map_err(|e| io_error(&source, e))?;
        let rel_clean = rel.trim_matches('/');
        let name = Path::new(rel_clean)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| FileError::Invalid(rel.to_string()))?;
        let folder = parent_rel(rel_clean).to_string();
        let parent = source.parent().unwrap_or(&self.root).to_path_buf();
        let copy = duplicate_name(&name, meta.is_dir(), |candidate| {
            parent.join(candidate).symlink_metadata().is_ok()
        });
        let to = rel_join(&folder, &copy);
        let (base, names) = self.fresh(&to)?;
        if names.len() != 1 {
            return Err(FileError::NotFound(to));
        }
        let target = Self::join(&base, &names);
        copy_tree(&source, &target)?;
        Ok(to)
    }

    /// 휴지통으로(영구 삭제 없음). 옮기는 일은 `mover` 가 한다(앱은
    /// NSFileManager, 시험은 가짜). 대상 자체(링크면 링크)를 넘긴다.
    pub fn trash(
        &self,
        rel: &str,
        mover: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), FileError> {
        let path = self.entry_path(rel)?;
        mover(&path).map_err(FileError::Io)
    }
}

/// 상대 경로의 부모("" = 루트).
fn parent_rel(rel: &str) -> &str {
    rel.rfind('/').map_or("", |i| &rel[..i])
}

/// 이름을 (앞, 확장자 포함 뒤)로 나눈다. 폴더·숨김 파일(`.env`)·점 없는 이름은 확장자 없음.
pub fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// 복제 이름: `이름 copy.확장자`, `taken` 이 참이면 `이름 copy 2.확장자`, `copy 3` …
pub fn duplicate_name(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = split_name(name, is_dir);
    let mut candidate = format!("{stem} copy{ext}");
    let mut n = 2;
    while taken(&candidate) {
        candidate = format!("{stem} copy {n}{ext}");
        n += 1;
    }
    candidate
}

/// `source`(파일·폴더·링크)를 아직 없는 `target` 으로 복사한다. 아무것도 덮어쓰지 않는다.
fn copy_tree(source: &Path, target: &Path) -> Result<(), FileError> {
    let meta = source.symlink_metadata().map_err(|e| io_error(source, e))?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        let link = std::fs::read_link(source).map_err(|e| io_error(source, e))?;
        std::os::unix::fs::symlink(&link, target).map_err(|e| io_error(target, e))
    } else if kind.is_dir() {
        std::fs::create_dir(target).map_err(|e| io_error(target, e))?;
        for item in std::fs::read_dir(source).map_err(|e| io_error(source, e))? {
            let item = item.map_err(|e| io_error(source, e))?;
            copy_tree(&item.path(), &target.join(item.file_name()))?;
        }
        std::fs::set_permissions(target, meta.permissions()).map_err(|e| io_error(target, e))
    } else if kind.is_file() {
        let mut from = std::fs::File::open(source).map_err(|e| io_error(source, e))?;
        let mut to = std::fs::File::create_new(target).map_err(|e| io_error(target, e))?;
        std::io::copy(&mut from, &mut to).map_err(|e| io_error(target, e))?;
        std::fs::set_permissions(target, meta.permissions()).map_err(|e| io_error(target, e))
    } else {
        // 소켓·파이프 같은 특수 파일은 복사하지 않는다.
        Err(FileError::NotAFile(source.display().to_string()))
    }
}

/// `dir` 아래 `name` 의 상대 경로(`dir` 이 비거나 `.` 이면 이름만). `name` 이 비면 접두어(`dir/`).
fn rel_join(dir: &str, name: &str) -> String {
    let dir = dir.trim_matches('/');
    if dir.is_empty() || dir == "." {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// Finder 식 이름 비교: 대소문자 무시, 숫자 덩어리는 값으로(`f2` < `f10`), 같으면 원래 글자로.
pub fn natural(a: &str, b: &str) -> Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((d, chunk)) if *d == digit => chunk.push(c),
                _ => out.push((digit, c.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for ((da, xa), (db, xb)) in ca.iter().zip(cb.iter()) {
        let order = if *da && *db {
            let (ta, tb) = (xa.trim_start_matches('0'), xb.trim_start_matches('0'));
            ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb))
        } else {
            xa.to_lowercase().cmp(&xb.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    ca.len().cmp(&cb.len()).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Tree {
        base: PathBuf,
    }

    impl Tree {
        /// base/root(루트), base/outside(바깥 비밀).
        fn new(tag: &str) -> Self {
            let base = std::env::temp_dir().join(format!("bl-files-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(base.join("root/dir")).unwrap();
            std::fs::create_dir_all(base.join("outside")).unwrap();
            std::fs::write(base.join("outside/secret.txt"), "secret").unwrap();
            std::fs::write(base.join("root/a.txt"), "a").unwrap();
            std::fs::write(base.join("root/dir/b.txt"), "b").unwrap();
            symlink(base.join("outside"), base.join("root/link_out")).unwrap();
            symlink(
                base.join("outside/secret.txt"),
                base.join("root/secret_link"),
            )
            .unwrap();
            symlink("dir", base.join("root/link_in")).unwrap();
            Self { base }
        }

        fn root(&self) -> Root {
            Root::open(self.base.join("root")).unwrap()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn escape<T: std::fmt::Debug>(r: Result<T, FileError>) -> bool {
        matches!(r, Err(FileError::Escape(_)))
    }

    #[test]
    fn rejects_absolute_parent_and_nul_paths() {
        let tree = Tree::new("lexical");
        let root = tree.root();
        assert!(escape(root.read("/etc/passwd", 1 << 20)));
        assert!(escape(root.read("../outside/secret.txt", 1 << 20)));
        assert!(escape(root.read("dir/../../outside/secret.txt", 1 << 20)));
        assert!(escape(root.create_file("../evil.txt")));
        assert!(matches!(root.read("a\0b", 10), Err(FileError::Invalid(_))));
        assert_eq!(root.read("./a.txt", 10).unwrap(), b"a");
        assert!(!tree.base.join("evil.txt").exists());
    }

    #[test]
    fn links_inside_work_and_links_outside_are_refused() {
        let tree = Tree::new("links");
        let root = tree.root();
        assert_eq!(root.read("link_in/b.txt", 10).unwrap(), b"b");
        assert!(escape(root.read("link_out/secret.txt", 10)));
        assert!(escape(root.read("secret_link", 10)));
        assert!(escape(root.list("link_out")));
        assert!(escape(root.write("secret_link", b"pwned")));
        assert!(escape(root.write("link_out/new.txt", b"x")));
        assert!(escape(root.create_dir("link_out/sub")));
        assert!(escape(root.rename("a.txt", "link_out/a.txt")));
        assert_eq!(
            std::fs::read_to_string(tree.base.join("outside/secret.txt")).unwrap(),
            "secret"
        );
        assert!(!tree.base.join("outside/new.txt").exists());
        assert!(!tree.base.join("outside/a.txt").exists());
    }

    #[test]
    fn rename_and_trash_move_the_link_itself() {
        let tree = Tree::new("entry");
        let root = tree.root();
        root.rename("link_out", "renamed_link").unwrap();
        assert!(
            tree.base
                .join("root/renamed_link")
                .symlink_metadata()
                .is_ok()
        );
        assert!(
            tree.base.join("outside/secret.txt").exists(),
            "가리키던 곳은 그대로"
        );
        let mut moved = None;
        root.trash("secret_link", |p| {
            moved = Some(p.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(moved.unwrap(), tree.root().path().join("secret_link"));
        assert!(matches!(
            root.trash("", |_| Ok(())),
            Err(FileError::Invalid(_))
        ));
        assert!(matches!(
            root.trash("missing", |_| Ok(())),
            Err(FileError::NotFound(_))
        ));
        assert_eq!(
            root.trash("a.txt", |_| Err("휴지통 실패".into())),
            Err(FileError::Io("휴지통 실패".into()))
        );
    }

    #[test]
    fn listing_hides_git_and_sorts_like_finder() {
        let tree = Tree::new("list");
        let root = tree.root();
        for name in ["f10.txt", "F2.txt", ".DS_Store", "zeta"] {
            std::fs::write(tree.base.join("root").join(name), "").unwrap();
        }
        std::fs::create_dir_all(tree.base.join("root/.git")).unwrap();
        std::fs::create_dir_all(tree.base.join("root/Alpha")).unwrap();
        let names: Vec<String> = root.list("").unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(
            names,
            [
                "Alpha",
                "dir",
                "link_in",
                "a.txt",
                "F2.txt",
                "f10.txt",
                "link_out",
                "secret_link",
                "zeta"
            ],
            "폴더(폴더를 가리키는 링크 포함) 먼저"
        );
        let inner = root.list("dir").unwrap();
        assert_eq!(inner[0].path, "dir/b.txt");
        assert_eq!(inner[0].kind, EntryKind::File);
        assert!(matches!(
            root.list("a.txt"),
            Err(FileError::NotADirectory(_))
        ));
        let link = root
            .list("")
            .unwrap()
            .into_iter()
            .find(|e| e.name == "link_in")
            .unwrap();
        assert_eq!((link.kind, link.is_dir), (EntryKind::Symlink, true));
    }

    #[test]
    fn create_write_read_and_rename_rules() {
        let tree = Tree::new("ops");
        let root = tree.root();
        root.create_file("x/y/z.txt").unwrap();
        root.create_file("x/y/z.txt").unwrap(); // 이미 있으면 그대로
        assert!(matches!(root.create_file("dir"), Err(FileError::Exists(_))));
        root.create_dir("p/q").unwrap();
        assert!(matches!(root.create_dir("p/q"), Err(FileError::Exists(_))));

        // 있는 파일 쓰기: 권한 유지, 임시 파일 남지 않음.
        let script = tree.base.join("root/run.sh");
        std::fs::write(&script, "old").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        root.write("run.sh", b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "new");
        assert_eq!(
            script.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(
            !std::fs::read_dir(tree.base.join("root"))
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        );
        // 새 파일은 부모 폴더가 있을 때만.
        root.write("dir/new.txt", b"n").unwrap();
        assert!(matches!(
            root.write("nope/new.txt", b"n"),
            Err(FileError::NotFound(_))
        ));
        assert!(matches!(
            root.write("dir", b"n"),
            Err(FileError::NotAFile(_))
        ));

        assert!(matches!(
            root.read("run.sh", 2),
            Err(FileError::TooLarge { limit: 2, .. })
        ));
        assert!(matches!(root.read("dir", 10), Err(FileError::NotAFile(_))));
        assert!(matches!(
            root.read("missing", 10),
            Err(FileError::NotFound(_))
        ));

        root.rename("a.txt", "dir/a2.txt").unwrap();
        assert_eq!(root.read("dir/a2.txt", 10).unwrap(), b"a");
        assert!(matches!(
            root.rename("dir/a2.txt", "dir/b.txt"),
            Err(FileError::Exists(_))
        ));
        assert!(matches!(
            root.rename("dir", "dir/inner"),
            Err(FileError::Invalid(_))
        ));
        let long = "n".repeat(MAX_NAME_BYTES + 1);
        assert!(matches!(
            root.create_file(&long),
            Err(FileError::Invalid(_))
        ));
    }

    #[test]
    fn a_parent_swapped_for_an_outside_link_is_caught() {
        let tree = Tree::new("swap");
        let root = tree.root();
        // 검사 시점에 이미 부모가 바깥 링크면 거절된다.
        std::fs::remove_dir_all(tree.base.join("root/dir")).unwrap();
        symlink(tree.base.join("outside"), tree.base.join("root/dir")).unwrap();
        assert!(escape(root.create_file("dir/planted.txt")));
        assert!(escape(root.rename("a.txt", "dir/a.txt")));
        assert!(escape(root.trash("dir/secret.txt", |_| Ok(()))));
        assert!(!tree.base.join("outside/planted.txt").exists());
    }

    #[test]
    fn move_into_refuses_clashes_self_nesting_and_outside() {
        let tree = Tree::new("move");
        let root = tree.root();
        std::fs::create_dir_all(tree.base.join("root/dir/sub")).unwrap();
        std::fs::write(tree.base.join("root/dir/a.txt"), "inner").unwrap();
        // 같은 이름이 있으면 거절하고 둘 다 그대로.
        assert!(matches!(
            root.move_into("a.txt", "dir"),
            Err(FileError::Exists(_))
        ));
        assert_eq!(root.read("a.txt", 10).unwrap(), b"a");
        assert_eq!(root.read("dir/a.txt", 10).unwrap(), b"inner");
        // 자기 자신·자기 안으로는 안 된다. 이미 그 폴더에 있어도 안 된다.
        assert!(matches!(
            root.move_into("dir", "dir/sub"),
            Err(FileError::Invalid(_))
        ));
        assert!(matches!(
            root.move_into("dir", "dir"),
            Err(FileError::Invalid(_))
        ));
        assert!(matches!(
            root.move_into("dir/b.txt", "dir"),
            Err(FileError::Exists(_))
        ));
        assert!(matches!(
            root.move_into("dir/b.txt", "a.txt"),
            Err(FileError::NotADirectory(_))
        ));
        assert!(escape(root.move_into("dir/b.txt", "link_out")));
        assert!(escape(root.move_into("dir/b.txt", "../outside")));
        // 정상: 폴더로, 루트로.
        assert_eq!(
            root.move_into("dir/b.txt", "dir/sub").unwrap(),
            "dir/sub/b.txt"
        );
        assert_eq!(root.move_into("dir/sub/b.txt", "").unwrap(), "b.txt");
        assert_eq!(root.move_into("dir/sub", "").unwrap(), "sub");
        assert!(tree.base.join("root/sub").is_dir() && !tree.base.join("root/dir/sub").exists());
    }

    #[test]
    fn duplicate_names_and_copies_without_overwriting() {
        assert_eq!(split_name("a.tar.gz", false), ("a.tar", ".gz"));
        assert_eq!(split_name(".env", false), (".env", ""));
        assert_eq!(split_name("v1.2", true), ("v1.2", ""));
        assert_eq!(duplicate_name("main.rs", false, |_| false), "main copy.rs");
        let taken = ["main copy.rs", "main copy 2.rs"];
        assert_eq!(
            duplicate_name("main.rs", false, |n| taken.contains(&n)),
            "main copy 3.rs"
        );
        assert_eq!(duplicate_name("src", true, |_| false), "src copy");

        let tree = Tree::new("dup");
        let root = tree.root();
        let script = tree.base.join("root/run.sh");
        std::fs::write(&script, "#!").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(root.duplicate("run.sh").unwrap(), "run copy.sh");
        assert_eq!(root.duplicate("run.sh").unwrap(), "run copy 2.sh");
        let copied = tree.base.join("root/run copy.sh");
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "#!");
        assert_eq!(
            copied.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        // 폴더는 통째로, 안의 링크는 링크로(바깥 파일은 복사되지 않는다).
        symlink(
            tree.base.join("outside/secret.txt"),
            tree.base.join("root/dir/out"),
        )
        .unwrap();
        assert_eq!(root.duplicate("dir").unwrap(), "dir copy");
        assert_eq!(root.read("dir copy/b.txt", 10).unwrap(), b"b");
        let link = tree.base.join("root/dir copy/out");
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        // 링크 자체를 복제하면 링크가 생긴다.
        assert_eq!(root.duplicate("link_out").unwrap(), "link_out copy");
        assert!(
            tree.base
                .join("root/link_out copy")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(matches!(
            root.duplicate("missing"),
            Err(FileError::NotFound(_))
        ));
        assert!(escape(root.duplicate("../outside/secret.txt")));
        assert!(matches!(root.duplicate(""), Err(FileError::Invalid(_))));
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["b10", "B2", "a", "b02", "b1"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["a", "b1", "B2", "b02", "b10"]);
    }
}
