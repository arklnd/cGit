//! Finding out that a newer cGit exists, and replacing the running executable with it.
//!
//! * [`check`] asks GitHub for the list of releases (at most once a day, the answer is cached
//!   next to the settings file) and [`newer_than`] decides whether one of them is an update.
//! * [`InstallSource`] knows how this copy was installed, because only a copy that was simply
//!   unpacked from a release archive may replace itself: one that belongs to cargo, Homebrew,
//!   npm and the like is updated with that tool, never behind its back.
//! * `apply` downloads the archive of a release, checks it against `SHA256SUMS.txt` and swaps it
//!   in (`cGit --update`, see [`cli`]).
//!
//! This is the only part of cGit that talks to the network by itself, and it is optional: the
//! `self-update` cargo feature (on by default) turns the HTTP client and everything that
//! needs it on or off, and the check can be switched off in Settings or with
//! `CGIT_NO_UPDATE_CHECK=1`.

#[cfg(feature = "self-update")]
mod apply;
pub mod cli;
mod net;
mod source;
mod state;

use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};

pub use source::InstallSource;

/// The GitHub repository releases come from.
pub const REPO: &str = "arklnd/cGit";
/// The page to send people to when nothing else is possible.
pub const RELEASES_PAGE: &str = "https://github.com/arklnd/cGit/releases";
/// The Rust target this binary was built for; the release archives are named after it.
pub const TARGET: &str = env!("CGIT_TARGET");

/// How long an answer from GitHub is trusted before asking again.
const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;

/// The version of this build. The release workflow sets `CGIT_VERSION` (adding `-pre.N` to
/// pre-releases); a build from source has the version of `Cargo.toml`.
pub fn current_version_str() -> &'static str {
    option_env!("CGIT_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

pub fn current_version() -> Option<Version> {
    Version::parse(current_version_str()).ok()
}

// ------------------------------------------------------------------ channels

/// Which releases count as updates.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Channel {
    /// Only full releases (the ones made when `Cargo.toml`'s version changes).
    #[default]
    Stable,
    /// Also the pre-releases the workflow makes for every other push to master.
    Prerelease,
}

impl Channel {
    pub fn toggle(self) -> Channel {
        match self {
            Channel::Stable => Channel::Prerelease,
            Channel::Prerelease => Channel::Stable,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Channel::Stable => "Stable",
            Channel::Prerelease => "Pre-release",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Prerelease => "pre-release",
        }
    }

    pub fn parse(s: &str) -> Option<Channel> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Channel::Stable),
            "pre-release" | "prerelease" | "pre" => Some(Channel::Prerelease),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ releases

/// One release as GitHub's API (and the cache file) writes it; everything else is ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub published_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// `v0.0.5-pre.12`
    pub tag: String,
    /// `0.0.5-pre.12`
    pub version: Version,
    pub prerelease: bool,
    /// UTC, `2026-12-16T10:43:22Z`: sorts as text.
    pub published_at: String,
}

impl Release {
    pub fn from_entry(e: &Entry) -> Option<Release> {
        if e.draft {
            return None;
        }
        let version = Version::parse(e.tag_name.strip_prefix('v').unwrap_or(&e.tag_name)).ok()?;
        Some(Release {
            tag: e.tag_name.clone(),
            prerelease: e.prerelease || !version.pre.is_empty(),
            version,
            published_at: e.published_at.clone().unwrap_or_default(),
        })
    }

    pub fn url(&self) -> String {
        format!("{RELEASES_PAGE}/tag/{}", self.tag)
    }
}

pub fn releases_from_entries(entries: &[Entry]) -> Vec<Release> {
    entries.iter().filter_map(Release::from_entry).collect()
}

/// Read what `GET /repos/<repo>/releases` answered.
#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub fn parse_releases(json: &str) -> Result<Vec<Entry>, String> {
    serde_json::from_str(json).map_err(|e| format!("unexpected answer from GitHub: {e}"))
}

