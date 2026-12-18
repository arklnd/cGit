use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph, Wrap};

use crate::action::{Action, GitCmd};
use crate::app::{App, Tab};
use crate::diffview;
use crate::gh::Availability;
use crate::git::BranchKind;
use crate::git::config::{ConfigScope, Identity, Remote};
use crate::git::diff::LineKind;
use crate::hits::Pane;
use crate::listview::{RowList, Scroll, render_rows};
use crate::panes::{self, Divider};
use crate::popup::{ConfirmPopup, InputPopup, Popup};
use crate::settings::Settings;
use crate::settings::{CONTEXT_CHOICES, DiffLayout, SideBySideOpts, TAB_CHOICES, Unchanged, cycle};
use crate::syntax;
use crate::theme;
use crate::update::{self, Channel, UpdateState};
use crate::util::{shorten_left, truncate, width};
use crate::views::{pane_block, title};
use crate::vsdiff;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Name,
    Email,
}

impl Field {
    fn key(self) -> &'static str {
        match self {
            Field::Name => "user.name",
            Field::Email => "user.email",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Field::Name => "The name shown on your commits",
            Field::Email => "The email shown on your commits (you@example.com)",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Row {
    Header(&'static str),
    /// "Commits are authored as ..." summary; not selectable.
    Summary,
    Identity(Field, ConfigScope),
    Layout,
    Unchanged,
    IgnoreWhitespace,
    Context,
    TabWidth,
    SyntaxTheme,
    AlignLines,
    HatchGaps,
    HighlightWords,
    Markers,
    Mouse,
    PaneSizes,
    /// Whether a newer cGit exists; Enter checks again.
    UpdateStatus,
    UpdateCheck,
    UpdateChannel,
    /// What `gh` can do here: installed, logged in, which repository.
    GithubStatus,
    GithubEnabled,
    Remote(usize),
    AddRemote,
}

impl Row {
    fn selectable(&self) -> bool {
        !matches!(self, Row::Header(_) | Row::Summary)
    }
}

#[derive(Default)]
pub struct State {
    /// Index into `rows()`.
    pub selected: usize,
    pub scroll: Scroll,
    pub identity: Identity,
    pub remotes: Vec<Remote>,
    /// Re-read git's configuration on the next `sync`.
    pub dirty: bool,
}

pub fn rows(st: &State) -> Vec<Row> {
    let mut r = vec![
        Row::Header("Git identity"),
        Row::Summary,
        Row::Identity(Field::Name, ConfigScope::Local),
        Row::Identity(Field::Email, ConfigScope::Local),
        Row::Identity(Field::Name, ConfigScope::Global),
        Row::Identity(Field::Email, ConfigScope::Global),
        Row::Header("Diff"),
        Row::Layout,
        Row::Unchanged,
        Row::IgnoreWhitespace,
        Row::Context,
        Row::TabWidth,
        Row::SyntaxTheme,
        Row::Header("Side-by-side diff"),
        Row::AlignLines,
        Row::HatchGaps,
        Row::HighlightWords,
        Row::Markers,
        Row::Header("Interface"),
        Row::Mouse,
        Row::PaneSizes,
        Row::Header("Remotes"),
    ];
    r.extend((0..st.remotes.len()).map(Row::Remote));
    r.push(Row::AddRemote);
    // last: the git settings come first, and these groups are about optional add-ons
    r.extend([
        Row::Header("Updates"),
        Row::UpdateStatus,
        Row::UpdateCheck,
        Row::UpdateChannel,
        Row::Header("GitHub"),
        Row::GithubStatus,
        Row::GithubEnabled,
    ]);
    r
}

fn selected_row(app: &App) -> Option<Row> {
    rows(&app.settings_view)
        .get(app.settings_view.selected)
        .cloned()
}

/// Rows that are toggles or choices: a single click changes them.
pub fn is_option_row(st: &State, index: usize) -> bool {
    matches!(
        rows(st).get(index),
        Some(
            Row::Layout
                | Row::Unchanged
                | Row::IgnoreWhitespace
                | Row::Context
                | Row::TabWidth
                | Row::SyntaxTheme
                | Row::AlignLines
                | Row::HatchGaps
                | Row::HighlightWords
                | Row::Markers
                | Row::Mouse
                | Row::GithubEnabled
                | Row::UpdateCheck
                | Row::UpdateChannel
        )
    )
}

pub fn invalidate(app: &mut App) {
    app.settings_view.dirty = true;
}

pub fn reload(app: &mut App) {
    app.settings_view.identity = app.git.identity();
    app.settings_view.remotes = app.git.remote_details();
    app.settings_view.dirty = false;
    normalize(app);
}

pub fn sync(app: &mut App) {
    if app.settings_view.dirty {
        reload(app);
    }
    normalize(app);
}

/// Keep the selection on a row that can actually be selected.
fn normalize(app: &mut App) {
    let rows = rows(&app.settings_view);
    let st = &mut app.settings_view;
    st.selected = st.selected.min(rows.len() - 1);
    if rows[st.selected].selectable() {
        return;
    }
    let forward = (st.selected..rows.len()).find(|&i| rows[i].selectable());
    let backward = (0..st.selected).rev().find(|&i| rows[i].selectable());
    st.selected = forward.or(backward).unwrap_or(0);
}

fn step(app: &mut App, dir: isize) {
    let rows = rows(&app.settings_view);
    let mut i = app.settings_view.selected as isize + dir;
    while i >= 0 && (i as usize) < rows.len() {
        if rows[i as usize].selectable() {
            app.settings_view.selected = i as usize;
            return;
        }
        i += dir;
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let row = selected_row(app);
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => step(app, 1),
        KeyCode::Char('k') | KeyCode::Up => step(app, -1),
        KeyCode::Char('g') | KeyCode::Home => {
            app.settings_view.selected = 0;
            normalize(app);
        }
        KeyCode::Char('G') | KeyCode::End => {
            app.settings_view.selected = usize::MAX;
            normalize(app);
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            if let Some(row) = row {
                activate(app, row);
            }
        }
        KeyCode::Char('l') | KeyCode::Right => {
            if let Some(row) = row {
                adjust(app, &row, 1);
            }
        }
        KeyCode::Char('h') | KeyCode::Left => {
            if let Some(row) = row {
                adjust(app, &row, -1);
            }
        }
        KeyCode::Char('e') => match row {
            Some(Row::Identity(f, s)) => edit_identity(app, f, s),
            Some(Row::Remote(i)) => edit_remote_url(app, i),
            Some(Row::AddRemote) => add_remote(app),
            Some(other) => adjust(app, &other, 1),
            None => {}
        },
        KeyCode::Char('a') => add_remote(app),
        KeyCode::Char('R') => {
            if let Some(Row::Remote(i)) = row {
                rename_remote(app, i);
            } else {
                app.flash_info("Select a remote to rename it");
            }
        }
        KeyCode::Char('d') | KeyCode::Char('x') | KeyCode::Delete => match row {
            Some(Row::Identity(f, s)) => unset_identity(app, f, s),
            Some(Row::Remote(i)) => remove_remote(app, i),
            _ => {}
        },
        _ => return false,
    }
    true
}

fn activate(app: &mut App, row: Row) {
    match row {
        Row::Identity(f, s) => edit_identity(app, f, s),
        Row::Remote(i) => fetch_remote(app, i),
        Row::AddRemote => add_remote(app),
        Row::GithubStatus => github_status(app),
        Row::UpdateStatus => app.check_updates(true),
        other => adjust(app, &other, 1),
    }
}

/// Enter on the GitHub status: fix what is missing, or check again.
fn github_status(app: &mut App) {
    match app.gh.avail {
        Availability::NotLoggedIn => app.login_gh(),
        Availability::Disabled => app.flash_info("Switch on GitHub integration below first"),
        Availability::Missing => {
            app.detect_gh();
            app.flash_info(
                "Install the GitHub CLI from https://cli.github.com, then press Enter again",
            );
        }
        _ => {
            app.detect_gh();
            app.flash_info("Checking GitHub…");
        }
    }
}

/// Change a display option (toggle or step through its choices).
fn adjust(app: &mut App, row: &Row, dir: isize) {
    let mut s = app.settings.clone();
    match row {
        Row::Layout => s.diff_layout = s.diff_layout.toggle(),
        Row::Unchanged => s.unchanged = s.unchanged.toggle(),
        Row::IgnoreWhitespace => s.ignore_whitespace = !s.ignore_whitespace,
        Row::Context => s.context_lines = cycle(&CONTEXT_CHOICES, s.context_lines, dir),
        Row::TabWidth => s.tab_width = cycle(&TAB_CHOICES, s.tab_width, dir),
        Row::SyntaxTheme => s.syntax_theme = syntax::cycle_theme(&s.syntax_theme, dir),
        Row::AlignLines => s.side_by_side.align = !s.side_by_side.align,
        Row::HatchGaps => s.side_by_side.hatch = !s.side_by_side.hatch,
        Row::HighlightWords => s.side_by_side.words = !s.side_by_side.words,
        Row::Markers => s.side_by_side.markers = !s.side_by_side.markers,
        Row::Mouse => s.mouse = !s.mouse,
        Row::GithubEnabled => s.github = !s.github,
        Row::UpdateCheck => s.update_check = !s.update_check,
        Row::UpdateChannel => s.update_channel = s.update_channel.toggle(),
        Row::PaneSizes => s.splits.reset_all(),
        _ => return,
    }
    app.update_settings(s);
}

// ------------------------------------------------------------- identity

fn edit_identity(app: &mut App, field: Field, scope: ConfigScope) {
    let current = app
        .settings_view
        .identity
        .value(field.key(), scope)
        .unwrap_or("")
        .to_string();
    let key = field.key();
    app.popup = Some(Popup::Input(InputPopup::new(
        format!("{key} · {}", scope.label()),
        field.hint(),
        &current,
        move |value| {
            Action::Git(
                GitCmd::new(
                    format!("Set {key} to '{value}' ({})", scope.label()),
                    &["config", scope.flag(), key],
                )
                .arg(value),
            )
        },
    )));
}

fn unset_identity(app: &mut App, field: Field, scope: ConfigScope) {
    let key = field.key();
    if app.settings_view.identity.value(key, scope).is_none() {
        app.flash_info(format!("{key} is not set for {}", scope.label()));
        return;
    }
    let msg = match scope {
        ConfigScope::Local => {
            format!("Remove {key} from this repository?\n\nGit falls back to the global value.")
        }
        ConfigScope::Global => format!(
            "Remove {key} from your global git configuration?\n\nThis affects every repository that does not set its own."
        ),
    };
    app.popup = Some(Popup::Confirm(ConfirmPopup::new(
        "Remove setting",
        msg,
        Action::Git(GitCmd::new(
            format!("Removed {key} ({})", scope.label()),
            &["config", scope.flag(), "--unset", key],
        )),
    )));
}

// -------------------------------------------------------------- remotes

fn remote_at(app: &App, i: usize) -> Option<Remote> {
    app.settings_view.remotes.get(i).cloned()
}

fn fetch_remote(app: &mut App, i: usize) {
    let Some(r) = remote_at(app, i) else { return };
    app.exec(Action::Git(
        GitCmd::new(format!("Fetched '{}'", r.name), &["fetch", "--prune"])
            .arg(r.name)
            .net(),
    ));
}

fn add_remote(app: &mut App) {
    let suggestion = if app.settings_view.remotes.iter().any(|r| r.name == "origin") {
        ""
    } else {
        "origin"
    };
    app.popup = Some(Popup::Input(InputPopup::new(
        "Add remote",
        "Name of the remote, for example origin or upstream",
        suggestion,
        |name| {
            Action::Custom(Box::new(move |app: &mut App| {
                let label_name = name.clone();
                app.popup = Some(Popup::Input(InputPopup::new(
                    format!("URL for '{name}'"),
                    "https://host/owner/repo.git, git@host:owner/repo.git or a local path",
                    "",
                    move |url| {
                        Action::Git(
                            GitCmd::new(format!("Added remote '{label_name}'"), &["remote", "add"])
                                .arg(label_name.clone())
                                .arg(url),
                        )
                    },
                )));
            }))
        },
    )));
}

fn edit_remote_url(app: &mut App, i: usize) {
    let Some(r) = remote_at(app, i) else { return };
    let hint = if r.push_url != r.fetch_url {
        "Changes the fetch URL (this remote also has a separate push URL)"
    } else {
        "Changes the fetch and push URL"
    };
    let name = r.name.clone();
    app.popup = Some(Popup::Input(InputPopup::new(
        format!("URL of '{}'", r.name),
        hint,
        &r.fetch_url,
        move |url| {
            Action::Git(
                GitCmd::new(
                    format!("Updated the URL of '{name}'"),
                    &["remote", "set-url"],
                )
                .arg(name.clone())
                .arg(url),
            )
        },
    )));
}

fn rename_remote(app: &mut App, i: usize) {
    let Some(r) = remote_at(app, i) else { return };
    let old = r.name.clone();
    app.popup = Some(Popup::Input(InputPopup::new(
        format!("Rename '{}'", r.name),
        "New name (remote branches and tracking settings are renamed too)",
        &r.name,
        move |new| {
            Action::Git(
                GitCmd::new(format!("Renamed '{old}' to '{new}'"), &["remote", "rename"])
                    .arg(old.clone())
                    .arg(new),
            )
        },
    )));
}

fn remove_remote(app: &mut App, i: usize) {
    let Some(r) = remote_at(app, i) else { return };
    app.popup = Some(Popup::Confirm(
        ConfirmPopup::new(
            "Remove remote",
            format!(
                "Remove the remote '{}' ({})?\n\nIts remote-tracking branches are deleted locally; nothing changes on the server.",
                r.name,
                truncate(&r.fetch_url, 50)
            ),
            Action::Git(
                GitCmd::new(format!("Removed remote '{}'", r.name), &["remote", "remove"]).arg(r.name),
            ),
        )
        .danger(),
    ));
}

// ------------------------------------------------------------- drawing

pub fn draw(app: &mut App, f: &mut Frame, area: Rect) {
    let default = area.width * 58 / 100;
    let saved = app.settings.splits.get(Divider::Settings);
    let w = panes::columns(&mut app.hits, Divider::Settings, area, saved, default);
    let [left, right] =
        Layout::horizontal([Constraint::Length(w), Constraint::Min(10)]).areas(area);
    draw_list(app, f, left);
    draw_details(app, f, right);
}

fn draw_list(app: &mut App, f: &mut Frame, area: Rect) {
    let block = pane_block(title("Settings", true), true);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let rows = rows(&app.settings_view);
    let name_w = app
        .settings_view
        .remotes
        .iter()
        .map(|r| width(&r.name))
        .max()
        .unwrap_or(6);
    let spec = RowList {
        pane: Pane::Settings,
        outer: area,
        inner,
        total: rows.len(),
        row_h: 1,
        selected: Some(app.settings_view.selected),
        highlight: theme::selected(),
    };
    let ctx = Ctx {
        settings: &app.settings,
        identity: &app.settings_view.identity,
        remotes: &app.settings_view.remotes,
        gh: &app.gh.avail,
        update: &app.update,
    };
    render_rows(
        f,
        &mut app.hits,
        &spec,
        &mut app.settings_view.scroll,
        |i| {
            let item = ListItem::new(row_line(&ctx, &rows[i], inner.width as usize, name_w));
            (item, rows[i].selectable().then_some(i))
        },
    );
}

fn label(text: &str, w: usize) -> Span<'static> {
    Span::styled(format!("{text:<w$}"), Style::new().fg(Color::Gray))
}

/// What a settings row needs to know to draw itself.
struct Ctx<'a> {
    settings: &'a Settings,
    identity: &'a Identity,
    remotes: &'a [Remote],
    gh: &'a Availability,
    update: &'a UpdateState,
}

/// A row that is a plain on/off switch.
fn switch_row(name: &str, on: bool) -> Line<'static> {
    Line::from(vec![
        Span::raw("   "),
        label(name, 20),
        if on {
            Span::styled(
                "[x] on",
                Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled("[ ] off", theme::muted())
        },
    ])
}

/// One choice of a row that offers a few: `(•) Stable`.
fn radio(on: bool, text: &str) -> Span<'static> {
    if on {
        Span::styled(
            format!("(•) {text}  "),
            Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(format!("( ) {text}  "), theme::muted())
    }
}

/// What the "cGit version" row says, and in which colour.
fn update_status(u: &UpdateState) -> (String, Color) {
    let current = update::current_version_str();
    if u.checking {
        ("checking…".to_string(), theme::MUTED)
    } else if let Some(r) = &u.available {
        (
            format!("{current} · ↑ {} available", r.version),
            theme::WARN,
        )
    } else if u.error.is_some() && u.releases.is_empty() {
        (
            format!("{current} · could not check (Enter to retry)"),
            theme::ERR,
        )
    } else if !u.releases.is_empty() {
        (format!("{current} · ✓ up to date"), theme::OK)
    } else {
        (
            format!("{current} · not checked yet (Enter to check)"),
            theme::MUTED,
        )
    }
}

fn row_line(ctx: &Ctx, row: &Row, w: usize, remote_name_w: usize) -> Line<'static> {
    let s = ctx.settings;
    let id = ctx.identity;
    match row {
        Row::Header(t) => Line::styled(
            format!("▾ {t}"),
            Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
        ),
        Row::Summary => match (&id.effective_name, &id.effective_email) {
            (Some((_, n)), Some((_, e))) => Line::from(vec![
                Span::styled("  Commits are authored as  ", theme::muted()),
                Span::styled(format!("{n} <{e}>"), Style::new().fg(theme::OK)),
            ]),
            (n, e) => {
                let missing = match (n.is_none(), e.is_none()) {
                    (true, true) => "name and email",
                    (true, false) => "name",
                    _ => "email",
                };
                Line::styled(
                    format!("  ⚠ No {missing} configured: commits will fail until you set it"),
                    Style::new().fg(theme::ERR).add_modifier(Modifier::BOLD),
                )
            }
        },
        Row::Identity(field, scope) => {
            let value = id.value(field.key(), *scope);
            let wins = id.effective(field.key()).is_some_and(|(sc, v)| {
                Some(v.as_str()) == value
                    && match scope {
                        ConfigScope::Local => sc == "local",
                        ConfigScope::Global => sc == "global",
                    }
            });
            let value_span = match value {
                Some(v) => Span::styled(
                    truncate(v, w.saturating_sub(34)),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                None => Span::styled("(not set)", theme::muted()),
            };
            Line::from(vec![
                Span::styled(if wins { " ● " } else { "   " }, Style::new().fg(theme::OK)),
                label(field.key(), 12),
                label(scope.label(), 17),
                value_span,
            ])
        }
        Row::Layout => {
            let radio = |on: bool, text: &str| {
                if on {
                    Span::styled(
                        format!("(•) {text}  "),
                        Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled(format!("( ) {text}  "), theme::muted())
                }
            };
            Line::from(vec![
                Span::raw("   "),
                label("Diff layout", 20),
                radio(s.diff_layout == DiffLayout::Unified, "Unified"),
                radio(s.diff_layout == DiffLayout::SideBySide, "Side-by-side"),
            ])
        }
        Row::AlignLines => switch_row("Align lines", s.side_by_side.align),
        Row::HatchGaps => switch_row("Hatched gaps", s.side_by_side.hatch),
        Row::HighlightWords => switch_row("Word highlights", s.side_by_side.words),
        Row::Markers => switch_row("+/- markers", s.side_by_side.markers),
        Row::Unchanged => {
            let radio = |on: bool, text: &str| {
                if on {
                    Span::styled(
                        format!("(•) {text}  "),
                        Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled(format!("( ) {text}  "), theme::muted())
                }
            };
            Line::from(vec![
                Span::raw("   "),
                label("Unchanged lines", 20),
                radio(s.unchanged == Unchanged::Fold, Unchanged::Fold.label()),
                radio(s.unchanged == Unchanged::Full, Unchanged::Full.label()),
            ])
        }
        Row::IgnoreWhitespace => Line::from(vec![
            Span::raw("   "),
            label("Ignore whitespace", 20),
            if s.ignore_whitespace {
                Span::styled(
                    "[x] on",
                    Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("[ ] off", theme::muted())
            },
        ]),
        Row::Context => Line::from(vec![
            Span::raw("   "),
            label("Context lines", 20),
            Span::styled(
                format!("‹ {} ›", s.context_lines),
                Style::new().add_modifier(Modifier::BOLD),
            ),
        ]),
        Row::Mouse => Line::from(vec![
            Span::raw("   "),
            label("Mouse support", 20),
            if s.mouse {
                Span::styled(
                    "[x] on",
                    Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("[ ] off", theme::muted())
            },
        ]),
        Row::GithubEnabled => switch_row("GitHub integration", s.github),
        Row::GithubStatus => {
            let (text, color) = match ctx.gh {
                Availability::Ready(i) => (
                    format!(
                        "✓ {}{}",
                        i.name_with_owner,
                        i.user
                            .as_deref()
                            .map(|u| format!(" · @{u}"))
                            .unwrap_or_default()
                    ),
                    theme::OK,
                ),
                Availability::Unknown => ("checking…".to_string(), theme::MUTED),
                Availability::Disabled => ("switched off".to_string(), theme::MUTED),
                Availability::Missing => ("gh not found".to_string(), theme::WARN),
                Availability::NotLoggedIn => {
                    ("not logged in (Enter to log in)".to_string(), theme::WARN)
                }
                Availability::NoGithubRemote => ("no GitHub remote".to_string(), theme::MUTED),
                Availability::Unreachable(_) => (
                    "cannot reach GitHub (Enter to retry)".to_string(),
                    theme::ERR,
                ),
            };
            Line::from(vec![
                Span::raw("   "),
                label("GitHub CLI", 20),
                Span::styled(
                    truncate(&text, w.saturating_sub(26)),
                    Style::new().fg(color),
                ),
            ])
        }
        Row::UpdateCheck => switch_row("Check for updates", s.update_check),
        Row::UpdateChannel => Line::from(vec![
            Span::raw("   "),
            label("Update channel", 20),
            radio(s.update_channel == Channel::Stable, Channel::Stable.label()),
            radio(
                s.update_channel == Channel::Prerelease,
                Channel::Prerelease.label(),
            ),
        ]),
        Row::UpdateStatus => {
            let (text, color) = update_status(ctx.update);
            Line::from(vec![
                Span::raw("   "),
                label("cGit version", 20),
                Span::styled(
                    truncate(&text, w.saturating_sub(26)),
                    Style::new().fg(color),
                ),
            ])
        }
        Row::TabWidth => Line::from(vec![
            Span::raw("   "),
            label("Tab width", 20),
            Span::styled(
                format!("‹ {} ›", s.tab_width),
                Style::new().add_modifier(Modifier::BOLD),
            ),
        ]),
        Row::SyntaxTheme => Line::from(vec![
            Span::raw("   "),
            label("Syntax colors", 20),
            if s.syntax_theme == syntax::OFF {
                Span::styled("‹ off ›", theme::muted())
            } else {
                Span::styled(
                    format!("‹ {} ›", s.syntax_theme),
                    Style::new().add_modifier(Modifier::BOLD),
                )
            },
        ]),
        Row::PaneSizes => Line::from(vec![
            Span::raw("   "),
            label("Pane sizes", 20),
            if s.splits.is_default() {
                Span::styled("default", theme::muted())
            } else {
                Span::styled(
                    "custom  (Enter resets them all)",
                    Style::new().fg(theme::OK).add_modifier(Modifier::BOLD),
                )
            },
        ]),
        Row::Remote(i) => {
            let Some(r) = ctx.remotes.get(*i) else {
                return Line::raw("");
            };
            let used = 5 + remote_name_w;
            let url = shorten_left(&r.fetch_url, w.saturating_sub(used + 2));
            Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    format!("{:<remote_name_w$}  ", r.name),
                    Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                ),
                Span::raw(url),
            ])
        }
        Row::AddRemote => Line::styled("   + Add a remote…", Style::new().fg(theme::OK)),
    }
}

fn kv(k: &str, v: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k:<12}"), theme::muted()),
        Span::raw(v),
    ])
}

