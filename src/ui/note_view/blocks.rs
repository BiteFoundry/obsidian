use bitefoundry_html::{wrap_styled_spans, WrapPrefix};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use smallvec::SmallVec;
use unicode_width::UnicodeWidthStr;

use super::{
    cache::{RenderedLine, SelectLineKind},
    embeds::{
        render_code_block, render_html_embed, render_image_embed, render_note_embed, render_table,
        EmbedRenderArgs,
    },
    inline::render_inline_spans,
    layout::BlockRenderCtx,
    push_plain,
};
use crate::models::{CalloutKind, InlineSpan, NoteBlock};

struct BlockMeta<'a> {
    b_idx: usize,
    is_sel: bool,
    sel_bg: Option<Color>,
    has_wl: bool,
    outer_prefix: &'a [Span<'static>],
    prefix_w: usize,
    container_text_style: Option<Style>,
    top_level: bool,
}

impl<'a> BlockMeta<'a> {
    fn embed_args(&self) -> EmbedRenderArgs<'a> {
        EmbedRenderArgs {
            b_idx: self.b_idx,
            is_sel: self.is_sel,
            sel_bg: self.sel_bg,
            has_wl: self.has_wl,
            outer_prefix: self.outer_prefix,
            prefix_w: self.prefix_w,
            top_level: self.top_level,
        }
    }
}

