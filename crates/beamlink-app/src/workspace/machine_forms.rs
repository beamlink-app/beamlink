//! 원격 머신·SSH Connection 추가·편집 폼(원격 머신 5단계). 창 안 대화상자([`super::dialog`])의 한 종류.
//!
//! - 머신: 이름·주소·포트(기본 8484)·지문. 검사는 `MachineBook::upsert_machine`·`edit_machine`. 더하면 그 묶음을
//!   펴고 바로 붙는다 — 토큰이 없으니 상대 Mac 에 이 Mac 승인 요청이 뜬다(승인 대기).
//! - Connection: 이름·대상·사용자·포트·신원 파일. 검사는 `MachineBook::add_connection`. 이번 단계는 목록에만 둔다.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, Focusable as _, FontWeight, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::l10n::{tr, trf};
use crate::remote::link::MachineProbe;
use crate::remote::machines::{BookError, DEFAULT_PORT, SshConnection};
use crate::remote::sections::{self, Target};
use crate::remote::ssh::SshProbe;
use crate::text_field::TextField;

use super::dialog::Dialog;
use super::machine_hub::Machines;
use super::style::colors::UiColors;
use super::style::metrics::{Sizes, base};
use super::view::WorkspaceView;

pub struct MachineForm {
    /// 고치는 머신 id(None = 새로 더함).
    pub editing: Option<String>,
    pub name: Entity<TextField>,
    pub host: Entity<TextField>,
    pub port: Entity<TextField>,
    pub fingerprint: Entity<TextField>,
    pub error: Option<String>,
    /// '연결 시험' 결과(없으면 아직 안 함).
    pub probe: Option<ProbeStatus>,
    /// 시험 번호 — 늦게 끝난 옛 시험이 새 결과를 덮지 않게.
    pub probe_seq: u64,
}

pub struct ConnectionForm {
    /// 고치는 Connection id(None = 새로 더함).
    pub editing: Option<String>,
    pub name: Entity<TextField>,
    pub target: Entity<TextField>,
    pub user: Entity<TextField>,
    pub port: Entity<TextField>,
    pub identity: Entity<TextField>,
    pub error: Option<String>,
    pub probe: Option<ProbeStatus>,
    pub probe_seq: u64,
}

/// 폼의 '연결 시험' 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeStatus {
    Testing,
    Ok(String),
    Failed(String),
}

/// 머신 시험 결과 → 폼 문구.
pub fn machine_probe_status(result: &MachineProbe) -> ProbeStatus {
    match result {
        MachineProbe::Reachable => {
            ProbeStatus::Ok(tr("Connected — the certificate fingerprint matches."))
        }
        MachineProbe::FingerprintMismatch => ProbeStatus::Failed(tr(
            "Reached BeamLink, but the fingerprint doesn't match that Mac.",
        )),
        MachineProbe::Timeout => ProbeStatus::Failed(tr("No answer within 5 seconds.")),
        MachineProbe::InvalidFingerprint => ProbeStatus::Failed(tr(
            "Enter the 64-digit certificate fingerprint shown on that Mac.",
        )),
        MachineProbe::Unreachable(reason) => {
            ProbeStatus::Failed(trf("Couldn't connect: %@", &[reason.as_str()]))
        }
    }
}

/// SSH 시험 결과 → 폼 문구.
pub fn ssh_probe_status(result: &SshProbe) -> ProbeStatus {
    match result {
        SshProbe::Ok => ProbeStatus::Ok(tr("Connected — sign-in works.")),
        SshProbe::HostKeyUnknown => ProbeStatus::Failed(tr(
            "New host key — open it once in a terminal to accept the key.",
        )),
        SshProbe::HostKeyChanged => ProbeStatus::Failed(tr(
            "The host key changed — check the server before connecting.",
        )),
        SshProbe::AuthNeeded => ProbeStatus::Failed(tr(
            "Server reached, but it needs a password or key. The terminal will ask for it.",
        )),
        SshProbe::Unreachable(reason) => {
            ProbeStatus::Failed(trf("Couldn't connect: %@", &[reason.as_str()]))
        }
    }
}

