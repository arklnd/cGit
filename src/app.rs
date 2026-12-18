use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::action::{Action, GhCmd, GitCmd, Step};
use crate::diffview::ViewOpts;
use crate::gh::{self, Availability, Gh};
use crate::git::diff::EditTarget;
use crate::git::status::{Status, parse_status};
use crate::git::{Branch, DiffOpts, Git, RepoState, Stash};
use crate::hits::{Hit, Hits, Pane};
use crate::jobs::{JobResult, Jobs};
use crate::panes::{Axis, Divider, Resize};
use crate::popup::{
    CommitPopup, ConfirmPopup, HelpPopup, InputPopup, MenuPopup, MessagePopup, Outcome, Popup,
};
use crate::settings::{Settings, Unchanged};
use crate::snapshot::Snapshot;
use crate::switcher::Switcher;
use crate::syntax;
use crate::update::{self, UpdateState};
use crate::views;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    History,
    Branches,
    Stashes,
    Conflicts,
    Settings,
    /// Pull requests, issues and workflow runs; only offered while `gh` is ready.
    Github,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Changes,
        Tab::History,
        Tab::Branches,
        Tab::Stashes,
        Tab::Conflicts,
        Tab::Settings,
        Tab::Github,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Changes => "Changes",
            Tab::History => "History",
            Tab::Branches => "Branches",
            Tab::Stashes => "Stashes",
            Tab::Conflicts => "Conflicts",
            Tab::Settings => "Settings",
            Tab::Github => "GitHub",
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

/// What a finished task has to tell the app.
pub enum TaskDone {
    /// A git command (or the first one of a sequence that failed / the last that succeeded).
    Cmd { cmd: GitCmd, result: Result<String> },
    Commit {
        message: String,
        result: Result<String>,
    },
    /// A `gh` command (or the last one of a mixed sequence).
    Gh { cmd: GhCmd, result: Result<String> },
}

impl TaskDone {
    /// Does the git side (status, branches, history) need to be read again?
    fn refreshes_git(&self) -> bool {
        match self {
            TaskDone::Gh { cmd, .. } => cmd.touches_repo,
            _ => true,
        }
    }
}

pub enum TaskMsg {
    /// The step that is running now ("Switching to 'x'…", "Refreshing…").
    Step(String),
    /// The work is over; the snapshot is there when git has to be read again.
    Done(TaskDone, Option<Box<Snapshot>>),
}

/// A git operation running on a worker thread.
pub struct Task {
    /// What is happening right now, shown in the header, the status bar and the busy box.
    pub label: String,
    /// Why it may take a while.
    pub hint: &'static str,
    pub rx: Receiver<TaskMsg>,
    pub started: Instant,
    /// Local operations change the work tree, so input is paused until they finish. Remote
    /// operations (fetch, pull, push) leave you free to keep browsing.
    pub blocking: bool,
}

/// The busy box only appears for operations that take longer than this, so quick commands do
/// not flash it.
pub const BUSY_BOX_AFTER: Duration = Duration::from_millis(250);

pub enum External {
    /// Open a file in `$VISUAL` / `$EDITOR`, at `line` when the editor knows how to jump there.
    Editor { path: PathBuf, line: Option<u32> },
    /// A program that needs the terminal to itself, e.g. `gh auth login`.
    Command { program: PathBuf, args: Vec<String> },
}

/// What cGit knows about the `gh` command line.
pub struct GhState {
    pub program: PathBuf,
    pub avail: Availability,
    /// A check is running in the background.
    pub detecting: bool,
    /// Bumped for every check, so a slow old answer cannot replace a newer one.
    pub detect_gen: u64,
}

