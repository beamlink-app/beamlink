//! 워크스페이스 단축키 표: 단축키마다 id·제목·기본 키, 사용자 덮어쓰기, 키 글리프,
//! 충돌 검사. 그리기·gpui 묶음과 무관한 순수 값이다(묶음은 `workspace/keys.rs`).
//!
//! - 문맥은 모두 워크스페이스 창(`Workspace`). 앱 전역 키(메뉴, [`APP_KEYS`])와 겹치면 현행 키를 지킨다
//!   ("단축키 현행 키 유지"): 테마 피커는 ⇧⌘K(로그 지우기)를, 워크스페이스 설정은 ⌘,(앱
//!   설정)를 쓰지 않아 기본 키가 없다. ⌘W 는 현행 워크스페이스처럼 페인 닫기 — 닫을 페인이 없으면 창
//!   닫기로 넘어간다([`ALLOWED_OVER_APP`]).
//! - 프로젝트 이동은 ⌥⌘[ / ⌥⌘] 만. ⌃[ / ⌃] 는 터미널에서 ⌃[ = Esc 라 넣지 않는다.
//! - 현행 앱의 ⌘P(빠른 열기)·⇧⌘F/E/G/J(사이드바 모드)는 그 기능이 생길 때 넣는다.
//! - 덮어쓰기: UserDefaults `workspace.keymap.<id>` 문자열, 키는 `|` 로 구분, 빈 문자열 = 키 없음.
//!   값이 없으면 기본 키. 읽을 수 없는 키는 버린다.

use std::collections::BTreeMap;

use gpui::Keystroke;

use super::layout::Direction;

/// UserDefaults 덮어쓰기 키 앞부분.
pub const OVERRIDE_PREFIX: &str = "workspace.keymap.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Shortcut {
    CommandPalette,
    SwitchProject,
    SwitchWorktree,
    SelectTheme,
    WorkspaceSettings,
    AddProject,
    ToggleSidebar,
    /// 뒤로·앞으로(고른 탭 이력).
    NavigateBack,
    NavigateForward,
    NewTab,
    /// 탭 없는 세션 피커. ⌥⌘T 는 앱의 워크스페이스 열기라 기본 키 없음.
    ExistingTerminals,
    CloseTab,
    RenameTab,
    NextTab,
    PreviousTab,
    /// 1~9.
    SelectTab(u8),
    NextProject,
    PreviousProject,
    /// 1~9.
    SelectProject(u8),
    ClosePane,
    SplitRight,
    SplitDown,
    ToggleZoomPane,
    FocusPane(Direction),
    /// 파일 패널 열기·닫기(files toggle-files ⌘E).
    ToggleFiles,
    /// 파일 이름 퍼지 검색(quick-open ⌘P).
    QuickOpen,
    /// 파일 내용 검색(find-in-files ⌘⇧F).
    FindInFiles,
    /// 퀵 메모 패널 여닫기(⌃⇧N). 다른 앱에서도 여는 전역 단축키는 따로 있다(`model::quick_memo`).
    QuickNote,
    /// 음성 입력 시작·멈춤(기본 ⌃⇧M).
    VoiceInput,
}

/// 설정 화면의 묶음.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutGroup {
    Workspace,
    Tabs,
    Panes,
    Projects,
}

impl ShortcutGroup {
    pub const ALL: [Self; 4] = [Self::Workspace, Self::Tabs, Self::Panes, Self::Projects];

    pub fn title(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::Tabs => "Tabs",
            Self::Panes => "Panes",
            Self::Projects => "Projects",
        }
    }
}

const DIRECTIONS: [Direction; 4] = [
    Direction::Left,
    Direction::Right,
    Direction::Up,
    Direction::Down,
];

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

