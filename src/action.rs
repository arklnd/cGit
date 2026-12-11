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

    /// What is happening while the command runs, e.g. "Switching to 'main'…".
    /// (`label` is the success message, which reads wrongly before the work is done.)
    pub fn progress(&self) -> String {
        let has = |flag: &str| self.args.iter().any(|a| a == flag);
        let after = |flag: &str| {
            self.args
                .iter()
                .position(|a| a == flag)
                .and_then(|i| self.args.get(i + 1))
                .cloned()
        };
        // the last argument that is not an option: usually the branch, tag or commit
        let target = self
            .args
            .iter()
            .skip(1)
            .rev()
            .find(|a| !a.starts_with('-'))
            .cloned()
            .unwrap_or_default();
        let short = target.chars().take(7).collect::<String>();
        let sub = self.args.get(1).map(|s| s.as_str()).unwrap_or("");
        match self.verb() {
            "switch" | "checkout" if has("-c") || has("-C") => {
                format!(
                    "Creating branch '{}'…",
                    after("-c").or(after("-C")).unwrap_or(target)
                )
            }
            "switch" | "checkout" if has("--detach") => format!("Checking out {short}…"),
            "switch" | "checkout" if has("--track") => {
                format!("Creating a branch that tracks '{target}'…")
            }
            "switch" | "checkout" => format!("Switching to '{target}'…"),
            "merge" if has("--squash") => format!("Squash-merging '{target}'…"),
            "merge" => format!("Merging '{target}'…"),
            "rebase" if has("--continue") || has("--abort") || has("--skip") => {
                "Updating the rebase…".to_string()
            }
            "rebase" => format!("Rebasing onto '{target}'…"),
            "cherry-pick" => format!("Cherry-picking {short}…"),
            "revert" => format!("Reverting {short}…"),
            "reset" => format!("Resetting to {short}…"),
            "pull" => "Pulling…".to_string(),
            "fetch" if self.args.iter().skip(1).all(|a| a.starts_with('-')) => {
                "Fetching all remotes…".to_string()
            }
            "fetch" => format!("Fetching '{target}'…"),
            "push" if has("--delete") => "Deleting the remote branch…".to_string(),
            "push" => "Pushing…".to_string(),
            "stash" => match sub {
                "pop" => "Applying and dropping the stash…".to_string(),
                "apply" => "Applying the stash…".to_string(),
                "drop" => "Dropping the stash…".to_string(),
                "branch" => "Creating a branch from the stash…".to_string(),
                _ => "Stashing your changes…".to_string(),
            },
            "branch" if has("-m") => "Renaming the branch…".to_string(),
            "branch" if has("-d") || has("-D") => format!("Deleting branch '{target}'…"),
            "tag" if has("-d") => format!("Deleting tag '{target}'…"),
            "tag" => "Tagging…".to_string(),
            "restore" | "clean" | "rm" => "Discarding changes…".to_string(),
            "config" => "Saving the setting…".to_string(),
            "remote" => "Updating the remote…".to_string(),
            "commit" => "Committing…".to_string(),
            "add" => "Staging…".to_string(),
            other => format!("Running git {other}…"),
        }
    }

    /// One sentence for the busy box about what makes this slow, if anything does.
    pub fn busy_hint(&self) -> &'static str {
        match self.verb() {
            "switch" | "checkout" | "merge" | "rebase" | "reset" | "cherry-pick" | "revert"
            | "stash" | "restore" | "clean" => {
                "Your files are being updated, which can take a while in large repositories."
            }
            "pull" | "fetch" | "push" => "Waiting for the remote server.",
            _ => "",
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(args: &[&str]) -> GitCmd {
        GitCmd::new("done", args)
    }

    #[test]
    fn progress_names_what_is_happening() {
        let cases: &[(&[&str], &str)] = &[
            (&["switch", "feature/x"], "Switching to 'feature/x'…"),
            (
                &["switch", "-c", "topic", "main"],
                "Creating branch 'topic'…",
            ),
            (
                &["switch", "--detach", "0123456789abcdef"],
                "Checking out 0123456…",
            ),
            (
                &["switch", "--track", "origin/dev"],
                "Creating a branch that tracks 'origin/dev'…",
            ),
            (&["merge", "--no-edit", "dev"], "Merging 'dev'…"),
            (&["merge", "--squash", "dev"], "Squash-merging 'dev'…"),
            (&["rebase", "main"], "Rebasing onto 'main'…"),
            (&["rebase", "--continue"], "Updating the rebase…"),
            (&["cherry-pick", "abcdef1234"], "Cherry-picking abcdef1…"),
            (&["reset", "--hard", "abcdef1234"], "Resetting to abcdef1…"),
            (&["fetch", "--all", "--prune"], "Fetching all remotes…"),
            (&["fetch", "--prune", "origin"], "Fetching 'origin'…"),
            (&["pull", "--rebase"], "Pulling…"),
            (&["push", "-u", "origin", "HEAD"], "Pushing…"),
            (
                &["push", "origin", "--delete", "old"],
                "Deleting the remote branch…",
            ),
            (
                &["stash", "push", "--include-untracked"],
                "Stashing your changes…",
            ),
            (
                &["stash", "pop", "stash@{0}"],
                "Applying and dropping the stash…",
            ),
            (&["branch", "-d", "old"], "Deleting branch 'old'…"),
            (&["restore", "--", "a.txt"], "Discarding changes…"),
            (&["frobnicate"], "Running git frobnicate…"),
        ];
        for (args, expected) in cases {
            assert_eq!(cmd(args).progress(), *expected, "{args:?}");
        }
    }

    #[test]
    fn slow_operations_explain_why() {
        assert!(cmd(&["switch", "x"]).busy_hint().contains("files"));
        assert!(cmd(&["fetch"]).busy_hint().contains("remote"));
        assert_eq!(cmd(&["tag", "v1"]).busy_hint(), "");
    }
}
