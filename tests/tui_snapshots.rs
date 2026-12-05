//! Deterministic Ratatui `TestBackend` snapshot tests for `obsidian-cli`.
//!
//! Uses `insta` to lock rendered TUI frames across core workspace modes,
//! inline editor modes, Braille knowledge graph, inspector pane, and modal overlays.
//! All fixtures scrub OS-dependent filesystem paths and local-timezone `mtime_ms`
//! values so snapshots match byte-for-byte on Windows, macOS, and Linux CI.

use std::{
    fs,
    path::{Path, PathBuf},
};

use obsidian_cli::{
    config::{AppConfig, PageWidthMode, ThemePreset, VaultProfile},
    storage::Storage,
    sync::{FocusTarget, SyncCommand, SyncController},
    ui::{
        self,
        action::Action,
        app::{AppState, Focus, UiState},
        inline_editor::EditorMode,
        overlays::{
            note_form::NoteFormOverlay, quick_switcher::QuickSwitcherOverlay,
            settings::SettingsOverlay, vault_switcher::VaultSwitcherOverlay, Overlay,
        },
        theme::Theme,
    },
    vault::vault_from_dir,
};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};
use tokio::sync::{mpsc, watch};

/// Converts a Ratatui [`Buffer`] into a deterministic, human-readable UTF-8 string
/// suitable for `insta::assert_snapshot!`.
///
/// Each row is extracted cell-by-cell (skipping continuation cells of double-width
/// glyphs), trailing spaces are trimmed per line, and rows are joined with `\n`.
fn buffer_to_snapshot_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::with_capacity(area.height as usize);
    for y in area.top()..area.bottom() {
        let mut row = String::with_capacity(area.width as usize);
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell((x, y)) {
                if cell.diff_option == ratatui::buffer::CellDiffOption::Skip {
                    continue;
                }
                let sym = cell.symbol();
                if sym.is_empty() {
                    row.push(' ');
                } else {
                    row.push_str(sym);
                }
            }
        }
        lines.push(row.trim_end_matches(' ').to_string());
    }
    lines.join("\n")
}

/// Renders a single frame of the full TUI into a `TestBackend` of size `width x height`
/// and returns its deterministic text snapshot representation.
fn render_snapshot(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    terminal
        .draw(|frame| {
            let _ = ui::draw(frame, app, ui);
        })
        .expect("draw test frame");
    buffer_to_snapshot_string(terminal.backend().buffer())
}

/// Scrubs local-timezone filesystem timestamps (`mtime_ms`) from loaded notes so
/// `inspector::format_mtime_short` renders a deterministic `"—"` across all timezones.
fn scrub_dynamic_timestamps(app: &mut AppState) {
    for note in &mut app.notes {
        note.mtime_ms = 0;
    }
    if let Some(active) = app.active_note.as_mut() {
        active.summary.mtime_ms = 0;
    }
}

