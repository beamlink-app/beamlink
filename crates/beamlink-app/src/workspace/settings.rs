//! 워크스페이스 설정(결정: 새 설정도 UserDefaults).
//!
//! 기존 Mac 앱의 키(`workspace.closeTabSessions`·글꼴 크기 등, [`crate::settings`])는 형식 그대로
//! 쓰고, 새 외관 설정은 `workspace.` 아래에 둔다. 저장값이 없거나 형식이 틀리면 기본값.

use super::style::metrics::{InterfaceSize, base};
use crate::settings;

pub const INTERFACE_SIZE_KEY: &str = "workspace.interfaceSize";
pub const DARK_THEME_KEY: &str = "workspace.darkTheme";
pub const LIGHT_THEME_KEY: &str = "workspace.lightTheme";
/// 워크스페이스 외관(system·light·dark, 기본 system). 새 키(2026-12-07).
pub const APPEARANCE_MODE_KEY: &str = "workspace.appearanceMode";
pub const SIDEBAR_EXPANDED_KEY: &str = "workspace.sidebarExpanded";
pub const SIDEBAR_WIDTH_KEY: &str = "workspace.sidebarWidth";
/// 오른쪽 files·git 패널 폭(둘이 같은 자리라 하나를 같이 쓴다). 새 키(2026-12-07).
pub const RIGHT_PANEL_WIDTH_KEY: &str = "workspace.rightPanelWidth";
/// 오른쪽 패널 기본·최소·최대 폭(배율 1).
pub const RIGHT_PANEL_DEFAULT: f32 = 320.0;
pub const RIGHT_PANEL_MIN: f32 = 240.0;
pub const RIGHT_PANEL_MAX: f32 = 720.0;
pub const SIDEBAR_COLLAPSED_STYLE_KEY: &str = "workspace.sidebarCollapsedStyle";
pub const SIDEBAR_AUTO_HIDE_KEY: &str = "workspace.sidebarAutoHide";
pub const SIDEBAR_VIBRANCY_KEY: &str = "workspace.sidebarVibrancy";
pub const SIDEBAR_VIBRANCY_LEVEL_KEY: &str = "workspace.sidebarVibrancyLevel";
pub const STATUS_BAR_KEY: &str = "workspace.statusBarVisible";
pub const RAIL_ENABLED_KEY: &str = "workspace.railEnabled";
pub const RAIL_EXPANDED_KEY: &str = "workspace.railExpanded";
/// 오른쪽 git 패널이 열려 있는지. 새 키.
pub const GIT_PANEL_OPEN_KEY: &str = "workspace.gitPanelOpen";
/// git 패널이 포커스 터미널의 폴더를 따라가는지(기본 켬). 새 키.
pub const GIT_FOLLOW_TERMINAL_KEY: &str = "workspace.gitFollowTerminal";
/// 오른쪽 파일 패널이 열려 있는지(git 패널과 배타). 새 키.
pub const FILES_PANEL_OPEN_KEY: &str = "workspace.filesPanelOpen";
/// 파일 패널이 포커스 터미널 폴더에서 시작하는지(followTerminal, 기본 켬). 새 키.
pub const FILES_FOLLOW_TERMINAL_KEY: &str = "workspace.filesFollowTerminal";
/// 파일 트리 아이콘 테마 id(빈 값 = 내장 SF Symbol 세트). 새 키.
pub const FILES_ICON_THEME_KEY: &str = "workspace.filesIconTheme";
/// 트리에서 연 파일을 지금 페인 옆 새 페인으로(openInSplit, 기본 끔). 새 키.
pub const FILES_OPEN_IN_SPLIT_KEY: &str = "workspace.filesOpenInSplit";
/// 분할 열기일 때 오른쪽 대신 아래로(splitBelow, 기본 끔). 새 키.
pub const FILES_SPLIT_BELOW_KEY: &str = "workspace.filesSplitBelow";
/// 손대지 않은 미리보기 탭을 바꿔 쓰는지(기본 켬). 새 키.
pub const FILES_REUSE_TAB_KEY: &str = "workspace.filesReuseTab";
/// 에디터 설정 시트. 글꼴 크기는 기존 키 `workspace.editorFontSize`([`settings::EDITOR_FONT_KEY`]). 새 키.
pub const EDITOR_LINE_NUMBERS_KEY: &str = "workspace.editorLineNumbers";
pub const EDITOR_WORD_WRAP_KEY: &str = "workspace.editorWordWrap";
pub const EDITOR_TAB_SIZE_KEY: &str = "workspace.editorTabSize";
pub const EDITOR_AUTOCOMPLETE_KEY: &str = "workspace.editorAutocomplete";
pub const EDITOR_CODE_FOLDING_KEY: &str = "workspace.editorCodeFolding";
pub const EDITOR_COLOR_PREVIEW_KEY: &str = "workspace.editorColorPreview";
pub const EDITOR_WHITESPACE_KEY: &str = "workspace.editorShowWhitespace";
pub const MARKDOWN_LINE_WIDTH_KEY: &str = "workspace.markdownLineWidth";
pub const MARKDOWN_PREVIEW_WIDTH_KEY: &str = "workspace.markdownPreviewWidth";
/// 에디터 탭 크기 선택지.
pub const EDITOR_TAB_SIZES: [u8; 3] = [2, 4, 8];
/// Markdown 미리보기 글 폭 선택지.
pub const MARKDOWN_PREVIEW_WIDTHS: [&str; 3] = ["narrow", "wide", "full"];
/// Markdown 포맷 줄 폭 범위.
pub const MARKDOWN_LINE_WIDTH_RANGE: (f64, f64) = (20.0, 400.0);
pub const PANE_HEADERS_KEY: &str = "workspace.paneHeaders";
pub const AUTO_EXPAND_WORKTREES_KEY: &str = "workspace.autoExpandWorktrees";
/// 터미널 색(2026-12-14). 바탕·기본 글자는 `theme` 또는 `#rrggbb`, 16색은 테마를 따르는지. 새 키.
pub const TERMINAL_BACKGROUND_KEY: &str = "workspace.terminalBackground";
pub const TERMINAL_FOREGROUND_KEY: &str = "workspace.terminalForeground";
pub const TERMINAL_PALETTE_THEME_KEY: &str = "workspace.terminalPaletteFollowsTheme";
/// 오른쪽 아래 팁. 새 키.
pub const TIPS_VISIBLE_KEY: &str = "workspace.tipsVisible";
/// 원격 머신 터미널을 화면 프레임(폰 방식)으로 받는지(기본 끔 = 원본 바이트). 새 키.
pub const REMOTE_TERMINAL_FRAMES_KEY: &str = "workspace.remoteTerminalFrames";

