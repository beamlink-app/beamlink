//! Linear 이슈. GraphQL `https://api.linear.app/graphql`, 개인 API 키는 `Authorization: <키>`
//! (Bearer 없음) — Linear 개발자 문서 "Getting started" 확인. 필드·필터·뮤테이션 이름은 Linear SDK 저장소의
//! `schema.graphql` 에서 이번 세션에 확인했다: `issues(filter, first)`·`issue(id)`·`teams`·`projects(filter)`·
//! `viewer`, `issueCreate(input: IssueCreateInput)`·`issueUpdate(id, input: {stateId})`·`commentCreate(input: {issueId, body})`,
//! `Issue.{id identifier title description url priority updatedAt state{name type} assignee{name} parent{identifier}
//! labels{nodes{name}} comments{nodes{body createdAt user{name}}} team{states{nodes{id name type position}}}}`.
//!
//! 키: 로그인 키체인(서비스 [`KEY_SERVICE`]) → 없으면 환경 변수 `LINEAR_API_KEY`. 키는 페이지에 돌려주지 않고 로그·오류
//! 문장에도 싣지 않는다. 시험용 주소 바꾸기 `BEAMLINK_LINEAR_ENDPOINT` 는 `http://127.0.0.1:` 로 시작할 때만 받는다
//! (키를 다른 곳으로 보내지 못하게).

use beamlink_protocol::Json;

use super::bridge::BridgeError;

pub const ENDPOINT: &str = "https://api.linear.app/graphql";
pub const KEY_SERVICE: &str = "com.beamlink.app.linear";
pub const KEY_ACCOUNT: &str = "api-key";
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

/// GraphQL 요청 하나를 보내는 쪽(시험에서는 가짜).
pub trait Transport {
    /// (HTTP 상태, 본문).
    fn post(&self, body: &[u8], key: &str) -> Result<(isize, Vec<u8>), String>;
}

/// 실제 전송(NSURLSession 임시 세션).
pub struct Http {
    pub endpoint: String,
}

impl Http {
    /// 시험용 주소는 루프백 http 일 때만.
    pub fn from_env() -> Self {
        let endpoint = std::env::var("BEAMLINK_LINEAR_ENDPOINT")
            .ok()
            .filter(|url| url.starts_with("http://127.0.0.1:"))
            .unwrap_or_else(|| ENDPOINT.to_string());
        Self { endpoint }
    }
}

impl Transport for Http {
    fn post(&self, body: &[u8], key: &str) -> Result<(isize, Vec<u8>), String> {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Authorization".to_string(), key.to_string()),
        ];
        crate::macos::http_fetch(
            "POST",
            &self.endpoint,
            &headers,
            Some(body),
            TIMEOUT,
            MAX_RESPONSE,
        )
        .map(|reply| (reply.status, reply.body))
    }
}

/// 키를 어디서 찾았나.
pub fn key_source() -> Option<&'static str> {
    if keychain_key().is_some() {
        Some("keychain")
    } else if env_key().is_some() {
        Some("env")
    } else {
        None
    }
}

fn keychain_key() -> Option<String> {
    beamlink_host::macos::keychain::get_password(KEY_SERVICE, KEY_ACCOUNT)
        .ok()
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|k| !k.trim().is_empty())
}

fn env_key() -> Option<String> {
    std::env::var("LINEAR_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty())
}

pub fn current_key() -> Option<String> {
    keychain_key().or_else(env_key)
}

/// 키 모양 검사(공백·제어 문자 없음, 길이 한도). 값은 오류 문장에 넣지 않는다.
pub fn check_key(key: &str) -> Result<(), BridgeError> {
    let ok = !key.is_empty()
        && key.len() <= 512
        && !key.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok {
        Ok(())
    } else {
        Err(BridgeError::bad_args("not an API key"))
    }
}

fn s(text: &str) -> Json {
    Json::String(text.to_string())
}

fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn text(value: Option<&Json>) -> String {
    value.and_then(Json::as_str).unwrap_or_default().to_string()
}

fn at<'a>(value: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(value, |v, key| v.get(key))
}

fn nodes(value: Option<&Json>) -> &[Json] {
    match value.and_then(|v| v.get("nodes")) {
        Some(Json::Array(items)) => items,
        _ => &[],
    }
}

