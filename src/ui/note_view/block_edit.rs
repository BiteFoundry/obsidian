//! Single-block in-place live editing inside `note_view`.
//!
//! Renders ONLY the active block being edited while `note_view` keeps the surrounding document
//! (title, action pills, frontmatter, headings, callouts, tables, word-wrapping, scroll offset)
//! completely unchanged. Every editable block matches `note_view/blocks.rs`'s exact prefixes,
//! hanging continuation indents, and word-boundary wrapping for zero layout shift on click.

use bitefoundry_tui_chrome::IconSet;
use ratatui::{
    style::{Color, Modifier, Style},
    text::Span,
};
use smallvec::SmallVec;
use unicode_width::UnicodeWidthStr;

use super::cache::{RenderedLine, SelectLineKind};
use crate::{
    models::{CalloutKind, NoteBlock},
    ui::{
        inline_editor::{
            highlight::{
                build_line_context, highlight_visual_slice, LogicalLineInfo, LogicalLineKind,
            },
            layout::{
                byte_at_display_col, byte_at_live_segments, char_display_width,
                project_cursor_in_rows, render_live_visual_row, wrap_live_segments_word, LiveSeg,
                VisualRow,
            },
            live_inline::parse_live_inline_segments_with_opts,
            EditorMode,
        },
        theme::Theme,
    },
};

pub(super) enum ActiveInPlaceTarget {
    Block {
        block_idx: usize,
        line_start: usize,
        line_end: usize,
    },
    BlankGap {
        line_idx: usize,
        prev_block: Option<usize>,
    },
}

pub(super) struct InPlaceBlockRender {
    pub(super) rendered_lines: Vec<RenderedLine>,
    pub(super) visual_rows: Vec<VisualRow>,
    pub(super) cursor_local_row: usize,
    pub(super) cursor_col: usize,
}

/// Computes the 0-based `[start, end)` logical line range in `text` belonging to `blocks[block_idx]`.
pub(crate) fn block_source_line_range(
    text: &str,
    ctx: &[LogicalLineInfo],
    blocks: &[NoteBlock],
    block_idx: usize,
) -> (usize, usize) {
    if ctx.is_empty() {
        return (0, 0);
    }
    let Some(block) = blocks.get(block_idx) else {
        return (0, 0);
    };
    let start = block
        .line_no()
        .saturating_sub(1)
        .min(ctx.len().saturating_sub(1));
    let limit = blocks
        .get(block_idx + 1)
        .map(|b| b.line_no().saturating_sub(1))
        .unwrap_or(ctx.len())
        .min(ctx.len());
    if limit <= start {
        return (start, (start + 1).min(ctx.len()));
    }

    let line_str = |idx: usize| -> &str {
        let info = &ctx[idx];
        text.get(info.start..info.end).unwrap_or("")
    };

    let end = match block {
        NoteBlock::CodeBlock { .. } => {
            if ctx[start].kind == LogicalLineKind::CodeFenceOpen {
                let mut found = None;
                for (offset, info) in ctx[start + 1..limit].iter().enumerate() {
                    if info.kind == LogicalLineKind::CodeFenceClose {
                        found = Some(start + 1 + offset + 1);
                        break;
                    }
                }
                found.unwrap_or_else(|| trim_trailing_blank_lines(start, limit, &line_str))
            } else {
                trim_trailing_blank_lines(start, limit, &line_str)
            }
        }
        NoteBlock::HtmlEmbed { .. }
        | NoteBlock::BulletItem { .. }
        | NoteBlock::NumberedItem { .. }
        | NoteBlock::Task { .. }
        | NoteBlock::FootnoteDef { .. } => trim_trailing_blank_lines(start, limit, &line_str),
        _ => {
            let mut e = start + 1;
            while e < limit && !line_str(e).trim().is_empty() {
                e += 1;
            }
            e
        }
    };

    (start, end.max((start + 1).min(ctx.len())))
}

fn trim_trailing_blank_lines<'a>(
    start: usize,
    limit: usize,
    line_str: &impl Fn(usize) -> &'a str,
) -> usize {
    let mut e = limit;
    while e > start + 1 && line_str(e - 1).trim().is_empty() {
        e -= 1;
    }
    e
}