/// 원격 머신 터미널을 화면 프레임으로 받나(설정값, 저장값이 없으면 끔).
pub fn remote_terminal_frames() -> bool {
    crate::macos::UserDefaults::standard()
        .bool(REMOTE_TERMINAL_FRAMES_KEY)
        .unwrap_or(false)
}

/// 원격 머신별 원시 스트림 버퍼 상한(MiB) 키 앞부분 — 뒤에 머신 id. 새 키.
pub const REMOTE_BUFFER_KEY_PREFIX: &str = "workspace.remoteBufferMiB.";
/// 버퍼 상한 선택지(MiB). 상대 Host 는 0.5~16 MiB 로 자른다.
pub const REMOTE_BUFFER_CHOICES_MIB: [u64; 5] = [1, 2, 4, 8, 16];
/// 기본 버퍼 상한(MiB) — 넉넉히("여유 있게"). 예전 고정값은 1.
pub const DEFAULT_REMOTE_BUFFER_MIB: u64 = 4;

/// 그 머신의 버퍼 상한(MiB, 선택지 밖 저장값은 기본).
pub fn remote_buffer_mib(machine_id: &str) -> u64 {
    crate::macos::UserDefaults::standard()
        .string(&format!("{REMOTE_BUFFER_KEY_PREFIX}{machine_id}"))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|mib| REMOTE_BUFFER_CHOICES_MIB.contains(mib))
        .unwrap_or(DEFAULT_REMOTE_BUFFER_MIB)
}

/// 그 머신의 버퍼 상한(바이트) — `host.workspace.enable` 의 `rawCongestionMaxBytes`.
pub fn remote_buffer_bytes(machine_id: &str) -> u64 {
    remote_buffer_mib(machine_id) * 1024 * 1024
}

/// 그 머신의 버퍼 상한을 저장한다.
pub fn set_remote_buffer_mib(machine_id: &str, mib: u64) {
    crate::macos::UserDefaults::standard().set_string(
        &format!("{REMOTE_BUFFER_KEY_PREFIX}{machine_id}"),
        &mib.to_string(),
    );
}

/// 기본 테마 이름(결정: "BeamLink"/"BeamLink Light").
pub const DEFAULT_DARK_THEME: &str = "BeamLink";
pub const DEFAULT_LIGHT_THEME: &str = "BeamLink Light";
/// Mac 앱 기본 글꼴 크기(기존 값).
pub const DEFAULT_TERMINAL_FONT: f64 = 13.0;
pub const DEFAULT_EDITOR_FONT: f64 = 12.5;

/// 접힌 사이드바: 아이콘 열 또는 완전히 숨김.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CollapsedStyle {
    #[default]
    Icons,
    Hidden,
}

/// 워크스페이스를 라이트·다크 중 무엇으로 그릴지(시스템 외관을 따르거나 하나로 고정).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    /// 설정 탭에 보일 이름(번역 키).
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /*
     * 워크스페이스 외관 판정 (사용자 요청 2026-12-07)
     *
     * 변경 전 정책 - 워크스페이스는 늘 창(시스템) 외관을 따라 다크면 다크 테마, 라이트면 라이트 테마를 썼다.
     * 변경 후 정책 - System 이면 지금처럼 시스템 외관을 따르고, Light·Dark 면 시스템 외관과 무관하게 그쪽으로 고정한다.
     * 변경 이유 - 시스템은 다크로 두고 워크스페이스만 라이트로(또는 반대로) 쓰고 싶을 때 고를 방법이 없었다.
     * 영향 범위 - 워크스페이스 창의 UI 색·터미널 색·내장 페이지 테마·파일 아이콘. 메뉴바·메인 창은 그대로 시스템을 따른다.
     */
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// 탭을 닫을 때 그 탭에만 있던 세션(기존 키 `workspace.closeTabSessions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CloseTabSessions {
    #[default]
    Ask,
    Keep,
    End,
}

