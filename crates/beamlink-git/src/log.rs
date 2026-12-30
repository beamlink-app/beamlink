//! 커밋 이력: 로그 레코드 파서와 그래프 칸(lane) 계산.
//!
//! 로그는 `git log --topo-order` 를 필드 구분자 US(0x1f)·레코드 구분자 RS(0x1e) 형식으로 받는다.
//! 그래프는 화면이 그리기 쉬운 줄 단위 표로 바꾼다: 줄마다 커밋이 놓인 칸, 위에서 그 커밋으로 모이는
//! 칸들, 다음 줄로 이어지는 선(칸 → 칸)들.

/// `--format` 값. 해시·부모·저자·메일·작성 시각(초)·ref 장식·제목.
pub const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1e";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    /// 작성 시각(유닉스 초).
    pub time: i64,
    /// `HEAD -> main`, `origin/main`, `tag: v1` 같은 ref 장식.
    pub refs: Vec<String>,
    pub subject: String,
}

impl Commit {
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// [`LOG_FORMAT`] 출력을 읽는다. 필드 수가 모자란 레코드는 버린다.
pub fn parse_log(text: &str) -> Vec<Commit> {
    text.split('\u{1e}')
        .filter_map(|record| {
            let record = record.trim_start_matches('\n');
            let fields: Vec<&str> = record.splitn(7, '\u{1f}').collect();
            if fields.len() < 7 || fields[0].is_empty() {
                return None;
            }
            Some(Commit {
                hash: fields[0].to_string(),
                parents: fields[1]
                    .split(' ')
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect(),
                author: fields[2].to_string(),
                email: fields[3].to_string(),
                time: fields[4].parse().unwrap_or(0),
                refs: fields[5]
                    .split(", ")
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_string)
                    .collect(),
                subject: fields[6].trim_end_matches('\n').to_string(),
            })
        })
        .collect()
}

/// 그래프 한 줄.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphRow {
    /// 이 줄 커밋이 놓인 칸.
    pub column: usize,
    /// 윗줄에서 이 커밋으로 모이는 칸들(자기 칸 포함, 처음 나온 가지 끝이면 빈 목록).
    pub incoming: Vec<usize>,
    /// 이 줄에서 다음 줄로 가는 선(시작 칸, 끝 칸). 그냥 지나가는 칸은 (c, c).
    pub outgoing: Vec<(usize, usize)>,
    /// 이 줄에서 쓰는 칸 수(그릴 폭).
    pub width: usize,
}

