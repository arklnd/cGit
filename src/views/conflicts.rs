use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph, Wrap};

use crate::action::{Action, GitCmd};
use crate::app::{App, External};
use crate::git::conflict::{ConflictDoc, Resolution, Segment, parse_conflicts};
use crate::git::{FileEntry, RepoState};
use crate::hits::{Hit, Pane};
use crate::listview::{RowList, Scroll, draw_scrollbar, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, Popup};
use crate::theme;
use crate::views::{move_sel, pane_block, title};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Focus {
    #[default]
    List,
    Doc,
}

pub struct DocState {
    pub path: String,
    pub doc: ConflictDoc,
}

#[derive(Default)]
pub struct State {
    pub selected: usize,
    pub list_scroll: Scroll,
    pub focus: Focus,
    pub doc: Option<DocState>,
    pub loaded_path: Option<String>,
    pub hunk: usize,
    pub scroll: usize,
    pub height: usize,
    /// Number of display lines of the open document, as of the last draw.
    pub doc_total: usize,
    /// Scroll the selected hunk into view on the next draw.
    pub reveal: bool,
    /// Why there is no document for the selected file.
    pub note: &'static str,
}

fn files(app: &App) -> Vec<FileEntry> {
    app.status
        .entries
        .iter()
        .filter(|e| e.is_conflict())
        .cloned()
        .collect()
}

fn selected_file(app: &App) -> Option<FileEntry> {
    files(app).into_iter().nth(app.conflicts.selected)
}

pub fn on_status_changed(app: &mut App) {
    let paths: Vec<String> = files(app).into_iter().map(|e| e.path).collect();
    let st = &mut app.conflicts;
    st.selected = st.selected.min(paths.len().saturating_sub(1));
    if let Some(p) = &st.loaded_path
        && !paths.contains(p)
    {
        st.doc = None;
        st.loaded_path = None;
    }
    if paths.is_empty() {
        st.focus = Focus::List;
    }
}

pub fn invalidate(app: &mut App) {
    app.conflicts.loaded_path = None;
}

pub fn sync(app: &mut App) {
    let Some(file) = selected_file(app) else {
        app.conflicts.doc = None;
        app.conflicts.loaded_path = None;
        return;
    };
    let st = &mut app.conflicts;
    if st.loaded_path.as_deref() != Some(file.path.as_str()) {
        st.hunk = 0;
        st.scroll = 0;
        st.reveal = false;
        st.doc = None;
        st.note = "";
        match std::fs::read(app.git.root.join(&file.path)) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => {
                    let doc = parse_conflicts(&text);
                    if doc.conflict_count() > 0 {
                        st.doc = Some(DocState {
                            path: file.path.clone(),
                            doc,
                        });
                    } else {
                        st.note = "nomarkers";
                    }
                }
                Err(_) => st.note = "binary",
            },
            Err(_) => st.note = "missing",
        }
        st.loaded_path = Some(file.path.clone());
    }
    if st.doc.is_none() && st.focus == Focus::Doc {
        st.focus = Focus::List;
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    if operation_key(app, key) {
        return true;
    }
    match app.conflicts.focus {
        Focus::List => list_key(app, key),
        Focus::Doc => doc_key(app, key),
    }
}

fn operation_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('C') => continue_op(app),
        KeyCode::Char('A') => abort_op(app),
        KeyCode::Char('S') => skip_op(app),
        _ => return false,
    }
    true
}

fn continue_op(app: &mut App) {
    let Some(cmd) = app.repo_state.command() else {
        app.flash_info("No merge, rebase, cherry-pick or revert is in progress");
        return;
    };
    if app.status.conflict_count() > 0 {
        app.flash_err("Resolve and stage every conflicted file first");
        return;
    }
    app.exec(Action::Git(GitCmd::new(
        format!("Continued the {cmd}"),
        &[cmd, "--continue"],
    )));
}

fn abort_op(app: &mut App) {
    let Some(cmd) = app.repo_state.command() else {
        app.flash_info("Nothing to abort");
        return;
    };
    app.popup = Some(Popup::Confirm(
        ConfirmPopup::new(
            format!("Abort the {cmd}"),
            format!("Abort the {cmd} and return to the state before it started?\n\nResolutions you made so far are lost."),
            Action::Git(GitCmd::new(format!("Aborted the {cmd}"), &[cmd, "--abort"])),
        )
        .danger(),
    ));
}

