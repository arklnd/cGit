//! cGit's own preferences (how diffs are shown). Stored in a tiny `key = value` file,
//! separate from git's configuration.

use std::path::{Path, PathBuf};

use crate::panes::Splits;
use crate::syntax;
use crate::update::Channel;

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

/// How a side-by-side diff is drawn. Every part is its own switch, so any mix works; with all of
/// them off the two columns simply face each other in the order the lines come.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SideBySideOpts {
    /// Lines that say the same (ignoring indentation) share a row, so a re-indented block does
    /// not push the two sides apart.
    pub align: bool,
    /// A side that has no line on a row shows hatching instead of blank space.
    pub hatch: bool,
    /// Highlight the words that changed inside a line and the one facing it.
    pub words: bool,
    /// Show `-` and `+` next to the line numbers.
    pub markers: bool,
}

impl SideBySideOpts {
    /// Everything on: the way VS Code shows a diff.
    pub const ALL: SideBySideOpts = SideBySideOpts {
        align: true,
        hatch: true,
        words: true,
        markers: true,
    };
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

/// The settings file for a given environment (see [`Settings::default_path`]).
///
/// A Windows shell has no `HOME`. Without a place of its own there, the settings could never be
/// saved, and every restart (such as the one after an update) would start from the defaults.
/// Someone who does have a `HOME` there (Git Bash) and already keeps the file under
/// `~/.config` keeps using it, so nobody's settings move.
pub fn config_path(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
    windows: bool,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let var = |key: &str| get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    let file = |dir: PathBuf| dir.join("cgit").join("settings.conf");
    if let Some(p) = var("CGIT_CONFIG") {
        return Some(p);
    }
    if let Some(xdg) = var("XDG_CONFIG_HOME") {
        return Some(file(xdg));
    }
    let dotconfig = var("HOME").map(|home| file(home.join(".config")));
    if !windows {
        return dotconfig;
    }
    if let Some(existing) = dotconfig.filter(|p| exists(p)) {
        return Some(existing);
    }
    var("APPDATA")
        .or_else(|| var("USERPROFILE").map(|home| home.join("AppData").join("Roaming")))
        .map(file)
}

pub const CONTEXT_CHOICES: [u8; 5] = [1, 3, 5, 8, 12];
pub const TAB_CHOICES: [u8; 3] = [2, 4, 8];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub diff_layout: DiffLayout,
    pub side_by_side: SideBySideOpts,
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
    /// Offer the GitHub tab when the `gh` command line is installed and logged in.
    pub github: bool,
    /// Look for a newer cGit in the background (at most once a day).
    pub update_check: bool,
    /// Which releases count as an update.
    pub update_channel: Channel,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            diff_layout: DiffLayout::Unified,
            side_by_side: SideBySideOpts::default(),
            unchanged: Unchanged::Fold,
            ignore_whitespace: false,
            context_lines: 3,
            tab_width: 4,
            syntax_theme: syntax::DEFAULT_THEME.to_string(),
            splits: Splits::default(),
            mouse: true,
            github: true,
            update_check: true,
            update_channel: Channel::Stable,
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
                // the single choice an earlier version had: "vscode" is all four switches on
                "side_by_side_style" => match v {
                    "vscode" | "aligned" => s.side_by_side = SideBySideOpts::ALL,
                    "classic" => s.side_by_side = SideBySideOpts::default(),
                    _ => {}
                },
                "align_lines" => s.side_by_side.align = v == "true",
                "hatch_gaps" => s.side_by_side.hatch = v == "true",
                "highlight_words" => s.side_by_side.words = v == "true",
                "diff_markers" => s.side_by_side.markers = v == "true",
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
                "github" => s.github = v != "false",
                "update_check" => s.update_check = v != "false",
                "update_channel" => {
                    if let Some(c) = Channel::parse(v) {
                        s.update_channel = c;
                    }
                }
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
             align_lines = {}\n\
             hatch_gaps = {}\n\
             highlight_words = {}\n\
             diff_markers = {}\n\
             unchanged_lines = {}\n\
             ignore_whitespace = {}\n\
             context_lines = {}\n\
             tab_width = {}\n\
             syntax_theme = {}\n\
             mouse = {}\n\
             github = {}\n\
             update_check = {}\n\
             update_channel = {}\n",
            self.diff_layout.key(),
            self.side_by_side.align,
            self.side_by_side.hatch,
            self.side_by_side.words,
            self.side_by_side.markers,
            self.unchanged.key(),
            self.ignore_whitespace,
            self.context_lines,
            self.tab_width,
            self.syntax_theme,
            self.mouse,
            self.github,
            self.update_check,
            self.update_channel.key()
        );
        text.push_str(&self.splits.serialize());
        text
    }

    /// Where the settings are kept: `$CGIT_CONFIG`, else `$XDG_CONFIG_HOME/cgit/settings.conf`,
    /// else `~/.config/cgit/settings.conf`; on Windows, where there is usually no `HOME`,
    /// `%APPDATA%\cgit\settings.conf`.
    pub fn default_path() -> Option<PathBuf> {
        config_path(|k| std::env::var_os(k), cfg!(windows), |p| p.is_file())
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

    fn at(vars: &[(&str, &str)], windows: bool, existing: &[&str]) -> Option<String> {
        let get = |k: &str| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| std::ffi::OsString::from(v))
        };
        let exists = |p: &Path| existing.iter().any(|e| Path::new(e) == p);
        config_path(get, windows, exists).map(|p| p.to_string_lossy().replace('\\', "/"))
    }

    #[test]
    fn a_windows_shell_without_home_still_gets_a_settings_file() {
        // the usual Windows environment: no HOME, no XDG_CONFIG_HOME
        let env = [
            ("APPDATA", "C:/Users/me/AppData/Roaming"),
            ("USERPROFILE", "C:/Users/me"),
        ];
        assert_eq!(
            at(&env, true, &[]).as_deref(),
            Some("C:/Users/me/AppData/Roaming/cgit/settings.conf"),
            "before this, there was no file at all and every setting was lost on restart"
        );
        // APPDATA missing: derive it from the profile
        assert_eq!(
            at(&[("USERPROFILE", "C:/Users/me")], true, &[]).as_deref(),
            Some("C:/Users/me/AppData/Roaming/cgit/settings.conf")
        );
        // nothing to go by
        assert_eq!(at(&[], true, &[]), None);
    }

    #[test]
    fn a_windows_user_with_a_home_keeps_the_file_they_already_have() {
        let env = [
            ("HOME", "C:/Users/me"),
            ("APPDATA", "C:/Users/me/AppData/Roaming"),
        ];
        let old = "C:/Users/me/.config/cgit/settings.conf";
        assert_eq!(at(&env, true, &[old]).as_deref(), Some(old));
        // a HOME without a file yet does not pull new settings away from the proper place
        assert_eq!(
            at(&env, true, &[]).as_deref(),
            Some("C:/Users/me/AppData/Roaming/cgit/settings.conf")
        );
    }

    #[test]
    fn elsewhere_nothing_changes() {
        let env = [("HOME", "/home/me")];
        assert_eq!(
            at(&env, false, &[]).as_deref(),
            Some("/home/me/.config/cgit/settings.conf")
        );
        // APPDATA means nothing off Windows
        assert_eq!(
            at(&[("APPDATA", "/x")], false, &[]),
            None,
            "no HOME, no file: as before"
        );
        // the overrides win everywhere, in the same order as ever
        let both = [
            ("CGIT_CONFIG", "/etc/cgit.conf"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("HOME", "/home/me"),
        ];
        for windows in [false, true] {
            assert_eq!(at(&both, windows, &[]).as_deref(), Some("/etc/cgit.conf"));
        }
        assert_eq!(
            at(&both[1..], false, &[]).as_deref(),
            Some("/xdg/cgit/settings.conf")
        );
        assert_eq!(
            at(&both[1..], true, &[]).as_deref(),
            Some("/xdg/cgit/settings.conf")
        );
        // empty variables count as unset
        assert_eq!(
            at(&[("XDG_CONFIG_HOME", ""), ("HOME", "/home/me")], false, &[]).as_deref(),
            Some("/home/me/.config/cgit/settings.conf")
        );
    }

    #[test]
    fn round_trips_through_text() {
        let s = Settings {
            diff_layout: DiffLayout::SideBySide,
            side_by_side: SideBySideOpts {
                align: true,
                hatch: false,
                words: true,
                markers: false,
            },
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
            github: false,
            update_check: false,
            update_channel: Channel::Prerelease,
        };
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn update_settings_default_to_a_daily_check_of_stable_releases() {
        let s = Settings::default();
        assert!(s.update_check);
        assert_eq!(s.update_channel, Channel::Stable);
        let text = s.serialize();
        assert!(text.contains("update_check = true"));
        assert!(text.contains("update_channel = stable"));

        let s = Settings::parse("update_check = false\nupdate_channel = pre-release\n");
        assert!(!s.update_check);
        assert_eq!(s.update_channel, Channel::Prerelease);
        // an unknown channel keeps the default; a settings file from before this existed loads
        assert_eq!(
            Settings::parse("update_channel = nightly").update_channel,
            Channel::Stable
        );
        assert!(Settings::parse("mouse = false").update_check);
    }

    #[test]
    fn default_settings_write_no_pane_sizes() {
        assert!(!Settings::default().serialize().contains("split_"));
    }

    #[test]
    fn every_side_by_side_switch_is_off_by_default_and_saved_on_its_own() {
        let off = SideBySideOpts::default();
        assert_eq!(Settings::default().side_by_side, off);
        assert_eq!(
            off,
            SideBySideOpts {
                align: false,
                hatch: false,
                words: false,
                markers: false
            }
        );

        type Switch = fn(SideBySideOpts) -> bool;
        let switches: [(&str, Switch); 4] = [
            ("align_lines", |o| o.align),
            ("hatch_gaps", |o| o.hatch),
            ("highlight_words", |o| o.words),
            ("diff_markers", |o| o.markers),
        ];
        for (key, field) in switches {
            let s = Settings::parse(&format!("{key} = true"));
            let on = s.side_by_side;
            assert!(field(on), "{key} turns its own switch on");
            let count = [on.align, on.hatch, on.words, on.markers]
                .into_iter()
                .filter(|b| *b)
                .count();
            assert_eq!(count, 1, "and only that one: {on:?}");
            assert!(s.serialize().contains(&format!("{key} = true")));
        }
        assert!(!Settings::parse("align_lines = maybe").side_by_side.align);
    }

    #[test]
    fn the_single_style_choice_of_an_earlier_version_still_loads() {
        for value in ["vscode", "aligned"] {
            let s = Settings::parse(&format!("side_by_side_style = {value}"));
            assert_eq!(s.side_by_side, SideBySideOpts::ALL);
        }
        let s = Settings::parse("side_by_side_style = classic");
        assert_eq!(s.side_by_side, SideBySideOpts::default());
        let s = Settings::parse("side_by_side_style = fancy");
        assert_eq!(s.side_by_side, SideBySideOpts::default());
        // a switch written after it wins, so the old line only provides the starting point
        let s = Settings::parse("side_by_side_style = vscode\nhatch_gaps = false\n");
        assert!(s.side_by_side.align && s.side_by_side.words && s.side_by_side.markers);
        assert!(!s.side_by_side.hatch);
        assert!(
            !Settings::parse("side_by_side_style = vscode")
                .serialize()
                .contains("side_by_side_style"),
            "it is saved as the four switches from now on"
        );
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
