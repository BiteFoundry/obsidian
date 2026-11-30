use bitefoundry_html::{
    render_wrapped_table, wrap_styled_spans, TableAlign, TableBorder, TableSpec, WrapPrefix,
};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use smallvec::SmallVec;
use unicode_width::UnicodeWidthStr;

use super::{
    cache::{RenderedLine, SelectLineKind},
    inline::render_inline_spans,
    layout::BlockRenderCtx,
    push_plain,
};
use crate::{
    models::{InlineSpan, TableAlignment},
    ui::overlays::html_preview::{html_theme_from_ui, is_html_code_language},
};

pub(super) struct EmbedRenderArgs<'a> {
    pub(super) b_idx: usize,
    pub(super) is_sel: bool,
    pub(super) sel_bg: Option<Color>,
    pub(super) has_wl: bool,
    pub(super) outer_prefix: &'a [Span<'static>],
    pub(super) prefix_w: usize,
    pub(super) top_level: bool,
}

pub(super) fn render_html_embed(
    ctx: &mut BlockRenderCtx<'_>,
    args: &EmbedRenderArgs<'_>,
    raw_html: &str,
    summary_lines: &[String],
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let show_hrefs = ctx.ui.show_inline_hrefs;
    let b_idx = args.b_idx;
    let is_sel = args.is_sel;
    let sel_bg = args.sel_bg;
    let outer_prefix = args.outer_prefix;
    let prefix_w = args.prefix_w;
    let top_level = args.top_level;
    let pill = "[H: HTML]";
    let pill_w = UnicodeWidthStr::width(pill) as u16;
    let card_bg = if is_sel {
        theme.bg_selected
    } else {
        theme.bg_card
    };
    let banner_content = vec![
        Span::styled(" ◈ Embedded HTML · ", theme.muted_style()),
        Span::styled(
            pill,
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_card)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    for wrapped in wrap_styled_spans(
        &banner_content,
        width,
        WrapPrefix {
            first: outer_prefix,
            cont: outer_prefix,
        },
    ) {
        let mut pill_hit = None;
        let mut col = 0usize;
        for sp in &wrapped.spans {
            if let Some(pos) = sp.content.find(pill) {
                let x_off = col + UnicodeWidthStr::width(&sp.content[..pos]);
                pill_hit = Some((x_off as u16, pill_w, b_idx));
                break;
            }
            col += UnicodeWidthStr::width(sp.content.as_ref());
        }
        out.push(RenderedLine {
            line: wrapped,
            block_idx: Some(b_idx),
            task_checkbox: None,
            has_wikilink: false,
            image_idx: None,
            html_pill: pill_hit,
            action_pills: SmallVec::new(),
            bg_override: Some(card_bg),
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }

    // Render ONLY a sanitized `bitefoundry_html::render_dom()` summary preview (max 8 lines).
    // Never fall through to raw HTML text.
    let doc = bitefoundry_html::DomDocument::parse(raw_html);
    let html_theme = html_theme_from_ui(theme);
    let preview_w = width
        .saturating_sub(prefix_w + 2)
        .clamp(1, u16::MAX as usize) as u16;
    let rendered_html =
        bitefoundry_html::render_dom(&doc, preview_w, &html_theme, None, None, show_hrefs);
    let mut non_blank: Vec<Line<'static>> = rendered_html
        .lines
        .into_iter()
        .filter(|l| l.spans.iter().any(|s| !s.content.trim().is_empty()))
        .collect();

    if non_blank.is_empty() && !summary_lines.is_empty() {
        non_blank = summary_lines
            .iter()
            .map(|s| Line::from(Span::styled(s.clone(), theme.muted_style())))
            .collect();
    }

    const MAX_HTML_PREVIEW_LINES: usize = 8;
    let mut body_pfx = outer_prefix.to_vec();
    body_pfx.push(if top_level && is_sel {
        Span::styled(
            "▎ ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("  ", theme.muted_style())
    });

    if non_blank.is_empty() {
        if !rendered_html.graphics.is_empty() {
            for wrapped in wrap_styled_spans(
                &[Span::styled(
                    "◇ Embedded graphic · press H to view",
                    theme.muted_style(),
                )],
                width,
                WrapPrefix {
                    first: &body_pfx,
                    cont: &body_pfx,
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
                    select_kind: if top_level {
                        SelectLineKind::HtmlEmbedBody
                    } else {
                        SelectLineKind::None
                    },
                });
            }
        }
    } else {
        let truncated = non_blank.len() > MAX_HTML_PREVIEW_LINES;
        let take_n = if truncated {
            MAX_HTML_PREVIEW_LINES - 1
        } else {
            non_blank.len()
        };
        for line in non_blank.into_iter().take(take_n) {
            for wrapped in wrap_styled_spans(
                &line.spans,
                width,
                WrapPrefix {
                    first: &body_pfx,
                    cont: &body_pfx,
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
                    select_kind: if top_level {
                        SelectLineKind::HtmlEmbedBody
                    } else {
                        SelectLineKind::None
                    },
                });
            }
        }
        if truncated {
            for wrapped in wrap_styled_spans(
                &[Span::styled(
                    "… press H for full HTML preview",
                    theme.muted_style(),
                )],
                width,
                WrapPrefix {
                    first: &body_pfx,
                    cont: &body_pfx,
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
                    select_kind: if top_level {
                        SelectLineKind::HtmlEmbedBody
                    } else {
                        SelectLineKind::None
                    },
                });
            }
        }
    }

    if top_level {
        push_plain(out, Line::from(""), None);
    }
}

pub(super) fn render_code_block(
    ctx: &mut BlockRenderCtx<'_>,
    args: &EmbedRenderArgs<'_>,
    language: &str,
    code: &str,
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let b_idx = args.b_idx;
    let is_sel = args.is_sel;
    let outer_prefix = args.outer_prefix;
    let prefix_w = args.prefix_w;
    let top_level = args.top_level;
    let code_bg = if is_sel {
        theme.bg_selected
    } else {
        theme.bg_code
    };
    let lang_label = if language.is_empty() {
        "code"
    } else {
        language
    };
    let is_html = is_html_code_language(language) && !code.trim().is_empty();
    let lang_w = UnicodeWidthStr::width(lang_label);
    let html_suffix_w = if is_html { 10 } else { 0 };
    let fixed_w = 3 + lang_w + 1 + 9 + html_suffix_w;
    let bar_w = width.saturating_sub(prefix_w + fixed_w).min(50);

    let mut hdr_content = vec![
        Span::styled("╭─ ", Style::default().fg(theme.border)),
        Span::styled(
            format!("{lang_label} "),
            Style::default()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if bar_w > 0 {
        hdr_content.push(Span::styled(
            "─".repeat(bar_w),
            Style::default().fg(theme.border),
        ));
    }
    hdr_content.push(Span::styled(" [y copy]", theme.muted_style()));
    if is_html {
        hdr_content.push(Span::raw(" "));
        hdr_content.push(Span::styled(
            "[H: HTML]",
            Style::default()
                .fg(theme.accent)
                .bg(theme.bg_card)
                .add_modifier(Modifier::BOLD),
        ));
    }
    for wrapped in wrap_styled_spans(
        &hdr_content,
        width,
        WrapPrefix {
            first: outer_prefix,
            cont: outer_prefix,
        },
    ) {
        let html_pill = if is_html {
            let mut col = 0usize;
            let mut found = None;
            for sp in &wrapped.spans {
                if let Some(pos) = sp.content.find("[H: HTML]") {
                    let x_off = col + UnicodeWidthStr::width(&sp.content[..pos]);
                    found = Some((x_off as u16, 9u16, b_idx));
                    break;
                }
                col += UnicodeWidthStr::width(sp.content.as_ref());
            }
            found
        } else {
            None
        };
        out.push(RenderedLine {
            line: wrapped,
            block_idx: Some(b_idx),
            task_checkbox: None,
            has_wikilink: false,
            image_idx: None,
            html_pill,
            action_pills: SmallVec::new(),
            bg_override: Some(code_bg),
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }

    let mut code_pfx = outer_prefix.to_vec();
    code_pfx.push(Span::styled("│ ", Style::default().fg(theme.border)));
    let code_style = Style::default().fg(theme.code_fg);
    for code_line in code.lines() {
        for wrapped in wrap_styled_spans(
            &[Span::styled(code_line.to_string(), code_style)],
            width,
            WrapPrefix {
                first: &code_pfx,
                cont: &code_pfx,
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
                bg_override: Some(code_bg),
                preserve_bg_on_select: false,
                select_kind: SelectLineKind::None,
            });
        }
    }

    let dash_w = width.saturating_sub(prefix_w + 1).min(64);
    let ftr_text = format!("╰{}", "─".repeat(dash_w));
    for wrapped in wrap_styled_spans(
        &[Span::styled(ftr_text, Style::default().fg(theme.border))],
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
            bg_override: Some(code_bg),
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }
    if top_level {
        push_plain(out, Line::from(""), None);
    }
}

pub(super) fn render_table(
    ctx: &mut BlockRenderCtx<'_>,
    args: &EmbedRenderArgs<'_>,
    headers: &[Vec<InlineSpan>],
    rows: &[Vec<Vec<InlineSpan>>],
    alignments: &[TableAlignment],
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let show_hrefs = ctx.ui.show_inline_hrefs;
    let b_idx = args.b_idx;
    let sel_bg = args.sel_bg;
    let has_wl = args.has_wl;
    let outer_prefix = args.outer_prefix;
    let top_level = args.top_level;
    let header_style = Style::default()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let cell_style = Style::default().fg(theme.fg_primary);
    let border_style = Style::default().fg(theme.border);

    let rendered_headers: Vec<Vec<Span<'static>>> = headers
        .iter()
        .map(|cell| render_inline_spans(cell, theme, show_hrefs, header_style))
        .collect();
    let rendered_rows: Vec<Vec<Vec<Span<'static>>>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| render_inline_spans(cell, theme, show_hrefs, cell_style))
                .collect()
        })
        .collect();
    let table_aligns: Vec<TableAlign> = alignments
        .iter()
        .map(|a| match a {
            TableAlignment::Left => TableAlign::Left,
            TableAlignment::Center => TableAlign::Center,
            TableAlignment::Right => TableAlign::Right,
        })
        .collect();

    let spec = TableSpec {
        headers: &rendered_headers,
        rows: &rendered_rows,
        alignments: &table_aligns,
        border: TableBorder::Box,
        prefix: outer_prefix,
        border_style,
        header_style,
        cell_style,
    };
    let table_lines = render_wrapped_table(&spec, width);
    for line in table_lines {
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
    if top_level {
        push_plain(out, Line::from(""), None);
    }
}

pub(super) fn render_image_embed(
    ctx: &mut BlockRenderCtx<'_>,
    args: &EmbedRenderArgs<'_>,
    raw_target: &str,
    alt: &str,
    resolved_path: &Option<std::path::PathBuf>,
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let b_idx = args.b_idx;
    let sel_bg = args.sel_bg;
    let outer_prefix = args.outer_prefix;
    let top_level = args.top_level;
    let img_idx = if resolved_path.is_some() {
        let idx = ctx.image_counter;
        ctx.image_counter += 1;
        Some(idx)
    } else {
        None
    };
    let badge = if resolved_path.is_some() {
        format!(" ▣ IMG: {alt} ({raw_target}) · [v HD Preview] ")
    } else {
        format!(" ▣ IMG (missing): {raw_target} ")
    };
    let badge_style = if resolved_path.is_some() {
        theme.tag_pill_style()
    } else {
        Style::default().fg(theme.warning).bg(theme.bg_card)
    };
    for wrapped in wrap_styled_spans(
        &[Span::styled(badge, badge_style)],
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
            image_idx: img_idx,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override: sel_bg,
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }

    // Render inline halfblock preview if cached
    if ctx.app.cfg.inline_images {
        if let Some(abs) = resolved_path {
            let bg_rgb = crate::img_preview::color_to_rgb(theme.bg_canvas, (19, 19, 24));
            let cache_key = crate::ui::chrome::inline_preview_cache_key(
                abs,
                bg_rgb,
                ctx.app.graphics_caps.cell_px,
            );
            if let Some(rendered) = ctx.app.preview_cache.get(&cache_key) {
                for img_line in &rendered.lines {
                    out.push(RenderedLine {
                        line: img_line.clone(),
                        block_idx: Some(b_idx),
                        task_checkbox: None,
                        has_wikilink: false,
                        image_idx: img_idx,
                        html_pill: None,
                        action_pills: SmallVec::new(),
                        bg_override: None,
                        preserve_bg_on_select: true,
                        select_kind: SelectLineKind::None,
                    });
                }
            }
        }
    }
    if top_level {
        push_plain(out, Line::from(""), None);
    }
}

pub(super) fn render_note_embed(
    ctx: &mut BlockRenderCtx<'_>,
    args: &EmbedRenderArgs<'_>,
    target: &str,
    heading: &Option<String>,
    resolved_path: &Option<String>,
    out: &mut Vec<RenderedLine>,
) {
    let theme = ctx.theme;
    let width = ctx.width;
    let b_idx = args.b_idx;
    let sel_bg = args.sel_bg;
    let outer_prefix = args.outer_prefix;
    let top_level = args.top_level;
    let label = match heading {
        Some(h) => format!("{target}#{h}"),
        None => target.to_string(),
    };
    let mut embed_pfx = outer_prefix.to_vec();
    embed_pfx.push(Span::styled("┃ ", Style::default().fg(theme.accent)));
    let embed_content = vec![
        Span::styled("↗ Embed: ", Style::default().fg(theme.accent)),
        Span::styled(label, theme.wikilink_style(resolved_path.is_some())),
    ];
    let embed_bg = sel_bg.unwrap_or(theme.bg_card);
    for wrapped in wrap_styled_spans(
        &embed_content,
        width,
        WrapPrefix {
            first: &embed_pfx,
            cont: &embed_pfx,
        },
    ) {
        out.push(RenderedLine {
            line: wrapped,
            block_idx: Some(b_idx),
            task_checkbox: None,
            has_wikilink: true,
            image_idx: None,
            html_pill: None,
            action_pills: SmallVec::new(),
            bg_override: Some(embed_bg),
            preserve_bg_on_select: false,
            select_kind: SelectLineKind::None,
        });
    }
    if top_level {
        push_plain(out, Line::from(""), None);
    }
}
