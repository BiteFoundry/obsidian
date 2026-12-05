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

/// Appends to the `warnings` array of a JSON object response (created on first use).
pub fn push_warnings(payload: &mut serde_json::Value, warnings: impl IntoIterator<Item = String>) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    for warning in warnings {
        if let Some(list) = obj
            .entry("warnings")
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
        {
            list.push(warning.into());
        }
    }
}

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

/// Sentinel error for CLI commands that already emitted their structured or human output
/// and require a non-zero process exit code without printing a duplicate error envelope.
#[derive(Debug, Clone)]
pub struct SilentExitError {
    pub message: String,
}

impl SilentExitError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SilentExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SilentExitError {}
