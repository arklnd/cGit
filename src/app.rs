use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::action::{Action, GitCmd};
use crate::diffview::ViewOpts;
use crate::git::status::{Status, parse_status};
use crate::git::{Branch, DiffOpts, Git, RepoState, Stash};
use crate::hits::{Hits, Pane};
use crate::jobs::{JobResult, Jobs};
use crate::popup::{
    CommitPopup, ConfirmPopup, HelpPopup, InputPopup, MenuPopup, MessagePopup, Outcome, Popup,
};
use crate::settings::{Settings, Unchanged};
use crate::switcher::Switcher;
use crate::views;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    History,
    Branches,
    Stashes,
    Conflicts,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Changes,
        Tab::History,
        Tab::Branches,
        Tab::Stashes,
        Tab::Conflicts,
        Tab::Settings,
    ];

    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Changes => "Changes",
            Tab::History => "History",
            Tab::Branches => "Branches",
            Tab::Stashes => "Stashes",
            Tab::Conflicts => "Conflicts",
            Tab::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlashKind {
    Info,
    Ok,
    Error,
}

pub struct Flash {
    pub text: String,
    pub kind: FlashKind,
    pub at: Instant,
}

pub struct Task {
    pub cmd: GitCmd,
    pub rx: Receiver<Result<String>>,
    pub started: Instant,
}

pub enum External {
    Editor(PathBuf),
}

pub struct App {
    pub git: Git,
    pub tab: Tab,
    pub status: Status,
    pub status_raw: String,
    pub status_gen: u64,
    pub repo_state: RepoState,
    pub remotes: Vec<String>,
    pub branches: Vec<Branch>,
    pub stashes: Vec<Stash>,

    pub changes: views::changes::State,
    pub history: views::history::State,
    pub branch_view: views::branches::State,
    pub stash_view: views::stashes::State,
    pub conflicts: views::conflicts::State,
    pub settings_view: views::settings::State,
    pub settings: Settings,
    /// Where `settings` is persisted; `None` keeps them in memory only.
    pub settings_path: Option<PathBuf>,

    pub popup: Option<Popup>,
    pub flash: Option<Flash>,
    pub task: Option<Task>,
    pub external: Option<External>,
    pub commit_draft: Option<String>,
    pub should_quit: bool,
    pub last_poll: Instant,
    pub frame: u64,

    /// Clickable regions of the last frame.
    pub hits: Hits,
    /// The scrollbar being dragged with the mouse.
    pub drag: Option<(Pane, Rect)>,
    pub last_click: Option<(Instant, Pane, usize)>,
    pub jobs: Jobs,
    /// Bumped when diff options change; background diffs from an older generation are dropped.
    pub diff_gen: u64,
    /// Set when the mouse setting changed; the main loop turns capture on or off.
    pub mouse_request: Option<bool>,
}

const POLL_EVERY: Duration = Duration::from_secs(2);

impl App {
    /// An app with default display settings that are never written to disk.
    #[cfg(test)]
    pub fn new(git: Git) -> App {
        App::new_with(git, Settings::default(), None)
    }

    pub fn new_with(git: Git, settings: Settings, settings_path: Option<PathBuf>) -> App {
        let mut app = App {
            git,
            tab: Tab::Changes,
            status: Status::default(),
            status_raw: String::new(),
            status_gen: 0,
            repo_state: RepoState::Clean,
            remotes: Vec::new(),
            branches: Vec::new(),
            stashes: Vec::new(),
            changes: Default::default(),
            history: Default::default(),
            branch_view: Default::default(),
            stash_view: Default::default(),
            conflicts: Default::default(),
            settings_view: Default::default(),
            settings,
            settings_path,
            popup: None,
            flash: None,
            task: None,
            external: None,
            commit_draft: None,
            should_quit: false,
            last_poll: Instant::now(),
            frame: 0,
            hits: Hits::default(),
            drag: None,
            last_click: None,
            jobs: Jobs::new(!cfg!(test)),
            diff_gen: 0,
            mouse_request: None,
        };
        app.history.limit = 300;
        app.apply_settings();
        app.refresh_all();
        if app.status.conflict_count() > 0 {
            app.tab = Tab::Conflicts;
        }
        app.sync();
        app
    }

    // ------------------------------------------------------------ flash

    pub fn flash(&mut self, kind: FlashKind, text: impl Into<String>) {
        self.flash = Some(Flash {
            text: text.into(),
            kind,
            at: Instant::now(),
        });
    }

