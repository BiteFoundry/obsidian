//! Mouse click, drag, release, and hover hit-target resolution and action dispatch.
//!
//! Enforces strict gesture priority order:
//! 1. Active modal overlays (`ThemePicker`, `ImagePreview`, `HtmlPreview`, generic overlays)
//! 2. Active `PaneDividerDrag`
//! 3. Active `ScrollbarDrag`
//! 4. Domain-specific Knowledge Graph node drag / canvas pan (`CanvasMode::Graph`)
//! 5. Native sidebar item drag-and-drop (`item_drag`)
//! 6. Universal buffer-based `DragSelectionState` + clipboard & OSC 52 copy

mod click;
mod drag_drop;

use bitefoundry_tui_mouse::{encode_osc52_auto, extract_selection_text, DragDropOutcome, DragStep};
use ratatui::layout::{Position, Rect};

use crate::ui::{
    action::Action,
    hitmap::{ButtonId, DividerId, HitTarget, ScrollId},
    overlays::{Overlay, OverlayKind},
};

use super::{AppState, CanvasMode, UiState};

impl AppState {
    pub(super) fn handle_mouse_drag(&mut self, col: u16, row: u16, ui: &mut UiState) {
        // Priority 1: Active pane divider drag-to-resize.
        if ui.divider_drag.is_dragging() {
            match ui.divider_drag.active_id() {
                Some(DividerId::Sidebar) => {
                    let max_w = (ui.term_width / 2).max(16);
                    if let Some(new_w) = ui.divider_drag.update(col, 16, max_w) {
                        ui.sidebar_width_override = Some(new_w);
                    }
                }
                Some(DividerId::Inspector) => {
                    let max_w = (ui.term_width / 2).max(20);
                    if let Some(new_w) = ui.divider_drag.update_reversed(col, 20, max_w) {
                        ui.inspector_width_override = Some(new_w);
                    }
                }
                None => {}
            }
            return;
        }

        // Priority 2: Active scrollbar thumb drag (works for both NoteCanvas and ImagePreview).
        if let Some(new_offset) = ui.scrollbar_drag.update(row) {
            if let Some(id) = ui.scrollbar_drag.active_id() {
                self.apply_scrollbar_offset(id, new_offset, ui);
            }
            return;
        }

        if ui.overlay.is_some() {
            return;
        }

        // Priority 3: Knowledge Graph node drag / canvas pan (NEVER preempted by text selection).
        if ui.canvas_mode == CanvasMode::Graph
            && (ui.graph_sim.dragging_node.is_some() || ui.graph_sim.panning)
        {
            if ui.graph_sim.dragging_node.is_some() {
                if ui.graph_sim.last_mouse != Some((col, row)) {
                    ui.graph_sim.last_mouse = Some((col, row));
                    ui.graph_sim.move_dragged_node(&self.graph, col, row);
                }
            } else if ui.graph_sim.panning {
                if let Some((lc, lr)) = ui.graph_sim.last_mouse {
                    ui.graph_sim
                        .pan_by_screen_delta(col as i32 - lc as i32, row as i32 - lr as i32);
                }
                ui.graph_sim.last_mouse = Some((col, row));
            }
            return;
        }

        // Priority 4: Sidebar note drag-and-drop (after GraphSim, before DragSelectionState).
        if ui.item_drag.is_engaged() {
            let pos = Position::new(col, row);
            match ui.item_drag.on_drag(pos) {
                DragStep::Activated | DragStep::Moved => {
                    let feedback = self.resolve_sidebar_drop_feedback(col, row, ui);
                    ui.item_drag.set_feedback(feedback);
                }
                DragStep::StillPending | DragStep::NotEngaged => {}
            }
            return;
        }

        // Priority 5: Universal buffer-based drag text selection (outside Graph drag/pan & item_drag).
        let _ = ui.drag_selection.on_drag(Position::new(col, row));
    }

