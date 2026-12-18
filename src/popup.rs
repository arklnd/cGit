use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

use crate::action::Action;
use crate::editor::Editor;
use crate::hits::{Hit, Hits, Pane};
use crate::listview::draw_scrollbar;
use crate::switcher::Switcher;
use crate::theme;
use crate::util::width;

pub enum Outcome {
    Stay,
    Close,
    Do(Action),
}

pub enum Popup {
    Input(InputPopup),
    Confirm(ConfirmPopup),
    Menu(MenuPopup),
    Message(MessagePopup),
    Help(HelpPopup),
    Commit(CommitPopup),
    /// Several lines of text that become part of an action (a comment, a description).
    Body(BodyPopup),
    Switcher(Switcher),
}

impl Popup {
    pub fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match self {
            Popup::Input(p) => p.on_key(key),
            Popup::Confirm(p) => p.on_key(key),
            Popup::Menu(p) => p.on_key(key),
            Popup::Message(p) => p.on_key(key),
            Popup::Help(p) => p.on_key(key),
            Popup::Commit(p) => p.on_key(key),
            Popup::Body(p) => p.on_key(key),
            Popup::Switcher(p) => p.on_key(key),
        }
    }

    /// A left click on row `idx` of this popup's list.
    pub fn click_row(&mut self, idx: usize) -> Outcome {
        match self {
            Popup::Switcher(p) => p.click_row(idx),
            Popup::Menu(p) if idx < p.items.len() => {
                p.selected = idx;
                p.choose()
            }
            _ => Outcome::Stay,
        }
    }

    /// Mouse wheel over the popup.
    pub fn wheel(&mut self, delta: isize) {
        match self {
            Popup::Switcher(p) => p.wheel(delta),
            Popup::Help(p) => p.scroll = (p.scroll as isize + delta).max(0) as u16,
            Popup::Message(p) => p.scroll = (p.scroll as isize + delta).max(0) as u16,
            Popup::Menu(p) => {
                p.selected = (p.selected as isize + delta.signum())
                    .clamp(0, p.items.len() as isize - 1) as usize
            }
            _ => {}
        }
    }

    /// May a click outside the popup dismiss it? Not for popups that hold typed text.
    pub fn closes_on_outside_click(&self) -> bool {
        matches!(
            self,
            Popup::Switcher(_) | Popup::Menu(_) | Popup::Help(_) | Popup::Message(_)
        )
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        match self {
            Popup::Input(p) => p.render(f, area, hits),
            Popup::Confirm(p) => p.render(f, area, hits),
            Popup::Menu(p) => p.render(f, area, hits),
            Popup::Message(p) => p.render(f, area, hits),
            Popup::Help(p) => p.render(f, area, hits),
            Popup::Commit(p) => p.render(f, area, hits),
            Popup::Body(p) => p.render(f, area, hits),
            Popup::Switcher(p) => p.render(f, area, hits),
        }
    }
}

fn wrapped_height(text: &str, w: usize) -> usize {
    let w = w.max(1);
    text.lines()
        .map(|l| width(l).max(1).div_ceil(w))
        .sum::<usize>()
        .max(1)
}

fn frame_block(title: &str, color: Color) -> Block<'static> {
    Block::bordered()
        .title(Line::styled(
            format!(" {title} "),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::new().fg(color))
}

fn key_hint(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (k, d) in pairs {
        spans.push(Span::styled(k.to_string(), Style::new().fg(theme::ACCENT)));
        spans.push(Span::styled(format!(" {d}  "), theme::muted()));
    }
    Line::from(spans)
}

// ---------------------------------------------------------------- input

pub struct InputPopup {
    pub title: String,
    pub hint: String,
    pub editor: Editor,
    pub allow_empty: bool,
    pub make: Box<dyn Fn(String) -> Action>,
}

impl InputPopup {
    pub fn new(
        title: impl Into<String>,
        hint: impl Into<String>,
        initial: &str,
        make: impl Fn(String) -> Action + 'static,
    ) -> InputPopup {
        InputPopup {
            title: title.into(),
            hint: hint.into(),
            editor: Editor::single(initial),
            allow_empty: false,
            make: Box::new(make),
        }
    }

