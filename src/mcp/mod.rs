//! Model Context Protocol (MCP) server with 21 typed tools, powered by [`bitefoundry_mcp`]: stdio
//! JSON-RPC 2.0 (`bitefoundry-obsidian mcp`) and streamable HTTP `POST /mcp` (`serve`).
//!
//! Tools:
//! 1.  `list_vaults`
//! 2.  `search_notes`
//! 3.  `read_note`
//! 4.  `list_notes`
//! 5.  `create_note`
//! 6.  `append_note`
//! 7.  `update_frontmatter`
//! 8.  `delete_note` (`confirm: true` guard -> moves note to `.trash/`)
//! 9.  `daily_note`
//! 10. `get_backlinks`
//! 11. `get_outgoing_links`
//! 12. `get_local_graph`
//! 13. `list_tags`
//! 14. `find_by_tag`
//! 15. `list_tasks`
//! 16. `toggle_task`
//! 17. `find_orphans`
//! 18. `reindex_vault`
//! 19. `move_note`
//! 20. `replace_note_text`
//! 21. `write_note` (`overwrite: true` guard; the previous content is copied to `.trash/`)

mod catalog;
mod handlers;

#[cfg(test)]
mod tests;

use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use anyhow::Result;
use bitefoundry_mcp::{
    handle_json_line, run_stdio as run_mcp_stdio, tool_catalog, BoxFuture, McpError, McpHandler,
    McpServerConfig, McpToolDef, ToolCallOutput, DEFAULT_MAX_OUTPUT_CHARS,
};
use bitefoundry_serve::{default_http_mcp_config, mcp_router};
use serde_json::Value;

use crate::{
    config::{AppConfig, VaultProfile},
    storage::Storage,
    sync::start_server_watcher,
};

pub use bitefoundry_mcp::LATEST_PROTOCOL_VERSION as PROTOCOL_VERSION;

const SERVER_NAME: &str = "@bitefoundry/obsidian";
const SERVER_INSTRUCTIONS: &str = "Local Obsidian vault tools backed by SQLite FTS5 and wikilink graph indexing. Pass vault-relative paths whenever possible. Destructive deletions require confirm: true and move notes safely to .trash/.";

/// Returns the typed MCP tool schemas exposed by `tools/list`.
pub fn tool_definitions() -> Vec<Value> {
    tool_catalog(&catalog::tool_defs(), false)
}

#[derive(Clone)]
pub struct McpServer {
    pub cfg: AppConfig,
    pub default_vault: Option<VaultProfile>,
    pub storage: Storage,
    read_only: bool,
    max_output_chars: usize,
    /// Serving a remote HTTP client: attachment, trash and error paths are vault-relative.
    remote: bool,
}

impl McpServer {
    pub fn new(cfg: AppConfig, default_vault: VaultProfile, storage: Storage) -> Self {
        Self::new_optional(cfg, Some(default_vault), storage)
    }

    pub fn new_optional(
        cfg: AppConfig,
        default_vault: Option<VaultProfile>,
        storage: Storage,
    ) -> Self {
        Self {
            cfg,
            default_vault,
            storage,
            read_only: false,
            max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
            remote: false,
        }
    }

    pub(crate) fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub(crate) fn with_max_output_chars(mut self, max_output_chars: usize) -> Self {
        self.max_output_chars = max_output_chars;
        self
    }

    fn server_config(&self) -> McpServerConfig {
        McpServerConfig::new(SERVER_NAME, env!("CARGO_PKG_VERSION"))
            .with_instructions(SERVER_INSTRUCTIONS)
            .with_read_only(self.read_only)
            .with_max_output_chars(self.max_output_chars)
    }

    fn build_handler(&self) -> ObsidianMcpHandler {
        ObsidianMcpHandler {
            server: self.clone(),
            tools: catalog::tool_defs(),
        }
    }

