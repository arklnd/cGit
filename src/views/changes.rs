use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};

use crate::action::{Action, GitCmd};
use crate::app::{App, External, Tab};
use crate::diffview::{self, DiffSlot, DiffView};
use crate::hits::Pane;
use crate::listview::{RowList, Scroll, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, InputPopup, Popup};
use crate::theme;
use crate::util::{shorten_left, width};
use crate::views::{move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Conflicts = 0,
    Staged = 1,
    Unstaged = 2,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::Conflicts => "Merge conflicts",
            Section::Staged => "Staged changes",
            Section::Unstaged => "Changes",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub orig: Option<String>,
    pub section: Section,
    pub code: char,
    pub note: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    List,
    Diff,
}

#[derive(Default)]
pub struct State {
    pub items: Vec<Item>,
    pub selected: usize,
    pub scroll: Scroll,
    pub diff: DiffView,
    pub focus: Focus,
    pub loaded: Option<(String, Section)>,
    pub loaded_gen: u64,
    /// Raw text of the diff currently shown, to detect changes while polling.
    pub raw: String,
}

pub fn rebuild(app: &mut App) {
    let prev = app
        .changes
        .items
        .get(app.changes.selected)
        .map(|i| (i.path.clone(), i.section));
    let mut items = Vec::new();
    for e in app.status.entries.iter().filter(|e| e.is_conflict()) {
        items.push(Item {
            path: e.path.clone(),
            orig: None,
            section: Section::Conflicts,
            code: 'U',
            note: e.conflict_label(),
        });
    }
    for e in app.status.entries.iter().filter(|e| e.has_staged()) {
        items.push(Item {
            path: e.path.clone(),
            orig: e.orig_path.clone(),
            section: Section::Staged,
            code: e.index,
            note: "",
        });
    }
    for e in app.status.entries.iter().filter(|e| e.has_unstaged()) {
        items.push(Item {
            path: e.path.clone(),
            orig: None,
            section: Section::Unstaged,
            code: if e.is_untracked() { '?' } else { e.worktree },
            note: "",
        });
    }
    let st = &mut app.changes;
    if let Some((p, s)) = prev
        && let Some(i) = items.iter().position(|it| it.path == p && it.section == s)
    {
        st.selected = i;
    }
    st.selected = st.selected.min(items.len().saturating_sub(1));
    if items.is_empty() {
        st.focus = Focus::List;
    }
    st.items = items;
}

pub fn sync(app: &mut App) {
    load(app, false);
}

/// Re-read the selected file's diff (content can change without the status changing).
pub fn poll(app: &mut App) {
    load(app, true);
}

fn load(app: &mut App, force: bool) {
    let st = &mut app.changes;
    let Some(item) = st.items.get(st.selected).cloned() else {
        st.diff.set_message("✔ Working tree clean");
        st.loaded = None;
        st.raw.clear();
        return;
    };
    let key = (item.path.clone(), item.section);
    let same_key = st.loaded.as_ref() == Some(&key);
    if !force && same_key && st.loaded_gen == app.status_gen {
        return;
    }
    let text = match item.section {
        Section::Staged => app
            .git
            .diff_worktree(&item.path, item.orig.as_deref(), true),
        Section::Unstaged if item.code == '?' => app.git.diff_untracked(&item.path),
        Section::Unstaged => app.git.diff_worktree(&item.path, None, false),
        Section::Conflicts => app.git.diff_conflicted(&item.path),
    };
    let raw = match &text {
        Ok(t) => t.clone(),
        Err(e) => format!("error: {e}"),
    };
    st.loaded_gen = app.status_gen;
    if same_key && raw == st.raw {
        return;
    }
    match text {
        Ok(t) if t.trim().is_empty() => st
            .diff
            .set_message("No textual changes (empty file, mode change or binary)"),
        Ok(t) => st.diff.set_text(&t, same_key),
        Err(e) => st.diff.set_message(e.to_string()),
    }
    st.raw = raw;
    st.loaded = Some(key);
}

fn selected(app: &App) -> Option<Item> {
    app.changes.items.get(app.changes.selected).cloned()
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    match app.changes.focus {
        Focus::List => list_key(app, key),
        Focus::Diff => diff_key(app, key),
    }
}

fn scroll_diff_key(diff: &mut DiffView, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::PageDown => diff.page(1),
        KeyCode::PageUp => diff.page(-1),
        KeyCode::Char('d') if ctrl => diff.half_page(1),
        KeyCode::Char('u') if ctrl => diff.half_page(-1),
        _ => return false,
    }
    true
}