fn skip_op(app: &mut App) {
    match app.repo_state.command() {
        Some(cmd) if app.repo_state.can_skip() => app.exec(Action::Git(GitCmd::new(
            format!("Skipped the current step of the {cmd}"),
            &[cmd, "--skip"],
        ))),
        Some(_) => app.flash_info("A merge cannot be skipped - resolve it or abort"),
        None => app.flash_info("Nothing to skip"),
    }
}

fn list_key(app: &mut App, key: KeyEvent) -> bool {
    let len = files(app).len();
    let file = selected_file(app);
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut app.conflicts.selected, len, 1),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut app.conflicts.selected, len, -1),
        KeyCode::Char('g') | KeyCode::Home => app.conflicts.selected = 0,
        KeyCode::Char('G') | KeyCode::End => app.conflicts.selected = len.saturating_sub(1),
        KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right | KeyCode::Tab => {
            if app.conflicts.doc.is_some() {
                app.conflicts.focus = Focus::Doc;
                app.conflicts.reveal = true;
            } else if file.is_some() {
                app.flash_info(
                    "No conflict markers in this file - use O / T, or a / x for delete conflicts",
                );
            }
        }
        KeyCode::Char('O') => take_side(app, file, "ours"),
        KeyCode::Char('T') => take_side(app, file, "theirs"),
        KeyCode::Char('a') => keep_or_remove(app, file, true),
        KeyCode::Char('x') => keep_or_remove(app, file, false),
        KeyCode::Char('e') => edit(app, file),
        _ => return false,
    }
    true
}

fn take_side(app: &mut App, file: Option<FileEntry>, side: &str) {
    let Some(file) = file else { return };
    let desc = if side == "ours" {
        "your current branch"
    } else {
        "the incoming branch"
    };
    let checkout = GitCmd::new(
        format!("Took {side} for '{}'", file.path),
        &["checkout", &format!("--{side}"), "--"],
    )
    .arg(file.path.clone());
    let add = GitCmd::new(
        format!("Resolved '{}' using {side}", file.path),
        &["add", "--"],
    )
    .arg(file.path.clone());
    app.popup = Some(Popup::Confirm(ConfirmPopup::new(
        format!("Take {side}"),
        format!(
            "Replace '{}' with the version from {desc} and mark it resolved?\nManual edits to the file are lost.",
            file.path
        ),
        Action::Seq(vec![checkout, add]),
    )));
}

fn keep_or_remove(app: &mut App, file: Option<FileEntry>, keep: bool) {
    let Some(file) = file else { return };
    if app.conflicts.doc.is_some() {
        app.flash_info("Resolve the markers first (Enter), or take a whole side with O / T");
        return;
    }
    let cmd = if keep {
        GitCmd::new(format!("Kept '{}'", file.path), &["add", "--"])
    } else {
        GitCmd::new(format!("Removed '{}'", file.path), &["rm", "--"])
    }
    .arg(file.path.clone());
    app.exec(Action::Git(cmd));
}

fn edit(app: &mut App, file: Option<FileEntry>) {
    if let Some(f) = file {
        app.external = Some(External::Editor {
            path: app.git.root.join(&f.path),
            line: None,
        });
    }
}

fn doc_key(app: &mut App, key: KeyEvent) -> bool {
    let n = app
        .conflicts
        .doc
        .as_ref()
        .map(|d| d.doc.conflict_count())
        .unwrap_or(0);
    let st = &mut app.conflicts;
    match key.code {
        KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left | KeyCode::Tab | KeyCode::BackTab => {
            st.focus = Focus::List
        }
        KeyCode::Char('j') | KeyCode::Char('n') => {
            move_sel(&mut st.hunk, n, 1);
            st.reveal = true;
        }
        KeyCode::Char('k') | KeyCode::Char('N') => {
            move_sel(&mut st.hunk, n, -1);
            st.reveal = true;
        }
        KeyCode::Down => st.scroll = st.scroll.saturating_add(1),
        KeyCode::Up => st.scroll = st.scroll.saturating_sub(1),
        KeyCode::PageDown => {
            st.scroll = st.scroll.saturating_add(st.height.saturating_sub(2).max(1))
        }
        KeyCode::PageUp => st.scroll = st.scroll.saturating_sub(st.height.saturating_sub(2).max(1)),
        KeyCode::Char('o') => resolve(app, Resolution::Ours),
        KeyCode::Char('t') => resolve(app, Resolution::Theirs),
        KeyCode::Char('b') => resolve(app, Resolution::Both),
        KeyCode::Char('x') => resolve(app, Resolution::Neither),
        KeyCode::Char('u') => resolve(app, Resolution::Unresolved),
        KeyCode::Char('s') | KeyCode::Enter => save(app),
        KeyCode::Char('e') => {
            let f = selected_file(app);
            edit(app, f);
        }
        _ => return false,
    }
    true
}

