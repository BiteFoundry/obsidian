use std::collections::HashSet;

use crate::models::{NoteSummary, TagCount};

use super::tree::{
    build_file_tree, nested_tag_counts, tree_indent_levels, tree_parent_index, SidebarEntry,
    MAX_TREE_INDENT, MIN_TREE_LABEL_COLS,
};

fn note(rel_path: &str) -> NoteSummary {
    let (folder, file) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
    NoteSummary {
        rel_path: rel_path.to_string(),
        title: file.trim_end_matches(".md").to_string(),
        folder: folder.to_string(),
        ..NoteSummary::default()
    }
}

fn html(rel_path: &str) -> crate::vault::fs::VaultHtmlFile {
    let (folder, file) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
    crate::vault::fs::VaultHtmlFile {
        rel_path: rel_path.to_string(),
        abs_path: std::path::PathBuf::from(rel_path),
        title: file.to_string(),
        folder: folder.to_string(),
        mtime_ns: 0,
        size_bytes: 0,
    }
}

/// One line per entry: `F <path> d<depth> <open|closed> (<count>)`, `N <path> d<depth>` or
/// `H <path> d<depth>`.
fn tree(notes: &[&str], html_files: &[&str], collapsed: &[&str]) -> Vec<String> {
    let notes: Vec<NoteSummary> = notes.iter().map(|p| note(p)).collect();
    let html_files: Vec<_> = html_files.iter().map(|p| html(p)).collect();
    let collapsed: HashSet<String> = collapsed.iter().map(|c| c.to_string()).collect();
    build_file_tree(&notes, &html_files, &collapsed)
        .into_iter()
        .map(|entry| match entry {
            SidebarEntry::Folder {
                path,
                depth,
                expanded,
                count,
                ..
            } => format!(
                "F {path} d{depth} {} ({count})",
                if expanded { "open" } else { "closed" }
            ),
            SidebarEntry::Note {
                rel_path, depth, ..
            } => format!("N {rel_path} d{depth}"),
            SidebarEntry::HtmlFile {
                rel_path, depth, ..
            } => format!("H {rel_path} d{depth}"),
            other => panic!("unexpected entry in the file tree: {other:?}"),
        })
        .collect()
}

const OBS11_NOTES: &[&str] = &[
    "Other/o.md",
    "Projects/p.md",
    "Projects/Sub/s.md",
    "Projects/Sub/Deep/d.md",
    "root.md",
];

#[test]
fn obs11_collapsed_parent_hides_descendants() {
    assert_eq!(
        tree(OBS11_NOTES, &[], &["Projects"]),
        [
            "F Other d0 open (1)",
            "N Other/o.md d1",
            "F Projects d0 closed (3)",
            "N root.md d0",
        ]
    );
    // Nothing is collapsed: the whole tree, parents before children.
    assert_eq!(
        tree(OBS11_NOTES, &[], &[]),
        [
            "F Other d0 open (1)",
            "N Other/o.md d1",
            "F Projects d0 open (3)",
            "N Projects/p.md d1",
            "F Projects/Sub d1 open (2)",
            "N Projects/Sub/s.md d2",
            "F Projects/Sub/Deep d2 open (1)",
            "N Projects/Sub/Deep/d.md d3",
            "N root.md d0",
        ]
    );
}

#[test]
fn obs11_collapsed_child_keeps_parent_notes() {
    assert_eq!(
        tree(OBS11_NOTES, &[], &["Projects/Sub"]),
        [
            "F Other d0 open (1)",
            "N Other/o.md d1",
            "F Projects d0 open (3)",
            "N Projects/p.md d1",
            "F Projects/Sub d1 closed (2)",
            "N root.md d0",
        ]
    );
    // A collapsed descendant stays remembered while its parent is collapsed too.
    assert_eq!(
        tree(OBS11_NOTES, &[], &["Projects", "Projects/Sub/Deep"]),
        tree(OBS11_NOTES, &[], &["Projects"])
    );
}

#[test]
fn obs11_synthesizes_missing_ancestors() {
    // A parent-only folder counts its descendants: `A` holds no file itself but shows (1).
    assert_eq!(
        tree(&["A/B/n.md"], &[], &[]),
        ["F A d0 open (1)", "F A/B d1 open (1)", "N A/B/n.md d2"]
    );
    assert_eq!(tree(&["A/B/n.md"], &[], &["A"]), ["F A d0 closed (1)"]);
}

#[test]
fn obs11_folder_count_is_recursive_over_notes_and_html() {
    let notes = ["A/a.md", "A/B/b1.md", "A/B/b2.md", "A/B/C/c.md", "Z/z.md"];
    let html_files = ["A/B/C/page.html", "A/site.html"];
    assert_eq!(
        tree(&notes, &html_files, &[]),
        [
            "F A d0 open (6)",
            "N A/a.md d1",
            "H A/site.html d1",
            "F A/B d1 open (4)",
            "N A/B/b1.md d2",
            "N A/B/b2.md d2",
            "F A/B/C d2 open (2)",
            "N A/B/C/c.md d3",
            "H A/B/C/page.html d3",
            "F Z d0 open (1)",
            "N Z/z.md d1",
        ]
    );
    // Collapsing does not change what a folder counts.
    assert_eq!(
        tree(&notes, &html_files, &["A/B"])[..4],
        [
            "F A d0 open (6)",
            "N A/a.md d1",
            "H A/site.html d1",
            "F A/B d1 closed (4)",
        ]
    );
}

