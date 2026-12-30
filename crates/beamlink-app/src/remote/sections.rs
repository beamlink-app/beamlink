//! 사이드바 맨 위 묶음: 이 Mac · 원격 머신(Machine) · Connection(SSH).
//!
//! 그 아래(그룹 > 프로젝트 > 워크트리 > 세션)는 각 머신이 자기 사이드바 상태로 그린다 — 그룹은 그 머신에
//! 귀속된다. 여기서는 맨 위 줄의 순서·이름·상태·펼침만 정한다. 펼침은 이 Mac 의 사이드바 접힘 집합에
//! `m:<id>` 키로 남는다(저장 형식 그대로). Connection 은 SSH 접속 목록 항목이라 펼침·상태가 없다.

use std::collections::{BTreeSet, HashMap};

use super::machines::MachineBook;

/// 이 Mac 묶음의 접힘 키.
pub const LOCAL_KEY: &str = "m:local";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Target {
    Local,
    Machine(String),
    Connection(String),
}

impl Target {
    pub fn collapse_key(&self) -> String {
        match self {
            Self::Local => LOCAL_KEY.into(),
            Self::Machine(id) => format!("m:{id}"),
            Self::Connection(id) => format!("c:{id}"),
        }
    }
}

/// 연결 상태(이 Mac 은 늘 Connected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkStatus {
    #[default]
    Disconnected,
    Connecting,
    /// 상대 Mac 의 페어링 승인을 기다린다.
    AwaitingApproval,
    Connected,
    /// 사용자가 무언가 해야 한다(인증서 바뀜·차단·다시 페어링).
    NeedsAttention,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub target: Target,
    pub name: String,
    /// 주소 한 줄(이 Mac 은 빈 값).
    pub detail: String,
    pub status: LinkStatus,
    pub open: bool,
}

/*
 * 사이드바 맨 위 Machine 묶음
 *
 * 변경 전 정책 - 사이드바 맨 위는 그룹(이 Mac 프로젝트만)이었다.
 * 변경 후 정책 - 그 위에 머신 묶음을 둔다: 이 Mac 이 늘 맨 위, 그 뒤 등록한 머신(등록 순), 그 뒤 Connection
 *   (등록 순). 원격 머신이 하나도 없으면 묶음 없이 지금처럼(이 Mac 묶음 줄을 그리지 않는다). 원격 묶음은
 *   처음에 접혀 있고, 펼치면 연결한다(펼침 = 접힘 집합에 키가 없음 — 원격은 반대로 `open:` 키로 기억).
 *   검색 중에는 연결된 묶음만 편다(연결 안 된 머신은 내용을 모른다).
 * 변경 이유 - 원격 머신 작업(사용자 확인 2026-12-12: Machine > 그룹 > 프로젝트 > 워크트리 > 세션).
 * 영향 범위 - 사이드바 맨 위 줄. 이 Mac 의 그룹·프로젝트 상태와 저장 형식은 그대로.
 *
 * Connection 줄 (Connection 축소)
 * 변경 전 정책 - Connection 도 머신처럼 펼침(`open:c:<id>`)·연결 상태를 가졌고 펼치면 폴더·세션이 보였다.
 * 변경 후 정책 - Connection 은 이름·주소만 가진 목록 항목이다: 늘 접힘(`open` false)·상태 기본값, 펼침 키를 읽지도
 *   쓰지도 않는다([`toggle`] 은 Connection 에 아무것도 하지 않는다).
 * 변경 이유 - 사용자 정정: Connection = SSH 접속 목록(누르면 새 ssh 탭).
 * 영향 범위 - 사이드바 Connection 줄의 펼침·상태 점.
 */
pub fn sections(
    book: &MachineBook,
    statuses: &HashMap<Target, LinkStatus>,
    collapsed: &BTreeSet<String>,
    searching: bool,
    local_name: &str,
) -> Vec<Section> {
    if book.machines.is_empty() && book.connections.is_empty() {
        return Vec::new();
    }
    let status = |target: &Target| statuses.get(target).copied().unwrap_or_default();
    // 원격은 기본이 접힘이라 "펼친" 것을 `open:` 접두 키로 기억한다.
    let remote_open = |target: &Target| {
        let connected = status(target) == LinkStatus::Connected;
        if searching {
            return connected;
        }
        collapsed.contains(&format!("open:{}", target.collapse_key()))
    };
    let mut out = vec![Section {
        target: Target::Local,
        name: local_name.to_string(),
        detail: String::new(),
        status: LinkStatus::Connected,
        open: searching || !collapsed.contains(LOCAL_KEY),
    }];
    for machine in &book.machines {
        let target = Target::Machine(machine.id.clone());
        out.push(Section {
            name: machine.name.clone(),
            detail: if machine.port == super::machines::DEFAULT_PORT {
                machine.host.clone()
            } else {
                format!("{}:{}", machine.host, machine.port)
            },
            status: status(&target),
            open: remote_open(&target),
            target,
        });
    }
    for connection in &book.connections {
        let target = Target::Connection(connection.id.clone());
        let address = match &connection.user {
            Some(user) => format!("{user}@{}", connection.target),
            None => connection.target.clone(),
        };
        out.push(Section {
            name: connection.name.clone(),
            detail: match connection.port {
                Some(port) => format!("{address}:{port}"),
                None => address,
            },
            status: LinkStatus::default(),
            open: false,
            target,
        });
    }
    out
}