/// The newest release of a channel.
///
/// Stable is ordered by version. The pre-releases are ordered by when they were published,
/// because of the older tags: the workflow used to tag a push after `v0.0.4` as `v0.0.4-pre.10`,
/// which as a version sorts *below* `v0.0.4` although it is newer code. (Pre-releases are now
/// named after the next version, `v0.0.5-pre.10`, so versions and dates agree.)
pub fn latest(releases: &[Release], channel: Channel) -> Option<&Release> {
    match channel {
        Channel::Stable => releases
            .iter()
            .filter(|r| !r.prerelease)
            .max_by(|a, b| a.version.cmp(&b.version)),
        Channel::Prerelease => releases.iter().max_by(|a, b| {
            a.published_at
                .cmp(&b.published_at)
                .then_with(|| a.version.cmp(&b.version))
        }),
    }
}

/// Is `best` the stable release of the number that `current` is a pre-release of?
///
/// The workflow used to tag a push made *after* `v0.0.6` as `v0.0.6-pre.19`, which as a version
/// sorts below `v0.0.6` although it is newer code. (It now names such a build after the next
/// version, `v0.0.7-pre.19`, which sorts correctly.) When the running build is not in the list
/// (the list was cached before it was published) its publish date is unknown, and comparing
/// versions alone would offer the older stable release as an update.
///
/// A pre-release made *before* its stable release is also left alone when it is unknown: the
/// list it is missing from would then have to be older than that release, which is not
/// possible. The only cost is a missed offer for a build that was withdrawn from GitHub.
fn is_stable_of_same_number(current: &Version, best: &Release) -> bool {
    !current.pre.is_empty()
        && !best.prerelease
        && (best.version.major, best.version.minor, best.version.patch)
            == (current.major, current.minor, current.patch)
}

/// The release to offer to somebody running `current`, if there is a newer one.
///
/// Whatever the channel, nothing published before the release being run is offered, so a
/// pre-release is never "updated" to the older stable release of the same number.
pub fn newer_than<'a>(
    current: &Version,
    releases: &'a [Release],
    channel: Channel,
) -> Option<&'a Release> {
    let best = latest(releases, channel)?;
    let mine = releases.iter().find(|r| r.version == *current);
    let newer = match (channel, mine) {
        (Channel::Prerelease, Some(mine)) => best.published_at > mine.published_at,
        (Channel::Prerelease, None) => {
            best.version > *current && !is_stable_of_same_number(current, best)
        }
        (Channel::Stable, Some(mine)) => {
            best.version > *current && best.published_at > mine.published_at
        }
        (Channel::Stable, None) => {
            best.version > *current && !is_stable_of_same_number(current, best)
        }
    };
    (newer && best.version != *current).then_some(best)
}

// ------------------------------------------------------------------ checking

/// Where to look. The default is GitHub; tests point it at a local server.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub struct Endpoints {
    /// The list of releases as JSON.
    pub releases: String,
    /// Release assets live at `<download>/<tag>/<file name>`.
    pub download: String,
}

impl Default for Endpoints {
    fn default() -> Endpoints {
        Endpoints {
            releases: format!("https://api.github.com/repos/{REPO}/releases?per_page=100"),
            download: format!("https://github.com/{REPO}/releases/download"),
        }
    }
}

impl Endpoints {
    #[cfg(feature = "self-update")]
    pub fn asset_url(&self, tag: &str, file: &str) -> String {
        format!("{}/{tag}/{file}", self.download.trim_end_matches('/'))
    }
}

/// What a check found out.
pub struct CheckResult {
    pub releases: Result<Vec<Release>, String>,
    /// When the list was fetched (seconds since the epoch), for "last checked".
    pub checked_at: Option<u64>,
}