    /// Runs the stdio MCP server with bounded 8 MiB line framing until stdin reaches EOF.
    /// The launch vault is indexed and watched before the first request is read.
    pub async fn run_stdio(&self) -> Result<()> {
        let _watcher = match &self.default_vault {
            Some(vault) => Some(
                start_server_watcher(vault.clone(), self.storage.clone(), self.cfg.watch_poll_ms)
                    .await,
            ),
            None => None,
        };
        run_mcp_stdio(self.server_config(), self.build_handler()).await?;
        Ok(())
    }

    /// The streamable HTTP `POST /mcp` route of `serve`, on the REST API's vault and index.
    /// Write tools are hidden and refused unless `allow_write`.
    pub(crate) fn http_router(self, allow_write: bool, max_output_chars: usize) -> axum::Router {
        let config = default_http_mcp_config(SERVER_NAME, env!("CARGO_PKG_VERSION"))
            .with_instructions(SERVER_INSTRUCTIONS)
            .with_read_only(!allow_write)
            .with_max_output_chars(max_output_chars);
        let server = Self {
            remote: true,
            ..self
        };
        mcp_router(config, Arc::new(server.build_handler()))
    }

    /// Processes a single JSON-RPC 2.0 request value synchronously (used in unit & contract tests).
    pub fn handle_rpc(&self, req: &Value) -> Option<Value> {
        let line = serde_json::to_string(req).ok()?;
        let handler = SyncObsidianMcpHandler {
            server: self,
            tools: catalog::tool_defs(),
        };
        let cfg = self.server_config();
        let fut = handle_json_line(&line, &cfg, &handler);
        let mut pinned = std::pin::pin!(fut);
        let mut cx = Context::from_waker(Waker::noop());
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(Some(resp)) => serde_json::from_str(&resp).ok(),
            Poll::Ready(None) | Poll::Pending => None,
        }
    }

    /// Processes a single newline-delimited JSON-RPC 2.0 line asynchronously.
    pub async fn handle_rpc_line(&self, line: &str) -> Option<Value> {
        let handler = self.build_handler();
        let resp = handle_json_line(line, &self.server_config(), &handler).await?;
        serde_json::from_str(&resp).ok()
    }

    /// Dispatches a single MCP tool invocation directly against local vault storage.
    pub fn dispatch_tool(&self, name: &str, args: &Value) -> Result<Value> {
        handlers::dispatch_tool(self, name, args)
    }
}

struct SyncObsidianMcpHandler<'s> {
    server: &'s McpServer,
    tools: Vec<McpToolDef>,
}

impl McpHandler for SyncObsidianMcpHandler<'_> {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        Box::pin(std::future::ready(tool_output(
            self.server.dispatch_tool(name, &args),
        )))
    }
}

/// Builds a tool result. A handler's `warnings` move out of the payload into
/// `ToolCallOutput::with_warnings`, which adds them once to both text and structured content.
fn tool_output(outcome: Result<Value>) -> Result<ToolCallOutput, McpError> {
    let mut payload = match outcome {
        Ok(payload) => payload,
        Err(err) => return Ok(ToolCallOutput::error(format!("Error: {err}"))),
    };
    let warnings: Vec<String> = payload
        .as_object_mut()
        .and_then(|obj| obj.remove("warnings"))
        .and_then(|list| serde_json::from_value(list).ok())
        .unwrap_or_default();
    ToolCallOutput::json_structured(&payload).map(|out| out.with_warnings(warnings))
}

struct ObsidianMcpHandler {
    server: McpServer,
    tools: Vec<McpToolDef>,
}

impl McpHandler for ObsidianMcpHandler {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        let server = self.server.clone();
        let name = name.to_string();
        Box::pin(async move {
            let outcome = tokio::task::spawn_blocking(move || server.dispatch_tool(&name, &args))
                .await
                .map_err(|err| McpError::internal(format!("MCP tool task panicked: {err}")))?;
            tool_output(outcome)
        })
    }
}
