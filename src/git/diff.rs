/// Parsed unified diff with enough structure for hunk navigation and hunk staging.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Meta,
    Hunk,
    Add,
    Del,
    Context,
    NoNewline,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line exactly as git printed it (no trailing newline).
    pub raw: String,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    /// Index of the `@@` line in `Diff::lines` (for synthetic hunks: the first line of the range).
    pub start: usize,
    /// One past the last line of the hunk.
    pub end: usize,
    /// First content line, i.e. the line after the `@@` header.
    pub body: usize,
    /// Unchanged lines git left out between the previous hunk (or the start of the file) and
    /// this one.
    pub hidden_before: usize,
    /// Carved out of a larger hunk by [`Diff::regroup`] instead of coming from an `@@` line.
    pub synthetic: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    pub hunks: Vec<Hunk>,
    pub truncated: bool,
    /// A combined diff (`@@@`, shown for conflicted files); it has no old/new halves.
    pub combined: bool,
}

pub const MAX_LINES: usize = 40_000;

/// `-a,b +c,d` from a hunk header.
#[derive(Clone, Copy, Debug, Default)]
struct Range {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

impl Diff {
    pub fn parse(text: &str) -> Diff {
        let mut diff = Diff::default();
        let mut in_hunk = false;
        let mut prefix = 1usize;
        let (mut old_no, mut new_no) = (0u32, 0u32);
        // where the previous hunk of the current file ended in the old file (exclusive)
        let mut prev_old_end = 1u32;

        for raw in text.lines() {
            if diff.lines.len() >= MAX_LINES {
                diff.truncated = true;
                break;
            }
            let idx = diff.lines.len();
            if raw.starts_with("diff --git")
                || raw.starts_with("diff --cc")
                || raw.starts_with("diff --combined")
            {
                in_hunk = false;
                prev_old_end = 1;
                if let Some(last) = diff.hunks.last_mut() {
                    last.end = idx;
                }
                diff.push(LineKind::Meta, raw, None, None);
                continue;
            }
            if raw.starts_with("@@") {
                in_hunk = true;
                prefix = raw.chars().take_while(|c| *c == '@').count() - 1;
                diff.combined |= prefix > 1;
                let r = parse_hunk_header(raw);
                old_no = r.old_start;
                new_no = r.new_start;
                if let Some(last) = diff.hunks.last_mut() {
                    last.end = idx;
                }
                // a hunk with no old lines sits *after* line `old_start`
                let old_first = if r.old_count == 0 {
                    r.old_start + 1
                } else {
                    r.old_start
                };
                let hidden = if prefix > 1 {
                    0
                } else {
                    old_first.saturating_sub(prev_old_end)
                };
                prev_old_end = old_first + r.old_count;
                diff.hunks.push(Hunk {
                    start: idx,
                    end: idx,
                    body: idx + 1,
                    hidden_before: hidden as usize,
                    synthetic: false,
                });
                diff.push(LineKind::Hunk, raw, None, None);
                continue;
            }
            if !in_hunk {
                diff.push(LineKind::Meta, raw, None, None);
                continue;
            }
            if raw.starts_with('\\') {
                diff.push(LineKind::NoNewline, raw, None, None);
                continue;
            }
            let head: String = raw.chars().take(prefix).collect();
            if head.contains('+') {
                diff.push(LineKind::Add, raw, None, Some(new_no));
                new_no += 1;
            } else if head.contains('-') {
                diff.push(LineKind::Del, raw, Some(old_no), None);
                old_no += 1;
            } else {
                diff.push(LineKind::Context, raw, Some(old_no), Some(new_no));
                old_no += 1;
                new_no += 1;
            }
        }
        let total = diff.lines.len();
        if let Some(last) = diff.hunks.last_mut() {
            last.end = total;
        }
        if diff.truncated {
            diff.push(
                LineKind::Meta,
                &format!("… output truncated: only the first {MAX_LINES} lines are shown"),
                None,
                None,
            );
        }
        diff
    }

