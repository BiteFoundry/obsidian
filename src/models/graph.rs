use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::note::LinkStatus;

/// Knowledge Graph node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub title: String,
    pub folder: String,
    pub resolved: bool,
    #[serde(default)]
    pub status: LinkStatus,
    pub depth: usize,
    pub in_degree: usize,
    pub out_degree: usize,
    pub tags: Vec<String>,
}

/// Knowledge Graph directed edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    pub is_embed: bool,
}

/// Local or global knowledge graph payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphData {
    pub center: Option<String>,
    pub depth: usize,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Full-text search hit returned by SQLite FTS5 or short-query Korean LIKE fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub rel_path: String,
    pub title: String,
    pub folder: String,
    pub snippet: String,
    pub tags: Vec<String>,
    pub word_count: usize,
    pub mtime_ms: i64,
}

/// Keyset-paginated slice of a vault list query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPage<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

/// Bounded search result reporting the applied limit (1..=200) and truncation status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub limit: usize,
    pub hits: Vec<SearchHit>,
    pub has_more: bool,
}

/// Vault incremental index scan report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStats {
    pub vault_id: String,
    pub vault_name: String,
    pub scanned: usize,
    pub updated: usize,
    pub removed: usize,
    pub total_notes: usize,
    pub total_links: usize,
    pub total_tags: usize,
    pub total_tasks: usize,
    pub elapsed_ms: u64,
    /// Directories the scan could not read. Notes indexed under them are kept, not pruned.
    /// Omitted from JSON when zero.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub unreadable_dirs: usize,
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

/// Vault summary returned by CLI/HTTP/MCP `vaults`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSummary {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub active: bool,
    pub discovered: bool,
    pub open_in_obsidian: bool,
    pub exists: bool,
    pub note_count: usize,
}

/// Filter for listing checklist tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskFilter {
    #[default]
    All,
    Open,
    Done,
}

/// Left sidebar active tab (`1 Files`, `2 Tags`, `3 Bookmarks`, `4 Outline`, `5 Tasks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarTab {
    #[default]
    Files,
    Tags,
    Bookmarks,
    Outline,
    Tasks,
}

impl SidebarTab {
    pub fn all() -> &'static [SidebarTab] {
        &[
            Self::Files,
            Self::Tags,
            Self::Bookmarks,
            Self::Outline,
            Self::Tasks,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Tags => "Tags",
            Self::Bookmarks => "Marks",
            Self::Outline => "Outl",
            Self::Tasks => "Tasks",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Files => "1F",
            Self::Tags => "2#",
            Self::Bookmarks => "3M",
            Self::Outline => "4O",
            Self::Tasks => "5T",
        }
    }

    pub fn key_num(self) -> char {
        match self {
            Self::Files => '1',
            Self::Tags => '2',
            Self::Bookmarks => '3',
            Self::Outline => '4',
            Self::Tasks => '5',
        }
    }
}

/// Clipboard inline PNG staged before saving into vault attachments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineImageUpload {
    pub temp_id: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub file_name: Option<String>,
}

/// Events pushed from the background vault watcher/daemon to the TUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    VaultIndexed { stats: IndexStats },
    NoteChanged { rel_path: String },
    SyncStatus { busy: bool, summary: String },
    Toast { level: String, message: String },
}
