//! In-Place Inline Markdown Note Editor directly inside `note_view`.
//!
//! Backed by `crate::ui::composer::MultiLineComposer`, featuring:
//! - 3-mode editing cycled via `Ctrl+M` or the header pill (`[Render]` → `[Live]` → `[Src]`):
//!   - **Rendered** (default, `[Render]`): full WYSIWYG editing where even the active line stays
//!     richly rendered (styled headings hiding `# `, `☐`/`☑` tasks, `• ` bullets, `┃ ` blockquotes,
//!     hidden inline delimiters for `**bold**`, `*italic*`, `` `code` ``, `~~strike~~`, `==highlight==`,
//!     `[[wikilink]]`, `#tag`) with exact ASCII + Korean/CJK cursor projection, delimiter-skipping arrows,
//!     and 1-keypress prefix unwrap / orphan delimiter cleanup
//!   - **Live Preview** (`[Live]`): inactive lines render rich Markdown while the active line reveals
//!     raw syntax-highlighted Markdown
//!   - **Source** (`[Src]`): raw syntax-highlighted Markdown across all lines
//! - Compact 1-line inline edit header bar with live status (`✓ Live Saved` / `● Editing...` / `⚠ Error`),
//!   clickable pills (`[Render]`/`[Live]`/`[Src]`, `[✓ Done]`, `[Ctrl+S Save]`, `[Ext $EDITOR]`), and `Ln X, Col Y`
//! - Mouse click-to-place cursor (accurate across Rendered, LivePreview, and Source layouts), mouse wheel scrolling
//!   + vertical scrollbar, UTF-8/Korean input, Tab (2 spaces), clipboard paste, and Undo/Redo
//! - 250ms debounced auto-save state tracking (`dirty`, `dirty_since`).

mod cursor;
pub(crate) mod highlight;
pub(crate) mod layout;
pub(crate) mod live_inline;
mod live_preview;
mod render;

#[cfg(test)]
mod tests;

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use ratatui::layout::Rect;

use self::layout::EditorVisualLayout;
use crate::{ui::composer::MultiLineComposer, vault::fs::content_sha256_bytes};
/// Debounce window before automatically flushing inline edits to disk + SQLite.
pub const INLINE_AUTOSAVE_DEBOUNCE_MS: u64 = 250;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorMode {
    #[default]
    Rendered,
    LivePreview,
    Source,
}

