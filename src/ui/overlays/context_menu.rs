//! Context Menu Overlay (`.` or right-click), backed by
//! [`bitefoundry_tui_chrome::modals::ContextMenuState`].

use std::ops::{Deref, DerefMut};

use bitefoundry_tui_chrome::{
    modals::{
        render_context_menu, ContextMenuItem as ChromeMenuItem, ContextMenuOutcome,
        ContextMenuState,
    },
    selection_offset,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{HitMap, HitTarget},
    overlays::{OverlayKind, OverlayOutcome},
};

#[derive(Debug, Clone)]
pub struct ContextMenuOverlay {
    pub state: ContextMenuState,
    actions: Vec<Action>,
}

impl Deref for ContextMenuOverlay {
    type Target = ContextMenuState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for ContextMenuOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl ContextMenuOverlay {
    pub fn default_menu(col: u16, row: u16) -> Self {
        let entries: [(&str, &str, Action); 13] = [
            ("Knowledge Graph View", "g r", Action::ToggleGraphView),
            ("Open Today's Daily Note", "D", Action::OpenDailyNote),
            ("Quick Append to Note", "a", Action::OpenQuickAppend),
            ("New Note", "n", Action::OpenNewNoteModal),
            ("Edit Note in Terminal", "e", Action::OpenNoteEditor),
            (
                "Edit in External $EDITOR",
                "Ctrl+E",
                Action::RequestExternalEditor,
            ),
            ("Toggle Bookmark", "b", Action::ToggleBookmark),
            ("Extract Links", "u", Action::OpenLinkExtractor),
            ("Interactive HTML Preview", "H", Action::OpenHtmlPreview),
            ("Attach Local File", "Ctrl+F", Action::OpenFilePicker),
            (
                "Switch Vault",
                "Ctrl+S",
                Action::OpenOverlay(OverlayKind::VaultSwitcher),
            ),
            (
                "Settings & Palettes",
                "Ctrl+,",
                Action::OpenOverlay(OverlayKind::Settings),
            ),
            ("Move Note to .trash/", "X", Action::ConfirmDeleteNote),
        ];
        let items = entries
            .iter()
            .map(|(label, shortcut, _)| ChromeMenuItem::new(*label, Some(shortcut)))
            .collect();
        let actions = entries.into_iter().map(|(_, _, act)| act).collect();
        Self {
            state: ContextMenuState::new("Actions", (col, row), items),
            actions,
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            Action::Input('.') => return OverlayOutcome::Close,
            Action::MouseScrollUp { .. } => {
                if !self.state.items.is_empty() {
                    let cur = self.state.selected.min(self.state.items.len() - 1);
                    self.state.selected = cur.saturating_sub(1);
                }
                return OverlayOutcome::Handled;
            }
            Action::MouseScrollDown { .. } => {
                if !self.state.items.is_empty() {
                    let cur = self.state.selected.min(self.state.items.len() - 1);
                    self.state.selected = (cur + 1).min(self.state.items.len() - 1);
                }
                return OverlayOutcome::Handled;
            }
            _ => {}
        }

        let key = match action {
            Action::CloseOverlay => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Action::MoveUp => KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            Action::MoveDown => KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            Action::Activate | Action::OverlaySubmit => {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            }
            Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
            _ => return OverlayOutcome::Handled,
        };
        match self.state.handle_key(key) {
            ContextMenuOutcome::Selected(idx) => match self.actions.get(idx) {
                Some(act) => OverlayOutcome::CloseAndDispatch(act.clone()),
                None => OverlayOutcome::Close,
            },
            ContextMenuOutcome::Closed => OverlayOutcome::Close,
            ContextMenuOutcome::Handled => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect = render_context_menu(frame.buffer_mut(), area, &self.state, &ui.theme.styles);
        if rect.is_empty() {
            return;
        }
        hitmap.add(rect, HitTarget::OverlayBody);

        let inner = Rect::new(
            rect.x.saturating_add(1),
            rect.y.saturating_add(1),
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        );
        let visible = usize::from(inner.height);
        let total = self.state.items.len();
        if visible == 0 || total == 0 {
            return;
        }
        let sel = self.state.selected.min(total - 1);
        let skip = selection_offset(sel, total, visible, 0);
        for row in 0..visible.min(total.saturating_sub(skip)) {
            hitmap.add_line(
                inner.x,
                inner.y + row as u16,
                inner.width,
                HitTarget::OverlayItem { index: skip + row },
            );
        }
    }
}
