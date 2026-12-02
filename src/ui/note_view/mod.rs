//! Center Canvas Mode A: Live Obsidian Note Reader & Interactive Markdown Canvas.
//!
//! Renders:
//! - YAML Frontmatter Properties Strip (key/value pills + `#tag` chips + aliases)
//! - Rich Obsidian Markdown: Headings (`H1`–`H6`), nested semantic Callout cards (`┃ ✦ TIP ...`),
//!   interactive `- [ ]` / `- [x]` checkboxes (`Space`/`x`), clickable `[[wikilinks]]` (`Enter`),
//!   inline `![[image.png]]` previews (`v` HD modal), bordered Code blocks (`y` copy),
//!   styled wrapped Markdown Tables (`bitefoundry_html::layout::render_wrapped_table`),
//!   sanitized `HtmlEmbed` cards (`[H: HTML]`), Math, Footnotes, Blockquotes, and Dividers.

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

pub(crate) use cache::CanvasLinesCache;
pub use print::render_note_print_lines;

pub use crate::ui::inline_editor::{EditorMode, InlineNoteEditor, InlineSaveStatus};

use self::{
    blocks::render_block_into,
    cache::{
        apply_selection_to_line, cached_canvas_note, is_top_level_plain_paragraph, CanvasViewLines,
        RenderedLine, SelectLineKind, SelectedParagraphPatch,
    },
    layout::BlockRenderCtx,
};
use crate::{
    config::PageWidthMode,
    ui::{
        app::{AppState, Focus, UiState},
        hitmap::{HitMap, HitTarget, ScrollId},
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

    // In-place inline live editor directly inside `note_view`'s `content_area` (ZERO popup window!)
    if let Some(mut editor) = ui.inline_editor.take() {
        let cursor = editor.draw(frame, content_area, &theme, hitmap);
        ui.cursor_pos = cursor;
        ui.inline_editor = Some(editor);
        return;
    }

    let focused = ui.focus == Focus::Canvas;
    let selected_block = ui
        .canvas_selected_block
        .min(detail.parsed.blocks.len().saturating_sub(1));

    let cached = cached_canvas_note(detail, app, ui, &theme, width);
    let orig_sel_range = cached
        .block_ranges
        .get(selected_block)
        .copied()
        .unwrap_or((0, 0));

    // Only a focused top-level plain Paragraph prepends `"▎ "` (which can affect line-1 wrapping);
    // render just that single block on demand without mutating or invalidating the note/block cache.
    let patch = if focused
        && orig_sel_range.0 < orig_sel_range.1
        && detail
            .parsed
            .blocks
            .get(selected_block)
            .is_some_and(is_top_level_plain_paragraph)
    {
        let block = &detail.parsed.blocks[selected_block];
        let mut ctx = BlockRenderCtx {
            detail,
            app,
            ui,
            theme: &theme,
            width,
            image_counter: 0,
        };
        let mut sel_lines = Vec::new();
        render_block_into(
            &mut ctx,
            block,
            selected_block,
            true,
            Some(theme.bg_selected),
            block.first_wikilink().is_some(),
            &[],
            None,
            true,
            &mut sel_lines,
        );
        sel_lines.retain(|rl| rl.block_idx == Some(selected_block));
        Some(SelectedParagraphPatch {
            orig_start: orig_sel_range.0,
            orig_end: orig_sel_range.1,
            lines: sel_lines,
        })
    } else {
        None
    };

    let view = CanvasViewLines {
        base: &cached.lines,
        patch,
    };

    // Find visual line of the selected block in O(1) so scrolling follows selection smoothly
    let total_lines = view.total_lines();
    let visible = content_area.height as usize;
    let max_scroll = total_lines.saturating_sub(visible);
    let (sel_start, sel_end) = view.selected_range(orig_sel_range);
    let (selected_visual_row, selected_last_row) = if sel_start < sel_end {
        (sel_start, sel_end - 1)
    } else {
        (0, 0)
    };

    let scroll = if total_lines <= visible {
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
    };
    ui.canvas_scroll = scroll;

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

    // Main note/reader pane scrollbar: always register hit track when scrollable; visually
    // paint on pointer hover or active thumb drag so default/headless frames keep clean margins.
    if total_lines > visible && area.width >= 4 && area.height > 0 {
        let track = Rect::new(area.right().saturating_sub(1), area.y, 1, area.height);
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
