//! Shared domain models for Obsidian vaults, notes, Markdown AST, knowledge graph,
//! FTS5 search hits, background watcher events, and CLI/HTTP/MCP JSON responses.

mod graph;
mod markdown;
mod note;

pub use bitefoundry_runtime::updater::UpdateCheckResult;
pub use graph::*;
pub use markdown::*;
pub use note::*;

pub const POLL_RETRY_SUMMARY: &str = "Watcher idle — retrying on next interval";

/// Machine-readable error carrying a stable code and optional disambiguation candidates.
#[derive(Debug, Clone)]
pub struct CodedError {
    pub code: &'static str,
    pub message: String,
    pub candidates: Vec<String>,
}

impl CodedError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            candidates: Vec::new(),
        }
    }

    pub fn with_candidates(
        code: &'static str,
        message: impl Into<String>,
        candidates: Vec<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            candidates,
        }
    }
}

impl std::fmt::Display for CodedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodedError {}
