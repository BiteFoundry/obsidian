//! Lifecycle (quit/refresh), vault switching, settings, and pointer drag/scroll actions.

use crate::{
    config::AppConfig,
    img_preview::detect_graphics_caps,
    models::GraphData,
    ui::{
        action::Action,
        overlays::{confirm::ConfirmOverlay, Overlay},
        sidebar::build_sidebar_entries,
        theme::Theme,
    },
};

use super::{AppState, Focus, UiState};

impl AppState {
    pub(super) fn dispatch_system_action(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::Quit | Action::QuitConfirm => {
                if let Some(note_path) = ui
                    .inline_editor
                    .as_ref()
                    .filter(|e| e.dirty)
                    .map(|e| e.note_path.clone())
                {
                    if matches!(action, Action::QuitConfirm) {
                        ui.open_overlay(Overlay::Confirm(ConfirmOverlay::new(
                            "Unsaved Edits",
                            format!("'{note_path}' has unsaved inline edits. Discard and quit?"),
                            "Discard & Quit",
                            Action::ForceQuitDiscard,
                        )));
                        return;
                    }
                    if !self.flush_inline_save(ui) {
                        // Never recreate a deleted note, overwrite external edits, or drop a conflict draft on exit.
                        if !matches!(ui.overlay, Some(Overlay::Confirm(_))) {
                            ui.open_overlay(Overlay::Confirm(ConfirmOverlay::new(
                                "Unsaved Conflict Draft",
                                format!(
                                    "'{}' changed or was deleted on disk. Discard local draft and quit?",
                                    note_path
                                ),
                                "Discard & Quit",
                                Action::ForceQuitDiscard,
                            )));
                        }
                        return;
                    }
                }
                ui.should_quit = true;
            }
            Action::ForceQuitDiscard => {
                // Explicitly confirmed discard of an unsaved conflict draft: exit without touching disk.
                ui.should_quit = true;
            }
            Action::RefreshAll => {
                self.preview_cache.clear();
                self.bump_data_gen();
                if self.sync_ctrl.try_reindex_now() {
                    ui.toasts.info("Reindexing vault...");
                } else if let Ok(stats) = self.storage.reindex_vault(&self.active_vault) {
                    let msg = format!(
                        "Indexed {} notes ({} updated, {}ms)",
                        stats.total_notes, stats.updated, stats.elapsed_ms
                    );
                    self.last_index_stats = Some(stats);
                    self.reload_from_storage(ui);
                    ui.toasts.success(msg);
                }
            }

            Action::SwitchVault(vault_id) => {
                if let Some(next) = self.vaults.iter().find(|v| v.id == vault_id).cloned() {
                    if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                        return;
                    }
                    self.active_vault = next.clone();
                    self.cfg.active_vault = next.name.clone();
                    let mut warnings: Vec<_> = self.save_config_warning().into_iter().collect();
                    self.set_active_note(None);
                    self.graph = GraphData::default();
                    self.history.clear();
                    self.preview_cache.clear();
                    ui.active_tag_filter = None;
                    ui.collapsed_folders.clear();
                    ui.item_drag.cancel();
                    ui.sidebar_selected = 0;
                    ui.sidebar_scroll = 0;
                    ui.sidebar_follow_selected = true;
                    ui.canvas_selected_block = 0;
                    ui.canvas_scroll = 0;
                    ui.canvas_follow_selected = true;
                    ui.inspector_selected = 0;
                    ui.graph_selected = 0;
                    if !self.sync_ctrl.try_switch_vault(next.clone()) {
                        if let Err(e) = self.storage.sync_vault(&next) {
                            warnings.push(format!("sync failed: {e}"));
                        }
                    }
                    self.reload_from_storage(ui);
                    let msg = format!("Switched vault → {}", next.display_name());
                    if warnings.is_empty() {
                        ui.toasts.success(msg);
                    } else {
                        ui.toasts
                            .warning(format!("{msg} ({})", warnings.join(", ")));
                    }
                }
            }

