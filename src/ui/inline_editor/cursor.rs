use ratatui::layout::Position;

use super::{
    highlight::{build_line_context, find_logical_line, LogicalLineKind},
    layout::{
        build_visual_layout, byte_at_display_col, byte_at_live_segments, project_cursor_in_rows,
        rendered_block_prefix_range, rendered_line_content_start, rendered_visual_col,
    },
    live_preview::build_live_segments,
    EditorMode, InlineEditEvent, InlineNoteEditor,
};
use crate::ui::{action::Action, theme::Theme};

impl InlineNoteEditor {
    pub fn cursor_line_col(&self) -> (usize, usize) {
        self.composer.cursor_line_col()
    }

    /// Places the cursor on a 0-based logical line at the UTF-8 byte corresponding to
    /// `display_col` (respecting hidden Markdown delimiters in `Rendered` and `LivePreview` modes).
    pub fn place_cursor_at_logical_line_col(&mut self, zero_based_line: usize, display_col: usize) {
        let text = self.composer.text();
        let ctx = build_line_context(text);
        if ctx.is_empty() {
            self.composer.set_cursor(0);
            self.follow_cursor = true;
            return;
        }
        let line_idx = zero_based_line.min(ctx.len().saturating_sub(1));
        let info = &ctx[line_idx];
        let new_pos = if display_col == 0 {
            if self.mode == EditorMode::Rendered {
                rendered_line_content_start(text, info)
            } else {
                info.start
            }
        } else if matches!(self.mode, EditorMode::Rendered | EditorMode::LivePreview) {
            let dummy_theme = Theme::no_color();
            let line_text = text.get(info.start..info.end).unwrap_or("");
            let segs = build_live_segments(
                line_text,
                info.start,
                info.kind,
                self.last_content_width.max(1) as usize,
                &dummy_theme,
            );
            byte_at_live_segments(
                &segs,
                info.end,
                display_col,
                self.mode == EditorMode::Rendered,
            )
        } else {
            byte_at_display_col(text, info.start, info.end, display_col)
        };
        self.composer.set_cursor(new_pos);
        self.follow_cursor = true;
    }

    pub(crate) fn snap_cursor_out_of_block_prefix(&mut self) {
        if self.mode != EditorMode::Rendered {
            return;
        }
        let text = self.composer.text();
        let cur = self.composer.cursor();
        let ctx = build_line_context(text);
        if let Some(info) = find_logical_line(&ctx, cur) {
            if let Some((prefix_start, content_start)) = rendered_block_prefix_range(text, info) {
                if cur >= prefix_start && cur < content_start {
                    self.composer.set_cursor(content_start);
                }
            }
        }
    }

    fn move_home_rendered(&mut self) {
        let text = self.composer.text();
        let ctx = build_line_context(text);
        if let Some(info) = find_logical_line(&ctx, self.composer.cursor()) {
            let target = rendered_line_content_start(text, info);
            self.composer.set_cursor(target);
        } else {
            self.composer.move_home(false);
        }
    }

    fn try_unwrap_block_prefix_on_backspace(&mut self) -> bool {
        if self.composer.has_selection() {
            return false;
        }
        let text = self.composer.text();
        let cur = self.composer.cursor();
        let ctx = build_line_context(text);
        let Some(info) = find_logical_line(&ctx, cur) else {
            return false;
        };
        let Some((prefix_start, content_start)) = rendered_block_prefix_range(text, info) else {
            return false;
        };
        if cur == content_start && prefix_start < content_start {
            self.composer.delete_byte_range(prefix_start..content_start);
            return true;
        }
        false
    }

    fn cleanup_empty_inline_delimiters(&mut self) {
        loop {
            let text = self.composer.text();
            let cur = self.composer.cursor();
            let ctx = build_line_context(text);
            let is_normal = find_logical_line(&ctx, cur)
                .is_some_and(|info| info.kind == LogicalLineKind::Normal);
            if !is_normal {
                break;
            }
            let before = &text[..cur];
            let after = &text[cur..];

            let matched = [
                ("***", "***"),
                ("**", "**"),
                ("~~", "~~"),
                ("==", "=="),
                ("![[", "]]"),
                ("[[", "]]"),
            ]
            .into_iter()
            .find(|&(open, close)| before.ends_with(open) && after.starts_with(close))
            .or_else(|| {
                if before.ends_with('`')
                    && after.starts_with('`')
                    && !before.ends_with("``")
                    && !after.starts_with("``")
                {
                    Some(("`", "`"))
                } else {
                    None
                }
            });

            if let Some((open, close)) = matched {
                let start = cur - open.len();
                let end = cur + close.len();
                self.composer.delete_byte_range(start..end);
            } else {
                break;
            }
        }
    }