    fn push(&mut self, kind: LineKind, raw: &str, old_no: Option<u32>, new_no: Option<u32>) {
        self.lines.push(DiffLine {
            kind,
            raw: raw.to_string(),
            old_no,
            new_no,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Split every hunk into blocks of changes surrounded by `ctx` unchanged lines, the way
    /// git would have grouped them at `-U<ctx>`. Used on diffs that contain the whole file, where
    /// git itself produces one giant hunk, so that navigating and staging by hunk still works.
    pub fn regroup(&mut self, ctx: usize) {
        if self.combined || self.hunks.is_empty() {
            return;
        }
        let is_change = |k: LineKind| matches!(k, LineKind::Add | LineKind::Del);
        let mut out: Vec<Hunk> = Vec::new();
        for h in &self.hunks {
            // runs of changed lines (a `\ No newline` marker belongs to the line before it)
            let mut blocks: Vec<(usize, usize)> = Vec::new();
            let mut i = h.body;
            while i < h.end {
                if is_change(self.lines[i].kind) {
                    let s = i;
                    while i < h.end
                        && (is_change(self.lines[i].kind)
                            || self.lines[i].kind == LineKind::NoNewline)
                    {
                        i += 1;
                    }
                    blocks.push((s, i));
                } else {
                    i += 1;
                }
            }
            if blocks.is_empty() {
                out.push(h.clone());
                continue;
            }
            // blocks whose contexts touch or overlap end up in the same hunk
            let mut groups: Vec<(usize, usize)> = Vec::new();
            for (s, e) in blocks {
                match groups.last_mut() {
                    Some(g) if s - g.1 <= 2 * ctx => g.1 = e,
                    _ => groups.push((s, e)),
                }
            }
            let single = groups.len() == 1;
            for (n, (gs, ge)) in groups.into_iter().enumerate() {
                let body = gs.saturating_sub(ctx).max(h.body);
                let mut end = (ge + ctx).min(h.end);
                while end < h.end && self.lines[end].kind == LineKind::NoNewline {
                    end += 1;
                }
                if single && body == h.body && end == h.end {
                    out.push(h.clone());
                    continue;
                }
                out.push(Hunk {
                    start: if n == 0 { h.start } else { body },
                    end,
                    body,
                    hidden_before: 0,
                    synthetic: true,
                });
            }
        }
        self.hunks = out;
    }

    /// Old/new line number of the closest numbered line before `idx` (0 when there is none).
    fn number_before(&self, idx: usize, old: bool) -> u32 {
        self.lines[..idx]
            .iter()
            .rev()
            .find_map(|l| if old { l.old_no } else { l.new_no })
            .unwrap_or(0)
    }

    /// A patch containing the file header and a single hunk, suitable for `git apply`.
    pub fn hunk_patch(&self, hunk: usize) -> Option<String> {
        let h = self.hunks.get(hunk)?;
        let first = self.hunks.first()?.start;
        let mut patch = String::new();
        for l in &self.lines[..first] {
            patch.push_str(&l.raw);
            patch.push('\n');
        }
        if h.synthetic {
            let body = &self.lines[h.body..h.end];
            let count =
                |kinds: [LineKind; 2]| body.iter().filter(|l| kinds.contains(&l.kind)).count();
            let old_count = count([LineKind::Context, LineKind::Del]);
            let new_count = count([LineKind::Context, LineKind::Add]);
            let old_start = body
                .iter()
                .find_map(|l| l.old_no)
                .unwrap_or_else(|| self.number_before(h.body, true));
            let new_start = body
                .iter()
                .find_map(|l| l.new_no)
                .unwrap_or_else(|| self.number_before(h.body, false));
            patch.push_str(&format!(
                "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
            ));
            for l in body {
                patch.push_str(&l.raw);
                patch.push('\n');
            }
        } else {
            for l in &self.lines[h.start..h.end] {
                patch.push_str(&l.raw);
                patch.push('\n');
            }
        }
        Some(patch)
    }

    pub fn stats(&self) -> (usize, usize) {
        let a = self
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Add)
            .count();
        let d = self
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Del)
            .count();
        (a, d)
    }
}

/// `@@ -a,b +c,d @@` (or `@@@ -a,b -a,b +c,d @@@`)
fn parse_hunk_header(h: &str) -> Range {
    // "-12,3" -> (12, 3); a missing count means 1
    let parse = |tok: &str| -> (u32, u32) {
        let mut it = tok[1..].split(',');
        let start = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
        let count = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
        (start, count)
    };
    let mut r = Range {
        old_start: 1,
        old_count: 1,
        new_start: 1,
        new_count: 1,
    };
    let mut seen_old = false;
    for tok in h.split_whitespace() {
        if tok.starts_with('-') && tok.len() > 1 && !seen_old {
            (r.old_start, r.old_count) = parse(tok);
            seen_old = true;
        } else if tok.starts_with('+') && tok.len() > 1 {
            (r.new_start, r.new_count) = parse(tok);
            break;
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "diff --git a/f.txt b/f.txt
index 111..222 100644
--- a/f.txt
+++ b/f.txt
@@ -1,3 +1,4 @@ fn main
 a
-b
+B
+extra
 c
@@ -20,2 +21,2 @@
 x
-y
+z
\\ No newline at end of file
";

    #[test]
    fn parses_hunks_and_numbers() {
        let d = Diff::parse(SAMPLE);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!(d.stats(), (3, 2));
        let add = d.lines.iter().find(|l| l.raw == "+extra").unwrap();
        assert_eq!(add.new_no, Some(3));
        let ctx = d.lines.iter().find(|l| l.raw == " x").unwrap();
        assert_eq!((ctx.old_no, ctx.new_no), (Some(20), Some(21)));
        assert_eq!(d.lines.last().unwrap().kind, LineKind::NoNewline);
    }

    #[test]
    fn header_lines_inside_hunk_are_content() {
        let d = Diff::parse(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,1 @@\n--- removed dashes\n keep\n",
        );
        assert_eq!(d.lines[4].kind, LineKind::Del);
    }

    #[test]
    fn hunk_patch_contains_header_and_one_hunk() {
        let d = Diff::parse(SAMPLE);
        let p = d.hunk_patch(1).unwrap();
        assert!(p.starts_with("diff --git a/f.txt b/f.txt\n"));
        assert!(p.contains("@@ -20,2 +21,2 @@"));
        assert!(!p.contains("@@ -1,3 +1,4 @@"));
        assert!(p.ends_with("\\ No newline at end of file\n"));
    }

    // ---- folding and regrouping, checked against git itself --------------------------

    use crate::git::testutil::TestRepo;

    fn numbered(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("line {i}")).collect()
    }

    /// Commit `lines`, then change the given 1-based lines in the work tree.
    fn repo_with_changes(total: usize, changed: &[usize]) -> TestRepo {
        let r = TestRepo::new();
        let base = numbered(total);
        r.commit_file("f.txt", &(base.join("\n") + "\n"), "init");
        let mut edited = base.clone();
        for &c in changed {
            edited[c - 1] = format!("CHANGED {c}");
        }
        r.write("f.txt", &(edited.join("\n") + "\n"));
        r
    }

    fn body(d: &Diff, h: &Hunk) -> Vec<String> {
        d.lines[h.body..h.end]
            .iter()
            .map(|l| l.raw.clone())
            .collect()
    }

    fn git_diff(r: &mut TestRepo, ctx: u8, full: bool) -> Diff {
        r.git.diff.context = ctx;
        r.git.diff.full = full;
        Diff::parse(&r.git.diff_worktree("f.txt", None, false).unwrap())
    }

    #[test]
    fn counts_the_lines_git_folded_away() {
        let mut r = repo_with_changes(60, &[5, 50]);
        let d = git_diff(&mut r, 3, false);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!(
            d.hunks[0].hidden_before, 1,
            "line 1 is left out before the first hunk"
        );
        // hunk 1 covers old lines 2..=8, hunk 2 starts at 47
        assert_eq!(d.hunks[1].hidden_before, 47 - 9);
        assert!(d.hunks.iter().all(|h| !h.synthetic));
    }

    #[test]
    fn nothing_is_hidden_when_a_change_touches_the_start_of_the_file() {
        let mut r = repo_with_changes(10, &[1, 10]);
        let d = git_diff(&mut r, 3, false);
        assert_eq!(d.hunks.len(), 2, "lines 5-6 separate the two hunks");
        assert_eq!(d.hunks[0].hidden_before, 0);
        assert_eq!(d.hunks[1].hidden_before, 2);
    }

    #[test]
    fn regrouping_a_whole_file_diff_matches_gits_hunks() {
        for ctx in [1u8, 3, 5] {
            for gap in 0..=14usize {
                let first = 12;
                let second = first + gap + 1;
                let mut r = repo_with_changes(60, &[first, second]);
                let git_hunks = git_diff(&mut r, ctx, false);
                let mut full = git_diff(&mut r, ctx, true);
                assert_eq!(full.hunks.len(), 1, "git folds nothing in full mode");
                full.regroup(ctx as usize);
                assert_eq!(
                    full.hunks.len(),
                    git_hunks.hunks.len(),
                    "ctx={ctx} gap={gap}"
                );
                for (mine, theirs) in full.hunks.iter().zip(&git_hunks.hunks) {
                    assert_eq!(
                        body(&full, mine),
                        body(&git_hunks, theirs),
                        "ctx={ctx} gap={gap}"
                    );
                }
            }
        }
    }

    #[test]
    fn regrouping_handles_edges_deletions_additions_and_missing_newlines() {
        let r = TestRepo::new();
        let base: Vec<String> = numbered(40);
        r.commit_file("f.txt", &(base.join("\n") + "\n"), "init");
        let mut edited: Vec<String> = Vec::new();
        for (i, l) in base.iter().enumerate() {
            match i + 1 {
                1 => edited.push("NEW FIRST".into()), // change at the very start
                2..=3 => {}                           // deletion
                20 => {
                    edited.push(l.clone());
                    edited.push("ADDED A".into()); // pure addition
                    edited.push("ADDED B".into());
                }
                40 => edited.push("LAST".into()), // change at the very end
                _ => edited.push(l.clone()),
            }
        }
        r.write("f.txt", &edited.join("\n")); // and no trailing newline
        let mut r = r;
        for ctx in [1u8, 3] {
            let git_hunks = git_diff(&mut r, ctx, false);
            let mut full = git_diff(&mut r, ctx, true);
            full.regroup(ctx as usize);
            assert_eq!(full.hunks.len(), git_hunks.hunks.len(), "ctx={ctx}");
            for (mine, theirs) in full.hunks.iter().zip(&git_hunks.hunks) {
                assert_eq!(body(&full, mine), body(&git_hunks, theirs), "ctx={ctx}");
            }
        }
    }

    #[test]
    fn a_synthetic_hunk_stages_exactly_what_gits_own_hunk_would() {
        let mut r = repo_with_changes(80, &[8, 40, 72]);
        let theirs = git_diff(&mut r, 3, false);
        let mut full = git_diff(&mut r, 3, true);
        full.regroup(3);
        assert_eq!(theirs.hunks.len(), 3);
        assert_eq!(full.hunks.len(), 3);
        assert!(full.hunks[1].synthetic);

        for i in 0..3 {
            r.git.unstage_all(true).unwrap();
            r.git
                .apply_patch(&theirs.hunk_patch(i).unwrap(), true, false)
                .unwrap();
            let expected = r.git.run(["diff", "--cached"]).unwrap();

            r.git.unstage_all(true).unwrap();
            r.git
                .apply_patch(&full.hunk_patch(i).unwrap(), true, false)
                .unwrap();
            let got = r.git.run(["diff", "--cached"]).unwrap();
            assert_eq!(got, expected, "hunk {i}");
            assert_eq!(
                got.matches("CHANGED").count(),
                1,
                "only one change staged (hunk {i})"
            );
        }
    }

    #[test]
    fn synthetic_hunk_patches_also_work_in_reverse_and_for_new_files() {
        let mut r = repo_with_changes(50, &[10, 40]);
        let mut full = git_diff(&mut r, 3, true);
        full.regroup(3);
        r.git
            .apply_patch(&full.hunk_patch(1).unwrap(), true, false)
            .unwrap();
        assert!(
            r.git
                .run(["diff", "--cached"])
                .unwrap()
                .contains("CHANGED 40")
        );
        // un-stage it again from the staged diff, as the Changes view does
        r.git.diff.full = true;
        let mut staged = Diff::parse(&r.git.diff_worktree("f.txt", None, true).unwrap());
        staged.regroup(3);
        assert_eq!(staged.hunks.len(), 1);
        r.git
            .apply_patch(&staged.hunk_patch(0).unwrap(), true, true)
            .unwrap();
        assert!(r.git.run(["diff", "--cached"]).unwrap().is_empty());

        // an untracked file is one single block
        r.write("new.txt", "a\nb\nc\n");
        let mut d = Diff::parse(&r.git.diff_untracked("new.txt").unwrap());
        d.regroup(3);
        assert_eq!(d.hunks.len(), 1);
        assert!(
            !d.hunks[0].synthetic,
            "a block that spans the whole hunk keeps git's own header"
        );
    }

    #[test]
    fn regroup_leaves_conflict_diffs_alone() {
        let mut d = Diff::parse("diff --cc f\n@@@ -1,2 -1,2 +1,6 @@@\n  a\n++<<<<<<< HEAD\n");
        let before = d.hunks.len();
        d.regroup(3);
        assert_eq!(d.hunks.len(), before);
    }

    #[test]
    fn huge_diffs_are_cut_off_and_say_so() {
        let text: String =
            std::iter::once("diff --git a/f b/f\n@@ -1,50000 +1,50000 @@\n".to_string())
                .chain((0..50_000).map(|i| format!(" line {i}\n")))
                .collect();
        let d = Diff::parse(&text);
        assert!(d.truncated);
        assert!(d.lines.last().unwrap().raw.contains("truncated"));
        assert_eq!(d.lines.last().unwrap().kind, LineKind::Meta);
    }
}