    pub fn allow_empty(mut self) -> InputPopup {
        self.allow_empty = true;
        self
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Enter => {
                let text = self.editor.text().trim().to_string();
                if text.is_empty() && !self.allow_empty {
                    return Outcome::Stay;
                }
                Outcome::Do((self.make)(text))
            }
            _ => {
                self.editor.handle_key(key);
                Outcome::Stay
            }
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let w = area.width.min(70);
        let h = if self.hint.is_empty() { 4 } else { 5 };
        let popup = area.centered(Constraint::Length(w), Constraint::Length(h));
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Dialog));
        let block = frame_block(&self.title, theme::ACCENT);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let rows = Layout::vertical(if self.hint.is_empty() {
            vec![Constraint::Length(1), Constraint::Length(1)]
        } else {
            vec![
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
            ]
        })
        .split(inner);
        let (input, footer) = if self.hint.is_empty() {
            (rows[0], rows[1])
        } else {
            f.render_widget(
                Paragraph::new(Span::styled(self.hint.clone(), theme::muted())),
                rows[0],
            );
            (rows[1], rows[2])
        };
        f.render_widget(
            Paragraph::new(Span::styled("› ", Style::new().fg(theme::ACCENT))),
            input,
        );
        let ed = Rect::new(input.x + 2, input.y, input.width.saturating_sub(2), 1);
        self.editor.render(f, ed, Style::new(), "");
        f.render_widget(
            Paragraph::new(key_hint(&[("Enter", "confirm"), ("Esc", "cancel")])),
            footer,
        );
    }
}

// -------------------------------------------------------------- confirm

pub struct ConfirmPopup {
    pub title: String,
    pub message: String,
    pub action: Option<Action>,
    pub danger: bool,
}

impl ConfirmPopup {
    pub fn new(
        title: impl Into<String>,
        message: impl Into<String>,
        action: Action,
    ) -> ConfirmPopup {
        ConfirmPopup {
            title: title.into(),
            message: message.into(),
            action: Some(action),
            danger: false,
        }
    }

    pub fn danger(mut self) -> ConfirmPopup {
        self.danger = true;
        self
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => match self.action.take() {
                Some(a) => Outcome::Do(a),
                None => Outcome::Close,
            },
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                Outcome::Close
            }
            _ => Outcome::Stay,
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let w = area.width.min(66);
        let text_h = wrapped_height(&self.message, w.saturating_sub(4) as usize) as u16;
        let h = (text_h + 4).min(area.height);
        let popup = area.centered(Constraint::Length(w), Constraint::Length(h));
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Dialog));
        let color = if self.danger { theme::ERR } else { theme::WARN };
        let block = frame_block(&self.title, color);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let [body, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        f.render_widget(
            Paragraph::new(self.message.clone()).wrap(Wrap { trim: false }),
            Rect::new(
                body.x + 1,
                body.y,
                body.width.saturating_sub(2),
                body.height,
            ),
        );
        f.render_widget(
            Paragraph::new(key_hint(&[("y/Enter", "yes"), ("n/Esc", "no")])),
            Rect::new(footer.x + 1, footer.y, footer.width.saturating_sub(1), 1),
        );
    }
}

// ----------------------------------------------------------------- menu

pub struct MenuPopup {
    pub title: String,
    pub items: Vec<(String, Option<Action>)>,
    pub selected: usize,
}

