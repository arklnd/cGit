use super::*;

fn entry(tag: &str, prerelease: bool, at: &str) -> Entry {
    Entry {
        tag_name: tag.to_string(),
        prerelease,
        draft: false,
        published_at: Some(at.to_string()),
    }
}

/// The history of this repository's releases, newest first: pre-releases are made for every
/// push, so one can come after the stable release of the same number (`v0.0.4-pre.10`).
fn history() -> Vec<Release> {
    releases_from_entries(&[
        entry("v0.0.5-pre.12", true, "2026-12-16T10:43:22Z"),
        entry("v0.0.5-pre.11", true, "2026-12-15T09:00:00Z"),
        entry("v0.0.4-pre.10", true, "2026-12-10T12:00:00Z"),
        entry("v0.0.4", false, "2026-12-09T12:00:00Z"),
        entry("v0.0.3", false, "2026-12-01T12:00:00Z"),
        entry("v0.0.3-pre.7", true, "2026-11-30T12:00:00Z"),
        entry("v0.0.2", false, "2026-11-20T12:00:00Z"),
        entry("v0.0.1", false, "2026-11-10T12:00:00Z"),
    ])
}

fn offered(current: &str, channel: Channel) -> Option<String> {
    let current = Version::parse(current).unwrap();
    newer_than(&current, &history(), channel).map(|r| r.tag.clone())
}

#[test]
fn github_answers_are_parsed_and_unusable_entries_skipped() {
    let json = r#"[
        {"tag_name":"v0.0.5-pre.12","prerelease":true,"draft":false,"published_at":"2026-12-16T10:43:22Z","name":"x","assets":[{"name":"a"}]},
        {"tag_name":"v0.0.4","prerelease":false,"draft":false,"published_at":"2026-12-09T12:00:00Z"},
        {"tag_name":"v0.0.9","prerelease":false,"draft":true,"published_at":null},
        {"tag_name":"nightly","prerelease":true,"draft":false,"published_at":"2026-12-17T00:00:00Z"}
    ]"#;
    let releases = releases_from_entries(&parse_releases(json).unwrap());
    let tags: Vec<_> = releases.iter().map(|r| r.tag.as_str()).collect();
    assert_eq!(
        tags,
        ["v0.0.5-pre.12", "v0.0.4"],
        "drafts and odd tags are ignored"
    );
    assert!(releases[0].prerelease && !releases[1].prerelease);
    assert_eq!(releases[0].version.to_string(), "0.0.5-pre.12");
    assert_eq!(
        releases[1].url(),
        "https://github.com/arklnd/cGit/releases/tag/v0.0.4"
    );
    assert!(parse_releases("<html>rate limited</html>").is_err());
    assert!(parse_releases(r#"{"message":"API rate limit exceeded"}"#).is_err());
}

#[test]
fn a_tag_with_a_prerelease_part_is_a_prerelease_even_when_github_says_otherwise() {
    let r = Release::from_entry(&entry("v1.2.3-pre.4", false, "")).unwrap();
    assert!(r.prerelease);
}

#[test]
fn stable_users_are_offered_the_newest_stable_release() {
    assert_eq!(offered("0.0.3", Channel::Stable).as_deref(), Some("v0.0.4"));
    assert_eq!(offered("0.0.1", Channel::Stable).as_deref(), Some("v0.0.4"));
    assert_eq!(offered("0.0.4", Channel::Stable), None);
}

#[test]
fn a_prerelease_build_is_never_offered_an_older_stable_release() {
    // built from newer code than v0.0.4, although as a version it sorts below it
    assert_eq!(offered("0.0.4-pre.10", Channel::Stable), None);
    assert_eq!(offered("0.0.5-pre.11", Channel::Stable), None);
    assert_eq!(offered("0.0.5-pre.12", Channel::Stable), None);
}

#[test]
fn prereleases_are_ordered_by_when_they_were_published() {
    assert_eq!(
        offered("0.0.4", Channel::Prerelease).as_deref(),
        Some("v0.0.5-pre.12")
    );
    assert_eq!(
        offered("0.0.5-pre.11", Channel::Prerelease).as_deref(),
        Some("v0.0.5-pre.12")
    );
    assert_eq!(
        offered("0.0.4-pre.10", Channel::Prerelease).as_deref(),
        Some("v0.0.5-pre.12"),
        "newer than v0.0.4-pre.10 even though 0.0.4 is the older number"
    );
    assert_eq!(offered("0.0.5-pre.12", Channel::Prerelease), None);
}

#[test]
fn a_build_that_is_not_a_release_is_compared_by_version() {
    // `cargo build` of 0.0.5 sorts above every pre-release of 0.0.5, and no release has its tag
    assert_eq!(offered("0.0.5", Channel::Stable), None);
    assert_eq!(offered("0.0.5", Channel::Prerelease), None);
    assert_eq!(
        offered("0.0.0", Channel::Prerelease).as_deref(),
        Some("v0.0.5-pre.12")
    );
}

#[test]
fn a_new_stable_release_is_offered_to_prerelease_builds_of_the_same_number() {
    let mut releases = history();
    releases.insert(
        0,
        Release::from_entry(&entry("v0.0.5", false, "2026-12-17T08:00:00Z")).unwrap(),
    );
    let pick = |current: &str, channel| {
        newer_than(&Version::parse(current).unwrap(), &releases, channel).map(|r| r.tag.as_str())
    };
    assert_eq!(pick("0.0.5-pre.12", Channel::Stable), Some("v0.0.5"));
    assert_eq!(pick("0.0.5-pre.12", Channel::Prerelease), Some("v0.0.5"));
    assert_eq!(pick("0.0.5", Channel::Stable), None);
    assert_eq!(pick("0.0.4", Channel::Stable), Some("v0.0.5"));
}

#[test]
fn nothing_to_offer_without_releases() {
    let v = Version::parse("0.0.1").unwrap();
    assert!(newer_than(&v, &[], Channel::Stable).is_none());
    assert!(newer_than(&v, &[], Channel::Prerelease).is_none());
    // only pre-releases exist: stable has nothing
    let only_pre = releases_from_entries(&[entry("v0.1.0-pre.1", true, "2026-12-01T00:00:00Z")]);
    assert!(newer_than(&v, &only_pre, Channel::Stable).is_none());
    assert!(newer_than(&v, &only_pre, Channel::Prerelease).is_some());
}

#[test]
fn channels_have_names_that_parse_back() {
    for c in [Channel::Stable, Channel::Prerelease] {
        assert_eq!(Channel::parse(c.key()), Some(c));
        assert_eq!(c.toggle().toggle(), c);
    }
    assert_eq!(Channel::parse(" Pre "), Some(Channel::Prerelease));
    assert_eq!(Channel::parse("nightly"), None);
}

#[test]
fn the_environment_can_forbid_the_automatic_check() {
    let with = |pairs: &'static [(&'static str, &'static str)]| {
        disabled_by_env(move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
        })
    };
    assert!(!with(&[]));
    assert!(with(&[("CGIT_NO_UPDATE_CHECK", "1")]));
    assert!(with(&[("CI", "true")]), "no network surprises in CI");
    assert!(!with(&[("CGIT_NO_UPDATE_CHECK", "0")]));
    assert!(!with(&[("CGIT_NO_UPDATE_CHECK", "false")]));
    assert!(!with(&[("CI", "")]));
}

