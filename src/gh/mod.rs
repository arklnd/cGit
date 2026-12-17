//! Thin wrapper around the GitHub command line (`gh`).
//!
//! The same idea as `git/`: shell out instead of speaking the API ourselves, so authentication,
//! hosts (github.com and Enterprise), proxies and the user's own `gh` configuration all behave
//! exactly as in their terminal. cGit never reads a token.
//!
//! Everything here talks to the network, so it is slow and rate limited. Callers run it on worker
//! threads and cache the answers (see `views/github`).

pub mod model;
pub mod query;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use serde::Deserialize;

pub use model::*;

/// gh's exit code for "you need to log in".
pub const AUTH_REQUIRED: i32 = 4;

/// What `gh` printed and how it ended.
pub struct Out {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
}

impl Out {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// Error text (stderr, falling back to stdout).
    pub fn message(&self) -> String {
        let err = self.stderr.trim();
        if !err.is_empty() {
            return err.to_string();
        }
        self.stdout.trim().to_string()
    }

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

/// A failed `gh` call, keeping the exit code so "log in first" can be told from other errors.
#[derive(Debug)]
pub struct Failure {
    pub code: Option<i32>,
    pub message: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

pub fn auth_required(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Failure>()
        .is_some_and(|f| f.code == Some(AUTH_REQUIRED))
}

/// Subcommands that accept `-R OWNER/REPO` (the others, like `auth` and `api`, do not).
const SCOPED: &[&str] = &["pr", "issue", "run", "workflow", "release", "label"];

#[derive(Clone, Debug)]
pub struct Gh {
    /// Commands run here, so `gh pr checkout` and friends act on this work tree.
    pub root: PathBuf,
    /// `OWNER/REPO` (or `HOST/OWNER/REPO`) that every command is pinned to with `-R`, so gh never
    /// has to guess between several remotes.
    pub repo: Option<String>,
    pub program: PathBuf,
}

impl Gh {
    pub fn new(root: &Path, program: &Path) -> Gh {
        Gh {
            root: root.to_path_buf(),
            repo: None,
            program: program.to_path_buf(),
        }
    }

    /// A client for a repository found by [`detect`].
    pub fn for_repo(&self, info: &RepoInfo) -> Gh {
        Gh {
            repo: Some(info.flag()),
            ..self.clone()
        }
    }

    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.current_dir(&self.root);
        // gh must never wait for a keypress or draw on the terminal the TUI owns
        c.env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
            .env("GH_SPINNER_DISABLED", "1")
            .env("GH_PAGER", "cat")
            .env("GH_EDITOR", "true")
            .env_remove("GH_FORCE_TTY")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("LC_ALL")
            .env_remove("LANGUAGE")
            .env("LC_MESSAGES", "C");
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    /// Run `gh` and collect everything, whatever the exit code.
    pub fn exec<I, S>(&self, args: I, stdin: Option<&str>) -> Result<Out>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<std::ffi::OsString> = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        let mut cmd = self.command();
        cmd.args(&args);
        let scoped = args
            .first()
            .and_then(|a| a.to_str())
            .is_some_and(|a| SCOPED.contains(&a));
        if let (true, Some(repo)) = (scoped, &self.repo) {
            cmd.args(["-R", repo]);
        }
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to run `{}`", self.program.display()))?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().context("no stdin pipe")?;
            let data = input.as_bytes().to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&data);
            });
        }
        let out = child.wait_with_output().context("failed to wait for gh")?;
        Ok(Out {
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            code: out.status.code(),
        })
    }

    fn fail(out: &Out) -> anyhow::Error {
        anyhow::Error::new(Failure {
            code: out.code,
            message: out.message(),
        })
    }

    /// Run `gh` and return stdout; a non-zero exit becomes an error carrying gh's message.
    pub fn run<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let out = self.exec(args, None)?;
        if out.success() {
            Ok(out.stdout)
        } else {
            Err(Gh::fail(&out))
        }
    }

    /// Run a command from the UI: stdout and stderr together (gh reports progress and links on
    /// both), with optional text for stdin (`--body-file -`).
    pub fn run_args(&self, args: &[String], stdin: Option<&str>) -> Result<String> {
        let out = self.exec(args, stdin)?;
        if out.success() {
            Ok(out.combined())
        } else {
            Err(Gh::fail(&out))
        }
    }

    /// Run a command whose `--json` output must be parsed.
    pub fn json<T: serde::de::DeserializeOwned>(&self, args: &[String]) -> Result<T> {
        let text = self.run(args)?;
        serde_json::from_str(&text).context("unexpected output from gh")
    }
}

