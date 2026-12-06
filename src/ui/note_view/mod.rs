//! Center Canvas Mode A: Live Obsidian Note Reader & Interactive Markdown Canvas.
//!
//! Renders:
//! - YAML Frontmatter Properties Strip (key/value pills + `#tag` chips + aliases)
//! - Rich Obsidian Markdown: Headings (`H1`–`H6`), nested semantic Callout cards (`┃ ✦ TIP ...`),
//!   interactive `- [ ]` / `- [x]` checkboxes (`Space`/`x`), clickable `[[wikilinks]]` (`Enter`),
//!   inline `![[image.png]]` previews (`v` HD modal), bordered Code blocks (`y` copy),
//!   styled wrapped Markdown Tables (`bitefoundry_html::layout::render_wrapped_table`),
//!   sanitized `HtmlEmbed` cards (`[H: HTML]`), Math, Footnotes, Blockquotes, and Dividers.

mod block_edit;
mod blocks;
mod cache;
mod embeds;
mod inline;
mod layout;
mod print;

#[cfg(test)]
mod tests;

use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
    Frame,
};
use smallvec::SmallVec;

pub(crate) use block_edit::compute_in_place_click_cursor;
pub(crate) use cache::CanvasLinesCache;
pub use print::render_note_print_lines;

pub use crate::ui::inline_editor::{EditorMode, InlineNoteEditor, InlineSaveStatus};

