use super::{
    layout::{byte_at_col, line_col, line_ranges, next_boundary, prev_boundary},
    ComposerState,
};

impl ComposerState {
    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(if anchor < self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        })
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        self.text.get(start..end)
    }

    pub fn select_all(&mut self) {
        if self.text.is_empty() {
            self.anchor = None;
            return;
        }
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    pub fn delete_selection(&mut self) -> bool {
        match self.selection_range() {
            Some((start, end)) => {
                self.delete_range(start..end);
                true
            }
            None => false,
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend {
            if let Some((start, _)) = self.selection_range() {
                self.anchor = None;
                self.cursor = start;
                return;
            }
        }
        if let Some(prev) = prev_boundary(&self.text, self.cursor) {
            self.move_to(prev, extend);
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend {
            if let Some((_, end)) = self.selection_range() {
                self.anchor = None;
                self.cursor = end;
                return;
            }
        }
        if let Some(next) = next_boundary(&self.text, self.cursor) {
            self.move_to(next, extend);
        }
    }

    pub fn move_up(&mut self, extend: bool) {
        let (line, col) = line_col(&self.text, self.cursor);
        let ranges = line_ranges(&self.text);
        if line == 0 {
            self.move_to(0, extend);
            return;
        }
        let (start, end) = ranges[line - 1];
        let target = byte_at_col(&self.text, start, end, col);
        self.move_to(target, extend);
    }

    pub fn move_down(&mut self, extend: bool) {
        let (line, col) = line_col(&self.text, self.cursor);
        let ranges = line_ranges(&self.text);
        if line + 1 >= ranges.len() {
            self.move_to(self.text.len(), extend);
            return;
        }
        let (start, end) = ranges[line + 1];
        let target = byte_at_col(&self.text, start, end, col);
        self.move_to(target, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        let (line, _) = line_col(&self.text, self.cursor);
        let (start, _) = line_ranges(&self.text)[line];
        self.move_to(start, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let (line, _) = line_col(&self.text, self.cursor);
        let (_, end) = line_ranges(&self.text)[line];
        self.move_to(end, extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    /// Places the cursor at a UTF-8 byte offset (clamped and snapped to a valid char boundary),
    /// clearing any active selection.
    pub fn set_cursor(&mut self, pos: usize) {
        let mut p = pos.min(self.text.len());
        while p > 0 && !self.text.is_char_boundary(p) {
            p -= 1;
        }
        self.cursor = p;
        self.anchor = None;
        self.coalesce_undo = false;
    }

    /// Places the cursor at the start of a 0-based logical line (clamped to the last line).
    pub fn set_cursor_line(&mut self, zero_based_line: usize) {
        let ranges = line_ranges(&self.text);
        if ranges.is_empty() {
            self.set_cursor(0);
            return;
        }
        let idx = zero_based_line.min(ranges.len() - 1);
        self.set_cursor(ranges[idx].0);
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = pos.min(self.text.len());
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = pos;
        self.coalesce_undo = false;
    }

    /// Returns 1-based `(line, column)` of the cursor in logical lines/characters.
    pub fn cursor_line_col(&self) -> (usize, usize) {
        let (line, col) = line_col(&self.text, self.cursor);
        (line + 1, col + 1)
    }
}
