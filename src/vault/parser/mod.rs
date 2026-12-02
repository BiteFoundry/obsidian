//! Obsidian-flavored Markdown & YAML Frontmatter parser.
//!
//! Powered by `bitefoundry_html::pulldown_cmark` (`into_offset_iter()`) with an Obsidian
//! extension layer for:
//! - YAML Frontmatter (`--- ... ---`) via `vault/frontmatter.rs` (round-trip preserving)
//! - Obsidian `%%comments%%` masking with invariant 1-based `line_no`
//! - Wikilinks & Embeds: `[[Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, `![[image.png|400]]`
//! - Inline highlights (`==highlight==`) and tags (`#tag`, `#nested/tag`) outside code/URLs/escapes
//! - Obsidian Callouts (`> [!note]`, `> [!tip]-`, nested callouts & blockquotes)
//! - GFM Tables with styled `Vec<InlineSpan>` cells and column alignments
//! - Math (`$...$`, `$$...$$`), Footnotes (`[^1]`, `[^1]: ...`), inline HTML (`<br>`, `<u>`,
//!   `<mark>`, `<sub>`, `<sup>`, `<a>`) and embedded HTML blocks (`NoteBlock::HtmlEmbed`)
//! - Exact 1-based `line_no` for headings, tasks, callouts, tables, and embeds.

mod blocks;
mod body_state;
mod embeds;
mod extensions;
mod inline_html;
mod link_spans;
mod preprocess;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

pub use crate::vault::frontmatter::upsert_frontmatter_in_markdown;
use crate::vault::frontmatter::{closing_delimiter, opening_delimiter, read_properties};

use crate::models::{InlineSpan, MarkdownLinkRef, NoteBlock, ParsedNote, WikilinkRef};

pub(crate) use link_spans::{
    find_inline_code_end, find_matching_bracket, is_code_fence_opener,
    parse_inline_markdown_link_dest,
};

use body_state::parse_body_events;
use preprocess::{compute_line_starts, preprocess_obsidian_body};

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

pub fn is_image_target(target: &str) -> bool {
    let base = target
        .split(['#', '?'])
        .next()
        .unwrap_or(target)
        .trim()
        .trim_matches(['<', '>']);
    let Some((_, ext)) = base.rsplit_once('.') else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    if matches!(lower.as_str(), "html" | "htm" | "xhtml") {
        return false;
    }
    IMAGE_EXTENSIONS.contains(&lower.as_str())
}

pub fn mime_type_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// Parses an Obsidian Markdown document into structured metadata, graph references, tasks, outline, and UI blocks.
pub fn parse_markdown(rel_path: &str, note_title: &str, raw: &str) -> ParsedNote {
    let raw_no_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let lines: Vec<&str> = raw_no_bom.lines().collect();
    let (frontmatter, body_start_idx) = parse_frontmatter(&lines);

    let mut tag_set: BTreeSet<String> = BTreeSet::new();
    let mut aliases: Vec<String> = Vec::new();

    if let Some(v) = frontmatter.get("tags").or_else(|| frontmatter.get("tag")) {
        for t in extract_string_list(v) {
            if let Some(clean) = normalize_tag(&t) {
                tag_set.insert(clean);
            }
        }
    }
    if let Some(v) = frontmatter
        .get("aliases")
        .or_else(|| frontmatter.get("alias"))
    {
        for a in extract_string_list(v) {
            let trimmed = a.trim();
            if !trimmed.is_empty() && !aliases.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
                aliases.push(trimmed.to_string());
            }
        }
    }

    let body_lines = if body_start_idx <= lines.len() {
        &lines[body_start_idx..]
    } else {
        &[]
    };
    let body_markdown = body_lines.join("\n");
    let preprocessed = preprocess_obsidian_body(&body_markdown);
    let line_starts = compute_line_starts(&preprocessed);

    let mut wikilinks = Vec::new();
    let mut md_links = Vec::new();
    let mut headings = Vec::new();
    let mut tasks = Vec::new();
    let mut plain_parts: Vec<String> = Vec::new();

    let blocks = parse_body_events(
        rel_path,
        note_title,
        &preprocessed,
        body_lines,
        &line_starts,
        body_start_idx,
        &mut wikilinks,
        &mut md_links,
        &mut tag_set,
        &mut headings,
        &mut tasks,
        &mut plain_parts,
    );

    let body_plain = plain_parts.join("\n");
    let word_count = body_plain.split_whitespace().count();

    ParsedNote {
        frontmatter,
        aliases,
        tags: tag_set.into_iter().collect(),
        wikilinks,
        md_links,
        headings,
        tasks,
        blocks,
        body_markdown,
        body_plain,
        word_count,
        body_start_line: body_start_idx + 1,
    }
}

