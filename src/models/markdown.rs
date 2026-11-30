use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Semantic Obsidian callout type (`> [!tip]`, `> [!warning]`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CalloutKind {
    #[default]
    Note,
    Tip,
    Info,
    Warning,
    Danger,
    Example,
    Quote,
    Success,
    Question,
}

impl CalloutKind {
    pub fn parse_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tip" | "hint" | "important" => Self::Tip,
            "info" | "todo" | "abstract" | "summary" | "tldr" => Self::Info,
            "warning" | "caution" | "attention" => Self::Warning,
            "danger" | "error" | "failure" | "fail" | "missing" | "bug" => Self::Danger,
            "example" => Self::Example,
            "quote" | "cite" => Self::Quote,
            "success" | "check" | "done" => Self::Success,
            "question" | "help" | "faq" => Self::Question,
            _ => Self::Note,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Danger => "DANGER",
            Self::Example => "EXAMPLE",
            Self::Quote => "QUOTE",
            Self::Success => "SUCCESS",
            Self::Question => "QUESTION",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::Note => "◆",
            Self::Tip => "✦",
            Self::Info => "ℹ",
            Self::Warning => "▲",
            Self::Danger => "✖",
            Self::Example => "▸",
            Self::Quote => "❝",
            Self::Success => "✓",
            Self::Question => "?",
        }
    }
}

/// Horizontal column alignment inside a Markdown table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TableAlignment {
    #[default]
    Left,
    Center,
    Right,
}

/// Inline formatted span inside a Markdown paragraph, heading, list item, table cell, or callout.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InlineSpan {
    Text {
        text: String,
    },
    Bold {
        text: String,
    },
    Italic {
        text: String,
    },
    Underline {
        text: String,
    },
    Code {
        text: String,
    },
    Strikethrough {
        text: String,
    },
    Highlight {
        text: String,
    },
    Styled {
        text: String,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        italic: bool,
        #[serde(default)]
        strike: bool,
        #[serde(default)]
        highlight: bool,
        #[serde(default)]
        underline: bool,
    },
    Math {
        text: String,
        #[serde(default)]
        display: bool,
    },
    FootnoteRef {
        label: String,
    },
    Subscript {
        text: String,
    },
    Superscript {
        text: String,
    },
    LineBreak,
    Wikilink {
        target: String,
        heading: Option<String>,
        alias: Option<String>,
        resolved_path: Option<String>,
    },
    ExternalLink {
        label: String,
        url: String,
    },
    Tag {
        tag: String,
    },
}

impl InlineSpan {
    pub fn plain_text(&self) -> String {
        match self {
            Self::Text { text }
            | Self::Bold { text }
            | Self::Italic { text }
            | Self::Underline { text }
            | Self::Code { text }
            | Self::Strikethrough { text }
            | Self::Highlight { text }
            | Self::Styled { text, .. }
            | Self::Math { text, .. }
            | Self::Subscript { text }
            | Self::Superscript { text } => text.clone(),
            Self::FootnoteRef { label } => format!("[^{label}]"),
            Self::LineBreak => "\n".to_string(),
            Self::Wikilink {
                target,
                heading,
                alias,
                ..
            } => {
                if let Some(a) = alias {
                    a.clone()
                } else if let Some(h) = heading {
                    format!("{target}#{h}")
                } else {
                    target.clone()
                }
            }
            Self::ExternalLink { label, .. } => label.clone(),
            Self::Tag { tag } => format!("#{tag}"),
        }
    }
}