fn push_rendered_lines(
    lines: Vec<Line<'static>>,
    b_idx: usize,
    has_wikilink: bool,
    bg_override: Option<Color>,
    out: &mut Vec<RenderedLine>,
) {
    for line in lines {
        out.push(RenderedLine {
            line,
            block_idx: Some(b_idx),
            task_checkbox: None,
            has_wikilink,
            image_idx: None,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override,
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_block_into(
    ctx: &mut BlockRenderCtx<'_>,
    block: &NoteBlock,
    b_idx: usize,
    is_sel: bool,
    sel_bg: Option<Color>,
    has_wl: bool,
    outer_prefix: &[Span<'static>],
    container_text_style: Option<Style>,
    top_level: bool,
    out: &mut Vec<RenderedLine>,
) {
    let prefix_w: usize = outer_prefix
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let meta = BlockMeta {
        b_idx,
        is_sel,
        sel_bg,
        has_wl,
        outer_prefix,
        prefix_w,
        container_text_style,
        top_level,
    };

    match block {
        NoteBlock::Heading {
            level, text, spans, ..
        } => render_heading_block(ctx, &meta, *level, text, spans, out),
        NoteBlock::Paragraph { spans, .. } => render_paragraph_block(ctx, &meta, spans, out),
        NoteBlock::HtmlEmbed {
            raw_html,
            summary_lines,
            ..
        } => {
            let args = meta.embed_args();
            render_html_embed(ctx, &args, raw_html, summary_lines, out);
        }
        NoteBlock::Callout {
            callout_kind,
            title,
            collapsed,
            body_blocks,
            ..
        } => render_callout_block(
            ctx,
            &meta,
            *callout_kind,
            title,
            *collapsed,
            body_blocks,
            out,
        ),
        NoteBlock::Blockquote { blocks, .. } => render_blockquote_block(ctx, &meta, blocks, out),
        NoteBlock::Task {
            checked,
            indent,
            spans,
            line_no,
            ..
        } => render_task_block(ctx, &meta, *checked, *indent, spans, *line_no, out),
        NoteBlock::BulletItem { indent, spans, .. } => {
            let pad = " ".repeat((*indent).min(8));
            let bullet = if ctx.ui.icons.is_ascii() { "-" } else { "•" };
            render_list_item_block(ctx, &meta, format!("{pad}  {bullet} "), spans, out);
        }
        NoteBlock::NumberedItem {
            number,
            indent,
            spans,
            ..
        } => {
            let pad = " ".repeat((*indent).min(8));
            render_list_item_block(ctx, &meta, format!("{pad}  {number}. "), spans, out);
        }
        NoteBlock::CodeBlock { language, code, .. } => {
            let args = meta.embed_args();
            render_code_block(ctx, &args, language, code, out);
        }
        NoteBlock::Table {
            headers,
            rows,
            alignments,
            ..
        } => {
            let args = meta.embed_args();
            render_table(ctx, &args, headers, rows, alignments, out);
        }
        NoteBlock::FootnoteDef { label, spans, .. } => {
            render_footnote_block(ctx, &meta, label, spans, out);
        }
        NoteBlock::ImageEmbed {
            raw_target,
            alt,
            resolved_path,
            ..
        } => {
            let args = meta.embed_args();
            render_image_embed(ctx, &args, raw_target, alt, resolved_path, out);
        }
        NoteBlock::NoteEmbed {
            target,
            heading,
            resolved_path,
            ..
        } => {
            let args = meta.embed_args();
            render_note_embed(ctx, &args, target, heading, resolved_path, out);
        }
        NoteBlock::Divider { .. } => render_divider_block(ctx, &meta, out),
    }
}

fn render_heading_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    level: u8,
    text: &str,
    spans: &[InlineSpan],
    out: &mut Vec<RenderedLine>,
) {
    if meta.top_level
        && meta.b_idx == 0
        && level == 1
        && text.eq_ignore_ascii_case(&ctx.detail.summary.title)
    {
        return;
    }
    if meta.top_level && !out.is_empty() {
        push_plain(out, Line::from(""), None);
    }
    let theme = ctx.theme;
    let prefix = match level {
        1 if ctx.ui.icons.is_ascii() => "# ",
        1 => "▍ ",
        2 => "## ",
        3 => "### ",
        _ => "#### ",
    };
    let style = match level {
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
    let mut first_pfx = meta.outer_prefix.to_vec();
    first_pfx.push(Span::styled(prefix.to_string(), style));
    let mut cont_pfx = meta.outer_prefix.to_vec();
    cont_pfx.push(Span::raw(" ".repeat(UnicodeWidthStr::width(prefix))));
    let rendered = render_inline_spans(spans, theme, ctx.ui.show_inline_hrefs, style);
    let wrapped = wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first_pfx,
            cont: &cont_pfx,
        },
    );
    push_rendered_lines(wrapped, meta.b_idx, meta.has_wl, meta.sel_bg, out);
}

fn render_paragraph_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    spans: &[InlineSpan],
    out: &mut Vec<RenderedLine>,
) {
    // Standalone display math block (`$$...$$`) renders as a clean multiline math box.
    if spans.len() == 1 {
        if let InlineSpan::Math {
            text,
            display: true,
        } = &spans[0]
        {
            render_display_math_block(ctx, meta, text, out);
            return;
        }
    }

    let theme = ctx.theme;
    let base_style = meta
        .container_text_style
        .unwrap_or(Style::default().fg(theme.fg_primary));
    let rendered = render_inline_spans(spans, theme, ctx.ui.show_inline_hrefs, base_style);
    let mut first_pfx = meta.outer_prefix.to_vec();
    if meta.top_level && meta.is_sel {
        first_pfx.push(Span::styled(
            if ctx.ui.icons.is_ascii() {
                "| "
            } else {
                "▎ "
            },
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let wrapped = wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first_pfx,
            cont: meta.outer_prefix,
        },
    );
    push_rendered_lines(wrapped, meta.b_idx, meta.has_wl, meta.sel_bg, out);
    if meta.top_level {
        push_plain(out, Line::from(""), None);
    }
}

fn render_display_math_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    text: &str,
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let (top_border, side_border, bottom_border) = if ctx.ui.icons.is_ascii() {
        ("+- math", "| ", "+-")
    } else {
        ("┌─ math", "│ ", "└─")
    };
    let outer_pfx = WrapPrefix {
        first: meta.outer_prefix,
        cont: meta.outer_prefix,
    };
    let top = wrap_styled_spans(
        &[Span::styled(top_border, theme.muted_style())],
        width,
        outer_pfx,
    );
    push_rendered_lines(top, meta.b_idx, false, meta.sel_bg, out);

    let math_style = Style::default()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::ITALIC);
    let mut body_pfx = meta.outer_prefix.to_vec();
    body_pfx.push(Span::styled(side_border, Style::default().fg(theme.border)));
    let trimmed = text.trim_matches('\n');
    let body = wrap_styled_spans(
        &[Span::styled(trimmed.to_string(), math_style)],
        width,
        WrapPrefix {
            first: &body_pfx,
            cont: &body_pfx,
        },
    );
    push_rendered_lines(body, meta.b_idx, false, meta.sel_bg, out);

    let bot = wrap_styled_spans(
        &[Span::styled(bottom_border, theme.muted_style())],
        width,
        outer_pfx,
    );
    push_rendered_lines(bot, meta.b_idx, false, meta.sel_bg, out);
    if meta.top_level {
        push_plain(out, Line::from(""), None);
    }
}

fn render_callout_block(
    ctx: &mut BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    callout_kind: CalloutKind,
    title: &str,
    collapsed: bool,
    body_blocks: &[NoteBlock],
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let c_color = theme.callout_color(callout_kind);
    let card_bg = if meta.is_sel {
        theme.bg_selected
    } else {
        theme.bg_card
    };
    let icons = &ctx.ui.icons;
    let ascii = icons.is_ascii();
    let fold = if collapsed {
        format!("{} ", icons.chevron_right)
    } else {
        String::new()
    };
    let glyph = if ascii {
        icons.info
    } else {
        callout_kind.glyph()
    };
    let bar = Span::styled(
        if ascii { "| " } else { "┃ " },
        Style::default().fg(c_color).add_modifier(Modifier::BOLD),
    );
    let mut nested_prefix = meta.outer_prefix.to_vec();
    nested_prefix.push(bar);

    let mut header_content = vec![Span::styled(
        format!("{fold}{glyph} {} ", callout_kind.label()),
        Style::default().fg(c_color).add_modifier(Modifier::BOLD),
    )];
    if !title.eq_ignore_ascii_case(callout_kind.label()) {
        header_content.push(Span::styled(
            format!("{} {title}", if ascii { "-" } else { "·" }),
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let header_lines = wrap_styled_spans(
        &header_content,
        ctx.width,
        WrapPrefix {
            first: &nested_prefix,
            cont: &nested_prefix,
        },
    );
    push_rendered_lines(header_lines, meta.b_idx, meta.has_wl, Some(card_bg), out);

    let body_style = Style::default().fg(theme.fg_secondary);
    for child in body_blocks {
        render_block_into(
            ctx,
            child,
            meta.b_idx,
            meta.is_sel,
            Some(card_bg),
            meta.has_wl,
            &nested_prefix,
            Some(body_style),
            false,
            out,
        );
    }
    if meta.top_level {
        push_plain(out, Line::from(""), None);
    }
}

fn render_blockquote_block(
    ctx: &mut BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    blocks: &[NoteBlock],
    out: &mut Vec<RenderedLine>,
) {
    let quote_style = ctx.theme.quote_style();
    let mut nested_prefix = meta.outer_prefix.to_vec();
    nested_prefix.push(Span::styled(
        if ctx.ui.icons.is_ascii() {
            "| "
        } else {
            "▎ "
        },
        Style::default().fg(ctx.theme.fg_muted),
    ));
    for child in blocks {
        render_block_into(
            ctx,
            child,
            meta.b_idx,
            meta.is_sel,
            meta.sel_bg,
            meta.has_wl,
            &nested_prefix,
            Some(quote_style),
            false,
            out,
        );
    }
    if meta.top_level {
        push_plain(out, Line::from(""), None);
    }
}

fn render_task_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    checked: bool,
    indent: usize,
    spans: &[InlineSpan],
    line_no: usize,
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let pad = " ".repeat(indent.min(8));
    let cursor = if meta.top_level && meta.is_sel {
        ctx.ui.icons.chevron_right
    } else {
        " "
    };
    let checkbox = if checked {
        ctx.ui.icons.check_on
    } else {
        ctx.ui.icons.check_off
    };
    let base_style = if checked {
        theme.muted_style().add_modifier(Modifier::CROSSED_OUT)
    } else {
        meta.container_text_style
            .unwrap_or(Style::default().fg(theme.fg_primary))
    };
    let mut first_pfx = meta.outer_prefix.to_vec();
    first_pfx.push(Span::styled(
        format!("{pad}{cursor} "),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));
    first_pfx.push(Span::styled(
        format!("{checkbox} "),
        Style::default()
            .fg(if checked { theme.success } else { theme.accent })
            .add_modifier(Modifier::BOLD),
    ));
    let marker_w = UnicodeWidthStr::width(pad.as_str())
        + UnicodeWidthStr::width(cursor)
        + UnicodeWidthStr::width(checkbox)
        + 2;
    let mut cont_pfx = meta.outer_prefix.to_vec();
    cont_pfx.push(Span::raw(" ".repeat(marker_w)));

    let rendered = render_inline_spans(spans, theme, ctx.ui.show_inline_hrefs, base_style);
    let hit_w = (meta.prefix_w + marker_w + 2).min(ctx.width) as u16;
    for (li, line) in wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first_pfx,
            cont: &cont_pfx,
        },
    )
    .into_iter()
    .enumerate()
    {
        out.push(RenderedLine {
            line,
            block_idx: Some(meta.b_idx),
            task_checkbox: (li == 0).then_some((line_no, hit_w)),
            has_wikilink: meta.has_wl,
            image_idx: None,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override: meta.sel_bg,
            preserve_bg_on_select: false,
            select_kind: if meta.top_level && li == 0 {
                SelectLineKind::TaskFirstLine
            } else {
                SelectLineKind::None
            },
        });
    }
}

fn render_list_item_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    marker: String,
    spans: &[InlineSpan],
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let base_style = meta
        .container_text_style
        .unwrap_or(Style::default().fg(theme.fg_primary));
    let cont_spaces = " ".repeat(UnicodeWidthStr::width(marker.as_str()));
    let mut first_pfx = meta.outer_prefix.to_vec();
    first_pfx.push(Span::styled(marker, Style::default().fg(theme.accent_soft)));
    let mut cont_pfx = meta.outer_prefix.to_vec();
    cont_pfx.push(Span::raw(cont_spaces));

    let rendered = render_inline_spans(spans, theme, ctx.ui.show_inline_hrefs, base_style);
    let wrapped = wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first_pfx,
            cont: &cont_pfx,
        },
    );
    push_rendered_lines(wrapped, meta.b_idx, meta.has_wl, meta.sel_bg, out);
}

