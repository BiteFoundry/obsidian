//! Navigation, focus, pane zoom, preview scroll, leader chords, sidebar/inspector, and graph view action handlers.

use std::time::Instant;

use bitefoundry_tui_chrome::LeaderState;

use crate::{
    models::{NoteBlock, SidebarTab},
    ui::{
        action::{Action, ObsidianActionScope, OBSIDIAN_ACTIONS},
        sidebar::build_sidebar_entries,
    },
};

use super::{AppState, CanvasMode, Focus, UiState};

impl AppState {
    pub(super) fn dispatch_nav_action(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::NextFocus => self.handle_next_focus(ui),
            Action::PrevFocus => self.handle_prev_focus(ui),
            Action::MoveUp
            | Action::MoveDown
            | Action::PageUp
            | Action::PageDown
            | Action::JumpTop
            | Action::JumpBottom => self.handle_vertical_navigation(action, ui),
            Action::Activate => self.handle_activate(ui),
            Action::MoveRight
                if ui.focus == Focus::Sidebar && ui.sidebar_tab == SidebarTab::Files =>
            {
                self.files_tree_right(ui);
            }
            Action::MoveLeft
                if ui.focus == Focus::Sidebar && ui.sidebar_tab == SidebarTab::Files =>
            {
                self.files_tree_left(ui);
            }
            Action::NavigateBack => {
                if let Some(prev) = self.history.pop() {
                    self.open_note(ui, &prev, false);
                } else {
                    ui.toasts.info("History stack is empty");
                }
            }
            Action::ToggleZoom => {
                if ui.zoomed_pane.is_some() {
                    ui.zoomed_pane = None;
                } else {
                    ui.zoomed_pane = Some(Focus::Canvas);
                    ui.focus = Focus::Canvas;
                }
            }
            Action::PreviewScrollDown
            | Action::PreviewScrollUp
            | Action::PreviewScrollHalfPageDown
            | Action::PreviewScrollHalfPageUp => self.handle_preview_scroll(action, ui),
            Action::StartLeader(_) | Action::CancelLeader | Action::LeaderChord(_) => {
                self.handle_leader_action(action, ui);
            }
            Action::GoSidebar
            | Action::GoNote
            | Action::GoGraph
            | Action::GoBacklinks
            | Action::ToggleSidebar
            | Action::ToggleInspector
            | Action::TogglePageWidth
            | Action::SetSidebarTab(_)
            | Action::ClearTagFilter => self.handle_pane_and_tab_action(action, ui),
            Action::OpenNote(path) => self.open_note(ui, &path, true),
            Action::ToggleGraphView
            | Action::ToggleGraphScope
            | Action::GraphDepthInc
            | Action::GraphDepthDec
            | Action::GraphZoomIn
            | Action::GraphZoomOut
            | Action::GraphResetView
            | Action::GraphTick => self.handle_graph_nav_action(action, ui),
            _ => {}
        }
    }

    fn handle_next_focus(&mut self, ui: &mut UiState) {
        if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
            return;
        }
        if ui.canvas_mode == CanvasMode::Graph && ui.focus == Focus::Canvas {
            let len = self.graph.nodes.len();
            if len > 0 {
                ui.graph_selected = (ui.graph_selected + 1) % len;
            }
            return;
        }
        ui.focus = match ui.focus {
            Focus::Sidebar => Focus::Canvas,
            Focus::Canvas => {
                if ui.show_inspector {
                    Focus::Inspector
                } else if ui.show_sidebar {
                    Focus::Sidebar
                } else {
                    Focus::Canvas
                }
            }
            Focus::Inspector => {
                if ui.show_sidebar {
                    Focus::Sidebar
                } else {
                    Focus::Canvas
                }
            }
            Focus::Overlay => Focus::Canvas,
        };
    }

    fn handle_prev_focus(&mut self, ui: &mut UiState) {
        if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
            return;
        }
        ui.focus = match ui.focus {
            Focus::Sidebar => {
                if ui.show_inspector {
                    Focus::Inspector
                } else {
                    Focus::Canvas
                }
            }
            Focus::Canvas => {
                if ui.show_sidebar {
                    Focus::Sidebar
                } else if ui.show_inspector {
                    Focus::Inspector
                } else {
                    Focus::Canvas
                }
            }
            Focus::Inspector | Focus::Overlay => Focus::Canvas,
        };
    }

    fn handle_vertical_navigation(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::MoveUp => match ui.focus {
                Focus::Sidebar => {
                    ui.sidebar_selected = ui.sidebar_selected.saturating_sub(1);
                    ui.sidebar_follow_selected = true;
                }
                Focus::Canvas => {
                    if ui.canvas_mode == CanvasMode::Graph {
                        let len = self.graph.nodes.len();
                        if len > 0 {
                            ui.graph_selected = (ui.graph_selected + len - 1) % len;
                        }
                    } else {
                        ui.canvas_selected_block = ui.canvas_selected_block.saturating_sub(1);
                        ui.canvas_follow_selected = true;
                    }
                }
                Focus::Inspector => {
                    ui.inspector_selected = ui.inspector_selected.saturating_sub(1);
                }
                Focus::Overlay => {}
            },
            Action::MoveDown => match ui.focus {
                Focus::Sidebar => {
                    ui.sidebar_follow_selected = true;
                    let len = build_sidebar_entries(self, ui).len();
                    if len > 0 {
                        ui.sidebar_selected = (ui.sidebar_selected + 1).min(len - 1);
                    }
                }
                Focus::Canvas => {
                    if ui.canvas_mode == CanvasMode::Graph {
                        let len = self.graph.nodes.len();
                        if len > 0 {
                            ui.graph_selected = (ui.graph_selected + 1) % len;
                        }
                    } else if let Some(d) = &self.active_note {
                        let max_b = d.parsed.blocks.len().saturating_sub(1);
                        ui.canvas_selected_block = (ui.canvas_selected_block + 1).min(max_b);
                        ui.canvas_follow_selected = true;
                    }
                }
                Focus::Inspector => {
                    if let Some(d) = &self.active_note {
                        let total = Self::inspector_item_count(d, ui);
                        if total > 0 {
                            ui.inspector_selected = (ui.inspector_selected + 1).min(total - 1);
                        }
                    }
                }
                Focus::Overlay => {}
            },
            Action::PageUp => match ui.focus {
                Focus::Sidebar => {
                    ui.sidebar_selected = ui.sidebar_selected.saturating_sub(10);
                    ui.sidebar_follow_selected = true;
                }
                Focus::Inspector => {
                    ui.inspector_selected = ui.inspector_selected.saturating_sub(10);
                }
                Focus::Canvas | Focus::Overlay => {
                    ui.canvas_follow_selected = false;
                    ui.canvas_scroll = ui.canvas_scroll.saturating_sub(10);
                    ui.canvas_selected_block = ui.canvas_selected_block.saturating_sub(5);
                }
            },
            Action::PageDown => match ui.focus {
                Focus::Sidebar => {
                    ui.sidebar_follow_selected = true;
                    let len = build_sidebar_entries(self, ui).len();
                    if len > 0 {
                        ui.sidebar_selected = (ui.sidebar_selected + 10).min(len - 1);
                    }
                }
                Focus::Inspector => {
                    if let Some(d) = &self.active_note {
                        let total = Self::inspector_item_count(d, ui);
                        if total > 0 {
                            ui.inspector_selected = (ui.inspector_selected + 10).min(total - 1);
                        }
                    }
                }
                Focus::Canvas | Focus::Overlay => {
                    ui.canvas_follow_selected = false;
                    ui.canvas_scroll = ui.canvas_scroll.saturating_add(10);
                    if let Some(d) = &self.active_note {
                        let max_b = d.parsed.blocks.len().saturating_sub(1);
                        ui.canvas_selected_block = (ui.canvas_selected_block + 5).min(max_b);
                    }
                }
            },
            Action::JumpTop => match ui.focus {
                Focus::Sidebar => {
                    ui.sidebar_selected = 0;
                    ui.sidebar_follow_selected = true;
                }
                Focus::Inspector => ui.inspector_selected = 0,
                Focus::Canvas | Focus::Overlay => {
                    ui.canvas_selected_block = 0;
                    ui.canvas_scroll = 0;
                    ui.canvas_follow_selected = true;
                }
            },
            Action::JumpBottom => match ui.focus {
                Focus::Sidebar => {
                    let len = build_sidebar_entries(self, ui).len();
                    ui.sidebar_selected = len.saturating_sub(1);
                    ui.sidebar_follow_selected = true;
                }
                Focus::Inspector => {
                    if let Some(d) = &self.active_note {
                        ui.inspector_selected = Self::inspector_item_count(d, ui).saturating_sub(1);
                    }
                }
                Focus::Canvas | Focus::Overlay => {
                    if let Some(d) = &self.active_note {
                        ui.canvas_selected_block = d.parsed.blocks.len().saturating_sub(1);
                        ui.canvas_follow_selected = true;
                    }
                }
            },
            _ => {}
        }
    }

    fn handle_activate(&mut self, ui: &mut UiState) {
        match ui.focus {
            Focus::Sidebar => self.activate_sidebar_selected(ui),
            Focus::Canvas => {
                if ui.canvas_mode == CanvasMode::Graph {
                    if let Some(node) = self.graph.nodes.get(ui.graph_selected).cloned() {
                        self.open_note(ui, &node.id, true);
                    }
                } else if let Some(d) = &self.active_note {
                    let block = d.parsed.blocks.get(ui.canvas_selected_block);
                    if block.is_some_and(|block| {
                        matches!(block, NoteBlock::Task { .. }) || block.first_wikilink().is_some()
                    }) {
                        self.dispatch_core(Action::FollowSelectedWikilink, ui);
                    }
                }
            }
            Focus::Inspector => self.activate_inspector_selected(ui),
            Focus::Overlay => {}
        }
    }

    fn handle_preview_scroll(&mut self, action: Action, ui: &mut UiState) {
        let half_page = || {
            let viewport_h = if ui.last_note_content_area.height > 0 {
                ui.last_note_content_area.height as usize
            } else {
                ui.term_height.saturating_sub(2) as usize
            };
            (viewport_h / 2).max(5)
        };
        ui.canvas_follow_selected = false;
        match action {
            Action::PreviewScrollDown => {
                ui.canvas_scroll = ui.canvas_scroll.saturating_add(3);
            }
            Action::PreviewScrollUp => {
                ui.canvas_scroll = ui.canvas_scroll.saturating_sub(3);
            }
            Action::PreviewScrollHalfPageDown => {
                let step = half_page();
                ui.canvas_scroll = ui.canvas_scroll.saturating_add(step);
            }
            Action::PreviewScrollHalfPageUp => {
                let step = half_page();
                ui.canvas_scroll = ui.canvas_scroll.saturating_sub(step);
            }
            _ => {}
        }
    }

    fn handle_leader_action(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::StartLeader(ch) => {
                let scope = ObsidianActionScope::from_ui(ui.focus, ui.canvas_mode);
                if OBSIDIAN_ACTIONS.is_leader(ch, scope) {
                    ui.leader = Some(LeaderState::new(ch, Instant::now()));
                }
            }
            Action::CancelLeader => {
                ui.leader = None;
            }
            Action::LeaderChord(ch) => {
                let Some(leader) = ui.leader.take() else {
                    return;
                };
                let scope = ObsidianActionScope::from_ui(ui.focus, ui.canvas_mode);
                if let Some(id) = OBSIDIAN_ACTIONS.resolve_leader_chord(
                    leader.leader,
                    ch.to_ascii_lowercase(),
                    scope,
                ) {
                    self.dispatch_core(id.to_action(), ui);
                } else {
                    ui.toasts
                        .info(format!("Unknown shortcut: {} {ch}", leader.leader));
                }
            }
            _ => {}
        }
    }

    fn handle_pane_and_tab_action(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::GoSidebar => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.zoomed_pane = None;
                ui.show_sidebar = true;
                ui.sidebar_tab = SidebarTab::Files;
                ui.focus = Focus::Sidebar;
                self.clamp_selections(ui);
            }
            Action::GoNote => {
                ui.drag_selection.clear();
                ui.canvas_mode = CanvasMode::Note;
                ui.focus = Focus::Canvas;
            }
            Action::GoGraph => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                if ui.canvas_mode != CanvasMode::Graph {
                    self.refresh_graph(ui);
                    ui.graph_selected = 0;
                    ui.canvas_mode = CanvasMode::Graph;
                    ui.drag_selection.clear();
                }
                ui.focus = Focus::Canvas;
            }
            Action::GoBacklinks => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.zoomed_pane = None;
                ui.show_inspector = true;
                ui.focus = Focus::Inspector;
                self.clamp_selections(ui);
            }
            Action::ToggleSidebar => {
                ui.zoomed_pane = None;
                ui.show_sidebar = !ui.show_sidebar;
                if !ui.show_sidebar && ui.focus == Focus::Sidebar {
                    ui.focus = Focus::Canvas;
                }
            }
            Action::ToggleInspector => {
                ui.zoomed_pane = None;
                ui.show_inspector = !ui.show_inspector;
                if !ui.show_inspector {
                    if ui.focus == Focus::Inspector {
                        ui.focus = Focus::Canvas;
                    }
                    if ui.prev_focus == Focus::Inspector {
                        ui.prev_focus = Focus::Canvas;
                    }
                }
                self.cfg.show_inspector = ui.show_inspector;
                if let Err(e) = self.cfg.save() {
                    ui.toasts
                        .error(format!("Cannot save Inspector setting: {e}"));
                }
            }
            Action::TogglePageWidth => {
                ui.page_width = ui.page_width.toggle();
                self.cfg.page_width = ui.page_width;
                let _ = self.cfg.save();
            }
            Action::SetSidebarTab(tab) => {
                if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                    return;
                }
                ui.item_drag.cancel();
                ui.zoomed_pane = None;
                ui.sidebar_tab = tab;
                ui.sidebar_selected = 0;
                ui.sidebar_scroll = 0;
                ui.sidebar_follow_selected = true;
                ui.show_sidebar = true;
                ui.focus = Focus::Sidebar;
                self.clamp_selections(ui);
            }
            Action::ClearTagFilter => {
                if ui.item_drag.cancel() {
                    return;
                }
                if ui.zoomed_pane.is_some() {
                    ui.zoomed_pane = None;
                } else if ui.active_tag_filter.is_some() {
                    ui.active_tag_filter = None;
                    ui.sidebar_selected = 0;
                    self.clamp_selections(ui);
                }
            }
            _ => {}
        }
    }

    fn handle_graph_nav_action(&mut self, action: Action, ui: &mut UiState) {
        match action {
            Action::ToggleGraphView => {
                ui.drag_selection.clear();
                ui.canvas_mode = match ui.canvas_mode {
                    CanvasMode::Note => {
                        if ui.inline_editor.is_some() && !self.finish_inline_edit(ui) {
                            return;
                        }
                        self.refresh_graph(ui);
                        ui.graph_selected = 0;
                        ui.focus = Focus::Canvas;
                        CanvasMode::Graph
                    }
                    CanvasMode::Graph => CanvasMode::Note,
                };
            }
            Action::ToggleGraphScope => {
                ui.graph_global = !ui.graph_global;
                ui.graph_selected = 0;
                self.refresh_graph(ui);
            }
            Action::GraphDepthInc => {
                ui.graph_depth = (ui.graph_depth + 1).min(5);
                self.refresh_graph(ui);
            }
            Action::GraphDepthDec => {
                ui.graph_depth = ui.graph_depth.saturating_sub(1).max(1);
                self.refresh_graph(ui);
            }
            Action::GraphZoomIn => {
                ui.graph_sim
                    .zoom_by(crate::ui::graph_view::GRAPH_WHEEL_FACTOR);
            }
            Action::GraphZoomOut => {
                ui.graph_sim
                    .zoom_by(1.0 / crate::ui::graph_view::GRAPH_WHEEL_FACTOR);
            }
            Action::GraphResetView => {
                ui.graph_sim.reset_view(&self.graph);
                ui.toasts.info("Reset graph view");
            }
            Action::GraphTick if ui.canvas_mode == CanvasMode::Graph => {
                ui.graph_sim.step_physics(&self.graph);
            }
            _ => {}
        }
    }
}