            Action::SetTheme(preset) => {
                self.cfg.theme = preset;
                self.cfg.theme_name = None;
                ui.session_theme_override = None;
                ui.theme = Theme::detect(preset);
                self.preview_cache.clear();
                self.bump_data_gen();
                if let Some(images) = self.active_note.as_ref().map(|d| d.images.clone()) {
                    self.cache_inline_images_list(&images, ui);
                }
                self.save_config(ui);
            }
            Action::PreviewTheme(tokens) => {
                ui.theme = Theme::from_tokens(&tokens);
            }
            Action::CommitTheme { id, label, tokens } => {
                ui.theme_before_picker = None;
                ui.session_theme_override = None;
                ui.theme = Theme::from_tokens(&tokens);
                self.cfg.theme_name = Some(id);
                self.preview_cache.clear();
                self.bump_data_gen();
                if let Some(images) = self.active_note.as_ref().map(|d| d.images.clone()) {
                    self.cache_inline_images_list(&images, ui);
                }
                match self.save_config_warning() {
                    Some(w) => ui.toasts.warning(format!("Theme: {label} ({w})")),
                    None => ui.toasts.success(format!("Theme: {label}")),
                }
            }
            Action::RevertThemePreview(fallback_tokens) => {
                if let Some(orig) = ui.theme_before_picker.take() {
                    ui.theme = orig;
                } else if let Some(tokens) = fallback_tokens {
                    ui.theme = Theme::from_tokens(&tokens);
                }
            }
            Action::SetPageWidth(w) => {
                self.cfg.page_width = w;
                ui.page_width = w;
                self.save_config(ui);
            }
            Action::SetImageProtocol(_) | Action::CycleImageProtocol => {
                let p = match action {
                    Action::SetImageProtocol(p) => p,
                    _ => self.cfg.image_protocol.next(),
                };
                self.cfg.image_protocol = p;
                let prev_cell_px = self.graphics_caps.cell_px;
                let prev_cell_px_exact = self.graphics_caps.cell_px_exact;
                let mut caps = detect_graphics_caps(p);
                if prev_cell_px_exact || !caps.cell_px_exact {
                    caps.cell_px = prev_cell_px;
                    caps.cell_px_exact = prev_cell_px_exact;
                }
                self.graphics_caps = caps;
                self.preview_cache.clear();
                if let Some(images) = self.active_note.as_ref().map(|d| d.images.clone()) {
                    self.cache_inline_images_list(&images, ui);
                }
                if let Some(w) = self.save_config_warning() {
                    ui.toasts.warning(w);
                } else if matches!(action, Action::CycleImageProtocol) {
                    ui.toasts.info(format!(
                        "Image protocol: {}",
                        self.graphics_caps.protocol.label()
                    ));
                }
            }
            Action::CycleTypography => {
                let next = self.cfg.typography.cycle();
                self.cfg.typography = next;
                // Store only this setting in the file as written, leaving env overrides out.
                let saved = AppConfig::load_persisted().and_then(|mut stored| {
                    stored.typography = next;
                    stored.save()
                });
                match saved {
                    Ok(()) => ui
                        .toasts
                        .info(format!("Desktop masthead typography: {}", next.label())),
                    Err(e) => ui.toasts.warning(format!(
                        "Desktop masthead typography: {} (not saved: {e})",
                        next.label()
                    )),
                }
            }
            Action::ToggleInlineImages => {
                self.cfg.inline_images = !self.cfg.inline_images;
                if self.cfg.inline_images {
                    if let Some(images) = self.active_note.as_ref().map(|d| d.images.clone()) {
                        self.cache_inline_images_list(&images, ui);
                    }
                }
                self.save_config(ui);
            }
            Action::ToggleMouseCapture => {
                let enabled = ui.hover.toggle_capture();
                ui.drag_selection.clear();
                ui.item_drag.cancel();
                ui.divider_drag.cancel();
                ui.scrollbar_drag.cancel();
                ui.theme_picker_hover = None;
                ui.pending_mouse_capture_sync = Some(enabled);
                if enabled {
                    ui.toasts.info("Mouse capture ON (Alt+M to toggle)");
                } else {
                    ui.toasts
                        .info("Mouse capture OFF — native terminal select enabled (Alt+M)");
                }
            }

            Action::MouseClick { col, row } => self.handle_mouse_click(col, row, false, ui),
            Action::MouseAltClick { col, row } => self.handle_mouse_click(col, row, true, ui),
            Action::MouseDrag { col, row } => self.handle_mouse_drag(col, row, ui),
            Action::MouseUp { col, row } => self.handle_mouse_up(col, row, ui),
            Action::CancelDragDrop => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
            }
            Action::MouseMove { col, row } => self.handle_mouse_move(col, row, ui),
            Action::MouseScrollUp { col, row } | Action::MouseCtrlScrollUp { col, row } => {
                if self.is_over_graph_view(col, row, ui) {
                    ui.graph_sim
                        .zoom_at(col, row, crate::ui::graph_view::GRAPH_WHEEL_FACTOR);
                } else {
                    match self.scroll_pane_at(col, row, ui) {
                        Focus::Sidebar => {
                            ui.sidebar_follow_selected = false;
                            ui.sidebar_scroll = ui.sidebar_scroll.saturating_sub(3);
                        }
                        Focus::Inspector => {
                            ui.inspector_selected = ui.inspector_selected.saturating_sub(1);
                        }
                        Focus::Canvas | Focus::Overlay => {
                            ui.canvas_follow_selected = false;
                            ui.canvas_scroll = ui.canvas_scroll.saturating_sub(3);
                        }
                    }
                }
            }
            Action::MouseScrollDown { col, row } | Action::MouseCtrlScrollDown { col, row } => {
                if self.is_over_graph_view(col, row, ui) {
                    ui.graph_sim
                        .zoom_at(col, row, 1.0 / crate::ui::graph_view::GRAPH_WHEEL_FACTOR);
                } else {
                    match self.scroll_pane_at(col, row, ui) {
                        Focus::Sidebar => {
                            let len = build_sidebar_entries(self, ui).len();
                            ui.sidebar_follow_selected = false;
                            ui.sidebar_scroll = ui
                                .sidebar_scroll
                                .saturating_add(3)
                                .min(len.saturating_sub(1));
                        }
                        Focus::Inspector => {
                            if let Some(d) = &self.active_note {
                                let total = Self::inspector_item_count(d, ui);
                                if total > 0 {
                                    ui.inspector_selected =
                                        (ui.inspector_selected + 1).min(total - 1);
                                }
                            }
                        }
                        Focus::Canvas | Focus::Overlay => {
                            ui.canvas_follow_selected = false;
                            ui.canvas_scroll = ui.canvas_scroll.saturating_add(3);
                        }
                    }
                }
            }

            _ => {}
        }
    }
}
