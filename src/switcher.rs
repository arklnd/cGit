//! The branch switcher: a fuzzy searchable popup with a custom list widget.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Widget};

use crate::action::{Action, GitCmd, switch_cmd};
use crate::editor::Editor;
use crate::git::{Branch, BranchKind};
use crate::hits::{Hit, Hits, Pane};
use crate::listview::draw_scrollbar;
use crate::popup::Outcome;
use crate::theme;
use crate::util::{fuzzy_match, truncate, width};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    All,
    Local,
    Remote,
    Tags,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::Local, Filter::Remote, Filter::Tags];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Local => "Local",
            Filter::Remote => "Remote",
            Filter::Tags => "Tags",
        }
    }

    fn next(self, step: isize) -> Filter {
        let i = Filter::ALL.iter().position(|f| *f == self).unwrap_or(0) as isize;
        Filter::ALL[(i + step).rem_euclid(4) as usize]
    }

    fn accepts(self, kind: BranchKind) -> bool {
        matches!(
            (self, kind),
            (Filter::All, _)
                | (Filter::Local, BranchKind::Local)
                | (Filter::Remote, BranchKind::Remote)
                | (Filter::Tags, BranchKind::Tag)
        )
    }
}

struct Item {
    branch: Branch,
    /// A local branch with the same name already exists (for remote refs).
    has_local: bool,
}

struct Match {
    item: usize,
    score: i32,
    positions: Vec<usize>,
}

pub struct Switcher {
    items: Vec<Item>,
    query: Editor,
    filter: Filter,
    matches: Vec<Match>,
    create_row: bool,
    selected: usize,
    offset: usize,
    list_height: usize,
}

impl Switcher {
    pub fn new(branches: &[Branch]) -> Switcher {
        let items = branches
            .iter()
            .map(|b| Item {
                has_local: b.kind == BranchKind::Remote
                    && branches
                        .iter()
                        .any(|o| o.kind == BranchKind::Local && o.name == b.local_name()),
                branch: b.clone(),
            })
            .collect();
        let mut s = Switcher {
            items,
            query: Editor::single(""),
            filter: Filter::All,
            matches: Vec::new(),
            create_row: false,
            selected: 0,
            offset: 0,
            list_height: 10,
        };
        s.refilter();
        s
    }

    fn row_count(&self) -> usize {
        self.matches.len() + usize::from(self.create_row)
    }

    fn refilter(&mut self) {
        let q = self.query.text();
        let q = q.trim();
        self.matches.clear();
        for (i, it) in self.items.iter().enumerate() {
            let b = &it.branch;
            if !self.filter.accepts(b.kind) {
                continue;
            }
            // `origin/x` is redundant next to a local `x` unless browsing remotes
            if self.filter == Filter::All && it.has_local {
                continue;
            }
            let Some((score, positions)) = fuzzy_match(q, &b.name) else {
                continue;
            };
            let group = match b.kind {
                BranchKind::Local => 3000,
                BranchKind::Remote => 2000,
                BranchKind::Tag => 1000,
            };
            let score = if q.is_empty() {
                group + if b.is_head { 5000 } else { 0 } - i as i32
            } else {
                score
                    + match b.kind {
                        BranchKind::Local => 40,
                        BranchKind::Remote => 20,
                        BranchKind::Tag => 0,
                    }
            };
            self.matches.push(Match {
                item: i,
                score,
                positions,
            });
        }
        self.matches.sort_by_key(|m| std::cmp::Reverse(m.score));
        self.create_row = !q.is_empty()
            && !self
                .items
                .iter()
                .any(|it| it.branch.kind == BranchKind::Local && it.branch.name == q);
        self.selected = 0;
        self.offset = 0;
    }

