//! 파일 아이콘 테마 — 화면과 떨어진 순수 로직.
//!
//! 기본은 앱 자체 SF Symbol 세트 하나이고(`file_symbol`),
//! 사용자가 고른 VS Code 파일 아이콘 테마 패키지(`.vsix`)를 가져와 쓸 수 있게 한다.
//!
//! 가져오기
//! - 압축 풀기는 시스템 `/usr/bin/unzip` 으로 한다(새 의존성 없음). 먼저 목록(`-Z1`)과 풀린 크기(`-Zt`)를
//!   보고 항목 수·크기 상한, 절대 경로·`..` 조각이 있으면 패키지 전체를 거절한다. `extension/` 아래만
//!   상태 폴더 안 임시 폴더로 풀고, 실제로 풀린 크기도 다시 잰다.
//! - 패키지의 `extension/package.json` `contributes.iconThemes` 마다 테마 JSON(주석·끝 쉼표 허용)을 읽는다.
//!   테마 JSON·아이콘 파일은 실제 경로(링크를 푼 것)가 `extension/` 안 일반 파일이어야 한다.
//! - 아이콘은 SVG·PNG 만, 한 개 1 MiB 이하. 글꼴 글리프(`fontCharacter`)·없는 파일·바깥을 가리키는 SVG 는
//!   버리고 센다. 버린 아이콘을 가리키는 연결도 버린다. 쓸 아이콘이 하나도 없으면 그 테마는 거절한다.
//! - 저장: 상태 폴더 `icon-themes/<id>/theme.json`(우리 형식으로 다시 쓴 테마) + `icons/i<N>.svg|png`.
//!   임시 폴더에 다 만든 뒤 이름 바꾸기로 끼운다. 확장 코드는 절대 실행하지 않는다.
//!
//! 고르기(VS Code 규칙): 파일은 이름(경로 붙은 이름 `폴더/이름` 포함) → 가장 긴 확장자 → 언어 id(확장자로
//! 추정) → 기본 파일, 폴더는 폴더 이름(펼침이면 펼친 이름) → 기본 폴더. 밝은 외관이면 `light` 절을 먼저 본다.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use beamlink_protocol::Json;

/// 내장 테마(SF Symbol 세트)의 id. 설정에 아무것도 없을 때와 같다.
pub const BUILTIN_ID: &str = "";
/// 상태 폴더 아래 저장 폴더 이름.
pub const DIR_NAME: &str = "icon-themes";
/// 저장한 테마 파일 이름.
pub const THEME_FILE: &str = "theme.json";

/// `.vsix` 파일 크기 상한.
pub const MAX_PACKAGE_BYTES: u64 = 64 << 20;
/// 풀린 크기 합 상한.
pub const MAX_UNPACKED_BYTES: u64 = 256 << 20;
/// 패키지 항목 수 상한.
pub const MAX_ENTRIES: usize = 30_000;
/// 테마 JSON·package.json 크기 상한.
pub const MAX_JSON_BYTES: u64 = 8 << 20;
/// 아이콘 한 개 크기 상한.
pub const MAX_ICON_BYTES: u64 = 1 << 20;
/// 테마 하나의 아이콘 수 상한.
pub const MAX_ICONS: usize = 6_000;

const UNZIP: &str = "/usr/bin/unzip";

/// 가져오기가 실패한 까닭(영어 키 — 화면이 번역한다)과 덧붙일 말.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportError {
    pub reason: &'static str,
    pub detail: String,
}

impl ImportError {
    fn new(reason: &'static str, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
        }
    }
}

pub const ERR_NOT_PACKAGE: &str = "This file is not a VS Code extension package (.vsix).";
pub const ERR_TOO_LARGE: &str = "The package is too large.";
pub const ERR_UNSAFE: &str = "The package has unsafe file paths.";
pub const ERR_NO_THEMES: &str = "The package has no file icon themes.";
pub const ERR_NO_ICONS: &str = "No usable icons were found in the theme.";
pub const ERR_SAVE: &str = "Couldn't save the icon theme.";

/// 가져온 테마 하나의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub id: String,
    pub label: String,
    pub icons: usize,
    /// 버린 아이콘 정의 수(글꼴 글리프·없는 파일·형식 밖).
    pub dropped: usize,
}

/// 테마 한 절(기본 또는 `light`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Section {
    file: Option<String>,
    folder: Option<String>,
    folder_expanded: Option<String>,
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    folder_names: HashMap<String, String>,
    folder_names_expanded: HashMap<String, String>,
    language_ids: HashMap<String, String>,
}

const MAP_KEYS: [&str; 5] = [
    "fileExtensions",
    "fileNames",
    "folderNames",
    "folderNamesExpanded",
    "languageIds",
];
const ONE_KEYS: [&str; 3] = ["file", "folder", "folderExpanded"];

fn string_map(json: Option<&Json>) -> HashMap<String, String> {
    match json {
        Some(Json::Object(fields)) => fields
            .iter()
            .filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_string())))
            .collect(),
        _ => HashMap::new(),
    }
}

impl Section {
    fn parse(json: &Json) -> Self {
        let one = |key: &str| json.get(key).and_then(Json::as_str).map(str::to_string);
        Self {
            file: one("file"),
            folder: one("folder"),
            folder_expanded: one("folderExpanded"),
            // 확장자 키는 점 없이 쓰는 것이 규칙이지만 `.d.ts` 처럼 앞에 점을 붙인 테마도 있다 — 떼고 맞춘다.
            file_extensions: string_map(json.get("fileExtensions"))
                .into_iter()
                .map(|(k, v)| (k.trim_start_matches('.').to_string(), v))
                .collect(),
            file_names: string_map(json.get("fileNames")),
            folder_names: string_map(json.get("folderNames")),
            folder_names_expanded: string_map(json.get("folderNamesExpanded")),
            language_ids: string_map(json.get("languageIds")),
        }
    }

    /// 경로 붙은 파일 이름(`.github/workflows/ci.yml` 의 `workflows/ci.yml` 처럼 끝이 맞는 것) 가운데 가장 긴 것.
    fn path_name(&self, rel: &str) -> Option<&str> {
        self.file_names
            .iter()
            .filter(|(k, _)| {
                k.contains('/') && (rel == k.as_str() || rel.ends_with(&format!("/{k}")))
            })
            .max_by_key(|(k, _)| k.len())
            .map(|(_, v)| v.as_str())
    }
}

