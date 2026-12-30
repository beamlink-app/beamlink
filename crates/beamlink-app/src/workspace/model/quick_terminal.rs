//! 퀵 터미널의 순수 계산: 설정 읽기, 녹화한 키 → Carbon 핫키 값, 패널 자리.
//!
//! - 설정은 UserDefaults `workspace.quickTerminal.*`. 단축키는 워크스페이스 키맵과 같은 표기(`cmd-alt-t`),
//!   빈 값·없음 = 지정 안 함(기본).
//! - 크기는 pt 고정 값(기본 720×430, 폭 480~1200·높이 280~800)이고 화면의 보이는 영역 안으로 줄인다.
//!   자리는 마우스가 있는 화면의 보이는 영역 위쪽 가운데(AppKit 좌표 — 아래가 0).
//! - 핫키 키 코드는 미국 배열 기준 물리 키 자리다(Carbon 핫키는 키 자리로 등록한다). 등록할 때 글자 키는
//!   지금 자판 배열에서 그 글자를 내는 자리로 다시 찾는다(`macos::layout_key_code` — 비US 배열).
//! - 투명도는 % (기본 100, 50~100).

use gpui::Keystroke;

use super::keymap::{self, APP_KEYS, Keymap, Shortcut};
use crate::workspace::settings::Store;

pub const ENABLED_KEY: &str = "workspace.quickTerminal.enabled";
pub const SHORTCUT_KEY: &str = "workspace.quickTerminal.shortcut";
pub const WIDTH_KEY: &str = "workspace.quickTerminal.width";
pub const HEIGHT_KEY: &str = "workspace.quickTerminal.height";
pub const HIDE_ON_FOCUS_LOSS_KEY: &str = "workspace.quickTerminal.hideOnFocusLoss";
pub const OPACITY_KEY: &str = "workspace.quickTerminal.opacity";
/// 퀵 터미널이 쓰는 런타임 세션 id(앱을 다시 켜도 같은 세션에 붙는다).
pub const SESSION_KEY: &str = "workspace.quickTerminal.session";

pub const DEFAULT_WIDTH: u16 = 720;
pub const DEFAULT_HEIGHT: u16 = 430;
pub const WIDTH_RANGE: (u16, u16) = (480, 1200);
pub const HEIGHT_RANGE: (u16, u16) = (280, 800);
/// 설정 화면 선택지.
pub const WIDTHS: [u16; 7] = [480, 600, 720, 840, 960, 1080, 1200];
pub const HEIGHTS: [u16; 7] = [280, 360, 430, 520, 600, 700, 800];
/// 투명도(%) 범위와 선택지.
pub const OPACITY_RANGE: (u16, u16) = (50, 100);
pub const OPACITIES: [u16; 6] = [100, 95, 90, 85, 80, 70];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSettings {
    pub enabled: bool,
    /// 전역 단축키(정규화한 키맵 표기). None = 지정 안 함.
    pub shortcut: Option<String>,
    pub width: u16,
    pub height: u16,
    /// 다른 앱·창으로 포커스가 가면 숨긴다('고정 안 함' 기본값).
    pub hide_on_focus_loss: bool,
    /// 패널 불투명도(%). 100 = 불투명.
    pub opacity: u16,
}

impl Default for QuickSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            shortcut: None,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            hide_on_focus_loss: true,
            opacity: 100,
        }
    }
}

fn size_of(value: Option<f64>, (low, high): (u16, u16), default: u16) -> u16 {
    value.filter(|v| v.is_finite()).map_or(default, |v| {
        v.round().clamp(f64::from(low), f64::from(high)) as u16
    })
}

impl QuickSettings {
    /// 저장값을 읽는다. 읽을 수 없는 단축키·범위 밖 크기는 기본값(크기는 범위 안으로).
    pub fn load(store: &dyn Store) -> Self {
        let d = Self::default();
        Self {
            enabled: store.bool(ENABLED_KEY).unwrap_or(d.enabled),
            shortcut: store
                .string(SHORTCUT_KEY)
                .and_then(|key| keymap::normalize(&key))
                .filter(|key| hot_key(key).is_some()),
            width: size_of(store.double(WIDTH_KEY), WIDTH_RANGE, d.width),
            height: size_of(store.double(HEIGHT_KEY), HEIGHT_RANGE, d.height),
            hide_on_focus_loss: store
                .bool(HIDE_ON_FOCUS_LOSS_KEY)
                .unwrap_or(d.hide_on_focus_loss),
            opacity: size_of(store.double(OPACITY_KEY), OPACITY_RANGE, d.opacity),
        }
    }
}

