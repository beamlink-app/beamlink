//! 폰과 공유하는 워크스페이스 메타(형식 version 1, 바이트 불변).
//!
//! 현행 `WorkspaceStore.workspaceMeta` 와 같은 규칙:
//! - 프로젝트마다 폴더 줄: 프로젝트 폴더 자신이 늘 첫 항목(name "기본", isMain true, kind "worktree",
//!   branch = 기본 체크아웃 브랜치 또는 null), 그 뒤 기본이 아닌 폴더를 스캔 순서대로. 내부 저장소는
//!   폴더 이름, kind submodule → "submodule"·폴더 안 독립 저장소 → "repo".
//! - sessionFolders = 소속이 정해진 세션만(이 Mac 이 정한 폴더, 없으면 cwd 가 속한 가장 깊은 등록 폴더).
//!
//! 폰 허브가 이 형식으로 프로젝트 카드를 그리므로 키 이름·"기본"·null 을 바꾸지 않는다.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use beamlink_protocol::Json;

use super::model::projects::ProjectList;
use super::model::sessions::{Session, SessionTable};
use super::model::worktrees::{Folder, FolderIndex, FolderKind};

/// 기본 체크아웃 줄의 이름(폰 허브가 그대로 보인다).
pub const MAIN_FOLDER_NAME: &str = "기본";

/// 세션이 속한 폴더: 이 Mac 에서 만들 때 고정한 폴더(sessionScopes), 없으면 cwd 가 속한 가장 깊은
/// 등록 폴더. 둘 다 없으면 None(기타). 창과 백그라운드 발행기가 같은 규칙을 쓴다.
pub fn session_folder(
    session_scopes: Option<&BTreeMap<String, String>>,
    index: &FolderIndex,
    session: &Session,
) -> Option<String> {
    if let Some(folder) = session_scopes.and_then(|m| m.get(&session.id)) {
        return Some(folder.clone());
    }
    session
        .cwd
        .as_deref()
        .and_then(|cwd| index.owner(cwd))
        .map(|(folder, _)| folder.to_string())
}

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn folder_row(path: &str, name: &str, branch: Option<&str>, is_main: bool, kind: &str) -> Json {
    object(vec![
        ("path", text(path)),
        ("name", text(name)),
        ("branch", branch.map_or(Json::Null, text)),
        ("isMain", Json::Bool(is_main)),
        ("kind", text(kind)),
    ])
}

