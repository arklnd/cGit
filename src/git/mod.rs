//! Thin wrapper around the `git` command line.
//!
//! cGit shells out to `git` instead of linking a library so that every
//! operation behaves exactly like it does in the user's terminal (hooks,
//! config, credential helpers, ...).

pub mod branches;
pub mod config;
pub mod conflict;
pub mod diff;
pub mod log;
pub mod model;
pub mod status;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub use model::*;

/// NUL separated paths for `--pathspec-from-file=- --pathspec-file-nul`.
fn pathspec_input(paths: &[String]) -> String {
    paths.iter().flat_map(|p| [p.as_str(), "\0"]).collect()
}

#[derive(Clone, Debug)]
pub struct Git {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub diff: DiffOpts,
    /// Replaces `~/.gitconfig` for every command (used by tests to stay isolated).
    pub config_global: Option<PathBuf>,
}

/// How diffs are requested from git; driven by the settings tab.
#[derive(Clone, Copy, Debug)]
pub struct DiffOpts {
    pub context: u8,
    pub ignore_ws: bool,
    /// Ask for the whole file instead of `context` lines around each change.
    pub full: bool,
}

/// A context size larger than any file we expect to show.
const FULL_CONTEXT: u32 = 100_000;

impl DiffOpts {
    fn context_flag(self) -> String {
        let n = if self.full {
            FULL_CONTEXT
        } else {
            self.context as u32
        };
        format!("-U{n}")
    }
}

impl Default for DiffOpts {
    fn default() -> DiffOpts {
        DiffOpts {
            context: 3,
            ignore_ws: false,
            full: false,
        }
    }
}

pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

impl Output {
    /// Error text (stderr, falling back to stdout).
    pub fn message(&self) -> String {
        let err = self.stderr.trim();
        if !err.is_empty() {
            return err.to_string();
        }
        self.stdout.trim().to_string()
    }

    /// stdout + stderr, useful for progress style messages.
    pub fn combined(&self) -> String {
        let mut s = self.stdout.trim().to_string();
        let e = self.stderr.trim();
        if !e.is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(e);
        }
        s
    }
}

impl Git {
    pub fn discover(path: &Path) -> Result<Git> {
        let out = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", "--show-toplevel", "--absolute-git-dir"])
            .output()
            .context("failed to run `git` - is it installed and on your PATH?")?;
        if !out.status.success() {
            bail!("{} is not inside a git work tree", path.display());
        }
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let mut lines = text.lines();
        let root = lines.next().context("unexpected git output")?;
        let git_dir = lines.next().context("unexpected git output")?;
        Ok(Git {
            root: PathBuf::from(root),
            git_dir: PathBuf::from(git_dir),
            diff: DiffOpts::default(),
            config_global: None,
        })
    }

    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    fn command(&self) -> Command {
        let mut c = Command::new("git");
        c.arg("-C")
            .arg(&self.root)
            .args(["-c", "core.quotepath=off", "-c", "color.ui=never"]);
        c.env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("GIT_PAGER", "cat")
            .env_remove("LC_ALL")
            .env_remove("LANGUAGE")
            .env("LC_MESSAGES", "C");
        if let Some(global) = &self.config_global {
            c.env("GIT_CONFIG_GLOBAL", global)
                .env("GIT_CONFIG_NOSYSTEM", "1");
        }
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    /// `diff` plus the user's display options, followed by `extra`.
    fn diff_args(&self, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "diff".to_string(),
            "--no-ext-diff".to_string(),
            self.diff.context_flag(),
        ];
        if self.diff.ignore_ws {
            args.push("-w".to_string());
        }
        args.extend(extra.iter().map(|s| s.to_string()));
        args
    }

