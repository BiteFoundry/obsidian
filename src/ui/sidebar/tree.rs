use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use crate::{
    models::{NoteSummary, SidebarTab, TagCount},
    ui::app::{AppState, UiState},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    Folder {
        path: String,
        name: String,
        depth: usize,
        expanded: bool,
        count: usize,
    },
    Note {
        rel_path: String,
        title: String,
        depth: usize,
        is_bookmarked: bool,
        backlinks: usize,
    },
    HtmlFile {
        rel_path: String,
        title: String,
        depth: usize,
    },
    Tag {
        tag: String,
        count: usize,
        active_filter: bool,
    },
    TagHeader {
        tag: String,
        count: usize,
    },
    Heading {
        level: u8,
        text: String,
        line_no: usize,
    },
    Task {
        note_path: String,
        note_title: String,
        line_no: usize,
        text: String,
        checked: bool,
    },
}

impl SidebarEntry {
    /// Nesting level of a Files-tree row (folders, notes and HTML files); `None` for other rows.
    pub fn tree_depth(&self) -> Option<usize> {
        match self {
            SidebarEntry::Folder { depth, .. }
            | SidebarEntry::Note { depth, .. }
            | SidebarEntry::HtmlFile { depth, .. } => Some(*depth),
            _ => None,
        }
    }
}

/// Row of the folder that holds the Files-tree row at `idx`, or `None` for a top-level row.
///
/// The tree is emitted parent-first, so every row between a folder and one of its descendants
/// is nested deeper than that folder: the nearest earlier folder row that is shallower than
/// `idx` is its parent.
pub fn tree_parent_index(entries: &[SidebarEntry], idx: usize) -> Option<usize> {
    let depth = entries.get(idx)?.tree_depth()?;
    if depth == 0 {
        return None;
    }
    entries[..idx]
        .iter()
        .rposition(|e| matches!(e, SidebarEntry::Folder { depth: d, .. } if *d < depth))
}

/// Deepest indent level the Files tree draws; deeper rows line up at this level.
pub(super) const MAX_TREE_INDENT: usize = 5;
/// Columns a tree row keeps clear of indentation for its marker, chevron or icon and its name.
pub(super) const MIN_TREE_LABEL_COLS: usize = 12;

/// Indent levels (two columns each) drawn for a tree row at `depth` in a list `width` columns
/// wide, capped so a deeply nested row never pushes its chevron and name off-screen.
pub(super) fn tree_indent_levels(depth: usize, width: usize) -> usize {
    depth
        .min(MAX_TREE_INDENT)
        .min(width.saturating_sub(MIN_TREE_LABEL_COLS) / 2)
}