fn resolve(app: &mut App, r: Resolution) {
    let st = &mut app.conflicts;
    let Some(ds) = st.doc.as_mut() else { return };
    if let Some(c) = ds.doc.conflict_mut(st.hunk) {
        c.resolution = r;
    }
    if r != Resolution::Unresolved {
        let total = ds.doc.conflict_count();
        let next = (1..=total).map(|d| (st.hunk + d) % total).find(|&i| {
            ds.doc
                .conflicts()
                .nth(i)
                .is_some_and(|c| c.resolution == Resolution::Unresolved)
        });
        match next {
            Some(i) => st.hunk = i,
            None => {
                app.flash_ok(
                    "All conflicts in this file are resolved - press s to save and stage it",
                );
            }
        }
    }
    app.conflicts.reveal = true;
}

fn save(app: &mut App) {
    let Some(ds) = &app.conflicts.doc else { return };
    let left = ds.doc.unresolved_count();
    if left > 0 {
        app.flash_err(format!(
            "{left} conflict(s) in this file are still unresolved"
        ));
        return;
    }
    let Some(text) = ds.doc.render() else { return };
    let path = ds.path.clone();
    if let Err(e) = std::fs::write(app.git.root.join(&path), text) {
        app.error_popup("Could not write the file", e);
        return;
    }
    if let Err(e) = app.git.stage(&path) {
        app.error_popup("Could not stage the file", e);
        return;
    }
    app.conflicts.doc = None;
    app.conflicts.loaded_path = None;
    app.refresh_status();
    let remaining = app.status.conflict_count();
    if remaining > 0 {
        app.flash_ok(format!("Resolved {path} - {remaining} file(s) left"));
        app.conflicts.focus = Focus::Doc;
    } else {
        app.conflicts.focus = Focus::List;
        let hint = match app.repo_state.command() {
            Some(op) => format!("All conflicts resolved - press C to continue the {op}"),
            None => "All conflicts resolved - commit the result in the Changes tab".to_string(),
        };
        app.flash_ok(hint);
    }
}

// ------------------------------------------------------------------ drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let files = files(app);
    if files.is_empty() {
        draw_empty(app, f, area);
        return;
    }
    let default = (area.width * 30 / 100).clamp(28.min(area.width), 50);
    let saved = app.settings.splits.get(Divider::Conflicts);
    let w = panes::columns(&mut app.hits, Divider::Conflicts, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);
    draw_list(app, &files, f, left);
    if let Some(file) = selected_file(app) {
        draw_doc(app, &file, f, right);
    }
}

fn op_name(state: RepoState) -> &'static str {
    state.label().unwrap_or("")
}

fn draw_empty(app: &App, f: &mut Frame, area: Rect) {
    let block = pane_block(title("Conflicts", false), false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let mut lines = vec![Line::raw(""), Line::raw("")];
    match app.repo_state.command() {
        Some(op) => {
            lines.push(Line::styled(
                format!("✔ All conflicts resolved ({})", op_name(app.repo_state)),
                Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled("C", Style::new().fg(theme::ACCENT)),
                Span::raw(format!(" continue the {op}    ")),
                Span::styled("A", Style::new().fg(theme::ACCENT)),
                Span::raw(format!(" abort the {op}")),
            ]));
        }
        None => {
            lines.push(Line::styled(
                "No conflicts",
                Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "When a merge, rebase, cherry-pick, revert or stash apply cannot finish on its own,",
                theme::muted(),
            ));
            lines.push(Line::styled(
                "the conflicted files show up here and you can resolve each hunk interactively.",
                theme::muted(),
            ));
        }
    }
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
}