impl MenuPopup {
    pub fn new(title: impl Into<String>, items: Vec<(String, Action)>) -> MenuPopup {
        MenuPopup {
            title: title.into(),
            items: items.into_iter().map(|(l, a)| (l, Some(a))).collect(),
            selected: 0,
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        let n = self.items.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => Outcome::Close,
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(n.saturating_sub(1));
                Outcome::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                Outcome::Stay
            }
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let i = c as usize - '1' as usize;
                if i < n {
                    self.selected = i;
                    return self.choose();
                }
                Outcome::Stay
            }
            KeyCode::Enter => self.choose(),
            _ => Outcome::Stay,
        }
    }

    fn choose(&mut self) -> Outcome {
        match self
            .items
            .get_mut(self.selected)
            .and_then(|(_, a)| a.take())
        {
            Some(a) => Outcome::Do(a),
            None => Outcome::Close,
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let inner_w = self
            .items
            .iter()
            .map(|(l, _)| width(l) + 6)
            .max()
            .unwrap_or(20)
            .max(self.title.len() + 4);
        let w = (inner_w as u16 + 2).min(area.width);
        let h = (self.items.len() as u16 + 4).min(area.height);
        let popup = area.centered(Constraint::Length(w), Constraint::Length(h));
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Menu));
        let block = frame_block(&self.title, theme::ACCENT);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let mut lines: Vec<Line> = Vec::new();
        for (i, (label, _)) in self.items.iter().enumerate() {
            let style = if i == self.selected {
                theme::selected()
            } else {
                Style::new()
            };
            lines.push(
                Line::from(vec![
                    Span::styled(format!(" {} ", i + 1), Style::new().fg(theme::ACCENT)),
                    Span::raw(label.clone()),
                ])
                .style(style),
            );
        }
        let [body, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        f.render_widget(Paragraph::new(lines), body);
        for i in 0..self.items.len().min(body.height as usize) {
            hits.add(
                Rect::new(body.x, body.y + i as u16, body.width, 1),
                Hit::Row(Pane::Menu, i),
            );
        }
        f.render_widget(
            Paragraph::new(key_hint(&[("Enter", "select"), ("Esc", "cancel")])),
            footer,
        );
    }
}

// -------------------------------------------------------------- message

pub struct MessagePopup {
    pub title: String,
    pub text: String,
    pub error: bool,
    pub scroll: u16,
}

impl MessagePopup {
    pub fn error(title: impl Into<String>, text: impl Into<String>) -> MessagePopup {
        MessagePopup {
            title: title.into(),
            text: text.into(),
            error: true,
            scroll: 0,
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => Outcome::Close,
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = self.scroll.saturating_add(1);
                Outcome::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let w = area.width.min(100).max(20.min(area.width));
        let text_h = wrapped_height(&self.text, w.saturating_sub(4) as usize) as u16;
        let h = (text_h + 4)
            .min(area.height.saturating_sub(2))
            .max(5.min(area.height));
        let popup = area.centered(Constraint::Length(w), Constraint::Length(h));
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Message));
        let color = if self.error {
            theme::ERR
        } else {
            theme::ACCENT
        };
        let block = frame_block(&self.title, color);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let [body, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        let max_scroll = text_h.saturating_sub(body.height);
        self.scroll = self.scroll.min(max_scroll);
        f.render_widget(
            Paragraph::new(self.text.clone())
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            Rect::new(
                body.x + 1,
                body.y,
                body.width.saturating_sub(2),
                body.height,
            ),
        );
        draw_scrollbar(
            f,
            hits,
            Pane::Message,
            popup,
            text_h as usize,
            body.height as usize,
            self.scroll as usize,
        );
        f.render_widget(
            Paragraph::new(key_hint(&[("Esc/Enter", "close"), ("j/k", "scroll")])),
            Rect::new(footer.x + 1, footer.y, footer.width.saturating_sub(1), 1),
        );
    }
}

// ----------------------------------------------------------------- help

pub struct HelpPopup {
    pub scroll: u16,
}

