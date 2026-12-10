use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::git::diff::{Diff, LineKind};
use crate::hits::{Hit, Hits, Pane};
use crate::listview::draw_scrollbar;
use crate::settings::{DiffLayout, Unchanged};
use crate::theme;
use crate::util::{slice_width, width};

/// Below this width two columns would be unreadable, so the unified layout is used instead.
pub const MIN_SIDE_BY_SIDE_WIDTH: usize = 70;

/// Display preferences handed to every render call.
#[derive(Clone, Copy, Debug)]
pub struct ViewOpts {
    pub layout: DiffLayout,
    pub unchanged: Unchanged,
    pub tab_width: usize,
}

/// One display row of the side-by-side layout. Indices point into `Diff::lines`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SbsRow {
    /// Spans both columns (file and hunk headers).
    Full(usize),
    /// Old line on the left, new line on the right. Context lines appear on both sides.
    Pair(Option<usize>, Option<usize>),
}

impl SbsRow {
    fn first(self) -> usize {
        match self {
            SbsRow::Full(i) => i,
            SbsRow::Pair(a, b) => a.into_iter().chain(b).min().unwrap_or(0),
        }
    }
}

/// Lay a diff out in two columns: runs of removed lines are paired with the added lines
/// that replace them, the surplus on either side is left blank on the other.
pub fn build_rows(diff: &Diff) -> Vec<SbsRow> {
    let lines = &diff.lines;
    let mut rows = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        match lines[i].kind {
            LineKind::Meta => {
                let raw = &lines[i].raw;
                // the `---`/`+++`/`index` lines add noise in a two column view
                if !(raw.starts_with("index ")
                    || raw.starts_with("--- ")
                    || raw.starts_with("+++ "))
                {
                    rows.push(SbsRow::Full(i));
                }
                i += 1;
            }
            LineKind::Hunk | LineKind::NoNewline => {
                rows.push(SbsRow::Full(i));
                i += 1;
            }
            LineKind::Context => {
                rows.push(SbsRow::Pair(Some(i), Some(i)));
                i += 1;
            }
            LineKind::Del | LineKind::Add => {
                let mut dels = Vec::new();
                let mut adds = Vec::new();
                while i < lines.len() && lines[i].kind == LineKind::Del {
                    dels.push(i);
                    i += 1;
                }
                while i < lines.len() && lines[i].kind == LineKind::Add {
                    adds.push(i);
                    i += 1;
                }
                for k in 0..dels.len().max(adds.len()) {
                    rows.push(SbsRow::Pair(dels.get(k).copied(), adds.get(k).copied()));
                }
            }
        }
    }
    rows
}

#[derive(Default)]
pub struct DiffView {
    pub diff: Diff,
    /// Top row. Counts diff lines in the unified layout and display rows in side-by-side.
    pub scroll: usize,
    pub hscroll: usize,
    /// Selected hunk (for navigation and hunk staging).
    pub hunk: usize,
    /// Viewport size of the last render.
    pub height: usize,
    pub width: usize,
    /// The content area of the last render (for mapping clicks to lines).
    pub inner: Rect,
    pub message: Option<String>,
    /// When set the text holds the whole file and is split into change blocks with this much
    /// context, so hunk navigation and staging keep working.
    pub group_context: Option<usize>,
    rows: Vec<SbsRow>,
    /// Which layout the last render used; decides what `scroll` counts.
    shown_side_by_side: bool,
}

impl DiffView {
    pub fn set_text(&mut self, text: &str, keep_position: bool) {
        self.diff = Diff::parse(text);
        if let Some(ctx) = self.group_context {
            self.diff.regroup(ctx);
        }
        self.rows = build_rows(&self.diff);
        self.message = None;
        if keep_position {
            self.hunk = self.hunk.min(self.diff.hunks.len().saturating_sub(1));
            self.scroll = self.scroll.min(self.max_scroll());
        } else {
            self.scroll = 0;
            self.hscroll = 0;
            self.hunk = 0;
        }
    }

    pub fn set_message(&mut self, msg: impl Into<String>) {
        self.diff = Diff::default();
        self.rows.clear();
        self.message = Some(msg.into());
        self.scroll = 0;
        self.hscroll = 0;
        self.hunk = 0;
    }

