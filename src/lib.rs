#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod cli;
pub mod config;
pub mod daemon;
pub mod img_preview;
pub mod mcp;
pub mod models;
pub mod safe_text;
pub mod serve;
pub mod shell_alias;
pub mod storage;
pub mod sync;
pub mod tui;
pub mod ui;
pub mod updater;
pub mod vault;

/// Encodes bytes as lowercase hexadecimal.
pub use bitefoundry_runtime::hex_encode;
