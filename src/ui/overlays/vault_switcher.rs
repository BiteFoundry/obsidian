//! Vault Switcher Overlay (`Ctrl+S`): switch across all auto-discovered & registered Obsidian vaults.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::ui::{
    action::Action,
    app::{AppState, UiState},
    chrome::{selection_offset, truncate_width},
    hitmap::{HitMap, HitTarget},
    overlays::{centered_rect, OverlayOutcome},
};

#[derive(Debug, Clone, Default)]
pub struct VaultSwitcherOverlay {
    pub selected: usize,
}

impl VaultSwitcherOverlay {
    pub fn new(app: &AppState) -> Self {
        let idx = app
            .vaults
            .iter()
            .position(|v| v.id == app.active_vault.id)
            .unwrap_or(0);
        Self { selected: idx }
    }

    pub fn handle(&mut self, action: &Action, app: &AppState) -> OverlayOutcome {
        let len = app.vaults.len();
        match action {
            Action::CloseOverlay | Action::Input('q') => OverlayOutcome::Close,
            Action::Quit | Action::QuitConfirm => OverlayOutcome::NotHandled,
            Action::MoveUp | Action::Input('k') => {
                if len > 0 {
                    self.selected = (self.selected + len - 1) % len;
                }
                OverlayOutcome::Handled
            }
            Action::MoveDown | Action::Input('j') => {
                if len > 0 {
                    self.selected = (self.selected + 1) % len;
                }
                OverlayOutcome::Handled
            }
            Action::MouseScrollUp { .. } => {
                if len > 0 {
                    let cur = self.selected.min(len - 1);
                    self.selected = cur.saturating_sub(1);
                }
                OverlayOutcome::Handled
            }
            Action::MouseScrollDown { .. } => {
                if len > 0 {
                    let cur = self.selected.min(len - 1);
                    self.selected = (cur + 1).min(len - 1);
                }
                OverlayOutcome::Handled
            }
            Action::Activate | Action::OverlaySubmit => {
                if let Some(v) = app.vaults.get(self.selected) {
                    OverlayOutcome::CloseAndDispatch(Action::SwitchVault(v.id.clone()))
                } else {
                    OverlayOutcome::Close
                }
            }
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let theme = &ui.theme;
        let rect = centered_rect(
            area,
            area.width.saturating_sub(10).clamp(40, 76),
            (app.vaults.len() as u16 + 5).clamp(8, 18),
        );
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
        hitmap.add(rect, HitTarget::OverlayBody);

        let title = format!(
            "Switch Vault ({}) · Enter Open · Esc Close",
            app.vaults.len()
        );
        let mut fs = bitefoundry_tui_chrome::FrameStyles::from_semantic(&theme.styles);
        fs.ascii = ui.icons.is_ascii();
        let inner =
            bitefoundry_tui_chrome::draw_elevated_card(frame.buffer_mut(), rect, &title, None, &fs);

        let visible = inner.height as usize;
        if visible == 0 || app.vaults.is_empty() {
            return;
        }
        let sel = self.selected.min(app.vaults.len() - 1);
        let offset = selection_offset(sel, visible, app.vaults.len());

        for (row, (idx, v)) in app
            .vaults
            .iter()
            .enumerate()
            .skip(offset)
            .take(visible)
            .enumerate()
        {
            let y = inner.y + row as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let is_sel = idx == sel;
            let is_active = v.id == app.active_vault.id;
            let badge = if v.discovered { "auto" } else { "local" };
            let line = Line::from(vec![
                Span::styled(
                    if is_sel { " ▸ " } else { "   " },
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if is_active { "◆ " } else { "◇ " },
                    Style::default().fg(if is_active {
                        theme.accent
                    } else {
                        theme.fg_muted
                    }),
                ),
                Span::styled(
                    truncate_width(v.display_name(), 24),
                    Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(if is_sel || is_active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(format!("  [{badge}]  "), theme.tag_pill_style()),
                Span::styled(
                    truncate_width(
                        &v.path.to_string_lossy(),
                        (inner.width as usize).saturating_sub(42),
                    ),
                    theme.muted_style(),
                ),
            ]);
            frame.render_widget(
                Paragraph::new(line).style(if is_sel {
                    theme.selection()
                } else {
                    Style::default().bg(theme.elevated_surface_bg())
                }),
                row_rect,
            );
            hitmap.add(row_rect, HitTarget::OverlayItem { index: idx });
        }
    }
}