    pub fn exec<I, S>(&self, args: I, stdin: Option<&str>, network: bool) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command();
        cmd.args(args);
        if network
            && std::env::var_os("GIT_SSH_COMMAND").is_none()
            && !self.config_is_set("core.sshCommand")
        {
            // Never let ssh prompt on the tty: it would corrupt the TUI.
            cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().context("failed to run `git`")?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().context("no stdin pipe")?;
            let data = input.as_bytes().to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&data);
            });
        }
        let out = child.wait_with_output().context("failed to wait for git")?;
        Ok(Output {
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            success: out.status.success(),
        })
    }

    /// Run git and return stdout; a non-zero exit becomes an error carrying git's message.
    pub fn run<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let out = self.exec(args, None, false)?;
        if out.success {
            Ok(out.stdout)
        } else {
            bail!("{}", out.message())
        }
    }

    /// Run git and return stdout + stderr (for user facing messages).
    pub fn run_msg<I, S>(&self, args: I, network: bool) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let out = self.exec(args, None, network)?;
        if out.success {
            Ok(out.combined())
        } else {
            bail!("{}", out.message())
        }
    }

    pub fn run_stdin<I, S>(&self, args: I, input: &str) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let out = self.exec(args, Some(input), false)?;
        if out.success {
            Ok(out.stdout)
        } else {
            bail!("{}", out.message())
        }
    }

    fn config_is_set(&self, key: &str) -> bool {
        self.exec(["config", "--get", key], None, false)
            .map(|o| o.success && !o.stdout.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn remotes(&self) -> Vec<String> {
        self.run(["remote"])
            .map(|s| {
                s.lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn repo_state(&self) -> RepoState {
        let d = &self.git_dir;
        if d.join("rebase-merge").exists() || d.join("rebase-apply").exists() {
            RepoState::Rebasing
        } else if d.join("MERGE_HEAD").exists() {
            RepoState::Merging
        } else if d.join("CHERRY_PICK_HEAD").exists() {
            RepoState::CherryPicking
        } else if d.join("REVERT_HEAD").exists() {
            RepoState::Reverting
        } else {
            RepoState::Clean
        }
    }

    pub fn empty_tree(&self) -> String {
        self.run_stdin(["hash-object", "-t", "tree", "--stdin"], "")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string())
    }

    // ----- working tree ---------------------------------------------------

    pub fn stage(&self, path: &str) -> Result<()> {
        self.run(["add", "--", path]).map(|_| ())
    }

    /// Stage exactly these paths (modified, deleted and untracked alike).
    ///
    /// Deliberately not `git add -A`: that would also mark conflicted files as resolved while
    /// their conflict markers are still inside.
    pub fn stage_paths(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.run_stdin(
            [
                "--literal-pathspecs",
                "add",
                "-A",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            &pathspec_input(paths),
        )
        .map(|_| ())
    }

    /// Unstage exactly these paths, leaving the work tree alone.
    ///
    /// Deliberately not a plain `git reset`: during a merge that discards the merge state.
    pub fn unstage_paths(&self, paths: &[String], has_head: bool) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let input = pathspec_input(paths);
        if has_head {
            self.run_stdin(
                [
                    "--literal-pathspecs",
                    "restore",
                    "--staged",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &input,
            )
        } else {
            self.run_stdin(
                [
                    "--literal-pathspecs",
                    "rm",
                    "--cached",
                    "-r",
                    "-q",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &input,
            )
        }
        .map(|_| ())
    }

    pub fn apply_patch(&self, patch: &str, cached: bool, reverse: bool) -> Result<()> {
        let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
        if cached {
            args.push("--cached");
        }
        if reverse {
            args.push("--reverse");
        }
        self.run_stdin(args, patch).map(|_| ())
    }

    pub fn commit(&self, message: &str, amend: bool) -> Result<String> {
        let mut args = vec!["commit", "-m", message];
        if amend {
            args.push("--amend");
        }
        self.run_msg(args, false)
    }

    pub fn last_commit_message(&self) -> String {
        self.run(["log", "-1", "--format=%B"])
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default()
    }

    // ----- diffs ----------------------------------------------------------

    pub fn diff_worktree(&self, path: &str, orig: Option<&str>, staged: bool) -> Result<String> {
        let mut args = self.diff_args(&["-M"]);
        if staged {
            args.push("--cached".to_string());
        }
        args.push("--".to_string());
        if let Some(o) = orig {
            args.push(o.to_string());
        }
        args.push(path.to_string());
        self.run(args)
    }

    pub fn diff_untracked(&self, path: &str) -> Result<String> {
        // `--no-index` exits with 1 when the files differ, which is what we want.
        let mut args = self.diff_args(&["--no-index", "--", "/dev/null", path]);
        // `--no-index` has no use for rename detection; `diff_args` already put the flags first
        args.retain(|a| a != "-M");
        let out = self.exec(args, None, false)?;
        Ok(out.stdout)
    }

    pub fn diff_conflicted(&self, path: &str) -> Result<String> {
        self.run(self.diff_args(&["--", path]))
    }

    // ----- stash ----------------------------------------------------------

    pub fn stashes(&self) -> Result<Vec<Stash>> {
        let raw = self.run(["stash", "list", "--format=%gd%x1f%gs%x1f%cr"])?;
        Ok(raw
            .lines()
            .filter_map(|l| {
                let mut p = l.split('\x1f');
                let refname = p.next()?.to_string();
                let message = p.next()?.to_string();
                let date = p.next().unwrap_or("").to_string();
                refname
                    .strip_prefix("stash@{")?
                    .strip_suffix('}')?
                    .parse::<usize>()
                    .ok()?;
                Some(Stash {
                    refname,
                    message,
                    date,
                })
            })
            .collect())
    }

    pub fn stash_diff(&self, refname: &str) -> Result<String> {
        let mut base = vec![
            "stash".to_string(),
            "show".to_string(),
            "-p".to_string(),
            "--format=".to_string(),
            self.diff.context_flag(),
        ];
        if self.diff.ignore_ws {
            base.push("-w".to_string());
        }
        let mut with_untracked = base.clone();
        with_untracked.push("--include-untracked".to_string());
        with_untracked.push(refname.to_string());
        base.push(refname.to_string());
        // `--include-untracked` needs a recent git; fall back to tracked changes only
        self.run(with_untracked).or_else(|_| self.run(base))
    }

    // ----- commits --------------------------------------------------------

    pub fn commit_body(&self, hash: &str) -> String {
        self.run(["show", "-s", "--format=%B", hash])
            .map(|s| s.trim_end().to_string())
            .unwrap_or_default()
    }

    fn commit_base(&self, parents: &[String]) -> String {
        match parents.first() {
            Some(p) => p.clone(),
            None => self.empty_tree(),
        }
    }

    pub fn commit_files(&self, hash: &str, parents: &[String]) -> Result<Vec<CommitFile>> {
        let base = self.commit_base(parents);
        let names = self.run(["diff", "--name-status", "-M", "-z", &base, hash])?;
        let nums = self.run(["diff", "--numstat", "-M", "-z", &base, hash])?;

        let mut files: Vec<CommitFile> = Vec::new();
        let mut it = names.split('\0');
        while let Some(st) = it.next() {
            if st.is_empty() {
                continue;
            }
            let c = st.chars().next().unwrap_or('M');
            if c == 'R' || c == 'C' {
                let old = it.next().unwrap_or("").to_string();
                let new = it.next().unwrap_or("").to_string();
                files.push(CommitFile {
                    status: c,
                    path: new,
                    old_path: Some(old),
                    added: None,
                    deleted: None,
                });
            } else {
                let p = it.next().unwrap_or("").to_string();
                files.push(CommitFile {
                    status: c,
                    path: p,
                    old_path: None,
                    added: None,
                    deleted: None,
                });
            }
        }

        let mut it = nums.split('\0');
        while let Some(rec) = it.next() {
            if rec.is_empty() {
                continue;
            }
            let mut p = rec.splitn(3, '\t');
            let a = p.next().unwrap_or("-");
            let d = p.next().unwrap_or("-");
            let mut path = p.next().unwrap_or("").to_string();
            if path.is_empty() {
                let _old = it.next();
                path = it.next().unwrap_or("").to_string();
            }
            if let Some(f) = files.iter_mut().find(|f| f.path == path) {
                f.added = a.parse().ok();
                f.deleted = d.parse().ok();
            }
        }
        Ok(files)
    }

    pub fn commit_diff(
        &self,
        hash: &str,
        parents: &[String],
        file: Option<&CommitFile>,
    ) -> Result<String> {
        let base = self.commit_base(parents);
        let mut args = self.diff_args(&["-M", &base, hash]);
        if let Some(f) = file {
            args.push("--".to_string());
            if let Some(o) = &f.old_path {
                args.push(o.clone());
            }
            args.push(f.path.clone());
        }
        self.run(args)
    }

    pub fn commits_between(&self, range: &str, max: usize) -> Vec<String> {
        let n = max.to_string();
        self.run(["log", "--format=%h %s", "-n", &n, range])
            .map(|s| s.lines().map(|l| l.to_string()).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
pub mod testutil {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    pub struct TestRepo {
        pub dir: TempDir,
        pub git: Git,
        /// Holds the isolated global git config for `git`.
        pub global: TempDir,
    }

    impl TestRepo {
        pub fn new() -> TestRepo {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            sh(path, &["init", "-q", "-b", "main"]);
            sh(path, &["config", "user.name", "Test"]);
            sh(path, &["config", "user.email", "test@example.com"]);
            sh(path, &["config", "commit.gpgsign", "false"]);
            let global = tempfile::tempdir().unwrap();
            let mut git = Git::discover(path).unwrap();
            git.config_global = Some(global.path().join("gitconfig"));
            TestRepo { dir, git, global }
        }

        /// A repository with many commits, built with `git fast-import` so it is quick.
        pub fn with_commits(commits: usize) -> TestRepo {
            let r = TestRepo::new();
            let mut script = String::new();
            for i in 0..commits {
                let msg = format!("commit number {i} with a reasonably long subject line");
                let body = format!("content {i}\n").repeat(40);
                script.push_str(&format!(
                    "commit refs/heads/main\nmark :{m}\ncommitter T <t@t> {t} +0000\ndata {l}\n{msg}\n",
                    m = i + 1,
                    t = 1_700_000_000 + i * 60,
                    l = msg.len()
                ));
                if i > 0 {
                    script.push_str(&format!("from :{}\n", i));
                }
                for f in 0..6 {
                    let name = format!("src/mod{}/file{}.rs", (i + f) % 20, f);
                    script.push_str(&format!(
                        "M 100644 inline {name}\ndata {}\n{body}\n",
                        body.len()
                    ));
                }
                script.push('\n');
            }
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg("git fast-import --quiet")
                .current_dir(r.dir.path())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::inherit())
                .spawn()
                .and_then(|mut c| {
                    use std::io::Write;
                    c.stdin.take().unwrap().write_all(script.as_bytes())?;
                    c.wait()
                })
                .unwrap();
            assert!(out.success());
            r.sh(&["reset", "-q", "--hard"]);
            r
        }

        pub fn write(&self, name: &str, content: &str) {
            let p = self.dir.path().join(name);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, content).unwrap();
        }

        pub fn sh(&self, args: &[&str]) {
            sh(self.dir.path(), args);
        }

        pub fn commit_file(&self, name: &str, content: &str, msg: &str) {
            self.write(name, content);
            self.sh(&["add", "--", name]);
            self.sh(&["commit", "-q", "-m", msg]);
        }
    }

    /// Create a bare repository, register it as `origin` of `repo` and return it.
    pub fn add_bare_origin(repo: &TestRepo) -> TempDir {
        let bare = tempfile::tempdir().unwrap();
        sh(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
        repo.sh(&["remote", "add", "origin", bare.path().to_str().unwrap()]);
        bare
    }

    /// Clone the bare repository into a second working copy (another "developer").
    pub fn clone_of(bare: &TempDir) -> TestRepo {
        let dir = tempfile::tempdir().unwrap();
        let out = Command::new("git")
            .args(["clone", "-q"])
            .arg(bare.path())
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        sh(dir.path(), &["config", "user.name", "Other"]);
        sh(dir.path(), &["config", "user.email", "other@example.com"]);
        sh(dir.path(), &["config", "commit.gpgsign", "false"]);
        let global = tempfile::tempdir().unwrap();
        let mut git = Git::discover(dir.path()).unwrap();
        git.config_global = Some(global.path().join("gitconfig"));
        TestRepo { dir, git, global }
    }

    pub fn sh(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