    fn move_by(&mut self, delta: isize) {
        let n = self.row_count();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Enter => self.choose(),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => self.step(-1),
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => self.step(1),
            KeyCode::PageUp => self.step(-(self.list_height as isize)),
            KeyCode::PageDown => self.step(self.list_height as isize),
            KeyCode::Tab => self.cycle(1),
            KeyCode::BackTab => self.cycle(-1),
            _ => {
                if self.query.handle_key(key) {
                    self.refilter();
                }
                Outcome::Stay
            }
        }
    }

    /// A click on row `idx`: switch right away, like a branch list in a GUI.
    pub fn click_row(&mut self, idx: usize) -> Outcome {
        if idx >= self.row_count() {
            return Outcome::Stay;
        }
        self.selected = idx;
        self.choose()
    }

    /// Mouse wheel: move the highlight.
    pub fn wheel(&mut self, delta: isize) {
        self.move_by(delta);
    }

    fn step(&mut self, d: isize) -> Outcome {
        self.move_by(d);
        Outcome::Stay
    }

    fn cycle(&mut self, d: isize) -> Outcome {
        self.filter = self.filter.next(d);
        self.refilter();
        Outcome::Stay
    }

    fn choose(&mut self) -> Outcome {
        if self.selected < self.matches.len() {
            let item = &self.items[self.matches[self.selected].item];
            if item.branch.is_head {
                return Outcome::Close;
            }
            return Outcome::Do(Action::Git(switch_cmd(&item.branch, item.has_local)));
        }
        if self.create_row {
            let name = self.query.text().trim().to_string();
            return Outcome::Do(Action::Git(
                GitCmd::new(
                    format!("Created and switched to '{name}'"),
                    &["switch", "-c"],
                )
                .arg(name),
            ));
        }
        Outcome::Stay
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, hits: &mut Hits) {
        let popup = area.centered(
            Constraint::Length(area.width.min(96)),
            Constraint::Length(area.height.min(30)),
        );
        f.render_widget(Clear, popup);
        hits.add(popup, Hit::Area(Pane::Switcher));
        let title = format!(" Switch branch · {} ", self.row_count());
        let block = Block::bordered()
            .title(Line::styled(
                title,
                Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
            ))
            .border_style(Style::new().fg(theme::ACCENT));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let [input, chips, sep, list, sep2, preview, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        // query
        f.render_widget(
            Paragraph::new(Span::styled("› ", Style::new().fg(theme::ACCENT))),
            input,
        );
        let q_area = Rect::new(input.x + 2, input.y, input.width.saturating_sub(2), 1);
        self.query.render(
            f,
            q_area,
            Style::new(),
            "type to search branches, tags… or a new branch name",
        );

        // filter chips
        let mut spans: Vec<Span> = Vec::new();
        for flt in Filter::ALL {
            let count = self
                .items
                .iter()
                .filter(|i| flt.accepts(i.branch.kind))
                .count();
            let label = format!(" {} {} ", flt.label(), count);
            spans.push(if flt == self.filter {
                Span::styled(
                    label,
                    Style::new()
                        .fg(Color::Black)
                        .bg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(label, theme::muted())
            });
            spans.push(Span::raw(" "));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), chips);

        let rule = "─".repeat(inner.width as usize);
        f.render_widget(
            Paragraph::new(Span::styled(rule.clone(), theme::muted())),
            sep,
        );
        f.render_widget(Paragraph::new(Span::styled(rule, theme::muted())), sep2);

        // keep selection visible
        self.list_height = list.height as usize;
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + self.list_height {
            self.offset = self.selected + 1 - self.list_height;
        }
        f.render_widget(SwitcherList { sw: self }, list);
        let visible = self
            .row_count()
            .saturating_sub(self.offset)
            .min(self.list_height);
        for n in 0..visible {
            hits.add(
                Rect::new(list.x, list.y + n as u16, list.width, 1),
                Hit::Row(Pane::Switcher, self.offset + n),
            );
        }
        draw_scrollbar(
            f,
            hits,
            Pane::Switcher,
            popup,
            self.row_count(),
            self.list_height,
            self.offset,
        );

        // preview of the highlighted entry
        let preview_line = if self.selected < self.matches.len() {
            let b = &self.items[self.matches[self.selected].item].branch;
            Line::from(vec![
                Span::styled(format!("{} ", b.sha), Style::new().fg(Color::Yellow)),
                Span::raw(truncate(
                    &b.subject,
                    inner.width.saturating_sub(40) as usize,
                )),
                Span::styled(format!("  — {}, {}", b.author, b.rel_date), theme::muted()),
            ])
        } else if self.create_row {
            Line::styled(
                "Create a new branch from the current HEAD and switch to it",
                theme::muted(),
            )
        } else {
            Line::styled("No matching branches", theme::muted())
        };
        f.render_widget(Paragraph::new(preview_line), preview);

        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("↑↓", Style::new().fg(theme::ACCENT)),
                Span::styled(" move  ", theme::muted()),
                Span::styled("Enter", Style::new().fg(theme::ACCENT)),
                Span::styled(" switch  ", theme::muted()),
                Span::styled("Tab", Style::new().fg(theme::ACCENT)),
                Span::styled(" filter  ", theme::muted()),
                Span::styled("Esc", Style::new().fg(theme::ACCENT)),
                Span::styled(" cancel", theme::muted()),
            ])),
            hint,
        );
    }
}

/// Custom widget: draws the matching rows with highlighted match characters.
struct SwitcherList<'a> {
    sw: &'a Switcher,
}

