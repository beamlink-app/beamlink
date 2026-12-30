//! 환경설정 — 표시 모드, 자동 갱신 주기, 상태바 핀, 추적·켠 제공자.
//!
//! 저장 위치는 앱이 정한다. 여기서는 키-문자열 저장소에서 읽고 쓰는 규칙만 둔다(키:
//! `displayMode`·`autoRefreshSeconds`·`pinnedPreview`·`tracked`·`providerEnabled`·`catalogSig`).

use beamlink_protocol::{Json, parse_json};

use crate::CATALOG;
use crate::jsonw;
use crate::values::js_number_str;

/// 표시 모드.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayMode {
    #[default]
    Used,
    Remaining,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayMode::Used => "used",
            DisplayMode::Remaining => "remaining",
        }
    }

    /// `"remaining"`만 남음 모드, 그 밖은 사용 모드.
    pub fn parse(value: Option<&str>) -> DisplayMode {
        if value == Some("remaining") {
            DisplayMode::Remaining
        } else {
            DisplayMode::Used
        }
    }
}

/// 고를 수 있는 자동 갱신 주기(초).
pub const REFRESH_CHOICES: [u32; 4] = [300, 900, 1800, 3600];

/// 기본 자동 갱신 주기(초).
pub const DEFAULT_REFRESH_SECS: u32 = 300;

/// 저장소 쓰기 함수(키, 값).
pub type StorageWrite<'a> = dyn FnMut(&str, &str) + 'a;

/// 사용량 화면 설정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub display_mode: DisplayMode,
    pub auto_refresh_secs: u32,
    /// 상태바 핀(`<provider>::<row label>` 또는 `<provider>`, 없으면 빈 문자열).
    pub pinned: String,
    /// 화면에 보이는 제공자(CATALOG id, 순서 유지).
    pub tracked: Vec<String>,
    /// 수집하는 제공자(CATALOG id, 순서 유지).
    pub enabled: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        let all: Vec<String> = CATALOG.iter().map(|entry| entry.id.to_string()).collect();
        Prefs {
            display_mode: DisplayMode::Used,
            auto_refresh_secs: DEFAULT_REFRESH_SECS,
            pinned: String::new(),
            tracked: all.clone(),
            enabled: all,
        }
    }
}

/// CATALOG id 를 정렬해 쉼표로 이은 서명. 저장된 서명과 다르면 새 제공자가 생긴 것이다.
pub fn catalog_sig() -> String {
    let mut ids: Vec<&str> = CATALOG.iter().map(|entry| entry.id).collect();
    ids.sort_unstable();
    ids.join(",")
}

impl Prefs {
    /// 키-문자열 저장소에서 읽는다. 값이 깨졌으면 기본값으로 돌아간다.
    ///
    /// `write`를 넘기면 서명 규칙을 적용한다: 저장된 `catalogSig`가 지금 목록과 다르면 모든 제공자를
    /// 추적·켬 목록에 더하고(이미 있는 것은 그대로, 새 것은 끝에) `tracked`·`providerEnabled`·`catalogSig`를
    /// 다시 쓴다 — 새로 생긴 제공자가 숨겨진 채로 남지 않게 한다.
    pub fn from_storage(
        read: &dyn Fn(&str) -> Option<String>,
        write: Option<&mut StorageWrite<'_>>,
    ) -> Prefs {
        let defaults = Prefs::default();
        let mut tracked =
            provider_list(read("tracked").as_deref()).unwrap_or_else(|| defaults.tracked.clone());
        let mut enabled = provider_list(read("providerEnabled").as_deref())
            .unwrap_or_else(|| defaults.enabled.clone());
        if let Some(write) = write {
            let sig = catalog_sig();
            if read("catalogSig").as_deref() != Some(sig.as_str()) {
                for entry in &CATALOG {
                    for list in [&mut tracked, &mut enabled] {
                        if !list.iter().any(|id| id == entry.id) {
                            list.push(entry.id.to_string());
                        }
                    }
                }
                write("tracked", &id_array(&tracked));
                write("providerEnabled", &id_array(&enabled));
                write("catalogSig", &sig);
            }
        }
        let refresh = read("autoRefreshSeconds")
            .as_deref()
            .and_then(js_number_str);
        Prefs {
            display_mode: match read("displayMode").as_deref() {
                Some("remaining") => DisplayMode::Remaining,
                _ => DisplayMode::Used,
            },
            auto_refresh_secs: REFRESH_CHOICES
                .iter()
                .copied()
                .find(|choice| refresh == Some(f64::from(*choice)))
                .unwrap_or(DEFAULT_REFRESH_SECS),
            pinned: read("pinnedPreview").unwrap_or_default(),
            tracked,
            enabled,
        }
    }

