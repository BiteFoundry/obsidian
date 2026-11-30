use bitefoundry_html::{
    render_wrapped_table, wrap_styled_spans, TableAlign, TableBorder, TableSpec, WrapPrefix,
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::inline::render_inline_spans;
use crate::{
    models::{CalloutKind, InlineSpan, NoteBlock, NoteDetail, TableAlignment},
    ui::theme::Theme,
};

struct PrintCtx<'a> {
    detail: &'a NoteDetail,
    theme: &'a Theme,
    icons: bitefoundry_tui_chrome::IconSet,
    width: usize,
}

impl PrintCtx<'_> {
    fn ascii(&self) -> bool {
        self.icons.is_ascii()
    }

    fn rule_ch(&self) -> &'static str {
        if self.ascii() {
            "-"
        } else {
            "─"
        }
    }

    fn bar_ch(&self) -> &'static str {
        if self.ascii() {
            "| "
        } else {
            "│ "
        }
    }

    fn body_style(&self) -> Style {
        Style::default().fg(self.theme.fg_primary)
    }
}

/// Renders a note into styled Ratatui [`Line`]s suitable for non-interactive CLI `-p` / `--print`
/// and `--pager` output via [`bitefoundry_tui_chrome::print_lines_with_pager`].
pub fn render_note_print_lines(
    detail: &NoteDetail,
    theme: &Theme,
    icons: bitefoundry_tui_chrome::IconSet,
    width: usize,
) -> Vec<Line<'static>> {
    use crate::safe_text::sanitize_terminal_inline;

    let width = width.max(20);
    let ascii = icons.is_ascii();
    let mut out: Vec<Line<'static>> = Vec::new();

    // Title + optional bookmark marker
    let mut title_spans = vec![Span::styled(
        sanitize_terminal_inline(&detail.summary.title).into_owned(),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    if detail.summary.is_bookmarked {
        let bm = if ascii { " [*]" } else { " ★" };
        title_spans.push(Span::styled(bm, Style::default().fg(theme.warning)));
    }
    out.extend(wrap_styled_spans(&title_spans, width, WrapPrefix::empty()));

    // Metadata subtitle (path, words, links)
    let sep = if ascii { " | " } else { " · " };
    let meta = format!(
        "{}{sep}{} words{sep}in {} / out {}",
        sanitize_terminal_inline(&detail.summary.rel_path),
        detail.summary.word_count,
        detail.backlinks.len(),
        detail.outgoing_links.len(),
    );
    out.push(Line::from(Span::styled(meta, theme.muted_style())));

    // Frontmatter tags
    if !detail.summary.tags.is_empty() {
        let mut tag_spans = Vec::new();
        for (i, t) in detail.summary.tags.iter().enumerate() {
            if i > 0 {
                tag_spans.push(Span::raw(" "));
            }
            tag_spans.push(Span::styled(
                format!("#{}", sanitize_terminal_inline(t)),
                theme.tag_pill_style(),
            ));
        }
        out.extend(wrap_styled_spans(&tag_spans, width, WrapPrefix::empty()));
    }

    let rule_ch = if ascii { "-" } else { "─" };
    out.push(Line::from(Span::styled(
        rule_ch.repeat(width.min(84)),
        Style::default().fg(theme.divider),
    )));

    let ctx = PrintCtx {
        detail,
        theme,
        icons,
        width,
    };
    for (b_idx, block) in detail.parsed.blocks.iter().enumerate() {
        render_print_block_into(&ctx, block, b_idx, &[], true, &mut out);
    }

    // Sanitize any raw control characters inside spans so untrusted markdown cannot emit escapes.
    for line in &mut out {
        for span in &mut line.spans {
            if span.content.chars().any(|c| c.is_control() && c != '\t') {
                span.content = sanitize_terminal_inline(&span.content).into_owned().into();
            }
        }
    }

    out
}

fn render_print_block_into(
    ctx: &PrintCtx<'_>,
    block: &NoteBlock,
    b_idx: usize,
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    let theme = ctx.theme;
    match block {
        NoteBlock::Heading {
            level, text, spans, ..
        } => render_print_heading(
            ctx,
            *level,
            text,
            spans,
            b_idx,
            outer_prefix,
            top_level,
            out,
        ),
        NoteBlock::Paragraph { spans, .. } => {
            let rendered = render_inline_spans(spans, theme, true, ctx.body_style());
            out.extend(wrap_styled_spans(
                &rendered,
                ctx.width,
                WrapPrefix {
                    first: outer_prefix,
                    cont: outer_prefix,
                },
            ));
            if top_level {
                out.push(Line::from(""));
            }
        }
        NoteBlock::Callout {
            callout_kind,
            title,
            body_blocks,
            ..
        } => render_print_callout(
            ctx,
            *callout_kind,
            title,
            body_blocks,
            b_idx,
            outer_prefix,
            top_level,
            out,
        ),
        NoteBlock::Task {
            checked,
            indent,
            spans,
            ..
        } => render_print_task(ctx, *checked, *indent, spans, outer_prefix, out),
        NoteBlock::BulletItem { indent, spans, .. } => {
            render_print_bullet_item(ctx, *indent, spans, outer_prefix, out);
        }
        NoteBlock::NumberedItem {
            number,
            indent,
            spans,
            ..
        } => render_print_numbered_item(ctx, number, *indent, spans, outer_prefix, out),
        NoteBlock::CodeBlock { language, code, .. } => {
            render_print_code_block(ctx, language, code, outer_prefix, top_level, out);
        }
        NoteBlock::Blockquote { blocks, .. } => {
            let mut q_pfx = outer_prefix.to_vec();
            q_pfx.push(Span::styled(
                ctx.bar_ch(),
                Style::default().fg(theme.accent_soft),
            ));
            for child in blocks {
                render_print_block_into(ctx, child, b_idx, &q_pfx, false, out);
            }
            if top_level {
                out.push(Line::from(""));
            }
        }
        NoteBlock::Table {
            headers,
            rows,
            alignments,
            ..
        } => render_print_table(ctx, headers, rows, alignments, outer_prefix, top_level, out),
        NoteBlock::HtmlEmbed { summary_lines, .. } => {
            render_print_html_embed(ctx, summary_lines, outer_prefix, top_level, out);
        }
        NoteBlock::FootnoteDef { label, spans, .. } => {
            let mut first = outer_prefix.to_vec();
            first.push(Span::styled(
                format!("[^{label}]: "),
                Style::default().fg(theme.accent),
            ));
            let rendered = render_inline_spans(spans, theme, true, theme.muted_style());
            out.extend(wrap_styled_spans(
                &rendered,
                ctx.width,
                WrapPrefix {
                    first: &first,
                    cont: outer_prefix,
                },
            ));
        }
        NoteBlock::ImageEmbed {
            raw_target, alt, ..
        } => {
            let caption = if alt.is_empty() {
                raw_target.as_str()
            } else {
                alt.as_str()
            };
            out.push(Line::from(Span::styled(
                format!("[Image: {caption}]"),
                Style::default().fg(theme.info),
            )));
        }
        NoteBlock::NoteEmbed {
            target,
            heading,
            resolved_path,
            ..
        } => {
            let label = match heading {
                Some(h) => format!("{target}#{h}"),
                None => target.clone(),
            };
            out.push(Line::from(vec![
                Span::styled(
                    format!("{} Embed: ", ctx.icons.link),
                    Style::default().fg(theme.accent),
                ),
                Span::styled(label, theme.wikilink_style(resolved_path.is_some())),
            ]));
        }
        NoteBlock::Divider { .. } => {
            out.push(Line::from(Span::styled(
                ctx.rule_ch().repeat(ctx.width.min(72)),
                Style::default().fg(theme.divider),
            )));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_print_heading(
    ctx: &PrintCtx<'_>,
    level: u8,
    text: &str,
    spans: &[InlineSpan],
    b_idx: usize,
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    if top_level && b_idx == 0 && level == 1 && text.eq_ignore_ascii_case(&ctx.detail.summary.title)
    {
        return;
    }
    if top_level && !out.is_empty() {
        out.push(Line::from(""));
    }
    let prefix = match level {
        1 => {
            if ctx.ascii() {
                "# "
            } else {
                "▍ "
            }
        }
        2 => "## ",
        3 => "### ",
        _ => "#### ",
    };
    let style = match level {
        1 => Style::default()
            .fg(ctx.theme.accent)
            .add_modifier(Modifier::BOLD),
        2 => Style::default()
            .fg(ctx.theme.accent_soft)
            .add_modifier(Modifier::BOLD),
        _ => Style::default()
            .fg(ctx.theme.fg_primary)
            .add_modifier(Modifier::BOLD),
    };
    let mut first = outer_prefix.to_vec();
    first.push(Span::styled(prefix.to_string(), style));
    let mut cont = outer_prefix.to_vec();
    cont.push(Span::raw(" ".repeat(UnicodeWidthStr::width(prefix))));
    let rendered = render_inline_spans(spans, ctx.theme, true, style);
    out.extend(wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first,
            cont: &cont,
        },
    ));
}

#[allow(clippy::too_many_arguments)]
fn render_print_callout(
    ctx: &PrintCtx<'_>,
    callout_kind: CalloutKind,
    title: &str,
    body_blocks: &[NoteBlock],
    b_idx: usize,
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    let color = ctx.theme.callout_color(callout_kind);
    let mut pfx = outer_prefix.to_vec();
    pfx.push(Span::styled(
        if ctx.ascii() { "| " } else { "┃ " },
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    ));
    let header = format!(
        "{} {}",
        callout_kind.label(),
        if title.is_empty() { "" } else { title }
    );
    out.extend(wrap_styled_spans(
        &[Span::styled(
            header.trim().to_string(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )],
        ctx.width,
        WrapPrefix {
            first: &pfx,
            cont: &pfx,
        },
    ));
    for child in body_blocks {
        render_print_block_into(ctx, child, b_idx, &pfx, false, out);
    }
    if top_level {
        out.push(Line::from(""));
    }
}

fn render_print_task(
    ctx: &PrintCtx<'_>,
    checked: bool,
    indent: usize,
    spans: &[InlineSpan],
    outer_prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent.min(8));
    let box_str = if checked {
        ctx.icons.check_on
    } else {
        ctx.icons.check_off
    };
    let box_style = if checked {
        Style::default().fg(ctx.theme.success)
    } else {
        Style::default().fg(ctx.theme.accent_soft)
    };
    let text_style = if checked {
        ctx.theme.muted_style().add_modifier(Modifier::CROSSED_OUT)
    } else {
        ctx.body_style()
    };
    let mut first = outer_prefix.to_vec();
    first.push(Span::raw(format!("  {pad}")));
    first.push(Span::styled(format!("{box_str} "), box_style));
    let mut cont = outer_prefix.to_vec();
    cont.push(Span::raw(
        " ".repeat(2 + pad.len() + UnicodeWidthStr::width(box_str) + 1),
    ));
    let rendered = render_inline_spans(spans, ctx.theme, true, text_style);
    out.extend(wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first,
            cont: &cont,
        },
    ));
}

