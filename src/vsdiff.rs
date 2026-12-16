//! The diff VS Code's diff editor shows, ported from its sources: the "advanced" lines diff
//! (`defaultLinesDiffComputer`: a line diff, then a character diff of every changed stretch, then a
//! set of heuristics that make the character changes read like words) and the editor's
//! `computeRangeAlignment`, which decides which old line shares a row with which new line.
//!
//! The port follows the original function by function, so that the same two texts give the same
//! changes, down to the column. `vsdiff_cases.rs` holds what the real implementation (the
//! `monaco-editor` package) answered for a few hundred texts, and the tests below require this
//! port to give the same answers.
//!
//! Original: <https://github.com/microsoft/vscode>, `src/vs/editor/common/diff` and
//! `src/vs/editor/browser/widget/diffEditor`. MIT licensed, Copyright (c) Microsoft Corporation.
//!
//! Lines and columns are 1-based like in the original, offsets 0-based; columns count characters.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range as StdRange;
use std::time::{Duration, Instant};

type Off = i64;

/// "Far away" for ranges that must not limit anything (`Number.MAX_SAFE_INTEGER` in the original).
const FAR: Off = i64::MAX / 4;

// ------------------------------------------------------------------ ranges

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct OffsetRange {
    start: Off,
    end: Off,
}

impl OffsetRange {
    fn new(start: Off, end: Off) -> OffsetRange {
        debug_assert!(start <= end, "invalid range {start}..{end}");
        OffsetRange {
            start,
            end: end.max(start),
        }
    }

    fn len(self) -> Off {
        self.end - self.start
    }

    fn is_empty(self) -> bool {
        self.start == self.end
    }

    fn delta(self, by: Off) -> OffsetRange {
        OffsetRange::new(self.start + by, self.end + by)
    }

    fn delta_start(self, by: Off) -> OffsetRange {
        OffsetRange::new(self.start + by, self.end)
    }

    fn delta_end(self, by: Off) -> OffsetRange {
        OffsetRange::new(self.start, self.end + by)
    }

    fn join(self, other: OffsetRange) -> OffsetRange {
        OffsetRange::new(self.start.min(other.start), self.end.max(other.end))
    }

    fn intersect(self, other: OffsetRange) -> Option<OffsetRange> {
        let (start, end) = (self.start.max(other.start), self.end.min(other.end));
        (start <= end).then(|| OffsetRange::new(start, end))
    }

    fn intersects(self, other: OffsetRange) -> bool {
        self.start.max(other.start) < self.end.min(other.end)
    }
}

/// A range of lines, 1-based, the end exclusive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LineRange {
    pub start: i64,
    pub end: i64,
}

impl LineRange {
    fn new(start: i64, end: i64) -> LineRange {
        debug_assert!(start <= end, "invalid line range {start}..{end}");
        LineRange {
            start,
            end: end.max(start),
        }
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    fn len(self) -> i64 {
        self.end - self.start
    }

    fn contains(self, line: i64) -> bool {
        self.start <= line && line < self.end
    }

    fn join(self, other: LineRange) -> LineRange {
        LineRange::new(self.start.min(other.start), self.end.max(other.end))
    }

    fn intersects_or_touches(self, other: LineRange) -> bool {
        self.start <= other.end && other.start <= self.end
    }
}

/// A position in a text, 1-based line and column.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Pos {
    line: i64,
    col: i64,
}

impl Pos {
    fn is_before(self, other: Pos) -> bool {
        self.line < other.line || (self.line == other.line && self.col < other.col)
    }
}

/// A range in a text. Like in the original, the start is never after the end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Range {
    pub start_line: i64,
    pub start_col: i64,
    pub end_line: i64,
    pub end_col: i64,
}

impl Range {
    fn new(start_line: i64, start_col: i64, end_line: i64, end_col: i64) -> Range {
        if start_line > end_line || (start_line == end_line && start_col > end_col) {
            Range {
                start_line: end_line,
                start_col: end_col,
                end_line: start_line,
                end_col: start_col,
            }
        } else {
            Range {
                start_line,
                start_col,
                end_line,
                end_col,
            }
        }
    }

    fn from_positions(start: Pos, end: Pos) -> Range {
        Range::new(start.line, start.col, end.line, end.col)
    }
}

/// An old range and the new range that replaces it, in characters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RangeMapping {
    pub original: Range,
    pub modified: Range,
}

/// A changed stretch of lines with the characters that changed inside it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Change {
    pub original: LineRange,
    pub modified: LineRange,
    pub inner: Vec<RangeMapping>,
}

// --------------------------------------------------------- sequence diffs

/// The same stretch of two sequences: `a` of the first, `b` of the second.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SeqDiff {
    a: OffsetRange,
    b: OffsetRange,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct OffsetPair {
    a: Off,
    b: Off,
}

impl OffsetPair {
    const ZERO: OffsetPair = OffsetPair { a: 0, b: 0 };
    const MAX: OffsetPair = OffsetPair { a: FAR, b: FAR };

    fn delta(self, by: Off) -> OffsetPair {
        OffsetPair {
            a: self.a + by,
            b: self.b + by,
        }
    }
}

impl SeqDiff {
    fn new(a: OffsetRange, b: OffsetRange) -> SeqDiff {
        SeqDiff { a, b }
    }

    fn from_pairs(start: OffsetPair, end: OffsetPair) -> SeqDiff {
        SeqDiff::new(
            OffsetRange::new(start.a, end.a),
            OffsetRange::new(start.b, end.b),
        )
    }

    fn swap(self) -> SeqDiff {
        SeqDiff::new(self.b, self.a)
    }

    fn join(self, other: SeqDiff) -> SeqDiff {
        SeqDiff::new(self.a.join(other.a), self.b.join(other.b))
    }

    fn delta(self, by: Off) -> SeqDiff {
        SeqDiff::new(self.a.delta(by), self.b.delta(by))
    }

    fn delta_start(self, by: Off) -> SeqDiff {
        SeqDiff::new(self.a.delta_start(by), self.b.delta_start(by))
    }

    fn delta_end(self, by: Off) -> SeqDiff {
        SeqDiff::new(self.a.delta_end(by), self.b.delta_end(by))
    }

    fn intersect(self, other: SeqDiff) -> Option<SeqDiff> {
        Some(SeqDiff::new(
            self.a.intersect(other.a)?,
            self.b.intersect(other.b)?,
        ))
    }

    fn starts(self) -> OffsetPair {
        OffsetPair {
            a: self.a.start,
            b: self.b.start,
        }
    }

    fn ends(self) -> OffsetPair {
        OffsetPair {
            a: self.a.end,
            b: self.b.end,
        }
    }
}

/// The stretches between the diffs: what the two sequences have in common.
fn invert(diffs: &[SeqDiff], doc1_len: Off) -> Vec<SeqDiff> {
    let mut out = Vec::with_capacity(diffs.len() + 1);
    let mut prev: Option<SeqDiff> = None;
    for item in diffs.iter().copied().map(Some).chain(std::iter::once(None)) {
        let start = prev.map_or(OffsetPair::ZERO, SeqDiff::ends);
        let end = item.map_or(
            OffsetPair {
                a: doc1_len,
                b: prev.map_or(0, |a| a.b.end - a.a.end) + doc1_len,
            },
            SeqDiff::starts,
        );
        out.push(SeqDiff::from_pairs(start, end));
        prev = item;
    }
    out
}

/// What a diff works on: lines or characters.
trait Sequence {
    fn len(&self) -> Off;
    /// The element, or -1 outside the sequence.
    fn get(&self, at: Off) -> i64;
    /// The higher, the better a place to start or end a change. Never negative.
    fn boundary_score(&self, at: Off) -> i64;
    /// Equal even where `get` ignores differences (the whitespace around a line).
    fn strongly_equal(&self, a: Off, b: Off) -> bool;
}