    /// 저장할 (키, 값) 목록.
    pub fn to_storage(&self) -> Vec<(&'static str, String)> {
        vec![
            ("displayMode", self.display_mode.as_str().to_string()),
            ("autoRefreshSeconds", self.auto_refresh_secs.to_string()),
            ("pinnedPreview", self.pinned.clone()),
            ("tracked", id_array(&self.tracked)),
            ("providerEnabled", id_array(&self.enabled)),
        ]
    }

    pub fn is_tracked(&self, id: &str) -> bool {
        self.tracked.iter().any(|item| item == id)
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.enabled.iter().any(|item| item == id)
    }

    /// 수집할 제공자: 추적 중이고 켜진 것(추적 순서).
    pub fn collect_ids(&self) -> Vec<&str> {
        self.tracked
            .iter()
            .filter(|id| self.is_enabled(id))
            .map(String::as_str)
            .collect()
    }
}

fn id_array(ids: &[String]) -> String {
    jsonw::compact(&Json::Array(ids.iter().map(jsonw::s).collect()))
}

/// 문자열만 든 JSON 배열이면 CATALOG 에 있는 id 만 남긴다(중복 제거). 아니면 `None`.
fn provider_list(value: Option<&str>) -> Option<Vec<String>> {
    let json = parse_json(value?.as_bytes()).ok()?;
    let Json::Array(items) = json else {
        return None;
    };
    let strings: Vec<&str> = items.iter().map(Json::as_str).collect::<Option<_>>()?;
    let mut out: Vec<String> = Vec::new();
    for id in strings {
        if CATALOG.iter().any(|entry| entry.id == id) && !out.iter().any(|existing| existing == id)
        {
            out.push(id.to_string());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn reader(values: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = values
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn corrupted_values_fall_back_to_defaults() {
        let read = reader(&[
            ("tracked", "{"),
            ("providerEnabled", "{\"bad\":true}"),
            ("autoRefreshSeconds", "0"),
            ("displayMode", "unexpected"),
        ]);
        let prefs = Prefs::from_storage(&read, None);
        assert_eq!(prefs.display_mode, DisplayMode::Used);
        assert_eq!(prefs.auto_refresh_secs, 300);
        let all: Vec<String> = CATALOG.iter().map(|entry| entry.id.to_string()).collect();
        assert_eq!(prefs.tracked, all);
        assert_eq!(prefs.enabled, all);
    }

    #[test]
    fn empty_sets_are_kept_and_valid_values_read() {
        let read = reader(&[
            ("tracked", "[]"),
            ("providerEnabled", "[\"codex\",\"nope\",\"codex\"]"),
            ("autoRefreshSeconds", "1800"),
            ("displayMode", "remaining"),
            ("pinnedPreview", "codex::5h"),
        ]);
        let prefs = Prefs::from_storage(&read, None);
        assert!(prefs.tracked.is_empty());
        assert_eq!(prefs.enabled, vec!["codex".to_string()]);
        assert_eq!(prefs.auto_refresh_secs, 1800);
        assert_eq!(prefs.display_mode, DisplayMode::Remaining);
        assert_eq!(prefs.pinned, "codex::5h");
        assert_eq!(
            Prefs::from_storage(&reader(&[("autoRefreshSeconds", "600")]), None).auto_refresh_secs,
            300
        );
    }

    #[test]
    fn catalog_signature_change_adds_new_providers() {
        let read = reader(&[
            ("tracked", "[\"zai\"]"),
            ("providerEnabled", "[]"),
            ("catalogSig", "old"),
        ]);
        let mut written: Vec<(String, String)> = Vec::new();
        let mut write = |key: &str, value: &str| written.push((key.to_string(), value.to_string()));
        let prefs = Prefs::from_storage(&read, Some(&mut write));
        assert_eq!(prefs.tracked.first().map(String::as_str), Some("zai"));
        assert_eq!(prefs.tracked.len(), 15);
        assert_eq!(prefs.enabled.len(), 15);
        assert_eq!(
            written
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            ["tracked", "providerEnabled", "catalogSig"]
        );
        assert_eq!(written[2].1, catalog_sig());
        assert!(written[0].1.starts_with("[\"zai\",\"antigravity\""));

        let same = reader(&[("tracked", "[\"zai\"]"), ("catalogSig", &catalog_sig())]);
        let mut untouched = 0;
        let mut count = |_: &str, _: &str| untouched += 1;
        let kept = Prefs::from_storage(&same, Some(&mut count));
        assert_eq!(kept.tracked, vec!["zai".to_string()]);
        assert_eq!(untouched, 0);
        assert_eq!(catalog_sig().split(',').next(), Some("alibaba"));
    }
}