const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Global",
        &[
            (
                "1-7 / H / L",
                "switch tab (Changes, History, Branches, Stashes, Conflicts, Settings, GitHub)",
            ),
            (
                "b",
                "branch switcher (fuzzy search, create, remote tracking)",
            ),
            (
                "f / p / P",
                "fetch / pull / push (push sets upstream automatically)",
            ),
            ("w", "toggle the diff layout: unified / side-by-side"),
            ("z", "toggle unchanged lines: folded / show the whole file"),
            (
                "< >  [ ]  =",
                "resize panes: left pane narrower / wider, history file list shorter / taller, reset",
            ),
            ("r", "refresh   (status also refreshes automatically)"),
            ("O", "open another repository"),
            ("?", "this help"),
            ("q / Ctrl+C", "quit"),
        ],
    ),
    (
        "Mouse",
        &[
            (
                "click",
                "select a row, switch tab, focus a pane, pick a hunk in a diff",
            ),
            (
                "double-click",
                "stage a file · zoom a commit · switch branch · open a conflict file",
            ),
            (
                "wheel",
                "scroll the list or diff under the pointer (Shift+wheel or Alt+wheel: sideways)",
            ),
            (
                "scrollbar",
                "click or drag the bar on the right edge of any list or diff, and on the bottom edge of a diff with long lines",
            ),
            (
                "diff header",
                "click `w unified` / `z folded` to change the global diff options",
            ),
            (
                "border",
                "drag the border between two panes to resize them (double-click resets it)",
            ),
        ],
    ),
    (
        "Changes",
        &[
            ("j k / ↑ ↓", "select file       PgUp/PgDn  scroll the diff"),
            (
                "Space",
                "stage / unstage file    a  stage all files    u  unstage all files",
            ),
            (
                "Enter / l",
                "focus diff: j/k scroll, ← → sideways, n/N hunk, Space stage hunk, a / u stage / unstage the whole file, d discard hunk",
            ),
            (
                "c",
                "commit...   (offers to stage everything if nothing is staged; Ctrl+S commits, Ctrl+T amends)",
            ),
            ("A", "amend last commit"),
            ("d / D", "discard file / discard everything"),
            ("s", "stash changes (includes untracked files)"),
            (
                "e",
                "open file in $VISUAL / $EDITOR, else vim, else vi (inside the diff: at the selected hunk)",
            ),
        ],
    ),
    (
        "History",
        &[
            (
                "j k g G",
                "move through commits (graph is loaded on demand)",
            ),
            ("Tab", "focus graph → files → diff"),
            ("Enter", "zoom the commit/diff panel"),
            ("a", "toggle all branches / current branch only"),
            (
                "/  n  N",
                "search subject, author, hash   next / previous match",
            ),
            (
                "c",
                "checkout commit (detached HEAD)     B  new branch here",
            ),
            (
                "t",
                "tag commit    C cherry-pick    v revert    R reset menu",
            ),
            (
                "y",
                "copy the full commit hash to the clipboard (OSC 52); from any pane, or click the hash or the y chip",
            ),
            (
                "Y",
                "copy the full hash of the parent (a merge asks which one), or click a parent on the Parents line",
            ),
            (
                "e",
                "in the diff: open the file at the selected hunk (the work-tree copy, so the line can be off)",
            ),
        ],
    ),
    (
        "Branches",
        &[
            (
                "Enter",
                "switch to branch (offers to stash local changes if needed)",
            ),
            ("n", "new branch from selection      e  rename"),
            ("d", "delete branch / tag / remote branch"),
            (
                "m",
                "merge selection into current   R  rebase current onto it",
            ),
            ("/", "filter list"),
            (
                "y",
                "copy the commit hash to the clipboard (OSC 52), or click the hash or the y chip",
            ),
        ],
    ),
    (
        "Stashes",
        &[
            ("n", "new stash         a  apply (keep)"),
            ("Enter / o", "pop (apply and drop)      d  drop"),
            ("B", "create a branch from the stash"),
            (
                "e",
                "in the diff: open the file at the selected hunk (the work-tree copy, so the line can be off)",
            ),
        ],
    ),
    (
        "Settings",
        &[
            ("j k", "move between settings"),
            (
                "Enter",
                "edit a value / toggle an option / fetch the selected remote",
            ),
            ("h l", "previous / next choice for diff options"),
            ("e  x", "edit / remove an identity value or remote URL"),
            ("a", "add a remote       R  rename       d  remove"),
        ],
    ),
    (
        "GitHub  (needs gh, logged in, with a GitHub remote)",
        &[
            (
                ", .",
                "previous / next section: pull requests, issues, actions",
            ),
            ("j k  Enter", "move / focus the right pane (Esc goes back)"),
            ("s  a  /", "state / scope filter, search"),
            (
                "end of list",
                "loads the next 100 when the title says (100+)",
            ),
            (
                "Ctrl+R  F5",
                "refresh pull requests, issues and actions (r also refreshes git)",
            ),
            ("Pull requests", ""),
            (
                "c  n",
                "check out the pull request / open a new one (pushes first)",
            ),
            ("m  v  C", "merge (asks how)  /  review  /  comment"),
            (
                "e  x  R  u",
                "edit  /  close or reopen  /  ready or draft  /  update branch",
            ),
            ("d  Tab", "show the diff / flip between diff and overview"),
            (
                "e (diff)",
                "open the file at the selected hunk (the work-tree copy); on the list and overview e edits the pull request",
            ),
            ("Issues", ""),
            ("n  C  x", "new issue  /  comment  /  close or reopen"),
            ("B  e", "create and check out a branch for it  /  edit"),
            ("Actions", ""),
            ("v", "show the log (Esc goes back to the jobs)"),
            ("R  F  X", "re-run  /  re-run failed jobs  /  cancel"),
            ("W", "start a workflow on the current branch"),
            ("o  y", "open in the browser / copy the link (all sections)"),
        ],
    ),
    (
        "Conflicts",
        &[
            ("j k", "file list / conflicts (in the document)"),
            ("Enter / l", "open the conflict document"),
            (
                "o t b x",
                "take current(ours) / incoming(theirs) / both / neither",
            ),
            (
                "u",
                "undo resolution of the hunk     s  save and stage the file",
            ),
            ("O / T", "take the whole file from ours / theirs"),
            (
                "a / x",
                "(list) keep file / remove file for delete conflicts",
            ),
            ("e", "edit the file in your editor"),
            (
                "C / A / S",
                "continue / abort / skip the merge, rebase, cherry-pick or revert",
            ),
        ],
    ),
];

