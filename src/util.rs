use std::ffi::{OsStr, OsString};
use std::path::Path;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn char_bonus(t: &[char], j: usize) -> i32 {
    let mut b = 10;
    if j == 0 || matches!(t[j - 1], '/' | '-' | '_' | '.' | ' ') {
        b += 8;
    } else if t[j - 1].is_lowercase() && t[j].is_uppercase() {
        b += 6;
    }
    b
}

#[allow(clippy::needless_range_loop)]
/// Case-insensitive subsequence match. Returns a score (higher is better) and the
/// matched character positions (in chars) so callers can highlight them.
pub fn fuzzy_match(pattern: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let p: Vec<char> = pattern
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(lower)
        .collect();
    if p.is_empty() {
        return Some((0, Vec::new()));
    }
    let t: Vec<char> = text.chars().collect();
    let tl: Vec<char> = t.iter().copied().map(lower).collect();
    let (n, m) = (t.len(), p.len());
    if m > n {
        return None;
    }

    const NEG: i32 = i32::MIN / 2;
    let mut score = vec![vec![NEG; n]; m];
    let mut from = vec![vec![usize::MAX; n]; m];
    for j in 0..n {
        if tl[j] == p[0] {
            score[0][j] = char_bonus(&t, j) - (j as i32).min(6);
        }
    }
    for i in 1..m {
        for j in i..n {
            if tl[j] != p[i] {
                continue;
            }
            let mut best = NEG;
            let mut best_k = usize::MAX;
            for k in (i - 1)..j {
                if score[i - 1][k] == NEG {
                    continue;
                }
                let link = if k + 1 == j {
                    15
                } else {
                    -((j - k - 1) as i32).min(5)
                };
                let s = score[i - 1][k] + link;
                if s > best {
                    best = s;
                    best_k = k;
                }
            }
            if best != NEG {
                score[i][j] = best + char_bonus(&t, j);
                from[i][j] = best_k;
            }
        }
    }

    let (mut end, mut best) = (usize::MAX, NEG);
    for j in (m - 1)..n {
        if score[m - 1][j] > best {
            best = score[m - 1][j];
            end = j;
        }
    }
    if end == usize::MAX {
        return None;
    }
    let mut positions = vec![0; m];
    let mut j = end;
    for i in (0..m).rev() {
        positions[i] = j;
        if i > 0 {
            j = from[i][j];
        }
    }
    // shorter candidates win ties
    Some((best * 4 - n as i32, positions))
}

/// Substring of `s` starting at display column `skip`, at most `take` columns wide.
pub fn slice_width(s: &str, skip: usize, take: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if col < skip {
            col += w;
            continue;
        }
        if used + w > take {
            break;
        }
        out.push(c);
        used += w;
        col += w;
    }
    out
}

/// Truncate to `max` columns, adding an ellipsis when something was cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = slice_width(s, 0, max - 1);
    out.push('…');
    out
}

/// Keep the end of the string (useful for paths): `…rc/views/mod.rs`.
pub fn shorten_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<char> = Vec::new();
    let mut w = 1;
    for c in chars.iter().rev() {
        let cw = c.width().unwrap_or(0);
        if w + cw > max {
            break;
        }
        out.push(*c);
        w += cw;
    }
    out.push('…');
    out.reverse();
    out.into_iter().collect()
}