/// 위상 순서(자식이 먼저) 커밋들의 그래프 칸을 정한다.
///
/// 칸마다 "다음에 올 커밋" 해시를 기억한다. 커밋은 자기를 기다리는 가장 왼쪽 칸에, 없으면 첫 빈 칸에
/// 놓인다. 그 칸은 첫 부모를 기다리게 되고, 나머지 부모는 이미 기다리는 칸이 있으면 그리로, 없으면 새
/// 칸을 연다. 같은 커밋을 기다리던 다른 칸들은 여기서 합쳐지고 비워진다.
///
/// 첫 부모를 이미 오른쪽 칸이 기다리면 그 칸을 비우고 자기 칸이 이어받는다(오른쪽 칸 → 자기 칸 선을
/// 하나 더 그린다). 그래서 본줄은 옆 가지가 먼저 나와도 왼쪽에 남는다.
pub fn graph(commits: &[Commit]) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for commit in commits {
        let waiting: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.as_deref() == Some(commit.hash.as_str()))
            .map(|(i, _)| i)
            .collect();
        let column = match waiting.first() {
            Some(&c) => c,
            None => match lanes.iter().position(Option::is_none) {
                Some(free) => free,
                None => {
                    lanes.push(None);
                    lanes.len() - 1
                }
            },
        };
        // 위에서 내려오던 칸들: 이 커밋을 기다리던 칸 + 그냥 지나가는 칸.
        let before = lanes.clone();
        for &c in &waiting {
            lanes[c] = None;
        }
        let mut targets = Vec::new();
        let mut redirected = Vec::new();
        for (n, parent) in commit.parents.iter().enumerate() {
            let existing = lanes
                .iter()
                .position(|l| l.as_deref() == Some(parent.as_str()));
            let target = match (n, existing) {
                // 첫 부모는 자기 칸을 잇는다. 왼쪽 칸이 이미 기다리면 그쪽으로 합치고, 오른쪽 칸이
                // 기다리면 그 칸을 거둬 자기 칸으로 모은다.
                (0, Some(other)) if other < column => other,
                (0, Some(other)) => {
                    lanes[other] = None;
                    redirected.push((other, column));
                    lanes[column] = Some(parent.clone());
                    column
                }
                (0, None) => {
                    lanes[column] = Some(parent.clone());
                    column
                }
                (_, Some(other)) => other,
                (_, None) => {
                    let slot = match lanes.iter().position(Option::is_none) {
                        Some(free) => free,
                        None => {
                            lanes.push(None);
                            lanes.len() - 1
                        }
                    };
                    lanes[slot] = Some(parent.clone());
                    slot
                }
            };
            targets.push(target);
        }
        let mut outgoing: Vec<(usize, usize)> = before
            .iter()
            .enumerate()
            .filter(|(i, l)| l.is_some() && !waiting.contains(i))
            .filter(|(i, _)| lanes[*i] == before[*i])
            .map(|(i, _)| (i, i))
            .collect();
        outgoing.extend(targets.iter().map(|&t| (column, t)));
        outgoing.extend(redirected);
        outgoing.sort_unstable();
        outgoing.dedup();
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        let width = outgoing
            .iter()
            .flat_map(|&(a, b)| [a, b])
            .chain(waiting.iter().copied())
            .chain(std::iter::once(column))
            .max()
            .map_or(1, |m| m + 1);
        rows.push(GraphRow {
            column,
            incoming: waiting,
            outgoing,
            width,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(hash: &str, parents: &[&str]) -> Commit {
        Commit {
            hash: hash.into(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: String::new(),
            email: String::new(),
            time: 0,
            refs: Vec::new(),
            subject: String::new(),
        }
    }

    #[test]
    fn parses_records_with_refs_and_odd_subjects() {
        let text = "aaa\u{1f}bbb ccc\u{1f}Kim\u{1f}k@x\u{1f}1700000000\u{1f}HEAD -> main, origin/main, tag: v1\u{1f}Merge: a | b\u{1e}\nbbb\u{1f}\u{1f}Lee\u{1f}l@x\u{1f}1690000000\u{1f}\u{1f}first\u{1e}\nbroken\u{1e}\n";
        let log = parse_log(text);
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].parents, ["bbb", "ccc"]);
        assert!(log[0].is_merge());
        assert_eq!(log[0].refs, ["HEAD -> main", "origin/main", "tag: v1"]);
        assert_eq!(log[0].subject, "Merge: a | b");
        assert_eq!(log[0].time, 1_700_000_000);
        assert!(log[1].parents.is_empty() && log[1].refs.is_empty());
        assert!(parse_log("").is_empty());
    }

    #[test]
    fn straight_history_stays_in_one_column() {
        let rows = graph(&[c("3", &["2"]), c("2", &["1"]), c("1", &[])]);
        assert!(rows.iter().all(|r| r.column == 0 && r.width == 1));
        assert_eq!(rows[0].incoming, Vec::<usize>::new());
        assert_eq!(rows[1].incoming, [0]);
        assert_eq!(rows[0].outgoing, [(0, 0)]);
        assert!(rows[2].outgoing.is_empty(), "뿌리 커밋에서 선이 끝남");
    }

    #[test]
    fn merge_opens_a_lane_and_closes_it_at_the_fork() {
        // M = 머지(A, B), A·B 는 둘 다 F 에서 갈라짐.
        let rows = graph(&[
            c("M", &["A", "B"]),
            c("A", &["F"]),
            c("B", &["F"]),
            c("F", &[]),
        ]);
        assert_eq!(rows[0].column, 0);
        assert_eq!(
            rows[0].outgoing,
            [(0, 0), (0, 1)],
            "첫 부모는 같은 칸, 둘째는 새 칸"
        );
        assert_eq!(rows[1].column, 0);
        assert_eq!(rows[1].outgoing, [(0, 0), (1, 1)], "B 가지는 옆에서 지나감");
        assert_eq!(rows[2].column, 1);
        assert_eq!(
            rows[2].outgoing,
            [(0, 0), (1, 0)],
            "B 의 부모 F 는 이미 0 칸이 기다림"
        );
        assert_eq!(rows[3].column, 0);
        assert_eq!(rows[3].incoming, [0]);
        assert_eq!(rows[3].width, 1, "합쳐진 뒤 칸이 줄어듦");
    }

    #[test]
    fn main_line_stays_left_when_the_side_branch_comes_first() {
        // 위상 순서에서 옆 가지 B 가 본줄 A 보다 먼저 나온다.
        let rows = graph(&[
            c("M", &["A", "B"]),
            c("B", &["F"]),
            c("A", &["F"]),
            c("F", &[]),
        ]);
        assert_eq!(rows[1].column, 1);
        assert_eq!(rows[1].outgoing, [(0, 0), (1, 1)]);
        assert_eq!(rows[2].column, 0);
        assert_eq!(
            rows[2].outgoing,
            [(0, 0), (1, 0)],
            "오른쪽 칸을 거둬 본줄 칸으로 모음"
        );
        assert_eq!((rows[3].column, rows[3].width), (0, 1));
        assert_eq!(rows[3].incoming, [0]);
    }

    #[test]
    fn unrelated_tips_get_their_own_lanes() {
        let rows = graph(&[c("x", &["base"]), c("y", &["base"]), c("base", &[])]);
        assert_eq!((rows[0].column, rows[1].column), (0, 1));
        assert_eq!(rows[1].outgoing, [(0, 0), (1, 0)]);
        assert_eq!(rows[2].incoming, [0]);
        // 같은 부모로 모여 칸이 둘을 넘지 않는다.
        assert_eq!(rows.iter().map(|r| r.width).max(), Some(2));
        assert_eq!(rows[2].column, 0);
    }
}
