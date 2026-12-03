use ratatui::{
    style::{Modifier, Style},
    text::Span,
};

use crate::{models::InlineSpan, ui::theme::Theme};

/// Footnote label as superscript digits (`¹²`), or `[label]` for named labels and `no_color`.
pub(super) fn footnote_marker(label: &str, no_color: bool) -> String {
    let numeric = !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit());
    if numeric && !no_color {
        label
            .bytes()
            .filter_map(|b| "⁰¹²³⁴⁵⁶⁷⁸⁹".chars().nth(usize::from(b - b'0')))
            .collect()
    } else {
        format!("[{label}]")
    }
}

pub(super) fn render_inline_spans(
    spans: &[InlineSpan],
    theme: &Theme,
    show_hrefs: bool,
    base_style: Style,
) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for s in spans {
        match s {
            InlineSpan::Text { text } => out.push(Span::styled(text.clone(), base_style)),
            InlineSpan::Bold { text } => out.push(Span::styled(
                text.clone(),
                base_style.add_modifier(Modifier::BOLD),
            )),
            InlineSpan::Italic { text } => out.push(Span::styled(
                text.clone(),
                base_style.add_modifier(Modifier::ITALIC),
            )),
            InlineSpan::Underline { text } => out.push(Span::styled(
                text.clone(),
                base_style.add_modifier(Modifier::UNDERLINED),
            )),
            InlineSpan::Code { text } => {
                out.push(Span::styled(format!(" {text} "), theme.code_style()));
            }
            InlineSpan::Strikethrough { text } => out.push(Span::styled(
                text.clone(),
                theme.muted_style().add_modifier(Modifier::CROSSED_OUT),
            )),
            InlineSpan::Highlight { text } => out.push(Span::styled(
                format!(" {text} "),
                Style::default()
                    .fg(theme.bg_canvas)
                    .bg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            )),
            InlineSpan::Styled {
                text,
                bold,
                italic,
                strike,
                highlight,
                underline,
            } => {
                let mut st = if *highlight {
                    Style::default()
                        .fg(theme.bg_canvas)
                        .bg(theme.warning)
                        .add_modifier(Modifier::BOLD)
                } else if *strike {
                    theme.muted_style()
                } else {
                    base_style
                };
                if *bold {
                    st = st.add_modifier(Modifier::BOLD);
                }
                if *italic {
                    st = st.add_modifier(Modifier::ITALIC);
                }
                if *strike {
                    st = st.add_modifier(Modifier::CROSSED_OUT);
                }
                if *underline {
                    st = st.add_modifier(Modifier::UNDERLINED);
                }
                out.push(Span::styled(text.clone(), st));
            }
            InlineSpan::Math { text, .. } => {
                let st = if theme.no_color {
                    base_style.add_modifier(Modifier::ITALIC)
                } else {
                    Style::default()
                        .fg(theme.accent_soft)
                        .bg(theme.bg_code)
                        .add_modifier(Modifier::ITALIC)
                };
                out.push(Span::styled(text.clone(), st));
            }
            InlineSpan::FootnoteRef { label } => {
                let st = if theme.no_color {
                    Style::default().add_modifier(Modifier::DIM)
                } else {
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD)
                };
                out.push(Span::styled(footnote_marker(label, theme.no_color), st));
            }
            InlineSpan::Subscript { text } => {
                out.push(Span::styled(text.clone(), theme.muted_style()));
            }
            InlineSpan::Superscript { text } => {
                out.push(Span::styled(
                    text.clone(),
                    Style::default().fg(theme.accent_soft),
                ));
            }
            InlineSpan::LineBreak => {
                out.push(Span::raw("\n"));
            }
            InlineSpan::Wikilink {
                target,
                heading,
                alias,
                resolved_path,
            } => {
                let display = if let Some(a) = alias {
                    a.clone()
                } else if let Some(h) = heading {
                    format!("{target}#{h}")
                } else {
                    target.clone()
                };
                out.push(Span::styled(
                    display,
                    theme.wikilink_style(resolved_path.is_some()),
                ));
            }
            InlineSpan::ExternalLink { label, url } => {
                out.push(Span::styled(
                    label.clone(),
                    Style::default()
                        .fg(theme.info)
                        .add_modifier(Modifier::UNDERLINED),
                ));
                if show_hrefs && label != url {
                    out.push(Span::styled(format!(" [{url}]"), theme.muted_style()));
                }
            }
            InlineSpan::Tag { tag } => {
                out.push(Span::styled(format!("#{tag}"), theme.tag_pill_style()));
            }
        }
    }
    out
}
