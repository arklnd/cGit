use anyhow::Result;

use super::{Commit, Git, RefKind, RefLabel};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LogScope {
    /// Every branch, tag and remote.
    #[default]
    All,
    /// Only what is reachable from HEAD.
    Head,
}

const FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%cr%x1f%ci%x1f%D%x1f%s";

impl Git {
    /// Commits newest first, in topological order (children before parents) as the graph
    /// layout needs.
    pub fn log(&self, scope: &LogScope, limit: usize, remotes: &[String]) -> Result<Vec<Commit>> {
        let n = limit.to_string();
        let mut args = vec!["log", "--topo-order", FORMAT, "-n", &n];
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

    /// Where the newest commit whose hash starts with each of `prefixes` sits in [`Git::log`] for
    /// the same scope (0 = the newest commit), in the order given; `None` for a prefix the scope
    /// has no commit for. One pass over the history serves all of them.
    pub fn locate_all<P: AsRef<str>>(
        &self,
        scope: &LogScope,
        prefixes: &[P],
    ) -> Result<Vec<Option<usize>>> {
        let mut found = vec![None; prefixes.len()];
        if prefixes.is_empty() {
            return Ok(found);
        }
        let mut args = vec!["rev-list", "--topo-order"];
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
                return Ok(found);
            }
            anyhow::bail!("{msg}");
        }
        let mut left = prefixes.len();
        for (i, hash) in out.stdout.lines().enumerate() {
            for (slot, p) in found.iter_mut().zip(prefixes) {
                if slot.is_none() && hash.starts_with(p.as_ref()) {
                    *slot = Some(i);
                    left -= 1;
                }
            }
            if left == 0 {
                break;
            }
        }
        Ok(found)
    }
}

pub fn parse_log(raw: &str, remotes: &[String]) -> Vec<Commit> {
    raw.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\x1f').collect();
            if f.len() < 8 {
                return None;
            }
            Some(Commit {
                hash: f[0].to_string(),
                parents: f[1].split_whitespace().map(|s| s.to_string()).collect(),
                author: f[2].to_string(),
                email: f[3].to_string(),
                rel_date: f[4].to_string(),
                date: f[5].to_string(),
                refs: parse_refs(f[6], remotes),
                subject: f[7..].join("\x1f"),
            })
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
    fn log_is_topological_and_keeps_parents() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("b.txt", "1\n", "feat work");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("c.txt", "1\n", "main work");
        r.sh(&["merge", "-q", "--no-ff", "--no-edit", "feat"]);

        let commits = r.git.log(&LogScope::All, 50, &[]).unwrap();
        assert_eq!(commits.len(), 4);
        assert!(commits[0].is_merge());
        assert_eq!(commits[0].parents.len(), 2);
        // every commit comes before all of its parents
        for (i, c) in commits.iter().enumerate() {
            for p in &c.parents {
                let j = commits.iter().position(|x| &x.hash == p).unwrap();
                assert!(j > i, "{} must precede its parent", c.subject);
            }
        }
        assert_eq!(commits.last().unwrap().subject, "base");
    }

    #[test]
    fn empty_repo_has_no_log() {
        let r = TestRepo::new();
        assert!(r.git.log(&LogScope::All, 10, &[]).unwrap().is_empty());
        assert!(r.git.log(&LogScope::Head, 10, &[]).unwrap().is_empty());
        assert_eq!(r.git.locate_all(&LogScope::All, &["abcd"]).unwrap(), [None]);
        assert_eq!(
            r.git.locate_all(&LogScope::Head, &["abcd"]).unwrap(),
            [None]
        );
    }

    #[test]
    fn locate_gives_the_position_in_the_log() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "one");
        r.commit_file("a.txt", "2\n", "two");
        r.commit_file("a.txt", "3\n", "three");
        let log = r.git.log(&LogScope::All, 10, &[]).unwrap();
        for (i, c) in log.iter().enumerate() {
            let all = LogScope::All;
            assert_eq!(r.git.locate_all(&all, &[&c.hash]).unwrap(), [Some(i)]);
            assert_eq!(r.git.locate_all(&all, &[c.short()]).unwrap(), [Some(i)]);
        }
        assert_eq!(
            r.git.locate_all(&LogScope::All, &["0000000"]).unwrap(),
            [None]
        );
    }

    #[test]
    fn locate_several_prefixes_in_one_go_keeps_their_order() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "one");
        r.commit_file("a.txt", "2\n", "two");
        r.commit_file("a.txt", "3\n", "three");
        let log = r.git.log(&LogScope::All, 10, &[]).unwrap();
        let asked = [log[2].short(), "0000000", log[0].short(), log[1].short()];
        assert_eq!(
            r.git.locate_all(&LogScope::All, &asked).unwrap(),
            [Some(2), None, Some(0), Some(1)]
        );
        let none: [&str; 0] = [];
        assert!(r.git.locate_all(&LogScope::All, &none).unwrap().is_empty());
    }

    #[test]
    fn locate_respects_the_scope() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "base");
        r.sh(&["switch", "-q", "-c", "side"]);
        r.commit_file("s.txt", "s\n", "side only");
        r.sh(&["switch", "-q", "main"]);
        let side = r.git.log(&LogScope::All, 10, &[]).unwrap()[0].hash.clone();
        let (all, head) = (LogScope::All, LogScope::Head);
        assert_eq!(r.git.locate_all(&all, &[&side]).unwrap(), [Some(0)]);
        assert_eq!(r.git.locate_all(&head, &[&side]).unwrap(), [None]);
    }
}
