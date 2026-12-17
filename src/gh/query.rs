//! The questions cGit asks GitHub, and the filters the user can change.

use anyhow::Result;

use super::{Check, Gh, Issue, IssueDetail, Pr, PrDetail, PrFull, Run, RunDetail, Workflow};

/// Lists are fetched a page at a time; reaching the end of a full list asks for the next page.
pub const PAGE: usize = 100;
/// The most pages one list grows to: `gh` fetches the whole list again for every step, and a
/// list longer than this is better searched than scrolled.
pub const MAX_PAGES: usize = 10;

/// A list query that can ask for more of the same list.
pub trait Paged {
    fn key(&self) -> String;
    /// How many entries are asked for.
    fn limit(&self) -> usize;
    /// Ask for one more page. False when there is no more to ask for.
    fn grow(&mut self) -> bool;
}

fn pages_limit(more: usize) -> usize {
    PAGE * (1 + more.min(MAX_PAGES - 1))
}

macro_rules! paged {
    ($t:ty) => {
        impl Paged for $t {
            fn key(&self) -> String {
                <$t>::key(self)
            }
            fn limit(&self) -> usize {
                pages_limit(self.more)
            }
            fn grow(&mut self) -> bool {
                if self.more + 1 < MAX_PAGES {
                    self.more += 1;
                    true
                } else {
                    false
                }
            }
        }
    };
}
/// Logs and diffs are cut here so a huge one cannot stall the screen.
pub const MAX_LINES: usize = 40_000;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

// -------------------------------------------------------------------- pull requests

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PrState {
    #[default]
    Open,
    Merged,
    Closed,
    All,
}

