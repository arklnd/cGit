//! Everything cGit displays that a git command may have changed, gathered in one go.
//!
//! After a command finishes the worker thread fetches a `Snapshot` too, so the UI thread only has
//! to apply ready-made data instead of running half a dozen git processes while the screen
//! stands still.

use crate::git::log::LogScope;
use crate::git::{Branch, Git, LogRow, RepoState, Stash};

pub struct Snapshot {
    pub status_raw: Result<String, String>,
    pub repo_state: RepoState,
    pub remotes: Vec<String>,
    pub branches: Result<Vec<Branch>, String>,
    pub stashes: Result<Vec<Stash>, String>,
    /// The history scope and page size the log was fetched for.
    pub scope: LogScope,
    pub limit: usize,
    pub log: Result<Vec<LogRow>, String>,
}

fn died<T>() -> Result<T, String> {
    Err("a git query panicked".to_string())
}

impl Snapshot {
    /// Run the independent git queries side by side, so the whole refresh takes as long as the
    /// slowest of them rather than the sum.
    pub fn fetch(git: &Git, scope: &LogScope, limit: usize) -> Snapshot {
        let remotes = git.remotes();
        let repo_state = git.repo_state();
        let (status_raw, branches, stashes, log) = std::thread::scope(|s| {
            let status = s.spawn(|| git.status_raw().map_err(|e| e.to_string()));
            let branches = s.spawn(|| git.branches().map_err(|e| e.to_string()));
            let stashes = s.spawn(|| git.stashes().map_err(|e| e.to_string()));
            let log = s.spawn(|| git.log(scope, limit, &remotes).map_err(|e| e.to_string()));
            (
                status.join().unwrap_or_else(|_| died()),
                branches.join().unwrap_or_else(|_| died()),
                stashes.join().unwrap_or_else(|_| died()),
                log.join().unwrap_or_else(|_| died()),
            )
        });
        Snapshot {
            status_raw,
            repo_state,
            remotes,
            branches,
            stashes,
            scope: scope.clone(),
            limit,
            log,
        }
    }
}
