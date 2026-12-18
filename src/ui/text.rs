//! Minimal single-line and multi-line text editors.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

fn byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Previous word boundary (for Ctrl+Left / Ctrl+Backspace).
fn word_left(s: &str, cur: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = cur.min(chars.len());
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !chars[i - 1].is_whitespace() && !matches!(chars[i - 1], '/' | '\\') {
        i -= 1;
    }
    if i == cur && i > 0 {
        i -= 1;
    }
    i
}

fn word_right(s: &str, cur: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = cur;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    while i < chars.len() && !chars[i].is_whitespace() {
        i += 1;
    }
    i
}

#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub value: String,
    /// Cursor position in chars.
    pub cursor: usize,
}

impl TextInput {
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        let cursor = char_len(&value);
        Self { value, cursor }
    }

    pub fn set(&mut self, value: impl Into<String>) {
        self.value = value.into();
        self.cursor = char_len(&self.value);
    }

    pub fn insert_str(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        let b = byte_idx(&self.value, self.cursor);
        self.value.insert_str(b, &s);
        self.cursor += char_len(&s);
    }

    /// Returns true if the key was consumed (and possibly changed the value).
    pub fn handle_key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char(c) if !ctrl || k.modifiers.contains(KeyModifiers::ALT) => {
                let b = byte_idx(&self.value, self.cursor);
                self.value.insert(b, c);
                self.cursor += 1;
            }
            KeyCode::Char('w') | KeyCode::Backspace if ctrl => {
                let to = word_left(&self.value, self.cursor);
                let (a, b) = (byte_idx(&self.value, to), byte_idx(&self.value, self.cursor));
                self.value.replace_range(a..b, "");
                self.cursor = to;
            }
            KeyCode::Char('u') if ctrl => {
                let b = byte_idx(&self.value, self.cursor);
                self.value.replace_range(..b, "");
                self.cursor = 0;
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let a = byte_idx(&self.value, self.cursor - 1);
                    let b = byte_idx(&self.value, self.cursor);
                    self.value.replace_range(a..b, "");
                    self.cursor -= 1;
                }
            }
            KeyCode::Delete => {
                if self.cursor < char_len(&self.value) {
                    let a = byte_idx(&self.value, self.cursor);
                    let b = byte_idx(&self.value, self.cursor + 1);
                    self.value.replace_range(a..b, "");
                }
            }
            KeyCode::Left if ctrl => self.cursor = word_left(&self.value, self.cursor),
            KeyCode::Right if ctrl => self.cursor = word_right(&self.value, self.cursor),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(char_len(&self.value)),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = char_len(&self.value),
            _ => return false,
        }
        true
    }

    /// Text visible in `width` columns, and the cursor's column within it.
    pub fn view(&self, width: usize) -> (String, usize) {
        let width = width.max(1);
        let chars: Vec<char> = self.value.chars().collect();
        let mut start = 0;
        // Scroll so the cursor is visible.
        loop {
            let w: usize = chars[start..self.cursor.min(chars.len())].iter().collect::<String>().width();
            if w < width || start >= self.cursor {
                break;
            }
            start += 1;
        }
        let mut out = String::new();
        let mut used = 0;
        for c in &chars[start..] {
            let cw = unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0);
            if used + cw > width {
                break;
            }
            out.push(*c);
            used += cw;
        }
        let cur_col = chars[start..self.cursor.min(chars.len())].iter().collect::<String>().width();
        (out, cur_col)
    }

    /// Tab-complete a directory path in place. Returns the candidates when ambiguous.
    pub fn complete_path(&mut self) -> Vec<String> {
        let v = self.value.replace('/', std::path::MAIN_SEPARATOR_STR);
        let sep = v.rfind(std::path::MAIN_SEPARATOR).map(|i| i + 1).unwrap_or(0);
        let (dir, prefix) = v.split_at(sep);
        let dir_path = if dir.is_empty() { ".".to_string() } else { dir.to_string() };
        let Ok(rd) = std::fs::read_dir(&dir_path) else { return Vec::new() };
        let lower = prefix.to_lowercase();
        let mut matches: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_lowercase().starts_with(&lower))
            .collect();
        matches.sort_by_key(|m| m.to_lowercase());
        match matches.len() {
            0 => Vec::new(),
            1 => {
                self.set(format!("{dir}{}{}", matches[0], std::path::MAIN_SEPARATOR));
                Vec::new()
            }
            _ => {
                // Extend to the longest common (case-insensitive) prefix.
                let first: Vec<char> = matches[0].chars().collect();
                let mut n = first.len();
                for m in &matches[1..] {
                    n = n.min(
                        first.iter().zip(m.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count(),
                    );
                }
                if n > char_len(prefix) {
                    self.set(format!("{dir}{}", first[..n].iter().collect::<String>()));
                }
                matches
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextArea {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize,
    pub scroll: usize,
}

impl Default for TextArea {
    fn default() -> Self {
        Self { lines: vec![String::new()], row: 0, col: 0, scroll: 0 }
    }
}

impl TextArea {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_blank(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    pub fn set_text(&mut self, s: &str) {
        self.lines = s.trim_end().split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.row = self.lines.len() - 1;
        self.col = char_len(&self.lines[self.row]);
        self.scroll = 0;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn insert_str(&mut self, s: &str) {
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.newline();
            }
            let part = part.trim_end_matches('\r');
            let line = &mut self.lines[self.row];
            let b = byte_idx(line, self.col);
            line.insert_str(b, part);
            self.col += char_len(part);
        }
    }

    fn newline(&mut self) {
        let line = &mut self.lines[self.row];
        let b = byte_idx(line, self.col);
        let rest = line.split_off(b);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
    }

    pub fn handle_key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Enter => self.newline(),
            KeyCode::Char(c) if !ctrl || k.modifiers.contains(KeyModifiers::ALT) => {
                let line = &mut self.lines[self.row];
                let b = byte_idx(line, self.col);
                line.insert(b, c);
                self.col += 1;
            }
            KeyCode::Backspace if ctrl => {
                let line = &mut self.lines[self.row];
                let to = word_left(line, self.col);
                let (a, b) = (byte_idx(line, to), byte_idx(line, self.col));
                line.replace_range(a..b, "");
                self.col = to;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let line = &mut self.lines[self.row];
                    let a = byte_idx(line, self.col - 1);
                    let b = byte_idx(line, self.col);
                    line.replace_range(a..b, "");
                    self.col -= 1;
                } else if self.row > 0 {
                    let cur = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = char_len(&self.lines[self.row]);
                    self.lines[self.row].push_str(&cur);
                }
            }
            KeyCode::Delete => {
                let len = char_len(&self.lines[self.row]);
                if self.col < len {
                    let line = &mut self.lines[self.row];
                    let a = byte_idx(line, self.col);
                    let b = byte_idx(line, self.col + 1);
                    line.replace_range(a..b, "");
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
            KeyCode::Left if ctrl => self.col = word_left(&self.lines[self.row], self.col),
            KeyCode::Right if ctrl => self.col = word_right(&self.lines[self.row], self.col),
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = char_len(&self.lines[self.row]);
                }
            }
            KeyCode::Right => {
                if self.col < char_len(&self.lines[self.row]) {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up => {
                if self.row > 0 {
                    self.row -= 1;
                    self.col = self.col.min(char_len(&self.lines[self.row]));
                }
            }
            KeyCode::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = self.col.min(char_len(&self.lines[self.row]));
                }
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = char_len(&self.lines[self.row]),
            _ => return false,
        }
        true
    }

    /// Place the cursor at a clicked position (row/col relative to the visible area).
    pub fn click(&mut self, vis_row: usize, vis_col: usize) {
        let row = (self.scroll + vis_row).min(self.lines.len() - 1);
        self.row = row;
        // Map display column to char index.
        let mut w = 0;
        let mut idx = 0;
        for c in self.lines[row].chars() {
            let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if w + cw > vis_col {
                break;
            }
            w += cw;
            idx += 1;
        }
        self.col = idx;
    }

    pub fn ensure_visible(&mut self, height: usize) {
        let h = height.max(1);
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + h {
            self.scroll = self.row + 1 - h;
        }
    }

    pub fn cursor_col_width(&self) -> usize {
        let line = &self.lines[self.row];
        line[..byte_idx(line, self.col)].width()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventKind;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: ratatui::crossterm::event::KeyEventState::NONE,
        }
    }

    #[test]
    fn textarea_editing() {
        let mut t = TextArea::default();
        for c in "héllo".chars() {
            t.handle_key(&key(KeyCode::Char(c)));
        }
        t.handle_key(&key(KeyCode::Enter));
        t.insert_str("world");
        assert_eq!(t.text(), "héllo\nworld");
        t.handle_key(&key(KeyCode::Home));
        t.handle_key(&key(KeyCode::Backspace));
        assert_eq!(t.text(), "hélloworld");
        assert_eq!(t.col, 5);
    }

    #[test]
    fn input_editing() {
        let mut t = TextInput::new("abc");
        t.handle_key(&key(KeyCode::Left));
        t.handle_key(&key(KeyCode::Char('X')));
        assert_eq!(t.value, "abXc");
        t.handle_key(&key(KeyCode::Delete));
        assert_eq!(t.value, "abX");
    }
}