impl PrState {
    pub fn flag(self) -> &'static str {
        match self {
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
            PrState::All => "all",
        }
    }

    pub fn next(self) -> PrState {
        match self {
            PrState::Open => PrState::Merged,
            PrState::Merged => PrState::Closed,
            PrState::Closed => PrState::All,
            PrState::All => PrState::Open,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PrScope {
    #[default]
    Everyone,
    Mine,
    ReviewRequested,
}

impl PrScope {
    pub fn label(self) -> &'static str {
        match self {
            PrScope::Everyone => "everyone",
            PrScope::Mine => "mine",
            PrScope::ReviewRequested => "review requested",
        }
    }

    pub fn next(self) -> PrScope {
        match self {
            PrScope::Everyone => PrScope::Mine,
            PrScope::Mine => PrScope::ReviewRequested,
            PrScope::ReviewRequested => PrScope::Everyone,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PrQuery {
    pub state: PrState,
    pub scope: PrScope,
    pub search: String,
    /// Pages fetched beyond the first.
    pub more: usize,
}

paged!(PrQuery);

const PR_FIELDS: &str = "number,title,state,isDraft,author,headRefName,baseRefName,updatedAt,reviewDecision,statusCheckRollup,labels,url,mergeable";
const PR_DETAIL_FIELDS: &str = "body,comments,reviews,files,additions,deletions,changedFiles,mergeStateStatus,headRefOid,reviewRequests";

impl PrQuery {
    pub fn key(&self) -> String {
        format!(
            "pulls:{}:{}:{}:{}",
            self.state.flag(),
            self.scope.label(),
            self.limit(),
            self.search
        )
    }

    pub fn args(&self) -> Vec<String> {
        let mut a = s(&["pr", "list", "--json", PR_FIELDS, "--limit"]);
        a.push(self.limit().to_string());
        a.extend(s(&["--state", self.state.flag()]));
        let mut search = Vec::new();
        match self.scope {
            PrScope::Everyone => {}
            PrScope::Mine => a.extend(s(&["--author", "@me"])),
            PrScope::ReviewRequested => search.push("review-requested:@me".to_string()),
        }
        if !self.search.trim().is_empty() {
            search.push(self.search.trim().to_string());
        }
        if !search.is_empty() {
            a.extend(["--search".to_string(), search.join(" ")]);
        }
        a
    }
}

impl Gh {
    pub fn pr_list(&self, q: &PrQuery) -> Result<Vec<Pr>> {
        self.json(&q.args())
    }

    /// Description, comments, reviews and files, plus the CI checks.
    pub fn pr_detail(&self, number: u64) -> Result<PrFull> {
        let n = number.to_string();
        let detail: PrDetail = self.json(&s(&["pr", "view", &n, "--json", PR_DETAIL_FIELDS]))?;
        // `gh pr checks` exits 1 when a check failed and 8 while some are pending, and says so
        // on stderr when there are none: the JSON on stdout is what counts
        let checks = self
            .exec(
                s(&[
                    "pr",
                    "checks",
                    &n,
                    "--json",
                    "name,workflow,bucket,state,link",
                ]),
                None,
            )
            .ok()
            .and_then(|o| serde_json::from_str::<Vec<Check>>(&o.stdout).ok())
            .unwrap_or_default();
        Ok(PrFull { detail, checks })
    }

    pub fn pr_diff(&self, number: u64) -> Result<String> {
        let n = number.to_string();
        let text = self.run(s(&["pr", "diff", &n, "--color", "never"]))?;
        Ok(cap_lines(text, MAX_LINES))
    }
}

// ------------------------------------------------------------------------- issues

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum IssueState {
    #[default]
    Open,
    Closed,
    All,
}

impl IssueState {
    pub fn flag(self) -> &'static str {
        match self {
            IssueState::Open => "open",
            IssueState::Closed => "closed",
            IssueState::All => "all",
        }
    }

    pub fn next(self) -> IssueState {
        match self {
            IssueState::Open => IssueState::Closed,
            IssueState::Closed => IssueState::All,
            IssueState::All => IssueState::Open,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum IssueScope {
    #[default]
    Everyone,
    Mine,
    Assigned,
}

impl IssueScope {
    pub fn label(self) -> &'static str {
        match self {
            IssueScope::Everyone => "everyone",
            IssueScope::Mine => "created by me",
            IssueScope::Assigned => "assigned to me",
        }
    }

    pub fn next(self) -> IssueScope {
        match self {
            IssueScope::Everyone => IssueScope::Mine,
            IssueScope::Mine => IssueScope::Assigned,
            IssueScope::Assigned => IssueScope::Everyone,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct IssueQuery {
    pub state: IssueState,
    pub scope: IssueScope,
    pub search: String,
    /// Pages fetched beyond the first.
    pub more: usize,
}

paged!(IssueQuery);

const ISSUE_FIELDS: &str = "number,title,state,author,assignees,labels,updatedAt,url";

impl IssueQuery {
    pub fn key(&self) -> String {
        format!(
            "issues:{}:{}:{}:{}",
            self.state.flag(),
            self.scope.label(),
            self.limit(),
            self.search
        )
    }

    pub fn args(&self) -> Vec<String> {
        let mut a = s(&["issue", "list", "--json", ISSUE_FIELDS, "--limit"]);
        a.push(self.limit().to_string());
        a.extend(s(&["--state", self.state.flag()]));
        match self.scope {
            IssueScope::Everyone => {}
            IssueScope::Mine => a.extend(s(&["--author", "@me"])),
            IssueScope::Assigned => a.extend(s(&["--assignee", "@me"])),
        }
        if !self.search.trim().is_empty() {
            a.extend(["--search".to_string(), self.search.trim().to_string()]);
        }
        a
    }
}

impl Gh {
    pub fn issue_list(&self, q: &IssueQuery) -> Result<Vec<Issue>> {
        self.json(&q.args())
    }

    pub fn issue_detail(&self, number: u64) -> Result<IssueDetail> {
        let n = number.to_string();
        self.json(&s(&[
            "issue",
            "view",
            &n,
            "--json",
            "body,comments,createdAt",
        ]))
    }
}

// ---------------------------------------------------------------------- workflow runs

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RunScope {
    #[default]
    Everyone,
    /// Runs on the branch that is checked out.
    Branch,
    Mine,
}

impl RunScope {
    pub fn label(self) -> &'static str {
        match self {
            RunScope::Everyone => "everyone",
            RunScope::Branch => "this branch",
            RunScope::Mine => "mine",
        }
    }

    pub fn next(self) -> RunScope {
        match self {
            RunScope::Everyone => RunScope::Branch,
            RunScope::Branch => RunScope::Mine,
            RunScope::Mine => RunScope::Everyone,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RunStatus {
    #[default]
    Any,
    Failed,
    Active,
    Success,
}

impl RunStatus {
    pub fn label(self) -> &'static str {
        match self {
            RunStatus::Any => "any status",
            RunStatus::Failed => "failed",
            RunStatus::Active => "in progress",
            RunStatus::Success => "succeeded",
        }
    }

    fn flag(self) -> Option<&'static str> {
        match self {
            RunStatus::Any => None,
            RunStatus::Failed => Some("failure"),
            RunStatus::Active => Some("in_progress"),
            RunStatus::Success => Some("success"),
        }
    }

    pub fn next(self) -> RunStatus {
        match self {
            RunStatus::Any => RunStatus::Failed,
            RunStatus::Failed => RunStatus::Active,
            RunStatus::Active => RunStatus::Success,
            RunStatus::Success => RunStatus::Any,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RunQuery {
    pub scope: RunScope,
    pub status: RunStatus,
    /// The checked-out branch, used by `RunScope::Branch`.
    pub branch: String,
    /// Pages fetched beyond the first.
    pub more: usize,
}

paged!(RunQuery);

const RUN_FIELDS: &str =
    "databaseId,displayTitle,status,conclusion,workflowName,headBranch,event,createdAt,url,attempt";

impl RunQuery {
    pub fn key(&self) -> String {
        let branch = if self.scope == RunScope::Branch {
            self.branch.as_str()
        } else {
            ""
        };
        format!(
            "runs:{}:{}:{}:{branch}",
            self.scope.label(),
            self.status.label(),
            self.limit()
        )
    }

    pub fn args(&self) -> Vec<String> {
        let mut a = s(&["run", "list", "--json", RUN_FIELDS, "--limit"]);
        a.push(self.limit().to_string());
        match self.scope {
            RunScope::Everyone => {}
            RunScope::Branch if !self.branch.is_empty() => {
                a.extend(["--branch".to_string(), self.branch.clone()])
            }
            RunScope::Branch => {}
            RunScope::Mine => a.extend(s(&["--user", "@me"])),
        }
        if let Some(st) = self.status.flag() {
            a.extend(s(&["--status", st]));
        }
        a
    }
}

impl Gh {
    pub fn run_list(&self, q: &RunQuery) -> Result<Vec<Run>> {
        self.json(&q.args())
    }

    pub fn run_detail(&self, id: u64) -> Result<RunDetail> {
        let id = id.to_string();
        self.json(&s(&["run", "view", &id, "--json", "jobs"]))
    }

    /// The log of the failed steps; for a run that did not fail, the whole log.
    pub fn run_log(&self, id: u64) -> Result<String> {
        let id = id.to_string();
        let mut text = self.run(s(&["run", "view", &id, "--log-failed"]))?;
        if text.trim().is_empty() {
            text = self.run(s(&["run", "view", &id, "--log"]))?;
        }
        Ok(tail_lines(text, MAX_LINES))
    }

    pub fn workflows(&self) -> Result<Vec<Workflow>> {
        let all: Vec<Workflow> =
            self.json(&s(&["workflow", "list", "--json", "id,name,state,path"]))?;
        Ok(all.into_iter().filter(|w| w.state == "active").collect())
    }
}

/// Keep the first `max` lines.
pub fn cap_lines(text: String, max: usize) -> String {
    if text.lines().count() <= max {
        return text;
    }
    let mut out: String = text.lines().take(max).collect::<Vec<_>>().join("\n");
    out.push('\n');
    out
}

/// Keep the last `max` lines: the end of a log is where it went wrong.
pub fn tail_lines(text: String, max: usize) -> String {
    let n = text.lines().count();
    if n <= max {
        return text;
    }
    let mut out: String = text.lines().skip(n - max).collect::<Vec<_>>().join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_queries_become_gh_arguments() {
        let q = PrQuery::default();
        let a = q.args();
        assert_eq!(&a[..2], ["pr", "list"]);
        assert!(a.windows(2).any(|w| w == ["--state", "open"]));
        assert!(!a.iter().any(|x| x == "--search"));

        let q = PrQuery {
            state: PrState::Merged,
            scope: PrScope::ReviewRequested,
            search: "fix bug".into(),
            ..Default::default()
        };
        let a = q.args();
        assert!(a.windows(2).any(|w| w == ["--state", "merged"]));
        assert!(
            a.windows(2)
                .any(|w| w == ["--search", "review-requested:@me fix bug"])
        );
        let q = PrQuery {
            scope: PrScope::Mine,
            ..Default::default()
        };
        assert!(q.args().windows(2).any(|w| w == ["--author", "@me"]));
        assert_ne!(PrQuery::default().key(), q.key());
    }

    #[test]
    fn issue_and_run_queries() {
        let q = IssueQuery {
            scope: IssueScope::Assigned,
            state: IssueState::Closed,
            ..Default::default()
        };
        let a = q.args();
        assert!(a.windows(2).any(|w| w == ["--assignee", "@me"]));
        assert!(a.windows(2).any(|w| w == ["--state", "closed"]));

        let q = RunQuery {
            scope: RunScope::Branch,
            status: RunStatus::Failed,
            branch: "feat/x".into(),
            ..Default::default()
        };
        let a = q.args();
        assert!(a.windows(2).any(|w| w == ["--branch", "feat/x"]));
        assert!(a.windows(2).any(|w| w == ["--status", "failure"]));
        assert!(q.key().contains("feat/x"));
    }

    #[test]
    fn lists_grow_a_page_at_a_time_up_to_a_limit() {
        fn limit_arg(a: &[String]) -> usize {
            let i = a.iter().position(|x| x == "--limit").unwrap();
            a[i + 1].parse().unwrap()
        }
        let mut q = RunQuery::default();
        assert_eq!(limit_arg(&q.args()), PAGE);
        let first = q.key();
        assert!(q.grow());
        assert_eq!(limit_arg(&q.args()), 2 * PAGE);
        assert_ne!(q.key(), first, "a longer list is another answer");
        while q.grow() {}
        assert_eq!(limit_arg(&q.args()), MAX_PAGES * PAGE);
        assert!(!q.grow(), "there is a ceiling");

        let mut p = PrQuery::default();
        let mut i = IssueQuery::default();
        assert!(p.grow() && i.grow());
        assert_eq!(limit_arg(&p.args()), 2 * PAGE);
        assert_eq!(limit_arg(&i.args()), 2 * PAGE);
    }

    #[test]
    fn long_text_is_cut_at_the_right_end() {
        let text: String = (0..10).map(|i| format!("l{i}\n")).collect();
        assert_eq!(cap_lines(text.clone(), 3), "l0\nl1\nl2\n");
        assert_eq!(tail_lines(text.clone(), 3), "l7\nl8\nl9\n");
        assert_eq!(cap_lines(text.clone(), 10), text);
    }
}