fn populate_sample_vault(root: &Path) {
    fs::create_dir_all(root.join("Projects")).unwrap();
    fs::create_dir_all(root.join("Engineering")).unwrap();
    fs::create_dir_all(root.join("Daily Notes")).unwrap();
    fs::create_dir_all(root.join(".obsidian")).unwrap();

    fs::write(
        root.join(".obsidian/daily-notes.json"),
        "{\"folder\": \"Daily Notes\", \"format\": \"YYYY-MM-DD\"}\n",
    )
    .unwrap();

    fs::write(
        root.join("Projects/Q4 Architecture RFC.md"),
        r#"---
status: active
owner: Alex Rivera
created: 2026-11-12
aliases: [RFC-042, Core Architecture]
tags: [architecture, rust, knowledge-graph]
---

# Q4 Architecture RFC

> [!tip] Zero-Auth Local-First Design
> Read native `obsidian.json` vaults directly with incremental `mtime_ms` indexing and <2ms FTS5 queries.

## Core Pillars

- [x] Incremental SQLite WAL + FTS5 index in [[Storage Engine|SQLite Storage]]
- [ ] Interactive Braille graph renderer in [[Graph Layout]]
- [ ] Ship stdio MCP server per [[MCP Agent Spec]]

See [[Release Checklist]] and [OpenAPI Reference](https://github.com/BiteFoundry/obsidian) before tagging `v0.5.0`.

```rust
let graph = storage.get_graph(&vault.id, Some("Projects/Q4 Architecture RFC.md"), 2)?;
```
"#,
    )
    .unwrap();

    fs::write(
        root.join("Engineering/Storage Engine.md"),
        r#"---
status: shipped
tags: [architecture, sqlite, performance]
---

# Storage Engine

Backed by SQLite WAL (`busy_timeout = 5000`) and FTS5 for [[Q4 Architecture RFC]].
Uses [[SQLite FTS5]] and feeds [[Graph Layout]].
Benchmarked in [[Benchmarks]].
"#,
    )
    .unwrap();

    fs::write(
        root.join("Engineering/Graph Layout.md"),
        r#"---
status: in-progress
tags: [architecture, tui, knowledge-graph]
---

# Graph Layout

Deterministic radial + Fermat spiral layout for [[Q4 Architecture RFC]] rendered via Ratatui Braille Canvas.
Reads adjacency lists from [[Storage Engine]].
"#,
    )
    .unwrap();

    fs::write(
        root.join("Engineering/MCP Agent Spec.md"),
        r#"---
status: shipped
tags: [mcp, agent, architecture]
---

# MCP Agent Spec

Defines typed JSON-RPC 2.0 tools for [[Q4 Architecture RFC]] with `confirm: true` trash safety.
Verified by [[Release Checklist]].
"#,
    )
    .unwrap();

    fs::write(
        root.join("Engineering/SQLite FTS5.md"),
        r#"---
tags: [sqlite, search]
---

# SQLite FTS5

Tokenizer `unicode61 remove_diacritics 2` supporting [[Storage Engine]] and [[Benchmarks]].
"#,
    )
    .unwrap();

    fs::write(
        root.join("Engineering/Benchmarks.md"),
        r#"---
tags: [performance, sqlite]
---

# Benchmarks

Incremental reindex scans 1,000 notes in 4ms on [[Storage Engine]] and [[SQLite FTS5]].
"#,
    )
    .unwrap();

    fs::write(
        root.join("Projects/Release Checklist.md"),
        r#"---
status: ready
tags: [release, project/q4]
---

# Release Checklist

Tracking release readiness for [[Q4 Architecture RFC]] and [[MCP Agent Spec]].

- [x] Verify cross-platform snapshot tests
- [ ] Publish package release
"#,
    )
    .unwrap();

    fs::write(
        root.join("Daily Notes/2026-11-20.md"),
        r#"---
created: 2026-11-20
tags: [daily, standup]
---

# 2026-11-20

- [x] Review [[Q4 Architecture RFC]] and [[Storage Engine]]
- [ ] Run final E2E suite for [[Release Checklist]]
"#,
    )
    .unwrap();
}

struct SnapshotFixture {
    _tmp: tempfile::TempDir,
    app: AppState,
    ui: UiState,
}

impl SnapshotFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let vault_root = tmp.path().join("Acme Second Brain");
        fs::create_dir_all(&vault_root).unwrap();
        populate_sample_vault(&vault_root);

        let vault = vault_from_dir(&vault_root, Some("Acme Second Brain"));
        let second_vault = VaultProfile {
            id: "v-personal".into(),
            name: "Personal Zettelkasten".into(),
            path: PathBuf::from("/vaults/personal-zettelkasten"),
            discovered: true,
            open_in_obsidian: false,
            ts: None,
            daily_folder: None,
            daily_format: None,
            attachments_folder: None,
        };
        let third_vault = VaultProfile {
            id: "v-handbook".into(),
            name: "Engineering Handbook".into(),
            path: PathBuf::from("/vaults/engineering-handbook"),
            discovered: false,
            open_in_obsidian: false,
            ts: None,
            daily_folder: None,
            daily_format: None,
            attachments_folder: None,
        };

        let cfg = AppConfig {
            load_failed: true, // prevent touching real user config.toml
            active_vault: vault.name.clone(),
            vaults: vec![vault.clone(), second_vault, third_vault],
            theme: ThemePreset::ObsidianDark,
            page_width: PageWidthMode::Centered,
            show_sidebar: true,
            show_inspector: true,
            inline_images: false,
            ..AppConfig::default()
        };

        let storage = Storage::open_in_memory().expect("in-memory sqlite");
        storage.sync_vault(&vault).expect("sync fixture vault");
        storage
            .set_bookmark(&vault.id, "Projects/Q4 Architecture RFC.md", true)
            .unwrap();

        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);

        let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
        // Prevent host-discovered vaults from `%APPDATA%/obsidian/obsidian.json` from
        // leaking into `app.vaults` and breaking cross-machine snapshot determinism.
        app.vaults = cfg.vaults.clone();
        let mut ui = UiState::from_config(&cfg);
        ui.theme = Theme::obsidian_dark();
        app.reload_from_storage(&mut ui);
        app.open_note(&mut ui, "Projects/Q4 Architecture RFC.md", false);
        ui.focus = Focus::Canvas;
        ui.toasts.clear();
        scrub_dynamic_timestamps(&mut app);

        Self { _tmp: tmp, app, ui }
    }
}

