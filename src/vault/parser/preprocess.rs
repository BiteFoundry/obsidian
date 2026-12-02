use std::borrow::Cow;

use bitefoundry_html::pulldown_cmark::{Event, Parser, Tag};

use super::link_spans::{find_inline_code_end, is_code_fence_opener};

/// Unicode whitespace (OGHAM SPACE MARK) inserted after a closing `**` that CommonMark would
/// otherwise reject, and stripped again from every parsed text span.
pub(super) const BOLD_CLOSE_SENTINEL: char = '\u{1680}';

pub(super) fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

pub(super) fn line_index_at(line_starts: &[usize], byte_offset: usize) -> usize {
    line_starts
        .partition_point(|&start| start <= byte_offset)
        .saturating_sub(1)
}

/// Pre-processes Obsidian-specific syntax outside code fences and inline code while preserving
/// the exact `\n` count on every line so all 1-based `line_no` offsets stay 100% invariant:
/// 1. Strips non-newline characters inside paired `%%...%%` comments.
/// 2. Escapes unescaped `|` inside `[[...]]` / `![[...]]` on table-like lines so `pulldown-cmark`
///    never splits `| **Bold** [[Note|Alias]] |` across columns.
/// 3. Escapes unclosed HTML comment openers to keep subsequent Markdown visible.
/// 4. Lets a closing `**` after punctuation close before CJK text (`**M2 (v0.13.0)**는`).
pub(super) fn preprocess_obsidian_body(body: &str) -> Cow<'_, str> {
    if !body.contains("%%") && !body.contains("**") && (!body.contains("[[") || !body.contains('|'))
    {
        return escape_unclosed_html_comments(Cow::Borrowed(body));
    }
    let mut out = String::with_capacity(body.len());
    let bytes = body.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut in_fence: Option<(char, usize)> = None;
    let mut bold_open = false;

    while i < len {
        if at_line_start {
            if let Some(next_i) = try_consume_fenced_line(body, i, &mut in_fence, &mut out) {
                i = next_i;
                continue;
            }
            at_line_start = false;
        }

        let b = bytes[i];
        if b == b'\n' {
            out.push('\n');
            i += 1;
            at_line_start = true;
            bold_open = false;
            continue;
        }

        if b == b'\\' {
            if let Some(next_ch) = body[i + 1..].chars().next() {
                out.push('\\');
                out.push(next_ch);
                i += 1 + next_ch.len_utf8();
                if next_ch == '\n' {
                    at_line_start = true;
                }
                continue;
            }
        }

        if b == b'`' {
            if let Some(end) = find_inline_code_end(body, i) {
                out.push_str(&body[i..end]);
                i = end;
            } else {
                let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                out.push_str(&body[i..i + ticks]);
                i += ticks;
            }
            continue;
        }

        if b == b'%' && i + 1 < len && bytes[i + 1] == b'%' {
            if let Some(close_rel) = find_closing_obsidian_comment(&body[i + 2..]) {
                for ch in body[i + 2..i + 2 + close_rel].chars() {
                    if ch == '\n' {
                        out.push('\n');
                    }
                }
                i += 2 + close_rel + 2;
                if i > 0 && bytes[i - 1] == b'\n' {
                    at_line_start = true;
                }
                continue;
            }
        }

        if b == b'*' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'*').count();
            let prev = body[..i].chars().next_back();
            out.push_str(&body[i..i + run]);
            i += run;
            if run >= 2 {
                if bold_open
                    && prev.is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace())
                    && body[i..].chars().next().is_some_and(is_cjk)
                {
                    out.push(BOLD_CLOSE_SENTINEL);
                }
                bold_open = !bold_open;
            }
            continue;
        }

        if b == b'[' && i + 1 < len && bytes[i + 1] == b'[' {
            if let Some(next_i) = try_protect_table_wikilink(body, i, &mut out) {
                i = next_i;
                continue;
            }
        }

        let Some(ch) = body[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    escape_unclosed_html_comments(Cow::Owned(out))
}

