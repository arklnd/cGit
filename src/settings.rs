//! cGit's own preferences (how diffs are shown). Stored in a tiny `key = value` file,
//! separate from git's configuration.

use std::path::{Path, PathBuf};

use crate::panes::Splits;
use crate::syntax;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DiffLayout {
    #[default]
    Unified,
    SideBySide,
}

impl DiffLayout {
    pub fn toggle(self) -> DiffLayout {
        match self {
            DiffLayout::Unified => DiffLayout::SideBySide,
            DiffLayout::SideBySide => DiffLayout::Unified,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DiffLayout::Unified => "Unified",
            DiffLayout::SideBySide => "Side-by-side",
        }
    }

    fn key(self) -> &'static str {
        match self {
            DiffLayout::Unified => "unified",
            DiffLayout::SideBySide => "side-by-side",
        }
    }

    fn parse(s: &str) -> Option<DiffLayout> {
        match s {
            "unified" => Some(DiffLayout::Unified),
            "side-by-side" | "split" => Some(DiffLayout::SideBySide),
            _ => None,
        }
    }
}

/// What to do with the unchanged parts of a file in a diff.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Unchanged {
    /// Show the changes with a few lines of context and fold everything else away.
    #[default]
    Fold,
    /// Show the whole file with the changes marked.
    Full,
}

impl Unchanged {
    pub fn toggle(self) -> Unchanged {
        match self {
            Unchanged::Fold => Unchanged::Full,
            Unchanged::Full => Unchanged::Fold,
        }
    }

    /// Name of the choice in the settings list.
    pub fn label(self) -> &'static str {
        match self {
            Unchanged::Fold => "Fold",
            Unchanged::Full => "Show all",
        }
    }

    /// Short description of the resulting view, for titles and messages.
    pub fn view_label(self) -> &'static str {
        match self {
            Unchanged::Fold => "folded",
            Unchanged::Full => "full file",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Unchanged::Fold => "fold",
            Unchanged::Full => "full",
        }
    }

    fn parse(s: &str) -> Option<Unchanged> {
        match s {
            "fold" | "folded" => Some(Unchanged::Fold),
            "full" | "all" => Some(Unchanged::Full),
            _ => None,
        }
    }
}

pub const CONTEXT_CHOICES: [u8; 5] = [1, 3, 5, 8, 12];
pub const TAB_CHOICES: [u8; 3] = [2, 4, 8];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub diff_layout: DiffLayout,
    pub unchanged: Unchanged,
    pub ignore_whitespace: bool,
    pub context_lines: u8,
    pub tab_width: u8,
    /// Syntax colour theme for code in diffs, or `off`.
    pub syntax_theme: String,
    /// Pane sizes the user dragged to.
    pub splits: Splits,
    /// Capture the mouse (click, wheel, drag). Off lets the terminal select text again.
    pub mouse: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            diff_layout: DiffLayout::Unified,
            unchanged: Unchanged::Fold,
            ignore_whitespace: false,
            context_lines: 3,
            tab_width: 4,
            syntax_theme: syntax::DEFAULT_THEME.to_string(),
            splits: Splits::default(),
            mouse: true,
        }
    }
}

/// Step through `choices` starting from `current` (wrapping around).
pub fn cycle(choices: &[u8], current: u8, dir: isize) -> u8 {
    let i = choices.iter().position(|c| *c == current).unwrap_or(0) as isize;
    choices[(i + dir).rem_euclid(choices.len() as isize) as usize]
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "diff_layout" => {
                    if let Some(l) = DiffLayout::parse(v) {
                        s.diff_layout = l;
                    }
                }
                "unchanged_lines" => {
                    if let Some(u) = Unchanged::parse(v) {
                        s.unchanged = u;
                    }
                }
                "ignore_whitespace" => s.ignore_whitespace = v == "true",
                "syntax_theme" => {
                    if syntax::is_choice(v) {
                        s.syntax_theme = v.to_string();
                    }
                }
                "mouse" => s.mouse = v != "false",
                "context_lines" => {
                    if let Ok(n) = v.parse::<u8>() {
                        s.context_lines = n.clamp(1, 20);
                    }
                }
                "tab_width" => {
                    if let Ok(n) = v.parse::<u8>() {
                        s.tab_width = n.clamp(1, 16);
                    }
                }
                other => {
                    s.splits.parse(other, v);
                }
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        let mut text = format!(
            "# cGit settings (edited from the Settings tab)\n\
             diff_layout = {}\n\
             unchanged_lines = {}\n\
             ignore_whitespace = {}\n\
             context_lines = {}\n\
             tab_width = {}\n\
             syntax_theme = {}\n\
             mouse = {}\n",
            self.diff_layout.key(),
            self.unchanged.key(),
            self.ignore_whitespace,
            self.context_lines,
            self.tab_width,
            self.syntax_theme,
            self.mouse
        );
        text.push_str(&self.splits.serialize());
        text
    }

    /// `$CGIT_CONFIG`, else `$XDG_CONFIG_HOME/cgit/settings.conf`, else `~/.config/cgit/settings.conf`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("CGIT_CONFIG") {
            return Some(PathBuf::from(p));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("cgit").join("settings.conf"))
    }

    pub fn load(path: &Path) -> Settings {
        std::fs::read_to_string(path)
            .map(|t| Settings::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.serialize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_text() {
        let s = Settings {
            diff_layout: DiffLayout::SideBySide,
            unchanged: Unchanged::Full,
            ignore_whitespace: true,
            context_lines: 8,
            tab_width: 2,
            syntax_theme: "Dracula".to_string(),
            splits: {
                let mut sp = Splits::default();
                sp.set(crate::panes::Divider::History, 425);
                sp.set(crate::panes::Divider::HistoryFiles, 300);
                sp
            },
            mouse: false,
        };
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn default_settings_write_no_pane_sizes() {
        assert!(!Settings::default().serialize().contains("split_"));
    }

    #[test]
    fn syntax_theme_can_be_off_and_unknown_names_are_ignored() {
        assert_eq!(Settings::default().syntax_theme, syntax::DEFAULT_THEME);
        assert_eq!(Settings::parse("syntax_theme = off").syntax_theme, "off");
        assert_eq!(Settings::parse("syntax_theme = Nord").syntax_theme, "Nord");
        assert_eq!(
            Settings::parse("syntax_theme = fancy pants").syntax_theme,
            syntax::DEFAULT_THEME
        );
    }

    #[test]
    fn tolerates_junk_and_clamps_values() {
        let s = Settings::parse(
            "# comment\n\nnonsense\ndiff_layout = diagonal\nunchanged_lines = maybe\ncontext_lines = 250\ntab_width = 0\nunknown = 1\nignore_whitespace = true\n",
        );
        assert_eq!(s.diff_layout, DiffLayout::Unified);
        assert_eq!(s.unchanged, Unchanged::Fold);
        assert_eq!(s.context_lines, 20);
        assert_eq!(s.tab_width, 1);
        assert!(s.ignore_whitespace);
    }

    #[test]
    fn missing_file_gives_defaults_and_save_creates_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("cgit").join("settings.conf");
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings {
            diff_layout: DiffLayout::SideBySide,
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
    }

    #[test]
    fn cycling_wraps_around() {
        assert_eq!(cycle(&CONTEXT_CHOICES, 3, 1), 5);
        assert_eq!(cycle(&CONTEXT_CHOICES, 12, 1), 1);
        assert_eq!(cycle(&CONTEXT_CHOICES, 1, -1), 12);
        assert_eq!(
            cycle(&TAB_CHOICES, 7, 1),
            4,
            "unknown values restart from the first choice"
        );
    }
}
