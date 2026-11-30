use std::collections::BTreeSet;

use crate::models::{InlineSpan, MarkdownLinkRef, WikilinkRef};

use super::body_state::{InlineStyleFlags, PendingEmbed};
use super::normalize_tag;

pub(super) struct ExtensionScanCtx<'a> {
    pub(super) line_no: usize,
    pub(super) flags: InlineStyleFlags,
    pub(super) sub_depth: usize,
    pub(super) sup_depth: usize,
    pub(super) out: &'a mut Vec<InlineSpan>,
    pub(super) wikilinks: &'a mut Vec<WikilinkRef>,
    pub(super) md_links: &'a mut Vec<MarkdownLinkRef>,
    pub(super) tag_set: &'a mut BTreeSet<String>,
}

impl ExtensionScanCtx<'_> {
    fn push_text(&mut self, text: String) {
        if self.sub_depth > 0 {
            self.out.push(InlineSpan::Subscript { text });
        } else if self.sup_depth > 0 {
            self.out.push(InlineSpan::Superscript { text });
        } else {
            self.out.push(self.flags.to_span(text));
        }
    }

    fn flush_text(&mut self, buf: &mut String) {
        if !buf.is_empty() {
            let text = std::mem::take(buf);
            self.push_text(text);
        }
    }
}

pub(super) fn last_char_of_spans(spans: &[InlineSpan]) -> Option<char> {
    spans
        .last()
        .and_then(|s| s.plain_text().chars().next_back())
}

/// Obsidian extension scanner executed ONLY on unescaped `Event::Text` runs (outside code fences,
/// inline code, links, images, and HTML blocks):
/// - `![[embed]]` / `[[wikilink]]` (blocking `[[#Section]]` false-positive tags)
/// - `==highlight==` (combining with active `InlineStyleFlags`)
/// - `#tag` / `#nested/tag`
/// - Bare `https://` / `http://` URLs
pub(super) fn scan_obsidian_extensions(
    input: &str,
    initial_prev_char: Option<char>,
    ctx: &mut ExtensionScanCtx<'_>,
    mut standalone_embed_out: Option<&mut Option<PendingEmbed>>,
) {
    if input.is_empty() {
        return;
    }
    if !input
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'[' | b'!' | b'=' | b'#' | b'h'))
    {
        ctx.push_text(input.to_string());
        return;
    }

    let len = input.len();
    let mut i = 0usize;
    let mut text_buf = String::new();

    while i < len {
        let rest = &input[i..];

        if let Some(consumed) = try_scan_wikilink_or_embed(
            input,
            i,
            &mut text_buf,
            ctx,
            standalone_embed_out.as_deref_mut(),
        ) {
            i += consumed;
            continue;
        }

        if let Some(consumed) = try_scan_highlight(rest, &mut text_buf, ctx) {
            i += consumed;
            continue;
        }

        if let Some(consumed) = try_scan_inline_tag(input, i, initial_prev_char, &mut text_buf, ctx)
        {
            i += consumed;
            continue;
        }

        if let Some(consumed) = try_scan_bare_url(rest, &mut text_buf, ctx) {
            i += consumed;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        text_buf.push(ch);
        i += ch.len_utf8();
    }

    ctx.flush_text(&mut text_buf);
}

