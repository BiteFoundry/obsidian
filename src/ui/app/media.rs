//! Inline/modal image preview caching and interactive HTML preview / native HTTP serving.

use std::{borrow::Cow, fs, sync::Arc};

use bitefoundry_html::{sniff_content_kind, ContentKind};
use bitefoundry_media::pixel_layer::{clamp_pixel_rect_above_status, parse_pixel_key};
use ratatui::layout::Rect;

use crate::{
    config::PageWidthMode,
    img_preview::{
        color_to_rgb, decode_and_render_for_protocol, decode_and_render_halfblocks_with_cell_px,
        ActivePixelGraphic, FitBox, RenderedTerminalImage,
    },
    models::{NoteDetail, NoteImageRef},
    ui::{
        masthead::prepare_masthead_pixel,
        overlays::{
            html_preview::{extract_note_html_candidates, HtmlPreviewOverlay, HtmlPreviewSource},
            image_preview::ImagePreviewOverlay,
            Overlay,
        },
        sidebar::{build_sidebar_entries, SidebarEntry},
    },
    vault::fs::{resolve_attachment_path, safe_vault_path},
};

use super::{AppState, Focus, UiState};

pub use crate::ui::chrome::inline_preview_cache_key;

impl AppState {
    fn inline_image_content_width(ui: &UiState) -> u16 {
        let show_left = ui.show_sidebar && ui.term_width >= 60;
        let show_right = ui.show_inspector && ui.term_width >= 88;
        let left_w = if show_left {
            ui.sidebar_width_override
                .map(|w| w.clamp(16, (ui.term_width / 2).max(16)))
                .unwrap_or_else(|| (ui.term_width / 5).clamp(22, 30))
        } else {
            0
        };
        let right_w = if show_right {
            ui.inspector_width_override
                .map(|w| w.clamp(20, (ui.term_width / 2).max(20)))
                .unwrap_or_else(|| (ui.term_width / 4).clamp(26, 34))
        } else {
            0
        };
        let canvas_w = ui.term_width.saturating_sub(left_w + right_w).max(24);
        match ui.page_width {
            PageWidthMode::Centered if canvas_w > 92 => 86,
            _ => canvas_w.saturating_sub(2),
        }
    }

    pub(super) fn cache_inline_images(&mut self, detail: &NoteDetail, ui: &UiState) {
        self.cache_inline_images_list(&detail.images, ui);
    }

    pub(crate) fn cache_inline_images_list(&mut self, images: &[NoteImageRef], ui: &UiState) {
        if !self.cfg.inline_images {
            return;
        }
        let bg_rgb = color_to_rgb(ui.theme.bg_canvas, (19, 19, 24));
        let width = Self::inline_image_content_width(ui);
        let thumb_cols = width.saturating_sub(4).clamp(24, 72);
        let thumb_rows = 16u16;
        let fit = FitBox::fit_to_box(thumb_cols, thumb_rows);

        for img in images {
            let key = inline_preview_cache_key(&img.abs_path, bg_rgb, self.graphics_caps.cell_px);
            if self.preview_cache.contains_key(&key) {
                continue;
            }
            let prefix = format!("inline:{}:", img.abs_path.to_string_lossy());
            self.preview_cache.retain(|k, _| !k.starts_with(&prefix));
            if let Ok(bytes) = fs::read(&img.abs_path) {
                if !matches!(
                    sniff_content_kind(Some(&img.mime_type), Some(&img.display_name), Some(&bytes)),
                    ContentKind::RasterImage | ContentKind::Svg
                ) {
                    continue;
                }
                if let Ok(rendered) = decode_and_render_halfblocks_with_cell_px(
                    &bytes,
                    fit,
                    bg_rgb,
                    self.graphics_caps.cell_px,
                ) {
                    self.preview_cache.insert(key, rendered);
                    self.bump_data_gen();
                }
            }
        }
    }

