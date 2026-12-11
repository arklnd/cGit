//! Syntax highlighting for diffs, built on `syntect` with the grammars and themes that `bat`
//! ships (via `two-face`), so languages like TypeScript, TOML and Dockerfile work too.
//!
//! A diff shows fragments of files, so highlighter state cannot simply run from the first line to
//! the last. Each hunk gets two fresh highlighters: one fed the old side (context and removed
//! lines) and one fed the new side (context and added lines), which keeps multi-line comments and
//! strings inside a hunk right. In whole-file mode (`z`) a file is a single hunk, so it is exact.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::style::{Color, Modifier, Style};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use crate::git::diff::{Diff, LineKind};

pub const DEFAULT_THEME: &str = "OneHalfDark";
/// The setting value that turns highlighting off.
pub const OFF: &str = "off";

/// Stop highlighting a diff after this long; the rest stays plain.
const BUDGET: Duration = Duration::from_millis(2000);
/// Diffs longer than this are highlighted in two passes: the first lines at once, so the
/// screen colours quickly, then everything.
pub const HEAD_LINES: usize = 400;
/// Lines longer than this (minified bundles, data blobs) are left plain.
const MAX_LINE_CHARS: usize = 1500;

/// A piece of a line with its colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub style: Style,
    pub text: String,
}

/// The tokens of one diff line, without its leading `+`, `-` or space.
pub type LineTokens = Vec<Token>;

static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
static THEMES: OnceLock<EmbeddedLazyThemeSet> = OnceLock::new();

fn syntaxes() -> &'static SyntaxSet {
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

fn themes() -> &'static EmbeddedLazyThemeSet {
    THEMES.get_or_init(two_face::theme::extra)
}

/// The themes offered in the settings. `ansi` and the `base16` palettes encode terminal palette
/// indices rather than colours, so they are left out.
fn offered() -> impl Iterator<Item = EmbeddedThemeName> {
    EmbeddedLazyThemeSet::theme_names()
        .iter()
        .copied()
        .filter(|n| {
            !matches!(
                n,
                EmbeddedThemeName::Ansi | EmbeddedThemeName::Base16 | EmbeddedThemeName::Base16_256
            )
        })
}

pub fn theme_names() -> Vec<&'static str> {
    offered().map(|n| n.as_name()).collect()
}

/// Everything the setting can be: `off` followed by the theme names.
pub fn choices() -> Vec<&'static str> {
    std::iter::once(OFF).chain(theme_names()).collect()
}

pub fn is_choice(name: &str) -> bool {
    name == OFF || offered().any(|n| n.as_name() == name)
}

/// The theme to colour with for a setting value: `None` when highlighting is off, the default
/// theme when the name is unknown.
pub fn resolve(setting: &str) -> Option<&'static str> {
    if setting == OFF {
        return None;
    }
    offered()
        .find(|n| n.as_name() == setting)
        .or_else(|| offered().find(|n| n.as_name() == DEFAULT_THEME))
        .map(|n| n.as_name())
}

fn theme(name: &str) -> &'static Theme {
    let wanted = offered()
        .find(|n| n.as_name() == name)
        .or_else(|| offered().find(|n| n.as_name() == DEFAULT_THEME))
        .unwrap_or(EmbeddedThemeName::OneHalfDark);
    themes().get(wanted)
}

/// The next (`dir` = 1) or previous (`dir` = -1) choice, wrapping around.
pub fn cycle_theme(current: &str, dir: isize) -> String {
    let all = choices();
    let i = all.iter().position(|n| *n == current).unwrap_or(0) as isize;
    all[(i + dir).rem_euclid(all.len() as isize) as usize].to_string()
}

/// The language for a file path, from its name or extension.
pub fn syntax_for_path(path: &str) -> Option<&'static SyntaxReference> {
    let ss = syntaxes();
    let name = path.rsplit('/').next().unwrap_or(path);
    ss.find_syntax_by_extension(name).or_else(|| {
        let ext = name.rsplit_once('.')?.1;
        ss.find_syntax_by_extension(ext)
    })
}