impl CloseTabSessions {
    pub fn key(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Keep => "keep",
            Self::End => "end",
        }
    }
}

/// 터미널 바탕·기본 글자색 하나: 테마를 따르거나 고정 색(0xRRGGBB).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColor {
    Theme,
    Fixed(u32),
}

impl TerminalColor {
    /// 저장 값: `theme` 또는 `#rrggbb`.
    pub fn key(self) -> String {
        match self {
            Self::Theme => "theme".into(),
            Self::Fixed(hex) => format!("#{:06x}", hex & 0xFF_FFFF),
        }
    }

    /// 저장 값·입력 → 값. 틀리면 None.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("theme") {
            return Some(Self::Theme);
        }
        parse_hex_color(text).map(Self::Fixed)
    }
}

/// `#rrggbb`·`rrggbb`·`#rgb` → 0xRRGGBB. 틀리면 None.
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let short = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((short >> 8) & 0xF, (short >> 4) & 0xF, short & 0xF);
            Some((r * 0x11) << 16 | (g * 0x11) << 8 | b * 0x11)
        }
        _ => None,
    }
}

/// 설정 저장소(실행: UserDefaults, 시험: 메모리).
pub trait Store {
    fn bool(&self, key: &str) -> Option<bool>;
    fn double(&self, key: &str) -> Option<f64>;
    fn string(&self, key: &str) -> Option<String>;
}

impl Store for crate::macos::UserDefaults {
    fn bool(&self, key: &str) -> Option<bool> {
        crate::launch::Preferences::bool(self, key)
    }

    fn double(&self, key: &str) -> Option<f64> {
        crate::macos::UserDefaults::double(self, key)
    }

    fn string(&self, key: &str) -> Option<String> {
        crate::launch::Preferences::string(self, key)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceSettings {
    pub interface_size: InterfaceSize,
    pub appearance_mode: AppearanceMode,
    pub dark_theme: String,
    pub light_theme: String,
    pub sidebar_expanded: bool,
    /// 펼친 사이드바 폭(180~480, 없으면 270).
    pub sidebar_width: f32,
    /// 오른쪽 files·git 패널 폭(배율 1).
    pub right_panel_width: f32,
    pub sidebar_collapsed_style: CollapsedStyle,
    pub sidebar_auto_hide: bool,
    pub sidebar_vibrancy: bool,
    /// 0~100.
    pub sidebar_vibrancy_level: u8,
    pub status_bar_visible: bool,
    pub rail_enabled: bool,
    pub rail_expanded: bool,
    /// 오른쪽 git 패널(내장 git 웹 표면)이 열려 있는지.
    pub git_panel_open: bool,
    /// git 패널이 포커스 터미널 폴더를 따라가는지.
    pub git_follow_terminal: bool,
    /// 오른쪽 파일 패널이 열려 있는지(git 패널과 배타).
    pub files_panel_open: bool,
    /// 파일 패널이 포커스 터미널 폴더에서 시작하는지.
    pub files_follow_terminal: bool,
    /// 파일 트리 아이콘 테마 id(빈 값 = 내장).
    pub files_icon_theme: String,
    /// 트리에서 연 파일을 새 페인으로.
    pub files_open_in_split: bool,
    /// 분할 열기 방향이 아래.
    pub files_split_below: bool,
    /// 미리보기 탭 바꿔 쓰기.
    pub files_reuse_tab: bool,
    /// 에디터 설정 시트 값. 글꼴 크기는 `editor_font_size`.
    pub editor: EditorConfig,
    pub pane_headers: bool,
    pub auto_expand_worktrees: bool,
    /// 오른쪽 아래에 가끔 팁을 보인다.
    pub tips_visible: bool,
    pub close_tab_sessions: CloseTabSessions,
    pub open_other_device_sessions: bool,
    pub terminal_font_size: f64,
    pub editor_font_size: f64,
    /// 터미널 바탕·기본 글자색(기본 검정·흰색 고정)과 16색이 테마를 따르는지(기본 따름).
    pub terminal_background: TerminalColor,
    pub terminal_foreground: TerminalColor,
    pub terminal_palette_follows_theme: bool,
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            interface_size: InterfaceSize::Regular,
            appearance_mode: AppearanceMode::System,
            dark_theme: DEFAULT_DARK_THEME.into(),
            light_theme: DEFAULT_LIGHT_THEME.into(),
            sidebar_expanded: false,
            sidebar_width: base::SIDEBAR_EXPANDED,
            right_panel_width: RIGHT_PANEL_DEFAULT,
            sidebar_collapsed_style: CollapsedStyle::Icons,
            sidebar_auto_hide: false,
            sidebar_vibrancy: true,
            sidebar_vibrancy_level: 50,
            status_bar_visible: true,
            rail_enabled: true,
            /*
             * 레일 기본 펼침 (사용자 지시 2026-12-06 "레일 펼침으로 바꾸고 배포해")
             *
             * 변경 전 정책 - 레일은 기본 접힘이라 files·git 단추가 처음엔 안 보이고, 우측 상단 토글을 먼저
             *   눌러야 했다.
             * 변경 후 정책 - 기본 펼침. 처음부터 오른쪽 레일에 files·git 단추가 보인다. 토글로 접을 수 있고
             *   접은 값(`workspace.railExpanded`)은 저장돼 그대로 따른다.
             * 변경 이유 - git·files 패널을 한 번에 열 수 있게(두 번 눌러야 하는 첫 사용 마찰 제거).
             * 영향 범위 - `workspace.railExpanded` 를 한 번도 저장하지 않은 사용자만. 이미 접어 둔 값은 그대로.
             */
            rail_expanded: true,
            git_panel_open: false,
            git_follow_terminal: true,
            files_panel_open: false,
            files_follow_terminal: true,
            files_icon_theme: String::new(),
            files_open_in_split: false,
            files_split_below: false,
            files_reuse_tab: true,
            editor: EditorConfig::default(),
            pane_headers: true,
            auto_expand_worktrees: false,
            tips_visible: true,
            close_tab_sessions: CloseTabSessions::Ask,
            open_other_device_sessions: true,
            terminal_font_size: DEFAULT_TERMINAL_FONT,
            editor_font_size: DEFAULT_EDITOR_FONT,
            terminal_background: TerminalColor::Fixed(0x000000),
            terminal_foreground: TerminalColor::Fixed(0xFFFFFF),
            terminal_palette_follows_theme: true,
        }
    }
}