/// 펼침 토글. 원격 머신을 펼쳤으면 true(호출자가 연결을 시작한다). Connection 은 펼침이 없다.
pub fn toggle(target: &Target, collapsed: &mut BTreeSet<String>) -> bool {
    match target {
        Target::Local => {
            if !collapsed.remove(LOCAL_KEY) {
                collapsed.insert(LOCAL_KEY.into());
            }
            false
        }
        Target::Connection(_) => false,
        remote => {
            let key = format!("open:{}", remote.collapse_key());
            if collapsed.remove(&key) {
                false
            } else {
                collapsed.insert(key);
                true
            }
        }
    }
}

/// 목록에서 빠진 머신의 펼침 키를 거둔다.
pub fn forget(target: &Target, collapsed: &mut BTreeSet<String>) {
    collapsed.remove(&format!("open:{}", target.collapse_key()));
}

#[cfg(test)]
mod tests {
    use super::super::machines::SshConnection;
    use super::*;

    const FP: &str = "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";

    fn book() -> MachineBook {
        let mut book = MachineBook::default();
        book.upsert_machine(
            "M1".into(),
            "Studio",
            "office.example.ts.net",
            8484,
            FP,
            1.0,
        )
        .unwrap();
        book.add_connection(SshConnection {
            id: "C1".into(),
            name: "Server".into(),
            target: "dev".into(),
            user: Some("me".into()),
            port: Some(2222),
            identity_file: None,
            added_at: 2.0,
        })
        .unwrap();
        book
    }

    #[test]
    fn no_remote_targets_means_no_machine_level() {
        let none = sections(
            &MachineBook::default(),
            &HashMap::new(),
            &BTreeSet::new(),
            false,
            "This Mac",
        );
        assert!(none.is_empty());
    }

    #[test]
    fn local_first_then_machines_then_connections_remote_starts_closed() {
        let list = sections(
            &book(),
            &HashMap::new(),
            &BTreeSet::new(),
            false,
            "This Mac",
        );
        let order: Vec<_> = list.iter().map(|s| (s.target.clone(), s.open)).collect();
        assert_eq!(
            order,
            vec![
                (Target::Local, true),
                (Target::Machine("M1".into()), false),
                (Target::Connection("C1".into()), false),
            ]
        );
        assert_eq!(list[1].detail, "office.example.ts.net");
        assert_eq!(list[2].detail, "me@dev:2222");
        assert_eq!(list[1].status, LinkStatus::Disconnected);
    }

    #[test]
    fn toggling_remembers_and_asks_to_connect() {
        let mut collapsed = BTreeSet::new();
        let studio = Target::Machine("M1".into());
        assert!(toggle(&studio, &mut collapsed), "opening a remote connects");
        assert!(!toggle(&Target::Local, &mut collapsed));
        let list = sections(&book(), &HashMap::new(), &collapsed, false, "This Mac");
        assert!(!list[0].open);
        assert!(list[1].open);
        assert!(!toggle(&studio, &mut collapsed));
        assert_eq!(collapsed.len(), 1);
        // Connection 은 펼침이 없다: 눌러도 접힘 집합이 바뀌지 않고 늘 접힌 목록 항목.
        assert!(!toggle(&Target::Connection("C1".into()), &mut collapsed));
        assert_eq!(collapsed.len(), 1);
        collapsed.insert("open:c:C1".into());
        let list = sections(&book(), &HashMap::new(), &collapsed, false, "This Mac");
        assert!(!list[2].open, "a stale open key never opens a connection");
    }

    /// 맨 위 묶음 줄: 이름·주소(기본 포트면 주소만)·상태, 지운 머신의 펼침 키는 거둔다.
    #[test]
    fn rows_carry_name_address_and_status() {
        let mut book = book();
        book.upsert_machine(
            "M2".into(),
            "",
            "10.0.0.9",
            9000,
            "11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11",
            3.0,
        )
        .unwrap();
        let statuses =
            HashMap::from([(Target::Machine("M2".into()), LinkStatus::AwaitingApproval)]);
        let list = sections(&book, &statuses, &BTreeSet::new(), false, "This Mac");
        let m2 = list
            .iter()
            .find(|s| s.target == Target::Machine("M2".into()))
            .unwrap();
        assert_eq!(
            (m2.name.as_str(), m2.detail.as_str()),
            ("10.0.0.9", "10.0.0.9:9000")
        );
        assert_eq!(m2.status, LinkStatus::AwaitingApproval);
        assert_eq!(list[0].detail, "");
        assert_eq!(list[0].status, LinkStatus::Connected);
        let mut collapsed = BTreeSet::new();
        assert!(toggle(&Target::Machine("M2".into()), &mut collapsed));
        forget(&Target::Machine("M2".into()), &mut collapsed);
        assert!(collapsed.is_empty());
    }

    #[test]
    fn search_opens_only_connected_targets() {
        let statuses = HashMap::from([
            (Target::Machine("M1".into()), LinkStatus::Connected),
            (Target::Connection("C1".into()), LinkStatus::Connected),
        ]);
        let mut collapsed = BTreeSet::new();
        collapsed.insert(LOCAL_KEY.to_string());
        let list = sections(&book(), &statuses, &collapsed, true, "This Mac");
        assert!(list[0].open && list[1].open && !list[2].open);
    }
}