fn render_print_bullet_item(
    ctx: &PrintCtx<'_>,
    indent: usize,
    spans: &[InlineSpan],
    outer_prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent.min(8));
    let bullet = if ctx.ascii() { "- " } else { "• " };
    let mut first = outer_prefix.to_vec();
    first.push(Span::raw(format!("  {pad}")));
    first.push(Span::styled(
        bullet,
        Style::default().fg(ctx.theme.accent_soft),
    ));
    let mut cont = outer_prefix.to_vec();
    cont.push(Span::raw(" ".repeat(4 + pad.len())));
    let rendered = render_inline_spans(spans, ctx.theme, true, ctx.body_style());
    out.extend(wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first,
            cont: &cont,
        },
    ));
}

fn render_print_numbered_item(
    ctx: &PrintCtx<'_>,
    number: &str,
    indent: usize,
    spans: &[InlineSpan],
    outer_prefix: &[Span<'static>],
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent.min(8));
    let num_pfx = format!("{number}. ");
    let mut first = outer_prefix.to_vec();
    first.push(Span::raw(format!("  {pad}")));
    first.push(Span::styled(
        num_pfx.clone(),
        Style::default().fg(ctx.theme.accent_soft),
    ));
    let mut cont = outer_prefix.to_vec();
    cont.push(Span::raw(
        " ".repeat(2 + pad.len() + UnicodeWidthStr::width(num_pfx.as_str())),
    ));
    let rendered = render_inline_spans(spans, ctx.theme, true, ctx.body_style());
    out.extend(wrap_styled_spans(
        &rendered,
        ctx.width,
        WrapPrefix {
            first: &first,
            cont: &cont,
        },
    ));
}

