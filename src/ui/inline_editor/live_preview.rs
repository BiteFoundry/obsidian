use ratatui::style::{Modifier, Style};

use super::{
    highlight::LogicalLineKind,
    layout::{is_horizontal_rule, LiveSeg},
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
            return out;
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
            return out;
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
            return out;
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
            return out;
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
            return out;
        }
        LogicalLineKind::Normal => {}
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

    // 1. Horizontal rule (`---`, `***`, `___`)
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

    // 2. ATX Headings (`#`–`###### `) -> hide leading `# ` markers when heading has text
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
                &mut out,
            );
            return out;
        }
    }

    // 3. Blockquotes & Obsidian Callouts (`> `, `>> `, `> [!tip] Title`)
    if rest.starts_with('>') {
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
                        &mut out,
                    );
                }
                return out;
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
            &mut out,
        );
        return out;
    }

    // 4. Task lists (`- [ ] `, `- [x] `, `* [ ] `, `+ [x] `) and Bullet lists (`- `, `* `, `+ `)
    for prefix in ["- ", "* ", "+ "] {
        if let Some(after_bullet) = rest.strip_prefix(prefix) {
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
                    &mut out,
                );
                return out;
            }

            // Plain bullet list item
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
                &mut out,
            );
            return out;
        }
    }

    // 5. Ordinary paragraph / numbered list with inline Markdown formatting
    parse_live_inline_segments(
        line,
        line_start,
        Style::default().fg(theme.fg_primary),
        theme,
        &mut out,
    );
    out
}

