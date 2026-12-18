use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::apply::*;
use super::cli::{self, Context};
use super::*;

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        builder.append_data(&mut header, name, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A stand-in for a cGit executable: it only knows how to say its version.
#[cfg(unix)]
fn fake_cgit(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho 'cGit {version}'\n").into_bytes()
}

#[test]
fn archives_are_named_the_way_the_release_workflow_names_them() {
    assert_eq!(
        archive_name("v0.0.5", LINUX),
        "cGit-v0.0.5-x86_64-unknown-linux-gnu.tar.gz"
    );
    assert_eq!(
        archive_name("v0.0.5-pre.12", WINDOWS),
        "cGit-v0.0.5-pre.12-x86_64-pc-windows-msvc.zip"
    );
    assert_eq!(exe_name(LINUX), "cGit");
    assert_eq!(exe_name(WINDOWS), "cGit.exe");
}

#[test]
fn checksums_are_read_from_a_sha256sum_listing() {
    let a = "a".repeat(64);
    let b = "B".repeat(64);
    let text = format!(
        "{a}  cGit-v1-x86_64-unknown-linux-gnu.tar.gz\n{b} *cGit-v1-x86_64-pc-windows-msvc.zip\n\nnot a checksum line\n{}  too-short\n",
        "c".repeat(10)
    );
    assert_eq!(parse_checksums(&text).len(), 2);
    assert_eq!(
        expected_checksum(&text, "cGit-v1-x86_64-unknown-linux-gnu.tar.gz"),
        Some(a)
    );
    assert_eq!(
        expected_checksum(&text, "cGit-v1-x86_64-pc-windows-msvc.zip"),
        Some("b".repeat(64)),
        "binary-mode marker dropped, hex lower-cased"
    );
    assert_eq!(expected_checksum(&text, "other.zip"), None);
}

#[test]
fn sha256_matches_the_reference_value() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn the_executable_is_found_in_a_tar_archive() {
    let archive = tar_gz(&[
        ("cGit-v1-x/README.md", b"readme"),
        ("cGit-v1-x/cGit", b"the program"),
    ]);
    assert_eq!(extract(&archive, LINUX).unwrap(), b"the program");

    let without = tar_gz(&[("cGit-v1-x/README.md", b"readme")]);
    assert!(
        extract(&without, LINUX)
            .unwrap_err()
            .contains("does not contain cGit")
    );
    assert!(extract(b"not an archive", LINUX).is_err());
}

#[test]
fn the_executable_is_found_in_a_zip_whatever_the_separator() {
    for name in ["cGit-v1-x/cGit.exe", r"cGit-v1-x\cGit.exe", "cGit.exe"] {
        let archive = zip_of(&[("cGit-v1-x/README.md", b"readme"), (name, b"the program")]);
        assert_eq!(
            extract(&archive, WINDOWS).unwrap(),
            b"the program",
            "{name}"
        );
    }
    let without = zip_of(&[("cGit-v1-x/README.md", b"readme")]);
    assert!(extract(&without, WINDOWS).is_err());
    assert!(extract(b"not an archive", WINDOWS).is_err());
}

#[cfg(unix)]
mod install {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_the_file_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("cGit");
        std::fs::write(&exe, "old").unwrap();

        install(&fake_cgit("9.9.9"), &exe, "9.9.9").unwrap();

        assert_eq!(std::fs::read(&exe).unwrap(), fake_cgit("9.9.9"));
        assert_eq!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o111,
            0o111,
            "executable"
        );
        assert_eq!(files_in(dir.path()), ["cGit"], "no temporary file is left");
    }

    #[test]
    fn a_cgit_of_another_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("cGit");
        std::fs::write(&exe, "old").unwrap();

        let e = install(&fake_cgit("1.0.0"), &exe, "9.9.9").unwrap_err();
        assert!(e.contains("reports 'cGit 1.0.0'"), "{e}");
        assert_eq!(
            std::fs::read(&exe).unwrap(),
            b"old",
            "the old one is untouched"
        );
        assert_eq!(files_in(dir.path()), ["cGit"]);
    }

    #[test]
    fn something_that_does_not_run_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("cGit");
        std::fs::write(&exe, "old").unwrap();

        let e = install(b"\x00 not a program", &exe, "9.9.9").unwrap_err();
        assert!(e.contains("does not start"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        assert_eq!(files_in(dir.path()), ["cGit"]);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_found_out_early() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("cGit");
        std::fs::write(&exe, "old").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = ensure_writable(&exe);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // root may write anywhere
        if let Err(e) = result {
            assert!(e.contains("permission denied"), "{e}");
        }
    }
}