impl HelpPopup {
    fn lines() -> Vec<Line<'static>> {
        let mut out: Vec<Line> = Vec::new();
        for (section, keys) in HELP {
            out.push(Line::styled(
                format!(" {section}"),
                Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
            ));
            for (k, d) in *keys {
                out.push(Line::from(vec![
                    Span::styled(format!("  {k:<14}"), Style::new().fg(Color::Yellow)),
                    Span::raw(d.to_string()),
                ]));
            }
            out.push(Line::raw(""));
        }
        out
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => {
                Outcome::Close
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = self.scroll.saturating_add(1);
                Outcome::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                Outcome::Stay
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(10);
                Outcome::Stay
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(10);
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let popup = area.centered(
            Constraint::Length(area.width.min(104)),
            Constraint::Length(area.height.min(40)),
        );
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Help));
        let block = frame_block("cGit keys", theme::ACCENT);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let [body, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        let lines = HelpPopup::lines();
        let total_lines = lines.len();
        self.scroll = self
            .scroll
            .min((lines.len() as u16).saturating_sub(body.height));
        f.render_widget(Paragraph::new(lines).scroll((self.scroll, 0)), body);
        draw_scrollbar(
            f,
            hits,
            Pane::Help,
            popup,
            total_lines,
            body.height as usize,
            self.scroll as usize,
        );
        f.render_widget(
            Paragraph::new(key_hint(&[("j/k PgUp/PgDn", "scroll"), ("Esc/?", "close")])),
            Rect::new(footer.x + 1, footer.y, footer.width.saturating_sub(1), 1),
        );
    }
}

// --------------------------------------------------------------- commit

pub struct CommitPopup {
    pub editor: Editor,
    pub amend: bool,
    pub staged: usize,
    pub branch: String,
    pub last_message: String,
    pub error: Option<String>,
}

impl CommitPopup {
    pub fn new(staged: usize, branch: &str, amend: bool, last_message: String) -> CommitPopup {
        let initial = if amend {
            last_message.clone()
        } else {
            String::new()
        };
        CommitPopup {
            editor: Editor::multi(&initial),
            amend,
            staged,
            branch: branch.to_string(),
            last_message,
            error: None,
        }
    }

