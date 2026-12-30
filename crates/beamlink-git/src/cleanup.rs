//! 머지된 브랜치 정리(Branch cleanup).
//!
//! 찾기: 기준 브랜치(main·master·develop 중 있는 것, 로컬과 `origin/` 둘 다)에 머지된 로컬·원격(origin) 브랜치.
//! 스쿼시 머지는 머지 커밋이 없어 `--merged` 로 안 잡히므로, 머지된 PR 의 (head 이름, head 커밋)이 브랜치 팁과
//! 같으면 머지된 것으로 본다(gh 가 있을 때만 — 없으면 일반 머지만).
//!
//! 빼는 것: 기준 브랜치 자신, 현재 브랜치, 워크트리에 체크아웃된 브랜치, 팁이 기준 팁과 같은 브랜치(방금 만든
//! 빈 브랜치일 수 있다 — 지우면 놀랄 수 있어 안전하게 뺀다).
//!
//! 지우기: 고를 때 본 팁과 지금 팁이 같을 때만 원자적으로 지운다 — 로컬은 `git update-ref -d <ref> <old>`,
//! 원격은 `git push --force-with-lease=<ref>:<old> origin :<ref>`. 그사이 누가 커밋을 올렸으면 지우지 않는다.

use std::collections::{HashMap, HashSet};

use beamlink_protocol::Json;

use crate::run::{Git, GitError, REMOTE_TIMEOUT, locate, run_process};

/// 기준이 될 수 있는 브랜치 이름(있는 것만 쓴다). 이 이름의 브랜치는 지우지 않는다.
pub const BASE_NAMES: &[&str] = &["main", "master", "develop"];
/// 원격은 origin 하나만 본다.
pub const REMOTE: &str = "origin";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 로컬은 `feature`, 원격도 `feature`(앞의 `origin/` 없이).
    pub name: String,
    pub remote: bool,
    /// 고를 때 본 팁.
    pub sha: String,
    /// `merged` 또는 `squash`.
    pub how: &'static str,
    /// 머지된 기준(`main`·`origin/main` …).
    pub into: String,
}

impl Candidate {
    pub fn to_json(&self) -> Json {
        Json::Object(vec![
            ("name".into(), Json::String(self.name.clone())),
            ("remote".into(), Json::Bool(self.remote)),
            ("sha".into(), Json::String(self.sha.clone())),
            ("how".into(), Json::String(self.how.into())),
            ("into".into(), Json::String(self.into.clone())),
        ])
    }
}

/// 머지된 PR 하나(gh `headRefName`·`headRefOid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPull {
    pub head: String,
    pub sha: String,
}

/// `refname\0objectname` 줄들 → (refname, sha).
fn refs(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (name, sha) = line.split_once('\0')?;
            (!name.is_empty() && !sha.is_empty()).then(|| (name.to_string(), sha.to_string()))
        })
        .collect()
}

/// 순수 판정: 모든 브랜치(full ref → 팁), 기준별 머지된 ref 집합, 기준 팁들, 지키는 이름, 머지된 PR 로 후보를 고른다.
pub fn select(
    tips: &[(String, String)],
    merged_into: &[(String, HashSet<String>)],
    base_tips: &HashSet<String>,
    keep: &HashSet<String>,
    pulls: &[MergedPull],
) -> Vec<Candidate> {
    let prefix_remote = format!("refs/remotes/{REMOTE}/");
    let squash: HashMap<&str, &str> = pulls
        .iter()
        .map(|p| (p.head.as_str(), p.sha.as_str()))
        .collect();
    let mut out = Vec::new();
    for (full, sha) in tips {
        let (name, remote) = if let Some(name) = full.strip_prefix("refs/heads/") {
            (name, false)
        } else if let Some(name) = full.strip_prefix(&prefix_remote) {
            (name, true)
        } else {
            continue;
        };
        if name == "HEAD" || BASE_NAMES.contains(&name) || base_tips.contains(sha) {
            continue;
        }
        if !remote && keep.contains(name) {
            continue;
        }
        let merged = merged_into
            .iter()
            .find(|(_, refs)| refs.contains(full))
            .map(|(base, _)| base.clone());
        let (how, into) = match merged {
            Some(base) => ("merged", base),
            None if squash.get(name).is_some_and(|tip| *tip == sha) => {
                ("squash", "pull request".to_string())
            }
            None => continue,
        };
        out.push(Candidate {
            name: name.to_string(),
            remote,
            sha: sha.clone(),
            how,
            into,
        });
    }
    out.sort_by(|a, b| a.remote.cmp(&b.remote).then_with(|| a.name.cmp(&b.name)));
    out
}