impl Shortcut {
    /// 표 순서(설정 화면·충돌 검사).
    pub fn all() -> Vec<Self> {
        let mut out = vec![
            Self::CommandPalette,
            Self::SwitchProject,
            Self::SwitchWorktree,
            Self::SelectTheme,
            Self::WorkspaceSettings,
            Self::AddProject,
            Self::ToggleSidebar,
            Self::ToggleFiles,
            Self::QuickOpen,
            Self::FindInFiles,
            Self::QuickNote,
            Self::VoiceInput,
            Self::NavigateBack,
            Self::NavigateForward,
            Self::NewTab,
            Self::ExistingTerminals,
            Self::CloseTab,
            Self::RenameTab,
            Self::NextTab,
            Self::PreviousTab,
        ];
        out.extend((1..=9).map(Self::SelectTab));
        out.extend([
            Self::ClosePane,
            Self::SplitRight,
            Self::SplitDown,
            Self::ToggleZoomPane,
        ]);
        out.extend(DIRECTIONS.map(Self::FocusPane));
        out.extend([Self::NextProject, Self::PreviousProject]);
        out.extend((1..=9).map(Self::SelectProject));
        out
    }

    pub fn group(self) -> ShortcutGroup {
        match self {
            Self::CommandPalette
            | Self::SelectTheme
            | Self::WorkspaceSettings
            | Self::ToggleSidebar
            | Self::ToggleFiles
            | Self::QuickOpen
            | Self::FindInFiles
            | Self::QuickNote
            | Self::VoiceInput
            | Self::NavigateBack
            | Self::NavigateForward => ShortcutGroup::Workspace,
            Self::NewTab
            | Self::ExistingTerminals
            | Self::CloseTab
            | Self::RenameTab
            | Self::NextTab
            | Self::PreviousTab
            | Self::SelectTab(_) => ShortcutGroup::Tabs,
            Self::ClosePane
            | Self::SplitRight
            | Self::SplitDown
            | Self::ToggleZoomPane
            | Self::FocusPane(_) => ShortcutGroup::Panes,
            Self::SwitchProject
            | Self::SwitchWorktree
            | Self::AddProject
            | Self::NextProject
            | Self::PreviousProject
            | Self::SelectProject(_) => ShortcutGroup::Projects,
        }
    }

    /// 덮어쓰기 저장 키에 쓰는 id.
    pub fn id(self) -> String {
        match self {
            Self::CommandPalette => "command_palette".into(),
            Self::SwitchProject => "switch_project".into(),
            Self::SwitchWorktree => "switch_worktree".into(),
            Self::SelectTheme => "select_theme".into(),
            Self::WorkspaceSettings => "workspace_settings".into(),
            Self::ExistingTerminals => "existing_terminals".into(),
            Self::AddProject => "add_project".into(),
            Self::ToggleSidebar => "toggle_sidebar".into(),
            Self::NavigateBack => "navigate_back".into(),
            Self::NavigateForward => "navigate_forward".into(),
            Self::NewTab => "new_tab".into(),
            Self::CloseTab => "close_tab".into(),
            Self::RenameTab => "rename_tab".into(),
            Self::NextTab => "next_tab".into(),
            Self::PreviousTab => "previous_tab".into(),
            Self::SelectTab(n) => format!("select_tab_{n}"),
            Self::NextProject => "next_project".into(),
            Self::PreviousProject => "previous_project".into(),
            Self::SelectProject(n) => format!("select_project_{n}"),
            Self::ClosePane => "close_pane".into(),
            Self::SplitRight => "split_right".into(),
            Self::SplitDown => "split_down".into(),
            Self::ToggleZoomPane => "toggle_zoom_pane".into(),
            Self::FocusPane(d) => format!("focus_pane_{}", direction_name(d)),
            Self::ToggleFiles => "toggle_files".into(),
            Self::QuickOpen => "quick_open".into(),
            Self::FindInFiles => "find_in_files".into(),
            Self::QuickNote => "quick_note".into(),
            Self::VoiceInput => "voice_input".into(),
        }
    }

