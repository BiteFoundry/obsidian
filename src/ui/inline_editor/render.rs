use std::rc::Rc;

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use super::{
    highlight::highlight_visual_slice,
    layout::{build_visual_layout, project_cursor_in_layout, render_live_visual_row},
    CachedVisualLayout, EditorMode, ExternalConflict, InlineNoteEditor, InlineSaveStatus,
    LayoutCacheKey,
};
use crate::ui::{
    composer::truncate_display,
    hitmap::{ButtonId, HitMap, HitTarget},
    theme::Theme,
};

impl InlineNoteEditor {
    /// Renders the 1-line inline edit header bar + LivePreview/Source Markdown directly
    /// inside `note_view`'s `content_area`, returning the live terminal cursor `(x, y)` if visible.
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        content_area: Rect,
        theme: &Theme,
        hitmap: &mut HitMap,
    ) -> Option<(u16, u16)> {
        if content_area.width < 10 || content_area.height < 2 {
            return None;
        }

        // 1. Compact 1-line inline edit header bar at top of `content_area`
        let header_rect = Rect::new(content_area.x, content_area.y, content_area.width, 1);
        self.draw_header_bar(frame, header_rect, theme, hitmap);

        // 2. Editable Markdown body below header
        let body_y = content_area.y.saturating_add(1);
        let body_h = content_area.height.saturating_sub(1);
        if body_h == 0 {
            return None;
        }
        self.last_viewport_height = body_h;

        let cursor = self.composer.cursor();
        let selection = self.composer.selection_range();

        // Reserve 1 column for the right vertical scrollbar upfront so `draw()` builds
        // the visual layout at most once per frame (never twice) and caches across frames.
        let content_w = if content_area.width > 3 {
            content_area.width.saturating_sub(1)
        } else {
            content_area.width
        };
        self.last_content_width = content_w;
        self.composer.last_inner_width = content_w;
        let text = self.composer.text();
        let width_usize = content_w.max(1) as usize;
        let (cursor_line_1b, _) = self.composer.cursor_line_col();
        let key_cursor_line = if self.mode == EditorMode::LivePreview {
            cursor_line_1b
        } else {
            0
        };
        let cache_key = LayoutCacheKey {
            text_gen: self.composer.text_gen(),
            width: width_usize,
            mode: self.mode,
            cursor_line: key_cursor_line,
            selection,
            theme_key: (theme.bg_canvas, theme.fg_primary, theme.accent),
        };
        let layout = if let Some(cached) = self.layout_cache.as_ref().filter(|c| c.key == cache_key)
        {
            Rc::clone(&cached.layout)
        } else {
            let built = Rc::new(build_visual_layout(
                text,
                width_usize,
                cursor,
                self.mode,
                selection,
                theme,
            ));
            self.layout_cache = Some(CachedVisualLayout {
                key: cache_key,
                layout: Rc::clone(&built),
            });
            built
        };

        let show_scrollbar = layout.rows.len() > body_h as usize && content_area.width > 3;
        let total_rows = layout.rows.len();
        let (cursor_row, cursor_col) = project_cursor_in_layout(text, &layout, cursor);
        let view_h = body_h as usize;
        let max_scroll = total_rows.saturating_sub(view_h);

        let mut offset = self.scroll_y as usize;
        if self.follow_cursor {
            if cursor_row < offset {
                offset = cursor_row;
            } else if cursor_row >= offset.saturating_add(view_h) {
                offset = cursor_row.saturating_add(1).saturating_sub(view_h);
            }
        }
        offset = offset.min(max_scroll);
        self.scroll_y = offset.min(u16::MAX as usize) as u16;

        let editor_area = Rect::new(content_area.x, body_y, content_w, body_h);
        self.last_editor_area = editor_area;
        hitmap.add(editor_area, HitTarget::InlineEditorBody);

        let surface_bg = match self.mode {
            EditorMode::Rendered | EditorMode::LivePreview => theme.bg_canvas,
            EditorMode::Source => theme.bg_composer,
        };
        let surface_style = Style::default().bg(surface_bg).fg(theme.fg_primary);
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(view_h);

        if text.is_empty() {
            lines.push(Line::from(Span::styled(
                truncate_display(
                    "Type Markdown here (# Heading, - [ ] Task, [[Wikilink]], #tag, ```code```)...",
                    content_w as usize,
                ),
                theme.muted_style().add_modifier(Modifier::ITALIC),
            )));
        } else {
            for vrow in layout.rows.iter().skip(offset).take(view_h) {
                if let Some((start, end)) = vrow.raw_slice {
                    lines.push(highlight_visual_slice(
                        text,
                        start,
                        end,
                        &layout.ctx,
                        selection,
                        theme,
                    ));
                } else {
                    lines.push(render_live_visual_row(vrow, theme));
                }
            }
        }

        frame.render_widget(Paragraph::new(lines).style(surface_style), editor_area);

        if show_scrollbar {
            let sb_area = Rect::new(content_area.right().saturating_sub(1), body_y, 1, body_h);
            let mut sb_state = ScrollbarState::new(max_scroll.saturating_add(1))
                .position(offset)
                .viewport_content_length(view_h);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(theme.accent))
                .track_style(theme.muted_style());
            frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        }

        if cursor_row >= offset && cursor_row < offset.saturating_add(view_h) {
            let cy = editor_area
                .y
                .saturating_add((cursor_row - offset) as u16)
                .min(editor_area.bottom().saturating_sub(1));
            let cx = editor_area
                .x
                .saturating_add(cursor_col as u16)
                .min(editor_area.right().saturating_sub(1));
            frame.set_cursor_position((cx, cy));
            Some((cx, cy))
        } else {
            None
        }
    }

    fn draw_header_bar(&self, frame: &mut Frame, area: Rect, theme: &Theme, hitmap: &mut HitMap) {
        let header_bg = theme.bg_header;
        let (status_full, status_short, status_color) = match &self.save_status {
            InlineSaveStatus::Saved => ("✓ Auto-saved", "✓ Auto-saved", theme.success),
            InlineSaveStatus::Editing => ("● Editing...", "● Editing", theme.warning),
            InlineSaveStatus::Conflict(ExternalConflict::Modified) => {
                ("⚠ Conflict: modified on disk", "⚠ Conflict", theme.error)
            }
            InlineSaveStatus::Conflict(ExternalConflict::Deleted) => {
                ("⚠ Conflict: deleted/moved", "⚠ Deleted", theme.error)
            }
            InlineSaveStatus::Error(_) => ("⚠ Error", "⚠ Err", theme.error),
        };

        let (ln, col) = self.cursor_line_col();
        let ln_col_label = format!("Ln {ln}, Col {col}");
        let mode_pill = self.mode.pill_label();
        let done_pill = "[✓ Done]";
        let save_pill = "[Ctrl+S Save]";
        let ext_pill = "[Ext $EDITOR]";

        let pills_w = (mode_pill.width()
            + 1
            + done_pill.width()
            + 1
            + save_pill.width()
            + 1
            + ext_pill.width()) as u16;
        let ln_w = ln_col_label.width() as u16;
        let total_w = area.width;

        // Prioritize clickable pills + full status; show `Ln X, Col Y` when width comfortably allows both.
        let show_pills = total_w >= pills_w + 10;
        let show_ln_col = show_pills && total_w >= pills_w + ln_w + 25;
        let right_w = if show_ln_col {
            pills_w + 1 + ln_w
        } else if show_pills {
            pills_w
        } else {
            0
        };

        let left_budget = total_w.saturating_sub(right_w + 1) as usize;
        let (prefix_str, status_str) =
            if "✎ EDITING · ".width() + status_full.width() <= left_budget {
                ("✎ EDITING · ", status_full)
            } else if "✎ EDITING · ".width() + status_short.width() <= left_budget {
                ("✎ EDITING · ", status_short)
            } else if "✎ EDIT · ".width() + status_short.width() <= left_budget {
                ("✎ EDIT · ", status_short)
            } else {
                ("✎ ", status_short)
            };

        let left_line = Line::from(vec![
            Span::styled(
                prefix_str,
                Style::default()
                    .fg(theme.accent)
                    .bg(header_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                crate::ui::chrome::truncate_width(
                    status_str,
                    left_budget.saturating_sub(prefix_str.width()),
                ),
                Style::default()
                    .fg(status_color)
                    .bg(header_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]);

        // Paint full header bar background + left badge
        frame.render_widget(
            Paragraph::new(left_line).style(Style::default().bg(header_bg)),
            area,
        );

        if show_pills {
            let mode_style = match self.mode {
                EditorMode::Rendered => Style::default()
                    .fg(theme.bg_canvas)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD),
                EditorMode::LivePreview => Style::default()
                    .fg(theme.accent_soft)
                    .bg(theme.bg_card)
                    .add_modifier(Modifier::BOLD),
                EditorMode::Source => Style::default()
                    .fg(theme.warning)
                    .bg(theme.bg_card)
                    .add_modifier(Modifier::BOLD),
            };
            let mut px = area.right().saturating_sub(right_w);
            for (label, btn, style) in [
                (mode_pill, ButtonId::ToggleEditorMode, mode_style),
                (
                    done_pill,
                    ButtonId::FinishInlineEdit,
                    Style::default()
                        .fg(theme.bg_canvas)
                        .bg(theme.success)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    save_pill,
                    ButtonId::SaveInlineEdit,
                    Style::default()
                        .fg(theme.accent_soft)
                        .bg(header_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    ext_pill,
                    ButtonId::EditExternal,
                    Style::default().fg(theme.fg_muted).bg(header_bg),
                ),
            ] {
                let w = label.width() as u16;
                frame.render_widget(
                    Paragraph::new(Span::styled(label, style)),
                    Rect::new(px, area.y, w, 1),
                );
                hitmap.add_line(px, area.y, w, HitTarget::Button(btn));
                px = px.saturating_add(w + 1);
            }
            if show_ln_col {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        ln_col_label,
                        Style::default().fg(theme.fg_muted).bg(header_bg),
                    )),
                    Rect::new(px, area.y, ln_w, 1),
                );
            }
        }
    }
}