pub(super) fn find_active_in_place_target(
    text: &str,
    ctx: &[LogicalLineInfo],
    blocks: &[NoteBlock],
    cursor_line_0b: usize,
) -> ActiveInPlaceTarget {
    if let Some(prev_idx) = blocks
        .iter()
        .rposition(|b| b.line_no().saturating_sub(1) <= cursor_line_0b)
    {
        let (line_start, line_end) = block_source_line_range(text, ctx, blocks, prev_idx);
        if cursor_line_0b >= line_start && cursor_line_0b < line_end {
            return ActiveInPlaceTarget::Block {
                block_idx: prev_idx,
                line_start,
                line_end,
            };
        }
        return ActiveInPlaceTarget::BlankGap {
            line_idx: cursor_line_0b,
            prev_block: Some(prev_idx),
        };
    }
    ActiveInPlaceTarget::BlankGap {
        line_idx: cursor_line_0b,
        prev_block: None,
    }
}

/// Renders an active block's lines in place for `note_view`, matching `note_view/blocks.rs`
/// prefixes and word-wrapping while projecting the editor cursor onto the exact visual cell.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_in_place_block(
    text: &str,
    ctx: &[LogicalLineInfo],
    block: &NoteBlock,
    block_idx: usize,
    line_start: usize,
    line_end: usize,
    cursor: usize,
    selection: Option<(usize, usize)>,
    mode: EditorMode,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
) -> InPlaceBlockRender {
    let active_line_idx = ctx
        .partition_point(|info| info.end < cursor)
        .min(ctx.len().saturating_sub(1));
    let visual_rows = build_block_visual_rows(
        text,
        ctx,
        block,
        line_start,
        line_end,
        active_line_idx,
        selection,
        mode,
        width,
        show_hrefs,
        icons,
        theme,
    );
    let (cursor_local_row, cursor_col) = project_cursor_in_rows(text, &visual_rows, cursor);
    let task_hit = match block {
        NoteBlock::Task {
            indent,
            line_no,
            checked,
            ..
        } => {
            let pad_w = (*indent).min(8);
            let cb = if *checked {
                icons.check_on
            } else {
                icons.check_off
            };
            let marker_w = pad_w
                + UnicodeWidthStr::width(icons.chevron_right)
                + UnicodeWidthStr::width(cb)
                + 2;
            Some((*line_no, (marker_w + 2).min(width) as u16))
        }
        _ => None,
    };

    let mut rendered_lines = Vec::with_capacity(visual_rows.len());
    for (row_i, vrow) in visual_rows.iter().enumerate() {
        let line = if let Some((start, end)) = vrow.raw_slice {
            highlight_visual_slice(text, start, end, ctx, selection, theme)
        } else {
            render_live_visual_row(vrow, theme)
        };
        rendered_lines.push(RenderedLine {
            line,
            block_idx: Some(block_idx),
            task_checkbox: if row_i == 0 { task_hit } else { None },
            has_wikilink: false,
            image_idx: None,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override: Some(vrow.bg_tint.unwrap_or(theme.bg_selected)),
            preserve_bg_on_select: true,
            select_kind: SelectLineKind::None,
        });
    }

    InPlaceBlockRender {
        rendered_lines,
        visual_rows,
        cursor_local_row,
        cursor_col,
    }
}

/// Renders a single editable blank line between blocks (or in an empty note) in place.
pub(super) fn render_in_place_blank_line(
    text: &str,
    ctx: &[LogicalLineInfo],
    line_idx: usize,
    cursor: usize,
    width: usize,
    theme: &Theme,
) -> InPlaceBlockRender {
    let info = ctx
        .get(line_idx)
        .or_else(|| ctx.last())
        .cloned()
        .unwrap_or(LogicalLineInfo {
            start: 0,
            end: 0,
            kind: LogicalLineKind::Normal,
        });
    let mut visual_rows = Vec::new();
    let line_slice = text.get(info.start..info.end).unwrap_or("");
    let body = if line_slice.is_empty() {
        Vec::new()
    } else {
        vec![LiveSeg {
            text: line_slice.to_string(),
            style: Style::default().fg(theme.fg_primary),
            raw_start: info.start,
            raw_end: info.end,
            is_literal: true,
        }]
    };
    wrap_live_segments_word(
        Vec::new(),
        &[],
        body,
        info.end,
        width.max(1),
        Some(theme.bg_selected),
        &mut visual_rows,
    );
    let (cursor_local_row, cursor_col) = project_cursor_in_rows(text, &visual_rows, cursor);
    let rendered_lines = visual_rows
        .iter()
        .map(|vrow| RenderedLine {
            line: render_live_visual_row(vrow, theme),
            block_idx: None,
            task_checkbox: None,
            has_wikilink: false,
            image_idx: None,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override: Some(theme.bg_selected),
            preserve_bg_on_select: true,
            select_kind: SelectLineKind::None,
        })
        .collect();
    InPlaceBlockRender {
        rendered_lines,
        visual_rows,
        cursor_local_row,
        cursor_col,
    }
}