/// 에디터 설정 시트 값. 모든 에디터 탭이 같이 쓴다.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorConfig {
    pub line_numbers: bool,
    pub word_wrap: bool,
    /// 2·4·8. 파일에서 들여쓰기를 찾지 못했을 때의 들여쓰기 폭이자 탭 글자 표시 폭.
    pub tab_size: u8,
    pub autocomplete: bool,
    pub code_folding: bool,
    pub color_preview: bool,
    pub whitespace: bool,
    /// Markdown 포맷 줄 폭.
    pub markdown_line_width: u32,
    /// Markdown 미리보기 글 폭(narrow·wide·full).
    pub preview_width: String,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            line_numbers: true,
            word_wrap: false,
            tab_size: 2,
            autocomplete: true,
            code_folding: true,
            color_preview: true,
            whitespace: false,
            markdown_line_width: 80,
            preview_width: "wide".into(),
        }
    }
}

impl EditorConfig {
    pub fn load(store: &dyn Store) -> Self {
        let d = Self::default();
        let flag = |key: &str, default: bool| store.bool(key).unwrap_or(default);
        Self {
            line_numbers: flag(EDITOR_LINE_NUMBERS_KEY, d.line_numbers),
            word_wrap: flag(EDITOR_WORD_WRAP_KEY, d.word_wrap),
            tab_size: store
                .double(EDITOR_TAB_SIZE_KEY)
                .and_then(tab_size_of)
                .unwrap_or(d.tab_size),
            autocomplete: flag(EDITOR_AUTOCOMPLETE_KEY, d.autocomplete),
            code_folding: flag(EDITOR_CODE_FOLDING_KEY, d.code_folding),
            color_preview: flag(EDITOR_COLOR_PREVIEW_KEY, d.color_preview),
            whitespace: flag(EDITOR_WHITESPACE_KEY, d.whitespace),
            markdown_line_width: store
                .double(MARKDOWN_LINE_WIDTH_KEY)
                .and_then(line_width_of)
                .unwrap_or(d.markdown_line_width),
            preview_width: store
                .string(MARKDOWN_PREVIEW_WIDTH_KEY)
                .filter(|v| MARKDOWN_PREVIEW_WIDTHS.contains(&v.as_str()))
                .unwrap_or(d.preview_width),
        }
    }
}

fn tab_size_of(value: f64) -> Option<u8> {
    EDITOR_TAB_SIZES
        .into_iter()
        .find(|size| f64::from(*size) == value)
}

fn line_width_of(value: f64) -> Option<u32> {
    let (low, high) = MARKDOWN_LINE_WIDTH_RANGE;
    (value.is_finite() && value.fract() == 0.0 && (low..=high).contains(&value))
        .then_some(value as u32)
}