#[test]
fn tree_parent_index_finds_enclosing_folder() {
    let notes: Vec<NoteSummary> = ["A/a.md", "A/B/b.md", "A/B/C/c.md", "r.md"]
        .iter()
        .map(|p| note(p))
        .collect();
    let entries = build_file_tree(&notes, &[], &HashSet::new());
    let row = |path: &str| {
        entries
            .iter()
            .position(|e| match e {
                SidebarEntry::Folder { path: p, .. } => p == path,
                SidebarEntry::Note { rel_path, .. } => rel_path == path,
                _ => false,
            })
            .unwrap()
    };
    assert_eq!(tree_parent_index(&entries, row("A")), None);
    assert_eq!(tree_parent_index(&entries, row("A/a.md")), Some(row("A")));
    assert_eq!(tree_parent_index(&entries, row("A/B")), Some(row("A")));
    assert_eq!(
        tree_parent_index(&entries, row("A/B/b.md")),
        Some(row("A/B"))
    );
    assert_eq!(tree_parent_index(&entries, row("A/B/C")), Some(row("A/B")));
    assert_eq!(
        tree_parent_index(&entries, row("A/B/C/c.md")),
        Some(row("A/B/C"))
    );
    assert_eq!(tree_parent_index(&entries, row("r.md")), None);
    assert_eq!(tree_parent_index(&entries, entries.len()), None);
}

#[test]
fn tree_indent_is_capped_for_deep_rows_and_narrow_lists() {
    assert_eq!(tree_indent_levels(0, 29), 0);
    assert_eq!(tree_indent_levels(3, 29), 3);
    // Never deeper than MAX_TREE_INDENT ...
    assert_eq!(tree_indent_levels(12, 120), MAX_TREE_INDENT);
    // ... and always leaving MIN_TREE_LABEL_COLS for the chevron/icon and name.
    assert_eq!(tree_indent_levels(12, 21), 4);
    assert_eq!(tree_indent_levels(12, 12), 0);
    for width in 0..40 {
        for depth in 0..20 {
            let indent_cols = 2 * tree_indent_levels(depth, width);
            assert!(indent_cols <= width.saturating_sub(MIN_TREE_LABEL_COLS));
        }
    }
}

fn tagged(rel_path: &str, tags: &[&str]) -> NoteSummary {
    NoteSummary {
        tags: tags.iter().map(|t| t.to_string()).collect(),
        ..note(rel_path)
    }
}

#[test]
fn nested_tags_synthesize_parents_with_filter_matching_counts() {
    let notes = [
        tagged("one.md", &["a/b/c"]),
        // Two tags under `a/b` on one note still count that note once for `a` and `a/b`.
        tagged("two.md", &["a/b", "a/b/d"]),
        tagged("three.md", &["a/x", "other"]),
        tagged("four.md", &["other"]),
        tagged("plain.md", &[]),
    ];
    let rows: Vec<(String, usize)> = nested_tag_counts(&notes)
        .into_iter()
        .map(|tc| (tc.tag, tc.count))
        .collect();
    assert_eq!(
        rows,
        [
            ("a".to_string(), 3),
            ("a/b".to_string(), 2),
            ("other".to_string(), 2),
            ("a/b/c".to_string(), 1),
            ("a/b/d".to_string(), 1),
            ("a/x".to_string(), 1),
        ]
    );
    // Every row's count equals the notes the tag filter (`t == tag || t under tag/`) lists.
    for (tag, count) in &rows {
        let listed = notes
            .iter()
            .filter(|n| {
                n.tags
                    .iter()
                    .any(|t| t == tag || t.starts_with(&format!("{tag}/")))
            })
            .count();
        assert_eq!(listed, *count, "count mismatch for #{tag}");
    }
    // A sibling that merely shares a prefix string is not nested: `ab` is not under `a`.
    let rows = nested_tag_counts(&[tagged("n.md", &["ab"]), tagged("m.md", &["a"])]);
    assert_eq!(
        rows,
        [
            TagCount {
                tag: "a".into(),
                count: 1
            },
            TagCount {
                tag: "ab".into(),
                count: 1
            },
        ]
    );
}

#[test]
fn obs11_sibling_with_dash_sorts_after_subtree() {
    assert_eq!(
        tree(
            &["Projects/p.md", "Projects/Sub/s.md", "Projects-old/x.md"],
            &[],
            &[]
        ),
        [
            "F Projects d0 open (2)",
            "N Projects/p.md d1",
            "F Projects/Sub d1 open (1)",
            "N Projects/Sub/s.md d2",
            "F Projects-old d0 open (1)",
            "N Projects-old/x.md d1",
        ]
    );
}

#[test]
fn obs11_html_only_folder_follows_collapse() {
    let notes = ["Projects/p.md"];
    let html_files = ["Projects/Site/index.html", "home.html"];
    assert_eq!(
        tree(&notes, &html_files, &[]),
        [
            "F Projects d0 open (2)",
            "N Projects/p.md d1",
            "F Projects/Site d1 open (1)",
            "H Projects/Site/index.html d2",
            "H home.html d0",
        ]
    );
    assert_eq!(
        tree(&notes, &html_files, &["Projects"]),
        ["F Projects d0 closed (2)", "H home.html d0"]
    );
}

#[test]
fn obs11_flat_vault_renders_as_before() {
    // One level of folders: same rows and order as the previous string-ordered tree.
    assert_eq!(
        tree(
            &[
                "Zeta/z.md",
                "Alpha/b.md",
                "Alpha/a.md",
                "Daily Notes/2026-11-20.md",
                "Inbox.md"
            ],
            &["Alpha/page.html", "index.html"],
            &["Zeta"]
        ),
        [
            "F Alpha d0 open (3)",
            "N Alpha/b.md d1",
            "N Alpha/a.md d1",
            "H Alpha/page.html d1",
            "F Daily Notes d0 open (1)",
            "N Daily Notes/2026-11-20.md d1",
            "F Zeta d0 closed (1)",
            "N Inbox.md d0",
            "H index.html d0",
        ]
    );
}
