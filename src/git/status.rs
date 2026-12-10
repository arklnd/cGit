use anyhow::Result;

use super::{BranchInfo, EntryKind, FileEntry, Git};

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub branch: BranchInfo,
    pub entries: Vec<FileEntry>,
}

impl Status {
    pub fn staged_count(&self) -> usize {
        self.entries.iter().filter(|e| e.has_staged()).count()
    }

    pub fn unstaged_count(&self) -> usize {
        self.entries.iter().filter(|e| e.has_unstaged()).count()
    }

    pub fn conflict_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_conflict()).count()
    }

    pub fn is_clean(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Git {
    pub fn status_raw(&self) -> Result<String> {
        self.run([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ])
    }
}

/// Parse `git status --porcelain=v2 --branch -z`.
pub fn parse_status(raw: &str) -> Status {
    let mut status = Status::default();
    let mut it = raw.split('\0');
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        if let Some(h) = rec.strip_prefix("# ") {
            parse_header(h, &mut status.branch);
            continue;
        }
        let xy = |s: &str| {
            let mut c = s.chars();
            (c.next().unwrap_or('.'), c.next().unwrap_or('.'))
        };
        match rec.as_bytes()[0] {
            b'1' => {
                let p: Vec<&str> = rec.splitn(9, ' ').collect();
                if p.len() == 9 {
                    let (x, y) = xy(p[1]);
                    status.entries.push(FileEntry {
                        path: p[8].to_string(),
                        orig_path: None,
                        index: x,
                        worktree: y,
                        kind: EntryKind::Ordinary,
                    });
                }
            }
            b'2' => {
                let p: Vec<&str> = rec.splitn(10, ' ').collect();
                let orig = it.next().unwrap_or("").to_string();
                if p.len() == 10 {
                    let (x, y) = xy(p[1]);
                    status.entries.push(FileEntry {
                        path: p[9].to_string(),
                        orig_path: Some(orig),
                        index: x,
                        worktree: y,
                        kind: EntryKind::Renamed,
                    });
                }
            }
            b'u' => {
                let p: Vec<&str> = rec.splitn(11, ' ').collect();
                if p.len() == 11 {
                    let (x, y) = xy(p[1]);
                    status.entries.push(FileEntry {
                        path: p[10].to_string(),
                        orig_path: None,
                        index: x,
                        worktree: y,
                        kind: EntryKind::Conflict,
                    });
                }
            }
            b'?' => {
                if rec.len() > 2 {
                    status.entries.push(FileEntry {
                        path: rec[2..].to_string(),
                        orig_path: None,
                        index: '?',
                        worktree: '?',
                        kind: EntryKind::Untracked,
                    });
                }
            }
            _ => {}
        }
    }
    status
}

fn parse_header(h: &str, b: &mut BranchInfo) {
    if let Some(v) = h.strip_prefix("branch.oid ") {
        b.oid = (v != "(initial)").then(|| v.to_string());
    } else if let Some(v) = h.strip_prefix("branch.head ") {
        b.head = (v != "(detached)").then(|| v.to_string());
    } else if let Some(v) = h.strip_prefix("branch.upstream ") {
        b.upstream = Some(v.to_string());
    } else if let Some(v) = h.strip_prefix("branch.ab ") {
        for tok in v.split_whitespace() {
            if let Some(n) = tok.strip_prefix('+') {
                b.ahead = n.parse().unwrap_or(0);
            } else if let Some(n) = tok.strip_prefix('-') {
                b.behind = n.parse().unwrap_or(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::TestRepo;

    #[test]
    fn parses_porcelain_v2() {
        let raw = "# branch.oid abc123\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/main.rs\0\
1 A. N... 000000 100644 100644 000 ccc with space.txt\0\
2 R. N... 100644 100644 100644 aaa bbb R100 new.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a b c conflict.rs\0\
? untracked.txt\0";
        let s = parse_status(raw);
        assert_eq!(s.branch.head.as_deref(), Some("main"));
        assert_eq!(s.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.branch.ahead, s.branch.behind), (2, 1));
        assert_eq!(s.entries.len(), 5);
        assert_eq!(s.entries[0].path, "src/main.rs");
        assert!(s.entries[0].has_unstaged() && !s.entries[0].has_staged());
        assert_eq!(s.entries[1].path, "with space.txt");
        assert!(s.entries[1].has_staged());
        assert_eq!(s.entries[2].path, "new.rs");
        assert_eq!(s.entries[2].orig_path.as_deref(), Some("old.rs"));
        assert!(s.entries[3].is_conflict());
        assert_eq!(s.entries[3].conflict_label(), "both modified");
        assert!(s.entries[4].is_untracked());
        assert_eq!(s.conflict_count(), 1);
    }

    #[test]
    fn detached_and_initial() {
        let s = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
        assert!(s.branch.oid.is_none());
        assert!(s.branch.head.is_none());
    }

    #[test]
    fn real_repo_status() {
        let r = TestRepo::new();
        r.commit_file("a.txt", "one\n", "first");
        r.write("a.txt", "two\n");
        r.write("dir/new.txt", "x\n");
        let s = parse_status(&r.git.status_raw().unwrap());
        assert_eq!(s.branch.head.as_deref(), Some("main"));
        assert_eq!(s.entries.len(), 2);
        assert_eq!(s.unstaged_count(), 2);
        assert_eq!(s.staged_count(), 0);
    }
}