    fn move_left_rendered(&mut self) {
        if self.composer.has_selection() {
            self.composer.move_left(false);
            return;
        }
        let start_pos = self.composer.cursor();
        if start_pos == 0 {
            return;
        }
        let text = self.composer.text().to_string();
        let ctx = build_line_context(&text);
        let line_idx = ctx
            .partition_point(|info| info.end < start_pos)
            .min(ctx.len().saturating_sub(1));
        let info = &ctx[line_idx];
        let dummy_theme = Theme::no_color();
        let line_slice = text.get(info.start..info.end).unwrap_or("");
        let segs = build_live_segments(
            line_slice,
            info.start,
            info.kind,
            self.last_content_width.max(1) as usize,
            &dummy_theme,
        );
        let start_col = rendered_visual_col(&segs, start_pos);

        let mut pos = start_pos;
        loop {
            if pos == 0 {
                let content_start = rendered_line_content_start(&text, info);
                if start_pos <= content_start {
                    self.composer.set_cursor(content_start);
                } else {
                    self.composer.set_cursor(0);
                }
                return;
            }
            pos = text[..pos]
                .char_indices()
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0);
            if pos < info.start {
                self.composer.set_cursor(pos);
                return;
            }
            if rendered_visual_col(&segs, pos) != start_col {
                self.composer.set_cursor(pos);
                return;
            }
        }
    }

    fn move_right_rendered(&mut self) {
        if self.composer.has_selection() {
            self.composer.move_right(false);
            return;
        }
        let start_pos = self.composer.cursor();
        let text = self.composer.text().to_string();
        if start_pos >= text.len() {
            return;
        }
        let ctx = build_line_context(&text);
        let line_idx = ctx
            .partition_point(|info| info.end < start_pos)
            .min(ctx.len().saturating_sub(1));
        let info = &ctx[line_idx];
        let dummy_theme = Theme::no_color();
        let line_slice = text.get(info.start..info.end).unwrap_or("");
        let segs = build_live_segments(
            line_slice,
            info.start,
            info.kind,
            self.last_content_width.max(1) as usize,
            &dummy_theme,
        );
        let start_col = rendered_visual_col(&segs, start_pos);

        let mut pos = start_pos;
        loop {
            if pos >= text.len() {
                self.composer.set_cursor(text.len());
                return;
            }
            let ch_len = text[pos..].chars().next().map(char::len_utf8).unwrap_or(1);
            pos += ch_len;
            if pos > info.end {
                if let Some(next_info) = ctx.get(line_idx + 1) {
                    let target = rendered_line_content_start(&text, next_info);
                    self.composer.set_cursor(target);
                } else {
                    self.composer.set_cursor(pos);
                }
                return;
            }
            if rendered_visual_col(&segs, pos) != start_col {
                self.composer.set_cursor(pos);
                return;
            }
        }
    }

    fn clamp_cursor_to_in_place_body(&mut self) {
        if !self.in_place || self.body_start_line_0b == 0 {
            return;
        }
        let text = self.composer.text();
        let ctx = build_line_context(text);
        if let Some(body_info) = ctx.get(self.body_start_line_0b) {
            if self.composer.cursor() < body_info.start {
                let target = if self.mode == EditorMode::Rendered {
                    rendered_line_content_start(text, body_info)
                } else {
                    body_info.start
                };
                self.composer.set_cursor(target);
            }
        }
    }

    fn move_vertical_in_place(&mut self, dir: isize) -> bool {
        if !self.in_place || self.mode == EditorMode::Source || self.in_place_visual_rows.is_empty()
        {
            return false;
        }
        let text = self.composer.text();
        let (cur_row, cur_col) =
            project_cursor_in_rows(text, &self.in_place_visual_rows, self.composer.cursor());
        let next_row = cur_row as isize + dir;
        if next_row < 0 || next_row >= self.in_place_visual_rows.len() as isize {
            return false;
        }
        let vrow = &self.in_place_visual_rows[next_row as usize];
        let new_pos = if let Some((start, end)) = vrow.raw_slice {
            byte_at_display_col(text, start, end, cur_col)
        } else {
            byte_at_live_segments(
                &vrow.live_segs,
                vrow.raw_line_end,
                cur_col,
                self.mode == EditorMode::Rendered,
            )
        };
        self.composer.set_cursor(new_pos);
        self.snap_cursor_out_of_block_prefix();
        true
    }

    pub fn handle_edit_action(&mut self, action: &Action) -> InlineEditEvent {
        match action {
            Action::ToggleEditorMode => {
                self.toggle_mode();
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::Input(ch) => {
                self.composer.insert_char(*ch);
                self.follow_cursor = true;
                self.mark_dirty();
                InlineEditEvent::TextChanged
            }
            Action::Activate | Action::Newline => {
                self.composer.newline();
                self.follow_cursor = true;
                self.mark_dirty();
                InlineEditEvent::TextChanged
            }
            Action::Backspace => {
                if self.mode == EditorMode::Rendered && self.try_unwrap_block_prefix_on_backspace()
                {
                    self.follow_cursor = true;
                    self.mark_dirty();
                    return InlineEditEvent::TextChanged;
                }
                let before = self.composer.text().len();
                let before_cursor = self.composer.cursor();
                self.composer.backspace();
                if self.mode == EditorMode::Rendered && self.composer.text().len() != before {
                    self.cleanup_empty_inline_delimiters();
                }
                self.follow_cursor = true;
                if self.composer.text().len() != before || self.composer.cursor() != before_cursor {
                    self.mark_dirty();
                    InlineEditEvent::TextChanged
                } else {
                    InlineEditEvent::CursorOrScrollChanged
                }
            }
            Action::Delete => {
                let before = self.composer.text().len();
                self.composer.delete_forward();
                if self.mode == EditorMode::Rendered && self.composer.text().len() != before {
                    self.cleanup_empty_inline_delimiters();
                }
                self.follow_cursor = true;
                if self.composer.text().len() != before {
                    self.mark_dirty();
                    InlineEditEvent::TextChanged
                } else {
                    InlineEditEvent::CursorOrScrollChanged
                }
            }
            Action::Tab => {
                self.composer.insert_str("  ");
                self.follow_cursor = true;
                self.mark_dirty();
                InlineEditEvent::TextChanged
            }
            Action::Paste(text) => {
                if !text.is_empty() {
                    self.composer.insert_str(text);
                    self.follow_cursor = true;
                    self.mark_dirty();
                    InlineEditEvent::TextChanged
                } else {
                    InlineEditEvent::CursorOrScrollChanged
                }
            }
            Action::Undo => {
                self.follow_cursor = true;
                if self.composer.undo() {
                    self.mark_dirty();
                    InlineEditEvent::TextChanged
                } else {
                    InlineEditEvent::CursorOrScrollChanged
                }
            }
            Action::Redo => {
                self.follow_cursor = true;
                if self.composer.redo() {
                    self.mark_dirty();
                    InlineEditEvent::TextChanged
                } else {
                    InlineEditEvent::CursorOrScrollChanged
                }
            }
            Action::CursorLeft | Action::MoveLeft => {
                if self.mode == EditorMode::Rendered {
                    self.move_left_rendered();
                } else {
                    self.composer.move_left(false);
                }
                self.clamp_cursor_to_in_place_body();
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::CursorRight | Action::MoveRight => {
                if self.mode == EditorMode::Rendered {
                    self.move_right_rendered();
                } else {
                    self.composer.move_right(false);
                }
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::CursorUp | Action::MoveUp => {
                if !self.move_vertical_in_place(-1) {
                    self.composer.move_up(false);
                    self.snap_cursor_out_of_block_prefix();
                    self.clamp_cursor_to_in_place_body();
                }
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::CursorDown | Action::MoveDown => {
                if !self.move_vertical_in_place(1) {
                    self.composer.move_down(false);
                    self.snap_cursor_out_of_block_prefix();
                }
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::CursorHome => {
                if self.mode == EditorMode::Rendered {
                    self.move_home_rendered();
                } else {
                    self.composer.move_home(false);
                }
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::CursorEnd => {
                self.composer.move_end(false);
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::PageUp => {
                let steps = self.last_viewport_height.saturating_sub(2).max(5);
                for _ in 0..steps {
                    self.composer.move_up(false);
                }
                self.snap_cursor_out_of_block_prefix();
                self.clamp_cursor_to_in_place_body();
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::PageDown => {
                let steps = self.last_viewport_height.saturating_sub(2).max(5);
                for _ in 0..steps {
                    self.composer.move_down(false);
                }
                self.snap_cursor_out_of_block_prefix();
                self.follow_cursor = true;
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::MouseScrollUp { .. } => {
                self.follow_cursor = false;
                self.scroll_y = self.scroll_y.saturating_sub(3);
                InlineEditEvent::CursorOrScrollChanged
            }
            Action::MouseScrollDown { .. } => {
                self.follow_cursor = false;
                self.scroll_y = self.scroll_y.saturating_add(3);
                InlineEditEvent::CursorOrScrollChanged
            }
            _ => InlineEditEvent::Ignored,
        }
    }

    /// Places the cursor at the UTF-8 byte position corresponding to terminal screen `(col, row)`,
    /// handling Rendered, LivePreview (with hidden Markdown delimiters), and Source visual rows.
    pub fn place_cursor_at_screen_pos(&mut self, col: u16, row: u16) -> bool {
        if !self.last_editor_area.contains(Position::new(col, row)) {
            return false;
        }
        let rel_row = (row - self.last_editor_area.y) as usize;
        let target_col = (col - self.last_editor_area.x) as usize;
        let width = self.last_content_width.max(1) as usize;
        let text = self.composer.text();
        let dummy_theme = Theme::no_color();
        let layout = build_visual_layout(
            text,
            width,
            self.composer.cursor(),
            self.mode,
            self.composer.selection_range(),
            &dummy_theme,
        );

        let visual_idx = (self.scroll_y as usize).saturating_add(rel_row);
        let new_pos = if visual_idx >= layout.rows.len() {
            text.len()
        } else {
            let vrow = &layout.rows[visual_idx];
            if let Some((start, end)) = vrow.raw_slice {
                byte_at_display_col(text, start, end, target_col)
            } else {
                byte_at_live_segments(
                    &vrow.live_segs,
                    vrow.raw_line_end,
                    target_col,
                    self.mode == EditorMode::Rendered,
                )
            }
        };
        self.composer.set_cursor(new_pos);
        self.follow_cursor = true;
        true
    }
}