/*
 * 파일 아이콘 고르기 — 절(light·기본) 순서
 *
 * 변경 전 정책 - 절마다 이름 → 경로 이름 → 가장 긴 확장자 → 언어 를 다 본 뒤 다음 절로 갔다. 밝은 외관이면 light 절의
 *   짧은 확장자(`ts`)가 기본 절의 긴 확장자(`d.ts`)를 이겼다.
 * 변경 후 정책 - 단계마다 절을 번갈아 본다: 이름(light → 기본) → 경로 이름 → 확장자는 긴 것부터 하나씩(light →
 *   기본) → 언어. 더 구체적인 연결이 외관 절보다 앞선다.
 * 변경 이유 - VS Code 테마에서 `a.d.ts` 는 밝은 외관에서도 `.d.ts` 아이콘이다.
 * 영향 범위 - 가져온 테마의 밝은 외관 파일 아이콘. 어두운 외관·폴더는 같다.
 */
fn file_specific<'a>(sections: &[&'a Section], name: &str, rel_path: &str) -> Option<&'a str> {
    let lower = name.to_lowercase();
    let rel = rel_path.to_lowercase();
    if let Some(def) = sections.iter().find_map(|s| s.file_names.get(&lower)) {
        return Some(def);
    }
    if let Some(def) = sections.iter().find_map(|s| s.path_name(&rel)) {
        return Some(def);
    }
    // 가장 긴 확장자부터(`a.test.ts` → `test.ts` → `ts`).
    for (i, _) in lower.match_indices('.') {
        let ext = &lower[i + 1..];
        if let Some(def) = sections.iter().find_map(|s| s.file_extensions.get(ext)) {
            return Some(def);
        }
    }
    let language = language_of(&lower)?;
    sections
        .iter()
        .find_map(|s| s.language_ids.get(language))
        .map(String::as_str)
}

impl Section {
    /*
     * 폴더 이름 연결
     *
     * 변경 전 정책 - 접힌 폴더는 folderNames[이름], 펼친 폴더는 folderNamesExpanded[이름]만 봤다. 경로 붙은 키
     *   (`github/workflows`)는 맞는 일이 없었다.
     * 변경 후 정책 - 펼친 폴더는 folderNamesExpanded 를 먼저 보고 없으면 folderNames(펼친 판이 없는 테마도 이름
     *   아이콘 유지). 이름은 대소문자 무시. 이름이 안 맞으면 `/` 가 든 키 가운데 상대 경로가 그 키이거나 `/키` 로
     *   끝나는 것(조각 단위로 정확히 — `.github/workflows` 는 `github/workflows` 가 아님) 중 가장 긴 것.
     * 변경 이유 - 펼치면 이름 아이콘이 기본 폴더 아이콘으로 바뀌었고, 경로 붙은 폴더 이름을 쓰는 테마가 안 맞았다.
     * 영향 범위 - 가져온 아이콘 테마를 고른 때의 파일 트리 폴더 아이콘. 내장 SF Symbol 테마는 영향 없음.
     */
    fn folder_specific(&self, name: &str, rel_path: &str, expanded: bool) -> Option<&str> {
        let lower = name.to_lowercase();
        let rel = rel_path.trim_end_matches('/').to_lowercase();
        fn named<'a>(map: &'a HashMap<String, String>, lower: &str, rel: &str) -> Option<&'a str> {
            if let Some(def) = map.get(lower) {
                return Some(def.as_str());
            }
            map.iter()
                .filter(|(k, _)| {
                    k.contains('/') && (rel == k.as_str() || rel.ends_with(&format!("/{k}")))
                })
                .max_by_key(|(k, _)| k.len())
                .map(|(_, v)| v.as_str())
        }
        if expanded && let Some(def) = named(&self.folder_names_expanded, &lower, &rel) {
            return Some(def);
        }
        named(&self.folder_names, &lower, &rel)
    }
}

/// 확장자·이름 → VS Code 언어 id(흔한 것만 — 테마가 언어로만 연결한 아이콘용).
fn language_of(lower_name: &str) -> Option<&'static str> {
    match lower_name {
        "dockerfile" => return Some("dockerfile"),
        "makefile" | "gnumakefile" => return Some("makefile"),
        _ => {}
    }
    let ext = lower_name.rsplit_once('.')?.1;
    Some(match ext {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" => "python",
        "rs" => "rust",
        "go" => "go",
        "rb" => "ruby",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "m" => "objective-c",
        "cs" => "csharp",
        "json" => "json",
        "jsonc" => "jsonc",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" | "plist" => "xml",
        "sh" | "bash" | "zsh" => "shellscript",
        "sql" => "sql",
        "php" => "php",
        "lua" => "lua",
        "vue" => "vue",
        "txt" => "plaintext",
        _ => return None,
    })
}

/// 불러온 테마(아이콘 파일은 저장 폴더 안 실제 경로).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconTheme {
    pub id: String,
    pub label: String,
    icons: HashMap<String, PathBuf>,
    dark: Section,
    light: Option<Section>,
}

impl IconTheme {
    /// 그 항목의 아이콘 파일. 없으면 None(화면은 SF Symbol 로 그린다).
    pub fn icon(
        &self,
        name: &str,
        rel_path: &str,
        is_dir: bool,
        expanded: bool,
        light: bool,
    ) -> Option<&Path> {
        let sections: Vec<&Section> = match (&self.light, light) {
            (Some(l), true) => vec![l, &self.dark],
            _ => vec![&self.dark],
        };
        let specific = if is_dir {
            sections
                .iter()
                .find_map(|s| s.folder_specific(name, rel_path, expanded))
        } else {
            file_specific(&sections, name, rel_path)
        };
        let fallback = || {
            sections.iter().find_map(|s| {
                if !is_dir {
                    s.file.as_deref()
                } else if expanded {
                    s.folder_expanded.as_deref().or(s.folder.as_deref())
                } else {
                    s.folder.as_deref()
                }
            })
        };
        let def = specific.or_else(fallback)?;
        self.icons.get(def).map(PathBuf::as_path)
    }
}

/// JSON 주석(`//`·`/* */`)과 끝 쉼표를 뺀다(문자열 안은 그대로). VS Code 테마 파일은 JSONC 가 흔하다.
pub fn strip_jsonc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut in_string) = (0, false);
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match (c, chars.get(i + 1)) {
            ('"', _) => {
                in_string = true;
                out.push(c);
                i += 1;
            }
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            (',', _) => {
                // 다음 의미 있는 글자가 닫는 괄호면 끝 쉼표.
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if !matches!(chars.get(j), Some('}' | ']')) {
                    out.push(c);
                }
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn read_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    std::fs::read(path).ok()
}

/// `base` 기준 상대 경로를 풀어 실제 경로가 `inside`(실제 경로) 안 일반 파일일 때만.
fn contained(base: &Path, rel: &str, inside: &Path) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || Path::new(rel).is_absolute() {
        return None;
    }
    let real = base.join(rel).canonicalize().ok()?;
    (real.starts_with(inside) && real.is_file()).then_some(real)
}