// ---------------------------------------------------------- against a local server

struct Server {
    addr: String,
    /// The paths that were asked for, in order.
    hits: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

fn serve(routes: Vec<(String, Vec<u8>)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 2048];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
            seen.lock().unwrap().push(path.clone());
            let body = routes.iter().find(|(p, _)| *p == path).map(|(_, b)| b);
            let head = match body {
                Some(b) => format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    b.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string(),
            };
            let _ = stream.write_all(head.as_bytes());
            if let Some(b) = body {
                let _ = stream.write_all(b);
            }
        }
    });
    Server { addr, hits }
}

const RELEASES: &str = r#"[
    {"tag_name":"v9.9.9","prerelease":false,"draft":false,"published_at":"2026-12-17T00:00:00Z"},
    {"tag_name":"v10.0.0-pre.20","prerelease":true,"draft":false,"published_at":"2026-12-18T00:00:00Z"}
]"#;

/// A server with the releases list and the files of release v9.9.9 for Linux. `inside` is what
/// the archive's executable says it is; `sum` overrides the checksum that is published.
#[cfg_attr(not(unix), allow(dead_code))]
fn release_server(inside: &str, sum: Option<&str>) -> Server {
    let name = archive_name("v9.9.9", LINUX);
    #[cfg(unix)]
    let program = fake_cgit(inside);
    #[cfg(not(unix))]
    let program = inside.as_bytes().to_vec();
    let archive = tar_gz(&[
        ("cGit-v9.9.9-x86_64-unknown-linux-gnu/cGit", &program),
        ("cGit-v9.9.9-x86_64-unknown-linux-gnu/README.md", b"readme"),
    ]);
    let hash = sum
        .map(str::to_string)
        .unwrap_or_else(|| sha256_hex(&archive));
    let sums = format!("{hash}  {name}\n{}  unrelated.zip\n", "0".repeat(64));
    serve(vec![
        ("/releases".to_string(), RELEASES.as_bytes().to_vec()),
        (format!("/dl/v9.9.9/{name}"), archive),
        ("/dl/v9.9.9/SHA256SUMS.txt".to_string(), sums.into_bytes()),
    ])
}

fn context(server: &Server, exe: &Path, current: &str, source: InstallSource) -> Context {
    Context {
        ep: Endpoints {
            releases: format!("http://{}/releases", server.addr),
            download: format!("http://{}/dl", server.addr),
        },
        source,
        exe: exe.to_path_buf(),
        target: LINUX.to_string(),
        cache: None,
        current: Version::parse(current).unwrap(),
    }
}

/// Run the command; returns the exit status and what it printed.
fn run(apply: bool, channel: Channel, ctx: &Context) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cli::run_with(apply, channel, ctx, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn old_exe(dir: &tempfile::TempDir) -> PathBuf {
    let exe = dir.path().join("cGit");
    std::fs::write(&exe, "old").unwrap();
    exe
}

#[cfg(unix)]
#[test]
fn updates_the_executable_from_a_release() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);

    let (code, out, err) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("Downloading cGit-v9.9.9-x86_64-unknown-linux-gnu.tar.gz"),
        "{out}"
    );
    assert!(out.contains("Updated cGit 0.0.5 to 9.9.9"), "{out}");
    assert_eq!(std::fs::read(&exe).unwrap(), fake_cgit("9.9.9"));
    let said = std::process::Command::new(&exe)
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&said.stdout).trim(), "cGit 9.9.9");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "no temporary file is left"
    );
    assert_eq!(
        server.hits(),
        [
            "/releases",
            "/dl/v9.9.9/SHA256SUMS.txt",
            "/dl/v9.9.9/cGit-v9.9.9-x86_64-unknown-linux-gnu.tar.gz"
        ]
    );
}

#[test]
fn checking_only_says_what_is_there_and_changes_nothing() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);

    let (code, out, _) = run(false, Channel::Stable, &ctx);

    assert_eq!(code, 0);
    assert!(
        out.contains("cGit 9.9.9 is available (this is 0.0.5)"),
        "{out}"
    );
    assert!(out.contains("cGit --update"), "{out}");
    assert!(out.contains("/releases/tag/v9.9.9"), "{out}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    assert_eq!(server.hits(), ["/releases"], "nothing was downloaded");
}

