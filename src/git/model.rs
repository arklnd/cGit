#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoState {
    Clean,
    Merging,
    Rebasing,
    CherryPicking,
    Reverting,
}

impl RepoState {
    pub fn label(self) -> Option<&'static str> {
        match self {
            RepoState::Clean => None,
            RepoState::Merging => Some("MERGING"),
            RepoState::Rebasing => Some("REBASING"),
            RepoState::CherryPicking => Some("CHERRY-PICKING"),
            RepoState::Reverting => Some("REVERTING"),
        }
    }

    /// The git sub-command used for `--continue` / `--abort` / `--skip`.
    pub fn command(self) -> Option<&'static str> {
        match self {
            RepoState::Clean => None,
            RepoState::Merging => Some("merge"),
            RepoState::Rebasing => Some("rebase"),
            RepoState::CherryPicking => Some("cherry-pick"),
            RepoState::Reverting => Some("revert"),
        }
    }

    pub fn can_skip(self) -> bool {
        matches!(
            self,
            RepoState::Rebasing | RepoState::CherryPicking | RepoState::Reverting
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct BranchInfo {
    pub oid: Option<String>,
    /// `None` when HEAD is detached.
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Ordinary,
    Renamed,
    Conflict,
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub orig_path: Option<String>,
    /// Status in the index (`.` when unchanged).
    pub index: char,
    /// Status in the work tree (`.` when unchanged).
    pub worktree: char,
    pub kind: EntryKind,
}

impl FileEntry {
    pub fn is_conflict(&self) -> bool {
        self.kind == EntryKind::Conflict
    }

    pub fn is_untracked(&self) -> bool {
        self.kind == EntryKind::Untracked
    }

    pub fn has_staged(&self) -> bool {
        !self.is_conflict() && !self.is_untracked() && self.index != '.'
    }

    pub fn has_unstaged(&self) -> bool {
        !self.is_conflict() && (self.is_untracked() || self.worktree != '.')
    }

    pub fn conflict_label(&self) -> &'static str {
        match (self.index, self.worktree) {
            ('D', 'D') => "both deleted",
            ('A', 'U') => "added by us",
            ('U', 'D') => "deleted by them",
            ('U', 'A') => "added by them",
            ('D', 'U') => "deleted by us",
            ('A', 'A') => "both added",
            _ => "both modified",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchKind {
    Local,
    Remote,
    Tag,
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub kind: BranchKind,
    /// Short name, e.g. `main`, `origin/main`, `v1.0`.
    pub name: String,
    pub full: String,
    pub is_head: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub gone: bool,
    pub sha: String,
    pub rel_date: String,
    pub subject: String,
    pub author: String,
}

impl Branch {
    /// `(remote, branch)` for remote tracking refs.
    pub fn remote_parts(&self) -> Option<(&str, &str)> {
        if self.kind != BranchKind::Remote {
            return None;
        }
        self.name.split_once('/')
    }

    /// The name without the remote prefix (`origin/foo` -> `foo`).
    pub fn local_name(&self) -> &str {
        match self.remote_parts() {
            Some((_, b)) => b,
            None => &self.name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefLabel {
    pub name: String,
    pub kind: RefKind,
    /// True for the branch HEAD points at (`HEAD -> main`).
    pub is_head: bool,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub rel_date: String,
    pub date: String,
    pub refs: Vec<RefLabel>,
    pub subject: String,
}

impl Commit {
    pub fn short(&self) -> &str {
        &self.hash[..self.hash.len().min(7)]
    }

    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    pub fn is_head(&self) -> bool {
        self.refs
            .iter()
            .any(|r| r.kind == RefKind::Head || r.is_head)
    }
}

#[derive(Clone, Debug)]
pub struct LogRow {
    /// Raw ASCII graph produced by `git log --graph`.
    pub graph: String,
    pub commit: Option<Commit>,
}

#[derive(Clone, Debug)]
pub struct Stash {
    pub refname: String,
    pub message: String,
    pub date: String,
}

#[derive(Clone, Debug)]
pub struct CommitFile {
    pub status: char,
    pub path: String,
    pub old_path: Option<String>,
    pub added: Option<u32>,
    pub deleted: Option<u32>,
}
