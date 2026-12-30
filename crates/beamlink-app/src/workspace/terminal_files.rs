//! 터미널에 파일·그림 넣기: Finder 끌어 놓기와, 원격 머신 터미널에 올리기.
//!
//! - 이 Mac 터미널: 경로를 붙여 넣는다([`super::terminal::pane::TerminalPane::insert_files`]).
//! - 원격 머신 터미널: 파일·클립보드 그림을 그 Mac 의 [`REMOTE_DROP_DIRECTORY`] 에 올리고, 그쪽 경로를 붙여
//!   넣는다. 폴더와 [`MAX_FILE_BYTES`] 를 넘는 파일은 올리지 않는다.
//! - SSH 연결 탭은 이 Mac 에서 도는 `ssh` 라 이 Mac 경로가 들어간다(올리지 않는다).

use std::path::PathBuf;

use beamlink_protocol::Uuid;
use gpui::{Context, Entity, Window};

use crate::l10n::{tr, trf};
use crate::remote::fs::{MachineUpload, RemoteSource};

use super::model::file_tree::terminal_drop_text;
use super::terminal::pane::{Outgoing, TerminalPane};
use super::toast::ProblemKind;
use super::view::WorkspaceView;

/// 원격 머신에서 받는 폴더. Host 는 홈 안의 이미 있는 폴더에만 받는다. 저장소를 어지럽히지 않고, 늘 있고,
/// macOS 가 폴더 접근을 따로 묻지 않는 곳이다. 이름이 겹치면 Host 가 바꾼다.
const REMOTE_DROP_DIRECTORY: &str = "~/Library/Caches";
/// 한 파일 크기 한도(폰 업로드와 같다).
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 하나를 올린다 → 그 Mac 의 경로. 막는다.
fn send_one(upload: &MachineUpload, item: Outgoing) -> Result<String, String> {
    let (name, bytes) = match item {
        Outgoing::Image { extension, bytes } => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            (format!("beamlink-{stamp}.{extension}"), bytes)
        }
        Outgoing::File(path) => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let info = std::fs::metadata(&path).map_err(|e| format!("{name}: {e}"))?;
            if !info.is_file() {
                return Err(trf("%@ is a folder. Only files can be sent.", &[&name]));
            }
            if info.len() > MAX_FILE_BYTES {
                return Err(trf("%@ is larger than 64 MB.", &[&name]));
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
            (name, bytes)
        }
    };
    upload(REMOTE_DROP_DIRECTORY, &name, &bytes).map_err(|e| e.message)
}

/// 차례로 올린다 → (올린 경로들, 실패 문구들). 하나가 실패해도 나머지는 올린다.
fn send_all(upload: &MachineUpload, items: Vec<Outgoing>) -> (Vec<String>, Vec<String>) {
    let (mut sent, mut failed) = (Vec::new(), Vec::new());
    for item in items {
        match send_one(upload, item) {
            Ok(path) => sent.push(path),
            Err(reason) => failed.push(reason),
        }
    }
    (sent, failed)
}

impl WorkspaceView {
    /*
     * Finder 에서 터미널로 끌어 놓기 (사용자 요청 2026-12-23)
     *
     * 변경 전 정책 - 파일 패널에서 끈 항목만 받았다. 다른 앱에서 끌어 온 파일은 터미널에 놓을 수 없었다.
     * 변경 후 정책 - 끌어 온 파일·폴더의 경로를 파일 패널과 같은 규칙(따옴표 처리, 공백으로 잇기, 실행하지 않음)으로
     *   붙여 넣고 그 페인으로 키보드를 옮긴다. 원격 머신 터미널은 파일을 그 Mac 에 올린 뒤 그쪽 경로를 넣는다.
     * 변경 이유 - 바탕화면·Finder 의 파일을 에이전트에게 바로 건네게.
     * 영향 범위 - 터미널 페인의 놓기 처리. 파일 패널 끌어 놓기는 그대로다.
     */
    pub(super) fn drop_external_files(
        &mut self,
        tab: Uuid,
        pane: Uuid,
        files: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = self.terminal_panes.get(&pane).cloned() else {
            return;
        };
        terminal.update(cx, |terminal, cx| terminal.insert_files(files.to_vec(), cx));
        self.focus_pane(tab, pane, cx);
        window.focus(&terminal.read(cx).focus_handle());
        cx.notify();
    }