fn list_key(app: &mut App, key: KeyEvent) -> bool {
    if scroll_diff_key(&mut app.changes.diff, key) {
        return true;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let len = app.changes.items.len();
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut app.changes.selected, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut app.changes.selected, len, -1),
        KeyCode::Char('g') | KeyCode::Home => app.changes.selected = 0,
        KeyCode::Char('G') | KeyCode::End => app.changes.selected = len.saturating_sub(1),
        KeyCode::Char(' ') => toggle_stage(app),
        KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right | KeyCode::Tab => {
            if len > 0 {
                app.changes.focus = Focus::Diff;
            }
        }
        KeyCode::Char('a') => {
            stage_all(app);
        }
        KeyCode::Char('u') => {
            unstage_all(app);
        }
        KeyCode::Char('c') => app.open_commit(false),
        KeyCode::Char('A') => app.open_commit(true),
        KeyCode::Char('d') => discard_selected(app),
        KeyCode::Char('D') => discard_all(app),
        KeyCode::Char('s') => stash_popup(app),
        KeyCode::Char('e') => {
            if let Some(it) = selected(app) {
                app.external = Some(External::Editor {
                    path: app.git.root.join(&it.path),
                    line: None,
                });
            }
        }
        _ => return false,
    }
    true
}

fn diff_key(app: &mut App, key: KeyEvent) -> bool {
    if scroll_diff_key(&mut app.changes.diff, key) {
        return true;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let diff = &mut app.changes.diff;
    match key.code {
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::Tab | KeyCode::BackTab => {
            app.changes.focus = Focus::List
        }
        KeyCode::Char('j') | KeyCode::Down => diff.scroll_by(1),
        KeyCode::Char('k') | KeyCode::Up => diff.scroll_by(-1),
        KeyCode::Char('g') | KeyCode::Home => diff.top(),
        KeyCode::Char('G') | KeyCode::End => diff.bottom(),
        KeyCode::Left => diff.hscroll_by(-4),
        KeyCode::Right => diff.hscroll_by(4),
        KeyCode::Char('n') => diff.next_hunk(),
        KeyCode::Char('N') => diff.prev_hunk(),
        KeyCode::Char(' ') => hunk_action(app, false),
        KeyCode::Char('d') => hunk_action(app, true),
        KeyCode::Char('a') => stage_whole_file(app),
        KeyCode::Char('u') => unstage_whole_file(app),
        KeyCode::Char('e') => edit_hunk(app),
        _ => return false,
    }
    true
}

/// `e` while looking at a diff: open the file in the editor at the selected hunk.
fn edit_hunk(app: &mut App) {
    let Some(item) = selected(app) else { return };
    let line = app.changes.diff.edit_target().map(|t| t.line);
    app.edit_file(&item.path, line);
}

fn plural(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

/// "Staged 3 files", plus a note when conflicted files were deliberately left alone.
fn summary(verb: &str, n: usize, conflicts: usize) -> String {
    let mut msg = format!("{verb} {}", plural(n));
    if conflicts > 0 {
        msg.push_str(&format!(
            " · {} left alone (resolve in the Conflicts tab)",
            if conflicts == 1 {
                "1 conflicted file".to_string()
            } else {
                format!("{conflicts} conflicted files")
            }
        ));
    }
    msg
}

/// Stage every file with unstaged changes, including untracked ones. Conflicted files are
/// skipped: they must be resolved first, staging them would hide their conflict markers.
/// Returns true when something was staged.
pub fn stage_all(app: &mut App) -> bool {
    let conflicts = app.status.conflict_count();
    let paths: Vec<String> = app
        .status
        .entries
        .iter()
        .filter(|e| e.has_unstaged())
        .map(|e| e.path.clone())
        .collect();
    if paths.is_empty() {
        let msg = if conflicts > 0 {
            "Nothing to stage except conflicted files - resolve those in the Conflicts tab"
        } else {
            "Nothing to stage"
        };
        app.flash_info(msg);
        return false;
    }
    match app.git.stage_paths(&paths) {
        Ok(()) => {
            app.refresh_status();
            app.flash_ok(summary("Staged", paths.len(), conflicts));
            true
        }
        Err(e) => {
            app.error_popup("Could not stage the files", e);
            false
        }
    }
}

/// Unstage everything that is staged, leaving the work tree (and any merge state) alone.
pub fn unstage_all(app: &mut App) -> bool {
    let conflicts = app.status.conflict_count();
    let staged: Vec<_> = app
        .status
        .entries
        .iter()
        .filter(|e| e.has_staged())
        .collect();
    if staged.is_empty() {
        app.flash_info("Nothing is staged");
        return false;
    }
    let count = staged.len();
    // a staged rename is a deletion of the old path plus an addition of the new one
    let paths: Vec<String> = staged
        .iter()
        .flat_map(|e| std::iter::once(e.path.clone()).chain(e.orig_path.clone()))
        .collect();
    match app
        .git
        .unstage_paths(&paths, app.status.branch.oid.is_some())
    {
        Ok(()) => {
            app.refresh_status();
            app.flash_ok(summary("Unstaged", count, conflicts));
            true
        }
        Err(e) => {
            app.error_popup("Could not unstage the files", e);
            false
        }
    }
}

fn stage_item(app: &mut App, item: &Item) {
    match app.git.stage_paths(std::slice::from_ref(&item.path)) {
        Ok(()) => {
            app.refresh_status();
        }
        Err(e) => app.error_popup("Git error", e),
    }
}

fn unstage_item(app: &mut App, item: &Item) {
    let paths: Vec<String> = std::iter::once(item.path.clone())
        .chain(item.orig.clone())
        .collect();
    match app
        .git
        .unstage_paths(&paths, app.status.branch.oid.is_some())
    {
        Ok(()) => {
            app.refresh_status();
        }
        Err(e) => app.error_popup("Git error", e),
    }
}

fn toggle_stage(app: &mut App) {
    let Some(item) = selected(app) else { return };
    match item.section {
        Section::Unstaged => stage_item(app, &item),
        Section::Staged => unstage_item(app, &item),
        Section::Conflicts => app.set_tab(Tab::Conflicts),
    }
}

/// `a` while looking at a diff: stage all remaining hunks of this file.
fn stage_whole_file(app: &mut App) {
    let Some(item) = selected(app) else { return };
    match item.section {
        Section::Unstaged => {
            stage_item(app, &item);
            app.flash_ok(format!("Staged all of {}", item.path));
        }
        Section::Staged => app.flash_info("Already staged - press u to unstage all of it"),
        Section::Conflicts => app.flash_err("Resolve conflicts in the Conflicts tab first"),
    }
}

/// `u` while looking at a diff: unstage every staged hunk of this file.
fn unstage_whole_file(app: &mut App) {
    let Some(item) = selected(app) else { return };
    match item.section {
        Section::Staged => {
            unstage_item(app, &item);
            app.flash_ok(format!("Unstaged all of {}", item.path));
        }
        Section::Unstaged => app.flash_info("Not staged - press a to stage all of it"),
        Section::Conflicts => app.flash_err("Resolve conflicts in the Conflicts tab first"),
    }
}

fn discard_selected(app: &mut App) {
    let Some(item) = selected(app) else { return };
    let (msg, cmd) = match (item.section, item.code) {
        (Section::Conflicts, _) => {
            app.flash_err("Use the Conflicts tab to resolve this file");
            return;
        }
        (Section::Staged, 'R') | (Section::Staged, 'C') => {
            app.flash_err("Unstage the rename first (Space), then discard the file");
            return;
        }
        (Section::Staged, 'A') => (
            format!(
                "Delete the newly added file '{}'?\nIt is removed from the index and the disk.",
                item.path
            ),
            GitCmd::new(format!("Removed '{}'", item.path), &["rm", "-f", "--"])
                .arg(item.path.clone()),
        ),
        (Section::Staged, _) => (
            format!(
                "Discard ALL changes (staged and unstaged) to '{}'?\nThis cannot be undone.",
                item.path
            ),
            GitCmd::new(
                format!("Discarded changes to '{}'", item.path),
                &["restore", "--source=HEAD", "--staged", "--worktree", "--"],
            )
            .arg(item.path.clone()),
        ),
        (Section::Unstaged, '?') => (
            format!(
                "Delete the untracked file '{}'?\nThis cannot be undone.",
                item.path
            ),
            GitCmd::new(format!("Deleted '{}'", item.path), &["clean", "-f", "--"])
                .arg(item.path.clone()),
        ),
        (Section::Unstaged, _) => (
            format!(
                "Discard unstaged changes to '{}'?\nThis cannot be undone.",
                item.path
            ),
            GitCmd::new(
                format!("Discarded changes to '{}'", item.path),
                &["restore", "--"],
            )
            .arg(item.path.clone()),
        ),
    };
    app.popup = Some(Popup::Confirm(
        ConfirmPopup::new("Discard changes", msg, Action::Git(cmd)).danger(),
    ));
}

fn discard_all(app: &mut App) {
    if app.status.is_clean() {
        app.flash_info("Nothing to discard");
        return;
    }
    if app.repo_state != crate::git::RepoState::Clean || app.status.conflict_count() > 0 {
        app.flash_err("Resolve or abort the current merge/rebase first (Conflicts tab)");
        return;
    }
    let mut cmds = Vec::new();
    if app.status.branch.oid.is_some() {
        cmds.push(GitCmd::new(
            "Discarded tracked changes",
            &["reset", "--hard"],
        ));
    }
    cmds.push(GitCmd::new("Discarded all changes", &["clean", "-fd"]));
    app.popup = Some(Popup::Confirm(
        ConfirmPopup::new(
            "Discard everything",
            "Discard ALL uncommitted changes (staged and unstaged) and delete every untracked file?\n\nThis cannot be undone.",
            Action::Seq(cmds),
        )
        .danger(),
    ));
}

fn stash_popup(app: &mut App) {
    if app.status.is_clean() {
        app.flash_info("Nothing to stash");
        return;
    }
    app.popup = Some(Popup::Input(
        InputPopup::new(
            "Stash changes",
            "Optional message (untracked files are included)",
            "",
            |msg| {
                let mut cmd =
                    GitCmd::new("Stashed changes", &["stash", "push", "--include-untracked"]);
                if !msg.is_empty() {
                    cmd = cmd.arg("-m").arg(msg);
                }
                Action::Git(cmd)
            },
        )
        .allow_empty(),
    ));
}

fn hunk_action(app: &mut App, discard: bool) {
    if app.settings.ignore_whitespace {
        app.flash_err("Turn off 'Ignore whitespace' in Settings to stage or discard single hunks");
        return;
    }
    if app.changes.diff.diff.truncated {
        app.flash_err("This diff was cut off at 40,000 lines, so hunks cannot be staged safely");
        return;
    }
    let Some(item) = selected(app) else { return };
    let Some(patch) = app.changes.diff.selected_patch() else {
        app.flash_info("No hunk selected");
        return;
    };
    match (item.section, item.code, discard) {
        (Section::Conflicts, _, _) => app.flash_err("Resolve conflicts in the Conflicts tab"),
        (Section::Unstaged, '?', _) => {
            app.flash_err("Untracked files can only be staged as a whole (go back and press Space)")
        }
        (Section::Unstaged, _, false) => app.exec(Action::ApplyPatch {
            label: "Staged hunk".into(),
            patch,
            cached: true,
            reverse: false,
        }),
        (Section::Staged, _, false) => app.exec(Action::ApplyPatch {
            label: "Unstaged hunk".into(),
            patch,
            cached: true,
            reverse: true,
        }),
        (Section::Unstaged, _, true) => {
            app.popup = Some(Popup::Confirm(
                ConfirmPopup::new(
                    "Discard hunk",
                    "Discard this hunk from the working tree?\nThis cannot be undone.",
                    Action::ApplyPatch {
                        label: "Discarded hunk".into(),
                        patch,
                        cached: false,
                        reverse: true,
                    },
                )
                .danger(),
            ));
        }
        (Section::Staged, _, true) => {
            app.flash_err("Unstage the hunk first (Space), then discard it")
        }
    }
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = (area.width * 36 / 100).clamp(30.min(area.width), 64);
    let saved = app.settings.splits.get(Divider::Changes);
    let left_w = panes::columns(&mut app.hits, Divider::Changes, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(left_w), Constraint::Min(10)]).areas(area);
    draw_list(app, f, left);
    draw_diff(app, f, right);
}

fn status_span(code: char) -> Span<'static> {
    Span::styled(
        code.to_string(),
        Style::new()
            .fg(theme::status_color(code))
            .add_modifier(Modifier::BOLD),
    )
}