impl EditorMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Rendered => Self::LivePreview,
            Self::LivePreview => Self::Source,
            Self::Source => Self::Rendered,
        }
    }

    pub fn pill_label(self) -> &'static str {
        match self {
            Self::Rendered => "[Render]",
            Self::LivePreview => "[Live]",
            Self::Source => "[Src]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalConflict {
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSaveStatus {
    Saved,
    Editing,
    Conflict(ExternalConflict),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineEditEvent {
    TextChanged,
    CursorOrScrollChanged,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LayoutCacheKey {
    text_gen: u64,
    width: usize,
    mode: EditorMode,
    cursor_line: usize,
    selection: Option<(usize, usize)>,
    theme_key: (
        ratatui::style::Color,
        ratatui::style::Color,
        ratatui::style::Color,
    ),
}

#[derive(Debug, Clone)]
struct CachedVisualLayout {
    key: LayoutCacheKey,
    layout: Rc<EditorVisualLayout>,
}

#[derive(Debug, Clone)]
pub struct InlineNoteEditor {
    pub note_path: String,
    pub note_title: String,
    pub base_content_hash: [u8; 32],
    pub external_conflict: Option<ExternalConflict>,
    pub mode: EditorMode,
    /// When `true` (entered by clicking directly in `note_view`), `note_view` keeps rendering
    /// the surrounding note and edits only the active block in place with zero layout shift.
    pub in_place: bool,
    pub(crate) body_start_line_0b: usize,
    pub(crate) in_place_visual_rows: Vec<layout::VisualRow>,
    pub composer: MultiLineComposer,
    pub scroll_y: u16,
    pub follow_cursor: bool,
    pub last_viewport_height: u16,
    pub last_editor_area: Rect,
    pub last_content_width: u16,
    pub dirty: bool,
    pub has_edited: bool,
    pub dirty_since: Option<Instant>,
    pub save_status: InlineSaveStatus,
    layout_cache: Option<CachedVisualLayout>,
}

impl InlineNoteEditor {
    pub fn new(
        note_path: impl Into<String>,
        note_title: impl Into<String>,
        raw_markdown: &str,
        initial_scroll_y: u16,
    ) -> Self {
        let base_content_hash = content_sha256_bytes(raw_markdown.as_bytes());
        Self::with_base_hash(
            note_path,
            note_title,
            raw_markdown,
            base_content_hash,
            initial_scroll_y,
        )
    }

    pub fn with_base_hash(
        note_path: impl Into<String>,
        note_title: impl Into<String>,
        raw_markdown: &str,
        base_content_hash: [u8; 32],
        initial_scroll_y: u16,
    ) -> Self {
        let mut composer = MultiLineComposer::new();
        composer.load_text_preserving_line_endings(raw_markdown);
        if initial_scroll_y > 0 {
            composer.set_cursor_line(initial_scroll_y as usize);
        }
        let mut editor = Self {
            note_path: note_path.into(),
            note_title: note_title.into(),
            base_content_hash,
            external_conflict: None,
            mode: EditorMode::default(),
            in_place: false,
            body_start_line_0b: 0,
            in_place_visual_rows: Vec::new(),
            composer,
            scroll_y: initial_scroll_y,
            follow_cursor: initial_scroll_y == 0,
            last_viewport_height: 20,
            last_editor_area: Rect::default(),
            last_content_width: 72,
            dirty: false,
            has_edited: false,
            dirty_since: None,
            save_status: InlineSaveStatus::Saved,
            layout_cache: None,
        };
        editor.snap_cursor_out_of_block_prefix();
        editor
    }

    /// Returns `true` when the editor replaces the full `note_view` canvas (entered via `e`/`i`
    /// or toggled to raw `Source` mode). In-place `Rendered`/`LivePreview` sessions keep
    /// `note_view` rendering sibling blocks around the active block.
    pub fn uses_full_canvas(&self) -> bool {
        !self.in_place || self.mode == EditorMode::Source
    }

    pub fn toggle_mode(&mut self) -> EditorMode {
        self.mode = self.mode.toggle();
        self.in_place_visual_rows.clear();
        if self.mode == EditorMode::Rendered {
            self.snap_cursor_out_of_block_prefix();
        }
        self.follow_cursor = true;
        self.mode
    }

    /// Cleanly reloads editor text from disk after an external modification (when buffer is clean).
    pub fn reload_from_disk(&mut self, raw_markdown: &str, disk_hash: [u8; 32]) {
        let (prev_line, _) = self.cursor_line_col();
        let prev_scroll = self.scroll_y;
        self.base_content_hash = disk_hash;
        self.external_conflict = None;
        self.in_place_visual_rows.clear();
        self.composer
            .load_text_preserving_line_endings(raw_markdown);
        if prev_line > 1 {
            self.composer.set_cursor_line(prev_line - 1);
        }
        self.snap_cursor_out_of_block_prefix();
        self.scroll_y = prev_scroll;
        self.dirty = false;
        self.dirty_since = None;
        self.save_status = InlineSaveStatus::Saved;
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.has_edited = true;
        self.in_place_visual_rows.clear();
        if let Some(conflict) = self.external_conflict.clone() {
            // Keep autosave paused while an external conflict is active.
            self.dirty_since = None;
            self.save_status = InlineSaveStatus::Conflict(conflict);
        } else {
            self.dirty_since = Some(Instant::now());
            self.save_status = InlineSaveStatus::Editing;
        }
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
        self.dirty_since = None;
        self.external_conflict = None;
        self.save_status = InlineSaveStatus::Saved;
    }

    pub fn mark_saved_with_hash(&mut self, hash: [u8; 32]) {
        self.base_content_hash = hash;
        self.mark_saved();
    }

    pub fn mark_conflict(&mut self, conflict: ExternalConflict) {
        self.external_conflict = Some(conflict.clone());
        self.dirty_since = None;
        self.save_status = InlineSaveStatus::Conflict(conflict);
    }

    pub fn mark_error(&mut self, err: impl Into<String>) {
        self.dirty_since = None;
        self.save_status = InlineSaveStatus::Error(err.into());
    }

    pub fn next_autosave_deadline(&self) -> Option<Instant> {
        if self.dirty
            && self.external_conflict.is_none()
            && !matches!(self.save_status, InlineSaveStatus::Error(_))
        {
            self.dirty_since
                .map(|t| t + Duration::from_millis(INLINE_AUTOSAVE_DEBOUNCE_MS))
        } else {
            None
        }
    }

    pub fn is_autosave_due(&self) -> bool {
        self.dirty
            && self.external_conflict.is_none()
            && self
                .dirty_since
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(INLINE_AUTOSAVE_DEBOUNCE_MS))
    }

    /// Serializes the edited buffer with its per-line endings.
    pub fn disk_markdown(&self) -> String {
        self.composer.text_with_line_endings()
    }
}
