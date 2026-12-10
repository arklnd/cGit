//! Git configuration: identity (`user.name` / `user.email`) and remotes.

use super::Git;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigScope {
    Local,
    Global,
}

impl ConfigScope {
    pub fn flag(self) -> &'static str {
        match self {
            ConfigScope::Local => "--local",
            ConfigScope::Global => "--global",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ConfigScope::Local => "this repository",
            ConfigScope::Global => "global",
        }
    }
}

/// The identity values stored in each scope and the one git will really use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub local_name: Option<String>,
    pub global_name: Option<String>,
    pub local_email: Option<String>,
    pub global_email: Option<String>,
    /// `(scope, value)` as reported by `git config --show-scope`.
    pub effective_name: Option<(String, String)>,
    pub effective_email: Option<(String, String)>,
}

impl Identity {
    pub fn value(&self, key: &str, scope: ConfigScope) -> Option<&str> {
        match (key, scope) {
            ("user.name", ConfigScope::Local) => self.local_name.as_deref(),
            ("user.name", ConfigScope::Global) => self.global_name.as_deref(),
            ("user.email", ConfigScope::Local) => self.local_email.as_deref(),
            ("user.email", ConfigScope::Global) => self.global_email.as_deref(),
            _ => None,
        }
    }

    pub fn effective(&self, key: &str) -> Option<&(String, String)> {
        match key {
            "user.name" => self.effective_name.as_ref(),
            _ => self.effective_email.as_ref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

impl Git {
    pub fn config_get(&self, scope: ConfigScope, key: &str) -> Option<String> {
        let out = self
            .exec(["config", scope.flag(), "--get", key], None, false)
            .ok()?;
        let v = out.stdout.trim().to_string();
        (out.success && !v.is_empty()).then_some(v)
    }

    pub fn config_effective(&self, key: &str) -> Option<(String, String)> {
        let out = self
            .exec(["config", "--show-scope", "--get", key], None, false)
            .ok()?;
        if !out.success {
            return None;
        }
        let line = out.stdout.lines().next()?;
        let (scope, value) = line.split_once('\t')?;
        (!value.trim().is_empty()).then(|| (scope.to_string(), value.trim().to_string()))
    }

    pub fn identity(&self) -> Identity {
        Identity {
            local_name: self.config_get(ConfigScope::Local, "user.name"),
            global_name: self.config_get(ConfigScope::Global, "user.name"),
            local_email: self.config_get(ConfigScope::Local, "user.email"),
            global_email: self.config_get(ConfigScope::Global, "user.email"),
            effective_name: self.config_effective("user.name"),
            effective_email: self.config_effective("user.email"),
        }
    }

    /// Remotes with their fetch and push URLs.
    pub fn remote_details(&self) -> Vec<Remote> {
        let Ok(raw) = self.run(["remote", "-v"]) else {
            return Vec::new();
        };
        let mut remotes: Vec<Remote> = Vec::new();
        for line in raw.lines() {
            let Some((name, rest)) = line.split_once('\t') else {
                continue;
            };
            let (url, kind) = match rest.rsplit_once(' ') {
                Some((u, k)) => (u.trim().to_string(), k),
                None => continue,
            };
            let idx = match remotes.iter().position(|r| r.name == name) {
                Some(i) => i,
                None => {
                    remotes.push(Remote {
                        name: name.to_string(),
                        fetch_url: String::new(),
                        push_url: String::new(),
                    });
                    remotes.len() - 1
                }
            };
            match kind {
                "(fetch)" => remotes[idx].fetch_url = url,
                "(push)" => remotes[idx].push_url = url,
                _ => {}
            }
        }
        remotes
    }

    /// Where `git config --global` writes (for display).
    pub fn global_config_path(&self) -> std::path::PathBuf {
        use std::path::PathBuf;
        if let Some(p) = &self.config_global {
            return p.clone();
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let legacy = home.join(".gitconfig");
        if legacy.exists() {
            return legacy;
        }
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("git")
            .join("config");
        if xdg.exists() { xdg } else { legacy }
    }

    /// Remove a key from one scope. Succeeds when the key was not set.
    #[cfg(test)]
    pub fn config_unset(&self, scope: ConfigScope, key: &str) -> anyhow::Result<()> {
        let out = self.exec(["config", scope.flag(), "--unset", key], None, false)?;
        // exit code 5 = the key did not exist, which is the state we want anyway
        if out.success || out.message().is_empty() {
            Ok(())
        } else {
            anyhow::bail!("{}", out.message())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    #[test]
    fn reads_and_reports_identity_scopes() {
        let r = TestRepo::new();
        let id = r.git.identity();
        // `TestRepo` configures a local identity and the isolated global config is empty
        assert_eq!(id.local_name.as_deref(), Some("Test"));
        assert_eq!(id.global_name, None);
        assert_eq!(id.effective_name, Some(("local".into(), "Test".into())));

        r.git
            .run(["config", "--global", "user.name", "Global Name"])
            .unwrap();
        r.git.config_unset(ConfigScope::Local, "user.name").unwrap();
        let id = r.git.identity();
        assert_eq!(id.local_name, None);
        assert_eq!(id.global_name.as_deref(), Some("Global Name"));
        assert_eq!(
            id.effective_name,
            Some(("global".into(), "Global Name".into()))
        );
        assert_eq!(
            id.value("user.name", ConfigScope::Global),
            Some("Global Name")
        );
    }

    #[test]
    fn unsetting_a_missing_key_is_fine() {
        let r = TestRepo::new();
        r.git
            .config_unset(ConfigScope::Global, "user.email")
            .unwrap();
        r.git
            .config_unset(ConfigScope::Local, "does.not.exist")
            .unwrap();
    }

    #[test]
    fn lists_remotes_with_push_urls() {
        let r = TestRepo::new();
        assert!(r.git.remote_details().is_empty());
        r.sh(&["remote", "add", "origin", "https://example.com/a.git"]);
        r.sh(&["remote", "add", "upstream", "git@example.com:b/c.git"]);
        r.sh(&[
            "remote",
            "set-url",
            "--push",
            "upstream",
            "git@example.com:me/c.git",
        ]);
        let remotes = r.git.remote_details();
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].fetch_url, "https://example.com/a.git");
        assert_eq!(remotes[0].push_url, "https://example.com/a.git");
        assert_eq!(remotes[1].fetch_url, "git@example.com:b/c.git");
        assert_eq!(remotes[1].push_url, "git@example.com:me/c.git");
    }

    #[test]
    fn diff_options_change_what_git_returns() {
        let mut r = TestRepo::new();
        r.commit_file("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n", "init");
        r.write("a.txt", "1\n2\n3\n4\nFIVE\n6\n7\n8\n9\n");
        let wide = r.git.diff_worktree("a.txt", None, false).unwrap();
        r.git.diff.context = 1;
        let narrow = r.git.diff_worktree("a.txt", None, false).unwrap();
        assert!(wide.contains("\n 2\n"));
        assert!(!narrow.contains("\n 2\n"));

        r.write("a.txt", "1\n2\n3\n4\n5 \n6\n7\n8\n9\n");
        r.git.diff.context = 3;
        assert!(
            !r.git
                .diff_worktree("a.txt", None, false)
                .unwrap()
                .trim()
                .is_empty()
        );
        r.git.diff.ignore_ws = true;
        assert!(
            r.git
                .diff_worktree("a.txt", None, false)
                .unwrap()
                .trim()
                .is_empty()
        );
    }
}