/// 목록 검사 실패의 사용자 문구.
pub fn book_error_text(error: &BookError) -> String {
    tr(match error {
        BookError::InvalidHost => "Enter a valid address.",
        BookError::InvalidPort => "Enter a valid port.",
        BookError::InvalidFingerprint => {
            "Enter the 64-digit certificate fingerprint shown on that Mac."
        }
        BookError::InvalidTarget => "Enter a valid SSH host, user and key file.",
        BookError::Duplicate => "This is already in the list.",
    })
}

/// 포트 칸: 비면 `fallback`, 1~65535 가 아니면 Err.
pub fn parse_port(text: &str, fallback: Option<u16>) -> Result<Option<u16>, BookError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(fallback);
    }
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(Some(port)),
        _ => Err(BookError::InvalidPort),
    }
}

/// Tab 다음 칸 순번: 끝에서 처음으로 돌고, 포커스가 없으면 첫 칸(Shift-Tab 이면 마지막 칸).
fn next_field(current: Option<usize>, count: usize, backwards: bool) -> usize {
    match (current, backwards) {
        (None, false) => 0,
        (None, true) => count - 1,
        (Some(i), false) => (i + 1) % count,
        (Some(i), true) => (i + count - 1) % count,
    }
}

fn optional(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

impl WorkspaceView {
    /// 머신 추가(`editing` 없음)·편집 폼을 연다.
    pub(super) fn open_machine_form(
        &mut self,
        editing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = editing
            .as_deref()
            .and_then(|id| self.machines()?.book().machine(id).cloned());
        let value = |pick: &dyn Fn(&crate::remote::machines::Machine) -> String| {
            existing.as_ref().map(pick).unwrap_or_default()
        };
        let name = self.new_field(
            tr("Name (optional)"),
            &value(&|m| m.name.clone()),
            window,
            cx,
        );
        let host = self.new_field(
            tr("IP address or host name"),
            &value(&|m| m.host.clone()),
            window,
            cx,
        );
        let port = self.new_field(
            DEFAULT_PORT.to_string(),
            &value(&|m| m.port.to_string()),
            window,
            cx,
        );
        let fingerprint = self.new_field(
            "AB:CD:…".into(),
            &value(&|m| m.fingerprint.clone()),
            window,
            cx,
        );
        window.focus(&host.focus_handle(cx));
        self.dialog = Some(Dialog::Machine(Box::new(MachineForm {
            editing,
            name,
            host,
            port,
            fingerprint,
            error: None,
            probe: None,
            probe_seq: 0,
        })));
        cx.notify();
    }

    /// SSH Connection 추가·편집 폼을 연다.
    pub(super) fn open_connection_form(
        &mut self,
        editing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = editing
            .as_deref()
            .and_then(|id| self.machines()?.book().connection(id).cloned());
        let value = |pick: &dyn Fn(&SshConnection) -> String| {
            existing.as_ref().map(pick).unwrap_or_default()
        };
        let name = self.new_field(
            tr("Name (optional)"),
            &value(&|c| c.name.clone()),
            window,
            cx,
        );
        let target = self.new_field(
            tr("Host or ~/.ssh/config alias"),
            &value(&|c| c.target.clone()),
            window,
            cx,
        );
        let user = self.new_field(
            tr("Optional"),
            &value(&|c| c.user.clone().unwrap_or_default()),
            window,
            cx,
        );
        let port = self.new_field(
            "22".into(),
            &value(&|c| c.port.map(|p| p.to_string()).unwrap_or_default()),
            window,
            cx,
        );
        let identity = self.new_field(
            "~/.ssh/id_ed25519".into(),
            &value(&|c| c.identity_file.clone().unwrap_or_default()),
            window,
            cx,
        );
        window.focus(&target.focus_handle(cx));
        self.dialog = Some(Dialog::Connection(Box::new(ConnectionForm {
            editing,
            name,
            target,
            user,
            port,
            identity,
            error: None,
            probe: None,
            probe_seq: 0,
        })));
        cx.notify();
    }

    /*
     * 머신 추가·편집 확인 (원격 머신 5단계)
     *
     * 변경 전 정책 - (새 기능) 원격 머신을 더할 수 없었다.
     * 변경 후 정책 - 주소·포트·지문을 목록 검사로 확인하고, 틀리면 폼을 그대로 두고 사유를 보인다. 새로 더하면 그
     *   머신 묶음을 펴고 바로 붙는다(토큰이 없어 상대 Mac 에 승인 요청 — 승인 대기). 같은 지문이면 그 머신을 갱신한다.
     *   편집으로 주소·지문이 바뀌면 지금 연결을 끊고 다음 연결부터 새 값으로.
     * 변경 이유 - 직접 추가 → 상대 Mac 승인 → 토큰 Keychain(사용자 확정 흐름).
     * 영향 범위 - `workspace-machines.json`, 그 머신 연결 시작.
     */
    pub(super) fn submit_machine_form(&mut self, mut form: MachineForm, cx: &mut Context<Self>) {
        let Some(machines) = self.machines() else {
            return;
        };
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_string();
        let (name, host, fingerprint) =
            (text(&form.name), text(&form.host), text(&form.fingerprint));
        let result = parse_port(&text(&form.port), Some(DEFAULT_PORT)).and_then(|port| {
            let port = port.unwrap_or(DEFAULT_PORT);
            match &form.editing {
                Some(id) => machines
                    .edit_machine(id, &name, &host, port, &fingerprint)
                    .map(|()| id.clone()),
                None => machines.add_machine(&name, &host, port, &fingerprint),
            }
        });
        match result {
            Ok(id) => {
                if form.editing.is_none() {
                    self.open_and_connect(&machines, &id);
                }
            }
            Err(error) => {
                form.error = Some(book_error_text(&error));
                self.dialog = Some(Dialog::Machine(Box::new(form)));
            }
        }
        cx.notify();
    }

    /// 머신 묶음을 펴고 붙는다(새로 더한 머신 — 승인 요청이 그 Mac 에 뜬다).
    pub(super) fn open_and_connect(&mut self, machines: &std::sync::Arc<Machines>, id: &str) {
        let key = format!("open:{}", Target::Machine(id.to_string()).collapse_key());
        if !self.sidebar.collapsed.contains(&key) {
            let _ = sections::toggle(
                &Target::Machine(id.to_string()),
                &mut self.sidebar.collapsed,
            );
            self.save_sidebar();
        }
        self.machines_started.insert(id.to_string());
        machines.want(id);
    }

    /// Connection 추가·편집 확인. 틀리면 폼을 그대로 두고 사유를 보인다.
    pub(super) fn submit_connection_form(
        &mut self,
        mut form: ConnectionForm,
        cx: &mut Context<Self>,
    ) {
        let Some(machines) = self.machines() else {
            return;
        };
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_string();
        let target = text(&form.target);
        let name = optional(&text(&form.name)).unwrap_or_else(|| target.clone());
        let added_at = form
            .editing
            .as_deref()
            .and_then(|id| machines.book().connection(id).map(|c| c.added_at))
            .unwrap_or_else(super::model::projects::now_reference_seconds);
        let result = parse_port(&text(&form.port), None).and_then(|port| {
            machines.save_connection(SshConnection {
                id: form
                    .editing
                    .clone()
                    .unwrap_or_else(Machines::new_connection_id),
                name,
                target,
                user: optional(&text(&form.user)),
                port,
                identity_file: optional(&text(&form.identity)),
                added_at,
            })
        });
        if let Err(error) = result {
            form.error = Some(book_error_text(&error));
            self.dialog = Some(Dialog::Connection(Box::new(form)));
        }
        cx.notify();
    }

    /*
     * 폼 칸 이동 (Tab·Shift-Tab)
     *
     * 변경 전 정책 - 머신·Connection 폼에서 Tab 이 아무 일도 하지 않아, 이어 친 값이 모두 한 칸에 붙었다.
     * 변경 후 정책 - 폼이 열려 있으면 Tab 은 다음 칸, Shift-Tab 은 이전 칸으로 키보드 포커스를 옮긴다(끝에서는
     *   처음으로 돈다). 포커스가 어느 칸에도 없으면 첫 칸으로.
     * 변경 이유 - VM E2E(2026-12-12)에서 폼을 키보드로 채울 수 없었다(macOS 폼의 기본 동작).
     * 영향 범위 - 머신·Connection 추가·편집 폼의 Tab 키만. 다른 대화상자는 그대로.
     */
    pub(super) fn form_tab(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let fields: Vec<Entity<TextField>> = match &self.dialog {
            Some(Dialog::Machine(form)) => vec![
                form.name.clone(),
                form.host.clone(),
                form.port.clone(),
                form.fingerprint.clone(),
            ],
            Some(Dialog::Connection(form)) => vec![
                form.name.clone(),
                form.target.clone(),
                form.user.clone(),
                form.port.clone(),
                form.identity.clone(),
            ],
            _ => return false,
        };
        let current = fields
            .iter()
            .position(|field| field.focus_handle(cx).is_focused(window));
        let next = next_field(current, fields.len(), backwards);
        window.focus(&fields[next].focus_handle(cx));
        cx.notify();
        true
    }

    /*
     * 폼의 '연결 시험' (사용자 요청 2026-12-12)
     *
     * 변경 전 정책 - 머신·SSH 연결 폼은 추가·저장만 있었다(맞는지는 추가한 뒤 써 봐야 알았다).
     * 변경 후 정책 - '연결 시험' 을 누르면 지금 칸 값으로 백그라운드에서 시험하고(머신: QUIC 핸드셰이크·지문,
     *   SSH: BatchMode ssh) 결과를 폼 아래 한 줄로 보인다. 저장하지 않는다. 시험 중 다시 누르면 새 시험이 이기고,
     *   그 사이 폼을 닫거나 다른 폼을 열면 결과는 버린다.
     * 변경 이유 - 추가하기 전에 주소·지문·사용자·키가 맞는지 확인하고 싶다.
     * 영향 범위 - 머신·SSH 연결 추가·편집 폼. 목록·연결 동작은 그대로.
     */
    pub(super) fn test_form_connection(&mut self, cx: &mut Context<Self>) {
        enum Job {
            Machine(String, u16, String),
            Ssh(SshConnection),
        }
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_string();
        let job = match &self.dialog {
            Some(Dialog::Machine(form)) => {
                match parse_port(&text(&form.port), Some(DEFAULT_PORT)) {
                    Ok(port) => Ok(Job::Machine(
                        text(&form.host),
                        port.unwrap_or(DEFAULT_PORT),
                        text(&form.fingerprint),
                    )),
                    Err(e) => Err(e),
                }
            }
            Some(Dialog::Connection(form)) => match parse_port(&text(&form.port), None) {
                Ok(port) => Ok(Job::Ssh(SshConnection {
                    id: String::new(),
                    name: String::new(),
                    target: text(&form.target),
                    user: optional(&text(&form.user)),
                    port,
                    identity_file: optional(&text(&form.identity)),
                    added_at: 0.0,
                })),
                Err(e) => Err(e),
            },
            _ => return,
        };
        let status = match &job {
            Ok(Job::Machine(host, ..)) if host.is_empty() => Some(ProbeStatus::Failed(
                book_error_text(&BookError::InvalidHost),
            )),
            Ok(_) => None,
            Err(e) => Some(ProbeStatus::Failed(book_error_text(e))),
        };
        let seq = match &mut self.dialog {
            Some(Dialog::Machine(form)) => {
                form.probe_seq += 1;
                form.probe = Some(status.clone().unwrap_or(ProbeStatus::Testing));
                form.probe_seq
            }
            Some(Dialog::Connection(form)) => {
                form.probe_seq += 1;
                form.probe = Some(status.clone().unwrap_or(ProbeStatus::Testing));
                form.probe_seq
            }
            _ => return,
        };
        cx.notify();
        let Ok(job) = job else {
            return;
        };
        if status.is_some() {
            return;
        }
        let work = cx.background_executor().spawn(async move {
            match job {
                Job::Machine(host, port, fingerprint) => {
                    machine_probe_status(&crate::remote::link::probe(&host, port, &fingerprint))
                }
                Job::Ssh(connection) => match crate::remote::ssh::probe(&connection) {
                    Ok(result) => ssh_probe_status(&result),
                    Err(_) => ProbeStatus::Failed(book_error_text(&BookError::InvalidTarget)),
                },
            }
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                let slot = match &mut view.dialog {
                    Some(Dialog::Machine(form)) if form.probe_seq == seq => &mut form.probe,
                    Some(Dialog::Connection(form)) if form.probe_seq == seq => &mut form.probe,
                    _ => return,
                };
                *slot = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    /// 폼 카드: 제목, (라벨, 칸) 줄, 오류, 시험 결과, 연결 시험·취소·확인.
    #[allow(
        clippy::too_many_arguments,
        reason = "render helper takes the shared style values"
    )]
    pub(super) fn form_card(
        &self,
        title: String,
        rows: Vec<(String, Entity<TextField>)>,
        error: Option<&String>,
        probe: Option<&ProbeStatus>,
        ok: String,
        colors: &UiColors,
        sizes: Sizes,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let row_h = sizes.px(base::CONTROL_MEDIUM + 4.0);
        let mut card = div()
            .w(sizes.px(440.0))
            .flex()
            .flex_col()
            .gap(sizes.spacing(4))
            .child(
                div()
                    .text_size(sizes.px(base::FONT_HEADLINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        for (label, field) in rows {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(sizes.spacing(3))
                    .child(
                        div()
                            .w(sizes.px(80.0))
                            .flex_none()
                            .text_size(sizes.px(base::FONT_FOOTNOTE))
                            .text_color(colors.fg_dim)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(row_h)
                            .px(sizes.spacing(3))
                            .flex()
                            .items_center()
                            .rounded(sizes.px(base::RADIUS_MD))
                            .bg(colors.surface)
                            .border_1()
                            .border_color(colors.border)
                            .text_size(sizes.px(base::FONT_BODY))
                            .child(field),
                    ),
            );
        }
        card.when_some(error, |card, error| {
            card.child(
                div()
                    .text_size(sizes.px(base::FONT_CAPTION))
                    .text_color(colors.danger)
                    .child(error.clone()),
            )
        })
        .when_some(probe, |card, probe| {
            let (text, color) = match probe {
                ProbeStatus::Testing => (tr("Testing…"), colors.fg_dim),
                ProbeStatus::Ok(text) => (text.clone(), colors.fg),
                ProbeStatus::Failed(text) => (text.clone(), colors.danger),
            };
            card.child(
                div()
                    .text_size(sizes.px(base::FONT_CAPTION))
                    .text_color(color)
                    .child(text),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(sizes.spacing(2))
                .child(
                    Self::button("form-test", tr("Test Connection"), false, colors, sizes)
                        .on_click(cx.listener(|view, _, _, cx| view.test_form_connection(cx))),
                )
                .child(div().flex_1())
                .child(
                    Self::button("form-cancel", tr("Cancel"), false, colors, sizes)
                        .on_click(cx.listener(|view, _, _, cx| view.close_dialog(cx))),
                )
                .child(
                    Self::button("form-ok", ok, true, colors, sizes)
                        .on_click(cx.listener(|view, _, _, cx| view.confirm_dialog(cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_default_when_empty_and_refuse_junk() {
        assert_eq!(parse_port("", Some(8484)), Ok(Some(8484)));
        assert_eq!(parse_port(" ", None), Ok(None));
        assert_eq!(parse_port("9000", Some(8484)), Ok(Some(9000)));
        assert_eq!(parse_port("0", None), Err(BookError::InvalidPort));
        assert_eq!(parse_port("70000", None), Err(BookError::InvalidPort));
        assert_eq!(parse_port("abc", None), Err(BookError::InvalidPort));
    }

    #[test]
    fn tab_cycles_through_the_fields() {
        assert_eq!(next_field(None, 4, false), 0);
        assert_eq!(next_field(None, 4, true), 3);
        assert_eq!(next_field(Some(1), 4, false), 2);
        assert_eq!(next_field(Some(3), 4, false), 0, "wraps to the first");
        assert_eq!(next_field(Some(0), 4, true), 3, "wraps to the last");
    }
}
