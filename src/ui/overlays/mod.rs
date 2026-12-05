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

use std::borrow::Cow;

use bitefoundry_tui_chrome::wrap_plain_text;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    action::{Action, OBSIDIAN_ACTIONS},
    app::{AppState, UiState},
    hitmap::{ButtonId, HitMap, HitTarget},
    render::truncate_chrome,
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
                // The renderer clamps the offset after wrapping at the current width.
                match action {
                    Action::CloseOverlay | Action::Input('q') | Action::Input('?') => {
                        OverlayOutcome::Close
                    }
                    Action::MoveDown | Action::Input('j') | Action::MouseScrollDown { .. } => {
                        *scroll = scroll.saturating_add(1);
                        OverlayOutcome::Handled
                    }
                    Action::MoveUp | Action::Input('k') | Action::MouseScrollUp { .. } => {
                        *scroll = scroll.saturating_sub(1);
                        OverlayOutcome::Handled
                    }
                    Action::PageDown => {
                        *scroll = scroll.saturating_add(10);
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
                        *scroll = u16::MAX;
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
    use bitefoundry_theme::ThemePickerOutcome;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let outcome = match action {
        Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
        Action::Paste(text) => picker.handle_paste(text),
        _ => {
            let key = match action {
                Action::MoveUp | Action::MouseScrollUp { .. } => {
                    KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)
                }
                Action::MoveDown | Action::MouseScrollDown { .. } => {
                    KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)
                }
                Action::PageUp => KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
                Action::PageDown => KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                Action::CursorHome if !picker.filter_active => {
                    KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)
                }
                Action::CursorEnd if !picker.filter_active => {
                    KeyEvent::new(KeyCode::End, KeyModifiers::NONE)
                }
                Action::Backspace => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
                Action::Activate | Action::OverlaySubmit => {
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
                }
                Action::CloseOverlay => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
                _ => return OverlayOutcome::Handled,
            };
            picker.handle_key(key)
        }
    };

    match outcome {
        ThemePickerOutcome::PreviewChanged(id) => match picker.entry_by_id(&id) {
            Some(e) => OverlayOutcome::Dispatch(Action::PreviewTheme(Box::new(e.tokens.clone()))),
            None => OverlayOutcome::Handled,
        },
        ThemePickerOutcome::Confirmed(id) => match picker.entry_by_id(&id) {
            Some(entry) => OverlayOutcome::CloseAndDispatch(Action::CommitTheme {
                id: entry.id.clone(),
                label: entry.label.clone(),
                tokens: Box::new(entry.tokens.clone()),
            }),
            None => OverlayOutcome::CloseAndDispatch(Action::RevertThemePreview(
                picker.original_entry().map(|e| Box::new(e.tokens.clone())),
            )),
        },
        ThemePickerOutcome::Cancelled { .. } => OverlayOutcome::CloseAndDispatch(
            Action::RevertThemePreview(picker.original_entry().map(|e| Box::new(e.tokens.clone()))),
        ),
        ThemePickerOutcome::FilterChanged | ThemePickerOutcome::None => OverlayOutcome::Handled,
    }
}

pub fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Builds the unwrapped Keyboard Shortcuts Help lines from [`OBSIDIAN_ACTIONS`].
pub fn build_help_lines(ui: &UiState) -> Vec<Line<'static>> {
    build_help_lines_at_width(ui, u16::MAX)
}

fn build_help_lines_at_width(ui: &UiState, width: u16) -> Vec<Line<'static>> {
    let theme = &ui.theme;
    let ascii = ui.icons.is_ascii();
    let width = usize::from(width);
    let indent = 4.min(width / 4);
    let key_style = Style::default()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(theme.fg_primary);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (section, items) in OBSIDIAN_ACTIONS.help_groups() {
        lines.push(Line::from(Span::styled(
            truncate_chrome(&format!("  {section}"), width, ascii),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
        for item in items {
            let keys = truncate_chrome(&item.keys.join(" "), width / 2, ascii);
            let key_w = (width / 2)
                .saturating_sub(indent)
                .min(26)
                .max(keys.width() + 1);
            let desc_x = indent + key_w;
            let label = if ascii {
                Cow::Owned(item.label.replace('·', "|"))
            } else {
                Cow::Borrowed(item.label)
            };
            let mut wrapped = wrap_plain_text(&label, width.saturating_sub(desc_x)).into_iter();
            lines.push(Line::from(vec![
                Span::styled(format!("{:indent$}{keys:<key_w$}", ""), key_style),
                Span::styled(wrapped.next().unwrap_or_default(), desc_style),
            ]));
            lines.extend(wrapped.map(|label| {
                Line::from(Span::styled(format!("{:desc_x$}{label}", ""), desc_style))
            }));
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
    let ascii = ui.icons.is_ascii();
    let rect = centered_rect(
        area,
        area.width.saturating_sub(6).clamp(40, 86),
        area.height.saturating_sub(4).clamp(12, 28),
    );
    bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
    hitmap.add(rect, HitTarget::OverlayBody);

    let tonal = theme.supports_tonal_surfaces() && !ascii;
    let elev_bg = theme.elevated_surface_bg();
    let close_label = if ascii {
        "[x Esc]"
    } else if tonal {
        " ✕ Esc "
    } else {
        "[✕ Esc]"
    };
    let close_w = close_label.width() as u16;
    let raw_title = if ascii {
        "Obsidian Keybindings | j/k Scroll | Esc Close"
    } else {
        "Obsidian Keybindings · j/k Scroll · Esc Close"
    };
    let title_budget = usize::from(rect.width.saturating_sub(close_w + 5));
    let title = truncate_chrome(raw_title, title_budget, ascii);
    let mut fs = bitefoundry_tui_chrome::FrameStyles::from_semantic(&theme.styles);
    fs.ascii = ascii;
    let inner =
        bitefoundry_tui_chrome::draw_elevated_card(frame.buffer_mut(), rect, &title, None, &fs);

    if rect.width > close_w + 4 {
        let close_x = rect.right().saturating_sub(close_w + 1);
        let close_style = if tonal {
            theme.surface_pill_label_style(false)
        } else {
            Style::default().fg(theme.fg).bg(elev_bg)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(close_label, close_style)),
            Rect::new(close_x, rect.y, close_w, 1),
        );
        hitmap.add_line(
            close_x,
            rect.y,
            close_w,
            HitTarget::Button(ButtonId::ConfirmCancel),
        );
    }

    let lines = build_help_lines_at_width(ui, inner.width);

    let max_scroll = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    *scroll = (*scroll).min(max_scroll);

    frame.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), inner);
}