/// Carbon `RegisterEventHotKey` 에 넘길 값.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotKey {
    pub code: u32,
    pub modifiers: u32,
}

/// Carbon 수정키 비트(`cmdKey`·`shiftKey`·`optionKey`·`controlKey`).
const CARBON_CMD: u32 = 1 << 8;
const CARBON_SHIFT: u32 = 1 << 9;
const CARBON_OPTION: u32 = 1 << 11;
const CARBON_CONTROL: u32 = 1 << 12;

/// gpui 키 이름 → macOS 가상 키 코드(미국 배열 자리).
pub fn carbon_key_code(key: &str) -> Option<u32> {
    Some(match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f3" => 99,
        "f8" => 100,
        "f9" => 101,
        "f11" => 103,
        "f10" => 109,
        "f12" => 111,
        "home" => 115,
        "pageup" => 116,
        "end" => 119,
        "f4" => 118,
        "f2" => 120,
        "pagedown" => 121,
        "f1" => 122,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}

/// 키맵 표기 하나를 핫키 값으로. ⌘·⌃·⌥ 가 없거나(F 키 제외) fn 이 끼었거나 표에 없는 키면 None.
pub fn hot_key(key: &str) -> Option<HotKey> {
    if !keymap::usable_shortcut(key) {
        return None;
    }
    let stroke = keymap::normalize(key).and_then(|k| Keystroke::parse(&k).ok())?;
    let m = stroke.modifiers;
    if m.function {
        return None;
    }
    let code = carbon_key_code(&stroke.key)?;
    let modifiers = [
        (m.platform, CARBON_CMD),
        (m.shift, CARBON_SHIFT),
        (m.alt, CARBON_OPTION),
        (m.control, CARBON_CONTROL),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .fold(0, |bits, (_, bit)| bits | bit);
    Some(HotKey { code, modifiers })
}

/// 녹화한 키를 전역 단축키로 쓸 수 없는 이유.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutProblem {
    /// ⌘·⌃·⌥ 가 없다(맨 글자 키는 모든 앱에서 입력을 막는다).
    NeedsModifier,
    /// 전역 단축키로 등록할 수 없는 키.
    Unsupported,
    /// 워크스페이스 단축키가 쓰고 있다.
    Workspace(Shortcut),
    /// 앱 전역 키(메뉴)가 쓰고 있다 — 영어 이름.
    App(&'static str),
}

/// 녹화한 키를 검사해 저장할 표기를 돌려준다. 전역 핫키는 이 앱 안에서도 먼저 가로채므로 워크스페이스·
/// 앱 단축키와 겹치면 받지 않는다.
pub fn check_shortcut(key: &str, workspace: &Keymap) -> Result<String, ShortcutProblem> {
    if !keymap::usable_shortcut(key) {
        return Err(ShortcutProblem::NeedsModifier);
    }
    let normalized = keymap::normalize(key).ok_or(ShortcutProblem::Unsupported)?;
    if hot_key(&normalized).is_none() {
        return Err(ShortcutProblem::Unsupported);
    }
    let same = |other: &str| keymap::normalize(other).as_deref() == Some(normalized.as_str());
    if let Some(owner) = Shortcut::all()
        .into_iter()
        .find(|s| workspace.keys(*s).iter().any(|k| same(k)))
    {
        return Err(ShortcutProblem::Workspace(owner));
    }
    if let Some((_, name)) = APP_KEYS.iter().find(|(k, _)| same(k)) {
        return Err(ShortcutProblem::App(name));
    }
    Ok(normalized)
}

/// AppKit 화면 좌표의 사각형(아래가 0).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn contains(&self, (px, py): (f64, f64)) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

/// 마우스가 있는 화면(전체 frame 기준). 어디에도 없으면 첫 화면(주 화면).
pub fn screen_for(mouse: (f64, f64), frames: &[Rect]) -> usize {
    frames.iter().position(|f| f.contains(mouse)).unwrap_or(0)
}

/// 보이는 영역(메뉴 막대·Dock 제외) 위쪽 가운데에 붙인 패널 자리. 크기는 영역 안으로 줄인다.
pub fn panel_frame(visible: Rect, width: u16, height: u16) -> Rect {
    let w = f64::from(width).min(visible.width).max(1.0);
    let h = f64::from(height).min(visible.height).max(1.0);
    Rect::new(
        visible.x + ((visible.width - w) / 2.0).max(0.0),
        visible.y + visible.height - h,
        w,
        h,
    )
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
    fn settings_default_to_no_shortcut_and_clamp_bad_values() {
        let loaded = QuickSettings::load(&Memory::default());
        assert_eq!(loaded, QuickSettings::default());
        assert_eq!(loaded.shortcut, None);
        assert!(loaded.enabled && loaded.hide_on_focus_loss);
        let mut store = Memory::default();
        store.doubles.insert(WIDTH_KEY.into(), 5000.0);
        store.doubles.insert(HEIGHT_KEY.into(), f64::NAN);
        store
            .strings
            .insert(SHORTCUT_KEY.into(), "cmd-ctrl-`".into());
        store.bools.insert(HIDE_ON_FOCUS_LOSS_KEY.into(), false);
        let loaded = QuickSettings::load(&store);
        assert_eq!((loaded.width, loaded.height), (1200, DEFAULT_HEIGHT));
        assert_eq!(loaded.shortcut.as_deref(), Some("ctrl-cmd-`"));
        assert!(!loaded.hide_on_focus_loss);
        // 읽을 수 없거나 수정키 없는 단축키는 지정 안 함.
        store.strings.insert(SHORTCUT_KEY.into(), "t".into());
        assert_eq!(QuickSettings::load(&store).shortcut, None);
    }

    #[test]
    fn shortcuts_become_carbon_hot_keys() {
        assert_eq!(
            hot_key("ctrl-`"),
            Some(HotKey {
                code: 50,
                modifiers: CARBON_CONTROL
            })
        );
        assert_eq!(
            hot_key("shift-cmd-space"),
            Some(HotKey {
                code: 49,
                modifiers: CARBON_CMD | CARBON_SHIFT
            })
        );
        assert_eq!(
            hot_key("f12"),
            Some(HotKey {
                code: 111,
                modifiers: 0
            })
        );
        assert_eq!(hot_key("t"), None);
        assert_eq!(hot_key("cmd-unknownkey"), None);
        assert_eq!(hot_key("fn-cmd-t"), None);
    }

    #[test]
    fn shortcuts_already_in_use_are_refused() {
        let keymap = Keymap::default();
        assert_eq!(
            check_shortcut("t", &keymap),
            Err(ShortcutProblem::NeedsModifier)
        );
        assert_eq!(
            check_shortcut("cmd-q", &keymap),
            Err(ShortcutProblem::App("Quit BeamLink"))
        );
        let taken = Shortcut::all()
            .into_iter()
            .find_map(|s| keymap.keys(s).into_iter().next().map(|k| (s, k)))
            .expect("some shortcut has a default key");
        assert_eq!(
            check_shortcut(&taken.1, &keymap),
            Err(ShortcutProblem::Workspace(taken.0))
        );
        assert_eq!(
            check_shortcut("cmd-ctrl-`", &keymap),
            Ok("ctrl-cmd-`".into())
        );
    }

    #[test]
    fn the_panel_sits_at_the_top_centre_of_the_mouse_screen() {
        let main = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let side = Rect::new(1440.0, 100.0, 1920.0, 1080.0);
        assert_eq!(screen_for((1500.0, 500.0), &[main, side]), 1);
        assert_eq!(screen_for((-50.0, -50.0), &[main, side]), 0);
        // 메뉴 막대 25pt·Dock 70pt 를 뺀 영역.
        let visible = Rect::new(0.0, 70.0, 1440.0, 805.0);
        assert_eq!(
            panel_frame(visible, 720, 430),
            Rect::new(360.0, 445.0, 720.0, 430.0)
        );
        // 영역보다 크면 영역에 맞춘다.
        let small = Rect::new(10.0, 0.0, 600.0, 300.0);
        assert_eq!(
            panel_frame(small, 1200, 800),
            Rect::new(10.0, 0.0, 600.0, 300.0)
        );
    }
}