fn keys(pairs: &[(&str, &str)]) -> Vec<Line<'static>> {
    pairs
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(format!("{k:<10}"), Style::new().fg(theme::ACCENT)),
                Span::raw(d.to_string()),
            ])
        })
        .collect()
}

/// Three removed lines facing two added ones, drawn the way a side-by-side diff with these
/// switches would draw them.
fn sbs_preview(opts: SideBySideOpts) -> Vec<Line<'static>> {
    const W: usize = 13;
    let old = ["let a = 1;", "let b = 2;", "let c = 3;"];
    let new = ["let b = 20;", "let c = 3;"];
    let block = vsdiff::diff_block(&old, &new, std::time::Duration::from_millis(50));
    let rows: Vec<(Option<usize>, Option<usize>)> = match &block {
        Some(block) if opts.align => block.rows.clone(),
        _ => (0..old.len().max(new.len()))
            .map(|k| ((k < old.len()).then_some(k), (k < new.len()).then_some(k)))
            .collect(),
    };
    let side = |text: Option<&str>, marks: &[std::ops::Range<usize>], add: bool| {
        let Some(text) = text else {
            return if opts.hatch {
                vec![Span::styled(
                    "╱".repeat(W + 2),
                    Style::new().fg(theme::HATCH),
                )]
            } else {
                vec![Span::raw(" ".repeat(W + 2))]
            };
        };
        let (fg, tint, strong) = if add {
            (Color::Green, theme::ADD_BG, theme::ADD_BG_STRONG)
        } else {
            (Color::Red, theme::DEL_BG, theme::DEL_BG_STRONG)
        };
        let base = Style::new().fg(fg).bg(tint);
        let marker = match (opts.markers, add) {
            (false, _) => " ",
            (true, false) => "-",
            (true, true) => "+",
        };
        let mut spans = vec![Span::styled(marker, base)];
        let pieces =
            diffview::mark_pieces(vec![(Style::new().fg(fg), text.to_string())], marks, strong);
        spans.extend(
            pieces
                .into_iter()
                .map(|(style, text)| Span::styled(text, Style::new().bg(tint).patch(style))),
        );
        let used = text.chars().count();
        spans.push(Span::styled(" ".repeat((W + 1).saturating_sub(used)), base));
        spans
    };
    rows.into_iter()
        .map(|(o, n)| {
            let marks = |marks: Option<&Vec<Vec<std::ops::Range<usize>>>>, i: Option<usize>| match (
                marks, i,
            ) {
                (Some(marks), Some(i)) if opts.words => marks[i].clone(),
                _ => Vec::new(),
            };
            let old_marks = marks(block.as_ref().map(|b| &b.old_marks), o);
            let new_marks = marks(block.as_ref().map(|b| &b.new_marks), n);
            let mut spans = vec![Span::raw("  ")];
            spans.extend(side(o.map(|i| old[i]), &old_marks, false));
            spans.push(Span::styled("│", theme::muted()));
            spans.extend(side(n.map(|i| new[i]), &new_marks, true));
            Line::from(spans)
        })
        .collect()
}

