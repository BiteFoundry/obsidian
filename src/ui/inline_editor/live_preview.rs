use ratatui::style::{Modifier, Style};

use super::{
    highlight::LogicalLineKind,
    layout::{is_horizontal_rule, LiveSeg},
    live_inline::parse_live_inline_segments,
};
use crate::{models::CalloutKind, ui::theme::Theme};

/// Converts a single inactive Markdown logical line into rich styled LivePreview segments
/// with raw Markdown delimiters hidden and exact raw-byte hit mappings preserved.
pub(super) fn build_live_segments(
    line: &str,
    line_start: usize,
    kind: LogicalLineKind,
    content_w: usize,
    theme: &Theme,
) -> Vec<LiveSeg> {
    let mut out = Vec::new();
    let line_end = line_start + line.len();

    if kind != LogicalLineKind::Normal {
        build_special_line_segments(line, line_start, line_end, kind, content_w, theme, &mut out);
        return out;
    }

    let trimmed_start = line.len() - line.trim_start().len();
    let indent = &line[..trimmed_start];
    let rest = &line[trimmed_start..];
    let trimmed = rest.trim_end();

    if trimmed.is_empty() {
        if !line.is_empty() {
            out.push(LiveSeg {
                text: line.to_string(),
                style: Style::default().fg(theme.fg_primary),
                raw_start: line_start,
                raw_end: line_end,
                is_literal: true,
            });
        }
        return out;
    }

    if is_horizontal_rule(trimmed) {
        let bar_w = content_w.clamp(10, 48);
        out.push(LiveSeg {
            text: "─".repeat(bar_w),
            style: Style::default().fg(theme.divider),
            raw_start: line_start,
            raw_end: line_end,
            is_literal: false,
        });
        return out;
    }

    if try_build_heading_segments(line, line_start, trimmed_start, rest, theme, &mut out) {
        return out;
    }

    if rest.starts_with('>') {
        build_blockquote_or_callout_segments(
            line,
            line_start,
            trimmed_start,
            indent,
            theme,
            &mut out,
        );
        return out;
    }

    if try_build_list_item_segments(
        line,
        line_start,
        trimmed_start,
        indent,
        rest,
        theme,
        &mut out,
    ) {
        return out;
    }

    parse_live_inline_segments(
        line,
        line_start,
        Style::default().fg(theme.fg_primary),
        theme,
        &mut out,
    );
    out
}

fn build_special_line_segments(
    line: &str,
    line_start: usize,
    line_end: usize,
    kind: LogicalLineKind,
    content_w: usize,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) {
    match kind {
        LogicalLineKind::FrontmatterDelimiter => {
            let bar_w = content_w.clamp(3, 32);
            out.push(LiveSeg {
                text: "─".repeat(bar_w),
                style: theme.subtle_style(),
                raw_start: line_start,
                raw_end: line_end,
                is_literal: false,
            });
        }
        LogicalLineKind::FrontmatterBody => {
            if let Some(colon) = line.find(':') {
                let key_end = colon + 1;
                out.push(LiveSeg {
                    text: line[..key_end].to_string(),
                    style: theme.muted_style().add_modifier(Modifier::BOLD),
                    raw_start: line_start,
                    raw_end: line_start + key_end,
                    is_literal: true,
                });
                if key_end < line.len() {
                    out.push(LiveSeg {
                        text: line[key_end..].to_string(),
                        style: theme.muted_style(),
                        raw_start: line_start + key_end,
                        raw_end: line_end,
                        is_literal: true,
                    });
                }
            } else {
                out.push(LiveSeg {
                    text: line.to_string(),
                    style: theme.muted_style(),
                    raw_start: line_start,
                    raw_end: line_end,
                    is_literal: true,
                });
            }
        }
        LogicalLineKind::CodeFenceOpen => {
            let trimmed = line.trim();
            let fence_ch = trimmed.chars().next().unwrap_or('`');
            let fence_len = trimmed.chars().take_while(|&c| c == fence_ch).count();
            let lang = trimmed[fence_len..].trim();
            let marker = if lang.is_empty() {
                "╭─ code".to_string()
            } else {
                format!("╭─ {lang}")
            };
            out.push(LiveSeg {
                text: marker,
                style: Style::default()
                    .fg(theme.code_fg)
                    .add_modifier(Modifier::DIM),
                raw_start: line_start,
                raw_end: line_end,
                is_literal: false,
            });
        }
        LogicalLineKind::CodeFenceClose => {
            out.push(LiveSeg {
                text: "╰───".to_string(),
                style: Style::default()
                    .fg(theme.code_fg)
                    .add_modifier(Modifier::DIM),
                raw_start: line_start,
                raw_end: line_end,
                is_literal: false,
            });
        }
        LogicalLineKind::CodeBody => {
            if !line.is_empty() {
                out.push(LiveSeg {
                    text: line.to_string(),
                    style: Style::default().fg(theme.code_fg).bg(theme.bg_code),
                    raw_start: line_start,
                    raw_end: line_end,
                    is_literal: true,
                });
            }
        }
        LogicalLineKind::Normal => {}
    }
}

