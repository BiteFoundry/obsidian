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
pub(crate) fn char_display_width(ch: char) -> usize {
    if ch == '\t' {
        4
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

pub(crate) fn str_display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

/// Maps a visual display column offset inside `text[start..end]` to the exact UTF-8 byte offset.
pub(crate) fn byte_at_display_col(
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
pub(crate) struct LiveSeg {
    pub(crate) text: String,
    pub(crate) style: Style,
    pub(crate) raw_start: usize,
    pub(crate) raw_end: usize,
    pub(crate) is_literal: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct VisualRow {
    pub(crate) raw_line_end: usize,
    /// When `Some((start, end))`, this row renders raw source `text[start..end]`.
    pub(crate) raw_slice: Option<(usize, usize)>,
    /// When `raw_slice` is `None`, this row renders Rendered/LivePreview styled segments.
    pub(crate) live_segs: Vec<LiveSeg>,
    /// Optional line-level background tint (e.g. fenced code body in LivePreview).
    pub(crate) bg_tint: Option<ratatui::style::Color>,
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

pub(crate) fn byte_at_live_segments(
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

/// Projects raw UTF-8 byte `cursor` onto an arbitrary slice of visual rows (supporting mixed
/// raw-slice rows and rendered `LiveSeg` rows, used by in-place single-block editing).
pub(crate) fn project_cursor_in_rows(
    text: &str,
    rows: &[VisualRow],
    cursor: usize,
) -> (usize, usize) {
    if rows.is_empty() {
        return (0, 0);
    }
    let mut last_row = 0usize;
    let mut last_col = 0usize;
    for (row_idx, vrow) in rows.iter().enumerate() {
        if let Some((start, end)) = vrow.raw_slice {
            let mut col = 0usize;
            let seg = text.get(start..end).unwrap_or("");
            if cursor < start {
                return (row_idx, 0);
            }
            for (rel_idx, ch) in seg.char_indices() {
                if start + rel_idx == cursor {
                    return (row_idx, col);
                }
                col += char_display_width(ch);
            }
            if cursor <= end {
                return (row_idx, col);
            }
            last_row = row_idx;
            last_col = col;
        } else {
            let mut col = 0usize;
            for seg in &vrow.live_segs {
                if seg.is_literal {
                    if cursor < seg.raw_start {
                        return (row_idx, col);
                    }
                    if cursor < seg.raw_end {
                        for (rel_idx, ch) in seg.text.char_indices() {
                            if seg.raw_start + rel_idx >= cursor {
                                return (row_idx, col);
                            }
                            col += char_display_width(ch);
                        }
                        return (row_idx, col);
                    }
                    col += str_display_width(&seg.text);
                } else {
                    let sw = str_display_width(&seg.text);
                    col += sw;
                    if cursor < seg.raw_end {
                        return (row_idx, col);
                    }
                }
            }
            if cursor <= vrow.raw_line_end {
                return (row_idx, col);
            }
            last_row = row_idx;
            last_col = col;
        }
    }
    (last_row, last_col)
}

/// Projects raw UTF-8 byte `cursor` onto the soft-wrapped rendered `VisualRow`s of `active_line_idx`.
pub(crate) fn project_cursor_onto_live_rows(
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
pub(crate) fn rendered_block_prefix_range(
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

    // 4. Ordered lists (`1. `, `2) `)
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && matches!(rest.as_bytes().get(digits), Some(b'.' | b')'))
        && matches!(rest.as_bytes().get(digits + 1), Some(b' ' | b'\t'))
    {
        let content_rel = trimmed_start + digits + 2;
        return Some((info.start + trimmed_start, info.start + content_rel));
    }

    None
}

pub(crate) fn rendered_line_content_start(text: &str, info: &LogicalLineInfo) -> usize {
    rendered_block_prefix_range(text, info)
        .map(|(_, content_start)| content_start)
        .unwrap_or(info.start)
}

pub(crate) fn render_live_visual_row(vrow: &VisualRow, _theme: &Theme) -> Line<'static> {
    let visible_any = vrow.live_segs.iter().any(|s| !s.text.is_empty());
    if !visible_any {
        return match vrow.bg_tint {
            Some(bg) => Line::from(Span::styled(" ", Style::default().bg(bg))),
            None => Line::from(""),
        };
    }
    let spans: Vec<Span<'static>> = vrow
        .live_segs
        .iter()
        .filter(|seg| !seg.text.is_empty())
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
    wrap_live_segments_word(Vec::new(), &[], segs, raw_line_end, width, bg_tint, out);
}

fn split_word_token_ranges(s: &str) -> Vec<(usize, usize, bool)> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut cur_ws: Option<bool> = None;
    for (idx, ch) in s.char_indices() {
        let is_ws = ch.is_whitespace();
        if let Some(prev) = cur_ws {
            if prev != is_ws {
                tokens.push((start, idx, prev));
                start = idx;
            }
        }
        cur_ws = Some(is_ws);
    }
    if start < s.len() {
        tokens.push((start, s.len(), cur_ws.unwrap_or(false)));
    }
    tokens
}

fn make_cont_live_segs(cont_prefix: &[Span<'static>], anchor_raw: usize) -> Vec<LiveSeg> {
    cont_prefix
        .iter()
        .map(|sp| LiveSeg {
            text: sp.content.to_string(),
            style: sp.style,
            raw_start: anchor_raw,
            raw_end: anchor_raw,
            is_literal: false,
        })
        .collect()
}

fn trim_trailing_spaces_from_live_segs(
    segs: &mut Vec<LiveSeg>,
    prefix_len: usize,
) -> Option<(usize, usize)> {
    let mut trimmed_range: Option<(usize, usize)> = None;
    while segs.len() > prefix_len {
        let Some(last) = segs.last_mut() else {
            break;
        };
        let trimmed = last.text.trim_end_matches(' ');
        if trimmed.len() == last.text.len() {
            break;
        }
        let ws_end = last.raw_end;
        let ws_start = if last.is_literal {
            (last.raw_start + trimmed.len()).min(ws_end)
        } else {
            last.raw_start
        };
        trimmed_range = Some(match trimmed_range {
            Some((_, prev_end)) => (ws_start, prev_end),
            None => (ws_start, ws_end),
        });
        if trimmed.is_empty() {
            segs.pop();
        } else {
            last.text.truncate(trimmed.len());
            if last.is_literal {
                last.raw_end = ws_start;
            }
            break;
        }
    }
    trimmed_range
}

fn visible_row_raw_end(segs: &[LiveSeg], fallback: usize) -> usize {
    segs.iter()
        .rev()
        .find(|s| !s.text.is_empty())
        .map(|s| s.raw_end)
        .unwrap_or(fallback)
}

/// Word-boundary wrapper for `LiveSeg`s matching `bitefoundry_html::wrap_styled_spans`
/// with hanging `first_prefix` / `cont_prefix` and exact raw-byte cursor/click mappings.
pub(crate) fn wrap_live_segments_word(
    first_prefix: Vec<LiveSeg>,
    cont_prefix: &[Span<'static>],
    body_segs: Vec<LiveSeg>,
    raw_line_end: usize,
    width: usize,
    bg_tint: Option<ratatui::style::Color>,
    out: &mut Vec<VisualRow>,
) {
    let width = width.max(1);
    let first_w: usize = first_prefix
        .iter()
        .map(|s| str_display_width(&s.text))
        .sum();
    let raw_cont_w: usize = cont_prefix
        .iter()
        .map(|s| str_display_width(s.content.as_ref()))
        .sum();
    let use_cont = raw_cont_w < width;
    let effective_cont: &[Span<'static>] = if use_cont { cont_prefix } else { &[] };
    let cont_w = if use_cont { raw_cont_w } else { 0 };
    let cont_budget = width.saturating_sub(cont_w).max(1);

    let mut cur_segs: Vec<LiveSeg> = first_prefix;
    let mut cur_prefix_len = cur_segs.len();
    let mut col = first_w;
    let mut has_content = false;
    let mut just_soft_wrapped = false;
    let start_out_len = out.len();

    let emit_row = |out: &mut Vec<VisualRow>,
                    cur_segs: &mut Vec<LiveSeg>,
                    cur_prefix_len: &mut usize,
                    col: &mut usize,
                    has_content: &mut bool,
                    trim_ws: bool,
                    next_anchor_raw: usize| {
        let trimmed = if trim_ws {
            trim_trailing_spaces_from_live_segs(cur_segs, *cur_prefix_len)
        } else {
            None
        };
        let row_end = trimmed
            .map(|(ws_start, _)| ws_start)
            .unwrap_or_else(|| visible_row_raw_end(cur_segs, next_anchor_raw))
            .min(raw_line_end);
        if let Some((ws_start, ws_end)) = trimmed {
            if ws_start < ws_end {
                cur_segs.push(LiveSeg {
                    text: String::new(),
                    style: Style::default(),
                    raw_start: ws_start,
                    raw_end: ws_end,
                    is_literal: false,
                });
            }
        }
        let finished = std::mem::replace(
            cur_segs,
            make_cont_live_segs(effective_cont, next_anchor_raw),
        );
        *cur_prefix_len = cur_segs.len();
        *col = cont_w;
        *has_content = false;
        out.push(VisualRow {
            raw_line_end: row_end,
            raw_slice: None,
            live_segs: finished,
            bg_tint,
        });
    };

    for seg in body_segs {
        if seg.text.is_empty() {
            continue;
        }
        // Synthetic non-literal segments (e.g. `"☐ "`, `"• "`, `"┃ "`) are atomic visual tokens;
        // splitting them on spaces would let cursor projection stop midway inside the glyph prefix.
        if !seg.is_literal {
            let sw = str_display_width(&seg.text);
            if has_content && col + sw > width && sw <= cont_budget {
                emit_row(
                    out,
                    &mut cur_segs,
                    &mut cur_prefix_len,
                    &mut col,
                    &mut has_content,
                    true,
                    seg.raw_start,
                );
            }
            cur_segs.push(seg);
            col += sw;
            has_content = true;
            continue;
        }
        for (tok_s, tok_e, is_ws) in split_word_token_ranges(&seg.text) {
            let tok_text = &seg.text[tok_s..tok_e];
            let tok_w = str_display_width(tok_text);
            let tok_raw_start = if seg.is_literal {
                (seg.raw_start + tok_s).min(seg.raw_end)
            } else {
                seg.raw_start
            };
            let tok_raw_end = if seg.is_literal {
                (seg.raw_start + tok_e).min(seg.raw_end)
            } else {
                seg.raw_end
            };

            if is_ws {
                if just_soft_wrapped {
                    if let Some(prev) = out.last_mut() {
                        if tok_raw_start < tok_raw_end {
                            prev.live_segs.push(LiveSeg {
                                text: String::new(),
                                style: Style::default(),
                                raw_start: tok_raw_start,
                                raw_end: tok_raw_end,
                                is_literal: false,
                            });
                        }
                    }
                    continue;
                }
                if col + tok_w <= width {
                    cur_segs.push(LiveSeg {
                        text: tok_text.to_string(),
                        style: seg.style,
                        raw_start: tok_raw_start,
                        raw_end: tok_raw_end,
                        is_literal: seg.is_literal,
                    });
                    col += tok_w;
                    has_content = true;
                } else if has_content {
                    emit_row(
                        out,
                        &mut cur_segs,
                        &mut cur_prefix_len,
                        &mut col,
                        &mut has_content,
                        true,
                        tok_raw_end,
                    );
                    if let Some(prev) = out.last_mut() {
                        if tok_raw_start < tok_raw_end {
                            prev.live_segs.push(LiveSeg {
                                text: String::new(),
                                style: Style::default(),
                                raw_start: tok_raw_start,
                                raw_end: tok_raw_end,
                                is_literal: false,
                            });
                        }
                    }
                    just_soft_wrapped = true;
                } else {
                    // Explicit leading whitespace wider than line: fit what we can.
                    let avail = width.saturating_sub(col);
                    let mut chunk = String::new();
                    let mut cw_sum = 0usize;
                    let mut end_rel = 0usize;
                    for (rel_idx, ch) in tok_text.char_indices() {
                        let cw = char_display_width(ch);
                        if cw_sum + cw > avail {
                            break;
                        }
                        chunk.push(ch);
                        cw_sum += cw;
                        end_rel = rel_idx + ch.len_utf8();
                    }
                    if !chunk.is_empty() {
                        let chunk_raw_end = if seg.is_literal {
                            (tok_raw_start + end_rel).min(tok_raw_end)
                        } else {
                            tok_raw_end
                        };
                        cur_segs.push(LiveSeg {
                            text: chunk,
                            style: seg.style,
                            raw_start: tok_raw_start,
                            raw_end: chunk_raw_end,
                            is_literal: seg.is_literal,
                        });
                        col += cw_sum;
                        has_content = true;
                    }
                }
                continue;
            }

            just_soft_wrapped = false;

            if col + tok_w <= width {
                cur_segs.push(LiveSeg {
                    text: tok_text.to_string(),
                    style: seg.style,
                    raw_start: tok_raw_start,
                    raw_end: tok_raw_end,
                    is_literal: seg.is_literal,
                });
                col += tok_w;
                has_content = true;
                continue;
            }

            if has_content && tok_w <= cont_budget {
                emit_row(
                    out,
                    &mut cur_segs,
                    &mut cur_prefix_len,
                    &mut col,
                    &mut has_content,
                    true,
                    tok_raw_start,
                );
                cur_segs.push(LiveSeg {
                    text: tok_text.to_string(),
                    style: seg.style,
                    raw_start: tok_raw_start,
                    raw_end: tok_raw_end,
                    is_literal: seg.is_literal,
                });
                col += tok_w;
                has_content = true;
                continue;
            }

            // Character-by-character fallback for CJK without spaces or tokens wider than line.
            let mut run = String::new();
            let mut run_raw_start = tok_raw_start;
            for (rel_idx, ch) in tok_text.char_indices() {
                let cw = char_display_width(ch);
                if (has_content || !run.is_empty()) && col + cw > width {
                    let cur_raw = if seg.is_literal {
                        (tok_raw_start + rel_idx).min(tok_raw_end)
                    } else {
                        tok_raw_end
                    };
                    if !run.is_empty() {
                        cur_segs.push(LiveSeg {
                            text: std::mem::take(&mut run),
                            style: seg.style,
                            raw_start: run_raw_start,
                            raw_end: cur_raw,
                            is_literal: seg.is_literal,
                        });
                        if seg.is_literal {
                            run_raw_start = cur_raw;
                        }
                        has_content = true;
                    }
                    emit_row(
                        out,
                        &mut cur_segs,
                        &mut cur_prefix_len,
                        &mut col,
                        &mut has_content,
                        true,
                        cur_raw,
                    );
                }
                run.push(ch);
                col += cw;
            }
            if !run.is_empty() {
                cur_segs.push(LiveSeg {
                    text: run,
                    style: seg.style,
                    raw_start: run_raw_start,
                    raw_end: tok_raw_end,
                    is_literal: seg.is_literal,
                });
                has_content = true;
            }
        }
    }

    if has_content || out.len() == start_out_len {
        out.push(VisualRow {
            raw_line_end,
            raw_slice: None,
            live_segs: cur_segs,
            bg_tint,
        });
    } else if let Some(prev) = out.last_mut() {
        prev.raw_line_end = raw_line_end;
    }
}

pub(crate) fn is_horizontal_rule(trimmed: &str) -> bool {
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
