//! 테마 목록. 내장 기본 2종 + 사용자 테마 폴더의 Ghostty 형식 파일.
//!
//! - 사용자 파일: 숨김 파일·폴더는 건너뛰고, 배경·전경이 둘 다 있어야 받는다. 이름은 파일 이름에서
//!   `.conf`·`.theme` 를 뺀 것. 같은 이름이면 사용자 파일이 내장 것을 덮는다.
//! - 정렬: 기본 2종이 맨 앞, 나머지는 대소문자 무시 이름순.
//! - 고른 이름이 없으면 외관에 맞는 기본 테마.
//!
//! 내장 색: 다크는 UI 유도 기본값과 같은 색, 라이트는 밝은 종이색 바탕. 앱 아이덴티티 색 확정은
//! 사용자 확인 대기(PAR 단계) [미확인].

use std::path::Path;

use super::colors::UiColors;
use super::scheme::TerminalScheme;
use crate::workspace::settings::{DEFAULT_DARK_THEME, DEFAULT_LIGHT_THEME};

const BUILT_IN_DARK: &str = "background = #19171f\nforeground = #c9c2d9\npalette = 4=#c370d3\n";
const BUILT_IN_LIGHT: &str = "background = #faf9f5\nforeground = #3d3929\npalette = 4=#9b4dbb\n";

#[derive(Debug, Clone)]
pub struct ThemeEntry {
    pub name: String,
    pub scheme: TerminalScheme,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub entries: Vec<ThemeEntry>,
    /// 읽지 못한 파일·폴더(창을 열 때 경고 배너로 보인다).
    pub problems: Vec<String>,
}

/// 파일 이름 → 테마 이름.
fn theme_name(file: &str) -> &str {
    file.strip_suffix(".conf")
        .or_else(|| file.strip_suffix(".theme"))
        .unwrap_or(file)
}

impl Catalog {
    /// 내장 2종만.
    pub fn built_in() -> Self {
        let mut catalog = Self::default();
        catalog.insert(DEFAULT_DARK_THEME, TerminalScheme::parse(BUILT_IN_DARK));
        catalog.insert(DEFAULT_LIGHT_THEME, TerminalScheme::parse(BUILT_IN_LIGHT));
        catalog
    }

    /// 내장 2종 + `directory` 의 테마(폴더가 없으면 만든다).
    pub fn load(directory: &Path) -> Self {
        Self::load_with_bundled(None, directory)
    }

    /*
     * 번들 테마 모음 (사용자 지시 2026-12-07 "테마 템플릿이 있으면 적용하고 싶다")
     *
     * 변경 전 정책 - 내장 2종 + 사용자 테마 폴더만.
     * 변경 후 정책 - 내장 2종 → 앱 번들의 테마 모음(iTerm2-Color-Schemes Ghostty 형식, resources/THEMES-NOTICE.md)
     *   → 사용자 폴더 순으로 읽는다. 같은 이름이면 뒤에 읽은 것이 이긴다(사용자 파일 > 번들 > 내장).
     *   번들 폴더는 만들지 않고, 읽지 못하면 조용히 넘어간다(사용자가 고칠 수 없는 곳이라 배너를 띄우지 않는다).
     * 변경 이유 - 공개 테마 모음 1,245개를 바로 고를 수 있게.
     * 영향 범위 - 테마 목록(설정 탭·명령 팔레트 테마 피커). 저장된 테마 이름·기본 테마는 그대로.
     */
    pub fn load_with_bundled(bundled: Option<&Path>, directory: &Path) -> Self {
        let mut catalog = Self::built_in();
        if let Some(dir) = bundled
            && let Ok(items) = std::fs::read_dir(dir)
        {
            let mut paths: Vec<_> = items.filter_map(|e| e.ok().map(|e| e.path())).collect();
            paths.sort();
            let mut quiet = Self::default();
            for path in paths {
                quiet.read_file(&path);
            }
            for entry in quiet.entries {
                catalog.insert(&entry.name, entry.scheme);
            }
        }
        let listed = std::fs::create_dir_all(directory).and_then(|()| std::fs::read_dir(directory));
        match listed {
            Ok(items) => {
                let mut paths: Vec<_> = items.filter_map(|e| e.ok().map(|e| e.path())).collect();
                paths.sort();
                for path in paths {
                    catalog.read_file(&path);
                }
            }
            Err(error) => catalog.problems.push(crate::l10n::trf(
                "Could not load themes from %@: %@",
                &[&directory.display().to_string(), &error.to_string()],
            )),
        }
        catalog.sort();
        catalog
    }