    /// Subject, blank line, body.
    pub fn message(&self) -> String {
        let text = self.editor.text();
        let mut lines = text.lines();
        let subject = lines.next().unwrap_or("").trim().to_string();
        let body = lines.collect::<Vec<_>>().join("\n");
        let body = body.trim();
        if body.is_empty() {
            subject
        } else {
            format!("{subject}\n\n{body}")
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Char('s') if ctrl => self.submit(),
            KeyCode::Enter if alt => self.submit(),
            KeyCode::Char('t') if ctrl => {
                self.amend = !self.amend;
                if self.amend && self.editor.is_blank() {
                    let last = self.last_message.clone();
                    self.editor.set_text(&last);
                }
                Outcome::Stay
            }
            _ => {
                self.error = None;
                self.editor.handle_key(key);
                Outcome::Stay
            }
        }
    }

    fn submit(&mut self) -> Outcome {
        let message = self.message();
        if message.trim().is_empty() {
            self.error = Some("The commit summary cannot be empty".to_string());
            return Outcome::Stay;
        }
        Outcome::Do(Action::Commit {
            message,
            amend: self.amend,
        })
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let popup = area.centered(
            Constraint::Length(area.width.min(90)),
            Constraint::Length(area.height.min(20)),
        );
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Dialog));
        let title = if self.amend {
            format!("Amend last commit on {}", self.branch)
        } else {
            format!("Commit to {} · {} staged", self.branch, self.staged)
        };
        let block = frame_block(&title, theme::OK);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let [info, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        let summary_len = self
            .editor
            .lines
            .first()
            .map(|l| l.chars().count())
            .unwrap_or(0);
        let count_style = if summary_len > 72 {
            Style::new().fg(theme::ERR)
        } else {
            theme::muted()
        };
        let mut spans = vec![
            Span::styled(" Summary on the first line, details below ", theme::muted()),
            Span::styled(format!(" {summary_len}/72"), count_style),
        ];
        if let Some(e) = &self.error {
            spans.push(Span::styled(
                format!("   ✗ {e}"),
                Style::new().fg(theme::ERR),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), info);

        let ed = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.editor
            .render(f, ed, Style::new(), "Describe your changes…");

        let amend = if self.amend {
            "amend: ON"
        } else {
            "amend: off"
        };
        f.render_widget(
            Paragraph::new(key_hint(&[
                ("Ctrl+S", "commit"),
                ("Ctrl+T", amend),
                ("Esc", "cancel"),
            ])),
            Rect::new(footer.x + 1, footer.y, footer.width.saturating_sub(1), 1),
        );
    }
}

// ----------------------------------------------------------------- body text

pub struct BodyPopup {
    pub title: String,
    pub hint: String,
    pub editor: Editor,
    pub allow_empty: bool,
    pub error: Option<String>,
    pub make: Box<dyn Fn(String) -> Action>,
}

impl BodyPopup {
    pub fn new(
        title: impl Into<String>,
        hint: impl Into<String>,
        initial: &str,
        make: impl Fn(String) -> Action + 'static,
    ) -> BodyPopup {
        BodyPopup {
            title: title.into(),
            hint: hint.into(),
            editor: Editor::multi(initial),
            allow_empty: false,
            error: None,
            make: Box::new(make),
        }
    }

    pub fn allow_empty(mut self) -> BodyPopup {
        self.allow_empty = true;
        self
    }