// ---------------------------------------------------------------- availability

/// Everything cGit needs to know about the repository on GitHub.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub host: String,
    pub name_with_owner: String,
    pub default_branch: String,
    /// ADMIN, MAINTAIN, WRITE, TRIAGE or READ.
    pub permission: String,
    pub issues_enabled: bool,
    pub is_fork: bool,
    pub parent: Option<String>,
    pub merge_allowed: bool,
    pub squash_allowed: bool,
    pub rebase_allowed: bool,
    /// Who is logged in on this host.
    pub user: Option<String>,
}

impl RepoInfo {
    /// The value for `-R`.
    pub fn flag(&self) -> String {
        if self.host.is_empty() || self.host == "github.com" {
            self.name_with_owner.clone()
        } else {
            format!("{}/{}", self.host, self.name_with_owner)
        }
    }

    /// May the user write to the repository (merge, close, label, ...)?
    pub fn can_write(&self) -> bool {
        matches!(
            self.permission.as_str(),
            "ADMIN" | "MAINTAIN" | "WRITE" | "TRIAGE"
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Availability {
    /// Not checked yet.
    #[default]
    Unknown,
    /// Switched off in the settings.
    Disabled,
    /// `gh` is not installed.
    Missing,
    NotLoggedIn,
    /// No remote points at a GitHub host.
    NoGithubRemote,
    /// gh is there but GitHub could not be reached (offline, API error).
    Unreachable(String),
    Ready(Box<RepoInfo>),
}

impl Availability {
    pub fn ready(&self) -> Option<&RepoInfo> {
        match self {
            Availability::Ready(i) => Some(i),
            _ => None,
        }
    }
}

const REPO_FIELDS: &str = "nameWithOwner,url,defaultBranchRef,viewerPermission,hasIssuesEnabled,isFork,parent,mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RepoView {
    name_with_owner: String,
    url: String,
    default_branch_ref: Option<NameOnly>,
    viewer_permission: String,
    has_issues_enabled: bool,
    is_fork: bool,
    parent: Option<NameWithOwner>,
    merge_commit_allowed: bool,
    squash_merge_allowed: bool,
    rebase_merge_allowed: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NameOnly {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NameWithOwner {
    name_with_owner: String,
}

/// `https://ghe.example.com/o/r` and `git@ghe.example.com:o/r.git` both give `ghe.example.com`.
pub fn host_of(url: &str) -> Option<String> {
    let rest = match url.split_once("://") {
        Some((_, r)) => r,
        None => url,
    };
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let host = rest.split(['/', ':']).next()?;
    (!host.is_empty()).then(|| host.to_string())
}

/// Find out whether GitHub features can be offered for the repository at `root`.
///
/// `has_remotes` comes from git, so a repository without remotes does not even start `gh`'s
/// network lookup. Runs `gh` a few times: call it from a worker thread.
pub fn detect(root: &Path, program: &Path, has_remotes: bool) -> Availability {
    let probe = Gh::new(root, program);
    match probe.exec(["--version"], None) {
        Ok(o) if o.success() => {}
        _ => return Availability::Missing,
    }
    if !has_remotes {
        return Availability::NoGithubRemote;
    }
    let out = match probe.exec(["repo", "view", "--json", REPO_FIELDS], None) {
        Ok(o) => o,
        Err(e) => return Availability::Unreachable(e.to_string()),
    };
    if out.code == Some(AUTH_REQUIRED) {
        return Availability::NotLoggedIn;
    }
    if !out.success() {
        let msg = out.message();
        return if msg.contains("known GitHub host") || msg.contains("no git remotes") {
            Availability::NoGithubRemote
        } else {
            Availability::Unreachable(msg.lines().next().unwrap_or("").to_string())
        };
    }
    let view: RepoView = match serde_json::from_str(&out.stdout) {
        Ok(v) => v,
        Err(e) => return Availability::Unreachable(format!("unexpected output from gh: {e}")),
    };
    let host = host_of(&view.url).unwrap_or_else(|| "github.com".to_string());
    let user = probe
        .run(["api", "user", "--hostname", &host, "--jq", ".login"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Availability::Ready(Box::new(RepoInfo {
        host,
        name_with_owner: view.name_with_owner,
        default_branch: view.default_branch_ref.map(|b| b.name).unwrap_or_default(),
        permission: view.viewer_permission,
        issues_enabled: view.has_issues_enabled,
        is_fork: view.is_fork,
        parent: view.parent.map(|p| p.name_with_owner),
        merge_allowed: view.merge_commit_allowed,
        squash_allowed: view.squash_merge_allowed,
        rebase_allowed: view.rebase_merge_allowed,
        user,
    }))
}

#[cfg(test)]
pub mod testutil {
    //! A stand-in for `gh`: a shell script that answers from canned files and records its calls,
    //! so the GitHub features can be tested without a network, an account or `gh` itself.

    use std::fs;
    use std::path::PathBuf;

    use tempfile::TempDir;

    /// What `gh repo view --json ...` answers for a writable repository `o/r`.
    pub const REPO_JSON: &str = r#"{"nameWithOwner":"o/r","url":"https://github.com/o/r","defaultBranchRef":{"name":"main"},
        "viewerPermission":"WRITE","hasIssuesEnabled":true,"isFork":false,"parent":null,
        "mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false}"#;

    pub struct FakeGh {
        pub dir: TempDir,
    }

    impl FakeGh {
        pub fn new() -> FakeGh {
            let dir = tempfile::tempdir().unwrap();
            let fake = FakeGh { dir };
            fs::write(fake.path(), SCRIPT).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(fake.path(), fs::Permissions::from_mode(0o755)).unwrap();
            }
            fs::create_dir_all(fake.dir.path().join("replies")).unwrap();
            fake.wait_until_runnable();
            fake
        }

        /// Running a script right after writing it can fail with "text file busy" while another
        /// test's `fork` still holds the file open for writing. Try until it works, so the code
        /// under test never sees that (it would take it for a missing `gh`).
        fn wait_until_runnable(&self) {
            for _ in 0..200 {
                match std::process::Command::new(self.path())
                    .arg("--cgit-warmup")
                    .output()
                {
                    Err(e) if e.raw_os_error() == Some(26) => {
                        std::thread::sleep(std::time::Duration::from_millis(5))
                    }
                    _ => return,
                }
            }
        }

        /// The answers that make `gh` look installed, logged in and attached to `o/r`.
        pub fn ready(&self) {
            self.reply("--version", "gh version 2.0.0\n", 0);
            self.reply("repo view", REPO_JSON, 0);
            self.reply("api user", "alice\n", 0);
        }

        /// The program to hand to `Gh`.
        pub fn path(&self) -> PathBuf {
            self.dir.path().join("gh")
        }

        /// Answer calls whose arguments start with `prefix` (words joined by spaces) with
        /// `stdout` and `exit`. The longest matching prefix wins.
        pub fn reply(&self, prefix: &str, stdout: &str, exit: i32) {
            let name = prefix.replace(' ', "_");
            fs::write(self.dir.path().join("replies").join(&name), stdout).unwrap();
            fs::write(
                self.dir.path().join("replies").join(format!("{name}.exit")),
                exit.to_string(),
            )
            .unwrap();
        }

        /// Every call so far, one line of space separated arguments each.
        pub fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.path().join("calls.log"))
                .unwrap_or_default()
                .lines()
                .map(|l| l.to_string())
                .collect()
        }

        /// What was sent on stdin of the call whose arguments start with `prefix`.
        pub fn stdin_of(&self, prefix: &str) -> Option<String> {
            let name = prefix.replace(' ', "_");
            fs::read_to_string(self.dir.path().join(format!("stdin.{name}"))).ok()
        }

        pub fn called(&self, needle: &str) -> bool {
            self.calls().iter().any(|c| c.contains(needle))
        }
    }

    /// Replies live in `replies/<args joined by _>`; the script picks the longest prefix of its
    /// own arguments that has a file.
    const SCRIPT: &str = r#"#!/bin/sh
[ "$1" = "--cgit-warmup" ] && exit 0
dir="$(dirname "$0")"
echo "$*" >> "$dir/calls.log"
words=""
best=""
for a in "$@"; do
  if [ -z "$words" ]; then words="$a"; else words="${words}_$a"; fi
  if [ -f "$dir/replies/$words" ]; then best="$words"; fi
done
if [ -n "$best" ] && [ -p /dev/stdin ] 2>/dev/null; then cat > "$dir/stdin.$best"; fi
if [ -n "$best" ]; then
  cat "$dir/replies/$best"
  exit "$(cat "$dir/replies/$best.exit" 2>/dev/null || echo 0)"
fi
echo "fake gh: no reply for: $*" >&2
exit 1
"#;
}

#[cfg(all(test, unix))]
mod tests {
    use super::testutil::FakeGh;
    use super::*;

    use super::testutil::REPO_JSON as REPO;

    #[test]
    fn hosts_are_read_from_every_kind_of_url() {
        assert_eq!(
            host_of("https://github.com/o/r.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            host_of("git@ghe.example.com:o/r.git").as_deref(),
            Some("ghe.example.com")
        );
        assert_eq!(
            host_of("ssh://git@github.com:22/o/r").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            host_of("https://user:pw@host.io/o/r").as_deref(),
            Some("host.io")
        );
        assert_eq!(host_of(""), None);
    }

    #[test]
    fn a_missing_program_means_gh_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let none = dir.path().join("no-such-gh");
        assert_eq!(detect(dir.path(), &none, true), Availability::Missing);
    }

    #[test]
    fn detection_tells_the_states_apart() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeGh::new();
        fake.reply("--version", "gh version 2.0.0\n", 0);

        assert_eq!(
            detect(dir.path(), &fake.path(), false),
            Availability::NoGithubRemote,
            "no remotes: gh is not even asked about the repository"
        );
        assert!(!fake.called("repo view"));

        fake.reply("repo view", "To get started, run: gh auth login\n", 4);
        assert_eq!(
            detect(dir.path(), &fake.path(), true),
            Availability::NotLoggedIn
        );

        fake.reply(
            "repo view",
            "none of the git remotes configured for this repository point to a known GitHub host.\n",
            1,
        );
        assert_eq!(
            detect(dir.path(), &fake.path(), true),
            Availability::NoGithubRemote
        );

        fake.reply("repo view", "HTTP 502: bad gateway\nmore\n", 1);
        assert_eq!(
            detect(dir.path(), &fake.path(), true),
            Availability::Unreachable("HTTP 502: bad gateway".into())
        );

        fake.reply("repo view", REPO, 0);
        fake.reply("api user", "alice\n", 0);
        let Availability::Ready(info) = detect(dir.path(), &fake.path(), true) else {
            panic!("expected a ready repository");
        };
        assert_eq!(info.name_with_owner, "o/r");
        assert_eq!(info.default_branch, "main");
        assert_eq!(info.user.as_deref(), Some("alice"));
        assert!(info.can_write() && info.merge_allowed && !info.rebase_allowed);
        assert_eq!(info.flag(), "o/r");
        let ghe = RepoInfo {
            host: "ghe.example.com".into(),
            ..*info
        };
        assert_eq!(ghe.flag(), "ghe.example.com/o/r");
    }

    #[test]
    fn commands_are_pinned_to_the_repository_and_carry_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeGh::new();
        fake.reply("pr comment", "https://github.com/o/r/pull/1#c\n", 0);
        fake.reply("auth status", "ok\n", 0);
        let gh = Gh {
            repo: Some("o/r".into()),
            ..Gh::new(dir.path(), &fake.path())
        };
        let args: Vec<String> = ["pr", "comment", "1", "--body-file", "-"]
            .map(String::from)
            .to_vec();
        let out = gh.run_args(&args, Some("hello **world**")).unwrap();
        assert!(out.contains("pull/1"));
        assert_eq!(fake.calls(), ["pr comment 1 --body-file - -R o/r"]);
        assert_eq!(
            fake.stdin_of("pr comment").as_deref(),
            Some("hello **world**")
        );

        // subcommands without `-R` support are left alone
        gh.run(["auth", "status"]).unwrap();
        assert_eq!(fake.calls()[1], "auth status");
    }

    #[test]
    fn exit_code_four_is_recognised_as_a_login_problem() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeGh::new();
        fake.reply("pr list", "please run gh auth login\n", 4);
        fake.reply("issue list", "boom\n", 1);
        let gh = Gh::new(dir.path(), &fake.path());
        let e = gh.run(["pr", "list"]).unwrap_err();
        assert!(auth_required(&e));
        assert_eq!(e.to_string(), "please run gh auth login");
        let e = gh.run(["issue", "list"]).unwrap_err();
        assert!(!auth_required(&e));
    }