/// gh 로 머지된 PR(최근 200개). gh 가 없거나 실패하면 빈 목록.
fn merged_pulls(git: &Git) -> Vec<MergedPull> {
    let Some(gh) = locate("gh") else {
        return Vec::new();
    };
    let env = vec![("GH_PROMPT_DISABLED".to_string(), "1".to_string())];
    let Ok(output) = run_process(
        &gh,
        &[
            "pr",
            "list",
            "--state",
            "merged",
            "--limit",
            "200",
            "--json",
            "headRefName,headRefOid",
        ],
        Some(git.root()),
        None,
        &env,
        REMOTE_TIMEOUT,
    ) else {
        return Vec::new();
    };
    if !output.succeeded() {
        return Vec::new();
    }
    match beamlink_protocol::parse_json(&output.stdout) {
        Ok(Json::Array(items)) => items
            .iter()
            .filter_map(|item| {
                Some(MergedPull {
                    head: item.get("headRefName")?.as_str()?.to_string(),
                    sha: item.get("headRefOid")?.as_str()?.to_string(),
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl Git {
    /// 지워도 되는 머지된 브랜치. `use_pulls` 가 거짓이면 gh 를 부르지 않는다(시험·오프라인).
    pub fn cleanup_candidates(&self, use_pulls: bool) -> Result<Vec<Candidate>, GitError> {
        let format = "--format=%(refname)%00%(objectname)";
        let tips = refs(
            &self
                .run(&[
                    "for-each-ref",
                    format,
                    "refs/heads",
                    &format!("refs/remotes/{REMOTE}"),
                ])?
                .text(),
        );
        let known: HashSet<&str> = tips.iter().map(|(r, _)| r.as_str()).collect();
        let mut merged_into = Vec::new();
        let mut base_tips = HashSet::new();
        for base in BASE_NAMES {
            for full in [
                format!("refs/heads/{base}"),
                format!("refs/remotes/{REMOTE}/{base}"),
            ] {
                if !known.contains(full.as_str()) {
                    continue;
                }
                if let Some((_, sha)) = tips.iter().find(|(r, _)| *r == full) {
                    base_tips.insert(sha.clone());
                }
                let merged: HashSet<String> = refs(
                    &self
                        .run(&[
                            "for-each-ref",
                            format,
                            &format!("--merged={full}"),
                            "refs/heads",
                            &format!("refs/remotes/{REMOTE}"),
                        ])?
                        .text(),
                )
                .into_iter()
                .map(|(r, _)| r)
                .collect();
                let label = full
                    .strip_prefix("refs/heads/")
                    .or_else(|| full.strip_prefix("refs/remotes/"))
                    .unwrap_or(&full)
                    .to_string();
                merged_into.push((label, merged));
            }
        }
        // 지금 브랜치와 워크트리에 체크아웃된 브랜치는 지우지 않는다.
        let mut keep: HashSet<String> = self
            .worktrees()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|f| f.branch)
            .collect();
        if let Ok(current) = self.run(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
            keep.insert(current.text().trim().to_string());
        }
        let pulls = if use_pulls {
            merged_pulls(self)
        } else {
            Vec::new()
        };
        Ok(select(&tips, &merged_into, &base_tips, &keep, &pulls))
    }

    /// 고를 때 본 팁(`sha`)과 지금 팁이 같을 때만 지운다. 바뀌었으면 Rejected.
    pub fn delete_if_unchanged(&self, name: &str, remote: bool, sha: &str) -> Result<(), GitError> {
        self.check_branch_name(name)?;
        if sha.len() < 7 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(GitError::Rejected(format!("커밋 해시가 아니에요: {sha}")));
        }
        if BASE_NAMES.contains(&name) {
            return Err(GitError::Rejected(format!(
                "기준 브랜치는 지우지 않아요: {name}"
            )));
        }
        let refname = format!("refs/heads/{name}");
        if remote {
            let output = self.run_unchecked(
                &[
                    "push",
                    "--porcelain",
                    &format!("--force-with-lease={refname}:{sha}"),
                    REMOTE,
                    &format!(":{refname}"),
                ],
                None,
                REMOTE_TIMEOUT,
            )?;
            if !output.succeeded() {
                // --porcelain 은 거절 이유("stale info")를 stdout 에 쓴다.
                let text = format!("{}\n{}", output.text(), output.stderr);
                return Err(if text.contains("stale info") {
                    GitError::Rejected(format!("원격 {name} 이(가) 그사이 바뀌어 지우지 않았어요"))
                } else {
                    GitError::Failed {
                        command: format!("git push {REMOTE} :{refname}"),
                        status: output.status,
                        stderr: output.stderr.trim().to_string(),
                    }
                });
            }
            // 로컬의 원격 추적 ref 도 정리(push 가 이미 했으면 실패해도 괜찮다).
            let _ = self.run(&["update-ref", "-d", &format!("refs/remotes/{REMOTE}/{name}")]);
            return Ok(());
        }
        self.run(&["update-ref", "-d", &refname, sha])
            .map_err(|_| {
                GitError::Rejected(format!("{name} 이(가) 그사이 바뀌어 지우지 않았어요"))
            })?;
        // 브랜치 설정(upstream 등)도 `branch -D` 처럼 지운다. 없으면 실패하므로 결과는 무시.
        let _ = self.run(&["config", "--remove-section", &format!("branch.{name}")]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn picks_merged_and_squashed_and_skips_protected() {
        let tips: Vec<(String, String)> = [
            ("refs/heads/main", "m1"),
            ("refs/heads/done", "d1"),
            ("refs/heads/squashed", "s1"),
            ("refs/heads/wip", "w1"),
            ("refs/heads/fresh", "m1"),
            ("refs/heads/checked", "c1"),
            ("refs/remotes/origin/HEAD", "m1"),
            ("refs/remotes/origin/main", "m1"),
            ("refs/remotes/origin/done", "d1"),
            ("refs/remotes/origin/squashed", "s0"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let merged = vec![(
            "main".to_string(),
            set(&[
                "refs/heads/main",
                "refs/heads/done",
                "refs/heads/fresh",
                "refs/heads/checked",
                "refs/remotes/origin/done",
            ]),
        )];
        let pulls = vec![MergedPull {
            head: "squashed".into(),
            sha: "s1".into(),
        }];
        let out = select(&tips, &merged, &set(&["m1"]), &set(&["checked"]), &pulls);
        let names: Vec<(String, bool, &str)> = out
            .iter()
            .map(|c| (c.name.clone(), c.remote, c.how))
            .collect();
        assert_eq!(
            names,
            vec![
                ("done".to_string(), false, "merged"),
                ("squashed".to_string(), false, "squash"),
                ("done".to_string(), true, "merged"),
            ],
            "원격 squashed 는 팁(s0)이 PR(s1)과 달라 빠진다, fresh 는 기준 팁과 같아 빠진다"
        );
    }

    #[test]
    fn refs_lines_need_both_parts() {
        assert_eq!(
            refs("a\0b\nbad\n\0x\n"),
            vec![("a".to_string(), "b".to_string())]
        );
    }
}