/// A few lines of code as they look in a diff with the chosen theme.
fn syntax_preview(setting: &str) -> Vec<Line<'static>> {
    let theme_name = syntax::resolve(setting);
    syntax::preview(theme_name.unwrap_or(syntax::DEFAULT_THEME))
        .into_iter()
        .map(|(kind, tokens)| {
            let (marker, bg, fg) = match kind {
                LineKind::Add => ('+', Some(theme::ADD_BG), Color::Green),
                LineKind::Del => ('-', Some(theme::DEL_BG), Color::Red),
                _ => (' ', None, Color::Reset),
            };
            let mut spans = vec![Span::styled(format!(" {marker} "), Style::new().fg(fg))];
            spans.extend(tokens.into_iter().map(|t| {
                let style = if theme_name.is_some() {
                    t.style
                } else {
                    Style::new().fg(fg)
                };
                Span::styled(t.text, style)
            }));
            match bg {
                Some(bg) => Line::from(spans).style(Style::new().bg(bg)),
                None => Line::from(spans),
            }
        })
        .collect()
}

fn draw_details(app: &App, f: &mut Frame, area: Rect) {
    let block = pane_block(title("About", false), false);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    let bold = |t: &str| Line::styled(t.to_string(), theme::bold());
    let Some(row) = selected_row(app) else { return };
    match row {
        Row::Identity(field, scope) => {
            let file = match scope {
                ConfigScope::Local => app.git.git_dir.join("config"),
                ConfigScope::Global => app.git.global_config_path(),
            };
            lines.push(bold(&format!("{} · {}", field.key(), scope.label())));
            lines.push(Line::raw(""));
            lines.push(Line::raw(match scope {
                ConfigScope::Local => {
                    "Used only in this repository and wins over the global value."
                }
                ConfigScope::Global => "Used by every repository that does not set its own value.",
            }));
            lines.push(Line::raw(""));
            lines.push(kv("Stored in", file.display().to_string()));
            if let Some((sc, v)) = app.settings_view.identity.effective(field.key()) {
                lines.push(kv("In effect", format!("{v}  (from {sc})")));
            }
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "edit"), ("x", "remove from this scope")]));
        }
        Row::Layout => {
            lines.push(bold("Diff layout"));
            lines.push(Line::styled(
                "Global: applies to every diff in every tab.",
                Style::new().fg(theme::ACCENT),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Unified shows removed and added lines one after another.",
            ));
            lines.push(Line::raw(
                "Side-by-side puts the old version on the left and the new one on the right.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled("Unified", theme::muted()));
            lines.push(Line::styled("  -let x = 1;", Style::new().fg(Color::Red)));
            lines.push(Line::styled("  +let x = 2;", Style::new().fg(Color::Green)));
            lines.push(Line::styled("Side-by-side", theme::muted()));
            lines.push(Line::from(vec![
                Span::styled("  let x = 1;  ", Style::new().fg(Color::Red)),
                Span::styled("│ ", theme::muted()),
                Span::styled("let x = 2;", Style::new().fg(Color::Green)),
            ]));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Narrow panes (under 70 columns) and conflicted files always use unified.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[
                ("Enter h l", "switch"),
                ("w", "switch from any tab"),
                ("click", "the chip in any diff header"),
            ]));
        }
        Row::AlignLines | Row::HatchGaps | Row::HighlightWords | Row::Markers => {
            let (name, what) = match row {
                Row::AlignLines => (
                    "Align lines",
                    "Lines are laid out the way VS Code does it: lines that say the same (ignoring indentation) share a row, so a re-indented block, or lines added or removed inside it, do not push the two sides apart. Off: removed and added lines face each other in the order they come.",
                ),
                Row::HatchGaps => (
                    "Hatched gaps",
                    "A side that has no line on a row shows hatching instead of blank space, so a missing line cannot be mistaken for an empty one.",
                ),
                Row::HighlightWords => (
                    "Word highlights",
                    "The characters that changed get a stronger background, worked out the way VS Code does it: a changed letter marks its whole word, and words that only moved or were re-indented are not marked. Lines that were only added or only removed are tinted as a whole.",
                ),
                _ => (
                    "+/- markers",
                    "Show - and + between the line number and the code, as VS Code does. Off: the column and the colour already say which side a line is on.",
                ),
            };
            lines.push(bold(name));
            lines.push(Line::styled(
                "Global: applies to every side-by-side diff in every tab.",
                Style::new().fg(theme::ACCENT),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::raw(what));
            lines.push(Line::raw(""));
            lines.push(Line::styled("With your current choices", theme::muted()));
            lines.extend(sbs_preview(app.settings.side_by_side));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Each of the four is independent: turn on any of them. All on is the way VS Code shows a diff. They only apply while a diff is shown side by side; unified diffs look the same either way.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[
                ("Enter h l", "switch"),
                ("w", "unified / side-by-side from any tab"),
            ]));
        }
        Row::Unchanged => {
            lines.push(bold("Unchanged lines"));
            lines.push(Line::styled(
                "Global: applies to every diff in every tab.",
                Style::new().fg(theme::ACCENT),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Fold shows the changes with a few lines of context. Everything else is folded away, and a marker tells you how many lines were left out.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Show all displays the whole file with the changes marked. n / N still jump between changes, and hunk staging keeps working.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "The context setting below decides how much surrounds each change in both modes. Very large files are cut off at 40,000 lines.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[
                ("Enter h l", "switch"),
                ("z", "switch from any tab"),
                ("click", "the chip in any diff header"),
            ]));
        }
        Row::IgnoreWhitespace => {
            lines.push(bold("Ignore whitespace"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Hides changes that only touch whitespace (git diff -w).",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "While this is on, staging or discarding single hunks is disabled because the hunks no longer match the file exactly.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "toggle")]));
        }
        Row::Context => {
            lines.push(bold("Context lines"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Unchanged lines shown around every change (git diff -U<n>).",
            ));
            lines.push(Line::raw(""));
            lines.push(kv(
                "Choices",
                CONTEXT_CHOICES.map(|c| c.to_string()).join("  "),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter l", "next"), ("h", "previous")]));
        }
        Row::Mouse => {
            lines.push(bold("Mouse support"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Click to select, double-click to open, scroll with the wheel and drag the scrollbars.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "While the mouse is captured your terminal cannot select text by itself. Hold Shift (Option on macOS) while dragging to select, or turn this off.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "toggle")]));
        }
        Row::TabWidth => {
            lines.push(bold("Tab width"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "How many columns a tab character takes in diffs.",
            ));
            lines.push(Line::raw(""));
            lines.push(kv("Choices", TAB_CHOICES.map(|c| c.to_string()).join("  ")));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter l", "next"), ("h", "previous")]));
        }
        Row::SyntaxTheme => {
            let setting = app.settings.syntax_theme.as_str();
            lines.push(bold("Syntax colors"));
            lines.push(Line::styled(
                "Global: applies to every diff in every tab.",
                Style::new().fg(theme::ACCENT),
            ));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Colours code in diffs by language, using the same grammars as bat. The language comes from the file name; unknown files stay plain.",
            ));
            lines.push(Line::raw(""));
            lines.push(kv(
                "Theme",
                if setting == syntax::OFF {
                    "off".to_string()
                } else {
                    format!(
                        "{setting}  ({} to choose from)",
                        syntax::theme_names().len()
                    )
                },
            ));
            lines.push(Line::raw(""));
            lines.extend(syntax_preview(setting));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Pick a theme made for your terminal background: light themes need a light terminal. Colours appear a moment after a diff opens, and very long lines are left plain.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter l", "next theme"), ("h", "previous")]));
        }
        Row::PaneSizes => {
            lines.push(bold("Pane sizes"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Drag the border between two panes to resize them. The sizes are remembered per tab, as a share of the window, so they survive a terminal resize.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                if app.settings.splits.is_default() {
                    "All panes have their built-in size."
                } else {
                    "Some panes have a custom size."
                },
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[
                ("drag", "the border between two panes"),
                ("dbl-click", "the border: reset that pane"),
                ("< >", "narrower / wider left pane"),
                ("[ ]", "shorter / taller file list (History)"),
                ("=", "reset this tab's panes"),
                ("Enter", "reset every tab's panes"),
            ]));
        }
        Row::Remote(i) => {
            if let Some(r) = app.settings_view.remotes.get(i) {
                let prefix = format!("{}/", r.name);
                let branches = app
                    .branches
                    .iter()
                    .filter(|b| b.kind == BranchKind::Remote && b.name.starts_with(&prefix))
                    .count();
                lines.push(bold(&format!("Remote '{}'", r.name)));
                lines.push(Line::raw(""));
                lines.push(kv("Fetch URL", r.fetch_url.clone()));
                lines.push(kv("Push URL", r.push_url.clone()));
                lines.push(kv("Branches", format!("{branches} remote-tracking")));
                if app
                    .status
                    .branch
                    .upstream
                    .as_deref()
                    .is_some_and(|u| u.starts_with(&prefix))
                {
                    lines.push(kv("Tracked by", "the current branch".into()));
                }
                lines.push(Line::raw(""));
                lines.extend(keys(&[
                    ("Enter", "fetch this remote"),
                    ("e", "edit URL"),
                    ("R", "rename"),
                    ("d", "remove"),
                    ("a", "add another"),
                ]));
            }
        }
        Row::UpdateStatus => {
            let u = &app.update;
            let channel = app.settings.update_channel;
            lines.push(bold("Updates"));
            lines.push(Line::raw(""));
            lines.push(kv(
                "Installed",
                format!(
                    "{}  ({})",
                    update::current_version_str(),
                    u.source.describe()
                ),
            ));
            lines.push(kv("Channel", channel.label().to_string()));
            lines.push(kv(
                "Latest",
                update::latest(&u.releases, channel)
                    .map(|r| r.version.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
            ));
            lines.push(kv(
                "Checked",
                u.checked_at
                    .map(update::age)
                    .unwrap_or_else(|| "never".to_string()),
            ));
            lines.push(Line::raw(""));
            match &u.available {
                Some(r) => {
                    lines.push(Line::styled(
                        format!("cGit {} is available.", r.version),
                        Style::new().fg(theme::WARN).add_modifier(Modifier::BOLD),
                    ));
                    lines.push(Line::raw(format!("To get it: {}", u.source.advice_for(r))));
                    lines.push(kv("Release", r.url()));
                }
                None if !u.releases.is_empty() => lines.push(Line::styled(
                    "You are running the newest release of this channel.",
                    Style::new().fg(theme::OK),
                )),
                None => {}
            }
            if let Some(e) = &u.error {
                lines.push(Line::styled(
                    format!("The last check failed: {e}"),
                    Style::new().fg(theme::ERR),
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "cGit asks GitHub for the list of its releases at most once a day, in the background. Nothing about you or your repositories is sent. Set CGIT_NO_UPDATE_CHECK=1 to forbid it from outside; a check you ask for here always runs.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "check now")]));
        }
        Row::UpdateCheck => {
            lines.push(bold("Check for updates"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Look for a newer cGit when it starts (at most once a day). A newer version shows up as a note in the status bar and as a marker in the header; nothing is downloaded or changed until you run `cGit --update`.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Off: cGit never contacts GitHub by itself. Checking from the row above still works.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "toggle")]));
        }
        Row::UpdateChannel => {
            lines.push(bold("Update channel"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Stable: only the releases made when the version number changes.",
            ));
            lines.push(Line::raw(
                "Pre-release: also the builds made for every other change on the main branch. Newer and less tested.",
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "`cGit --update --channel pre-release` picks a channel for one run.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter h l", "switch")]));
        }
        Row::GithubEnabled => {
            lines.push(bold("GitHub integration"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Adds a GitHub tab with pull requests, issues and workflow runs, using the `gh` command line. The tab only appears while gh is installed, logged in and this repository has a GitHub remote; the git tabs never depend on it.",
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "toggle")]));
        }
        Row::GithubStatus => {
            let (head, detail) = crate::views::github::explain(&app.gh.avail);
            lines.push(bold("GitHub CLI"));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                head,
                Style::new().add_modifier(Modifier::BOLD),
            ));
            for l in detail.lines() {
                lines.push(Line::styled(l.to_string(), theme::muted()));
            }
            if let Availability::Ready(i) = &app.gh.avail {
                lines.push(Line::raw(""));
                lines.push(kv("Base branch", i.default_branch.clone()));
                if let Some(p) = &i.parent {
                    lines.push(kv("Fork of", p.clone()));
                }
                let mut merge = Vec::new();
                if i.squash_allowed {
                    merge.push("squash");
                }
                if i.merge_allowed {
                    merge.push("merge commit");
                }
                if i.rebase_allowed {
                    merge.push("rebase");
                }
                lines.push(kv("Merging", merge.join(", ")));
                lines.push(kv(
                    "Issues",
                    if i.issues_enabled { "on" } else { "off" }.to_string(),
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "cGit never reads your token: every call goes through gh, so your gh login, host and proxy settings apply.",
                theme::muted(),
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "log in / check again")]));
        }
        Row::AddRemote => {
            lines.push(bold("Add a remote"));
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                "Connect this repository to a server so you can fetch, pull and push.",
            ));
            lines.push(Line::raw(""));
            lines.extend(keys(&[("Enter", "add")]));
        }
        Row::Header(_) | Row::Summary => {}
    }

    lines.push(Line::raw(""));
    lines.push(Line::styled(
        match &app.settings_path {
            Some(p) => format!("Display options are saved in {}", p.display()),
            None => {
                "Display options are not saved (no config directory; set CGIT_CONFIG to a file)"
                    .to_string()
            }
        },
        theme::muted(),
    ));
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        Rect::new(
            inner.x + 1,
            inner.y + 1,
            inner.width.saturating_sub(2),
            inner.height.saturating_sub(1),
        ),
    );
}

