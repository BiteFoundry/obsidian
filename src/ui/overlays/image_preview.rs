//! Full-screen HD inline terminal image preview modal (`v` / `Alt+V` or clicking `[IMG ...]`),
//! backed by [`bitefoundry_tui_preview::ImagePreviewState`].

use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

use bitefoundry_tui_preview::{
    draw_image_preview_modal, ImagePreviewOutcome, ImagePreviewState, ImageRenderContext,
    PixelLayerPlacement,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::{
    img_preview::{FitBox, TerminalImageProtocol},
    models::NoteDetail,
    ui::{
        action::Action,
        app::{AppState, PendingPixelGraphic, UiState},
        hitmap::{ButtonId, HitMap, HitTarget, ScrollId},
        overlays::OverlayOutcome,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewTarget {
    pub note_path: String,
    pub image_index: usize,
    pub abs_path: PathBuf,
    pub display_name: String,
    pub mime_type: String,
}

#[derive(Debug, Clone)]
pub struct ImagePreviewOverlay {
    pub items: Vec<PreviewTarget>,
    pub state: ImagePreviewState,
}

impl Deref for ImagePreviewOverlay {
    type Target = ImagePreviewState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for ImagePreviewOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl ImagePreviewOverlay {
    pub fn from_note(detail: &NoteDetail, preferred_idx: Option<usize>) -> Option<Self> {
        if detail.images.is_empty() {
            return None;
        }
        let items: Vec<PreviewTarget> = detail
            .images
            .iter()
            .enumerate()
            .map(|(idx, img)| PreviewTarget {
                note_path: detail.summary.rel_path.clone(),
                image_index: idx,
                abs_path: img.abs_path.clone(),
                display_name: img.display_name.clone(),
                mime_type: img.mime_type.clone(),
            })
            .collect();
        let start = preferred_idx.unwrap_or(0).min(items.len() - 1);
        let title = items[start].display_name.clone();
        let state = ImagePreviewState::new(title, start, items.len())
            .with_open_hint(false)
            .with_save_hint(false);
        Some(Self { items, state })
    }

    pub fn current(&self) -> Option<&PreviewTarget> {
        self.items.get(self.state.index)
    }

    fn sync_current_title(&mut self) {
        if let Some(cur) = self.items.get(self.state.index) {
            self.state.title = cur.display_name.clone();
        }
    }

    pub fn cache_key(
        target: &PreviewTarget,
        view_cols: u16,
        view_rows: u16,
        zoom_pct: u16,
        cell_px: (u16, u16),
        proto: TerminalImageProtocol,
    ) -> String {
        let (mtime_ns, size_bytes) = crate::vault::fs::file_mtime_ns_and_size(&target.abs_path);
        format!(
            "modal:{}:{}:{}:{}x{}:{}%:{}x{}:{:?}",
            target.abs_path.to_string_lossy(),
            mtime_ns,
            size_bytes,
            view_cols,
            view_rows,
            zoom_pct,
            cell_px.0,
            cell_px.1,
            proto
        )
    }

    pub fn modal_rect(area: Rect) -> Rect {
        ImagePreviewState::modal_rect(area)
    }

    pub fn viewport_dimensions(term_width: u16, term_height: u16) -> (u16, u16) {
        ImagePreviewState::viewport_dimensions(Rect::new(0, 0, term_width, term_height))
    }

    pub fn fit_box(&self, term_width: u16, term_height: u16) -> FitBox {
        let (view_cols, view_rows) = Self::viewport_dimensions(term_width, term_height);
        FitBox::modal(view_cols, view_rows, self.state.zoom_pct)
    }

    pub fn prev_image(&mut self) {
        if self.state.prev_image() {
            self.sync_current_title();
        }
    }

    pub fn next_image(&mut self) {
        if self.state.next_image() {
            self.sync_current_title();
        }
    }

    pub fn zoom_in(&mut self) {
        let _ = self.state.zoom_in();
    }

    pub fn zoom_out(&mut self) {
        let _ = self.state.zoom_out();
    }

    pub fn reset_zoom(&mut self) {
        self.state.reset_fit();
    }

    /// Toggles between Fit (`100%`) and Zoomed (`150%`).
    pub fn toggle_zoom_fit(&mut self) {
        if self.state.zoom_pct == 100 {
            let _ = self.state.set_zoom_pct(150);
        } else {
            self.state.reset_fit();
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::CloseOverlay | Action::OpenImagePreview => return OverlayOutcome::Close,
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            Action::MouseScrollUp { .. } => {
                self.state.pan_y = self.state.pan_y.saturating_sub(3);
                return OverlayOutcome::Handled;
            }
            Action::MouseScrollDown { .. } => {
                self.state.pan_y = self.state.pan_y.saturating_add(3);
                return OverlayOutcome::Handled;
            }
            Action::MouseCtrlScrollUp { .. } => {
                self.zoom_in();
                return OverlayOutcome::Handled;
            }
            Action::MouseCtrlScrollDown { .. } => {
                self.zoom_out();
                return OverlayOutcome::Handled;
            }
            Action::ToggleShowLinkUrls => {
                self.state.pan_x = self.state.pan_x.saturating_sub(4);
                return OverlayOutcome::Handled;
            }
            Action::OpenNewNoteModal | Action::Input('n') => {
                self.next_image();
                return OverlayOutcome::Handled;
            }
            Action::ToggleSidebar | Action::Input('p') => {
                self.prev_image();
                return OverlayOutcome::Handled;
            }
            Action::Input('f') | Action::Input('F') => {
                self.toggle_zoom_fit();
                return OverlayOutcome::Handled;
            }
            Action::Input('P') | Action::CycleImageProtocol => {
                return OverlayOutcome::Dispatch(Action::CycleImageProtocol);
            }
            _ => {}
        }

        let key = match action {
            Action::MoveUp => KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            Action::MoveDown => KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            Action::PageUp => KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            Action::PageDown => KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            Action::CursorHome | Action::JumpTop => {
                KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)
            }
            Action::CursorEnd | Action::JumpBottom => {
                KeyEvent::new(KeyCode::End, KeyModifiers::NONE)
            }
            Action::CursorRight => KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            Action::CursorLeft => KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
            _ => return OverlayOutcome::Handled,
        };
        match self.state.handle_key(key) {
            ImagePreviewOutcome::Close => OverlayOutcome::Close,
            ImagePreviewOutcome::PrevImage | ImagePreviewOutcome::NextImage => {
                self.sync_current_title();
                OverlayOutcome::Handled
            }
            ImagePreviewOutcome::ProtocolChanged => {
                OverlayOutcome::Dispatch(Action::CycleImageProtocol)
            }
            ImagePreviewOutcome::Continue
            | ImagePreviewOutcome::ZoomChanged
            | ImagePreviewOutcome::OpenExternal
            | ImagePreviewOutcome::SaveAs => OverlayOutcome::Handled,
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        let proto = app.graphics_caps.protocol;
        self.state.protocol = proto;
        let term_w = ui.term_width.max(area.width);
        let term_h = ui.term_height.max(area.height);
        let (view_cols, view_rows) = Self::viewport_dimensions(term_w, term_h);
        let cache_key = self
            .current()
            .map(|target| {
                Self::cache_key(
                    target,
                    view_cols,
                    view_rows,
                    self.state.zoom_pct,
                    app.graphics_caps.cell_px,
                    proto,
                )
            })
            .unwrap_or_default();
        let rendered = app.preview_cache.get(&cache_key);
        let hovered = ui.hover.pos.map(|p| (p.x, p.y));
        let ctx = ImageRenderContext::new(&ui.theme.styles, &cache_key, rendered)
            .with_graphics_caps(app.graphics_caps)
            .with_hovered_pos(hovered);
        let mut placements: Vec<PixelLayerPlacement> = Vec::new();
        let layout = draw_image_preview_modal(frame, area, &mut self.state, &ctx, &mut placements);

        if !layout.is_empty() {
            hitmap.add(layout.modal, HitTarget::OverlayBody);
            for (rect, btn) in [
                (layout.close_button, ButtonId::ConfirmCancel),
                (layout.prev_button, ButtonId::ImagePrev),
                (layout.next_button, ButtonId::ImageNext),
                (layout.zoom_out_button, ButtonId::ImageZoomOut),
                (layout.zoom_in_button, ButtonId::ImageZoomIn),
                (layout.fit_button, ButtonId::ImageFit),
                (layout.protocol_button, ButtonId::ImageProtocol),
            ] {
                if !rect.is_empty() {
                    hitmap.add(rect, HitTarget::Button(btn));
                }
            }
            if let Some(geom) = layout.v_scrollbar_geom {
                if !layout.v_scrollbar.is_empty() {
                    hitmap.add(
                        layout.v_scrollbar,
                        HitTarget::Scrollbar {
                            id: ScrollId::ImagePreview,
                            geom,
                        },
                    );
                }
            }
        }

        for p in placements {
            ui.pending_pixel_graphics.push(PendingPixelGraphic {
                cache_key: p.cache_key,
                rect: p.rect,
                protocol: p.protocol,
                payload: p.payload,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
    use ratatui::{backend::TestBackend, Terminal};
    use tokio::sync::{mpsc, watch};

    use super::*;
    use crate::{
        config::AppConfig,
        img_preview::{decode_and_render_for_protocol, TerminalGraphicsCaps},
        models::{NoteDetail, NoteImageRef, NoteSummary, ParsedNote},
        storage::Storage,
        sync::{FocusTarget, SyncCommand, SyncController},
        vault::vault_from_dir,
    };

    fn make_tall_png(w: u32, h: u32) -> Vec<u8> {
        let img: RgbaImage = ImageBuffer::from_fn(w, h, |x, y| {
            Rgba([
                ((x * 255) / w.max(1)) as u8,
                ((y * 255) / h.max(1)) as u8,
                160,
                255,
            ])
        });
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn test_image_preview_tall_scroll_clamps_scrollbar_and_close_pill() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = vault_from_dir(tmp.path(), Some("TestVault"));
        let cfg = AppConfig::default();
        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);

        let png = make_tall_png(400, 2000);
        let img_path = tmp.path().join("tall.png");
        let second_path = tmp.path().join("second.png");
        std::fs::write(&img_path, &png).unwrap();
        std::fs::write(&second_path, &png).unwrap();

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
            images: vec![
                NoteImageRef {
                    raw_target: "tall.png".into(),
                    display_name: "tall.png".into(),
                    mime_type: "image/png".into(),
                    abs_path: img_path,
                    line_no: 1,
                },
                NoteImageRef {
                    raw_target: "second.png".into(),
                    display_name: "second.png".into(),
                    mime_type: "image/png".into(),
                    abs_path: second_path,
                    line_no: 2,
                },
            ],
        };

        let area = Rect::new(0, 0, 100, 30);
        for proto in [
            TerminalImageProtocol::Halfblock,
            TerminalImageProtocol::Sixel,
        ] {
            let mut app = AppState::new(
                cfg.clone(),
                vault.clone(),
                Storage::open_in_memory().unwrap(),
                sync_ctrl.clone(),
            );
            app.graphics_caps = TerminalGraphicsCaps {
                protocol: proto,
                cell_px: (8, 16),
                cell_px_exact: true,
            };
            let mut ui = UiState::from_config(&cfg);
            ui.term_width = 100;
            ui.term_height = 30;

            let mut overlay = ImagePreviewOverlay::from_note(&detail, Some(0)).unwrap();
            let (view_cols, view_rows) =
                ImagePreviewOverlay::viewport_dimensions(ui.term_width, ui.term_height);
            let fit = overlay.fit_box(ui.term_width, ui.term_height);
            let rendered =
                decode_and_render_for_protocol(&png, fit, (19, 19, 24), app.graphics_caps).unwrap();
            let base_key = ImagePreviewOverlay::cache_key(
                overlay.current().unwrap(),
                view_cols,
                view_rows,
                overlay.zoom_pct,
                app.graphics_caps.cell_px,
                proto,
            );
            app.preview_cache.insert(base_key.clone(), rendered);

            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            let mut hitmap = HitMap::new();
            terminal
                .draw(|frame| {
                    ui.pending_pixel_graphics.clear();
                    hitmap.clear();
                    overlay.draw(frame, area, &app, &mut ui, &mut hitmap);
                })
                .unwrap();

            assert!(hitmap
                .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
                .is_some());
            assert!(overlay.last_layout.max_pan_y > 0);
            let expected_max = overlay.last_layout.max_pan_y;

            if proto == TerminalImageProtocol::Sixel {
                let pg0 = ui
                    .pending_pixel_graphics
                    .first()
                    .expect("expected pending pixel graphic");
                assert!(pg0.cache_key.starts_with(&format!("{base_key}#crop:0,0,")));
            }

            overlay.handle(&Action::Input('G'));
            terminal
                .draw(|frame| {
                    ui.pending_pixel_graphics.clear();
                    hitmap.clear();
                    overlay.draw(frame, area, &app, &mut ui, &mut hitmap);
                })
                .unwrap();
            assert_eq!(overlay.pan_y, expected_max);

            overlay.handle(&Action::MouseScrollUp { col: 50, row: 15 });
            assert_eq!(overlay.pan_y, expected_max.saturating_sub(3));
            overlay.handle(&Action::CursorRight);
            assert_eq!(overlay.index, 1);
            assert_eq!(overlay.pan_y, 0);
        }
    }
}
