use anyhow::Result;

use super::{Branch, BranchKind, Git};

impl Git {
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let fmt = "%(refname)%1f%(refname:short)%1f%(HEAD)%1f%(upstream:short)%1f%(upstream:track)%1f%(objectname:short)%1f%(committerdate:relative)%1f%(subject)%1f%(authorname)";
        let format_arg = format!("--format={fmt}");
        let raw = self.run([
            "for-each-ref",
            "--sort=-committerdate",
            &format_arg,
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ])?;
        Ok(parse_branches(&raw))
    }
}

pub fn parse_branches(raw: &str) -> Vec<Branch> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let p: Vec<&str> = line.split('\x1f').collect();
        if p.len() < 9 {
            continue;
        }
        let full = p[0];
        let kind = if full.starts_with("refs/heads/") {
            BranchKind::Local
        } else if full.starts_with("refs/remotes/") {
            BranchKind::Remote
        } else if full.starts_with("refs/tags/") {
            BranchKind::Tag
        } else {
            continue;
        };
        if kind == BranchKind::Remote && full.ends_with("/HEAD") {
            continue;
        }
        let (ahead, behind, gone) = parse_track(p[4]);
        out.push(Branch {
            kind,
            name: p[1].to_string(),
            full: full.to_string(),
            is_head: p[2] == "*",
            upstream: (!p[3].is_empty()).then(|| p[3].to_string()),
            ahead,
            behind,
            gone,
            sha: p[5].to_string(),
            rel_date: p[6].to_string(),
            subject: p[7].to_string(),
            author: p[8].to_string(),
        });
    }
    out
}

/// Parse `[ahead 1, behind 2]` / `[gone]`.
fn parse_track(s: &str) -> (u32, u32, bool) {
    let gone = s.contains("gone");
    let num = |key: &str| {
        s.find(key)
            .map(|i| {
                s[i + key.len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
            })
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    (num("ahead"), num("behind"), gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    #[test]
    fn track_parsing() {
        assert_eq!(parse_track("[ahead 3, behind 12]"), (3, 12, false));
        assert_eq!(parse_track("[ahead 1]"), (1, 0, false));
        assert_eq!(parse_track("[gone]"), (0, 0, true));
        assert_eq!(parse_track(""), (0, 0, false));
    }

    #[test]
    fn lists_local_branches_and_tags() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "1\n", "first");
        r.sh(&["branch", "feature/x"]);
        r.sh(&["tag", "v1"]);
        let b = r.git.branches().unwrap();
        assert!(b.iter().any(|b| b.name == "main" && b.is_head));
        assert!(
            b.iter()
                .any(|b| b.name == "feature/x" && b.kind == BranchKind::Local)
        );
        assert!(
            b.iter()
                .any(|b| b.name == "v1" && b.kind == BranchKind::Tag)
        );
    }
}
