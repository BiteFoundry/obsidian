use ratatui::style::{Modifier, Style};

use super::layout::LiveSeg;
use crate::ui::theme::Theme;

/// Parses inline Markdown on an inactive LivePreview line, hiding raw delimiters for
/// `` `code` ``, `[[wikilink]]`, `***bold italic***`, `**bold**`, `*italic*`, `~~strike~~`,
/// `==highlight==`, and styling `#tag` badges.
pub(super) fn parse_live_inline_segments(
    slice: &str,
    base_offset: usize,
    base_style: Style,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) {
    let len = slice.len();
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

    let highlight_style = Style::default()
        .fg(theme.bg_canvas)
        .bg(theme.warning)
        .add_modifier(Modifier::BOLD);

    while i < len {
        // 1. Inline code `` `...` ``
        if let Some(next_i) =
            try_parse_delimited(slice, i, "`", base_offset, theme.code_style(), &mut |seg| {
                flush_plain(out, plain_start, i);
                out.push(seg);
            })
        {
            i = next_i;
            plain_start = i;
            continue;
        }

        // 2. Wikilinks / embeds: `![[...]]` or `[[...]]`
        if let Some(next_i) =
            try_parse_wikilink(slice, i, plain_start, base_offset, base_style, theme, out)
        {
            i = next_i;
            plain_start = i;
            continue;
        }

        // 3..6. Delimited spans (`***`, `**`, `~~`, `==`)
        let delimited_rules: &[(&str, Style)] = &[
            (
                "***",
                base_style.add_modifier(Modifier::BOLD | Modifier::ITALIC),
            ),
            ("**", base_style.add_modifier(Modifier::BOLD)),
            (
                "~~",
                theme.muted_style().add_modifier(Modifier::CROSSED_OUT),
            ),
            ("==", highlight_style),
        ];
        let mut matched_delim = None;
        for &(delim, style) in delimited_rules {
            if let Some(next_i) =
                try_parse_delimited(slice, i, delim, base_offset, style, &mut |seg| {
                    flush_plain(out, plain_start, i);
                    out.push(seg);
                })
            {
                matched_delim = Some(next_i);
                break;
            }
        }
        if let Some(next_i) = matched_delim {
            i = next_i;
            plain_start = i;
            continue;
        }

        // 7..8. Italic `*...*` and `_..._`
        if let Some(next_i) = try_parse_italic(slice, i, base_offset, base_style, &mut |seg| {
            flush_plain(out, plain_start, i);
            out.push(seg);
        }) {
            i = next_i;
            plain_start = i;
            continue;
        }

        // 9. Inline `#tag` styled badge
        if let Some(next_i) = try_parse_inline_tag(slice, i, base_offset, theme, &mut |seg| {
            flush_plain(out, plain_start, i);
            out.push(seg);
        }) {
            i = next_i;
            plain_start = i;
            continue;
        }

        let ch_len = slice[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }

    flush_plain(out, plain_start, len);
}

fn try_parse_delimited(
    slice: &str,
    i: usize,
    delim: &str,
    base_offset: usize,
    style: Style,
    emit: &mut impl FnMut(LiveSeg),
) -> Option<usize> {
    if !slice[i..].starts_with(delim) {
        return None;
    }
    let dlen = delim.len();
    let rel_end = slice[i + dlen..].find(delim)?;
    if rel_end == 0 {
        return None;
    }
    let inner_start = i + dlen;
    let inner_end = inner_start + rel_end;
    emit(LiveSeg {
        text: slice[inner_start..inner_end].to_string(),
        style,
        raw_start: base_offset + inner_start,
        raw_end: base_offset + inner_end,
        is_literal: true,
    });
    Some(inner_end + dlen)
}

fn try_parse_wikilink(
    slice: &str,
    i: usize,
    plain_start: usize,
    base_offset: usize,
    base_style: Style,
    theme: &Theme,
    out: &mut Vec<LiveSeg>,
) -> Option<usize> {
    let is_embed = slice[i..].starts_with("![[");
    let is_wiki = !is_embed && slice[i..].starts_with("[[");
    if !is_embed && !is_wiki {
        return None;
    }
    let open_len = if is_embed { 3 } else { 2 };
    let rel_close = slice[i + open_len..].find("]]")?;
    if rel_close == 0 {
        return None;
    }
    if i > plain_start {
        out.push(LiveSeg {
            text: slice[plain_start..i].to_string(),
            style: base_style,
            raw_start: base_offset + plain_start,
            raw_end: base_offset + i,
            is_literal: true,
        });
    }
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
    Some(inner_end + 2)
}

fn try_parse_italic(
    slice: &str,
    i: usize,
    base_offset: usize,
    base_style: Style,
    emit: &mut impl FnMut(LiveSeg),
) -> Option<usize> {
    let bytes = slice.as_bytes();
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
                emit(LiveSeg {
                    text: slice[inner_start..inner_end].to_string(),
                    style: base_style.add_modifier(Modifier::ITALIC),
                    raw_start: base_offset + inner_start,
                    raw_end: base_offset + inner_end,
                    is_literal: true,
                });
                return Some(inner_end + 1);
            }
        }
    }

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
                emit(LiveSeg {
                    text: slice[inner_start..inner_end].to_string(),
                    style: base_style.add_modifier(Modifier::ITALIC),
                    raw_start: base_offset + inner_start,
                    raw_end: base_offset + inner_end,
                    is_literal: true,
                });
                return Some(inner_end + 1);
            }
        }
    }

    None
}

fn try_parse_inline_tag(
    slice: &str,
    i: usize,
    base_offset: usize,
    theme: &Theme,
    emit: &mut impl FnMut(LiveSeg),
) -> Option<usize> {
    let bytes = slice.as_bytes();
    if bytes[i] != b'#' {
        return None;
    }
    let valid_prev = i == 0
        || bytes[i - 1].is_ascii_whitespace()
        || matches!(bytes[i - 1], b'(' | b'[' | b',' | b';');
    if !valid_prev || i + 1 >= bytes.len() {
        return None;
    }
    let mut end = i + 1;
    for (off, ch) in slice[i + 1..].char_indices() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
            end = i + 1 + off + ch.len_utf8();
        } else {
            break;
        }
    }
    if end <= i + 1 {
        return None;
    }
    emit(LiveSeg {
        text: slice[i..end].to_string(),
        style: theme.tag_pill_style().add_modifier(Modifier::BOLD),
        raw_start: base_offset + i,
        raw_end: base_offset + end,
        is_literal: true,
    });
    Some(end)
}