    #[cfg(test)]
    pub fn is_side_by_side(&self) -> bool {
        self.shown_side_by_side
    }

    fn display_len(&self) -> usize {
        if self.shown_side_by_side {
            self.rows.len()
        } else {
            self.diff.lines.len()
        }
    }

    /// Display row that shows diff line `line`.
    fn to_row(&self, line: usize) -> usize {
        if self.shown_side_by_side {
            self.rows.partition_point(|r| r.first() < line)
        } else {
            line
        }
    }

    /// First diff line shown on display row `row`.
    fn to_line(&self, row: usize) -> usize {
        if self.shown_side_by_side {
            self.rows
                .get(row)
                .map(|r| r.first())
                .unwrap_or(self.diff.lines.len())
        } else {
            row
        }
    }

    fn max_scroll(&self) -> usize {
        self.display_len().saturating_sub(self.height.max(1))
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let next = (self.scroll as isize + delta).max(0) as usize;
        self.scroll = next.min(self.max_scroll());
        self.sync_hunk_to_scroll();
    }

    pub fn page(&mut self, dir: isize) {
        let step = (self.height.max(2) as isize - 2).max(1);
        self.scroll_by(dir * step);
    }

    pub fn half_page(&mut self, dir: isize) {
        let step = (self.height.max(2) as isize / 2).max(1);
        self.scroll_by(dir * step);
    }

    pub fn top(&mut self) {
        self.scroll = 0;
        self.hunk = 0;
    }

    pub fn bottom(&mut self) {
        self.scroll = self.max_scroll();
        self.sync_hunk_to_scroll();
    }

    pub fn hscroll_by(&mut self, delta: isize) {
        self.hscroll = (self.hscroll as isize + delta).max(0) as usize;
    }

    fn sync_hunk_to_scroll(&mut self) {
        let top = self.to_line(self.scroll);
        let bottom = self.to_line(self.scroll + self.height);
        if let Some(i) = self.diff.hunks.iter().rposition(|h| h.start <= top) {
            self.hunk = i;
        } else if !self.diff.hunks.is_empty() {
            self.hunk = 0;
        }
        // if the selected hunk is entirely below the viewport pick the first visible one
        if let Some(h) = self.diff.hunks.get(self.hunk)
            && h.start >= bottom
        {
            self.hunk = self
                .diff
                .hunks
                .iter()
                .position(|h| h.start >= top)
                .unwrap_or(self.hunk);
        }
    }

    pub fn next_hunk(&mut self) {
        if self.diff.hunks.is_empty() {
            return;
        }
        if self.hunk + 1 < self.diff.hunks.len() {
            self.hunk += 1;
        }
        self.reveal_hunk();
    }

    pub fn prev_hunk(&mut self) {
        if self.hunk > 0 {
            self.hunk -= 1;
        }
        self.reveal_hunk();
    }

    fn reveal_hunk(&mut self) {
        if let Some(h) = self.diff.hunks.get(self.hunk) {
            self.scroll = self
                .to_row(h.start)
                .saturating_sub(1)
                .min(self.max_scroll());
        }
    }

    /// Jump to a position given as 0.0 (top) .. 1.0 (bottom), e.g. from the scrollbar.
    pub fn set_scroll_ratio(&mut self, ratio: f64) {
        self.scroll = (ratio.clamp(0.0, 1.0) * self.max_scroll() as f64).round() as usize;
        self.sync_hunk_to_scroll();
    }

    /// Select the hunk shown at screen row `row` of the diff (a mouse click).
    pub fn click_row(&mut self, row: usize) {
        let line = self.to_line(self.scroll + row);
        if let Some(i) = self
            .diff
            .hunks
            .iter()
            .position(|h| line >= h.start && line < h.end)
        {
            self.hunk = i;
        }
    }

    pub fn selected_patch(&self) -> Option<String> {
        self.diff.hunk_patch(self.hunk)
    }
}

/// Where a diff is drawn and what its clicks mean.
pub struct DiffSlot<'a> {
    pub hits: &'a mut Hits,
    pub pane: Pane,
}

