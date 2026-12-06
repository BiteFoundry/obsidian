//! Opt-in fixed desktop-typography masthead for the note reader (`typography = "sans" | "serif"`).
//!
//! With typography on and a reader at least [`MIN_READER_ROWS`] tall, the note title leaves the
//! scrolled body for a fixed [`MASTHEAD_ROWS`]-row band at the top of the reader. The band always
//! carries the native title (drag-copy, headless frames, fallback). When the terminal shows pixel
//! graphics on a color surface, a desktop-font rendering of the title is placed over it.

use std::sync::Arc;

use bitefoundry_media::{render_typo_slot, DecodedImageCache, TypoSlot, TypographyPreference};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Block, Paragraph, Wrap},
    Frame,
};

use crate::{
    img_preview::{color_to_rgb, ActivePixelGraphic, TerminalGraphicsCaps},
    ui::{app::UiState, theme::Theme},
};

/// Rows of the fixed masthead band.
pub const MASTHEAD_ROWS: u16 = 2;
/// Shortest reader that gets a masthead; shorter readers keep the title in the scrolled body.
pub const MIN_READER_ROWS: u16 = 8;
/// Columns at the right of the band kept for the bookmark star, outside the title graphic.
const STAR_COLS: u16 = 2;

/// Masthead geometry of the frame being drawn; reset before every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MastheadFrameState {
    /// The fixed band, also the title's selection pane (scroll offset 0). Empty: no masthead.
    pub rect: Rect,
    /// Part of the band holding the title text and its desktop-font graphic.
    pub title_rect: Rect,
}

impl MastheadFrameState {
    fn for_band(band: Rect) -> Self {
        Self {
            rect: band,
            title_rect: Rect {
                width: band.width.saturating_sub(STAR_COLS),
                ..band
            },
        }
    }
}

/// Splits `area` into the masthead band and the body below it, or `None` when typography is
/// off or `area` is shorter than [`MIN_READER_ROWS`].
pub fn split_reader_with_masthead(
    area: Rect,
    typography: TypographyPreference,
) -> Option<(Rect, Rect)> {
    if !typography.is_enabled() || area.height < MIN_READER_ROWS {
        return None;
    }
    let band = Rect {
        height: MASTHEAD_ROWS,
        ..area
    };
    let body = Rect {
        y: area.y + MASTHEAD_ROWS,
        height: area.height - MASTHEAD_ROWS,
        ..area
    };
    Some((band, body))
}

/// Paints the band (across `band_row`, the full pane width) with the bar surface, the native
/// title inside the title rect and the bookmark star to its right. Returns the frame state.
pub fn draw_masthead_native(
    frame: &mut Frame,
    band: Rect,
    band_row: Rect,
    title: &str,
    star: Option<&str>,
    theme: &Theme,
) -> MastheadFrameState {
    let state = MastheadFrameState::for_band(band);
    let surface = Style::default().bg(theme.bar_surface_bg());
    frame.render_widget(Block::default().style(surface), band_row);
    frame.render_widget(
        Paragraph::new(title.to_string())
            .style(surface.fg(theme.fg_primary).add_modifier(Modifier::BOLD))
            .wrap(Wrap { trim: true }),
        state.title_rect,
    );
    if let Some(star) = star {
        let star_rect = Rect {
            x: state.title_rect.right(),
            width: band.right() - state.title_rect.right(),
            height: 1,
            ..band
        };
        frame.render_widget(
            Paragraph::new(star.to_string()).style(surface.fg(theme.warning)),
            star_rect,
        );
    }
    state
}

/// The desktop-font graphic of this frame's masthead and its payload, or `None` while the
/// native title should show: no masthead, an overlay, the in-place editor, the which-key popup,
/// a drag ghost or a title selection is up, the theme has no truecolor bar surface, or the
/// terminal/fonts/title cannot render it.
pub fn prepare_masthead_pixel(
    ui: &UiState,
    title: &str,
    typography: TypographyPreference,
    caps: TerminalGraphicsCaps,
    cache: &mut DecodedImageCache,
) -> Option<(ActivePixelGraphic, Arc<str>)> {
    let state = ui.masthead;
    let font = typography.font_role()?;
    let title_selected = ui.drag_selection.is_active_or_selected()
        && ui
            .drag_selection
            .pane()
            .is_some_and(|pane| pane.intersects(state.rect));
    if state.title_rect.is_empty()
        || ui.overlay.is_some()
        || ui.inline_editor.is_some()
        || ui.leader.is_some()
        || ui.item_drag.is_active()
        || title_selected
        || ui.theme.no_color
        || ui.theme.ansi16_only
    {
        return None;
    }
    let Color::Rgb(r, g, b) = ui.theme.bar_surface_bg() else {
        return None;
    };
    let slot = TypoSlot {
        font,
        ..TypoSlot::heading(
            title,
            color_to_rgb(ui.theme.fg_primary, (235, 235, 240)),
            Some((r, g, b)),
        )
    };
    let graphic = render_typo_slot(&slot, state.title_rect, caps, cache).ok()??;
    let payload = cache.get(&graphic.cache_key)?.pixel_payload.clone()?;
    Some((graphic, payload))
}
