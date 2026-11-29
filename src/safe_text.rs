//! Terminal and agent safe-output sanitization for untrusted vault text.
//!
//! Delegates to [`bitefoundry_runtime::safe_text`] so sanitization rules stay
//! consistent across BiteFoundry CLI/TUI apps.

pub use bitefoundry_runtime::safe_text::{sanitize_terminal_inline, sanitize_terminal_text};
