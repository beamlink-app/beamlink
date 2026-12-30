//! 사이드바 Agents 섹션 데이터. 별도 에이전트 패널은 두지 않고 이 섹션으로
//! 일원화한다(사용자 승인 2026-11-29).
//!
//! - 데이터: 런타임 세션 표에서 에이전트가 잡힌 세션(`agent` 가 있는 것). 하위 작업은 런타임이 알려
//!   주지 않아 행이 없다.
//! - 묶음: 입력 대기(blocked) / 작업 중(working) / 대기(idle·done·그 외). 그 순서로 그리고, 두 종류
//!   이상 보일 때만 묶음 머리줄을 둔다. 대기는 눈 단추를 켜야 보인다.
//! - 행 제목: 사용자가 붙인 이름 > 세션 제목(에이전트가 정한 터미널 제목) > 폴더 이름 > 에이전트 이름.
//! - 섹션 높이: 기본은 내용만큼 최대 150, 끌면 그 높이(최소 36), 두 번 누르면 기본으로. 위 프로젝트
//!   목록은 늘 120 을 지킨다 — "끌 때 80 남김" 규칙은 목록 최소 120 이 이겨 실효 120 이므로
//!   끌기 상한과 창이 작을 때의 몸통 줄이기를 같은 120 으로 맞춘다.

use super::sessions::{Session, SessionStatus, agent_name};
use super::sidebar::natural_compare;

/// 섹션 몸통의 기본 최대 높이.
pub const SECTION_DEFAULT_MAX: f32 = 150.0;
/// 끌어서 줄일 수 있는 최소 높이.
pub const SECTION_MIN: f32 = 36.0;
/// 섹션이 있어도 위 프로젝트 목록이 지키는 최소 높이(끌기 상한, 창이 작으면 섹션 몸통이 줄어든다).
pub const LIST_MIN: f32 = 120.0;
/// 섹션 높이 저장 키.
pub const SECTION_KEY: &str = "agents";
/// 섹션 접힘 키(사이드바 `collapsed`).
pub const SECTION_COLLAPSE_KEY: &str = "sec:agents";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentGroup {
    Waiting,
    Working,
    Idle,
}

impl AgentGroup {
    /// 그리는 순서.
    pub const ALL: [Self; 3] = [Self::Waiting, Self::Working, Self::Idle];

    pub fn of(status: SessionStatus) -> Self {
        match status {
            SessionStatus::Blocked => Self::Waiting,
            SessionStatus::Working => Self::Working,
            SessionStatus::Idle | SessionStatus::Done | SessionStatus::Unknown => Self::Idle,
        }
    }

    /// 영어 라벨 키(띄울 때 지역화). 세션 상태 라벨과 같은 키를 쓴다.
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs Input",
            Self::Working => "Working",
            Self::Idle => "Idle",
        }
    }

    /// 묶음 접힘 키(사이드바 `collapsed`).
    pub fn collapse_key(self) -> &'static str {
        match self {
            Self::Waiting => "ag:waiting",
            Self::Working => "ag:working",
            Self::Idle => "ag:idle",
        }
    }
}

/// 에이전트 종류 배지: 짧은 글자 + 바탕색, 이름(툴팁).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brand {
    pub monogram: String,
    pub color: u32,
    pub name: String,
}

/// 표에 없는 에이전트의 배지 바탕(회색).
const UNKNOWN_BRAND: u32 = 0x80_80_80;

/// 런타임 에이전트 탐지 id(`agent.status` 의 `agent`)별 배지. 표에 없으면 첫 글자 + 회색.
pub fn brand(agent: &str) -> Brand {
    let known: Option<(&str, u32, &str)> = match agent {
        "claude" => Some(("C", 0xd9_77_57, "Claude Code")),
        "codex" => Some(("Cx", 0x10_a3_7f, "Codex")),
        "opencode" => Some(("O", 0x6b_72_80, "OpenCode")),
        "cursor" => Some(("Cu", 0x5b_5b_d6, "Cursor")),
        "copilot" => Some(("Cp", 0x89_57_e5, "Copilot")),
        "droid" => Some(("D", 0xe5_48_4d, "Droid")),
        "pi" => Some(("π", 0xd6_a1_00, "Pi")),
        "grok" => Some(("G", 0x3b_82_f6, "Grok")),
        "kiro" => Some(("K", 0x90_46_ff, "Kiro")),
        "xita" => Some(("Xt", 0x0e_a5_a5, "XITA")),
        "agy" => Some(("A", 0x42_85_f4, "Antigravity")),
        "omp" => Some(("Pi", 0xc2_8a_00, "Oh My Pi")),
        "hermes" => Some(("H", 0xe6_7e_22, "Hermes")),
        _ => None,
    };
    match known {
        Some((monogram, color, name)) => Brand {
            monogram: monogram.into(),
            color,
            name: name.into(),
        },
        None => Brand {
            monogram: agent
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_else(|| "•".into()),
            color: UNKNOWN_BRAND,
            name: agent_name(agent),
        },
    }
}

