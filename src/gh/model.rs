//! What `gh ... --json` returns, as plain data. Every field is optional on the wire: gh sends
//! `null` for deleted users, missing review decisions and so on, so nothing here may fail on it.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer};

/// Turn `null` into the type's default.
pub fn nz<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Author {
    #[serde(default, deserialize_with = "nz")]
    pub login: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Label {
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
}

/// How a check ended up, for a one-glyph summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Pass,
    Fail,
    Pending,
    Skip,
}

/// One entry of `statusCheckRollup`: either a check run (GitHub Actions and friends) or a
/// legacy commit status. They carry different fields, so this holds the union of both.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Rollup {
    #[serde(default, rename = "__typename", deserialize_with = "nz")]
    pub typename: String,
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
    #[serde(default, deserialize_with = "nz")]
    pub context: String,
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
    #[serde(default, deserialize_with = "nz")]
    pub conclusion: String,
    #[serde(default, deserialize_with = "nz")]
    pub state: String,
    #[serde(default, deserialize_with = "nz")]
    pub workflow_name: String,
}

impl Rollup {
    pub fn bucket(&self) -> Bucket {
        if self.typename == "StatusContext" || (self.status.is_empty() && !self.state.is_empty()) {
            return match self.state.as_str() {
                "SUCCESS" => Bucket::Pass,
                "FAILURE" | "ERROR" => Bucket::Fail,
                _ => Bucket::Pending,
            };
        }
        if self.status != "COMPLETED" {
            return Bucket::Pending;
        }
        match self.conclusion.as_str() {
            "SUCCESS" | "NEUTRAL" => Bucket::Pass,
            "SKIPPED" => Bucket::Skip,
            _ => Bucket::Fail,
        }
    }