use self::{
    block_edit::{
        find_active_in_place_target, render_in_place_blank_line, render_in_place_block,
        ActiveInPlaceTarget,
    },
    cache::{
        apply_selection_to_line, cached_canvas_note, BlockPatch, CanvasViewLines, RenderedLine,
        SelectLineKind,
    },
    layout::note_title_lines,
};
use crate::{
    config::PageWidthMode,
    ui::{
        app::{AppState, Focus, UiState},
        hitmap::{HitMap, HitTarget, ScrollId},
        inline_editor::highlight::build_line_context,
        masthead::{draw_masthead_native, split_reader_with_masthead},
    },
};
pub fn draw(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState, hitmap: &mut HitMap) {
    let theme = ui.theme.clone();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_canvas)),
        area,
    );
    hitmap.add(area, HitTarget::Pane(Focus::Canvas));

    let Some(detail) = app.active_note.as_ref() else {
        let msg = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("   {} Obsidian Terminal Workspace", ui.icons.bullet),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "   Press / to find a note, D for Today's Daily Note, n to create a note, or g r for Knowledge Graph.",
                theme.muted_style(),
            )),
        ];
        frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: false }), area);
        return;
    };

    // Centered editorial measure or full width
    let content_area = match ui.page_width {
        PageWidthMode::Centered if area.width > 92 => {
            let pad = (area.width - 86) / 2;
            Rect::new(area.x + pad, area.y, 86, area.height)
        }
        _ => Rect::new(
            area.x + 1,
            area.y,
            area.width.saturating_sub(2),
            area.height,
        ),
    };

    let width = content_area.width as usize;
    if width < 10 || content_area.height < 3 {
        return;
    }
    ui.last_note_content_area = content_area;

    // Full-canvas inline editor (opened via `e`/`i` or switched to raw `Source` mode).
    // Click-to-edit sessions (`in_place == true` in `Rendered` / `LivePreview`) stay inside
    // `note_view` below so sibling blocks, title, frontmatter, and layout never shift.
    if ui
        .inline_editor
        .as_ref()
        .is_some_and(|ed| ed.uses_full_canvas())
    {
        if let Some(mut editor) = ui.inline_editor.take() {
            let cursor = editor.draw(frame, content_area, &theme, hitmap);
            ui.cursor_pos = cursor;
            ui.inline_editor = Some(editor);
            return;
        }
    }

    // Desktop typography: the title moves into a fixed band, and every body coordinate (block
    // ranges, scroll, scrollbar, hit targets, click-to-edit) is measured in the body below it.
    let masthead = split_reader_with_masthead(content_area, app.cfg.typography);
    let fixed_title = masthead.is_some();
    if fixed_title != ui.masthead_title_fixed {
        // Keep the same content in view when the title rows leave or rejoin the scrolled body.
        ui.masthead_title_fixed = fixed_title;
        let title_rows = note_title_lines(detail, ui, &theme, width).len();
        ui.canvas_scroll = if fixed_title {
            ui.canvas_scroll.saturating_sub(title_rows)
        } else if ui.canvas_scroll > 0 {
            ui.canvas_scroll.saturating_add(title_rows)
        } else {
            0
        };
        if ui
            .drag_selection
            .pane()
            .is_some_and(|pane| pane.intersects(area))
        {
            ui.drag_selection.clear();
        }
    }
    let content_area = match masthead {
        Some((band, body)) => {
            let star = detail
                .summary
                .is_bookmarked
                .then_some(if ui.icons.is_ascii() { " *" } else { " ★" });
            let band_row = Rect {
                x: area.x,
                width: area.width,
                ..band
            };
            ui.masthead =
                draw_masthead_native(frame, band, band_row, &detail.summary.title, star, &theme);
            ui.last_note_content_area = body;
            body
        }
        None => content_area,
    };

    let focused = ui.focus == Focus::Canvas;
    let cached = cached_canvas_note(detail, app, ui, &theme, width);

    // Build single-block in-place editor splice when click-to-edit is active.
    let mut in_place_cursor: Option<(usize, usize, bool)> = None;
    let mut patched_block_idx: Option<usize> = None;
    let patch: Option<BlockPatch> = if let Some(mut editor) = ui.inline_editor.take() {
        let text = editor.composer.text();
        let ctx = build_line_context(text);
        let cursor = editor.composer.cursor();
        let selection = editor.composer.selection_range();
        let cursor_line_0b = editor.cursor_line_col().0.saturating_sub(1);
        let target = find_active_in_place_target(text, &ctx, &detail.parsed.blocks, cursor_line_0b);

        let (orig_start, orig_end, render) = match target {
            ActiveInPlaceTarget::Block {
                block_idx,
                line_start,
                line_end,
            } => {
                ui.canvas_selected_block = block_idx;
                patched_block_idx = Some(block_idx);
                let orig_range = cached
                    .block_ranges
                    .get(block_idx)
                    .copied()
                    .unwrap_or((0, 0));
                let (s, e) = if orig_range.0 < orig_range.1 {
                    orig_range
                } else {
                    (cached.body_start, cached.body_start)
                };
                let block = &detail.parsed.blocks[block_idx];
                let render = render_in_place_block(
                    text,
                    &ctx,
                    block,
                    block_idx,
                    line_start,
                    line_end,
                    cursor,
                    selection,
                    editor.mode,
                    width,
                    ui.show_inline_hrefs,
                    &ui.icons,
                    &theme,
                );
                (s, e, render)
            }
            ActiveInPlaceTarget::BlankGap {
                line_idx,
                prev_block,
            } => {
                let (s, e) =
                    if let Some(pb) = prev_block {
                        let prev_range = cached.block_ranges.get(pb).copied().unwrap_or((0, 0));
                        if prev_range.0 < prev_range.1 {
                            let prev_end = prev_range.1;
                            if cached.lines.get(prev_end).is_some_and(|rl| {
                                rl.block_idx.is_none() && rl.line.spans.is_empty()
                            }) {
                                (prev_end, prev_end + 1)
                            } else {
                                (prev_end, prev_end)
                            }
                        } else {
                            (cached.body_start, cached.body_start)
                        }
                    } else {
                        (cached.body_start, cached.body_start)
                    };
                let render =
                    render_in_place_blank_line(text, &ctx, line_idx, cursor, width, &theme);
                (s, e, render)
            }
        };

        let cursor_abs_row = orig_start.saturating_add(render.cursor_local_row);
        in_place_cursor = Some((cursor_abs_row, render.cursor_col, editor.follow_cursor));
        editor.in_place_visual_rows = render.visual_rows;
        editor.last_content_width = content_area.width;
        editor.last_viewport_height = content_area.height;
        editor.last_editor_area = content_area;
        editor.composer.last_inner_width = content_area.width;
        ui.inline_editor = Some(editor);

        Some(BlockPatch {
            orig_start,
            orig_end,
            lines: render.rendered_lines,
        })
    } else {
        None
    };

    // Record live visual line ranges per block (accounting for any active in-place patch delta)
    // so subsequent clicks inside any block land on the exact clicked wrapped row & column.
    ui.last_note_block_ranges.clear();
    if let Some(ref p) = patch {
        let delta = p.lines.len() as isize - (p.orig_end - p.orig_start) as isize;
        ui.last_note_block_ranges.reserve(cached.block_ranges.len());
        for (i, &(s, e)) in cached.block_ranges.iter().enumerate() {
            let mapped = if patched_block_idx == Some(i) {
                (p.orig_start, p.orig_start + p.lines.len())
            } else if s >= p.orig_end {
                (
                    s.saturating_add_signed(delta),
                    e.saturating_add_signed(delta),
                )
            } else {
                (s, e)
            };
            ui.last_note_block_ranges.push(mapped);
        }
    } else {
        ui.last_note_block_ranges
            .extend_from_slice(&cached.block_ranges);
    }

    let selected_block = ui
        .canvas_selected_block
        .min(detail.parsed.blocks.len().saturating_sub(1));
    let orig_sel_range = cached
        .block_ranges
        .get(selected_block)
        .copied()
        .unwrap_or((0, 0));

    let view = CanvasViewLines {
        base: &cached.lines,
        patch,
    };

    // Find visual line of the selected block in O(1) so scrolling follows selection smoothly
    let total_lines = view.total_lines();
    let visible = content_area.height as usize;
    let max_scroll = total_lines.saturating_sub(visible);

    let scroll = if let Some((cursor_abs_row, _, follow_cursor)) = in_place_cursor {
        // Keep viewport rock-steady on click; scroll only the minimum rows needed when cursor leaves view.
        let mut s = ui.canvas_scroll.min(max_scroll);
        if follow_cursor {
            if cursor_abs_row < s {
                s = cursor_abs_row;
            } else if cursor_abs_row >= s.saturating_add(visible) {
                s = cursor_abs_row.saturating_add(1).saturating_sub(visible);
            }
        }
        s.min(max_scroll)
    } else {
        let (sel_start, sel_end) = view.selected_range(orig_sel_range);
        let (selected_visual_row, selected_last_row) = if sel_start < sel_end {
            (sel_start, sel_end - 1)
        } else {
            (0, 0)
        };
        if total_lines <= visible {
            0
        } else if !ui.canvas_follow_selected {
            ui.canvas_scroll.min(max_scroll)
        } else if selected_last_row >= visible.saturating_sub(2) {
            let desired = selected_last_row
                .saturating_add(2)
                .saturating_sub(visible)
                .max(selected_visual_row.saturating_sub(visible / 2));
            desired.min(selected_visual_row).min(max_scroll)
        } else {
            0
        }
    };
    ui.canvas_scroll = scroll;
    if let Some(ref mut ed) = ui.inline_editor {
        ed.scroll_y = scroll.min(u16::MAX as usize) as u16;
    }

    let body_start = cached.body_start;
    let mut rendered_rows = 0usize;
    let apply_overlay_selection = focused && view.patch.is_none();

    for i in 0..visible {
        let abs_idx = scroll + i;
        let Some(base_rl) = view.get(abs_idx) else {
            break;
        };
        rendered_rows = i + 1;
        let decorated_owned: RenderedLine;
        let rl = if apply_overlay_selection && base_rl.block_idx == Some(selected_block) {
            decorated_owned = {
                let mut cloned = base_rl.clone();
                apply_selection_to_line(&mut cloned, &theme);
                cloned
            };
            &decorated_owned
        } else {
            base_rl
        };
        let y = content_area.y + i as u16;
        let row_rect = Rect::new(content_area.x, y, content_area.width, 1);
        let bg = rl.bg_override.unwrap_or(theme.bg_canvas);
        frame.render_widget(
            Paragraph::new(rl.line.clone()).style(Style::default().bg(bg)),
            row_rect,
        );
        if let Some(b_idx) = rl.block_idx {
            hitmap.add(row_rect, HitTarget::CanvasBlock(b_idx));
            if rl.has_wikilink {
                hitmap.add(row_rect, HitTarget::WikilinkBlock(b_idx));
            }
            if let Some((t_ln, hit_w)) = rl.task_checkbox {
                hitmap.add_line(
                    content_area.x,
                    y,
                    hit_w.min(content_area.width),
                    HitTarget::TaskCheckbox { line_no: t_ln },
                );
            }
            if let Some(img_i) = rl.image_idx {
                hitmap.add(row_rect, HitTarget::ImageChip(img_i));
            }
        } else if abs_idx >= body_start {
            hitmap.add(row_rect, HitTarget::NoteBodyEmpty);
        }
        if let Some((x_off, w, b_idx)) = rl.html_pill {
            if x_off < content_area.width {
                let clamped_w = w.min(content_area.width.saturating_sub(x_off));
                hitmap.add_line(
                    content_area.x + x_off,
                    y,
                    clamped_w,
                    HitTarget::HtmlChip(b_idx),
                );
            }
        }
        for &(x_off, w, btn) in &rl.action_pills {
            if x_off < content_area.width {
                let clamped_w = w.min(content_area.width.saturating_sub(x_off));
                hitmap.add_line(content_area.x + x_off, y, clamped_w, HitTarget::Button(btn));
            }
        }
    }
    for i in rendered_rows..visible {
        let y = content_area.y + i as u16;
        hitmap.add(
            Rect::new(content_area.x, y, content_area.width, 1),
            HitTarget::NoteBodyEmpty,
        );
    }

    if let Some((cursor_abs_row, cursor_col, _)) = in_place_cursor {
        if cursor_abs_row >= scroll && cursor_abs_row < scroll.saturating_add(visible) {
            let cy = content_area
                .y
                .saturating_add((cursor_abs_row - scroll) as u16)
                .min(content_area.bottom().saturating_sub(1));
            let cx = content_area
                .x
                .saturating_add((cursor_col as u16).min(content_area.width.saturating_sub(1)));
            frame.set_cursor_position((cx, cy));
            ui.cursor_pos = Some((cx, cy));
        }
    }

    // Main note/reader pane scrollbar: always register hit track when scrollable; visually
    // paint on pointer hover or active thumb drag so default/headless frames keep clean margins.
    if total_lines > visible && area.width >= 4 && area.height > 0 {
        let track = Rect::new(
            area.right().saturating_sub(1),
            content_area.y,
            1,
            content_area.height,
        );
        let geom = ScrollbarGeom::new(track, total_lines, visible, scroll);
        hitmap.add(
            track,
            HitTarget::Scrollbar {
                id: ScrollId::NoteCanvas,
                geom,
            },
        );
        if ui.hover.is_hovered(area) || ui.scrollbar_drag.active_id() == Some(ScrollId::NoteCanvas)
        {
            let thumb_style = if ui.scrollbar_drag.active_id() == Some(ScrollId::NoteCanvas)
                || ui.hover.is_hovered(track)
            {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.accent_soft)
            };
            render_scrollbar(
                frame.buffer_mut(),
                geom,
                thumb_style,
                theme.subtle_style(),
                ScrollbarStyle::BareHairline,
            );
        }
    }
}

fn push_plain(out: &mut Vec<RenderedLine>, line: Line<'static>, bg: Option<Color>) {
    out.push(RenderedLine {
        line,
        block_idx: None,
        task_checkbox: None,
        has_wikilink: false,
        image_idx: None,
        html_pill: None,
        action_pills: SmallVec::new(),
        bg_override: bg,
        preserve_bg_on_select: false,
        select_kind: SelectLineKind::None,
    });
}