    /// Ensures the active `ImagePreview` modal target is decoded and cached.
    ///
    /// If the attachment bytes sniff as `ContentKind::Html`, returns an `HtmlPreviewOverlay`
    /// so the caller automatically routes to `Overlay::HtmlPreview` instead of failing image decode.
    pub fn ensure_modal_image_cached(
        &mut self,
        ov: &mut ImagePreviewOverlay,
        term_w: u16,
        term_h: u16,
        bg_rgb: (u8, u8, u8),
    ) -> Option<HtmlPreviewOverlay> {
        let target = ov.current()?.clone();
        let (view_cols, view_rows) = ImagePreviewOverlay::viewport_dimensions(term_w, term_h);
        let key = ImagePreviewOverlay::cache_key(
            &target,
            view_cols,
            view_rows,
            ov.zoom_pct,
            self.graphics_caps.cell_px,
            self.graphics_caps.protocol,
        );
        if self.preview_cache.contains_key(&key) {
            return None;
        }
        match fs::read(&target.abs_path) {
            Ok(bytes) => {
                if sniff_content_kind(
                    Some(&target.mime_type),
                    Some(&target.display_name),
                    Some(&bytes),
                ) == ContentKind::Html
                {
                    let html = String::from_utf8_lossy(&bytes).into_owned();
                    let src = target.abs_path.display().to_string();
                    return Some(
                        HtmlPreviewOverlay::new(target.display_name.clone(), src, html)
                            .with_source(HtmlPreviewSource::File(target.abs_path.clone())),
                    );
                }
                let fit = FitBox::modal(view_cols, view_rows, ov.zoom_pct);
                match decode_and_render_for_protocol(&bytes, fit, bg_rgb, self.graphics_caps) {
                    Ok(rendered) => {
                        let prefix = format!("modal:{}:", target.abs_path.to_string_lossy());
                        self.preview_cache.retain(|k, _| !k.starts_with(&prefix));
                        self.preview_cache.insert(key, rendered);
                        self.modal_previews_cached = true;
                        ov.error = None;
                    }
                    Err(e) => ov.error = Some(format!("Failed to render image: {e}")),
                }
            }
            Err(e) => ov.error = Some(format!("Failed to read image file: {e}")),
        }
        None
    }

