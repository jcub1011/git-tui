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

/// Multi-line text with a cursor. Long lines are soft-wrapped for display at `wrap_width`
/// (0 = no wrapping); the text itself keeps its own line breaks. `scroll` counts display rows.
#[derive(Debug, Clone)]
pub struct TextArea {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize,
    pub scroll: usize,
    pub wrap_width: usize,
    /// Keep the cursor in view when drawing. Set by edits and cursor moves; cleared by
    /// [`TextArea::scroll_by`] so wheel scrolling can move away from the cursor.
    pub follow_cursor: bool,
    /// The other end of a mouse selection, as `(line, col)`; the cursor is the end that moves.
    pub anchor: Option<(usize, usize)>,
}

impl Default for TextArea {
    fn default() -> Self {
        Self { lines: vec![String::new()], row: 0, col: 0, scroll: 0, wrap_width: 0, follow_cursor: true, anchor: None }
    }
}

/// One display row: chars `start..end` of `lines[line]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualRow {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

/// Split a line into display rows of at most `width` columns, breaking after spaces where
/// possible (a word longer than the width is split). Returns `(start, end)` char ranges.
fn wrap_line(line: &str, width: usize) -> Vec<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    if width == 0 || n == 0 {
        return vec![(0, n)];
    }
    let cw = |c: char| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    let mut rows = Vec::new();
    let mut start = 0;
    loop {
        let (mut used, mut i, mut last_space) = (0, start, None);
        while i < n && used + cw(chars[i]) <= width {
            if chars[i] == ' ' {
                last_space = Some(i);
            }
            used += cw(chars[i]);
            i += 1;
        }
        // Trailing spaces stay on the row they follow, even past the width.
        while i < n && chars[i] == ' ' {
            last_space = Some(i);
            i += 1;
        }
        if i >= n {
            rows.push((start, n));
            return rows;
        }
        let end = match last_space {
            Some(s) if s >= start => s + 1,
            _ if i == start => start + 1,
            _ => i,
        };
        rows.push((start, end));
        start = end;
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
        self.follow_cursor = true;
        self.anchor = None;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn insert_str(&mut self, s: &str) {
        self.follow_cursor = true;
        self.delete_selection();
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

    /// Remove the line break before the cursor's line, joining it onto the previous one.
    fn join_previous(&mut self) {
        if self.row > 0 {
            let cur = self.lines.remove(self.row);
            self.row -= 1;
            self.col = char_len(&self.lines[self.row]);
            self.lines[self.row].push_str(&cur);
        }
    }

    /// The selected range, start before end, if it is not empty.
    pub fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let a = self.anchor?;
        let c = (self.row, self.col);
        (a != c).then(|| if a < c { (a, c) } else { (c, a) })
    }

    /// Whether the char at (`line`, `col`) is selected; `col` at the line's end stands for its
    /// line break.
    pub fn is_selected(&self, line: usize, col: usize) -> bool {
        self.selection().is_some_and(|(a, b)| (line, col) >= a && (line, col) < b)
    }

    /// The selected text, with the text's own line breaks.
    pub fn selected_text(&self) -> Option<String> {
        let ((l0, c0), (l1, c1)) = self.selection()?;
        let mut out = String::new();
        for (l, line) in self.lines.iter().enumerate().take(l1 + 1).skip(l0) {
            let from = if l == l0 { c0 } else { 0 };
            let to = if l == l1 { c1 } else { char_len(line) };
            out.push_str(&line[byte_idx(line, from)..byte_idx(line, to)]);
            if l < l1 {
                out.push('\n');
            }
        }
        Some(out)
    }

    /// Remove the selected text, leaving the cursor where it started. Returns whether there was
    /// any. The selection is dropped either way.
    pub fn delete_selection(&mut self) -> bool {
        let sel = self.selection();
        self.anchor = None;
        let Some(((l0, c0), (l1, c1))) = sel else { return false };
        let tail = {
            let last = &self.lines[l1];
            last[byte_idx(last, c1)..].to_string()
        };
        let first = &mut self.lines[l0];
        first.truncate(byte_idx(first, c0));
        first.push_str(&tail);
        self.lines.drain(l0 + 1..=l1);
        self.row = l0;
        self.col = c0;
        self.follow_cursor = true;
        true
    }

    /// Move the cursor (the selection's moving end) to a dragged-to position, relative to the
    /// visible area; rows above or below it scroll the text.
    pub fn drag_to(&mut self, vis_row: isize, vis_col: usize) {
        let rows = self.visual_rows();
        let i = (self.scroll as isize + vis_row).clamp(0, rows.len() as isize - 1) as usize;
        self.place(&rows, i, vis_col);
        self.follow_cursor = true;
    }

    pub fn handle_key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let typing = matches!(k.code, KeyCode::Char(_)) && (!ctrl || k.modifiers.contains(KeyModifiers::ALT));
        let moving = matches!(
            k.code,
            KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End
        );
        // Shift with a cursor move grows the selection from where the cursor was.
        if moving && k.modifiers.contains(KeyModifiers::SHIFT) {
            let anchor = self.anchor.unwrap_or((self.row, self.col));
            let plain = KeyEvent { modifiers: k.modifiers - KeyModifiers::SHIFT, ..*k };
            self.anchor = None;
            self.handle_key(&plain);
            self.anchor = Some(anchor);
            return true;
        }
        if let Some((start, end)) = self.selection() {
            match k.code {
                // Plain ←/→ end the selection at the side they point to.
                KeyCode::Left | KeyCode::Right if !ctrl => {
                    (self.row, self.col) = if k.code == KeyCode::Left { start } else { end };
                    self.anchor = None;
                    self.follow_cursor = true;
                    return true;
                }
                // Deleting removes the selection; typing replaces it.
                KeyCode::Backspace | KeyCode::Delete => {
                    self.delete_selection();
                    return true;
                }
                KeyCode::Enter => {
                    self.delete_selection();
                }
                _ if typing => {
                    self.delete_selection();
                }
                _ => {}
            }
        }
        self.anchor = None;
        match k.code {
            KeyCode::Enter => self.newline(),
            KeyCode::Char(c) if !ctrl || k.modifiers.contains(KeyModifiers::ALT) => {
                let line = &mut self.lines[self.row];
                let b = byte_idx(line, self.col);
                line.insert(b, c);
                self.col += 1;
            }
            // At the start of a line it removes the line break, like a plain Backspace.
            KeyCode::Backspace if ctrl && self.col == 0 => self.join_previous(),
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
                } else {
                    self.join_previous();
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
            // Word moves step over a line break like a single character.
            KeyCode::Left if ctrl && self.col > 0 => self.col = word_left(&self.lines[self.row], self.col),
            KeyCode::Right if ctrl && self.col < char_len(&self.lines[self.row]) => {
                self.col = word_right(&self.lines[self.row], self.col)
            }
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
            KeyCode::Up => self.move_visual(-1),
            KeyCode::Down => self.move_visual(1),
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = char_len(&self.lines[self.row]),
            _ => return false,
        }
        self.follow_cursor = true;
        true
    }

    /// The display rows of the whole text at the current `wrap_width`.
    pub fn visual_rows(&self) -> Vec<VisualRow> {
        let mut out = Vec::new();
        for (line, text) in self.lines.iter().enumerate() {
            out.extend(wrap_line(text, self.wrap_width).into_iter().map(|(start, end)| VisualRow { line, start, end }));
        }
        out
    }

    /// The text of a display row.
    pub fn row_text(&self, r: VisualRow) -> String {
        self.lines[r.line].chars().skip(r.start).take(r.end - r.start).collect()
    }

    /// Display row index of the cursor and its column (in cells) within that row.
    pub fn cursor_visual(&self) -> (usize, usize) {
        let rows = self.visual_rows();
        let (i, r) = Self::cursor_row(&rows, self.row, self.col);
        let x = self.lines[self.row].chars().skip(r.start).take(self.col - r.start).collect::<String>().width();
        (i, x)
    }

    /// The display row holding (`line`, `col`): a column at a wrap point belongs to the next row.
    fn cursor_row(rows: &[VisualRow], line: usize, col: usize) -> (usize, VisualRow) {
        let first = rows.iter().position(|r| r.line == line).unwrap_or(0);
        let mut i = first;
        while i + 1 < rows.len() && rows[i + 1].line == line && col >= rows[i].end {
            i += 1;
        }
        (i, rows[i])
    }

    /// Put the cursor on display row `i` at cell column `x` (or the row's end).
    fn place(&mut self, rows: &[VisualRow], i: usize, x: usize) {
        let r = rows[i];
        let last_of_line = rows.get(i + 1).is_none_or(|n| n.line != r.line);
        let mut w = 0;
        let mut col = r.start;
        for c in self.lines[r.line].chars().skip(r.start).take(r.end - r.start) {
            let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if w + cw > x {
                break;
            }
            w += cw;
            col += 1;
        }
        // Stay on this row: its end is the next row's start unless it ends the line.
        if !last_of_line && col >= r.end {
            col = r.end.saturating_sub(1).max(r.start);
        }
        self.row = r.line;
        self.col = col;
    }

    /// Move the cursor up or down one display row, keeping its column where possible.
    fn move_visual(&mut self, delta: isize) {
        let rows = self.visual_rows();
        let (i, _) = Self::cursor_row(&rows, self.row, self.col);
        let (_, x) = self.cursor_visual();
        let target = i as isize + delta;
        if target < 0 || target >= rows.len() as isize {
            return;
        }
        self.place(&rows, target as usize, x);
    }

    /// Place the cursor at a clicked position (row/col relative to the visible area).
    pub fn click(&mut self, vis_row: usize, vis_col: usize) {
        let rows = self.visual_rows();
        let i = (self.scroll + vis_row).min(rows.len() - 1);
        self.place(&rows, i, vis_col);
        self.follow_cursor = true;
    }

    /// Scroll the view by `delta` display rows without moving the cursor (mouse wheel). The view
    /// stays put until the cursor moves or the text changes.
    pub fn scroll_by(&mut self, delta: isize) {
        let n = self.visual_rows().len();
        self.scroll = (self.scroll as isize + delta).clamp(0, n.saturating_sub(1) as isize) as usize;
        self.follow_cursor = false;
    }

    /// Whether the cursor's display row is within the `height` rows shown.
    pub fn cursor_in_view(&self, height: usize) -> bool {
        let (row, _) = self.cursor_visual();
        row >= self.scroll && row < self.scroll + height
    }

    pub fn ensure_visible(&mut self, height: usize) {
        let h = height.max(1);
        let (row, _) = self.cursor_visual();
        let total = self.visual_rows().len();
        // Don't leave blank rows at the bottom (wheel past the end, or the box got wider).
        self.scroll = self.scroll.min(total.saturating_sub(h));
        if !self.follow_cursor {
            return;
        }
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + h {
            self.scroll = row + 1 - h;
        }
    }

    pub fn cursor_col_width(&self) -> usize {
        self.cursor_visual().1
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
    fn selection_copies_deletes_and_is_replaced_by_typing() {
        let mut t = TextArea { wrap_width: 6, ..Default::default() };
        t.set_text("abc def ghi\nxyz");
        // Select from "def" across the soft wrap and the line break into "xyz".
        t.anchor = Some((0, 4));
        t.row = 1;
        t.col = 2;
        assert_eq!(t.selected_text().as_deref(), Some("def ghi\nxy"));
        assert!(t.is_selected(0, 11), "the line break is selected");
        assert!(!t.is_selected(1, 2));
        t.handle_key(&key(KeyCode::Char('Q')));
        assert_eq!(t.text(), "abc Qz");
        assert_eq!((t.row, t.col, t.anchor), (0, 5, None));

        // Backspace deletes the selection only; selecting backwards works the same.
        t.anchor = Some((0, 5));
        t.col = 1;
        t.handle_key(&key(KeyCode::Backspace));
        assert_eq!(t.text(), "az");
        assert_eq!(t.col, 1);

        // A cursor move drops the selection and keeps the text.
        t.anchor = Some((0, 0));
        t.handle_key(&key(KeyCode::Right));
        assert_eq!((t.text().as_str(), t.anchor), ("az", None));

        // Pasting replaces it too; an empty selection is no selection.
        t.anchor = Some((0, 0));
        t.col = 3;
        t.insert_str("new");
        assert_eq!(t.text(), "new");
        t.anchor = Some((0, 3));
        assert!(t.selected_text().is_none());
    }

    #[test]
    fn shift_arrows_select() {
        let with = |code, modifiers| KeyEvent { modifiers, ..key(code) };
        let shift = KeyModifiers::SHIFT;
        let mut t = TextArea::default();
        t.set_text("abc def\nxyz");
        t.row = 0;
        t.col = 4;
        // Shift+→ twice, then Shift+← once: one char selected from where it started.
        t.handle_key(&with(KeyCode::Right, shift));
        t.handle_key(&with(KeyCode::Right, shift));
        t.handle_key(&with(KeyCode::Left, shift));
        assert_eq!(t.selected_text().as_deref(), Some("d"));
        // Shift+↓ crosses lines; Shift+End runs to the end of that line.
        t.handle_key(&with(KeyCode::Down, shift));
        t.handle_key(&with(KeyCode::End, shift));
        assert_eq!(t.selected_text().as_deref(), Some("def\nxyz"));
        // Back past the anchor: the selection flips to the other side.
        t.handle_key(&with(KeyCode::Home, shift));
        t.handle_key(&with(KeyCode::Up, shift));
        assert_eq!(t.selected_text().as_deref(), Some("abc "));
        // Ctrl+Shift+→ selects by word.
        t.anchor = None;
        t.handle_key(&with(KeyCode::Right, shift | KeyModifiers::CONTROL));
        assert_eq!(t.selected_text().as_deref(), Some("abc"));
        // A plain → ends the selection at its right side; ← at its left.
        t.handle_key(&key(KeyCode::Right));
        assert_eq!((t.row, t.col, t.anchor), (0, 3, None));
        t.handle_key(&with(KeyCode::Home, shift));
        t.handle_key(&key(KeyCode::Left));
        assert_eq!((t.row, t.col, t.anchor), (0, 0, None));
        // Shift+letters still type.
        t.handle_key(&with(KeyCode::Char('Q'), shift));
        assert_eq!(t.text(), "Qabc def\nxyz");
    }

    #[test]
    fn word_keys_cross_line_breaks() {
        let ctrl = |code| KeyEvent { modifiers: KeyModifiers::CONTROL, ..key(code) };
        let mut t = TextArea::default();
        t.set_text("subject\n\nbody one\nbody two");
        // Word by word through every line break, without plain Backspaces in between.
        for want in [
            "subject\n\nbody one\nbody ",
            "subject\n\nbody one\n",
            "subject\n\nbody one",
            "subject\n\nbody ",
            "subject\n\n",
            "subject\n",
            "subject",
            "",
        ] {
            t.handle_key(&ctrl(KeyCode::Backspace));
            assert_eq!(t.text(), want);
        }
        t.handle_key(&ctrl(KeyCode::Backspace));
        assert_eq!(t.text(), "");

        t.set_text("ab cd\nef");
        t.row = 1;
        t.col = 0;
        t.handle_key(&ctrl(KeyCode::Left));
        assert_eq!((t.row, t.col), (0, 5));
        t.handle_key(&ctrl(KeyCode::Left));
        assert_eq!((t.row, t.col), (0, 3));
        t.col = 5;
        t.handle_key(&ctrl(KeyCode::Right));
        assert_eq!((t.row, t.col), (1, 0));
        t.handle_key(&ctrl(KeyCode::Right));
        assert_eq!((t.row, t.col), (1, 2));
    }

    #[test]
    fn wraps_at_spaces_and_splits_long_words() {
        assert_eq!(wrap_line("", 5), [(0, 0)]);
        assert_eq!(wrap_line("abc def ghi", 0), [(0, 11)]);
        // "abc " | "def " | "ghi"
        assert_eq!(wrap_line("abc def ghi", 6), [(0, 4), (4, 8), (8, 11)]);
        // Exactly fits, trailing space kept on the row.
        assert_eq!(wrap_line("abc def ghi", 7), [(0, 8), (8, 11)]);
        assert_eq!(wrap_line("abcdefghij", 4), [(0, 4), (4, 8), (8, 10)]);
        assert_eq!(wrap_line("ab    cd", 3), [(0, 6), (6, 8)]);
    }

    #[test]
    fn cursor_moves_by_display_row() {
        let mut t = TextArea { wrap_width: 6, ..Default::default() };
        t.set_text("abc def ghi\nxy");
        // The cursor is at the end of "xy".
        assert_eq!(t.cursor_visual(), (3, 2));
        t.handle_key(&key(KeyCode::Up));
        assert_eq!((t.row, t.col), (0, 10));
        assert_eq!(t.cursor_visual(), (2, 2));
        t.handle_key(&key(KeyCode::Up));
        assert_eq!((t.row, t.col), (0, 6));
        // At a wrap point the cursor belongs to the next row.
        t.col = 4;
        assert_eq!(t.cursor_visual(), (1, 0));
        // Clicking past a row's end stays on that row.
        t.click(0, 20);
        assert_eq!((t.row, t.col), (0, 3));
        t.click(2, 20);
        assert_eq!((t.row, t.col), (0, 11));
        // Scrolling follows display rows.
        t.row = 1;
        t.col = 0;
        t.ensure_visible(2);
        assert_eq!(t.scroll, 2);
        // Wheel scrolling moves away from the cursor and stays there...
        t.scroll_by(-2);
        t.ensure_visible(2);
        assert_eq!(t.scroll, 0);
        assert!(!t.cursor_in_view(2));
        // ...but not past the end...
        t.scroll_by(10);
        t.ensure_visible(2);
        assert_eq!(t.scroll, 2);
        // ...until the cursor moves, which brings it back into view.
        t.scroll_by(-2);
        t.handle_key(&key(KeyCode::Up));
        t.ensure_visible(2);
        assert!(t.cursor_in_view(2));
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
