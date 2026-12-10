use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn char_bonus(t: &[char], j: usize) -> i32 {
    let mut b = 10;
    if j == 0 || matches!(t[j - 1], '/' | '-' | '_' | '.' | ' ') {
        b += 8;
    } else if t[j - 1].is_lowercase() && t[j].is_uppercase() {
        b += 6;
    }
    b
}

#[allow(clippy::needless_range_loop)]
/// Case-insensitive subsequence match. Returns a score (higher is better) and the
/// matched character positions (in chars) so callers can highlight them.
pub fn fuzzy_match(pattern: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let p: Vec<char> = pattern
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(lower)
        .collect();
    if p.is_empty() {
        return Some((0, Vec::new()));
    }
    let t: Vec<char> = text.chars().collect();
    let tl: Vec<char> = t.iter().copied().map(lower).collect();
    let (n, m) = (t.len(), p.len());
    if m > n {
        return None;
    }

    const NEG: i32 = i32::MIN / 2;
    let mut score = vec![vec![NEG; n]; m];
    let mut from = vec![vec![usize::MAX; n]; m];
    for j in 0..n {
        if tl[j] == p[0] {
            score[0][j] = char_bonus(&t, j) - (j as i32).min(6);
        }
    }
    for i in 1..m {
        for j in i..n {
            if tl[j] != p[i] {
                continue;
            }
            let mut best = NEG;
            let mut best_k = usize::MAX;
            for k in (i - 1)..j {
                if score[i - 1][k] == NEG {
                    continue;
                }
                let link = if k + 1 == j {
                    15
                } else {
                    -((j - k - 1) as i32).min(5)
                };
                let s = score[i - 1][k] + link;
                if s > best {
                    best = s;
                    best_k = k;
                }
            }
            if best != NEG {
                score[i][j] = best + char_bonus(&t, j);
                from[i][j] = best_k;
            }
        }
    }

    let (mut end, mut best) = (usize::MAX, NEG);
    for j in (m - 1)..n {
        if score[m - 1][j] > best {
            best = score[m - 1][j];
            end = j;
        }
    }
    if end == usize::MAX {
        return None;
    }
    let mut positions = vec![0; m];
    let mut j = end;
    for i in (0..m).rev() {
        positions[i] = j;
        if i > 0 {
            j = from[i][j];
        }
    }
    // shorter candidates win ties
    Some((best * 4 - n as i32, positions))
}

/// Substring of `s` starting at display column `skip`, at most `take` columns wide.
pub fn slice_width(s: &str, skip: usize, take: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if col < skip {
            col += w;
            continue;
        }
        if used + w > take {
            break;
        }
        out.push(c);
        used += w;
        col += w;
    }
    out
}

/// Truncate to `max` columns, adding an ellipsis when something was cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = slice_width(s, 0, max - 1);
    out.push('…');
    out
}

/// Keep the end of the string (useful for paths): `…rc/views/mod.rs`.
pub fn shorten_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<char> = Vec::new();
    let mut w = 1;
    for c in chars.iter().rev() {
        let cw = c.width().unwrap_or(0);
        if w + cw > max {
            break;
        }
        out.push(*c);
        w += cw;
    }
    out.push('…');
    out.reverse();
    out.into_iter().collect()
}

pub fn width(s: &str) -> usize {
    s.width()
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_basics() {
        assert!(fuzzy_match("", "anything").is_some());
        assert!(fuzzy_match("xyz", "main").is_none());
        let (_, pos) = fuzzy_match("fx", "feature/x").unwrap();
        assert_eq!(pos, vec![0, 8]);
    }

    #[test]
    fn fuzzy_prefers_contiguous_and_boundaries() {
        let (a, _) = fuzzy_match("feat", "feature/login").unwrap();
        let (b, _) = fuzzy_match("feat", "fix/early-attempt").unwrap();
        assert!(a > b);
        let (short, _) = fuzzy_match("main", "main").unwrap();
        let (long, _) = fuzzy_match("main", "maintenance-window").unwrap();
        assert!(short > long);
    }

    #[test]
    fn slicing_and_truncating() {
        assert_eq!(slice_width("hello world", 6, 3), "wor");
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(truncate("hi", 8), "hi");
        assert_eq!(shorten_left("src/views/mod.rs", 10), "…ws/mod.rs");
        assert_eq!(shorten_left("mod.rs", 10), "mod.rs");
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"abc1234"), "YWJjMTIzNA==");
    }
}