fn render_footnote_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    label: &str,
    spans: &[InlineSpan],
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let mut first_pfx = meta.outer_prefix.to_vec();
    first_pfx.push(Span::styled(
        format!("[^{label}]: "),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));
    let mut cont_pfx = meta.outer_prefix.to_vec();
    cont_pfx.push(Span::raw("  "));
    let rendered = render_inline_spans(spans, theme, ctx.ui.show_inline_hrefs, theme.muted_style());
    let wrapped = wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first_pfx,
            cont: &cont_pfx,
        },
    );
    push_rendered_lines(wrapped, meta.b_idx, meta.has_wl, meta.sel_bg, out);
}

fn render_divider_block(
    ctx: &BlockRenderCtx<'_>,
    meta: &BlockMeta<'_>,
    out: &mut Vec<RenderedLine>,
) {
    let dash_w = ctx.width.saturating_sub(meta.prefix_w).clamp(1, 72);
    let wrapped = wrap_styled_spans(
        &[Span::styled(
            if ctx.ui.icons.is_ascii() { "-" } else { "─" }.repeat(dash_w),
            Style::default().fg(ctx.theme.divider),
        )],
        ctx.width,
        WrapPrefix {
            first: meta.outer_prefix,
            cont: meta.outer_prefix,
        },
    );
    push_rendered_lines(wrapped, meta.b_idx, false, meta.sel_bg, out);
}