    pub fn flash_ok(&mut self, text: impl Into<String>) {
        self.flash(FlashKind::Ok, text);
    }

    pub fn flash_info(&mut self, text: impl Into<String>) {
        self.flash(FlashKind::Info, text);
    }

    pub fn flash_err(&mut self, text: impl ToString) {
        let t = text.to_string();
        self.flash(
            FlashKind::Error,
            t.lines().next().unwrap_or("error").to_string(),
        );
    }

    pub fn error_popup(&mut self, title: impl Into<String>, text: impl ToString) {
        self.popup = Some(Popup::Message(MessagePopup::error(title, text.to_string())));
    }

    // --------------------------------------------------------- refreshing

    pub fn refresh_all(&mut self) {
        views::settings::invalidate(self);
        // a file can change on disk without its status changing: force the diff to be re-read
        self.status_gen += 1;
        self.refresh_status();
        self.refresh_refs();
        self.refresh_stashes();
        self.refresh_history();
    }

    /// Returns true when something changed.
    pub fn refresh_status(&mut self) -> bool {
        let raw = match self.git.status_raw() {
            Ok(r) => r,
            Err(e) => {
                self.flash_err(e);
                return false;
            }
        };
        let state = self.git.repo_state();
        if raw == self.status_raw && state == self.repo_state && !self.status_raw.is_empty() {
            return false;
        }
        self.status = parse_status(&raw);
        self.status_raw = raw;
        self.status_gen += 1;
        self.repo_state = state;
        views::changes::rebuild(self);
        views::conflicts::on_status_changed(self);
        true
    }

    pub fn refresh_refs(&mut self) {
        self.remotes = self.git.remotes();
        match self.git.branches() {
            Ok(b) => self.branches = b,
            Err(e) => self.flash_err(e),
        }
        views::branches::rebuild(self);
    }

    pub fn refresh_stashes(&mut self) {
        match self.git.stashes() {
            Ok(s) => self.stashes = s,
            Err(e) => self.flash_err(e),
        }
        views::stashes::on_stashes_changed(self);
    }

    pub fn refresh_history(&mut self) {
        views::history::reload(self);
    }

    pub fn sync(&mut self) {
        match self.tab {
            Tab::Changes => views::changes::sync(self),
            Tab::History => views::history::sync(self),
            Tab::Branches => views::branches::sync(self),
            Tab::Stashes => views::stashes::sync(self),
            Tab::Conflicts => views::conflicts::sync(self),
            Tab::Settings => views::settings::sync(self),
        }
    }

    pub fn view_opts(&self) -> ViewOpts {
        ViewOpts {
            layout: self.settings.diff_layout,
            unchanged: self.settings.unchanged,
            tab_width: self.settings.tab_width as usize,
        }
    }

    fn apply_settings(&mut self) {
        let full = self.settings.unchanged == Unchanged::Full;
        self.git.diff = DiffOpts {
            context: self.settings.context_lines,
            ignore_ws: self.settings.ignore_whitespace,
            full,
        };
        // a whole-file diff is split back into change blocks by the viewers
        let group = full.then_some(self.settings.context_lines as usize);
        self.changes.diff.group_context = group;
        self.history.diff.group_context = group;
        self.stash_view.diff.group_context = group;
    }

