//! libmsquic dylib 탐색·로드 (Swift `MsQuicLoader`).
//!
//! 명시 경로가 있으면 그것만 시도한다. 없으면 Swift 와 같은 순서로 후보를
//! 만든다: 루트(현재 디렉토리, 실행 파일 위치와 그 상위 3단계) × 상대 경로
//! 12개 → 번들 `Contents/Frameworks` 3개 → `/usr/local/lib` →
//! `/opt/homebrew/lib`. 핸들은 프로세스가 끝날 때까지 닫지 않는다(Swift 와
//! 같음 — msquic 은 언로드를 전제하지 않는다).

use std::ffi::{CString, c_void};
use std::path::{Component, Path, PathBuf};

use crate::TransportError;

const RELATIVE_PATHS: [&str; 9] = [
    "third_party/msquic/install/lib/libmsquic.dylib",
    "third_party/msquic/install/lib/libmsquic.2.dylib",
    "third_party/msquic/install/lib/libmsquic.2.6.4.dylib",
    "../third_party/msquic/install/lib/libmsquic.dylib",
    "../third_party/msquic/install/lib/libmsquic.2.dylib",
    "../third_party/msquic/install/lib/libmsquic.2.6.4.dylib",
    "MacApp/third_party/msquic/install/lib/libmsquic.dylib",
    "MacApp/third_party/msquic/install/lib/libmsquic.2.dylib",
    "MacApp/third_party/msquic/install/lib/libmsquic.2.6.4.dylib",
];

/// 패키지된 .app: 실행 파일은 Contents/MacOS, dylib 은 Contents/Frameworks.
const BUNDLE_RELATIVE_PATHS: [&str; 3] = [
    "../Frameworks/libmsquic.dylib",
    "../Frameworks/libmsquic.2.dylib",
    "../Frameworks/libmsquic.2.6.4.dylib",
];

const SYSTEM_PATHS: [&str; 2] = [
    "/usr/local/lib/libmsquic.dylib",
    "/opt/homebrew/lib/libmsquic.dylib",
];

/// Swift 가 그대로 내는 설치 안내 문구(테스트가 스크립트 이름을 확인한다).
pub const NOT_FOUND_MESSAGE: &str = "libmsquic not found. Run scripts/fetch-msquic.sh && \
     scripts/build-msquic-macos.sh, then scripts/check-msquic.sh";

/// dlopen 으로 연 libmsquic 핸들. 닫지 않는다.
pub struct Library {
    handle: *mut c_void,
    path: PathBuf,
}

// SAFETY: dlopen 핸들은 프로세스 전역 객체이고 dlsym 은 스레드 안전하다.
// 핸들을 닫지 않으므로 어느 스레드에서 공유해도 수명 문제가 없다.
unsafe impl Send for Library {}
// SAFETY: 위와 같음 — 공유 참조로는 dlsym 만 부른다.
unsafe impl Sync for Library {}

impl Library {
    /// `library_path` 가 있으면 그것만, 없으면 기본 후보를 순서대로 연다.
    pub fn load(library_path: Option<&Path>) -> Result<Self, TransportError> {
        let candidates = match library_path {
            Some(path) => vec![path.to_path_buf()],
            None => default_candidates(),
        };
        for candidate in candidates {
            if let Some(library) = Self::open(&candidate) {
                return Ok(library);
            }
        }
        Err(TransportError::MsquicUnavailable(
            NOT_FOUND_MESSAGE.to_string(),
        ))
    }