struct Timeout {
    deadline: Option<Instant>,
    ticks: Cell<u32>,
    expired: Cell<bool>,
}

impl Timeout {
    fn new(limit: Option<Duration>) -> Timeout {
        Timeout {
            deadline: limit.map(|d| Instant::now() + d),
            ticks: Cell::new(0),
            expired: Cell::new(false),
        }
    }

    fn is_valid(&self) -> bool {
        if self.expired.get() {
            return false;
        }
        if let Some(deadline) = self.deadline {
            // reading the clock is the expensive part: once in a while is enough
            let ticks = self.ticks.get().wrapping_add(1);
            self.ticks.set(ticks);
            if ticks.is_multiple_of(256) && Instant::now() >= deadline {
                self.expired.set(true);
                return false;
            }
        }
        true
    }
}

struct DiffResult {
    diffs: Vec<SeqDiff>,
}

/// Everything changed: the answer when there is nothing to compare or no time left.
fn trivial(a: &dyn Sequence, b: &dyn Sequence) -> DiffResult {
    DiffResult {
        diffs: vec![SeqDiff::new(
            OffsetRange::new(0, a.len()),
            OffsetRange::new(0, b.len()),
        )],
    }
}

/// `O(M*N)` and supports a score for equal elements (used for lines: long lines weigh more).
fn dynamic_programming(
    a: &dyn Sequence,
    b: &dyn Sequence,
    timeout: &Timeout,
    equality_score: Option<&dyn Fn(usize, usize) -> f64>,
) -> DiffResult {
    let (n, m) = (a.len() as usize, b.len() as usize);
    if n == 0 || m == 0 {
        return trivial(a, b);
    }
    let at = |s1: usize, s2: usize| s1 * m + s2;
    let mut lcs = vec![0f64; n * m];
    let mut directions = vec![0u8; n * m];
    let mut lengths = vec![0u32; n * m];

    for s1 in 0..n {
        for s2 in 0..m {
            if !timeout.is_valid() {
                return trivial(a, b);
            }
            let horizontal = if s1 == 0 { 0.0 } else { lcs[at(s1 - 1, s2)] };
            let vertical = if s2 == 0 { 0.0 } else { lcs[at(s1, s2 - 1)] };

            let extended = if a.get(s1 as Off) == b.get(s2 as Off) {
                let mut score = if s1 == 0 || s2 == 0 {
                    0.0
                } else {
                    lcs[at(s1 - 1, s2 - 1)]
                };
                if s1 > 0 && s2 > 0 && directions[at(s1 - 1, s2 - 1)] == 3 {
                    // prefer consecutive diagonals
                    score += lengths[at(s1 - 1, s2 - 1)] as f64;
                }
                score + equality_score.map_or(1.0, |f| f(s1, s2))
            } else {
                -1.0
            };

            let value = horizontal.max(vertical).max(extended);
            if value == extended {
                // prefer diagonals
                let previous = if s1 > 0 && s2 > 0 {
                    lengths[at(s1 - 1, s2 - 1)]
                } else {
                    0
                };
                lengths[at(s1, s2)] = previous + 1;
                directions[at(s1, s2)] = 3;
            } else if value == horizontal {
                lengths[at(s1, s2)] = 0;
                directions[at(s1, s2)] = 1;
            } else if value == vertical {
                lengths[at(s1, s2)] = 0;
                directions[at(s1, s2)] = 2;
            }
            lcs[at(s1, s2)] = value;
        }
    }

    let mut result = Vec::new();
    let (mut last1, mut last2) = (n as Off, m as Off);
    let mut report = |s1: Off, s2: Off, last1: &mut Off, last2: &mut Off| {
        if s1 + 1 != *last1 || s2 + 1 != *last2 {
            result.push(SeqDiff::new(
                OffsetRange::new(s1 + 1, *last1),
                OffsetRange::new(s2 + 1, *last2),
            ));
        }
        *last1 = s1;
        *last2 = s2;
    };
    let (mut s1, mut s2) = (n as Off - 1, m as Off - 1);
    while s1 >= 0 && s2 >= 0 {
        match directions[at(s1 as usize, s2 as usize)] {
            3 => {
                report(s1, s2, &mut last1, &mut last2);
                s1 -= 1;
                s2 -= 1;
            }
            1 => s1 -= 1,
            _ => s2 -= 1,
        }
    }
    report(-1, -1, &mut last1, &mut last2);
    result.reverse();
    DiffResult { diffs: result }
}

/// An array that also takes negative indices; unset entries read as the default.
struct NegVec<T: Copy + Default> {
    pos: Vec<T>,
    neg: Vec<T>,
}

impl<T: Copy + Default> NegVec<T> {
    fn new() -> NegVec<T> {
        NegVec {
            pos: Vec::new(),
            neg: Vec::new(),
        }
    }

    fn get(&self, idx: Off) -> T {
        let (v, i) = if idx < 0 {
            (&self.neg, (-idx - 1) as usize)
        } else {
            (&self.pos, idx as usize)
        };
        v.get(i).copied().unwrap_or_default()
    }

    fn set(&mut self, idx: Off, value: T) {
        let (v, i) = if idx < 0 {
            (&mut self.neg, (-idx - 1) as usize)
        } else {
            (&mut self.pos, idx as usize)
        };
        if i >= v.len() {
            v.resize(i + 1, T::default());
        }
        v[i] = value;
    }
}

struct Snake {
    prev: Option<usize>,
    x: Off,
    y: Off,
    len: Off,
}

/// `O(ND)`; the original's default for long sequences.
fn myers(seq1: &dyn Sequence, seq2: &dyn Sequence, timeout: &Timeout) -> DiffResult {
    let (lx, ly) = (seq1.len(), seq2.len());
    if lx == 0 || ly == 0 {
        return trivial(seq1, seq2);
    }
    let after_snake = |mut x: Off, mut y: Off| {
        while x < lx && y < ly && seq1.get(x) == seq2.get(y) {
            x += 1;
            y += 1;
        }
        x
    };

    let mut v: NegVec<Off> = NegVec::new();
    v.set(0, after_snake(0, 0));
    let mut snakes: Vec<Snake> = Vec::new();
    let mut paths: NegVec<Option<usize>> = NegVec::new();
    if v.get(0) == 0 {
        paths.set(0, None);
    } else {
        snakes.push(Snake {
            prev: None,
            x: 0,
            y: 0,
            len: v.get(0),
        });
        paths.set(0, Some(0));
    }

    let mut d: Off = 0;
    let mut k: Off;
    'search: loop {
        d += 1;
        if !timeout.is_valid() {
            return trivial(seq1, seq2);
        }
        // the original skips the diagonals that cannot influence the result
        let lower = -d.min(ly + (d % 2));
        let upper = d.min(lx + (d % 2));
        k = lower;
        while k <= upper {
            let top = if k == upper { -1 } else { v.get(k + 1) };
            let left = if k == lower { -1 } else { v.get(k - 1) + 1 };
            let x = top.max(left).min(lx);
            let y = x - k;
            if x > lx || y > ly {
                k += 2;
                continue;
            }
            let new_x = after_snake(x, y);
            v.set(k, new_x);
            let last = if x == top {
                paths.get(k + 1)
            } else {
                paths.get(k - 1)
            };
            if new_x != x {
                snakes.push(Snake {
                    prev: last,
                    x,
                    y,
                    len: new_x - x,
                });
                paths.set(k, Some(snakes.len() - 1));
            } else {
                paths.set(k, last);
            }
            if v.get(k) == lx && v.get(k) - k == ly {
                break 'search;
            }
            k += 2;
        }
    }

    let mut path = paths.get(k);
    let mut result = Vec::new();
    let (mut last1, mut last2) = (lx, ly);
    loop {
        let (end_x, end_y) = path.map_or((0, 0), |p| {
            (snakes[p].x + snakes[p].len, snakes[p].y + snakes[p].len)
        });
        if end_x != last1 || end_y != last2 {
            result.push(SeqDiff::new(
                OffsetRange::new(end_x, last1),
                OffsetRange::new(end_y, last2),
            ));
        }
        let Some(p) = path else { break };
        last1 = snakes[p].x;
        last2 = snakes[p].y;
        path = snakes[p].prev;
    }
    result.reverse();
    DiffResult { diffs: result }
}