/// Used by the commit error handler to send people here.
pub fn open(app: &mut App) {
    app.set_tab(Tab::Settings);
    if let Some(i) = rows(&app.settings_view)
        .iter()
        .position(|r| matches!(r, Row::Identity(Field::Name, ConfigScope::Global)))
    {
        app.settings_view.selected = i;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::{TestRepo, add_bare_origin, clone_of};
    use crate::settings::{Settings, Unchanged};
    use ratatui::crossterm::event::KeyCode;
    use std::time::{Duration, Instant};

    fn key(app: &mut App, c: KeyCode) {
        app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
    }

    fn press(app: &mut App, c: char) {
        key(app, KeyCode::Char(c));
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, c);
        }
    }

    fn clear_input(app: &mut App) {
        app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    }

    fn wait(app: &mut App) {
        let start = Instant::now();
        while app.task.is_some() {
            app.tick();
            assert!(start.elapsed() < Duration::from_secs(30), "task timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn open_settings(r: &TestRepo) -> App {
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Settings);
        app
    }

    fn select(app: &mut App, wanted: Row) {
        let i = rows(&app.settings_view)
            .iter()
            .position(|r| *r == wanted)
            .unwrap_or_else(|| panic!("row {wanted:?} not found"));
        app.settings_view.selected = i;
    }

    #[test]
    fn the_update_switches_are_saved_in_the_settings_file() {
        let r = TestRepo::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        app.set_tab(Tab::Settings);
        let saved = || std::fs::read_to_string(&path).unwrap();

        select(&mut app, Row::UpdateCheck);
        key(&mut app, KeyCode::Enter);
        assert!(!app.settings.update_check);
        assert!(saved().contains("update_check = false"));
        key(&mut app, KeyCode::Enter);
        assert!(app.settings.update_check);
        assert!(saved().contains("update_check = true"));

        select(&mut app, Row::UpdateChannel);
        key(&mut app, KeyCode::Char('l'));
        assert_eq!(app.settings.update_channel, Channel::Prerelease);
        assert!(saved().contains("update_channel = pre-release"));
        key(&mut app, KeyCode::Char('h'));
        assert_eq!(app.settings.update_channel, Channel::Stable);

        // a single click is enough for a switch, as for the other options
        let idx = |row: Row| {
            rows(&app.settings_view)
                .iter()
                .position(|r| *r == row)
                .unwrap()
        };
        assert!(is_option_row(&app.settings_view, idx(Row::UpdateCheck)));
        assert!(is_option_row(&app.settings_view, idx(Row::UpdateChannel)));
        assert!(!is_option_row(&app.settings_view, idx(Row::UpdateStatus)));
    }

    #[test]
    fn the_update_group_comes_after_the_git_settings_and_before_github() {
        let app = App::new(TestRepo::new().git.clone());
        let r = rows(&app.settings_view);
        let at = |row: Row| r.iter().position(|x| *x == row).unwrap();
        assert!(at(Row::AddRemote) < at(Row::UpdateStatus));
        assert!(at(Row::UpdateChannel) < at(Row::GithubStatus));
        assert_eq!(r.last(), Some(&Row::GithubEnabled), "GitHub stays last");
    }

    #[test]
    fn the_update_rows_say_where_things_stand() {
        use crate::update::{CheckResult, Entry, InstallSource, releases_from_entries};
        let repo = TestRepo::new();
        let mut app = App::new(repo.git.clone());
        app.update.source = InstallSource::Standalone;
        app.set_tab(Tab::Settings);

        select(&mut app, Row::UpdateStatus);
        let screen = render(&mut app, 150, 60);
        assert!(screen.contains("▾ Updates"), "{screen}");
        assert!(screen.contains("not checked yet"), "{screen}");
        assert!(
            screen.contains("Check for updates") && screen.contains("[x] on"),
            "{screen}"
        );
        assert!(
            screen.contains("(•) Stable") && screen.contains("( ) Pre-release"),
            "{screen}"
        );
        assert!(
            screen.contains("Installed") && screen.contains("downloaded release"),
            "{screen}"
        );
        assert!(screen.contains("asks GitHub for the list"), "{screen}");

        let newer = releases_from_entries(&[Entry {
            tag_name: "v99.0.0".to_string(),
            prerelease: false,
            draft: false,
            published_at: Some("2090-01-01T00:00:00Z".to_string()),
        }]);
        app.on_update_check(
            CheckResult {
                releases: Ok(newer),
                checked_at: Some(1),
            },
            true,
        );
        let screen = render(&mut app, 150, 60);
        assert!(screen.contains("↑ 99.0.0 available"), "{screen}");
        assert!(
            screen.contains("To get it: run `cGit --update`"),
            "{screen}"
        );
        assert!(screen.contains("/releases/tag/v99.0.0"), "{screen}");

        for row in [Row::UpdateCheck, Row::UpdateChannel] {
            select(&mut app, row);
            let screen = render(&mut app, 150, 60);
            assert!(screen.contains("▾ Updates"), "{screen}");
        }
        select(&mut app, Row::UpdateChannel);
        assert!(render(&mut app, 150, 60).contains("Pre-release: also the builds"));

        // pressing Enter on the status row without workers (tests) must not break anything
        select(&mut app, Row::UpdateStatus);
        key(&mut app, KeyCode::Enter);
        assert!(!app.update.checking);
    }

    #[test]
    fn a_failed_check_is_shown_on_the_status_row() {
        use crate::update::CheckResult;
        let repo = TestRepo::new();
        let mut app = App::new(repo.git.clone());
        app.set_tab(Tab::Settings);
        app.on_update_check(
            CheckResult {
                releases: Err("no route to host".to_string()),
                checked_at: None,
            },
            false,
        );
        select(&mut app, Row::UpdateStatus);
        let screen = render(&mut app, 150, 60);
        assert!(
            screen.contains("could not check (Enter to retry)"),
            "{screen}"
        );
        assert!(
            screen.contains("The last check failed: no route to host"),
            "{screen}"
        );
    }

    #[test]
    fn selection_skips_headers_and_summary() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        let rows_now = rows(&app.settings_view);
        assert!(rows_now[app.settings_view.selected].selectable());
        press(&mut app, 'G');
        assert_eq!(
            rows(&app.settings_view)[app.settings_view.selected],
            Row::GithubEnabled
        );
        press(&mut app, 'g');
        assert!(matches!(
            rows(&app.settings_view)[app.settings_view.selected],
            Row::Identity(Field::Name, ConfigScope::Local)
        ));
        for _ in 0..20 {
            press(&mut app, 'j');
            assert!(rows(&app.settings_view)[app.settings_view.selected].selectable());
        }
    }

    #[test]
    fn edits_the_local_identity() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        select(&mut app, Row::Identity(Field::Name, ConfigScope::Local));
        key(&mut app, KeyCode::Enter);
        match &app.popup {
            Some(Popup::Input(p)) => {
                assert_eq!(p.editor.text(), "Test", "prefilled with the current value")
            }
            _ => panic!("expected an input popup"),
        }
        clear_input(&mut app);
        type_text(&mut app, "Ada Lovelace");
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            r.git
                .run(["config", "--local", "user.name"])
                .unwrap()
                .trim(),
            "Ada Lovelace"
        );
        assert_eq!(
            app.settings_view.identity.local_name.as_deref(),
            Some("Ada Lovelace")
        );
        assert_eq!(
            app.settings_view
                .identity
                .effective_name
                .as_ref()
                .map(|e| e.1.as_str()),
            Some("Ada Lovelace")
        );
    }

    #[test]
    fn edits_the_global_identity_without_touching_the_repo() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        select(&mut app, Row::Identity(Field::Email, ConfigScope::Global));
        key(&mut app, KeyCode::Enter);
        type_text(&mut app, "ada@example.org");
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            r.git
                .config_get(ConfigScope::Global, "user.email")
                .as_deref(),
            Some("ada@example.org")
        );
        assert_eq!(
            r.git
                .config_get(ConfigScope::Local, "user.email")
                .as_deref(),
            Some("test@example.com"),
            "the local value is untouched and still wins"
        );
        assert!(
            std::fs::read_to_string(r.global.path().join("gitconfig"))
                .unwrap()
                .contains("ada@example.org")
        );
    }

    #[test]
    fn removing_the_local_value_falls_back_to_global() {
        let r = TestRepo::new();
        r.git
            .run(["config", "--global", "user.name", "Global Name"])
            .unwrap();
        let mut app = open_settings(&r);
        select(&mut app, Row::Identity(Field::Name, ConfigScope::Local));
        press(&mut app, 'x');
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        press(&mut app, 'y');
        assert_eq!(app.settings_view.identity.local_name, None);
        assert_eq!(
            app.settings_view.identity.effective_name,
            Some(("global".into(), "Global Name".into()))
        );

        // removing something that is not set just says so
        press(&mut app, 'x');
        assert!(app.popup.is_none());
        assert!(app.flash.as_ref().unwrap().text.contains("not set"));
    }

    #[test]
    fn commit_without_identity_offers_to_open_settings() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        r.sh(&["config", "user.useConfigOnly", "true"]);
        r.git.config_unset(ConfigScope::Local, "user.name").unwrap();
        r.git
            .config_unset(ConfigScope::Local, "user.email")
            .unwrap();
        r.write("a.txt", "2\n");
        let mut app = App::new(r.git.clone());
        press(&mut app, 'a');
        app.exec(Action::Commit {
            message: "needs an author".into(),
            amend: false,
        });
        assert!(
            matches!(&app.popup, Some(Popup::Confirm(c)) if c.title.contains("who you are")),
            "expected the identity prompt"
        );
        assert_eq!(app.commit_draft.as_deref(), Some("needs an author"));
        press(&mut app, 'y');
        assert_eq!(app.tab, Tab::Settings);
        assert!(matches!(
            rows(&app.settings_view)[app.settings_view.selected],
            Row::Identity(Field::Name, ConfigScope::Global)
        ));

        // fix it and commit the kept message
        key(&mut app, KeyCode::Enter);
        type_text(&mut app, "Fixed Name");
        key(&mut app, KeyCode::Enter);
        select(&mut app, Row::Identity(Field::Email, ConfigScope::Global));
        key(&mut app, KeyCode::Enter);
        type_text(&mut app, "fixed@example.com");
        key(&mut app, KeyCode::Enter);
        app.set_tab(Tab::Changes);
        press(&mut app, 'c');
        match &app.popup {
            Some(Popup::Commit(c)) => assert_eq!(c.editor.text(), "needs an author"),
            _ => panic!("commit popup expected"),
        }
        app.exec(Action::Commit {
            message: "needs an author".into(),
            amend: false,
        });
        assert_eq!(
            r.git
                .run(["log", "-1", "--format=%an <%ae>"])
                .unwrap()
                .trim(),
            "Fixed Name <fixed@example.com>"
        );
    }

    #[test]
    fn summary_line_warns_when_identity_is_missing() {
        let r = TestRepo::new();
        r.git.config_unset(ConfigScope::Local, "user.name").unwrap();
        r.sh(&["config", "user.useConfigOnly", "true"]);
        let mut app = open_settings(&r);
        // environment variables could still provide a name; only check what the config says
        let line = row_line(&ctx_of(&app), &Row::Summary, 100, 6);
        let text: String = line.spans.iter().map(|s| s.content.to_string()).collect();
        assert!(
            text.contains("No name configured") || text.contains("authored as"),
            "{text}"
        );
        app.settings_view.identity.effective_name = None;
        let line = row_line(&ctx_of(&app), &Row::Summary, 100, 6);
        let text: String = line.spans.iter().map(|s| s.content.to_string()).collect();
        assert!(text.contains("No name configured"), "{text}");
    }

    #[test]
    fn adds_a_remote_in_two_steps() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        press(&mut app, 'a');
        match &app.popup {
            Some(Popup::Input(p)) => assert_eq!(
                p.editor.text(),
                "origin",
                "suggests origin when there is none"
            ),
            _ => panic!("name prompt expected"),
        }
        key(&mut app, KeyCode::Enter);
        match &app.popup {
            Some(Popup::Input(p)) => assert!(p.title.contains("origin")),
            _ => panic!("url prompt expected"),
        }
        type_text(&mut app, "https://example.com/team/app.git");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.settings_view.remotes.len(), 1);
        assert_eq!(
            app.settings_view.remotes[0].fetch_url,
            "https://example.com/team/app.git"
        );
        assert_eq!(app.remotes, vec!["origin".to_string()]);
        assert_eq!(app.flash.as_ref().unwrap().text, "Added remote 'origin'");
    }

    #[test]
    fn adding_a_duplicate_remote_shows_git_error() {
        let r = TestRepo::new();
        r.sh(&["remote", "add", "origin", "https://example.com/a.git"]);
        let mut app = open_settings(&r);
        press(&mut app, 'a');
        clear_input(&mut app);
        type_text(&mut app, "origin");
        key(&mut app, KeyCode::Enter);
        type_text(&mut app, "https://example.com/b.git");
        key(&mut app, KeyCode::Enter);
        assert!(matches!(&app.popup, Some(Popup::Message(m)) if m.text.contains("already exists")));
    }

    #[test]
    fn edits_renames_and_removes_a_remote() {
        let r = TestRepo::new();
        r.sh(&["remote", "add", "origin", "https://example.com/a.git"]);
        let mut app = open_settings(&r);
        select(&mut app, Row::Remote(0));

        press(&mut app, 'e');
        match &app.popup {
            Some(Popup::Input(p)) => assert_eq!(p.editor.text(), "https://example.com/a.git"),
            _ => panic!("url prompt expected"),
        }
        clear_input(&mut app);
        type_text(&mut app, "git@example.com:team/a.git");
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            app.settings_view.remotes[0].fetch_url,
            "git@example.com:team/a.git"
        );
        assert_eq!(
            app.settings_view.remotes[0].push_url,
            "git@example.com:team/a.git"
        );

        press(&mut app, 'R');
        clear_input(&mut app);
        type_text(&mut app, "upstream");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.settings_view.remotes[0].name, "upstream");
        assert_eq!(app.remotes, vec!["upstream".to_string()]);

        select(&mut app, Row::Remote(0));
        press(&mut app, 'd');
        assert!(matches!(app.popup, Some(Popup::Confirm(_))));
        press(&mut app, 'y');
        assert!(app.settings_view.remotes.is_empty());
        assert!(app.remotes.is_empty());
        assert!(
            rows(&app.settings_view).contains(&Row::AddRemote),
            "the add row stays available"
        );
    }

    #[test]
    fn enter_on_a_remote_fetches_it() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let bare = add_bare_origin(&r);
        r.sh(&["push", "-q", "-u", "origin", "main"]);
        let other = clone_of(&bare);
        other.sh(&["switch", "-q", "-c", "topic"]);
        other.commit_file("t.txt", "t\n", "topic");
        other.sh(&["push", "-q", "-u", "origin", "topic"]);

        let mut app = open_settings(&r);
        select(&mut app, Row::Remote(0));
        key(&mut app, KeyCode::Enter);
        assert!(app.task.is_some(), "fetch runs in the background");
        wait(&mut app);
        assert!(app.branches.iter().any(|b| b.name == "origin/topic"));
        assert_eq!(app.flash.as_ref().unwrap().text, "Fetched 'origin'");
    }

    #[test]
    fn display_options_are_applied_and_saved() {
        let r = TestRepo::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cgit").join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        app.set_tab(Tab::Settings);

        select(&mut app, Row::Layout);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.settings.diff_layout, DiffLayout::SideBySide);
        assert_eq!(Settings::load(&path).diff_layout, DiffLayout::SideBySide);

        select(&mut app, Row::Context);
        press(&mut app, 'l');
        assert_eq!(app.settings.context_lines, 5);
        assert_eq!(app.git.diff.context, 5, "git is asked for more context");
        press(&mut app, 'h');
        press(&mut app, 'h');
        assert_eq!(app.settings.context_lines, 1);

        select(&mut app, Row::TabWidth);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.settings.tab_width, 8);

        select(&mut app, Row::IgnoreWhitespace);
        key(&mut app, KeyCode::Enter);
        assert!(app.git.diff.ignore_ws);

        let saved = Settings::load(&path);
        assert_eq!(saved, app.settings);

        // a fresh start picks the saved values up
        let again = App::new_with(r.git.clone(), Settings::load(&path), Some(path));
        assert_eq!(again.git.diff.context, 1);
        assert!(again.git.diff.ignore_ws);
    }

    #[test]
    fn syntax_theme_steps_through_off_and_every_theme_and_is_saved() {
        let r = TestRepo::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        app.set_tab(Tab::Settings);
        assert_eq!(app.settings.syntax_theme, syntax::DEFAULT_THEME);

        select(&mut app, Row::SyntaxTheme);
        key(&mut app, KeyCode::Enter);
        let after_default = syntax::cycle_theme(syntax::DEFAULT_THEME, 1);
        assert_eq!(app.settings.syntax_theme, after_default);
        press(&mut app, 'h');
        assert_eq!(app.settings.syntax_theme, syntax::DEFAULT_THEME);
        assert_eq!(Settings::load(&path).syntax_theme, syntax::DEFAULT_THEME);

        // walking backwards from the first theme reaches `off`, then the last theme
        app.update_settings(Settings {
            syntax_theme: syntax::theme_names()[0].to_string(),
            ..app.settings.clone()
        });
        press(&mut app, 'h');
        assert_eq!(app.settings.syntax_theme, syntax::OFF);
        assert_eq!(Settings::load(&path).syntax_theme, syntax::OFF);
        press(&mut app, 'h');
        assert_eq!(
            app.settings.syntax_theme,
            *syntax::theme_names().last().unwrap()
        );
        assert!(is_option_row(
            &app.settings_view,
            app.settings_view.selected
        ));
    }

    #[test]
    fn the_syntax_row_names_the_theme_and_previews_it() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        select(&mut app, Row::SyntaxTheme);
        let screen = render(&mut app, 130, 34);
        assert!(
            screen.contains("Syntax colors") && screen.contains("‹ OneHalfDark ›"),
            "{screen}"
        );
        assert!(screen.contains("fn count(p: &str)"), "{screen}");
        assert!(
            screen.contains("- ") && screen.contains("let n = 0;"),
            "{screen}"
        );
        assert!(screen.contains("+     let n: usize"), "{screen}");

        let mut s = app.settings.clone();
        s.syntax_theme = syntax::OFF.to_string();
        app.update_settings(s);
        let screen = render(&mut app, 130, 34);
        assert!(screen.contains("‹ off ›"), "{screen}");
        assert!(
            screen.contains("fn count(p: &str)"),
            "the preview stays readable"
        );
    }

    #[test]
    fn diffs_are_coloured_by_language_and_the_setting_turns_it_off() {
        use ratatui::style::Color;
        use ratatui::{Terminal, backend::TestBackend};
        let r = TestRepo::new();
        r.commit_file("a.rs", "fn a() {}\n", "init");
        r.write("a.rs", "fn a() { 1 }\n");
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::Changes);

        let keyword_colour = |app: &mut App| {
            let mut term = Terminal::new(TestBackend::new(130, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, app)).unwrap();
            let buf = term.backend().buffer().clone();
            // the added line `+fn a() { 1 }`: look at the `fn`
            for y in 0..buf.area.height {
                let line: Vec<String> = (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect();
                let text = line.concat();
                if let Some(at) = text.find("+fn a() { 1 }") {
                    let col = text[..at].chars().count() + 1;
                    return buf[(col as u16, y)].style().fg;
                }
            }
            panic!("the added line is not on screen");
        };
        let coloured = keyword_colour(&mut app);
        assert!(matches!(coloured, Some(Color::Rgb(..))), "{coloured:?}");

        let mut s = app.settings.clone();
        s.syntax_theme = syntax::OFF.to_string();
        app.update_settings(s);
        assert_eq!(keyword_colour(&mut app), Some(Color::Green));
    }

    #[test]
    fn the_pane_sizes_row_shows_and_resets_custom_sizes() {
        use crate::panes::Divider;
        let r = TestRepo::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let mut settings = Settings::default();
        settings.splits.set(Divider::Changes, 600);
        settings.splits.set(Divider::History, 300);
        let mut app = App::new_with(r.git.clone(), settings, Some(path.clone()));
        app.set_tab(Tab::Settings);

        select(&mut app, Row::PaneSizes);
        let screen = render(&mut app, 130, 34);
        assert!(
            screen.contains("Pane sizes") && screen.contains("custom"),
            "{screen}"
        );
        assert!(screen.contains("Drag the border"), "{screen}");
        assert!(
            !is_option_row(&app.settings_view, app.settings_view.selected),
            "no accidental reset by a click"
        );

        key(&mut app, KeyCode::Enter);
        assert!(app.settings.splits.is_default());
        assert!(Settings::load(&path).splits.is_default());
        let screen = render(&mut app, 130, 34);
        assert!(
            screen.contains("default") && !screen.contains("custom"),
            "{screen}"
        );
    }

    #[test]
    fn w_toggles_the_layout_from_any_tab() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "init");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        for tab in [Tab::Changes, Tab::History, Tab::Stashes] {
            app.set_tab(tab);
            let before = app.settings.diff_layout;
            press(&mut app, 'w');
            assert_ne!(app.settings.diff_layout, before);
            assert!(app.flash.as_ref().unwrap().text.starts_with("Diff layout:"));
            press(&mut app, 'w');
            assert_eq!(app.settings.diff_layout, before);
        }
        assert_eq!(Settings::load(&path).diff_layout, DiffLayout::Unified);
    }

    #[test]
    fn ignore_whitespace_hides_noise_and_protects_hunk_operations() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "one\ntwo\nthree\n", "init");
        r.write("a.txt", "one \ntwo\nthree\n"); // whitespace only
        let mut app = App::new(r.git.clone());
        assert!(!app.changes.diff.diff.is_empty());

        app.set_tab(Tab::Settings);
        select(&mut app, Row::IgnoreWhitespace);
        key(&mut app, KeyCode::Enter);
        app.set_tab(Tab::Changes);
        assert!(
            app.changes.diff.diff.is_empty(),
            "whitespace-only change is hidden"
        );

        // a real change shows up again, but hunk staging is refused while the filter is on
        r.write("a.txt", "one \nTWO\nthree\n");
        press(&mut app, 'r'); // manual refresh: the file's status line did not change, its content did
        assert!(!app.changes.diff.diff.is_empty());
        press(&mut app, 'l');
        press(&mut app, ' ');
        assert_eq!(app.status.staged_count(), 0);
        assert!(
            app.flash
                .as_ref()
                .unwrap()
                .text
                .contains("Ignore whitespace")
        );
    }

    #[test]
    fn settings_screen_renders() {
        let r = TestRepo::new();
        r.sh(&[
            "remote",
            "add",
            "origin",
            "https://example.com/team/app.git",
        ]);
        let mut app = open_settings(&r);
        let screen = render(&mut app, 130, 30);
        for needle in [
            "Git identity",
            "Commits are authored as",
            "user.name",
            "this repository",
            "Diff layout",
            "Unified",
            "Side-by-side",
            "Ignore whitespace",
            "Remotes",
            "origin",
            "https://example.com/team/app.git",
            "+ Add a remote",
            "6 Settings",
        ] {
            assert!(screen.contains(needle), "missing {needle:?} in:\n{screen}");
        }
        select(&mut app, Row::Remote(0));
        let screen = render(&mut app, 130, 30);
        assert!(screen.contains("Fetch URL") && screen.contains("fetch this remote"));
        select(&mut app, Row::Layout);
        let screen = render(&mut app, 130, 30);
        assert!(screen.contains("let x = 1;") && screen.contains("Narrow panes"));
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
    fn side_by_side_shows_in_the_changes_tab_and_in_history() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "alpha\nbeta\ngamma\n", "init");
        r.write("a.txt", "alpha\nBETA CHANGED\ngamma\n");
        let mut app = App::new(r.git.clone());
        press(&mut app, 'w');
        assert_eq!(app.settings.diff_layout, DiffLayout::SideBySide);

        let screen = render(&mut app, 140, 24);
        let row = screen
            .lines()
            .find(|l| l.contains("beta") && l.contains("BETA CHANGED"))
            .unwrap_or_else(|| panic!("old and new text should share a row:\n{screen}"));
        assert!(row.find("beta").unwrap() < row.find("BETA CHANGED").unwrap());

        // committed history uses the same viewer
        press(&mut app, 'a');
        app.exec(Action::Commit {
            message: "change beta".into(),
            amend: false,
        });
        app.set_tab(Tab::History);
        let screen = render(&mut app, 160, 30);
        assert!(
            screen
                .lines()
                .any(|l| l.contains("beta") && l.contains("BETA CHANGED")),
            "history diff is side-by-side too:\n{screen}"
        );

        // narrow terminals quietly use the unified layout
        let narrow = render(&mut app, 80, 24);
        assert!(
            !narrow
                .lines()
                .any(|l| l.contains("beta") && l.contains("BETA CHANGED"))
        );
    }

    #[test]
    fn each_side_by_side_part_is_its_own_setting_and_saved() {
        let r = TestRepo::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cgit").join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));
        app.set_tab(Tab::Settings);
        assert_eq!(app.settings.side_by_side, SideBySideOpts::default());

        let screen = render(&mut app, 140, 40);
        for needle in [
            "Side-by-side diff",
            "Align lines",
            "Hatched gaps",
            "Word highlights",
            "+/- markers",
        ] {
            assert!(screen.contains(needle), "missing {needle:?}:\n{screen}");
        }

        type Switch = fn(SideBySideOpts) -> bool;
        let switches: [(Row, Switch); 4] = [
            (Row::AlignLines, |o| o.align),
            (Row::HatchGaps, |o| o.hatch),
            (Row::HighlightWords, |o| o.words),
            (Row::Markers, |o| o.markers),
        ];
        for (row, field) in &switches {
            select(&mut app, row.clone());
            assert!(is_option_row(
                &app.settings_view,
                app.settings_view.selected
            ));
            key(&mut app, KeyCode::Enter);
            let on = app.settings.side_by_side;
            assert!(field(on), "{row:?} turns on");
            assert_eq!(
                switches.iter().filter(|(_, f)| f(on)).count(),
                1,
                "and nothing else does: {on:?}"
            );
            assert!(Settings::load(&path).side_by_side == on, "saved");
            assert!(render(&mut app, 140, 40).contains("[x] on"));
            key(&mut app, KeyCode::Enter);
            assert_eq!(app.settings.side_by_side, SideBySideOpts::default());
        }

        // any mix, one at a time, and h / l flip them like Enter does
        select(&mut app, Row::AlignLines);
        press(&mut app, 'l');
        select(&mut app, Row::Markers);
        press(&mut app, 'h');
        assert_eq!(
            app.settings.side_by_side,
            SideBySideOpts {
                align: true,
                hatch: false,
                words: false,
                markers: true
            }
        );
        assert_eq!(
            Settings::load(&path).side_by_side,
            app.settings.side_by_side
        );
    }

    #[test]
    fn the_details_show_a_live_preview_of_the_current_choices() {
        let r = TestRepo::new();
        let mut app = App::new_with(r.git.clone(), Settings::default(), None);
        app.set_tab(Tab::Settings);
        select(&mut app, Row::HatchGaps);
        let off = render(&mut app, 140, 44);
        assert!(off.contains("With your current choices") && off.contains("let a = 1;"));
        assert!(!off.contains('╱'), "no hatching while it is off:\n{off}");
        key(&mut app, KeyCode::Enter);
        assert!(
            render(&mut app, 140, 44).contains('╱'),
            "the preview follows the switch"
        );
    }

    #[test]
    fn a_reindented_block_lines_up_only_when_aligning_is_on() {
        let r = TestRepo::new();
        r.commit_file(
            "a.txt",
            "fn header() {\n    alpha();\n    beta();\n    gamma();\n}\n",
            "init",
        );
        r.write("a.txt", "fn header() {\n  beta();\n  gamma();\n}\n");
        let both_sides = |screen: &str| {
            screen
                .lines()
                .filter(|l| l.matches("beta();").count() == 2)
                .count()
        };

        for (align, shared) in [(false, 0), (true, 1)] {
            let settings = Settings {
                diff_layout: DiffLayout::SideBySide,
                side_by_side: SideBySideOpts {
                    align,
                    ..SideBySideOpts::default()
                },
                ..Settings::default()
            };
            let mut app = App::new_with(r.git.clone(), settings, None);
            let screen = render(&mut app, 140, 24);
            assert_eq!(
                both_sides(&screen),
                shared,
                "align {align}: old and new `beta();` on one row?\n{screen}"
            );
            assert!(
                !screen.contains('╱'),
                "aligning does not hatch: hatching is a separate switch"
            );
        }
    }

    fn ctx_of(app: &App) -> Ctx<'_> {
        Ctx {
            settings: &app.settings,
            identity: &app.settings_view.identity,
            remotes: &app.settings_view.remotes,
            gh: &app.gh.avail,
            update: &app.update,
        }
    }

    fn numbered_file(total: usize, changed: &[usize]) -> (String, String) {
        let base: Vec<String> = (1..=total).map(|i| format!("line {i}")).collect();
        let mut edited = base.clone();
        for &c in changed {
            edited[c - 1] = format!("CHANGED {c}");
        }
        (base.join("\n") + "\n", edited.join("\n") + "\n")
    }

    #[test]
    fn z_switches_between_folded_and_the_whole_file() {
        let r = TestRepo::new();
        let (base, edited) = numbered_file(60, &[30]);
        r.commit_file("a.txt", &base, "init");
        r.write("a.txt", &edited);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let mut app = App::new_with(r.git.clone(), Settings::default(), Some(path.clone()));

        // folded: only the surroundings of line 30, with a marker for what is left out
        let screen = render(&mut app, 140, 24);
        assert!(screen.contains("CHANGED 30") && screen.contains("line 29"));
        assert!(!screen.contains("line 1 ") && !screen.contains("line 60"));
        assert!(screen.contains("unchanged lines hidden"));
        assert!(screen.contains("folded"));

        press(&mut app, 'z');
        assert_eq!(app.settings.unchanged, Unchanged::Full);
        assert_eq!(app.flash.as_ref().unwrap().text, "Diff shows: full file");
        assert!(app.git.diff.full);
        assert_eq!(app.changes.diff.group_context, Some(3));
        let screen = render(&mut app, 140, 100);
        assert!(
            screen.contains("line 1 ") && screen.contains("line 60"),
            "the whole file is shown"
        );
        assert!(screen.contains("CHANGED 30"));
        assert!(!screen.contains("unchanged lines hidden"));
        assert!(screen.contains("full file"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("unchanged_lines = full")
        );

        press(&mut app, 'z');
        assert_eq!(app.settings.unchanged, Unchanged::Fold);
        assert!(render(&mut app, 140, 24).contains("unchanged lines hidden"));
    }

    #[test]
    fn full_file_mode_still_stages_one_block_at_a_time() {
        let r = TestRepo::new();
        let (base, edited) = numbered_file(100, &[10, 50, 90]);
        r.commit_file("a.txt", &base, "init");
        r.write("a.txt", &edited);
        let mut app = App::new(r.git.clone());
        press(&mut app, 'z');
        assert_eq!(
            app.changes.diff.diff.hunks.len(),
            3,
            "three change blocks in one big diff"
        );

        press(&mut app, 'l'); // focus the diff
        press(&mut app, 'n'); // second block
        assert_eq!(app.changes.diff.hunk, 1);
        press(&mut app, ' ');
        let staged = r.git.run(["diff", "--cached"]).unwrap();
        assert!(staged.contains("CHANGED 50"));
        assert!(!staged.contains("CHANGED 10") && !staged.contains("CHANGED 90"));
        let rest = r.git.run(["diff"]).unwrap();
        assert!(
            rest.contains("CHANGED 10")
                && rest.contains("CHANGED 90")
                && !rest.contains("CHANGED 50")
        );
    }

    #[test]
    fn full_file_mode_applies_to_history_and_stashes_too() {
        let r = TestRepo::new();
        let (base, edited) = numbered_file(60, &[30]);
        r.commit_file("a.txt", &base, "init");
        r.commit_file("a.txt", &edited, "touch the middle");
        let mut app = App::new(r.git.clone());
        app.set_tab(Tab::History);
        let folded = render(&mut app, 160, 40);
        assert!(!folded.contains("line 60"));
        press(&mut app, 'z');
        let full = render(&mut app, 160, 100);
        assert!(
            full.contains("line 60") && full.contains("CHANGED 30"),
            "{full}"
        );

        r.write("a.txt", &base);
        r.sh(&["stash", "push", "-m", "wip"]);
        app.refresh_all();
        app.set_tab(Tab::Stashes);
        let screen = render(&mut app, 160, 100);
        assert!(
            screen.contains("line 60") && screen.contains("CHANGED 30"),
            "{screen}"
        );
    }

    #[test]
    fn the_settings_row_toggles_and_describes_the_option() {
        let r = TestRepo::new();
        let mut app = open_settings(&r);
        select(&mut app, Row::Unchanged);
        let screen = render(&mut app, 140, 30);
        assert!(
            screen.contains("Unchanged lines")
                && screen.contains("(•) Fold")
                && screen.contains("( ) Show all")
        );
        assert!(screen.contains("Fold shows the changes"));
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.settings.unchanged, Unchanged::Full);
        assert!(render(&mut app, 140, 30).contains("(•) Show all"));
        press(&mut app, 'h');
        assert_eq!(app.settings.unchanged, Unchanged::Fold);
    }

    #[test]
    fn oversized_full_file_diffs_refuse_hunk_operations() {
        let r = TestRepo::new();
        let (base, edited) = numbered_file(45_000, &[10, 44_000]);
        r.commit_file("big.txt", &base, "init");
        r.write("big.txt", &edited);
        let mut app = App::new(r.git.clone());
        press(&mut app, 'z');
        assert!(app.changes.diff.diff.truncated);
        press(&mut app, 'l');
        press(&mut app, ' ');
        assert_eq!(app.status.staged_count(), 0, "nothing was staged");
        assert!(app.flash.as_ref().unwrap().text.contains("cut off"));
        let screen = render(&mut app, 120, 20);
        assert!(!screen.contains("panicked"));
    }
}
