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
use crate::models::{InlineSpan, NoteBlock};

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
    let theme = ctx.theme;
    let width = ctx.width;
    let show_hrefs = ctx.ui.show_inline_hrefs;
    let prefix_w: usize = outer_prefix
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();

    match block {
        NoteBlock::Heading {
            level, text, spans, ..
        } => {
            if top_level
                && b_idx == 0
                && *level == 1
                && text.eq_ignore_ascii_case(&ctx.detail.summary.title)
            {
                return;
            }
            if top_level && !out.is_empty() {
                push_plain(out, Line::from(""), None);
            }
            let prefix = match level {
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
            let mut first_pfx = outer_prefix.to_vec();
            first_pfx.push(Span::styled(prefix.to_string(), style));
            let mut cont_pfx = outer_prefix.to_vec();
            cont_pfx.push(Span::raw(" ".repeat(UnicodeWidthStr::width(prefix))));
            let rendered = render_inline_spans(spans, theme, show_hrefs, style);
            for line in wrap_styled_spans(
                &rendered,
                width,
                WrapPrefix {
                    first: &first_pfx,
                    cont: &cont_pfx,
                },
            ) {
                out.push(RenderedLine {
                    line,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
        }

        NoteBlock::Paragraph { spans, .. } => {
            // Standalone display math block (`$$...$$`) renders as a clean multiline math box.
            if spans.len() == 1 {
                if let InlineSpan::Math {
                    text,
                    display: true,
                } = &spans[0]
                {
                    for line in wrap_styled_spans(
                        &[Span::styled("┌─ math", theme.muted_style())],
                        width,
                        WrapPrefix {
                            first: outer_prefix,
                            cont: outer_prefix,
                        },
                    ) {
                        out.push(RenderedLine {
                            line,
                            block_idx: Some(b_idx),
                            task_checkbox: None,
                            has_wikilink: false,
                            image_idx: None,
                            html_pill: None,
                            action_pills: SmallVec::new(),
                            bg_override: sel_bg,
                            preserve_bg_on_select: false,
                            select_kind: SelectLineKind::None,
                        });
                    }
                    let math_style = Style::default()
                        .fg(theme.accent_soft)
                        .add_modifier(Modifier::ITALIC);
                    let mut body_pfx = outer_prefix.to_vec();
                    body_pfx.push(Span::styled("│ ", Style::default().fg(theme.border)));
                    let trimmed = text.trim_matches('\n');
                    for line in wrap_styled_spans(
                        &[Span::styled(trimmed.to_string(), math_style)],
                        width,
                        WrapPrefix {
                            first: &body_pfx,
                            cont: &body_pfx,
                        },
                    ) {
                        out.push(RenderedLine {
                            line,
                            block_idx: Some(b_idx),
                            task_checkbox: None,
                            has_wikilink: false,
                            image_idx: None,
                            html_pill: None,
                            action_pills: SmallVec::new(),
                            bg_override: sel_bg,
                            preserve_bg_on_select: false,
                            select_kind: SelectLineKind::None,
                        });
                    }
                    for line in wrap_styled_spans(
                        &[Span::styled("└─", theme.muted_style())],
                        width,
                        WrapPrefix {
                            first: outer_prefix,
                            cont: outer_prefix,
                        },
                    ) {
                        out.push(RenderedLine {
                            line,
                            block_idx: Some(b_idx),
                            task_checkbox: None,
                            has_wikilink: false,
                            image_idx: None,
                            html_pill: None,
                            action_pills: SmallVec::new(),
                            bg_override: sel_bg,
                            preserve_bg_on_select: false,
                            select_kind: SelectLineKind::None,
                        });
                    }
                    if top_level {
                        push_plain(out, Line::from(""), None);
                    }
                    return;
                }
            }

            let base_style = container_text_style.unwrap_or(Style::default().fg(theme.fg_primary));
            let rendered = render_inline_spans(spans, theme, show_hrefs, base_style);
            let mut first_pfx = outer_prefix.to_vec();
            if top_level && is_sel {
                first_pfx.push(Span::styled(
                    "▎ ",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            for wrapped in wrap_styled_spans(
                &rendered,
                width,
                WrapPrefix {
                    first: &first_pfx,
                    cont: outer_prefix,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
            if top_level {
                push_plain(out, Line::from(""), None);
            }
        }

        NoteBlock::HtmlEmbed {
            raw_html,
            summary_lines,
            ..
        } => {
            let args = EmbedRenderArgs {
                b_idx,
                is_sel,
                sel_bg,
                has_wl,
                outer_prefix,
                prefix_w,
                top_level,
            };
            render_html_embed(ctx, &args, raw_html, summary_lines, out);
        }
        NoteBlock::Callout {
            callout_kind,
            title,
            collapsed,
            body_blocks,
            ..
        } => {
            let c_color = theme.callout_color(*callout_kind);
            let card_bg = if is_sel {
                theme.bg_selected
            } else {
                theme.bg_card
            };
            let fold = if *collapsed { "▸ " } else { "" };
            let bar = Span::styled(
                "┃ ",
                Style::default().fg(c_color).add_modifier(Modifier::BOLD),
            );
            let mut nested_prefix = outer_prefix.to_vec();
            nested_prefix.push(bar);

            let mut header_content = vec![Span::styled(
                format!("{fold}{} {} ", callout_kind.glyph(), callout_kind.label()),
                Style::default().fg(c_color).add_modifier(Modifier::BOLD),
            )];
            if !title.eq_ignore_ascii_case(callout_kind.label()) {
                header_content.push(Span::styled(
                    format!("· {title}"),
                    Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            for wrapped in wrap_styled_spans(
                &header_content,
                width,
                WrapPrefix {
                    first: &nested_prefix,
                    cont: &nested_prefix,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: Some(card_bg),
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }

            let body_style = Style::default().fg(theme.fg_secondary);
            for child in body_blocks {
                render_block_into(
                    ctx,
                    child,
                    b_idx,
                    is_sel,
                    Some(card_bg),
                    has_wl,
                    &nested_prefix,
                    Some(body_style),
                    false,
                    out,
                );
            }
            if top_level {
                push_plain(out, Line::from(""), None);
            }
        }

        NoteBlock::Blockquote { blocks, .. } => {
            let mut nested_prefix = outer_prefix.to_vec();
            nested_prefix.push(Span::styled("▎ ", Style::default().fg(theme.fg_muted)));
            for child in blocks {
                render_block_into(
                    ctx,
                    child,
                    b_idx,
                    is_sel,
                    sel_bg,
                    has_wl,
                    &nested_prefix,
                    Some(theme.quote_style()),
                    false,
                    out,
                );
            }
            if top_level {
                push_plain(out, Line::from(""), None);
            }
        }

        NoteBlock::Task {
            checked,
            indent,
            spans,
            line_no,
            ..
        } => {
            let pad = " ".repeat((*indent).min(8));
            let cursor = if top_level && is_sel { "▸ " } else { "  " };
            let checkbox = if *checked { "☑ " } else { "☐ " };
            let base_style = if *checked {
                theme.muted_style().add_modifier(Modifier::CROSSED_OUT)
            } else {
                container_text_style.unwrap_or(Style::default().fg(theme.fg_primary))
            };
            let mut first_pfx = outer_prefix.to_vec();
            first_pfx.push(Span::styled(
                format!("{pad}{cursor}"),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            first_pfx.push(Span::styled(
                checkbox.to_string(),
                Style::default()
                    .fg(if *checked {
                        theme.success
                    } else {
                        theme.accent
                    })
                    .add_modifier(Modifier::BOLD),
            ));
            let marker_w = UnicodeWidthStr::width(pad.as_str())
                + UnicodeWidthStr::width(cursor)
                + UnicodeWidthStr::width(checkbox);
            let mut cont_pfx = outer_prefix.to_vec();
            cont_pfx.push(Span::raw(" ".repeat(marker_w)));

            let rendered = render_inline_spans(spans, theme, show_hrefs, base_style);
            let hit_w = (prefix_w + marker_w + 2).min(width) as u16;
            for (li, line) in wrap_styled_spans(
                &rendered,
                width,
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
                    block_idx: Some(b_idx),
                    task_checkbox: (li == 0).then_some((*line_no, hit_w)),
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: if top_level && li == 0 {
                        SelectLineKind::TaskFirstLine
                    } else {
                        SelectLineKind::None
                    },
                });
            }
        }

        NoteBlock::BulletItem { indent, spans, .. } => {
            let pad = " ".repeat((*indent).min(8));
            let base_style = container_text_style.unwrap_or(Style::default().fg(theme.fg_primary));
            let marker = format!("{pad}  • ");
            let cont_spaces = " ".repeat(UnicodeWidthStr::width(marker.as_str()));
            let mut first_pfx = outer_prefix.to_vec();
            first_pfx.push(Span::styled(marker, Style::default().fg(theme.accent_soft)));
            let mut cont_pfx = outer_prefix.to_vec();
            cont_pfx.push(Span::raw(cont_spaces));

            let rendered = render_inline_spans(spans, theme, show_hrefs, base_style);
            for wrapped in wrap_styled_spans(
                &rendered,
                width,
                WrapPrefix {
                    first: &first_pfx,
                    cont: &cont_pfx,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
        }

        NoteBlock::NumberedItem {
            number,
            indent,
            spans,
            ..
        } => {
            let pad = " ".repeat((*indent).min(8));
            let base_style = container_text_style.unwrap_or(Style::default().fg(theme.fg_primary));
            let marker = format!("{pad}  {number}. ");
            let cont_spaces = " ".repeat(UnicodeWidthStr::width(marker.as_str()));
            let mut first_pfx = outer_prefix.to_vec();
            first_pfx.push(Span::styled(marker, Style::default().fg(theme.accent_soft)));
            let mut cont_pfx = outer_prefix.to_vec();
            cont_pfx.push(Span::raw(cont_spaces));

            let rendered = render_inline_spans(spans, theme, show_hrefs, base_style);
            for wrapped in wrap_styled_spans(
                &rendered,
                width,
                WrapPrefix {
                    first: &first_pfx,
                    cont: &cont_pfx,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
        }

        NoteBlock::CodeBlock { language, code, .. } => {
            let args = EmbedRenderArgs {
                b_idx,
                is_sel,
                sel_bg,
                has_wl,
                outer_prefix,
                prefix_w,
                top_level,
            };
            render_code_block(ctx, &args, language, code, out);
        }

        NoteBlock::Table {
            headers,
            rows,
            alignments,
            ..
        } => {
            let args = EmbedRenderArgs {
                b_idx,
                is_sel,
                sel_bg,
                has_wl,
                outer_prefix,
                prefix_w,
                top_level,
            };
            render_table(ctx, &args, headers, rows, alignments, out);
        }
        NoteBlock::FootnoteDef { label, spans, .. } => {
            let mut first_pfx = outer_prefix.to_vec();
            first_pfx.push(Span::styled(
                format!("[^{label}]: "),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            let mut cont_pfx = outer_prefix.to_vec();
            cont_pfx.push(Span::raw("  "));
            let rendered = render_inline_spans(spans, theme, show_hrefs, theme.muted_style());
            for wrapped in wrap_styled_spans(
                &rendered,
                width,
                WrapPrefix {
                    first: &first_pfx,
                    cont: &cont_pfx,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: has_wl,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
        }

        NoteBlock::ImageEmbed {
            raw_target,
            alt,
            resolved_path,
            ..
        } => {
            let args = EmbedRenderArgs {
                b_idx,
                is_sel,
                sel_bg,
                has_wl,
                outer_prefix,
                prefix_w,
                top_level,
            };
            render_image_embed(ctx, &args, raw_target, alt, resolved_path, out);
        }

        NoteBlock::NoteEmbed {
            target,
            heading,
            resolved_path,
            ..
        } => {
            let args = EmbedRenderArgs {
                b_idx,
                is_sel,
                sel_bg,
                has_wl,
                outer_prefix,
                prefix_w,
                top_level,
            };
            render_note_embed(ctx, &args, target, heading, resolved_path, out);
        }
        NoteBlock::Divider { .. } => {
            let dash_w = width.saturating_sub(prefix_w).clamp(1, 72);
            for wrapped in wrap_styled_spans(
                &[Span::styled(
                    "─".repeat(dash_w),
                    Style::default().fg(theme.divider),
                )],
                width,
                WrapPrefix {
                    first: outer_prefix,
                    cont: outer_prefix,
                },
            ) {
                out.push(RenderedLine {
                    line: wrapped,
                    block_idx: Some(b_idx),
                    task_checkbox: None,
                    has_wikilink: false,
                    image_idx: None,
                    html_pill: None,
                    action_pills: SmallVec::new(),
                    bg_override: sel_bg,
                    preserve_bg_on_select: false,
                    select_kind: SelectLineKind::None,
                });
            }
        }
    }
}
