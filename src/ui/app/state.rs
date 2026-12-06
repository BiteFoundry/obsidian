//! Core `AppState`, `UiState`, focus/canvas mode enums, and constructors.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use bitefoundry_html::NativeHtmlServer;
use bitefoundry_theme::ThemePickerLayout;
use bitefoundry_tui_chrome::{IconSet, LeaderState};
use bitefoundry_tui_mouse::{
    ClickTracker, DragDropState, DragSelectionState, HoverState, PaneDividerDrag, ScrollbarDrag,
};

use crate::{
    config::{AppConfig, PageWidthMode, VaultProfile},
    img_preview::{
        detect_graphics_caps, RenderedTerminalImage, TerminalGraphicsCaps, TerminalImageProtocol,
    },
    models::{GraphData, IndexStats, NoteDetail, NoteSummary, SidebarTab, TagCount, TaskEntry},
    storage::Storage,
    sync::SyncController,
    ui::{
        graph_view::GraphSim,
        hitmap::{DividerId, HitMap, ScrollId},
        inline_editor::InlineNoteEditor,
        keymap::KeyMap,
        masthead::MastheadFrameState,
        note_view::CanvasLinesCache,
        overlays::{html_preview::note_has_html, Overlay},
        sidebar::SidebarTreeCache,
        theme::Theme,
        toast::ToastQueue,
    },
    vault::{fs::VaultHtmlFile, merged_vaults},
};

