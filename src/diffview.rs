use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::UnicodeWidthChar;

use crate::git::diff::{Diff, EditTarget, LineKind};
use crate::hits::{Hit, Hits, Pane};
use crate::listview::{draw_hscrollbar, draw_scrollbar};
use crate::settings::{DiffLayout, SideBySideOpts, Unchanged};
use crate::syntax::{self, LineTokens};
use crate::theme;
use crate::util::{slice_width, width};
use crate::vsdiff;

/// Below this width two columns would be unreadable, so the unified layout is used instead.
pub const MIN_SIDE_BY_SIDE_WIDTH: usize = 70;

/// Display preferences handed to every render call.
#[derive(Clone, Copy, Debug)]
pub struct ViewOpts {
    pub layout: DiffLayout,
    /// Which parts of the side-by-side layout are switched on.
    pub side_by_side: SideBySideOpts,
    pub unchanged: Unchanged,
    pub tab_width: usize,
    /// The syntax theme to colour code with; `None` shows plain text.
    pub syntax: Option<&'static str>,
}

type Tokens = Arc<Vec<Option<LineTokens>>>;
type Key = (u64, &'static str);

/// How many finished highlights a view keeps, so going back to a diff costs nothing.
const CACHE: usize = 12;

/// A highlight running on its own thread. Dropping it tells the thread to stop.
struct Job {
    /// Colours so far and whether this is the last message.
    rx: Receiver<(Vec<Option<LineTokens>>, bool)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Syntax colours for the current text. The text shows plain until they are ready.
#[derive(Default)]
struct Highlight {
    /// What `tokens` (or the running job) belongs to: the text and the theme.
    key: Option<Key>,
    tokens: Option<Tokens>,
    job: Option<Job>,
    cache: Vec<(Key, Tokens)>,
    /// Unit tests compute on the calling thread so they stay deterministic; the few tests of the
    /// background path switch this on.
    #[cfg(test)]
    background: bool,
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

/// The most time all the blocks of one diff may take to be laid out, and any one block. The work
/// runs on the thread that draws, so a block that needs more (a whole file rewritten) is laid out
/// in the coarser way VS Code falls back to when its time is up.
const LAYOUT_BUDGET: Duration = Duration::from_millis(400);
const BLOCK_BUDGET: Duration = Duration::from_millis(120);

/// The characters of lines that changed, by diff line (see `build_rows`).
type Marks = HashMap<usize, Vec<Range<usize>>>;

/// Lay a diff out in two columns: runs of removed lines are paired with the added lines
/// that replace them, the surplus on either side is left blank on the other.
///
/// Without `align` they are paired in the order they come. With it the pairing is VS Code's (see
/// `vsdiff`): lines that are the same apart from indentation share a row and what lies between
/// them is laid out where the character diff says the two texts line up again. With `words` the
/// result also says which characters of each line changed.
pub fn build_rows(diff: &Diff, align: bool, words: bool) -> (Vec<SbsRow>, Marks) {
    let lines = &diff.lines;
    let mut rows = Vec::with_capacity(lines.len());
    let mut marks = Marks::new();
    let deadline = Instant::now() + LAYOUT_BUDGET;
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
                let left = deadline.saturating_duration_since(Instant::now());
                let block = if (align || words)
                    && !dels.is_empty()
                    && !adds.is_empty()
                    && !left.is_zero()
                {
                    let text = |idx: &usize| {
                        lines[*idx]
                            .raw
                            .get(1..)
                            .unwrap_or("")
                            .trim_end_matches('\r')
                    };
                    let old: Vec<&str> = dels.iter().map(text).collect();
                    let new: Vec<&str> = adds.iter().map(text).collect();
                    vsdiff::diff_block(&old, &new, left.min(BLOCK_BUDGET))
                } else {
                    None
                };
                if let Some(block) = &block
                    && words
                {
                    for (idx, m) in dels.iter().zip(&block.old_marks) {
                        if !m.is_empty() {
                            marks.insert(*idx, m.clone());
                        }
                    }
                    for (idx, m) in adds.iter().zip(&block.new_marks) {
                        if !m.is_empty() {
                            marks.insert(*idx, m.clone());
                        }
                    }
                }
                match block {
                    Some(block) if align => {
                        for (d, a) in block.rows {
                            rows.push(SbsRow::Pair(d.map(|k| dels[k]), a.map(|k| adds[k])));
                        }
                    }
                    _ => {
                        for k in 0..dels.len().max(adds.len()) {
                            rows.push(SbsRow::Pair(dels.get(k).copied(), adds.get(k).copied()));
                        }
                    }
                }
            }
        }
    }
    (rows, marks)
}

/// A key per row that never decreases, so a diff line can be looked up with a binary search.
/// Aligned rows can list an added line before a removed one that comes earlier in
/// the diff, which `SbsRow::first` alone would not keep in order.
fn row_keys(rows: &[SbsRow]) -> Vec<usize> {
    let mut top = 0;
    rows.iter()
        .map(|r| {
            top = top.max(r.first());
            top
        })
        .collect()
}

/// Columns taken by the line numbers before the text: `NNNN NNNN ` in the unified layout and
/// `NNNN ` in each column of the side-by-side layout.
const UNIFIED_GUTTER: usize = 10;
const CELL_GUTTER: usize = 5;

/// The gutter of a side-by-side column; the `-` / `+` marker takes one more column.
fn cell_gutter(markers: bool) -> usize {
    CELL_GUTTER + usize::from(markers)
}

