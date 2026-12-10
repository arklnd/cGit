//! Results of work done on background threads (commit details, diffs, longer logs), so the UI
//! never waits for git while you hold a key.

use std::sync::mpsc::{self, Receiver, Sender};

use crate::git::{LogRow, log::LogScope};
use crate::views::history::Detail;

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
        rows: Result<Vec<LogRow>, String>,
    },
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