fn render_print_code_block(
    ctx: &PrintCtx<'_>,
    language: &str,
    code: &str,
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    let label = if language.is_empty() {
        "code"
    } else {
        language
    };
    let top = if ctx.ascii() {
        format!(
            "+-- {label} {}",
            "-".repeat(ctx.width.saturating_sub(label.len() + 6).min(60))
        )
    } else {
        format!(
            "╭─ {label} {}",
            "─".repeat(ctx.width.saturating_sub(label.len() + 5).min(60))
        )
    };
    out.push(Line::from(Span::styled(top, ctx.theme.muted_style())));
    let mut code_pfx = outer_prefix.to_vec();
    code_pfx.push(Span::styled(
        ctx.bar_ch(),
        Style::default().fg(ctx.theme.border),
    ));
    for code_line in code.lines() {
        out.extend(wrap_styled_spans(
            &[Span::styled(code_line.to_string(), ctx.theme.code_style())],
            ctx.width,
            WrapPrefix {
                first: &code_pfx,
                cont: &code_pfx,
            },
        ));
    }
    let bot = if ctx.ascii() {
        format!("+{}", "-".repeat(ctx.width.saturating_sub(2).min(64)))
    } else {
        format!("╰{}", "─".repeat(ctx.width.saturating_sub(2).min(64)))
    };
    out.push(Line::from(Span::styled(bot, ctx.theme.muted_style())));
    if top_level {
        out.push(Line::from(""));
    }
}

