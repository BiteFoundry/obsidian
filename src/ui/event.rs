//! Terminal keyboard & mouse event -> `Action` translation.

use std::time::Instant;

use bitefoundry_tui_chrome::{
    is_actionable_key, normalize_ime_key, printable_text_char, WHICH_KEY_TIMEOUT,
};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::{
    models::SidebarTab,
    ui::{
        action::Action,
        app::{CanvasMode, Focus, UiState},
        keymap::{KeyCommand, KeyMap},
        overlays::OverlayKind,
    },
};

/// Leader- and zoom-aware key event resolver that handles active `which-key` leader states
/// (including expiry, `Esc` cancel, and Korean 2-beolsik IME chord normalization) and `Esc`
/// unzoom before falling back to [`key_to_action`].
pub fn resolve_key_with_leader(key: KeyEvent, ui: &mut UiState) -> Option<Action> {
    if !is_actionable_key(key) {
        return None;
    }

    let text_input = ui.is_text_input_active();
    // A committed mouse selection owns `Ctrl+C` / `y` (copy, never quit) and `Esc` (clear).
    if ui.overlay.is_none() && ui.drag_selection.has_selection() {
        let norm = normalize_ime_key(key);
        let ctrl = norm.modifiers.contains(KeyModifiers::CONTROL);
        let alt = norm.modifiers.contains(KeyModifiers::ALT);
        match norm.code {
            KeyCode::Char('c' | 'C') if ctrl && !alt => {
                return Some(Action::CopySelectionOrMarkdown)
            }
            KeyCode::Char('y') if !ctrl && !alt && !text_input => {
                return Some(Action::CopySelectionOrMarkdown);
            }
            KeyCode::Esc => return Some(Action::CancelDragDrop),
            _ => {}
        }
    }
    let now = Instant::now();
    if let Some(leader) = ui.leader {
        if leader.is_expired(now, WHICH_KEY_TIMEOUT) || ui.overlay.is_some() || text_input {
            ui.leader = None;
        } else {
            let norm = normalize_ime_key(key);
            if norm.code == KeyCode::Esc {
                return Some(Action::CancelLeader);
            }
            if matches!(norm.code, KeyCode::Char('c' | 'C' | 'q' | 'Q'))
                && norm.modifiers.contains(KeyModifiers::CONTROL)
                && !norm.modifiers.contains(KeyModifiers::ALT)
            {
                ui.leader = None;
                return Some(Action::QuitConfirm);
            }
            let has_ctrl_or_alt = norm
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            if !has_ctrl_or_alt {
                if let KeyCode::Char(ch) = norm.code {
                    return Some(Action::LeaderChord(ch));
                }
            }
            // Non-chord key dismisses the pending leader and falls through normally.
            ui.leader = None;
        }
    }

    // `Esc` cancels an engaged sidebar drag-and-drop gesture before pane unzoom or filters.
    if ui.overlay.is_none() && ui.item_drag.is_engaged() && key.code == KeyCode::Esc {
        return Some(Action::CancelDragDrop);
    }

    // `Esc` exits pane zoom before exiting Graph View or clearing filters when no overlay,
    // leader, or inline text editor is active.
    if ui.overlay.is_none() && !text_input && ui.zoomed_pane.is_some() && key.code == KeyCode::Esc {
        return Some(Action::ToggleZoom);
    }

    let effective_focus = if ui.overlay.is_some() {
        Focus::Overlay
    } else {
        ui.focus
    };
    key_to_action(key, effective_focus, ui.canvas_mode, &ui.keymap, text_input)
}