    /// 영어 제목 키와 번호 인자(띄울 때 `trf` 로 지역화 — 번호는 `%@` 자리에).
    pub fn title_key(self) -> (&'static str, Option<u8>) {
        let key = match self {
            Self::CommandPalette => "Command Palette",
            Self::SwitchProject => "Switch to Project…",
            Self::SwitchWorktree => "Switch Worktree…",
            Self::SelectTheme => "Select Theme…",
            Self::WorkspaceSettings => "Workspace Settings",
            Self::ExistingTerminals => "Open Existing Terminal…",
            Self::AddProject => "Add Folder…",
            Self::ToggleSidebar => "Toggle Sidebar",
            Self::NavigateBack => "Back",
            Self::NavigateForward => "Forward",
            Self::NewTab => "New Tab",
            Self::CloseTab => "Close Tab",
            Self::RenameTab => "Rename Tab…",
            Self::NextTab => "Next Tab",
            Self::PreviousTab => "Previous Tab",
            Self::SelectTab(n) => return ("Select Tab %@", Some(n)),
            Self::NextProject => "Next Project",
            Self::PreviousProject => "Previous Project",
            Self::SelectProject(n) => return ("Select Project %@", Some(n)),
            Self::ClosePane => "Close Pane",
            Self::SplitRight => "Split Right",
            Self::SplitDown => "Split Down",
            Self::ToggleZoomPane => "Zoom Pane",
            Self::FocusPane(Direction::Left) => "Focus Pane Left",
            Self::FocusPane(Direction::Right) => "Focus Pane Right",
            Self::FocusPane(Direction::Up) => "Focus Pane Up",
            Self::FocusPane(Direction::Down) => "Focus Pane Down",
            Self::ToggleFiles => "Toggle Files",
            Self::QuickOpen => "Go to File…",
            Self::FindInFiles => "Find in Files…",
            Self::QuickNote => "Quick Memo…",
            Self::VoiceInput => "Voice Input",
        };
        (key, None)
    }

    /// 기본 키(gpui 형식).
    pub fn defaults(self) -> Vec<String> {
        let keys: &[&str] = match self {
            Self::CommandPalette => &["cmd-shift-p"],
            Self::SwitchProject => &["cmd-alt-p"],
            Self::SwitchWorktree => &["cmd-alt-w"],
            Self::SelectTheme | Self::WorkspaceSettings | Self::ExistingTerminals => &[],
            Self::AddProject => &["cmd-o"],
            Self::ToggleSidebar => &["cmd-b"],
            Self::NavigateBack => &["cmd-ctrl-left"],
            Self::NavigateForward => &["cmd-ctrl-right"],
            Self::NewTab => &["cmd-t"],
            Self::CloseTab => &["cmd-shift-w"],
            Self::RenameTab => &["cmd-shift-r"],
            Self::NextTab => &["cmd-]", "ctrl-tab"],
            Self::PreviousTab => &["cmd-[", "ctrl-shift-tab"],
            Self::SelectTab(n) => return vec![format!("cmd-{n}")],
            Self::NextProject => &["cmd-alt-]"],
            Self::PreviousProject => &["cmd-alt-["],
            Self::SelectProject(n) => return vec![format!("ctrl-{n}")],
            Self::ClosePane => &["cmd-w"],
            Self::SplitRight => &["cmd-d"],
            Self::SplitDown => &["cmd-shift-d"],
            Self::ToggleZoomPane => &["cmd-shift-enter"],
            Self::FocusPane(d) => return vec![format!("cmd-alt-{}", direction_name(d))],
            Self::ToggleFiles => &["cmd-e"],
            Self::QuickOpen => &["cmd-p"],
            Self::FindInFiles => &["cmd-shift-f"],
            Self::QuickNote => &["ctrl-shift-n"],
            /*
             * 음성 입력 기본 키 (결함 space)
             *
             * 변경 전 정책 - ⌃⇧Space.
             * 변경 후 정책 - ⌃⇧M(Mic). 직접 바꿔 둔 키(`workspace.keymap.voice_input`)는 그대로 쓴다.
             * 변경 이유 - 사용자 시험 2026-12-15: ⌃⇧Space 가 먹지 않았다. VM(같은 ⌃Space 입력 소스 전환 설정)에서 ⌃⇧N·⇧⌘P
             *   는 동작하고 ⌃⇧Space 만 앱에 오지 않았다 — 입력 소스 전환 키와 겹치는 조합을 macOS 가 삼키는 것으로 본다.
             * 영향 범위 - 음성 입력 단축키를 바꾸지 않은 사용자의 기본 키와 메뉴·툴팁 표기.
             */
            Self::VoiceInput => &["ctrl-shift-m"],
        };
        keys.iter().map(|k| (*k).to_string()).collect()
    }
}

