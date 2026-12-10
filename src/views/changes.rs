use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

use crate::action::{Action, GitCmd};
use crate::app::{App, External, Tab};
use crate::diffview::{self, DiffView};
use crate::popup::{ConfirmPopup, InputPopup, Popup};
use crate::theme;
use crate::util::{shorten_left, width};
use crate::views::{move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Conflicts,
    Staged,
    Unstaged,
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
    pub list: ListState,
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
            let r = app.git.stage_all();
            after_change(app, r, "Staged everything");
        }
        KeyCode::Char('u') => {
            let r = app.git.unstage_all(app.status.branch.oid.is_some());
            after_change(app, r, "Unstaged everything");
        }
        KeyCode::Char('c') => app.open_commit(false),
        KeyCode::Char('A') => app.open_commit(true),
        KeyCode::Char('d') => discard_selected(app),
        KeyCode::Char('D') => discard_all(app),
        KeyCode::Char('s') => stash_popup(app),
        KeyCode::Char('e') => {
            if let Some(it) = selected(app) {
                app.external = Some(External::Editor(app.git.root.join(&it.path)));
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
        _ => return false,
    }
    true
}

fn after_change(app: &mut App, res: anyhow::Result<()>, ok_msg: &str) {
    match res {
        Ok(()) => {
            app.refresh_status();
            app.flash_ok(ok_msg);
        }
        Err(e) => app.error_popup("Git error", e),
    }
}

fn toggle_stage(app: &mut App) {
    let Some(item) = selected(app) else { return };
    let has_head = app.status.branch.oid.is_some();
    let res = match item.section {
        Section::Unstaged => app.git.stage(&item.path),
        Section::Staged => {
            let mut r = app.git.unstage(&item.path, has_head);
            if let (Ok(()), Some(o)) = (&r, &item.orig) {
                r = app.git.unstage(o, has_head);
            }
            r
        }
        Section::Conflicts => {
            app.set_tab(Tab::Conflicts);
            return;
        }
    };
    match res {
        Ok(()) => {
            app.refresh_status();
        }
        Err(e) => app.error_popup("Git error", e),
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
    let left_w = (area.width * 36 / 100).clamp(30.min(area.width), 64);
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

    let count = |s: Section| st.items.iter().filter(|i| i.section == s).count();
    let mut rows: Vec<ListItem> = Vec::new();
    let mut sel_row = None;
    let mut prev: Option<Section> = None;
    for (i, it) in st.items.iter().enumerate() {
        if prev != Some(it.section) {
            prev = Some(it.section);
            let color = match it.section {
                Section::Conflicts => theme::ERR,
                Section::Staged => theme::OK,
                Section::Unstaged => theme::WARN,
            };
            rows.push(ListItem::new(Line::from(vec![Span::styled(
                format!("▾ {} ({})", it.section.label(), count(it.section)),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            )])));
        }
        if i == st.selected {
            sel_row = Some(rows.len());
        }
        rows.push(ListItem::new(item_line(it, inner.width as usize)));
    }
    st.list.select(sel_row);
    f.render_stateful_widget(
        List::new(rows).highlight_style(theme::selected()),
        inner,
        &mut st.list,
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
    diffview::render(f, area, &mut st.diff, ttl, focused, opts);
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
}