    /// Prepares the active overlay prior to drawing (including HTML-vs-Image auto-routing).
    pub fn prepare_active_overlay(&mut self, ui: &mut UiState, term_w: u16, term_h: u16) {
        let bg_rgb = color_to_rgb(ui.theme.bg_elevated, (19, 19, 24));
        let reroute = if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
            self.ensure_modal_image_cached(ov, term_w, term_h, bg_rgb)
        } else {
            // The image preview has closed: its full-size decodes are not needed any more.
            if std::mem::take(&mut self.modal_previews_cached) {
                self.preview_cache.retain(|k, _| !k.starts_with("modal:"));
            }
            None
        };
        if let Some(html_ov) = reroute {
            let name = html_ov.title.clone();
            ui.open_overlay(Overlay::HtmlPreview(html_ov));
            ui.toasts.info(format!(
                "Detected HTML in '{name}' — routed to interactive HTML preview"
            ));
        }
    }

    /// Lazily serves an HTML document via `NativeHtmlServer` and optionally opens it in the default browser.
    pub async fn serve_html_and_open(
        &mut self,
        title: &str,
        html: &str,
        ui: &mut UiState,
        open_browser: bool,
    ) -> anyhow::Result<String> {
        let url = self.html_server.serve_html(title, html).await?;
        self.last_served_html_url = Some(url.clone());
        if let Some(Overlay::HtmlPreview(ref mut ov)) = ui.overlay {
            ov.session.last_status = Some(format!("Served at {url}"));
        }
        if open_browser {
            match open::that(&url) {
                Ok(()) => ui.toasts.success(format!("Opened in browser: {url}")),
                Err(e) => ui
                    .toasts
                    .warning(format!("Served at {url} (browser failed: {e})")),
            }
        } else {
            ui.toasts.success(format!("Served HTML at {url}"));
        }
        Ok(url)
    }

    /// Opens a vault `.html`/`.htm`/`.xhtml` file in `Overlay::HtmlPreview`.
    pub fn open_html_file(&mut self, ui: &mut UiState, rel_or_target: &str) -> bool {
        let resolved = safe_vault_path(&self.active_vault.path, rel_or_target)
            .ok()
            .filter(|p| p.is_file())
            .or_else(|| {
                let note_rel = self
                    .active_note
                    .as_ref()
                    .map(|d| d.summary.rel_path.as_str())
                    .unwrap_or("");
                resolve_attachment_path(&self.active_vault.path, note_rel, rel_or_target)
            });

        let Some(abs_path) = resolved else {
            ui.toasts
                .warning(format!("HTML file not found: {rel_or_target}"));
            return false;
        };

        match fs::read(&abs_path) {
            Ok(bytes) => {
                let html = String::from_utf8_lossy(&bytes).into_owned();
                let title = abs_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel_or_target)
                    .to_string();
                let source = abs_path.display().to_string();
                ui.open_overlay(Overlay::HtmlPreview(
                    HtmlPreviewOverlay::new(title, source, html)
                        .with_source(HtmlPreviewSource::File(abs_path)),
                ));
                true
            }
            Err(e) => {
                ui.toasts.error(format!("Failed to read HTML file: {e}"));
                false
            }
        }
    }

    /// Opens `Overlay::HtmlPreview` for the selected HTML block, active note HTML, or vault `.html` file.
    pub fn open_html_preview(&mut self, ui: &mut UiState, preferred_block: Option<usize>) {
        // 1. If sidebar is focused on a vault HTML file and no specific block was requested, open it.
        if preferred_block.is_none() && ui.focus == Focus::Sidebar {
            let entries = build_sidebar_entries(self, ui);
            if let Some(SidebarEntry::HtmlFile { rel_path, .. }) = entries.get(ui.sidebar_selected)
            {
                let rp = rel_path.clone();
                self.open_html_file(ui, &rp);
                return;
            }
        }

        // 2. Check active note for HTML code blocks, embedded raw HTML, or linked `.html` files.
        if let Some(detail) = self.active_note.as_ref() {
            let candidates =
                extract_note_html_candidates(detail, Some(self.active_vault.path.as_path()));
            if !candidates.is_empty() {
                let target_idx = preferred_block.unwrap_or(ui.canvas_selected_block);
                let chosen = candidates
                    .iter()
                    .find(|c| c.block_idx == Some(target_idx))
                    .unwrap_or(&candidates[0]);
                let preview_source = if let Some(abs) = chosen.file_path.clone() {
                    HtmlPreviewSource::File(abs)
                } else if let Some(b_idx) = chosen.block_idx {
                    HtmlPreviewSource::NoteBlock {
                        note_rel_path: detail.summary.rel_path.clone(),
                        block_idx: b_idx,
                    }
                } else {
                    HtmlPreviewSource::Inline
                };
                ui.open_overlay(Overlay::HtmlPreview(
                    HtmlPreviewOverlay::new(
                        chosen.title.clone(),
                        chosen.source_label.clone(),
                        chosen.html.clone(),
                    )
                    .with_source(preview_source),
                ));
                return;
            }
        }

        ui.toasts.info("No HTML content in active note");
    }

    pub(crate) fn handle_terminal_resize(&mut self, ui: &mut UiState, w: u16, h: u16) {
        ui.term_width = w;
        ui.term_height = h;
        let reroute = if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
            let bg_rgb = color_to_rgb(ui.theme.bg_elevated, (19, 19, 24));
            self.ensure_modal_image_cached(ov, w, h, bg_rgb)
        } else {
            None
        };
        if let Some(html_ov) = reroute {
            let name = html_ov.title.clone();
            ui.open_overlay(Overlay::HtmlPreview(html_ov));
            ui.toasts.info(format!(
                "Detected HTML in '{name}' — routed to interactive HTML preview"
            ));
        }
        if self.cfg.inline_images {
            if let Some(images) = self.active_note.as_ref().map(|d| d.images.clone()) {
                self.cache_inline_images_list(&images, ui);
            }
        }
    }

    pub(crate) fn collect_desired_pixels(
        &mut self,
        ui: &mut UiState,
    ) -> (Vec<ActivePixelGraphic>, Vec<DeferredPixelSource>) {
        let mut desired = Vec::new();
        let mut sources = Vec::new();
        for pending in std::mem::take(&mut ui.pending_pixel_graphics) {
            if !pixel_graphics_allowed_for_overlays(ui.overlay.as_ref(), &pending.cache_key) {
                continue;
            }
            let Some(clipped) =
                clamp_pixel_rect_above_status(pending.rect, ui.term_width, ui.term_height)
            else {
                continue;
            };
            if let Some(direct) = pending.payload {
                if !direct.is_empty() {
                    desired.push(ActivePixelGraphic::new(
                        pending.cache_key,
                        clipped,
                        pending.protocol,
                        direct.len(),
                    ));
                    sources.push(DeferredPixelSource::Direct(direct));
                }
                continue;
            }
            if clipped.width < 4 || clipped.height < 2 {
                continue;
            }
            let parsed = parse_pixel_key(&pending.cache_key);
            let Some(rendered) = self.preview_cache.get(parsed.base_key) else {
                continue;
            };
            if let Some((cols, rows, payload_len, src)) =
                plan_cached_pixel(rendered, parsed.base_key, parsed.crop, clipped)
            {
                desired.push(ActivePixelGraphic::new(
                    pending.cache_key,
                    Rect::new(clipped.x, clipped.y, cols, rows),
                    pending.protocol,
                    payload_len,
                ));
                sources.push(src);
            }
        }
        if let Some((graphic, payload)) = self.active_note.as_ref().and_then(|d| {
            prepare_masthead_pixel(
                ui,
                &d.summary.title,
                self.cfg.typography,
                self.graphics_caps,
                &mut self.typo_cache,
            )
        }) {
            desired.push(graphic);
            sources.push(DeferredPixelSource::Direct(payload));
        }
        (desired, sources)
    }

    pub(crate) fn resolve_pixel_source<'a>(
        &'a self,
        source: &'a DeferredPixelSource,
    ) -> Option<Cow<'a, str>> {
        match source {
            DeferredPixelSource::Direct(p) => Some(Cow::Borrowed(p)),
            DeferredPixelSource::CacheFull(base) => self
                .preview_cache
                .get(base)?
                .pixel_payload
                .as_deref()
                .map(Cow::Borrowed),
            DeferredPixelSource::CacheCrop {
                base_key,
                sx,
                sy,
                vw,
                vh,
            } => self
                .preview_cache
                .get(base_key)?
                .viewport_pixel_payload_cow(*sx, *sy, *vw, *vh)
                .map(|(p, _, _)| p),
        }
    }
}

