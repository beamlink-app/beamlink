//! 사이드바 Connection(SSH 접속 목록) — 누르면 이 Mac 런타임에 ssh 터미널 탭을 하나 띄운다.
//!
//! Connection 은 접속 북마크일 뿐이다: 누를 때마다 새 탭에서 `terminal.create {cwd: 이 Mac 홈, command: ssh …,
//! label: 연결 이름}`. 세션은 보통 이 Mac 세션이라 런타임이 붙잡는다(앱을 꺼도 남음). 목록은 각 BeamLink 머신마다
//! 따로이며 동기화하지 않는다.

use gpui::Context;

use crate::l10n::tr;
use crate::remote::machines::SshConnection;
use crate::remote::ssh::{self, SshError};

use super::session_requests::Placement;
use super::view::WorkspaceView;

/// Connection 을 눌렀을 때 런타임에 보낼 새 세션 요청.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRequest {
    /// 이 Mac 홈(ssh 는 원격 홈에서 시작한다).
    pub cwd: String,
    /// 탭·세션 이름(연결 이름).
    pub label: String,
    /// 새 셸에서 돌릴 ssh 명령 한 줄.
    pub command: String,
}

/// Connection → 새 세션 요청. 연결 값이 검사를 통과하지 못하면 만들지 않는다.
pub fn connection_request(
    connection: &SshConnection,
    home: &str,
) -> Result<ConnectionRequest, SshError> {
    Ok(ConnectionRequest {
        cwd: home.to_string(),
        label: connection.name.clone(),
        command: ssh::terminal_command(connection)?,
    })
}

impl WorkspaceView {
    /*
     * Connection 열기 (원격 머신 — Connection 축소)
     *
     * 변경 전 정책 - Connection 아래에 등록 폴더 > ssh 세션 계층이 있었고, 폴더별 새 세션·다시 접속·파일 트리·에디터·
     *   git 패널을 ssh 로 제공했으며 세션↔Connection 대응을 목록 파일에 남겼다.
     * 변경 후 정책 - Connection 은 접속 목록일 뿐이다. 누르면(또는 메뉴 "새 탭으로 접속") 이 Mac 런타임에
     *   `terminal.create {cwd: 이 Mac 홈, command: ssh …(접속만), label: 연결 이름}` 을 보내고, 답이 오면 지금 보는 이 Mac
     *   폴더(원격 머신 범위를 보고 있으면 홈)의 탭 끝에 둔다. 누를 때마다 새 탭이다. 대응은 어디에도 남기지 않는다.
     * 변경 이유 - 사용자 정정: Connection = SSH 접속 목록(북마크).
     * 영향 범위 - 사이드바 Connection 줄의 클릭·메뉴. 원격 머신·이 Mac 세션 동작은 그대로.
     */
    pub(super) fn open_connection(&mut self, connection: &str, cx: &mut Context<Self>) {
        let Some(found) = self
            .machines()
            .and_then(|m| m.book().connection(connection).cloned())
        else {
            return;
        };
        let request = match connection_request(&found, &self.home) {
            Ok(request) => request,
            Err(_) => {
                self.report_problem(
                    super::toast::ProblemKind::Error,
                    tr("Couldn't create a session"),
                    Some(tr("The SSH connection settings are not valid.")),
                    cx,
                );
                return;
            }
        };
        // 탭은 지금 보는 이 Mac 폴더에 둔다(원격 머신 범위면 이 Mac 홈).
        let viewing_remote = self
            .arrangement
            .active_scope
            .as_deref()
            .is_some_and(|s| super::machine_hub::parse_remote_scope(s).is_some());
        let scope = self
            .arrangement
            .active_scope
            .clone()
            .filter(|s| !s.is_empty() && super::machine_hub::parse_remote_scope(s).is_none())
            .unwrap_or_else(|| self.home.clone());
        let sent = self.send_create(
            Some(request.cwd),
            Some(scope.clone()),
            Placement::End,
            Some(request.label),
            Some(request.command),
            None,
            cx,
        );
        /*
         * 원격 범위에서 Connection 열기
         *
         * 변경 전 정책 - 원격 머신 범위를 보고 있으면 새 ssh 탭을 이 Mac 홈 범위에 만들기만 하고 화면은 그대로
         *   원격 범위에 두었다.
         * 변경 후 정책 - 요청을 보냈으면 화면을 그 이 Mac 범위(홈)로 옮겨 새 탭이 바로 보이게 한다.
         * 변경 이유 - VM 두 대 E2E(2026-12-12)에서 원격 범위에서 누르면 ssh 세션은 생기는데 탭이 보이지 않아
         *   아무 일도 안 일어난 것처럼 보였다.
         * 영향 범위 - 원격 머신 범위를 보는 중 Connection 을 눌렀을 때만. 이 Mac 범위에서는 그대로.
         */
        if sent && viewing_remote {
            self.set_active_folder(Some(scope), cx);
        }
    }