fn number(value: Option<&Json>) -> f64 {
    match value {
        Some(Json::Number(n)) => n.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// GraphQL 본문 `{"query": …, "variables": …}`.
pub fn request_body(query: &str, variables: Json) -> Vec<u8> {
    obj(vec![("query", s(query)), ("variables", variables)])
        .to_compact_string()
        .into_bytes()
}

/// 응답 해석: HTTP 오류·GraphQL `errors` 를 오류로, 아니면 `data`.
pub fn read_response(status: isize, body: &[u8]) -> Result<Json, BridgeError> {
    if status == 401 || status == 403 {
        return Err(BridgeError::new(
            "linear-auth",
            "Linear rejected the API key",
        ));
    }
    let value = beamlink_protocol::parse_json(body)
        .map_err(|_| BridgeError::new("linear-failed", format!("Linear answered HTTP {status}")))?;
    if let Some(Json::Array(errors)) = value.get("errors")
        && let Some(first) = errors.first()
    {
        let message = text(first.get("message"));
        let code = text(at(first, &["extensions", "code"]));
        let code = if code.eq_ignore_ascii_case("AUTHENTICATION_ERROR") {
            "linear-auth"
        } else {
            "linear-failed"
        };
        return Err(BridgeError::new(
            code,
            if message.is_empty() {
                "Linear error".to_string()
            } else {
                message
            },
        ));
    }
    if !(200..300).contains(&status) {
        return Err(BridgeError::new(
            "linear-failed",
            format!("Linear answered HTTP {status}"),
        ));
    }
    value
        .get("data")
        .cloned()
        .ok_or_else(|| BridgeError::new("linear-failed", "no data in the answer"))
}

pub struct Client<'a, T: Transport> {
    pub transport: &'a T,
    pub key: String,
}

const ISSUE_FIELDS: &str = "id identifier title url priority updatedAt state { name type color } team { key } assignee { id name } parent { identifier title } labels { nodes { name color } } project { id name }";

/*
 * Linear 이슈 줄 (deck 이슈 화면 재구성 2026-12-14)
 *
 * 변경 전 정책 - 상태 이름·종류, 담당자, 부모 식별자, 라벨 이름, 프로젝트 이름만 줬다.
 * 변경 후 정책 - 상태 색(`stateColor`), 팀 키(`team`), 부모 제목(`parentTitle`), 라벨 색(`labelInfo`)을 더 준다.
 *   기존 칸은 그대로다.
 * 변경 이유 - 이슈 목록·상세에 색 상태 배지·색 라벨·상위 그룹 머리줄을 보인다.
 * 영향 범위 - deck 이슈 탭 Linear 목록·상세(같은 줄 모양을 쓴다).
 */
fn issue_row(value: &Json) -> Json {
    obj(vec![
        ("id", s(&text(value.get("id")))),
        ("identifier", s(&text(value.get("identifier")))),
        ("title", s(&text(value.get("title")))),
        ("url", s(&text(value.get("url")))),
        (
            "priority",
            Json::Number(format!("{}", number(value.get("priority")) as i64)),
        ),
        ("updated", s(&text(value.get("updatedAt")))),
        ("state", s(&text(at(value, &["state", "name"])))),
        ("stateType", s(&text(at(value, &["state", "type"])))),
        ("stateColor", s(&text(at(value, &["state", "color"])))),
        ("team", s(&text(at(value, &["team", "key"])))),
        ("assignee", s(&text(at(value, &["assignee", "name"])))),
        ("assigneeId", s(&text(at(value, &["assignee", "id"])))),
        ("parent", s(&text(at(value, &["parent", "identifier"])))),
        ("parentTitle", s(&text(at(value, &["parent", "title"])))),
        (
            "labels",
            Json::Array(
                nodes(value.get("labels"))
                    .iter()
                    .map(|l| s(&text(l.get("name"))))
                    .collect(),
            ),
        ),
        (
            "labelInfo",
            Json::Array(
                nodes(value.get("labels"))
                    .iter()
                    .map(|l| {
                        obj(vec![
                            ("name", s(&text(l.get("name")))),
                            ("color", s(text(l.get("color")).trim_start_matches('#'))),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("project", s(&text(at(value, &["project", "name"])))),
    ])
}

fn id_arg<'b>(args: &'b Json, key: &str) -> Result<&'b str, BridgeError> {
    args.get(key)
        .and_then(Json::as_str)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 128
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .ok_or_else(|| BridgeError::bad_args(format!("{key} must be an id")))
}

impl<T: Transport> Client<'_, T> {
    fn run(&self, query: &str, variables: Json) -> Result<Json, BridgeError> {
        let (status, body) = self
            .transport
            .post(&request_body(query, variables), &self.key)
            .map_err(|e| BridgeError::new("linear-unreachable", e))?;
        read_response(status, &body)
    }

    /// 키 확인(로그인한 사람 이름).
    pub fn viewer(&self) -> Result<Json, BridgeError> {
        let data = self.run("query { viewer { name } }", Json::Null)?;
        Ok(obj(vec![(
            "name",
            s(&text(at(&data, &["viewer", "name"]))),
        )]))
    }

    /// 키 주인의 사용자 id(KakaoTalk 이슈 "나에게 할당").
    pub fn viewer_id(&self) -> Result<String, BridgeError> {
        let data = self.run("query { viewer { id } }", Json::Null)?;
        let id = text(at(&data, &["viewer", "id"]));
        if id.is_empty() {
            return Err(BridgeError::new("linear-failed", "no viewer id"));
        }
        Ok(id)
    }

    pub fn teams(&self) -> Result<Json, BridgeError> {
        let data = self.run(
            "query { teams(first: 100) { nodes { id key name } } }",
            Json::Null,
        )?;
        Ok(Json::Array(
            nodes(data.get("teams"))
                .iter()
                .map(|t| {
                    obj(vec![
                        ("id", s(&text(t.get("id")))),
                        ("key", s(&text(t.get("key")))),
                        ("name", s(&text(t.get("name")))),
                    ])
                })
                .collect(),
        ))
    }

    /// outbox 중계 대상: 이슈와 열린 하위 이슈의 (id, 식별자), 검토 같은 상태(이름에 review·리뷰·검토,
    /// 끝나거나 취소된 상태 제외)의 (id, 이름). 식별자(`ACM-7`)로 찾는다.
    pub fn relay_target(&self, identifier: &str) -> Result<super::outbox::Target, BridgeError> {
        let data = self.run(
            "query($id: String!) { issue(id: $id) { id identifier team { states { nodes { id name type } } } children(first: 50) { nodes { id identifier state { type } } } } }",
            obj(vec![("id", s(identifier))]),
        )?;
        let issue = data
            .get("issue")
            .filter(|i| !matches!(i, Json::Null))
            .ok_or_else(|| BridgeError::new("not-found", "no such issue"))?;
        let mut issues = vec![(text(issue.get("id")), text(issue.get("identifier")))];
        for kid in nodes(issue.get("children")) {
            let kind = text(at(kid, &["state", "type"]));
            if kind != "completed" && kind != "canceled" {
                issues.push((text(kid.get("id")), text(kid.get("identifier"))));
            }
        }
        issues.retain(|(id, ident)| !id.is_empty() && !ident.is_empty());
        if issues.is_empty() {
            return Err(BridgeError::new("not-found", "no such issue"));
        }
        let review = nodes(at(issue, &["team", "states"])).iter().find_map(|st| {
            let name = text(st.get("name"));
            let kind = text(st.get("type"));
            let lower = name.to_lowercase();
            let looks = lower.contains("review") || name.contains("리뷰") || name.contains("검토");
            (looks && kind != "completed" && kind != "canceled").then(|| (text(st.get("id")), name))
        });
        // 완료 상태: 이름이 Done·완료인 것, 없으면 완료 종류의 첫째.
        let completed: Vec<(String, String)> = nodes(at(issue, &["team", "states"]))
            .iter()
            .filter(|st| text(st.get("type")) == "completed")
            .map(|st| (text(st.get("id")), text(st.get("name"))))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        let done = completed
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case("done") || name == "완료")
            .or_else(|| completed.first())
            .cloned();
        Ok(super::outbox::Target {
            issues,
            review,
            done,
        })
    }

    /// 팀의 워크플로 상태(순서대로) — 새 이슈 폼 상태 고르기.
    pub fn states(&self, team_id: &str) -> Result<Json, BridgeError> {
        let data = self.run(
            "query($id: String!) { team(id: $id) { states { nodes { id name type color position } } } }",
            obj(vec![("id", s(team_id))]),
        )?;
        let mut list: Vec<&Json> = nodes(at(&data, &["team", "states"])).iter().collect();
        let position = |st: &Json| {
            st.get("position")
                .and_then(|p| match p {
                    Json::Number(n) => n.parse::<f64>().ok(),
                    _ => None,
                })
                .unwrap_or(0.0)
        };
        list.sort_by(|a, b| position(a).total_cmp(&position(b)));
        Ok(Json::Array(
            list.into_iter()
                .map(|st| {
                    obj(vec![
                        ("id", s(&text(st.get("id")))),
                        ("name", s(&text(st.get("name")))),
                        ("type", s(&text(st.get("type")))),
                        ("color", s(&text(st.get("color")))),
                    ])
                })
                .collect(),
        ))
    }

    /// 이름에 `query` 가 든 프로젝트(대소문자 무시).
    pub fn projects(&self, query: &str) -> Result<Json, BridgeError> {
        let data = self.run(
            "query($q: String) { projects(first: 50, filter: { name: { containsIgnoreCase: $q } }) { nodes { id name url } } }",
            obj(vec![("q", s(query.trim()))]),
        )?;
        Ok(Json::Array(
            nodes(data.get("projects"))
                .iter()
                .map(|p| {
                    obj(vec![
                        ("id", s(&text(p.get("id")))),
                        ("name", s(&text(p.get("name")))),
                        ("url", s(&text(p.get("url")))),
                    ])
                })
                .collect(),
        ))
    }

    /// 이슈 목록: 팀·프로젝트로 거르고, `open` 이면 끝난(completed·canceled) 상태는 뺀다. 최근 갱신 먼저.
    /*
     * 변경 전 정책 - 거르기는 팀·프로젝트·열림 여부뿐이었다.
     * 변경 후 정책 - `mine: true` 면 키 주인에게 할당된 것만, `search` 가 있으면 제목(대소문자 무시)이나 번호가 맞는 것만.
     * 변경 이유 - 이슈 화면 왼쪽 거르기(검색 Enter·"내 이슈" 범위).
     * 영향 범위 - `linear.issues`. 두 인자가 없으면 이전과 같다.
     */
    pub fn issues(&self, args: &Json) -> Result<Json, BridgeError> {
        let mut filter: Vec<(&str, Json)> = Vec::new();
        if args.get("teamId").is_some() {
            filter.push((
                "team",
                obj(vec![("id", obj(vec![("eq", s(id_arg(args, "teamId")?))]))]),
            ));
        }
        if args.get("projectId").is_some() {
            filter.push((
                "project",
                obj(vec![(
                    "id",
                    obj(vec![("eq", s(id_arg(args, "projectId")?))]),
                )]),
            ));
        }
        // 내 이슈(키 주인에게 할당된 것) — 이슈 화면 "내 이슈" 범위(2026-12-14).
        if matches!(args.get("mine"), Some(Json::Bool(true))) {
            filter.push((
                "assignee",
                obj(vec![("isMe", obj(vec![("eq", Json::Bool(true))]))]),
            ));
        }
        // 검색칸(2026-12-14): 제목에 든 글자, 또는 숫자만 보면 이슈 번호.
        if let Some(q) = args
            .get("search")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let digits: String = q.chars().filter(char::is_ascii_digit).collect();
            let mut or = vec![obj(vec![(
                "title",
                obj(vec![("containsIgnoreCase", s(q))]),
            )])];
            if let Ok(n) = digits.parse::<u32>() {
                or.push(obj(vec![(
                    "number",
                    obj(vec![("eq", Json::Number(n.to_string()))]),
                )]));
            }
            filter.push(("or", Json::Array(or)));
        }
        if !matches!(args.get("open"), Some(Json::Bool(false))) {
            filter.push((
                "state",
                obj(vec![(
                    "type",
                    obj(vec![(
                        "nin",
                        Json::Array(vec![s("completed"), s("canceled")]),
                    )]),
                )]),
            ));
        }
        let query = format!(
            "query($filter: IssueFilter) {{ issues(first: 100, filter: $filter, orderBy: updatedAt) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"
        );
        let data = self.run(&query, obj(vec![("filter", obj(filter))]))?;
        Ok(Json::Array(
            nodes(data.get("issues")).iter().map(issue_row).collect(),
        ))
    }

    /// 이슈 하나: 본문·댓글·그 팀의 상태 목록(상태 바꾸기용).
    pub fn issue(&self, id: &str) -> Result<Json, BridgeError> {
        let query = format!(
            "query($id: String!) {{ issue(id: $id) {{ {ISSUE_FIELDS} description branchName createdAt comments(first: 100) {{ nodes {{ body createdAt user {{ name }} }} }} team {{ id states {{ nodes {{ id name type color position }} }} }} children(first: 50) {{ nodes {{ id identifier title state {{ name type color }} assignee {{ name }} }} }} }} }}"
        );
        let data = self.run(&query, obj(vec![("id", s(id))]))?;
        let issue = data
            .get("issue")
            .ok_or_else(|| BridgeError::new("not-found", "no such issue"))?;
        let Json::Object(mut fields) = issue_row(issue) else {
            unreachable!()
        };
        fields.push(("body".into(), s(&text(issue.get("description")))));
        fields.push(("teamId".into(), s(&text(at(issue, &["team", "id"])))));
        // 에이전트 위임 브랜치 이름(Linear 가 정해 준 것 — 스키마 `branchName: String!`).
        fields.push(("branchName".into(), s(&text(issue.get("branchName")))));
        fields.push((
            "comments".into(),
            Json::Array(
                nodes(issue.get("comments"))
                    .iter()
                    .map(|c| {
                        obj(vec![
                            ("author", s(&text(at(c, &["user", "name"])))),
                            ("body", s(&text(c.get("body")))),
                            ("created", s(&text(c.get("createdAt")))),
                        ])
                    })
                    .collect(),
            ),
        ));
        let mut states: Vec<&Json> = nodes(at(issue, &["team", "states"])).iter().collect();
        states.sort_by(|a, b| number(a.get("position")).total_cmp(&number(b.get("position"))));
        fields.push((
            "states".into(),
            Json::Array(
                states
                    .iter()
                    .map(|st| {
                        obj(vec![
                            ("id", s(&text(st.get("id")))),
                            ("name", s(&text(st.get("name")))),
                            ("type", s(&text(st.get("type")))),
                            ("color", s(&text(st.get("color")))),
                        ])
                    })
                    .collect(),
            ),
        ));
        // 상세 화면 하위 이슈 상자·상위 링크(2026-12-14).
        fields.push(("created".into(), s(&text(issue.get("createdAt")))));
        fields.push((
            "children".into(),
            Json::Array(
                nodes(issue.get("children"))
                    .iter()
                    .map(|k| {
                        obj(vec![
                            ("id", s(&text(k.get("id")))),
                            ("identifier", s(&text(k.get("identifier")))),
                            ("title", s(&text(k.get("title")))),
                            ("state", s(&text(at(k, &["state", "name"])))),
                            ("stateType", s(&text(at(k, &["state", "type"])))),
                            ("stateColor", s(&text(at(k, &["state", "color"])))),
                            ("assignee", s(&text(at(k, &["assignee", "name"])))),
                        ])
                    })
                    .collect(),
            ),
        ));
        Ok(Json::Object(fields))
    }

    /// 이슈 만들기 → `{id, identifier, url}`.
    pub fn create(&self, args: &Json) -> Result<Json, BridgeError> {
        let title = args
            .get("title")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| BridgeError::bad_args("title is required"))?;
        let mut input = vec![("teamId", s(id_arg(args, "teamId")?)), ("title", s(title))];
        if let Some(body) = args
            .get("body")
            .and_then(Json::as_str)
            .filter(|b| !b.is_empty())
        {
            input.push(("description", s(body)));
        }
        for key in ["projectId", "stateId", "parentId"] {
            if args.get(key).is_some() {
                input.push((key, s(id_arg(args, key)?)));
            }
        }
        // 나에게 할당: 같은 키의 주인(viewer) id 로.
        if matches!(args.get("assignToMe"), Some(Json::Bool(true))) {
            input.push(("assigneeId", s(&self.viewer_id()?)));
        }
        if let Some(p) = args
            .get("priority")
            .and_then(Json::integer)
            .filter(|p| (0..=4).contains(p))
        {
            input.push(("priority", Json::Number(p.to_string())));
        }
        let data = self.run(
            "mutation($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { id identifier url } } }",
            obj(vec![("input", obj(input))]),
        )?;
        success(&data, "issueCreate")?;
        let issue = at(&data, &["issueCreate", "issue"])
            .cloned()
            .unwrap_or(Json::Null);
        Ok(obj(vec![
            ("id", s(&text(issue.get("id")))),
            ("identifier", s(&text(issue.get("identifier")))),
            ("url", s(&text(issue.get("url")))),
        ]))
    }

    /// 상태 바꾸기(원클릭).
    pub fn set_state(&self, id: &str, state_id: &str) -> Result<Json, BridgeError> {
        let data = self.run(
            "mutation($id: String!, $stateId: String!) { issueUpdate(id: $id, input: { stateId: $stateId }) { success } }",
            obj(vec![("id", s(id)), ("stateId", s(state_id))]),
        )?;
        success(&data, "issueUpdate").map(|_| Json::Null)
    }

    /*
     * Linear 담당자 바꾸기 (deck 이슈 상세)
     *
     * 변경 전 정책 - 담당자는 상세에 이름만 보였고, 만들 때 "나에게 할당"으로만 정할 수 있었다.
     * 변경 후 정책 - 상세에서 담당자를 바꾼다: `linear.members`(그 팀의 활성 멤버 + 나의 id)로 고를 목록을 받고,
     *   `linear.setAssignee`(issueUpdate `assigneeId`, null = 담당자 없음)로 바꾼다.
     * 변경 이유 - 이슈 상세에서 담당자 변경.
     * 영향 범위 - deck 이슈 탭 Linear 상세. 목록·상세 줄에 `assigneeId` 가 더해진다(기존 칸 그대로).
     */
    /// 그 팀의 활성 멤버(이름순)와 나의 id → `{me, members: [{id, name}]}`.
    pub fn members(&self, team_id: &str) -> Result<Json, BridgeError> {
        let data = self.run(
            "query($id: String!) { viewer { id } team(id: $id) { members(first: 250) { nodes { id name active } } } }",
            obj(vec![("id", s(team_id))]),
        )?;
        let mut members: Vec<(String, String)> = nodes(at(&data, &["team", "members"]))
            .iter()
            .filter(|m| !matches!(m.get("active"), Some(Json::Bool(false))))
            .map(|m| (text(m.get("id")), text(m.get("name"))))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        members.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        Ok(obj(vec![
            ("me", s(&text(at(&data, &["viewer", "id"])))),
            (
                "members",
                Json::Array(
                    members
                        .into_iter()
                        .map(|(id, name)| obj(vec![("id", s(&id)), ("name", s(&name))]))
                        .collect(),
                ),
            ),
        ]))
    }

    /// 담당자 바꾸기. `assignee` 가 None 이면 담당자 없음.
    pub fn set_assignee(&self, id: &str, assignee: Option<&str>) -> Result<Json, BridgeError> {
        let data = self.run(
            "mutation($id: String!, $assigneeId: String) { issueUpdate(id: $id, input: { assigneeId: $assigneeId }) { success } }",
            obj(vec![("id", s(id)), ("assigneeId", assignee.map_or(Json::Null, s))]),
        )?;
        success(&data, "issueUpdate").map(|_| Json::Null)
    }

    /// 이슈를 휴지통으로 옮긴다(30일 동안 Linear 에서 되살릴 수 있다. 하위 이슈도 함께 간다).
    pub fn delete(&self, id: &str) -> Result<Json, BridgeError> {
        let data = self.run(
            "mutation($id: String!) { issueDelete(id: $id) { success } }",
            obj(vec![("id", s(id))]),
        )?;
        success(&data, "issueDelete").map(|_| Json::Null)
    }

    pub fn comment(&self, id: &str, body: &str) -> Result<Json, BridgeError> {
        if body.trim().is_empty() {
            return Err(BridgeError::bad_args("body is required"));
        }
        let data = self.run(
            "mutation($input: CommentCreateInput!) { commentCreate(input: $input) { success } }",
            obj(vec![(
                "input",
                obj(vec![("issueId", s(id)), ("body", s(body))]),
            )]),
        )?;
        success(&data, "commentCreate").map(|_| Json::Null)
    }
}

fn success(data: &Json, field: &str) -> Result<(), BridgeError> {
    match at(data, &[field, "success"]) {
        Some(Json::Bool(true)) => Ok(()),
        _ => Err(BridgeError::new(
            "linear-failed",
            format!("{field} did not succeed"),
        )),
    }
}

/// 페이지 요청 하나(키 관리 포함). 막는다 — 호스트가 백그라운드에서 부른다.
pub fn dispatch(verb: &str, args: &Json) -> Result<Json, BridgeError> {
    let http = Http::from_env();
    match verb {
        "linear.status" => Ok(obj(vec![("source", key_source().map_or(Json::Null, s))])),
        "linear.setKey" => {
            let key = args
                .get("key")
                .and_then(Json::as_str)
                .map(str::trim)
                .unwrap_or_default();
            check_key(key)?;
            // 저장하기 전에 키가 맞는지 확인한다(틀린 키를 남기지 않는다).
            let who = Client {
                transport: &http,
                key: key.to_string(),
            }
            .viewer()?;
            beamlink_host::macos::keychain::set_password(KEY_SERVICE, KEY_ACCOUNT, key.as_bytes())
                .map_err(|e| BridgeError::new("keychain-failed", e.to_string()))?;
            Ok(who)
        }
        "linear.clearKey" => {
            beamlink_host::macos::keychain::delete_password(KEY_SERVICE, KEY_ACCOUNT)
                .map(|_| Json::Null)
                .map_err(|e| BridgeError::new("keychain-failed", e.to_string()))
        }
        _ => {
            let key = current_key()
                .ok_or_else(|| BridgeError::new("linear-no-key", "no Linear API key"))?;
            // 앱을 다시 켠 뒤에도 남은 outbox 등록을 이어서 중계한다(등록이 없으면 곧 끝난다).
            super::outbox::ensure_relay();
            dispatch_with(
                &Client {
                    transport: &http,
                    key,
                },
                verb,
                args,
            )
        }
    }
}

/// 저장된 키로 만든 클라이언트로 `f` 를 부른다(막는다 — outbox 중계 등 페이지 밖에서).
pub fn with_client<R>(
    f: impl FnOnce(&Client<'_, Http>) -> Result<R, BridgeError>,
) -> Result<R, BridgeError> {
    let key =
        current_key().ok_or_else(|| BridgeError::new("linear-no-key", "no Linear API key"))?;
    f(&Client {
        transport: &Http::from_env(),
        key,
    })
}

/// 저장된 키(키체인·셸 프로필) 주인의 Linear 사용자 id. 막는다.
pub fn my_id() -> Result<String, BridgeError> {
    let key =
        current_key().ok_or_else(|| BridgeError::new("linear-no-key", "no Linear API key"))?;
    Client {
        transport: &Http::from_env(),
        key,
    }
    .viewer_id()
}

/// 키가 필요한 요청(시험에서는 가짜 전송으로).
pub fn dispatch_with<T: Transport>(
    client: &Client<'_, T>,
    verb: &str,
    args: &Json,
) -> Result<Json, BridgeError> {
    match verb {
        "linear.teams" => client.teams(),
        "linear.states" => client.states(id_arg(args, "teamId")?),
        "linear.projects" => {
            client.projects(args.get("query").and_then(Json::as_str).unwrap_or(""))
        }
        "linear.issues" => client.issues(args),
        "linear.issue" => client.issue(id_arg(args, "id")?),
        "linear.create" => client.create(args),
        "linear.setState" => client.set_state(id_arg(args, "id")?, id_arg(args, "stateId")?),
        "linear.members" => client.members(id_arg(args, "teamId")?),
        "linear.setAssignee" => {
            let assignee = match args.get("assigneeId") {
                None | Some(Json::Null) => None,
                Some(_) => Some(id_arg(args, "assigneeId")?),
            };
            client.set_assignee(id_arg(args, "id")?, assignee)
        }
        "linear.delete" => client.delete(id_arg(args, "id")?),
        "linear.comment" => {
            let id = id_arg(args, "id")?;
            client.comment(id, args.get("body").and_then(Json::as_str).unwrap_or(""))
        }
        other => Err(BridgeError::unknown_verb(other)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// 보낸 본문·키를 적고 정해진 답을 돌려주는 가짜 전송.
    struct Fake {
        status: isize,
        answer: String,
        sent: RefCell<Vec<(Json, String)>>,
    }

    impl Transport for Fake {
        fn post(&self, body: &[u8], key: &str) -> Result<(isize, Vec<u8>), String> {
            self.sent.borrow_mut().push((
                beamlink_protocol::parse_json(body).unwrap(),
                key.to_string(),
            ));
            Ok((self.status, self.answer.clone().into_bytes()))
        }
    }

    fn fake(status: isize, answer: &str) -> Fake {
        Fake {
            status,
            answer: answer.into(),
            sent: RefCell::new(Vec::new()),
        }
    }

    fn args(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    #[test]
    fn issues_send_filters_and_normalize_rows() {
        let t = fake(
            200,
            r#"{"data":{"issues":{"nodes":[{"id":"u1","identifier":"ACM-7","title":"Crash","url":"https://linear.app/x/issue/ACM-7",
            "priority":2,"updatedAt":"2026-12-05T00:00:00.000Z","state":{"name":"In Progress","type":"started"},"assignee":{"name":"Kim"},
            "parent":{"identifier":"ACM-1"},"labels":{"nodes":[{"name":"Bug"}]},"project":{"id":"p1","name":"BeamLink"}}]}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "lin_api_x".into(),
        };
        let rows = dispatch_with(
            &client,
            "linear.issues",
            &args(r#"{"teamId":"t-1","projectId":"p1"}"#),
        )
        .unwrap();
        let (sent, key) = t.sent.borrow()[0].clone();
        assert_eq!(key, "lin_api_x");
        let query = sent.get("query").and_then(Json::as_str).unwrap();
        assert!(query.contains("issues(first: 100, filter: $filter, orderBy: updatedAt)"));
        let filter = at(&sent, &["variables", "filter"]).unwrap();
        assert_eq!(
            at(filter, &["team", "id", "eq"]).and_then(Json::as_str),
            Some("t-1")
        );
        assert_eq!(
            at(filter, &["project", "id", "eq"]).and_then(Json::as_str),
            Some("p1")
        );
        assert!(
            at(filter, &["state", "type", "nin"]).is_some(),
            "열린 것만이 기본"
        );
        let Json::Array(rows) = rows else { panic!() };
        assert_eq!(
            rows[0].get("identifier").and_then(Json::as_str),
            Some("ACM-7")
        );
        assert_eq!(
            rows[0].get("stateType").and_then(Json::as_str),
            Some("started")
        );
        assert_eq!(rows[0].get("parent").and_then(Json::as_str), Some("ACM-1"));
        assert_eq!(rows[0].get("priority").and_then(Json::integer), Some(2));
        // 모두 보기는 상태 거르기를 뺀다.
        dispatch_with(&client, "linear.issues", &args(r#"{"open":false}"#)).unwrap();
        let (sent, _) = t.sent.borrow()[1].clone();
        assert!(at(&sent, &["variables", "filter", "state"]).is_none());
        // 내 이슈·검색(제목 또는 번호).
        dispatch_with(
            &client,
            "linear.issues",
            &args(r#"{"mine":true,"search":"ACM-12"}"#),
        )
        .unwrap();
        let (sent, _) = t.sent.borrow()[2].clone();
        let filter = at(&sent, &["variables", "filter"]).unwrap();
        assert_eq!(
            at(filter, &["assignee", "isMe", "eq"]),
            Some(&Json::Bool(true))
        );
        let Some(Json::Array(or)) = filter.get("or") else {
            panic!()
        };
        assert_eq!(
            at(&or[1], &["number", "eq"]).and_then(Json::integer),
            Some(12)
        );
    }

    #[test]
    fn writes_use_documented_mutations() {
        let t = fake(
            200,
            r#"{"data":{"issueCreate":{"success":true,"issue":{"id":"u9","identifier":"ACM-9","url":"https://linear.app/x/issue/ACM-9"}}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        let made = dispatch_with(&client, "linear.create", &args(r#"{"teamId":"t-1","title":" New ","body":"line\nline","projectId":"p1","priority":2}"#)).unwrap();
        assert_eq!(made.get("identifier").and_then(Json::as_str), Some("ACM-9"));
        let (sent, _) = t.sent.borrow()[0].clone();
        assert!(
            sent.get("query")
                .and_then(Json::as_str)
                .unwrap()
                .contains("issueCreate(input: $input)")
        );
        let input = at(&sent, &["variables", "input"]).unwrap();
        assert_eq!(input.get("title").and_then(Json::as_str), Some("New"));
        assert_eq!(
            input.get("description").and_then(Json::as_str),
            Some("line\nline")
        );
        assert_eq!(input.get("priority").and_then(Json::integer), Some(2));
        // 잘못된 id·빈 제목은 보내기 전에 거절.
        assert_eq!(
            dispatch_with(
                &client,
                "linear.create",
                &args(r#"{"teamId":"a b","title":"x"}"#)
            )
            .unwrap_err()
            .code,
            "bad-args"
        );
        assert_eq!(
            dispatch_with(
                &client,
                "linear.create",
                &args(r#"{"teamId":"t","title":" "}"#)
            )
            .unwrap_err()
            .code,
            "bad-args"
        );
        assert_eq!(t.sent.borrow().len(), 1);

        let t = fake(200, r#"{"data":{"issueUpdate":{"success":true}}}"#);
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        dispatch_with(
            &client,
            "linear.setState",
            &args(r#"{"id":"ACM-9","stateId":"s-done"}"#),
        )
        .unwrap();
        let (sent, _) = t.sent.borrow()[0].clone();
        assert_eq!(
            at(&sent, &["variables", "stateId"]).and_then(Json::as_str),
            Some("s-done")
        );

        let t = fake(200, r#"{"data":{"commentCreate":{"success":false}}}"#);
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        assert_eq!(
            dispatch_with(
                &client,
                "linear.comment",
                &args(r#"{"id":"ACM-9","body":"hi"}"#)
            )
            .unwrap_err()
            .code,
            "linear-failed"
        );
        let (sent, _) = t.sent.borrow()[0].clone();
        assert_eq!(
            at(&sent, &["variables", "input", "issueId"]).and_then(Json::as_str),
            Some("ACM-9")
        );
    }

    #[test]
    fn detail_sorts_states_and_errors_are_read() {
        let t = fake(
            200,
            r#"{"data":{"issue":{"id":"u1","identifier":"ACM-7","title":"Crash","description":"d",
            "state":{"name":"Todo","type":"unstarted"},"comments":{"nodes":[{"body":"c","createdAt":"t","user":{"name":"Lee"}}]},
            "team":{"id":"t-1","states":{"nodes":[{"id":"s2","name":"Done","type":"completed","position":3},{"id":"s1","name":"Todo","type":"unstarted","position":1}]}}}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        let detail = dispatch_with(&client, "linear.issue", &args(r#"{"id":"ACM-7"}"#)).unwrap();
        let Some(Json::Array(states)) = detail.get("states") else {
            panic!()
        };
        assert_eq!(
            states[0].get("id").and_then(Json::as_str),
            Some("s1"),
            "position 순"
        );
        assert_eq!(detail.get("teamId").and_then(Json::as_str), Some("t-1"));
        assert_eq!(
            at(&detail, &["comments"]).map(|c| matches!(c, Json::Array(v) if v.len() == 1)),
            Some(true)
        );

        assert_eq!(read_response(401, b"{}").unwrap_err().code, "linear-auth");
        let auth = read_response(200, br#"{"errors":[{"message":"Authentication required","extensions":{"code":"AUTHENTICATION_ERROR"}}]}"#).unwrap_err();
        assert_eq!(
            (auth.code, auth.message.as_str()),
            ("linear-auth", "Authentication required")
        );
        assert_eq!(
            read_response(500, b"oops").unwrap_err().code,
            "linear-failed"
        );
        assert!(
            check_key("lin_api_abc").is_ok() && check_key("a b").is_err() && check_key("").is_err()
        );
        assert_eq!(
            Http {
                endpoint: ENDPOINT.into()
            }
            .endpoint,
            "https://api.linear.app/graphql"
        );
    }

    #[test]
    fn relay_target_keeps_open_children_and_a_review_state() {
        let t = fake(
            200,
            r#"{"data":{"issue":{"id":"i1","identifier":"ACM-7","team":{"states":{"nodes":[{"id":"s0","name":"Reviewed","type":"completed"},{"id":"s1","name":"In Review","type":"started"}]}},"children":{"nodes":[{"id":"i2","identifier":"ACM-8","state":{"type":"started"}},{"id":"i3","identifier":"ACM-9","state":{"type":"completed"}}]}}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        let got = client.relay_target("ACM-7").unwrap();
        assert_eq!(
            got.issues,
            [
                ("i1".to_string(), "ACM-7".to_string()),
                ("i2".into(), "ACM-8".into())
            ]
        );
        assert_eq!(got.review, Some(("s1".into(), "In Review".into())));
        // Done 이라는 이름이 없으면 완료 종류의 첫째.
        assert_eq!(got.done, Some(("s0".into(), "Reviewed".into())));
        let none = fake(200, r#"{"data":{"issue":null}}"#);
        let client = Client {
            transport: &none,
            key: "k".into(),
        };
        assert!(client.relay_target("ACM-1").is_err());
    }

    #[test]
    fn states_come_in_position_order() {
        let t = fake(
            200,
            r#"{"data":{"team":{"states":{"nodes":[{"id":"b","name":"Done","type":"completed","color":"green","position":3},{"id":"a","name":"Todo","type":"unstarted","color":"gray","position":0.5}]}}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        let got = dispatch_with(&client, "linear.states", &args(r#"{"teamId":"t-1"}"#)).unwrap();
        let Json::Array(items) = got else { panic!() };
        let names: Vec<_> = items
            .iter()
            .filter_map(|i| i.get("name").and_then(Json::as_str))
            .collect();
        assert_eq!(names, ["Todo", "Done"]);
        assert!(dispatch_with(&client, "linear.states", &args("{}")).is_err());
    }

    /// 담당자 목록은 그 팀의 활성 멤버(이름순)와 나의 id, 바꾸기는 id 또는 null(담당자 없음).
    #[test]
    fn assignee_choices_and_changes() {
        let t = fake(
            200,
            r#"{"data":{"viewer":{"id":"u-me"},"team":{"members":{"nodes":[{"id":"u-z","name":"zed","active":true},{"id":"u-old","name":"Gone","active":false},{"id":"u-a","name":"Ann","active":true}]}}}}"#,
        );
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        let got = dispatch_with(&client, "linear.members", &args(r#"{"teamId":"t-1"}"#)).unwrap();
        assert_eq!(got.get("me").and_then(Json::as_str), Some("u-me"));
        let Some(Json::Array(members)) = got.get("members") else {
            panic!()
        };
        let ids: Vec<_> = members
            .iter()
            .filter_map(|m| m.get("id").and_then(Json::as_str))
            .collect();
        assert_eq!(
            ids,
            ["u-a", "u-z"],
            "inactive members are left out, names sorted"
        );

        for (body, expected) in [
            (
                r#"{"id":"ACM-9","assigneeId":"u-a"}"#,
                Json::String("u-a".into()),
            ),
            (r#"{"id":"ACM-9","assigneeId":null}"#, Json::Null),
        ] {
            let t = fake(200, r#"{"data":{"issueUpdate":{"success":true}}}"#);
            let client = Client {
                transport: &t,
                key: "k".into(),
            };
            dispatch_with(&client, "linear.setAssignee", &args(body)).unwrap();
            let (sent, _) = t.sent.borrow()[0].clone();
            assert_eq!(
                at(&sent, &["variables", "assigneeId"]),
                Some(&expected),
                "{body}"
            );
        }
        assert_eq!(
            dispatch_with(
                &client,
                "linear.setAssignee",
                &args(r#"{"id":"ACM-9","assigneeId":"x y"}"#)
            )
            .unwrap_err()
            .code,
            "bad-args"
        );
    }

    #[test]
    fn deleting_moves_one_issue_to_the_trash() {
        let t = fake(200, r#"{"data":{"issueDelete":{"success":true}}}"#);
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        dispatch_with(&client, "linear.delete", &args(r#"{"id":"ACM-9"}"#)).unwrap();
        let (sent, _) = t.sent.borrow()[0].clone();
        assert_eq!(
            at(&sent, &["variables", "id"]).and_then(Json::as_str),
            Some("ACM-9")
        );
        // 완전 삭제는 요청하지 않는다.
        let query = sent.get("query").and_then(Json::as_str).unwrap();
        assert!(query.contains("issueDelete") && !query.contains("permanently"));
        assert!(dispatch_with(&client, "linear.delete", &args("{}")).is_err());
        let t = fake(200, r#"{"data":{"issueDelete":{"success":false}}}"#);
        let client = Client {
            transport: &t,
            key: "k".into(),
        };
        assert!(dispatch_with(&client, "linear.delete", &args(r#"{"id":"ACM-9"}"#)).is_err());
    }
}
