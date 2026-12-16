//! What the aligned side-by-side style needs, the way VS Code shows a diff: which removed line
//! faces which added line, and which words changed inside such a pair.
//!
//! Git reports a re-indented block as "all of it removed, all of it added". Pairing those lines
//! by position leaves the two sides drifting apart, so lines are matched by what they say
//! (ignoring indentation) and only the stretches in between are paired by position.

use std::collections::HashMap;
use std::ops::Range;

/// One display row: a removed line, an added line, or both (indices into the inputs).
pub type Pair = (Option<usize>, Option<usize>);

/// Up to this many line pairs (old lines × new lines) lines are also matched by similarity.
const SIMILARITY_CELLS: usize = 90_000;
/// Up to this many only identical lines are matched; beyond it lines are paired by position.
const MATCH_CELLS: usize = 4_000_000;
/// How alike (0..=1, shared words) two different lines must be to count as the same line, edited.
const SIMILAR: f32 = 0.65;
/// Word diffs of lines with more words than this compare only what follows the shared start and
/// precedes the shared end.
const WORD_CELLS: usize = 40_000;
/// When more than this share of the text changed on both sides the lines just differ, and
/// marking the words would colour everything.
const MOSTLY_CHANGED: f32 = 0.85;

/// Arrange `old` and `new` (the lines of one change block) in rows.
///
/// Lines that are the same apart from surrounding whitespace, and lines that are clearly edits
/// of each other, share a row. What lies between two such rows is paired by position; the side
/// with fewer lines there is left without a counterpart.
pub fn align_lines(old: &[&str], new: &[&str]) -> Vec<Pair> {
    let (n, m) = (old.len(), new.len());
    fn key<'a>(lines: &[&'a str]) -> Vec<&'a str> {
        lines.iter().map(|l| l.trim()).collect()
    }
    let (old_keys, new_keys) = (key(old), key(new));

    // identical ends line up without any work
    let shared = n.min(m);
    let mut head = 0;
    while head < shared && old_keys[head] == new_keys[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < shared - head && old_keys[n - 1 - tail] == new_keys[m - 1 - tail] {
        tail += 1;
    }

    let mut matches: Vec<(usize, usize)> = (0..head).map(|k| (k, k)).collect();
    let middle = match_lines(&old_keys[head..n - tail], &new_keys[head..m - tail]);
    matches.extend(middle.into_iter().map(|(i, j)| (head + i, head + j)));
    matches.extend((0..tail).map(|k| (n - tail + k, m - tail + k)));

    let mut rows = Vec::with_capacity(n.max(m));
    let (mut next_old, mut next_new) = (0, 0);
    let gap = |rows: &mut Vec<Pair>, old_to: usize, new_to: usize, from: (usize, usize)| {
        for k in 0..(old_to - from.0).max(new_to - from.1) {
            rows.push((
                (from.0 + k < old_to).then_some(from.0 + k),
                (from.1 + k < new_to).then_some(from.1 + k),
            ));
        }
    };
    for (i, j) in matches {
        gap(&mut rows, i, j, (next_old, next_new));
        rows.push((Some(i), Some(j)));
        (next_old, next_new) = (i + 1, j + 1);
    }
    gap(&mut rows, n, m, (next_old, next_new));
    rows
}

