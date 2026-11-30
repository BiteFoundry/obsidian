//! Mouse click, drag, release, and hover hit-target resolution and action dispatch.
//!
//! Enforces strict gesture priority order:
//! 1. Active modal overlays (`ThemePicker`, `ImagePreview`, `HtmlPreview`, generic overlays)
//! 2. Active `PaneDividerDrag`
//! 3. Active `ScrollbarDrag`
//! 4. Domain-specific Knowledge Graph node drag / canvas pan (`CanvasMode::Graph`)
//! 5. Universal buffer-based `DragSelectionState` + clipboard & OSC 52 copy

use bitefoundry_tui_mouse::{
    encode_osc52, encode_osc52_tmux, extract_selection_text, ScrollbarAction,
};
use ratatui::layout::{Position, Rect};

use crate::{
    models::NoteBlock,
    ui::{
        action::Action,
        hitmap::{ButtonId, DividerId, HitTarget, ScrollId},
        overlays::{Overlay, OverlayKind, OverlayOutcome},
        sidebar::{build_sidebar_entries, SidebarEntry},
    },
};

use super::{AppState, CanvasMode, Focus, UiState};

impl AppState {
    pub(super) fn handle_mouse_click(&mut self, col: u16, row: u16, ui: &mut UiState) {
        ui.leader = None;
        let pos = Position::new(col, row);

        // 1a. Theme Picker overlay: click outside cancels, click filter activates typing,
        // first click on a row live-previews via `select_filtered`, and clicking the already
        // selected row or double-clicking confirms & saves.
        if matches!(ui.overlay, Some(Overlay::ThemePicker(_))) {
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
                let action_to_dispatch =
                    if let Some(Overlay::ThemePicker(ref mut picker)) = ui.overlay {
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
                            picker.select_filtered(idx).map(|entry| {
                                (false, Action::PreviewTheme(Box::new(entry.tokens.clone())))
                            })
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
            return;
        }

        // 1b. Image Preview overlay: clickable `[←][→][-][+][Fit][Protocol]` toolbar & scrollbar.
        if matches!(ui.overlay, Some(Overlay::ImagePreview(_))) {
            match ui.last_hitmap.hit(row, col) {
                Some(HitTarget::OverlayBackdrop)
                | Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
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
            return;
        }

        // 1c. Interactive HTML Preview overlay.
        if matches!(ui.overlay, Some(Overlay::HtmlPreview(_))) {
            match ui.last_hitmap.hit(row, col) {
                Some(HitTarget::OverlayBackdrop)
                | Some(HitTarget::Button(ButtonId::ConfirmCancel)) => {
                    ui.close_overlay();
                    return;
                }
                Some(HitTarget::Button(ButtonId::HtmlToggleRaw)) => {
                    self.dispatch(Action::HtmlToggleRawMode, ui);
                    return;
                }
                Some(HitTarget::Button(ButtonId::HtmlServeBrowser)) => {
                    self.dispatch(
                        Action::ServeHtmlInBrowser {
                            title: String::new(),
                            html: String::new(),
                        },
                        ui,
                    );
                    return;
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
                    return;
                }
            }
        }

        // 1d. Strict modal click isolation: while ANY overlay is open, only overlay targets are
        // dispatched; any click outside the modal (backdrop or None) closes it cleanly without
        // ever clicking through or changing workspace focus while the overlay remains open.
        if ui.overlay.is_some() {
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
            return;
        }

        let Some(target) = ui.last_hitmap.hit(row, col) else {
            ui.drag_selection.clear();
            return;
        };

        // 2. Drag-exclusive targets: pane dividers and scrollbars.
        match target {
            HitTarget::PaneDivider(id) => {
                ui.drag_selection.clear();
                let initial_width = match id {
                    DividerId::Sidebar => ui.last_sidebar_width,
                    DividerId::Inspector => ui.last_inspector_width,
                };
                if initial_width > 0 {
                    ui.divider_drag.start(id, col, initial_width);
                }
                return;
            }
            HitTarget::Scrollbar { id, geom } => {
                ui.drag_selection.clear();
                self.handle_scrollbar_click(id, geom, row, ui);
                return;
            }
            _ => {}
        }

        // 3. Domain-specific Knowledge Graph node drag / canvas pan (strict priority over text selection).
        match target {
            HitTarget::GraphCanvas => {
                ui.drag_selection.clear();
                ui.focus = Focus::Canvas;
                ui.graph_sim.panning = true;
                ui.graph_sim.dragging_node = None;
                ui.graph_sim.last_mouse = Some((col, row));
                return;
            }
            HitTarget::GraphNode(idx) => {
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
                return;
            }
            _ => {}
        }

        // 4. Interactive widgets & readable content panes (450ms multi-click + drag text selection).
        let click_kind = ui.clicks.record(pos);
        let note_pane_rect = Self::note_selection_pane(ui);

        match target {
            HitTarget::Pane(focus) => {
                if focus != Focus::Overlay {
                    if focus != Focus::Canvas
                        && ui.inline_editor.is_some()
                        && !self.finish_inline_edit(ui)
                    {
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
            }
            HitTarget::SidebarTab(tab) => {
                ui.drag_selection.clear();
                self.dispatch_core(Action::SetSidebarTab(tab), ui);
            }
            HitTarget::SidebarRow(idx) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.focus = Focus::Sidebar;
                ui.sidebar_selected = idx;
                self.activate_sidebar_selected(ui);
                if ui.last_sidebar_inner.width > 0 && ui.last_sidebar_inner.height > 0 {
                    ui.drag_selection.on_down(ui.last_sidebar_inner, pos);
                }
            }
            HitTarget::SidebarTaskCheckbox(idx) => {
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
            HitTarget::InspectorBacklink(idx) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.focus = Focus::Inspector;
                ui.inspector_selected = idx;
                self.activate_inspector_selected(ui);
                if ui.last_inspector_inner.width > 0 && ui.last_inspector_inner.height > 0 {
                    ui.drag_selection.on_down(ui.last_inspector_inner, pos);
                }
            }
            HitTarget::InspectorOutgoing(idx) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                let bl_len = self
                    .active_note
                    .as_ref()
                    .map(|d| d.backlinks.len())
                    .unwrap_or(0);
                ui.focus = Focus::Inspector;
                ui.inspector_selected = bl_len + idx;
                self.activate_inspector_selected(ui);
                if ui.last_inspector_inner.width > 0 && ui.last_inspector_inner.height > 0 {
                    ui.drag_selection.on_down(ui.last_inspector_inner, pos);
                }
            }
            HitTarget::InspectorOutline(idx) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                let base = self
                    .active_note
                    .as_ref()
                    .map(|d| d.backlinks.len() + d.outgoing_links.len())
                    .unwrap_or(0);
                ui.focus = Focus::Inspector;
                ui.inspector_selected = base + idx;
                self.activate_inspector_selected(ui);
                if click_kind.is_double() {
                    ui.focus = Focus::Canvas;
                }
                if ui.last_inspector_inner.width > 0 && ui.last_inspector_inner.height > 0 {
                    ui.drag_selection.on_down(ui.last_inspector_inner, pos);
                }
            }
            HitTarget::Button(btn) => {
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

        // Priority 4: Universal buffer-based drag text selection (outside Graph drag/pan).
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

        // Priority 4: Complete universal buffer drag text selection -> clipboard + OSC 52 + toast.
        if let Some((pane, anchor, cursor)) = ui.drag_selection.on_up(Position::new(col, row)) {
            if let Some(buf) = ui.last_frame_buf.as_ref() {
                let text = extract_selection_text(buf, pane, anchor, cursor);
                if !text.is_empty() {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(text.clone());
                    }
                    let seq = if std::env::var_os("TMUX").is_some() {
                        encode_osc52_tmux(&text)
                    } else {
                        encode_osc52(&text)
                    };
                    ui.pending_osc52 = Some(seq);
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
        match geom.click_action(row) {
            ScrollbarAction::ThumbGrab { grab_offset } => {
                ui.scrollbar_drag.start(id, geom, grab_offset);
            }
            ScrollbarAction::PageUp => {
                let next = geom.scroll_offset.saturating_sub(geom.page_step());
                self.apply_scrollbar_offset(id, next, ui);
            }
            ScrollbarAction::PageDown => {
                let next = (geom.scroll_offset + geom.page_step()).min(geom.max_scroll());
                self.apply_scrollbar_offset(id, next, ui);
            }
            ScrollbarAction::JumpTo(offset) => {
                self.apply_scrollbar_offset(id, offset, ui);
            }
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
                    ov.scroll_y = u16::try_from(offset).unwrap_or(u16::MAX);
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