    /// 원격 머신 페인에 넣은 것을 그 Mac 에 올리고, 올린 경로를 그 터미널에 붙여 넣는다.
    pub(in crate::workspace) fn send_to_machine(
        &mut self,
        machine: Option<&str>,
        pane: &Entity<TerminalPane>,
        cx: &mut Context<Self>,
    ) {
        let items = pane.update(cx, |pane, _| pane.take_outgoing());
        let Some(machine) = machine.filter(|_| !items.is_empty()) else {
            return;
        };
        let name = self
            .machine_name(machine)
            .unwrap_or_else(|| machine.to_string());
        let upload = self
            .machines()
            .and_then(|m| m.backend(&RemoteSource::Machine(machine.to_string()), "~"))
            .and_then(|backend| backend.upload);
        let Some(upload) = upload else {
            self.report_problem(
                ProblemKind::Error,
                tr("Couldn't send the file"),
                Some(trf("%@ is not connected.", &[&name])),
                cx,
            );
            return;
        };
        self.show_notice(trf("Sending to %@…", &[&name]), None, cx);
        let pane = pane.downgrade();
        cx.spawn(async move |view, cx| {
            let (sent, failed) = cx
                .background_executor()
                .spawn(async move { send_all(&upload, items) })
                .await;
            // 그사이 탭을 닫았으면 넣을 곳이 없다.
            if !sent.is_empty() {
                let _ = pane.update(cx, |pane, cx| pane.paste(&terminal_drop_text(&sent), cx));
            }
            if !failed.is_empty() {
                let _ = view.update(cx, |view, cx| {
                    view.report_problem(
                        ProblemKind::Error,
                        tr("Couldn't send the file"),
                        Some(failed.join("\n")),
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ext::bridge::BridgeError;

    type Calls = Arc<Mutex<Vec<(String, String, usize)>>>;

    /// 받은 것을 적고 `/remote/<이름>` 을 돌려주는 가짜 업로드(이름이 `refuse` 로 시작하면 거절).
    fn fake_upload() -> (MachineUpload, Calls) {
        let calls: Calls = Arc::default();
        let log = calls.clone();
        let upload: MachineUpload = Arc::new(move |directory: &str, name: &str, bytes: &[u8]| {
            if name.starts_with("refuse") {
                return Err(BridgeError::new("write-failed", "no space"));
            }
            log.lock()
                .unwrap()
                .push((directory.into(), name.into(), bytes.len()));
            Ok(format!("/remote/{name}"))
        });
        (upload, calls)
    }

    #[test]
    fn files_and_images_go_up_and_failures_do_not_stop_the_rest() {
        let dir = std::env::temp_dir().join(format!("bl-terminal-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("a b.txt"), "hello").unwrap();
        std::fs::write(dir.join("refuse.txt"), "x").unwrap();
        // 자리만 차지하지 않는 큰 파일(sparse).
        std::fs::File::create(dir.join("big.bin"))
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        let (upload, calls) = fake_upload();
        let (sent, failed) = send_all(
            &upload,
            vec![
                Outgoing::File(dir.join("folder")),
                Outgoing::File(dir.join("big.bin")),
                Outgoing::File(dir.join("missing.txt")),
                Outgoing::File(dir.join("refuse.txt")),
                Outgoing::File(dir.join("a b.txt")),
                Outgoing::Image {
                    extension: "png",
                    bytes: vec![1, 2, 3],
                },
            ],
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(failed.len(), 4, "{failed:?}");
        assert_eq!(failed[3], "no space");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], "/remote/a b.txt");
        assert!(sent[1].starts_with("/remote/beamlink-") && sent[1].ends_with(".png"));
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls[0],
            (REMOTE_DROP_DIRECTORY.into(), "a b.txt".into(), 5)
        );
        assert_eq!(
            (calls[1].0.as_str(), calls[1].2),
            (REMOTE_DROP_DIRECTORY, 3)
        );
    }
}
