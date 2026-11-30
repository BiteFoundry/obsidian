use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_width::UnicodeWidthChar;

use super::{
    highlight::{build_line_context, LogicalLineInfo, LogicalLineKind},
    live_preview::build_live_segments,
    EditorMode,
};
use crate::ui::theme::Theme;
fn char_display_width(ch: char) -> usize {
    if ch == '\t' {
        4
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

fn str_display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

/// Maps a visual display column offset inside `text[start..end]` to the exact UTF-8 byte offset.
pub(super) fn byte_at_display_col(
    text: &str,
    start: usize,
    end: usize,
    target_col: usize,
) -> usize {
    let slice = text.get(start..end).unwrap_or("");
    let mut col = 0usize;
    for (rel_idx, ch) in slice.char_indices() {
        let cw = char_display_width(ch);
        if cw > 0 && target_col < col + cw {
            return start + rel_idx;
        }
        col += cw;
    }
    end
}

#[derive(Debug, Clone)]
pub(super) struct LiveSeg {
    pub(super) text: String,
    pub(super) style: Style,
    pub(super) raw_start: usize,
    pub(super) raw_end: usize,
    pub(super) is_literal: bool,
}

#[derive(Debug, Clone)]
pub(super) struct VisualRow {
    pub(super) raw_line_end: usize,
    /// When `Some((start, end))`, this row renders raw source `text[start..end]`.
    pub(super) raw_slice: Option<(usize, usize)>,
    /// When `raw_slice` is `None`, this row renders Rendered/LivePreview styled segments.
    pub(super) live_segs: Vec<LiveSeg>,
    /// Optional line-level background tint (e.g. fenced code body in LivePreview).
    pub(super) bg_tint: Option<ratatui::style::Color>,
}

#[derive(Debug, Clone)]
pub(super) struct EditorVisualLayout {
    pub(super) ctx: Vec<LogicalLineInfo>,
    pub(super) rows: Vec<VisualRow>,
    /// Prefix row offsets per logical line (`len == ctx.len() + 1`).
    pub(super) line_row_starts: Vec<usize>,
    #[allow(dead_code)]
    pub(super) cursor_row: usize,
    #[allow(dead_code)]
    pub(super) cursor_col: usize,
}

pub(super) fn project_cursor_in_layout(
    text: &str,
    layout: &EditorVisualLayout,
    cursor: usize,
) -> (usize, usize) {
    if layout.ctx.is_empty() || layout.rows.is_empty() {
        return (0, 0);
    }
    let line_idx = layout
        .ctx
        .partition_point(|info| info.end < cursor)
        .min(layout.ctx.len().saturating_sub(1));
    let row_start = layout.line_row_starts[line_idx];
    let row_end = layout.line_row_starts[line_idx + 1];
    let slice = &layout.rows[row_start..row_end];
    if slice.is_empty() {
        return (row_start.min(layout.rows.len().saturating_sub(1)), 0);
    }
    if slice[0].raw_slice.is_some() {
        let mut last_row = row_start;
        let mut last_col = 0usize;
        for (rel_row, vrow) in slice.iter().enumerate() {
            let abs_row = row_start + rel_row;
            if let Some((start, end)) = vrow.raw_slice {
                let mut col = 0usize;
                let seg = text.get(start..end).unwrap_or("");
                for (rel_idx, ch) in seg.char_indices() {
                    if start + rel_idx == cursor {
                        return (abs_row, col);
                    }
                    col += char_display_width(ch);
                }
                if cursor <= end {
                    return (abs_row, col);
                }
                last_row = abs_row;
                last_col = col;
            }
        }
        (last_row, last_col)
    } else {
        project_cursor_onto_live_rows(slice, row_start, cursor)
    }
}

pub(super) fn byte_at_live_segments(
    segs: &[LiveSeg],
    fallback_end: usize,
    target_col: usize,
    snap_after_synthetic: bool,
) -> usize {
    let mut col = 0usize;
    for seg in segs {
        if seg.is_literal {
            for (rel_idx, ch) in seg.text.char_indices() {
                let cw = char_display_width(ch);
                if cw > 0 && target_col < col + cw {
                    return (seg.raw_start + rel_idx).min(seg.raw_end);
                }
                col += cw;
            }
        } else {
            let sw = str_display_width(&seg.text);
            if sw > 0 && target_col < col + sw {
                return if !snap_after_synthetic && target_col == col && col == 0 {
                    seg.raw_start
                } else {
                    seg.raw_end
                };
            }
            col += sw;
        }
    }
    fallback_end
}

/// Computes the 1D rendered display column of `cursor` on a single logical line's `LiveSeg`s.
pub(super) fn rendered_visual_col(segs: &[LiveSeg], cursor: usize) -> usize {
    let mut col = 0usize;
    for seg in segs {
        if seg.is_literal {
            if cursor < seg.raw_start {
                return col;
            }
            if cursor < seg.raw_end {
                for (rel_idx, ch) in seg.text.char_indices() {
                    if seg.raw_start + rel_idx >= cursor {
                        return col;
                    }
                    col += char_display_width(ch);
                }
                return col;
            }
            col += str_display_width(&seg.text);
        } else {
            let sw = str_display_width(&seg.text);
            col += sw;
            if cursor < seg.raw_end {
                return col;
            }
        }
    }
    col
}

/// Projects raw UTF-8 byte `cursor` onto the soft-wrapped rendered `VisualRow`s of `active_line_idx`.
fn project_cursor_onto_live_rows(
    row_slice: &[VisualRow],
    row_start: usize,
    cursor: usize,
) -> (usize, usize) {
    let mut last_row = row_start;
    let mut last_col = 0usize;

    for (rel_row, vrow) in row_slice.iter().enumerate() {
        let abs_row = row_start + rel_row;
        let mut col = 0usize;

        for seg in &vrow.live_segs {
            if seg.is_literal {
                if cursor < seg.raw_start {
                    return (abs_row, col);
                }
                if cursor < seg.raw_end {
                    for (rel_idx, ch) in seg.text.char_indices() {
                        if seg.raw_start + rel_idx >= cursor {
                            return (abs_row, col);
                        }
                        col += char_display_width(ch);
                    }
                    return (abs_row, col);
                }
                col += str_display_width(&seg.text);
            } else {
                let sw = str_display_width(&seg.text);
                col += sw;
                if cursor < seg.raw_end {
                    return (abs_row, col);
                }
            }
        }

        last_row = abs_row;
        last_col = col;
    }

    (last_row, last_col)
}

/// Returns `Some((prefix_start, content_start))` (absolute UTF-8 byte offsets) when `info` has
/// a rendered Markdown block prefix (`# `..`###### `, `- [ ] `, `- [x] `, `- `, `* `, `+ `, `> `).
pub(super) fn rendered_block_prefix_range(
    text: &str,
    info: &LogicalLineInfo,
) -> Option<(usize, usize)> {
    if info.kind != LogicalLineKind::Normal {
        return None;
    }
    let line = text.get(info.start..info.end).unwrap_or("");
    let trimmed_start = line.len() - line.trim_start().len();
    let rest = &line[trimmed_start..];
    if rest.trim_end().is_empty() || is_horizontal_rule(rest.trim_end()) {
        return None;
    }

    // 1. ATX Headings (`#`..`###### `) with non-empty heading text
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes)
        && rest
            .as_bytes()
            .get(hashes)
            .is_some_and(|&b| b == b' ' || b == b'\t')
    {
        let after_hashes = &rest[hashes..];
        let ws = after_hashes.len() - after_hashes.trim_start_matches([' ', '\t']).len();
        let content_rel = trimmed_start + hashes + ws;
        if !line[content_rel..].trim().is_empty() {
            return Some((info.start + trimmed_start, info.start + content_rel));
        }
    }

    // 2. Blockquotes & Callouts (`> `, `>> `, `> [!tip] `)
    if rest.starts_with('>') {
        let mut cursor_rel = trimmed_start;
        while line[cursor_rel..].starts_with('>') {
            cursor_rel += 1;
            if line[cursor_rel..].starts_with(' ') {
                cursor_rel += 1;
            }
        }
        let body = &line[cursor_rel..];
        if let Some(after_open) = body.strip_prefix("[!") {
            if let Some(close) = after_open.find(']') {
                let after_tag_rel = cursor_rel + 2 + close + 1;
                let rest_after_tag = &line[after_tag_rel..];
                let sp = rest_after_tag.len() - rest_after_tag.trim_start().len();
                return Some((info.start + trimmed_start, info.start + after_tag_rel + sp));
            }
        }
        return Some((info.start + trimmed_start, info.start + cursor_rel));
    }

    // 3. Task lists (`- [ ] `, `- [x] `) and Bullet lists (`- `, `* `, `+ `)
    for prefix in ["- ", "* ", "+ "] {
        if let Some(after_bullet) = rest.strip_prefix(prefix) {
            let bullet_end = trimmed_start + prefix.len();
            let is_task = (after_bullet.starts_with("[ ]")
                || after_bullet.starts_with("[x]")
                || after_bullet.starts_with("[X]"))
                && after_bullet
                    .as_bytes()
                    .get(3)
                    .is_none_or(|&b| b == b' ' || b == b'\t');
            if is_task {
                let mut content_rel = bullet_end + 3;
                if line.as_bytes().get(content_rel).is_some_and(|&b| b == b' ') {
                    content_rel += 1;
                }
                return Some((info.start + trimmed_start, info.start + content_rel));
            }
            return Some((info.start + trimmed_start, info.start + bullet_end));
        }
    }

    None
}

pub(super) fn rendered_line_content_start(text: &str, info: &LogicalLineInfo) -> usize {
    rendered_block_prefix_range(text, info)
        .map(|(_, content_start)| content_start)
        .unwrap_or(info.start)
}

pub(super) fn render_live_visual_row(vrow: &VisualRow, _theme: &Theme) -> Line<'static> {
    if vrow.live_segs.is_empty() {
        return match vrow.bg_tint {
            Some(bg) => Line::from(Span::styled(" ", Style::default().bg(bg))),
            None => Line::from(""),
        };
    }
    let spans: Vec<Span<'static>> = vrow
        .live_segs
        .iter()
        .map(|seg| {
            let content = if seg.text.contains('\t') {
                seg.text.replace('\t', "    ")
            } else {
                seg.text.clone()
            };
            let style = match vrow.bg_tint {
                Some(bg) if seg.style.bg.is_none() => seg.style.bg(bg),
                _ => seg.style,
            };
            Span::styled(content, style)
        })
        .collect();
    Line::from(spans)
}