fn try_scan_wikilink_or_embed(
    input: &str,
    i: usize,
    text_buf: &mut String,
    ctx: &mut ExtensionScanCtx<'_>,
    standalone_embed_out: Option<&mut Option<PendingEmbed>>,
) -> Option<usize> {
    let rest = &input[i..];
    let is_embed = rest.starts_with("![[");
    if !is_embed && !rest.starts_with("[[") {
        return None;
    }
    let prefix_len = if is_embed { 3 } else { 2 };
    let close = rest[prefix_len..].find("]]")?;
    let inner = &rest[prefix_len..prefix_len + close];
    if inner.contains('\n') || inner.is_empty() || inner.contains("[[") {
        return None;
    }
    let (target_part, alias_opt) = split_wikilink_alias(inner);
    let alias = alias_opt.map(String::from);
    let (target, heading) = match target_part.split_once('#') {
        Some((t, h)) => (t.trim(), Some(h.trim().to_string())),
        None => (target_part, None),
    };
    let consumed = prefix_len + close + 2;
    if !target.is_empty() {
        let is_sole_token =
            is_embed && text_buf.trim().is_empty() && input[i + consumed..].trim().is_empty();
        ctx.flush_text(text_buf);
        ctx.wikilinks.push(WikilinkRef {
            target_raw: target.to_string(),
            alias: alias.clone(),
            heading: heading.clone(),
            is_embed,
            line_no: ctx.line_no,
        });
        if is_sole_token {
            if let Some(slot) = standalone_embed_out {
                *slot = Some(PendingEmbed::Wikilink {
                    target: target.to_string(),
                    heading: heading.clone(),
                    alias: alias.clone(),
                    line_no: ctx.line_no,
                });
            }
        }
        ctx.out.push(InlineSpan::Wikilink {
            target: target.to_string(),
            heading,
            alias,
            resolved_path: None,
        });
        return Some(consumed);
    }
    if let Some(h) = heading.filter(|h| !h.is_empty()) {
        // Same-note heading/block reference like `[[#Section]]` must not leak `#Section` as a tag.
        ctx.flush_text(text_buf);
        let display = alias.unwrap_or_else(|| format!("#{h}"));
        ctx.out.push(ctx.flags.to_span(display));
        return Some(consumed);
    }
    None
}

fn try_scan_highlight(
    rest: &str,
    text_buf: &mut String,
    ctx: &mut ExtensionScanCtx<'_>,
) -> Option<usize> {
    let after = rest.strip_prefix("==")?;
    let end = after.find("==")?;
    if end == 0 {
        return None;
    }
    let inner = &after[..end];
    ctx.flush_text(text_buf);
    let saved_flags = ctx.flags;
    ctx.flags.highlight = true;
    scan_obsidian_extensions(inner, Some(' '), ctx, None);
    ctx.flags = saved_flags;
    Some(2 + end + 2)
}

fn try_scan_inline_tag(
    input: &str,
    i: usize,
    initial_prev_char: Option<char>,
    text_buf: &mut String,
    ctx: &mut ExtensionScanCtx<'_>,
) -> Option<usize> {
    let after_hash = input[i..].strip_prefix('#')?;
    let prev_char = if i == 0 {
        initial_prev_char
    } else {
        input[..i].chars().next_back()
    };
    let valid_boundary = prev_char
        .map(|c| c.is_whitespace() || matches!(c, '(' | '[' | ',' | ';' | ':'))
        .unwrap_or(true);
    if !valid_boundary {
        return None;
    }
    let tag_len = after_hash
        .char_indices()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        .last()
        .map(|(idx, c)| idx + c.len_utf8())
        .unwrap_or(0);
    if tag_len == 0 {
        return None;
    }
    let clean_tag = normalize_tag(&after_hash[..tag_len])?;
    ctx.flush_text(text_buf);
    ctx.tag_set.insert(clean_tag.clone());
    ctx.out.push(InlineSpan::Tag { tag: clean_tag });
    Some(1 + tag_len)
}

fn try_scan_bare_url(
    rest: &str,
    text_buf: &mut String,
    ctx: &mut ExtensionScanCtx<'_>,
) -> Option<usize> {
    if !rest.starts_with("https://") && !rest.starts_with("http://") {
        return None;
    }
    let url_len = rest
        .char_indices()
        .take_while(|(_, c)| !c.is_whitespace() && !matches!(c, ')' | ']' | '>' | '"' | '\''))
        .last()
        .map(|(idx, c)| idx + c.len_utf8())
        .unwrap_or(0);
    if url_len <= 8 {
        return None;
    }
    let url = rest[..url_len].trim_end_matches(['.', ',', ';', ':', '!']);
    if url.len() <= 8 {
        return None;
    }
    ctx.flush_text(text_buf);
    ctx.md_links.push(MarkdownLinkRef {
        label: url.to_string(),
        url: url.to_string(),
        title: None,
        is_image: false,
        line_no: ctx.line_no,
    });
    ctx.out.push(InlineSpan::ExternalLink {
        label: url.to_string(),
        url: url.to_string(),
    });
    Some(url.len())
}

fn split_wikilink_alias(inner: &str) -> (&str, Option<&str>) {
    match inner.split_once('|') {
        Some((lhs, rhs)) => {
            let lhs = lhs.strip_suffix('\\').unwrap_or(lhs);
            (lhs.trim(), Some(rhs.trim()))
        }
        None => (inner.trim(), None),
    }
}