/// Computes the exact UTF-8 byte offset in `text` for a mouse click at `(rel_row, target_col)`
/// inside `blocks[block_idx]`, using the exact same word-wrapped visual layout as `note_view`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_in_place_click_cursor(
    text: &str,
    blocks: &[NoteBlock],
    block_idx: usize,
    rel_row: usize,
    target_col: usize,
    mode: EditorMode,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
) -> Option<usize> {
    let block = blocks.get(block_idx)?;
    let ctx = build_line_context(text);
    if ctx.is_empty() {
        return Some(0);
    }
    let (line_start, line_end) = block_source_line_range(text, &ctx, blocks, block_idx);
    // Use `Rendered` layout to map the click on a rendered block so the cursor lands on the exact
    // character the user saw and clicked (even when LivePreview later reveals raw syntax).
    let hit_mode = match mode {
        EditorMode::Source => EditorMode::Source,
        EditorMode::Rendered | EditorMode::LivePreview => EditorMode::Rendered,
    };
    let rows = build_block_visual_rows(
        text,
        &ctx,
        block,
        line_start,
        line_end,
        usize::MAX,
        None,
        hit_mode,
        width.max(1),
        show_hrefs,
        icons,
        theme,
    );
    let vrow = rows.get(rel_row).or_else(|| rows.last())?;
    let pos = if let Some((start, end)) = vrow.raw_slice {
        byte_at_display_col(text, start, end, target_col)
    } else {
        byte_at_live_segments(
            &vrow.live_segs,
            vrow.raw_line_end,
            target_col,
            mode == EditorMode::Rendered,
        )
    };
    Some(pos)
}

#[allow(clippy::too_many_arguments)]
fn build_block_visual_rows(
    text: &str,
    ctx: &[LogicalLineInfo],
    block: &NoteBlock,
    line_start: usize,
    line_end: usize,
    active_line_idx: usize,
    selection: Option<(usize, usize)>,
    mode: EditorMode,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
) -> Vec<VisualRow> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let always_raw_block = matches!(
        block,
        NoteBlock::Table { .. }
            | NoteBlock::HtmlEmbed { .. }
            | NoteBlock::ImageEmbed { .. }
            | NoteBlock::NoteEmbed { .. }
            | NoteBlock::Divider { .. }
    );
    let end = line_end.min(ctx.len());
    for (line_idx, info) in ctx.iter().enumerate().take(end).skip(line_start) {
        let sel_overlaps = selection.is_some_and(|(from, to)| from <= info.end && to >= info.start);
        let render_raw = always_raw_block
            || sel_overlaps
            || match mode {
                EditorMode::Source => true,
                EditorMode::LivePreview => line_idx == active_line_idx,
                EditorMode::Rendered => false,
            };
        if render_raw {
            push_raw_wrapped_line(text, info, width, Some(theme.bg_selected), &mut rows);
        } else {
            push_rendered_block_line(
                text, info, block, width, show_hrefs, icons, theme, &mut rows,
            );
        }
    }
    if rows.is_empty() {
        let fallback_end = ctx.get(line_start).map(|i| i.end).unwrap_or(0);
        rows.push(VisualRow {
            raw_line_end: fallback_end,
            raw_slice: None,
            live_segs: Vec::new(),
            bg_tint: Some(theme.bg_selected),
        });
    }
    rows
}