fn parse_json_file(path: &Path) -> Option<Json> {
    let bytes = read_limited(path, MAX_JSON_BYTES)?;
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    beamlink_protocol::parse_json(strip_jsonc(text).as_bytes()).ok()
}

/*
 * 테마 이름 번역 키
 *
 * 변경 전 정책 - `contributes.iconThemes[].label` 을 그대로 썼다. VS Code 패키지가 흔히 쓰는 `%키%` 꼴이면 설정의
 *   테마 목록에 `%키%` 가 그대로 보였다.
 * 변경 후 정책 - 라벨 전체가 `%키%` 꼴이면 패키지의 `package.nls.json` 에서 그 키 값(문자열 또는 `{message}`)을
 *   쓴다. 표가 없거나 키가 없으면 원래 글 그대로.
 * 변경 이유 - 가져온 테마를 이름으로 고를 수 있게.
 * 영향 범위 - 새로 가져오는 테마의 저장 라벨(이미 가져온 테마는 다시 가져오면 바뀐다).
 */
pub fn localized(label: &str, nls: Option<&Json>) -> String {
    let key = label
        .strip_prefix('%')
        .and_then(|rest| rest.strip_suffix('%'))
        .filter(|key| !key.is_empty());
    let found = key.and_then(|key| match nls?.get(key)? {
        Json::String(text) => Some(text.clone()),
        other => other
            .get("message")
            .and_then(Json::as_str)
            .map(str::to_string),
    });
    found.unwrap_or_else(|| label.to_string())
}

/*
 * SVG 아이콘 내용 검사
 *
 * 변경 전 정책 - 확장자가 .svg 이고 UTF-8 이며 바깥 자원을 가리키지 않으면 받았다(내용이 HTML 이어도).
 * 변경 후 정책 - 주석·XML 머리·DOCTYPE 을 건너뛴 첫 요소가 `<svg` 여야 한다. 아니면 버리고 센다(버린 아이콘을
 *   가리키는 연결도 빠져 기본 파일 아이콘으로 간다).
 * 변경 이유 - SVG 가 아닌 파일이 아이콘으로 저장돼 트리에 빈 아이콘이 보였다.
 * 영향 범위 - .vsix 가져오기의 SVG 아이콘만.
 */
pub fn looks_like_svg(text: &str) -> bool {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = after[end + 2..].trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = after[end + 3..].trim_start();
        } else if rest
            .get(..9)
            .is_some_and(|head| head.eq_ignore_ascii_case("<!doctype"))
        {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    rest.get(..4)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("<svg"))
        && rest[4..].starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/')
}

/// SVG 가 바깥 자원(파일·주소)을 가리키지 않는가 — 같은 문서 안(`#…`)·`data:` 만 허용.
pub fn svg_is_self_contained(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    for marker in ["href=\"", "href='"] {
        for (at, _) in lower.match_indices(marker) {
            let value = lower[at + marker.len()..].trim_start();
            if !(value.starts_with('#') || value.starts_with("data:")) {
                return false;
            }
        }
    }
    !lower.contains("url(http") && !lower.contains("url(file") && !lower.contains("@import")
}

/// 테마 JSON 을 우리 형식으로 다시 쓴다: 쓸 수 있는 아이콘만 `out/icons/i<N>.ext` 로 복사하고, 버린 정의를
/// 가리키는 연결은 뺀다. 돌려주는 것은 (다시 쓴 테마, 아이콘 수, 버린 정의 수).
fn compile(
    theme: &Json,
    theme_dir: &Path,
    inside: &Path,
    out: &Path,
) -> Result<(Json, usize, usize), ImportError> {
    let Some(Json::Object(defs)) = theme.get("iconDefinitions") else {
        return Err(ImportError::new(ERR_NO_ICONS, "iconDefinitions"));
    };
    let icons_dir = out.join("icons");
    std::fs::create_dir_all(&icons_dir).map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
    let mut copied: HashMap<PathBuf, String> = HashMap::new();
    let mut kept: Vec<(String, Json)> = Vec::new();
    let mut dropped = 0;
    for (name, def) in defs {
        let source = def
            .get("iconPath")
            .and_then(Json::as_str)
            .and_then(|rel| contained(theme_dir, rel, inside));
        let Some(source) = source else {
            dropped += 1;
            continue;
        };
        let file = if let Some(file) = copied.get(&source) {
            file.clone()
        } else {
            let ext = source
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let usable = matches!(ext.as_str(), "svg" | "png") && copied.len() < MAX_ICONS;
            let bytes = usable
                .then(|| read_limited(&source, MAX_ICON_BYTES))
                .flatten()
                .filter(|b| match ext.as_str() {
                    "svg" => std::str::from_utf8(b)
                        .is_ok_and(|text| looks_like_svg(text) && svg_is_self_contained(text)),
                    _ => b.starts_with(b"\x89PNG\r\n\x1a\n"),
                });
            let Some(bytes) = bytes else {
                dropped += 1;
                continue;
            };
            let file = format!("i{}.{ext}", copied.len());
            std::fs::write(icons_dir.join(&file), bytes)
                .map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
            copied.insert(source, file.clone());
            file
        };
        kept.push((
            name.clone(),
            Json::Object(vec![(
                "iconPath".into(),
                Json::String(format!("icons/{file}")),
            )]),
        ));
    }
    if kept.is_empty() {
        return Err(ImportError::new(ERR_NO_ICONS, String::new()));
    }
    let known: std::collections::HashSet<&str> = kept.iter().map(|(k, _)| k.as_str()).collect();
    let section = |json: &Json| -> Json {
        let mut fields: Vec<(String, Json)> = Vec::new();
        for key in ONE_KEYS {
            if let Some(def) = json.get(key).and_then(Json::as_str)
                && known.contains(def)
            {
                fields.push((key.into(), Json::String(def.into())));
            }
        }
        for key in MAP_KEYS {
            if let Some(Json::Object(map)) = json.get(key) {
                let map: Vec<(String, Json)> = map
                    .iter()
                    .filter(|(_, v)| v.as_str().is_some_and(|d| known.contains(d)))
                    .cloned()
                    .collect();
                fields.push((key.into(), Json::Object(map)));
            }
        }
        Json::Object(fields)
    };
    let mut rewritten = match section(theme) {
        Json::Object(fields) => fields,
        _ => Vec::new(),
    };
    if let Some(light) = theme.get("light") {
        rewritten.push(("light".into(), section(light)));
    }
    rewritten.push(("iconDefinitions".into(), Json::Object(kept)));
    Ok((Json::Object(rewritten), copied.len(), dropped))
}

/// 저장 폴더 이름으로 쓸 id(글자·숫자·`.`·`-`·`_` 만, 점으로 시작하지 않게).
pub fn sanitize_id(raw: &str) -> String {
    let mut id: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(100)
        .collect();
    while id.starts_with('.') {
        id.remove(0);
    }
    if id.is_empty() { "theme".into() } else { id }
}