    /// Every read-only query against the real GitHub, to catch a `gh` that answers differently
    /// than the canned files in the other tests assume.
    /// `CGIT_SMOKE_REPO=cli/cli cargo test real_gh -- --ignored --nocapture`
    #[test]
    #[ignore = "needs gh, a login and the network"]
    fn real_gh_answers_parse() {
        use super::query::{IssueQuery, IssueState, PrQuery, PrState, RunQuery};

        let repo = std::env::var("CGIT_SMOKE_REPO").unwrap_or_else(|_| "cli/cli".into());
        let mut gh = Gh::new(&std::env::current_dir().unwrap(), Path::new("gh"));
        gh.repo = Some(repo.clone());

        let prs = gh
            .pr_list(&PrQuery {
                state: PrState::All,
                ..Default::default()
            })
            .unwrap();
        println!("{repo}: {} pull requests", prs.len());
        if let Some(pr) = prs.first() {
            let d = gh.pr_detail(pr.number).unwrap();
            println!(
                "#{}: +{} -{} {} files, {} comments, {} reviews",
                pr.number,
                d.detail.additions,
                d.detail.deletions,
                d.detail.files.len(),
                d.detail.comments.len(),
                d.detail.reviews.len()
            );
            println!("diff: {} bytes", gh.pr_diff(pr.number).unwrap().len());
            println!("checks: {}", d.checks.len());
        }
        let issues = gh
            .issue_list(&IssueQuery {
                state: IssueState::All,
                ..Default::default()
            })
            .unwrap();
        println!("{} issues", issues.len());
        if let Some(i) = issues.first() {
            let d = gh.issue_detail(i.number).unwrap();
            println!("#{}: {} comments", i.number, d.comments.len());
        }
        let runs = gh.run_list(&RunQuery::default()).unwrap();
        println!("{} runs", runs.len());
        let two_pages = gh
            .run_list(&RunQuery {
                more: 1,
                ..Default::default()
            })
            .unwrap();
        println!("{} runs with a second page", two_pages.len());
        assert!(two_pages.len() >= runs.len());
        if let Some(r) = runs.first() {
            let d = gh.run_detail(r.database_id).unwrap();
            let log = gh.run_log(r.database_id).unwrap();
            println!(
                "run {}: {} jobs, {} log lines, {} ago",
                r.database_id,
                d.jobs.len(),
                log.lines().count(),
                ago(&r.created_at)
            );
        }
        println!("{} workflows", gh.workflows().unwrap().len());
    }
}