fn push_raw_wrapped_line(
    text: &str,
    info: &LogicalLineInfo,
    width: usize,
    bg_tint: Option<Color>,
    out: &mut Vec<VisualRow>,
) {
    let line_slice = text.get(info.start..info.end).unwrap_or("");
    let mut seg_start = info.start;
    let mut col = 0usize;
    for (rel_idx, ch) in line_slice.char_indices() {
        let abs_idx = info.start + rel_idx;
        let cw = char_display_width(ch);
        if col > 0 && col + cw > width {
            out.push(VisualRow {
                raw_line_end: abs_idx,
                raw_slice: Some((seg_start, abs_idx)),
                live_segs: Vec::new(),
                bg_tint,
            });
            seg_start = abs_idx;
            col = 0;
        }
        col += cw;
    }
    out.push(VisualRow {
        raw_line_end: info.end,
        raw_slice: Some((seg_start, info.end)),
        live_segs: Vec::new(),
        bg_tint,
    });
}

#[allow(clippy::too_many_arguments)]
fn push_rendered_block_line(
    text: &str,
    info: &LogicalLineInfo,
    block: &NoteBlock,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
    out: &mut Vec<VisualRow>,
) {
    let line = text.get(info.start..info.end).unwrap_or("");
    let ascii = icons.is_ascii();

    if matches!(block, NoteBlock::CodeBlock { .. }) {
        push_code_block_line(line, info, width, ascii, theme, out);
        return;
    }

    let trimmed_start = line.len() - line.trim_start().len();
    let rest = &line[trimmed_start..];

    // 1. Headings (`# `..`###### `)
    if let Some((content_rel, hashes)) = parse_heading_prefix(line, trimmed_start, rest) {
        let h_style = match hashes {
            1 => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            2 => Style::default()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
            _ => Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        };
        let mut body = Vec::new();
        parse_live_inline_segments_with_opts(
            &line[content_rel..],
            info.start + content_rel,
            h_style,
            theme,
            true,
            show_hrefs,
            &mut body,
        );
        let first_prefix = vec![LiveSeg {
            text: String::new(),
            style: h_style,
            raw_start: info.start,
            raw_end: info.start + content_rel,
            is_literal: false,
        }];
        wrap_live_segments_word(
            first_prefix,
            &[],
            body,
            info.end,
            width,
            Some(theme.bg_selected),
            out,
        );
        return;
    }

    // 2. Callouts & Blockquotes (`> ...`)
    if rest.starts_with('>') {
        push_quote_or_callout_line(
            line,
            info,
            trimmed_start,
            block,
            width,
            show_hrefs,
            icons,
            theme,
            out,
        );
        return;
    }

    // 3. Task lists (`- [ ] `, `- [x] `) and Bullet lists (`- `, `* `, `+ `)
    if push_bullet_or_task_line(
        line,
        info,
        trimmed_start,
        rest,
        width,
        show_hrefs,
        icons,
        theme,
        out,
    ) {
        return;
    }

    // 4. Numbered lists (`1. `, `2) `)
    if push_numbered_list_line(
        line,
        info,
        trimmed_start,
        rest,
        width,
        show_hrefs,
        theme,
        out,
    ) {
        return;
    }

    // 5. Footnote definition (`[^label]: `)
    if matches!(block, NoteBlock::FootnoteDef { .. }) {
        if let Some(after_open) = rest.strip_prefix("[^") {
            if let Some(close) = after_open.find("]:") {
                let label = &after_open[..close];
                let after_colon = trimmed_start + 2 + close + 2;
                let ws = line[after_colon..]
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count();
                let content_rel = after_colon + ws;
                let first_prefix = vec![LiveSeg {
                    text: format!("[^{label}]: "),
                    style: Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                    raw_start: info.start,
                    raw_end: info.start + content_rel,
                    is_literal: false,
                }];
                let cont = [Span::raw("  ")];
                let mut body = Vec::new();
                parse_live_inline_segments_with_opts(
                    &line[content_rel..],
                    info.start + content_rel,
                    theme.muted_style(),
                    theme,
                    true,
                    show_hrefs,
                    &mut body,
                );
                wrap_live_segments_word(
                    first_prefix,
                    &cont,
                    body,
                    info.end,
                    width,
                    Some(theme.bg_selected),
                    out,
                );
                return;
            }
        }
    }

    // 6. Plain paragraph (exact match with `note_view::blocks::render_paragraph_block`)
    let mut body = Vec::new();
    parse_live_inline_segments_with_opts(
        line,
        info.start,
        Style::default().fg(theme.fg_primary),
        theme,
        true,
        show_hrefs,
        &mut body,
    );
    wrap_live_segments_word(
        Vec::new(),
        &[],
        body,
        info.end,
        width,
        Some(theme.bg_selected),
        out,
    );
}