#[test]
fn the_channel_decides_which_release_is_offered() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);
    let (_, out, _) = run(false, Channel::Prerelease, &ctx);
    assert!(out.contains("cGit 10.0.0-pre.20 is available"), "{out}");
}

#[test]
fn up_to_date_on_stable_still_points_to_a_newer_pre_release() {
    // 9.9.9 is the newest full release and 10.0.0-pre.20 is out: with no channel saved (or
    // none that can be saved) the answer used to be a bare "up to date"
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "9.9.9", InstallSource::Standalone);

    let (code, out, _) = run(false, Channel::Stable, &ctx);

    assert_eq!(code, 0);
    assert!(
        out.contains("cGit 9.9.9 is up to date (stable channel)"),
        "{out}"
    );
    assert!(
        out.contains("pre-release channel has cGit 10.0.0-pre.20")
            && out.contains("cGit --update --channel pre-release"),
        "{out}"
    );
    // asking for that channel then does offer it
    let (_, out, _) = run(false, Channel::Prerelease, &ctx);
    assert!(out.contains("cGit 10.0.0-pre.20 is available"), "{out}");
    assert!(
        out.contains("cGit --update --channel pre-release"),
        "what is printed can be run as it stands: {out}"
    );
    assert!(
        !run(false, Channel::Prerelease, &ctx)
            .1
            .contains("up to date"),
        "no contradiction"
    );

    // a package manager cannot take a pre-release from here: no hint for it
    let ctx = context(
        &server,
        &exe,
        "9.9.9",
        InstallSource::Managed("Scoop".into()),
    );
    let (_, out, _) = run(false, Channel::Stable, &ctx);
    assert!(!out.contains("pre-release channel has"), "{out}");
}

#[test]
fn being_up_to_date_downloads_nothing() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "9.9.9", InstallSource::Standalone);

    let (code, out, _) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 0);
    assert!(
        out.contains("cGit 9.9.9 is up to date (stable channel)"),
        "{out}"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    assert_eq!(server.hits(), ["/releases"]);
}