/// Pairs `==...==` highlight markers that span across inline Markdown formatting tags
/// (for example `==**bold highlight**==`).
pub(super) fn apply_cross_span_highlights(spans: &mut Vec<InlineSpan>) {
    let has_marker = spans.iter().any(|s| match s {
        InlineSpan::Text { text }
        | InlineSpan::Bold { text }
        | InlineSpan::Italic { text }
        | InlineSpan::Underline { text }
        | InlineSpan::Strikethrough { text }
        | InlineSpan::Styled { text, .. } => text.contains("=="),
        _ => false,
    });
    if !has_marker {
        return;
    }

    enum Tok {
        Marker,
        Span(InlineSpan),
    }

    let mut tokens: Vec<Tok> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        let maybe_parts: Option<(InlineStyleFlags, String)> = match span {
            InlineSpan::Text { text } if text.contains("==") => {
                Some((InlineStyleFlags::default(), text))
            }
            InlineSpan::Bold { text } if text.contains("==") => Some((
                InlineStyleFlags {
                    bold: true,
                    ..Default::default()
                },
                text,
            )),
            InlineSpan::Italic { text } if text.contains("==") => Some((
                InlineStyleFlags {
                    italic: true,
                    ..Default::default()
                },
                text,
            )),
            InlineSpan::Underline { text } if text.contains("==") => Some((
                InlineStyleFlags {
                    underline: true,
                    ..Default::default()
                },
                text,
            )),
            InlineSpan::Strikethrough { text } if text.contains("==") => Some((
                InlineStyleFlags {
                    strike: true,
                    ..Default::default()
                },
                text,
            )),
            InlineSpan::Styled {
                text,
                bold,
                italic,
                strike,
                highlight,
                underline,
            } if text.contains("==") => Some((
                InlineStyleFlags {
                    bold,
                    italic,
                    strike,
                    highlight,
                    underline,
                },
                text,
            )),
            other => {
                tokens.push(Tok::Span(other));
                None
            }
        };
        if let Some((flags, text)) = maybe_parts {
            let mut first = true;
            for part in text.split("==") {
                if !first {
                    tokens.push(Tok::Marker);
                }
                first = false;
                if !part.is_empty() {
                    tokens.push(Tok::Span(flags.to_span(part.to_string())));
                }
            }
        }
    }

    let marker_count = tokens.iter().filter(|t| matches!(t, Tok::Marker)).count();
    let pairs = marker_count / 2;
    let mut markers_consumed = 0usize;
    let mut in_hl = false;

    for tok in tokens {
        match tok {
            Tok::Marker => {
                if markers_consumed < pairs * 2 {
                    in_hl = !in_hl;
                    markers_consumed += 1;
                } else {
                    spans.push(InlineSpan::Text {
                        text: "==".to_string(),
                    });
                }
            }
            Tok::Span(span) => {
                if in_hl {
                    spans.push(add_highlight_flag(span));
                } else {
                    spans.push(span);
                }
            }
        }
    }
}

fn add_highlight_flag(span: InlineSpan) -> InlineSpan {
    match span {
        InlineSpan::Text { text } => InlineSpan::Highlight { text },
        InlineSpan::Bold { text } => InlineSpan::Styled {
            text,
            bold: true,
            italic: false,
            strike: false,
            highlight: true,
            underline: false,
        },
        InlineSpan::Italic { text } => InlineSpan::Styled {
            text,
            bold: false,
            italic: true,
            strike: false,
            highlight: true,
            underline: false,
        },
        InlineSpan::Underline { text } => InlineSpan::Styled {
            text,
            bold: false,
            italic: false,
            strike: false,
            highlight: true,
            underline: true,
        },
        InlineSpan::Strikethrough { text } => InlineSpan::Styled {
            text,
            bold: false,
            italic: false,
            strike: true,
            highlight: true,
            underline: false,
        },
        InlineSpan::Styled {
            text,
            bold,
            italic,
            strike,
            underline,
            ..
        } => InlineSpan::Styled {
            text,
            bold,
            italic,
            strike,
            highlight: true,
            underline,
        },
        other => other,
    }
}