    fn read_file(&mut self, path: &Path) {
        let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if file.starts_with('.') || !path.is_file() {
            return;
        }
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let scheme = TerminalScheme::parse(&text);
                if scheme.background.is_none() || scheme.foreground.is_none() {
                    self.problems.push(crate::l10n::trf(
                        "Theme %@ needs valid background and foreground colors",
                        &[file],
                    ));
                    return;
                }
                self.insert(theme_name(file), scheme);
            }
            Err(error) => self.problems.push(crate::l10n::trf(
                "Could not read theme %@: %@",
                &[file, &error.to_string()],
            )),
        }
    }

    fn insert(&mut self, name: &str, scheme: TerminalScheme) {
        self.entries.retain(|e| e.name != name);
        self.entries.push(ThemeEntry {
            name: name.to_string(),
            scheme,
        });
    }

    fn sort(&mut self) {
        self.entries.sort_by_key(|e| {
            (
                e.name != DEFAULT_DARK_THEME && e.name != DEFAULT_LIGHT_THEME,
                e.name.to_lowercase(),
                e.name.clone(),
            )
        });
    }

    fn find(&self, name: &str) -> Option<&ThemeEntry> {
        [name, theme_name(name)]
            .into_iter()
            .find_map(|n| self.entries.iter().find(|e| e.name == n))
    }

    /// 고른 테마, 없으면 외관에 맞는 기본 테마.
    pub fn selected(&self, name: &str, dark: bool) -> Option<&ThemeEntry> {
        self.find(name).or_else(|| {
            self.find(if dark {
                DEFAULT_DARK_THEME
            } else {
                DEFAULT_LIGHT_THEME
            })
        })
    }

    pub fn ui_colors(&self, name: &str, dark: bool) -> UiColors {
        UiColors::from_scheme(
            &self
                .selected(name, dark)
                .map(|e| e.scheme.clone())
                .unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::style::colors::Appearance;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-themes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn built_ins_lead_and_user_files_are_named_without_extension() {
        let dir = temp_dir("load");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("zenburn.conf"),
            "background = #3f3f3f\nforeground = #dcdccc\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("Alpha.theme"),
            "background = #000000\nforeground = #ffffff\n",
        )
        .unwrap();
        std::fs::write(dir.join("broken"), "foreground = #ffffff\n").unwrap();
        std::fs::write(
            dir.join(".hidden"),
            "background = #000000\nforeground = #ffffff\n",
        )
        .unwrap();
        // 사용자 파일이 같은 이름의 내장 테마를 덮는다.
        std::fs::write(
            dir.join("BeamLink"),
            "background = #101010\nforeground = #eeeeee\n",
        )
        .unwrap();
        let catalog = Catalog::load(&dir);
        let names: Vec<&str> = catalog.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["BeamLink", "BeamLink Light", "Alpha", "zenburn"]);
        assert_eq!(catalog.problems.len(), 1);
        assert!(catalog.problems[0].contains("broken"));
        assert_eq!(
            catalog
                .selected("BeamLink", true)
                .unwrap()
                .scheme
                .background,
            Some(gpui::rgb(0x101010))
        );
        assert_eq!(
            catalog.selected("zenburn.conf", true).unwrap().name,
            "zenburn"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_names_fall_back_by_appearance() {
        let catalog = Catalog::built_in();
        assert_eq!(
            catalog.selected("Nope", true).unwrap().name,
            DEFAULT_DARK_THEME
        );
        assert_eq!(
            catalog.selected("Nope", false).unwrap().name,
            DEFAULT_LIGHT_THEME
        );
        assert_eq!(
            catalog.ui_colors("Nope", true).appearance(),
            Appearance::Dark
        );
        assert_eq!(
            catalog.ui_colors("Nope", false).appearance(),
            Appearance::Light
        );
    }

    #[test]
    fn a_missing_folder_is_created() {
        let dir = temp_dir("create");
        let catalog = Catalog::load(&dir);
        assert!(dir.is_dir());
        assert!(catalog.problems.is_empty());
        assert_eq!(catalog.entries.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
