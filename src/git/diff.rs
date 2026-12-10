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
    /// Index of the `@@` line in `Diff::lines`.
    pub start: usize,
    /// One past the last line of the hunk.
    pub end: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    pub hunks: Vec<Hunk>,
    pub truncated: bool,
    /// A combined diff (`@@@`, shown for conflicted files); it has no old/new halves.
    pub combined: bool,
}

const MAX_LINES: usize = 40_000;

impl Diff {
    pub fn parse(text: &str) -> Diff {
        let mut diff = Diff::default();
        let mut in_hunk = false;
        let mut prefix = 1usize;
        let (mut old_no, mut new_no) = (0u32, 0u32);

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
                diff.push(LineKind::Meta, raw, None, None);
                continue;
            }
            if raw.starts_with("@@") {
                in_hunk = true;
                prefix = raw.chars().take_while(|c| *c == '@').count() - 1;
                diff.combined |= prefix > 1;
                let (o, n) = parse_hunk_header(raw);
                old_no = o;
                new_no = n;
                if let Some(last) = diff.hunks.last_mut() {
                    last.end = idx;
                }
                diff.hunks.push(Hunk {
                    start: idx,
                    end: idx,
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

    /// A patch containing the file header and a single hunk, suitable for `git apply`.
    pub fn hunk_patch(&self, hunk: usize) -> Option<String> {
        let h = self.hunks.get(hunk)?;
        let first = self.hunks.first()?.start;
        let mut patch = String::new();
        for l in &self.lines[..first] {
            patch.push_str(&l.raw);
            patch.push('\n');
        }
        for l in &self.lines[h.start..h.end] {
            patch.push_str(&l.raw);
            patch.push('\n');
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

/// `@@ -a,b +c,d @@` (or `@@@ -a,b -a,b +c,d @@@`) -> (a, c)
fn parse_hunk_header(h: &str) -> (u32, u32) {
    let num = |tok: &str| -> u32 {
        tok[1..]
            .split(',')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(1)
    };
    let mut old = 1;
    let mut new = 1;
    let mut seen_old = false;
    for tok in h.split_whitespace() {
        if tok.starts_with('-') && tok.len() > 1 && !seen_old {
            old = num(tok);
            seen_old = true;
        } else if tok.starts_with('+') && tok.len() > 1 {
            new = num(tok);
            break;
        }
    }
    (old, new)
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
}