fn render_print_table(
    ctx: &PrintCtx<'_>,
    headers: &[Vec<InlineSpan>],
    rows: &[Vec<Vec<InlineSpan>>],
    alignments: &[TableAlignment],
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    let theme = ctx.theme;
    let body_style = ctx.body_style();
    let header_cells: Vec<Vec<Span<'static>>> = headers
        .iter()
        .map(|c| {
            render_inline_spans(
                c,
                theme,
                true,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )
        })
        .collect();
    let row_cells: Vec<Vec<Vec<Span<'static>>>> = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| render_inline_spans(c, theme, true, body_style))
                .collect()
        })
        .collect();
    let aligns: Vec<TableAlign> = alignments
        .iter()
        .map(|a| match a {
            TableAlignment::Left => TableAlign::Left,
            TableAlignment::Center => TableAlign::Center,
            TableAlignment::Right => TableAlign::Right,
        })
        .collect();
    let spec = TableSpec {
        headers: &header_cells,
        rows: &row_cells,
        alignments: &aligns,
        border: TableBorder::Box,
        prefix: outer_prefix,
        border_style: Style::default().fg(theme.border),
        header_style: Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        cell_style: body_style,
    };
    out.extend(render_wrapped_table(&spec, ctx.width));
    if top_level {
        out.push(Line::from(""));
    }
}

fn render_print_html_embed(
    ctx: &PrintCtx<'_>,
    summary_lines: &[String],
    outer_prefix: &[Span<'static>],
    top_level: bool,
    out: &mut Vec<Line<'static>>,
) {
    let mut pfx = outer_prefix.to_vec();
    pfx.push(Span::styled(
        ctx.bar_ch(),
        Style::default().fg(ctx.theme.info),
    ));
    out.push(Line::from(vec![
        Span::styled(ctx.bar_ch(), Style::default().fg(ctx.theme.info)),
        Span::styled("[HTML Embed]", Style::default().fg(ctx.theme.info)),
    ]));
    for s in summary_lines {
        out.extend(wrap_styled_spans(
            &[Span::styled(s.clone(), ctx.theme.muted_style())],
            ctx.width,
            WrapPrefix {
                first: &pfx,
                cont: &pfx,
            },
        ));
    }
    if top_level {
        out.push(Line::from(""));
    }
}
