use ratatui::layout::{Position, Rect};

use crate::{
    models::{NoteBlock, SidebarTab},
    ui::{
        action::Action,
        hitmap::{ButtonId, DividerId, HitTarget, ScrollId},
        overlays::{Overlay, OverlayOutcome},
        sidebar::{build_sidebar_entries, SidebarEntry},
    },
    vault::fs::folder_from_rel_path,
};

use super::super::{AppState, CanvasMode, Focus, SidebarDragPayload, UiState};

impl AppState {
    pub(in crate::ui::app) fn handle_mouse_click(
        &mut self,
        col: u16,
        row: u16,
        alt_held: bool,
        ui: &mut UiState,
    ) {
        ui.leader = None;
        let pos = Position::new(col, row);

        if ui.overlay.is_some() {
            ui.item_drag.cancel();
            self.handle_overlay_click(col, row, pos, ui);
            return;
        }

        let Some(target) = ui.last_hitmap.hit(row, col) else {
            ui.item_drag.cancel();
            ui.drag_selection.clear();
            return;
        };

        if self.handle_drag_or_graph_click(target, col, row, pos, ui) {
            return;
        }

        self.handle_workspace_click(target, col, row, pos, alt_held, ui);
    }

    fn handle_overlay_click(&mut self, col: u16, row: u16, pos: Position, ui: &mut UiState) {
        match ui.overlay {
            Some(Overlay::ThemePicker(_)) => self.handle_theme_picker_click(col, row, pos, ui),
            Some(Overlay::ImagePreview(_)) => self.handle_image_preview_click(col, row, ui),
            Some(Overlay::HtmlPreview(_)) => self.handle_html_preview_click(col, row, ui),
            Some(_) => self.handle_generic_overlay_click(col, row, ui),
            None => {}
        }
    }

    fn handle_theme_picker_click(&mut self, col: u16, row: u16, pos: Position, ui: &mut UiState) {
        let layout = ui.theme_picker_layout.clone();
        if !layout.is_in_modal(col, row) {
            ui.close_overlay();
            return;
        }
        if layout.is_in_filter(col, row) {
            if let Some(Overlay::ThemePicker(ref mut picker)) = ui.overlay {
                picker.filter_active = true;
            }
            return;
        }
        if let Some(idx) = layout.row_at(col, row) {
            let click_kind = ui.clicks.record(pos);
            let action_to_dispatch = if let Some(Overlay::ThemePicker(ref mut picker)) = ui.overlay
            {
                if picker.selected == idx || click_kind.is_double() {
                    if picker.selected != idx {
                        let _ = picker.select_filtered(idx);
                    }
                    picker.confirm().map(|entry| {
                        (
                            true,
                            Action::CommitTheme {
                                id: entry.id.clone(),
                                label: entry.label.clone(),
                                tokens: Box::new(entry.tokens.clone()),
                            },
                        )
                    })
                } else {
                    picker
                        .select_filtered(idx)
                        .map(|entry| (false, Action::PreviewTheme(Box::new(entry.tokens.clone()))))
                }
            } else {
                None
            };
            if let Some((should_close, next_act)) = action_to_dispatch {
                if should_close {
                    ui.theme_before_picker = None;
                    ui.close_overlay();
                }
                self.dispatch_core(next_act, ui);
            }
        }
    }