/// 저장 폴더 안 테마 폴더 경로(id 가 이상하면 None).
fn theme_dir(store: &Path, id: &str) -> Option<PathBuf> {
    (!id.is_empty() && sanitize_id(id) == id).then(|| store.join(id))
}

/// 패키지 목록 검사: 항목 수·풀린 크기 상한, 절대 경로·`..` 조각 금지.
fn inspect(vsix: &Path) -> Result<(), ImportError> {
    let list = Command::new(UNZIP)
        .arg("-Z1")
        .arg(vsix)
        .output()
        .map_err(|e| ImportError::new(ERR_NOT_PACKAGE, e.to_string()))?;
    if !list.status.success() {
        return Err(ImportError::new(ERR_NOT_PACKAGE, String::new()));
    }
    let names = String::from_utf8_lossy(&list.stdout);
    let mut count = 0;
    for name in names.lines() {
        count += 1;
        let unsafe_path = name.starts_with('/')
            || name.contains('\\')
            || Path::new(name)
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir));
        if unsafe_path {
            return Err(ImportError::new(ERR_UNSAFE, name.to_string()));
        }
    }
    if count > MAX_ENTRIES {
        return Err(ImportError::new(ERR_TOO_LARGE, format!("{count} entries")));
    }
    let totals = Command::new(UNZIP)
        .arg("-Zt")
        .arg(vsix)
        .output()
        .map_err(|e| ImportError::new(ERR_NOT_PACKAGE, e.to_string()))?;
    let line = String::from_utf8_lossy(&totals.stdout).to_string();
    let unpacked = parse_unpacked_total(&line)
        .ok_or_else(|| ImportError::new(ERR_NOT_PACKAGE, line.trim().to_string()))?;
    if unpacked > MAX_UNPACKED_BYTES {
        return Err(ImportError::new(ERR_TOO_LARGE, format!("{unpacked} bytes")));
    }
    Ok(())
}

/// `unzip -Zt` 줄(`4 files, 10 bytes uncompressed, …`)에서 풀린 크기.
pub fn parse_unpacked_total(line: &str) -> Option<u64> {
    let before = line.split(" bytes uncompressed").next()?;
    before.rsplit(' ').next()?.trim().parse().ok()
}

