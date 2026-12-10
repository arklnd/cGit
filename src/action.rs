use crate::git::{Branch, BranchKind};

/// A single git invocation plus the message to show when it succeeds.
#[derive(Clone, Debug)]
pub struct GitCmd {
    pub label: String,
    pub args: Vec<String>,
    /// Talks to a remote: runs on a background thread.
    pub network: bool,
}

impl GitCmd {
    pub fn new(label: impl Into<String>, args: &[&str]) -> GitCmd {
        GitCmd {
            label: label.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            network: false,
        }
    }

    pub fn arg(mut self, a: impl Into<String>) -> GitCmd {
        self.args.push(a.into());
        self
    }

    pub fn net(mut self) -> GitCmd {
        self.network = true;
        self
    }

    pub fn verb(&self) -> &str {
        self.args.first().map(|s| s.as_str()).unwrap_or("")
    }
}

pub enum Action {
    Git(GitCmd),
    /// Run several commands in order, stopping at the first failure.
    Seq(Vec<GitCmd>),
    Commit {
        message: String,
        amend: bool,
    },
    OpenRepo(String),
    BranchFilter(String),
    HistorySearch(String),
    /// Anything that does not fit the other variants, e.g. opening a follow-up popup.
    Custom(Box<dyn FnOnce(&mut crate::app::App)>),
    ApplyPatch {
        label: String,
        patch: String,
        cached: bool,
        reverse: bool,
    },
    Quit,
}

pub fn switch_cmd(b: &Branch, local_exists: bool) -> GitCmd {
    match b.kind {
        BranchKind::Local => {
            GitCmd::new(format!("Switched to '{}'", b.name), &["switch"]).arg(b.name.clone())
        }
        BranchKind::Remote => {
            if local_exists {
                GitCmd::new(format!("Switched to '{}'", b.local_name()), &["switch"])
                    .arg(b.local_name())
            } else {
                GitCmd::new(
                    format!("Created '{}' tracking '{}'", b.local_name(), b.name),
                    &["switch", "--track"],
                )
                .arg(b.name.clone())
            }
        }
        BranchKind::Tag => GitCmd::new(
            format!("Checked out tag '{}' (detached HEAD)", b.name),
            &["switch", "--detach"],
        )
        .arg(b.name.clone()),
    }
}
