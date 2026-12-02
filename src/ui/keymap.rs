//! Obsidian-native keyboard shortcuts table (`KeyMap`).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCommand {
    Quit,
    QuickSwitcher,
    VaultSwitcher,
    Settings,
    ThemePicker,
    Help,
    Refresh,
    ToggleZoom,
    ToggleSidebar,
    ToggleInspector,
    ToggleGraph,
    JumpBottom,
    StartLeader(char),
    OpenDaily,
    ToggleWidth,
    ToggleBookmark,
    QuickAppend,
    EditNote,
    EditExternal,
    NewNote,
    DeleteNote,
    OpenFilePicker,
    OpenContextMenu,
    OpenLinkExtractor,
    ToggleShowLinkUrls,
    OpenImagePreview,
    OpenHtmlPreview,
    CopySelection,
    PasteClipboard,
    NavigateBack,
    SmoothScrollDown,
    SmoothScrollUp,
    ToggleMouseCapture,
}

#[derive(Debug, Clone, Default)]
pub struct KeyMap;

impl KeyMap {
    pub fn resolve_global(&self, key: &KeyEvent, text_input: bool) -> Option<KeyCommand> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl_only = ctrl && !alt;
        let alt_only = alt && !ctrl;

        if ctrl_only && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            return Some(KeyCommand::Quit);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('o') | KeyCode::Char('O')) {
            return Some(KeyCommand::QuickSwitcher);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K')) {
            return Some(KeyCommand::QuickSwitcher);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P')) {
            return Some(KeyCommand::QuickSwitcher);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) && !text_input {
            return Some(KeyCommand::VaultSwitcher);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char(',')) {
            return Some(KeyCommand::Settings);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
            return Some(KeyCommand::ThemePicker);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('b') | KeyCode::Char('B')) {
            return Some(KeyCommand::ToggleSidebar);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F')) {
            return Some(KeyCommand::OpenFilePicker);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E')) && !text_input {
            return Some(KeyCommand::EditExternal);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')) && !text_input {
            return Some(KeyCommand::PasteClipboard);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R')) {
            return Some(KeyCommand::Refresh);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) && !text_input {
            return Some(KeyCommand::SmoothScrollDown);
        }
        if ctrl_only && matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U')) && !text_input {
            return Some(KeyCommand::SmoothScrollUp);
        }
        if alt_only && matches!(key.code, KeyCode::Left) {
            return Some(KeyCommand::NavigateBack);
        }
        if alt_only && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')) {
            return Some(KeyCommand::OpenImagePreview);
        }
        if alt_only && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
            return Some(KeyCommand::ToggleMouseCapture);
        }

        if text_input || ctrl || alt {
            return None;
        }

        match key.code {
            KeyCode::Char('q') => Some(KeyCommand::Quit),
            KeyCode::Char('?') => Some(KeyCommand::Help),
            KeyCode::Char('/') => Some(KeyCommand::QuickSwitcher),
            KeyCode::Char(',') => Some(KeyCommand::Settings),
            KeyCode::Char('z') | KeyCode::Char('Z') => Some(KeyCommand::ToggleZoom),
            KeyCode::Char('[') => Some(KeyCommand::ToggleSidebar),
            KeyCode::Char('g') => Some(KeyCommand::StartLeader('g')),
            KeyCode::Char('y') => Some(KeyCommand::StartLeader('y')),
            KeyCode::Char('G') => Some(KeyCommand::JumpBottom),
            KeyCode::Char('D') => Some(KeyCommand::OpenDaily),
            KeyCode::Char('B') => Some(KeyCommand::ToggleInspector),
            KeyCode::Char('w') => Some(KeyCommand::ToggleWidth),
            KeyCode::Char('b') => Some(KeyCommand::ToggleBookmark),
            KeyCode::Char('a') => Some(KeyCommand::QuickAppend),
            KeyCode::Char('n') => Some(KeyCommand::NewNote),
            KeyCode::Char('e') | KeyCode::Char('i') => Some(KeyCommand::EditNote),
            KeyCode::Char('X') if shift => Some(KeyCommand::DeleteNote),
            KeyCode::Char('u') => Some(KeyCommand::OpenLinkExtractor),
            KeyCode::Char('h') => Some(KeyCommand::ToggleShowLinkUrls),
            KeyCode::Char('H') => Some(KeyCommand::OpenHtmlPreview),
            KeyCode::Char('v') => Some(KeyCommand::OpenImagePreview),
            KeyCode::Char('T') => Some(KeyCommand::ThemePicker),
            KeyCode::Char('.') => Some(KeyCommand::OpenContextMenu),
            KeyCode::Char('r') => Some(KeyCommand::Refresh),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_settings_shortcuts_preserve_text_input() {
        for (code, command) in [
            ('/', KeyCommand::QuickSwitcher),
            (',', KeyCommand::Settings),
        ] {
            let key = KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE);
            assert_eq!(KeyMap.resolve_global(&key, false), Some(command));
            assert_eq!(KeyMap.resolve_global(&key, true), None);
        }
        let alias = KeyEvent::new(KeyCode::Char(','), KeyModifiers::CONTROL);
        assert_eq!(
            KeyMap.resolve_global(&alias, false),
            Some(KeyCommand::Settings)
        );
    }
}