pub fn width(s: &str) -> usize {
    s.width()
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Put `text` on the clipboard of the terminal (OSC 52). A terminal without support ignores it.
#[cfg(not(test))]
pub fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

/// Tests keep what was copied rather than write to (and overwrite the clipboard of) the terminal
/// that runs them. Read it back with [`take_copied`].
#[cfg(test)]
pub fn copy_to_clipboard(text: &str) {
    COPIED.with(|c| *c.borrow_mut() = Some(text.to_string()));
}

#[cfg(test)]
thread_local! {
    static COPIED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// What [`copy_to_clipboard`] was last given on this thread, if anything since the last call.
#[cfg(test)]
pub fn take_copied() -> Option<String> {
    COPIED.with(|c| c.borrow_mut().take())
}

/// The editor to run: `$VISUAL`, else `$EDITOR`, else `vim` when it is on `PATH`, else `vi`.
/// A variable that is set but blank counts as not set.
pub fn choose_editor(
    visual: Option<String>,
    editor: Option<String>,
    path: Option<&OsStr>,
) -> String {
    let set = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
    set(visual)
        .or_else(|| set(editor))
        .unwrap_or_else(|| if on_path("vim", path) { "vim" } else { "vi" }.to_string())
}

/// [`choose_editor`] for the environment cGit runs in.
pub fn editor_from_env() -> String {
    choose_editor(
        std::env::var("VISUAL").ok(),
        std::env::var("EDITOR").ok(),
        std::env::var_os("PATH").as_deref(),
    )
}

fn on_path(program: &str, path: Option<&OsStr>) -> bool {
    let Some(path) = path else { return false };
    std::env::split_paths(path).any(|dir| {
        ["", ".exe"]
            .iter()
            .any(|ext| dir.join(format!("{program}{ext}")).is_file())
    })
}

/// What `editor` (a command line such as `vim -p`) must be run with to open `path`, at `line`
/// when it is known and the editor is one whose way of jumping to a line is known too. An
/// editor that is not recognised simply opens the file.
pub fn editor_invocation(editor: &str, path: &Path, line: Option<u32>) -> (String, Vec<OsString>) {
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi").to_string();
    let mut args: Vec<OsString> = parts.map(OsString::from).collect();

    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let name = ["exe", "cmd", "bat"]
        .iter()
        .find_map(|ext| name.strip_suffix(&format!(".{ext}")))
        .unwrap_or(&name);
    let at_file = |n: u32| {
        let mut s = path.as_os_str().to_owned();
        s.push(format!(":{n}"));
        s
    };
    match (name, line) {
        (
            "vim" | "vi" | "nvim" | "gvim" | "view" | "nano" | "emacs" | "emacsclient" | "micro"
            | "kak",
            Some(n),
        ) => {
            args.push(format!("+{n}").into());
            args.push(path.into());
        }
        ("code" | "code-insiders" | "codium" | "cursor", Some(n)) => {
            args.push("-g".into());
            args.push(at_file(n));
        }
        ("hx" | "helix" | "subl" | "zed", Some(n)) => args.push(at_file(n)),
        _ => args.push(path.into()),
    }
    (program, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invoke(editor: &str, line: Option<u32>) -> (String, Vec<String>) {
        let (program, args) = editor_invocation(editor, Path::new("/r/src/a b.rs"), line);
        (
            program,
            args.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        )
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn visual_beats_editor_beats_the_fallbacks() {
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("vim"), "").unwrap();
        let with_vim = Some(bin.path().as_os_str());

        assert_eq!(choose_editor(s("nvim"), s("nano"), with_vim), "nvim");
        assert_eq!(choose_editor(None, s("nano"), with_vim), "nano");
        assert_eq!(
            choose_editor(s(""), s("nano"), with_vim),
            "nano",
            "blank counts as unset"
        );
        assert_eq!(choose_editor(s("  "), s(" "), with_vim), "vim");
        assert_eq!(choose_editor(None, None, with_vim), "vim");
    }

    #[test]
    fn vi_is_the_last_resort_when_vim_is_not_installed() {
        let empty = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("nano"), "").unwrap();
        let path = std::env::join_paths([empty.path(), other.path()]).unwrap();
        assert_eq!(choose_editor(None, None, Some(&path)), "vi");
        assert_eq!(choose_editor(None, None, None), "vi", "no PATH at all");

        // vim is found in any directory of PATH, also behind others
        std::fs::write(other.path().join("vim"), "").unwrap();
        assert_eq!(choose_editor(None, None, Some(&path)), "vim");
    }

    #[test]
    fn vim_family_jumps_with_plus_line() {
        for ed in [
            "vim",
            "vi",
            "nvim",
            "/usr/bin/vim",
            "nano",
            "emacs",
            "micro",
            "kak",
        ] {
            assert_eq!(
                invoke(ed, Some(12)),
                (ed.to_string(), vec!["+12".into(), "/r/src/a b.rs".into()]),
                "{ed}"
            );
        }
    }

    #[test]
    fn extra_arguments_stay_in_front_and_exe_is_ignored() {
        assert_eq!(invoke("vim -p", Some(3)).1, ["-p", "+3", "/r/src/a b.rs"],);
        assert_eq!(
            invoke(r"C:\tools\Vim.EXE", Some(3)).1,
            ["+3", "/r/src/a b.rs"],
        );
    }

    #[test]
    fn other_editors_use_their_own_syntax() {
        assert_eq!(
            invoke("code --wait", Some(9)).1,
            ["--wait", "-g", "/r/src/a b.rs:9"]
        );
        assert_eq!(invoke("hx", Some(9)).1, ["/r/src/a b.rs:9"]);
    }

    #[test]
    fn no_line_or_unknown_editor_just_opens_the_file() {
        assert_eq!(invoke("vim", None).1, ["/r/src/a b.rs"]);
        assert_eq!(
            invoke("mystery-edit --x", Some(5)).1,
            ["--x", "/r/src/a b.rs"]
        );
        assert_eq!(
            invoke("", Some(5)),
            ("vi".into(), vec!["+5".into(), "/r/src/a b.rs".into()])
        );
    }

    #[test]
    fn fuzzy_basics() {
        assert!(fuzzy_match("", "anything").is_some());
        assert!(fuzzy_match("xyz", "main").is_none());
        let (_, pos) = fuzzy_match("fx", "feature/x").unwrap();
        assert_eq!(pos, vec![0, 8]);
    }

    #[test]
    fn fuzzy_prefers_contiguous_and_boundaries() {
        let (a, _) = fuzzy_match("feat", "feature/login").unwrap();
        let (b, _) = fuzzy_match("feat", "fix/early-attempt").unwrap();
        assert!(a > b);
        let (short, _) = fuzzy_match("main", "main").unwrap();
        let (long, _) = fuzzy_match("main", "maintenance-window").unwrap();
        assert!(short > long);
    }

    #[test]
    fn slicing_and_truncating() {
        assert_eq!(slice_width("hello world", 6, 3), "wor");
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(truncate("hi", 8), "hi");
        assert_eq!(shorten_left("src/views/mod.rs", 10), "…ws/mod.rs");
        assert_eq!(shorten_left("mod.rs", 10), "mod.rs");
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"abc1234"), "YWJjMTIzNA==");
    }
}