#[test]
fn a_copy_that_belongs_to_a_package_manager_is_left_alone() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    for source in [
        InstallSource::Cargo,
        InstallSource::Managed("Homebrew".into()),
    ] {
        let ctx = context(&server, &exe, "0.0.5", source.clone());
        let (code, out, err) = run(true, Channel::Stable, &ctx);
        assert_eq!(code, 1, "{out}");
        assert!(err.contains("cGit 9.9.9 is available"), "{err}");
        assert!(err.contains(&source.advice()), "{err}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    }
    assert!(
        server.hits().iter().all(|h| h == "/releases"),
        "nothing was downloaded"
    );
}

#[cfg(unix)]
#[test]
fn a_download_that_does_not_match_its_checksum_is_refused() {
    let server = release_server("9.9.9", Some(&"0".repeat(64)));
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);

    let (code, _, err) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 1);
    assert!(err.contains("the download is corrupt"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

#[cfg(unix)]
#[test]
fn an_archive_holding_another_version_is_refused() {
    let server = release_server("1.0.0", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);

    let (code, _, err) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 1);
    assert!(
        err.contains("reports 'cGit 1.0.0' instead of 'cGit 9.9.9'"),
        "{err}"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

#[test]
fn a_release_without_a_build_for_this_platform_says_so() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let mut ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);
    ctx.target = "aarch64-apple-darwin".to_string();

    let (code, _, err) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 1);
    assert!(
        err.contains("has no build for aarch64-apple-darwin"),
        "{err}"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

#[test]
fn a_release_that_lacks_its_checksums_is_refused() {
    let server = serve(vec![(
        "/releases".to_string(),
        RELEASES.as_bytes().to_vec(),
    )]);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);

    let (code, _, err) = run(true, Channel::Stable, &ctx);

    assert_eq!(code, 1);
    assert!(err.contains("has no SHA256SUMS.txt"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

#[test]
fn no_connection_is_a_clear_failure() {
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let ctx = Context {
        ep: Endpoints {
            releases: "http://127.0.0.1:1/releases".to_string(),
            download: "http://127.0.0.1:1/dl".to_string(),
        },
        source: InstallSource::Standalone,
        exe: exe.clone(),
        target: LINUX.to_string(),
        cache: None,
        current: Version::parse("0.0.5").unwrap(),
    };
    let (code, out, err) = run(true, Channel::Stable, &ctx);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("could not check for updates"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}

#[test]
fn a_requested_check_fills_the_cache_for_the_next_start() {
    let server = release_server("9.9.9", None);
    let dir = tempfile::tempdir().unwrap();
    let exe = old_exe(&dir);
    let mut ctx = context(&server, &exe, "0.0.5", InstallSource::Standalone);
    let cache = dir.path().join("update-check.json");
    ctx.cache = Some(cache.clone());

    run(false, Channel::Stable, &ctx);

    let saved = state::load(&cache).expect("cache written");
    assert_eq!(saved.releases.len(), 2);
    // so the background check at the next start needs no network
    let again = check(Some(&cache), false, &nowhere_endpoints());
    assert!(again.releases.is_ok());
}

mod in_the_app {
    use std::time::Duration;

    use super::*;
    use crate::app::App;
    use crate::git::testutil::TestRepo;
    use crate::jobs::JobResult;

    fn old_entry(tag: &str, prerelease: bool, published: &str) -> Entry {
        Entry {
            tag_name: tag.to_string(),
            prerelease,
            draft: false,
            published_at: Some(published.to_string()),
        }
    }

    /// Wait for the check that was started in the background and hand its answer to the app.
    fn finish_check(app: &mut App) {
        match app.jobs.rx.recv_timeout(Duration::from_secs(10)) {
            Ok(JobResult::Update { manual, result }) => app.on_update_check(result, manual),
            _ => panic!("no answer to the check"),
        }
    }

    fn app_with(server: &Server, dir: &tempfile::TempDir, repo: &TestRepo) -> App {
        let mut app = App::new(repo.git.clone());
        app.jobs.enabled = true;
        app.update.background_forbidden = false;
        app.settings_path = Some(dir.path().join("settings.conf"));
        app.update.endpoints = Endpoints {
            releases: format!("http://{}/releases", server.addr),
            download: format!("http://{}/dl", server.addr),
        };
        app
    }

    #[test]
    fn choosing_pre_release_looks_at_github_again_instead_of_the_list_kept_this_morning() {
        let server = release_server("9.9.9", None);
        let dir = tempfile::tempdir().unwrap();
        let repo = TestRepo::new();
        let mut app = app_with(&server, &dir, &repo);

        // the list from an earlier start, still "fresh" (less than a day old), made before the
        // newest pre-release was published
        let cache = cache_path(app.settings_path.as_deref()).unwrap();
        state::save(
            &cache,
            &state::Cache {
                checked_at: state::now(),
                releases: vec![old_entry("v0.0.1", false, "2000-01-01T00:00:00Z")],
            },
        );
        app.start_update_check_for_test();
        finish_check(&mut app);
        assert!(app.update.available.is_none());
        assert!(
            server.hits().is_empty(),
            "the kept list was enough at start"
        );

        let mut s = app.settings.clone();
        s.update_channel = Channel::Prerelease;
        app.update_settings(s);
        finish_check(&mut app);

        assert_eq!(server.hits(), ["/releases"], "GitHub was asked");
        assert_eq!(
            app.update.available.as_ref().map(|r| r.tag.as_str()),
            Some("v10.0.0-pre.20")
        );
        // and what it said is kept for the next start
        assert!(state::load(&cache).unwrap().releases.len() >= 2);
    }

    #[test]
    fn it_stays_quiet_when_the_automatic_check_is_off() {
        let server = release_server("9.9.9", None);
        let dir = tempfile::tempdir().unwrap();
        let repo = TestRepo::new();
        let mut app = app_with(&server, &dir, &repo);
        let mut s = app.settings.clone();
        s.update_check = false;
        app.update_settings(s);

        let mut s = app.settings.clone();
        s.update_channel = Channel::Prerelease;
        app.update_settings(s);

        assert!(!app.update.checking, "the setting is honoured");
        assert!(server.hits().is_empty());

        // the same when the environment forbids it (CGIT_NO_UPDATE_CHECK, CI)
        let mut app = app_with(&server, &dir, &repo);
        app.update.background_forbidden = true;
        let mut s = app.settings.clone();
        s.update_channel = Channel::Prerelease;
        app.update_settings(s);
        assert!(!app.update.checking);
        assert!(server.hits().is_empty());
    }
}

fn nowhere_endpoints() -> Endpoints {
    Endpoints {
        releases: "http://127.0.0.1:1/releases".to_string(),
        download: "http://127.0.0.1:1/dl".to_string(),
    }
}