    /*
     * Connection 아래 ssh 탭 묶기
     *
     * 변경 전 정책 - ssh 탭은 만든 폴더(또는 홈)의 탭 목록에만 보였고 Connection 줄 아래에는 아무것도 없었다.
     * 변경 후 정책 - 탭이 보여 주는 이 Mac 세션의 실행 명령이 그 Connection 의 ssh 명령과 같으면 그 Connection
     *   줄 아래에 묶어 보이고, 폴더 탭 목록에서는 뺀다. 대응은 저장하지 않는다(세션 명령으로 그때그때 맞춘다).
     *   새 탭은 줄 끝 + 단추로 연다(2026-12-16).
     * 변경 이유 - 누를 때마다 탭만 늘어나 어느 연결의 탭인지 보이지 않았다.
     * 영향 범위 - 사이드바 Connection 줄 아래·폴더 탭 목록. 탭 줄(위)·세션은 그대로.
     */
    /// 이 Connection 의 ssh 탭(탭 줄 순서).
    pub(super) fn connection_tabs(&self, connection: &str) -> Vec<super::model::state::Tab> {
        let Some(command) = self
            .machines()
            .and_then(|m| m.book().connection(connection).cloned())
            .and_then(|c| ssh::terminal_command(&c).ok())
        else {
            return Vec::new();
        };
        self.arrangement
            .tabs
            .iter()
            .filter(|tab| self.tab_runs(tab, &command))
            .cloned()
            .collect()
    }

    /// 어느 Connection 의 ssh 탭인가(폴더 탭 목록에서 빼려고).
    pub(super) fn is_connection_tab(&self, tab: &super::model::state::Tab) -> bool {
        let Some(machines) = self.machines() else {
            return false;
        };
        machines
            .book()
            .connections
            .iter()
            .filter_map(|c| ssh::terminal_command(c).ok())
            .any(|command| self.tab_runs(tab, &command))
    }

    fn tab_runs(&self, tab: &super::model::state::Tab, command: &str) -> bool {
        tab.root
            .leaves()
            .into_iter()
            .filter_map(|(_, c)| c.terminal_id())
            .filter_map(|id| self.sessions.get(id))
            .any(|s| s.command.as_deref().map(str::trim) == Some(command.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamlink_protocol::Json;

    fn server() -> SshConnection {
        SshConnection {
            id: "C1".into(),
            name: "Dev Server".into(),
            target: "dev".into(),
            user: Some("me".into()),
            port: Some(2222),
            identity_file: None,
            added_at: 0.0,
        }
    }

    /// 클릭 → `terminal.create` 요청 모양: cwd = 이 Mac 홈, label = 연결 이름, command = 접속만 하는 ssh 명령.
    #[test]
    fn clicking_a_connection_asks_the_runtime_for_an_ssh_session() {
        let request = connection_request(&server(), "/Users/me").unwrap();
        assert_eq!(request.cwd, "/Users/me");
        assert_eq!(request.label, "Dev Server");
        assert_eq!(request.command, ssh::terminal_command(&server()).unwrap());
        // 접속만 한다: 대상 뒤에는 토큰을 둔 채 원격 로그인 셸로 바꾸는 명령만 온다(폴더 이동 없음).
        assert!(
            request
                .command
                .contains("-- dev \"env LC_BEAMLINK_STATUS_TOKEN=$LC_BEAMLINK_STATUS_TOKEN ")
                && request.command.ends_with(" -l'\""),
            "connect only: {}",
            request.command
        );

        let fields = super::super::session_requests::create_fields(
            Some(request.cwd.clone()),
            Some(request.label.clone()),
            Some(request.command.clone()),
        );
        let get = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("cwd"), Some(Json::String("/Users/me".into())));
        assert_eq!(get("label"), Some(Json::String("Dev Server".into())));
        assert_eq!(get("command"), Some(Json::String(request.command)));
        assert!(get("cols").is_some() && get("rows").is_some());

        // 옵션으로 읽힐 수 있는 대상은 요청을 만들지 않는다.
        let mut bad = server();
        bad.target = "-oProxyCommand=sh".into();
        assert_eq!(
            connection_request(&bad, "/Users/me"),
            Err(SshError::InvalidConnection)
        );
    }
}