impl GhState {
    fn new() -> GhState {
        GhState {
            program: std::env::var_os("CGIT_GH")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("gh")),
            avail: Availability::Unknown,
            detecting: false,
            detect_gen: 0,
        }
    }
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
    pub github: views::github::State,
    pub gh: GhState,
    pub update: UpdateState,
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
    pub drag: Option<(Hit, Rect)>,
    pub last_click: Option<(Instant, Pane, usize)>,
    /// The divider being dragged with the mouse.
    pub resizing: Option<Resize>,
    pub last_divider_click: Option<(Instant, Divider)>,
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
            github: Default::default(),
            gh: GhState::new(),
            update: UpdateState::new(),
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
            resizing: None,
            last_divider_click: None,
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
        // tests would start the real `gh`; they opt in with a fake one instead
        if !cfg!(test) {
            app.detect_gh();
            app.check_updates(false);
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
        let limit = self.history.limit.max(views::history::PAGE);
        let snapshot = Snapshot::fetch(&self.git, &self.history.scope, limit);
        self.apply_snapshot(snapshot);
    }

    /// Put freshly fetched data on screen (no git involved, so this is quick).
    pub fn apply_snapshot(&mut self, snap: Snapshot) {
        views::settings::invalidate(self);
        // a file can change on disk without its status changing: force the diff to be re-read
        self.status_gen += 1;
        match snap.status_raw {
            Ok(raw) => {
                self.apply_status(raw, snap.repo_state);
            }
            Err(e) => self.flash_err(e),
        }
        self.remotes = snap.remotes;
        match snap.branches {
            Ok(b) => self.branches = b,
            Err(e) => self.flash_err(e),
        }
        views::branches::rebuild(self);
        match snap.stashes {
            Ok(s) => self.stashes = s,
            Err(e) => self.flash_err(e),
        }
        views::stashes::on_stashes_changed(self);
        match snap.log {
            Ok(rows) => views::history::apply_log(self, snap.scope, snap.limit, rows),
            Err(e) => self.flash_err(e),
        }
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
        self.apply_status(raw, state)
    }

    fn apply_status(&mut self, raw: String, state: RepoState) -> bool {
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
            Tab::Github => views::github::sync(self),
        }
    }

    pub fn view_opts(&self) -> ViewOpts {
        ViewOpts {
            layout: self.settings.diff_layout,
            side_by_side: self.settings.side_by_side,
            unchanged: self.settings.unchanged,
            tab_width: self.settings.tab_width as usize,
            syntax: syntax::resolve(&self.settings.syntax_theme),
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
        let github_changed = new.github != self.settings.github;
        let channel_changed = new.update_channel != self.settings.update_channel;
        let check_turned_on = new.update_check && !self.settings.update_check;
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
        if github_changed {
            self.detect_gh();
        }
        if channel_changed {
            self.update.choose(self.settings.update_channel);
        }
        // The list can be a day old, and pre-releases come with every push: a newly chosen
        // channel is looked at afresh, not in what was kept from the last start.
        if channel_changed || check_turned_on {
            self.start_update_check(false, channel_changed);
        }
        self.save_settings();
        self.sync();
    }

    // ----------------------------------------------------------- updates

    /// Look for a newer cGit on a worker thread. The automatic check (`manual` false) respects
    /// the setting and `CGIT_NO_UPDATE_CHECK`; one somebody asked for always runs.
    pub fn check_updates(&mut self, manual: bool) {
        self.start_update_check(manual, manual);
    }

    /// The automatic check as it runs at start (tests only: `new` does not start it there).
    #[cfg(test)]
    pub fn start_update_check_for_test(&mut self) {
        self.start_update_check(false, false);
    }

    /// `force` asks GitHub even when the list kept from an earlier check is less than a day old.
    fn start_update_check(&mut self, manual: bool, force: bool) {
        if !cfg!(feature = "self-update") {
            if manual {
                self.flash_info("This build of cGit was made without update support");
            }
            return;
        }
        if self.update.checking || !self.jobs.enabled {
            return;
        }
        if !manual && (!self.settings.update_check || self.update.background_forbidden) {
            return;
        }
        self.update.checking = true;
        let cache = update::cache_path(self.settings_path.as_deref());
        let endpoints = self.update.endpoints.clone();
        let tx = self.jobs.tx.clone();
        thread::spawn(move || {
            let result = update::check(cache.as_deref(), force, &endpoints);
            let _ = tx.send(JobResult::Update { manual, result });
        });
        if manual {
            self.flash_info("Checking for updates…");
        }
    }

    /// A check came back. A failure of the automatic one is not worth a message: being offline
    /// is normal.
    pub fn on_update_check(&mut self, result: update::CheckResult, manual: bool) {
        self.update.checking = false;
        match result.releases {
            Ok(releases) => {
                self.update.releases = releases;
                self.update.checked_at = result.checked_at;
                self.update.error = None;
                self.update.choose(self.settings.update_channel);
                match self.update.announcement() {
                    Some(text) => {
                        let tag = self.update.available.as_ref().map(|r| r.tag.clone());
                        if manual || self.update.announced != tag {
                            self.update.announced = tag;
                            self.flash_info(text);
                        }
                    }
                    None if manual => self.flash_ok(format!(
                        "cGit {} is up to date",
                        update::current_version_str()
                    )),
                    None => {}
                }
            }
            Err(e) => {
                if manual {
                    self.flash_err(format!("Could not check for updates: {e}"));
                }
                self.update.error = Some(e);
            }
        }
    }

    // ------------------------------------------------------------ GitHub

    /// Is the GitHub tab on offer?
    pub fn github_ready(&self) -> bool {
        self.settings.github && self.gh.avail.ready().is_some()
    }

    /// The tabs that are shown: GitHub only appears while `gh` can be used.
    pub fn tabs(&self) -> Vec<Tab> {
        Tab::ALL
            .iter()
            .copied()
            .filter(|t| *t != Tab::Github || self.github_ready())
            .collect()
    }

    /// A `gh` client for the repository, when GitHub features are available.
    pub fn gh_client(&self) -> Option<Gh> {
        let info = self.gh.avail.ready()?;
        Some(Gh::new(&self.git.root, &self.gh.program).for_repo(info))
    }

    /// Find out (in the background) whether `gh` is installed, logged in and has a GitHub
    /// remote to talk to.
    pub fn detect_gh(&mut self) {
        if !self.settings.github {
            self.apply_gh_status(self.gh.detect_gen + 1, Availability::Disabled);
            return;
        }
        self.gh.detect_gen += 1;
        let generation = self.gh.detect_gen;
        let (root, program) = (self.git.root.clone(), self.gh.program.clone());
        let has_remotes = !self.remotes.is_empty();
        if self.jobs.enabled {
            self.gh.detecting = true;
            let tx = self.jobs.tx.clone();
            thread::spawn(move || {
                let avail = gh::detect(&root, &program, has_remotes);
                let _ = tx.send(JobResult::GhStatus { generation, avail });
            });
        } else {
            let avail = gh::detect(&root, &program, has_remotes);
            self.apply_gh_status(generation, avail);
        }
    }

    pub fn apply_gh_status(&mut self, generation: u64, avail: Availability) {
        if generation < self.gh.detect_gen {
            return; // a newer check is on its way
        }
        self.gh.detect_gen = generation;
        self.gh.detecting = false;
        // a network hiccup is no reason to take the tab away: its lists say what failed
        if let Availability::Unreachable(why) = &avail
            && self.github_ready()
        {
            self.flash_err(format!("Could not reach GitHub: {why}"));
            return;
        }
        let changed = self.gh.avail != avail;
        self.gh.avail = avail;
        if changed {
            views::github::reset(self);
        }
        if self.tab == Tab::Github && !self.github_ready() {
            self.tab = Tab::Changes;
            self.flash_info("GitHub is no longer available");
        }
    }

    /// `gh auth login` needs the terminal for its questions: suspend the screen for it.
    pub fn login_gh(&mut self) {
        let mut args: Vec<String> = vec!["auth".into(), "login".into()];
        let host = self
            .git
            .remote_details()
            .iter()
            .find(|r| r.name == "origin")
            .or(self.git.remote_details().first())
            .and_then(|r| gh::host_of(&r.fetch_url))
            .filter(|h| h != "github.com");
        if let Some(h) = host {
            args.extend(["--hostname".into(), h]);
        }
        self.external = Some(External::Command {
            program: self.gh.program.clone(),
            args,
        });
    }

    /// Write the settings file (when there is one).
    pub fn save_settings(&mut self) {
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.flash_err(format!("Could not save settings: {e}"));
        }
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

    /// Move to the next (or previous) tab that is shown.
    fn step_tab(&mut self, dir: isize) {
        let tabs = self.tabs();
        let at = tabs.iter().position(|t| *t == self.tab).unwrap_or(0) as isize;
        let next = (at + dir).rem_euclid(tabs.len() as isize) as usize;
        self.set_tab(tabs[next]);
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
        self.poll_task();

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
        if self.tab == Tab::Github {
            views::github::poll(self);
        }
    }

    /// Draw one frame into an off-screen buffer so the hit regions exist (tests only).
    #[cfg(test)]
    pub fn draw_for_test(&mut self) {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, self)).unwrap();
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
                JobResult::HashSearch {
                    scope,
                    query,
                    jump,
                    found,
                } => views::history::on_hash_search(self, scope, query, jump, found),
                JobResult::GhStatus { generation, avail } => {
                    self.apply_gh_status(generation, avail)
                }
                JobResult::Gh(job) => views::github::on_job(self, job),
                JobResult::Update { manual, result } => self.on_update_check(result, manual),
            }
        }
        if any {
            self.sync();
        }
    }

    /// True while background work is pending.
    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.task.is_some() || views::history::busy(&self.history)
    }

    /// How long the main loop may sleep: short while something is loading so the spinner and
    /// results show up promptly.
    pub fn poll_wait(&self) -> Duration {
        if views::history::busy(&self.history)
            || self.highlighting()
            || self.gh.detecting
            || (self.tab == Tab::Github && views::github::busy(self))
        {
            Duration::from_millis(15)
        } else if self.task.is_some() {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(100)
        }
    }

    /// Some diff is still being coloured in the background.
    fn highlighting(&self) -> bool {
        self.changes.diff.highlighting()
            || self.history.diff.highlighting()
            || self.stash_view.diff.highlighting()
            || self.github.pulls.diff.highlighting()
    }

    /// A local git operation is running: the work tree is changing, so input waits.
    pub fn input_blocked(&self) -> bool {
        self.task.as_ref().is_some_and(|t| t.blocking)
    }

    // --------------------------------------------------------------- keys

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if let Some(task) = self.task.as_ref().filter(|t| t.blocking) {
            let what = task.label.trim_end_matches('…').to_string();
            self.flash_info(format!(
                "Please wait, input is paused until git finishes: {what}"
            ));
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
            Tab::Github => views::github::on_key(self, key),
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
            KeyCode::Char(c @ '1'..='7') => {
                if let Some(tab) = self.tabs().get(c as usize - '1' as usize) {
                    self.set_tab(*tab);
                }
            }
            KeyCode::Char('w') => self.toggle_diff_layout(),
            KeyCode::Char('z') => self.toggle_unchanged(),
            KeyCode::Char('<') => self.resize_key(Axis::Columns, -1),
            KeyCode::Char('>') => self.resize_key(Axis::Columns, 1),
            KeyCode::Char('[') => self.resize_key(Axis::Rows, -1),
            KeyCode::Char(']') => self.resize_key(Axis::Rows, 1),
            KeyCode::Char('=') => self.reset_panes(),
            KeyCode::Char('H') => self.step_tab(-1),
            KeyCode::Char('L') => self.step_tab(1),
            KeyCode::Char('b') => self.open_switcher(),
            KeyCode::Char('f') => self.fetch(),
            KeyCode::Char('p') => self.pull(),
            KeyCode::Char('P') => self.push(),
            KeyCode::Char('r') => {
                self.refresh_all();
                self.flash_info("Refreshed");
                // GitHub answers are cached: ask again, and look at `gh` again too
                views::github::invalidate(self);
                if self.settings.github {
                    self.detect_gh();
                }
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

    /// Open `path` (relative to the repository root) in the editor, at `line` when known. A file
    /// that is not in the work tree (deleted, renamed, or only part of an old commit) is
    /// reported instead of handing the editor an empty new buffer.
    pub fn edit_file(&mut self, path: &str, line: Option<u32>) {
        let full = self.git.root.join(path);
        if !full.is_file() {
            self.flash_err(format!("'{path}' is not in the work tree"));
            return;
        }
        self.external = Some(External::Editor { path: full, line });
    }

    /// `e` in a diff: open the file of the selected hunk at that hunk.
    pub fn edit_hunk(&mut self, target: Option<EditTarget>) {
        match target {
            Some(t) => self.edit_file(&t.path, Some(t.line)),
            None => self.flash_info("No hunk to open"),
        }
    }

    /// Called after the external editor returns.
    pub fn after_external(&mut self) {
        views::conflicts::invalidate(self);
        self.changes.loaded = None;
        self.refresh_all();
        self.sync();
    }

    /// Called after a program such as `gh auth login` returns: its result may change what
    /// GitHub features are available.
    pub fn after_command(&mut self) {
        self.detect_gh();
        self.flash_info("Checking GitHub…");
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
            Action::Gh(cmd) => self.run_gh(cmd),
            Action::Seq(cmds) => self.run_seq(cmds),
            Action::Steps(steps) => self.run_steps(steps),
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
        let label = cmd.progress();
        let hint = cmd.busy_hint();
        let blocking = !cmd.network;
        let force_thread = cmd.network;
        self.start_task(label, hint, blocking, force_thread, move |git, _report| {
            let result = git.run_msg(&cmd.args, cmd.network);
            TaskDone::Cmd { cmd, result }
        });
    }

    fn run_seq(&mut self, cmds: Vec<GitCmd>) {
        let Some(first) = cmds.first() else { return };
        let label = first.progress();
        let hint = cmds.last().map(|c| c.busy_hint()).unwrap_or("");
        self.start_task(label, hint, true, false, move |git, report| {
            let mut last = None;
            for cmd in cmds {
                report(cmd.progress());
                match git.run_msg(&cmd.args, false) {
                    Ok(out) => last = Some((cmd, out)),
                    Err(e) => {
                        return TaskDone::Cmd {
                            cmd,
                            result: Err(e),
                        };
                    }
                }
            }
            let (cmd, out) = last.expect("a sequence has at least one command");
            TaskDone::Cmd {
                cmd,
                result: Ok(out),
            }
        });
    }

    /// A `gh` command. It talks to GitHub, so it never pauses input, unless it also changes
    /// the work tree (checking out a pull request).
    fn run_gh(&mut self, cmd: GhCmd) {
        let Some(gh) = self.gh_client() else {
            self.flash_err("GitHub is not available (is gh installed and logged in?)");
            return;
        };
        let (label, hint) = (cmd.progress(), cmd.busy_hint());
        let blocking = cmd.touches_repo;
        self.start_task(label, hint, blocking, false, move |_git, _report| {
            let result = gh.run_args(&cmd.args, cmd.stdin.as_deref());
            TaskDone::Gh { cmd, result }
        });
    }

    /// Git and `gh` commands one after the other, stopping at the first failure.
    fn run_steps(&mut self, steps: Vec<Step>) {
        let Some(first) = steps.first() else { return };
        let gh = self.gh_client();
        if gh.is_none() && steps.iter().any(|s| matches!(s, Step::Gh(_))) {
            self.flash_err("GitHub is not available (is gh installed and logged in?)");
            return;
        }
        let label = match first {
            Step::Git(c) => c.progress(),
            Step::Gh(c) => c.progress(),
        };
        let blocking = steps.iter().any(|s| match s {
            Step::Git(c) => !c.network,
            Step::Gh(c) => c.touches_repo,
        });
        let hint = match steps.last() {
            Some(Step::Git(c)) => c.busy_hint(),
            Some(Step::Gh(c)) => c.busy_hint(),
            None => "",
        };
        self.start_task(label, hint, blocking, false, move |git, report| {
            let mut last = None;
            let mut touched_git = false;
            for step in steps {
                let done = match step {
                    Step::Git(cmd) => {
                        report(cmd.progress());
                        touched_git = true;
                        let result = git.run_msg(&cmd.args, cmd.network);
                        TaskDone::Cmd { cmd, result }
                    }
                    Step::Gh(mut cmd) => {
                        report(cmd.progress());
                        // an earlier git step (a push) changed what git shows
                        cmd.touches_repo |= touched_git;
                        let result = match &gh {
                            Some(gh) => gh.run_args(&cmd.args, cmd.stdin.as_deref()),
                            None => Err(anyhow::anyhow!("GitHub is not available")),
                        };
                        TaskDone::Gh { cmd, result }
                    }
                };
                let failed = matches!(
                    &done,
                    TaskDone::Cmd { result: Err(_), .. } | TaskDone::Gh { result: Err(_), .. }
                );
                last = Some(done);
                if failed {
                    break;
                }
            }
            last.expect("a sequence has at least one step")
        });
    }

    fn do_commit(&mut self, message: String, amend: bool) {
        let hint = "Running hooks and writing the commit.";
        self.start_task(
            "Committing…".into(),
            hint,
            true,
            false,
            move |git, _report| {
                let result = git.commit(&message, amend);
                TaskDone::Commit { message, result }
            },
        );
    }

    /// Run `work` and then refresh everything. In the real app that happens on a worker thread
    /// (with progress and a busy box); unit tests run it inline so they stay deterministic.
    /// Remote operations always get a thread.
    fn start_task(
        &mut self,
        label: String,
        hint: &'static str,
        blocking: bool,
        force_thread: bool,
        work: impl FnOnce(&Git, &dyn Fn(String)) -> TaskDone + Send + 'static,
    ) {
        if let Some(running) = &self.task {
            let what = running.label.trim_end_matches('…').to_string();
            self.flash_info(format!("Still busy: {what}"));
            return;
        }
        let git = self.git.clone();
        let scope = self.history.scope.clone();
        let limit = self.history.limit.max(views::history::PAGE);

        if !(self.jobs.enabled || force_thread) {
            let done = work(&git, &|_| {});
            if done.refreshes_git() {
                let snapshot = Snapshot::fetch(&git, &scope, limit);
                self.apply_snapshot(snapshot);
            }
            self.finish_task(done);
            return;
        }

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let step = tx.clone();
            let report = move |text: String| {
                let _ = step.send(TaskMsg::Step(text));
            };
            let done = work(&git, &report);
            let snapshot = done.refreshes_git().then(|| {
                report("Refreshing…".to_string());
                Box::new(Snapshot::fetch(&git, &scope, limit))
            });
            let _ = tx.send(TaskMsg::Done(done, snapshot));
        });
        self.task = Some(Task {
            label,
            hint,
            rx,
            started: Instant::now(),
            blocking,
        });
    }

    /// Collect progress and results from the running task.
    fn poll_task(&mut self) {
        loop {
            let msg = match self.task.as_ref() {
                Some(task) => task.rx.try_recv(),
                None => return,
            };
            match msg {
                Ok(TaskMsg::Step(text)) => {
                    if let Some(task) = self.task.as_mut() {
                        task.label = text;
                    }
                }
                Ok(TaskMsg::Done(done, snapshot)) => {
                    self.task = None;
                    if let Some(snapshot) = snapshot {
                        self.apply_snapshot(*snapshot);
                    }
                    self.finish_task(done);
                    self.sync();
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.task = None;
                    self.flash_err("background git task died unexpectedly");
                    return;
                }
            }
        }
    }

    fn finish_task(&mut self, done: TaskDone) {
        match done {
            TaskDone::Cmd { cmd, result } => self.finish_cmd(cmd, result),
            TaskDone::Commit { message, result } => self.finish_commit(message, result),
            TaskDone::Gh { cmd, result } => self.finish_gh(cmd, result),
        }
    }

    fn finish_gh(&mut self, cmd: GhCmd, res: Result<String>) {
        // whatever it was, what GitHub shows has probably changed
        views::github::invalidate(self);
        match res {
            Ok(out) => {
                if self.status.conflict_count() > 0 {
                    self.go_to_conflicts(&format!("{} - conflicts need resolving", cmd.label));
                    return;
                }
                // `gh pr create` and `gh issue create` end with the new link
                let link = out.lines().last().filter(|l| l.starts_with("http"));
                match link {
                    Some(url) => self.flash_ok(format!("{} - {url}", cmd.label)),
                    None => self.flash_ok(cmd.label.clone()),
                }
            }
            Err(e) => {
                if self.status.conflict_count() > 0 {
                    self.go_to_conflicts(&format!("{} stopped: resolve the conflicts", cmd.verb()));
                    return;
                }
                if !self.known_gh_error(&cmd, &e) {
                    self.error_popup(format!("gh {} failed", cmd.verb()), e);
                }
            }
        }
    }

    /// Recognise common `gh` failures and offer a way forward. Returns true when handled.
    fn known_gh_error(&mut self, cmd: &GhCmd, err: &anyhow::Error) -> bool {
        let text = err.to_string();
        if gh::auth_required(err) {
            self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "GitHub login required",
                "gh says you are not logged in.\n\nRun `gh auth login` now? cGit steps aside while it asks its questions.",
                Action::Custom(Box::new(|app: &mut App| app.login_gh())),
            )));
            return true;
        }
        if cmd.verb() == "pr checkout"
            && (text.contains("would be overwritten")
                || text.contains("commit your changes or stash"))
        {
            let stash = GitCmd::new(
                "Stashed changes",
                &["stash", "push", "--include-untracked", "-m"],
            )
            .arg("cGit: auto-stash before checking out a pull request");
            self.popup = Some(Popup::Confirm(ConfirmPopup::new(
                "Local changes in the way",
                "Checking out the pull request would overwrite your uncommitted changes.\n\nStash them (including untracked files) and check it out? \
                 You can bring them back later from the Stashes tab.",
                Action::Steps(vec![Step::Git(stash), Step::Gh(cmd.clone())]),
            )));
            return true;
        }
        if let Some(url) = &cmd.url
            && cmd.args.iter().any(|a| a == "--web")
        {
            self.error_popup(
                "Could not open the browser",
                format!("{text}\n\nOpen this link yourself:\n{url}"),
            );
            return true;
        }
        false
    }

    fn finish_commit(&mut self, message: String, result: Result<String>) {
        match result {
            Ok(out) => {
                self.commit_draft = None;
                let first = out.lines().next().unwrap_or("Committed").to_string();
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
        let pos = app
            .history
            .commits
            .iter()
            .position(|c| c.subject == "topic work")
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

    // ---- long running operations: progress, busy box, paused input ------------------------

    /// A repository where switching branches takes about `ms` milliseconds (via a hook).
    fn slow_switch_repo(ms: u64) -> TestRepo {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["branch", "other"]);
        let hook = r.dir.path().join(".git/hooks/post-checkout");
        let secs = ms as f32 / 1000.0;
        std::fs::write(&hook, format!("#!/bin/sh\nsleep {secs}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        r
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn switch_to(name: &str) -> Action {
        Action::Git(GitCmd::new(format!("Switched to '{name}'"), &["switch"]).arg(name))
    }

    #[test]
    fn a_branch_switch_runs_in_the_background_and_says_what_it_is_doing() {
        let r = slow_switch_repo(700);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;

        let started = Instant::now();
        app.exec(switch_to("other"));
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "exec returns immediately"
        );
        let task = app.task.as_ref().expect("the switch is running");
        assert_eq!(task.label, "Switching to 'other'…");
        assert!(task.blocking);
        assert_eq!(
            app.status.branch.head.as_deref(),
            Some("main"),
            "not finished yet"
        );

        // header and status bar show it straight away
        let s = screen(&mut app, 120, 24);
        let header = s.lines().next().unwrap();
        assert!(header.contains("Switching to 'other'…"), "{header}");
        let bar = s.lines().last().unwrap();
        assert!(
            bar.contains("Switching to 'other'…") && bar.contains("input is paused"),
            "{bar}"
        );
        assert!(
            !s.contains("until git is done"),
            "a quick wait does not flash the busy box"
        );

        // after a moment the busy box explains what is going on
        app.task.as_mut().unwrap().started = Instant::now() - Duration::from_millis(900);
        let s = screen(&mut app, 120, 24);
        assert!(s.contains("until git is done"), "{s}");
        assert!(s.contains("Switching to 'other'…"));
        assert!(
            s.contains("0.9s") || s.contains("1.0s") || s.contains("1.1s"),
            "elapsed time is shown:\n{s}"
        );
        assert!(s.contains("Your files are being updated"));
        wait(&mut app);
        assert!(app.task.is_none());
        assert_eq!(app.status.branch.head.as_deref(), Some("other"));
        assert_eq!(app.flash.as_ref().unwrap().text, "Switched to 'other'");
        let s = screen(&mut app, 120, 24);
        assert!(
            !s.contains("until git is done") && !s.contains("input is paused"),
            "everything is cleared:\n{s}"
        );
        assert!(
            s.lines().next().unwrap().contains("⎇ other"),
            "the header shows the new branch"
        );
    }

    #[test]
    fn input_is_paused_while_a_local_operation_runs() {
        let r = slow_switch_repo(500);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.exec(switch_to("other"));
        assert!(app.input_blocked());

        app.on_key(press('2'));
        assert_eq!(app.tab, Tab::Changes, "the key was ignored");
        assert!(app.flash.as_ref().unwrap().text.starts_with("Please wait"));
        app.on_key(press('q'));
        assert!(
            !app.should_quit,
            "q does not abandon a half-finished checkout"
        );
        app.draw_for_test();
        app.on_mouse(ratatui::crossterm::event::MouseEvent {
            kind: ratatui::crossterm::event::MouseEventKind::Down(
                ratatui::crossterm::event::MouseButton::Left,
            ),
            column: 15,
            row: 1,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.tab, Tab::Changes, "clicks are ignored too");
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.should_quit, "Ctrl+C always works");
        app.should_quit = false;

        wait(&mut app);
        assert!(!app.input_blocked());
        app.on_key(press('2'));
        assert_eq!(app.tab, Tab::History, "input works again");
    }

    #[test]
    fn fetching_does_not_pause_input() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let _bare = add_bare_origin(&r);
        r.sh(&["push", "-q", "-u", "origin", "main"]);
        let mut app = App::new(r.git.clone());
        app.on_key(press('f'));
        let task = app.task.as_ref().expect("fetch started");
        assert_eq!(task.label, "Fetching all remotes…");
        assert!(!task.blocking);
        assert!(!app.input_blocked());
        let s = screen(&mut app, 120, 24);
        assert!(
            s.lines().last().unwrap().contains("you can keep browsing"),
            "{s}"
        );
        app.on_key(press('3'));
        assert_eq!(app.tab, Tab::Branches, "browsing works while fetching");
        wait(&mut app);
    }

    #[test]
    fn a_second_operation_is_refused_while_one_is_running() {
        let r = slow_switch_repo(500);
        r.sh(&["branch", "third"]);
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.exec(switch_to("other"));
        app.exec(switch_to("third"));
        assert_eq!(
            app.flash.as_ref().unwrap().text,
            "Still busy: Switching to 'other'"
        );
        wait(&mut app);
        assert_eq!(
            app.status.branch.head.as_deref(),
            Some("other"),
            "only the first one ran"
        );
    }

    #[test]
    fn a_sequence_reports_each_step() {
        let r = slow_switch_repo(600);
        r.sh(&["switch", "-q", "other"]);
        r.commit_file("a.txt", "other\n", "other change");
        r.sh(&["switch", "-q", "main"]);
        r.write("a.txt", "local edit\n");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        let stash = GitCmd::new("Stashed changes", &["stash", "push", "--include-untracked"]);
        app.exec(Action::Seq(vec![
            stash,
            GitCmd::new("Switched to 'other'", &["switch", "other"]),
        ]));

        let mut seen: Vec<String> = Vec::new();
        let start = Instant::now();
        while app.task.is_some() {
            app.tick();
            if let Some(t) = &app.task
                && seen.last() != Some(&t.label)
            {
                seen.push(t.label.clone());
            }
            assert!(start.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            seen.iter().any(|l| l == "Stashing your changes…"),
            "{seen:?}"
        );
        assert!(
            seen.iter().any(|l| l == "Switching to 'other'…"),
            "{seen:?}"
        );
        let stash_at = seen.iter().position(|l| l.starts_with("Stashing")).unwrap();
        let switch_at = seen
            .iter()
            .position(|l| l.starts_with("Switching"))
            .unwrap();
        assert!(
            stash_at < switch_at,
            "steps are reported in order: {seen:?}"
        );
        assert_eq!(app.status.branch.head.as_deref(), Some("other"));
        assert_eq!(app.stashes.len(), 1);
    }

    #[test]
    fn a_commit_is_a_task_too_and_keeps_the_message_when_a_hook_rejects_it() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let hook = r.dir.path().join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nsleep 0.3\necho 'nope' >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        r.write("a.txt", "2\n");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.on_key(press('a'));
        app.exec(Action::Commit {
            message: "careful message".into(),
            amend: false,
        });
        let task = app
            .task
            .as_ref()
            .expect("committing runs in the background");
        assert_eq!(task.label, "Committing…");
        assert!(task.hint.contains("hooks"));
        wait(&mut app);
        assert!(matches!(&app.popup, Some(Popup::Message(m)) if m.text.contains("nope")));
        assert_eq!(app.commit_draft.as_deref(), Some("careful message"));

        std::fs::remove_file(&hook).unwrap();
        app.popup = None;
        app.exec(Action::Commit {
            message: "careful message".into(),
            amend: false,
        });
        wait(&mut app);
        assert!(app.status.is_clean());
        assert_eq!(app.commit_draft, None);
        assert_eq!(
            r.git.run(["log", "-1", "--format=%s"]).unwrap().trim(),
            "careful message"
        );
    }

    #[test]
    fn conflicts_found_by_a_background_merge_open_the_conflicts_tab() {
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\nb\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("f.txt", "a\nB1\n", "feat");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nB2\n", "main");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.exec(Action::Git(GitCmd::new(
            "Merged",
            &["merge", "--no-edit", "feat"],
        )));
        assert_eq!(app.task.as_ref().unwrap().label, "Merging 'feat'…");
        wait(&mut app);
        assert_eq!(app.tab, Tab::Conflicts);
        assert_eq!(app.status.conflict_count(), 1);
        assert_eq!(app.repo_state, RepoState::Merging);
    }

    #[test]
    fn known_errors_still_offer_a_way_forward_when_the_command_ran_in_the_background() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "base\n", "init");
        r.sh(&["switch", "-q", "-c", "other"]);
        r.commit_file("a.txt", "other\n", "other change");
        r.sh(&["switch", "-q", "main"]);
        r.write("a.txt", "local edit\n");
        let mut app = App::new(r.git.clone());
        app.jobs.enabled = true;
        app.exec(switch_to("other"));
        wait(&mut app);
        assert!(
            matches!(app.popup, Some(Popup::Confirm(_))),
            "stash-and-switch offered"
        );
        app.on_key(press('y'));
        wait(&mut app);
        assert_eq!(app.status.branch.head.as_deref(), Some("other"));
        assert_eq!(app.stashes.len(), 1);
    }

    #[test]
    fn the_main_loop_wakes_up_faster_while_something_runs() {
        let r = slow_switch_repo(300);
        let mut app = App::new(r.git.clone());
        assert_eq!(app.poll_wait(), Duration::from_millis(100));
        app.jobs.enabled = true;
        app.exec(switch_to("other"));
        assert_eq!(app.poll_wait(), Duration::from_millis(40));
        wait(&mut app);
        assert_eq!(app.poll_wait(), Duration::from_millis(100));
    }
}