pub(super) fn build_visual_layout(
    text: &str,
    width: usize,
    cursor: usize,
    mode: EditorMode,
    selection: Option<(usize, usize)>,
    theme: &Theme,
) -> EditorVisualLayout {
    let width = width.max(1);
    let ctx = build_line_context(text);
    let active_line_idx = ctx
        .partition_point(|info| info.end < cursor)
        .min(ctx.len().saturating_sub(1));

    let mut rows: Vec<VisualRow> = Vec::with_capacity(ctx.len());
    let mut line_row_starts: Vec<usize> = Vec::with_capacity(ctx.len() + 1);
    let mut cursor_pos: Option<(usize, usize)> = None;

    for (line_idx, info) in ctx.iter().enumerate() {
        line_row_starts.push(rows.len());
        let sel_overlaps = selection.is_some_and(|(from, to)| from <= info.end && to >= info.start);
        let render_raw = match mode {
            EditorMode::Source => true,
            EditorMode::LivePreview => line_idx == active_line_idx || sel_overlaps,
            EditorMode::Rendered => sel_overlaps,
        };

        if render_raw {
            let line_slice = text.get(info.start..info.end).unwrap_or("");
            let mut seg_start = info.start;
            let mut col = 0usize;

            for (rel_idx, ch) in line_slice.char_indices() {
                let abs_idx = info.start + rel_idx;
                let cw = char_display_width(ch);
                if col > 0 && col + cw > width {
                    rows.push(VisualRow {
                        raw_line_end: info.end,
                        raw_slice: Some((seg_start, abs_idx)),
                        live_segs: Vec::new(),
                        bg_tint: None,
                    });
                    seg_start = abs_idx;
                    col = 0;
                }
                if abs_idx == cursor {
                    cursor_pos = Some((rows.len(), col));
                }
                col += cw;
            }
            if cursor == info.end && line_idx == active_line_idx {
                cursor_pos = Some((rows.len(), col));
            }
            rows.push(VisualRow {
                raw_line_end: info.end,
                raw_slice: Some((seg_start, info.end)),
                live_segs: Vec::new(),
                bg_tint: None,
            });
        } else {
            let line_slice = text.get(info.start..info.end).unwrap_or("");
            let segs = build_live_segments(line_slice, info.start, info.kind, width, theme);
            let bg_tint = (info.kind == LogicalLineKind::CodeBody).then_some(theme.bg_code);
            let row_start = rows.len();
            wrap_live_segments(segs, info.end, width, bg_tint, &mut rows);
            if line_idx == active_line_idx {
                cursor_pos = Some(project_cursor_onto_live_rows(
                    &rows[row_start..],
                    row_start,
                    cursor,
                ));
            }
        }
    }

    line_row_starts.push(rows.len());
    let (cursor_row, cursor_col) = cursor_pos.unwrap_or((rows.len().saturating_sub(1), 0));
    EditorVisualLayout {
        ctx,
        rows,
        line_row_starts,
        cursor_row,
        cursor_col,
    }
}

