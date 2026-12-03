//! Reusable multiline soft-wrapped Markdown editor: UTF-8 char-boundary
//! cursor/selection/undo/redo, clipboard image staging (`cid:` inline images),
//! and external `$EDITOR` editing.

mod cursor;
mod layout;
mod media;
#[cfg(test)]
mod tests;

use std::{collections::VecDeque, ops::Range};

use crate::{
    img_preview::{self, RenderedTerminalImage},
    models::InlineImageUpload,
};

pub use layout::{normalize, slice_display_window, text_layout, truncate_display};
pub(crate) use media::run_editor_command;
pub use media::{encode_rgba_to_png, read_clipboard_image_png, save_clipboard_rgba_to_temp_png};

use layout::{next_boundary, prev_boundary};

const MAX_UNDO: usize = 200;

#[derive(Debug, Clone, Default)]
struct EditDelta {
    start: usize,
    removed: String,
    inserted: String,
    cursor: usize,
    endings: Option<LineEndingEdit>,
}

#[derive(Debug, Clone, Copy)]
enum LineEnding {
    Lf,
    CrLf,
    Cr,
}

impl LineEnding {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

#[derive(Debug, Clone)]
struct LineEndings {
    default: LineEnding,
    values: Vec<LineEnding>,
}

#[derive(Debug, Clone)]
struct LineEndingEdit {
    index: usize,
    removed: Vec<LineEnding>,
    inserted_count: usize,
}

/// Alias used by in-terminal Markdown editors (e.g. `InlineNoteEditor`).
pub type MultiLineComposer = ComposerState;

#[derive(Debug, Clone)]
pub struct ComposerState {
    text: String,
    text_gen: u64,
    line_endings: Option<LineEndings>,
    cursor: usize,
    pub pending_images: Vec<InlineImageUpload>,
    pub pending_preview: Option<RenderedTerminalImage>,
    pub last_inner_width: u16,
    anchor: Option<usize>,
    undo: VecDeque<EditDelta>,
    redo: Vec<EditDelta>,
    /// The newest undo entry is a typing run that the next typed char/backspace may extend.
    coalesce_undo: bool,
}

impl PartialEq for ComposerState {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.cursor == other.cursor
            && self.pending_images.len() == other.pending_images.len()
    }
}

impl Eq for ComposerState {}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            text_gen: 0,
            line_endings: None,
            cursor: 0,
            pending_images: Vec::new(),
            pending_preview: None,
            last_inner_width: 72,
            anchor: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            coalesce_undo: false,
        }
    }
}