/// 앱 전역 키(메뉴 — `menus.rs`). 워크스페이스 키가 이것과 겹치면 안 된다(허용 목록 제외).
pub const APP_KEYS: [(&str, &str); 9] = [
    ("cmd-,", "Settings…"),
    ("cmd-l", "Start/Stop Listener"),
    ("alt-cmd-t", "Open Workspace"),
    ("shift-cmd-k", "Clear Log"),
    ("cmd-h", "Hide BeamLink"),
    ("alt-cmd-h", "Hide Others"),
    ("cmd-q", "Quit BeamLink"),
    ("cmd-w", "Close"),
    ("cmd-m", "Minimize"),
];

/// 일부러 앱 키를 워크스페이스 안에서 가리는 것: ⌘W = 페인 닫기(현행 워크스페이스와 같음).
pub const ALLOWED_OVER_APP: [(Shortcut, &str); 1] = [(Shortcut::ClosePane, "cmd-w")];

/// 키 하나를 비교용 표기로(수정키 순서 ⌃⌥⇧⌘fn). 읽을 수 없거나 여러 타건이면 None.
pub fn normalize(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    let stroke = Keystroke::parse(key).ok()?;
    let m = stroke.modifiers;
    let mut out = String::new();
    for (on, name) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.shift, "shift-"),
        (m.platform, "cmd-"),
        (m.function, "fn-"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(&stroke.key.to_lowercase());
    Some(out)
}

/// 같은 키인지(표기 순서 무시).
pub fn same_key(a: &str, b: &str) -> bool {
    matches!((normalize(a), normalize(b)), (Some(x), Some(y)) if x == y)
}

/// 수정키만인지(녹화 중 무시).
pub fn is_modifier_only(key: &str) -> bool {
    matches!(
        key,
        "shift" | "control" | "alt" | "platform" | "function" | "cmd" | "ctrl"
    )
}

/// 녹화한 키로 쓸 수 있는지: ⌘·⌃·⌥ 중 하나가 있거나 F 키(맨 글자 키는 입력을 막는다).
pub fn usable_shortcut(key: &str) -> bool {
    let Some(stroke) = normalize(key).and_then(|k| Keystroke::parse(&k).ok()) else {
        return false;
    };
    let m = stroke.modifiers;
    let function_key = stroke.key.len() > 1
        && stroke.key.starts_with('f')
        && stroke.key[1..].chars().all(|c| c.is_ascii_digit());
    m.platform || m.control || m.alt || function_key
}

/// 키 글리프(⌃⌥⇧⌘ + 키). 읽을 수 없으면 원문.
pub fn glyph(key: &str) -> String {
    let Some(stroke) = normalize(key).and_then(|k| Keystroke::parse(&k).ok()) else {
        return key.to_string();
    };
    let m = stroke.modifiers;
    let mut out = String::new();
    for (on, mark) in [
        (m.control, "⌃"),
        (m.alt, "⌥"),
        (m.shift, "⇧"),
        (m.platform, "⌘"),
        (m.function, "fn"),
    ] {
        if on {
            out.push_str(mark);
        }
    }
    let name = match stroke.key.as_str() {
        "enter" => "↩".to_string(),
        "tab" => "⇥".to_string(),
        "left" => "←".to_string(),
        "right" => "→".to_string(),
        "up" => "↑".to_string(),
        "down" => "↓".to_string(),
        "escape" => "⎋".to_string(),
        "backspace" => "⌫".to_string(),
        "delete" => "⌦".to_string(),
        "space" => "Space".to_string(),
        "home" => "↖".to_string(),
        "end" => "↘".to_string(),
        "pageup" => "⇞".to_string(),
        "pagedown" => "⇟".to_string(),
        other if other.chars().count() == 1 => other.to_uppercase(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    };
    out.push_str(&name);
    out
}

/// 저장 문자열 → 키 목록(읽을 수 없는 키는 버린다).
pub fn decode(value: &str) -> Vec<String> {
    value
        .split('|')
        .map(str::trim)
        .filter(|k| normalize(k).is_some())
        .map(str::to_string)
        .collect()
}

pub fn encode(keys: &[String]) -> String {
    keys.join("|")
}

/// 기본 키 + 사용자 덮어쓰기.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keymap {
    overrides: BTreeMap<Shortcut, Vec<String>>,
}

impl Keymap {
    /// `read(저장 키)` 로 덮어쓰기를 읽는다.
    pub fn load(read: impl Fn(&str) -> Option<String>) -> Self {
        let overrides = Shortcut::all()
            .into_iter()
            .filter_map(|s| {
                read(&format!("{OVERRIDE_PREFIX}{}", s.id())).map(|value| (s, decode(&value)))
            })
            .collect();
        Self { overrides }
    }

