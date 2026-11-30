//! Interactive File Picker Overlay (`Ctrl+F` in Obsidian TUI), backed by
//! [`bitefoundry_tui_chrome::modals::FilePickerState`].

use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

pub use bitefoundry_tui_chrome::modals::{
    FilePickerEntry, FilePickerMode, FilePickerOutcome, FilePickerState,
};
use bitefoundry_tui_chrome::{modals::render_file_picker_modal, selection_offset};

/// Parses newline-delimited output from `zoxide query -l` into existing directory paths.
pub fn parse_zoxide_output(stdout: &str) -> Vec<PathBuf> {
    bitefoundry_tui_chrome::modals::parse_zoxide_output(stdout)
        .into_iter()
        .filter(|p| p.is_dir())
        .collect()
}
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{HitMap, HitTarget},
    overlays::OverlayOutcome,
};

#[derive(Debug, Clone)]
pub struct FilePickerOverlay {
    pub state: FilePickerState,
}

impl Default for FilePickerOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for FilePickerOverlay {
    type Target = FilePickerState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for FilePickerOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl FilePickerOverlay {
    pub fn new() -> Self {
        Self {
            state: FilePickerState::new(),
        }
    }

    pub fn new_in_dir(dir: PathBuf) -> Self {
        Self {
            state: FilePickerState::open_dir(dir),
        }
    }

    pub fn enter_zoxide_with_dirs(&mut self, dirs: Vec<PathBuf>) {
        let _ = self.state.enter_zoxide_mode_with(dirs);
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            Action::Paste(text) => {
                self.state.handle_paste(text);
                return OverlayOutcome::Handled;
            }
            Action::MouseScrollUp { .. } => {
                match self.state.mode {
                    FilePickerMode::Browse => {
                        self.state.selected = self.state.selected.saturating_sub(1);
                    }
                    FilePickerMode::ZoxideJump => {
                        self.state.zoxide_selected = self.state.zoxide_selected.saturating_sub(1);
                    }
                }
                return OverlayOutcome::Handled;
            }
            Action::MouseScrollDown { .. } => {
                match self.state.mode {
                    FilePickerMode::Browse => {
                        let max = self.state.filtered_entries().len().saturating_sub(1);
                        self.state.selected = (self.state.selected + 1).min(max);
                    }
                    FilePickerMode::ZoxideJump => {
                        let max = self.state.filtered_zoxide_dirs().len().saturating_sub(1);
                        self.state.zoxide_selected = (self.state.zoxide_selected + 1).min(max);
                    }
                }
                return OverlayOutcome::Handled;
            }
            Action::CursorHome | Action::JumpTop => {
                self.state.select(0);
                return OverlayOutcome::Handled;
            }
            Action::CursorEnd | Action::JumpBottom => {
                let last = match self.state.mode {
                    FilePickerMode::Browse => self.state.filtered_entries().len().saturating_sub(1),
                    FilePickerMode::ZoxideJump => {
                        self.state.filtered_zoxide_dirs().len().saturating_sub(1)
                    }
                };
                self.state.select(last);
                return OverlayOutcome::Handled;
            }
            _ => {}
        }

        let key = match action {
            Action::CloseOverlay => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Action::MoveUp | Action::CursorUp => KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            Action::MoveDown | Action::CursorDown => {
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)
            }
            Action::Backspace => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            Action::Activate | Action::OverlaySubmit => {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            }
            Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
            _ => return OverlayOutcome::Handled,
        };
        match self.state.handle_key(key) {
            FilePickerOutcome::Picked(path) => {
                OverlayOutcome::CloseAndDispatch(Action::AttachLocalFile(path))
            }
            FilePickerOutcome::Closed => OverlayOutcome::Close,
            FilePickerOutcome::Handled => OverlayOutcome::Handled,
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect =
            render_file_picker_modal(frame.buffer_mut(), area, &self.state, &ui.theme.styles);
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
        if inner.width == 0 || inner.height < 2 {
            return;
        }
        let list_y = if self.state.mode == FilePickerMode::Browse && inner.height >= 3 {
            inner.y + 2
        } else {
            inner.y + 1
        };
        let has_status = self.state.status.is_some() && inner.bottom() > list_y + 1;
        let visible = usize::from(
            inner
                .bottom()
                .saturating_sub(u16::from(has_status))
                .saturating_sub(list_y),
        );
        if visible == 0 {
            return;
        }
        let (total, selected) = match self.state.mode {
            FilePickerMode::Browse => (self.state.filtered_entries().len(), self.state.selected),
            FilePickerMode::ZoxideJump => (
                self.state.filtered_zoxide_dirs().len(),
                self.state.zoxide_selected,
            ),
        };
        if total == 0 {
            return;
        }
        let sel = selected.min(total - 1);
        let skip = selection_offset(sel, total, visible, 0);
        for row in 0..visible.min(total.saturating_sub(skip)) {
            hitmap.add_line(
                inner.x,
                list_y + row as u16,
                inner.width,
                HitTarget::OverlayItem { index: skip + row },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_filter_descend_parent_and_select_file() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("docs");
        std::fs::create_dir(&sub).unwrap();
        let report = sub.join("quarterly.pdf");
        std::fs::write(&report, b"%PDF-1.4 sample").unwrap();
        let notes = root.path().join("notes.txt");
        std::fs::write(&notes, b"hello").unwrap();

        let mut picker = FilePickerOverlay::new_in_dir(root.path().to_path_buf());
        // `FilePickerState` places `..` first when parent exists, then dirs, then files.
        let docs_idx = picker
            .entries
            .iter()
            .position(|e| e.name == "docs")
            .expect("docs dir entry");
        picker.select(docs_idx);

        // Enter descends into `docs`
        assert_eq!(picker.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(picker.current_dir, sub);
        assert!(picker.entries.iter().any(|e| e.name == "quarterly.pdf"));

        // Backspace with empty filter navigates to parent
        assert_eq!(picker.handle(&Action::Backspace), OverlayOutcome::Handled);
        assert_eq!(picker.current_dir, root.path());

        // Type-to-filter narrows to `notes.txt`, Enter attaches it
        picker.handle(&Action::Input('n'));
        picker.handle(&Action::Input('o'));
        assert_eq!(picker.filtered_entries().len(), 1);
        assert_eq!(
            picker.handle(&Action::Activate),
            OverlayOutcome::CloseAndDispatch(Action::AttachLocalFile(notes))
        );
    }

    #[test]
    fn zoxide_parser_and_jump_mode() {
        let root = tempfile::tempdir().unwrap();
        let alpha = root.path().join("alpha");
        let beta = root.path().join("beta");
        std::fs::create_dir(&alpha).unwrap();
        std::fs::create_dir(&beta).unwrap();

        let fake_stdout = format!(
            "{}\n{}\n/nonexistent/path/that/cannot/exist\n",
            alpha.display(),
            beta.display()
        );
        let parsed = parse_zoxide_output(&fake_stdout);
        assert_eq!(parsed, vec![alpha.clone(), beta.clone()]);

        let mut picker = FilePickerOverlay::new_in_dir(root.path().to_path_buf());
        picker.enter_zoxide_with_dirs(parsed);
        assert_eq!(picker.mode, FilePickerMode::ZoxideJump);

        for ch in "beta".chars() {
            picker.handle(&Action::Input(ch));
        }
        assert_eq!(picker.filtered_zoxide_dirs().len(), 1);
        assert_eq!(picker.handle(&Action::Activate), OverlayOutcome::Handled);
        assert_eq!(picker.mode, FilePickerMode::Browse);
        assert_eq!(picker.current_dir, beta);
    }
}
