use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::theme;
use crate::util::slice_width;

/// A small text editor used for single line inputs and the commit message box.
#[derive(Clone, Debug)]
pub struct Editor {
    pub lines: Vec<String>,
    pub row: usize,
    /// Cursor column in chars.
    pub col: usize,
    pub multiline: bool,
}

fn byte_at(line: &str, col: usize) -> usize {
    line.char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(line.len())
}

impl Editor {
    pub fn new(text: &str, multiline: bool) -> Editor {
        let mut lines: Vec<String> = text.split('\n').map(|l| l.to_string()).collect();
        if !multiline {
            lines = vec![text.replace('\n', " ")];
        }
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        Editor {
            lines,
            row,
            col,
            multiline,
        }
    }

    pub fn single(text: &str) -> Editor {
        Editor::new(text, false)
    }

    pub fn multi(text: &str) -> Editor {
        Editor::new(text, true)
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn set_text(&mut self, text: &str) {
        *self = Editor::new(text, self.multiline);
    }

    pub fn is_blank(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    fn line_len(&self) -> usize {
        self.lines[self.row].chars().count()
    }

    pub fn insert(&mut self, c: char) {
        let b = byte_at(&self.lines[self.row], self.col);
        self.lines[self.row].insert(b, c);
        self.col += 1;
    }

    fn newline(&mut self) {
        let b = byte_at(&self.lines[self.row], self.col);
        let rest = self.lines[self.row].split_off(b);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            let b = byte_at(&self.lines[self.row], self.col - 1);
            self.lines[self.row].remove(b);
            self.col -= 1;
        } else if self.row > 0 {
            let cur = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.line_len();
            self.lines[self.row].push_str(&cur);
        }
    }

    fn delete(&mut self) {
        if self.col < self.line_len() {
            let b = byte_at(&self.lines[self.row], self.col);
            self.lines[self.row].remove(b);
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    fn delete_word_back(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        let start = byte_at(&self.lines[self.row], i);
        let end = byte_at(&self.lines[self.row], self.col);
        self.lines[self.row].replace_range(start..end, "");
        self.col = i;
    }

    fn move_word(&mut self, forward: bool) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col;
        if forward {
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
        } else {
            while i > 0 && chars[i - 1].is_whitespace() {
                i -= 1;
            }
            while i > 0 && !chars[i - 1].is_whitespace() {
                i -= 1;
            }
        }
        self.col = i;
    }

    /// Returns true when the key was consumed.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                let b = byte_at(&self.lines[self.row], self.col);
                self.lines[self.row].replace_range(..b, "");
                self.col = 0;
            }
            KeyCode::Char('k') if ctrl => {
                let b = byte_at(&self.lines[self.row], self.col);
                self.lines[self.row].truncate(b);
            }
            KeyCode::Char('w') if ctrl => self.delete_word_back(),
            KeyCode::Char('a') if ctrl => self.col = 0,
            KeyCode::Char('e') if ctrl => self.col = self.line_len(),
            KeyCode::Char('b') if alt => self.move_word(false),
            KeyCode::Char('f') if alt => self.move_word(true),
            KeyCode::Char(c) if !ctrl && !alt => self.insert(c),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left if ctrl || alt => self.move_word(false),
            KeyCode::Right if ctrl || alt => self.move_word(true),
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.line_len();
                }
            }
            KeyCode::Right => {
                if self.col < self.line_len() {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up if self.multiline && self.row > 0 => {
                self.row -= 1;
                self.col = self.col.min(self.line_len());
            }
            KeyCode::Down if self.multiline && self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = self.col.min(self.line_len());
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.line_len(),
            KeyCode::Enter if self.multiline => self.newline(),
            _ => return false,
        }
        true
    }

    /// Draw the editor into `area` and place the terminal cursor.
    pub fn render(&self, f: &mut Frame, area: Rect, style: Style, placeholder: &str) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let h = area.height as usize;
        let top = self.row.saturating_sub(h - 1);
        let cur_w = self.lines[self.row][..byte_at(&self.lines[self.row], self.col)].width();
        let avail = area.width as usize;
        let hscroll = if cur_w >= avail { cur_w + 1 - avail } else { 0 };

        let mut out: Vec<Line> = Vec::new();
        if self.is_blank() && self.lines.len() == 1 && !placeholder.is_empty() {
            out.push(Line::from(Span::styled(
                placeholder.to_string(),
                Style::new().fg(theme::MUTED).add_modifier(Modifier::ITALIC),
            )));
        } else {
            for l in self.lines.iter().skip(top).take(h) {
                out.push(Line::from(Span::styled(
                    slice_width(l, hscroll, avail),
                    style,
                )));
            }
        }
        f.render_widget(Paragraph::new(out), area);
        f.set_cursor_position(Position::new(
            area.x + (cur_w - hscroll) as u16,
            area.y + (self.row - top) as u16,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEvent;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn typing_and_editing() {
        let mut e = Editor::single("");
        for c in "héllo".chars() {
            e.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(e.text(), "héllo");
        e.handle_key(key(KeyCode::Left));
        e.handle_key(key(KeyCode::Backspace));
        assert_eq!(e.text(), "hélo");
        e.handle_key(key(KeyCode::Home));
        e.handle_key(key(KeyCode::Delete));
        assert_eq!(e.text(), "élo");
    }

    #[test]
    fn multiline_newlines_and_joins() {
        let mut e = Editor::multi("ab");
        e.handle_key(key(KeyCode::Left));
        e.handle_key(key(KeyCode::Enter));
        assert_eq!(e.lines, vec!["a", "b"]);
        e.handle_key(key(KeyCode::Backspace));
        assert_eq!(e.text(), "ab");
    }

    #[test]
    fn single_line_ignores_enter() {
        let mut e = Editor::single("x");
        assert!(!e.handle_key(key(KeyCode::Enter)));
    }

    #[test]
    fn ctrl_w_deletes_word() {
        let mut e = Editor::single("foo bar baz");
        e.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(e.text(), "foo bar ");
    }
}