impl ComposerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn text_gen(&self) -> u64 {
        self.text_gen
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.pending_images.is_empty()
    }

    // ------------------------------------------------------------------
    // Editing
    // ------------------------------------------------------------------

    pub fn insert_char(&mut self, ch: char) {
        if ch == '\r' {
            return;
        }
        let mut buf = [0u8; 4];
        self.insert_replacing_selection(ch.encode_utf8(&mut buf));
    }

    pub fn insert_str(&mut self, value: &str) {
        let value = normalize(value);
        if value.is_empty() {
            return;
        }
        self.insert_replacing_selection(&value);
    }

    fn insert_replacing_selection(&mut self, value: &str) {
        if let Some((start, end)) = self.selection_range() {
            self.apply_replace(start..end, value, start + value.len());
        } else {
            self.insert_at(self.cursor, value);
        }
    }

    pub fn newline(&mut self) {
        self.insert_char('\n');
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let Some(prev) = prev_boundary(&self.text, self.cursor) else {
            return;
        };
        self.delete_range(prev..self.cursor);
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        if let Some(next) = next_boundary(&self.text, self.cursor) {
            self.delete_range(self.cursor..next);
        }
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let pos = self.cursor.min(self.text.len());
        if pos == 0 {
            return;
        }
        let head = &self.text[..pos];
        let mut idx = head.len();
        while let Some((p, ch)) = head[..idx].char_indices().next_back() {
            if ch.is_whitespace() && ch != '\n' {
                idx = p;
            } else {
                break;
            }
        }
        if idx == head.len() {
            if let Some((p, '\n')) = head.char_indices().next_back() {
                self.delete_range(p..pos);
                return;
            }
        }
        while let Some((p, ch)) = head[..idx].char_indices().next_back() {
            if !ch.is_whitespace() {
                idx = p;
            } else {
                break;
            }
        }
        if idx < pos {
            self.delete_range(idx..pos);
        }
    }

    pub fn clear(&mut self) {
        if self.text.is_empty() && self.pending_images.is_empty() {
            return;
        }
        self.apply_replace(0..self.text.len(), "", 0);
        self.pending_images.clear();
        self.pending_preview = None;
    }

    pub fn stage_inline_image(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
        file_name: Option<String>,
    ) -> String {
        let preview = img_preview::decode_and_render_halfblocks(&bytes, 24, 5, (20, 22, 26)).ok();
        self.stage_inline_image_with_preview(bytes, mime_type, file_name, preview)
    }

    pub fn stage_inline_image_with_preview(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
        file_name: Option<String>,
        preview: Option<RenderedTerminalImage>,
    ) -> String {
        self.pending_preview = preview;
        let idx = self.pending_images.len() + 1;
        let temp_id = idx.to_string();
        let content_id = format!("inline-img-{idx}@obsidian-cli");
        let name = file_name.unwrap_or_else(|| format!("screenshot-{idx}.png"));
        self.pending_images.push(InlineImageUpload {
            temp_id,
            mime_type: mime_type.to_string(),
            bytes,
            file_name: Some(name),
        });
        content_id
    }

    pub fn load_text(&mut self, value: &str) {
        self.load_text_cursor_start(value);
        self.cursor = self.text.len();
    }

    pub fn load_text_cursor_start(&mut self, value: &str) {
        self.text = normalize(value);
        self.text_gen = self.text_gen.wrapping_add(1);
        self.line_endings = None;
        self.cursor = 0;
        self.anchor = None;
        self.undo.clear();
        self.redo.clear();
        self.coalesce_undo = false;
    }

    pub fn load_text_preserving_line_endings(&mut self, value: &str) {
        self.load_text_cursor_start(value);
        let mut bytes = value.bytes().peekable();
        let mut values = Vec::new();
        while let Some(byte) = bytes.next() {
            match byte {
                b'\r' if bytes.next_if_eq(&b'\n').is_some() => values.push(LineEnding::CrLf),
                b'\r' => values.push(LineEnding::Cr),
                b'\n' => values.push(LineEnding::Lf),
                _ => {}
            }
        }
        let default = if value.contains("\r\n") {
            LineEnding::CrLf
        } else {
            values.first().copied().unwrap_or(LineEnding::Lf)
        };
        self.line_endings = Some(LineEndings { default, values });
    }

    pub fn text_with_line_endings(&self) -> String {
        let Some(endings) = &self.line_endings else {
            return self.text.clone();
        };
        let mut output = String::with_capacity(self.text.len());
        let mut lines = self.text.split('\n');
        output.push_str(lines.next().unwrap_or_default());
        for (ending, line) in endings.values.iter().zip(lines) {
            output.push_str(ending.as_str());
            output.push_str(line);
        }
        output
    }

    fn insert_at(&mut self, pos: usize, value: &str) {
        if value.is_empty() || pos > self.text.len() || !self.text.is_char_boundary(pos) {
            return;
        }
        self.apply_replace(pos..pos, value, pos + value.len());
    }

    fn delete_range(&mut self, range: Range<usize>) {
        if range.start >= range.end {
            return;
        }
        let cursor_after = range.start;
        self.apply_replace(range, "", cursor_after);
    }

    /// Deletes an exact UTF-8 byte range as a single undoable edit, placing cursor at `range.start`.
    pub fn delete_byte_range(&mut self, range: Range<usize>) {
        if range.start < range.end
            && range.end <= self.text.len()
            && self.text.is_char_boundary(range.start)
            && self.text.is_char_boundary(range.end)
        {
            self.delete_range(range);
        }
    }

    fn apply_replace(&mut self, range: Range<usize>, inserted: &str, cursor_after: usize) {
        debug_assert!(self.text.get(range.start..range.end).is_some());
        let removed = self.text[range.start..range.end].to_string();
        let cursor_before = self.cursor;
        let start = range.start;
        let endings = self.line_endings.as_mut().and_then(|endings| {
            let removed_count = removed.matches('\n').count();
            let inserted_count = inserted.matches('\n').count();
            if removed_count == inserted_count {
                return None;
            }
            let index = self.text[..start].matches('\n').count();
            let removed = endings
                .values
                .splice(
                    index..index + removed_count,
                    std::iter::repeat_n(endings.default, inserted_count),
                )
                .collect();
            Some(LineEndingEdit {
                index,
                removed,
                inserted_count,
            })
        });
        self.text.replace_range(range, inserted);
        self.text_gen = self.text_gen.wrapping_add(1);
        self.cursor = cursor_after;
        self.anchor = None;
        self.record_delta(EditDelta {
            start,
            removed,
            inserted: inserted.to_string(),
            cursor: cursor_before,
            endings,
        });
    }

    // ------------------------------------------------------------------
    // Undo / Redo
    // ------------------------------------------------------------------

    fn record_delta(&mut self, delta: EditDelta) {
        self.redo.clear();
        let typed = (delta.removed.is_empty() && is_single_char(&delta.inserted))
            || (delta.inserted.is_empty() && is_single_char(&delta.removed));
        let merged = typed
            && self.coalesce_undo
            && self
                .undo
                .back_mut()
                .is_some_and(|last| merge_typed(last, &delta));
        self.coalesce_undo = typed;
        if merged {
            return;
        }
        self.undo.push_back(delta);
        if self.undo.len() > MAX_UNDO {
            self.undo.pop_front();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(mut delta) = self.undo.pop_back() else {
            return false;
        };
        let end = delta.start + delta.inserted.len();
        debug_assert_eq!(
            self.text.get(delta.start..end),
            Some(delta.inserted.as_str())
        );
        let redo_cursor = self.cursor;
        self.coalesce_undo = false;
        self.text.replace_range(delta.start..end, &delta.removed);
        self.text_gen = self.text_gen.wrapping_add(1);
        if let (Some(endings), Some(edit)) = (&mut self.line_endings, &delta.endings) {
            endings.values.splice(
                edit.index..edit.index + edit.inserted_count,
                edit.removed.iter().copied(),
            );
        }
        self.restore_cursor(delta.cursor);
        delta.cursor = redo_cursor;
        self.redo.push(delta);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut delta) = self.redo.pop() else {
            return false;
        };
        let end = delta.start + delta.removed.len();
        debug_assert_eq!(
            self.text.get(delta.start..end),
            Some(delta.removed.as_str())
        );
        let undo_cursor = self.cursor;
        self.coalesce_undo = false;
        self.text.replace_range(delta.start..end, &delta.inserted);
        self.text_gen = self.text_gen.wrapping_add(1);
        if let (Some(endings), Some(edit)) = (&mut self.line_endings, &delta.endings) {
            endings.values.splice(
                edit.index..edit.index + edit.removed.len(),
                std::iter::repeat_n(endings.default, edit.inserted_count),
            );
        }
        self.restore_cursor(delta.cursor);
        delta.cursor = undo_cursor;
        self.undo.push_back(delta);
        true
    }

    fn restore_cursor(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor = self.cursor.saturating_sub(1);
        }
        self.anchor = None;
    }
}

fn is_single_char(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c != '\n') && chars.next().is_none()
}

/// Extends a typing run with one adjacent typed char or backspace unless the edit crosses from
/// whitespace into a new word, so one Undo removes a word (deterministic, no timers).
fn merge_typed(last: &mut EditDelta, delta: &EditDelta) -> bool {
    let starts_word = |prev: Option<char>, next: &str| {
        prev.is_some_and(char::is_whitespace) && !next.starts_with(char::is_whitespace)
    };
    if last.removed.is_empty()
        && delta.removed.is_empty()
        && delta.start == last.start + last.inserted.len()
    {
        if starts_word(last.inserted.chars().next_back(), &delta.inserted) {
            return false;
        }
        last.inserted.push_str(&delta.inserted);
        true
    } else if last.inserted.is_empty()
        && delta.inserted.is_empty()
        && delta.start + delta.removed.len() == last.start
    {
        if starts_word(last.removed.chars().next(), &delta.removed) {
            return false;
        }
        last.removed.insert_str(0, &delta.removed);
        last.start = delta.start;
        true
    } else {
        false
    }
}