// ------------------------------------------------------ the two sequences

/// The lines of a text; two lines are the same when they are equal without surrounding whitespace.
struct LineSeq<'a> {
    hashes: Vec<i64>,
    lines: &'a [Vec<char>],
}

fn indentation(line: &[char]) -> i64 {
    line.iter()
        .take_while(|c| **c == ' ' || **c == '\t')
        .count() as i64
}

impl LineSeq<'_> {
    /// The characters of the lines in `range` that are not whitespace.
    fn non_whitespace_len(&self, range: OffsetRange) -> usize {
        (range.start..range.end)
            .filter_map(|i| self.lines.get(i as usize))
            .flat_map(|l| l.iter())
            .filter(|c| !c.is_whitespace())
            .count()
    }
}

impl Sequence for LineSeq<'_> {
    fn len(&self) -> Off {
        self.hashes.len() as Off
    }

    fn get(&self, at: Off) -> i64 {
        usize::try_from(at)
            .ok()
            .and_then(|i| self.hashes.get(i))
            .copied()
            .unwrap_or(-1)
    }

    fn boundary_score(&self, at: Off) -> i64 {
        let line = |i: Off| usize::try_from(i).ok().and_then(|i| self.lines.get(i));
        let before = if at == 0 {
            0
        } else {
            line(at - 1).map_or(0, |l| indentation(l))
        };
        let after = if at == self.len() {
            0
        } else {
            line(at).map_or(0, |l| indentation(l))
        };
        1000 - (before + after)
    }

    fn strongly_equal(&self, a: Off, b: Off) -> bool {
        let line = |i: Off| usize::try_from(i).ok().and_then(|i| self.lines.get(i));
        line(a) == line(b)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    WordLower,
    WordUpper,
    WordNumber,
    End,
    Other,
    Separator,
    Space,
    LineBreakCr,
    LineBreakLf,
}

fn category(code: i64) -> Category {
    match code {
        10 => Category::LineBreakLf,
        13 => Category::LineBreakCr,
        32 | 9 => Category::Space,
        97..=122 => Category::WordLower,
        65..=90 => Category::WordUpper,
        48..=57 => Category::WordNumber,
        -1 => Category::End,
        44 | 59 => Category::Separator,
        _ => Category::Other,
    }
}

fn category_score(c: Category) -> i64 {
    match c {
        Category::WordLower | Category::WordUpper | Category::WordNumber => 0,
        Category::End => 10,
        Category::Other => 2,
        Category::Separator => 30,
        Category::Space => 3,
        Category::LineBreakCr | Category::LineBreakLf => 10,
    }
}

fn is_word_char(code: i64) -> bool {
    matches!(code, 97..=122 | 65..=90 | 48..=57)
}

/// The characters of a stretch of lines, with a line break between the lines. With whitespace
/// ignored every line is trimmed first, and `translate_*` puts the trimmed part back.
struct CharSeq {
    elements: Vec<i64>,
    first_offset_by_line: Vec<Off>,
    line_start_offsets: Vec<Off>,
    trimmed_ws: Vec<Off>,
    start_line: i64,
}

fn trim_start(line: &[char]) -> &[char] {
    let n = line.iter().take_while(|c| c.is_whitespace()).count();
    &line[n..]
}

fn trim_end(line: &[char]) -> &[char] {
    let n = line.iter().rev().take_while(|c| c.is_whitespace()).count();
    &line[..line.len() - n]
}

impl CharSeq {
    fn new(lines: &[Vec<char>], range: Range, consider_whitespace: bool) -> CharSeq {
        let mut seq = CharSeq {
            elements: Vec::new(),
            first_offset_by_line: vec![0],
            line_start_offsets: Vec::new(),
            trimmed_ws: Vec::new(),
            start_line: range.start_line,
        };
        for line_number in range.start_line..=range.end_line {
            let mut line: &[char] = usize::try_from(line_number - 1)
                .ok()
                .and_then(|i| lines.get(i))
                .map_or(&[], |l| l.as_slice());
            let mut line_start_offset = 0;
            if line_number == range.start_line && range.start_col > 1 {
                line_start_offset = range.start_col - 1;
                line = &line[(line_start_offset as usize).min(line.len())..];
            }
            seq.line_start_offsets.push(line_start_offset);

            let mut trimmed_ws = 0;
            if !consider_whitespace {
                let trimmed = trim_start(line);
                trimmed_ws = (line.len() - trimmed.len()) as Off;
                line = trim_end(trimmed);
            }
            seq.trimmed_ws.push(trimmed_ws);

            let length = if line_number == range.end_line {
                (range.end_col - 1 - line_start_offset - trimmed_ws).min(line.len() as Off)
            } else {
                line.len() as Off
            };
            seq.elements
                .extend(line.iter().take(length.max(0) as usize).map(|c| *c as i64));

            if line_number < range.end_line {
                seq.elements.push('\n' as i64);
                seq.first_offset_by_line.push(seq.elements.len() as Off);
            }
        }
        seq
    }

    fn text(&self, range: OffsetRange) -> String {
        (range.start..range.end)
            .filter_map(|i| usize::try_from(i).ok().and_then(|i| self.elements.get(i)))
            .filter_map(|c| char::from_u32(*c as u32))
            .collect()
    }

    fn translate_offset(&self, offset: Off, left: bool) -> Pos {
        let i = self
            .first_offset_by_line
            .partition_point(|v| *v <= offset)
            .saturating_sub(1);
        let line_offset = offset - self.first_offset_by_line[i];
        Pos {
            line: self.start_line + i as i64,
            col: 1
                + self.line_start_offsets[i]
                + line_offset
                + if line_offset == 0 && left {
                    0
                } else {
                    self.trimmed_ws[i]
                },
        }
    }

    fn translate_range(&self, range: OffsetRange) -> Range {
        let p1 = self.translate_offset(range.start, false);
        let p2 = self.translate_offset(range.end, true);
        if p2.is_before(p1) {
            Range::from_positions(p2, p2)
        } else {
            Range::from_positions(p1, p2)
        }
    }

    /// The word (letters and digits) around `offset`.
    fn find_word_containing(&self, offset: Off) -> Option<OffsetRange> {
        if offset < 0 || offset >= self.len() || !is_word_char(self.get(offset)) {
            return None;
        }
        let mut start = offset;
        while start > 0 && is_word_char(self.get(start - 1)) {
            start -= 1;
        }
        let mut end = offset;
        while end < self.len() && is_word_char(self.get(end)) {
            end += 1;
        }
        Some(OffsetRange::new(start, end))
    }

    fn count_lines_in(&self, range: OffsetRange) -> Off {
        self.translate_offset(range.end, false).line
            - self.translate_offset(range.start, false).line
    }

    fn extend_to_full_lines(&self, range: OffsetRange) -> OffsetRange {
        let first = &self.first_offset_by_line;
        let before = first.partition_point(|x| *x <= range.start);
        let start = if before == 0 { 0 } else { first[before - 1] };
        let after = first.partition_point(|x| !(range.end <= *x));
        let end = first.get(after).copied().unwrap_or(self.len());
        OffsetRange::new(start, end)
    }
}