/// The widest lines of a diff, in columns, with tabs expanded.
#[derive(Clone, Copy, Default)]
struct Widest {
    /// Lines that carry line numbers (added, removed and unchanged ones), marker included.
    body: usize,
    /// Headers, which use the whole width.
    plain: usize,
}

type WidestKey = (u64, usize);

#[derive(Default)]
pub struct DiffView {
    pub diff: Diff,
    /// Top row. Counts diff lines in the unified layout and display rows in side-by-side.
    pub scroll: usize,
    /// Columns the text is scrolled to the left.
    pub hscroll: usize,
    /// How far `hscroll` can go: what the last render found of the widest line that is cut off.
    pub max_hscroll: usize,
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
    /// `row_keys` of `rows`.
    keys: Vec<usize>,
    /// The characters to highlight, by diff line.
    marks: Marks,
    /// The side-by-side switches of the last render. `rows` was built for `sbs.align`.
    sbs: SideBySideOpts,
    /// Which layout the last render used; decides what `scroll` counts.
    shown_side_by_side: bool,
    /// Identifies the current text (and how it is grouped) for the highlight cache.
    content: u64,
    widest: Option<(WidestKey, Widest)>,
    hl: Highlight,
}

impl DiffView {
    pub fn set_text(&mut self, text: &str, keep_position: bool) {
        self.diff = Diff::parse(text);
        if let Some(ctx) = self.group_context {
            self.diff.regroup(ctx);
        }
        self.rebuild_rows();
        self.message = None;
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        self.group_context.hash(&mut hasher);
        self.content = hasher.finish();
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
        self.keys.clear();
        self.marks.clear();
        self.hl.key = None;
        self.hl.tokens = None;
        self.hl.job = None;
        self.message = Some(msg.into());
        self.scroll = 0;
        self.hscroll = 0;
        self.max_hscroll = 0;
        self.hunk = 0;
    }

    #[cfg(test)]
    pub fn is_side_by_side(&self) -> bool {
        self.shown_side_by_side
    }

    fn rebuild_rows(&mut self) {
        (self.rows, self.marks) = build_rows(&self.diff, self.sbs.align, self.sbs.words);
        self.keys = row_keys(&self.rows);
    }

