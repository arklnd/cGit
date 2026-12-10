use anyhow::Result;

use super::{Commit, Git, LogRow, RefKind, RefLabel};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LogScope {
    /// Every branch, tag and remote.
    #[default]
    All,
    /// Only what is reachable from HEAD.
    Head,
}

const FORMAT: &str = "--format=%x01%H%x1f%P%x1f%an%x1f%ae%x1f%cr%x1f%ci%x1f%D%x1f%s";

impl Git {
    pub fn log(&self, scope: &LogScope, limit: usize, remotes: &[String]) -> Result<Vec<LogRow>> {
        let n = limit.to_string();
        let mut args = vec!["log", "--graph", FORMAT, "-n", &n];
        match scope {
            LogScope::All => {
                args.push("--exclude=refs/stash");
                args.push("--all");
            }
            LogScope::Head => args.push("HEAD"),
        }
        let out = self.exec(args, None, false)?;
        if !out.success {
            let msg = out.message();
            if msg.contains("does not have any commits") || msg.contains("unknown revision") {
                return Ok(Vec::new());
            }
            anyhow::bail!("{msg}");
        }
        Ok(parse_log(&out.stdout, remotes))
    }
}

pub fn parse_log(raw: &str, remotes: &[String]) -> Vec<LogRow> {
    raw.lines()
        .map(|line| match line.find('\x01') {
            None => LogRow {
                graph: line.to_string(),
                commit: None,
            },
            Some(pos) => {
                let graph = line[..pos].to_string();
                let f: Vec<&str> = line[pos + 1..].split('\x1f').collect();
                if f.len() < 8 {
                    return LogRow {
                        graph: line.to_string(),
                        commit: None,
                    };
                }
                let commit = Commit {
                    hash: f[0].to_string(),
                    parents: f[1].split_whitespace().map(|s| s.to_string()).collect(),
                    author: f[2].to_string(),
                    email: f[3].to_string(),
                    rel_date: f[4].to_string(),
                    date: f[5].to_string(),
                    refs: parse_refs(f[6], remotes),
                    subject: f[7..].join("\x1f"),
                };
                LogRow {
                    graph,
                    commit: Some(commit),
                }
            }
        })
        .collect()
}

pub fn parse_refs(decorations: &str, remotes: &[String]) -> Vec<RefLabel> {
    let mut out = Vec::new();
    for part in decorations
        .split(", ")
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        if let Some(target) = part.strip_prefix("HEAD -> ") {
            out.push(RefLabel {
                name: target.to_string(),
                kind: RefKind::Local,
                is_head: true,
            });
        } else if part == "HEAD" {
            out.push(RefLabel {
                name: "HEAD".to_string(),
                kind: RefKind::Head,
                is_head: true,
            });
        } else if let Some(tag) = part.strip_prefix("tag: ") {
            out.push(RefLabel {
                name: tag.to_string(),
                kind: RefKind::Tag,
                is_head: false,
            });
        } else if part.ends_with("/HEAD") {
            continue;
        } else if remotes.iter().any(|r| part.starts_with(&format!("{r}/"))) {
            out.push(RefLabel {
                name: part.to_string(),
                kind: RefKind::Remote,
                is_head: false,
            });
        } else {
            out.push(RefLabel {
                name: part.to_string(),
                kind: RefKind::Local,
                is_head: false,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    #[test]
    fn decorations() {
        let remotes = vec!["origin".to_string()];
        let r = parse_refs(
            "HEAD -> main, tag: v1.0, origin/main, origin/HEAD, feature/x",
            &remotes,
        );
        assert_eq!(r.len(), 4);
        assert!(r[0].is_head && r[0].kind == RefKind::Local && r[0].name == "main");
        assert_eq!(r[1].kind, RefKind::Tag);
        assert_eq!(r[2].kind, RefKind::Remote);
        assert_eq!(r[3].kind, RefKind::Local);
        assert_eq!(r[3].name, "feature/x");
    }

    #[test]
    fn graph_with_merge() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("b.txt", "1\n", "feat work");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("c.txt", "1\n", "main work");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feat"]);

        let rows = r.git.log(&LogScope::All, 50, &[]).unwrap();
        let commits: Vec<_> = rows.iter().filter_map(|r| r.commit.as_ref()).collect();
        assert_eq!(commits.len(), 4);
        assert!(commits[0].is_merge());
        assert_eq!(commits[0].parents.len(), 2);
        // merges produce extra graph-only rows
        assert!(rows.iter().any(|r| r.commit.is_none()));
        assert!(
            rows.iter()
                .all(|r| r.graph.chars().all(|c| "*|/\\ _-.".contains(c)))
        );
    }

    #[test]
    fn empty_repo_has_no_log() {
        let r = TestRepo::new();
        assert!(r.git.log(&LogScope::All, 10, &[]).unwrap().is_empty());
        assert!(r.git.log(&LogScope::Head, 10, &[]).unwrap().is_empty());
    }
}