/// Where the answer of the last check is kept: next to the settings file.
pub fn cache_path(settings_path: Option<&Path>) -> Option<PathBuf> {
    state::path(settings_path)
}

/// Get the list of releases: from the cache when it is less than a day old (unless `force`),
/// else from GitHub. When GitHub cannot be reached an old cached answer still does.
pub fn check(cache: Option<&Path>, force: bool, ep: &Endpoints) -> CheckResult {
    let now = state::now();
    let cached = cache.and_then(state::load);
    if !force
        && let Some(c) = &cached
        && state::is_fresh(c.checked_at, now)
    {
        return CheckResult {
            releases: Ok(releases_from_entries(&c.releases)),
            checked_at: Some(c.checked_at),
        };
    }
    match net::fetch_releases(ep) {
        Ok(entries) => {
            if let Some(path) = cache {
                state::save(
                    path,
                    &state::Cache {
                        checked_at: now,
                        releases: entries.clone(),
                    },
                );
            }
            CheckResult {
                releases: Ok(releases_from_entries(&entries)),
                checked_at: Some(now),
            }
        }
        Err(e) => match cached {
            Some(c) if !force => CheckResult {
                releases: Ok(releases_from_entries(&c.releases)),
                checked_at: Some(c.checked_at),
            },
            _ => CheckResult {
                releases: Err(e.to_string()),
                checked_at: None,
            },
        },
    }
}

/// Is the automatic check forbidden from outside: `CGIT_NO_UPDATE_CHECK`, or running in CI?
pub fn disabled_by_env(get: impl Fn(&str) -> Option<String>) -> bool {
    let on = |key: &str| {
        get(key).is_some_and(|v| {
            let v = v.trim();
            !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
        })
    };
    on("CGIT_NO_UPDATE_CHECK") || on("CI")
}

pub fn background_check_disabled() -> bool {
    disabled_by_env(|k| std::env::var(k).ok())
}

/// "3 h ago" for something `secs` seconds old.
pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// How old a check is, for display.
pub fn age(checked_at: u64) -> String {
    ago(state::now().saturating_sub(checked_at))
}

// ------------------------------------------------------------- what the app keeps

/// What the running app knows about updates.
pub struct UpdateState {
    /// A check is running in the background.
    pub checking: bool,
    pub releases: Vec<Release>,
    pub checked_at: Option<u64>,
    /// Why the last check failed (the previous answer, if any, is still in `releases`).
    pub error: Option<String>,
    /// The release on offer for the chosen channel.
    pub available: Option<Release>,
    /// The tag that was already announced in the status bar, so it is only said once.
    pub announced: Option<String>,
    pub source: InstallSource,
    /// Where a check looks; GitHub, except in tests.
    pub endpoints: Endpoints,
    /// `CGIT_NO_UPDATE_CHECK` or CI: nothing looks for updates unless somebody asks.
    pub background_forbidden: bool,
}

impl UpdateState {
    pub fn new() -> UpdateState {
        UpdateState {
            checking: false,
            releases: Vec::new(),
            checked_at: None,
            error: None,
            available: None,
            announced: None,
            source: InstallSource::detect(),
            endpoints: Endpoints::default(),
            background_forbidden: background_check_disabled(),
        }
    }

    /// Work out which release (if any) is an update, after the list or the channel changed.
    pub fn choose(&mut self, channel: Channel) {
        self.available =
            current_version().and_then(|cur| newer_than(&cur, &self.releases, channel).cloned());
    }

    /// One line telling what an update is and how to get it.
    pub fn announcement(&self) -> Option<String> {
        let r = self.available.as_ref()?;
        Some(format!(
            "cGit {} is available · {}",
            r.version,
            self.source.advice_for(r)
        ))
    }
}

impl Default for UpdateState {
    fn default() -> UpdateState {
        UpdateState::new()
    }
}

#[cfg(all(test, feature = "self-update"))]
mod apply_tests;
#[cfg(test)]
mod tests;