    pub fn keys(&self, shortcut: Shortcut) -> Vec<String> {
        self.overrides
            .get(&shortcut)
            .cloned()
            .unwrap_or_else(|| shortcut.defaults())
    }

    /// 첫 키의 글리프(힌트·배지).
    pub fn label(&self, shortcut: Shortcut) -> Option<String> {
        self.keys(shortcut).first().map(|k| glyph(k))
    }

    pub fn is_overridden(&self, shortcut: Shortcut) -> bool {
        self.overrides.contains_key(&shortcut)
    }

    pub fn set(&mut self, shortcut: Shortcut, keys: Vec<String>) {
        self.overrides.insert(shortcut, keys);
    }

    pub fn reset(&mut self, shortcut: Shortcut) {
        self.overrides.remove(&shortcut);
    }

    /// `key` 를 쓰는 다른 워크스페이스 단축키.
    pub fn owner(&self, key: &str, except: Shortcut) -> Option<Shortcut> {
        Shortcut::all()
            .into_iter()
            .filter(|s| *s != except)
            .find(|s| self.keys(*s).iter().any(|k| same_key(k, key)))
    }

    /// `key` 를 쓰는 앱 전역 키의 이름(`shortcut` 에 허용된 것은 빼고).
    pub fn app_owner(key: &str, shortcut: Shortcut) -> Option<&'static str> {
        let allowed = ALLOWED_OVER_APP
            .iter()
            .any(|(s, k)| *s == shortcut && same_key(k, key));
        if allowed {
            return None;
        }
        APP_KEYS
            .iter()
            .find(|(k, _)| same_key(k, key))
            .map(|(_, name)| *name)
    }

    /// 충돌 목록: (키, 쓰는 단축키들). 워크스페이스 안끼리 겹침과 허용되지 않은 앱 키 겹침.
    pub fn conflicts(&self) -> Vec<(String, Vec<String>)> {
        let mut by_key: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for shortcut in Shortcut::all() {
            for key in self.keys(shortcut) {
                let Some(norm) = normalize(&key) else {
                    continue;
                };
                by_key.entry(norm.clone()).or_default().push(shortcut.id());
                if let Some(app) = Self::app_owner(&key, shortcut) {
                    by_key.entry(norm).or_default().push(format!("app:{app}"));
                }
            }
        }
        by_key
            .into_iter()
            .filter(|(_, owners)| owners.len() > 1)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_no_conflicts_and_every_key_parses() {
        let keymap = Keymap::default();
        assert_eq!(keymap.conflicts(), Vec::<(String, Vec<String>)>::new());
        let all = Shortcut::all();
        let ids: std::collections::BTreeSet<_> = all.iter().map(|s| s.id()).collect();
        assert_eq!(ids.len(), all.len(), "ids are unique");
        for shortcut in &all {
            for key in shortcut.defaults() {
                assert!(normalize(&key).is_some(), "{key}");
                assert!(usable_shortcut(&key), "{key}");
            }
        }
        // 현행 키 유지: 앱 키를 가리는 것은 ⌘W 하나뿐, 테마 피커·워크스페이스 설정은 기본 키 없음.
        assert!(Shortcut::SelectTheme.defaults().is_empty());
        assert!(Shortcut::WorkspaceSettings.defaults().is_empty());
        assert_eq!(Keymap::app_owner("cmd-w", Shortcut::ClosePane), None);
        assert_eq!(Keymap::app_owner("cmd-w", Shortcut::NewTab), Some("Close"));
        assert_eq!(
            Keymap::app_owner("shift-cmd-k", Shortcut::SelectTheme),
            Some("Clear Log")
        );
    }

    #[test]
    fn default_table_matches_the_current_workspace_keys() {
        // 현행 Swift 워크스페이스의 키 — 모두 같은 동작에 묶여 있어야 한다.
        let keymap = Keymap::default();
        let expected = [
            ("cmd-t", Shortcut::NewTab),
            ("cmd-d", Shortcut::SplitRight),
            ("shift-cmd-d", Shortcut::SplitDown),
            ("cmd-w", Shortcut::ClosePane),
            ("shift-cmd-w", Shortcut::CloseTab),
            ("shift-cmd-enter", Shortcut::ToggleZoomPane),
            ("alt-cmd-left", Shortcut::FocusPane(Direction::Left)),
            ("alt-cmd-down", Shortcut::FocusPane(Direction::Down)),
            ("cmd-]", Shortcut::NextTab),
            ("cmd-[", Shortcut::PreviousTab),
            ("cmd-1", Shortcut::SelectTab(1)),
            ("cmd-9", Shortcut::SelectTab(9)),
            // 뒤로·앞으로.
            ("ctrl-cmd-left", Shortcut::NavigateBack),
            ("ctrl-cmd-right", Shortcut::NavigateForward),
        ];
        for (key, shortcut) in expected {
            assert!(
                keymap.keys(shortcut).iter().any(|k| same_key(k, key)),
                "{key} → {shortcut:?}"
            );
        }
        // 파일 패널·빠른 열기·내용 검색 3개와 퀵 메모 1개, 음성 입력 1개가 더해졌다.
        assert_eq!(Shortcut::all().len(), 15 + 3 + 1 + 1 + 9 + 4 + 4 + 2 + 9);
        assert_eq!(Shortcut::VoiceInput.defaults(), ["ctrl-shift-m"]);
        assert_eq!(glyph("ctrl-shift-m"), "⌃⇧M");
        assert_eq!(glyph("ctrl-alt-shift-n"), "⌃⌥⇧N");
        assert_eq!(Shortcut::QuickOpen.defaults(), ["cmd-p"]);
        assert_eq!(Shortcut::FindInFiles.defaults(), ["cmd-shift-f"]);
        assert_eq!(Shortcut::QuickNote.defaults(), ["ctrl-shift-n"]);
        assert_eq!(Shortcut::ToggleFiles.defaults(), ["cmd-e"]);
        assert!(
            Shortcut::ExistingTerminals.defaults().is_empty(),
            "⌥⌘T = Open Workspace"
        );
    }

    #[test]
    fn overrides_load_replace_and_unbind() {
        let keymap = Keymap::load(|key| match key {
            "workspace.keymap.new_tab" => Some("ctrl-t|bogus key|cmd-shift-t".into()),
            "workspace.keymap.close_tab" => Some(String::new()),
            _ => None,
        });
        assert_eq!(keymap.keys(Shortcut::NewTab), ["ctrl-t", "cmd-shift-t"]);
        assert!(keymap.keys(Shortcut::CloseTab).is_empty());
        assert!(keymap.is_overridden(Shortcut::CloseTab));
        assert_eq!(keymap.keys(Shortcut::SplitRight), ["cmd-d"]);
        let mut keymap = keymap;
        keymap.reset(Shortcut::NewTab);
        assert_eq!(keymap.keys(Shortcut::NewTab), ["cmd-t"]);
        assert_eq!(encode(&["a".into(), "b".into()]), "a|b");
        // 겹치는 덮어쓰기는 충돌로 잡힌다.
        keymap.set(Shortcut::NewTab, vec!["cmd-d".into()]);
        assert_eq!(
            keymap.owner("cmd-d", Shortcut::NewTab),
            Some(Shortcut::SplitRight)
        );
        assert_eq!(keymap.conflicts().len(), 1);
    }

    #[test]
    fn glyphs_and_normalization() {
        assert_eq!(glyph("cmd-shift-p"), "⇧⌘P");
        assert_eq!(glyph("shift-cmd-p"), "⇧⌘P");
        assert_eq!(glyph("cmd-alt-left"), "⌥⌘←");
        assert_eq!(glyph("cmd-shift-enter"), "⇧⌘↩");
        assert_eq!(glyph("ctrl-shift-tab"), "⌃⇧⇥");
        assert_eq!(glyph("cmd-]"), "⌘]");
        assert!(same_key("alt-cmd-w", "cmd-alt-w"));
        assert!(!same_key("cmd-w", "cmd-shift-w"));
        assert_eq!(normalize("cmd-k cmd-s"), None, "single keystrokes only");
        assert!(usable_shortcut("f5"));
        assert!(!usable_shortcut("p"));
        assert!(!usable_shortcut("shift-p"));
        assert!(is_modifier_only("shift"));
    }
}
