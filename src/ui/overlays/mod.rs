//! Modal overlays for the Obsidian Terminal UI.

pub mod confirm;
pub mod context_menu;
pub mod file_picker;
pub mod html_preview;
pub mod image_preview;
pub mod links;
pub mod note_form;
pub mod quick_switcher;
pub mod settings;
pub mod vault_switcher;

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame,
};

use crate::ui::{
    action::{Action, OBSIDIAN_ACTIONS},
    app::{AppState, UiState},
    hitmap::{ButtonId, HitMap, HitTarget},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    QuickSwitcher,
    VaultSwitcher,
    Settings,
    ThemePicker,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayOutcome {
    Handled,
    NotHandled,
    Close,
    Dispatch(Action),
    CloseAndDispatch(Action),
}

#[derive(Debug)]
pub enum Overlay {
    QuickSwitcher(quick_switcher::QuickSwitcherOverlay),
    VaultSwitcher(vault_switcher::VaultSwitcherOverlay),
    Settings(settings::SettingsOverlay),
    ThemePicker(Box<bitefoundry_theme::ThemePickerState>),
    LinkExtractor(links::LinkExtractorOverlay),
    FilePicker(file_picker::FilePickerOverlay),
    ImagePreview(image_preview::ImagePreviewOverlay),
    HtmlPreview(html_preview::HtmlPreviewOverlay),
    NoteForm(note_form::NoteFormOverlay),
    Confirm(confirm::ConfirmOverlay),
    ContextMenu(context_menu::ContextMenuOverlay),
    Help { scroll: u16 },
}

impl Overlay {
    pub fn is_text_input(&self) -> bool {
        match self {
            Self::QuickSwitcher(_) | Self::NoteForm(_) | Self::FilePicker(_) => true,
            Self::HtmlPreview(ov) => ov.is_editing_input(),
            Self::ThemePicker(picker) => picker.filter_active,
            _ => false,
        }
    }

    pub fn handle(&mut self, action: &Action, app: &AppState) -> OverlayOutcome {
        match self {
            Self::QuickSwitcher(ov) => ov.handle(action, app),
            Self::VaultSwitcher(ov) => ov.handle(action, app),
            Self::Settings(ov) => ov.handle(action),
            Self::ThemePicker(picker) => handle_theme_picker(picker, action),
            Self::LinkExtractor(ov) => ov.handle(action),
            Self::FilePicker(ov) => ov.handle(action),
            Self::ImagePreview(ov) => ov.handle(action),
            Self::HtmlPreview(ov) => ov.handle(action),
            Self::NoteForm(ov) => ov.handle(action),
            Self::Confirm(ov) => ov.handle(action),
            Self::ContextMenu(ov) => ov.handle(action),
            Self::Help { scroll } => {
                let max_cap = help_total_lines().saturating_sub(1).min(u16::MAX as usize) as u16;
                match action {
                    Action::CloseOverlay | Action::Input('q') | Action::Input('?') => {
                        OverlayOutcome::Close
                    }
                    Action::MoveDown | Action::Input('j') | Action::MouseScrollDown { .. } => {
                        *scroll = scroll.saturating_add(1).min(max_cap);
                        OverlayOutcome::Handled
                    }
                    Action::MoveUp | Action::Input('k') | Action::MouseScrollUp { .. } => {
                        *scroll = scroll.saturating_sub(1);
                        OverlayOutcome::Handled
                    }
                    Action::PageDown => {
                        *scroll = scroll.saturating_add(10).min(max_cap);
                        OverlayOutcome::Handled
                    }
                    Action::PageUp => {
                        *scroll = scroll.saturating_sub(10);
                        OverlayOutcome::Handled
                    }
                    Action::CursorHome | Action::JumpTop | Action::Input('g') => {
                        *scroll = 0;
                        OverlayOutcome::Handled
                    }
                    Action::CursorEnd | Action::JumpBottom | Action::Input('G') => {
                        *scroll = max_cap;
                        OverlayOutcome::Handled
                    }
                    Action::Quit | Action::QuitConfirm => OverlayOutcome::NotHandled,
                    _ => OverlayOutcome::Handled,
                }
            }
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        match self {
            Self::QuickSwitcher(ov) => ov.draw(frame, area, app, ui, hitmap),
            Self::VaultSwitcher(ov) => ov.draw(frame, area, app, ui, hitmap),
            Self::Settings(ov) => ov.draw(frame, area, app, ui, hitmap),
            Self::ThemePicker(picker) => {
                let layout = bitefoundry_theme::draw_theme_picker_layout(
                    frame,
                    area,
                    picker,
                    &ui.theme.to_tokens(),
                    ui.theme_picker_hover,
                );
                hitmap.add(layout.modal_area, HitTarget::OverlayBody);
                ui.theme_picker_layout = layout;
            }
            Self::LinkExtractor(ov) => ov.draw(frame, area, ui, hitmap),
            Self::FilePicker(ov) => ov.draw(frame, area, ui, hitmap),
            Self::ImagePreview(ov) => ov.draw(frame, area, app, ui, hitmap),
            Self::HtmlPreview(ov) => ov.draw(frame, area, app.graphics_caps, ui, hitmap),
            Self::NoteForm(ov) => ov.draw(frame, area, ui, hitmap),
            Self::Confirm(ov) => ov.draw(frame, area, ui, hitmap),
            Self::ContextMenu(ov) => ov.draw(frame, area, ui, hitmap),
            Self::Help { scroll } => draw_help_overlay(frame, area, ui, hitmap, scroll),
        }
    }
}

fn handle_theme_picker(
    picker: &mut bitefoundry_theme::ThemePickerState,
    action: &Action,
) -> OverlayOutcome {
    let preview_outcome = |entry: Option<&bitefoundry_theme::ThemeEntry>| match entry {
        Some(e) => OverlayOutcome::Dispatch(Action::PreviewTheme(Box::new(e.tokens.clone()))),
        None => OverlayOutcome::Handled,
    };

    match action {
        Action::Quit | Action::QuitConfirm => OverlayOutcome::NotHandled,
        Action::MoveUp | Action::MouseScrollUp { .. } => preview_outcome(picker.move_up()),
        Action::MoveDown | Action::MouseScrollDown { .. } => preview_outcome(picker.move_down()),
        Action::Input('k') if !picker.filter_active => preview_outcome(picker.move_up()),
        Action::Input('j') if !picker.filter_active => preview_outcome(picker.move_down()),
        Action::PageUp => preview_outcome(picker.page_up(8)),
        Action::PageDown => preview_outcome(picker.page_down(8)),
        Action::CursorHome if !picker.filter_active => {
            preview_outcome(picker.page_up(picker.filtered.len().max(1)))
        }
        Action::CursorEnd if !picker.filter_active => {
            preview_outcome(picker.page_down(picker.filtered.len().max(1)))
        }
        Action::Input('/') if !picker.filter_active => {
            picker.filter_active = true;
            OverlayOutcome::Handled
        }
        Action::Backspace if picker.filter_active || !picker.query.is_empty() => {
            preview_outcome(picker.pop_filter_char())
        }
        Action::Input(ch) if picker.filter_active || !ch.is_control() => {
            preview_outcome(picker.push_filter_char(*ch))
        }
        Action::Paste(text) => {
            let mut last_applied = false;
            for ch in text.chars() {
                if ch != '\r' && ch != '\n' && !ch.is_control() {
                    picker.push_filter_char(ch);
                    last_applied = true;
                }
            }
            if last_applied {
                preview_outcome(picker.selected_entry())
            } else {
                OverlayOutcome::Handled
            }
        }
        Action::Activate | Action::OverlaySubmit => {
            if let Some(entry) = picker.confirm() {
                OverlayOutcome::CloseAndDispatch(Action::CommitTheme {
                    id: entry.id.clone(),
                    label: entry.label.clone(),
                    tokens: Box::new(entry.tokens.clone()),
                })
            } else {
                OverlayOutcome::CloseAndDispatch(Action::RevertThemePreview(
                    picker.original_entry().map(|e| Box::new(e.tokens.clone())),
                ))
            }
        }
        Action::CloseOverlay => {
            if picker.filter_active || !picker.query.is_empty() {
                preview_outcome(picker.clear_filter())
            } else {
                OverlayOutcome::CloseAndDispatch(Action::RevertThemePreview(
                    picker.original_entry().map(|e| Box::new(e.tokens.clone())),
                ))
            }
        }
        _ => OverlayOutcome::Handled,
    }
}

fn help_total_lines() -> usize {
    OBSIDIAN_ACTIONS
        .help_groups()
        .iter()
        .map(|(_, items)| items.len() + 2)
        .sum()
}

pub fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Builds the formatted lines rendered inside the `?` Keyboard Shortcuts Help overlay
/// directly from [`OBSIDIAN_ACTIONS`].
pub fn build_help_lines(ui: &UiState) -> Vec<Line<'static>> {
    let theme = &ui.theme;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (section, items) in OBSIDIAN_ACTIONS.help_groups() {
        lines.push(Line::from(Span::styled(
            format!("  {section}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
        for item in items {
            let keys = item.keys.join(" ");
            lines.push(Line::from(vec![
                Span::styled(
                    format!("    {keys:<26}"),
                    Style::default()
                        .fg(theme.accent_soft)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    item.label.to_string(),
                    Style::default().fg(theme.fg_primary),
                ),
            ]));
        }
        lines.push(Line::from(""));
    }
    lines
}

pub fn draw_help_overlay(
    frame: &mut Frame,
    area: Rect,
    ui: &UiState,
    hitmap: &mut HitMap,
    scroll: &mut u16,
) {
    let theme = &ui.theme;
    let rect = centered_rect(
        area,
        area.width.saturating_sub(6).clamp(40, 86),
        area.height.saturating_sub(4).clamp(12, 28),
    );
    bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
    hitmap.add(rect, HitTarget::OverlayBody);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(Style::default().bg(theme.bg_elevated).fg(theme.fg))
        .border_style(theme.border_style(true))
        .title(Line::from(Span::styled(
            " Obsidian Keybindings · j/k Scroll · Esc Close ",
            theme.title(true),
        )));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let close_label = "[✕ Esc]";
    let close_w = unicode_width::UnicodeWidthStr::width(close_label) as u16;
    if rect.width > close_w + 4 {
        let close_x = rect.right().saturating_sub(close_w + 1);
        frame.render_widget(
            Paragraph::new(Span::styled(
                close_label,
                Style::default().fg(theme.fg).bg(theme.bg_elevated),
            )),
            Rect::new(close_x, rect.y, close_w, 1),
        );
        hitmap.add_line(
            close_x,
            rect.y,
            close_w,
            HitTarget::Button(ButtonId::ConfirmCancel),
        );
    }

    let lines = build_help_lines(ui);

    let max_scroll = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    *scroll = (*scroll).min(max_scroll);

    frame.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), inner);
}