/// 설정 저장소에 쓸 값 하나(실행은 UserDefaults).
#[derive(Debug, Clone, PartialEq)]
pub enum Stored {
    Bool(&'static str, bool),
    Double(&'static str, f64),
    Text(&'static str, String),
}

impl WorkspaceSettings {
    /// 에디터 페이지에 건네는 설정(문맥 `config`).
    pub fn editor_json(&self) -> beamlink_protocol::Json {
        use beamlink_protocol::Json;
        let e = &self.editor;
        let number = |v: f64| Json::Number(format!("{v}"));
        Json::Object(vec![
            ("fontSize".into(), number(self.editor_font_size)),
            ("lineNumbers".into(), Json::Bool(e.line_numbers)),
            ("wordWrap".into(), Json::Bool(e.word_wrap)),
            ("tabSize".into(), number(f64::from(e.tab_size))),
            ("autocomplete".into(), Json::Bool(e.autocomplete)),
            ("codeFolding".into(), Json::Bool(e.code_folding)),
            ("colorPreview".into(), Json::Bool(e.color_preview)),
            ("whitespace".into(), Json::Bool(e.whitespace)),
            ("reuseTab".into(), Json::Bool(self.files_reuse_tab)),
            (
                "markdownLineWidth".into(),
                number(f64::from(e.markdown_line_width)),
            ),
            ("previewWidth".into(), Json::String(e.preview_width.clone())),
        ])
    }

    /*
     * 에디터 설정 시트의 변경 받기
     *
     * 변경 전 정책 - (없음) 에디터 설정은 글꼴 크기(앱 설정 화면)뿐이었다.
     * 변경 후 정책 - 페이지가 보낸 `{키: 값}` 가운데 아는 키·맞는 값만 받는다(글꼴 9~24, 탭 2·4·8, 줄 폭 20~400 정수,
     *   글 폭 narrow·wide·full, 나머지는 참거짓). 모르는 키·틀린 값은 버린다. 바뀐 값만 저장할 목록으로 돌려준다.
     * 변경 이유 - 페이지가 설정 저장소에 마음대로 쓰지 못하게, 앱이 키와 범위를 정한다.
     * 영향 범위 - 모든 에디터 탭(문맥 `config` 로 바로 반영)과 트리의 미리보기 탭 재사용.
     */
    pub fn apply_editor_patch(&mut self, patch: &beamlink_protocol::Json) -> Vec<Stored> {
        use beamlink_protocol::Json;
        let beamlink_protocol::Json::Object(fields) = patch else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (key, value) in fields {
            let flag = match value {
                Json::Bool(on) => Some(*on),
                _ => None,
            };
            let number = value.double();
            match key.as_str() {
                "fontSize" => {
                    let (low, high) = settings::FONT_RANGE;
                    if let Some(v) = number.filter(|v| v.is_finite() && (low..=high).contains(v))
                        && v != self.editor_font_size
                    {
                        self.editor_font_size = v;
                        out.push(Stored::Double(settings::EDITOR_FONT_KEY, v));
                    }
                }
                "tabSize" => {
                    if let Some(size) = number.and_then(tab_size_of)
                        && size != self.editor.tab_size
                    {
                        self.editor.tab_size = size;
                        out.push(Stored::Double(EDITOR_TAB_SIZE_KEY, f64::from(size)));
                    }
                }
                "markdownLineWidth" => {
                    if let Some(width) = number.and_then(line_width_of)
                        && width != self.editor.markdown_line_width
                    {
                        self.editor.markdown_line_width = width;
                        out.push(Stored::Double(MARKDOWN_LINE_WIDTH_KEY, f64::from(width)));
                    }
                }
                "previewWidth" => {
                    if let Some(width) = value
                        .as_str()
                        .filter(|v| MARKDOWN_PREVIEW_WIDTHS.contains(v))
                        && width != self.editor.preview_width
                    {
                        self.editor.preview_width = width.to_string();
                        out.push(Stored::Text(MARKDOWN_PREVIEW_WIDTH_KEY, width.to_string()));
                    }
                }
                name => {
                    let (slot, store_key) = match name {
                        "lineNumbers" => (&mut self.editor.line_numbers, EDITOR_LINE_NUMBERS_KEY),
                        "wordWrap" => (&mut self.editor.word_wrap, EDITOR_WORD_WRAP_KEY),
                        "autocomplete" => (&mut self.editor.autocomplete, EDITOR_AUTOCOMPLETE_KEY),
                        "codeFolding" => (&mut self.editor.code_folding, EDITOR_CODE_FOLDING_KEY),
                        "colorPreview" => {
                            (&mut self.editor.color_preview, EDITOR_COLOR_PREVIEW_KEY)
                        }
                        "whitespace" => (&mut self.editor.whitespace, EDITOR_WHITESPACE_KEY),
                        "reuseTab" => (&mut self.files_reuse_tab, FILES_REUSE_TAB_KEY),
                        _ => continue,
                    };
                    if let Some(on) = flag
                        && *slot != on
                    {
                        *slot = on;
                        out.push(Stored::Bool(store_key, on));
                    }
                }
            }
        }
        out
    }
}

/// 펼친 사이드바 폭을 허용 범위로.
pub fn clamp_sidebar_width(width: f32) -> f32 {
    width.clamp(base::SIDEBAR_MIN, base::SIDEBAR_MAX)
}

/// 오른쪽 패널 폭을 허용 범위로.
pub fn clamp_right_panel_width(width: f32) -> f32 {
    width.clamp(RIGHT_PANEL_MIN, RIGHT_PANEL_MAX)
}

impl WorkspaceSettings {
    pub fn load(store: &dyn Store) -> Self {
        let d = Self::default();
        let flag = |key: &str, default: bool| store.bool(key).unwrap_or(default);
        let name = |key: &str, default: &str| {
            store
                .string(key)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default.to_string())
        };
        // 글꼴 크기는 유한한 양수만(기존 Swift 는 저장값을 그대로 썼다 — 0·음수는 그려지지 않는다).
        let font = |key: &str, default: f64| {
            store
                .double(key)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(default)
        };
        Self {
            interface_size: store
                .string(INTERFACE_SIZE_KEY)
                .and_then(|v| InterfaceSize::from_key(&v))
                .unwrap_or(d.interface_size),
            appearance_mode: store
                .string(APPEARANCE_MODE_KEY)
                .and_then(|v| AppearanceMode::from_key(&v))
                .unwrap_or(d.appearance_mode),
            dark_theme: name(DARK_THEME_KEY, DEFAULT_DARK_THEME),
            light_theme: name(LIGHT_THEME_KEY, DEFAULT_LIGHT_THEME),
            sidebar_expanded: flag(SIDEBAR_EXPANDED_KEY, d.sidebar_expanded),
            sidebar_width: store
                .double(SIDEBAR_WIDTH_KEY)
                .filter(|v| v.is_finite())
                .map_or(d.sidebar_width, |v| clamp_sidebar_width(v as f32)),
            right_panel_width: store
                .double(RIGHT_PANEL_WIDTH_KEY)
                .filter(|v| v.is_finite())
                .map_or(d.right_panel_width, |v| clamp_right_panel_width(v as f32)),
            sidebar_collapsed_style: match store.string(SIDEBAR_COLLAPSED_STYLE_KEY).as_deref() {
                Some("hidden") => CollapsedStyle::Hidden,
                _ => CollapsedStyle::Icons,
            },
            sidebar_auto_hide: flag(SIDEBAR_AUTO_HIDE_KEY, d.sidebar_auto_hide),
            sidebar_vibrancy: flag(SIDEBAR_VIBRANCY_KEY, d.sidebar_vibrancy),
            sidebar_vibrancy_level: store
                .double(SIDEBAR_VIBRANCY_LEVEL_KEY)
                .filter(|v| v.is_finite())
                .map_or(d.sidebar_vibrancy_level, |v| v.clamp(0.0, 100.0) as u8),
            status_bar_visible: flag(STATUS_BAR_KEY, d.status_bar_visible),
            rail_enabled: flag(RAIL_ENABLED_KEY, d.rail_enabled),
            rail_expanded: flag(RAIL_EXPANDED_KEY, d.rail_expanded),
            git_panel_open: flag(GIT_PANEL_OPEN_KEY, d.git_panel_open),
            git_follow_terminal: flag(GIT_FOLLOW_TERMINAL_KEY, d.git_follow_terminal),
            files_panel_open: flag(FILES_PANEL_OPEN_KEY, d.files_panel_open),
            files_follow_terminal: flag(FILES_FOLLOW_TERMINAL_KEY, d.files_follow_terminal),
            files_icon_theme: store
                .string(FILES_ICON_THEME_KEY)
                .map(|v| v.trim().to_string())
                .unwrap_or_default(),
            files_open_in_split: flag(FILES_OPEN_IN_SPLIT_KEY, d.files_open_in_split),
            files_split_below: flag(FILES_SPLIT_BELOW_KEY, d.files_split_below),
            files_reuse_tab: flag(FILES_REUSE_TAB_KEY, d.files_reuse_tab),
            editor: EditorConfig::load(store),
            pane_headers: flag(PANE_HEADERS_KEY, d.pane_headers),
            auto_expand_worktrees: flag(AUTO_EXPAND_WORKTREES_KEY, d.auto_expand_worktrees),
            tips_visible: flag(TIPS_VISIBLE_KEY, d.tips_visible),
            close_tab_sessions: match store.string(settings::CLOSE_TAB_SESSIONS_KEY).as_deref() {
                Some("keep") => CloseTabSessions::Keep,
                Some("end") => CloseTabSessions::End,
                _ => CloseTabSessions::Ask,
            },
            open_other_device_sessions: flag(
                settings::OPEN_OTHER_DEVICE_SESSIONS_KEY,
                d.open_other_device_sessions,
            ),
            terminal_font_size: font(settings::TERMINAL_FONT_KEY, DEFAULT_TERMINAL_FONT),
            editor_font_size: font(settings::EDITOR_FONT_KEY, DEFAULT_EDITOR_FONT),
            terminal_background: store
                .string(TERMINAL_BACKGROUND_KEY)
                .and_then(|v| TerminalColor::parse(&v))
                .unwrap_or(d.terminal_background),
            terminal_foreground: store
                .string(TERMINAL_FOREGROUND_KEY)
                .and_then(|v| TerminalColor::parse(&v))
                .unwrap_or(d.terminal_foreground),
            terminal_palette_follows_theme: flag(
                TERMINAL_PALETTE_THEME_KEY,
                d.terminal_palette_follows_theme,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct Memory {
        bools: HashMap<String, bool>,
        doubles: HashMap<String, f64>,
        strings: HashMap<String, String>,
    }

    impl Store for Memory {
        fn bool(&self, key: &str) -> Option<bool> {
            self.bools.get(key).copied()
        }

        fn double(&self, key: &str) -> Option<f64> {
            self.doubles.get(key).copied()
        }

        fn string(&self, key: &str) -> Option<String> {
            self.strings.get(key).cloned()
        }
    }

    #[test]
    fn nothing_stored_gives_the_defaults() {
        let loaded = WorkspaceSettings::load(&Memory::default());
        assert_eq!(loaded, WorkspaceSettings::default());
        assert_eq!(loaded.dark_theme, "BeamLink");
        assert_eq!(loaded.sidebar_width, 270.0);
        assert!(loaded.status_bar_visible && loaded.rail_enabled && loaded.pane_headers);
        assert_eq!(loaded.close_tab_sessions, CloseTabSessions::Ask);
        assert_eq!(
            (loaded.terminal_font_size, loaded.editor_font_size),
            (13.0, 12.5)
        );
    }

    /// 실제 UserDefaults 구현이 자기 자신을 부르지 않는다(없는 키를 읽기만 한다).
    #[test]
    fn user_defaults_store_answers_absent_keys() {
        let key = format!("workspace.test.absent.{}", std::process::id());
        let defaults = crate::macos::UserDefaults::standard();
        assert_eq!(Store::bool(&defaults, &key), None);
        assert_eq!(Store::string(&defaults, &key), None);
        assert_eq!(Store::double(&defaults, &key), None);
    }

    #[test]
    fn stored_values_are_read_and_bad_ones_fall_back() {
        let mut store = Memory::default();
        store
            .strings
            .insert(INTERFACE_SIZE_KEY.into(), "huge".into());
        store.strings.insert(DARK_THEME_KEY.into(), "  ".into());
        store
            .strings
            .insert(settings::CLOSE_TAB_SESSIONS_KEY.into(), "end".into());
        store
            .strings
            .insert(SIDEBAR_COLLAPSED_STYLE_KEY.into(), "hidden".into());
        store.doubles.insert(SIDEBAR_WIDTH_KEY.into(), 9999.0);
        store
            .doubles
            .insert(SIDEBAR_VIBRANCY_LEVEL_KEY.into(), -5.0);
        store
            .doubles
            .insert(settings::TERMINAL_FONT_KEY.into(), 0.0);
        store.doubles.insert(settings::EDITOR_FONT_KEY.into(), 15.0);
        store
            .strings
            .insert(FILES_ICON_THEME_KEY.into(), " acme.icons.nice ".into());
        store
            .bools
            .insert(settings::OPEN_OTHER_DEVICE_SESSIONS_KEY.into(), false);
        let loaded = WorkspaceSettings::load(&store);
        assert_eq!(loaded.interface_size, InterfaceSize::Huge);
        assert_eq!(loaded.dark_theme, DEFAULT_DARK_THEME);
        assert_eq!(loaded.close_tab_sessions, CloseTabSessions::End);
        assert_eq!(loaded.sidebar_collapsed_style, CollapsedStyle::Hidden);
        assert_eq!(loaded.sidebar_width, 480.0);
        assert_eq!(loaded.sidebar_vibrancy_level, 0);
        assert_eq!(loaded.terminal_font_size, DEFAULT_TERMINAL_FONT);
        assert_eq!(loaded.editor_font_size, 15.0);
        assert_eq!(loaded.files_icon_theme, "acme.icons.nice");
        assert!(!loaded.open_other_device_sessions);
        assert_eq!(clamp_sidebar_width(100.0), 180.0);
        assert_eq!(CloseTabSessions::Keep.key(), "keep");
    }

    #[test]
    fn appearance_mode_loads_and_decides_dark() {
        assert_eq!(
            WorkspaceSettings::load(&Memory::default()).appearance_mode,
            AppearanceMode::System
        );
        let mut store = Memory::default();
        store
            .strings
            .insert(APPEARANCE_MODE_KEY.into(), "light".into());
        assert_eq!(
            WorkspaceSettings::load(&store).appearance_mode,
            AppearanceMode::Light
        );
        store
            .strings
            .insert(APPEARANCE_MODE_KEY.into(), "sepia".into());
        assert_eq!(
            WorkspaceSettings::load(&store).appearance_mode,
            AppearanceMode::System
        );
        for mode in AppearanceMode::ALL {
            assert_eq!(AppearanceMode::from_key(mode.key()), Some(mode));
        }
        // System 은 시스템을 따르고, Light·Dark 는 시스템과 무관하게 고정.
        assert!(AppearanceMode::System.is_dark(true) && !AppearanceMode::System.is_dark(false));
        assert!(!AppearanceMode::Light.is_dark(true) && !AppearanceMode::Light.is_dark(false));
        assert!(AppearanceMode::Dark.is_dark(true) && AppearanceMode::Dark.is_dark(false));
    }

    #[test]
    fn editor_and_split_settings_load_with_bad_values_falling_back() {
        let loaded = WorkspaceSettings::load(&Memory::default());
        assert!(!loaded.files_open_in_split && !loaded.files_split_below && loaded.files_reuse_tab);
        assert_eq!(loaded.editor, EditorConfig::default());
        let mut store = Memory::default();
        store.bools.insert(FILES_OPEN_IN_SPLIT_KEY.into(), true);
        store.bools.insert(FILES_SPLIT_BELOW_KEY.into(), true);
        store.bools.insert(EDITOR_WORD_WRAP_KEY.into(), true);
        store.doubles.insert(EDITOR_TAB_SIZE_KEY.into(), 3.0);
        store.doubles.insert(MARKDOWN_LINE_WIDTH_KEY.into(), 100.0);
        store
            .strings
            .insert(MARKDOWN_PREVIEW_WIDTH_KEY.into(), "huge".into());
        let loaded = WorkspaceSettings::load(&store);
        assert!(loaded.files_open_in_split && loaded.files_split_below);
        assert!(loaded.editor.word_wrap);
        assert_eq!(loaded.editor.tab_size, 2);
        assert_eq!(loaded.editor.markdown_line_width, 100);
        assert_eq!(loaded.editor.preview_width, "wide");
    }

    #[test]
    fn editor_patches_keep_only_known_keys_and_valid_values() {
        let mut settings = WorkspaceSettings::default();
        let patch = beamlink_protocol::parse_json(
            br#"{"fontSize":15,"tabSize":4,"wordWrap":true,"reuseTab":false,"previewWidth":"narrow",
                "markdownLineWidth":100,"lineNumbers":true,"unknown":true,"autocomplete":"yes"}"#,
        )
        .unwrap();
        let stored = settings.apply_editor_patch(&patch);
        assert_eq!(
            stored,
            vec![
                Stored::Double(settings::EDITOR_FONT_KEY, 15.0),
                Stored::Double(EDITOR_TAB_SIZE_KEY, 4.0),
                Stored::Bool(EDITOR_WORD_WRAP_KEY, true),
                Stored::Bool(FILES_REUSE_TAB_KEY, false),
                Stored::Text(MARKDOWN_PREVIEW_WIDTH_KEY, "narrow".into()),
                Stored::Double(MARKDOWN_LINE_WIDTH_KEY, 100.0),
            ]
        );
        assert!(!settings.files_reuse_tab && settings.editor.word_wrap);
        // 범위 밖·틀린 값은 버린다.
        let bad = beamlink_protocol::parse_json(
            br#"{"fontSize":99,"tabSize":3,"markdownLineWidth":10.5,"previewWidth":"huge","wordWrap":1}"#,
        )
        .unwrap();
        assert!(settings.apply_editor_patch(&bad).is_empty());
        assert_eq!(settings.editor_font_size, 15.0);
        assert!(
            settings
                .apply_editor_patch(&beamlink_protocol::Json::Null)
                .is_empty()
        );
        let json = settings.editor_json();
        assert_eq!(json.get("tabSize").and_then(|v| v.integer()), Some(4));
        assert_eq!(
            json.get("reuseTab"),
            Some(&beamlink_protocol::Json::Bool(false))
        );
        assert_eq!(
            json.get("previewWidth").and_then(|v| v.as_str()),
            Some("narrow")
        );
    }

    /// 터미널 색: 기본은 바탕 검정·글자 흰색 고정·16색 테마. 저장 값은 `theme`·`#rrggbb`, 틀리면 기본값.
    #[test]
    fn terminal_colors_default_to_black_and_white_and_round_trip() {
        let defaults = WorkspaceSettings::load(&Memory::default());
        assert_eq!(defaults.terminal_background, TerminalColor::Fixed(0x000000));
        assert_eq!(defaults.terminal_foreground, TerminalColor::Fixed(0xFFFFFF));
        assert!(defaults.terminal_palette_follows_theme);

        let mut store = Memory::default();
        store
            .strings
            .insert(TERMINAL_BACKGROUND_KEY.into(), "theme".into());
        store
            .strings
            .insert(TERMINAL_FOREGROUND_KEY.into(), "not a color".into());
        store.bools.insert(TERMINAL_PALETTE_THEME_KEY.into(), false);
        let loaded = WorkspaceSettings::load(&store);
        assert_eq!(loaded.terminal_background, TerminalColor::Theme);
        assert_eq!(loaded.terminal_foreground, TerminalColor::Fixed(0xFFFFFF));
        assert!(!loaded.terminal_palette_follows_theme);

        for value in [TerminalColor::Theme, TerminalColor::Fixed(0x1e1e1e)] {
            assert_eq!(TerminalColor::parse(&value.key()), Some(value));
        }
        assert_eq!(TerminalColor::Fixed(0x1E1E1E).key(), "#1e1e1e");
        assert_eq!(parse_hex_color("#abc"), Some(0xAABBCC));
        assert_eq!(parse_hex_color(" 1E1E1E "), Some(0x1E1E1E));
        for bad in ["", "#12", "#12345g", "#1234567", "+12345"] {
            assert_eq!(parse_hex_color(bad), None, "{bad:?}");
        }
    }
}