fn to_style(s: syntect::highlighting::Style) -> Style {
    let c = s.foreground;
    let mut style = Style::new().fg(Color::Rgb(c.r, c.g, c.b));
    if s.font_style.contains(FontStyle::BOLD) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if s.font_style.contains(FontStyle::ITALIC) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if s.font_style.contains(FontStyle::UNDERLINE) {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    style
}

fn tokens_of(parts: Vec<(syntect::highlighting::Style, &str)>) -> LineTokens {
    let mut out: LineTokens = Vec::with_capacity(parts.len());
    for (style, text) in parts {
        let text = text.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            continue;
        }
        let style = to_style(style);
        match out.last_mut() {
            Some(last) if last.style == style => last.text.push_str(text),
            _ => out.push(Token {
                style,
                text: text.to_string(),
            }),
        }
    }
    out
}

/// `a/path b/path` from a `diff --git` header: the new path.
fn path_of_header(header: &str) -> Option<&str> {
    header
        .strip_prefix("diff --git ")?
        .rsplit_once(" b/")
        .map(|(_, p)| p)
}

/// Tokens for every code line of `diff` (`None` for headers, unknown languages and lines past
/// the time budget or after `cancel` was set). Only the first `limit` lines are looked at. The
/// result is indexed like `diff.lines`.
pub fn highlight_diff(
    diff: &Diff,
    theme_name: &str,
    cancel: &AtomicBool,
    limit: usize,
) -> Vec<Option<LineTokens>> {
    let mut out: Vec<Option<LineTokens>> = vec![None; diff.lines.len()];
    if diff.combined {
        return out;
    }
    let ss = syntaxes();
    let theme = theme(theme_name);
    let started = Instant::now();

    let mut syntax: Option<&SyntaxReference> = None;
    let mut old: Option<HighlightLines> = None;
    let mut new: Option<HighlightLines> = None;

    for (i, line) in diff.lines.iter().enumerate().take(limit) {
        match line.kind {
            LineKind::Meta => {
                if let Some(path) = path_of_header(&line.raw) {
                    syntax = syntax_for_path(path);
                    old = None;
                    new = None;
                }
            }
            LineKind::Hunk => {
                // the old side only matters when something was removed
                let has_del = diff.lines[i + 1..]
                    .iter()
                    .take_while(|l| !matches!(l.kind, LineKind::Hunk | LineKind::Meta))
                    .any(|l| l.kind == LineKind::Del);
                old = syntax
                    .filter(|_| has_del)
                    .map(|s| HighlightLines::new(s, theme));
                new = syntax.map(|s| HighlightLines::new(s, theme));
            }
            LineKind::Add | LineKind::Del | LineKind::Context => {
                let Some(new) = new.as_mut() else {
                    continue;
                };
                if started.elapsed() > BUDGET || cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Some(body) = line.raw.get(1..) else {
                    continue;
                };
                if body.chars().count() > MAX_LINE_CHARS {
                    continue;
                }
                let text = format!("{}\n", body.trim_end_matches('\r'));
                out[i] = match line.kind {
                    LineKind::Del => old
                        .as_mut()
                        .and_then(|o| o.highlight_line(&text, ss).ok())
                        .map(tokens_of),
                    LineKind::Add => new.highlight_line(&text, ss).ok().map(tokens_of),
                    // context belongs to both sides: advance both, show the new side
                    _ => {
                        if let Some(o) = old.as_mut() {
                            let _ = o.highlight_line(&text, ss);
                        }
                        new.highlight_line(&text, ss).ok().map(tokens_of)
                    }
                };
            }
            LineKind::NoNewline => {}
        }
    }
    out
}