/// Parses inline Obsidian Markdown spans via `pulldown-cmark` + Obsidian extension layer.
pub fn parse_inline_spans(
    input: &str,
    line_no: usize,
    wikilinks: &mut Vec<WikilinkRef>,
    md_links: &mut Vec<MarkdownLinkRef>,
    tag_set: &mut BTreeSet<String>,
) -> Vec<InlineSpan> {
    let preprocessed = preprocess_obsidian_body(input);
    let line_starts = compute_line_starts(&preprocessed);
    let body_lines: Vec<&str> = input.lines().collect();
    let mut headings = Vec::new();
    let mut tasks = Vec::new();
    let mut plain_parts = Vec::new();
    let blocks = parse_body_events(
        "",
        "",
        &preprocessed,
        &body_lines,
        &line_starts,
        line_no.saturating_sub(1),
        wikilinks,
        md_links,
        tag_set,
        &mut headings,
        &mut tasks,
        &mut plain_parts,
    );
    let mut out = Vec::new();
    for block in blocks {
        match block {
            NoteBlock::Paragraph { spans, .. }
            | NoteBlock::Heading { spans, .. }
            | NoteBlock::Task { spans, .. }
            | NoteBlock::BulletItem { spans, .. }
            | NoteBlock::NumberedItem { spans, .. }
            | NoteBlock::FootnoteDef { spans, .. } => out.extend(spans),
            _ => {}
        }
    }
    out
}

/// Parses YAML frontmatter (`--- ... ---`) at the top of a Markdown file.
/// Returns `(frontmatter_map, first_body_line_index)`.
pub fn parse_frontmatter(lines: &[&str]) -> (BTreeMap<String, Value>, usize) {
    if !lines.first().is_some_and(|line| opening_delimiter(line)) {
        return (BTreeMap::new(), 0);
    }
    let Some(end) = lines
        .iter()
        .skip(1)
        .position(|line| closing_delimiter(line))
    else {
        return (BTreeMap::new(), 0);
    };
    let yaml = lines[1..=end].join("\n") + "\n";
    match read_properties(&yaml) {
        Ok(properties) => (properties, end + 2),
        Err(_) => (BTreeMap::new(), 0),
    }
}

fn extract_string_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => s
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

pub fn normalize_tag(raw: &str) -> Option<String> {
    let stripped = raw.trim().trim_start_matches('#').trim();
    if stripped.is_empty() {
        return None;
    }
    // Pure numeric tags like `#123` are not valid Obsidian tags.
    if stripped.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
}

/// Parses a single Markdown task line, returning `(checked, clean_plain_text, raw_content_trimmed)`.
pub fn parse_single_task_line(line: &str) -> Option<(bool, String, String)> {
    let indent = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
    let trimmed = &line[indent..];
    let after_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    let (checked, content) = if let Some(rest) = after_bullet.strip_prefix("[ ] ") {
        (false, rest)
    } else if after_bullet == "[ ]" {
        (false, "")
    } else if let Some(rest) = after_bullet
        .strip_prefix("[x] ")
        .or_else(|| after_bullet.strip_prefix("[X] "))
    {
        (true, rest)
    } else if after_bullet == "[x]" || after_bullet == "[X]" {
        (true, "")
    } else {
        return None;
    };

    let mut wikilinks = Vec::new();
    let mut md_links = Vec::new();
    let mut tags = BTreeSet::new();
    let spans = parse_inline_spans(content, 1, &mut wikilinks, &mut md_links, &mut tags);
    let clean_text = spans_to_plain(&spans);
    Some((checked, clean_text, content.trim().to_string()))
}