fn wrap_live_segments(
    segs: Vec<LiveSeg>,
    raw_line_end: usize,
    width: usize,
    bg_tint: Option<ratatui::style::Color>,
    out: &mut Vec<VisualRow>,
) {
    let width = width.max(1);
    let mut cur_segs: Vec<LiveSeg> = Vec::new();
    let mut col = 0usize;

    for seg in segs {
        if seg.text.is_empty() {
            continue;
        }
        let mut run = String::new();
        let mut run_raw_start = seg.raw_start;
        for (rel_idx, ch) in seg.text.char_indices() {
            let cw = if ch == '\t' {
                4
            } else {
                UnicodeWidthChar::width(ch).unwrap_or(0)
            };
            if col > 0 && col + cw > width {
                if !run.is_empty() {
                    let run_raw_end = if seg.is_literal {
                        (seg.raw_start + rel_idx).min(seg.raw_end)
                    } else {
                        seg.raw_end
                    };
                    cur_segs.push(LiveSeg {
                        text: std::mem::take(&mut run),
                        style: seg.style,
                        raw_start: run_raw_start,
                        raw_end: run_raw_end,
                        is_literal: seg.is_literal,
                    });
                    if seg.is_literal {
                        run_raw_start = run_raw_end;
                    }
                }
                out.push(VisualRow {
                    raw_line_end,
                    raw_slice: None,
                    live_segs: std::mem::take(&mut cur_segs),
                    bg_tint,
                });
                col = 0;
            }
            run.push(ch);
            col += cw;
        }
        if !run.is_empty() {
            cur_segs.push(LiveSeg {
                text: run,
                style: seg.style,
                raw_start: run_raw_start,
                raw_end: seg.raw_end,
                is_literal: seg.is_literal,
            });
        }
    }

    out.push(VisualRow {
        raw_line_end,
        raw_slice: None,
        live_segs: cur_segs,
        bg_tint,
    });
}

pub(super) fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut rule_ch: Option<char> = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match rule_ch {
            None => {
                rule_ch = Some(ch);
                count = 1;
            }
            Some(prev) if prev == ch => count += 1,
            Some(_) => return false,
        }
    }
    count >= 3
}
