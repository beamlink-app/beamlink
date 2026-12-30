//! 워크스페이스 창. 터미널 런타임(gui.sock)의 세션을 탭·분할로 보여 주고,
//! 사이드바에 프로젝트·워크트리를 둔다.

pub mod agents_section;
pub mod connection_view;
pub mod context_menu;
pub mod control_room;
pub mod deck_surfaces;
pub mod dialog;
pub mod files_panel;
pub mod find_panel;
pub mod folder_picker;
pub mod git_surfaces;
pub mod hub;
pub mod keys;
pub mod live_canvas;
pub mod machine_forms;
pub mod machine_hub;
pub mod meta;
pub mod model;
pub mod palette;
pub mod panes;
pub mod picker;
pub mod project_sidebar;
pub mod quick_memo;
pub mod quick_open;
pub mod quick_terminal;
pub mod rail;
pub mod remote_calls;
pub mod remote_sidebar;
pub mod remote_view;
pub mod runtime_upgrade;
pub mod session_requests;
pub mod sessions;
pub mod settings;
pub mod settings_tab;
pub mod status_bar;
pub mod style;
pub mod subagents;
pub mod tab_strip;
pub mod terminal;
pub mod terminal_files;
pub mod terminal_size;
pub mod toast;
pub mod usage;
pub mod view;
pub mod voice_input;
pub mod worktree_actions;

use std::path::PathBuf;

/// 워크스페이스 상태 폴더: `BEAMLINK_WORKSPACE_STATE_DIR`(개발·시험 격리)가 있으면 그것,
/// 아니면 Application Support/BeamLink(Swift `WorkspaceLayoutStore.url` 과 같은 규칙).
pub fn state_directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BEAMLINK_WORKSPACE_STATE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    crate::trust_store::TrustStore::default_path().and_then(|p| p.parent().map(PathBuf::from))
}

/// 상태 폴더에 원자적으로 쓴다(임시 파일 → 이름 바꾸기). 창과 허브가 같이 쓴다.
pub(crate) fn write_state_file(dir: &std::path::Path, name: &str, contents: &str) {
    let _ = try_write_state_file(dir, name, contents);
}

/// [`write_state_file`] 과 같고 실패를 돌려준다(사용자에게 알려야 하는 저장).
pub(crate) fn try_write_state_file(
    dir: &std::path::Path,
    name: &str,
    contents: &str,
) -> std::io::Result<()> {
    let _ = std::fs::create_dir_all(dir);
    let temp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&temp, contents)?;
    std::fs::rename(&temp, dir.join(name))
}

/*
 * 읽지 못한 상태 파일 보존
 *
 * 변경 전 정책 - 배치·프로젝트 파일을 못 읽으면 빈 것으로 시작하고, 다음 변경 때 그 위에 그대로 썼다
 *   (Swift `try? decode` 와 같음) — 원래 파일은 사라졌다.
 * 변경 후 정책 - 파일이 있는데 못 읽으면 시작할 때 같은 폴더에 `<이름>.unreadable-<초>` 사본을 남긴다.
 *   이후 동작(빈 것으로 시작·변경 시 저장)은 같다.
 * 변경 이유 - Swift→Rust 이관 중 형식이 어긋나면 사용자 탭·프로젝트가 조용히 사라질 수 있다.
 * 영향 범위 - `workspace-layout.json`·`workspace-projects.json` 을 못 읽은 경우만. 읽히는 파일은 그대로.
 */
fn keep_unreadable(dir: Option<&std::path::Path>, name: &str) {
    let Some(dir) = dir else { return };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = std::fs::copy(
        dir.join(name),
        dir.join(format!("{name}.unreadable-{stamp}")),
    );
}

/// 앱 번들의 테마 모음(`Contents/Resources/themes`). 번들 밖 개발 실행이면 저장소의 `resources/themes`.
fn bundled_themes_directory() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.parent()?.join("../Resources/themes");
    if bundled.is_dir() {
        return Some(bundled);
    }
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/themes");
    (cfg!(debug_assertions) && source.is_dir()).then_some(source)
}