pub fn render(
    f: &mut Frame,
    slot: DiffSlot,
    area: Rect,
    view: &mut DiffView,
    title: Line<'static>,
    focused: bool,
    opts: ViewOpts,
) {
    let DiffSlot { hits, pane } = slot;
    let plain = Block::bordered();
    let inner = plain.inner(area);
    view.height = inner.height as usize;
    view.width = inner.width as usize;
    view.inner = inner;

    // pick the layout first: it decides what `scroll` means
    let want_split = opts.layout == DiffLayout::SideBySide
        && !view.diff.combined
        && !view.diff.is_empty()
        && view.width >= MIN_SIDE_BY_SIDE_WIDTH;
    if want_split != view.shown_side_by_side {
        let top_line = view.to_line(view.scroll);
        view.shown_side_by_side = want_split;
        view.scroll = view.to_row(top_line);
    }

    let title_w = title.width();
    let block = Block::bordered()
        .title(title)
        .border_style(theme::border(focused));
    f.render_widget(block, area);
    hits.add(area, Hit::Area(pane));
    if !view.diff.is_empty() {
        draw_chips(f, hits, area, opts, want_split, title_w);
    }

    if view.diff.is_empty() {
        let msg = view
            .message
            .clone()
            .unwrap_or_else(|| "Nothing to show".to_string());
        let y = inner.height / 2;
        let r = Rect::new(
            inner.x,
            inner.y + y.min(inner.height.saturating_sub(1)),
            inner.width,
            1,
        );
        f.render_widget(
            Paragraph::new(Line::styled(msg, theme::muted())).alignment(Alignment::Center),
            r,
        );
        return;
    }

    view.scroll = view.scroll.min(view.max_scroll());
    let lines = if view.shown_side_by_side {
        side_by_side_lines(view, inner.width as usize, focused, opts.tab_width)
    } else {
        unified_lines(view, inner.width as usize, focused, opts.tab_width)
    };
    f.render_widget(Paragraph::new(lines), inner);
    draw_scrollbar(
        f,
        hits,
        pane,
        area,
        view.display_len(),
        view.height,
        view.scroll,
    );
}

/// `w unified · z folded` on the top border. These are the same two global options as in the
/// settings tab, offered here as shortcuts: click a chip or press its key.
fn draw_chips(
    f: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    opts: ViewOpts,
    split_now: bool,
    title_w: usize,
) {
    let layout = match (opts.layout, split_now) {
        (DiffLayout::SideBySide, true) => "side-by-side",
        (DiffLayout::SideBySide, false) => "unified (narrow)",
        (DiffLayout::Unified, _) => "unified",
    };
    let first = format!("w {layout}");
    let second = format!("z {}", opts.unchanged.view_label());
    let room = (area.width as usize).saturating_sub(2);
    for with_second in [true, false] {
        let text_w = 1 + width(&first) + if with_second { 3 + width(&second) } else { 0 } + 1;
        if title_w + text_w + 4 > room {
            continue;
        }
        let x0 = area.x + area.width - 1 - text_w as u16;
        let key = |k: &str| Span::styled(k.to_string(), Style::new().fg(theme::ACCENT));
        let rest = |t: &str| Span::styled(t.to_string(), theme::muted());
        let mut spans = vec![Span::raw(" "), key("w"), rest(&first[1..])];
        let first_rect = Rect::new(x0 + 1, area.y, width(&first) as u16, 1);
        hits.add(first_rect, Hit::Layout);
        if with_second {
            spans.push(rest(" · "));
            spans.push(key("z"));
            spans.push(rest(&second[1..]));
            let x = x0 + 1 + width(&first) as u16 + 3;
            hits.add(
                Rect::new(x, area.y, width(&second) as u16, 1),
                Hit::Unchanged,
            );
        }
        spans.push(Span::raw(" "));
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(x0, area.y, text_w as u16, 1),
        );
        return;
    }
}

fn clean(raw: &str, tab: usize) -> String {
    raw.trim_end_matches('\r').replace('\t', &" ".repeat(tab))
}

fn kind_style(kind: LineKind, raw: &str, selected: bool) -> (Style, Option<Color>) {
    let (fg, bg, bold) = match kind {
        LineKind::Meta => (theme::MUTED, None, raw.starts_with("diff ")),
        LineKind::Hunk => (Color::Cyan, None, selected),
        LineKind::Add => (Color::Green, Some(theme::ADD_BG), false),
        LineKind::Del => (Color::Red, Some(theme::DEL_BG), false),
        LineKind::Context => (Color::Reset, None, false),
        LineKind::NoNewline => (theme::MUTED, None, false),
    };
    let mut style = Style::new().fg(fg);
    if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    (style, bg)
}