/// Parsed Obsidian-flavored Markdown block for rich TUI canvas rendering & interaction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteBlock {
    Heading {
        level: u8,
        text: String,
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    Callout {
        callout_kind: CalloutKind,
        title: String,
        collapsed: bool,
        body_blocks: Vec<NoteBlock>,
        line_no: usize,
    },
    Task {
        checked: bool,
        indent: usize,
        text: String,
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    BulletItem {
        indent: usize,
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    NumberedItem {
        number: String,
        indent: usize,
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    CodeBlock {
        language: String,
        code: String,
        line_no: usize,
    },
    Blockquote {
        blocks: Vec<NoteBlock>,
        line_no: usize,
    },
    Table {
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        alignments: Vec<TableAlignment>,
        line_no: usize,
    },
    HtmlEmbed {
        raw_html: String,
        summary_lines: Vec<String>,
        line_no: usize,
    },
    FootnoteDef {
        label: String,
        spans: Vec<InlineSpan>,
        line_no: usize,
    },
    ImageEmbed {
        raw_target: String,
        alt: String,
        width_hint: Option<u32>,
        resolved_path: Option<PathBuf>,
        line_no: usize,
    },
    NoteEmbed {
        target: String,
        heading: Option<String>,
        resolved_path: Option<String>,
        line_no: usize,
    },
    Divider {
        line_no: usize,
    },
}

impl NoteBlock {
    pub fn line_no(&self) -> usize {
        match self {
            Self::Heading { line_no, .. }
            | Self::Paragraph { line_no, .. }
            | Self::Callout { line_no, .. }
            | Self::Task { line_no, .. }
            | Self::BulletItem { line_no, .. }
            | Self::NumberedItem { line_no, .. }
            | Self::CodeBlock { line_no, .. }
            | Self::Blockquote { line_no, .. }
            | Self::Table { line_no, .. }
            | Self::HtmlEmbed { line_no, .. }
            | Self::FootnoteDef { line_no, .. }
            | Self::ImageEmbed { line_no, .. }
            | Self::NoteEmbed { line_no, .. }
            | Self::Divider { line_no } => *line_no,
        }
    }

    pub fn first_wikilink(&self) -> Option<(String, Option<String>)> {
        let find_in_spans = |spans: &[InlineSpan]| -> Option<(String, Option<String>)> {
            spans.iter().find_map(|span| match span {
                InlineSpan::Wikilink {
                    target,
                    resolved_path,
                    ..
                } => Some((target.clone(), resolved_path.clone())),
                _ => None,
            })
        };
        match self {
            Self::Heading { spans, .. }
            | Self::Paragraph { spans, .. }
            | Self::Task { spans, .. }
            | Self::BulletItem { spans, .. }
            | Self::NumberedItem { spans, .. }
            | Self::FootnoteDef { spans, .. } => find_in_spans(spans),
            Self::Callout { body_blocks, .. } => {
                body_blocks.iter().find_map(NoteBlock::first_wikilink)
            }
            Self::Blockquote { blocks, .. } => blocks.iter().find_map(NoteBlock::first_wikilink),
            Self::Table { headers, rows, .. } => headers
                .iter()
                .find_map(|cell| find_in_spans(cell))
                .or_else(|| {
                    rows.iter()
                        .flat_map(|r| r.iter())
                        .find_map(|cell| find_in_spans(cell))
                }),
            Self::NoteEmbed {
                target,
                resolved_path,
                ..
            } => Some((target.clone(), resolved_path.clone())),
            _ => None,
        }
    }
}

/// Raw wikilink or embed extracted from a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikilinkRef {
    pub target_raw: String,
    pub alias: Option<String>,
    pub heading: Option<String>,
    pub is_embed: bool,
    pub line_no: usize,
}

/// Standard Markdown external/local link `[label](url)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownLinkRef {
    pub label: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub is_image: bool,
    pub line_no: usize,
}

/// Heading in a note outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadingEntry {
    pub note_path: String,
    pub level: u8,
    pub text: String,
    pub line_no: usize,
}

/// Checklist task inside a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEntry {
    pub note_path: String,
    pub note_title: String,
    pub line_no: usize,
    pub text: String,
    pub checked: bool,
}

/// Complete parsed representation of a single `.md` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedNote {
    pub frontmatter: BTreeMap<String, serde_json::Value>,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub wikilinks: Vec<WikilinkRef>,
    pub md_links: Vec<MarkdownLinkRef>,
    pub headings: Vec<HeadingEntry>,
    pub tasks: Vec<TaskEntry>,
    pub blocks: Vec<NoteBlock>,
    pub body_markdown: String,
    pub body_plain: String,
    pub word_count: usize,
    pub body_start_line: usize,
}
