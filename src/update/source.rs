//! How this copy of cGit got onto the machine, which decides who may update it.

use super::Release;

/// A copy that was unpacked from a release archive may replace itself. One that belongs to a
/// package manager must be updated with it: replacing the file behind the manager's back leaves
/// it with a wrong idea of what is installed (and the file may not even be writable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallSource {
    /// Downloaded from a GitHub release (or built and copied somewhere): cGit updates itself.
    Standalone,
    /// `cargo install` / `cargo binstall`.
    Cargo,
    /// Another tool owns the file; the text is its name ("Homebrew", "npm", ...).
    Managed(String),
}

impl InstallSource {
    /// From `CGIT_INSTALL_SOURCE` (so a wrapper or a package can say it outright), else from
    /// where the executable lives.
    pub fn detect() -> InstallSource {
        if let Ok(v) = std::env::var("CGIT_INSTALL_SOURCE")
            && let Some(s) = InstallSource::from_name(&v)
        {
            return s;
        }
        let Ok(exe) = std::env::current_exe() else {
            return InstallSource::Standalone;
        };
        let cargo_home = std::env::var("CARGO_HOME").ok();
        InstallSource::from_path(&exe.to_string_lossy(), cargo_home.as_deref())
    }

    /// `standalone`, `cargo`, or the name of whatever manages the install.
    pub fn from_name(name: &str) -> Option<InstallSource> {
        let name = name.trim();
        match name.to_ascii_lowercase().as_str() {
            "" => None,
            "standalone" => Some(InstallSource::Standalone),
            "cargo" => Some(InstallSource::Cargo),
            _ => Some(InstallSource::Managed(name.to_string())),
        }
    }

    /// Recognise the well-known homes of package managers in the path of the executable.
    pub fn from_path(path: &str, cargo_home: Option<&str>) -> InstallSource {
        let p = path.replace('\\', "/").to_lowercase();
        let managed = |name: &str| InstallSource::Managed(name.to_string());
        if let Some(home) = cargo_home {
            let home = home.replace('\\', "/").to_lowercase();
            if !home.is_empty() && p.starts_with(&format!("{}/bin/", home.trim_end_matches('/'))) {
                return InstallSource::Cargo;
            }
        }
        let has = |part: &str| p.contains(part);
        if has("/.cargo/bin/") {
            InstallSource::Cargo
        } else if has("/node_modules/") {
            managed("npm")
        } else if has("/cellar/") || has("/homebrew/") || has("/linuxbrew/") {
            managed("Homebrew")
        } else if has("/scoop/") {
            managed("Scoop")
        } else if has("/winget/") || has("/windowsapps/") {
            managed("WinGet")
        } else if has("/chocolatey/") {
            managed("Chocolatey")
        } else if has("/nix/store/") {
            managed("Nix")
        } else if p.starts_with("/snap/") {
            managed("snap")
        } else if p.starts_with("/usr/bin/") || p.starts_with("/bin/") {
            managed("your system package manager")
        } else {
            InstallSource::Standalone
        }
    }

    /// May `cGit --update` replace this copy?
    pub fn can_self_update(&self) -> bool {
        matches!(self, InstallSource::Standalone)
    }

    /// For the Settings tab.
    pub fn describe(&self) -> String {
        match self {
            InstallSource::Standalone => "downloaded release".to_string(),
            InstallSource::Cargo => "cargo".to_string(),
            InstallSource::Managed(name) => name.clone(),
        }
    }

    /// The way to get a newer version, as the end of a sentence.
    pub fn advice(&self) -> String {
        match self {
            InstallSource::Standalone => "run `cGit --update`".to_string(),
            InstallSource::Cargo => {
                "run `cargo binstall cGit` (or `cargo install cGit`)".to_string()
            }
            InstallSource::Managed(name) => format!("update it with {name}"),
        }
    }

    /// The way to get `release`. Cargo never picks a pre-release by itself (`cargo install cGit`
    /// installs the last full release), so for one the version has to be named. The same goes
    /// for `cGit --update`, which looks at the saved channel: where none can be saved (older
    /// Windows builds had no settings file) a plain `--update` is a stable one and would say
    /// "up to date", so a pre-release is asked for by name.
    pub fn advice_for(&self, release: &Release) -> String {
        match self {
            InstallSource::Standalone if release.prerelease => {
                "run `cGit --update --channel pre-release`".to_string()
            }
            InstallSource::Cargo if release.prerelease => format!(
                "run `cargo binstall cGit@{v}` (or `cargo install cGit --version {v}`)",
                v = release.version
            ),
            other => other.advice(),
        }
    }
}
