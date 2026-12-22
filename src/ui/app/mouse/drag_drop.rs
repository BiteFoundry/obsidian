use bitefoundry_tui_mouse::{DropFeedback, DropPosition};
use ratatui::layout::Rect;

use crate::{
    models::SidebarTab,
    ui::{
        hitmap::HitTarget,
        sidebar::{build_sidebar_entries, SidebarEntry},
    },
    vault::fs::folder_from_rel_path,
};

use super::super::{AppState, Focus, SidebarDragPayload, SidebarDropTarget, UiState};

impl AppState {
    pub(super) fn resolve_sidebar_drop_feedback(
        &self,
        col: u16,
        row: u16,
        ui: &UiState,
    ) -> Option<DropFeedback<SidebarDropTarget>> {
        if ui.sidebar_tab != SidebarTab::Files {
            return None;
        }
        let payload = ui.item_drag.active_payload()?;
        match ui.last_hitmap.hit(row, col)? {
            HitTarget::SidebarRow(target_idx) => {
                let rect = ui
                    .last_hitmap
                    .region_of(HitTarget::SidebarRow(target_idx))?;
                let entries = build_sidebar_entries(self, ui);
                match entries.get(target_idx)? {
                    SidebarEntry::Folder { path, .. } => {
                        let target = DropPosition::Into(SidebarDropTarget::Folder(path.clone()));
                        if path != &payload.current_folder {
                            Some(DropFeedback::valid(target, rect, path.clone()))
                        } else {
                            Some(DropFeedback::invalid(target, rect, "Already in folder"))
                        }
                    }
                    SidebarEntry::Note { rel_path, .. } => {
                        if rel_path == &payload.rel_path {
                            return None;
                        }
                        let parent_folder = folder_from_rel_path(rel_path);
                        let (drop_target, label) = if parent_folder.is_empty() {
                            (SidebarDropTarget::VaultRoot, "Vault root".to_string())
                        } else {
                            (
                                SidebarDropTarget::Folder(parent_folder.clone()),
                                parent_folder.clone(),
                            )
                        };
                        let pos = DropPosition::Into(drop_target);
                        if parent_folder != payload.current_folder {
                            Some(DropFeedback::valid(pos, rect, label))
                        } else {
                            Some(DropFeedback::invalid(pos, rect, "Already in folder"))
                        }
                    }
                    _ => None,
                }
            }
            HitTarget::Pane(Focus::Sidebar) => {
                let pane_rect = ui.last_hitmap.region_of(HitTarget::Pane(Focus::Sidebar))?;
                if row < pane_rect.y.saturating_add(2) {
                    return None;
                }
                let drop_w = if ui.last_sidebar_inner.width > 0 {
                    ui.last_sidebar_inner.width
                } else {
                    pane_rect.width
                };
                let target_rect = Rect::new(pane_rect.x, row, drop_w, 1);
                let pos = DropPosition::Into(SidebarDropTarget::VaultRoot);
                if !payload.current_folder.is_empty() {
                    Some(DropFeedback::valid(pos, target_rect, "Vault root"))
                } else {
                    Some(DropFeedback::invalid(pos, target_rect, "Already in folder"))
                }
            }
            _ => None,
        }
    }

    pub(super) fn complete_sidebar_note_drop(
        &mut self,
        payload: SidebarDragPayload,
        target: SidebarDropTarget,
        ui: &mut UiState,
    ) {
        if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
            return;
        }
        let file_name = payload
            .rel_path
            .rsplit('/')
            .next()
            .unwrap_or(&payload.rel_path);
        let (dst, dest_label) = match target {
            SidebarDropTarget::Folder(ref folder) => {
                let trimmed = folder.trim_matches('/');
                if trimmed.is_empty() {
                    (file_name.to_string(), "Vault root".to_string())
                } else {
                    (format!("{trimmed}/{file_name}"), trimmed.to_string())
                }
            }
            SidebarDropTarget::VaultRoot => (file_name.to_string(), "Vault root".to_string()),
        };
        if dst == payload.rel_path {
            return;
        }

        let was_active = self
            .active_note
            .as_ref()
            .is_some_and(|d| d.summary.rel_path.eq_ignore_ascii_case(&payload.rel_path));

        match self
            .storage
            .move_note_with_links(&self.active_vault, &payload.rel_path, &dst)
        {
            Ok(moved) => {
                for entry in &mut self.history {
                    if entry.eq_ignore_ascii_case(&moved.from) {
                        *entry = moved.to.clone();
                    }
                }
                if was_active {
                    if let Ok(detail) = self.storage.load_note_detail(&self.active_vault, &moved.to)
                    {
                        self.set_active_note(Some(detail));
                    }
                }
                self.reload_from_storage_without_html_scan(ui);
                if let Some(new_idx) = build_sidebar_entries(self, ui).iter().position(
                    |e| matches!(e, SidebarEntry::Note { rel_path, .. } if rel_path == &moved.to),
                ) {
                    ui.sidebar_selected = new_idx;
                }
                if !moved.warnings.is_empty() {
                    return ui.toasts.warning(moved.warnings.join(" "));
                }
                ui.toasts.success(format!(
                    "Moved \"{}\" → {} (updated {} links)",
                    payload.title, dest_label, moved.updated_links_in_notes
                ));
            }
            Err(err) => {
                ui.toasts.error(format!("Move failed: {err}"));
            }
        }
    }
}