fn draw_list(app: &mut App, files: &[FileEntry], f: &mut Frame, area: Rect) {
    let focused = app.conflicts.focus == Focus::List;
    let mut ttl = format!("Conflicts ({})", files.len());
    if let Some(l) = app.repo_state.label() {
        ttl.push_str(&format!(" · {l}"));
    }
    let mut block = pane_block(title(ttl, focused), focused);
    if app.repo_state != RepoState::Clean {
        block = block.title_bottom(Line::from(vec![
            Span::styled(" C", Style::new().fg(theme::ACCENT)),
            Span::styled(" continue ", theme::muted()),
            Span::styled("A", Style::new().fg(theme::ACCENT)),
            Span::styled(" abort ", theme::muted()),
            if app.repo_state.can_skip() {
                Span::styled("S skip ", theme::muted())
            } else {
                Span::raw("")
            },
        ]));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let spec = RowList {
        pane: Pane::ConflictList,
        outer: area,
        inner,
        total: files.len(),
        row_h: 2,
        selected: Some(app.conflicts.selected),
        highlight: theme::selected(),
    };
    let doc = &app.conflicts.doc;
    render_rows(
        f,
        &mut app.hits,
        &spec,
        &mut app.conflicts.list_scroll,
        |i| {
            let e = &files[i];
            let resolved = doc
                .as_ref()
                .filter(|d| d.path == e.path)
                .map(|d| {
                    format!(
                        " {}/{}",
                        d.doc.conflict_count() - d.doc.unresolved_count(),
                        d.doc.conflict_count()
                    )
                })
                .unwrap_or_default();
            let item = ListItem::new(vec![
                Line::from(vec![
                    Span::styled(" ⚠ ", Style::new().fg(theme::ERR)),
                    Span::raw(e.path.clone()),
                ]),
                Line::from(vec![
                    Span::styled(format!("     {}", e.conflict_label()), theme::muted()),
                    Span::styled(resolved, Style::new().fg(theme::OK)),
                ]),
            ]);
            (item, Some(i))
        },
    );
}

struct DLine {
    line: Line<'static>,
    bg: Option<Color>,
}

fn clean(s: &str) -> String {
    s.replace('\t', "    ")
}

/// The display lines plus the line range `(start, end)` of every conflict.
fn build_lines(doc: &ConflictDoc, selected: usize) -> (Vec<DLine>, Vec<(usize, usize)>) {
    let mut out: Vec<DLine> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut ci = 0;
    let bar = |sel: bool| {
        if sel {
            Span::styled("▌", Style::new().fg(theme::ACCENT))
        } else {
            Span::raw(" ")
        }
    };
    let n = doc.conflict_count();
    for seg in &doc.segments {
        match seg {
            Segment::Text(lines) => {
                for l in lines {
                    out.push(DLine {
                        line: Line::from(vec![Span::raw("  "), Span::raw(clean(l))]),
                        bg: None,
                    });
                }
            }
            Segment::Conflict(c) => {
                let sel = ci == selected;
                let start = out.len();
                let label = |text: String, fg: Color, bg: Color| {
                    Span::styled(
                        text,
                        Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                    )
                };
                if c.resolution == Resolution::Unresolved {
                    out.push(DLine {
                        line: Line::from(vec![
                            bar(sel),
                            Span::raw(" "),
                            label(
                                format!(" ◀ Current · {} ", c.ours_label),
                                Color::Black,
                                Color::Green,
                            ),
                            Span::styled(format!("  conflict {}/{n}", ci + 1), theme::muted()),
                        ]),
                        bg: None,
                    });
                    for l in &c.ours {
                        out.push(DLine {
                            line: Line::from(vec![
                                bar(sel),
                                Span::styled(
                                    format!(" {}", clean(l)),
                                    Style::new().fg(Color::Green),
                                ),
                            ]),
                            bg: Some(theme::OURS_BG),
                        });
                    }
                    if let Some(base) = &c.base {
                        out.push(DLine {
                            line: Line::from(vec![
                                bar(sel),
                                Span::styled(" ◇ Base", theme::muted()),
                            ]),
                            bg: None,
                        });
                        for l in base {
                            out.push(DLine {
                                line: Line::from(vec![
                                    bar(sel),
                                    Span::styled(format!(" {}", clean(l)), theme::muted()),
                                ]),
                                bg: None,
                            });
                        }
                    }
                    out.push(DLine {
                        line: Line::from(vec![
                            bar(sel),
                            Span::raw(" "),
                            label(
                                format!(" ▶ Incoming · {} ", c.theirs_label),
                                Color::Black,
                                Color::Cyan,
                            ),
                        ]),
                        bg: None,
                    });
                    for l in &c.theirs {
                        out.push(DLine {
                            line: Line::from(vec![
                                bar(sel),
                                Span::styled(
                                    format!(" {}", clean(l)),
                                    Style::new().fg(Color::Cyan),
                                ),
                            ]),
                            bg: Some(theme::THEIRS_BG),
                        });
                    }
                    out.push(DLine {
                        line: Line::from(vec![bar(sel), Span::styled(" └────", theme::muted())]),
                        bg: None,
                    });
                } else {
                    let how = match c.resolution {
                        Resolution::Ours => "current (ours)",
                        Resolution::Theirs => "incoming (theirs)",
                        Resolution::Both => "both, current first",
                        _ => "neither (lines removed)",
                    };
                    out.push(DLine {
                        line: Line::from(vec![
                            bar(sel),
                            Span::raw(" "),
                            label(
                                format!(" ✔ Resolved: {how} "),
                                Color::Black,
                                Color::LightGreen,
                            ),
                            Span::styled("  u to undo", theme::muted()),
                        ]),
                        bg: None,
                    });
                    for l in c.resolved_lines() {
                        out.push(DLine {
                            line: Line::from(vec![
                                bar(sel),
                                Span::styled(
                                    format!(" {}", clean(&l)),
                                    Style::new().fg(Color::LightGreen),
                                ),
                            ]),
                            bg: None,
                        });
                    }
                }
                ranges.push((start, out.len()));
                ci += 1;
            }
        }
    }
    (out, ranges)
}

fn draw_doc(app: &mut App, file: &FileEntry, f: &mut Frame, area: Rect) {
    let focused = app.conflicts.focus == Focus::Doc;
    let rebase = app.repo_state == RepoState::Rebasing;
    let Some(ds) = &app.conflicts.doc else {
        let block = pane_block(title(file.path.clone(), focused), focused);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let why = match (file.conflict_label(), app.conflicts.note) {
            (_, "binary") => {
                "This is a binary file, so it cannot be merged line by line.".to_string()
            }
            ("deleted by us", _) => {
                "This file was deleted on your branch (ours) but changed on the incoming branch."
                    .to_string()
            }
            ("deleted by them", _) => {
                "This file was changed on your branch (ours) but deleted on the incoming branch."
                    .to_string()
            }
            ("both deleted", _) => "Both sides deleted this file.".to_string(),
            (other, _) => {
                format!("Conflict type: {other}. No conflict markers were found in the file.")
            }
        };
        let mut lines = vec![
            Line::styled(why, Style::new().add_modifier(Modifier::BOLD)),
            Line::raw(""),
        ];
        let key = |k: &str, d: &str| {
            Line::from(vec![
                Span::styled(format!("  {k:<4}"), Style::new().fg(theme::ACCENT)),
                Span::raw(d.to_string()),
            ])
        };
        lines.push(key("O", "take the whole file from ours (current branch)"));
        lines.push(key("T", "take the whole file from theirs (incoming)"));
        lines.push(key("a", "keep the file as it is in the working tree"));
        lines.push(key("x", "delete the file (accept the deletion)"));
        lines.push(key("e", "open it in your editor"));
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            Rect::new(
                inner.x + 2,
                inner.y + 1,
                inner.width.saturating_sub(4),
                inner.height.saturating_sub(1),
            ),
        );
        return;
    };

    let total = ds.doc.conflict_count();
    let done = total - ds.doc.unresolved_count();
    let mut ttl = format!("{} · {done}/{total} resolved", ds.path);
    if rebase {
        ttl.push_str(" · rebase: current = upstream, incoming = your commit");
    }
    let hints = Line::from(vec![
        Span::styled(" o", Style::new().fg(theme::ACCENT)),
        Span::styled(" current ", theme::muted()),
        Span::styled("t", Style::new().fg(theme::ACCENT)),
        Span::styled(" incoming ", theme::muted()),
        Span::styled("b", Style::new().fg(theme::ACCENT)),
        Span::styled(" both ", theme::muted()),
        Span::styled("x", Style::new().fg(theme::ACCENT)),
        Span::styled(" neither ", theme::muted()),
        Span::styled("u", Style::new().fg(theme::ACCENT)),
        Span::styled(" undo ", theme::muted()),
        Span::styled("s", Style::new().fg(theme::ACCENT)),
        Span::styled(" save+stage ", theme::muted()),
    ]);
    let block = pane_block(title(ttl, focused), focused).title_bottom(hints);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let (lines, ranges) = build_lines(&ds.doc, app.conflicts.hunk);
    let st = &mut app.conflicts;
    st.height = inner.height as usize;
    st.doc_total = lines.len();
    if st.reveal {
        if let Some(&(s, end)) = ranges.get(st.hunk)
            && (s < st.scroll || end > st.scroll + st.height)
        {
            st.scroll = s.saturating_sub(2);
        }
        st.reveal = false;
    }
    st.scroll = st.scroll.min(lines.len().saturating_sub(st.height.max(1)));

    // clicking a conflict selects it
    let hits = &mut app.hits;
    hits.add(area, Hit::Area(Pane::ConflictDoc));
    let (top, bottom) = (st.scroll, st.scroll + st.height);
    for (c, &(s, e)) in ranges.iter().enumerate() {
        let (s, e) = (s.max(top), e.min(bottom));
        if s < e {
            let rect = Rect::new(
                inner.x,
                inner.y + (s - top) as u16,
                inner.width,
                (e - s) as u16,
            );
            hits.add(rect, Hit::Row(Pane::ConflictDoc, c));
        }
    }

    let visible: Vec<Line> = lines
        .into_iter()
        .skip(st.scroll)
        .take(st.height)
        .map(|d| match d.bg {
            Some(bg) => d.line.style(Style::new().bg(bg)),
            None => d.line,
        })
        .collect();
    f.render_widget(Paragraph::new(visible), inner);
    draw_scrollbar(
        f,
        hits,
        Pane::ConflictDoc,
        area,
        st.doc_total,
        st.height,
        st.scroll,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Tab;
    use crate::git::testutil::TestRepo;

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn conflicted() -> (TestRepo, App) {
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\nb\nc\nd\ne\nf\ng\nh\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("f.txt", "a\nB-feat\nc\nd\ne\nf\ng\nH-feat\n", "feat");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nB-main\nc\nd\ne\nf\ng\nH-main\n", "main");
        let out = r
            .git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        assert!(!out.success);
        let app = App::new(r.git.clone());
        (r, app)
    }

    #[test]
    fn starts_on_conflicts_tab_with_document() {
        let (_r, app) = conflicted();
        assert_eq!(app.tab, Tab::Conflicts);
        assert_eq!(app.repo_state, RepoState::Merging);
        let ds = app.conflicts.doc.as_ref().unwrap();
        assert_eq!(ds.doc.conflict_count(), 2);
    }

    #[test]
    fn resolve_save_and_continue_merge() {
        let (r, mut app) = conflicted();
        app.on_key(press('l')); // focus doc
        assert_eq!(app.conflicts.focus, Focus::Doc);
        app.on_key(press('o')); // first hunk: ours, auto-advances
        assert_eq!(app.conflicts.hunk, 1);
        app.on_key(press('s')); // still one unresolved
        assert!(app.status.conflict_count() == 1);
        app.on_key(press('t')); // second: theirs
        app.on_key(press('s')); // save + stage
        assert_eq!(app.status.conflict_count(), 0);
        let content = std::fs::read_to_string(r.dir.path().join("f.txt")).unwrap();
        assert_eq!(content, "a\nB-main\nc\nd\ne\nf\ng\nH-feat\n");

        app.on_key(press('C')); // continue the merge
        assert_eq!(app.repo_state, RepoState::Clean);
        let parents = r.git.run(["log", "-1", "--format=%p"]).unwrap();
        assert_eq!(
            parents.split_whitespace().count(),
            2,
            "merge commit has two parents"
        );
    }

    #[test]
    fn abort_restores_clean_state() {
        let (_r, mut app) = conflicted();
        app.on_key(press('A'));
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        app.on_key(press('y'));
        assert_eq!(app.repo_state, RepoState::Clean);
        assert_eq!(app.status.conflict_count(), 0);
    }

    #[test]
    fn take_whole_side() {
        let (r, mut app) = conflicted();
        app.on_key(press('O'));
        app.on_key(press('y'));
        assert_eq!(app.status.conflict_count(), 0);
        let content = std::fs::read_to_string(r.dir.path().join("f.txt")).unwrap();
        assert!(content.contains("B-main") && content.contains("H-main"));
    }

    #[test]
    fn modify_delete_conflict_can_keep_or_remove() {
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.sh(&["rm", "-q", "f.txt"]);
        r.sh(&["commit", "-q", "-m", "delete"]);
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nmore\n", "modify");
        let out = r
            .git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        assert!(!out.success);
        let mut app = App::new(r.git.clone());
        assert_eq!(app.status.conflict_count(), 1);
        assert!(app.conflicts.doc.is_none());
        app.on_key(press('x'));
        assert_eq!(app.status.conflict_count(), 0);
        assert!(!r.dir.path().join("f.txt").exists());
    }
}