    pub(super) fn handle_mouse_up(&mut self, col: u16, row: u16, ui: &mut UiState) {
        // Priority 1: Complete pane divider drag.
        if let Some(id) = ui.divider_drag.active_id() {
            if let Some(final_w) = ui.divider_drag.end() {
                match id {
                    DividerId::Sidebar => ui.sidebar_width_override = Some(final_w),
                    DividerId::Inspector => ui.inspector_width_override = Some(final_w),
                }
            }
            return;
        }

        // Priority 2: Complete scrollbar thumb drag.
        if ui.scrollbar_drag.end().is_some() {
            return;
        }

        if ui.overlay.is_some() {
            ui.item_drag.cancel();
            ui.drag_selection.clear();
            return;
        }

        // Priority 3: Complete Knowledge Graph node drag / canvas pan.
        if ui.canvas_mode == CanvasMode::Graph
            && (ui.graph_sim.dragging_node.is_some() || ui.graph_sim.panning)
        {
            if let Some(idx) = ui.graph_sim.dragging_node.take() {
                if !ui.graph_sim.drag_moved && ui.graph_sim.drag_started_selected {
                    if let Some(node) = self.graph.nodes.get(idx).cloned() {
                        self.open_note(ui, &node.id, true);
                    }
                } else if ui.graph_sim.drag_moved {
                    // Let direct 1-hop neighbors gently settle after drag release
                    ui.graph_sim.energy = ui.graph_sim.energy.max(0.015);
                    ui.graph_sim.settle_frames = 0;
                }
            }
            ui.graph_sim.panning = false;
            ui.graph_sim.drag_moved = false;
            ui.graph_sim.last_mouse = None;
            return;
        }

        // Priority 4: Complete sidebar note drag-and-drop (or activate note on click-without-drag).
        if ui.item_drag.is_engaged() {
            match ui.item_drag.on_up(Position::new(col, row)) {
                DragDropOutcome::ClickedWithoutDrag(_) => {
                    self.activate_sidebar_selected(ui);
                }
                DragDropOutcome::Dropped { payload, target } => {
                    self.complete_sidebar_note_drop(payload, target.target().clone(), ui);
                }
                DragDropOutcome::Cancelled | DragDropOutcome::Ignored => {}
            }
            return;
        }

        // Priority 5: Complete universal buffer drag text selection -> clipboard + OSC 52 + toast.
        if let Some((pane, anchor, cursor)) = ui.drag_selection.on_up(Position::new(col, row)) {
            if let Some(buf) = ui.last_frame_buf.as_ref() {
                let text = extract_selection_text(buf, pane, anchor, cursor);
                if !text.is_empty() {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(text.clone());
                    }
                    ui.pending_osc52 = Some(encode_osc52_auto(&text));
                    let chars = text.chars().count();
                    ui.toasts
                        .success(format!("Copied selection ({chars} chars)"));
                }
            }
        }
    }

    pub(super) fn handle_mouse_move(&mut self, col: u16, row: u16, ui: &mut UiState) {
        if !ui.hover.capture_enabled {
            return;
        }
        let _ = ui.hover.set_coords(col, row);

        if matches!(ui.overlay, Some(Overlay::ThemePicker(_))) {
            ui.theme_picker_hover = ui.theme_picker_layout.row_at(col, row);
            return;
        }

        if ui.overlay.is_none() && ui.canvas_mode == CanvasMode::Graph {
            ui.graph_sim.hovered_node = match ui.last_hitmap.hit(row, col) {
                Some(HitTarget::GraphNode(idx)) => Some(idx),
                _ => None,
            };
        }
    }

    fn handle_scrollbar_click(
        &mut self,
        id: ScrollId,
        geom: bitefoundry_tui_mouse::ScrollbarGeom,
        row: u16,
        ui: &mut UiState,
    ) {
        if let Some(offset) = ui.scrollbar_drag.handle_click(id, geom, row) {
            self.apply_scrollbar_offset(id, offset, ui);
        }
    }

    fn apply_scrollbar_offset(&mut self, id: ScrollId, offset: usize, ui: &mut UiState) {
        match id {
            ScrollId::NoteCanvas => {
                ui.canvas_follow_selected = false;
                ui.canvas_scroll = offset;
            }
            ScrollId::ImagePreview => {
                if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
                    ov.pan_y = u16::try_from(offset).unwrap_or(u16::MAX);
                }
            }
        }
    }

    fn note_selection_pane(ui: &UiState) -> Rect {
        if ui.last_note_content_area.width > 0 && ui.last_note_content_area.height > 0 {
            ui.last_note_content_area
        } else {
            ui.last_canvas_pane_area
        }
    }

    fn handle_button_click(&mut self, btn: ButtonId, ui: &mut UiState) {
        match btn {
            ButtonId::VaultSwitcher => {
                self.dispatch_core(Action::OpenOverlay(OverlayKind::VaultSwitcher), ui);
            }
            ButtonId::ToggleGraph => self.dispatch_core(Action::ToggleGraphView, ui),
            ButtonId::OpenDaily => self.dispatch_core(Action::OpenDailyNote, ui),
            ButtonId::ToggleInspector => self.dispatch_core(Action::ToggleInspector, ui),
            ButtonId::Help => self.dispatch_core(Action::OpenOverlay(OverlayKind::Help), ui),
            ButtonId::Settings => {
                self.dispatch_core(Action::OpenOverlay(OverlayKind::Settings), ui);
            }
            ButtonId::QuickSwitcher => {
                self.dispatch_core(Action::OpenOverlay(OverlayKind::QuickSwitcher), ui);
            }
            ButtonId::ToggleSidebar => self.dispatch_core(Action::ToggleSidebar, ui),
            ButtonId::ToggleZoom => self.dispatch_core(Action::ToggleZoom, ui),
            ButtonId::ToggleBookmark => self.dispatch_core(Action::ToggleBookmark, ui),
            ButtonId::ToggleWidth => self.dispatch_core(Action::TogglePageWidth, ui),
            ButtonId::QuickAppend => self.dispatch_core(Action::OpenQuickAppend, ui),
            ButtonId::NewNote => self.dispatch_core(Action::OpenNewNoteModal, ui),
            ButtonId::EditNote => self.dispatch_core(Action::OpenNoteEditor, ui),
            ButtonId::ToggleEditorMode => self.dispatch_core(Action::ToggleEditorMode, ui),
            ButtonId::FinishInlineEdit => {
                self.finish_inline_edit(ui);
            }
            ButtonId::SaveInlineEdit => {
                self.flush_inline_save(ui);
            }
            ButtonId::EditExternal => self.dispatch(Action::RequestExternalEditor, ui),
            ButtonId::LinkExtractor => self.dispatch_core(Action::OpenLinkExtractor, ui),
            ButtonId::ToggleHrefs => self.dispatch_core(Action::ToggleShowLinkUrls, ui),
            ButtonId::ImagePreview => self.dispatch_core(Action::OpenImagePreview, ui),
            ButtonId::ImagePrev
            | ButtonId::ImageNext
            | ButtonId::ImageZoomOut
            | ButtonId::ImageZoomIn
            | ButtonId::ImageFit
            | ButtonId::ImageProtocol => {}
            ButtonId::HtmlPreview => self.dispatch_core(Action::OpenHtmlPreview, ui),
            ButtonId::HtmlToggleRaw => self.dispatch(Action::HtmlToggleRawMode, ui),
            ButtonId::HtmlServeBrowser => self.dispatch(
                Action::ServeHtmlInBrowser {
                    title: String::new(),
                    html: String::new(),
                },
                ui,
            ),
            ButtonId::ReindexNow => self.dispatch_core(Action::RefreshAll, ui),
            ButtonId::GraphToggleScope => self.dispatch_core(Action::ToggleGraphScope, ui),
            ButtonId::GraphZoomOut => self.dispatch_core(Action::GraphZoomOut, ui),
            ButtonId::GraphZoomIn => self.dispatch_core(Action::GraphZoomIn, ui),
            ButtonId::GraphResetView => self.dispatch_core(Action::GraphResetView, ui),
            ButtonId::ConfirmOk => self.dispatch(Action::Input('Y'), ui),
            ButtonId::ConfirmCancel => self.dispatch(Action::CloseOverlay, ui),
        }
    }
}