fn last_component(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// 형식 version 1 메타.
pub fn build(
    projects: &ProjectList,
    worktrees: &HashMap<String, Vec<Folder>>,
    sessions: &SessionTable,
    session_scopes: Option<&BTreeMap<String, String>>,
) -> Json {
    let rows = projects
        .projects
        .iter()
        .map(|project| {
            let trees = worktrees
                .get(&project.path)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let main = trees.iter().find(|t| t.is_main);
            let mut folders = vec![folder_row(
                &project.path,
                MAIN_FOLDER_NAME,
                main.and_then(|m| m.branch.as_deref()),
                true,
                "worktree",
            )];
            for tree in trees.iter().filter(|t| !t.is_main) {
                let (name, kind) = match tree.kind {
                    FolderKind::Worktree => (tree.name(), "worktree"),
                    FolderKind::Submodule => (last_component(&tree.path), "submodule"),
                    FolderKind::NestedRepo => (last_component(&tree.path), "repo"),
                };
                folders.push(folder_row(
                    &tree.path,
                    &name,
                    tree.branch.as_deref(),
                    false,
                    kind,
                ));
            }
            object(vec![
                ("name", text(&project.name)),
                ("path", text(&project.path)),
                ("worktrees", Json::Array(folders)),
            ])
        })
        .collect();
    let index = FolderIndex::new(projects, worktrees);
    let session_folders = sessions
        .sessions
        .values()
        .filter_map(|s| session_folder(session_scopes, &index, s).map(|f| (s.id.clone(), text(&f))))
        .collect();
    object(vec![
        ("version", Json::Number("1".into())),
        ("projects", Json::Array(rows)),
        ("sessionFolders", Json::Object(session_folders)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::worktrees::parse_worktrees;

    fn j(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    /// 키 순서와 무관하게 같은지(현행은 JSONSerialization — 순서가 계약이 아니다). null 과 키 없음은 다르다.
    fn same(a: &Json, b: &Json) -> bool {
        match (a, b) {
            (Json::Object(x), Json::Object(y)) => {
                x.len() == y.len()
                    && x.iter().all(|(k, v)| {
                        y.iter()
                            .find(|(k2, _)| k2 == k)
                            .is_some_and(|(_, v2)| same(v, v2))
                    })
            }
            (Json::Array(x), Json::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
            }
            (Json::Number(x), Json::Number(y)) => x == y,
            _ => a == b,
        }
    }

    #[test]
    fn builds_the_version_one_shape_the_phone_reads() {
        let mut projects = ProjectList::default();
        projects.add("/r/app", "/h", 1.0);
        projects.add("/r/plain", "/h", 2.0);
        let mut trees = parse_worktrees(
            "worktree /r/app\nHEAD 1\nbranch refs/heads/main\n\n\
             worktree /r/app.worktrees/feat-x\nHEAD 2\nbranch refs/heads/feat/x\n\n\
             worktree /r/app.worktrees/loose\nHEAD 3\ndetached\n",
        );
        let mut sub = trees[1].clone();
        sub.path = "/r/app/vendor/lib".into();
        sub.kind = FolderKind::Submodule;
        sub.branch = Some("dev".into());
        let mut nested = trees[1].clone();
        nested.path = "/r/app/tools".into();
        nested.kind = FolderKind::NestedRepo;
        nested.branch = None;
        trees.push(sub);
        trees.push(nested);
        let worktrees = HashMap::from([("/r/app".to_string(), trees)]);
        let mut sessions = SessionTable::default();
        sessions.apply_list(&j(r#"{"restoring":false,"terminals":[
            {"terminalId":"w1","cwd":"/r/app.worktrees/feat-x/src"},
            {"terminalId":"w2","cwd":"/elsewhere"},
            {"terminalId":"w3","cwd":"/elsewhere"},
            {"terminalId":"w4"}]}"#));
        // w3 은 이 Mac 이 /r/plain 에서 만들었다(cd 해도 그 폴더).
        let scopes = BTreeMap::from([("w3".to_string(), "/r/plain".to_string())]);
        let meta = build(&projects, &worktrees, &sessions, Some(&scopes));
        let expected = j(r#"{"version":1,"projects":[
            {"name":"app","path":"/r/app","worktrees":[
                {"path":"/r/app","name":"기본","branch":"main","isMain":true,"kind":"worktree"},
                {"path":"/r/app.worktrees/feat-x","name":"feat/x","branch":"feat/x","isMain":false,"kind":"worktree"},
                {"path":"/r/app.worktrees/loose","name":"loose","branch":null,"isMain":false,"kind":"worktree"},
                {"path":"/r/app/vendor/lib","name":"lib","branch":"dev","isMain":false,"kind":"submodule"},
                {"path":"/r/app/tools","name":"tools","branch":null,"isMain":false,"kind":"repo"}]},
            {"name":"plain","path":"/r/plain","worktrees":[
                {"path":"/r/plain","name":"기본","branch":null,"isMain":true,"kind":"worktree"}]}],
            "sessionFolders":{"w1":"/r/app.worktrees/feat-x","w3":"/r/plain"}}"#);
        assert!(same(&meta, &expected), "{}", meta.to_compact_string());
        // null 은 키로 남는다(폰 파서가 키 부재와 구분하지 않아도 현행과 같은 바이트).
        assert!(meta.to_compact_string().contains("\"branch\":null"));
    }

    #[test]
    fn no_projects_and_no_sessions_still_send_every_key() {
        let meta = build(
            &ProjectList::default(),
            &HashMap::new(),
            &SessionTable::default(),
            None,
        );
        assert!(same(
            &meta,
            &j(r#"{"version":1,"projects":[],"sessionFolders":{}}"#)
        ));
    }
}