    fn open(path: &Path) -> Option<Self> {
        let raw = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: raw 는 NUL 로 끝나는 유효한 C 문자열이다. dlopen 은 실패하면
        // null 을 돌려줄 뿐 다른 부작용이 없다.
        let handle = unsafe { libc::dlopen(raw.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        (!handle.is_null()).then(|| Self {
            handle,
            path: path.to_path_buf(),
        })
    }

    /// 실제로 연 경로(진단용).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `dlsym`. 없으면 Swift 와 같은 재빌드 안내 오류.
    pub fn symbol(&self, name: &str) -> Result<*mut c_void, TransportError> {
        let missing = || {
            TransportError::MsquicUnavailable(format!(
                "libmsquic missing symbol {name}; rebuild microsoft/msquic v2.6.4 with \
                 scripts/build-msquic-macos.sh"
            ))
        };
        let raw = CString::new(name).map_err(|_| missing())?;
        // SAFETY: handle 은 dlopen 이 돌려준 유효한 핸들(닫지 않음), raw 는 C 문자열.
        let symbol = unsafe { libc::dlsym(self.handle, raw.as_ptr()) };
        if symbol.is_null() {
            Err(missing())
        } else {
            Ok(symbol)
        }
    }
}

/// 현재 프로세스 기준의 기본 후보 목록.
pub fn default_candidates() -> Vec<PathBuf> {
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let executable = std::env::current_exe().ok();
    candidates_for(&current_dir, executable.as_deref())
}

/// 후보 목록을 만드는 순수 함수(테스트용으로 분리).
///
/// Swift 는 `Bundle.main.executableURL` 을 쓰고, 번들이 아닌 실행 파일이면
/// `Bundle.main.bundleURL` 이 실행 파일의 디렉토리다. 여기서는 경로에
/// `.app/Contents/MacOS/` 가 있으면 그 `.app` 을, 아니면 실행 파일 디렉토리를
/// 번들 위치로 본다. 경로 정규화는 `standardizedFileURL` 처럼 어휘적으로만
/// 한다(심볼릭 링크는 풀지 않음).
pub fn candidates_for(current_dir: &Path, executable: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = vec![current_dir.to_path_buf()];
    if let Some(executable) = executable {
        let mut root = executable.to_path_buf();
        for _ in 0..4 {
            root = parent_of(&root);
            roots.push(root.clone());
        }
    }

    let mut candidates = Vec::new();
    for root in &roots {
        for relative in RELATIVE_PATHS.iter().chain(BUNDLE_RELATIVE_PATHS.iter()) {
            candidates.push(standardize(&root.join(relative)));
        }
    }
    let bundle = bundle_root(executable, current_dir);
    for relative in BUNDLE_RELATIVE_PATHS {
        let file_name = Path::new(relative)
            .file_name()
            .expect("bundle candidates end in a file name");
        candidates.push(bundle.join("Contents/Frameworks").join(file_name));
    }
    candidates.extend(SYSTEM_PATHS.iter().map(PathBuf::from));
    candidates
}

/// `URL.deletingLastPathComponent()` — 루트에서는 루트를 유지한다.
fn parent_of(path: &Path) -> PathBuf {
    path.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

fn bundle_root(executable: Option<&Path>, current_dir: &Path) -> PathBuf {
    let Some(executable) = executable else {
        return current_dir.to_path_buf();
    };
    let mut cursor = executable.parent();
    while let Some(directory) = cursor {
        if directory.extension().is_some_and(|ext| ext == "app") {
            return directory.to_path_buf();
        }
        cursor = directory.parent();
    }
    parent_of(executable)
}

/// `.`·`..` 을 어휘적으로 접는다.
fn standardize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component);
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_follow_swift_order() {
        let candidates = candidates_for(
            Path::new("/work/dir"),
            Some(Path::new(
                "/opt/app/BeamLink.app/Contents/MacOS/BeamLinkHost",
            )),
        );
        // 루트 5개 × 12 + 번들 3 + 시스템 2.
        assert_eq!(candidates.len(), 5 * 12 + 3 + 2);
        assert_eq!(
            candidates[0],
            PathBuf::from("/work/dir/third_party/msquic/install/lib/libmsquic.dylib")
        );
        assert_eq!(
            candidates[3],
            PathBuf::from("/work/third_party/msquic/install/lib/libmsquic.dylib")
        );
        assert_eq!(
            candidates[9],
            PathBuf::from("/work/Frameworks/libmsquic.dylib")
        );
        // 두 번째 루트 = 실행 파일 디렉토리, 그 번들 상대 경로가 Frameworks.
        assert_eq!(
            candidates[12 + 9],
            PathBuf::from("/opt/app/BeamLink.app/Contents/Frameworks/libmsquic.dylib")
        );
        assert_eq!(
            candidates[5 * 12],
            PathBuf::from("/opt/app/BeamLink.app/Contents/Frameworks/libmsquic.dylib")
        );
        assert_eq!(
            candidates[5 * 12 + 2],
            PathBuf::from("/opt/app/BeamLink.app/Contents/Frameworks/libmsquic.2.6.4.dylib")
        );
        assert_eq!(
            &candidates[5 * 12 + 3..],
            &[
                PathBuf::from("/usr/local/lib/libmsquic.dylib"),
                PathBuf::from("/opt/homebrew/lib/libmsquic.dylib"),
            ]
        );
    }

    #[test]
    fn candidates_without_executable_use_current_dir_only() {
        let candidates = candidates_for(Path::new("/w"), None);
        assert_eq!(candidates.len(), 12 + 3 + 2);
        assert_eq!(
            candidates[12],
            PathBuf::from("/w/Contents/Frameworks/libmsquic.dylib")
        );
    }

    #[test]
    fn cli_binary_bundle_root_is_its_directory() {
        let candidates = candidates_for(Path::new("/w"), Some(Path::new("/x/y/BeamLinkHost")));
        assert_eq!(
            candidates[5 * 12],
            PathBuf::from("/x/y/Contents/Frameworks/libmsquic.dylib")
        );
    }

    #[test]
    fn missing_explicit_library_reports_setup_scripts() {
        let error = Library::load(Some(Path::new("/tmp/beamlink-missing-libmsquic.dylib")))
            .err()
            .expect("a missing dylib must fail");
        let TransportError::MsquicUnavailable(message) = error else {
            panic!("expected MsquicUnavailable, got {error:?}");
        };
        assert!(message.contains("scripts/fetch-msquic.sh"));
        assert!(message.contains("scripts/build-msquic-macos.sh"));
    }
}