impl Sequence for CharSeq {
    fn len(&self) -> Off {
        self.elements.len() as Off
    }

    fn get(&self, at: Off) -> i64 {
        usize::try_from(at)
            .ok()
            .and_then(|i| self.elements.get(i))
            .copied()
            .unwrap_or(-1)
    }

    fn boundary_score(&self, at: Off) -> i64 {
        let prev = category(if at > 0 { self.get(at - 1) } else { -1 });
        let next = category(if at < self.len() { self.get(at) } else { -1 });

        if prev == Category::LineBreakCr && next == Category::LineBreakLf {
            // do not break between \r and \n
            return 0;
        }
        if prev == Category::LineBreakLf {
            // prefer the line break before the change
            return 150;
        }
        let mut score = 0;
        if prev != next {
            score += 10;
            if prev == Category::WordLower && next == Category::WordUpper {
                score += 1;
            }
        }
        score + category_score(prev) + category_score(next)
    }

    fn strongly_equal(&self, a: Off, b: Off) -> bool {
        self.get(a) == self.get(b)
    }
}

// --------------------------------------------------- the clean-up heuristics

fn optimize_sequence_diffs(
    s1: &dyn Sequence,
    s2: &dyn Sequence,
    diffs: Vec<SeqDiff>,
) -> Vec<SeqDiff> {
    let mut result = join_by_shifting(s1, s2, diffs);
    // sometimes a second round improves the result
    result = join_by_shifting(s1, s2, result);
    shift_diffs(s1, s2, result)
}

/// Turns `[add "," after Bar] [add "Foo " after the space]` into `[add ", Foo" after Bar]`.
fn join_by_shifting(s1: &dyn Sequence, s2: &dyn Sequence, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    if diffs.is_empty() {
        return diffs;
    }
    let mut result = vec![diffs[0]];

    // first move them all to the left as far as possible and join them where that works
    for &next in &diffs[1..] {
        let prev = result[result.len() - 1];
        let mut cur = next;
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = cur.a.start - prev.a.end;
            let mut d = 1;
            while d <= length {
                if s1.get(cur.a.start - d) != s1.get(cur.a.end - d)
                    || s2.get(cur.b.start - d) != s2.get(cur.b.end - d)
                {
                    break;
                }
                d += 1;
            }
            d -= 1;
            if d == length {
                let last = result.len() - 1;
                result[last] = SeqDiff::new(
                    OffsetRange::new(prev.a.start, cur.a.end - length),
                    OffsetRange::new(prev.b.start, cur.b.end - length),
                );
                continue;
            }
            cur = cur.delta(-d);
        }
        result.push(cur);
    }

    // then all to the right, and join again
    let mut result2 = Vec::with_capacity(result.len());
    for i in 0..result.len().saturating_sub(1) {
        let next = result[i + 1];
        let mut cur = result[i];
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = next.a.start - cur.a.end;
            let mut d = 0;
            while d < length {
                if !s1.strongly_equal(cur.a.start + d, cur.a.end + d)
                    || !s2.strongly_equal(cur.b.start + d, cur.b.end + d)
                {
                    break;
                }
                d += 1;
            }
            if d == length {
                result[i + 1] = SeqDiff::new(
                    OffsetRange::new(cur.a.start + length, next.a.end),
                    OffsetRange::new(cur.b.start + length, next.b.end),
                );
                continue;
            }
            if d > 0 {
                cur = cur.delta(d);
            }
        }
        result2.push(cur);
    }
    if let Some(last) = result.last() {
        result2.push(*last);
    }
    result2
}

/// Moves insertions and deletions to where they read best (at word and line boundaries).
fn shift_diffs(s1: &dyn Sequence, s2: &dyn Sequence, mut diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    for i in 0..diffs.len() {
        let prev = if i > 0 { Some(diffs[i - 1]) } else { None };
        let diff = diffs[i];
        let next = diffs.get(i + 1).copied();

        let valid1 = OffsetRange::new(
            prev.map_or(0, |p| p.a.end + 1),
            next.map_or(s1.len(), |n| n.a.start - 1),
        );
        let valid2 = OffsetRange::new(
            prev.map_or(0, |p| p.b.end + 1),
            next.map_or(s2.len(), |n| n.b.start - 1),
        );

        if diff.a.is_empty() {
            diffs[i] = shift_to_better_position(diff, s1, s2, valid1, valid2);
        } else if diff.b.is_empty() {
            diffs[i] = shift_to_better_position(diff.swap(), s2, s1, valid2, valid1).swap();
        }
    }
    diffs
}

fn shift_to_better_position(
    diff: SeqDiff,
    s1: &dyn Sequence,
    s2: &dyn Sequence,
    valid1: OffsetRange,
    valid2: OffsetRange,
) -> SeqDiff {
    const MAX_SHIFT: Off = 100;

    let mut before = 1;
    while diff.a.start - before >= valid1.start
        && diff.b.start - before >= valid2.start
        && s2.strongly_equal(diff.b.start - before, diff.b.end - before)
        && before < MAX_SHIFT
    {
        before += 1;
    }
    before -= 1;

    let mut after = 0;
    while diff.a.start + after < valid1.end
        && diff.b.end + after < valid2.end
        && s2.strongly_equal(diff.b.start + after, diff.b.end + after)
        && after < MAX_SHIFT
    {
        after += 1;
    }

    if before == 0 && after == 0 {
        return diff;
    }

    let (mut best_delta, mut best_score) = (0, -1);
    for delta in -before..=after {
        let score = s1.boundary_score(diff.a.start + delta)
            + s2.boundary_score(diff.b.start + delta)
            + s2.boundary_score(diff.b.end + delta);
        if score > best_score {
            best_score = score;
            best_delta = delta;
        }
    }
    diff.delta(best_delta)
}

/// Joins diffs that are only two or fewer elements apart.
fn remove_short_matches(diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut result: Vec<SeqDiff> = Vec::new();
    for s in diffs {
        match result.last_mut() {
            None => result.push(s),
            Some(last) => {
                if s.a.start - last.a.end <= 2 || s.b.start - last.b.end <= 2 {
                    *last = SeqDiff::new(last.a.join(s.a), last.b.join(s.b));
                } else {
                    result.push(s);
                }
            }
        }
    }
    result
}