    pub fn title(&self) -> String {
        let name = if self.name.is_empty() {
            &self.context
        } else {
            &self.name
        };
        if self.workflow_name.is_empty() {
            name.clone()
        } else {
            format!("{} / {}", self.workflow_name, name)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckCounts {
    pub pass: usize,
    pub fail: usize,
    pub pending: usize,
}

impl CheckCounts {
    pub fn of(items: &[Rollup]) -> CheckCounts {
        let mut c = CheckCounts::default();
        for i in items {
            match i.bucket() {
                Bucket::Pass => c.pass += 1,
                Bucket::Fail => c.fail += 1,
                Bucket::Pending => c.pending += 1,
                Bucket::Skip => {}
            }
        }
        c
    }

    pub fn is_empty(&self) -> bool {
        self.pass + self.fail + self.pending == 0
    }
}

// ----------------------------------------------------------------- pull requests

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Pr {
    #[serde(default)]
    pub number: u64,
    #[serde(default, deserialize_with = "nz")]
    pub title: String,
    #[serde(default, deserialize_with = "nz")]
    pub state: String,
    #[serde(default, deserialize_with = "nz")]
    pub is_draft: bool,
    #[serde(default, deserialize_with = "nz")]
    pub author: Author,
    #[serde(default, deserialize_with = "nz")]
    pub head_ref_name: String,
    #[serde(default, deserialize_with = "nz")]
    pub base_ref_name: String,
    #[serde(default, deserialize_with = "nz")]
    pub updated_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub review_decision: String,
    #[serde(default, deserialize_with = "nz")]
    pub status_check_rollup: Vec<Rollup>,
    #[serde(default, deserialize_with = "nz")]
    pub labels: Vec<Label>,
    #[serde(default, deserialize_with = "nz")]
    pub url: String,
    #[serde(default, deserialize_with = "nz")]
    pub mergeable: String,
}

impl Pr {
    pub fn is_open(&self) -> bool {
        self.state == "OPEN"
    }

    /// Changes whenever something about the PR changed, so cached details can be told apart.
    pub fn version(&self) -> String {
        format!("{}@{}", self.number, self.updated_at)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    #[serde(default, deserialize_with = "nz")]
    pub author: Author,
    #[serde(default, deserialize_with = "nz")]
    pub body: String,
    #[serde(default, deserialize_with = "nz")]
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    #[serde(default, deserialize_with = "nz")]
    pub author: Author,
    #[serde(default, deserialize_with = "nz")]
    pub body: String,
    #[serde(default, deserialize_with = "nz")]
    pub state: String,
    #[serde(default, deserialize_with = "nz")]
    pub submitted_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct PrFile {
    #[serde(default, deserialize_with = "nz")]
    pub path: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
}

/// A requested reviewer: a user (`login`) or a team (`name`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Requested {
    #[serde(default, deserialize_with = "nz")]
    pub login: String,
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PrDetail {
    #[serde(default, deserialize_with = "nz")]
    pub body: String,
    #[serde(default, deserialize_with = "nz")]
    pub comments: Vec<Comment>,
    #[serde(default, deserialize_with = "nz")]
    pub reviews: Vec<Review>,
    #[serde(default, deserialize_with = "nz")]
    pub files: Vec<PrFile>,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    #[serde(default, deserialize_with = "nz")]
    pub merge_state_status: String,
    #[serde(default, deserialize_with = "nz")]
    pub head_ref_oid: String,
    #[serde(default, deserialize_with = "nz")]
    pub review_requests: Vec<Requested>,
}

/// A row of `gh pr checks --json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Check {
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
    #[serde(default, deserialize_with = "nz")]
    pub workflow: String,
    #[serde(default, deserialize_with = "nz")]
    pub bucket: String,
}

impl Check {
    pub fn bucket(&self) -> Bucket {
        match self.bucket.as_str() {
            "pass" => Bucket::Pass,
            "fail" | "cancel" => Bucket::Fail,
            "skipping" => Bucket::Skip,
            _ => Bucket::Pending,
        }
    }

    pub fn title(&self) -> String {
        if self.workflow.is_empty() {
            self.name.clone()
        } else {
            format!("{} / {}", self.workflow, self.name)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrFull {
    pub detail: PrDetail,
    pub checks: Vec<Check>,
}

// ----------------------------------------------------------------------- issues

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    #[serde(default)]
    pub number: u64,
    #[serde(default, deserialize_with = "nz")]
    pub title: String,
    #[serde(default, deserialize_with = "nz")]
    pub state: String,
    #[serde(default, deserialize_with = "nz")]
    pub author: Author,
    #[serde(default, deserialize_with = "nz")]
    pub assignees: Vec<Author>,
    #[serde(default, deserialize_with = "nz")]
    pub labels: Vec<Label>,
    #[serde(default, deserialize_with = "nz")]
    pub updated_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub url: String,
}

impl Issue {
    pub fn is_open(&self) -> bool {
        self.state == "OPEN"
    }

    pub fn version(&self) -> String {
        format!("{}@{}", self.number, self.updated_at)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    #[serde(default, deserialize_with = "nz")]
    pub body: String,
    #[serde(default, deserialize_with = "nz")]
    pub comments: Vec<Comment>,
    #[serde(default, deserialize_with = "nz")]
    pub created_at: String,
}

// ------------------------------------------------------------------ workflow runs

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    #[serde(default)]
    pub database_id: u64,
    #[serde(default, deserialize_with = "nz")]
    pub display_title: String,
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
    #[serde(default, deserialize_with = "nz")]
    pub conclusion: String,
    #[serde(default, deserialize_with = "nz")]
    pub workflow_name: String,
    #[serde(default, deserialize_with = "nz")]
    pub head_branch: String,
    #[serde(default, deserialize_with = "nz")]
    pub event: String,
    #[serde(default, deserialize_with = "nz")]
    pub created_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub url: String,
    #[serde(default)]
    pub attempt: u64,
}

impl Run {
    pub fn is_active(&self) -> bool {
        self.status != "completed"
    }

    pub fn bucket(&self) -> Bucket {
        if self.is_active() {
            return Bucket::Pending;
        }
        match self.conclusion.as_str() {
            "success" | "neutral" => Bucket::Pass,
            "skipped" => Bucket::Skip,
            _ => Bucket::Fail,
        }
    }

    pub fn version(&self) -> String {
        format!("{}:{}:{}", self.database_id, self.status, self.conclusion)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
    #[serde(default, deserialize_with = "nz")]
    pub conclusion: String,
    #[serde(default, deserialize_with = "nz")]
    pub started_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub completed_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
    #[serde(default, deserialize_with = "nz")]
    pub conclusion: String,
    #[serde(default, deserialize_with = "nz")]
    pub started_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub completed_at: String,
    #[serde(default, deserialize_with = "nz")]
    pub steps: Vec<Step>,
}

pub fn status_bucket(status: &str, conclusion: &str) -> Bucket {
    if status != "completed" {
        return Bucket::Pending;
    }
    match conclusion {
        "success" | "neutral" => Bucket::Pass,
        "skipped" => Bucket::Skip,
        _ => Bucket::Fail,
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RunDetail {
    #[serde(default, deserialize_with = "nz")]
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Workflow {
    #[serde(default)]
    pub id: u64,
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
    #[serde(default, deserialize_with = "nz")]
    pub state: String,
}

// ------------------------------------------------------------------------- time

/// Seconds since the Unix epoch for `2026-12-16T10:43:22Z`.
pub fn epoch(ts: &str) -> Option<i64> {
    let n = |from: usize, len: usize| ts.get(from..from + len)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 2)?, n(8, 2)?);
    let (hh, mm, ss) = (n(11, 2)?, n(14, 2)?, n(17, 2)?);
    // days from civil (Howard Hinnant's algorithm)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// A moment as seconds, or None for "not yet": GitHub writes `0001-01-01T00:00:00Z` for a job
/// or step that has not started or finished.
pub fn when(ts: &str) -> Option<i64> {
    epoch(ts).filter(|t| *t > 946_684_800)
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// "5m", "3h", "2d", "7mo", "2y": how long ago a timestamp was, as short as possible.
pub fn ago_at(ts: &str, now: i64) -> String {
    let Some(then) = epoch(ts) else {
        return String::new();
    };
    let s = (now - then).max(0);
    match s {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        86_400..=2_591_999 => format!("{}d", s / 86_400),
        2_592_000..=31_535_999 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

pub fn ago(ts: &str) -> String {
    ago_at(ts, now_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_pr_list_with_nulls_and_mixed_check_rollups() {
        let json = r#"[
          {"number": 7, "title": "Add login", "state": "OPEN", "isDraft": false,
           "author": {"login": "alice", "is_bot": false},
           "headRefName": "feat/login", "baseRefName": "main",
           "updatedAt": "2026-12-16T10:43:22Z", "reviewDecision": "APPROVED",
           "statusCheckRollup": [
             {"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS", "workflowName": "CI"},
             {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE", "workflowName": "CI"},
             {"__typename": "CheckRun", "name": "build", "status": "IN_PROGRESS", "conclusion": "", "workflowName": "CI"},
             {"__typename": "StatusContext", "context": "ci/legacy", "state": "SUCCESS"}
           ],
           "labels": [{"name": "bug"}], "url": "https://github.com/o/r/pull/7", "mergeable": "MERGEABLE"},
          {"number": 8, "title": "Ghost", "state": "MERGED", "author": null, "statusCheckRollup": null,
           "labels": null, "reviewDecision": "", "isDraft": null}
        ]"#;
        let prs: Vec<Pr> = serde_json::from_str(json).unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].author.login, "alice");
        assert_eq!(
            CheckCounts::of(&prs[0].status_check_rollup),
            CheckCounts {
                pass: 2,
                fail: 1,
                pending: 1
            }
        );
        assert_eq!(prs[0].status_check_rollup[0].title(), "CI / test");
        assert_eq!(prs[0].status_check_rollup[3].title(), "ci/legacy");
        assert_eq!(prs[1].author.login, "", "a deleted user is not an error");
        assert!(prs[1].status_check_rollup.is_empty() && prs[1].labels.is_empty());
        assert!(!prs[1].is_open());
    }

    #[test]
    fn parses_details_and_runs() {
        let d: PrDetail = serde_json::from_str(
            r#"{"body": "hello", "comments": [{"author": {"login": "bob"}, "body": "hi", "createdAt": "2026-01-01T00:00:00Z"}],
                "reviews": [{"author": null, "state": "APPROVED", "body": ""}],
                "files": [{"path": "a.rs", "additions": 3, "deletions": 1}],
                "additions": 3, "deletions": 1, "changedFiles": 1, "headRefOid": "abc"}"#,
        )
        .unwrap();
        assert_eq!(d.comments[0].author.login, "bob");
        assert_eq!(d.files[0].path, "a.rs");
        assert_eq!(d.head_ref_oid, "abc");

        // output of `gh run list --json` captured from a real repository
        let runs: Vec<Run> = serde_json::from_str(
            r#"[{"conclusion":"success","createdAt":"2026-12-16T10:43:22Z","databaseId":49777930077,
                 "displayTitle":"feat: more vscode like diff","event":"push","headBranch":"master",
                 "status":"completed","url":"https://github.com/arklnd/cGit/actions/runs/49777930077",
                 "workflowName":"Release"},
                {"conclusion":"","status":"in_progress","databaseId":2}]"#,
        )
        .unwrap();
        assert_eq!(runs[0].database_id, 49777930077);
        assert_eq!(runs[0].bucket(), Bucket::Pass);
        assert_eq!(runs[1].bucket(), Bucket::Pending);
        assert!(runs[1].is_active());
    }

    #[test]
    fn check_buckets() {
        let c = |b: &str| Check {
            bucket: b.into(),
            ..Default::default()
        };
        assert_eq!(c("pass").bucket(), Bucket::Pass);
        assert_eq!(c("fail").bucket(), Bucket::Fail);
        assert_eq!(c("cancel").bucket(), Bucket::Fail);
        assert_eq!(c("skipping").bucket(), Bucket::Skip);
        assert_eq!(c("pending").bucket(), Bucket::Pending);
    }

    #[test]
    fn timestamps() {
        assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(epoch("2026-12-16T10:43:22Z"), Some(1_797_417_802));
        assert_eq!(epoch("garbage"), None);
        let t = epoch("2026-12-16T10:00:00Z").unwrap();
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 30), "now");
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 5 * 60), "5m");
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 3 * 3600), "3h");
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 2 * 86_400), "2d");
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 90 * 86_400), "3mo");
        assert_eq!(ago_at("2026-12-16T10:00:00Z", t + 800 * 86_400), "2y");
        assert_eq!(ago_at("nonsense", t), "");
    }
}