fn try_build_heading_segments(
    line: &str,
    line_start: usize,
    trimmed_start: usize,
    rest: &str,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) -> bool {
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes)
        || !rest
            .as_bytes()
            .get(hashes)
            .is_some_and(|&b| b == b' ' || b == b'\t')
    {
        return false;
    }
    let after_hashes = &rest[hashes..];
    let ws = after_hashes.len() - after_hashes.trim_start_matches([' ', '\t']).len();
    let content_rel = trimmed_start + hashes + ws;
    if line[content_rel..].trim().is_empty() {
        return false;
    }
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
    parse_live_inline_segments(
        &line[content_rel..],
        line_start + content_rel,
        h_style,
        theme,
        out,
    );
    true
}

fn build_blockquote_or_callout_segments(
    line: &str,
    line_start: usize,
    trimmed_start: usize,
    indent: &str,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) {
    if !indent.is_empty() {
        out.push(LiveSeg {
            text: indent.to_string(),
            style: Style::default().fg(theme.fg_primary),
            raw_start: line_start,
            raw_end: line_start + trimmed_start,
            is_literal: true,
        });
    }
    let mut cursor_rel = trimmed_start;
    let mut depth = 0usize;
    while line[cursor_rel..].starts_with('>') {
        depth += 1;
        cursor_rel += 1;
        if line[cursor_rel..].starts_with(' ') {
            cursor_rel += 1;
        }
    }
    let body = &line[cursor_rel..];
    if let Some(after_open) = body.strip_prefix("[!") {
        if let Some(close) = after_open.find(']') {
            let kind_str = &after_open[..close];
            let ck = CalloutKind::parse_str(kind_str);
            let c_color = theme.callout_color(ck);
            let bar_style = Style::default().fg(c_color).add_modifier(Modifier::BOLD);
            out.push(LiveSeg {
                text: "┃ ".repeat(depth),
                style: bar_style,
                raw_start: line_start + trimmed_start,
                raw_end: line_start + cursor_rel,
                is_literal: false,
            });
            let after_tag_rel = cursor_rel + 2 + close + 1;
            let rest_after_tag = &line[after_tag_rel..];
            let sp = rest_after_tag.len() - rest_after_tag.trim_start().len();
            let title_rel = after_tag_rel + sp;
            out.push(LiveSeg {
                text: format!("{} {}", ck.glyph(), ck.label()),
                style: bar_style,
                raw_start: line_start + cursor_rel,
                raw_end: line_start + after_tag_rel,
                is_literal: false,
            });
            if title_rel < line.len() {
                out.push(LiveSeg {
                    text: " ".to_string(),
                    style: bar_style,
                    raw_start: line_start + after_tag_rel,
                    raw_end: line_start + title_rel,
                    is_literal: false,
                });
                parse_live_inline_segments(
                    &line[title_rel..],
                    line_start + title_rel,
                    Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(Modifier::BOLD),
                    theme,
                    out,
                );
            }
            return;
        }
    }
    out.push(LiveSeg {
        text: "┃ ".repeat(depth),
        style: Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        raw_start: line_start + trimmed_start,
        raw_end: line_start + cursor_rel,
        is_literal: false,
    });
    parse_live_inline_segments(
        body,
        line_start + cursor_rel,
        theme.quote_style(),
        theme,
        out,
    );
}

fn try_build_list_item_segments(
    line: &str,
    line_start: usize,
    trimmed_start: usize,
    indent: &str,
    rest: &str,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) -> bool {
    for prefix in ["- ", "* ", "+ "] {
        let Some(after_bullet) = rest.strip_prefix(prefix) else {
            continue;
        };
        if !indent.is_empty() {
            out.push(LiveSeg {
                text: indent.to_string(),
                style: Style::default().fg(theme.fg_primary),
                raw_start: line_start,
                raw_end: line_start + trimmed_start,
                is_literal: true,
            });
        }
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
            let (glyph, glyph_style, text_style) = if is_checked {
                (
                    "☑ ",
                    Style::default()
                        .fg(theme.success)
                        .add_modifier(Modifier::BOLD),
                    theme
                        .muted_style()
                        .add_modifier(Modifier::DIM | Modifier::CROSSED_OUT),
                )
            } else {
                (
                    "☐ ",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                    Style::default().fg(theme.fg_primary),
                )
            };
            out.push(LiveSeg {
                text: glyph.to_string(),
                style: glyph_style,
                raw_start: line_start + trimmed_start,
                raw_end: line_start + content_rel,
                is_literal: false,
            });
            parse_live_inline_segments(
                &line[content_rel..],
                line_start + content_rel,
                text_style,
                theme,
                out,
            );
            return true;
        }

        out.push(LiveSeg {
            text: "• ".to_string(),
            style: Style::default()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
            raw_start: line_start + trimmed_start,
            raw_end: line_start + bullet_end,
            is_literal: false,
        });
        parse_live_inline_segments(
            &line[bullet_end..],
            line_start + bullet_end,
            Style::default().fg(theme.fg_primary),
            theme,
            out,
        );
        return true;
    }
    false
}