/// A change inside a word is a change of the whole word, unless most of the word is the same.
fn extend_to_entire_words(
    s1: &CharSeq,
    s2: &CharSeq,
    diffs: Vec<SeqDiff>,
    find_parent: fn(&CharSeq, Off) -> Option<OffsetRange>,
    force: bool,
) -> Vec<SeqDiff> {
    struct State {
        equal: VecDeque<SeqDiff>,
        additional: Vec<SeqDiff>,
        last_point: OffsetPair,
    }

    fn scan_word(
        st: &mut State,
        s1: &CharSeq,
        s2: &CharSeq,
        find_parent: fn(&CharSeq, Off) -> Option<OffsetRange>,
        force: bool,
        pair: OffsetPair,
        equal_mapping: SeqDiff,
    ) {
        if pair.a < st.last_point.a || pair.b < st.last_point.b {
            return;
        }
        let (Some(w1), Some(w2)) = (find_parent(s1, pair.a), find_parent(s2, pair.b)) else {
            return;
        };
        let mut w = SeqDiff::new(w1, w2);
        let Some(equal_part) = w.intersect(equal_mapping) else {
            return;
        };
        let (mut equal1, mut equal2) = (equal_part.a.len(), equal_part.b.len());

        // the word does not touch the equal mappings before it, but it may touch the next ones
        while let Some(&next) = st.equal.front() {
            if !(next.a.intersects(w.a) || next.b.intersects(w.b)) {
                break;
            }
            let (Some(v1), Some(v2)) =
                (find_parent(s1, next.a.start), find_parent(s2, next.b.start))
            else {
                break;
            };
            let v = SeqDiff::new(v1, v2);
            if let Some(part) = v.intersect(next) {
                equal1 += part.a.len();
                equal2 += part.b.len();
            }
            w = w.join(v);
            if w.a.end >= next.a.end {
                // the word extends beyond the next equal mapping
                st.equal.pop_front();
            } else {
                break;
            }
        }

        let (equal, total) = (equal1 + equal2, w.a.len() + w.b.len());
        if (force && equal < total) || (equal as f64) < (total as f64) * 2.0 / 3.0 {
            st.additional.push(w);
        }
        st.last_point = w.ends();
    }

    let mut st = State {
        equal: invert(&diffs, s1.len()).into(),
        additional: Vec::new(),
        last_point: OffsetPair::ZERO,
    };
    while let Some(next) = st.equal.pop_front() {
        if next.a.is_empty() {
            continue;
        }
        scan_word(&mut st, s1, s2, find_parent, force, next.starts(), next);
        // the equal part is not empty, so -1 is a character that is equal in both
        scan_word(
            &mut st,
            s1,
            s2,
            find_parent,
            force,
            next.ends().delta(-1),
            next,
        );
    }

    merge_diffs(diffs, st.additional)
}

fn merge_diffs(first: Vec<SeqDiff>, second: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let (mut first, mut second): (VecDeque<_>, VecDeque<_>) = (first.into(), second.into());
    let mut result: Vec<SeqDiff> = Vec::new();
    while !first.is_empty() || !second.is_empty() {
        let take_first = match (first.front(), second.front()) {
            (Some(a), Some(b)) => a.a.start < b.a.start,
            (Some(_), None) => true,
            _ => false,
        };
        let next = if take_first {
            first.pop_front()
        } else {
            second.pop_front()
        };
        let Some(next) = next else { break };
        match result.last_mut() {
            Some(last) if last.a.end >= next.a.start => *last = last.join(next),
            _ => result.push(next),
        }
    }
    result
}