pub fn spans_to_plain(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(&s.plain_text());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_bold_after_punctuation_before_cjk_parses_as_bold() {
        let md = "**M2 (v0.13.0)**는 **\"핵심\"**을 보세요.\n\n`a)**b` (**괄호**)";
        let parsed = parse_markdown("Cjk.md", "Cjk", md);
        let [NoteBlock::Paragraph { spans, line_no: 1 }, NoteBlock::Paragraph {
            spans: tail,
            line_no: 3,
        }] = parsed.blocks.as_slice()
        else {
            panic!(
                "expected two paragraphs on lines 1 and 3, got {:?}",
                parsed.blocks
            );
        };
        let bold: Vec<&str> = spans
            .iter()
            .filter_map(|s| match s {
                InlineSpan::Bold { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(bold, ["M2 (v0.13.0)", "\"핵심\""]);
        assert_eq!(spans_to_plain(spans), "M2 (v0.13.0)는 \"핵심\"을 보세요.");
        // Inline code stays verbatim and an opening `**` after punctuation still opens.
        assert!(matches!(&tail[0], InlineSpan::Code { text } if text == "a)**b"));
        assert!(tail
            .iter()
            .any(|s| matches!(s, InlineSpan::Bold { text } if text == "괄호")));
    }

    #[test]
    fn invalid_frontmatter_delimiters_leave_markdown_in_the_body() {
        let md = "---\n\n## Body heading\n\n**Body paragraph.**\n\n---\n\nAfter the divider.";
        let parsed = parse_markdown("Body.md", "Body", md);

        assert!(parsed.frontmatter.is_empty());
        assert_eq!(parsed.body_start_line, 1);
        assert_eq!(parsed.headings[0].text, "Body heading");
        assert_eq!(parsed.headings[0].line_no, 3);
        assert!(parsed.blocks.iter().any(|block| matches!(
            block,
            NoteBlock::Paragraph { spans, line_no: 5 }
                if matches!(spans.as_slice(), [InlineSpan::Bold { text }] if text == "Body paragraph.")
        )));

        let (properties, body_start) = parse_frontmatter(&["---", "---", "# Body"]);
        assert!(properties.is_empty());
        assert_eq!(body_start, 2);
    }

    #[test]
    fn unclosed_html_comment_keeps_body_and_original_line_numbers() {
        let code = "`<!--`\n\n```html\n<!--\n```\n\n> ~~~html\n> <!--\n> ~~~\n\n";
        let md = format!("{code}<!-- draft\n\n## After\n\nVisible paragraph.");
        let preprocessed = preprocess_obsidian_body(&md);
        assert_eq!(
            preprocessed,
            format!("{code}\\<!-- draft\n\n## After\n\nVisible paragraph.")
        );

        let parsed = parse_markdown("Body.md", "Body", &md);
        assert_eq!(parsed.headings[0].text, "After");
        assert_eq!(parsed.headings[0].line_no, 13);
        assert!(parsed.blocks.iter().any(|block| matches!(
            block,
            NoteBlock::Paragraph { spans, line_no: 15 }
                if spans_to_plain(spans) == "Visible paragraph."
        )));
    }

    #[test]
    fn inline_html_keeps_markdown_spans_through_the_end_of_a_paragraph() {
        let md = concat!(
            "Before <div align=\"center\">inside</div> **bold**\n",
            "line 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10",
        );
        let parsed = parse_markdown("Body.md", "Body", md);
        let [NoteBlock::Paragraph { spans, line_no: 1 }] = parsed.blocks.as_slice() else {
            panic!("expected a Markdown paragraph, got {:?}", parsed.blocks);
        };

        assert!(spans
            .iter()
            .any(|span| matches!(span, InlineSpan::Bold { text } if text == "bold")));
        let text = spans_to_plain(spans);
        assert!(text.contains("Before inside bold"));
        assert!(text.ends_with("line 10"));
    }

    #[test]
    fn closed_html_comment_is_hidden_and_custom_html_block_keeps_its_text() {
        let comment = "<!-- hidden -->";
        let parsed = parse_markdown("Body.md", "Body", comment);
        assert!(parsed.blocks.is_empty());

        let md = format!("{comment}\n\n<custom-tag>\nVisible HTML text.\n</custom-tag>");
        let parsed = parse_markdown("Body.md", "Body", &md);
        assert!(matches!(
            parsed.blocks.as_slice(),
            [NoteBlock::HtmlEmbed { summary_lines, line_no: 3, .. }]
                if matches!(summary_lines.as_slice(), [line] if line.trim() == "Visible HTML text.")
        ));
    }

    #[test]
    fn test_parse_frontmatter_wikilinks_tags_callouts_tasks_headings() {
        let md = r#"---
status: active
tags: [architecture, project/q4]
aliases:
  - RFC-042
  - Q4 Architecture
created: 2026-11-01
---

# Q4 Architecture RFC

See [[Storage Engine|SQLite WAL]] and [[Projects/Graph Layout#Force Model]] for details.
Also tagged with #rust and #nested/tag.

```bash
# Not a heading or #not-a-tag
echo "[[NotALink]]"
```

Inline code `#ignore-tag` and `[[ignore-link]]` stay literal.

> [!tip]- Performance Note
> Incremental scans diff `mtime_ms` and `size_bytes`.

## Action Items

- [x] Implement SQLite WAL + FTS5
- [ ] Render interactive Knowledge Graph

![[diagram.png|400]]
"#;

        let parsed = parse_markdown("Projects/Q4 Architecture RFC.md", "Q4 Architecture RFC", md);
        assert_eq!(
            parsed.frontmatter.get("status").and_then(|v| v.as_str()),
            Some("active")
        );
        assert_eq!(parsed.aliases, vec!["RFC-042", "Q4 Architecture"]);
        assert!(parsed.tags.contains(&"architecture".to_string()));
        assert!(parsed.tags.contains(&"project/q4".to_string()));
        assert!(parsed.tags.contains(&"rust".to_string()));
        assert!(parsed.tags.contains(&"nested/tag".to_string()));
        assert!(!parsed.tags.contains(&"not-a-tag".to_string()));
        assert!(!parsed.tags.contains(&"ignore-tag".to_string()));

        assert_eq!(parsed.wikilinks.len(), 3);
        assert_eq!(parsed.wikilinks[0].target_raw, "Storage Engine");
        assert_eq!(parsed.wikilinks[0].alias.as_deref(), Some("SQLite WAL"));
        assert_eq!(parsed.wikilinks[1].target_raw, "Projects/Graph Layout");
        assert_eq!(parsed.wikilinks[1].heading.as_deref(), Some("Force Model"));
        assert!(parsed.wikilinks[2].is_embed);
        assert_eq!(parsed.wikilinks[2].target_raw, "diagram.png");

        assert_eq!(parsed.headings.len(), 2);
        assert_eq!(parsed.headings[0].level, 1);
        assert_eq!(parsed.headings[1].text, "Action Items");

        assert_eq!(parsed.tasks.len(), 2);
        assert!(parsed.tasks[0].checked);
        assert!(!parsed.tasks[1].checked);
        assert!(parsed.tasks[0].line_no > 15);
    }

    #[test]
    fn test_upsert_frontmatter_preserves_body() {
        let orig = "---\nstatus: draft\n---\n\n# Hello\n\nBody text.\n";
        let mut updates = BTreeMap::new();
        updates.insert("status".into(), Value::String("published".into()));
        updates.insert(
            "tags".into(),
            Value::Array(vec![
                Value::String("core".into()),
                Value::String("rfc".into()),
            ]),
        );
        let updated = upsert_frontmatter_in_markdown(orig, &updates).unwrap();
        assert!(updated.contains("status: published"));
        assert!(updated.contains("tags: [core, rfc]"));
        assert!(updated.contains("# Hello"));
        assert!(updated.contains("Body text."));
    }

    #[test]
    fn test_is_image_target_accepts_svg_and_rejects_html() {
        assert!(is_image_target("diagram.png"));
        assert!(is_image_target("assets/photo.JPEG?v=2#top"));
        assert!(is_image_target("anim.gif"));
        assert!(is_image_target("pic.webp"));
        assert!(is_image_target("scan.bmp"));
        assert!(is_image_target("vector.svg"));
        assert!(is_image_target("icons/logo.SVG?raw=1"));

        // Must never classify HTML/HTM/XHTML or Markdown as images
        assert!(!is_image_target("page.html"));
        assert!(!is_image_target("report.HTM"));
        assert!(!is_image_target("doc.xhtml"));
        assert!(!is_image_target("Note.md"));

        // Standalone embeds of .svg / .png produce ImageEmbed blocks; .html does not
        let parsed = parse_markdown(
            "Test.md",
            "Test",
            "![[diagram.svg]]\n\n![icon](logo.svg)\n\n![page](index.html)\n\n![[photo.png]]\n",
        );
        let img_embeds: Vec<&str> = parsed
            .blocks
            .iter()
            .filter_map(|b| match b {
                NoteBlock::ImageEmbed { raw_target, .. } => Some(raw_target.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(img_embeds, vec!["diagram.svg", "logo.svg", "photo.png"]);
    }
}
