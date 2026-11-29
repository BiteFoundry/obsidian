//! Pure UI leaf helpers shared across views and overlays.
//!
//! Kept strictly free of `crate::ui::app` and view imports so all panes and overlays
//! depend downward on `chrome` without forming module cycles.

use std::path::Path;

pub use bitefoundry_tui_chrome::truncate_width;

use crate::vault::fs::inline_image_cache_key;

/// Computes a centered scroll offset so `selected` remains visible in a viewport of `visible` rows.
pub fn selection_offset(selected: usize, visible: usize, total: usize) -> usize {
    if visible == 0 || total <= visible {
        return 0;
    }
    let half = visible / 2;
    let max_off = total.saturating_sub(visible);
    selected.saturating_sub(half).min(max_off)
}

/// Builds a theme- and cell-pixel-aware cache key for inline halfblock note previews.
pub fn inline_preview_cache_key(
    abs_path: &Path,
    bg_rgb: (u8, u8, u8),
    cell_px: (u16, u16),
) -> String {
    format!(
        "{}:{}_{}_{}:{}x{}",
        inline_image_cache_key(abs_path),
        bg_rgb.0,
        bg_rgb.1,
        bg_rgb.2,
        cell_px.0,
        cell_px.1
    )
}
