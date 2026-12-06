//! Obsidian-Native 3-Pane Terminal UI layout & root renderer.
//!
//! Layout:
//! - Top Minimal Bar (`1` row): `[◧] ◆ Vault ▾  /  folder / Note Title` | `[Graph G]` `[Daily D]` `[Backlinks B]` `[Cfg ,]` `[? Help]`
//! - Main 3-Pane Workspace:
//!   - Left Sidebar (collapsible `[` / `Ctrl+B`): `1 Files · 2 Tags · 3 Bookmarks · 4 Outline · 5 Tasks`
//!   - Center Canvas: Mode A (Live Note Reader/Canvas) or Mode B (Interactive Knowledge Graph View `G`)
//!   - Right Inspector Pane (`B` toggle): Linked Mentions (Backlinks), Outgoing Links, Local Graph Mini-Stats
//! - Status Footer (`1` row): clickable keybind pills + clickable reindex stats, or live Toast notification.

pub mod action;
pub mod app;
pub mod chrome;
pub mod composer;
pub mod event;
pub mod graph_view;
pub mod hitmap;
pub mod inline_editor;
pub mod inspector;
pub mod keymap;
pub mod masthead;
pub mod note_view;
pub mod overlays;
pub mod render;
pub mod sidebar;
pub mod theme;
pub mod toast;

pub use self::chrome::truncate_width;
pub use self::render::draw;