#[test]
fn ages_read_naturally() {
    assert_eq!(ago(5), "just now");
    assert_eq!(ago(120), "2 min ago");
    assert_eq!(ago(3 * 3600 + 5), "3 h ago");
    assert_eq!(ago(3 * 86_400), "3 d ago");
}

// -------------------------------------------------------------- install source

#[test]
fn package_managers_are_recognised_by_where_the_executable_lives() {
    let at = |p: &str| InstallSource::from_path(p, None);
    let managed = |n: &str| InstallSource::Managed(n.to_string());
    assert_eq!(at("/home/me/.cargo/bin/cGit"), InstallSource::Cargo);
    assert_eq!(at(r"C:\Users\me\.cargo\bin\cGit.exe"), InstallSource::Cargo);
    assert_eq!(
        at("/usr/lib/node_modules/@arklnd/cgit/bin/cGit"),
        managed("npm")
    );
    assert_eq!(
        at("/opt/homebrew/Cellar/cgit/0.0.5/bin/cGit"),
        managed("Homebrew")
    );
    assert_eq!(
        at("/home/linuxbrew/.linuxbrew/bin/cGit"),
        managed("Homebrew")
    );
    assert_eq!(
        at(r"C:\Users\me\scoop\apps\cgit\current\cGit.exe"),
        managed("Scoop")
    );
    assert_eq!(
        at(r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\x\cGit.exe"),
        managed("WinGet")
    );
    assert_eq!(at("/usr/bin/cGit"), managed("your system package manager"));
    assert_eq!(at("/nix/store/abc-cgit/bin/cGit"), managed("Nix"));
}

#[test]
fn a_copy_that_was_just_unpacked_updates_itself() {
    let at = |p: &str| InstallSource::from_path(p, None);
    for path in [
        "/home/me/bin/cGit",
        "/usr/local/bin/cGit",
        "/opt/tools/cGit",
        r"C:\ARIJIT\BIN\cGit-v0.0.1-x86_64-pc-windows-msvc\cGit.exe",
        "/mnt/c/ARIJIT/BIN/cGit-v0.0.1-x86_64-pc-windows-msvc/cGit.exe",
    ] {
        let source = at(path);
        assert_eq!(source, InstallSource::Standalone, "{path}");
        assert!(source.can_self_update());
    }
    assert!(!InstallSource::Cargo.can_self_update());
    assert!(!InstallSource::Managed("npm".into()).can_self_update());
}

#[test]
fn cargo_home_can_be_somewhere_else() {
    let at = |p: &str| InstallSource::from_path(p, Some("/data/rust/cargo"));
    assert_eq!(at("/data/rust/cargo/bin/cGit"), InstallSource::Cargo);
    assert_eq!(at("/data/rust/other/bin/cGit"), InstallSource::Standalone);
}

#[test]
fn the_install_source_can_be_stated_outright() {
    assert_eq!(
        InstallSource::from_name("standalone"),
        Some(InstallSource::Standalone)
    );
    assert_eq!(
        InstallSource::from_name("Cargo"),
        Some(InstallSource::Cargo)
    );
    assert_eq!(
        InstallSource::from_name("Chocolatey"),
        Some(InstallSource::Managed("Chocolatey".into()))
    );
    assert_eq!(InstallSource::from_name("  "), None);
}

#[test]
fn each_source_says_how_to_update() {
    assert!(InstallSource::Standalone.advice().contains("cGit --update"));
    assert!(
        InstallSource::Cargo
            .advice()
            .contains("cargo binstall cGit")
    );
    assert_eq!(
        InstallSource::Managed("Homebrew".into()).advice(),
        "update it with Homebrew"
    );
}

// ----------------------------------------------------------------------- cache

#[test]
fn the_cache_lives_next_to_the_settings_and_goes_stale_after_a_day() {
    let p = state::path(Some(Path::new("/home/me/.config/cgit/settings.conf")));
    assert_eq!(
        p.as_deref(),
        Some(Path::new("/home/me/.config/cgit/update-check.json"))
    );

    assert!(state::is_fresh(1_000, 1_000));
    assert!(state::is_fresh(1_000, 1_000 + CHECK_EVERY_SECS - 1));
    assert!(!state::is_fresh(1_000, 1_000 + CHECK_EVERY_SECS));
    assert!(!state::is_fresh(5_000, 1_000), "a clock that was wrong");
}

#[test]
fn without_a_settings_file_the_cache_goes_to_the_users_cache_folder() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        state::fallback_dir(move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
        })
    };
    assert_eq!(env(&[]), None);
    assert_eq!(
        env(&[("XDG_CACHE_HOME", "/c"), ("HOME", "/h")]),
        Some(PathBuf::from("/c/cgit"))
    );
    assert_eq!(
        env(&[("LOCALAPPDATA", "/w"), ("HOME", "/h")]),
        Some(PathBuf::from("/w/cgit"))
    );
    assert_eq!(
        env(&[("HOME", "/h")]),
        Some(PathBuf::from("/h/.cache/cgit"))
    );
    assert_eq!(
        env(&[("USERPROFILE", "/u"), ("XDG_CACHE_HOME", "")]),
        Some(PathBuf::from("/u/AppData/Local/cgit"))
    );
}