fn draw_list(app: &mut App, f: &mut Frame, area: Rect) {
    let staged = app.status.staged_count();
    let unstaged = app.status.unstaged_count();
    let st = &mut app.changes;
    let focused = st.focus == Focus::List;
    let block = pane_block(title("Changes", focused), focused).title_bottom(Line::from(vec![
        Span::styled(format!(" {staged} staged"), Style::new().fg(theme::OK)),
        Span::styled(" · ", theme::muted()),
        Span::styled(format!("{unstaged} changed "), Style::new().fg(theme::WARN)),
    ]));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if st.items.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled("✔ Working tree clean", Style::new().fg(theme::OK)),
                Line::styled("Edit some files and they appear here", theme::muted()),
            ])
            .alignment(Alignment::Center),
            inner,
        );
        return;
    }

    // header rows are display-only; `File(i)` is the i-th entry of `items`
    #[derive(Clone, Copy)]
    enum Row {
        Header(Section),
        File(usize),
    }
    let mut counts = [0usize; 3];
    let mut display: Vec<Row> = Vec::with_capacity(st.items.len() + 3);
    let mut prev: Option<Section> = None;
    for (i, it) in st.items.iter().enumerate() {
        counts[it.section as usize] += 1;
        if prev != Some(it.section) {
            prev = Some(it.section);
            display.push(Row::Header(it.section));
        }
        display.push(Row::File(i));
    }
    let selected = display
        .iter()
        .position(|r| matches!(r, Row::File(i) if *i == st.selected));
    let spec = RowList {
        pane: Pane::ChangesList,
        outer: area,
        inner,
        total: display.len(),
        row_h: 1,
        selected,
        highlight: theme::selected(),
    };
    let items = &st.items;
    render_rows(
        f,
        &mut app.hits,
        &spec,
        &mut st.scroll,
        |row| match display[row] {
            Row::Header(section) => {
                let color = match section {
                    Section::Conflicts => theme::ERR,
                    Section::Staged => theme::OK,
                    Section::Unstaged => theme::WARN,
                };
                let left = format!("▾ {} ({})", section.label(), counts[section as usize]);
                let hint = match section {
                    Section::Staged => "u unstage all",
                    Section::Unstaged => "a stage all",
                    Section::Conflicts => "",
                };
                let mut spans = vec![Span::styled(
                    left.clone(),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                )];
                let room = (inner.width as usize).saturating_sub(width(&left) + width(hint) + 1);
                if !hint.is_empty() && room >= 2 {
                    spans.push(Span::raw(" ".repeat(room)));
                    spans.push(Span::styled(hint, theme::muted()));
                }
                (ListItem::new(Line::from(spans)), None)
            }
            Row::File(i) => (
                ListItem::new(item_line(&items[i], inner.width as usize)),
                Some(i),
            ),
        },
    );
}