    /// Take over the side-by-side switches. `align` changes which lines share a row and `words`
    /// is worked out together with the rows; when either flips, the rows are laid out again and
    /// the same diff line stays at the top of the view.
    fn set_side_by_side(&mut self, sbs: SideBySideOpts) {
        let repair = sbs.align != self.sbs.align || sbs.words != self.sbs.words;
        let top = self.to_line(self.scroll);
        self.sbs = sbs;
        if repair {
            self.rebuild_rows();
            if self.shown_side_by_side {
                self.scroll = self.to_row(top).min(self.max_scroll());
            }
        }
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
            self.keys.partition_point(|k| *k < line)
        } else {
            line
        }
    }

    /// First diff line shown on display row `row`.
    fn to_line(&self, row: usize) -> usize {
        if self.shown_side_by_side {
            self.keys.get(row).copied().unwrap_or(self.diff.lines.len())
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
        self.hscroll = (self.hscroll as isize + delta).clamp(0, self.max_hscroll as isize) as usize;
    }

    /// Jump to a position given as 0.0 (left) .. 1.0 (right), e.g. from the sideways scrollbar.
    pub fn set_hscroll_ratio(&mut self, ratio: f64) {
        self.hscroll = (ratio.clamp(0.0, 1.0) * self.max_hscroll as f64).round() as usize;
    }

    /// How far the text can scroll sideways, and how many columns of text show at once.
    ///
    /// Scrolling moves the text but not the line numbers, so the range is what the widest line
    /// needs beyond the room it has left of the gutter.
    fn sideways_range(&mut self, split: bool, w: usize, tab: usize) -> (usize, usize) {
        let key = (self.content, tab);
        let widest = match self.widest {
            Some((k, widest)) if k == key => widest,
            _ => {
                let widest = measure(self, tab);
                self.widest = Some((key, widest));
                widest
            }
        };
        let (body_room, body_widest) = if split {
            // the left column is the narrower one, and the +/- marker is not part of its text
            let left = w.saturating_sub(2) / 2;
            (
                left.saturating_sub(cell_gutter(self.sbs.markers)),
                widest.body.saturating_sub(1),
            )
        } else {
            (w.saturating_sub(1 + UNIFIED_GUTTER), widest.body)
        };
        let plain_room = w.saturating_sub(1);
        let max = body_widest
            .saturating_sub(body_room)
            .max(widest.plain.saturating_sub(plain_room));
        (max, body_room)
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

    /// The file and line to open in an editor for the selected hunk.
    pub fn edit_target(&self) -> Option<EditTarget> {
        self.diff.edit_target(self.hunk)
    }

    /// Make sure the colours match the current text and theme: pick up a finished background
    /// run, reuse a cached one, or start a new run.
    fn update_highlight(&mut self, theme: Option<&'static str>) {
        let hl = &mut self.hl;
        let Some(theme) = theme.filter(|_| !self.diff.is_empty() && !self.diff.combined) else {
            hl.key = None;
            hl.tokens = None;
            hl.job = None;
            return;
        };
        let key = (self.content, theme);
        if hl.key == Some(key) {
            let Some(job) = &hl.job else { return };
            let mut latest = None;
            let mut finished = false;
            loop {
                match job.rx.try_recv() {
                    Ok((tokens, last)) => {
                        latest = Some(tokens);
                        if last {
                            finished = true;
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            match (latest, finished) {
                (Some(tokens), true) => remember(hl, key, Arc::new(tokens)),
                (Some(tokens), false) => hl.tokens = Some(Arc::new(tokens)),
                (None, _) => {}
            }
            if finished {
                hl.job = None;
            }
            return;
        }

        hl.job = None;
        hl.key = Some(key);
        hl.tokens = None;
        if let Some(i) = hl.cache.iter().position(|(k, _)| *k == key) {
            let entry = hl.cache.remove(i);
            hl.tokens = Some(entry.1.clone());
            hl.cache.push(entry);
            return;
        }
        #[cfg(test)]
        let inline = !hl.background;
        #[cfg(not(test))]
        let inline = false;
        if inline {
            let tokens =
                syntax::highlight_diff(&self.diff, theme, &AtomicBool::new(false), usize::MAX);
            remember(hl, key, Arc::new(tokens));
            return;
        }
        let diff = self.diff.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let flag = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("cgit-highlight".into())
            .spawn(move || {
                if diff.lines.len() > syntax::HEAD_LINES {
                    let head = syntax::highlight_diff(&diff, theme, &flag, syntax::HEAD_LINES);
                    if tx.send((head, false)).is_err() {
                        return;
                    }
                }
                let all = syntax::highlight_diff(&diff, theme, &flag, usize::MAX);
                if !flag.load(Ordering::Relaxed) {
                    let _ = tx.send((all, true));
                }
            });
        if spawned.is_ok() {
            hl.job = Some(Job { rx, cancel });
        }
    }

    /// Colours are still being computed (the main loop wakes up quickly to pick them up).
    pub fn highlighting(&self) -> bool {
        self.hl.job.is_some()
    }

    /// Colours of diff line `idx`, once they are ready.
    fn tokens_for(&self, idx: usize) -> Option<&LineTokens> {
        self.hl.tokens.as_ref()?.get(idx)?.as_ref()
    }
}

fn remember(hl: &mut Highlight, key: Key, tokens: Tokens) {
    hl.tokens = Some(tokens.clone());
    hl.cache.retain(|(k, _)| *k != key);
    hl.cache.push((key, tokens));
    if hl.cache.len() > CACHE {
        hl.cache.remove(0);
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
    view.set_side_by_side(opts.side_by_side);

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
        view.max_hscroll = 0;
        view.hscroll = 0;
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
    let (max_hscroll, text_room) = view.sideways_range(want_split, view.width, opts.tab_width);
    view.max_hscroll = max_hscroll;
    view.hscroll = view.hscroll.min(max_hscroll);
    view.update_highlight(opts.syntax);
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
    draw_hscrollbar(
        f,
        hits,
        pane,
        area,
        max_hscroll + text_room,
        text_room,
        view.hscroll,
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

/// Columns `clean(raw, tab)` takes, without building the string.
fn clean_width(raw: &str, tab: usize) -> usize {
    raw.trim_end_matches('\r')
        .chars()
        .map(|c| {
            if c == '\t' {
                tab
            } else {
                c.width().unwrap_or(0)
            }
        })
        .sum()
}

fn measure(view: &DiffView, tab: usize) -> Widest {
    let mut widest = Widest::default();
    for (idx, l) in view.diff.lines.iter().enumerate() {
        let w = clean_width(&l.raw, tab);
        match l.kind {
            LineKind::Add | LineKind::Del | LineKind::Context => widest.body = widest.body.max(w),
            _ => {
                let note = match l.kind {
                    LineKind::Hunk => fold_note(view, idx).map_or(0, |n| width(&n)),
                    _ => 0,
                };
                widest.plain = widest.plain.max(w + note);
            }
        }
    }
    widest
}

/// The part of a coloured line that is visible: `take` columns starting at column `skip`.
/// Neighbouring pieces keep their own colours.
fn slice_styled(pieces: &[(Style, String)], skip: usize, take: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let (mut col, mut used) = (0, 0);
    'pieces: for (style, text) in pieces {
        let mut part = String::new();
        for c in text.chars() {
            let w = c.width().unwrap_or(0);
            if col < skip {
                col += w;
                continue;
            }
            if used + w > take {
                if !part.is_empty() {
                    out.push(Span::styled(part, *style));
                }
                break 'pieces;
            }
            part.push(c);
            used += w;
            col += w;
        }
        if !part.is_empty() {
            out.push(Span::styled(part, *style));
        }
    }
    out
}

/// The syntax colours of a line as pieces, with tabs expanded.
fn token_pieces(tokens: &LineTokens, tab: usize) -> Vec<(Style, String)> {
    tokens
        .iter()
        .map(|t| (t.style, clean(&t.text, tab)))
        .collect()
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
        let mut spans = vec![
            selection_bar(in_sel),
            Span::styled(gutter, theme::muted()),
            Span::styled(note, theme::muted().add_modifier(Modifier::ITALIC)),
        ];
        match view.tokens_for(idx) {
            Some(tokens) => {
                // the +/-/space marker keeps the colour of the change, the code its own
                let marker = l.raw.get(..1).unwrap_or(" ").to_string();
                let mut pieces = vec![(style, marker)];
                pieces.extend(token_pieces(tokens, tab));
                spans.extend(slice_styled(&pieces, view.hscroll, text_w));
            }
            None => {
                let text = slice_width(&clean(&l.raw, tab), view.hscroll, text_w);
                spans.push(Span::styled(text, style));
            }
        }
        let mut line = Line::from(spans);
        if let Some(bg) = bg {
            line = line.style(Style::new().bg(bg));
        }
        out.push(line);
    }
    out
}

/// One half of a side-by-side row: the line number (and `-` / `+` when markers are on), then the
/// text with the words that changed highlighted, padded to `cell_w`. A side without a line is
/// blank, or hatched when that is switched on.
fn cell(
    view: &DiffView,
    idx: Option<usize>,
    left: bool,
    cell_w: usize,
    tab: usize,
) -> Vec<Span<'static>> {
    let Some(idx) = idx else {
        return vec![if view.sbs.hatch {
            Span::styled("╱".repeat(cell_w), Style::new().fg(theme::HATCH))
        } else {
            Span::raw(" ".repeat(cell_w))
        }];
    };
    let l = &view.diff.lines[idx];
    let (style, bg) = kind_style(l.kind, &l.raw, false);
    let bg_style = bg.map(|c| Style::new().bg(c)).unwrap_or_default();
    let strong = match l.kind {
        LineKind::Del => theme::DEL_BG_STRONG,
        _ => theme::ADD_BG_STRONG,
    };

    let no = if left { l.old_no } else { l.new_no };
    let number = no.map_or("    ".to_string(), |n| format!("{n:>4}"));
    let text_w = cell_w.saturating_sub(cell_gutter(view.sbs.markers));
    let mut spans = if view.sbs.markers {
        let marker = match l.kind {
            LineKind::Del => "-",
            LineKind::Add => "+",
            _ => " ",
        };
        vec![
            Span::styled(number, theme::muted().patch(bg_style)),
            Span::styled(marker, style.patch(bg_style)),
            Span::styled(" ", bg_style),
        ]
    } else {
        // the column already says which side it is
        vec![Span::styled(
            format!("{number} "),
            theme::muted().patch(bg_style),
        )]
    };
    let body = l.raw.get(1..).unwrap_or("");
    let pieces = match view.tokens_for(idx) {
        Some(tokens) => token_pieces(tokens, tab),
        None => vec![(style, clean(body, tab))],
    };
    let marks = view
        .marks
        .get(&idx)
        .map(|m| expand_tabs(m, body, tab))
        .unwrap_or_default();
    let part = slice_styled(&mark_pieces(pieces, &marks, strong), view.hscroll, text_w);
    let shown: usize = part.iter().map(|s| width(&s.content)).sum();
    // the line's own tint sits underneath, so a highlighted word keeps its stronger one
    spans.extend(
        part.into_iter()
            .map(|s| Span::styled(s.content, bg_style.patch(s.style))),
    );
    spans.push(Span::styled(
        " ".repeat(text_w.saturating_sub(shown)),
        bg_style,
    ));
    spans
}

/// Give the characters inside `marks` (positions in characters, ascending) the background `bg`.
pub fn mark_pieces(
    pieces: Vec<(Style, String)>,
    marks: &[Range<usize>],
    bg: Color,
) -> Vec<(Style, String)> {
    if marks.is_empty() {
        return pieces;
    }
    let paint = |style: Style, on: bool| if on { style.bg(bg) } else { style };
    let mut out = Vec::new();
    let mut at = 0;
    for (style, text) in pieces {
        let (mut run, mut run_marked) = (String::new(), false);
        for c in text.chars() {
            let marked = marks.iter().any(|r| r.contains(&at));
            if !run.is_empty() && marked != run_marked {
                out.push((paint(style, run_marked), std::mem::take(&mut run)));
            }
            run_marked = marked;
            run.push(c);
            at += 1;
        }
        if !run.is_empty() {
            out.push((paint(style, run_marked), run));
        }
    }
    out
}

/// `marks` (positions in the characters of `raw`) as positions in `clean(raw, tab)`, where every
/// tab is `tab` columns wide.
fn expand_tabs(marks: &[Range<usize>], raw: &str, tab: usize) -> Vec<Range<usize>> {
    if tab == 1 || !raw.contains('\t') {
        return marks.to_vec();
    }
    let mut at = Vec::with_capacity(raw.len() + 1);
    let mut column = 0;
    for c in raw.trim_end_matches('\r').chars() {
        at.push(column);
        column += if c == '\t' { tab } else { 1 };
    }
    at.push(column);
    let to = |i: usize| at[i.min(at.len() - 1)];
    marks.iter().map(|r| to(r.start)..to(r.end)).collect()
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
        let rows = build_rows(&diff, false, false).0;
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

    /// Every side-by-side switch off.
    const OFF: SideBySideOpts = SideBySideOpts {
        align: false,
        hatch: false,
        words: false,
        markers: false,
    };

    /// Everything off but what `on` turns on.
    fn only(on: impl FnOnce(&mut SideBySideOpts)) -> SideBySideOpts {
        let mut opts = OFF;
        on(&mut opts);
        opts
    }

    fn draw_term(
        view: &mut DiffView,
        w: u16,
        layout: DiffLayout,
        syntax: Option<&'static str>,
    ) -> Terminal<TestBackend> {
        draw_styled(view, w, layout, OFF, syntax)
    }

    fn draw_styled(
        view: &mut DiffView,
        w: u16,
        layout: DiffLayout,
        side_by_side: SideBySideOpts,
        syntax: Option<&'static str>,
    ) -> Terminal<TestBackend> {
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
                    side_by_side,
                    unchanged: Unchanged::Fold,
                    tab_width: 4,
                    syntax,
                },
            )
        })
        .unwrap();
        term
    }

    fn draw(view: &mut DiffView, w: u16, layout: DiffLayout) -> Vec<String> {
        screen(&draw_term(view, w, layout, None))
    }

    /// A diff whose removed line is 153 columns wide and ends in `END`.
    fn wide_diff() -> DiffView {
        let text = format!(
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-{}END\n+short\n",
            "x".repeat(150)
        );
        let mut v = DiffView::default();
        v.set_text(&text, false);
        v
    }

    #[test]
    fn the_sideways_range_ends_exactly_where_the_longest_line_does() {
        for (w, layout) in [(60, DiffLayout::Unified), (110, DiffLayout::SideBySide)] {
            let mut v = wide_diff();
            draw(&mut v, w, layout);
            assert_eq!(v.is_side_by_side(), layout == DiffLayout::SideBySide);
            let max = v.max_hscroll;
            assert!(max > 80, "{layout:?}: {max}");

            v.hscroll = max;
            let rows = draw(&mut v, w, layout);
            assert!(
                rows.iter().any(|r| r.contains("END│")),
                "{layout:?}: the end of the line fits at the far right:\n{}",
                rows.join("\n")
            );

            v.hscroll = max - 1;
            let rows = draw(&mut v, w, layout);
            assert!(
                !rows.iter().any(|r| r.contains("END")),
                "{layout:?}: one column less and the end is cut off"
            );
        }
    }

    #[test]
    fn sideways_scrolling_cannot_leave_the_text() {
        let mut v = wide_diff();
        v.hscroll = 10_000;
        draw(&mut v, 60, DiffLayout::Unified);
        assert!(v.max_hscroll > 0);
        assert_eq!(v.hscroll, v.max_hscroll, "a stale position is pulled back");

        v.hscroll_by(1000);
        assert_eq!(v.hscroll, v.max_hscroll);
        v.hscroll_by(-1000);
        assert_eq!(v.hscroll, 0);
        v.set_hscroll_ratio(0.5);
        assert_eq!(v.hscroll, (v.max_hscroll as f64 / 2.0).round() as usize);
        v.set_hscroll_ratio(9.0);
        assert_eq!(v.hscroll, v.max_hscroll);

        // a narrower pane makes the range longer, a wider one shorter, down to nothing
        let narrow = v.max_hscroll;
        draw(&mut v, 40, DiffLayout::Unified);
        assert!(v.max_hscroll > narrow);
        draw(&mut v, 200, DiffLayout::Unified);
        assert_eq!(v.max_hscroll, 0);
        assert_eq!(v.hscroll, 0);
    }

    #[test]
    fn the_sideways_bar_shows_only_when_a_line_is_cut_off() {
        let on_border = |rows: &[String]| rows.last().is_some_and(|r| r.contains('█'));
        let mut v = wide_diff();
        assert!(on_border(&draw(&mut v, 60, DiffLayout::Unified)));
        assert!(on_border(&draw(&mut v, 110, DiffLayout::SideBySide)));
        assert!(!on_border(&draw(&mut v, 200, DiffLayout::Unified)));

        let mut v = DiffView::default();
        v.set_text(RUST, false);
        assert!(!on_border(&draw(&mut v, 80, DiffLayout::Unified)));
        assert!(on_border(&draw(&mut v, 24, DiffLayout::Unified)));
    }

    /// A block that lost one level of indentation and has lines removed, as git reports it:
    /// every line removed and every line added.
    const REINDENT: &str = "diff --git a/f.fs b/f.fs
--- a/f.fs
+++ b/f.fs
@@ -1,6 +1,3 @@
-let build
-  (a: string list)
-  : string option =
-  let apps =
-    match a with
-    | [] -> None
+let build (a: string list) : string option =
+  match a with
+  | [] -> None
";

    /// One edited line and one removed line.
    const WORDS: &str = "diff --git a/f.txt b/f.txt
--- a/f.txt
+++ b/f.txt
@@ -1,2 +1,1 @@
-let total = price * count;
-let gone = 1;
+let total = price * quantity;
";

    fn pairs(rows: &[SbsRow]) -> Vec<(Option<usize>, Option<usize>)> {
        rows.iter()
            .filter_map(|r| match r {
                SbsRow::Pair(a, b) => Some((*a, *b)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn aligning_lines_pairs_matching_ones_and_leaves_the_rest_in_order() {
        let diff = Diff::parse(REINDENT);
        // lines 4..=9 are the removed ones, 10..=12 the added ones
        assert_eq!(
            pairs(&build_rows(&diff, true, false).0),
            vec![
                (Some(4), Some(10)),
                (Some(5), None),
                (Some(6), None),
                (Some(7), None),
                (Some(8), Some(11)),
                (Some(9), Some(12)),
            ]
        );
        assert_eq!(
            pairs(&build_rows(&diff, false, false).0),
            vec![
                (Some(4), Some(10)),
                (Some(5), Some(11)),
                (Some(6), Some(12)),
                (Some(7), None),
                (Some(8), None),
                (Some(9), None),
            ],
            "without it the lines face each other in the order they come"
        );
    }

    #[test]
    fn rows_that_list_an_added_line_first_still_map_back_to_diff_lines() {
        // the added `x` has no counterpart and comes before the matching `a`
        let text = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n-b\n+x\n+a\n";
        let mut v = DiffView {
            sbs: only(|o| o.align = true),
            ..Default::default()
        };
        v.set_text(text, false);
        assert_eq!(
            pairs(&v.rows),
            vec![(None, Some(6)), (Some(4), Some(7)), (Some(5), None)]
        );
        assert!(
            v.keys.windows(2).all(|w| w[0] <= w[1]),
            "keys never decrease: {:?}",
            v.keys
        );
        v.shown_side_by_side = true;
        let hunk = v.diff.hunks[0].start;
        assert_eq!(v.to_line(v.to_row(hunk)), hunk);
        let first_pair = v.to_row(hunk) + 1;
        assert!(v.diff.hunks[0].end > v.to_line(first_pair));
    }

    fn draw_with(text: &str, opts: SideBySideOpts) -> (Vec<String>, Terminal<TestBackend>) {
        let mut v = DiffView::default();
        v.set_text(text, false);
        let term = draw_styled(&mut v, 100, DiffLayout::SideBySide, opts, None);
        (screen(&term), term)
    }

    #[test]
    fn with_every_switch_off_the_columns_are_plain() {
        let (rows, term) = draw_with(WORDS, OFF);
        assert!(
            rows.iter().all(|r| !r.contains('╱') && !r.contains("1- ")),
            "{}",
            rows.join("\n")
        );
        let gone = rows.iter().find(|r| r.contains("gone")).unwrap();
        assert!(gone.contains("2 let gone"), "number, no marker: {gone}");
        assert_eq!(style_of(&term, "count", "count").bg, Some(theme::DEL_BG));
    }

    #[test]
    fn markers_alone_show_minus_and_plus() {
        let (rows, term) = draw_with(WORDS, only(|o| o.markers = true));
        let edited = rows.iter().find(|r| r.contains("count")).unwrap();
        assert!(edited.contains("1- let total") && edited.contains("1+ let total"));
        let gone = rows.iter().find(|r| r.contains("gone")).unwrap();
        assert!(
            gone.contains("2- let gone") && !gone.contains('╱'),
            "{gone}"
        );
        assert_eq!(
            style_of(&term, "count", "count").bg,
            Some(theme::DEL_BG),
            "no word highlight"
        );
    }

    #[test]
    fn hatching_alone_fills_the_empty_side() {
        let (rows, term) = draw_with(WORDS, only(|o| o.hatch = true));
        let gone = rows.iter().find(|r| r.contains("gone")).unwrap();
        assert!(gone.contains('╱') && gone.contains("2 let gone"), "{gone}");
        assert!(rows.iter().all(|r| !r.contains("1- ")), "no markers");
        assert_eq!(style_of(&term, "count", "count").bg, Some(theme::DEL_BG));
        // the gap is hatching all the way to the border
        assert!(gone.ends_with("╱│"), "{gone}");
    }

    #[test]
    fn word_highlights_alone_tint_the_changed_words_more_strongly() {
        let (rows, term) = draw_with(WORDS, only(|o| o.words = true));
        assert!(rows.iter().all(|r| !r.contains('╱') && !r.contains("1- ")));
        assert_eq!(
            style_of(&term, "count", "count").bg,
            Some(theme::DEL_BG_STRONG)
        );
        assert_eq!(
            style_of(&term, "quantity", "quantity").bg,
            Some(theme::ADD_BG_STRONG)
        );
        assert_eq!(
            style_of(&term, "let total", "total").bg,
            Some(theme::DEL_BG),
            "the rest of the line keeps the ordinary tint"
        );
    }

    #[test]
    fn aligning_alone_moves_lines_but_adds_no_decoration() {
        let both_sides = |rows: &[String]| {
            rows.iter()
                .filter(|r| r.matches("match a with").count() == 2)
                .count()
        };
        let (rows, term) = draw_with(REINDENT, only(|o| o.align = true));
        assert_eq!(both_sides(&rows), 1, "{}", rows.join("\n"));
        assert!(rows.iter().all(|r| !r.contains('╱') && !r.contains("5- ")));
        assert_eq!(
            style_of(&term, "match a with", "match").bg,
            Some(theme::DEL_BG)
        );
        let (rows, _) = draw_with(REINDENT, OFF);
        assert_eq!(both_sides(&rows), 0, "{}", rows.join("\n"));
    }

    #[test]
    fn all_four_together_are_the_vscode_look() {
        let (rows, term) = draw_with(REINDENT, SideBySideOpts::ALL);
        assert!(rows.iter().any(|r| r.matches("match a with").count() == 2));
        assert!(rows.iter().any(|r| r.contains('╱')));
        assert!(rows.iter().any(|r| r.contains("5- ") && r.contains("2+ ")));
        // VS Code highlights what is really new: the deleted `let apps =` is marked, while
        // `(a: string list)` already was in the old text (on other lines) and is not
        assert_eq!(
            style_of(&term, "4- ", "let apps").bg,
            Some(theme::DEL_BG_STRONG),
            "the deleted words are highlighted"
        );
        assert_eq!(
            style_of(&term, "1+ let build", "(a: string list)").bg,
            Some(theme::ADD_BG),
            "words that only moved are not"
        );
    }

    #[test]
    fn changed_words_keep_their_syntax_colours() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        let on = only(|o| o.words = true);
        let term = draw_styled(&mut v, 100, DiffLayout::SideBySide, on, THEME);
        let word = style_of(&term, "let new", "two");
        assert_eq!(word.bg, Some(theme::ADD_BG_STRONG));
        let off = draw_styled(&mut v, 100, DiffLayout::SideBySide, OFF, THEME);
        assert_eq!(
            word.fg,
            style_of(&off, "let new", "two").fg,
            "only the background changes"
        );
        assert_eq!(style_of(&term, "let new", "let").bg, Some(theme::ADD_BG));
    }

    #[test]
    fn only_aligning_rebuilds_the_rows_and_it_keeps_the_place_in_the_diff() {
        let mut text = String::from("diff --git a/f.fs b/f.fs\n--- a/f.fs\n+++ b/f.fs\n");
        for h in 0..6 {
            let body = REINDENT.split_once("@@ -1,6 +1,3 @@\n").unwrap().1;
            text.push_str(&format!("@@ -{0},6 +{0},3 @@\n{body}", h * 20 + 1));
        }
        let mut v = DiffView::default();
        v.set_text(&text, false);
        let side = |v: &mut DiffView, opts| {
            draw_styled(v, 100, DiffLayout::SideBySide, opts, None);
        };
        side(&mut v, OFF);
        let plain = pairs(&v.rows);

        for opts in [
            only(|o| o.hatch = true),
            only(|o| o.words = true),
            only(|o| o.markers = true),
        ] {
            side(&mut v, opts);
            assert_eq!(pairs(&v.rows), plain, "{opts:?} only changes how rows look");
        }

        side(&mut v, only(|o| o.align = true));
        let aligned = pairs(&v.rows);
        assert_ne!(aligned, plain);
        assert_eq!(
            aligned.len(),
            plain.len(),
            "the same lines, paired differently"
        );

        v.scroll = 20;
        let top = v.to_line(v.scroll);
        side(&mut v, OFF);
        let after = v.to_line(v.scroll);
        assert!(
            after.abs_diff(top) <= 6,
            "still near line {top}, now at {after}"
        );
        assert_eq!(pairs(&v.rows), plain);
    }

    #[test]
    fn the_sideways_range_follows_the_width_of_the_gutter() {
        // markers add a column to the gutter, so the text has one column less room
        let (w, layout) = (110, DiffLayout::SideBySide);
        let mut ranges = Vec::new();
        for markers in [false, true] {
            let opts = only(|o| o.markers = markers);
            let mut v = wide_diff();
            draw_styled(&mut v, w, layout, opts, None);
            let max = v.max_hscroll;
            ranges.push(max);

            v.hscroll = max;
            let rows = screen(&draw_styled(&mut v, w, layout, opts, None));
            assert!(
                rows.iter().any(|r| r.contains("END│")),
                "markers {markers}:\n{}",
                rows.join("\n")
            );
            v.hscroll = max - 1;
            let rows = screen(&draw_styled(&mut v, w, layout, opts, None));
            assert!(!rows.iter().any(|r| r.contains("END")), "markers {markers}");
        }
        assert_eq!(ranges[1], ranges[0] + 1);
    }

    #[test]
    fn tabs_count_as_their_expanded_width() {
        let mut v = DiffView::default();
        v.set_text(
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -0,0 +1 @@\n+\t\t\t\t\t\t\t\t\t\t\t\tEND\n",
            false,
        );
        draw(&mut v, 40, DiffLayout::Unified);
        let max = v.max_hscroll;
        v.hscroll = max;
        let rows = draw(&mut v, 40, DiffLayout::Unified);
        assert!(
            rows.iter().any(|r| r.contains("END│")),
            "{}",
            rows.join("\n")
        );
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
            side_by_side: OFF,
            unchanged: Unchanged::Full,
            tab_width: 4,
            syntax: None,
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

    // ------------------------------------------------------------ syntax colours

    const RUST: &str = "diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,2 @@
 fn keep() {}
-let old = 1;
+let new = \"two\";
";

    const THEME: Option<&str> = Some(syntax::DEFAULT_THEME);

    /// The style of the first character of `word`, looked for from `needle` on to the end of the
    /// first screen row that contains `needle`.
    fn style_of(term: &Terminal<TestBackend>, needle: &str, word: &str) -> Style {
        let buf = term.backend().buffer();
        for y in 0..buf.area.height {
            let cells: Vec<String> = (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            let line = cells.concat();
            if let Some(at) = line.find(needle) {
                let word_at = at + line[at..].find(word).expect("word after the needle");
                let col = line[..word_at].chars().count();
                return buf[(col as u16, y)].style();
            }
        }
        panic!("{needle:?} is not on screen:\n{}", screen(term).join("\n"));
    }

    #[test]
    fn code_is_coloured_by_language_in_the_unified_layout() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        let plain = screen(&draw_term(&mut v, 60, DiffLayout::Unified, None));
        let term = draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert_eq!(screen(&term), plain, "colours never change the text");

        let keyword = style_of(&term, "fn keep", "fn");
        let name = style_of(&term, "fn keep", "keep");
        assert_ne!(keyword.fg, name.fg, "the keyword has its own colour");
        let string = style_of(&term, "+let new", "two");
        assert_ne!(
            string.fg,
            Some(Color::Green),
            "the string is not the flat add colour"
        );
        assert_ne!(string.fg, keyword.fg);
    }

    #[test]
    fn added_and_removed_lines_keep_their_background_and_marker_colour() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        let term = draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        let add = style_of(&term, "+let new", "let");
        assert_eq!(add.bg, Some(theme::ADD_BG));
        let del = style_of(&term, "-let old", "let");
        assert_eq!(del.bg, Some(theme::DEL_BG));
        assert_eq!(style_of(&term, "+let new", "+").fg, Some(Color::Green));
        assert_eq!(style_of(&term, "-let old", "-").fg, Some(Color::Red));
        let ctx = style_of(&term, "fn keep", "fn");
        assert!(
            matches!(ctx.bg, None | Some(Color::Reset)),
            "context lines have no tint: {ctx:?}"
        );
    }

    #[test]
    fn side_by_side_cells_are_coloured_and_still_padded_with_the_tint() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        let plain = screen(&draw_term(&mut v, 100, DiffLayout::SideBySide, None));
        let term = draw_term(&mut v, 100, DiffLayout::SideBySide, THEME);
        assert!(v.is_side_by_side());
        assert_eq!(screen(&term), plain);
        let new = style_of(&term, "let new", "let");
        assert_eq!(new.bg, Some(theme::ADD_BG));
        let string = style_of(&term, "let new", "two");
        assert_ne!(string.fg, new.fg);
        // the blank rest of the cell carries the tint too, so the band reaches the edge
        let buf = term.backend().buffer();
        let y = screen(&term)
            .iter()
            .position(|r| r.contains("let new"))
            .unwrap();
        assert_eq!(buf[(98, y as u16)].style().bg, Some(theme::ADD_BG));
    }

    #[test]
    fn horizontal_scrolling_cuts_coloured_text_like_plain_text() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        for hscroll in [0, 1, 4, 9] {
            v.hscroll = hscroll;
            let plain = screen(&draw_term(&mut v, 24, DiffLayout::Unified, None));
            let coloured = screen(&draw_term(&mut v, 24, DiffLayout::Unified, THEME));
            assert_eq!(v.hscroll, hscroll, "narrow enough to need the scrolling");
            assert_eq!(coloured, plain, "hscroll {hscroll}");
        }
    }

    #[test]
    fn turning_it_off_shows_plain_colours_again() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert!(v.hl.tokens.is_some());
        let term = draw_term(&mut v, 60, DiffLayout::Unified, None);
        assert!(v.hl.tokens.is_none());
        assert_eq!(style_of(&term, "+let new", "two").fg, Some(Color::Green));
    }

    #[test]
    fn a_new_text_never_shows_the_old_colours() {
        let mut v = DiffView::default();
        v.set_text(RUST, false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        let other = RUST.replace("keep", "other");
        v.set_text(&other, false);
        let term = draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        let tokens = v.hl.tokens.as_ref().unwrap();
        assert_eq!(tokens.len(), v.diff.lines.len());
        let idx = v
            .diff
            .lines
            .iter()
            .position(|l| l.raw.contains("other"))
            .unwrap();
        let text: String = tokens[idx]
            .as_ref()
            .unwrap()
            .iter()
            .map(|t| t.text.as_str())
            .collect();
        assert!(text.contains("other"), "{text}");
        assert!(screen(&term).iter().any(|r| r.contains("fn other")));
    }

    #[test]
    fn combined_conflict_diffs_and_unknown_files_stay_plain() {
        let mut v = DiffView::default();
        v.set_text(
            "diff --cc f.rs\n@@@ -1,2 -1,2 +1,6 @@@\n  fn a() {}\n",
            false,
        );
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert!(
            v.hl.tokens
                .as_ref()
                .is_none_or(|t| t.iter().all(|l| l.is_none()))
        );
        let mut v = DiffView::default();
        v.set_text(&RUST.replace("lib.rs", "notes.zzz9"), false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert!(v.hl.tokens.as_ref().unwrap().iter().all(|l| l.is_none()));
    }

    /// Draw until the background run has delivered its colours.
    fn wait_for_colours(v: &mut DiffView) {
        for _ in 0..500 {
            draw_term(v, 60, DiffLayout::Unified, THEME);
            if v.hl.tokens.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the highlight never finished");
    }

    #[test]
    fn colours_arrive_from_a_background_thread_and_are_cached() {
        let mut v = DiffView::default();
        v.hl.background = true;
        v.set_text(RUST, false);
        // the first frame is plain: the work has only just been handed to the thread
        let term = draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert!(v.highlighting() || v.hl.tokens.is_some());
        assert_eq!(
            screen(&term)
                .iter()
                .filter(|r| r.contains("let new"))
                .count(),
            1
        );
        wait_for_colours(&mut v);
        assert!(v.hl.job.is_none());
        assert!(!v.highlighting(), "nothing left to wait for");

        // switching away and back is instant: no new job is started
        let other = RUST.replace("keep", "other");
        v.set_text(&other, false);
        wait_for_colours(&mut v);
        v.set_text(RUST, false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        assert!(
            v.hl.tokens.is_some(),
            "served from the cache on the first frame"
        );
        assert!(v.hl.job.is_none());
    }

    #[test]
    fn long_diffs_are_coloured_in_two_steps_and_end_up_complete() {
        let mut text = String::from("diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n");
        let n = syntax::HEAD_LINES + 200;
        text.push_str(&format!("@@ -0,0 +1,{n} @@\n"));
        for i in 0..n {
            text.push_str(&format!("+fn f{i}() {{}}\n"));
        }
        let mut v = DiffView::default();
        v.hl.background = true;
        v.set_text(&text, false);
        let mut finished = false;
        for _ in 0..1000 {
            draw_term(&mut v, 60, DiffLayout::Unified, THEME);
            if v.hl.tokens.is_some() && v.hl.job.is_none() {
                finished = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(finished, "the highlight never finished");
        let tokens = v.hl.tokens.as_ref().unwrap();
        assert!(
            tokens.last().unwrap().is_some(),
            "the last line is coloured too"
        );
        assert_eq!(v.hl.cache.len(), 1, "only the finished result is cached");
    }

    #[test]
    fn replacing_the_text_cancels_the_running_job() {
        let mut v = DiffView::default();
        v.hl.background = true;
        v.set_text(RUST, false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        let cancel = v.hl.job.as_ref().map(|j| j.cancel.clone());
        v.set_text(&RUST.replace("keep", "other"), false);
        draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        if let Some(c) = cancel {
            assert!(c.load(Ordering::Relaxed), "the old run was told to stop");
        }
        wait_for_colours(&mut v);
    }

    #[test]
    fn the_cache_keeps_a_limited_number_of_results() {
        let mut v = DiffView::default();
        for i in 0..(CACHE + 5) {
            v.set_text(&RUST.replace("keep", &format!("n{i}")), false);
            draw_term(&mut v, 60, DiffLayout::Unified, THEME);
        }
        assert_eq!(v.hl.cache.len(), CACHE);
    }
}
