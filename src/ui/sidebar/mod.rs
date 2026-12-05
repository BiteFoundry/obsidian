//! Left Navigation Sidebar (`[` / `Ctrl+B`):
//! 5 switchable tabs: `1 Files` · `2 Tags` · `3 Bookmarks` · `4 Outline` · `5 Tasks`.

mod render;
#[cfg(test)]
mod tests;
mod tree;

pub use crate::ui::chrome::selection_offset;
pub use render::draw;
pub use tree::{build_sidebar_entries, nested_tag_counts, tree_parent_index, SidebarEntry};
pub(crate) use tree::{cached_file_tree, SidebarTreeCache};