/// 창을 열 때: 설정·테마(번들 모음 + 사용자 테마 폴더 `themes`)·탭 배치·프로젝트 목록·사이드바 상태를 읽는다.
/// 프로젝트 목록도 상태 폴더에서 읽는다 — 기존 Mac 앱은 `BEAMLINK_WORKSPACE_STATE_DIR` 와 무관하게 늘
/// Application Support 에서 읽었지만, 시험 격리 중 실제 목록을 건드리지 않게 한다(변수가 없으면 같다).
pub fn new_view() -> view::WorkspaceView {
    let settings = settings::WorkspaceSettings::load(&crate::macos::UserDefaults::standard());
    let directory = state_directory();
    let read = |name: &str| {
        directory
            .as_ref()
            .and_then(|dir| std::fs::read(dir.join(name)).ok())
    };
    let bundled = bundled_themes_directory();
    let catalog = directory
        .as_ref()
        .map_or_else(style::catalog::Catalog::built_in, |dir| {
            style::catalog::Catalog::load_with_bundled(bundled.as_deref(), &dir.join("themes"))
        });
    let arrangement = read(model::state::FILE_NAME)
        .and_then(|bytes| {
            let parsed = model::state::Arrangement::from_json(&bytes);
            if parsed.is_none() {
                keep_unreadable(directory.as_deref(), model::state::FILE_NAME);
            }
            parsed
        })
        .unwrap_or_default();
    let home = std::env::home_dir()
        .map(|h| h.display().to_string())
        .unwrap_or_else(|| "/".into());
    let mut projects = read(model::projects::FILE_NAME)
        .and_then(|bytes| {
            let parsed = model::projects::ProjectList::from_json(&bytes);
            if parsed.is_none() {
                keep_unreadable(directory.as_deref(), model::projects::FILE_NAME);
            }
            parsed
        })
        .unwrap_or_default();
    projects.ensure_home(&home, model::projects::now_reference_seconds());
    /*
     * 첫 실행 사이드바 상태
     *
     * 변경 전 정책 - 사이드바 파일이 없으면 다른 곳의 데이터를 한 번 가져와 채웠다.
     * 변경 후 정책 - 앱 밖의 데이터를 읽지 않는다. 사이드바 파일이 없으면 빈 상태로 시작한다.
     * 변경 이유 - 앱이 자기 상태 폴더만 다루게 한다(사용자 결정 2026-12-14).
     * 영향 범위 - 첫 실행(상태 파일 없음)만. 기존 상태 파일은 그대로다.
     */
    let sidebar = match read(model::sidebar::FILE_NAME) {
        Some(bytes) => model::sidebar::SidebarState::from_json(&bytes),
        None => Default::default(),
    };
    view::WorkspaceView::new(view::Loaded {
        settings,
        catalog,
        arrangement,
        projects,
        sidebar,
        home,
        state_dir: directory,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unreadable_file_is_kept_aside_before_it_can_be_overwritten() {
        let dir = std::env::temp_dir().join(format!("bl-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("workspace-layout.json"), b"{not json").unwrap();
        super::keep_unreadable(Some(&dir), "workspace-layout.json");
        let copies: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("workspace-layout.json.unreadable-"))
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(std::fs::read(dir.join(&copies[0])).unwrap(), b"{not json");
        // 상태 폴더가 없으면 아무것도 안 한다.
        super::keep_unreadable(None, "workspace-layout.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 기존 Mac 앱이 쓴 실제 상태 파일(복사본)을 읽어 다시 쓴다(사용자 경로가
    /// 들어 있어 저장소에 두지 않는다). `BEAMLINK_STATE_FIXTURES=<복사본 폴더>` 일 때만 돌고, 다시 쓴 결과는
    /// `<폴더>/out/` 에 — 원본과의 의미 비교(키 순서 무관, null·키 없음 구분)는 부른 쪽이 한다.
    #[test]
    #[ignore = "needs BEAMLINK_STATE_FIXTURES (copies of real state files)"]
    fn real_state_files_load_and_write_back() {
        use super::model::{projects, state};
        let Some(dir) = std::env::var_os("BEAMLINK_STATE_FIXTURES").map(std::path::PathBuf::from)
        else {
            return;
        };
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();

        let arrangement =
            state::Arrangement::from_json(&read(state::FILE_NAME)).expect("layout parses");
        assert!(!arrangement.tabs.is_empty());
        std::fs::write(out.join(state::FILE_NAME), arrangement.to_json()).unwrap();

        let list =
            projects::ProjectList::from_json(&read(projects::FILE_NAME)).expect("projects parse");
        std::fs::write(out.join(projects::FILE_NAME), list.to_json()).unwrap();

        let browsers = crate::web::pairing::BrowserStore::load(dir.join("web_browsers.json"));
        assert!(!browsers.browsers().is_empty(), "browsers parse");
        std::fs::write(
            out.join("web_browsers.json"),
            crate::web::pairing::encode(browsers.browsers()),
        )
        .unwrap();
    }
}