fn escape_unclosed_html_comments(body: Cow<'_, str>) -> Cow<'_, str> {
    let Some(last_open) = body.rfind("<!--") else {
        return body;
    };
    let last_close = body.rfind("-->").unwrap_or(0);
    if last_open + 4 <= last_close {
        return body;
    }

    let mut escaped = String::with_capacity(body.len());
    let mut escapes = Vec::new();
    let mut copied = 0;
    for (offset, _) in body
        .match_indices("<!--")
        .filter(|(i, _)| i + 4 > last_close)
    {
        let backslashes = body.as_bytes()[..offset]
            .iter()
            .rev()
            .take_while(|&&byte| byte == b'\\')
            .count();
        if backslashes.is_multiple_of(2) {
            escaped.push_str(&body[copied..offset]);
            escapes.push(escaped.len());
            escaped.push('\\');
            copied = offset;
        }
    }
    if escapes.is_empty() {
        return body;
    }
    escaped.push_str(&body[copied..]);

    // Escape first so an unclosed comment cannot hide later code ranges from the parser.
    {
        let mut code_ranges = Parser::new(&escaped)
            .into_offset_iter()
            .filter_map(|(event, range)| {
                matches!(event, Event::Start(Tag::CodeBlock(_)) | Event::Code(_)).then_some(range)
            })
            .peekable();
        escapes.retain(|offset| {
            while code_ranges.next_if(|range| range.end <= *offset).is_some() {}
            code_ranges
                .peek()
                .is_some_and(|range| range.contains(offset))
        });
    }
    if !escapes.is_empty() {
        let mut escapes = escapes.into_iter().peekable();
        let mut offset = 0;
        escaped.retain(|ch| {
            let keep = escapes.next_if_eq(&offset).is_none();
            offset += ch.len_utf8();
            keep
        });
    }
    Cow::Owned(escaped)
}

fn try_consume_fenced_line(
    body: &str,
    i: usize,
    in_fence: &mut Option<(char, usize)>,
    out: &mut String,
) -> Option<usize> {
    let len = body.len();
    let line_end = body[i..].find('\n').map_or(len, |rel| i + rel);
    let line = &body[i..line_end];
    let trimmed = line.trim();

    if let Some((fc, flen)) = *in_fence {
        let close_len = trimmed.chars().take_while(|&c| c == fc).count();
        if close_len >= flen && trimmed[close_len..].trim().is_empty() {
            *in_fence = None;
        }
        out.push_str(line);
        if line_end < len {
            out.push('\n');
            return Some(line_end + 1);
        }
        return Some(len);
    }

    if let Some((fc, flen)) = is_code_fence_opener(trimmed) {
        *in_fence = Some((fc, flen));
        out.push_str(line);
        if line_end < len {
            out.push('\n');
            return Some(line_end + 1);
        }
        return Some(len);
    }

    None
}

fn try_protect_table_wikilink(body: &str, i: usize, out: &mut String) -> Option<usize> {
    let len = body.len();
    let line_start = body[..i].rfind('\n').map_or(0, |p| p + 1);
    let line_end = body[i..].find('\n').map_or(len, |rel| i + rel);
    let rel_close = body[i + 2..line_end].find("]]")?;
    let inner = &body[i + 2..i + 2 + rel_close];
    if inner.contains("[[") || !inner.contains('|') {
        return None;
    }
    let before_on_line = &body[line_start..i];
    let after_on_line = &body[i + 2 + rel_close + 2..line_end];
    if !before_on_line.contains('|') && !after_on_line.contains('|') {
        return None;
    }

    out.push_str("[[");
    let ib = inner.as_bytes();
    let mut k = 0usize;
    while k < ib.len() {
        if ib[k] == b'\\' {
            if let Some(ch) = inner[k + 1..].chars().next() {
                out.push('\\');
                out.push(ch);
                k += 1 + ch.len_utf8();
            } else {
                out.push('\\');
                k += 1;
            }
        } else if ib[k] == b'|' {
            out.push_str("\\|");
            k += 1;
        } else {
            let Some(ch) = inner[k..].chars().next() else {
                break;
            };
            out.push(ch);
            k += ch.len_utf8();
        }
    }
    out.push_str("]]");
    Some(i + 2 + rel_close + 2)
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3040}'..='\u{30FF}' | '\u{3130}'..='\u{318F}'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}')
}

fn find_closing_obsidian_comment(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut k = 0usize;
    while k + 1 < bytes.len() {
        if bytes[k] == b'\\' && k + 1 < bytes.len() {
            k += 2;
            continue;
        }
        if bytes[k] == b'%' && bytes[k + 1] == b'%' {
            return Some(k);
        }
        k += 1;
    }
    None
}