/// The best one-to-one, in-order matching of two lists of trimmed lines: a weighted longest
/// common subsequence where an identical line weighs more the longer it is, and a merely
/// similar line weighs less than any identical one.
fn match_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(usize, usize)> {
    let (n, m) = (old.len(), new.len());
    if n == 0 || m == 0 || n.saturating_mul(m) > MATCH_CELLS {
        return Vec::new();
    }
    let mut ids: HashMap<&'a str, u32> = HashMap::new();
    let mut intern = |lines: &[&'a str]| -> Vec<u32> {
        lines
            .iter()
            .map(|l| {
                let next = ids.len() as u32;
                *ids.entry(*l).or_insert(next)
            })
            .collect()
    };
    let (old_ids, new_ids) = (intern(old), intern(new));
    let similar = (n * m <= SIMILARITY_CELLS).then(|| similarity(old, new));

    let score = |i: usize, j: usize| -> f32 {
        if old_ids[i] == new_ids[j] {
            if old[i].is_empty() {
                0.1
            } else {
                1.0 + (1.0 + old[i].chars().count() as f32).ln()
            }
        } else {
            similar.as_ref().map_or(0.0, |s| s[i * m + j])
        }
    };

    let w = m + 1;
    let mut best = vec![0f32; (n + 1) * w];
    for i in 1..=n {
        for j in 1..=m {
            let mut v = best[(i - 1) * w + j].max(best[i * w + j - 1]);
            let s = score(i - 1, j - 1);
            if s > 0.0 {
                v = v.max(best[(i - 1) * w + j - 1] + s);
            }
            best[i * w + j] = v;
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        let here = best[i * w + j];
        let s = score(i - 1, j - 1);
        if s > 0.0 && here == best[(i - 1) * w + j - 1] + s {
            out.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if here == best[(i - 1) * w + j] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    out.reverse();
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// For every pair of lines, how alike their words are (0 below the `SIMILAR` cut-off), row by
/// row of `old`.
fn similarity(old: &[&str], new: &[&str]) -> Vec<f32> {
    type Bag<'a> = (HashMap<&'a str, u32>, u32);
    fn bag(line: &str) -> Bag<'_> {
        let mut words: HashMap<&str, u32> = HashMap::new();
        let mut total = 0;
        for w in line.split(|c| !is_word_char(c)).filter(|w| !w.is_empty()) {
            *words.entry(w).or_insert(0) += 1;
            total += 1;
        }
        (words, total)
    }
    let old_bags: Vec<Bag> = old.iter().map(|l| bag(l)).collect();
    let new_bags: Vec<Bag> = new.iter().map(|l| bag(l)).collect();
    let mut out = vec![0f32; old.len() * new.len()];
    for (i, (a, ta)) in old_bags.iter().enumerate() {
        for (j, (b, tb)) in new_bags.iter().enumerate() {
            if *ta == 0 || *tb == 0 {
                continue;
            }
            let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            let shared: u32 = small
                .iter()
                .map(|(w, c)| big.get(w).map_or(0, |d| *c.min(d)))
                .sum();
            let s = 2.0 * shared as f32 / (ta + tb) as f32;
            if s >= SIMILAR {
                out[i * new.len() + j] = s;
            }
        }
    }
    out
}

/// A run of text that is a word, whitespace, or one other character.
struct Tok<'a> {
    text: &'a str,
    /// Position and length in characters.
    start: usize,
    len: usize,
}

impl Tok<'_> {
    fn is_space(&self) -> bool {
        self.text.chars().all(char::is_whitespace)
    }
}

fn tokens(s: &str) -> Vec<Tok<'_>> {
    let class = |c: char| {
        if is_word_char(c) {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    let mut pos = 0;
    while let Some((from, c)) = chars.next() {
        let kind = class(c);
        let (mut to, mut len) = (from + c.len_utf8(), 1);
        if kind != 2 {
            while let Some(&(at, next)) = chars.peek() {
                if class(next) != kind {
                    break;
                }
                to = at + next.len_utf8();
                len += 1;
                chars.next();
            }
        }
        out.push(Tok {
            text: &s[from..to],
            start: pos,
            len,
        });
        pos += len;
    }
    out
}

/// Which words differ between a removed line and the added line that replaces it: the changed
/// stretches of each, in characters. Empty when the lines have little in common (marking
/// everything would say nothing) or differ only in whitespace.
pub fn word_changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (a, b) = (tokens(old), tokens(new));
    let (keep_a, keep_b) = common_tokens(&a, &b);
    let (ra, rb) = (changed(&a, &keep_a), changed(&b, &keep_b));

    let share = |toks: &[Tok], ranges: &[Range<usize>]| -> f32 {
        let text: usize = toks.iter().filter(|t| !t.is_space()).map(|t| t.len).sum();
        if text == 0 {
            return 0.0;
        }
        let hit: usize = ranges
            .iter()
            .map(|r| {
                toks.iter()
                    .filter(|t| !t.is_space() && t.start >= r.start && t.start < r.end)
                    .map(|t| t.len)
                    .sum::<usize>()
            })
            .sum();
        hit as f32 / text as f32
    };
    if share(&a, &ra) > MOSTLY_CHANGED && share(&b, &rb) > MOSTLY_CHANGED {
        return (Vec::new(), Vec::new());
    }
    (ra, rb)
}

