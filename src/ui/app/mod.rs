//! Core TUI application state (`AppState`), presentation state (`UiState`), and action dispatcher.

mod actions_media;
mod actions_nav;
mod actions_notes;
mod actions_system;
mod dispatch;
mod editor;
pub(crate) mod media;
mod mouse;
mod navigation;
mod state;
mod sync;

#[cfg(test)]
mod tests;

pub use media::inline_preview_cache_key;
pub use state::{
    AppState, CanvasMode, Focus, OpenIntent, PendingPixelGraphic, SidebarDragPayload,
    SidebarDropTarget, UiState,
};

impl AppState {
    fn save_config(&self, ui: &mut UiState) {
        if let Some(warning) = self.save_config_warning() {
            ui.toasts.warning(warning);
        }
    }

    pub(super) fn save_config_warning(&self) -> Option<String> {
        self.cfg
            .save()
            .err()
            .map(|e| format!("config save failed: {e}"))
    }
}