fn parse_heading_prefix(line: &str, trimmed_start: usize, rest: &str) -> Option<(usize, usize)> {
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    if !rest
        .as_bytes()
        .get(hashes)
        .is_some_and(|&b| b == b' ' || b == b'\t')
    {
        return None;
    }
    let after = &rest[hashes..];
    let ws = after.len() - after.trim_start_matches([' ', '\t']).len();
    let content_rel = trimmed_start + hashes + ws;
    if line[content_rel..].trim().is_empty() {
        return None;
    }
    Some((content_rel, hashes))
}

#[allow(clippy::too_many_arguments)]
fn push_quote_or_callout_line(
    line: &str,
    info: &LogicalLineInfo,
    trimmed_start: usize,
    block: &NoteBlock,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
    out: &mut Vec<VisualRow>,
) {
    let ascii = icons.is_ascii();
    let mut cursor_rel = trimmed_start;
    let mut depth = 0usize;
    while line[cursor_rel..].starts_with('>') {
        depth += 1;
        cursor_rel += 1;
        if line[cursor_rel..].starts_with(' ') {
            cursor_rel += 1;
        }
    }
    let body_text = &line[cursor_rel..];

    // Callout header line (`> [!tip] Title`)
    if let Some(after_open) = body_text.strip_prefix("[!") {
        if let Some(close) = after_open.find(']') {
            let ck = CalloutKind::parse_str(&after_open[..close]);
            let c_color = theme.callout_color(ck);
            let bar_str = if ascii { "| " } else { "┃ " }.repeat(depth);
            let bar_style = Style::default().fg(c_color).add_modifier(Modifier::BOLD);
            let glyph = if ascii { icons.info } else { ck.glyph() };
            let after_tag_rel = cursor_rel + 2 + close + 1;
            let rest_after = &line[after_tag_rel..];
            let sp = rest_after.len() - rest_after.trim_start().len();
            let title_rel = after_tag_rel + sp;
            let mut first_prefix = vec![
                LiveSeg {
                    text: bar_str.clone(),
                    style: bar_style,
                    raw_start: info.start,
                    raw_end: info.start + cursor_rel,
                    is_literal: false,
                },
                LiveSeg {
                    text: format!("{glyph} {} ", ck.label()),
                    style: bar_style,
                    raw_start: info.start + cursor_rel,
                    raw_end: info.start + after_tag_rel,
                    is_literal: false,
                },
            ];
            let mut body = Vec::new();
            if title_rel < line.len() {
                first_prefix.push(LiveSeg {
                    text: format!("{} ", if ascii { "-" } else { "·" }),
                    style: Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(Modifier::BOLD),
                    raw_start: info.start + after_tag_rel,
                    raw_end: info.start + title_rel,
                    is_literal: false,
                });
                parse_live_inline_segments_with_opts(
                    &line[title_rel..],
                    info.start + title_rel,
                    Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(Modifier::BOLD),
                    theme,
                    true,
                    show_hrefs,
                    &mut body,
                );
            }
            let cont = [Span::styled(bar_str, bar_style)];
            wrap_live_segments_word(
                first_prefix,
                &cont,
                body,
                info.end,
                width,
                Some(theme.bg_selected),
                out,
            );
            return;
        }
    }

    // Callout body vs regular Blockquote (matches `blocks.rs:357-421`)
    let (bar_str, bar_style, text_style) = match block {
        NoteBlock::Callout { callout_kind, .. } => {
            let c_color = theme.callout_color(*callout_kind);
            (
                if ascii { "| " } else { "┃ " }.repeat(depth),
                Style::default().fg(c_color).add_modifier(Modifier::BOLD),
                Style::default().fg(theme.fg_secondary),
            )
        }
        _ => (
            if ascii { "| " } else { "▎ " }.repeat(depth),
            Style::default().fg(theme.fg_muted),
            theme.quote_style(),
        ),
    };
    let first_prefix = vec![LiveSeg {
        text: bar_str.clone(),
        style: bar_style,
        raw_start: info.start,
        raw_end: info.start + cursor_rel,
        is_literal: false,
    }];
    let cont = [Span::styled(bar_str, bar_style)];
    let mut body = Vec::new();
    parse_live_inline_segments_with_opts(
        body_text,
        info.start + cursor_rel,
        text_style,
        theme,
        true,
        show_hrefs,
        &mut body,
    );
    wrap_live_segments_word(
        first_prefix,
        &cont,
        body,
        info.end,
        width,
        Some(theme.bg_selected),
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_bullet_or_task_line(
    line: &str,
    info: &LogicalLineInfo,
    trimmed_start: usize,
    rest: &str,
    width: usize,
    show_hrefs: bool,
    icons: &IconSet,
    theme: &Theme,
    out: &mut Vec<VisualRow>,
) -> bool {
    let ascii = icons.is_ascii();
    let indent_chars = line[..trimmed_start].chars().count().min(8);
    let pad = " ".repeat(indent_chars);

    for prefix in ["- ", "* ", "+ "] {
        let Some(after_bullet) = rest.strip_prefix(prefix) else {
            continue;
        };
        let bullet_end = trimmed_start + prefix.len();
        let is_unchecked = after_bullet.starts_with("[ ]")
            && after_bullet
                .as_bytes()
                .get(3)
                .is_none_or(|&b| b == b' ' || b == b'\t');
        let is_checked = (after_bullet.starts_with("[x]") || after_bullet.starts_with("[X]"))
            && after_bullet
                .as_bytes()
                .get(3)
                .is_none_or(|&b| b == b' ' || b == b'\t');

        if is_unchecked || is_checked {
            let mut content_rel = bullet_end + 3;
            if line.as_bytes().get(content_rel).is_some_and(|&b| b == b' ') {
                content_rel += 1;
            }
            let cursor_glyph = icons.chevron_right;
            let checkbox = if is_checked {
                icons.check_on
            } else {
                icons.check_off
            };
            let base_style = if is_checked {
                theme.muted_style().add_modifier(Modifier::CROSSED_OUT)
            } else {
                Style::default().fg(theme.fg_primary)
            };
            let lead = format!("{pad}{cursor_glyph} ");
            let cb_str = format!("{checkbox} ");
            let marker_w =
                UnicodeWidthStr::width(lead.as_str()) + UnicodeWidthStr::width(cb_str.as_str());
            let first_prefix = vec![
                LiveSeg {
                    text: lead,
                    style: Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                    raw_start: info.start,
                    raw_end: info.start + trimmed_start,
                    is_literal: false,
                },
                LiveSeg {
                    text: cb_str,
                    style: Style::default()
                        .fg(if is_checked {
                            theme.success
                        } else {
                            theme.accent
                        })
                        .add_modifier(Modifier::BOLD),
                    raw_start: info.start + trimmed_start,
                    raw_end: info.start + content_rel,
                    is_literal: false,
                },
            ];
            let cont = [Span::raw(" ".repeat(marker_w))];
            let mut body = Vec::new();
            parse_live_inline_segments_with_opts(
                &line[content_rel..],
                info.start + content_rel,
                base_style,
                theme,
                true,
                show_hrefs,
                &mut body,
            );
            wrap_live_segments_word(
                first_prefix,
                &cont,
                body,
                info.end,
                width,
                Some(theme.bg_selected),
                out,
            );
            return true;
        }

        let bullet = if ascii { "-" } else { "•" };
        let marker = format!("{pad}  {bullet} ");
        let marker_w = UnicodeWidthStr::width(marker.as_str());
        let first_prefix = vec![LiveSeg {
            text: marker,
            style: Style::default().fg(theme.accent_soft),
            raw_start: info.start,
            raw_end: info.start + bullet_end,
            is_literal: false,
        }];
        let cont = [Span::raw(" ".repeat(marker_w))];
        let mut body = Vec::new();
        parse_live_inline_segments_with_opts(
            &line[bullet_end..],
            info.start + bullet_end,
            Style::default().fg(theme.fg_primary),
            theme,
            true,
            show_hrefs,
            &mut body,
        );
        wrap_live_segments_word(
            first_prefix,
            &cont,
            body,
            info.end,
            width,
            Some(theme.bg_selected),
            out,
        );
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn push_numbered_list_line(
    line: &str,
    info: &LogicalLineInfo,
    trimmed_start: usize,
    rest: &str,
    width: usize,
    show_hrefs: bool,
    theme: &Theme,
    out: &mut Vec<VisualRow>,
) -> bool {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0
        || !matches!(rest.as_bytes().get(digits), Some(b'.' | b')'))
        || !matches!(rest.as_bytes().get(digits + 1), Some(b' ' | b'\t'))
    {
        return false;
    }
    let number = &rest[..digits];
    let content_rel = trimmed_start + digits + 2;
    let indent_chars = line[..trimmed_start].chars().count().min(8);
    let pad = " ".repeat(indent_chars);
    let marker = format!("{pad}  {number}. ");
    let marker_w = UnicodeWidthStr::width(marker.as_str());
    let first_prefix = vec![LiveSeg {
        text: marker,
        style: Style::default().fg(theme.accent_soft),
        raw_start: info.start,
        raw_end: info.start + content_rel,
        is_literal: false,
    }];
    let cont = [Span::raw(" ".repeat(marker_w))];
    let mut body = Vec::new();
    parse_live_inline_segments_with_opts(
        &line[content_rel..],
        info.start + content_rel,
        Style::default().fg(theme.fg_primary),
        theme,
        true,
        show_hrefs,
        &mut body,
    );
    wrap_live_segments_word(
        first_prefix,
        &cont,
        body,
        info.end,
        width,
        Some(theme.bg_selected),
        out,
    );
    true
}

fn push_code_block_line(
    line: &str,
    info: &LogicalLineInfo,
    width: usize,
    ascii: bool,
    theme: &Theme,
    out: &mut Vec<VisualRow>,
) {
    match info.kind {
        LogicalLineKind::CodeFenceOpen => {
            let trimmed = line.trim();
            let fence_ch = trimmed.chars().next().unwrap_or('`');
            let fence_len = trimmed.chars().take_while(|&c| c == fence_ch).count();
            let lang = trimmed[fence_len..].trim();
            let header = if ascii {
                if lang.is_empty() {
                    "+- code".to_string()
                } else {
                    format!("+- {lang}")
                }
            } else if lang.is_empty() {
                "┌─ code".to_string()
            } else {
                format!("┌─ {lang}")
            };
            out.push(VisualRow {
                raw_line_end: info.end,
                raw_slice: None,
                live_segs: vec![LiveSeg {
                    text: header,
                    style: theme.muted_style(),
                    raw_start: info.start,
                    raw_end: info.end,
                    is_literal: false,
                }],
                bg_tint: Some(theme.bg_selected),
            });
        }
        LogicalLineKind::CodeFenceClose => {
            out.push(VisualRow {
                raw_line_end: info.end,
                raw_slice: None,
                live_segs: vec![LiveSeg {
                    text: if ascii { "+-" } else { "└─" }.to_string(),
                    style: theme.muted_style(),
                    raw_start: info.start,
                    raw_end: info.end,
                    is_literal: false,
                }],
                bg_tint: Some(theme.bg_selected),
            });
        }
        _ => {
            let bar = if ascii { "| " } else { "│ " };
            let bar_style = Style::default().fg(theme.border);
            let code_style = Style::default().fg(theme.code_fg).bg(theme.bg_code);
            let first_prefix = vec![LiveSeg {
                text: bar.to_string(),
                style: bar_style,
                raw_start: info.start,
                raw_end: info.start,
                is_literal: false,
            }];
            let cont = [Span::styled(bar, bar_style)];
            let body = if line.is_empty() {
                Vec::new()
            } else {
                vec![LiveSeg {
                    text: line.to_string(),
                    style: code_style,
                    raw_start: info.start,
                    raw_end: info.end,
                    is_literal: true,
                }]
            };
            wrap_live_segments_word(
                first_prefix,
                &cont,
                body,
                info.end,
                width,
                Some(theme.bg_code),
                out,
            );
        }
    }
}