/// Why a note is being opened. Decides whether a target that does not exist may be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenIntent {
    /// Opening something expected to exist: sidebar, history, quick switcher, backlinks.
    Navigate,
    /// Following a wikilink or Markdown link, where a missing target is created on demand.
    FollowLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Canvas,
    Inspector,
    Overlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasMode {
    Note,
    Graph,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarDragPayload {
    pub rel_path: String,
    pub title: String,
    pub current_folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarDropTarget {
    Folder(String),
    VaultRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPixelGraphic {
    pub cache_key: String,
    pub rect: ratatui::layout::Rect,
    pub protocol: TerminalImageProtocol,
    /// Optional pre-encoded terminal graphics payload (used by `HtmlPreviewOverlay` inline graphics).
    pub payload: Option<Arc<str>>,
}

pub(super) enum EditorDiskState {
    Unchanged,
    Modified { text: String, hash: [u8; 32] },
    Deleted,
    ReadError(String),
}

pub struct AppState {
    pub cfg: AppConfig,
    pub vaults: Vec<VaultProfile>,
    pub active_vault: VaultProfile,
    pub storage: Storage,
    pub sync_ctrl: SyncController,
    pub notes: Vec<NoteSummary>,
    pub html_files: Vec<VaultHtmlFile>,
    pub tags: Vec<TagCount>,
    pub tasks: Vec<TaskEntry>,
    pub active_note: Option<NoteDetail>,
    pub graph: GraphData,
    pub history: Vec<String>,
    pub preview_cache: HashMap<String, RenderedTerminalImage>,
    pub graphics_caps: TerminalGraphicsCaps,
    pub html_server: NativeHtmlServer,
    pub pending_html_serve: Option<(String, String)>,
    pub last_served_html_url: Option<String>,
    pub last_index_stats: Option<IndexStats>,
    pub pending_external_editor: Option<PathBuf>,
    pub(crate) data_gen: u64,
    pub active_note_epoch: u64,
    /// `note_has_html(active_note)`, refreshed on note load and on every live edit.
    pub(crate) active_note_has_html: bool,
    /// `preview_cache` holds image-preview modal decodes that go once the modal closes.
    pub(crate) modal_previews_cached: bool,
    /// Desktop-font masthead renders, kept apart so they never evict inline images.
    pub(crate) typo_cache: bitefoundry_media::DecodedImageCache,
}

pub struct UiState {
    pub theme: Theme,
    /// Optional session-only CLI `--theme <name>` override (never written to `config.toml`).
    pub session_theme_override: Option<String>,
    /// Snapshot of `theme` captured before opening the live-preview Theme Picker so `Esc`
    /// or backdrop dismissal reverts to the exact original palette.
    pub theme_before_picker: Option<Theme>,
    pub focus: Focus,
    pub prev_focus: Focus,
    pub canvas_mode: CanvasMode,
    pub zoomed_pane: Option<Focus>,
    pub leader: Option<LeaderState>,
    pub icons: IconSet,
    pub show_sidebar: bool,
    pub show_inspector: bool,
    pub page_width: PageWidthMode,
    pub show_inline_hrefs: bool,
    pub sidebar_tab: SidebarTab,
    pub sidebar_selected: usize,
    pub sidebar_scroll: usize,
    pub sidebar_follow_selected: bool,
    pub collapsed_folders: HashSet<String>,
    pub active_tag_filter: Option<String>,
    pub canvas_selected_block: usize,
    pub canvas_scroll: usize,
    pub canvas_follow_selected: bool,
    pub graph_global: bool,
    pub graph_depth: usize,
    pub graph_selected: usize,
    pub graph_sim: GraphSim,
    pub inspector_selected: usize,
    /// Whether the last drawn inspector had room for its Outline section. Short terminals hide
    /// it, and its headings then drop out of inspector keyboard navigation.
    pub inspector_outline_visible: bool,
    pub inline_editor: Option<InlineNoteEditor>,
    pub overlay: Option<Overlay>,
    pub toasts: ToastQueue,
    pub keymap: KeyMap,
    pub pending_pixel_graphics: Vec<PendingPixelGraphic>,
    pub cursor_pos: Option<(u16, u16)>,
    pub term_width: u16,
    pub term_height: u16,
    pub should_quit: bool,
    pub last_hitmap: HitMap,
    pub last_note_content_area: ratatui::layout::Rect,
    /// Fixed title band of the frame being drawn (empty when the title scrolls with the body).
    pub masthead: MastheadFrameState,
    /// Whether the note title is drawn in the fixed band rather than the scrolled body; the canvas
    /// layout and its cache key read it, and a change remaps the scroll.
    pub(crate) masthead_title_fixed: bool,
    pub(crate) last_note_block_ranges: Vec<(usize, usize)>,
    pub last_sidebar_inner: ratatui::layout::Rect,
    pub last_canvas_pane_area: ratatui::layout::Rect,
    pub last_inspector_inner: ratatui::layout::Rect,
    pub sidebar_width_override: Option<u16>,
    pub inspector_width_override: Option<u16>,
    pub last_sidebar_width: u16,
    pub last_inspector_width: u16,
    pub theme_picker_layout: ThemePickerLayout,
    pub theme_picker_hover: Option<usize>,
    pub clicks: ClickTracker,
    pub drag_selection: DragSelectionState,
    pub item_drag: DragDropState<SidebarDragPayload, SidebarDropTarget>,
    pub divider_drag: PaneDividerDrag<DividerId>,
    pub scrollbar_drag: ScrollbarDrag<ScrollId>,
    pub hover: HoverState,
    pub pending_mouse_capture_sync: Option<bool>,
    pub pending_osc52: Option<String>,
    pub(crate) sidebar_tree_cache: RefCell<Option<SidebarTreeCache>>,
    pub(crate) canvas_lines_cache: RefCell<CanvasLinesCache>,
}

impl UiState {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self::from_config_with_theme(cfg, None)
    }

    pub fn from_config_with_theme(cfg: &AppConfig, cli_theme_override: Option<&str>) -> Self {
        Self::from_config_with_theme_and_icons(cfg, cli_theme_override, IconSet::unicode())
    }

    pub fn from_config_with_options(
        cfg: &AppConfig,
        cli_theme_override: Option<&str>,
        no_nerd_fonts: bool,
    ) -> Self {
        Self::from_config_with_theme_and_icons(
            cfg,
            cli_theme_override,
            IconSet::resolve(no_nerd_fonts),
        )
    }

    pub fn from_config_with_theme_and_icons(
        cfg: &AppConfig,
        cli_theme_override: Option<&str>,
        icons: IconSet,
    ) -> Self {
        let session_theme_override = cli_theme_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let theme = Theme::resolve_theme(
            cfg.theme,
            cfg.theme_name.as_deref(),
            session_theme_override.as_deref(),
            &crate::config::config_dir(),
        );
        Self {
            theme,
            session_theme_override,
            theme_before_picker: None,
            focus: Focus::Canvas,
            prev_focus: Focus::Canvas,
            canvas_mode: CanvasMode::Note,
            zoomed_pane: None,
            leader: None,
            icons,
            show_sidebar: cfg.show_sidebar,
            show_inspector: cfg.show_inspector,
            page_width: cfg.page_width,
            show_inline_hrefs: cfg.show_inline_hrefs,
            sidebar_tab: SidebarTab::Files,
            sidebar_selected: 0,
            sidebar_scroll: 0,
            sidebar_follow_selected: true,
            collapsed_folders: HashSet::new(),
            active_tag_filter: None,
            canvas_selected_block: 0,
            canvas_scroll: 0,
            canvas_follow_selected: true,
            graph_global: false,
            graph_depth: 2,
            graph_selected: 0,
            graph_sim: GraphSim::default(),
            inspector_selected: 0,
            inspector_outline_visible: true,
            inline_editor: None,
            overlay: None,
            toasts: ToastQueue::new(),
            keymap: KeyMap,
            pending_pixel_graphics: Vec::new(),
            cursor_pos: None,
            term_width: 120,
            term_height: 34,
            should_quit: false,
            last_hitmap: HitMap::new(),
            last_note_content_area: ratatui::layout::Rect::default(),
            masthead: MastheadFrameState::default(),
            masthead_title_fixed: false,
            last_note_block_ranges: Vec::new(),
            last_sidebar_inner: ratatui::layout::Rect::default(),
            last_canvas_pane_area: ratatui::layout::Rect::default(),
            last_inspector_inner: ratatui::layout::Rect::default(),
            sidebar_width_override: None,
            inspector_width_override: None,
            last_sidebar_width: 0,
            last_inspector_width: 0,
            theme_picker_layout: ThemePickerLayout::default(),
            theme_picker_hover: None,
            clicks: ClickTracker::new(),
            drag_selection: DragSelectionState::Idle,
            item_drag: DragDropState::new(),
            divider_drag: PaneDividerDrag::new(),
            scrollbar_drag: ScrollbarDrag::new(),
            hover: HoverState::new(),
            pending_mouse_capture_sync: None,
            pending_osc52: None,
            sidebar_tree_cache: RefCell::new(None),
            canvas_lines_cache: RefCell::new(CanvasLinesCache::default()),
        }
    }

    pub fn open_overlay(&mut self, overlay: Overlay) {
        if self.focus != Focus::Overlay {
            self.prev_focus = self.focus;
        }
        self.leader = None;
        self.drag_selection.clear();
        self.item_drag.cancel();
        self.divider_drag.cancel();
        self.scrollbar_drag.cancel();
        self.theme_picker_hover = None;
        self.overlay = Some(overlay);
        self.focus = Focus::Overlay;
    }

    pub fn close_overlay(&mut self) {
        if matches!(self.overlay, Some(Overlay::ThemePicker(_))) {
            if let Some(orig) = self.theme_before_picker.take() {
                self.theme = orig;
            }
        }
        self.theme_picker_hover = None;
        self.theme_picker_layout = ThemePickerLayout::default();
        self.drag_selection.clear();
        self.item_drag.cancel();
        self.scrollbar_drag.cancel();
        self.overlay = None;
        self.focus = if self.prev_focus == Focus::Overlay {
            Focus::Canvas
        } else {
            self.prev_focus
        };
    }

    /// Logical scroll offset of `pane`: the sidebar, the inspector and the fixed title band
    /// (never scrolled), or the note canvas (the inline editor's own offset while it is open).
    pub fn pane_scroll(&self, pane: ratatui::layout::Rect) -> usize {
        if pane == self.last_sidebar_inner {
            self.sidebar_scroll
        } else if pane == self.last_inspector_inner || pane == self.masthead.rect {
            0
        } else {
            self.inline_editor
                .as_ref()
                .filter(|ed| ed.uses_full_canvas())
                .map_or(self.canvas_scroll, |ed| usize::from(ed.scroll_y))
        }
    }

    /// Scroll offset of the pane holding the current drag selection.
    pub fn selection_scroll(&self) -> usize {
        self.drag_selection
            .pane()
            .map_or(0, |pane| self.pane_scroll(pane))
    }

    pub fn is_text_input_active(&self) -> bool {
        self.overlay
            .as_ref()
            .map(|o| o.is_text_input())
            .unwrap_or_else(|| self.inline_editor.is_some())
    }
}

impl AppState {
    pub fn new(
        cfg: AppConfig,
        active_vault: VaultProfile,
        storage: Storage,
        sync_ctrl: SyncController,
    ) -> Self {
        let mut vaults = merged_vaults(&cfg);
        if !vaults.iter().any(|v| v.id == active_vault.id) {
            vaults.insert(0, active_vault.clone());
        }
        let graphics_caps = detect_graphics_caps(cfg.image_protocol);
        Self {
            cfg,
            vaults,
            active_vault,
            storage,
            sync_ctrl,
            notes: Vec::new(),
            html_files: Vec::new(),
            tags: Vec::new(),
            tasks: Vec::new(),
            active_note: None,
            graph: GraphData::default(),
            history: Vec::new(),
            preview_cache: HashMap::new(),
            graphics_caps,
            html_server: NativeHtmlServer::new(),
            pending_html_serve: None,
            last_served_html_url: None,
            last_index_stats: None,
            pending_external_editor: None,
            data_gen: 0,
            active_note_epoch: 0,
            active_note_has_html: false,
            modal_previews_cached: false,
            typo_cache: bitefoundry_media::DecodedImageCache::with_limits(1024 * 1024, 32),
        }
    }

    #[inline]
    pub(crate) fn bump_data_gen(&mut self) {
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    pub fn set_active_note(&mut self, detail: Option<NoteDetail>) {
        let changed = self
            .active_note
            .as_ref()
            .map(|d| d.summary.rel_path.as_str())
            != detail.as_ref().map(|d| d.summary.rel_path.as_str());
        // Keep only the inline thumbnails of the note being shown.
        let keep: Vec<String> = detail
            .iter()
            .flat_map(|d| &d.images)
            .map(|img| format!("inline:{}:", img.abs_path.to_string_lossy()))
            .collect();
        self.preview_cache.retain(|k, _| {
            !k.starts_with("inline:") || keep.iter().any(|p| k.starts_with(p.as_str()))
        });
        self.active_note_has_html = detail.as_ref().is_some_and(note_has_html);
        self.active_note = detail;
        if changed {
            self.active_note_epoch = self.active_note_epoch.wrapping_add(1);
        }
    }
}