/// "⋯ 18 unchanged lines hidden" for a hunk header behind which git folded lines away.
fn fold_note(view: &DiffView, line: usize) -> Option<String> {
    let h = view
        .diff
        .hunks
        .iter()
        .find(|h| h.start == line && !h.synthetic && h.hidden_before > 0)?;
    let n = h.hidden_before;
    Some(format!(
        "⋯ {n} unchanged line{} hidden  ",
        if n == 1 { "" } else { "s" }
    ))
}

fn selection_bar(on: bool) -> Span<'static> {
    if on {
        Span::styled("▎", Style::new().fg(theme::ACCENT))
    } else {
        Span::raw(" ")
    }
}

fn unified_lines(view: &DiffView, w: usize, focused: bool, tab: usize) -> Vec<Line<'static>> {
    let total = view.diff.lines.len();
    let sel = view.diff.hunks.get(view.hunk).map(|h| (h.start, h.end));
    let mut out = Vec::with_capacity(view.height);
    for idx in view.scroll..(view.scroll + view.height).min(total) {
        let l = &view.diff.lines[idx];
        let in_sel = focused && sel.is_some_and(|(s, e)| idx >= s && idx < e);
        let (style, bg) = kind_style(l.kind, &l.raw, in_sel);

        let num = |n: Option<u32>| match n {
            Some(n) => format!("{n:>4}"),
            None => "    ".to_string(),
        };
        let gutter = if matches!(l.kind, LineKind::Add | LineKind::Del | LineKind::Context) {
            format!("{} {} ", num(l.old_no), num(l.new_no))
        } else {
            String::new()
        };
        let note = fold_note(view, idx).unwrap_or_default();
        let text_w = w.saturating_sub(1 + gutter.len() + width(&note));
        let text = slice_width(&clean(&l.raw, tab), view.hscroll, text_w);
        let mut line = Line::from(vec![
            selection_bar(in_sel),
            Span::styled(gutter, theme::muted()),
            Span::styled(note, theme::muted().add_modifier(Modifier::ITALIC)),
            Span::styled(text, style),
        ]);
        if let Some(bg) = bg {
            line = line.style(Style::new().bg(bg));
        }
        out.push(line);
    }
    out
}

/// One half of a side-by-side row: `NNNN ` line number plus the text, padded to `cell_w`.
fn cell(
    view: &DiffView,
    idx: Option<usize>,
    left: bool,
    cell_w: usize,
    tab: usize,
) -> Vec<Span<'static>> {
    let Some(idx) = idx else {
        return vec![Span::raw(" ".repeat(cell_w))];
    };
    let l = &view.diff.lines[idx];
    let (style, bg) = kind_style(l.kind, &l.raw, false);
    let bg_style = bg.map(|c| Style::new().bg(c)).unwrap_or_default();

    let no = if left { l.old_no } else { l.new_no };
    let gutter = match no {
        Some(n) => format!("{n:>4} "),
        None => "     ".to_string(),
    };
    let text_w = cell_w.saturating_sub(gutter.len());
    // the +/-/space marker is redundant: the column already says which side it is
    let body = l.raw.get(1..).unwrap_or("");
    let text = slice_width(&clean(body, tab), view.hscroll, text_w);
    let pad = text_w.saturating_sub(width(&text));
    vec![
        Span::styled(gutter, theme::muted().patch(bg_style)),
        Span::styled(format!("{text}{}", " ".repeat(pad)), style.patch(bg_style)),
    ]
}