#[test]
fn the_cache_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep").join("update-check.json");
    assert!(state::load(&path).is_none());
    let cache = state::Cache {
        checked_at: 123,
        releases: vec![entry("v0.0.4", false, "2026-12-09T12:00:00Z")],
    };
    state::save(&path, &cache);
    assert_eq!(state::load(&path), Some(cache));
    std::fs::write(&path, "not json").unwrap();
    assert!(
        state::load(&path).is_none(),
        "a damaged cache is just ignored"
    );
}

/// A server that nobody listens on: connecting fails at once.
fn nowhere() -> Endpoints {
    Endpoints {
        releases: "http://127.0.0.1:1/releases".to_string(),
        download: "http://127.0.0.1:1/download".to_string(),
    }
}

fn write_cache(path: &Path, checked_at: u64) {
    state::save(
        path,
        &state::Cache {
            checked_at,
            releases: vec![entry("v7.0.0", false, "2026-12-09T12:00:00Z")],
        },
    );
}

#[test]
fn a_fresh_cache_answers_without_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("update-check.json");
    let at = state::now() - 60;
    write_cache(&path, at);
    let result = check(Some(&path), false, &nowhere());
    assert_eq!(result.checked_at, Some(at));
    assert_eq!(result.releases.unwrap()[0].tag, "v7.0.0");
}

