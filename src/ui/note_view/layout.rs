use std::sync::Arc;

use bitefoundry_html::{wrap_styled_spans, WrapPrefix};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use smallvec::{smallvec, SmallVec};
use unicode_width::UnicodeWidthStr;

use super::{
    blocks::render_block_into,
    cache::{
        compute_block_env_sig, count_resolved_images, hash_block_content, BlockRenderKey,
        CachedCanvasNote, CanvasLinesCache, RenderedLine, SelectLineKind,
    },
    push_plain,
};
use crate::{
    config::PageWidthMode,
    models::{NoteBlock, NoteDetail},
    ui::{
        app::{AppState, UiState},
        hitmap::ButtonId,
        overlays::html_preview::note_has_html,
        theme::Theme,
    },
};
pub(super) struct BlockRenderCtx<'a> {
    pub(super) detail: &'a NoteDetail,
    pub(super) app: &'a AppState,
    pub(super) ui: &'a UiState,
    pub(super) theme: &'a Theme,
    pub(super) width: usize,
    pub(super) image_counter: usize,
}

/// The note title and bookmark star, wrapped to `width` as the scrolled header shows them.
pub(super) fn note_title_lines(
    detail: &NoteDetail,
    ui: &UiState,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut title_spans = vec![Span::styled(
        detail.summary.title.clone(),
        Style::default()
            .fg(theme.fg_primary)
            .add_modifier(Modifier::BOLD),
    )];
    if detail.summary.is_bookmarked {
        let star = if ui.icons.is_ascii() { " *" } else { " ★" };
        title_spans.push(Span::styled(star, Style::default().fg(theme.warning)));
    }
    wrap_styled_spans(&title_spans, width, WrapPrefix::empty())
}