fn side_by_side_lines(view: &DiffView, w: usize, focused: bool, tab: usize) -> Vec<Line<'static>> {
    // bar | left cell | separator | right cell
    let left_w = w.saturating_sub(2) / 2;
    let right_w = w.saturating_sub(2) - left_w;
    let sel = view.diff.hunks.get(view.hunk).map(|h| (h.start, h.end));
    let mut out = Vec::with_capacity(view.height);

    let end = (view.scroll + view.height).min(view.rows.len());
    for row in &view.rows[view.scroll..end] {
        let first = row.first();
        let in_sel = focused && sel.is_some_and(|(s, e)| first >= s && first < e);
        let mut spans = vec![selection_bar(in_sel)];
        match *row {
            SbsRow::Full(i) => {
                let l = &view.diff.lines[i];
                let (style, _) = kind_style(l.kind, &l.raw, in_sel);
                let note = fold_note(view, i).unwrap_or_default();
                let text_w = w.saturating_sub(1 + width(&note));
                let text = slice_width(&clean(&l.raw, tab), view.hscroll, text_w);
                spans.push(Span::styled(
                    note,
                    theme::muted().add_modifier(Modifier::ITALIC),
                ));
                spans.push(Span::styled(text, style));
            }
            SbsRow::Pair(l, r) => {
                spans.extend(cell(view, l, true, left_w, tab));
                spans.push(Span::styled("│", theme::muted()));
                spans.extend(cell(view, r, false, right_w, tab));
            }
        }
        out.push(Line::from(spans));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample() -> DiffView {
        let mut text = String::from("diff --git a/f b/f\n--- a/f\n+++ b/f\n");
        for h in 0..3 {
            text.push_str(&format!("@@ -{0},2 +{0},2 @@\n a\n-b\n+c\n", h * 10 + 1));
        }
        let mut v = DiffView {
            height: 4,
            ..Default::default()
        };
        v.set_text(&text, false);
        v
    }

    #[test]
    fn hunk_navigation() {
        let mut v = sample();
        assert_eq!(v.hunk, 0);
        v.next_hunk();
        assert_eq!(v.hunk, 1);
        v.next_hunk();
        v.next_hunk();
        assert_eq!(v.hunk, 2);
        v.prev_hunk();
        assert_eq!(v.hunk, 1);
        assert!(v.selected_patch().unwrap().contains("@@ -11,2 +11,2 @@"));
    }

    #[test]
    fn scrolling_is_clamped() {
        let mut v = sample();
        v.scroll_by(-5);
        assert_eq!(v.scroll, 0);
        v.scroll_by(1000);
        assert_eq!(v.scroll, v.diff.lines.len() - 4);
        v.top();
        assert_eq!(v.scroll, 0);
    }

    const CHANGE: &str = "diff --git a/f.txt b/f.txt
index 111..222 100644
--- a/f.txt
+++ b/f.txt
@@ -1,6 +1,7 @@
 keep
-old one
-old two
+new one
+new two
+new three
 tail
-gone
 end
";

    #[test]
    fn rows_pair_removed_and_added_lines() {
        let diff = Diff::parse(CHANGE);
        let rows = build_rows(&diff);
        let text = |i: Option<usize>| i.map(|i| diff.lines[i].raw.clone());
        let pairs: Vec<(Option<String>, Option<String>)> = rows
            .iter()
            .filter_map(|r| match r {
                SbsRow::Pair(l, rt) => Some((text(*l), text(*rt))),
                _ => None,
            })
            .collect();
        assert_eq!(pairs[0], (Some(" keep".into()), Some(" keep".into())));
        assert_eq!(pairs[1], (Some("-old one".into()), Some("+new one".into())));
        assert_eq!(pairs[2], (Some("-old two".into()), Some("+new two".into())));
        assert_eq!(
            pairs[3],
            (None, Some("+new three".into())),
            "surplus addition leaves the left blank"
        );
        assert_eq!(
            pairs[5],
            (Some("-gone".into()), None),
            "pure deletion leaves the right blank"
        );
        // `index`, `---` and `+++` are hidden, the file header and hunk header stay
        let full: Vec<_> = rows
            .iter()
            .filter_map(|r| match r {
                SbsRow::Full(i) => Some(diff.lines[*i].raw.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(full.len(), 2);
        assert!(full[0].starts_with("diff --git"));
        assert!(full[1].starts_with("@@"));
    }

    #[test]
    fn line_and_row_mapping_round_trips() {
        let mut v = DiffView::default();
        v.set_text(CHANGE, false);
        v.shown_side_by_side = true;
        let hunk_line = v.diff.hunks[0].start;
        let row = v.to_row(hunk_line);
        assert_eq!(v.to_line(row), hunk_line);
        assert!(
            row < hunk_line,
            "hidden header lines make the split view shorter"
        );
        assert!(v.display_len() < v.diff.lines.len());
    }

    fn screen(term: &Terminal<TestBackend>) -> Vec<String> {
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn draw(view: &mut DiffView, w: u16, layout: DiffLayout) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, 14)).unwrap();
        let mut hits = Hits::default();
        term.draw(|f| {
            render(
                f,
                DiffSlot {
                    hits: &mut hits,
                    pane: Pane::ChangesDiff,
                },
                f.area(),
                view,
                Line::raw(" f.txt "),
                true,
                ViewOpts {
                    layout,
                    unchanged: Unchanged::Fold,
                    tab_width: 4,
                },
            )
        })
        .unwrap();
        screen(&term)
    }

    #[test]
    fn side_by_side_puts_old_and_new_on_one_row() {
        let mut v = DiffView::default();
        v.set_text(CHANGE, false);
        let rows = draw(&mut v, 100, DiffLayout::SideBySide);
        assert!(v.is_side_by_side());
        let replaced = rows
            .iter()
            .find(|r| r.contains("old one"))
            .expect("old line shown");
        assert!(replaced.contains("new one"), "same row: {replaced}");
        let old_at = replaced.find("old one").unwrap();
        // the first `│` is the pane border, so look for the column separator after the old text
        let sep = old_at + replaced[old_at..].find('│').expect("column separator");
        assert!(replaced.find("new one").unwrap() > sep, "{replaced}");
        let pure_add = rows.iter().find(|r| r.contains("new three")).unwrap();
        assert!(!pure_add.contains("old"), "left side stays empty");
        assert!(rows[0].contains("side-by-side"));
    }

    #[test]
    fn unified_keeps_the_classic_layout() {
        let mut v = DiffView::default();
        v.set_text(CHANGE, false);
        let rows = draw(&mut v, 100, DiffLayout::Unified);
        assert!(!v.is_side_by_side());
        let old = rows.iter().position(|r| r.contains("-old one")).unwrap();
        let new = rows.iter().position(|r| r.contains("+new one")).unwrap();
        assert_ne!(old, new);
    }

    #[test]
    fn narrow_panes_and_combined_diffs_fall_back_to_unified() {
        let mut v = DiffView::default();
        v.set_text(CHANGE, false);
        draw(&mut v, 50, DiffLayout::SideBySide);
        assert!(!v.is_side_by_side());

        let mut c = DiffView::default();
        c.set_text(
            "diff --cc f\n@@@ -1,2 -1,2 +1,6 @@@\n  a\n++<<<<<<< HEAD\n",
            false,
        );
        assert!(c.diff.combined);
        draw(&mut c, 120, DiffLayout::SideBySide);
        assert!(!c.is_side_by_side());
    }

    #[test]
    fn switching_layout_keeps_the_top_line_in_view() {
        let mut text = String::from("diff --git a/f b/f\n--- a/f\n+++ b/f\n");
        for h in 0..10 {
            text.push_str(&format!(
                "@@ -{0},3 +{0},3 @@\n a\n-b{h}\n+c{h}\n z\n",
                h * 10 + 1
            ));
        }
        let mut v = DiffView::default();
        v.set_text(&text, false);
        draw(&mut v, 100, DiffLayout::Unified);
        v.scroll_by(20);
        let top_line = v.scroll;
        draw(&mut v, 100, DiffLayout::SideBySide);
        assert!(v.is_side_by_side());
        assert!(
            v.scroll < top_line,
            "rows are fewer than lines once pairs are merged"
        );
        let line_now = v.to_line(v.scroll);
        assert!(
            line_now >= top_line - 1 && line_now <= top_line + 1,
            "{line_now} vs {top_line}"
        );
        draw(&mut v, 100, DiffLayout::Unified);
        assert!(v.scroll.abs_diff(top_line) <= 1);
    }

    #[test]
    fn hunk_navigation_works_in_side_by_side() {
        let mut text = String::from("diff --git a/f b/f\n--- a/f\n+++ b/f\n");
        for h in 0..6 {
            text.push_str(&format!("@@ -{0},2 +{0},2 @@\n a\n-b\n+c\n", h * 10 + 1));
        }
        let mut v = DiffView::default();
        v.set_text(&text, false);
        draw(&mut v, 100, DiffLayout::SideBySide);
        v.next_hunk();
        v.next_hunk();
        assert_eq!(v.hunk, 2);
        let rows = draw(&mut v, 100, DiffLayout::SideBySide);
        assert!(
            rows.iter().any(|r| r.contains("@@ -21,2 +21,2 @@")),
            "selected hunk is revealed"
        );
    }

    const FOLDED: &str = "diff --git a/f.txt b/f.txt
index 111..222 100644
--- a/f.txt
+++ b/f.txt
@@ -5,3 +5,3 @@
 a
-b
+B
 c
@@ -40,3 +40,3 @@ fn tail
 x
-y
+Y
 z
";

    #[test]
    fn folded_diffs_say_how_many_lines_are_hidden() {
        for layout in [DiffLayout::Unified, DiffLayout::SideBySide] {
            let mut v = DiffView::default();
            v.set_text(FOLDED, false);
            let rows = draw(&mut v, 110, layout);
            let all = rows.join("\n");
            assert!(
                all.contains("⋯ 4 unchanged lines hidden"),
                "{layout:?}: lines before the first hunk\n{all}"
            );
            assert!(
                all.contains("⋯ 32 unchanged lines hidden"),
                "{layout:?}: gap between the hunks\n{all}"
            );
            assert!(
                all.contains("@@ -40,3 +40,3 @@"),
                "the header stays next to the marker"
            );
        }
    }

    #[test]
    fn a_single_hidden_line_is_not_pluralised() {
        let mut v = DiffView::default();
        v.set_text("diff --git a/f b/f\n@@ -2,1 +2,1 @@\n-a\n+b\n", false);
        assert!(
            draw(&mut v, 100, DiffLayout::Unified)
                .join("\n")
                .contains("⋯ 1 unchanged line hidden")
        );
    }

    #[test]
    fn full_file_mode_has_no_fold_markers_and_one_block_per_change() {
        let mut text = String::from("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,30 +1,30 @@\n");
        for i in 1..=30 {
            match i {
                5 => text.push_str("-old five\n+new five\n"),
                25 => text.push_str("-old 25\n+new 25\n"),
                _ => text.push_str(&format!(" line {i}\n")),
            }
        }
        let mut v = DiffView {
            group_context: Some(3),
            ..Default::default()
        };
        v.set_text(&text, false);
        assert_eq!(v.diff.hunks.len(), 2, "two blocks of changes");
        let rows = draw(&mut v, 100, DiffLayout::Unified).join("\n");
        assert!(!rows.contains("unchanged line"));
        assert!(rows.contains("line 1"), "the file starts at its first line");
        v.next_hunk();
        assert_eq!(v.hunk, 1);
        assert!(
            draw(&mut v, 100, DiffLayout::Unified)
                .join("\n")
                .contains("new 25"),
            "n jumps to the next change"
        );
    }

    #[test]
    fn the_title_label_never_overlaps_a_long_title() {
        let mut v = DiffView::default();
        v.set_text(FOLDED, false);
        let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
        let opts = ViewOpts {
            layout: DiffLayout::Unified,
            unchanged: Unchanged::Full,
            tab_width: 4,
        };
        let draw_with = |term: &mut Terminal<TestBackend>, v: &mut DiffView, title: &str| {
            let mut hits = Hits::default();
            let slot = DiffSlot {
                hits: &mut hits,
                pane: Pane::ChangesDiff,
            };
            term.draw(|f| {
                render(
                    f,
                    slot,
                    f.area(),
                    v,
                    Line::raw(title.to_string()),
                    true,
                    opts,
                )
            })
            .unwrap();
            screen(term)[0].clone()
        };
        let short = draw_with(&mut term, &mut v, " a.rs ");
        assert!(
            short.contains("w unified") && short.contains("z full file"),
            "{short}"
        );
        let long_title = format!(" {} ", "very/long/path/".repeat(5));
        let long = draw_with(&mut term, &mut v, &long_title);
        assert!(long.contains("very/long/path/"));
        assert!(
            !long.contains("unified"),
            "no room for a label next to this title: {long}"
        );
    }
}