/// Tag rows for the Tags tab: every tag in use plus each missing parent prefix (`a` and `a/b`
/// for `a/b/c`). A row counts the distinct notes the tag filter lists for it (a tag equal to the
/// row or nested under `row/`), so a row's count always matches what selecting it shows.
/// Ordered like the index's tag list: most notes first, then by name, which keeps a parent
/// above its children.
pub fn nested_tag_counts(notes: &[NoteSummary]) -> Vec<TagCount> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for note in notes {
        seen.clear();
        for tag in &note.tags {
            for prefix in folder_ancestors(tag).chain(std::iter::once(tag.as_str())) {
                if seen.insert(prefix) {
                    *counts.entry(prefix).or_default() += 1;
                }
            }
        }
    }
    let mut out: Vec<TagCount> = counts
        .into_iter()
        .map(|(tag, count)| TagCount {
            tag: tag.to_string(),
            count,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidebarTreeCacheKey {
    data_gen: u64,
    notes_len: usize,
    notes_ptr: usize,
    html_len: usize,
    html_ptr: usize,
    collapsed_len: usize,
    collapsed_fp: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct SidebarTreeCache {
    key: SidebarTreeCacheKey,
    entries: Rc<Vec<SidebarEntry>>,
}

fn collapsed_fingerprint(collapsed: &HashSet<String>) -> u64 {
    // Order-independent XOR/wrapping-add hash over collapsed folder names (typically 0..5 items).
    let mut acc = 0xcbf2_9ce4_8422_2325_u64;
    for folder in collapsed {
        let mut h = 0x811c_9dc5_u64;
        for b in folder.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0193);
        }
        acc = acc.wrapping_add(h ^ (h >> 27));
    }
    acc
}

pub(super) fn cached_file_tree(app: &AppState, ui: &UiState) -> Rc<Vec<SidebarEntry>> {
    let key = SidebarTreeCacheKey {
        data_gen: app.data_gen,
        notes_len: app.notes.len(),
        notes_ptr: app.notes.as_ptr() as usize,
        html_len: app.html_files.len(),
        html_ptr: app.html_files.as_ptr() as usize,
        collapsed_len: ui.collapsed_folders.len(),
        collapsed_fp: collapsed_fingerprint(&ui.collapsed_folders),
    };
    if let Some(cache) = ui.sidebar_tree_cache.borrow().as_ref() {
        if cache.key == key {
            return Rc::clone(&cache.entries);
        }
    }
    let entries = Rc::new(build_file_tree(
        &app.notes,
        &app.html_files,
        &ui.collapsed_folders,
    ));
    *ui.sidebar_tree_cache.borrow_mut() = Some(SidebarTreeCache {
        key,
        entries: Rc::clone(&entries),
    });
    entries
}

pub fn build_sidebar_entries(app: &AppState, ui: &UiState) -> Vec<SidebarEntry> {
    match ui.sidebar_tab {
        SidebarTab::Files => (*cached_file_tree(app, ui)).clone(),
        SidebarTab::Tags => {
            let mut out = Vec::new();
            if let Some(ref active_tag) = ui.active_tag_filter {
                let matching: Vec<&NoteSummary> = app
                    .notes
                    .iter()
                    .filter(|n| {
                        n.tags
                            .iter()
                            .any(|t| t == active_tag || t.starts_with(&format!("{active_tag}/")))
                    })
                    .collect();
                out.push(SidebarEntry::TagHeader {
                    tag: active_tag.clone(),
                    count: matching.len(),
                });
                for n in matching {
                    out.push(SidebarEntry::Note {
                        rel_path: n.rel_path.clone(),
                        title: n.title.clone(),
                        depth: 1,
                        is_bookmarked: n.is_bookmarked,
                        backlinks: n.backlink_count,
                    });
                }
            }
            for tc in nested_tag_counts(&app.notes) {
                let is_active = ui.active_tag_filter.as_deref() == Some(tc.tag.as_str());
                out.push(SidebarEntry::Tag {
                    tag: tc.tag,
                    count: tc.count,
                    active_filter: is_active,
                });
            }
            out
        }
        SidebarTab::Bookmarks => app
            .notes
            .iter()
            .filter(|n| n.is_bookmarked)
            .map(|n| SidebarEntry::Note {
                rel_path: n.rel_path.clone(),
                title: n.title.clone(),
                depth: 0,
                is_bookmarked: true,
                backlinks: n.backlink_count,
            })
            .collect(),
        SidebarTab::Outline => app
            .active_note
            .as_ref()
            .map(|d| {
                d.parsed
                    .headings
                    .iter()
                    .map(|h| SidebarEntry::Heading {
                        level: h.level,
                        text: h.text.clone(),
                        line_no: h.line_no,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        SidebarTab::Tasks => app
            .tasks
            .iter()
            .map(|t| SidebarEntry::Task {
                note_path: t.note_path.clone(),
                note_title: t.note_title.clone(),
                line_no: t.line_no,
                text: t.text.clone(),
                checked: t.checked,
            })
            .collect(),
    }
}

/// Proper ancestor folders of `folder`, outermost first: `A/B/C` yields `A` then `A/B`.
/// Nested tags (`a/b/c`) share the same `/` hierarchy.
fn folder_ancestors(folder: &str) -> impl Iterator<Item = &str> {
    folder
        .match_indices('/')
        .map(move |(idx, _)| &folder[..idx])
}

pub(super) fn build_file_tree(
    notes: &[NoteSummary],
    html_files: &[crate::vault::fs::VaultHtmlFile],
    collapsed: &HashSet<String>,
) -> Vec<SidebarEntry> {
    let mut by_folder: BTreeMap<String, Vec<&NoteSummary>> = BTreeMap::new();
    for n in notes {
        by_folder.entry(n.folder.clone()).or_default().push(n);
    }
    let mut html_by_folder: BTreeMap<String, Vec<&crate::vault::fs::VaultHtmlFile>> =
        BTreeMap::new();
    for h in html_files {
        html_by_folder.entry(h.folder.clone()).or_default().push(h);
        by_folder.entry(h.folder.clone()).or_default();
    }

    // Every ancestor of a folder gets its own row, so `A/B` never shows without `A` above it.
    let ancestors: Vec<String> = by_folder
        .keys()
        .flat_map(|folder| folder_ancestors(folder).map(str::to_string))
        .collect();
    for ancestor in ancestors {
        by_folder.entry(ancestor).or_default();
    }

    // A folder counts every note and HTML file in its whole subtree, so a parent-only folder
    // (`A` holding just `A/B/n.md`) shows (1) rather than (0).
    let mut subtree_counts: HashMap<&str, usize> = HashMap::new();
    for (folder, items) in &by_folder {
        let own = items.len() + html_by_folder.get(folder).map_or(0, Vec::len);
        if own == 0 {
            continue;
        }
        for scope in folder_ancestors(folder).chain(std::iter::once(folder.as_str())) {
            *subtree_counts.entry(scope).or_default() += own;
        }
    }

    // Order by path components, not by the raw string: `-` sorts before `/`, so a plain string
    // order would put `Projects-old` between `Projects` and `Projects/Sub`.
    let mut folders: Vec<&String> = by_folder.keys().filter(|f| !f.is_empty()).collect();
    folders.sort_by(|a, b| a.split('/').cmp(b.split('/')));

    let mut out = Vec::new();
    // Folders first, then root notes & root HTML files
    for folder in folders {
        // A collapsed folder hides its whole subtree, not only its direct items.
        if folder_ancestors(folder).any(|ancestor| collapsed.contains(ancestor)) {
            continue;
        }
        let items = &by_folder[folder];
        let html_items = html_by_folder.get(folder).map(Vec::as_slice).unwrap_or(&[]);
        let expanded = !collapsed.contains(folder);
        let depth = folder.matches('/').count();
        let display = folder.rsplit('/').next().unwrap_or(folder).to_string();
        out.push(SidebarEntry::Folder {
            path: folder.clone(),
            name: display,
            depth,
            expanded,
            count: subtree_counts.get(folder.as_str()).copied().unwrap_or(0),
        });
        if expanded {
            for n in items {
                out.push(SidebarEntry::Note {
                    rel_path: n.rel_path.clone(),
                    title: n.title.clone(),
                    depth: depth + 1,
                    is_bookmarked: n.is_bookmarked,
                    backlinks: n.backlink_count,
                });
            }
            for h in html_items {
                out.push(SidebarEntry::HtmlFile {
                    rel_path: h.rel_path.clone(),
                    title: h.title.clone(),
                    depth: depth + 1,
                });
            }
        }
    }

    if let Some(root_notes) = by_folder.get("") {
        for n in root_notes {
            out.push(SidebarEntry::Note {
                rel_path: n.rel_path.clone(),
                title: n.title.clone(),
                depth: 0,
                is_bookmarked: n.is_bookmarked,
                backlinks: n.backlink_count,
            });
        }
    }
    if let Some(root_html) = html_by_folder.get("") {
        for h in root_html {
            out.push(SidebarEntry::HtmlFile {
                rel_path: h.rel_path.clone(),
                title: h.title.clone(),
                depth: 0,
            });
        }
    }
    out
}
