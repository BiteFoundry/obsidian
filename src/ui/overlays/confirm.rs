//! Intentional-friction confirmation modal overlay powered by `bitefoundry_tui_chrome`.
//!
//! - [`ConfirmFriction::Standard`] accepts `Enter` / `y` / `Y` for safe local confirmations
//!   (such as discarding an unsaved conflict draft on quit).
//! - [`ConfirmFriction::DestructiveUppercaseY`] requires uppercase `'Y'` (`Shift+Y` or Korean
//!   `Shift+ㅛ`) for destructive file mutations (moving a note to `.trash/`); `Enter` and
//!   lowercase `'y'` / unshifted `'ㅛ'` are safely ignored.

use bitefoundry_tui_chrome::{render_confirm_modal, ConfirmFriction, ConfirmOutcome, ConfirmSpec};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{ButtonId, HitMap, HitTarget},
    overlays::OverlayOutcome,
};

#[derive(Debug, Clone)]
pub struct ConfirmOverlay {
    pub spec: ConfirmSpec,
    pub on_confirm: Action,
}

impl ConfirmOverlay {
    /// Creates a [`ConfirmFriction::Standard`] confirmation overlay for safe local actions.
    pub fn new(
        title: impl Into<String>,
        message: impl Into<String>,
        _confirm_label: impl Into<String>,
        on_confirm: Action,
    ) -> Self {
        Self {
            spec: ConfirmSpec::standard(title, message),
            on_confirm,
        }
    }

    /// Creates a confirmation overlay directly from a [`ConfirmSpec`].
    pub fn from_spec(spec: ConfirmSpec, on_confirm: Action) -> Self {
        Self { spec, on_confirm }
    }

    /// Creates a [`ConfirmFriction::DestructiveUppercaseY`] confirmation overlay with
    /// structured blast-radius rows for destructive note deletions.
    pub fn destructive(
        title: impl Into<String>,
        summary: impl Into<String>,
        blast_radius: Vec<(String, String)>,
        on_confirm: Action,
    ) -> Self {
        let mut spec = ConfirmSpec::destructive(title, summary);
        for (k, v) in blast_radius {
            spec = spec.with_blast_radius(k, v);
        }
        Self { spec, on_confirm }
    }

