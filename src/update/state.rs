//! The answer of the last check, kept in a small JSON file next to the settings so that most
//! starts of cGit do not need the network at all.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{CHECK_EVERY_SECS, Entry};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    /// Seconds since the epoch.
    pub checked_at: u64,
    pub releases: Vec<Entry>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Is an answer from `checked_at` still good at `now`? One from the future (a clock that was
/// wrong) is not.
pub fn is_fresh(checked_at: u64, now: u64) -> bool {
    now >= checked_at && now - checked_at < CHECK_EVERY_SECS
}

/// `update-check.json` in the folder of the settings file. Without a settings file (no `HOME`,
/// as in a Windows shell) it goes to the user's cache folder instead, so the check still happens
/// only once a day.
pub fn path(settings_path: Option<&Path>) -> Option<PathBuf> {
    match settings_path.and_then(Path::parent) {
        Some(dir) => Some(dir.join(FILE)),
        None => fallback_dir(|k| std::env::var(k).ok()).map(|dir| dir.join(FILE)),
    }
}

const FILE: &str = "update-check.json";

/// `$XDG_CACHE_HOME/cgit`, `%LOCALAPPDATA%\cgit`, `~/.cache/cgit` or
/// `%USERPROFILE%\AppData\Local\cgit`, whichever the environment offers first.
pub fn fallback_dir(get: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let var = |key: &str| get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA"))
        .or_else(|| var("HOME").map(|home| home.join(".cache")))
        .or_else(|| var("USERPROFILE").map(|home| home.join("AppData").join("Local")))
        .map(|dir| dir.join("cgit"))
}

pub fn load(path: &Path) -> Option<Cache> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Best effort: a cache that cannot be written only means asking again next time.
pub fn save(path: &Path, cache: &Cache) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(cache) {
        let _ = std::fs::write(path, text);
    }
}