/// Joins line diffs that are only separated by a few characters.
fn remove_very_short_matching_lines(s1: &LineSeq, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut diffs = diffs;
    if diffs.is_empty() {
        return diffs;
    }
    let mut counter = 0;
    loop {
        let mut repeat = false;
        let mut result = vec![diffs[0]];
        for &cur in &diffs[1..] {
            let last = result[result.len() - 1];
            let unchanged = OffsetRange::new(last.a.end, cur.a.start);
            let join = s1.non_whitespace_len(unchanged) <= 4
                && (last.a.len() + last.b.len() > 5 || cur.a.len() + cur.b.len() > 5);
            if join {
                repeat = true;
                let at = result.len() - 1;
                result[at] = result[at].join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        let again = counter < 10 && repeat;
        counter += 1;
        if !again {
            break;
        }
    }
    diffs
}

/// Joins character diffs that only have a few characters between them, when both are big.
fn remove_very_short_matching_text_between_long_diffs(
    s1: &CharSeq,
    s2: &CharSeq,
    diffs: Vec<SeqDiff>,
) -> Vec<SeqDiff> {
    let mut diffs = diffs;
    if diffs.is_empty() {
        return diffs;
    }

    let should_join = |before: SeqDiff, after: SeqDiff| -> bool {
        let unchanged = OffsetRange::new(before.a.end, after.a.start);
        if s1.count_lines_in(unchanged) > 5 || unchanged.len() > 500 {
            return false;
        }
        let text = s1.text(unchanged);
        let text = text.trim();
        if text.chars().count() > 20 || text.contains('\n') || text.contains('\r') {
            return false;
        }

        let before_lines1 = s1.count_lines_in(before.a);
        let before_len1 = before.a.len();
        let before_lines2 = s2.count_lines_in(before.b);
        let before_len2 = before.b.len();
        let after_lines1 = s1.count_lines_in(after.a);
        let after_len1 = after.a.len();
        let after_lines2 = s2.count_lines_in(after.b);
        let after_len2 = after.b.len();

        const MAX: f64 = (2 * 40 + 50) as f64;
        let cap = |v: f64| v.min(MAX);
        let side = |l1: Off, n1: Off, l2: Off, n2: Off| -> f64 {
            (cap((l1 * 40 + n1) as f64).powf(1.5) + cap((l2 * 40 + n2) as f64).powf(1.5)).powf(1.5)
        };
        side(before_lines1, before_len1, before_lines2, before_len2)
            + side(after_lines1, after_len1, after_lines2, after_len2)
            > (MAX.powf(1.5)).powf(1.5) * 1.3
    };

    let mut counter = 0;
    loop {
        let mut repeat = false;
        let mut result = vec![diffs[0]];
        for &cur in &diffs[1..] {
            let last = result[result.len() - 1];
            if should_join(last, cur) {
                repeat = true;
                let at = result.len() - 1;
                result[at] = result[at].join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        let again = counter < 10 && repeat;
        counter += 1;
        if !again {
            break;
        }
    }

    // a short rest of a line in front of or behind a big change belongs to the change
    let mut out: Vec<SeqDiff> = Vec::new();
    for i in 0..diffs.len() {
        let cur = diffs[i];
        let prev = if i > 0 { Some(diffs[i - 1]) } else { None };
        let next = diffs.get(i + 1).copied();
        let mut new_diff = cur;

        let big = cur.a.len() + cur.b.len() > 100;
        let should_mark = |text: &str| !text.is_empty() && text.trim().chars().count() <= 3 && big;

        let full = s1.extend_to_full_lines(cur.a);
        let prefix = s1.text(OffsetRange::new(full.start, cur.a.start));
        if should_mark(&prefix) {
            new_diff = new_diff.delta_start(-(prefix.chars().count() as Off));
        }
        let suffix = s1.text(OffsetRange::new(cur.a.end, full.end));
        if should_mark(&suffix) {
            new_diff = new_diff.delta_end(suffix.chars().count() as Off);
        }

        let available = SeqDiff::from_pairs(
            prev.map_or(OffsetPair::ZERO, SeqDiff::ends),
            next.map_or(OffsetPair::MAX, SeqDiff::starts),
        );
        let Some(result) = new_diff.intersect(available) else {
            continue;
        };
        match out.last_mut() {
            Some(last) if result.starts() == last.ends() => *last = last.join(result),
            _ => out.push(result),
        }
    }
    out
}

// ------------------------------------------------------------ the diff

fn chars(line: &str) -> Vec<char> {
    line.chars().collect()
}

/// Valid line number of a text of `lines`.
fn valid_line(line: i64, lines: &[Vec<char>]) -> bool {
    line >= 1 && line <= lines.len() as i64
}

fn line_len(lines: &[Vec<char>], line: i64) -> i64 {
    usize::try_from(line - 1)
        .ok()
        .and_then(|i| lines.get(i))
        .map_or(0, |l| l.len() as i64)
}

fn normalize_position(pos: Pos, lines: &[Vec<char>]) -> Pos {
    if pos.line < 1 {
        return Pos { line: 1, col: 1 };
    }
    if pos.line > lines.len() as i64 {
        return Pos {
            line: lines.len() as i64,
            col: lines.last().map_or(0, |l| l.len() as i64) + 1,
        };
    }
    let len = line_len(lines, pos.line);
    if pos.col > len + 1 {
        return Pos {
            line: pos.line,
            col: len + 1,
        };
    }
    pos
}

/// The line ranges as a range of characters: whole lines, in a way that is valid even at the
/// end of the text. `None` for the combination the original calls impossible.
fn to_range_mapping(
    original: LineRange,
    modified: LineRange,
    old: &[Vec<char>],
    new: &[Vec<char>],
) -> Option<RangeMapping> {
    if valid_line(original.end, old) && valid_line(modified.end, new) {
        return Some(RangeMapping {
            original: Range::new(original.start, 1, original.end, 1),
            modified: Range::new(modified.start, 1, modified.end, 1),
        });
    }
    if !original.is_empty() && !modified.is_empty() {
        let end = |r: LineRange, lines: &[Vec<char>]| {
            normalize_position(
                Pos {
                    line: r.end - 1,
                    col: FAR,
                },
                lines,
            )
        };
        return Some(RangeMapping {
            original: Range::from_positions(
                Pos {
                    line: original.start,
                    col: 1,
                },
                end(original, old),
            ),
            modified: Range::from_positions(
                Pos {
                    line: modified.start,
                    col: 1,
                },
                end(modified, new),
            ),
        });
    }
    if original.start > 1 && modified.start > 1 {
        let at = |line: i64, lines: &[Vec<char>]| normalize_position(Pos { line, col: FAR }, lines);
        return Some(RangeMapping {
            original: Range::from_positions(at(original.start - 1, old), at(original.end - 1, old)),
            modified: Range::from_positions(at(modified.start - 1, new), at(modified.end - 1, new)),
        });
    }
    None
}

/// The character changes of one changed stretch of lines.
fn refine_diff(
    old: &[Vec<char>],
    new: &[Vec<char>],
    diff: SeqDiff,
    timeout: &Timeout,
    consider_whitespace: bool,
) -> Option<Vec<RangeMapping>> {
    let mapping = to_range_mapping(
        LineRange::new(diff.a.start + 1, diff.a.end + 1),
        LineRange::new(diff.b.start + 1, diff.b.end + 1),
        old,
        new,
    )?;
    let slice1 = CharSeq::new(old, mapping.original, consider_whitespace);
    let slice2 = CharSeq::new(new, mapping.modified, consider_whitespace);

    let result = if slice1.len() + slice2.len() < 500 {
        dynamic_programming(&slice1, &slice2, timeout, None)
    } else {
        myers(&slice1, &slice2, timeout)
    };

    let mut diffs = optimize_sequence_diffs(&slice1, &slice2, result.diffs);
    diffs = extend_to_entire_words(
        &slice1,
        &slice2,
        diffs,
        CharSeq::find_word_containing,
        false,
    );
    diffs = remove_short_matches(diffs);
    diffs = remove_very_short_matching_text_between_long_diffs(&slice1, &slice2, diffs);

    Some(
        diffs
            .into_iter()
            .map(|d| RangeMapping {
                original: slice1.translate_range(d.a),
                modified: slice2.translate_range(d.b),
            })
            .collect(),
    )
}

/// The lines a character change touches. A change that ends at the very start of a line (it
/// includes the line break) does not touch that line.
fn line_mapping(rm: RangeMapping, old: &[Vec<char>], new: &[Vec<char>]) -> (LineRange, LineRange) {
    let (mut start_delta, mut end_delta) = (0, 0);
    let (o, m) = (rm.original, rm.modified);

    if m.end_col == 1
        && o.end_col == 1
        && o.start_line + start_delta <= o.end_line
        && m.start_line + start_delta <= m.end_line
    {
        end_delta = -1;
    }
    if m.start_col > line_len(new, m.start_line)
        && o.start_col > line_len(old, o.start_line)
        && o.start_line <= o.end_line + end_delta
        && m.start_line <= m.end_line + end_delta
    {
        start_delta = 1;
    }

    (
        LineRange::new(o.start_line + start_delta, o.end_line + 1 + end_delta),
        LineRange::new(m.start_line + start_delta, m.end_line + 1 + end_delta),
    )
}

/// Groups character changes that touch the same or adjacent lines into changes of lines.
fn changes_from_mappings(
    mappings: Vec<RangeMapping>,
    old: &[Vec<char>],
    new: &[Vec<char>],
) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    let mut last: Option<(LineRange, LineRange)> = None;
    for rm in mappings {
        let (o, m) = line_mapping(rm, old, new);
        let grouped =
            last.is_some_and(|(lo, lm)| lo.intersects_or_touches(o) || lm.intersects_or_touches(m));
        match changes.last_mut() {
            Some(change) if grouped => {
                change.original = change.original.join(o);
                change.modified = change.modified.join(m);
                change.inner.push(rm);
            }
            _ => changes.push(Change {
                original: o,
                modified: m,
                inner: vec![rm],
            }),
        }
        last = Some((o, m));
    }
    changes
}

/// The changes between two texts, as VS Code's diff editor computes them. `ignore_trim_whitespace`
/// is the editor's default (on): indentation and trailing whitespace are not changes.
pub fn compute_diff(
    old: &[&str],
    new: &[&str],
    ignore_trim_whitespace: bool,
    time_limit: Option<Duration>,
) -> Option<Vec<Change>> {
    let old: Vec<Vec<char>> = old.iter().map(|l| chars(l)).collect();
    let new: Vec<Vec<char>> = new.iter().map(|l| chars(l)).collect();
    if old.is_empty() || new.is_empty() {
        return None;
    }
    if old.len() <= 1 && old == new {
        return Some(Vec::new());
    }
    if (old.len() == 1 && old[0].is_empty()) || (new.len() == 1 && new[0].is_empty()) {
        let end =
            |lines: &[Vec<char>]| (lines.len() as i64, lines[lines.len() - 1].len() as i64 + 1);
        let ((old_line, old_col), (new_line, new_col)) = (end(&old), end(&new));
        return Some(vec![Change {
            original: LineRange::new(1, old.len() as i64 + 1),
            modified: LineRange::new(1, new.len() as i64 + 1),
            inner: vec![RangeMapping {
                original: Range::new(1, 1, old_line, old_col),
                modified: Range::new(1, 1, new_line, new_col),
            }],
        }]);
    }

    let timeout = Timeout::new(time_limit);
    let consider_whitespace = !ignore_trim_whitespace;

    let mut hashes: HashMap<String, i64> = HashMap::new();
    let mut hash = |line: &[char]| -> i64 {
        let key: String = trim_end(trim_start(line)).iter().collect();
        let next = hashes.len() as i64;
        *hashes.entry(key).or_insert(next)
    };
    let old_hashes: Vec<i64> = old.iter().map(|l| hash(l)).collect();
    let new_hashes: Vec<i64> = new.iter().map(|l| hash(l)).collect();
    let seq1 = LineSeq {
        hashes: old_hashes,
        lines: &old,
    };
    let seq2 = LineSeq {
        hashes: new_hashes,
        lines: &new,
    };

    let line_result = if seq1.len() + seq2.len() < 1700 {
        // the improved algorithm for small texts: long equal lines count more
        let score = |i: usize, j: usize| -> f64 {
            if old[i] == new[j] {
                if new[j].is_empty() {
                    0.1
                } else {
                    1.0 + (1.0 + new[j].len() as f64).ln()
                }
            } else {
                0.99
            }
        };
        dynamic_programming(&seq1, &seq2, &timeout, Some(&score))
    } else {
        myers(&seq1, &seq2, &timeout)
    };

    let mut line_alignments = optimize_sequence_diffs(&seq1, &seq2, line_result.diffs);
    line_alignments = remove_very_short_matching_lines(&seq1, line_alignments);

    let mut alignments: Vec<RangeMapping> = Vec::new();
    let scan_whitespace =
        |alignments: &mut Vec<RangeMapping>, start1: i64, start2: i64, equal: i64| -> Option<()> {
            if !consider_whitespace {
                return Some(());
            }
            for i in 0..equal {
                let (o1, o2) = (start1 + i, start2 + i);
                if old.get(o1 as usize) != new.get(o2 as usize) {
                    // equal but for whitespace: diff these lines
                    let diff =
                        SeqDiff::new(OffsetRange::new(o1, o1 + 1), OffsetRange::new(o2, o2 + 1));
                    alignments.extend(refine_diff(
                        &old,
                        &new,
                        diff,
                        &timeout,
                        consider_whitespace,
                    )?);
                }
            }
            Some(())
        };

    let (mut last1, mut last2) = (0i64, 0i64);
    for diff in line_alignments {
        scan_whitespace(&mut alignments, last1, last2, diff.a.start - last1)?;
        last1 = diff.a.end;
        last2 = diff.b.end;
        alignments.extend(refine_diff(
            &old,
            &new,
            diff,
            &timeout,
            consider_whitespace,
        )?);
    }
    scan_whitespace(&mut alignments, last1, last2, old.len() as i64 - last1)?;

    Some(changes_from_mappings(alignments, &old, &new))
}

// ------------------------------------------------------------ the rows

/// Which old line shares a row with which new line (0-based), the way the diff editor lines them
/// up: lines that are unchanged side by side, and inside a change at the places where the
/// character diff says the two texts line up again; the side that has fewer lines in a piece is
/// padded at the end.
fn align_rows(
    changes: &[Change],
    old: &[Vec<char>],
    new_len: usize,
) -> Vec<(Option<usize>, Option<usize>)> {
    let old_len = old.len();
    let mut rows = Vec::with_capacity(old_len.max(new_len));
    let (mut o, mut m) = (1i64, 1i64);

    for change in changes {
        // unchanged lines come in pairs
        while o < change.original.start && m < change.modified.start {
            rows.push((Some(o as usize - 1), Some(m as usize - 1)));
            o += 1;
            m += 1;
        }
        for (old_piece, new_piece) in change_pieces(change, old) {
            for k in 0..old_piece.len().max(new_piece.len()) {
                rows.push((
                    (k < old_piece.len()).then(|| (old_piece.start + k) as usize - 1),
                    (k < new_piece.len()).then(|| (new_piece.start + k) as usize - 1),
                ));
            }
        }
        o = o.max(change.original.end);
        m = m.max(change.modified.end);
    }
    while o <= old_len as i64 && m <= new_len as i64 {
        rows.push((Some(o as usize - 1), Some(m as usize - 1)));
        o += 1;
        m += 1;
    }
    // never lose a line, whatever the diff said
    for line in o..=old_len as i64 {
        rows.push((Some(line as usize - 1), None));
    }
    for line in m..=new_len as i64 {
        rows.push((None, Some(line as usize - 1)));
    }
    rows
}

/// `computeRangeAlignment` of the diff editor for one change, for the side-by-side view: the
/// pieces (of old and new lines) that the editor makes equally tall.
fn change_pieces(change: &Change, old: &[Vec<char>]) -> Vec<(LineRange, LineRange)> {
    let mut pieces = Vec::new();
    let mut first = true;
    let mut last_old = change.original.start;
    let mut last_new = change.modified.start;

    let mut emit = |old_end: i64, new_end: i64, force: bool| {
        if old_end < last_old || new_end < last_new {
            return;
        }
        if first {
            first = false;
        } else if !force && (old_end == last_old || new_end == last_new) {
            // that would line up a line that is already lined up
            return;
        }
        let old_piece = LineRange::new(last_old, old_end);
        let new_piece = LineRange::new(last_new, new_end);
        if old_piece.is_empty() && new_piece.is_empty() {
            return;
        }
        pieces.push((old_piece, new_piece));
        last_old = old_end;
        last_new = new_end;
    };

    for inner in &change.inner {
        if inner.original.start_col > 1 && inner.modified.start_col > 1 {
            // some unchanged text in front of the change on this line
            emit(inner.original.start_line, inner.modified.start_line, false);
        }
        let max_column = if inner.original.end_line <= old.len() as i64 {
            line_len(old, inner.original.end_line) + 1
        } else {
            FAR
        };
        if inner.original.end_col < max_column {
            // some unchanged text behind the change on this line
            emit(inner.original.end_line, inner.modified.end_line, false);
        }
    }
    emit(change.original.end, change.modified.end, true);
    pieces
}

// ----------------------------------------------------------- for the view

/// A block of removed lines and the block of added lines that replaces it, laid out and marked up
/// like VS Code does.
#[derive(Debug, PartialEq, Eq)]
pub struct BlockDiff {
    /// Rows of the side-by-side view, as indices into the old and the new lines.
    pub rows: Vec<(Option<usize>, Option<usize>)>,
    /// The characters that changed in each old / new line.
    pub old_marks: Vec<Vec<StdRange<usize>>>,
    pub new_marks: Vec<Vec<StdRange<usize>>>,
}

/// The characters of lines `from..=to` that the range covers, per line.
fn mark_lines(range: Range, lines: &[Vec<char>], marks: &mut [Vec<StdRange<usize>>]) {
    for line in range.start_line..=range.end_line {
        let Ok(index) = usize::try_from(line - 1) else {
            continue;
        };
        let (Some(text), Some(slot)) = (lines.get(index), marks.get_mut(index)) else {
            continue;
        };
        let from = if line == range.start_line {
            (range.start_col - 1).max(0) as usize
        } else {
            0
        };
        let to = if line == range.end_line {
            ((range.end_col - 1).max(0) as usize).min(text.len())
        } else {
            text.len()
        };
        if from < to {
            slot.push(from..to);
        }
    }
}

/// Lay out a block of removed `old` lines facing the added `new` lines. `None` when there is
/// nothing to compare (one side is empty) or the time ran out.
pub fn diff_block(old: &[&str], new: &[&str], time_limit: Duration) -> Option<BlockDiff> {
    let changes = compute_diff(old, new, true, Some(time_limit))?;
    let old_lines: Vec<Vec<char>> = old.iter().map(|l| chars(l)).collect();
    let new_lines: Vec<Vec<char>> = new.iter().map(|l| chars(l)).collect();

    let mut old_marks = vec![Vec::new(); old.len()];
    let mut new_marks = vec![Vec::new(); new.len()];
    for change in &changes {
        // a block that only adds or only removes lines is shown as whole lines
        if change.original.is_empty() || change.modified.is_empty() {
            continue;
        }
        for inner in &change.inner {
            if change.original.contains(inner.original.start_line) {
                mark_lines(inner.original, &old_lines, &mut old_marks);
            }
            if change.modified.contains(inner.modified.start_line) {
                mark_lines(inner.modified, &new_lines, &mut new_marks);
            }
        }
    }
    Some(BlockDiff {
        rows: align_rows(&changes, &old_lines, new.len()),
        old_marks,
        new_marks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vsdiff_cases::{CASES, Case};

    type Flat = Vec<((i64, i64), (i64, i64), Vec<[i64; 8]>)>;

    fn flatten(changes: &[Change]) -> Flat {
        changes
            .iter()
            .map(|c| {
                (
                    (c.original.start, c.original.end),
                    (c.modified.start, c.modified.end),
                    c.inner
                        .iter()
                        .map(|i| {
                            let (o, m) = (i.original, i.modified);
                            [
                                o.start_line,
                                o.start_col,
                                o.end_line,
                                o.end_col,
                                m.start_line,
                                m.start_col,
                                m.end_line,
                                m.end_col,
                            ]
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn expected(case: &Case) -> Flat {
        case.changes
            .iter()
            .map(|(o, m, inner)| (*o, *m, inner.to_vec()))
            .collect()
    }

    #[test]
    fn gives_the_same_changes_as_vs_code_for_every_recorded_text() {
        let mut wrong = Vec::new();
        for case in CASES {
            let got = compute_diff(case.old, case.new, case.ignore_trim, None).map(|c| flatten(&c));
            if got.as_ref() != Some(&expected(case)) {
                wrong.push((case.name, got));
            }
        }
        if let Some((name, got)) = wrong.first() {
            let case = CASES.iter().find(|c| c.name == *name).unwrap();
            panic!(
                "{} of {} texts differ from VS Code; the first, {name:?}:\n old {:#?}\n new {:#?}\n got  {got:?}\n want {:?}\nall: {:?}",
                wrong.len(),
                CASES.len(),
                case.old,
                case.new,
                expected(case),
                wrong.iter().map(|w| w.0).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn lines_the_rows_up_like_the_diff_editor_does_for_every_recorded_text() {
        let mut wrong = Vec::new();
        for case in CASES {
            let changes = compute_diff(case.old, case.new, case.ignore_trim, None).unwrap();
            let old: Vec<Vec<char>> = case.old.iter().map(|l| chars(l)).collect();
            let got: Vec<(i64, i64)> = align_rows(&changes, &old, case.new.len())
                .into_iter()
                .map(|(o, n)| (o.map_or(-1, |o| o as i64), n.map_or(-1, |n| n as i64)))
                .collect();
            if got != case.rows {
                wrong.push((case.name, got));
            }
        }
        if let Some((name, got)) = wrong.first() {
            let case = CASES.iter().find(|c| c.name == *name).unwrap();
            panic!(
                "{} of {} texts are laid out differently; the first, {name:?}:\n got  {got:?}\n want {:?}",
                wrong.len(),
                CASES.len(),
                case.rows
            );
        }
    }

    fn texts(marks: &[StdRange<usize>], line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        marks
            .iter()
            .map(|r| chars[r.clone()].iter().collect())
            .collect()
    }

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn marks_the_changed_words_and_lays_the_rest_out_in_rows() {
        let old = ["let total = price * count;", "let gone = 1;"];
        let new = ["let total = price * quantity;"];
        let diff = diff_block(&old, &new, LIMIT).unwrap();
        assert_eq!(diff.rows, vec![(Some(0), Some(0)), (Some(1), None)]);
        assert_eq!(texts(&diff.new_marks[0], new[0]), vec!["quantity"]);
        assert_eq!(texts(&diff.old_marks[0], old[0]), vec!["count;"]);
    }

    #[test]
    fn a_reindented_block_keeps_matching_lines_on_one_row() {
        let old = [
            "let build",
            "  (a: string list)",
            "  : string option =",
            "  let apps =",
            "    match a with",
            "    | [] -> None",
        ];
        let new = [
            "let build (a: string list) : string option =",
            "  match a with",
            "  | [] -> None",
        ];
        let diff = diff_block(&old, &new, LIMIT).unwrap();
        assert_eq!(
            diff.rows,
            vec![
                (Some(0), Some(0)),
                (Some(1), None),
                (Some(2), None),
                (Some(3), None),
                (Some(4), Some(1)),
                (Some(5), Some(2)),
            ]
        );
        // the lines that only differ in indentation have no changed characters
        assert!(diff.old_marks[4].is_empty() && diff.new_marks[1].is_empty());
        assert!(diff.old_marks[5].is_empty() && diff.new_marks[2].is_empty());
        assert_eq!(texts(&diff.old_marks[3], old[3]), vec!["let apps ="]);
    }

    #[test]
    fn a_block_that_only_adds_lines_has_nothing_to_mark() {
        let diff = diff_block(&["a"], &["a", "b", "c"], LIMIT).unwrap();
        assert_eq!(
            diff.rows,
            vec![(Some(0), Some(0)), (None, Some(1)), (None, Some(2))]
        );
        assert!(diff.new_marks.iter().all(|m| m.is_empty()));
        let diff = diff_block(&["a", "b", "c"], &["c"], LIMIT).unwrap();
        assert_eq!(
            diff.rows,
            vec![(Some(0), None), (Some(1), None), (Some(2), Some(0))]
        );
        assert!(diff.old_marks.iter().all(|m| m.is_empty()));
    }

    #[test]
    fn there_is_nothing_to_compare_when_a_side_is_empty() {
        assert!(diff_block(&[], &["a"], LIMIT).is_none());
        assert!(diff_block(&["a"], &[], LIMIT).is_none());
        assert!(diff_block(&[], &[], LIMIT).is_none());
    }

    /// A small random generator; the tests must not depend on a crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn random_line(rng: &mut Rng) -> String {
        const PIECES: [&str; 20] = [
            "let", "x", "y", "  ", "\t", " ", "(", ")", ",", ";", "fooBar", "HTTP", "=>", "é", "→",
            "\"", "42", "}", "", "word",
        ];
        (0..rng.next(9))
            .map(|_| PIECES[rng.next(PIECES.len())])
            .collect()
    }

    #[test]
    fn every_line_gets_a_row_exactly_once_whatever_the_text() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for round in 0..1500 {
            let old: Vec<String> = (0..1 + rng.next(14))
                .map(|_| random_line(&mut rng))
                .collect();
            let mut new: Vec<String> = old.clone();
            for _ in 0..rng.next(6) {
                let at = rng.next(new.len() + 1);
                match rng.next(3) {
                    0 => new.insert(at, random_line(&mut rng)),
                    1 if !new.is_empty() => {
                        new.remove(at.min(new.len() - 1));
                    }
                    _ if !new.is_empty() => {
                        let at = at.min(new.len() - 1);
                        new[at] = random_line(&mut rng);
                    }
                    _ => {}
                }
            }
            if new.is_empty() {
                new.push(random_line(&mut rng));
            }
            let (o, n): (Vec<&str>, Vec<&str>) = (
                old.iter().map(String::as_str).collect(),
                new.iter().map(String::as_str).collect(),
            );
            // every tenth round has no time at all: the answer is poorer but still complete
            let limit = if round % 10 == 0 {
                Duration::from_nanos(1)
            } else {
                LIMIT
            };
            let diff = diff_block(&o, &n, limit).unwrap();

            let olds: Vec<usize> = diff.rows.iter().filter_map(|r| r.0).collect();
            let news: Vec<usize> = diff.rows.iter().filter_map(|r| r.1).collect();
            assert_eq!(
                olds,
                (0..o.len()).collect::<Vec<_>>(),
                "old lines of {o:?} / {n:?}"
            );
            assert_eq!(
                news,
                (0..n.len()).collect::<Vec<_>>(),
                "new lines of {o:?} / {n:?}"
            );

            for (marks, lines) in [(&diff.old_marks, &o), (&diff.new_marks, &n)] {
                assert_eq!(marks.len(), lines.len());
                for (m, line) in marks.iter().zip(lines.iter()) {
                    let len = line.chars().count();
                    assert!(
                        m.iter().all(|r| r.start < r.end && r.end <= len),
                        "{m:?} in {line:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_huge_block_with_no_time_left_still_lays_out_every_line() {
        let old: Vec<String> = (0..1200)
            .map(|i| format!("line {i} of the old text"))
            .collect();
        let new: Vec<String> = (0..1100)
            .map(|i| format!("line {} of the new text", i + 3))
            .collect();
        let (o, n): (Vec<&str>, Vec<&str>) = (
            old.iter().map(String::as_str).collect(),
            new.iter().map(String::as_str).collect(),
        );
        let start = Instant::now();
        let diff = diff_block(&o, &n, Duration::from_millis(30)).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(diff.rows.iter().filter(|r| r.0.is_some()).count(), 1200);
        assert_eq!(diff.rows.iter().filter(|r| r.1.is_some()).count(), 1100);
    }
}