    fn handle_image_preview_click(&mut self, col: u16, row: u16, ui: &mut UiState) {
        match ui.last_hitmap.hit(row, col) {
            Some(HitTarget::OverlayBackdrop) | Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                ui.close_overlay();
            }
            Some(HitTarget::Button(ButtonId::ImagePrev)) => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.prev_image();
                }
            }
            Some(HitTarget::Button(ButtonId::ImageNext)) => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.next_image();
                }
            }
            Some(HitTarget::Button(ButtonId::ImageZoomOut)) => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.zoom_out();
                }
            }
            Some(HitTarget::Button(ButtonId::ImageZoomIn)) => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.zoom_in();
                }
            }
            Some(HitTarget::Button(ButtonId::ImageFit)) => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.toggle_zoom_fit();
                }
            }
            Some(HitTarget::Button(ButtonId::ImageProtocol)) => {
                self.dispatch_core(Action::CycleImageProtocol, ui);
            }
            Some(HitTarget::Scrollbar {
                id: ScrollId::ImagePreview,
                geom,
            }) => {
                self.handle_scrollbar_click(ScrollId::ImagePreview, geom, row, ui);
            }
            Some(HitTarget::OverlayBody) => {}
            _ => {
                ui.close_overlay();
            }
        }
    }

    fn handle_html_preview_click(&mut self, col: u16, row: u16, ui: &mut UiState) {
        match ui.last_hitmap.hit(row, col) {
            Some(HitTarget::OverlayBackdrop) | Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                ui.close_overlay();
            }
            Some(HitTarget::Button(ButtonId::HtmlToggleRaw)) => {
                self.dispatch(Action::HtmlToggleRawMode, ui);
            }
            Some(HitTarget::Button(ButtonId::HtmlServeBrowser)) => {
                self.dispatch(
                    Action::ServeHtmlInBrowser {
                        title: String::new(),
                        html: String::new(),
                    },
                    ui,
                );
            }
            _ => {
                let outcome = if let Some(Overlay::HtmlPreview(mut ov)) = ui.overlay.take() {
                    let res = ov.handle(&Action::MouseClick { col, row });
                    match res {
                        OverlayOutcome::Close => {
                            ui.close_overlay();
                            None
                        }
                        OverlayOutcome::CloseAndDispatch(next) => {
                            ui.close_overlay();
                            Some(next)
                        }
                        OverlayOutcome::Dispatch(next) => {
                            ui.overlay = Some(Overlay::HtmlPreview(ov));
                            Some(next)
                        }
                        OverlayOutcome::Handled | OverlayOutcome::NotHandled => {
                            ui.overlay = Some(Overlay::HtmlPreview(ov));
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some(next_act) = outcome {
                    self.dispatch_core(next_act, ui);
                }
            }
        }
    }

    fn handle_generic_overlay_click(&mut self, col: u16, row: u16, ui: &mut UiState) {
        match ui.last_hitmap.hit(row, col) {
            Some(HitTarget::OverlayBody) => {}
            Some(HitTarget::OverlayItem { index }) => {
                if let Some(ref mut ov) = ui.overlay {
                    match ov {
                        Overlay::QuickSwitcher(q) => q.selected = index,
                        Overlay::VaultSwitcher(v) => v.selected = index,
                        Overlay::Settings(s) => s.selected = index,
                        Overlay::LinkExtractor(l) => l.selected = index,
                        Overlay::FilePicker(f) => f.select(index),
                        Overlay::ContextMenu(c) => c.selected = index,
                        _ => {}
                    }
                }
                self.dispatch(Action::Activate, ui);
            }
            Some(HitTarget::Button(ButtonId::ConfirmOk)) => {
                self.dispatch(Action::Input('Y'), ui);
            }
            Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                self.dispatch(Action::CloseOverlay, ui);
            }
            _ => {
                ui.close_overlay();
            }
        }
    }

    fn handle_drag_or_graph_click(
        &mut self,
        target: HitTarget,
        col: u16,
        row: u16,
        pos: Position,
        ui: &mut UiState,
    ) -> bool {
        match target {
            HitTarget::PaneDivider(id) => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                let initial_width = match id {
                    DividerId::Sidebar => ui.last_sidebar_width,
                    DividerId::Inspector => ui.last_inspector_width,
                };
                if initial_width > 0 {
                    ui.divider_drag.start(id, col, initial_width);
                }
                true
            }
            HitTarget::Scrollbar { id, geom } => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                self.handle_scrollbar_click(id, geom, row, ui);
                true
            }
            HitTarget::GraphCanvas => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                ui.focus = Focus::Canvas;
                ui.graph_sim.panning = true;
                ui.graph_sim.dragging_node = None;
                ui.graph_sim.last_mouse = Some((col, row));
                true
            }
            HitTarget::GraphNode(idx) => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                let click_kind = ui.clicks.record(pos);
                ui.focus = Focus::Canvas;
                let was_selected = ui.graph_selected == idx;
                ui.graph_selected = idx;
                ui.graph_sim.dragging_node = Some(idx);
                ui.graph_sim.drag_started_selected = click_kind.is_double() && was_selected;
                ui.graph_sim.drag_moved = false;
                ui.graph_sim.panning = false;
                ui.graph_sim.last_mouse = Some((col, row));
                true
            }
            _ => false,
        }
    }

    fn handle_workspace_click(
        &mut self,
        target: HitTarget,
        col: u16,
        row: u16,
        pos: Position,
        alt_held: bool,
        ui: &mut UiState,
    ) {
        let click_kind = ui.clicks.record(pos);
        let note_pane_rect = Self::note_selection_pane(ui);

        match target {
            HitTarget::Pane(focus) => {
                ui.item_drag.cancel();
                self.handle_pane_click(focus, note_pane_rect, pos, ui);
            }
            HitTarget::SidebarTab(_)
            | HitTarget::SidebarRow(_)
            | HitTarget::SidebarTaskCheckbox(_) => {
                self.handle_sidebar_click(target, pos, alt_held, ui);
            }
            HitTarget::CanvasBlock(_)
            | HitTarget::NoteBodyEmpty
            | HitTarget::InlineEditorBody
            | HitTarget::TaskCheckbox { .. }
            | HitTarget::WikilinkBlock(_)
            | HitTarget::ImageChip(_)
            | HitTarget::HtmlChip(_) => {
                ui.item_drag.cancel();
                self.handle_canvas_click(target, col, row, note_pane_rect, pos, ui);
            }
            HitTarget::InspectorBacklink(_)
            | HitTarget::InspectorOutgoing(_)
            | HitTarget::InspectorOutline(_) => {
                ui.item_drag.cancel();
                self.handle_inspector_click(target, click_kind.is_double(), pos, ui);
            }
            HitTarget::Button(btn) => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                self.handle_button_click(btn, ui);
            }
            HitTarget::PaneDivider(_)
            | HitTarget::Scrollbar { .. }
            | HitTarget::GraphCanvas
            | HitTarget::GraphNode(_)
            | HitTarget::OverlayBackdrop
            | HitTarget::OverlayBody
            | HitTarget::OverlayItem { .. } => {}
        }
    }

    fn handle_pane_click(
        &mut self,
        focus: Focus,
        note_pane_rect: Rect,
        pos: Position,
        ui: &mut UiState,
    ) {
        if focus == Focus::Overlay {
            return;
        }
        if focus != Focus::Canvas && ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
            return;
        }
        ui.focus = focus;
        let pane = match focus {
            Focus::Sidebar => ui.last_sidebar_inner,
            Focus::Canvas if ui.canvas_mode == CanvasMode::Note => note_pane_rect,
            Focus::Inspector => ui.last_inspector_inner,
            _ => Rect::default(),
        };
        if pane.width > 0 && pane.height > 0 {
            ui.drag_selection.on_down(pane, pos);
        } else {
            ui.drag_selection.clear();
        }
    }

    fn handle_sidebar_click(
        &mut self,
        target: HitTarget,
        pos: Position,
        alt_held: bool,
        ui: &mut UiState,
    ) {
        match target {
            HitTarget::SidebarTab(tab) => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                self.dispatch_core(Action::SetSidebarTab(tab), ui);
            }
            HitTarget::SidebarRow(idx) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.focus = Focus::Sidebar;
                ui.sidebar_selected = idx;
                if ui.sidebar_tab == SidebarTab::Files && !alt_held {
                    let entries = build_sidebar_entries(self, ui);
                    if let Some(SidebarEntry::Note {
                        rel_path, title, ..
                    }) = entries.get(idx).cloned()
                    {
                        let current_folder = folder_from_rel_path(&rel_path);
                        ui.drag_selection.clear();
                        ui.item_drag.begin_pending(
                            SidebarDragPayload {
                                rel_path,
                                title: title.clone(),
                                current_folder,
                            },
                            title,
                            pos,
                        );
                        return;
                    }
                }
                ui.item_drag.cancel();
                self.activate_sidebar_selected(ui);
                if ui.last_sidebar_inner.width > 0 && ui.last_sidebar_inner.height > 0 {
                    ui.drag_selection.on_down(ui.last_sidebar_inner, pos);
                }
            }
            HitTarget::SidebarTaskCheckbox(idx) => {
                ui.item_drag.cancel();
                ui.drag_selection.clear();
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.focus = Focus::Sidebar;
                ui.sidebar_selected = idx;
                let entries = build_sidebar_entries(self, ui);
                if let Some(SidebarEntry::Task {
                    note_path, line_no, ..
                }) = entries.get(idx).cloned()
                {
                    self.dispatch_core(Action::ToggleTaskAtLine { note_path, line_no }, ui);
                }
            }
            _ => {}
        }
    }

    fn handle_canvas_click(
        &mut self,
        target: HitTarget,
        col: u16,
        row: u16,
        note_pane_rect: Rect,
        pos: Position,
        ui: &mut UiState,
    ) {
        match target {
            HitTarget::CanvasBlock(idx) => {
                ui.focus = Focus::Canvas;
                ui.canvas_selected_block = idx;
                let target_line = self
                    .active_note
                    .as_ref()
                    .and_then(|d| d.parsed.blocks.get(idx))
                    .map(|b| b.line_no().saturating_sub(1));
                let rel_col = col.saturating_sub(ui.last_note_content_area.x) as usize;
                self.open_inline_edit_at(ui, target_line, Some(rel_col));
                if note_pane_rect.width > 0 && note_pane_rect.height > 0 {
                    ui.drag_selection.on_down(note_pane_rect, pos);
                }
            }
            HitTarget::NoteBodyEmpty => {
                ui.focus = Focus::Canvas;
                let target_line = self.active_note.as_ref().map(|d| {
                    let body_min = d.parsed.body_start_line.saturating_sub(1);
                    let total_lines = d.raw_markdown.lines().count();
                    total_lines.saturating_sub(1).max(body_min)
                });
                self.open_inline_edit_at(ui, target_line, Some(usize::MAX));
                if note_pane_rect.width > 0 && note_pane_rect.height > 0 {
                    ui.drag_selection.on_down(note_pane_rect, pos);
                }
            }
            HitTarget::InlineEditorBody => {
                ui.focus = Focus::Canvas;
                if let Some(ref mut ed) = ui.inline_editor {
                    ed.place_cursor_at_screen_pos(col, row);
                }
                if note_pane_rect.width > 0 && note_pane_rect.height > 0 {
                    ui.drag_selection.on_down(note_pane_rect, pos);
                }
            }
            HitTarget::TaskCheckbox { line_no } => {
                ui.drag_selection.clear();
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.focus = Focus::Canvas;
                if let Some(d) = &self.active_note {
                    if let Some(b_idx) = d.parsed.blocks.iter().position(
                        |b| matches!(b, NoteBlock::Task { line_no: ln, .. } if *ln == line_no),
                    ) {
                        ui.canvas_selected_block = b_idx;
                    }
                    let note_path = d.summary.rel_path.clone();
                    self.dispatch_core(Action::ToggleTaskAtLine { note_path, line_no }, ui);
                }
            }
            HitTarget::WikilinkBlock(idx) => {
                ui.drag_selection.clear();
                ui.focus = Focus::Canvas;
                ui.canvas_selected_block = idx;
                self.dispatch_core(Action::FollowSelectedWikilink, ui);
            }
            HitTarget::ImageChip(img_idx) => {
                ui.drag_selection.clear();
                self.dispatch_core(Action::OpenImagePreviewAt(img_idx), ui);
            }
            HitTarget::HtmlChip(block_idx) => {
                ui.drag_selection.clear();
                self.dispatch_core(Action::OpenHtmlBlock(block_idx), ui);
            }
            _ => {}
        }
    }

    fn handle_inspector_click(
        &mut self,
        target: HitTarget,
        is_double: bool,
        pos: Position,
        ui: &mut UiState,
    ) {
        if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
            return;
        }
        match target {
            HitTarget::InspectorBacklink(idx) => {
                ui.focus = Focus::Inspector;
                ui.inspector_selected = idx;
                self.activate_inspector_selected(ui);
            }
            HitTarget::InspectorOutgoing(idx) => {
                let bl_len = self
                    .active_note
                    .as_ref()
                    .map(|d| d.backlinks.len())
                    .unwrap_or(0);
                ui.focus = Focus::Inspector;
                ui.inspector_selected = bl_len + idx;
                self.activate_inspector_selected(ui);
            }
            HitTarget::InspectorOutline(idx) => {
                let base = self
                    .active_note
                    .as_ref()
                    .map(|d| d.backlinks.len() + d.outgoing_links.len())
                    .unwrap_or(0);
                ui.focus = Focus::Inspector;
                ui.inspector_selected = base + idx;
                self.activate_inspector_selected(ui);
                if is_double {
                    ui.focus = Focus::Canvas;
                }
            }
            _ => return,
        }
        if ui.last_inspector_inner.width > 0 && ui.last_inspector_inner.height > 0 {
            ui.drag_selection.on_down(ui.last_inspector_inner, pos);
        }
    }
}
