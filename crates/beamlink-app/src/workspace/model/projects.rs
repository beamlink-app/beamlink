//! 워크스페이스 프로젝트 목록(상태 왕복).
//!
//! `workspace-projects.json` 은 기존 Mac 앱 파일 그대로다: `{"projects":[{addedAt, name, path}]}`,
//! 들여쓰기 2칸·`" : "`·키 정렬·`/` 는 `\/`, `addedAt` 은 2001-01-01 부터 센 초. 읽기는 Swift 처럼
//! 엄격해서 필드 하나라도 어긋나면 빈 목록으로 시작한다. 목록 순서가 수동 순서다.

use std::path::Path;

use beamlink_protocol::{Json, parse_json};

pub const FILE_NAME: &str = "workspace-projects.json";
/// Home 프로젝트 표시 이름.
pub const HOME_NAME: &str = "Home";
/// 2001-01-01T00:00:00Z 의 유닉스 초(Swift `Date` 기준점).
const REFERENCE_EPOCH: f64 = 978_307_200.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub path: String,
    pub name: String,
    /// 기준점(2001-01-01)부터 센 초.
    pub added_at: f64,
}

/// 지금을 기준점부터 센 초로.
pub fn now_reference_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
        - REFERENCE_EPOCH
}

/// Swift `ProjectRegistry.normalize`: `~` 를 홈으로, `.`·`..` 정리, 겹친 `/` 와 끝 `/` 제거, 절대 경로가
/// `/private/…` 이고 그 접두어를 뺀 경로가 실제로 있으면 뺀다(`standardizingPath`).
pub fn normalize(path: &str, home: &str) -> String {
    let expanded = if path == "~" {
        home.to_string()
    } else if let Some(rest) = path.strip_prefix("~/") {
        format!("{}/{rest}", home.trim_end_matches('/'))
    } else {
        path.to_string()
    };
    let absolute = expanded.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in expanded.split('/') {
        match part {
            "" | "." => {}
            ".." if absolute => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    let mut result = if absolute {
        format!("/{joined}")
    } else {
        joined
    };
    if absolute && let Some(rest) = result.strip_prefix("/private/") {
        let stripped = format!("/{rest}");
        if Path::new(&stripped).exists() {
            result = stripped;
        }
    }
    result
}

fn folder_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectList {
    pub projects: Vec<Project>,
}

impl ProjectList {
    /// 경로를 더한다(이미 있으면 그것을 돌려준다). 이름 기본값은 폴더 이름.
    pub fn add(&mut self, path: &str, home: &str, now: f64) -> Project {
        let path = normalize(path, home);
        if let Some(existing) = self.projects.iter().find(|p| p.path == path) {
            return existing.clone();
        }
        let project = Project {
            name: folder_name(&path),
            path,
            added_at: now,
        };
        self.projects.push(project.clone());
        project
    }

    /// 목록에서만 뺀다(폴더·세션은 그대로). Home 은 빼지 않는다.
    pub fn remove(&mut self, path: &str, home: &str) -> bool {
        let path = normalize(path, home);
        if path == normalize(home, home) {
            return false;
        }
        let before = self.projects.len();
        self.projects.retain(|p| p.path != path);
        before != self.projects.len()
    }

    pub fn rename(&mut self, path: &str, name: &str, home: &str) {
        let path = normalize(path, home);
        if let Some(p) = self.projects.iter_mut().find(|p| p.path == path) {
            p.name = name.to_string();
        }
    }

    /// 홈이 없으면 맨 앞에 "Home" 으로 넣는다(창을 열 때마다).
    pub fn ensure_home(&mut self, home: &str, now: f64) {
        let home_path = normalize(home, home);
        if !self.projects.iter().any(|p| p.path == home_path) {
            self.projects.insert(
                0,
                Project {
                    path: home_path,
                    name: HOME_NAME.into(),
                    added_at: now,
                },
            );
        }
    }

    pub fn is_home(&self, path: &str, home: &str) -> bool {
        normalize(path, home) == normalize(home, home)
    }

    /// `path` 를 품은 가장 깊은 프로젝트.
    pub fn containing(&self, path: &str, home: &str) -> Option<&Project> {
        let path = normalize(path, home);
        self.projects
            .iter()
            .filter(|p| path == p.path || path.starts_with(&format!("{}/", p.path)))
            .max_by_key(|p| p.path.len())
    }

    pub fn get(&self, path: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// Swift `JSONEncoder([.prettyPrinted, .sortedKeys])` 와 같은 바이트.
    pub fn to_json(&self) -> String {
        let text = |s: &str| Json::String(s.into()).to_compact_string();
        let mut out = String::from("{\n  \"projects\" : [");
        for (i, p) in self.projects.iter().enumerate() {
            out.push_str(if i == 0 { "\n" } else { ",\n" });
            out.push_str(&format!(
                "    {{\n      \"addedAt\" : {},\n      \"name\" : {},\n      \"path\" : {}\n    }}",
                number(p.added_at),
                text(&p.name),
                text(&p.path)
            ));
        }
        if self.projects.is_empty() {
            out.push_str("\n\n  ]\n}");
        } else {
            out.push_str("\n  ]\n}");
        }
        out
    }

    /// 형식이 어긋나면 None(호출자는 빈 목록으로 — Swift `try? decode`).
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let root = parse_json(bytes).ok()?;
        let Some(Json::Array(items)) = root.get("projects") else {
            return None;
        };
        let projects = items
            .iter()
            .map(|item| {
                Some(Project {
                    path: item.get("path")?.as_str()?.to_string(),
                    name: item.get("name")?.as_str()?.to_string(),
                    added_at: match item.get("addedAt")? {
                        n @ Json::Number(_) => n.double()?,
                        _ => return None,
                    },
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { projects })
    }
}

/// Swift `JSONSerialization` 의 Double 표기(정수면 소수점 없이, 아니면 가장 짧은 표기).
fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Swift `Projects.swift` 를 swiftc 로 그대로 컴파일해 저장한 바이트(/tmp/bl-projects, 2026-12-03).
    const SWIFT_SAVED: &str = "{\n  \"projects\" : [\n    {\n      \"addedAt\" : 0,\n      \"name\" : \"me\",\n      \"path\" : \"\\/Users\\/me\"\n    },\n    {\n      \"addedAt\" : 786000000.25,\n      \"name\" : \"App 한글\",\n      \"path\" : \"\\/Users\\/me\\/code\\/app\"\n    }\n  ]\n}";

    fn sample() -> ProjectList {
        ProjectList {
            projects: vec![
                Project {
                    path: "/Users/me".into(),
                    name: "me".into(),
                    added_at: 0.0,
                },
                Project {
                    path: "/Users/me/code/app".into(),
                    name: "App 한글".into(),
                    added_at: 786_000_000.25,
                },
            ],
        }
    }

    #[test]
    fn writes_and_reads_the_swift_bytes() {
        assert_eq!(sample().to_json(), SWIFT_SAVED);
        assert_eq!(
            ProjectList::from_json(SWIFT_SAVED.as_bytes()),
            Some(sample())
        );
        // 필드가 빠지면 전체를 버린다(Swift 골든: 0개).
        assert_eq!(
            ProjectList::from_json(br#"{"projects":[{"path":"/a","name":"a"}]}"#),
            None
        );
        assert_eq!(ProjectList::from_json(b"[]"), None);
    }

    #[test]
    fn normalizes_like_standardizing_path() {
        // Swift 골든(HOME 은 시험용 값으로 대체).
        let home = "/Users/tester";
        for (input, expected) in [
            ("/tmp/a/", "/tmp/a"),
            ("/tmp/./b", "/tmp/b"),
            ("~/x", "/Users/tester/x"),
            ("/", "/"),
            ("//", "/"),
            ("/a/b/../c", "/a/c"),
            ("relative/path/", "relative/path"),
            ("/Users/me/work/../code/app//", "/Users/me/code/app"),
        ] {
            assert_eq!(normalize(input, home), expected, "{input}");
        }
    }

    #[test]
    fn home_stays_first_and_cannot_be_removed() {
        let home = "/Users/tester";
        let mut list = ProjectList::default();
        list.add("/Users/tester/code/app/", home, 5.0);
        list.ensure_home(home, 9.0);
        assert_eq!(list.projects[0].name, HOME_NAME);
        assert_eq!(list.projects[0].path, home);
        list.ensure_home(home, 9.0);
        assert_eq!(list.projects.len(), 2);
        assert!(!list.remove("~", home));
        assert!(list.remove("/Users/tester/code/app", home));
        assert_eq!(list.projects.len(), 1);
    }

    #[test]
    fn adding_twice_keeps_one_and_the_deepest_project_contains() {
        let home = "/h";
        let mut list = ProjectList::default();
        let first = list.add("/r/app", home, 1.0);
        let again = list.add("/r/app/", home, 2.0);
        assert_eq!(first, again);
        list.add("/r", home, 3.0);
        assert_eq!(
            list.containing("/r/app/src", home).map(|p| p.name.as_str()),
            Some("app")
        );
        assert_eq!(
            list.containing("/r/other", home).map(|p| p.name.as_str()),
            Some("r")
        );
        assert!(list.containing("/rx", home).is_none());
        list.rename("/r", "Root", home);
        assert_eq!(list.get("/r").unwrap().name, "Root");
        assert_eq!(number(3.0), "3");
        assert_eq!(
            ProjectList::default().to_json(),
            "{\n  \"projects\" : [\n\n  ]\n}"
        );
    }

    /// 현행 Swift `JSONEncoder()` 가 실제로 낸 레지스트리(생성기는 `fixtures/`). 소수
    /// `addedAt`(2001 기준 초)·한글 이름이 값 그대로 왕복한다.
    #[test]
    fn reads_and_rewrites_the_swift_encoder_golden() {
        let golden = include_str!("fixtures/swift_projects_golden.json");
        let list = ProjectList::from_json(golden.as_bytes()).expect("swift golden parses");
        let rows: Vec<(&str, &str, f64)> = list
            .projects
            .iter()
            .map(|p| (p.path.as_str(), p.name.as_str(), p.added_at))
            .collect();
        assert_eq!(
            rows,
            [
                ("/tmp/프로젝트", "이름 있는 프로젝트", 816572178.091145),
                ("/tmp/other", "other", 0.5)
            ]
        );
        assert_eq!(
            ProjectList::from_json(list.to_json().as_bytes()),
            Some(list)
        );
    }
}