fn push_note_header_lines(
    detail: &NoteDetail,
    ui: &UiState,
    theme: &Theme,
    width: usize,
    fixed_title: bool,
    out: &mut Vec<RenderedLine>,
) {
    // 1. Note Title + Bookmark indicator (drawn in the fixed masthead instead when `fixed_title`)
    if !fixed_title {
        for line in note_title_lines(detail, ui, theme, width) {
            push_plain(out, line, None);
        }
    }

    // 1b. Interactive Note Action Pill Bar (Bookmark, Width, Append, New, Edit, Links, Hrefs, Img)
    {
        let ascii = ui.icons.is_ascii();
        let bm_label = if ascii {
            if detail.summary.is_bookmarked {
                "[* Mark]"
            } else {
                "[b Mark]"
            }
        } else if detail.summary.is_bookmarked {
            "[★ Mark]"
        } else {
            "[☆ Mark]"
        };
        let width_label = match ui.page_width {
            PageWidthMode::Centered => "[w Wide]",
            PageWidthMode::Full => "[w Center]",
        };
        let img_label = if detail.images.is_empty() {
            "[v Img]".to_string()
        } else {
            format!("[v Img({})]", detail.images.len())
        };
        let mut pills: Vec<(String, bool, ButtonId)> = vec![
            (
                bm_label.to_string(),
                detail.summary.is_bookmarked,
                ButtonId::ToggleBookmark,
            ),
            (
                width_label.to_string(),
                ui.page_width == PageWidthMode::Full,
                ButtonId::ToggleWidth,
            ),
            ("[a Append]".to_string(), false, ButtonId::QuickAppend),
            ("[n New]".to_string(), false, ButtonId::NewNote),
            (
                if ascii { "[e Edit]" } else { "[✎ Edit]" }.to_string(),
                false,
                ButtonId::EditNote,
            ),
            ("[u Links]".to_string(), false, ButtonId::LinkExtractor),
            (
                "[h Hrefs]".to_string(),
                ui.show_inline_hrefs,
                ButtonId::ToggleHrefs,
            ),
            (img_label, !detail.images.is_empty(), ButtonId::ImagePreview),
        ];
        if note_has_html(detail) {
            pills.push(("[H: HTML]".to_string(), true, ButtonId::HtmlPreview));
        }

        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut hit_pills: SmallVec<[(u16, u16, ButtonId); 2]> = SmallVec::new();
        let mut x_off = 0usize;
        for (label, active, btn) in pills {
            let lw = UnicodeWidthStr::width(label.as_str());
            let style = if active {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.bg_card)
                    .add_modifier(Modifier::BOLD)
            } else {
                theme.muted_style()
            };
            let gap = if x_off > 0 { 1 } else { 0 };
            if x_off > 0 && x_off + gap + lw > width {
                out.push(RenderedLine {
                    line: Line::from(std::mem::take(&mut spans)),
                    block_idx: None,
                    task_checkbox: None,
                    has_wikilink: false,
                    image_idx: None,
                    html_pill: None,
                    action_pills: std::mem::take(&mut hit_pills),
                    bg_override: None,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
                x_off = 0;
            }
            if lw > width {
                for wrapped in
                    wrap_styled_spans(&[Span::styled(label, style)], width, WrapPrefix::empty())
                {
                    let ww = wrapped.width().min(width) as u16;
                    out.push(RenderedLine {
                        line: wrapped,
                        block_idx: None,
                        task_checkbox: None,
                        has_wikilink: false,
                        image_idx: None,
                        html_pill: None,
                        action_pills: smallvec![(0, ww, btn)],
                        bg_override: None,
                        preserve_bg_on_select: false,
                        select_kind: SelectLineKind::None,
                    });
                }
                continue;
            }
            if x_off > 0 {
                spans.push(Span::raw(" "));
                x_off += 1;
            }
            hit_pills.push((x_off as u16, lw as u16, btn));
            spans.push(Span::styled(label, style));
            x_off += lw;
        }
        if !spans.is_empty() {
            out.push(RenderedLine {
                line: Line::from(spans),
                block_idx: None,
                task_checkbox: None,
                has_wikilink: false,
                image_idx: None,
                html_pill: None,
                action_pills: hit_pills,
                bg_override: None,
                preserve_bg_on_select: false,
                select_kind: SelectLineKind::None,
            });
        }
    }

    // 2. YAML Frontmatter Properties Strip (clean pills + #tags + aliases)
    let mut prop_spans: Vec<Span<'static>> = Vec::new();
    for (k, v) in &detail.summary.frontmatter {
        if k == "tags" || k == "tag" || k == "aliases" || k == "alias" {
            continue;
        }
        let val_str = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Array(arr) => arr
                .iter()
                .filter_map(|i| i.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            serde_json::Value::Object(map) => map
                .iter()
                .map(|(key, value)| match value {
                    serde_json::Value::String(s) => format!("{key}: {s}"),
                    _ => format!("{key}: {value}"),
                })
                .collect::<Vec<_>>()
                .join(", "),
            _ => continue,
        };
        if !prop_spans.is_empty() {
            prop_spans.push(Span::raw(" "));
        }
        prop_spans.push(Span::styled(
            format!(" {k}: {val_str} "),
            theme.prop_pill_style(),
        ));
    }
    if !detail.summary.aliases.is_empty() {
        if !prop_spans.is_empty() {
            prop_spans.push(Span::raw(" "));
        }
        prop_spans.push(Span::styled(
            format!(" alias: {} ", detail.summary.aliases.join(", ")),
            theme.prop_pill_style(),
        ));
    }
    if !prop_spans.is_empty() {
        for line in wrap_styled_spans(&prop_spans, width, WrapPrefix::empty()) {
            push_plain(out, line, None);
        }
    }

    if !detail.summary.tags.is_empty() {
        let mut tag_spans: Vec<Span<'static>> = Vec::new();
        for (i, t) in detail.summary.tags.iter().enumerate() {
            if i > 0 {
                tag_spans.push(Span::raw(" "));
            }
            tag_spans.push(Span::styled(format!(" #{t} "), theme.tag_pill_style()));
        }
        for line in wrap_styled_spans(&tag_spans, width, WrapPrefix::empty()) {
            push_plain(out, line, None);
        }
    }

    // Keep source lines such as YAML comments visible when frontmatter has no properties.
    if detail.parsed.body_start_line > 2 && detail.summary.frontmatter.is_empty() {
        let raw_no_bom = detail
            .raw_markdown
            .strip_prefix('\u{feff}')
            .unwrap_or(&detail.raw_markdown);
        let raw_lines: Vec<&str> = raw_no_bom.lines().collect();
        let fm_end = detail
            .parsed
            .body_start_line
            .saturating_sub(2)
            .min(raw_lines.len());
        for fm_line in raw_lines.get(1..fm_end).into_iter().flatten() {
            if !fm_line.trim().is_empty() {
                for wrapped in wrap_styled_spans(
                    &[Span::styled(fm_line.to_string(), theme.muted_style())],
                    width,
                    WrapPrefix::empty(),
                ) {
                    push_plain(out, wrapped, None);
                }
            }
        }
    }

    // Subtle divider under frontmatter
    push_plain(
        out,
        Line::from(Span::styled(
            if ui.icons.is_ascii() { "-" } else { "─" }.repeat(width.min(84)),
            Style::default().fg(theme.divider),
        )),
        None,
    );
}

pub(super) fn build_canvas_note_incremental(
    detail: &NoteDetail,
    app: &AppState,
    ui: &UiState,
    theme: &Theme,
    width: usize,
    cache: &mut CanvasLinesCache,
    frame: u64,
) -> CachedCanvasNote {
    let mut out: Vec<RenderedLine> = Vec::new();
    push_note_header_lines(detail, ui, theme, width, ui.masthead_title_fixed, &mut out);

    let env_sig = compute_block_env_sig(app, ui, theme);
    let width_u16 = width.min(u16::MAX as usize) as u16;
    let mut ctx = BlockRenderCtx {
        detail,
        app,
        ui,
        theme,
        width,
        image_counter: 0,
    };
    let mut block_ranges: Vec<(usize, usize)> = Vec::with_capacity(detail.parsed.blocks.len());

    for (b_idx, block) in detail.parsed.blocks.iter().enumerate() {
        let out_non_empty = !out.is_empty();
        let is_title_heading_skip = b_idx == 0
            && matches!(
                block,
                NoteBlock::Heading { level: 1, text, .. }
                    if text.eq_ignore_ascii_case(&detail.summary.title)
            );
        let flags = u8::from(out_non_empty) | (u8::from(is_title_heading_skip) << 1);
        let block_key = BlockRenderKey {
            block_hash: hash_block_content(block, app, theme),
            env_sig,
            width: width_u16,
            block_idx: b_idx.min(u32::MAX as usize) as u32,
            image_counter: ctx.image_counter.min(u32::MAX as usize) as u32,
            flags,
        };

        let block_out_start = out.len();
        if let Some(cached_block) = cache.get_block(&block_key, frame) {
            ctx.image_counter += count_resolved_images(block);
            out.extend(cached_block.iter().cloned());
        } else {
            #[cfg(test)]
            {
                cache.block_builds += 1;
            }
            let mut block_lines = Vec::new();
            let has_wl = block.first_wikilink().is_some();
            if out_non_empty && matches!(block, NoteBlock::Heading { .. }) && !is_title_heading_skip
            {
                push_plain(&mut block_lines, Line::from(""), None);
            }
            let start_for_block = block_lines.len();
            render_block_into(
                &mut ctx,
                block,
                b_idx,
                false,
                None,
                has_wl,
                &[],
                None,
                true,
                &mut block_lines,
            );
            // `render_block_into` adds a leading blank line for top-level `Heading` when `out`
            // is non-empty; deduplicate if we already prepended it above.
            if start_for_block > 0
                && block_lines
                    .get(start_for_block)
                    .is_some_and(|rl| rl.block_idx.is_none() && rl.line.spans.is_empty())
            {
                block_lines.remove(start_for_block);
            }
            let arc_block: Arc<[RenderedLine]> = Arc::from(block_lines);
            out.extend(arc_block.iter().cloned());
            cache.insert_block(block_key, frame, arc_block);
        }

        let first = out[block_out_start..]
            .iter()
            .position(|rl| rl.block_idx == Some(b_idx))
            .map(|p| block_out_start + p);
        let last = out[block_out_start..]
            .iter()
            .rposition(|rl| rl.block_idx == Some(b_idx))
            .map(|p| block_out_start + p + 1);
        block_ranges.push(match (first, last) {
            (Some(s), Some(e)) => (s, e),
            _ => (0, 0),
        });
    }

    let body_start = out
        .iter()
        .position(|rl| rl.block_idx.is_some())
        .unwrap_or(out.len());
    CachedCanvasNote {
        lines: Arc::from(out),
        block_ranges: Arc::from(block_ranges),
        body_start,
    }
}

#[cfg(test)]
pub(super) fn build_canvas_lines(
    detail: &NoteDetail,
    app: &AppState,
    ui: &UiState,
    theme: &Theme,
    width: usize,
    selected_block: usize,
    focused: bool,
) -> Vec<RenderedLine> {
    let mut out: Vec<RenderedLine> = Vec::new();
    push_note_header_lines(detail, ui, theme, width, false, &mut out);

    // 3. Rendered Obsidian Markdown blocks
    let mut ctx = BlockRenderCtx {
        detail,
        app,
        ui,
        theme,
        width,
        image_counter: 0,
    };

    for (b_idx, block) in detail.parsed.blocks.iter().enumerate() {
        let is_sel = focused && b_idx == selected_block;
        let sel_bg = if is_sel {
            Some(theme.bg_selected)
        } else {
            None
        };
        let has_wl = block.first_wikilink().is_some();
        render_block_into(
            &mut ctx,
            block,
            b_idx,
            is_sel,
            sel_bg,
            has_wl,
            &[],
            None,
            true,
            &mut out,
        );
    }

    out
}