const PREVIEW_DIFF: &str = "diff --git a/preview.rs b/preview.rs
--- a/preview.rs
+++ b/preview.rs
@@ -1,6 +1,7 @@
 // Count the lines of a file
 fn count(p: &str) -> io::Result<usize> {
-    let n = 0;
+    let t = fs::read_to_string(p)?;
+    let n: usize = t.lines().count();
     println!(\"{n} lines in {p}\");
     Ok(n)
 }
";

/// A few lines of code in diff form (kind and tokens) coloured with `theme_name`, for the
/// settings preview.
pub fn preview(theme_name: &str) -> Vec<(LineKind, LineTokens)> {
    let diff = Diff::parse(PREVIEW_DIFF);
    let tokens = highlight_diff(&diff, theme_name, &AtomicBool::new(false), usize::MAX);
    diff.lines
        .iter()
        .zip(tokens)
        .filter_map(|(l, t)| Some((l.kind, t?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fg_of(tokens: &LineTokens, needle: &str) -> Option<Option<Color>> {
        tokens
            .iter()
            .find(|t| t.text.contains(needle))
            .map(|t| t.style.fg)
    }

    fn text_of(t: &LineTokens) -> String {
        t.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn finds_languages_by_name_and_extension() {
        for path in [
            "src/main.rs",
            "web/app.ts",
            "web/App.tsx",
            "Cargo.toml",
            "Dockerfile",
            "scripts/run.py",
            "cmd/main.go",
            "styles/site.scss",
            "docs/readme.md",
            "deploy/values.yaml",
            "Makefile",
        ] {
            assert!(syntax_for_path(path).is_some(), "no grammar for {path}");
        }
        assert!(syntax_for_path("data/blob.zzz9").is_none());
        assert!(syntax_for_path("LICENSE").is_none());
    }

    #[test]
    fn themes_exclude_the_palette_index_ones_and_include_the_default() {
        let names = theme_names();
        assert!(names.contains(&DEFAULT_THEME));
        assert!(names.contains(&"Nord") && names.contains(&"Dracula"));
        assert!(!names.contains(&"ansi") && !names.contains(&"base16"));
        assert!(is_choice("Nord") && is_choice(OFF) && !is_choice("no such theme"));
    }

    #[test]
    fn the_setting_cycles_through_off_and_every_theme() {
        let all = choices();
        assert_eq!(all[0], OFF);
        assert_eq!(all.len(), theme_names().len() + 1);
        assert_eq!(cycle_theme(OFF, 1), all[1]);
        assert_eq!(cycle_theme(OFF, -1), *all.last().unwrap());
        assert_eq!(cycle_theme(all.last().unwrap(), 1), OFF);
        assert_eq!(
            cycle_theme("unknown", 1),
            all[1],
            "unknown names restart from the first"
        );
    }

    #[test]
    fn resolve_maps_settings_to_themes() {
        assert_eq!(resolve(OFF), None);
        assert_eq!(resolve("Nord"), Some("Nord"));
        assert_eq!(resolve("not a theme"), Some(DEFAULT_THEME));
    }

    #[test]
    fn unknown_theme_names_fall_back_to_the_default() {
        assert_eq!(preview("definitely not a theme"), preview(DEFAULT_THEME));
    }

    fn preview_line(lines: &[(LineKind, LineTokens)], needle: &str) -> LineTokens {
        lines
            .iter()
            .find(|(_, t)| text_of(t).contains(needle))
            .unwrap_or_else(|| panic!("no preview line with {needle}"))
            .1
            .clone()
    }

    #[test]
    fn the_preview_is_a_coloured_diff() {
        let lines = preview(DEFAULT_THEME);
        let kinds: Vec<_> = lines.iter().map(|(k, _)| *k).collect();
        assert!(kinds.contains(&LineKind::Add) && kinds.contains(&LineKind::Del));
        assert!(kinds.contains(&LineKind::Context));
        let fn_line = preview_line(&lines, "fn count");
        assert_eq!(
            text_of(&fn_line),
            "fn count(p: &str) -> io::Result<usize> {"
        );
        let kw = fg_of(&fn_line, "fn").unwrap();
        let ident = fg_of(&fn_line, "count").unwrap();
        assert_ne!(
            kw, ident,
            "keyword and identifier share a colour: {fn_line:?}"
        );
        let comment = fg_of(&preview_line(&lines, "Count the"), "Count").unwrap();
        assert_ne!(comment, kw);
        let string = fg_of(&preview_line(&lines, "println"), "lines in").unwrap();
        assert_ne!(string, ident);
    }

    #[test]
    fn different_themes_colour_the_same_code_differently() {
        let a = preview("OneHalfDark");
        let b = preview("Dracula");
        assert_eq!(a.len(), b.len());
        assert_ne!(preview_line(&a, "fn count"), preview_line(&b, "fn count"));
        assert_eq!(
            text_of(&preview_line(&a, "fn count")),
            text_of(&preview_line(&b, "fn count"))
        );
    }

    fn diff(text: &str) -> Diff {
        Diff::parse(text)
    }

    fn hl(d: &Diff) -> Vec<Option<LineTokens>> {
        highlight_diff(d, DEFAULT_THEME, &AtomicBool::new(false), usize::MAX)
    }

    const RUST_DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs
index 111..222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,5 +1,5 @@
 fn keep() {}
-fn old(x: i32) -> i32 { x }
+fn new(x: i64) -> i64 { x + 1 }
 /* a comment
    that goes on */
 let s = \"str\";
";

    #[test]
    fn code_lines_get_tokens_and_headers_do_not() {
        let d = diff(RUST_DIFF);
        let t = hl(&d);
        assert_eq!(t.len(), d.lines.len());
        for (i, l) in d.lines.iter().enumerate() {
            match l.kind {
                LineKind::Meta | LineKind::Hunk => assert!(t[i].is_none(), "{}", l.raw),
                _ => {
                    let tokens = t[i]
                        .as_ref()
                        .unwrap_or_else(|| panic!("no tokens for {}", l.raw));
                    assert_eq!(text_of(tokens), &l.raw[1..], "no text may be lost or added");
                }
            }
        }
    }

    #[test]
    fn multi_line_constructs_keep_their_state_within_a_hunk() {
        let d = diff(RUST_DIFF);
        let t = hl(&d);
        let idx = |needle: &str| d.lines.iter().position(|l| l.raw.contains(needle)).unwrap();
        let first = t[idx("a comment")].as_ref().unwrap();
        let second = t[idx("that goes on")].as_ref().unwrap();
        let comment = first[0].style.fg;
        assert!(
            second.iter().all(|tok| tok.style.fg == comment),
            "{second:?}"
        );
        // an ordinary line afterwards is not a comment any more
        let code = t[idx("let s")].as_ref().unwrap();
        assert!(code.iter().any(|tok| tok.style.fg != comment));
    }

    #[test]
    fn removed_lines_follow_the_old_side_and_context_the_new_side() {
        // On the old side `/* old` opens a block comment that swallows the next line; on the
        // new side `// new` is a line comment and the next line is real code.
        let d = diff(
            "diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,2 +1,2 @@
-/* old
+// new
 fn shared() {}
",
        );
        let t = hl(&d);
        let idx = |needle: &str| d.lines.iter().position(|l| l.raw.contains(needle)).unwrap();
        let removed = t[idx("/* old")].as_ref().unwrap();
        let comment = removed[0].style.fg;
        assert!(removed.iter().all(|tok| tok.style.fg == comment));
        let added = t[idx("// new")].as_ref().unwrap();
        assert!(added.iter().all(|tok| tok.style.fg == comment), "{added:?}");
        // the shared line is shown the way the *new* file looks: as code, not as comment
        let shared = t[idx("fn shared")].as_ref().unwrap();
        assert!(
            shared.iter().any(|tok| tok.style.fg != comment),
            "{shared:?}"
        );
    }

    #[test]
    fn a_comment_left_open_on_the_new_side_colours_what_follows() {
        let d = diff(
            "diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,3 +1,3 @@
 /* start
-   old text */
+fn real() {}
 fn after() {}
",
        );
        let t = hl(&d);
        let idx = |needle: &str| d.lines.iter().position(|l| l.raw.contains(needle)).unwrap();
        let comment = t[idx("/* start")].as_ref().unwrap()[0].style.fg;
        // the removed line closed the comment, but only on the old side
        let removed = t[idx("old text")].as_ref().unwrap();
        assert!(removed.iter().all(|tok| tok.style.fg == comment));
        // on the new side nothing closes it, so the added line and what follows are comments
        for needle in ["fn real", "fn after"] {
            let tokens = t[idx(needle)].as_ref().unwrap();
            assert!(
                tokens.iter().all(|tok| tok.style.fg == comment),
                "{needle}: {tokens:?}"
            );
        }
    }

    #[test]
    fn state_restarts_at_each_hunk_and_each_file() {
        let d = diff(
            "diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,2 +1,2 @@
 /* open comment
-gone
@@ -50,2 +50,2 @@
 fn later() {}
+let x = 1;
diff --git a/b.py b/b.py
--- a/b.py
+++ b/b.py
@@ -1 +1 @@
+def f(): pass
",
        );
        let t = hl(&d);
        let idx = |needle: &str| d.lines.iter().position(|l| l.raw.contains(needle)).unwrap();
        let comment = t[idx("open comment")].as_ref().unwrap()[0].style.fg;
        let later = t[idx("fn later")].as_ref().unwrap();
        assert!(
            later.iter().any(|tok| tok.style.fg != comment),
            "the comment from hunk 1 does not leak into hunk 2"
        );
        // a different file means a different grammar: `def` is a keyword in Python
        let py = t[idx("def f")].as_ref().unwrap();
        assert!(py.len() >= 2, "{py:?}");
    }

    #[test]
    fn unknown_languages_and_conflict_diffs_stay_plain() {
        let d =
            diff("diff --git a/x.zzz9 b/x.zzz9\n--- a/x.zzz9\n+++ b/x.zzz9\n@@ -1 +1 @@\n-a\n+b\n");
        assert!(hl(&d).iter().all(|t| t.is_none()));
        let c = diff("diff --cc f.rs\n@@@ -1,2 -1,2 +1,6 @@@\n  fn a() {}\n");
        assert!(c.combined);
        assert!(hl(&c).iter().all(|t| t.is_none()));
    }

    #[test]
    fn handles_typescript_toml_and_dockerfile_diffs() {
        for (path, line) in [
            ("web/app.ts", "const x: number = 1;"),
            ("Cargo.toml", "name = \"cgit\""),
            ("Dockerfile", "FROM rust:1.80 AS build"),
        ] {
            let d = diff(&format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1 @@\n+{line}\n"
            ));
            let t = hl(&d);
            let tokens = t
                .last()
                .unwrap()
                .as_ref()
                .unwrap_or_else(|| panic!("{path} not highlighted"));
            assert!(tokens.len() >= 2, "{path}: {tokens:?}");
            assert_eq!(text_of(tokens), line);
        }
    }

    #[test]
    fn very_long_lines_and_crlf_do_not_break_anything() {
        let long = "x".repeat(MAX_LINE_CHARS + 10);
        let d = diff(&format!(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n+{long}\n+let a = 1;\r\n"
        ));
        let t = hl(&d);
        assert!(t[4].is_none(), "the long line is left plain");
        assert_eq!(
            text_of(t[5].as_ref().unwrap()),
            "let a = 1;",
            "carriage returns are dropped"
        );
    }

    #[test]
    fn a_limit_colours_only_the_first_lines() {
        let d = diff(RUST_DIFF);
        let cancel = AtomicBool::new(false);
        let t = highlight_diff(&d, DEFAULT_THEME, &cancel, 7);
        assert!(t[6].is_some(), "line 6 is inside the limit");
        assert!(
            t[7..].iter().all(|l| l.is_none()),
            "everything after it stays plain"
        );
        let all = hl(&d);
        assert_eq!(t[6], all[6], "the same colours either way");
    }

    #[test]
    fn a_cancelled_run_stops_early() {
        let d = diff(RUST_DIFF);
        let cancel = AtomicBool::new(true);
        let t = highlight_diff(&d, DEFAULT_THEME, &cancel, usize::MAX);
        assert!(t.iter().all(|l| l.is_none()));
    }

    #[test]
    fn hunks_without_removals_skip_the_old_side_without_changing_the_result() {
        // the same added lines, once alone and once next to a removal elsewhere in the hunk
        let plain = diff(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1,3 @@\n fn a() {}\n+/* c\n+x */\n",
        );
        let t = hl(&plain);
        let comment = t[5].as_ref().unwrap()[0].style.fg;
        assert!(
            t[6].as_ref()
                .unwrap()
                .iter()
                .all(|tok| tok.style.fg == comment)
        );
        let with_del = diff(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,3 @@\n fn a() {}\n-old\n+/* c\n+x */\n",
        );
        let u = hl(&with_del);
        assert_eq!(u[6].as_ref().unwrap(), t[5].as_ref().unwrap());
        assert_eq!(u[7].as_ref().unwrap(), t[6].as_ref().unwrap());
    }

    #[test]
    #[ignore = "profiling: cargo test highlight_speed -- --ignored --nocapture"]
    fn highlight_speed() {
        let mut text = String::from(
            "diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n@@ -1,20000 +1,20000 @@\n",
        );
        for i in 0..20_000 {
            text.push_str(&format!(
                " fn function_{i}(a: usize, b: &str) -> Option<String> {{ Some(b.repeat(a)) }}\n"
            ));
        }
        let d = diff(&text);
        let t = Instant::now();
        let _ = preview(DEFAULT_THEME);
        println!("first use (loads grammars and themes): {:?}", t.elapsed());
        let t = Instant::now();
        let out = hl(&d);
        let done = out.iter().filter(|l| l.is_some()).count();
        println!("{done} of {} lines in {:?}", d.lines.len(), t.elapsed());
    }
}
