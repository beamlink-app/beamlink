// BeamLink-owned module (no herdr original): session structure persisted as
// sessions.json, replacing herdr's session.json snapshot. On the first boot
// after the engine switch, herdr's snapshot is imported once.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const SESSIONS_FILE: &str = "sessions.json";
const HERDR_SESSION_FILE: &str = "herdr/session.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedTerminal {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    /// 저장할 때 돌던 에이전트(claude·codex·xita…). 없거나 옛 파일이면 None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sessions {
    pub version: u32,
    /// Next workspace number, so ids stay stable and herdr-style across
    /// restarts (`w9`, `wA`, …).
    pub next_workspace_number: u64,
    pub terminals: Vec<PersistedTerminal>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            version: 1,
            next_workspace_number: 1,
            terminals: Vec::new(),
        }
    }
}

fn sessions_path(state_dir: &Path) -> PathBuf {
    state_dir.join(SESSIONS_FILE)
}

/// herdr workspace ids are `w` + base32 of a counter (`w9`, `wA`, `w1B`).
pub fn workspace_id_for_number(number: u64) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    if number == 0 {
        return "w0".to_owned();
    }
    let mut digits = Vec::new();
    let mut value = number;
    while value > 0 {
        digits.push(ALPHABET[(value % 32) as usize]);
        value /= 32;
    }
    digits.reverse();
    format!("w{}", String::from_utf8(digits).expect("base32 ascii"))
}

/// Parse the counter back out of a `w…` id (0 when unparseable).
fn workspace_number_for_id(id: &str) -> u64 {
    let Some(digits) = id.strip_prefix('w') else {
        return 0;
    };
    u64::from_str_radix(digits, 32).unwrap_or(0)
}

pub fn load_sessions(state_dir: &Path) -> Sessions {
    let Ok(raw) = std::fs::read_to_string(sessions_path(state_dir)) else {
        return Sessions::default();
    };
    serde_json::from_str(&raw).unwrap_or_else(|err| {
        eprintln!("beamlink-runtime: sessions.json unreadable ({err}); starting empty");
        Sessions::default()
    })
}

pub fn save_sessions(state_dir: &Path, sessions: &Sessions) {
    let path = sessions_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    let body = match serde_json::to_string_pretty(sessions) {
        Ok(body) => body,
        Err(err) => {
            eprintln!("beamlink-runtime: sessions.json serialize failed: {err}");
            return;
        }
    };
    let write = || -> std::io::Result<()> {
        std::fs::write(&tmp, body.as_bytes())?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(err) = write() {
        eprintln!("beamlink-runtime: sessions.json save failed: {err}");
    }
}

/// Read herdr's session.json (v3) workspaces once: id, custom name, the root
/// pane's cwd and label. Returns None when there is nothing to import.
pub fn import_herdr_sessions(state_dir: &Path) -> Option<Vec<PersistedTerminal>> {
    let raw = std::fs::read_to_string(state_dir.join(HERDR_SESSION_FILE)).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let workspaces = value.get("workspaces")?.as_array()?;
    let mut terminals = Vec::new();
    for workspace in workspaces {
        let Some(id) = workspace.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(tab) = workspace
            .get("tabs")
            .and_then(Value::as_array)
            .and_then(|tabs| tabs.first())
        else {
            continue;
        };
        let root = tab.get("root_pane").and_then(Value::as_u64);
        let pane = tab
            .get("panes")
            .and_then(Value::as_object)
            .and_then(|panes| {
                root.and_then(|root| panes.get(&root.to_string()))
                    .or_else(|| panes.values().next())
            });
        let cwd = pane
            .and_then(|pane| pane.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let custom_name = workspace
            .get("custom_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        terminals.push(PersistedTerminal {
            id: id.to_owned(),
            label: custom_name,
            cwd,
            command: None,
            cols: None,
            rows: None,
            agent: None,
        });
    }
    Some(terminals)
}

/// Seed `sessions` from herdr's snapshot on the first boot after the engine
/// switch (no sessions.json yet). Returns true when an import happened.
pub fn import_once(state_dir: &Path, sessions: &mut Sessions) -> bool {
    if sessions_path(state_dir).exists() {
        return false;
    }
    let Some(imported) = import_herdr_sessions(state_dir) else {
        return false;
    };
    if imported.is_empty() {
        return false;
    }
    let existing: HashSet<String> = sessions.terminals.iter().map(|t| t.id.clone()).collect();
    for terminal in imported {
        if !existing.contains(&terminal.id) {
            sessions.terminals.push(terminal);
        }
    }
    bump_counter(sessions);
    save_sessions(state_dir, sessions);
    eprintln!(
        "beamlink-runtime: imported {} herdr sessions",
        sessions.terminals.len()
    );
    true
}

/// Keep `next_workspace_number` ahead of every id ever seen.
pub fn bump_counter(sessions: &mut Sessions) {
    let highest = sessions
        .terminals
        .iter()
        .map(|terminal| workspace_number_for_id(&terminal.id))
        .max()
        .unwrap_or(0);
    if sessions.next_workspace_number <= highest {
        sessions.next_workspace_number = highest + 1;
    }
}

/// A fresh terminal id that collides with nothing known.
pub fn allocate_terminal_id(sessions: &mut Sessions, extra_ids: &HashSet<String>) -> String {
    loop {
        let id = workspace_id_for_number(sessions.next_workspace_number);
        sessions.next_workspace_number += 1;
        let taken =
            sessions.terminals.iter().any(|terminal| terminal.id == id) || extra_ids.contains(&id);
        if !taken {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_ids_follow_the_herdr_base32_shape() {
        assert_eq!(workspace_id_for_number(9), "w9");
        assert_eq!(workspace_id_for_number(10), "wA");
        assert_eq!(workspace_id_for_number(43), "w1B");
        assert_eq!(workspace_number_for_id("w1B"), 43);
    }

    #[test]
    fn allocation_skips_taken_ids() {
        let mut sessions = Sessions {
            version: 1,
            next_workspace_number: 9,
            terminals: vec![PersistedTerminal {
                id: "w9".to_owned(),
                label: String::new(),
                cwd: String::new(),
                command: None,
                cols: None,
                rows: None,
                agent: None,
            }],
        };
        let mut extra = HashSet::new();
        extra.insert("wA".to_owned());
        assert_eq!(allocate_terminal_id(&mut sessions, &extra), "wB");
    }

    #[test]
    fn herdr_import_reads_workspaces_and_root_pane_cwds() {
        let dir = std::env::temp_dir().join(format!("blt-persist-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("herdr")).expect("dir");
        std::fs::write(
            dir.join("herdr/session.json"),
            r#"{"version":3,"workspaces":[
                {"id":"w9","custom_name":"notes","tabs":[{"root_pane":1,"panes":{
                    "1":{"cwd":"/tmp/notes"},"2":{"cwd":"/other"}}}]},
                {"id":"wA","custom_name":null,"tabs":[{"root_pane":0,"panes":{
                    "0":{"cwd":"/Users/x/src"}}}]}
            ]}"#,
        )
        .expect("write");
        let imported = import_herdr_sessions(&dir).expect("import");
        assert_eq!(imported.len(), 2);
        assert_eq!(imported[0].id, "w9");
        assert_eq!(imported[0].label, "notes");
        assert_eq!(imported[0].cwd, "/tmp/notes");
        assert_eq!(imported[1].cwd, "/Users/x/src");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
