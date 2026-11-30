use bitefoundry_html::pulldown_cmark::{Alignment, BlockQuoteKind, HeadingLevel};

use crate::models::{CalloutKind, InlineSpan, NoteBlock, TableAlignment};

use super::body_state::{BlockContainer, PendingEmbed};
use super::{is_image_target, spans_to_plain};

pub(super) fn build_standalone_embed_block(embed: PendingEmbed) -> Option<NoteBlock> {
    match embed {
        PendingEmbed::Wikilink {
            target,
            heading,
            alias,
            line_no,
        } => {
            if is_image_target(&target) {
                let width_hint = alias.as_deref().and_then(|a| a.parse::<u32>().ok());
                let alt = alias
                    .as_deref()
                    .filter(|a| a.parse::<u32>().is_err())
                    .unwrap_or(&target)
                    .to_string();
                Some(NoteBlock::ImageEmbed {
                    raw_target: target,
                    alt,
                    width_hint,
                    resolved_path: None,
                    line_no,
                })
            } else {
                Some(NoteBlock::NoteEmbed {
                    target,
                    heading,
                    resolved_path: None,
                    line_no,
                })
            }
        }
        PendingEmbed::MarkdownImage { alt, url, line_no } => {
            if is_image_target(&url) {
                let display_alt = if alt.is_empty() { url.clone() } else { alt };
                Some(NoteBlock::ImageEmbed {
                    raw_target: url,
                    alt: display_alt,
                    width_hint: None,
                    resolved_path: None,
                    line_no,
                })
            } else {
                None
            }
        }
    }
}

pub(super) fn trim_trailing_space_spans(spans: &[InlineSpan]) -> Vec<InlineSpan> {
    let mut out = spans.to_vec();
    while let Some(last) = out.last() {
        if matches!(last, InlineSpan::Text { text } if text.trim().is_empty()) {
            out.pop();
        } else {
            break;
        }
    }
    out
}

pub(super) fn heading_level_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

pub(super) fn map_alignment(a: Alignment) -> TableAlignment {
    match a {
        Alignment::Right => TableAlignment::Right,
        Alignment::Center => TableAlignment::Center,
        Alignment::None | Alignment::Left => TableAlignment::Left,
    }
}

fn map_gfm_blockquote_kind(kind: BlockQuoteKind) -> CalloutKind {
    match kind {
        BlockQuoteKind::Note => CalloutKind::Note,
        BlockQuoteKind::Tip | BlockQuoteKind::Important => CalloutKind::Tip,
        BlockQuoteKind::Warning | BlockQuoteKind::Caution => CalloutKind::Warning,
    }
}

pub(super) fn finalize_blockquote(
    gfm_kind: Option<BlockQuoteKind>,
    mut blocks: Vec<NoteBlock>,
    line_no: usize,
    plain_parts: &mut Vec<String>,
) -> NoteBlock {
    if let Some(kind) = gfm_kind {
        let callout_kind = map_gfm_blockquote_kind(kind);
        let title = callout_kind.label().to_string();
        plain_parts.push(title.clone());
        return NoteBlock::Callout {
            callout_kind,
            title,
            collapsed: false,
            body_blocks: blocks,
            line_no,
        };
    }

    // Detect Obsidian `[!type][+-]? optional title` on the first line of the first paragraph.
    if let Some(NoteBlock::Paragraph {
        spans,
        line_no: para_ln,
    }) = blocks.first()
    {
        let split_pos = spans
            .iter()
            .position(|s| matches!(s, InlineSpan::LineBreak));
        let header_slice = match split_pos {
            Some(pos) => &spans[..pos],
            None => spans.as_slice(),
        };
        let header_plain = spans_to_plain(header_slice);
        if let Some((callout_kind, title, collapsed)) = parse_callout_header_text(&header_plain) {
            let remaining_spans: Vec<InlineSpan> = match split_pos {
                Some(pos) => spans[pos + 1..].to_vec(),
                None => Vec::new(),
            };
            let para_line_no = *para_ln;
            blocks.remove(0);
            if !remaining_spans.is_empty() && !spans_to_plain(&remaining_spans).trim().is_empty() {
                blocks.insert(
                    0,
                    NoteBlock::Paragraph {
                        spans: remaining_spans,
                        line_no: para_line_no + 1,
                    },
                );
            }
            if !title.is_empty() {
                plain_parts.push(title.clone());
            }
            return NoteBlock::Callout {
                callout_kind,
                title,
                collapsed,
                body_blocks: blocks,
                line_no,
            };
        }
    }

    NoteBlock::Blockquote { blocks, line_no }
}

fn parse_callout_header_text(line: &str) -> Option<(CalloutKind, String, bool)> {
    let rest = line.trim_start();
    let after_open = rest.strip_prefix("[!")?;
    let close_idx = after_open.find(']')?;
    let raw_type = after_open[..close_idx].trim();
    if raw_type.is_empty() {
        return None;
    }
    let mut remainder = &after_open[close_idx + 1..];
    let mut collapsed = false;
    if let Some(r) = remainder.strip_prefix('-') {
        collapsed = true;
        remainder = r;
    } else if let Some(r) = remainder.strip_prefix('+') {
        remainder = r;
    }
    let kind = CalloutKind::parse_str(raw_type);
    let title = remainder.trim();
    let final_title = if title.is_empty() {
        kind.label().to_string()
    } else {
        title.to_string()
    };
    Some((kind, final_title, collapsed))
}

fn sanitize_html_summary(raw_html: &str) -> Vec<String> {
    let doc = bitefoundry_html::DomDocument::parse(raw_html);
    let rendered = bitefoundry_html::render_dom(
        &doc,
        76,
        &bitefoundry_html::HtmlTheme::no_color(),
        None,
        None,
        false,
    );
    rendered
        .lines
        .into_iter()
        .map(|l| {
            l.spans
                .into_iter()
                .map(|s| s.content.into_owned())
                .collect::<String>()
        })
        .filter(|s| !s.trim().is_empty())
        .collect()
}

pub(super) fn push_html_embed_block(
    raw_html: String,
    line_no: usize,
    containers: &mut [BlockContainer],
    plain_parts: &mut Vec<String>,
) {
    let trimmed = raw_html.trim();
    if trimmed.is_empty() {
        return;
    }
    // Ignore pure HTML comments (`<!-- ... -->`) so comments never render noisy cards.
    if trimmed.starts_with("<!--")
        && trimmed.ends_with("-->")
        && !trimmed[4..trimmed.len() - 3].contains("-->")
    {
        return;
    }
    let summary_lines = sanitize_html_summary(trimmed);
    for line in &summary_lines {
        plain_parts.push(line.clone());
    }
    if let Some(c) = containers.last_mut() {
        c.push_block(NoteBlock::HtmlEmbed {
            raw_html: trimmed.to_string(),
            summary_lines,
            line_no,
        });
    }
}

pub(super) fn looks_like_standalone_html_paragraph(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const COMPLEX_PREFIXES: &[&str] = &[
        "<div",
        "<details",
        "<summary",
        "<svg",
        "<canvas",
        "<style",
        "<script",
        "<table",
        "<form",
        "<button",
        "<input",
        "<select",
        "<textarea",
        "<iframe",
        "<section",
        "<article",
        "<header",
        "<footer",
        "<nav",
    ];
    COMPLEX_PREFIXES.iter().any(|p| lower.starts_with(p))
}
