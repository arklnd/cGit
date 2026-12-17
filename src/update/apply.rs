//! Downloading a release and putting it in place of the running executable.

use std::io::{Cursor, ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::net::{self, NetError};
use super::{Endpoints, RELEASES_PAGE, Release};

const MAX_ARCHIVE: u64 = 200 * 1024 * 1024;
const MAX_BINARY: u64 = 200 * 1024 * 1024;

pub fn is_windows(target: &str) -> bool {
    target.contains("windows")
}

/// The name of the executable inside the archive.
pub fn exe_name(target: &str) -> &'static str {
    if is_windows(target) {
        "cGit.exe"
    } else {
        "cGit"
    }
}

/// `cGit-v0.0.5-x86_64-unknown-linux-gnu.tar.gz`: the name the release workflow gives the
/// archive of a target (a `.zip` on Windows).
pub fn archive_name(tag: &str, target: &str) -> String {
    let ext = if is_windows(target) { "zip" } else { "tar.gz" };
    format!("cGit-{tag}-{target}.{ext}")
}

/// The `(file name, sha-256 as lower-case hex)` pairs of a `sha256sum` listing.
pub fn parse_checksums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (hash, rest) = line.trim().split_once(char::is_whitespace)?;
            let name = rest.trim_start().trim_start_matches('*');
            let valid = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit());
            (valid && !name.is_empty()).then(|| (name.to_string(), hash.to_ascii_lowercase()))
        })
        .collect()
}

pub fn expected_checksum(text: &str, file: &str) -> Option<String> {
    parse_checksums(text)
        .into_iter()
        .find(|(name, _)| name == file)
        .map(|(_, hash)| hash)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn read_capped(from: impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    from.take(MAX_BINARY + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("cannot unpack the archive: {e}"))?;
    if out.len() as u64 > MAX_BINARY {
        return Err("the executable in the archive is unreasonably large".to_string());
    }
    Ok(out)
}

/// Take the executable out of the archive, in memory (nothing from the archive is written
/// anywhere by its own name).
pub fn extract(archive: &[u8], target: &str) -> Result<Vec<u8>, String> {
    let wanted = exe_name(target);
    let missing = || format!("the archive does not contain {wanted}");
    if is_windows(target) {
        let mut zip = zip::ZipArchive::new(Cursor::new(archive))
            .map_err(|e| format!("cannot read the archive: {e}"))?;
        for i in 0..zip.len() {
            let file = zip
                .by_index(i)
                .map_err(|e| format!("cannot read the archive: {e}"))?;
            let is_it = file.is_file()
                && file
                    .name()
                    .map(|name| file_name(&name) == wanted)
                    .unwrap_or(false);
            if is_it {
                return read_capped(file);
            }
        }
        Err(missing())
    } else {
        let gz = flate2::read::GzDecoder::new(Cursor::new(archive));
        let mut tar = tar::Archive::new(gz);
        let entries = tar
            .entries()
            .map_err(|e| format!("cannot read the archive: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read the archive: {e}"))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let is_it = entry
                .path()
                .ok()
                .and_then(|p| p.file_name().map(|n| n == wanted))
                .unwrap_or(false);
            if is_it {
                return read_capped(entry);
            }
        }
        Err(missing())
    }
}

fn write_error(dir: &Path, e: std::io::Error) -> String {
    if e.kind() == ErrorKind::PermissionDenied {
        format!(
            "cannot write to {} (permission denied). Run the update as a user who may, or \
             download the release by hand from {RELEASES_PAGE}",
            dir.display()
        )
    } else {
        format!("cannot write to {}: {e}", dir.display())
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Start the new executable with `--version` and require it to name the expected version, so a
/// corrupt download, a build for another platform or a missing system library is found out
/// before anything is replaced.
fn verify_runs(path: &Path, version: &str) -> Result<(), String> {
    let mut tries = 0;
    let mut child = loop {
        match Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => break child,
            // a file that was just written can still count as open for writing for a moment
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("the downloaded cGit does not start: {e}")),
        }
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the downloaded cGit did not answer `--version`".to_string());
            }
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("the downloaded cGit does not start: {e}"))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && said == format!("cGit {version}") {
        Ok(())
    } else {
        Err(format!(
            "the downloaded cGit reports '{said}' instead of 'cGit {version}'"
        ))
    }
}

/// Put `new` where `exe` is. On Unix a rename replaces the file atomically (a running copy keeps
/// its old inode); Windows cannot overwrite a running executable, so `self_replace` moves it
/// aside and removes it once it has exited.
#[cfg(unix)]
fn swap(new: &Path, exe: &Path) -> Result<(), String> {
    std::fs::rename(new, exe).map_err(|e| format!("cannot replace {}: {e}", exe.display()))
}

#[cfg(windows)]
fn swap(new: &Path, _exe: &Path) -> Result<(), String> {
    self_replace::self_replace(new).map_err(|e| format!("cannot replace the executable: {e}"))
}

/// Check that new files can be created next to `exe`, before spending time on a download.
pub fn ensure_writable(exe: &Path) -> Result<(), String> {
    let dir = exe.parent().ok_or("the executable has no folder")?;
    let probe = dir.join(format!(".cGit-update-probe-{}", std::process::id()));
    std::fs::write(&probe, b"").map_err(|e| write_error(dir, e))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// Replace `exe` with `bytes`, provided they are a cGit of `version`.
pub fn install(bytes: &[u8], exe: &Path, version: &str) -> Result<(), String> {
    let dir = exe.parent().ok_or("the executable has no folder")?;
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    // in the same folder, so the final step never crosses a file system
    let tmp = dir.join(format!(".cGit-update-{}{suffix}", std::process::id()));
    let result = (|| {
        std::fs::write(&tmp, bytes).map_err(|e| write_error(dir, e))?;
        make_executable(&tmp).map_err(|e| format!("cannot make the new cGit executable: {e}"))?;
        verify_runs(&tmp, version)?;
        swap(&tmp, exe)
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Download `release` for `target` and install it over `exe`. `say` is told what is happening.
pub fn update_to(
    release: &Release,
    ep: &Endpoints,
    target: &str,
    exe: &Path,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    ensure_writable(exe)?;
    let name = archive_name(&release.tag, target);

    say("Checking the release…");
    let sums =
        net::get_text(&ep.asset_url(&release.tag, "SHA256SUMS.txt")).map_err(|e| match e {
            NetError::NotFound => format!(
                "release {} has no SHA256SUMS.txt, see {}",
                release.tag,
                release.url()
            ),
            other => format!("cannot download SHA256SUMS.txt: {other}"),
        })?;
    let want = expected_checksum(&sums, &name).ok_or_else(|| {
        format!(
            "release {} has no build for {target}: download one from {} or install with cargo",
            release.tag,
            release.url()
        )
    })?;

    say(&format!("Downloading {name}…"));
    let archive =
        net::get_bytes(&ep.asset_url(&release.tag, &name), MAX_ARCHIVE).map_err(|e| match e {
            NetError::NotFound => format!("{name} is not part of release {}", release.tag),
            other => format!("cannot download {name}: {other}"),
        })?;

    say("Verifying the checksum…");
    let got = sha256_hex(&archive);
    if got != want {
        return Err(format!(
            "the download is corrupt: SHA-256 is {got}, expected {want}"
        ));
    }

    say("Installing…");
    let bin = extract(&archive, target)?;
    install(&bin, exe, &release.version.to_string())
}