/// Agents 섹션의 행 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    /// 터미널(세션) id.
    pub id: String,
    pub agent: String,
    pub group: AgentGroup,
    pub title: String,
    /// 사용자가 붙인 이름이 있는지(메뉴의 "이름 되돌리기").
    pub named: bool,
    /// 에이전트가 정한 터미널 제목이 행 제목과 다르면 그것(툴팁).
    pub own_title: Option<String>,
    /// 세션이 속한 폴더(프로젝트·워크트리). 없으면 기타.
    pub folder: Option<String>,
    /// 폴더의 프로젝트 이름.
    pub project: Option<String>,
    /// 워크트리 폴더면 그 브랜치(없으면 폴더 이름).
    pub branch: Option<String>,
    /// 다른 머신의 세션이면 그 머신(None = 이 Mac). 이때 `id` 는 [`remote_agent_id`] 라 이 Mac id 와 겹치지 않는다.
    pub remote: Option<RemoteAgent>,
}

/// 다른 머신 세션 행의 머신 쪽 정보.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAgent {
    pub machine: String,
    pub machine_name: String,
    /// 그 머신 런타임의 터미널 id.
    pub terminal: String,
    /// 탭을 열 그 머신의 폴더(어느 폴더에도 없으면 그 머신의 홈).
    pub folder: String,
    /// 머신과 끊겨 마지막으로 받은 상태다(흐리게 보인다).
    pub stale: bool,
}

/// 다른 머신 세션 행의 id(이 Mac 터미널 id 와 겹치지 않게 머신으로 감싼다).
pub fn remote_agent_id(machine: &str, terminal: &str) -> String {
    format!("machine:{machine}:{terminal}")
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// 행 제목(위 규칙). `folder_name` = 세션 폴더의 프로젝트 이름.
pub fn row_title(alias: Option<&str>, session: &Session, folder_name: Option<&str>) -> String {
    non_empty(alias)
        .or_else(|| non_empty(session.title.as_deref()))
        .or_else(|| non_empty(folder_name))
        .map_or_else(
            || agent_name(session.agent.as_deref().unwrap_or_default()),
            str::to_string,
        )
}

/// 보이는 묶음 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRows {
    pub group: AgentGroup,
    pub rows: Vec<AgentRow>,
}

/// 묶음으로 나눈다(빈 묶음은 뺀다). `show_idle` 이 꺼져 있으면 대기 묶음을 뺀다. 묶음 안은 제목
/// 자연 정렬, 같으면 id.
pub fn grouped(rows: &[AgentRow], show_idle: bool) -> Vec<GroupRows> {
    AgentGroup::ALL
        .into_iter()
        .filter(|g| show_idle || *g != AgentGroup::Idle)
        .filter_map(|group| {
            let mut list: Vec<AgentRow> =
                rows.iter().filter(|r| r.group == group).cloned().collect();
            if list.is_empty() {
                return None;
            }
            list.sort_by(|a, b| {
                natural_compare(&a.title.to_lowercase(), &b.title.to_lowercase())
                    .then_with(|| natural_compare(&a.id, &b.id))
            });
            Some(GroupRows { group, rows: list })
        })
        .collect()
}

/// 스플리터 끌기: 시작 높이 `start` 에서 포인터가 `dy` 만큼 내려갔고 위 목록이 `room` 높이일 때 새
/// 높이(기준 단위). 위로 끌면 커진다.
pub fn resized_height(start: f32, dy: f32, room: f32) -> f32 {
    (start - dy)
        .min(start + room - LIST_MIN)
        .max(SECTION_MIN)
        .round()
}