pub(crate) enum DeferredPixelSource {
    Direct(Arc<str>),
    CacheFull(String),
    CacheCrop {
        base_key: String,
        sx: u16,
        sy: u16,
        vw: u16,
        vh: u16,
    },
}

pub(crate) fn pixel_graphics_allowed_for_overlays(
    overlay: Option<&Overlay>,
    cache_key: &str,
) -> bool {
    match overlay {
        Some(Overlay::ImagePreview(_)) => {
            !cache_key.starts_with("inline:")
                && !cache_key.starts_with("html:")
                && !cache_key.starts_with("typo:")
        }
        Some(Overlay::HtmlPreview(_)) => cache_key.starts_with("html:"),
        None => cache_key.starts_with("inline:") || cache_key.starts_with("typo:"),
        Some(_) => false,
    }
}

fn plan_cached_pixel(
    rendered: &RenderedTerminalImage,
    base_key: &str,
    crop: Option<(u16, u16, u16, u16)>,
    clipped: Rect,
) -> Option<(u16, u16, usize, DeferredPixelSource)> {
    let (sx, sy, vw, vh) = match crop {
        Some((sx, sy, vw, vh)) => (sx, sy, vw.min(clipped.width), vh.min(clipped.height)),
        None => (0, 0, clipped.width, clipped.height),
    };
    let full = || {
        rendered.pixel_payload.as_deref().map(|p| {
            (
                rendered.cols,
                rendered.rows,
                p.len(),
                DeferredPixelSource::CacheFull(base_key.to_string()),
            )
        })
    };
    if sx == 0 && sy == 0 && rendered.cols <= vw && rendered.rows <= vh {
        return full();
    }
    rendered
        .viewport_pixel_dims(sx, sy, vw, vh)
        .map(|(dw, dh)| {
            (
                dw,
                dh,
                0,
                DeferredPixelSource::CacheCrop {
                    base_key: base_key.to_string(),
                    sx,
                    sy,
                    vw,
                    vh,
                },
            )
        })
        .or_else(|| {
            (rendered.cols <= vw && rendered.rows <= vh)
                .then(full)
                .flatten()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        models::{NoteDetail, NoteImageRef, NoteSummary, ParsedNote},
        ui::overlays::{html_preview::HtmlPreviewOverlay, image_preview::ImagePreviewOverlay},
    };

    #[test]
    fn overlay_z_order_pixel_guard() {
        let detail = NoteDetail {
            summary: NoteSummary {
                rel_path: "Note.md".into(),
                title: "Note".into(),
                ..Default::default()
            },
            raw_markdown: String::new(),
            parsed: ParsedNote::default(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
            images: vec![NoteImageRef {
                raw_target: "p.png".into(),
                display_name: "p.png".into(),
                mime_type: "image/png".into(),
                abs_path: "p.png".into(),
                line_no: 1,
            }],
        };
        let img_ov =
            Overlay::ImagePreview(ImagePreviewOverlay::from_note(&detail, Some(0)).unwrap());
        let html_ov =
            Overlay::HtmlPreview(HtmlPreviewOverlay::new("Doc", "d.html", "<p>hi</p>".into()));
        assert!(pixel_graphics_allowed_for_overlays(
            Some(&img_ov),
            "modal:p.png:80:100:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&img_ov),
            "inline:p.png"
        ));
        assert!(pixel_graphics_allowed_for_overlays(
            Some(&html_ov),
            "html:1:80x6:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&Overlay::Help { scroll: 0 }),
            "modal:p.png"
        ));
        // The desktop-font masthead shows only on the bare reader.
        assert!(pixel_graphics_allowed_for_overlays(None, "typo:t:Kitty"));
        for overlay in [&img_ov, &html_ov, &Overlay::Help { scroll: 0 }] {
            assert!(!pixel_graphics_allowed_for_overlays(
                Some(overlay),
                "typo:t:Kitty"
            ));
        }
    }
}