pub fn key_to_action(
    key: KeyEvent,
    focus: Focus,
    canvas_mode: CanvasMode,
    keymap: &KeyMap,
    text_input: bool,
) -> Option<Action> {
    if !is_actionable_key(key) {
        return None;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    // Normalize Korean 2-beolsik Hangul jamo to physical QWERTY keys in command mode and
    // single-modifier shortcuts (Ctrl+X / Alt+X), NEVER during plain text typing or AltGr.
    let key = if !text_input || (ctrl ^ alt) {
        normalize_ime_key(key)
    } else {
        key
    };

    // Always allow Ctrl+C / Ctrl+Q to trigger quit confirmation, even inside overlays.
    if ctrl
        && !alt
        && matches!(
            key.code,
            KeyCode::Char('c') | KeyCode::Char('C') | KeyCode::Char('q') | KeyCode::Char('Q')
        )
    {
        return Some(Action::QuitConfirm);
    }

    // Always allow Alt+M to toggle terminal mouse capture (even inside overlays or inline editor).
    if alt && !ctrl && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
        return Some(Action::ToggleMouseCapture);
    }

    // Route overlay keys BEFORE the global keymap so modal shortcuts (`y`, `G`, `?`, `.`, `q`, etc.)
    // are never intercepted by workspace commands.
    if focus == Focus::Overlay {
        if (ctrl && !alt && key.code == KeyCode::Enter)
            || (alt && !ctrl && key.code == KeyCode::Enter)
            || (ctrl && !alt && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
        {
            return Some(Action::OverlaySubmit);
        }
        if ctrl && !alt {
            match key.code {
                KeyCode::Char('z') | KeyCode::Char('Z') => return Some(Action::Undo),
                KeyCode::Char('y') | KeyCode::Char('Y') => return Some(Action::Redo),
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    return Some(Action::RequestExternalEditor);
                }
                KeyCode::Char('v') | KeyCode::Char('V') => {
                    return Some(Action::PasteClipboard);
                }
                KeyCode::Char('d') | KeyCode::Char('D') if !text_input => {
                    return Some(Action::PageDown);
                }
                KeyCode::Char('u') | KeyCode::Char('U') if !text_input => {
                    return Some(Action::PageUp);
                }
                _ => {}
            }
        }
        return match key.code {
            KeyCode::Esc => Some(Action::CloseOverlay),
            KeyCode::Enter if shift => Some(Action::Newline),
            KeyCode::Enter => Some(Action::Activate),
            KeyCode::Tab => Some(Action::Tab),
            KeyCode::BackTab => Some(Action::PrevFocus),
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Delete => Some(Action::Delete),
            KeyCode::Up => Some(Action::MoveUp),
            KeyCode::Down => Some(Action::MoveDown),
            KeyCode::Left => Some(Action::CursorLeft),
            KeyCode::Right => Some(Action::CursorRight),
            KeyCode::Home => Some(Action::CursorHome),
            KeyCode::End => Some(Action::CursorEnd),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => printable_text_char(key).map(Action::Input),
        };
    }

    // S2.2 List-focus preview scroll: from Sidebar/Inspector panes, `Shift+J`/`Shift+K` (+3/-3)
    // and `Ctrl+D`/`Ctrl+U` (+half-page/-half-page) scroll the note preview directly without
    // moving focus (including Korean 2-beolsik IME via `normalize_ime_key` above).
    if matches!(focus, Focus::Sidebar | Focus::Inspector) && !text_input {
        if ctrl && !alt {
            match key.code {
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    return Some(Action::PreviewScrollHalfPageDown);
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    return Some(Action::PreviewScrollHalfPageUp);
                }
                _ => {}
            }
        }
        if !ctrl && !alt {
            match key.code {
                KeyCode::Char('J') => return Some(Action::PreviewScrollDown),
                KeyCode::Char('K') => return Some(Action::PreviewScrollUp),
                _ => {}
            }
        }
    }

    // Graph View specific shortcuts when viewing Knowledge Graph in Canvas.
    // Handled before global keymap so `r` resets the graph view (instead of RefreshAll)
    // and `[` / `]` adjust hop depth cleanly without clashing with zoom (`+`/`-`).
    // `z`/`Z` fall through to global pane zoom (`ToggleZoom`).
    if canvas_mode == CanvasMode::Graph && focus == Focus::Canvas && !text_input && !ctrl && !alt {
        match key.code {
            KeyCode::Char('l') | KeyCode::Char('L') => return Some(Action::ToggleGraphScope),
            KeyCode::Char('+') | KeyCode::Char('=') => return Some(Action::GraphZoomIn),
            KeyCode::Char('-') | KeyCode::Char('_') => return Some(Action::GraphZoomOut),
            KeyCode::Char(']') => return Some(Action::GraphDepthInc),
            KeyCode::Char('[') => return Some(Action::GraphDepthDec),
            KeyCode::Char('r') | KeyCode::Char('R') | KeyCode::Char('0') => {
                return Some(Action::GraphResetView);
            }
            KeyCode::Esc => return Some(Action::ToggleGraphView),
            _ => {}
        }
    }

    if let Some(cmd) = keymap.resolve_global(&key, text_input) {
        return Some(match cmd {
            KeyCommand::Quit => Action::QuitConfirm,
            KeyCommand::QuickSwitcher => Action::OpenOverlay(OverlayKind::QuickSwitcher),
            KeyCommand::VaultSwitcher => Action::OpenOverlay(OverlayKind::VaultSwitcher),
            KeyCommand::Settings => Action::OpenOverlay(OverlayKind::Settings),
            KeyCommand::ThemePicker => Action::OpenOverlay(OverlayKind::ThemePicker),
            KeyCommand::Help => Action::OpenOverlay(OverlayKind::Help),
            KeyCommand::Refresh => Action::RefreshAll,
            KeyCommand::ToggleZoom => Action::ToggleZoom,
            KeyCommand::ToggleSidebar => Action::ToggleSidebar,
            KeyCommand::ToggleInspector => Action::ToggleInspector,
            KeyCommand::ToggleGraph => Action::ToggleGraphView,
            KeyCommand::JumpBottom => Action::JumpBottom,
            KeyCommand::StartLeader(ch) => Action::StartLeader(ch),
            KeyCommand::OpenDaily => Action::OpenDailyNote,
            KeyCommand::ToggleWidth => Action::TogglePageWidth,
            KeyCommand::ToggleBookmark => Action::ToggleBookmark,
            KeyCommand::QuickAppend => Action::OpenQuickAppend,
            KeyCommand::EditNote => Action::OpenNoteEditor,
            KeyCommand::EditExternal => Action::RequestExternalEditor,
            KeyCommand::NewNote => Action::OpenNewNoteModal,
            KeyCommand::DeleteNote => Action::ConfirmDeleteNote,
            KeyCommand::OpenFilePicker => Action::OpenFilePicker,
            KeyCommand::OpenContextMenu => Action::OpenContextMenuKeyboard,
            KeyCommand::OpenLinkExtractor => Action::OpenLinkExtractor,
            KeyCommand::ToggleShowLinkUrls => Action::ToggleShowLinkUrls,
            KeyCommand::OpenImagePreview => Action::OpenImagePreview,
            KeyCommand::OpenHtmlPreview => Action::OpenHtmlPreview,
            KeyCommand::CopySelection => Action::CopySelectionOrMarkdown,
            KeyCommand::PasteClipboard => Action::PasteClipboard,
            KeyCommand::NavigateBack => Action::NavigateBack,
            KeyCommand::SmoothScrollDown => Action::PageDown,
            KeyCommand::SmoothScrollUp => Action::PageUp,
            KeyCommand::ToggleMouseCapture => Action::ToggleMouseCapture,
        });
    }

    // In-place inline note editor key routing: typing/editing keys go straight to the inline editor
    if text_input {
        if ctrl && !alt {
            match key.code {
                KeyCode::Char('s') | KeyCode::Char('S') => return Some(Action::SaveInlineEdit),
                KeyCode::Char('m') | KeyCode::Char('M') => return Some(Action::ToggleEditorMode),
                KeyCode::Char('z') | KeyCode::Char('Z') => return Some(Action::Undo),
                KeyCode::Char('y') | KeyCode::Char('Y') => return Some(Action::Redo),
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    return Some(Action::RequestExternalEditor);
                }
                KeyCode::Char('v') | KeyCode::Char('V') => {
                    return Some(Action::PasteClipboard);
                }
                _ => {}
            }
        }
        return match key.code {
            KeyCode::Esc => Some(Action::FinishInlineEdit),
            KeyCode::Enter => Some(Action::Newline),
            KeyCode::Tab => Some(Action::Tab),
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Delete => Some(Action::Delete),
            KeyCode::Up => Some(Action::CursorUp),
            KeyCode::Down => Some(Action::CursorDown),
            KeyCode::Left => Some(Action::CursorLeft),
            KeyCode::Right => Some(Action::CursorRight),
            KeyCode::Home => Some(Action::CursorHome),
            KeyCode::End => Some(Action::CursorEnd),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => printable_text_char(key).map(Action::Input),
        };
    }

    // Sidebar tab number keys `1`..`5`
    if !ctrl && !alt {
        match key.code {
            KeyCode::Char('1') => return Some(Action::SetSidebarTab(SidebarTab::Files)),
            KeyCode::Char('2') => return Some(Action::SetSidebarTab(SidebarTab::Tags)),
            KeyCode::Char('3') => return Some(Action::SetSidebarTab(SidebarTab::Bookmarks)),
            KeyCode::Char('4') => return Some(Action::SetSidebarTab(SidebarTab::Outline)),
            KeyCode::Char('5') => return Some(Action::SetSidebarTab(SidebarTab::Tasks)),
            _ => {}
        }
    }

    match key.code {
        KeyCode::Tab => Some(Action::NextFocus),
        KeyCode::BackTab => Some(Action::PrevFocus),
        KeyCode::Up | KeyCode::Char('k') => Some(Action::MoveUp),
        KeyCode::Down | KeyCode::Char('j') => Some(Action::MoveDown),
        KeyCode::Left => Some(Action::MoveLeft),
        KeyCode::Right => Some(Action::MoveRight),
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::Home => Some(Action::JumpTop),
        KeyCode::End => Some(Action::JumpBottom),
        KeyCode::Enter => Some(Action::Activate),
        KeyCode::Char(' ') | KeyCode::Char('x') => Some(Action::ToggleSelectedTask),
        KeyCode::Backspace => Some(Action::NavigateBack),
        KeyCode::Esc => Some(Action::ClearTagFilter),
        _ => None,
    }
}