/// Parses inline Markdown on an inactive LivePreview line, hiding raw delimiters for
/// `` `code` ``, `[[wikilink]]`, `***bold italic***`, `**bold**`, `*italic*`, `~~strike~~`,
/// `==highlight==`, and styling `#tag` badges.
fn parse_live_inline_segments(
    slice: &str,
    base_offset: usize,
    base_style: Style,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) {
    let bytes = slice.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush_plain = |out: &mut Vec<LiveSeg>, from: usize, to: usize| {
        if to > from {
            out.push(LiveSeg {
                text: slice[from..to].to_string(),
                style: base_style,
                raw_start: base_offset + from,
                raw_end: base_offset + to,
                is_literal: true,
            });
        }
    };

    while i < len {
        // 1. Inline code `` `...` ``
        if bytes[i] == b'`' {
            if let Some(rel_end) = slice[i + 1..].find('`') {
                if rel_end > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + 1;
                    let inner_end = inner_start + rel_end;
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: theme.code_style(),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 2. Wikilinks / embeds: `![[...]]` or `[[...]]`
        let is_embed = slice[i..].starts_with("![[");
        let is_wiki = !is_embed && slice[i..].starts_with("[[");
        if is_embed || is_wiki {
            let open_len = if is_embed { 3 } else { 2 };
            if let Some(rel_close) = slice[i + open_len..].find("]]") {
                if rel_close > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + open_len;
                    let inner_end = inner_start + rel_close;
                    let inner = &slice[inner_start..inner_end];
                    if is_embed {
                        out.push(LiveSeg {
                            text: "↗ ".to_string(),
                            style: Style::default().fg(theme.accent),
                            raw_start: base_offset + i,
                            raw_end: base_offset + inner_start,
                            is_literal: false,
                        });
                    }
                    let (disp_start, disp_end) = if let Some(pipe) = inner.find('|') {
                        if pipe + 1 < inner.len() {
                            (inner_start + pipe + 1, inner_end)
                        } else {
                            (inner_start, inner_end)
                        }
                    } else {
                        (inner_start, inner_end)
                    };
                    out.push(LiveSeg {
                        text: slice[disp_start..disp_end].to_string(),
                        style: theme.wikilink_style(true),
                        raw_start: base_offset + disp_start,
                        raw_end: base_offset + disp_end,
                        is_literal: true,
                    });
                    i = inner_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 3. Bold + Italic `***...***`
        if slice[i..].starts_with("***") {
            if let Some(rel_end) = slice[i + 3..].find("***") {
                if rel_end > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + 3;
                    let inner_end = inner_start + rel_end;
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: base_style.add_modifier(Modifier::BOLD | Modifier::ITALIC),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 3;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 4. Bold `**...**`
        if slice[i..].starts_with("**") {
            if let Some(rel_end) = slice[i + 2..].find("**") {
                if rel_end > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + 2;
                    let inner_end = inner_start + rel_end;
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: base_style.add_modifier(Modifier::BOLD),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 5. Strikethrough `~~...~~`
        if slice[i..].starts_with("~~") {
            if let Some(rel_end) = slice[i + 2..].find("~~") {
                if rel_end > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + 2;
                    let inner_end = inner_start + rel_end;
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: theme.muted_style().add_modifier(Modifier::CROSSED_OUT),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 6. Highlight `==...==`
        if slice[i..].starts_with("==") {
            if let Some(rel_end) = slice[i + 2..].find("==") {
                if rel_end > 0 {
                    flush_plain(out, plain_start, i);
                    let inner_start = i + 2;
                    let inner_end = inner_start + rel_end;
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: Style::default()
                            .fg(theme.bg_canvas)
                            .bg(theme.warning)
                            .add_modifier(Modifier::BOLD),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 7. Italic `*...*` (single asterisk, non-whitespace opening/closing)
        if bytes[i] == b'*'
            && bytes
                .get(i + 1)
                .is_some_and(|&b| b != b'*' && b != b' ' && b != b'\t')
        {
            if let Some(rel_end) = slice[i + 1..].find('*') {
                let inner_start = i + 1;
                let inner_end = inner_start + rel_end;
                let last_ok =
                    rel_end > 0 && !matches!(bytes.get(inner_end - 1), Some(b' ') | Some(b'\t'));
                if last_ok {
                    flush_plain(out, plain_start, i);
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: base_style.add_modifier(Modifier::ITALIC),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 8. Italic `_..._` (word-boundary guarded so `snake_case` is preserved)
        if bytes[i] == b'_'
            && (i == 0
                || slice[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric()))
            && bytes
                .get(i + 1)
                .is_some_and(|&b| b != b'_' && b != b' ' && b != b'\t')
        {
            if let Some(rel_end) = slice[i + 1..].find('_') {
                let inner_start = i + 1;
                let inner_end = inner_start + rel_end;
                let after_ok = slice[inner_end + 1..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric());
                let last_ok =
                    rel_end > 0 && !matches!(bytes.get(inner_end - 1), Some(b' ') | Some(b'\t'));
                if last_ok && after_ok {
                    flush_plain(out, plain_start, i);
                    out.push(LiveSeg {
                        text: slice[inner_start..inner_end].to_string(),
                        style: base_style.add_modifier(Modifier::ITALIC),
                        raw_start: base_offset + inner_start,
                        raw_end: base_offset + inner_end,
                        is_literal: true,
                    });
                    i = inner_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 9. Inline `#tag` styled badge
        if bytes[i] == b'#' {
            let valid_prev = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b',' | b';');
            if valid_prev && i + 1 < len {
                let mut end = i + 1;
                for (off, ch) in slice[i + 1..].char_indices() {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                        end = i + 1 + off + ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if end > i + 1 {
                    flush_plain(out, plain_start, i);
                    out.push(LiveSeg {
                        text: slice[i..end].to_string(),
                        style: theme.tag_pill_style().add_modifier(Modifier::BOLD),
                        raw_start: base_offset + i,
                        raw_end: base_offset + end,
                        is_literal: true,
                    });
                    i = end;
                    plain_start = i;
                    continue;
                }
            }
        }

        let ch_len = slice[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }

    flush_plain(out, plain_start, len);
}
