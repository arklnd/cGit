//! Parsing and re-assembling files that contain git conflict markers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Unresolved,
    Ours,
    Theirs,
    Both,
    Neither,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub ours_label: String,
    pub theirs_label: String,
    pub ours: Vec<String>,
    pub base: Option<Vec<String>>,
    pub theirs: Vec<String>,
    pub resolution: Resolution,
}

impl Conflict {
    pub fn resolved_lines(&self) -> Vec<String> {
        match self.resolution {
            Resolution::Unresolved => Vec::new(),
            Resolution::Ours => self.ours.clone(),
            Resolution::Theirs => self.theirs.clone(),
            Resolution::Both => self
                .ours
                .iter()
                .chain(self.theirs.iter())
                .cloned()
                .collect(),
            Resolution::Neither => Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Segment {
    Text(Vec<String>),
    Conflict(Conflict),
}

#[derive(Clone, Debug)]
pub struct ConflictDoc {
    pub segments: Vec<Segment>,
    pub crlf: bool,
    pub trailing_newline: bool,
}

impl ConflictDoc {
    pub fn conflicts(&self) -> impl Iterator<Item = &Conflict> {
        self.segments.iter().filter_map(|s| match s {
            Segment::Conflict(c) => Some(c),
            _ => None,
        })
    }

    pub fn conflict_count(&self) -> usize {
        self.conflicts().count()
    }

    pub fn unresolved_count(&self) -> usize {
        self.conflicts()
            .filter(|c| c.resolution == Resolution::Unresolved)
            .count()
    }

    pub fn conflict_mut(&mut self, n: usize) -> Option<&mut Conflict> {
        self.segments
            .iter_mut()
            .filter_map(|s| match s {
                Segment::Conflict(c) => Some(c),
                _ => None,
            })
            .nth(n)
    }

    /// File contents with every conflict replaced by its resolution.
    /// Returns `None` while conflicts are still unresolved.
    pub fn render(&self) -> Option<String> {
        if self.unresolved_count() > 0 {
            return None;
        }
        let mut lines: Vec<String> = Vec::new();
        for seg in &self.segments {
            match seg {
                Segment::Text(t) => lines.extend(t.iter().cloned()),
                Segment::Conflict(c) => lines.extend(c.resolved_lines()),
            }
        }
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut out = lines.join(eol);
        if self.trailing_newline && !lines.is_empty() {
            out.push_str(eol);
        }
        Some(out)
    }
}

pub fn parse_conflicts(content: &str) -> ConflictDoc {
    let crlf = content.contains("\r\n");
    let trailing_newline = content.ends_with('\n');
    let lines: Vec<&str> = content.lines().collect();

    let mut segments: Vec<Segment> = Vec::new();
    let mut text: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if is_marker(line, '<')
            && let Some((conflict, next)) = parse_one(&lines, i)
        {
            if !text.is_empty() {
                segments.push(Segment::Text(std::mem::take(&mut text)));
            }
            segments.push(Segment::Conflict(conflict));
            i = next;
            continue;
        }
        text.push(line.to_string());
        i += 1;
    }
    if !text.is_empty() {
        segments.push(Segment::Text(text));
    }
    ConflictDoc {
        segments,
        crlf,
        trailing_newline,
    }
}

fn is_marker(line: &str, c: char) -> bool {
    let n = line.chars().take_while(|x| *x == c).count();
    n == 7 && (line.len() == 7 || line.as_bytes()[7] == b' ')
}

fn label(line: &str) -> String {
    line.get(8..).unwrap_or("").trim().to_string()
}

/// Parse a conflict block starting at `start`; returns the block and the index after it.
fn parse_one(lines: &[&str], start: usize) -> Option<(Conflict, usize)> {
    let ours_label = label(lines[start]);
    let mut ours = Vec::new();
    let mut base: Option<Vec<String>> = None;
    let mut theirs = Vec::new();

    #[derive(PartialEq)]
    enum Part {
        Ours,
        Base,
        Theirs,
    }
    let mut part = Part::Ours;
    let mut i = start + 1;
    while i < lines.len() {
        let l = lines[i];
        match part {
            Part::Ours if is_marker(l, '|') => {
                base = Some(Vec::new());
                part = Part::Base;
            }
            Part::Ours | Part::Base if is_marker(l, '=') => part = Part::Theirs,
            Part::Theirs if is_marker(l, '>') => {
                return Some((
                    Conflict {
                        ours_label,
                        theirs_label: label(l),
                        ours,
                        base,
                        theirs,
                        resolution: Resolution::Unresolved,
                    },
                    i + 1,
                ));
            }
            Part::Ours => ours.push(l.to_string()),
            Part::Base => base.get_or_insert_with(Vec::new).push(l.to_string()),
            Part::Theirs => theirs.push(l.to_string()),
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "top\n<<<<<<< HEAD\nours 1\nours 2\n=======\ntheirs 1\n>>>>>>> feature\nmiddle\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> feature\nend\n";

    #[test]
    fn parses_blocks_and_labels() {
        let d = parse_conflicts(FILE);
        assert_eq!(d.conflict_count(), 2);
        let c = d.conflicts().next().unwrap();
        assert_eq!(c.ours_label, "HEAD");
        assert_eq!(c.theirs_label, "feature");
        assert_eq!(c.ours, vec!["ours 1", "ours 2"]);
        assert_eq!(c.theirs, vec!["theirs 1"]);
        assert!(d.render().is_none());
    }

    #[test]
    fn resolves_and_renders() {
        let mut d = parse_conflicts(FILE);
        d.conflict_mut(0).unwrap().resolution = Resolution::Both;
        d.conflict_mut(1).unwrap().resolution = Resolution::Theirs;
        assert_eq!(
            d.render().unwrap(),
            "top\nours 1\nours 2\ntheirs 1\nmiddle\nB\nend\n"
        );
        d.conflict_mut(1).unwrap().resolution = Resolution::Neither;
        assert_eq!(
            d.render().unwrap(),
            "top\nours 1\nours 2\ntheirs 1\nmiddle\nend\n"
        );
    }

    #[test]
    fn diff3_base_section() {
        let d = parse_conflicts(
            "<<<<<<< HEAD\nours\n||||||| base\norig\n=======\ntheirs\n>>>>>>> other\n",
        );
        let c = d.conflicts().next().unwrap();
        assert_eq!(c.base.as_deref(), Some(&["orig".to_string()][..]));
        assert_eq!(c.ours, vec!["ours"]);
        assert_eq!(c.theirs, vec!["theirs"]);
    }

    #[test]
    fn preserves_crlf_and_missing_trailing_newline() {
        let mut d = parse_conflicts("a\r\n<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\nz");
        d.conflict_mut(0).unwrap().resolution = Resolution::Ours;
        assert_eq!(d.render().unwrap(), "a\r\nx\r\nz");
    }

    #[test]
    fn unterminated_marker_is_plain_text() {
        let d = parse_conflicts("a\n<<<<<<< HEAD\nb\n");
        assert_eq!(d.conflict_count(), 0);
        assert_eq!(d.render().unwrap(), "a\n<<<<<<< HEAD\nb\n");
    }

    #[test]
    fn real_merge_conflict() {
        use crate::git::testutil::TestRepo;
        let r = TestRepo::new();
        r.commit_file("f.txt", "a\nb\nc\n", "base");
        r.sh(&["switch", "-q", "-c", "feat"]);
        r.commit_file("f.txt", "a\nB\nc\n", "feat");
        r.sh(&["switch", "-q", "main"]);
        r.commit_file("f.txt", "a\nX\nc\n", "main");
        let out = r
            .git
            .exec(["merge", "--no-edit", "feat"], None, false)
            .unwrap();
        assert!(!out.success);
        let content = std::fs::read_to_string(r.dir.path().join("f.txt")).unwrap();
        let mut d = parse_conflicts(&content);
        assert_eq!(d.conflict_count(), 1);
        d.conflict_mut(0).unwrap().resolution = Resolution::Both;
        assert_eq!(d.render().unwrap(), "a\nX\nB\nc\n");
    }
}