pub fn mouse_to_action(mouse: MouseEvent) -> Option<Action> {
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if mouse.modifiers.contains(KeyModifiers::ALT) {
                Some(Action::MouseAltClick {
                    col: mouse.column,
                    row: mouse.row,
                })
            } else {
                Some(Action::MouseClick {
                    col: mouse.column,
                    row: mouse.row,
                })
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => Some(Action::MouseDrag {
            col: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Up(MouseButton::Left) => Some(Action::MouseUp {
            col: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Moved => Some(Action::MouseMove {
            col: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::Down(MouseButton::Right) => Some(Action::OpenContextMenu {
            col: mouse.column,
            row: mouse.row,
        }),
        MouseEventKind::ScrollUp => {
            if mouse.modifiers.contains(KeyModifiers::CONTROL) {
                Some(Action::MouseCtrlScrollUp {
                    col: mouse.column,
                    row: mouse.row,
                })
            } else {
                Some(Action::MouseScrollUp {
                    col: mouse.column,
                    row: mouse.row,
                })
            }
        }
        MouseEventKind::ScrollDown => {
            if mouse.modifiers.contains(KeyModifiers::CONTROL) {
                Some(Action::MouseCtrlScrollDown {
                    col: mouse.column,
                    row: mouse.row,
                })
            } else {
                Some(Action::MouseScrollDown {
                    col: mouse.column,
                    row: mouse.row,
                })
            }
        }
        _ => None,
    }
}

fn is_hover_sensitive(target: Option<crate::ui::hitmap::HitTarget>) -> bool {
    use crate::ui::hitmap::{ButtonId, HitTarget};
    matches!(
        target,
        Some(
            HitTarget::PaneDivider(_)
                | HitTarget::Scrollbar { .. }
                | HitTarget::Button(
                    ButtonId::ImagePrev
                        | ButtonId::ImageNext
                        | ButtonId::ImageZoomOut
                        | ButtonId::ImageZoomIn
                        | ButtonId::ImageFit
                        | ButtonId::ImageProtocol
                        | ButtonId::ConfirmCancel
                )
        )
    )
}

/// Handles a single crossterm event, returning `(break_coalesce, state_changed)`.
pub(crate) fn handle_crossterm_event(
    ev: ratatui::crossterm::event::Event,
    app: &mut crate::ui::app::AppState,
    ui: &mut UiState,
    resized_to: &mut Option<(u16, u16)>,
) -> (bool, bool) {
    use ratatui::crossterm::event::Event as CrosstermEvent;
    match ev {
        CrosstermEvent::Key(key) => match resolve_key_with_leader(key, ui) {
            Some(act) => {
                app.dispatch(act, ui);
                (false, true)
            }
            None => (false, false),
        },
        CrosstermEvent::Mouse(_) if !ui.hover.capture_enabled => (false, false),
        CrosstermEvent::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => {
            let prev_pos = ui.hover.pos;
            if !ui.hover.set_coords(mouse.column, mouse.row) {
                return (false, false);
            }
            let prev_graph = ui.graph_sim.hovered_node;
            let prev_picker = ui.theme_picker_hover;
            let prev_hit = prev_pos.and_then(|p| ui.last_hitmap.hit(p.y, p.x));
            let new_hit = ui.last_hitmap.hit(mouse.row, mouse.column);
            let prev_in = prev_pos.is_some_and(|p| ui.last_canvas_pane_area.contains(p));
            let new_in = ui
                .last_canvas_pane_area
                .contains(ratatui::layout::Position::new(mouse.column, mouse.row));
            if let Some(act) = mouse_to_action(mouse) {
                app.dispatch(act, ui);
            }
            let changed = ui.graph_sim.hovered_node != prev_graph
                || ui.theme_picker_hover != prev_picker
                || (prev_hit != new_hit
                    && (is_hover_sensitive(prev_hit) || is_hover_sensitive(new_hit)))
                || (ui.overlay.is_none()
                    && ui.canvas_mode == CanvasMode::Note
                    && prev_in != new_in);
            (false, changed)
        }
        CrosstermEvent::Mouse(mouse) => match mouse_to_action(mouse) {
            Some(act) => {
                app.dispatch(act, ui);
                (true, true)
            }
            None => (false, false),
        },
        CrosstermEvent::Paste(pasted) if ui.is_text_input_active() => {
            app.dispatch(Action::Paste(pasted), ui);
            (false, true)
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            *resized_to = Some((w, h));
            (true, true)
        }
        _ => (false, false),
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyEventKind;

    use super::*;

    #[test]
    fn key_to_action_filters_release_and_accepts_repeat() {
        let km = KeyMap;
        let rel = KeyEvent::new_with_kind(
            KeyCode::Char('j'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert_eq!(
            key_to_action(rel, Focus::Canvas, CanvasMode::Note, &km, false),
            None
        );

        let rep =
            KeyEvent::new_with_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat);
        assert_eq!(
            key_to_action(rep, Focus::Canvas, CanvasMode::Note, &km, false),
            Some(Action::MoveDown)
        );
    }

    #[test]
    fn key_to_action_normalizes_korean_ime_in_command_mode_only() {
        let km = KeyMap;

        // Command mode: 2-beolsik Hangul jamo maps to physical QWERTY shortcuts
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('ㅂ'), KeyModifiers::NONE),
                Focus::Canvas,
                CanvasMode::Note,
                &km,
                false,
            ),
            Some(Action::QuitConfirm)
        );
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::NONE),
                Focus::Canvas,
                CanvasMode::Note,
                &km,
                false,
            ),
            Some(Action::MoveDown)
        );
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('ㅅ'), KeyModifiers::CONTROL),
                Focus::Canvas,
                CanvasMode::Note,
                &km,
                false,
            ),
            Some(Action::OpenOverlay(OverlayKind::ThemePicker))
        );
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('ㅡ'), KeyModifiers::ALT),
                Focus::Canvas,
                CanvasMode::Note,
                &km,
                true,
            ),
            Some(Action::ToggleMouseCapture)
        );

        // Text input: Hangul jamo & composed syllables are preserved verbatim
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('ㅂ'), KeyModifiers::NONE),
                Focus::Canvas,
                CanvasMode::Note,
                &km,
                true,
            ),
            Some(Action::Input('ㅂ'))
        );
        assert_eq!(
            key_to_action(
                KeyEvent::new(KeyCode::Char('한'), KeyModifiers::NONE),
                Focus::Overlay,
                CanvasMode::Note,
                &km,
                true,
            ),
            Some(Action::Input('한'))
        );
    }

    #[test]
    fn key_to_action_accepts_windows_altgr_symbols_in_text_inputs() {
        let km = KeyMap;
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;

        for ch in ['@', '€', '{', '}', '[', ']', '\\', ','] {
            assert_eq!(
                key_to_action(
                    KeyEvent::new(KeyCode::Char(ch), altgr),
                    Focus::Canvas,
                    CanvasMode::Note,
                    &km,
                    true,
                ),
                Some(Action::Input(ch)),
                "AltGr `{ch}` must type into inline editor"
            );
            assert_eq!(
                key_to_action(
                    KeyEvent::new(KeyCode::Char(ch), altgr),
                    Focus::Overlay,
                    CanvasMode::Note,
                    &km,
                    true,
                ),
                Some(Action::Input(ch)),
                "AltGr `{ch}` must type into text overlay"
            );
        }
    }
}