/// 폴더 안 일반 파일 크기 합(링크는 따라가지 않는다).
fn tree_size(dir: &Path) -> u64 {
    let Ok(items) = std::fs::read_dir(dir) else {
        return 0;
    };
    items
        .flatten()
        .map(|item| match item.path().symlink_metadata() {
            Ok(m) if m.is_dir() => tree_size(&item.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}

/// 임시 폴더 하나(끝나면 지운다 — 우리가 만든 것만).
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(store: &Path, tag: &str) -> Result<Scratch, ImportError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = store.join(format!(".{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&path).map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
    Ok(Scratch(path))
}

/*
 * VS Code 아이콘 테마 가져오기
 *
 * 변경 전 정책 - 파일 트리 아이콘은 SF Symbol 종류별 고정이었다.
 * 변경 후 정책 - 사용자가 고른 `.vsix` 의 파일 아이콘 테마를 모두 검사해 상태 폴더 `icon-themes/<id>/` 에
 *   우리 형식으로 저장한다(같은 id 가 있으면 새 것으로 바꾼다). 크기·항목 수 상한을 넘거나 경로가 위험하면
 *   패키지 전체를 거절하고, 쓸 수 없는 아이콘은 버리고 센다. 확장 코드는 실행하지 않는다.
 * 변경 이유 - 사용자가 가진 VS Code 테마를 쓰게 한다.
 * 영향 범위 - 상태 폴더의 `icon-themes/` 만 쓴다. 고른 테마는 설정 `workspace.filesIconTheme`.
 */
pub fn import_vsix(vsix: &Path, store: &Path) -> Result<Vec<Imported>, ImportError> {
    let meta = vsix
        .metadata()
        .map_err(|e| ImportError::new(ERR_NOT_PACKAGE, e.to_string()))?;
    if !meta.is_file() {
        return Err(ImportError::new(ERR_NOT_PACKAGE, String::new()));
    }
    if meta.len() > MAX_PACKAGE_BYTES {
        return Err(ImportError::new(
            ERR_TOO_LARGE,
            format!("{} bytes", meta.len()),
        ));
    }
    inspect(vsix)?;
    std::fs::create_dir_all(store).map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
    let work = scratch(store, "import")?;
    let unpack = work.0.join("pkg");
    let status = Command::new(UNZIP)
        .arg("-qq")
        .arg("-o")
        .arg(vsix)
        .arg("extension/*")
        .arg("-d")
        .arg(&unpack)
        .status()
        .map_err(|e| ImportError::new(ERR_NOT_PACKAGE, e.to_string()))?;
    if !status.success() {
        return Err(ImportError::new(ERR_NOT_PACKAGE, format!("unzip {status}")));
    }
    let extension = unpack
        .join("extension")
        .canonicalize()
        .map_err(|_| ImportError::new(ERR_NOT_PACKAGE, "extension/"))?;
    if tree_size(&extension) > MAX_UNPACKED_BYTES {
        return Err(ImportError::new(ERR_TOO_LARGE, String::new()));
    }
    let manifest = contained(&extension, "package.json", &extension)
        .and_then(|p| parse_json_file(&p))
        .ok_or_else(|| ImportError::new(ERR_NOT_PACKAGE, "package.json"))?;
    let publisher = manifest
        .get("publisher")
        .and_then(Json::as_str)
        .unwrap_or("");
    let package = manifest.get("name").and_then(Json::as_str).unwrap_or("");
    let Some(Json::Array(themes)) = manifest
        .get("contributes")
        .and_then(|c| c.get("iconThemes"))
    else {
        return Err(ImportError::new(ERR_NO_THEMES, String::new()));
    };
    // 번역 표(`%키%` 라벨용). 없으면 키 그대로 둔다.
    let nls =
        contained(&extension, "package.nls.json", &extension).and_then(|p| parse_json_file(&p));
    let mut done = Vec::new();
    let mut last_error = ImportError::new(ERR_NO_THEMES, String::new());
    for entry in themes {
        let theme_id = entry.get("id").and_then(Json::as_str).unwrap_or("theme");
        let label = entry
            .get("label")
            .and_then(Json::as_str)
            .map(|l| localized(l, nls.as_ref()))
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| theme_id.to_string())
            .chars()
            .take(80)
            .collect::<String>();
        let Some(path) = entry
            .get("path")
            .and_then(Json::as_str)
            .and_then(|p| contained(&extension, p, &extension))
        else {
            continue;
        };
        let Some(theme) = parse_json_file(&path) else {
            last_error = ImportError::new(ERR_NO_ICONS, label.clone());
            continue;
        };
        let id = sanitize_id(&format!("{publisher}.{package}.{theme_id}"));
        let stage = scratch(store, "stage")?;
        let theme_folder = path.parent().unwrap_or(&extension).to_path_buf();
        let (rewritten, icons, dropped) = match compile(&theme, &theme_folder, &extension, &stage.0)
        {
            Ok(result) => result,
            Err(e) => {
                last_error = e;
                continue;
            }
        };
        let saved = Json::Object(vec![
            ("id".into(), Json::String(id.clone())),
            ("label".into(), Json::String(label.clone())),
            ("theme".into(), rewritten),
        ]);
        std::fs::write(stage.0.join(THEME_FILE), saved.to_compact_string())
            .map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
        install(store, &id, &stage.0)?;
        done.push(Imported {
            id,
            label,
            icons,
            dropped,
        });
    }
    if done.is_empty() {
        return Err(last_error);
    }
    Ok(done)
}

/// 다 만든 임시 폴더를 `store/<id>` 로 끼운다(있던 것은 치운 뒤 지운다 — 우리가 만든 테마 폴더).
fn install(store: &Path, id: &str, staged: &Path) -> Result<(), ImportError> {
    let target = theme_dir(store, id).ok_or_else(|| ImportError::new(ERR_SAVE, id.to_string()))?;
    let old = if target.exists() {
        let aside = scratch(store, "old")?;
        let parked = aside.0.join("theme");
        std::fs::rename(&target, &parked).map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
        Some(aside)
    } else {
        None
    };
    std::fs::rename(staged, &target).map_err(|e| ImportError::new(ERR_SAVE, e.to_string()))?;
    drop(old);
    Ok(())
}

/// 저장한 테마 목록(id, 이름) — 이름순.
pub fn list_saved(store: &Path) -> Vec<(String, String)> {
    let Ok(items) = std::fs::read_dir(store) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = items
        .flatten()
        .filter_map(|item| {
            let id = item.file_name().to_string_lossy().into_owned();
            let dir = theme_dir(store, &id)?;
            let json = parse_json_file(&dir.join(THEME_FILE))?;
            let label = json
                .get("label")
                .and_then(Json::as_str)
                .unwrap_or(&id)
                .to_string();
            Some((id, label))
        })
        .collect();
    out.sort_by(|a, b| beamlink_git::files::natural(&a.1, &b.1));
    out
}

/// 저장한 테마 하나를 불러온다. 아이콘 파일은 테마 폴더 안 실제 일반 파일만 쓴다.
pub fn load(store: &Path, id: &str) -> Option<IconTheme> {
    let dir = theme_dir(store, id)?.canonicalize().ok()?;
    let saved = parse_json_file(&dir.join(THEME_FILE))?;
    let theme = saved.get("theme")?;
    let Some(Json::Object(defs)) = theme.get("iconDefinitions") else {
        return None;
    };
    let icons: HashMap<String, PathBuf> = defs
        .iter()
        .filter_map(|(name, def)| {
            let rel = def.get("iconPath").and_then(Json::as_str)?;
            Some((name.clone(), contained(&dir, rel, &dir)?))
        })
        .collect();
    if icons.is_empty() {
        return None;
    }
    Some(IconTheme {
        id: id.to_string(),
        label: saved
            .get("label")
            .and_then(Json::as_str)
            .unwrap_or(id)
            .to_string(),
        icons,
        dark: Section::parse(theme),
        light: theme.get("light").map(Section::parse),
    })
}

/// 저장한 테마를 지운다(저장 폴더 안 그 id 폴더만).
pub fn remove(store: &Path, id: &str) -> std::io::Result<()> {
    let Some(dir) = theme_dir(store, id) else {
        return Err(std::io::Error::other("bad theme id"));
    };
    std::fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("bl-icons-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>";

    /// 시험용 패키지 폴더(`extension/…`)를 만들고 시스템 zip 으로 묶는다. zip 이 없으면 None.
    fn package(base: &Path, theme: &str, extra: &[(&str, &str)]) -> Option<PathBuf> {
        let ext = base.join("src/extension");
        std::fs::create_dir_all(ext.join("icons")).unwrap();
        std::fs::create_dir_all(ext.join("themes")).unwrap();
        std::fs::write(
            ext.join("package.json"),
            r#"{"publisher":"Acme","name":"Nice Icons","contributes":{"iconThemes":[
              {"id":"nice","label":"Nice Icons","path":"./themes/nice.json"},
              {"id":"evil","label":"Evil","path":"../../outside.json"}]}}"#,
        )
        .unwrap();
        std::fs::write(ext.join("themes/nice.json"), theme).unwrap();
        for (name, body) in extra {
            std::fs::write(ext.join(name), body).unwrap();
        }
        let out = base.join("nice.vsix");
        let ok = Command::new("/usr/bin/zip")
            .current_dir(base.join("src"))
            .args(["-qry"])
            .arg(&out)
            .arg("extension")
            .status()
            .ok()?
            .success();
        ok.then_some(out)
    }

    const THEME: &str = r#"{
      // 주석과 끝 쉼표가 있는 테마
      "iconDefinitions": {
        "_file": {"iconPath": "../icons/file.svg"},
        "_folder": {"iconPath": "../icons/folder.svg"},
        "_folder_open": {"iconPath": "../icons/folder-open.png"},
        "_rust": {"iconPath": "../icons/rust.svg"},
        "_test_ts": {"iconPath": "../icons/test.svg"},
        "_ts": {"iconPath": "../icons/ts.svg"},
        "_docker": {"iconPath": "../icons/docker.svg"},
        "_src": {"iconPath": "../icons/src.svg"},
        "_wf": {"iconPath": "../icons/wf.svg"},
        "_glyph": {"fontCharacter": "\\E001"},
        "_escape": {"iconPath": "../../../etc/hosts"},
        "_remote": {"iconPath": "../icons/remote.svg"},
        "_light_file": {"iconPath": "../icons/light.svg"},
      },
      "file": "_file",
      "folder": "_folder",
      "folderExpanded": "_folder_open",
      "fileExtensions": {"RS": "_rust", "test.ts": "_test_ts", "ts": "_ts", "x": "_glyph"},
      "fileNames": {"workflows/ci.yml": "_wf"},
      "languageIds": {"dockerfile": "_docker"},
      "folderNames": {"src": "_src"},
      "light": {"file": "_light_file"},
    }"#;

    fn icons(png: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut out: Vec<(String, Vec<u8>)> = [
            "file", "folder", "rust", "test", "ts", "docker", "src", "wf", "light",
        ]
        .iter()
        .map(|n| (format!("icons/{n}.svg"), SVG.as_bytes().to_vec()))
        .collect();
        out.push(("icons/folder-open.png".into(), png.to_vec()));
        out.push((
            "icons/remote.svg".into(),
            br#"<svg><image href="https://example.com/x.png"/></svg>"#.to_vec(),
        ));
        out
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_are_removed_outside_strings() {
        let text = "{\"a\": \"//not\", /* c */ \"b\": [1, 2,], // x\n \"c\": \"a,}\",}";
        let parsed = beamlink_protocol::parse_json(strip_jsonc(text).as_bytes()).unwrap();
        assert_eq!(parsed.get("a").and_then(Json::as_str), Some("//not"));
        assert_eq!(parsed.get("c").and_then(Json::as_str), Some("a,}"));
        assert_eq!(
            parse_unpacked_total("4 files, 10 bytes uncompressed, 9 bytes compressed"),
            Some(10)
        );
        assert_eq!(parse_unpacked_total("garbage"), None);
        assert_eq!(sanitize_id("..Acme.Nice Icons/x"), "acme.nice-icons-x");
        assert!(svg_is_self_contained("<svg><use href=\"#a\"/></svg>"));
        assert!(!svg_is_self_contained(
            "<svg><image xlink:href='file:///etc/x'/></svg>"
        ));
    }

    #[test]
    fn import_validates_maps_and_resolves_like_vs_code() {
        let temp = Temp::new("import");
        let png = b"\x89PNG\r\n\x1a\nrest";
        let files: Vec<(String, Vec<u8>)> = icons(png);
        let ext = temp.0.join("src/extension");
        std::fs::create_dir_all(ext.join("icons")).unwrap();
        for (name, body) in &files {
            std::fs::write(ext.join(name), body).unwrap();
        }
        std::fs::write(temp.0.join("outside.json"), "{}").unwrap();
        let Some(vsix) = package(&temp.0, THEME, &[]) else {
            eprintln!("zip 이 없어 건너뜀");
            return;
        };
        let store = temp.0.join("state").join(DIR_NAME);
        let imported = import_vsix(&vsix, &store).unwrap();
        assert_eq!(imported.len(), 1, "바깥 경로 테마는 건너뛴다");
        let first = &imported[0];
        assert_eq!(first.id, "acme.nice-icons.nice");
        assert_eq!(first.label, "Nice Icons");
        assert_eq!(first.icons, 10);
        assert_eq!(first.dropped, 3, "글리프·바깥 경로·바깥 자원 SVG");
        // 임시 폴더는 남지 않는다.
        let leftovers: Vec<String> = std::fs::read_dir(&store)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, ["acme.nice-icons.nice"]);
        assert_eq!(
            list_saved(&store),
            [("acme.nice-icons.nice".to_string(), "Nice Icons".to_string())]
        );

        let theme = load(&store, &first.id).unwrap();
        assert!(
            theme
                .icon("main.rs", "src/main.rs", false, false, false)
                .is_some()
        );
        let open = theme.icon("open", "open", true, true, false).unwrap();
        assert_eq!(
            std::fs::read(open).unwrap(),
            png,
            "펼친 폴더는 folderExpanded(PNG)"
        );
        let file = theme
            .icon("x.unknown", "x.unknown", false, false, false)
            .unwrap()
            .to_path_buf();
        let test_ts = theme
            .icon("a.test.ts", "a.test.ts", false, false, false)
            .unwrap()
            .to_path_buf();
        let ts = theme
            .icon("a.ts", "a.ts", false, false, false)
            .unwrap()
            .to_path_buf();
        assert_ne!(test_ts, ts, "가장 긴 확장자가 먼저");
        assert_ne!(ts, file);
        assert_eq!(
            theme.icon("Main.RS", "Main.RS", false, false, false),
            theme.icon("a.rs", "a.rs", false, false, false)
        );
        assert_ne!(
            theme
                .icon("Dockerfile", "Dockerfile", false, false, false)
                .unwrap(),
            file,
            "언어 id"
        );
        assert_ne!(
            theme
                .icon("ci.yml", ".github/workflows/ci.yml", false, false, false)
                .unwrap(),
            file,
            "경로 붙은 이름"
        );
        assert_eq!(
            theme.icon("ci.yml", "ci.yml", false, false, false).unwrap(),
            file
        );
        assert_eq!(
            theme.icon("g.x", "g.x", false, false, false).unwrap(),
            file,
            "버린 글리프 연결"
        );
        assert_ne!(
            theme.icon("src", "src", true, false, false),
            theme.icon("lib", "lib", true, false, false)
        );
        let light = theme
            .icon("x.unknown", "x.unknown", false, false, true)
            .unwrap();
        assert_ne!(light, file, "밝은 외관은 light 절 먼저");
        assert_eq!(
            theme.icon("a.ts", "a.ts", false, false, true).unwrap(),
            ts,
            "light 절에 없으면 기본 절"
        );
        for path in theme.icons.values() {
            assert!(path.starts_with(store.canonicalize().unwrap()));
        }

        // 다시 가져오면 같은 자리를 바꾼다.
        assert_eq!(import_vsix(&vsix, &store).unwrap().len(), 1);
        assert_eq!(list_saved(&store).len(), 1);
        remove(&store, &first.id).unwrap();
        assert!(list_saved(&store).is_empty());
        assert!(remove(&store, "../x").is_err());
        assert!(load(&store, "../state").is_none());
    }

    #[test]
    fn bad_packages_are_refused() {
        let temp = Temp::new("bad");
        let store = temp.0.join(DIR_NAME);
        let not_zip = temp.0.join("x.vsix");
        std::fs::write(&not_zip, "hello").unwrap();
        assert_eq!(
            import_vsix(&not_zip, &store).unwrap_err().reason,
            ERR_NOT_PACKAGE
        );
        assert_eq!(
            import_vsix(&temp.0.join("missing.vsix"), &store)
                .unwrap_err()
                .reason,
            ERR_NOT_PACKAGE
        );
        // 아이콘이 하나도 쓸 수 없는 테마.
        let theme = r#"{"iconDefinitions":{"a":{"fontCharacter":"x"}},"file":"a"}"#;
        let Some(vsix) = package(&temp.0, theme, &[]) else {
            return;
        };
        assert_eq!(import_vsix(&vsix, &store).unwrap_err().reason, ERR_NO_ICONS);
        assert!(list_saved(&store).is_empty());
        // `..` 조각이 든 항목이 있으면 패키지 전체를 거절한다.
        let evil = temp.0.join("evil");
        std::fs::create_dir_all(evil.join("a")).unwrap();
        std::fs::write(temp.0.join("escape.txt"), "x").unwrap();
        let zipped = temp.0.join("evil.vsix");
        let ok = Command::new("/usr/bin/zip")
            .current_dir(evil.join("a"))
            .arg("-q")
            .arg(&zipped)
            .arg("../../escape.txt")
            .status()
            .is_ok_and(|s| s.success());
        // zip 이 `..` 조각을 그대로 담았을 때만 검사한다(떼어 냈으면 의미가 없다).
        let listed = Command::new(UNZIP)
            .arg("-Z1")
            .arg(&zipped)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("../"))
            .unwrap_or(false);
        if ok && listed {
            assert_eq!(import_vsix(&zipped, &store).unwrap_err().reason, ERR_UNSAFE);
        }
    }

    // ── 아이콘 테마 가져오기 시험 ──
    //
    // 시스템 unzip 으로 풀고 상태 폴더에 저장한 뒤 고른다 — 같은 패키지 → 같은 아이콘 고르기를 본다. 아이콘마다
    // 색이 달라 고른 파일 내용으로 어느 정의인지 가린다.

    /// `files` 를 `src/` 아래에 쓰고 그 안을 통째로 zip 으로 묶는다. zip 이 없으면 None.
    fn zip_package(base: &Path, files: &[(&str, &[u8])]) -> Option<PathBuf> {
        let src = base.join("src");
        for (rel, body) in files {
            let path = src.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let out = base.join("pack.vsix");
        Command::new("/usr/bin/zip")
            .current_dir(&src)
            .args(["-qry"])
            .arg(&out)
            .arg(".")
            .status()
            .ok()?
            .success()
            .then_some(out)
    }

    fn colored(color: &str) -> Vec<u8> {
        format!("<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect fill=\"{color}\" width=\"16\" height=\"16\"/></svg>")
            .into_bytes()
    }

    /// 고른 아이콘의 채움 색(어느 정의인지). PNG 면 "png", 없으면 None.
    fn pick(
        theme: &IconTheme,
        rel: &str,
        is_dir: bool,
        expanded: bool,
        light: bool,
    ) -> Option<String> {
        let name = rel.trim_end_matches('/').rsplit('/').next().unwrap_or(rel);
        let path = theme.icon(name, rel.trim_end_matches('/'), is_dir, expanded, light)?;
        let bytes = std::fs::read(path).unwrap();
        if bytes.starts_with(b"\x89PNG") {
            return Some("png".into());
        }
        let text = String::from_utf8(bytes).unwrap();
        let at = text.find("fill=\"").unwrap() + 6;
        Some(text[at..at + 4].to_string())
    }

    const PKG: &str = r#"{"name":"demo-icons","publisher":"Someone","version":"1.2.3","displayName":"%name%",
      "contributes":{"iconThemes":[{"id":"demo","label":"%label%","path":"./themes/demo.json"}]}}"#;

    /// JSONC·번역 라벨·상대 경로·대소문자가 다른 파일 이름·밝은 외관 층이 든 패키지. 저장 폴더 id 는
    /// `someone.demo-icons.demo`. 없는 파일을 가리킨 정의는 `dropped`(1)로 센다 — 없는 정의를 가리키는 연결은 조용히 빠진다.
    #[test]
    fn ref_package_resolves_like_vs_code() {
        let temp = Temp::new("ref-demo");
        let theme_json = r#"{
          // comments and trailing commas are allowed
          "iconDefinitions": {
            "file": { "iconPath": "../icons/File.svg" },
            "folder": { "iconPath": "../icons/folder.svg" },
            "folder-open": { "iconPath": "../icons/folder-open.svg" },
            "folder-build": { "iconPath": "../icons/build.svg" },
            "ts": { "iconPath": "../icons/ts.svg" },
            "dts": { "iconPath": "../icons/dts.svg" },
            "png-icon": { "iconPath": "../icons/p.png" },
            "light-ts": { "iconPath": "../icons/ts-light.svg" },
            "missing": { "iconPath": "../icons/nope.svg" },
          },
          "file": "file",
          "folder": "folder",
          "folderExpanded": "folder-open",
          "folderNames": { "Build": "folder-build", "github/workflows": "folder-build" },
          "fileExtensions": { "ts": "ts", ".d.ts": "dts", "png": "png-icon", "x": "missing", "y": "undefined-def" },
          "fileNames": { "README.md": "ts" },
          "light": { "fileExtensions": { "ts": "light-ts" } },
        }"#;
        let png: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        let icons: Vec<(String, Vec<u8>)> = [
            ("file", "#111"),
            ("folder", "#222"),
            ("folder-open", "#333"),
            ("build", "#444"),
            ("ts", "#555"),
            ("dts", "#666"),
            ("ts-light", "#777"),
        ]
        .iter()
        .map(|(n, c)| (format!("extension/icons/{n}.svg"), colored(c)))
        .collect();
        let mut files: Vec<(&str, &[u8])> = vec![
            (
                "extension.vsixmanifest",
                b"<Assets><Asset Type=\"Microsoft.VisualStudio.Code.Manifest\" Path=\"extension/package.json\" /></Assets>",
            ),
            ("extension/package.json", PKG.as_bytes()),
            (
                "extension/package.nls.json",
                br#"{"name":"Demo Icons","label":{"message":"Demo Dark"}}"#,
            ),
            ("extension/themes/demo.json", theme_json.as_bytes()),
            ("extension/icons/p.png", png),
        ];
        files.extend(icons.iter().map(|(n, b)| (n.as_str(), b.as_slice())));
        let Some(vsix) = zip_package(&temp.0, &files) else {
            eprintln!("zip 이 없어 건너뜀");
            return;
        };
        let store = temp.0.join(DIR_NAME);
        let imported = import_vsix(&vsix, &store).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].label, "Demo Dark", "nls 라벨");
        assert_eq!(imported[0].id, "someone.demo-icons.demo");
        assert_eq!(imported[0].dropped, 1, "없는 파일 하나");
        let theme = load(&store, &imported[0].id).unwrap();
        let dark =
            |rel: &str, is_dir: bool, expanded: bool| pick(&theme, rel, is_dir, expanded, false);
        assert_eq!(dark("src/a.ts", false, false).as_deref(), Some("#555"));
        assert_eq!(
            dark("src/a.d.ts", false, false).as_deref(),
            Some("#666"),
            "가장 긴 확장자"
        );
        assert_eq!(
            dark("readme.md", false, false).as_deref(),
            Some("#555"),
            "파일 이름은 대소문자 무시"
        );
        assert_eq!(
            dark("whatever.zzz", false, false).as_deref(),
            Some("#111"),
            "File.svg 대소문자 다른 경로"
        );
        assert_eq!(dark("img.png", false, false).as_deref(), Some("png"));
        assert_eq!(
            dark("a.x", false, false).as_deref(),
            Some("#111"),
            "못 읽은 아이콘 연결은 빠진다"
        );
        assert_eq!(
            dark("a.y", false, false).as_deref(),
            Some("#111"),
            "없는 정의 연결도 빠진다"
        );
        assert_eq!(dark("build/", true, false).as_deref(), Some("#444"));
        assert_eq!(
            dark("build/", true, true).as_deref(),
            Some("#444"),
            "펼친 폴더에도 folderNames"
        );
        assert_eq!(dark("misc/", true, false).as_deref(), Some("#222"));
        assert_eq!(dark("misc/", true, true).as_deref(), Some("#333"));
        assert_eq!(
            dark("repo/github/workflows/", true, false).as_deref(),
            Some("#444"),
            "경로 붙은 폴더 이름"
        );
        assert_eq!(
            dark(".github/workflows/", true, false).as_deref(),
            Some("#222"),
            "조각이 정확히 같아야"
        );
        assert_eq!(
            dark("workflows/", true, false).as_deref(),
            Some("#222"),
            "그 부모 아래만"
        );
        let light = |rel: &str| pick(&theme, rel, false, false, true);
        assert_eq!(light("a.ts").as_deref(), Some("#777"));
        assert_eq!(
            light("a.d.ts").as_deref(),
            Some("#666"),
            "light 에 없으면 기본 절"
        );
    }

    /// 확장자로 못 찾으면 언어 id 로 고른다. 폴더 정의가 없으면 None(화면은 내장 기호).
    #[test]
    fn ref_language_ids_and_no_folder_icon() {
        let temp = Temp::new("ref-lang");
        let theme = br#"{"iconDefinitions":{"f":{"iconPath":"f.svg"},"py":{"iconPath":"py.svg"}},"file":"f","languageIds":{"python":"py"}}"#;
        let (f, py) = (colored("#000"), colored("#00f"));
        let Some(vsix) = zip_package(
            &temp.0,
            &[
                ("extension/package.json", PKG.as_bytes()),
                ("extension/themes/demo.json", theme),
                ("extension/themes/f.svg", &f),
                ("extension/themes/py.svg", &py),
            ],
        ) else {
            return;
        };
        let store = temp.0.join(DIR_NAME);
        let id = import_vsix(&vsix, &store).unwrap()[0].id.clone();
        let theme = load(&store, &id).unwrap();
        assert_eq!(
            pick(&theme, "main.py", false, false, false).as_deref(),
            Some("#00f")
        );
        assert_eq!(pick(&theme, "anything/", true, false, false), None);
    }

    /// (경우 이름, 패키지 안 파일들, 기대 오류).
    type RefusedCase<'a> = (&'a str, Vec<(&'a str, Vec<u8>)>, &'a str);

    /// 파일 아이콘 테마가 아닌 패키지는 오류: 색 테마·제품 아이콘 테마·package.json 없음·
    /// 쓸 아이콘 없음·JSON 아님. 오류 종류는 넷 가운데 하나.
    #[test]
    fn ref_packages_that_are_not_icon_themes_are_refused() {
        let cases: [RefusedCase; 5] = [
            (
                "color",
                vec![(
                    "extension/package.json",
                    br#"{"name":"c","contributes":{"themes":[{"path":"x.json"}]}}"#.to_vec(),
                )],
                ERR_NO_THEMES,
            ),
            (
                "product",
                vec![(
                    "extension/package.json",
                    br#"{"name":"p","contributes":{"productIconThemes":[{"path":"x.json"}]}}"#
                        .to_vec(),
                )],
                ERR_NO_THEMES,
            ),
            (
                "nopkg",
                vec![("readme.txt", b"hi".to_vec())],
                ERR_NOT_PACKAGE,
            ),
            (
                "noicons",
                vec![
                    ("extension/package.json", PKG.as_bytes().to_vec()),
                    (
                        "extension/themes/demo.json",
                        br#"{"iconDefinitions":{"f":{"iconPath":"gone.svg"}},"file":"f"}"#.to_vec(),
                    ),
                ],
                ERR_NO_ICONS,
            ),
            (
                "notjson",
                vec![
                    ("extension/package.json", PKG.as_bytes().to_vec()),
                    ("extension/themes/demo.json", b"{ not json".to_vec()),
                ],
                ERR_NO_ICONS,
            ),
        ];
        for (tag, files, reason) in cases {
            let temp = Temp::new(&format!("ref-bad-{tag}"));
            let files: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
            let Some(vsix) = zip_package(&temp.0, &files) else {
                return;
            };
            let error = import_vsix(&vsix, &temp.0.join(DIR_NAME)).unwrap_err();
            assert_eq!(error.reason, reason, "{tag}");
        }
    }

    /// 묶음 안 깨진 테마는 빼고 좋은 테마만 들어온다(설정 화면은 개수로 알린다).
    #[test]
    fn ref_a_broken_theme_does_not_block_the_others() {
        let temp = Temp::new("ref-pack");
        let f = colored("#000");
        let Some(vsix) = zip_package(
            &temp.0,
            &[
                (
                    "extension/package.json",
                    br#"{"name":"pack","publisher":"p","contributes":{"iconThemes":[
                      {"id":"good","label":"Good","path":"good.json"},{"id":"bad","label":"Bad","path":"missing.json"}]}}"#,
                ),
                (
                    "extension/good.json",
                    br#"{"iconDefinitions":{"f":{"iconPath":"f.svg"}},"file":"f"}"#,
                ),
                ("extension/f.svg", &f),
            ],
        ) else {
            return;
        };
        let imported = import_vsix(&vsix, &temp.0.join(DIR_NAME)).unwrap();
        let labels: Vec<&str> = imported.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Good"]);
    }

    /// SVG 가 아닌 SVG 파일은 버리고 세며, 그 연결은 기본 파일 아이콘으로.
    #[test]
    fn ref_svg_files_that_are_not_svg_are_dropped() {
        let temp = Temp::new("ref-notsvg");
        let f = colored("#000");
        let Some(vsix) = zip_package(
            &temp.0,
            &[
                ("extension/package.json", PKG.as_bytes()),
                (
                    "extension/themes/demo.json",
                    br#"{"iconDefinitions":{"f":{"iconPath":"f.svg"},"bad":{"iconPath":"bad.svg"}},"file":"f","fileExtensions":{"txt":"bad"}}"#,
                ),
                ("extension/themes/f.svg", &f),
                ("extension/themes/bad.svg", b"<html>nope</html>"),
            ],
        ) else {
            return;
        };
        let store = temp.0.join(DIR_NAME);
        let imported = import_vsix(&vsix, &store).unwrap();
        assert_eq!(imported[0].dropped, 1);
        let theme = load(&store, &imported[0].id).unwrap();
        assert_eq!(
            pick(&theme, "a.txt", false, false, false).as_deref(),
            Some("#000")
        );
        assert!(looks_like_svg("<!-- c --><!DOCTYPE svg><svg/>"));
        assert!(!looks_like_svg("<svgx/>") && !looks_like_svg(""));
        assert_eq!(localized("%k%", None), "%k%");
    }
}