/// Mark the tokens of each side that belong to a longest common run of tokens.
fn common_tokens(a: &[Tok], b: &[Tok]) -> (Vec<bool>, Vec<bool>) {
    let (mut keep_a, mut keep_b) = (vec![false; a.len()], vec![false; b.len()]);
    let same = |i: usize, j: usize| a[i].text == b[j].text;

    let mut head = 0;
    while head < a.len().min(b.len()) && same(head, head) {
        keep_a[head] = true;
        keep_b[head] = true;
        head += 1;
    }
    let mut tail = 0;
    while tail < a.len().min(b.len()) - head && same(a.len() - 1 - tail, b.len() - 1 - tail) {
        keep_a[a.len() - 1 - tail] = true;
        keep_b[b.len() - 1 - tail] = true;
        tail += 1;
    }

    let (n, m) = (a.len() - head - tail, b.len() - head - tail);
    if n == 0 || m == 0 || n * m > WORD_CELLS {
        return (keep_a, keep_b);
    }
    let w = m + 1;
    let mut len = vec![0u32; (n + 1) * w];
    for i in 1..=n {
        for j in 1..=m {
            len[i * w + j] = if same(head + i - 1, head + j - 1) {
                len[(i - 1) * w + j - 1] + 1
            } else {
                len[(i - 1) * w + j].max(len[i * w + j - 1])
            };
        }
    }
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if same(head + i - 1, head + j - 1) {
            keep_a[head + i - 1] = true;
            keep_b[head + j - 1] = true;
            i -= 1;
            j -= 1;
        } else if len[(i - 1) * w + j] >= len[i * w + j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    (keep_a, keep_b)
}

/// The stretches of tokens that are not kept, as character ranges. Stretches separated only by
/// whitespace are joined, and stretches of nothing but whitespace are dropped.
fn changed(toks: &[Tok], keep: &[bool]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if keep[i] {
            i += 1;
            continue;
        }
        let from = i;
        while i < toks.len() && !keep[i] {
            i += 1;
        }
        match runs.last_mut() {
            Some(prev) if toks[prev.end..from].iter().all(Tok::is_space) => prev.end = i,
            _ => runs.push(from..i),
        }
    }
    runs.into_iter()
        .filter(|r| !toks[r.clone()].iter().all(Tok::is_space))
        .map(|r| toks[r.start].start..toks[r.end - 1].start + toks[r.end - 1].len)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(old: &[&str], new: &[&str]) -> Vec<Pair> {
        align_lines(old, new)
    }

    #[test]
    fn identical_blocks_line_up_one_to_one() {
        let lines = ["a", "b", "c"];
        assert_eq!(
            rows(&lines, &lines),
            vec![(Some(0), Some(0)), (Some(1), Some(1)), (Some(2), Some(2))]
        );
    }

    #[test]
    fn a_reindented_block_keeps_its_lines_together() {
        // what git reports when a block loses one level of indentation, plus a line that is gone
        let old = [
            "let build",
            "  (a: string list)",
            "  (b: string list)",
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
        assert_eq!(
            rows(&old, &new),
            vec![
                (Some(0), Some(0)),
                (Some(1), None),
                (Some(2), None),
                (Some(3), None),
                (Some(4), None),
                (Some(5), Some(1)),
                (Some(6), Some(2)),
            ],
            "the matching lines share a row, the rest faces a gap"
        );
    }

    #[test]
    fn added_lines_in_the_middle_leave_a_gap_on_the_other_side() {
        let old = ["x", "y"];
        let new = ["x", "n1", "n2", "y"];
        assert_eq!(
            rows(&old, &new),
            vec![
                (Some(0), Some(0)),
                (None, Some(1)),
                (None, Some(2)),
                (Some(1), Some(3)),
            ]
        );
    }

    #[test]
    fn what_lies_between_matches_is_paired_by_position() {
        let old = ["keep", "one", "two", "three", "end"];
        let new = ["keep", "ONE", "TWO", "end"];
        assert_eq!(
            rows(&old, &new),
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(1)),
                (Some(2), Some(2)),
                (Some(3), None),
                (Some(4), Some(3)),
            ]
        );
    }

    #[test]
    fn an_edited_line_is_recognised_by_its_words() {
        let old = [
            "fn one() {}",
            "let total = price * count + tax;",
            "fn two() {}",
        ];
        let new = [
            "fn one() {}",
            "let total = price * count + tax + fee;",
            "fn two() {}",
        ];
        let r = rows(&old, &new);
        assert_eq!(r[1], (Some(1), Some(1)));
        // an inserted line between them must not pull the edited line out of place
        let new = [
            "fn one() {}",
            "// note",
            "let total = price * count + tax + fee;",
            "fn two() {}",
        ];
        let r = rows(&old, &new);
        assert!(r.contains(&(Some(1), Some(2))), "{r:?}");
        assert!(r.contains(&(None, Some(1))), "{r:?}");
    }

    #[test]
    fn nothing_in_common_is_the_plain_positional_pairing() {
        assert_eq!(
            rows(&["a1", "a2", "a3"], &["b1", "b2"]),
            vec![(Some(0), Some(0)), (Some(1), Some(1)), (Some(2), None)]
        );
        assert_eq!(
            rows(&[], &["x", "y"]),
            vec![(None, Some(0)), (None, Some(1))]
        );
        assert_eq!(rows(&["x"], &[]), vec![(Some(0), None)]);
        assert!(rows(&[], &[]).is_empty());
    }

    #[test]
    fn every_line_appears_exactly_once_and_in_order() {
        let old: Vec<String> = (0..40).map(|i| format!("line {}", i % 7)).collect();
        let new: Vec<String> = (0..33).map(|i| format!("  line {}", (i * 3) % 7)).collect();
        let (o, n): (Vec<&str>, Vec<&str>) = (
            old.iter().map(String::as_str).collect(),
            new.iter().map(String::as_str).collect(),
        );
        let r = rows(&o, &n);
        let olds: Vec<usize> = r.iter().filter_map(|p| p.0).collect();
        let news: Vec<usize> = r.iter().filter_map(|p| p.1).collect();
        assert_eq!(olds, (0..40).collect::<Vec<_>>());
        assert_eq!(news, (0..33).collect::<Vec<_>>());
    }

    #[test]
    fn huge_blocks_fall_back_without_blowing_up() {
        let old: Vec<String> = (0..3000).map(|i| format!("old {i}")).collect();
        let new: Vec<String> = (0..3000).map(|i| format!("new {i}")).collect();
        let (o, n): (Vec<&str>, Vec<&str>) = (
            old.iter().map(String::as_str).collect(),
            new.iter().map(String::as_str).collect(),
        );
        let r = rows(&o, &n);
        assert_eq!(r.len(), 3000);
        assert_eq!(r[17], (Some(17), Some(17)));
    }

    fn marked(s: &str, ranges: &[Range<usize>]) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        ranges
            .iter()
            .map(|r| chars[r.clone()].iter().collect())
            .collect()
    }

    #[test]
    fn changed_words_are_found_on_both_sides() {
        let (old, new) = (
            "let total = price * count;",
            "let total = price * quantity + fee;",
        );
        let (a, b) = word_changes(old, new);
        assert_eq!(marked(old, &a), vec!["count"]);
        assert_eq!(marked(new, &b), vec!["quantity + fee"]);
    }

    #[test]
    fn a_pure_insertion_marks_only_the_new_side() {
        let (old, new) = ("call(a, b)", "call(a, b, c)");
        let (a, b) = word_changes(old, new);
        assert!(a.is_empty());
        assert_eq!(marked(new, &b), vec![", c"]);
    }

    #[test]
    fn whitespace_only_changes_and_unrelated_lines_mark_nothing() {
        let (a, b) = word_changes("    match x with", "  match x with");
        assert!(a.is_empty() && b.is_empty());
        let (a, b) = word_changes("alpha beta gamma", "one two three four");
        assert!(
            a.is_empty() && b.is_empty(),
            "nothing in common: {a:?} {b:?}"
        );
    }

    #[test]
    fn positions_count_characters_not_bytes() {
        let (old, new) = ("let s = \"héllo wörld\";", "let s = \"héllo there\";");
        let (a, b) = word_changes(old, new);
        assert_eq!(marked(old, &a), vec!["wörld"]);
        assert_eq!(marked(new, &b), vec!["there"]);
    }

    #[test]
    fn very_long_lines_still_get_their_shared_ends_trimmed() {
        let words =
            |n: usize, mid: &str| format!("start {} {mid} {} end", "w ".repeat(n), "v ".repeat(n));
        let (old, new) = (words(300, "OLD"), words(300, "NEW"));
        let (a, b) = word_changes(&old, &new);
        assert_eq!(marked(&old, &a), vec!["OLD"]);
        assert_eq!(marked(&new, &b), vec!["NEW"]);
    }
}
