//! Rendered screen region -> clickable target mapping (`HitMap`).

use bitefoundry_tui_mouse::ScrollbarGeom;
use ratatui::layout::Rect;

use crate::{models::SidebarTab, ui::app::Focus};

/// Identifier for draggable vertical pane dividers (`│`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DividerId {
    Sidebar,
    Inspector,
}

/// Identifier for clickable/draggable vertical scrollbars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollId {
    NoteCanvas,
    ImagePreview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonId {
    VaultSwitcher,
    ToggleGraph,
    OpenDaily,
    ToggleInspector,
    Help,
    Settings,
    QuickSwitcher,
    ToggleSidebar,
    ToggleZoom,
    ToggleBookmark,
    ToggleWidth,
    QuickAppend,
    NewNote,
    EditNote,
    ToggleEditorMode,
    FinishInlineEdit,
    SaveInlineEdit,
    EditExternal,
    LinkExtractor,
    ToggleHrefs,
    ImagePreview,
    ImagePrev,
    ImageNext,
    ImageZoomOut,
    ImageZoomIn,
    ImageFit,
    ImageProtocol,
    HtmlPreview,
    HtmlToggleRaw,
    HtmlServeBrowser,
    ReindexNow,
    GraphToggleScope,
    GraphZoomOut,
    GraphZoomIn,
    GraphResetView,
    ConfirmOk,
    ConfirmCancel,
    ThemePicker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Pane(Focus),
    PaneDivider(DividerId),
    Scrollbar { id: ScrollId, geom: ScrollbarGeom },
    SidebarTab(SidebarTab),
    SidebarRow(usize),
    SidebarTaskCheckbox(usize),
    CanvasBlock(usize),
    NoteBodyEmpty,
    InlineEditorBody,
    TaskCheckbox { line_no: usize },
    WikilinkBlock(usize),
    ImageChip(usize),
    HtmlChip(usize),
    GraphCanvas,
    GraphNode(usize),
    InspectorBacklink(usize),
    InspectorOutgoing(usize),
    InspectorOutline(usize),
    Button(ButtonId),
    OverlayBackdrop,
    OverlayBody,
    OverlayItem { index: usize },
}

#[derive(Debug, Clone, Default)]
pub struct HitMap {
    inner: bitefoundry_tui_mouse::HitMap<HitTarget>,
}

impl HitMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    pub fn add(&mut self, area: Rect, target: HitTarget) {
        self.inner.push(area, target);
    }

    pub fn add_line(&mut self, x: u16, row: u16, width: u16, target: HitTarget) {
        self.inner.add_line(x, row, width, target);
    }

    pub fn hit(&self, row: u16, col: u16) -> Option<HitTarget> {
        self.inner.hit(col, row)
    }

    pub fn region_of(&self, target: HitTarget) -> Option<Rect> {
        self.inner.find_rect(|item| *item == target)
    }
}