/// 그릴 몸통 높이: 원하는 높이 `wanted`, 단 위 목록이 `list_min` 아래로 줄지 않게. `body`·`list` 는
/// 지난 프레임의 몸통·목록 높이(목록은 남는 높이를 다 갖는다) — 몸통을 줄인 만큼 목록이 늘어나므로
/// 한 프레임 뒤 `min(wanted, 둘의 합 − list_min)` 에 머문다. 모두 같은 단위(창 px).
pub fn fitted_height(wanted: f32, body: f32, list: f32, list_min: f32) -> f32 {
    wanted.min(body + list - list_min).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, group: AgentGroup, title: &str) -> AgentRow {
        AgentRow {
            id: id.into(),
            agent: "claude".into(),
            group,
            title: title.into(),
            named: false,
            own_title: None,
            folder: None,
            project: None,
            branch: None,
            remote: None,
        }
    }

    #[test]
    fn statuses_fall_into_three_groups() {
        assert_eq!(AgentGroup::of(SessionStatus::Blocked), AgentGroup::Waiting);
        assert_eq!(AgentGroup::of(SessionStatus::Working), AgentGroup::Working);
        for status in [
            SessionStatus::Idle,
            SessionStatus::Done,
            SessionStatus::Unknown,
        ] {
            assert_eq!(AgentGroup::of(status), AgentGroup::Idle);
        }
    }

    #[test]
    fn groups_keep_order_drop_empty_and_hide_idle_unless_asked() {
        let rows = vec![
            row("w3", AgentGroup::Idle, "rest"),
            row("w2", AgentGroup::Working, "task 10"),
            row("w1", AgentGroup::Working, "task 9"),
            row("w4", AgentGroup::Waiting, "ask"),
        ];
        let shown = grouped(&rows, false);
        let summary: Vec<(AgentGroup, Vec<&str>)> = shown
            .iter()
            .map(|g| (g.group, g.rows.iter().map(|r| r.id.as_str()).collect()))
            .collect();
        assert_eq!(
            summary,
            [
                (AgentGroup::Waiting, vec!["w4"]),
                (AgentGroup::Working, vec!["w1", "w2"]),
            ],
            "natural title order inside a group"
        );
        assert_eq!(grouped(&rows, true).len(), 3);
        assert!(grouped(&rows[..1], false).is_empty(), "only idle, eye off");
    }

    #[test]
    fn titles_prefer_the_alias_then_the_terminal_title_then_the_folder() {
        let mut session = Session {
            id: "w1".into(),
            agent: Some("codex".into()),
            ..Session::default()
        };
        assert_eq!(row_title(None, &session, None), "Codex");
        assert_eq!(row_title(None, &session, Some("BeamLink")), "BeamLink");
        session.title = Some("  fix login ".into());
        assert_eq!(
            row_title(Some(" "), &session, Some("BeamLink")),
            "fix login"
        );
        assert_eq!(row_title(Some("mine"), &session, None), "mine");
    }

    #[test]
    fn brands_cover_runtime_ids_and_fall_back_to_a_letter() {
        let claude = brand("claude");
        assert_eq!((claude.monogram.as_str(), claude.color), ("C", 0xd97757));
        assert_eq!(brand("agy").name, "Antigravity");
        let gemini = brand("gemini");
        assert_eq!(
            (gemini.monogram.as_str(), gemini.color, gemini.name.as_str()),
            ("G", UNKNOWN_BRAND, "Gemini")
        );
        assert_eq!(brand("").monogram, "•");
    }

    #[test]
    fn splitter_clamps_between_the_minimum_and_the_list_room() {
        // 위로 40 끌면 커진다.
        assert_eq!(resized_height(100.0, -40.0, 300.0), 140.0);
        // 아래로 많이 끌어도 36.
        assert_eq!(resized_height(100.0, 500.0, 300.0), SECTION_MIN);
        // 위 목록에 120 은 남긴다.
        assert_eq!(resized_height(100.0, -1000.0, 300.0), 280.0);
    }

    #[test]
    fn body_gives_way_so_the_list_keeps_its_minimum() {
        // 넉넉하면 원하는 높이.
        assert_eq!(fitted_height(133.0, 0.0, 400.0, 120.0), 133.0);
        // 목록이 100 밖에 안 남았으면 몸통을 20 줄인다 → 다음 프레임 목록 120.
        assert_eq!(fitted_height(133.0, 133.0, 100.0, 120.0), 113.0);
        // 줄인 뒤에는 그 높이에 머문다(목록 = 120).
        assert_eq!(fitted_height(133.0, 113.0, 120.0, 120.0), 113.0);
        // 자리가 아예 없으면 0, 아직 잰 값이 없을 때도 0(다음 프레임에 맞춘다).
        assert_eq!(fitted_height(133.0, 10.0, 50.0, 120.0), 0.0);
        assert_eq!(fitted_height(133.0, 0.0, 0.0, 120.0), 0.0);
    }
}