    /// Store new display settings, re-run the diffs that depend on them and save to disk.
    pub fn update_settings(&mut self, new: Settings) {
        if new.mouse != self.settings.mouse {
            self.mouse_request = Some(new.mouse);
        }
        let diff_changed = new.context_lines != self.settings.context_lines
            || new.ignore_whitespace != self.settings.ignore_whitespace
            || new.unchanged != self.settings.unchanged;
        self.settings = new;
        self.apply_settings();
        if diff_changed {
            self.diff_gen += 1;
            self.history.diffs.clear();
            self.history.want = None;
            self.history.inflight.retain(|k| !k.starts_with("x:"));
            self.changes.loaded = None;
            self.changes.raw.clear();
            self.history.diff_key = None;
            self.stash_view.loaded = None;
        }
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.flash_err(format!("Could not save settings: {e}"));
        }
        self.sync();
    }

    /// Fold unchanged areas away, or show the whole file.
    pub fn toggle_unchanged(&mut self) {
        let mut s = self.settings.clone();
        s.unchanged = s.unchanged.toggle();
        let label = s.unchanged.view_label();
        self.update_settings(s);
        self.flash_info(format!("Diff shows: {label}"));
    }

    pub fn toggle_diff_layout(&mut self) {
        let mut s = self.settings.clone();
        s.diff_layout = s.diff_layout.toggle();
        let label = s.diff_layout.label();
        self.update_settings(s);
        self.flash_info(format!("Diff layout: {label}"));
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.sync();
    }

    // -------------------------------------------------------------- tick

    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if let Some(f) = &self.flash {
            let ttl = if f.kind == FlashKind::Error { 10 } else { 5 };
            if f.at.elapsed() > Duration::from_secs(ttl) {
                self.flash = None;
            }
        }

        self.drain_jobs();
        let result = self.task.as_ref().map(|t| t.rx.try_recv());
        match result {
            Some(Ok(res)) => {
                if let Some(task) = self.task.take() {
                    self.finish_cmd(task.cmd, res);
                    self.sync();
                }
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.task = None;
                self.flash_err("background git task died unexpectedly");
            }
            _ => {}
        }

        if self.task.is_none() && self.popup.is_none() && self.last_poll.elapsed() >= POLL_EVERY {
            self.last_poll = Instant::now();
            let before = (
                self.status.branch.oid.clone(),
                self.status.branch.head.clone(),
            );
            if self.refresh_status() {
                self.refresh_stashes();
                let after = (
                    self.status.branch.oid.clone(),
                    self.status.branch.head.clone(),
                );
                if before != after {
                    self.refresh_refs();
                    self.refresh_history();
                }
                self.sync();
            }
            if self.tab == Tab::Changes {
                views::changes::poll(self);
            }
        }
        if self.tab == Tab::History {
            views::history::poll(self);
        }
    }

    /// Apply the results of background jobs that have finished.
    fn drain_jobs(&mut self) {
        let mut any = false;
        while let Ok(result) = self.jobs.rx.try_recv() {
            any = true;
            match result {
                JobResult::Detail { hash, data } => views::history::on_detail(self, hash, data),
                JobResult::Diff {
                    hash,
                    file_sel,
                    diff_gen,
                    text,
                } => views::history::on_diff(self, hash, file_sel, diff_gen, text),
                JobResult::Log { scope, limit, rows } => {
                    views::history::on_log(self, scope, limit, rows)
                }
            }
        }
        if any {
            self.sync();
        }
    }

    /// True while background work is pending, so the main loop polls more often.
    pub fn busy(&self) -> bool {
        views::history::busy(&self.history)
    }

    // --------------------------------------------------------------- keys

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if self.popup.is_some() {
            self.popup_key(key);
            self.sync();
            return;
        }
        let handled = match self.tab {
            Tab::Changes => views::changes::on_key(self, key),
            Tab::History => views::history::on_key(self, key),
            Tab::Branches => views::branches::on_key(self, key),
            Tab::Stashes => views::stashes::on_key(self, key),
            Tab::Conflicts => views::conflicts::on_key(self, key),
            Tab::Settings => views::settings::on_key(self, key),
        };
        if !handled {
            self.global_key(key);
        }
        self.sync();
    }

    fn popup_key(&mut self, key: KeyEvent) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let outcome = popup.on_key(key);
        self.finish_popup(popup, outcome);
    }

    /// Keep the popup open, close it, or run what it asked for.
    pub fn finish_popup(&mut self, popup: Popup, outcome: Outcome) {
        match outcome {
            Outcome::Stay => self.popup = Some(popup),
            Outcome::Close => {}
            Outcome::Do(action) => self.exec(action),
        }
    }

    fn global_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => {
                if self.task.is_some() {
                    self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                        "Quit",
                        "A remote operation is still running. Quit anyway?",
                        Action::Quit,
                    )));
                } else {
                    self.should_quit = true;
                }
            }
            KeyCode::Char('?') => self.popup = Some(Popup::Help(HelpPopup { scroll: 0 })),
            KeyCode::Char(c @ '1'..='6') => self.set_tab(Tab::ALL[c as usize - '1' as usize]),
            KeyCode::Char('w') => self.toggle_diff_layout(),
            KeyCode::Char('z') => self.toggle_unchanged(),
            KeyCode::Char('H') => {
                let i = (self.tab.index() + Tab::ALL.len() - 1) % Tab::ALL.len();
                self.set_tab(Tab::ALL[i]);
            }
            KeyCode::Char('L') => {
                let i = (self.tab.index() + 1) % Tab::ALL.len();
                self.set_tab(Tab::ALL[i]);
            }
            KeyCode::Char('b') => self.open_switcher(),
            KeyCode::Char('f') => self.fetch(),
            KeyCode::Char('p') => self.pull(),
            KeyCode::Char('P') => self.push(),
            KeyCode::Char('r') => {
                self.refresh_all();
                self.flash_info("Refreshed");
            }
            KeyCode::Char('O') => {
                let initial = self.git.root.display().to_string();
                self.popup = Some(Popup::Input(InputPopup::new(
                    "Open repository",
                    "Path to any folder inside a git repository",
                    &initial,
                    Action::OpenRepo,
                )));
            }
            _ => {}
        }
    }

    /// Called after the external editor returns.
    pub fn after_external(&mut self) {
        views::conflicts::invalidate(self);
        self.changes.loaded = None;
        self.refresh_all();
        self.sync();
    }

    pub fn open_switcher(&mut self) {
        self.popup = Some(Popup::Switcher(Switcher::new(&self.branches)));
    }

    pub fn open_commit(&mut self, amend: bool) {
        if self.status.conflict_count() > 0 {
            self.flash_err("Resolve all conflicts before committing (Conflicts tab)");
            return;
        }
        // concluding a merge with nothing else staged is fine
        if !amend && self.status.staged_count() == 0 && self.repo_state != RepoState::Merging {
            let n = self.status.unstaged_count();
            if n == 0 {
                self.flash_info("Nothing to commit - the working tree is clean");
            } else {
                // the usual reason to press `c` here: just commit everything I changed
                self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                    "Nothing is staged",
                    format!(
                        "Stage all {n} changed file{} and commit them?\n\nOr cancel and pick files with Space.",
                        if n == 1 { "" } else { "s" }
                    ),
                    Action::Custom(Box::new(|app: &mut App| {
                        if views::changes::stage_all(app) {
                            app.open_commit(false);
                        }
                    })),
                )));
            }
            return;
        }
        let branch = self
            .status
            .branch
            .head
            .clone()
            .unwrap_or_else(|| "detached HEAD".into());
        let last = if amend {
            self.git.last_commit_message()
        } else {
            String::new()
        };
        let mut popup = CommitPopup::new(self.status.staged_count(), &branch, amend, last);
        if !amend && let Some(draft) = self.commit_draft.clone() {
            popup.editor.set_text(&draft);
        }
        self.popup = Some(Popup::Commit(popup));
    }

    // ------------------------------------------------------------ remotes

    fn default_remote(&self) -> Option<String> {
        if self.remotes.iter().any(|r| r == "origin") {
            Some("origin".to_string())
        } else {
            self.remotes.first().cloned()
        }
    }

    pub fn fetch(&mut self) {
        if self.remotes.is_empty() {
            self.flash_err("This repository has no remotes");
            return;
        }
        self.exec(Action::Git(
            GitCmd::new("Fetched all remotes", &["fetch", "--all", "--prune"]).net(),
        ));
    }

    pub fn pull(&mut self) {
        if self.remotes.is_empty() {
            self.flash_err("This repository has no remotes");
            return;
        }
        if self.status.branch.head.is_none() {
            self.flash_err("HEAD is detached - switch to a branch to pull");
            return;
        }
        if self.status.branch.upstream.is_none() {
            self.flash_err("No upstream configured for this branch - push it first (P)");
            return;
        }
        self.exec(Action::Git(GitCmd::new("Pulled", &["pull"]).net()));
    }

    pub fn push(&mut self) {
        let Some(branch) = self.status.branch.head.clone() else {
            self.flash_err("HEAD is detached - switch to a branch to push");
            return;
        };
        let Some(remote) = self.default_remote() else {
            self.flash_err("This repository has no remotes");
            return;
        };
        let cmd = if self.status.branch.upstream.is_some() {
            GitCmd::new(format!("Pushed '{branch}'"), &["push"])
        } else {
            GitCmd::new(
                format!("Pushed '{branch}' and set upstream to {remote}/{branch}"),
                &["push", "-u", &remote, "HEAD"],
            )
        };
        self.exec(Action::Git(cmd.net()));
    }

    // ----------------------------------------------------------- execution

    pub fn exec(&mut self, action: Action) {
        match action {
            Action::Quit => self.should_quit = true,
            Action::Git(cmd) => self.run_cmd(cmd),
            Action::Seq(cmds) => self.run_seq(cmds),
            Action::Commit { message, amend } => self.do_commit(message, amend),
            Action::OpenRepo(p) => self.open_repo(&p),
            Action::BranchFilter(s) => {
                self.branch_view.filter = s;
                views::branches::rebuild(self);
            }
            Action::HistorySearch(q) => views::history::search(self, q),
            Action::Custom(f) => f(self),
            Action::ApplyPatch {
                label,
                patch,
                cached,
                reverse,
            } => match self.git.apply_patch(&patch, cached, reverse) {
                Ok(()) => {
                    self.flash_ok(label);
                    self.refresh_status();
                }
                Err(e) => self.error_popup("Could not apply the change", e),
            },
        }
        self.sync();
    }

    fn run_cmd(&mut self, cmd: GitCmd) {
        if cmd.network {
            if self.task.is_some() {
                self.flash_info("Another remote operation is still running");
                return;
            }
            let (tx, rx) = mpsc::channel();
            let git = self.git.clone();
            let args = cmd.args.clone();
            thread::spawn(move || {
                let _ = tx.send(git.run_msg(&args, true));
            });
            self.task = Some(Task {
                cmd,
                rx,
                started: Instant::now(),
            });
        } else {
            let res = self.git.run_msg(&cmd.args, false);
            self.finish_cmd(cmd, res);
        }
    }

    fn run_seq(&mut self, cmds: Vec<GitCmd>) {
        let mut last = None;
        for cmd in cmds {
            match self.git.run_msg(&cmd.args, false) {
                Ok(out) => last = Some((cmd, out)),
                Err(e) => {
                    self.finish_cmd(cmd, Err(e));
                    return;
                }
            }
        }
        if let Some((cmd, out)) = last {
            self.finish_cmd(cmd, Ok(out));
        }
    }

    fn do_commit(&mut self, message: String, amend: bool) {
        match self.git.commit(&message, amend) {
            Ok(out) => {
                self.commit_draft = None;
                let first = out.lines().next().unwrap_or("Committed").to_string();
                self.refresh_all();
                self.flash_ok(first);
            }
            Err(e) => {
                self.commit_draft = Some(message);
                let text = e.to_string();
                let unknown_identity = text.contains("Please tell me who you are")
                    || text.contains("Author identity unknown")
                    || text.contains("unable to auto-detect")
                    || text.contains("auto-detection is disabled")
                    || text.contains("empty ident name");
                if unknown_identity {
                    self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                        "Git does not know who you are",
                        "Commits need an author name and email.\n\nOpen Settings to set them? Your commit message is kept.",
                        Action::Custom(Box::new(views::settings::open)),
                    )));
                } else {
                    self.error_popup("Commit failed", text);
                }
            }
        }
    }

    fn finish_cmd(&mut self, cmd: GitCmd, res: Result<String>) {
        self.refresh_all();
        match res {
            Ok(out) => {
                let msg = if cmd.verb() == "pull" && out.contains("Already up to date") {
                    "Already up to date".to_string()
                } else if cmd.verb() == "push" && out.contains("Everything up-to-date") {
                    "Everything up-to-date".to_string()
                } else {
                    cmd.label.clone()
                };
                if self.status.conflict_count() > 0 {
                    self.go_to_conflicts(&format!("{} - conflicts need resolving", cmd.label));
                } else {
                    self.flash_ok(msg);
                }
            }
            Err(e) => {
                if self.status.conflict_count() > 0 {
                    self.go_to_conflicts(&format!("{} stopped: resolve the conflicts", cmd.verb()));
                    return;
                }
                let text = e.to_string();
                if !self.known_error(&cmd, &text) {
                    self.error_popup(format!("git {} failed", cmd.verb()), text);
                }
            }
        }
    }

    fn go_to_conflicts(&mut self, msg: &str) {
        self.popup = None;
        self.tab = Tab::Conflicts;
        self.flash(FlashKind::Error, msg);
    }

    /// Recognise common failures and offer a way forward. Returns true when handled.
    fn known_error(&mut self, cmd: &GitCmd, text: &str) -> bool {
        let verb = cmd.verb();
        if matches!(verb, "switch" | "checkout")
            && (text.contains("would be overwritten")
                || text.contains("commit your changes or stash"))
        {
            let stash = GitCmd::new(
                "Stashed changes",
                &["stash", "push", "--include-untracked", "-m"],
            )
            .arg("cGit: auto-stash before switching branch");
            self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Local changes in the way",
                "Switching would overwrite your uncommitted changes.\n\nStash them (including untracked files) and switch? \
                 You can bring them back later from the Stashes tab.",
                Action::Seq(vec![stash, cmd.clone()]),
            )));
            return true;
        }
        if verb == "branch" && text.contains("not fully merged") {
            let mut forced = cmd.clone();
            if let Some(a) = forced.args.iter_mut().find(|a| *a == "-d") {
                *a = "-D".to_string();
            }
            self.popup = Some(Popup::Confirm(
                ConfirmPopup::new(
                    "Branch is not fully merged",
                    "This branch has commits that are not merged anywhere else.\n\nDelete it anyway? The commits may be lost.",
                    Action::Git(forced),
                )
                .danger(),
            ));
            return true;
        }
        if verb == "pull" && (text.contains("divergent branches") || text.contains("reconcile")) {
            let make =
                |label: &str, flag: &str| Action::Git(GitCmd::new(label, &["pull", flag]).net());
            self.popup = Some(Popup::Menu(MenuPopup::new(
                "Branches have diverged - how should they be combined?",
                vec![
                    (
                        "Merge (create a merge commit)".into(),
                        make("Pulled (merge)", "--no-rebase"),
                    ),
                    (
                        "Rebase your commits on top".into(),
                        make("Pulled (rebase)", "--rebase"),
                    ),
                    (
                        "Fast-forward only (fail otherwise)".into(),
                        make("Pulled (fast-forward)", "--ff-only"),
                    ),
                ],
            )));
            return true;
        }
        if verb == "push" && text.contains("fetch first") {
            self.error_popup(
                "Push rejected",
                "The remote has commits you do not have yet.\n\nFetch (f) and pull (p) first, then push again.",
            );
            return true;
        }
        if verb == "push" && text.contains("non-fast-forward") {
            let mut forced = cmd.clone();
            forced.args.insert(1, "--force-with-lease".to_string());
            self.popup = Some(Popup::Confirm(
                ConfirmPopup::new(
                    "Push rejected",
                    "The remote branch has diverged from yours (for example after a rebase or amend).\n\n\
                     Force push with --force-with-lease? It refuses to overwrite commits you have not fetched.",
                    Action::Git(forced),
                )
                .danger(),
            ));
            return true;
        }
        false
    }

    fn open_repo(&mut self, path: &str) {
        let expanded = if let Some(rest) = path.strip_prefix('~') {
            match std::env::var_os("HOME") {
                Some(h) => PathBuf::from(h).join(rest.trim_start_matches('/')),
                None => PathBuf::from(path),
            }
        } else {
            PathBuf::from(path)
        };
        match Git::discover(&expanded) {
            Ok(git) => {
                let name = git.name();
                *self = App::new_with(git, self.settings.clone(), self.settings_path.clone());
                self.flash_ok(format!("Opened {name}"));
            }
            Err(e) => self.error_popup("Cannot open repository", e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::{TestRepo, add_bare_origin, clone_of};
    use ratatui::crossterm::event::KeyEvent;

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn wait(app: &mut App) {
        let start = Instant::now();
        while app.task.is_some() {
            app.tick();
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "background task timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn works_in_a_repository_without_commits() {
        let r = TestRepo::new();
        r.write("hello.txt", "hi\n");
        let mut app = App::new(r.git.clone());
        assert_eq!(app.status.branch.oid, None);
        assert_eq!(app.history.commits.len(), 0);
        app.on_key(press(' ')); // stage
        assert_eq!(app.status.staged_count(), 1);
        app.on_key(press(' ')); // unstage (no HEAD yet)
        assert_eq!(app.status.staged_count(), 0);
        app.on_key(press('a'));
        app.exec(Action::Commit {
            message: "first".into(),
            amend: false,
        });
        assert_eq!(app.history.commits.len(), 1);
        assert!(app.status.is_clean());
    }

    #[test]
    fn push_sets_upstream_then_fetch_and_pull_bring_changes() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let bare = add_bare_origin(&r);
        let mut app = App::new(r.git.clone());

        app.on_key(press('P'));
        assert!(app.task.is_some(), "push runs in the background");
        wait(&mut app);
        assert_eq!(app.status.branch.upstream.as_deref(), Some("origin/main"));
        assert!(app.flash.as_ref().unwrap().text.contains("set upstream"));

        let other = clone_of(&bare);
        other.commit_file("b.txt", "from other\n", "other work");
        other.sh(&["push", "-q"]);

        app.on_key(press('f'));
        wait(&mut app);
        assert_eq!(app.status.branch.behind, 1);
        app.on_key(press('p'));
        wait(&mut app);
        assert_eq!(app.status.branch.behind, 0);
        assert!(r.dir.path().join("b.txt").exists());
    }

    #[test]
    fn push_after_remote_moved_suggests_fetching() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let bare = add_bare_origin(&r);
        r.sh(&["push", "-q", "-u", "origin", "main"]);
        let other = clone_of(&bare);
        other.commit_file("b.txt", "x\n", "other");
        other.sh(&["push", "-q"]);

        r.commit_file("c.txt", "y\n", "mine");
        let mut app = App::new(r.git.clone());
        app.on_key(press('P'));
        wait(&mut app);
        match &app.popup {
            Some(Popup::Message(m)) => assert!(m.text.contains("Fetch")),
            _ => panic!("expected an explanatory message"),
        }
    }

    #[test]
    fn rewritten_history_offers_force_with_lease() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.commit_file("b.txt", "2\n", "second");
        let _bare = add_bare_origin(&r);
        r.sh(&["push", "-q", "-u", "origin", "main"]);
        r.sh(&["commit", "-q", "--amend", "-m", "second (amended)"]);
        let mut app = App::new(r.git.clone());
        app.on_key(press('P'));
        wait(&mut app);
        assert!(
            matches!(app.popup, Some(Popup::Confirm(_))),
            "force push confirmation expected"
        );
        app.on_key(press('y'));
        wait(&mut app);
        let remote_msg = r
            .git
            .run(["log", "-1", "--format=%s", "origin/main"])
            .unwrap();
        assert_eq!(remote_msg.trim(), "second (amended)");
    }

    #[test]
    fn switching_with_conflicting_local_changes_offers_stash() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "base\n", "init");
        r.sh(&["switch", "-q", "-c", "other"]);
        r.commit_file("a.txt", "other\n", "other change");
        r.sh(&["switch", "-q", "main"]);
        r.write("a.txt", "local edit\n");
        let mut app = App::new(r.git.clone());

        app.on_key(press('b'));
        for c in "other".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            matches!(app.popup, Some(Popup::Confirm(_))),
            "should offer to stash"
        );
        assert_eq!(app.status.branch.head.as_deref(), Some("main"));
        app.on_key(press('y'));
        assert_eq!(app.status.branch.head.as_deref(), Some("other"));
        assert_eq!(app.stashes.len(), 1);
        assert!(app.stashes[0].message.contains("cGit: auto-stash"));
    }

    #[test]
    fn remote_branch_is_checked_out_as_tracking_branch() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let bare = add_bare_origin(&r);
        r.sh(&["push", "-q", "-u", "origin", "main"]);
        let other = clone_of(&bare);
        other.sh(&["switch", "-q", "-c", "release"]);
        other.commit_file("r.txt", "r\n", "release work");
        other.sh(&["push", "-q", "-u", "origin", "release"]);

        let mut app = App::new(r.git.clone());
        app.on_key(press('f'));
        wait(&mut app);
        app.on_key(press('b'));
        for c in "release".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status.branch.head.as_deref(), Some("release"));
        assert_eq!(
            app.status.branch.upstream.as_deref(),
            Some("origin/release")
        );
        assert!(r.dir.path().join("r.txt").exists());
    }

    #[test]
    fn diverged_pull_offers_strategy_menu() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let mut app = App::new(r.git.clone());
        let cmd = GitCmd::new("Pulled", &["pull"]).net();
        assert!(app.known_error(
            &cmd,
            "fatal: Need to specify how to reconcile divergent branches."
        ));
        assert!(matches!(app.popup, Some(Popup::Menu(_))));
    }

    #[test]
    fn failing_commit_hook_keeps_the_message() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let hook = r.dir.path().join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho 'lint failed' >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        r.write("a.txt", "2\n");
        let mut app = App::new(r.git.clone());
        app.on_key(press('a'));
        app.exec(Action::Commit {
            message: "my careful message".into(),
            amend: false,
        });
        assert!(matches!(&app.popup, Some(Popup::Message(m)) if m.text.contains("lint failed")));
        assert_eq!(app.commit_draft.as_deref(), Some("my careful message"));
        app.popup = None;
        app.on_key(press('c'));
        match &app.popup {
            Some(Popup::Commit(c)) => assert_eq!(c.editor.text(), "my careful message"),
            _ => panic!("commit popup expected"),
        }
    }

    #[test]
    fn amend_changes_last_commit_message() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "typo mesage");
        let mut app = App::new(r.git.clone());
        app.on_key(press('A'));
        match &app.popup {
            Some(Popup::Commit(c)) => {
                assert!(c.amend);
                assert_eq!(c.editor.text(), "typo mesage");
            }
            _ => panic!("commit popup expected"),
        }
        app.exec(Action::Commit {
            message: "typo message".into(),
            amend: true,
        });
        assert_eq!(
            r.git.run(["log", "-1", "--format=%s"]).unwrap().trim(),
            "typo message"
        );
        assert_eq!(
            r.git.run(["rev-list", "--count", "HEAD"]).unwrap().trim(),
            "1"
        );
    }

    #[test]
    fn history_actions_cherry_pick_revert_tag_and_branch() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["switch", "-q", "-c", "topic"]);
        r.commit_file("t.txt", "t\n", "topic work");
        r.sh(&["switch", "-q", "main"]);
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);

        // select "topic work" (history shows all branches)
        let pos = (0..app.history.commits.len())
            .find(|&i| {
                let row = app.history.commits[i];
                app.history.rows[row]
                    .commit
                    .as_ref()
                    .is_some_and(|c| c.subject == "topic work")
            })
            .unwrap();
        app.history.selected = pos;
        app.sync();

        app.on_key(press('C'));
        app.on_key(press('y'));
        assert!(
            r.dir.path().join("t.txt").exists(),
            "cherry-picked onto main"
        );

        app.set_tab(Tab::History);
        app.history.selected = 0;
        app.sync();
        app.on_key(press('v'));
        app.on_key(press('y'));
        assert!(!r.dir.path().join("t.txt").exists(), "reverted");
        assert!(
            r.git
                .run(["log", "-1", "--format=%s"])
                .unwrap()
                .starts_with("Revert")
        );

        app.history.selected = 0;
        app.sync();
        app.on_key(press('t'));
        for c in "v1".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(r.git.run(["tag", "--list", "v1"]).unwrap().contains("v1"));

        app.history.selected = 0;
        app.sync();
        app.on_key(press('B'));
        for c in "from-here".chars() {
            app.on_key(press(c));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status.branch.head.as_deref(), Some("from-here"));
    }

    #[test]
    fn detached_head_is_shown_and_quit_confirms_when_busy() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.commit_file("b.txt", "2\n", "second");
        r.sh(&["switch", "-q", "--detach", "HEAD~1"]);
        let mut app = App::new(r.git.clone());
        assert!(app.status.branch.head.is_none());
        let screen = {
            use ratatui::{Terminal, backend::TestBackend};
            let mut t = Terminal::new(TestBackend::new(100, 20)).unwrap();
            t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
            let b = t.backend().buffer().clone();
            (0..b.area.width)
                .map(|x| b[(x, 0)].symbol().to_string())
                .collect::<String>()
        };
        assert!(screen.contains("HEAD detached at"));

        app.on_key(press('q'));
        assert!(app.should_quit, "quits right away when idle");
    }

    #[test]
    fn open_repo_switches_repository() {
        let a = TestRepo::new();
        a.commit_file("a.txt", "1\n", "in repo a");
        let b = TestRepo::new();
        b.commit_file("b.txt", "1\n", "in repo b");
        let mut app = App::new(a.git.clone());
        app.exec(Action::OpenRepo(b.dir.path().display().to_string()));
        assert_eq!(app.git.root, b.git.root);
        app.exec(Action::OpenRepo("/definitely/not/a/repo".into()));
        assert!(matches!(app.popup, Some(Popup::Message(_))));
        assert_eq!(
            app.git.root, b.git.root,
            "failed open keeps the current repo"
        );
    }

    #[test]
    fn periodic_poll_notices_external_changes() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let mut app = App::new(r.git.clone());
        assert!(app.status.is_clean());
        r.write("a.txt", "2\n");
        app.last_poll = Instant::now() - Duration::from_secs(5);
        app.tick();
        assert_eq!(app.status.entries.len(), 1);
        assert!(!app.changes.diff.diff.is_empty());

        // editing the same file again changes the diff although the status line stays the same
        r.write("a.txt", "3\n");
        app.last_poll = Instant::now() - Duration::from_secs(5);
        app.tick();
        assert!(app.changes.diff.diff.lines.iter().any(|l| l.raw == "+3"));
    }
}