fn item_line(it: &Item, w: usize) -> Line<'static> {
    let note = if it.note.is_empty() {
        String::new()
    } else {
        format!(" ({})", it.note)
    };
    let shown = match &it.orig {
        Some(o) => format!("{o} → {}", it.path),
        None => it.path.clone(),
    };
    let avail = w.saturating_sub(4 + width(&note));
    let shown = shorten_left(&shown, avail);
    let (dir, name) = match shown.rfind('/') {
        Some(i) => (shown[..=i].to_string(), shown[i + 1..].to_string()),
        None => (String::new(), shown),
    };
    Line::from(vec![
        Span::raw(" "),
        status_span(it.code),
        Span::raw(" "),
        Span::styled(dir, theme::muted()),
        Span::raw(name),
        Span::styled(note, Style::new().fg(theme::ERR)),
    ])
}

fn draw_diff(app: &mut App, f: &mut Frame, area: Rect) {
    let opts = app.view_opts();
    let st = &mut app.changes;
    let focused = st.focus == Focus::Diff;
    let ttl = match st.items.get(st.selected) {
        Some(it) => {
            let side = match it.section {
                Section::Staged => "staged",
                Section::Unstaged if it.code == '?' => "untracked",
                Section::Unstaged => "unstaged",
                Section::Conflicts => "conflicted",
            };
            let (a, d) = st.diff.diff.stats();
            Line::from(vec![
                Span::styled(
                    format!(" {} ", it.path),
                    if focused {
                        Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD)
                    } else {
                        theme::bold()
                    },
                ),
                Span::styled(format!("({side}) "), theme::muted()),
                Span::styled(format!("+{a} "), Style::new().fg(theme::OK)),
                Span::styled(format!("−{d} "), Style::new().fg(theme::ERR)),
            ])
        }
        None => title("Diff", focused),
    };
    let slot = DiffSlot {
        hits: &mut app.hits,
        pane: Pane::ChangesDiff,
    };
    diffview::render(f, slot, area, &mut st.diff, ttl, focused, opts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;
    use ratatui::crossterm::event::KeyEvent;

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn app_with_changes() -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file(
            "a.txt",
            "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n",
            "init",
        );
        r.write(
            "a.txt",
            "1\nTWO\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\nTWENTY\n",
        );
        r.write("new.txt", "hello\n");
        let app = App::new(r.git.clone());
        (r, app)
    }

    fn edit_request(app: &mut App) -> (std::path::PathBuf, Option<u32>) {
        match app.external.take() {
            Some(External::Editor { path, line }) => (path, line),
            _ => panic!("no editor was requested"),
        }
    }

    #[test]
    fn e_in_the_diff_opens_the_file_at_the_selected_hunk() {
        let (_r, mut app) = app_with_changes();
        app.on_key(press('l'));
        assert_eq!(app.changes.focus, Focus::Diff);
        app.on_key(press('e'));
        let (path, line) = edit_request(&mut app);
        assert_eq!(path, app.git.root.join("a.txt"));
        assert_eq!(
            line,
            Some(2),
            "the first hunk starts at the change on line 2"
        );

        app.on_key(press('n'));
        app.on_key(press('e'));
        let (_, line) = edit_request(&mut app);
        assert_eq!(line, Some(20), "the second hunk changes line 20");
    }

    #[test]
    fn e_in_the_diff_of_an_untracked_file_opens_it_at_the_top() {
        let (_r, mut app) = app_with_changes();
        app.on_key(press('j'));
        assert_eq!(app.changes.items[app.changes.selected].path, "new.txt");
        app.on_key(press('l'));
        app.on_key(press('e'));
        let (path, line) = edit_request(&mut app);
        assert_eq!(path, app.git.root.join("new.txt"));
        assert_eq!(line, Some(1));
    }

    #[test]
    fn e_in_the_diff_of_a_deleted_file_says_it_is_gone() {
        let r = TestRepo::new();
        r.commit_file("gone.txt", "x\n", "init");
        std::fs::remove_file(r.dir.path().join("gone.txt")).unwrap();
        let mut app = App::new(r.git.clone());
        app.on_key(press('l'));
        app.on_key(press('e'));
        assert!(
            app.external.is_none(),
            "the editor must not open an empty buffer"
        );
        let note = app
            .flash
            .as_ref()
            .map(|f| f.text.clone())
            .unwrap_or_default();
        assert!(
            note.contains("gone.txt") && note.contains("not in the work tree"),
            "{note}"
        );
    }

    #[test]
    fn e_in_the_file_list_still_opens_the_file_without_a_line() {
        let (_r, mut app) = app_with_changes();
        app.on_key(press('e'));
        let (path, line) = edit_request(&mut app);
        assert_eq!(path, app.git.root.join("a.txt"));
        assert_eq!(line, None);
    }

    #[test]
    fn lists_staged_and_unstaged_sections() {
        let (_r, app) = app_with_changes();
        assert_eq!(app.changes.items.len(), 2);
        assert!(
            app.changes
                .items
                .iter()
                .all(|i| i.section == Section::Unstaged)
        );
        assert_eq!(app.changes.items[0].path, "a.txt");
        assert!(!app.changes.diff.diff.is_empty());
    }

    #[test]
    fn space_stages_and_unstages() {
        let (_r, mut app) = app_with_changes();
        app.on_key(press(' '));
        assert_eq!(app.status.staged_count(), 1);
        assert!(
            app.changes
                .items
                .iter()
                .any(|i| i.section == Section::Staged && i.path == "a.txt")
        );
        // selection stays on the same list position, i.e. the next file
        app.on_key(press('k'));
        app.on_key(press('k'));
        let sel = app.changes.items[app.changes.selected].clone();
        assert_eq!(sel.section, Section::Staged);
        app.on_key(press(' '));
        assert_eq!(app.status.staged_count(), 0);
    }

    #[test]
    fn stages_a_single_hunk() {
        let (r, mut app) = app_with_changes();
        assert_eq!(app.changes.diff.diff.hunks.len(), 2);
        app.on_key(press('l')); // focus diff
        assert_eq!(app.changes.focus, Focus::Diff);
        app.on_key(press(' ')); // stage hunk 0
        let cached = r.git.run(["diff", "--cached"]).unwrap();
        assert!(cached.contains("+TWO"));
        assert!(!cached.contains("+TWENTY"));
        let unstaged = r.git.run(["diff"]).unwrap();
        assert!(unstaged.contains("+TWENTY"));
    }

    #[test]
    fn stage_all_and_commit_flow() {
        let (r, mut app) = app_with_changes();
        app.on_key(press('a'));
        assert_eq!(app.status.staged_count(), 2);
        app.exec(Action::Commit {
            message: "second".into(),
            amend: false,
        });
        assert!(app.status.is_clean());
        let log = r.git.run(["log", "--format=%s"]).unwrap();
        assert!(log.starts_with("second"));
    }

    #[test]
    fn discard_requires_confirmation() {
        let (r, mut app) = app_with_changes();
        app.on_key(press('d'));
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        app.on_key(press('y'));
        assert!(app.popup.is_none());
        let content = std::fs::read_to_string(r.dir.path().join("a.txt")).unwrap();
        assert!(content.contains("\n2\n"));
    }

    // ---- stage all / unstage all ------------------------------------------------------

    fn tap(app: &mut App, c: char) {
        app.on_key(press(c));
    }

    fn flash_text(app: &App) -> String {
        app.flash
            .as_ref()
            .map(|f| f.text.clone())
            .unwrap_or_default()
    }

    fn render(app: &mut App, w: u16, h: u16) -> String {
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

    #[test]
    fn stage_all_and_unstage_all_cover_every_kind_of_change() {
        let r = TestRepo::new();
        r.commit_file("keep.txt", "k\n", "init");
        r.commit_file("gone.txt", "g\n", "second");
        r.commit_file("old name.txt", "same content\n", "third");
        r.commit_file("edit.txt", "1\n", "fourth");
        r.write("edit.txt", "2\n"); // modified
        std::fs::remove_file(r.dir.path().join("gone.txt")).unwrap(); // deleted
        r.write("new dir/brand new.txt", "n\n"); // untracked, with spaces
        r.write("glob[1]*.txt", "star\n"); // names that look like patterns
        r.write("ünïcode.txt", "u\n");
        let mut app = App::new(r.git.clone());
        assert_eq!(app.status.unstaged_count(), 5);

        tap(&mut app, 'a');
        assert_eq!(app.status.staged_count(), 5);
        assert_eq!(app.status.unstaged_count(), 0);
        assert_eq!(flash_text(&app), "Staged 5 files");
        let staged = r.git.run(["diff", "--cached", "--name-status"]).unwrap();
        for needle in [
            "M\tedit.txt",
            "D\tgone.txt",
            "A\tnew dir/brand new.txt",
            "A\tglob[1]*.txt",
            "A\tünïcode.txt",
        ] {
            assert!(staged.contains(needle), "{needle} missing in\n{staged}");
        }

        tap(&mut app, 'u');
        assert_eq!(app.status.staged_count(), 0);
        assert_eq!(app.status.unstaged_count(), 5);
        assert_eq!(flash_text(&app), "Unstaged 5 files");
        assert!(
            r.dir.path().join("glob[1]*.txt").exists(),
            "work tree untouched"
        );
    }

    #[test]
    fn a_staged_rename_is_unstaged_completely() {
        let r = TestRepo::new();
        r.commit_file(
            "before.txt",
            "content that is long enough to be detected as a rename\n",
            "init",
        );
        r.sh(&["mv", "before.txt", "after.txt"]);
        let mut app = App::new(r.git.clone());
        assert!(app.status.entries.iter().any(|e| e.orig_path.is_some()));
        tap(&mut app, 'u');
        assert_eq!(
            r.git
                .run(["diff", "--cached", "--name-status"])
                .unwrap()
                .trim(),
            ""
        );
        assert!(r.dir.path().join("after.txt").exists());
        assert!(!r.dir.path().join("before.txt").exists());
    }

    #[test]
    fn works_before_the_first_commit() {
        let r = TestRepo::new();
        r.write("a.txt", "a\n");
        r.write("b/c.txt", "c\n");
        let mut app = App::new(r.git.clone());
        tap(&mut app, 'a');
        assert_eq!(app.status.staged_count(), 2);
        tap(&mut app, 'u');
        assert_eq!(app.status.staged_count(), 0);
        assert_eq!(app.status.unstaged_count(), 2);
    }

    #[test]
    fn nothing_to_do_says_so() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "a\n", "init");
        let mut app = App::new(r.git.clone());
        tap(&mut app, 'a');
        assert_eq!(flash_text(&app), "Nothing to stage");
        tap(&mut app, 'u');
        assert_eq!(flash_text(&app), "Nothing is staged");
    }

    /// A merge with one conflicted file, one clean change and one new file.
    fn merge_in_progress() -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\nb\nc\n", "base");
        r.commit_file("other.txt", "x\n", "other");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("f.txt", "a\nB-feat\nc\n", "feat");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nB-main\nc\n", "main");
        let out = r
            .git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        assert!(!out.success);
        r.write("other.txt", "changed\n");
        r.write("new.txt", "new\n");
        let app = App::new(r.git.clone());
        (r, app)
    }

    #[test]
    fn stage_all_leaves_conflicted_files_alone() {
        let (r, mut app) = merge_in_progress();
        app.set_tab(Tab::Changes);
        tap(&mut app, 'a');
        let msg = flash_text(&app);
        assert!(msg.starts_with("Staged 2 files"), "{msg}");
        assert!(msg.contains("1 conflicted file left alone"), "{msg}");

        let status = r.git.run(["status", "--porcelain"]).unwrap();
        assert!(status.contains("UU f.txt"), "still unmerged:\n{status}");
        assert!(status.contains("M  other.txt") && status.contains("A  new.txt"));
        assert!(
            std::fs::read_to_string(r.dir.path().join("f.txt"))
                .unwrap()
                .contains("<<<<<<<"),
            "conflict markers are still there"
        );
        assert_eq!(app.status.conflict_count(), 1);
    }

    #[test]
    fn unstage_all_keeps_the_merge_alive() {
        let (r, mut app) = merge_in_progress();
        app.set_tab(Tab::Changes);
        tap(&mut app, 'a');
        tap(&mut app, 'u');
        assert_eq!(app.status.staged_count(), 0);
        assert!(
            r.git.git_dir.join("MERGE_HEAD").exists(),
            "a plain `git reset` would have dropped this"
        );
        assert_eq!(app.repo_state, crate::git::RepoState::Merging);
        assert_eq!(app.status.conflict_count(), 1);

        // and the merge can still be finished as a real merge commit
        app.set_tab(Tab::Conflicts);
        tap(&mut app, 'l');
        tap(&mut app, 'o');
        tap(&mut app, 's');
        tap(&mut app, 'C');
        assert_eq!(
            r.git
                .run(["log", "-1", "--format=%p"])
                .unwrap()
                .split_whitespace()
                .count(),
            2
        );
    }

    #[test]
    fn stage_all_with_only_conflicts_explains_what_to_do() {
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\nb\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("f.txt", "a\nB1\n", "feat");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nB2\n", "main");
        r.git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Changes);
        tap(&mut app, 'a');
        assert!(flash_text(&app).contains("Conflicts tab"));
        assert_eq!(app.status.conflict_count(), 1);
    }

    #[test]
    fn a_thousand_files_are_staged_in_one_go() {
        let r = TestRepo::new();
        r.commit_file("seed.txt", "s\n", "init");
        for i in 0..1000 {
            r.write(&format!("many/file with spaces {i:04}.txt"), "x\n");
        }
        let mut app = App::new(r.git.clone());
        assert_eq!(app.status.unstaged_count(), 1000);
        tap(&mut app, 'a');
        assert_eq!(app.status.staged_count(), 1000);
        assert_eq!(flash_text(&app), "Staged 1000 files");
        tap(&mut app, 'u');
        assert_eq!(app.status.staged_count(), 0);
    }

    #[test]
    fn a_and_u_in_the_diff_act_on_the_whole_file() {
        let r = TestRepo::new();
        let base: Vec<String> = (1..=60).map(|i| format!("line {i}")).collect();
        r.commit_file("a.txt", &(base.join("\n") + "\n"), "init");
        let mut edited = base.clone();
        for n in [5, 30, 55] {
            edited[n - 1] = format!("CHANGED {n}");
        }
        r.write("a.txt", &(edited.join("\n") + "\n"));
        let mut app = App::new(r.git.clone());
        tap(&mut app, 'l'); // into the diff
        tap(&mut app, ' '); // stage hunk 1 only
        assert_eq!(
            r.git
                .run(["diff", "--cached"])
                .unwrap()
                .matches("CHANGED")
                .count(),
            1
        );

        // the file is now in both sections; go to its unstaged entry and take the rest
        let unstaged = app
            .changes
            .items
            .iter()
            .position(|i| i.section == Section::Unstaged)
            .unwrap();
        app.changes.selected = unstaged;
        app.sync();
        tap(&mut app, 'a');
        assert_eq!(
            r.git
                .run(["diff", "--cached"])
                .unwrap()
                .matches("CHANGED")
                .count(),
            3
        );
        assert_eq!(r.git.run(["diff"]).unwrap().trim(), "");
        assert_eq!(flash_text(&app), "Staged all of a.txt");

        // now the same file is only staged: `a` says so, `u` takes it all back
        app.sync();
        tap(&mut app, 'a');
        assert!(flash_text(&app).starts_with("Already staged"));
        tap(&mut app, 'u');
        assert_eq!(r.git.run(["diff", "--cached"]).unwrap().trim(), "");
        assert_eq!(r.git.run(["diff"]).unwrap().matches("CHANGED").count(), 3);
        assert!(flash_text(&app).starts_with("Unstaged all of"));
    }

    #[test]
    fn commit_with_nothing_staged_offers_to_stage_everything() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.write("a.txt", "2\n");
        r.write("b.txt", "b\n");
        let mut app = App::new(r.git.clone());

        tap(&mut app, 'c');
        match &app.popup {
            Some(Popup::Confirm(c)) => {
                assert!(c.title.contains("Nothing is staged"));
                assert!(c.message.contains("Stage all 2 changed files"));
            }
            _ => panic!("expected the stage-everything offer"),
        }
        // declining changes nothing
        tap(&mut app, 'n');
        assert!(app.popup.is_none());
        assert_eq!(app.status.staged_count(), 0);

        tap(&mut app, 'c');
        tap(&mut app, 'y');
        assert_eq!(app.status.staged_count(), 2, "everything was staged");
        match &app.popup {
            Some(Popup::Commit(c)) => assert_eq!(c.staged, 2),
            _ => panic!("the commit box opens right after"),
        }
        app.exec(Action::Commit {
            message: "all in one".into(),
            amend: false,
        });
        assert!(app.status.is_clean());
        assert_eq!(
            r.git.run(["log", "-1", "--format=%s"]).unwrap().trim(),
            "all in one"
        );
    }

    #[test]
    fn committing_a_clean_tree_just_says_so() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let mut app = App::new(r.git.clone());
        tap(&mut app, 'c');
        assert!(app.popup.is_none());
        assert!(flash_text(&app).contains("working tree is clean"));
    }

    #[test]
    fn section_headers_advertise_the_bulk_keys() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.write("a.txt", "2\n");
        r.write("b.txt", "b\n");
        let mut app = App::new(r.git.clone());
        let header = |screen: &str, title: &str| -> String {
            screen
                .lines()
                .find(|l| l.contains(title))
                .unwrap_or_else(|| panic!("no {title:?} header in:\n{screen}"))
                .to_string()
        };
        // only look at the list pane: the status bar below always lists the keys
        let screen = render(&mut app, 120, 20);
        let changes = header(&screen, "▾ Changes (2)");
        assert!(changes.contains("a stage all"), "{changes}");
        assert!(
            !screen.contains("▾ Staged changes"),
            "no staged section yet"
        );

        tap(&mut app, ' '); // stage one file: the staged section appears with its own hint
        let screen = render(&mut app, 120, 20);
        assert!(header(&screen, "▾ Staged changes (1)").contains("u unstage all"));
        assert!(header(&screen, "▾ Changes (1)").contains("a stage all"));
    }
}
