//! Results of work done on background threads (commit details, diffs, longer logs), so the UI
//! never waits for git while you hold a key.

use std::sync::mpsc::{self, Receiver, Sender};

use crate::gh::{Availability, Issue, IssueDetail, Pr, PrFull, Run, RunDetail, Workflow};
use crate::git::{Commit, log::LogScope};
use crate::update::CheckResult;
use crate::views::history::{Detail, Located};

pub enum JobResult {
    Detail {
        hash: String,
        data: Result<Detail, String>,
    },
    Diff {
        hash: String,
        file_sel: usize,
        /// The display-options generation the diff was requested under.
        diff_gen: u64,
        text: Result<String, String>,
    },
    Log {
        scope: LogScope,
        limit: usize,
        rows: Result<Vec<Commit>, String>,
    },
    /// A search by commit hash(es) for commits that were not loaded yet.
    HashSearch {
        scope: LogScope,
        /// The search as typed; an answer for an older query is dropped.
        query: String,
        /// Select the first match once it is loaded (nothing matched in what was loaded).
        jump: bool,
        found: Result<Located, String>,
    },
    /// Whether `gh` can be used here; `generation` tells a stale answer from the latest one.
    GhStatus {
        generation: u64,
        avail: Availability,
    },
    Gh(GhJob),
    /// What a check for a newer cGit found; `manual` when somebody asked for it.
    Update {
        manual: bool,
        result: CheckResult,
    },
}

/// What a background `gh` query brought back.
pub struct GhJob {
    /// The cache generation it was asked under; answers from before a refresh are dropped.
    pub generation: u64,
    /// What was asked, e.g. `pr:12@2026-12-16T10:43:22Z`.
    pub key: String,
    pub data: Result<GhData, GhError>,
}

pub struct GhError {
    pub message: String,
    /// gh wants the user to log in.
    pub auth: bool,
}

pub enum GhData {
    Pulls(Vec<Pr>),
    PrDetail(Box<PrFull>),
    PrDiff(String),
    Issues(Vec<Issue>),
    IssueDetail(Box<IssueDetail>),
    Runs(Vec<Run>),
    RunDetail(Box<RunDetail>),
    RunLog(String),
    Workflows(Vec<Workflow>),
}

pub struct Jobs {
    pub tx: Sender<JobResult>,
    pub rx: Receiver<JobResult>,
    /// When false everything runs inline (unit tests rely on that).
    pub enabled: bool,
}

impl Jobs {
    pub fn new(enabled: bool) -> Jobs {
        let (tx, rx) = mpsc::channel();
        Jobs { tx, rx, enabled }
    }
}