    /// Evaluates a raw [`KeyEvent`] directly through [`ConfirmSpec::handle_key`], honoring
    /// Korean 2-beolsik IME normalization and [`ConfirmFriction::DestructiveUppercaseY`].
    pub fn handle_key(&mut self, key: KeyEvent) -> OverlayOutcome {
        match self.spec.handle_key(key) {
            ConfirmOutcome::Confirmed => OverlayOutcome::CloseAndDispatch(self.on_confirm.clone()),
            ConfirmOutcome::Cancelled => OverlayOutcome::Close,
            ConfirmOutcome::Ignored => OverlayOutcome::Handled,
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::Activate | Action::OverlaySubmit => {
                self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            }
            Action::Input(ch) => {
                let mods = if ch.is_ascii_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                self.handle_key(KeyEvent::new(KeyCode::Char(*ch), mods))
            }
            Action::CloseOverlay => {
                self.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            }
            Action::Quit => OverlayOutcome::CloseAndDispatch(Action::Quit),
            Action::QuitConfirm => {
                if matches!(self.on_confirm, Action::ForceQuitDiscard | Action::Quit) {
                    OverlayOutcome::Handled
                } else {
                    OverlayOutcome::NotHandled
                }
            }
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect = render_confirm_modal(frame.buffer_mut(), area, &self.spec, &ui.theme.styles);
        if rect.is_empty() {
            return;
        }
        hitmap.add(rect, HitTarget::OverlayBody);

        if rect.height < 4 || rect.width < 8 {
            return;
        }
        let footer_y = rect.bottom().saturating_sub(2);
        let content_x = rect.x.saturating_add(2);
        let content_w = rect.width.saturating_sub(4);

        let ok_w = match self.spec.friction {
            ConfirmFriction::DestructiveUppercaseY => "[Shift+Y] Confirm".len() as u16,
            ConfirmFriction::Standard => "[Enter/y] Confirm".len() as u16,
        };
        let cancel_w = "[Esc/n] Cancel".len() as u16;
        let gap = 3u16;

        if content_w >= ok_w {
            hitmap.add_line(
                content_x,
                footer_y,
                ok_w.min(content_w),
                HitTarget::Button(ButtonId::ConfirmOk),
            );
        }
        let cancel_x = content_x.saturating_add(ok_w).saturating_add(gap);
        let content_right = content_x.saturating_add(content_w);
        if cancel_x < content_right {
            let avail = content_right.saturating_sub(cancel_x);
            hitmap.add_line(
                cancel_x,
                footer_y,
                cancel_w.min(avail),
                HitTarget::Button(ButtonId::ConfirmCancel),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use ratatui::{backend::TestBackend, Terminal};

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn standard_confirm_accepts_enter_and_y_and_cancels_on_esc_n() {
        let mut ov = ConfirmOverlay::new(
            "Unsaved Conflict Draft",
            "Discard local draft and quit?",
            "Discard & Quit",
            Action::ForceQuitDiscard,
        );
        assert_eq!(ov.spec.friction, ConfirmFriction::Standard);
        assert_eq!(
            ov.handle(&Action::Activate),
            OverlayOutcome::CloseAndDispatch(Action::ForceQuitDiscard)
        );
        assert_eq!(
            ov.handle(&Action::Input('y')),
            OverlayOutcome::CloseAndDispatch(Action::ForceQuitDiscard)
        );
        assert_eq!(ov.handle(&Action::CloseOverlay), OverlayOutcome::Close);
        assert_eq!(ov.handle(&Action::Input('n')), OverlayOutcome::Close);
    }

    #[test]
    fn destructive_confirm_rejects_enter_y_yo_and_accepts_shift_y_and_korean_shift_yo() {
        let mut ov = ConfirmOverlay::destructive(
            "Delete Note",
            "Move this note to .trash/.",
            vec![
                ("Note".to_string(), "Architecture.md".to_string()),
                ("Vault".to_string(), "Acme Second Brain".to_string()),
                (
                    "Action".to_string(),
                    "Move note file to .trash/".to_string(),
                ),
            ],
            Action::DeleteActiveNoteConfirmed,
        );
        assert_eq!(ov.spec.friction, ConfirmFriction::DestructiveUppercaseY);

        // Muscle-memory Enter, lowercase 'y', and unshifted Korean 'ㅛ' MUST be ignored!
        assert_eq!(ov.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(ov.handle(&Action::Input('y')), OverlayOutcome::Handled);
        assert_eq!(
            ov.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );
        assert_eq!(
            ov.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );
        assert_eq!(
            ov.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE)),
            OverlayOutcome::Handled
        );

        // Shift+Y and Korean Shift+ㅛ confirm!
        assert_eq!(
            ov.handle(&Action::Input('Y')),
            OverlayOutcome::CloseAndDispatch(Action::DeleteActiveNoteConfirmed)
        );
        assert_eq!(
            ov.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            OverlayOutcome::CloseAndDispatch(Action::DeleteActiveNoteConfirmed)
        );
        assert_eq!(
            ov.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT)),
            OverlayOutcome::CloseAndDispatch(Action::DeleteActiveNoteConfirmed)
        );

        // Esc / n cancel
        assert_eq!(ov.handle(&Action::CloseOverlay), OverlayOutcome::Close);
        assert_eq!(ov.handle(&Action::Input('n')), OverlayOutcome::Close);
    }

    #[test]
    fn renders_standard_and_destructive_confirm_modals_with_hitmap_targets() {
        let cfg = AppConfig {
            load_failed: true,
            ..AppConfig::default()
        };
        let ui = UiState::from_config(&cfg);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();

        let std_ov = ConfirmOverlay::new(
            "Unsaved Draft",
            "Discard draft?",
            "Discard",
            Action::ForceQuitDiscard,
        );
        let mut hitmap = HitMap::new();
        terminal
            .draw(|f| std_ov.draw(f, f.area(), &ui, &mut hitmap))
            .unwrap();
        let std_text = buffer_text(&terminal);
        assert!(std_text.contains("[Enter/y] Confirm"), "text:\n{std_text}");
        assert!(std_text.contains("[Esc/n] Cancel"), "text:\n{std_text}");
        assert!(hitmap
            .region_of(HitTarget::Button(ButtonId::ConfirmOk))
            .is_some());
        assert!(hitmap
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .is_some());

        let dest_ov = ConfirmOverlay::destructive(
            "Delete Note",
            "Move note to .trash/.",
            vec![
                ("Note".to_string(), "Projects/RFC.md".to_string()),
                ("Backlinks".to_string(), "3 incoming link(s)".to_string()),
            ],
            Action::DeleteActiveNoteConfirmed,
        );
        let mut hitmap2 = HitMap::new();
        terminal
            .draw(|f| dest_ov.draw(f, f.area(), &ui, &mut hitmap2))
            .unwrap();
        let dest_text = buffer_text(&terminal);
        assert!(dest_text.contains("Delete Note"), "text:\n{dest_text}");
        assert!(dest_text.contains("Projects/RFC.md"), "text:\n{dest_text}");
        assert!(
            dest_text.contains("[Shift+Y] Confirm"),
            "text:\n{dest_text}"
        );
        assert!(dest_text.contains("[Esc/n] Cancel"), "text:\n{dest_text}");
        assert!(hitmap2
            .region_of(HitTarget::Button(ButtonId::ConfirmOk))
            .is_some());
        assert!(hitmap2
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .is_some());
    }
}