    fn on_key(&mut self, key: KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Char('s') if ctrl => self.submit(),
            KeyCode::Enter if alt => self.submit(),
            _ => {
                self.error = None;
                self.editor.handle_key(key);
                Outcome::Stay
            }
        }
    }

    fn submit(&mut self) -> Outcome {
        let text = self.editor.text().trim().to_string();
        if text.is_empty() && !self.allow_empty {
            self.error = Some("This cannot be empty".to_string());
            return Outcome::Stay;
        }
        Outcome::Do((self.make)(text))
    }

    fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let popup = area.centered(
            Constraint::Length(area.width.min(90)),
            Constraint::Length(area.height.min(18)),
        );
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Dialog));
        let block = frame_block(&self.title, theme::ACCENT);
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let [info, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        let mut spans = vec![Span::styled(format!(" {}", self.hint), theme::muted())];
        if let Some(e) = &self.error {
            spans.push(Span::styled(
                format!("   ✗ {e}"),
                Style::new().fg(theme::ERR),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), info);
        let ed = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.editor.render(f, ed, Style::new(), "Type here…");
        f.render_widget(
            Paragraph::new(key_hint(&[("Ctrl+S", "send"), ("Esc", "cancel")])),
            Rect::new(footer.x + 1, footer.y, footer.width.saturating_sub(1), 1),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(c: char, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), m)
    }

    #[test]
    fn commit_message_is_normalised() {
        let mut p = CommitPopup::new(1, "main", false, String::new());
        p.editor
            .set_text("  Fix bug \nbody line 1\n\nbody line 2\n\n");
        assert_eq!(p.message(), "Fix bug\n\nbody line 1\n\nbody line 2");
        p.editor.set_text("only subject");
        assert_eq!(p.message(), "only subject");
    }

    #[test]
    fn empty_commit_is_rejected_and_ctrl_s_submits() {
        let mut p = CommitPopup::new(1, "main", false, String::new());
        assert!(matches!(
            p.on_key(press('s', KeyModifiers::CONTROL)),
            Outcome::Stay
        ));
        assert!(p.error.is_some());
        for c in "hi".chars() {
            p.on_key(press(c, KeyModifiers::NONE));
        }
        match p.on_key(press('s', KeyModifiers::CONTROL)) {
            Outcome::Do(Action::Commit { message, amend }) => {
                assert_eq!(message, "hi");
                assert!(!amend);
            }
            _ => panic!("expected commit"),
        }
    }

    #[test]
    fn amend_toggle_prefills_last_message() {
        let mut p = CommitPopup::new(0, "main", false, "previous msg".to_string());
        p.on_key(press('t', KeyModifiers::CONTROL));
        assert!(p.amend);
        assert_eq!(p.editor.text(), "previous msg");
    }

    #[test]
    fn body_popup_sends_the_trimmed_text_and_refuses_nothing() {
        let mut p = BodyPopup::new("t", "h", "", |text| {
            assert_eq!(text, "line one\nline two");
            Action::Quit
        });
        assert!(matches!(
            p.on_key(press('s', KeyModifiers::CONTROL)),
            Outcome::Stay
        ));
        assert!(p.error.is_some(), "an empty body is refused");
        p.editor.set_text("\nline one\nline two\n\n");
        assert!(matches!(
            p.on_key(press('s', KeyModifiers::CONTROL)),
            Outcome::Do(Action::Quit)
        ));
        let mut empty_ok = BodyPopup::new("t", "h", "", |_| Action::Quit).allow_empty();
        assert!(matches!(
            empty_ok.on_key(press('s', KeyModifiers::CONTROL)),
            Outcome::Do(_)
        ));
        assert!(matches!(
            empty_ok.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Outcome::Close
        ));
    }

    #[test]
    fn confirm_yes_and_no() {
        let mut c = ConfirmPopup::new("t", "m", Action::Quit);
        assert!(matches!(
            c.on_key(press('n', KeyModifiers::NONE)),
            Outcome::Close
        ));
        let mut c = ConfirmPopup::new("t", "m", Action::Quit);
        assert!(matches!(
            c.on_key(press('y', KeyModifiers::NONE)),
            Outcome::Do(Action::Quit)
        ));
    }

    #[test]
    fn menu_number_shortcut() {
        let mut m = MenuPopup::new(
            "t",
            vec![("a".into(), Action::Quit), ("b".into(), Action::Quit)],
        );
        assert!(matches!(
            m.on_key(press('2', KeyModifiers::NONE)),
            Outcome::Do(_)
        ));
    }
}
