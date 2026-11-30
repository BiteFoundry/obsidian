//! Link Extractor Overlay (`u`): extracts all `[[wikilinks]]` and external URLs from the active note,
//! backed by [`bitefoundry_tui_chrome::modals::ListModalState`].

use std::{
    collections::HashSet,
    ops::{Deref, DerefMut},
};

use bitefoundry_tui_chrome::{
    modals::{render_list_modal, ListModalItem, ListModalOutcome, ListModalState},
    selection_offset, truncate_width,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::{
    models::NoteDetail,
    ui::{
        action::Action,
        app::UiState,
        hitmap::{HitMap, HitTarget},
        overlays::OverlayOutcome,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedLinkKind {
    Wikilink { resolved_path: Option<String> },
    ExternalUrl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedLink {
    pub label: String,
    pub target: String,
    pub kind: ExtractedLinkKind,
}

#[derive(Debug, Clone)]
pub struct LinkExtractorOverlay {
    pub context_title: String,
    pub links: Vec<ExtractedLink>,
    pub state: ListModalState,
}

impl Deref for LinkExtractorOverlay {
    type Target = ListModalState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for LinkExtractorOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl LinkExtractorOverlay {
    pub fn from_note(detail: &NoteDetail) -> Self {
        let mut links = Vec::new();
        let mut seen = HashSet::new();

        for ol in &detail.outgoing_links {
            let key = format!("wiki:{}", ol.target_raw.to_ascii_lowercase());
            if seen.insert(key) {
                let label = ol.alias.clone().unwrap_or_else(|| ol.target_title.clone());
                links.push(ExtractedLink {
                    label,
                    target: ol
                        .target_resolved_path
                        .clone()
                        .unwrap_or_else(|| ol.target_raw.clone()),
                    kind: ExtractedLinkKind::Wikilink {
                        resolved_path: ol.target_resolved_path.clone(),
                    },
                });
            }
        }

        for ml in &detail.parsed.md_links {
            if (ml.url.starts_with("http://") || ml.url.starts_with("https://"))
                && seen.insert(ml.url.clone())
            {
                links.push(ExtractedLink {
                    label: if ml.label.trim().is_empty() {
                        ml.url.clone()
                    } else {
                        ml.label.clone()
                    },
                    target: ml.url.clone(),
                    kind: ExtractedLinkKind::ExternalUrl,
                });
            }
        }

        let items: Vec<ListModalItem> = links
            .iter()
            .map(|link| {
                let badge = match &link.kind {
                    ExtractedLinkKind::Wikilink {
                        resolved_path: Some(_),
                    } => "[WIKI]",
                    ExtractedLinkKind::Wikilink {
                        resolved_path: None,
                    } => "[NEW]",
                    ExtractedLinkKind::ExternalUrl => "[URL]",
                };
                ListModalItem::new(format!("{badge} {}", link.label), &link.target)
                    .with_detail(&link.target)
            })
            .collect();

        let title = format!(
            "Link Extractor ({}) · {}",
            links.len(),
            truncate_width(&detail.summary.title, 26)
        );
        let state = ListModalState::new(title, items)
            .with_empty_message("No wikilinks or URLs found in this note.")
            .with_footer_hint("[Enter] Open   [y] Copy   [Esc] Close")
            .with_numbered(true);

        Self {
            context_title: detail.summary.title.clone(),
            links,
            state,
        }
    }

    pub fn current(&self) -> Option<&ExtractedLink> {
        let idx = self.state.selected.min(self.links.len().saturating_sub(1));
        self.links.get(idx)
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            Action::OpenLinkExtractor | Action::Input('u') => return OverlayOutcome::Close,
            Action::MouseScrollUp { .. } => {
                if !self.links.is_empty() {
                    let cur = self.state.selected.min(self.links.len() - 1);
                    self.state.selected = cur.saturating_sub(1);
                }
                return OverlayOutcome::Handled;
            }
            Action::MouseScrollDown { .. } => {
                if !self.links.is_empty() {
                    let cur = self.state.selected.min(self.links.len() - 1);
                    self.state.selected = (cur + 1).min(self.links.len() - 1);
                }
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
            Action::Activate | Action::OverlaySubmit => {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            }
            Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
            _ => return OverlayOutcome::Handled,
        };
        match self.state.handle_key(key) {
            ListModalOutcome::Closed => OverlayOutcome::Close,
            ListModalOutcome::Handled => OverlayOutcome::Handled,
            ListModalOutcome::Secondary(idx) => match self.links.get(idx) {
                Some(link) => {
                    OverlayOutcome::Dispatch(Action::CopyUrlToClipboard(link.target.clone()))
                }
                None => OverlayOutcome::Handled,
            },
            ListModalOutcome::Activated(idx) => {
                let Some(link) = self.links.get(idx) else {
                    return OverlayOutcome::Close;
                };
                match &link.kind {
                    ExtractedLinkKind::Wikilink {
                        resolved_path: Some(rp),
                    } => OverlayOutcome::CloseAndDispatch(Action::OpenNote(rp.clone())),
                    ExtractedLinkKind::Wikilink {
                        resolved_path: None,
                    } => OverlayOutcome::CloseAndDispatch(Action::OpenNote(format!(
                        "unresolved:{}",
                        link.target
                    ))),
                    ExtractedLinkKind::ExternalUrl => {
                        OverlayOutcome::CloseAndDispatch(Action::OpenUrl(link.target.clone()))
                    }
                }
            }
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let rect = render_list_modal(frame.buffer_mut(), area, &self.state, &ui.theme.styles);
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
        if inner.width == 0 || inner.height == 0 || self.links.is_empty() {
            return;
        }
        let has_footer = inner.height >= 3;
        let visible = usize::from(if has_footer {
            inner.height.saturating_sub(2)
        } else {
            inner.height
        });
        let total = self.links.len();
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
