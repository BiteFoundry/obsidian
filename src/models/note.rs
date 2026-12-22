use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::markdown::ParsedNote;

/// Summary row of a note stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NoteSummary {
    pub vault_id: String,
    pub rel_path: String,
    pub title: String,
    pub folder: String,
    pub frontmatter: BTreeMap<String, serde_json::Value>,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub word_count: usize,
    pub mtime_ms: i64,
    pub size_bytes: i64,
    pub is_bookmarked: bool,
    pub backlink_count: usize,
    pub outgoing_count: usize,
}

/// Full loaded note for TUI Canvas, CLI read, HTTP API, and MCP.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NoteDetail {
    pub summary: NoteSummary,
    pub raw_markdown: String,
    pub parsed: ParsedNote,
    pub backlinks: Vec<BacklinkEntry>,
    pub outgoing_links: Vec<OutgoingLinkEntry>,
    pub images: Vec<NoteImageRef>,
}

/// Compact read result shared by CLI and MCP.
#[derive(Debug, Clone, Serialize)]
pub struct NoteContent {
    pub rel_path: String,
    pub title: String,
    pub raw_markdown: String,
    pub mtime_ms: i64,
}

/// Exact counts of what the compact note object leaves out, read from the index.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoteOmittedCounts {
    pub backlinks: usize,
    pub outgoing_links: usize,
    pub tags: usize,
    pub aliases: usize,
    pub headings: usize,
    pub tasks: usize,
}

/// Result of moving a note through the CLI or MCP.
#[derive(Debug, Serialize)]
pub struct NoteMove {
    pub moved: bool,
    pub from: String,
    pub to: String,
    pub updated_links_in_notes: usize,
    pub bookmark_preserved: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Result of a literal Markdown body replacement.
#[derive(Debug, Serialize)]
pub struct NoteTextReplacement {
    pub replaced: bool,
    pub matches: usize,
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Resolved local image embedded in a note (`![[img.png]]` or `![alt](img.png)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteImageRef {
    pub raw_target: String,
    pub display_name: String,
    pub abs_path: PathBuf,
    pub mime_type: String,
    pub line_no: usize,
}

/// Backlink (incoming mention) from another note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklinkEntry {
    pub source_path: String,
    pub source_title: String,
    pub context_snippet: String,
    pub heading: Option<String>,
    pub is_embed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkStatus {
    Resolved,
    Attachment,
    Ambiguous,
    #[default]
    Missing,
}

/// Outgoing wikilink from the active note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingLinkEntry {
    pub target_raw: String,
    pub target_resolved_path: Option<String>,
    pub target_title: String,
    pub alias: Option<String>,
    pub heading: Option<String>,
    pub is_embed: bool,
    pub resolved: bool,
    #[serde(default)]
    pub status: LinkStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
}

/// Tag aggregate count across a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}