#[test]
fn an_old_cache_still_answers_when_offline_but_a_requested_check_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("update-check.json");
    write_cache(&path, 1_000);

    let quiet = check(Some(&path), false, &nowhere());
    assert_eq!(
        quiet.releases.unwrap()[0].tag,
        "v7.0.0",
        "stale beats nothing"
    );

    let asked = check(Some(&path), true, &nowhere());
    assert!(
        asked.releases.is_err(),
        "somebody asked: say it did not work"
    );
    assert!(asked.checked_at.is_none());

    let nothing = check(None, false, &nowhere());
    assert!(nothing.releases.is_err());
}

// ------------------------------------------------------------------ the app

mod app {
    use super::*;
    use crate::app::{App, FlashKind};
    use crate::git::testutil::TestRepo;

    /// Releases that are newer (`newer`) or older than any build of this repository.
    fn releases(newer: bool) -> Vec<Release> {
        let (tag, at) = if newer {
            ("v99.0.0", "2090-01-01T00:00:00Z")
        } else {
            ("v0.0.1", "2000-01-01T00:00:00Z")
        };
        releases_from_entries(&[entry(tag, false, at)])
    }

    fn found(list: Vec<Release>) -> CheckResult {
        CheckResult {
            releases: Ok(list),
            checked_at: Some(state::now()),
        }
    }

    fn failed() -> CheckResult {
        CheckResult {
            releases: Err("offline".to_string()),
            checked_at: None,
        }
    }

    fn flash(app: &App) -> Option<(FlashKind, String)> {
        app.flash.as_ref().map(|f| (f.kind, f.text.clone()))
    }

    #[test]
    fn a_newer_release_is_announced_once() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.update.source = InstallSource::Standalone;

        app.on_update_check(found(releases(true)), false);
        let (kind, text) = flash(&app).expect("announced");
        assert_eq!(kind, FlashKind::Info);
        assert!(text.contains("99.0.0 is available"), "{text}");
        assert!(text.contains("cGit --update"), "{text}");
        assert_eq!(app.update.available.as_ref().unwrap().tag, "v99.0.0");

        // the next start-up check finds the same: no second announcement, the header says it
        app.flash = None;
        app.on_update_check(found(releases(true)), false);
        assert!(app.flash.is_none());
        assert!(app.update.available.is_some());

        // asking in Settings always answers
        app.on_update_check(found(releases(true)), true);
        assert!(flash(&app).unwrap().1.contains("99.0.0 is available"));
    }

    #[test]
    fn the_message_names_the_tool_that_owns_the_install() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.update.source = InstallSource::Cargo;
        app.on_update_check(found(releases(true)), false);
        assert!(flash(&app).unwrap().1.contains("cargo binstall cGit"));
    }

    #[test]
    fn being_up_to_date_is_only_said_when_asked() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.on_update_check(found(releases(false)), false);
        assert!(app.flash.is_none());
        assert!(app.update.available.is_none());

        app.on_update_check(found(releases(false)), true);
        let (kind, text) = flash(&app).unwrap();
        assert_eq!(kind, FlashKind::Ok);
        assert!(text.contains("up to date"), "{text}");
    }

    #[test]
    fn a_failed_check_is_silent_unless_somebody_asked() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.update.checking = true;
        app.on_update_check(failed(), false);
        assert!(app.flash.is_none(), "offline is normal");
        assert!(!app.update.checking);
        assert_eq!(app.update.error.as_deref(), Some("offline"));

        app.on_update_check(failed(), true);
        let (kind, text) = flash(&app).unwrap();
        assert_eq!(kind, FlashKind::Error);
        assert!(text.contains("offline"), "{text}");

        // a good answer clears the error again
        app.on_update_check(found(releases(false)), false);
        assert!(app.update.error.is_none());
    }

    #[test]
    fn a_failure_keeps_what_was_known_before() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.on_update_check(found(releases(true)), false);
        app.on_update_check(failed(), false);
        assert!(app.update.available.is_some());
    }

    #[test]
    fn the_channel_decides_what_counts() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        let list = releases_from_entries(&[
            entry("v0.0.1", false, "2000-01-01T00:00:00Z"),
            entry("v99.0.0-pre.5", true, "2090-01-01T00:00:00Z"),
        ]);
        app.on_update_check(found(list), false);
        assert!(
            app.update.available.is_none(),
            "stable: only a pre-release is newer"
        );

        let mut s = app.settings.clone();
        s.update_channel = Channel::Prerelease;
        app.update_settings(s);
        assert_eq!(app.update.available.as_ref().unwrap().tag, "v99.0.0-pre.5");

        let mut s = app.settings.clone();
        s.update_channel = Channel::Stable;
        app.update_settings(s);
        assert!(app.update.available.is_none());
    }

    #[test]
    fn nothing_starts_in_tests_and_a_check_never_runs_twice_at_once() {
        let r = TestRepo::new();
        let mut app = App::new(r.git.clone());
        app.check_updates(true);
        app.check_updates(false);
        assert!(!app.update.checking, "workers are off in tests: no network");
    }
}