#[test]
fn snapshot_main_three_pane_rendered_120x36() {
    let mut fx = SnapshotFixture::new();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_main_narrow_layout_80x24() {
    let mut fx = SnapshotFixture::new();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 80, 24);
    insta::assert_snapshot!(rendered);
}

#[test]
fn narrow_header_uses_space_left_by_hidden_action_pills() {
    let mut fx = SnapshotFixture::new();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 60, 20);
    let header = rendered.lines().next().unwrap();
    assert!(header.contains("Acme Second Brain"));
    assert!(header.contains("/ Projects / Q4 Architecture"));
    assert!(!header.contains("[Graph g r]"));
}

#[test]
fn narrow_help_title_descriptions_and_footer_fit_at_60x20() {
    let mut fx = SnapshotFixture::new();
    fx.ui.open_overlay(Overlay::Help { scroll: 0 });
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 60, 20);
    let title = rendered
        .lines()
        .find(|row| row.contains("Obsidian Keybindings"))
        .unwrap();
    assert!(title.contains("j/k Scroll"));
    assert!(title.contains('…') && title.contains(" ✕ Esc "), "{title}");
    assert!(rendered.contains("Ctrl+O / Ctrl+K / Ctrl+P"));
    assert!(rendered.contains("Quick Switcher &"), "{rendered}");
    assert!(rendered.contains("Command Palette"), "{rendered}");
    let footer = rendered.lines().last().unwrap();
    for hint in ["/ Search", "g r Graph", ", Cfg", "T Theme", "? Help"] {
        assert!(footer.contains(hint), "missing {hint}: {footer}");
    }
    assert!(rendered
        .lines()
        .nth(1)
        .unwrap()
        .contains("1F  2#  3M  4O  5T"));
}

