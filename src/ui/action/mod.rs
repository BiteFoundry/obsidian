//! Semantic UI actions dispatched from keyboard, mouse, overlays, and commands,
//! paired with the single-source-of-truth [`OBSIDIAN_ACTIONS`] registry.

pub mod registry;

pub use registry::{
    leader_title, ObsidianActionId, ObsidianActionScope, OBSIDIAN_ACTIONS,
    OBSIDIAN_ACTION_DESCRIPTORS,
};

use std::path::PathBuf;

use crate::{
    config::{ImageProtocolPreference, PageWidthMode, ThemePreset},
    models::SidebarTab,
    ui::overlays::OverlayKind,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    // Lifecycle
    Quit,
    QuitConfirm,
    ForceQuitDiscard,
    RefreshAll,

    // Navigation & Focus
    NextFocus,
    PrevFocus,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    PageUp,
    PageDown,
    JumpTop,
    JumpBottom,
    Activate,
    Tab,
    NavigateBack,

    // Wave S2: Pane zoom, list-focus preview scroll, leader chords & direct navigation
    ToggleZoom,
    PreviewScrollDown,
    PreviewScrollUp,
    PreviewScrollHalfPageDown,
    PreviewScrollHalfPageUp,
    StartLeader(char),
    LeaderChord(char),
    CancelLeader,
    GoSidebar,
    GoNote,
    GoGraph,
    GoBacklinks,

    // Sidebar & Layout
    ToggleSidebar,
    ToggleInspector,
    TogglePageWidth,
    SetSidebarTab(SidebarTab),
    ClearTagFilter,

    // Note Canvas & Graph View
    OpenNote(String),
    ToggleGraphView,
    ToggleGraphScope,
    GraphDepthInc,
    GraphDepthDec,
    GraphZoomIn,
    GraphZoomOut,
    GraphResetView,
    GraphTick,
    ToggleBookmark,
    OpenDailyNote,
    ToggleSelectedTask,
    ToggleTaskAtLine {
        note_path: String,
        line_no: usize,
    },
    JumpToHeadingLine(usize),
    FollowSelectedWikilink,

    // Note Authoring & Mutations
    OpenQuickAppend,
    OpenNewNoteModal,
    OpenNoteEditor,
    ToggleEditorMode,
    SaveInlineEdit,
    FinishInlineEdit,
    InlineEditTick,
    CreateNoteSubmit {
        title: String,
        folder: String,
        tags: String,
    },
    QuickAppendSubmit {
        text: String,
    },
    RequestExternalEditor,
    ConfirmDeleteNote,
    DeleteActiveNoteConfirmed,

    // Media, Links & Clipboard
    OpenFilePicker,
    AttachLocalFile(PathBuf),
    PasteClipboard,
    OpenLinkExtractor,
    ToggleShowLinkUrls,
    OpenImagePreview,
    OpenImagePreviewAt(usize),
    OpenHtmlPreview,
    OpenHtmlBlock(usize),
    OpenHtmlFile(String),
    OpenHtmlContent {
        title: String,
        source_label: String,
        html: String,
    },
    HtmlToggleRawMode,
    ServeHtmlInBrowser {
        title: String,
        html: String,
    },
    ShowInfoToast(String),
    OpenUrl(String),
    CopyUrlToClipboard(String),
    CopySelectionOrMarkdown,
    YankNotePath,
    YankNoteId,

    // Vault & Overlays
    OpenOverlay(OverlayKind),
    OpenContextMenu {
        col: u16,
        row: u16,
    },
    OpenContextMenuKeyboard,
    CloseOverlay,
    OverlaySubmit,
    SwitchVault(String),

    // Settings
    SetTheme(ThemePreset),
    PreviewTheme(Box<bitefoundry_theme::ThemeTokens>),
    CommitTheme {
        id: String,
        label: String,
        tokens: Box<bitefoundry_theme::ThemeTokens>,
    },
    RevertThemePreview(Option<Box<bitefoundry_theme::ThemeTokens>>),
    SetPageWidth(PageWidthMode),
    SetImageProtocol(ImageProtocolPreference),
    CycleImageProtocol,
    CycleTypography,
    ToggleInlineImages,
    ToggleMouseCapture,

    // Text input inside overlays
    Input(char),
    Paste(String),
    Newline,
    Backspace,
    Delete,
    Undo,
    Redo,
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    CursorHome,
    CursorEnd,

    // Mouse
    MouseClick {
        col: u16,
        row: u16,
    },
    MouseAltClick {
        col: u16,
        row: u16,
    },
    MouseDrag {
        col: u16,
        row: u16,
    },
    MouseUp {
        col: u16,
        row: u16,
    },
    /// Cancels a sidebar drag-and-drop gesture and clears any committed mouse text selection.
    CancelDragDrop,
    MouseMove {
        col: u16,
        row: u16,
    },
    MouseScrollUp {
        col: u16,
        row: u16,
    },
    MouseScrollDown {
        col: u16,
        row: u16,
    },
    MouseCtrlScrollUp {
        col: u16,
        row: u16,
    },
    MouseCtrlScrollDown {
        col: u16,
        row: u16,
    },
}
