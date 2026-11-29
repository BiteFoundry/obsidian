//! Pure UI leaf helpers shared across views and overlays.
//!
//! Kept strictly free of `crate::ui::app` and view imports so all panes and overlays
//! depend downward on `chrome` without forming module cycles.

use std::path::Path;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::vault::fs::inline_image_cache_key;

/// Truncates `s` to fit within `max_width` terminal display columns, appending `…` when trimmed.
pub fn truncate_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut cur = 0usize;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if cur + w > max_width {
            if max_width >= 1 && !out.is_empty() {
                while out.width() + 1 > max_width {
                    if out.pop().is_none() {
                        break;
                    }
                }
                out.push('…');
            }
            break;
        }
        out.push(ch);
        cur += w;
    }
    out
}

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