#[test]
fn snapshot_inline_editor_rendered_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::OpenNoteEditor, &mut fx.ui);
    if let Some(ed) = fx.ui.inline_editor.as_mut() {
        ed.mode = EditorMode::Rendered;
    }
    fx.app.dispatch(Action::MoveDown, &mut fx.ui);
    fx.ui.toasts.clear();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_inline_editor_live_preview_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::OpenNoteEditor, &mut fx.ui);
    if let Some(ed) = fx.ui.inline_editor.as_mut() {
        ed.mode = EditorMode::LivePreview;
    }
    fx.app.dispatch(Action::MoveDown, &mut fx.ui);
    fx.ui.toasts.clear();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_inline_editor_source_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::OpenNoteEditor, &mut fx.ui);
    if let Some(ed) = fx.ui.inline_editor.as_mut() {
        ed.mode = EditorMode::Source;
    }
    fx.app.dispatch(Action::MoveDown, &mut fx.ui);
    fx.ui.toasts.clear();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_graph_view_braille_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::ToggleGraphView, &mut fx.ui);
    fx.ui.graph_selected = 1;
    fx.ui.toasts.clear();
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn graph_hud_at_120x40_fits_controls_hints_and_complete_tags() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::ToggleGraphView, &mut fx.ui);
    fx.ui.show_inspector = false;
    fx.ui.graph_selected = fx
        .app
        .graph
        .nodes
        .iter()
        .position(|node| node.resolved)
        .unwrap();
    fx.app.active_note.as_mut().unwrap().summary.title = "A very long name ".repeat(6);
    let node = &mut fx.app.graph.nodes[fx.ui.graph_selected];
    node.title = "Short title".into();
    node.tags = vec!["first-tag".into(), "oversized-tag".repeat(8)];

    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 40);
    let rows: Vec<_> = rendered.lines().collect();
    assert!(rows[1].contains("edges [-]"));
    assert!(rows[2].ends_with("[Drag] Move/Pan"));
    assert!(rows[38].contains("#first-tag"));
    assert!(!rows[38].contains("oversized"));
}

#[test]
fn graph_hud_shows_local_depth_with_all_panes_at_120x40() {
    let mut fx = SnapshotFixture::new();
    fx.app.dispatch(Action::ToggleGraphView, &mut fx.ui);
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 40);
    let hud = rendered.lines().nth(1).unwrap();
    assert!(hud.contains("Local Graph · Depth 2"), "{hud}");
    assert!(hud.contains("[+]"));
    assert!(!hud.contains("[Reset]"));
}

#[test]
fn snapshot_inspector_backlinks_focused_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.show_inspector = true;
    fx.ui.focus = Focus::Inspector;
    fx.ui.inspector_selected = 1;
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_quick_switcher_120x36() {
    let mut fx = SnapshotFixture::new();
    let mut qs = QuickSwitcherOverlay::new();
    qs.query = "arch".into();
    fx.ui.open_overlay(Overlay::QuickSwitcher(qs));
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_vault_switcher_120x36() {
    let mut fx = SnapshotFixture::new();
    // Replace the tempdir path on the active vault with a deterministic virtual POSIX path
    // so the Vault Switcher overlay never leaks host-specific temp directories.
    fx.app.active_vault.path = PathBuf::from("/vaults/acme-second-brain");
    if let Some(first) = fx.app.vaults.first_mut() {
        first.path = PathBuf::from("/vaults/acme-second-brain");
        first.discovered = true;
    }
    let vs = VaultSwitcherOverlay::new(&fx.app);
    fx.ui.open_overlay(Overlay::VaultSwitcher(vs));
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_settings_120x36() {
    let mut fx = SnapshotFixture::new();
    let settings = SettingsOverlay::from_state(&fx.app, &fx.ui);
    fx.ui.open_overlay(Overlay::Settings(settings));
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_help_keymap_120x36() {
    let mut fx = SnapshotFixture::new();
    fx.ui.open_overlay(Overlay::Help { scroll: 0 });
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_new_note_form_120x36() {
    let mut fx = SnapshotFixture::new();
    let mut form = NoteFormOverlay::new_note("Projects".into());
    form.title = "Snapshot Testing Guide".into();
    form.tags = "testing, tui".into();
    fx.ui.open_overlay(Overlay::NoteForm(form));
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}

#[test]
fn snapshot_overlay_theme_picker_120x36() {
    let mut fx = SnapshotFixture::new();
    // Use builtin-only catalog so host ~/.config/*/themes/ files never leak into snapshots.
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "obsidian-dark");
    fx.ui.open_overlay(Overlay::ThemePicker(Box::new(picker)));
    let rendered = render_snapshot(&fx.app, &mut fx.ui, 120, 36);
    insta::assert_snapshot!(rendered);
}