impl Widget for SwitcherList<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let sw = self.sw;
        let w = area.width as usize;
        if sw.row_count() == 0 {
            buf.set_string(area.x + 1, area.y, "No branches", theme::muted());
            return;
        }
        for (row, idx) in (sw.offset..sw.row_count())
            .take(area.height as usize)
            .enumerate()
        {
            let y = area.y + row as u16;
            let selected = idx == sw.selected;
            let base = if selected {
                theme::selected()
            } else {
                Style::new()
            };
            buf.set_style(Rect::new(area.x, y, area.width, 1), base);

            if idx >= sw.matches.len() {
                let name = sw.query.text();
                buf.set_stringn(
                    area.x + 1,
                    y,
                    format!("+ Create branch “{}”", name.trim()),
                    w.saturating_sub(2),
                    base.fg(theme::OK),
                );
                continue;
            }

            let m = &sw.matches[idx];
            let b = &sw.items[m.item].branch;
            let (marker, kind_color) = match b.kind {
                BranchKind::Local => (if b.is_head { "●" } else { " " }, Color::Green),
                BranchKind::Remote => (" ", Color::Magenta),
                BranchKind::Tag => (" ", Color::Yellow),
            };
            let tag = match b.kind {
                BranchKind::Local => "",
                BranchKind::Remote => "remote ",
                BranchKind::Tag => "tag ",
            };

            // right hand info, e.g. "↑1 ↓2  3 days ago  a1b2c3d"
            let mut right = String::new();
            if b.ahead > 0 {
                right.push_str(&format!("↑{} ", b.ahead));
            }
            if b.behind > 0 {
                right.push_str(&format!("↓{} ", b.behind));
            }
            if b.gone {
                right.push_str("gone ");
            }
            right.push_str(&format!(" {}  {}", b.rel_date, b.sha));
            let right_w = width(&right);

            let mut x = area.x + 1;
            buf.set_string(x, y, marker, base.fg(Color::Green));
            x += 2;
            if !tag.is_empty() {
                buf.set_string(x, y, tag, base.fg(kind_color));
                x += width(tag) as u16;
            }
            let name_budget = w.saturating_sub((x - area.x) as usize + right_w + 2);
            let name = truncate(&b.name, name_budget);
            for (ci, c) in name.chars().enumerate() {
                let hit = m.positions.contains(&ci);
                let style = if hit {
                    base.fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                } else if b.is_head {
                    base.fg(Color::Green).add_modifier(Modifier::BOLD)
                } else {
                    base
                };
                buf.set_string(x, y, c.to_string(), style);
                x += unicode_width::UnicodeWidthChar::width(c).unwrap_or(1) as u16;
            }
            let rx = (area.x + area.width).saturating_sub(right_w as u16 + 1);
            if rx > x {
                buf.set_string(rx, y, &right, base.fg(theme::MUTED));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::branches::parse_branches;

    fn sample() -> Vec<Branch> {
        let raw = [
            "refs/heads/main\x1fmain\x1f*\x1f\x1f\x1faaaaaaa\x1f1 day ago\x1fInit\x1fA",
            "refs/heads/feature/login\x1ffeature/login\x1f \x1f\x1f\x1fbbbbbbb\x1f2 days ago\x1fLogin\x1fB",
            "refs/remotes/origin/main\x1forigin/main\x1f \x1f\x1f\x1faaaaaaa\x1f1 day ago\x1fInit\x1fA",
            "refs/remotes/origin/release\x1forigin/release\x1f \x1f\x1f\x1fccccccc\x1f3 days ago\x1fRel\x1fC",
            "refs/tags/v1\x1fv1\x1f \x1f\x1f\x1fddddddd\x1f4 days ago\x1fTag\x1fD",
        ]
        .join("\n");
        parse_branches(&raw)
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn default_order_current_first_and_hides_duplicates() {
        let s = Switcher::new(&sample());
        let names: Vec<_> = s
            .matches
            .iter()
            .map(|m| s.items[m.item].branch.name.as_str())
            .collect();
        assert_eq!(names, vec!["main", "feature/login", "origin/release", "v1"]);
    }

    #[test]
    fn typing_filters_and_offers_create() {
        let mut s = Switcher::new(&sample());
        for c in "login".chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(s.matches.len(), 1);
        assert!(s.create_row);
        assert_eq!(s.row_count(), 2);
        match s.on_key(key(KeyCode::Enter)) {
            Outcome::Do(Action::Git(cmd)) => assert_eq!(cmd.args, vec!["switch", "feature/login"]),
            _ => panic!("expected switch"),
        }
    }

    #[test]
    fn create_row_runs_switch_dash_c() {
        let mut s = Switcher::new(&sample());
        for c in "brand-new".chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(s.matches.len(), 0);
        match s.on_key(key(KeyCode::Enter)) {
            Outcome::Do(Action::Git(cmd)) => {
                assert_eq!(cmd.args, vec!["switch", "-c", "brand-new"])
            }
            _ => panic!("expected create"),
        }
    }

    #[test]
    fn remote_branch_creates_tracking_branch() {
        let mut s = Switcher::new(&sample());
        s.on_key(key(KeyCode::Tab));
        s.on_key(key(KeyCode::Tab));
        assert_eq!(s.filter, Filter::Remote);
        for c in "rele".chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        match s.on_key(key(KeyCode::Enter)) {
            Outcome::Do(Action::Git(cmd)) => {
                assert_eq!(cmd.args, vec!["switch", "--track", "origin/release"])
            }
            _ => panic!("expected tracking switch"),
        }
    }

    #[test]
    fn enter_on_current_branch_just_closes() {
        let mut s = Switcher::new(&sample());
        assert!(matches!(s.on_key(key(KeyCode::Enter)), Outcome::Close));
    }
}
