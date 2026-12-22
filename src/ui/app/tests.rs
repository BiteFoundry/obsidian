use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};
use tokio::sync::{mpsc, watch};

use super::*;
use crate::{
    config::AppConfig,
    models::{CoreEvent, IndexStats, NoteBlock, SidebarTab},
    storage::Storage,
    ui::{
        action::Action,
        hitmap::{ButtonId, HitMap, HitTarget},
        keymap::KeyMap,
        overlays::{Overlay, OverlayKind},
        sidebar::{build_sidebar_entries, SidebarEntry},
    },
};
use crate::{
    config::ImageProtocolPreference,
    img_preview::TerminalImageProtocol,
    models::BacklinkEntry,
    sync::{FocusTarget, SyncCommand, SyncController},
    ui::{self, event::key_to_action},
    vault::vault_from_dir,
};
use std::fs;

fn make_valid_png_bytes() -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([120, 80, 240, 255]));
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    buf.into_inner()
}

fn make_harness(root: &std::path::Path, name: &str) -> (AppState, UiState) {
    let vault = vault_from_dir(root, Some(name));
    let cfg = AppConfig {
        load_failed: true, // prevent tests from touching real user config.toml
        ..AppConfig::default()
    };
    let storage = Storage::open_in_memory().unwrap();
    storage.sync_vault(&vault).unwrap();
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
    let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
    let mut ui = UiState::from_config(&cfg);
    app.reload_from_storage(&mut ui);
    (app, ui)
}

fn draw_frame(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> HitMap {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut hitmap = HitMap::new();
    terminal
        .draw(|f| {
            ui::draw(f, app, ui);
            hitmap = ui.last_hitmap.clone();
        })
        .unwrap();
    hitmap
}

#[test]
fn sidebar_wheel_scrolls_twenty_visible_rows_without_moving_canvas_focus() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..50 {
        fs::write(tmp.path().join(format!("Note{i:02}.md")), "# Note\n").unwrap();
    }
    let (mut app, mut ui) = make_harness(tmp.path(), "SidebarScrollVault");
    ui.focus = Focus::Canvas;
    let hitmap = draw_frame(&app, &mut ui, 120, 24);
    let top = hitmap.region_of(HitTarget::SidebarRow(0)).unwrap();
    assert!(hitmap.region_of(HitTarget::SidebarRow(19)).is_some());
    assert!(hitmap.region_of(HitTarget::SidebarRow(20)).is_none());
    let (col, row) = (top.x, top.y);

    app.dispatch(Action::MouseScrollDown { col, row }, &mut ui);
    assert_eq!(ui.sidebar_scroll, 3);
    let hitmap = draw_frame(&app, &mut ui, 120, 24);
    assert_eq!(hitmap.hit(row, col), Some(HitTarget::SidebarRow(3)));
    assert!(hitmap.region_of(HitTarget::SidebarRow(22)).is_some());
    assert_eq!(ui.focus, Focus::Canvas);
    assert_eq!(ui.sidebar_selected, 0);

    app.dispatch(Action::MouseScrollUp { col, row }, &mut ui);
    assert_eq!(ui.sidebar_scroll, 0);
    let hitmap = draw_frame(&app, &mut ui, 120, 24);
    assert_eq!(hitmap.hit(row, col), Some(HitTarget::SidebarRow(0)));

    ui.focus = Focus::Sidebar;
    app.dispatch(Action::JumpBottom, &mut ui);
    let hitmap = draw_frame(&app, &mut ui, 120, 24);
    assert_eq!(ui.sidebar_scroll, 30);
    assert_eq!(hitmap.hit(row, col), Some(HitTarget::SidebarRow(30)));
    assert_eq!(ui.sidebar_selected, 49);
}

#[test]
fn quick_switcher_finds_body_only_matches_without_duplicate_notes() {
    use crate::ui::overlays::quick_switcher::{QuickSwitcherOverlay, SwitcherItem};

    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Alpha.md"),
        "# Alpha\n\nContains zirconium.\n",
    )
    .unwrap();
    let (app, _) = make_harness(tmp.path(), "SearchVault");
    let mut switcher = QuickSwitcherOverlay::new();
    for query in ["zirconium", "alpha"] {
        switcher.query = query.into();
        let items = switcher.items(&app);
        let paths: Vec<_> = items
            .iter()
            .filter_map(|item| match item {
                SwitcherItem::Note { rel_path, .. } => Some(rel_path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(paths, ["Alpha.md"], "query: {query}");
    }
    switcher.query = ">zirconium".into();
    assert!(switcher.items(&app).is_empty());
}

#[test]
fn ascii_workspace_draws_ascii_chrome_with_all_panes_visible() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Alpha.md"),
        "# Alpha\n\nA selected paragraph.\n\n- [ ] Task\n- Bullet point\n\n> [!tip] Tip title\n> Callout content\n\n---\n\n## Section\n\nSee [[Beta]] and [[Missing]].\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("Beta.md"),
        "# Beta\n\nBacklink to [[Alpha]].\n",
    )
    .unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ASCII Vault");
    app.open_note(&mut ui, "Alpha.md", false);
    ui.icons = bitefoundry_tui_chrome::IconSet::ascii();
    ui.show_sidebar = true;
    ui.show_inspector = true;
    ui.focus = Focus::Canvas;
    ui.canvas_selected_block = 1;
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal
        .draw(|frame| {
            ui::draw(frame, &app, &mut ui);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    for cell in &buffer.content {
        assert!(cell.symbol().is_ascii(), "non-ASCII cell: {cell:?}");
    }
    let content: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
    for expected in [
        "[S] * ASCII Vault v",
        "[e Edit]",
        "[ ] Task",
        "| i TIP",
        "Linked Mentions",
        "Outgoing Links",
        "Outline",
    ] {
        assert!(content.contains(expected), "missing {expected}");
    }
}

#[test]
fn no_nerd_fonts_draws_ascii_settings_switcher_graph_and_help() {
    use crate::ui::overlays::build_help_lines;

    let tmp = tempfile::tempdir().unwrap();
    let beta = "Beta With A Long Enough Title To Need Truncation";
    fs::write(
        tmp.path().join("Alpha.md"),
        format!("# Alpha\n\n[[{beta}]]\n"),
    )
    .unwrap();
    fs::write(
        tmp.path().join(format!("{beta}.md")),
        format!("# {beta}\n\n[[Alpha]]\n"),
    )
    .unwrap();
    let (mut app, _) = make_harness(tmp.path(), "ASCII Vault");
    let mut ui = UiState::from_config_with_options(&app.cfg, None, true);
    assert!(ui.icons.is_ascii());
    ui.show_sidebar = true;
    ui.show_inspector = true;
    app.open_note(&mut ui, "Alpha.md", false);

    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    let mut render_ascii = |app: &AppState, ui: &mut UiState| -> String {
        terminal
            .draw(|frame| {
                ui::draw(frame, app, ui);
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| {
                assert!(cell.symbol().is_ascii(), "non-ASCII cell: {cell:?}");
                cell.symbol()
            })
            .collect()
    };

    app.dispatch(Action::OpenOverlay(OverlayKind::Settings), &mut ui);
    assert!(render_ascii(&app, &mut ui).contains("Settings | Enter/Left/Right"));
    ui.close_overlay();

    app.dispatch(Action::OpenOverlay(OverlayKind::QuickSwitcher), &mut ui);
    let Some(Overlay::QuickSwitcher(switcher)) = ui.overlay.as_mut() else {
        panic!("missing Quick Switcher");
    };
    switcher.query = "beta".into();
    let switcher = render_ascii(&app, &mut ui);
    assert!(switcher.contains("beta|"));
    assert!(switcher.contains("* Beta"));
    assert!(switcher.contains("<-1"));
    ui.close_overlay();

    app.dispatch(Action::ToggleGraphView, &mut ui);
    let graph = render_ascii(&app, &mut ui);
    assert!(graph.contains("Local Graph | Depth 2"));
    assert!(graph.contains("@ Alpha"));
    assert!(graph.contains("* Beta With A Long ."), "{graph}");

    app.dispatch(Action::OpenOverlay(OverlayKind::Help), &mut ui);
    assert!(render_ascii(&app, &mut ui).contains("[x Esc]"));
    assert!(build_help_lines(&ui)
        .iter()
        .flat_map(|line| &line.spans)
        .all(|span| span.content.is_ascii()));
}

#[test]
fn open_url_refuses_local_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Links");
    for url in ["file:///example.md", r"\\server\share"] {
        app.dispatch(Action::OpenUrl(url.into()), &mut ui);
        let toast = ui.toasts.latest().unwrap();
        assert_eq!(toast.level, ui::toast::ToastKind::Error);
        assert!(toast.message.contains("Only HTTP"));
    }
}

#[test]
fn attachment_requires_a_note_and_reports_read_and_append_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Note.md");
    let src = tmp.path().join("example.png");
    fs::write(&src, b"attachment").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Attachments");
    app.dispatch(Action::AttachLocalFile(src.clone()), &mut ui);
    assert!(ui.toasts.latest().unwrap().message.contains("Open a note"));
    assert!(!tmp.path().join("Attachments").exists());

    fs::write(&path, "# Note").unwrap();
    app.storage.sync_vault(&app.active_vault).unwrap();
    app.open_note(&mut ui, "Note.md", false);
    app.dispatch(
        Action::AttachLocalFile(tmp.path().join("missing.png")),
        &mut ui,
    );
    assert!(ui.toasts.latest().unwrap().message.contains("Cannot read"));
    assert!(!tmp.path().join("Attachments").exists());

    fs::remove_file(path).unwrap();
    app.dispatch(Action::AttachLocalFile(src), &mut ui);
    let toast = ui.toasts.latest().unwrap();
    assert_eq!(toast.level, ui::toast::ToastKind::Error);
    assert!(toast.message.contains("Failed to read note"));
}

#[test]
fn overlay_external_editor_handoffs_flush_dirty_note() {
    for open in [
        Action::OpenOverlay(OverlayKind::QuickSwitcher),
        Action::OpenContextMenuKeyboard,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Alpha.md");
        fs::write(&path, "# Alpha\n").unwrap();
        let (mut app, mut ui) = make_harness(tmp.path(), "Editor");
        app.dispatch(Action::OpenNoteEditor, &mut ui);
        app.dispatch(Action::Paste("Pending text".into()), &mut ui);
        assert!(ui.inline_editor.as_ref().unwrap().dirty);
        app.dispatch(open, &mut ui);
        match ui.overlay.as_mut().unwrap() {
            Overlay::QuickSwitcher(s) => s.query = ">external $editor".into(),
            Overlay::ContextMenu(m) => {
                m.selected = m
                    .items
                    .iter()
                    .position(|item| item.label.contains("$EDITOR"))
                    .unwrap()
            }
            _ => panic!("expected action menu"),
        }
        app.dispatch(Action::Activate, &mut ui);
        assert!(ui.inline_editor.is_none());
        assert_eq!(
            app.pending_external_editor,
            Some(app.active_vault.path.join("Alpha.md"))
        );
        assert!(fs::read_to_string(path).unwrap().contains("Pending text"));
    }
}

#[test]
fn failed_delete_preserves_dirty_editor() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Note.md"), "# Note\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Editor");
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    app.dispatch(Action::Paste("Pending text".into()), &mut ui);
    fs::write(tmp.path().join(".trash"), "not a directory").unwrap();
    app.dispatch(Action::DeleteActiveNoteConfirmed, &mut ui);
    assert!(ui.inline_editor.as_ref().unwrap().dirty);
    assert!(tmp.path().join("Note.md").is_file());
    assert_eq!(
        ui.toasts.latest().unwrap().level,
        ui::toast::ToastKind::Error
    );
}

#[test]
fn closing_settings_after_hiding_inspector_focuses_canvas() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Settings");
    ui.focus = Focus::Inspector;
    app.dispatch(Action::OpenOverlay(OverlayKind::Settings), &mut ui);
    app.dispatch(Action::MoveDown, &mut ui);
    app.dispatch(Action::MoveDown, &mut ui);
    app.dispatch(Action::Activate, &mut ui);
    app.dispatch(Action::CloseOverlay, &mut ui);
    assert!(!ui.show_inspector);
    assert!(!app.cfg.show_inspector);
    assert_eq!(ui.focus, Focus::Canvas);
}

#[test]
fn quit_confirm_prompts_for_a_dirty_inline_edit_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Alpha.md");
    let original = "# Alpha\n\nOriginal text.\n";
    fs::write(&path, original).unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "QuitVault");
    app.open_note(&mut ui, "Alpha.md", false);
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    app.dispatch(Action::Paste("Pending text".into()), &mut ui);
    assert!(ui.inline_editor.as_ref().unwrap().dirty);

    app.dispatch(Action::QuitConfirm, &mut ui);
    assert!(!ui.should_quit);
    let Some(Overlay::Confirm(confirm)) = &ui.overlay else {
        panic!("expected discard confirmation");
    };
    assert_eq!(confirm.on_confirm, Action::ForceQuitDiscard);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    app.dispatch(Action::CloseOverlay, &mut ui);
    assert!(ui
        .inline_editor
        .as_ref()
        .unwrap()
        .composer
        .text()
        .contains("Pending text"));
    app.dispatch(Action::QuitConfirm, &mut ui);
    app.dispatch(Action::Activate, &mut ui);
    assert!(ui.should_quit);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn p0_overlay_backdrop_closes_modal_without_clickthrough_or_esc_trap() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody A\n").unwrap();
    fs::write(tmp.path().join("Beta.md"), "# Beta\n\nBody B\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "BackdropVault");
    app.open_note(&mut ui, "Alpha.md", false);
    ui.focus = Focus::Canvas;

    // First draw without overlay to locate Beta's sidebar row coordinates.
    let base_map = draw_frame(&app, &mut ui, 120, 34);
    let beta_row = base_map
        .region_of(HitTarget::SidebarRow(1))
        .expect("Beta row in sidebar");

    // Open Settings overlay and redraw: underlying sidebar must NOT be in hitmap!
    app.dispatch(Action::OpenOverlay(OverlayKind::Settings), &mut ui);
    assert!(ui.overlay.is_some());
    assert_eq!(ui.focus, Focus::Overlay);
    let ov_map = draw_frame(&app, &mut ui, 120, 34);
    assert_eq!(
        ov_map.hit(beta_row.y, beta_row.x + 1),
        Some(HitTarget::OverlayBackdrop)
    );

    // Clicking outside the modal where SidebarRow(1) sits must close the overlay,
    // restore Canvas focus, and NOT switch active_note to Beta!
    app.dispatch(
        Action::MouseClick {
            col: beta_row.x + 1,
            row: beta_row.y,
        },
        &mut ui,
    );
    assert!(ui.overlay.is_none());
    assert_eq!(ui.focus, Focus::Canvas);
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Alpha.md"
    );

    // Even if focus somehow diverged while an overlay is open, Esc (`ClearTagFilter`) still closes it.
    app.dispatch(Action::OpenOverlay(OverlayKind::Help), &mut ui);
    ui.focus = Focus::Sidebar;
    app.dispatch(Action::ClearTagFilter, &mut ui);
    assert!(ui.overlay.is_none());
}

#[test]
fn p0_right_click_sidebar_row_targets_clicked_note_not_active_note() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nKeep me.\n").unwrap();
    fs::write(tmp.path().join("Beta.md"), "# Beta\n\nTrash me.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ContextVault");
    app.open_note(&mut ui, "Alpha.md", false);
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Alpha.md"
    );

    let hitmap = draw_frame(&app, &mut ui, 120, 34);
    let beta_row = hitmap
        .region_of(HitTarget::SidebarRow(1))
        .expect("Beta row in sidebar");

    // Right-click Beta while Alpha is active
    app.dispatch(
        Action::OpenContextMenu {
            col: beta_row.x + 2,
            row: beta_row.y,
        },
        &mut ui,
    );
    assert!(matches!(ui.overlay, Some(Overlay::ContextMenu(_))));
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Beta.md"
    );

    // Choose "Move Note to .trash/" (last item) and confirm
    if let Some(Overlay::ContextMenu(ref mut cm)) = ui.overlay {
        cm.selected = cm.items.len() - 1;
    }
    app.dispatch(Action::Activate, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::Confirm(_))));

    // Right-clicking while Confirm modal is open must be blocked!
    app.dispatch(Action::OpenContextMenu { col: 5, row: 5 }, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::Confirm(_))));

    // Muscle-memory Enter / lowercase 'y' are ignored on destructive delete confirm!
    app.dispatch(Action::Activate, &mut ui);
    app.dispatch(Action::Input('y'), &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::Confirm(_))));
    assert!(tmp.path().join("Beta.md").is_file());

    // Confirm trash with Shift+Y -> Beta is trashed, Alpha survives!
    app.dispatch(Action::Input('Y'), &mut ui);
    assert!(tmp.path().join("Alpha.md").is_file());
    assert!(!tmp.path().join("Beta.md").exists());
}

#[test]
fn p0_global_keymap_does_not_hijack_overlay_shortcuts() {
    let km = KeyMap;
    for (ch, expected) in [
        ('y', Action::Input('y')),
        ('G', Action::Input('G')),
        ('?', Action::Input('?')),
        ('.', Action::Input('.')),
    ] {
        let mods = if ch.is_ascii_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        let act = key_to_action(
            KeyEvent::new(KeyCode::Char(ch), mods),
            Focus::Overlay,
            CanvasMode::Note,
            &km,
            false,
        );
        assert_eq!(act, Some(expected), "char '{ch}' must reach overlay");
    }
    // Ctrl+C still triggers QuitConfirm inside overlays
    let quit = key_to_action(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        Focus::Overlay,
        CanvasMode::Note,
        &km,
        false,
    );
    assert_eq!(quit, Some(Action::QuitConfirm));
}

#[test]
fn p1_inspector_scroll_windowing_and_clickable_outline() {
    let tmp = tempfile::tempdir().unwrap();
    let mut md = String::from("# Doc\n\n");
    for i in 1..=12 {
        md.push_str(&format!(
            "## Heading {i}\n\nParagraph {i} with [[Link{i}]].\n\n"
        ));
    }
    fs::write(tmp.path().join("Doc.md"), &md).unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "InspectorVault");
    app.open_note(&mut ui, "Doc.md", false);

    // Populate 10 backlinks to exercise backlink scroll windowing in a compact viewport
    if let Some(detail) = app.active_note.as_mut() {
        detail.backlinks = (0..10)
            .map(|i| BacklinkEntry {
                source_path: format!("Src{i}.md"),
                source_title: format!("Source {i}"),
                context_snippet: format!("Snippet {i}"),
                heading: None,
                is_embed: false,
            })
            .collect();
    }
    ui.focus = Focus::Inspector;
    ui.inspector_selected = 9; // last backlink
    let map_bl = draw_frame(&app, &mut ui, 120, 26);
    assert!(
        map_bl.region_of(HitTarget::InspectorBacklink(9)).is_some(),
        "selected backlink #9 must scroll into viewport"
    );

    // Select last outgoing link -> must scroll into viewport
    let bl_len = app.active_note.as_ref().unwrap().backlinks.len();
    let ol_len = app.active_note.as_ref().unwrap().outgoing_links.len();
    ui.inspector_selected = bl_len + ol_len - 1;
    let map_ol = draw_frame(&app, &mut ui, 120, 26);
    assert!(
        map_ol
            .region_of(HitTarget::InspectorOutgoing(ol_len - 1))
            .is_some(),
        "selected outgoing link must scroll into viewport"
    );

    // Select last outline heading -> must scroll into viewport and clicking it jumps Canvas!
    let h_len = app.active_note.as_ref().unwrap().parsed.headings.len();
    let target_heading_idx = h_len - 1;
    let target_line = app.active_note.as_ref().unwrap().parsed.headings[target_heading_idx].line_no;
    ui.inspector_selected = bl_len + ol_len + target_heading_idx;
    let map_h = draw_frame(&app, &mut ui, 120, 26);
    let h_rect = map_h
        .region_of(HitTarget::InspectorOutline(target_heading_idx))
        .expect("selected outline heading must be visible & clickable");

    app.dispatch(
        Action::MouseClick {
            col: h_rect.x + 2,
            row: h_rect.y,
        },
        &mut ui,
    );
    assert_eq!(ui.focus, Focus::Canvas);
    let jumped_block = &app.active_note.as_ref().unwrap().parsed.blocks[ui.canvas_selected_block];
    assert!(jumped_block.line_no() >= target_line);
}

#[test]
fn p1_indented_task_checkbox_and_missing_image_index_alignment() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Attachments")).unwrap();
    fs::write(
        tmp.path().join("Attachments/real.png"),
        make_valid_png_bytes(),
    )
    .unwrap();
    fs::write(
        tmp.path().join("TasksAndImages.md"),
        "# TasksAndImages\n\n    - [ ] Indented task\n\n![[missing.png]]\n\n![[real.png]]\n",
    )
    .unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "TaskImgVault");
    app.open_note(&mut ui, "TasksAndImages.md", false);
    ui.focus = Focus::Sidebar;
    let hitmap = draw_frame(&app, &mut ui, 120, 34);

    // 1. Indented task checkbox (indent=4): checkbox is at x_off = 6..8, well past old width 6!
    let task_line_no = app.active_note.as_ref().unwrap().parsed.tasks[0].line_no;
    let chk_rect = hitmap
        .region_of(HitTarget::TaskCheckbox {
            line_no: task_line_no,
        })
        .expect("indented task checkbox hit target");
    assert!(
        chk_rect.width >= 10,
        "expected hit width >= indent(4)+6=10, got {}",
        chk_rect.width
    );
    // Clicking right on the indented checkbox (`x + 7`) toggles it AND focuses Canvas!
    app.dispatch(
        Action::MouseClick {
            col: chk_rect.x + 7,
            row: chk_rect.y,
        },
        &mut ui,
    );
    assert_eq!(ui.focus, Focus::Canvas);
    assert!(app.active_note.as_ref().unwrap().parsed.tasks[0].checked);

    // 2. Missing image must NOT shift `real.png`'s ImageChip index (must be ImageChip(0) matching detail.images[0]).
    assert_eq!(app.active_note.as_ref().unwrap().images.len(), 1);
    assert!(hitmap.region_of(HitTarget::ImageChip(0)).is_some());
    assert!(
        hitmap.region_of(HitTarget::ImageChip(1)).is_none(),
        "missing image must not shift real.png to ImageChip(1)"
    );

    // 3. Sidebar Tasks tab checkbox click toggles task directly.
    app.dispatch(Action::SetSidebarTab(SidebarTab::Tasks), &mut ui);
    let task_map = draw_frame(&app, &mut ui, 120, 34);
    let sb_chk = task_map
        .region_of(HitTarget::SidebarTaskCheckbox(0))
        .expect("sidebar task checkbox");
    app.dispatch(
        Action::MouseClick {
            col: sb_chk.x + 1,
            row: sb_chk.y,
        },
        &mut ui,
    );
    assert!(!app.active_note.as_ref().unwrap().parsed.tasks[0].checked);
}

#[test]
fn p1_switch_vault_resets_state_and_core_event_ignores_other_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let v1_dir = tmp.path().join("VaultOne");
    let v2_dir = tmp.path().join("VaultTwo");
    fs::create_dir_all(v1_dir.join("Sub")).unwrap();
    fs::create_dir_all(&v2_dir).unwrap();
    fs::write(v1_dir.join("Sub/One.md"), "# One\n\n#alpha\n").unwrap();
    fs::write(v2_dir.join("Two.md"), "# Two\n\nHello vault 2.\n").unwrap();

    let (mut app, mut ui) = make_harness(&v1_dir, "VaultOne");
    let v2 = vault_from_dir(&v2_dir, Some("VaultTwo"));
    app.vaults.push(v2.clone());

    ui.active_tag_filter = Some("alpha".into());
    ui.collapsed_folders.insert("Sub".into());
    ui.sidebar_selected = 5;
    ui.canvas_selected_block = 3;
    ui.canvas_scroll = 12;
    ui.inspector_selected = 4;
    ui.graph_selected = 2;

    // CoreEvent for another vault must NOT overwrite last_index_stats
    let foreign_stats = IndexStats {
        vault_id: "unrelated-vault-id".into(),
        vault_name: "Other".into(),
        total_notes: 999,
        ..IndexStats::default()
    };
    app.handle_core_event(
        CoreEvent::VaultIndexed {
            stats: foreign_stats,
        },
        &mut ui,
    );
    assert!(app.last_index_stats.is_none());

    // SwitchVault clears filters, collapsed folders, and resets selections/scroll!
    app.dispatch(Action::SwitchVault(v2.id.clone()), &mut ui);
    assert_eq!(app.active_vault.id, v2.id);
    assert!(ui.active_tag_filter.is_none());
    assert!(ui.collapsed_folders.is_empty());
    assert_eq!(ui.sidebar_selected, 0);
    assert_eq!(ui.canvas_selected_block, 0);
    assert_eq!(ui.canvas_scroll, 0);
    assert_eq!(ui.inspector_selected, 0);
    assert_eq!(ui.graph_selected, 0);
}

#[test]
fn p1_image_settings_preserve_cell_px_and_populate_inline_cache() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Attachments")).unwrap();
    fs::write(
        tmp.path().join("Attachments/pic.png"),
        make_valid_png_bytes(),
    )
    .unwrap();
    fs::write(tmp.path().join("Pic.md"), "# Pic\n\n![[pic.png]]\n").unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "ImgSettingsVault");
    app.cfg.inline_images = false;
    app.preview_cache.clear();
    app.graphics_caps.cell_px = (9, 18);
    app.graphics_caps.cell_px_exact = true;

    // Turning inline_images ON populates preview_cache for active_note
    app.dispatch(Action::ToggleInlineImages, &mut ui);
    assert!(app.cfg.inline_images);
    assert!(!app.preview_cache.is_empty());

    // SetImageProtocol preserves probed cell_px/cell_px_exact and re-populates inline cache
    app.dispatch(
        Action::SetImageProtocol(ImageProtocolPreference::Halfblock),
        &mut ui,
    );
    assert_eq!(app.graphics_caps.protocol, TerminalImageProtocol::Halfblock);
    assert_eq!(app.graphics_caps.cell_px, (9, 18));
    assert!(app.graphics_caps.cell_px_exact);
    assert!(!app.preview_cache.is_empty());
}

#[test]
fn p1_inline_editor_focus_switch_and_backlink_bookmark_freshness() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("NoteA.md"), "# NoteA\n\nInitial text.\n").unwrap();
    fs::write(tmp.path().join("NoteB.md"), "# NoteB\n\nPlain.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "InlineVault");
    app.open_note(&mut ui, "NoteA.md", false);

    // Start inline edit and make it dirty
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    assert!(ui.inline_editor.is_some());
    app.dispatch(Action::Input('!'), &mut ui);
    assert!(ui.inline_editor.as_ref().unwrap().dirty);

    // External bookmark + new incoming backlink from NoteB while inline editor is dirty
    app.storage
        .toggle_bookmark(&app.active_vault.id, "NoteA.md")
        .unwrap();
    fs::write(tmp.path().join("NoteB.md"), "# NoteB\n\nSee [[NoteA]].\n").unwrap();
    app.storage.sync_vault(&app.active_vault).unwrap();
    app.reload_from_storage(&mut ui);

    let active = app.active_note.as_ref().unwrap();
    assert!(active.summary.is_bookmarked);
    assert_eq!(active.backlinks.len(), 1);
    assert!(ui.inline_editor.as_ref().unwrap().dirty);

    // Clicking Sidebar pane flushes & exits inline editor cleanly before moving focus
    let map = draw_frame(&app, &mut ui, 120, 34);
    let sb_rect = map
        .region_of(HitTarget::Pane(Focus::Sidebar))
        .expect("sidebar pane");
    app.dispatch(
        Action::MouseClick {
            col: sb_rect.x + 1,
            row: sb_rect.bottom().saturating_sub(1),
        },
        &mut ui,
    );
    assert!(ui.inline_editor.is_none());
    assert_eq!(ui.focus, Focus::Sidebar);
}

#[test]
fn p1_overlay_mouse_wheel_help_clamp_and_pane_paging() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..15 {
        fs::write(
            tmp.path().join(format!("N{i:02}.md")),
            format!("# N{i:02}\n"),
        )
        .unwrap();
    }
    let (mut app, mut ui) = make_harness(tmp.path(), "ScrollVault");

    // PageDown/PageUp/JumpBottom/JumpTop respect Sidebar focus
    ui.focus = Focus::Sidebar;
    ui.sidebar_selected = 0;
    app.dispatch(Action::PageDown, &mut ui);
    assert_eq!(ui.sidebar_selected, 10);
    app.dispatch(Action::JumpBottom, &mut ui);
    assert_eq!(ui.sidebar_selected, 14);
    app.dispatch(Action::JumpTop, &mut ui);
    assert_eq!(ui.sidebar_selected, 0);

    // Help overlay clamps scroll and supports PageDown/PageUp/End/Home
    app.dispatch(Action::OpenOverlay(OverlayKind::Help), &mut ui);
    app.dispatch(Action::CursorEnd, &mut ui);
    draw_frame(&app, &mut ui, 100, 28);
    let clamped_after_end = match ui.overlay {
        Some(Overlay::Help { scroll }) => scroll,
        _ => panic!("expected Help overlay"),
    };
    app.dispatch(Action::MouseScrollDown { col: 50, row: 14 }, &mut ui);
    draw_frame(&app, &mut ui, 100, 28);
    if let Some(Overlay::Help { scroll }) = ui.overlay {
        assert_eq!(scroll, clamped_after_end, "Help scroll must clamp to max");
    }
    app.dispatch(Action::CursorHome, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::Help { scroll: 0 })));
    app.dispatch(Action::CloseOverlay, &mut ui);

    // Mouse wheel works in QuickSwitcher and Settings overlays
    app.dispatch(Action::OpenOverlay(OverlayKind::Settings), &mut ui);
    app.dispatch(Action::MouseScrollDown { col: 50, row: 14 }, &mut ui);
    assert!(matches!(
        ui.overlay,
        Some(Overlay::Settings(ref s)) if s.selected == 1
    ));
    app.dispatch(Action::MouseScrollUp { col: 50, row: 14 }, &mut ui);
    assert!(matches!(
        ui.overlay,
        Some(Overlay::Settings(ref s)) if s.selected == 0
    ));
}

#[test]
fn test_note_mode_mutations_skip_graph_rebuild_html_walk_and_full_vault_rescan() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Alpha.md"),
        "# Alpha\n\nLinks to [[Beta]].\n\n- [ ] Ship fix\n",
    )
    .unwrap();
    fs::write(tmp.path().join("Beta.md"), "# Beta\n\nTarget.\n").unwrap();
    fs::write(tmp.path().join("Untouched.md"), "# Untouched\n\nSteady.\n").unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "LatencyVault");
    assert_eq!(ui.canvas_mode, CanvasMode::Note);
    assert!(
        app.graph.nodes.is_empty(),
        "graph must remain lazy (unbuilt) while in CanvasMode::Note"
    );

    // Open Alpha.md in Note mode: graph stays unbuilt until Graph View is toggled on.
    app.open_note(&mut ui, "Alpha.md", false);
    assert!(app.graph.nodes.is_empty());

    // Mark Untouched.md stale in SQLite and drop a new HTML file on disk.
    app.storage
        .invalidate_note_mtime(&app.active_vault.id, "Untouched.md")
        .unwrap();
    fs::write(tmp.path().join("late.html"), "<h1>late</h1>").unwrap();

    // 1. ToggleBookmark updates active_note + notes in-place (no HTML walk, no full vault scan).
    app.dispatch(Action::ToggleBookmark, &mut ui);
    assert!(app.active_note.as_ref().unwrap().summary.is_bookmarked);
    assert!(
        app.notes
            .iter()
            .find(|n| n.rel_path == "Alpha.md")
            .unwrap()
            .is_bookmarked
    );
    assert!(
        app.html_files.is_empty(),
        "ToggleBookmark must not trigger scan_vault_html_files"
    );

    // 2. QuickAppendSubmit, ToggleTaskAtLine, CreateNoteSubmit, DeleteActiveNoteConfirmed
    //    must use path-scoped sync_paths and skip HTML scanning & graph rebuilds.
    app.dispatch(
        Action::QuickAppendSubmit {
            text: "Appended line".into(),
        },
        &mut ui,
    );
    let task_line = app.active_note.as_ref().unwrap().parsed.tasks[0].line_no;
    app.dispatch(
        Action::ToggleTaskAtLine {
            note_path: "Alpha.md".into(),
            line_no: task_line,
        },
        &mut ui,
    );
    assert!(app.active_note.as_ref().unwrap().parsed.tasks[0].checked);

    app.dispatch(
        Action::CreateNoteSubmit {
            title: "Gamma".into(),
            folder: String::new(),
            tags: "perf".into(),
        },
        &mut ui,
    );
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Gamma.md"
    );
    app.dispatch(Action::DeleteActiveNoteConfirmed, &mut ui);
    assert!(!tmp.path().join("Gamma.md").exists());

    assert!(
        app.html_files.is_empty(),
        "Markdown-only mutations must not trigger full-vault scan_vault_html_files"
    );
    assert!(
        app.graph.nodes.is_empty(),
        "graph must not rebuild while CanvasMode::Note is active"
    );
    assert_eq!(
        app.storage
            .get_note_summary(&app.active_vault.id, "Untouched.md")
            .unwrap()
            .unwrap()
            .mtime_ms,
        -1,
        "single-note TUI mutations must not run full-vault sync_vault"
    );

    // 3. Entering Graph View builds the graph on demand.
    app.dispatch(Action::ToggleGraphView, &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Graph);
    assert!(app.graph.nodes.len() >= 2);
}

#[tokio::test]
async fn test_refresh_all_and_switch_vault_delegate_to_live_watcher_without_blocking() {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let v1_dir = tmp.path().join("V1");
    let v2_dir = tmp.path().join("V2");
    fs::create_dir_all(&v1_dir).unwrap();
    fs::create_dir_all(&v2_dir).unwrap();
    fs::write(v1_dir.join("One.md"), "# One\n").unwrap();
    fs::write(v2_dir.join("Two.md"), "# Two\n").unwrap();

    let v1 = vault_from_dir(&v1_dir, Some("V1"));
    let v2 = vault_from_dir(&v2_dir, Some("V2"));
    let cfg = AppConfig {
        load_failed: true,
        ..AppConfig::default()
    };
    let storage = Storage::open_in_memory().unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let (sync_ctrl, diag) = crate::sync::spawn_vault_watcher_with_options(
        v1.clone(),
        storage.clone(),
        2_500,
        ev_tx,
        crate::sync::WatcherOptions::default(),
    );

    let mut app = AppState::new(cfg.clone(), v1.clone(), storage, sync_ctrl);
    app.vaults.push(v2.clone());
    let mut ui = UiState::from_config(&cfg);

    // Wait for the single initial background sync of V1.
    let init_ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    app.handle_core_event(init_ev, &mut ui);
    assert_eq!(app.notes.len(), 1);
    assert_eq!(diag.initial_scans.load(Ordering::Acquire), 1);

    // 1. Action::RefreshAll delegates to background watcher instead of blocking UI thread.
    let full_before = diag.post_init_full_scans.load(Ordering::Acquire);
    app.dispatch(Action::RefreshAll, &mut ui);
    let reindex_ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
        .await
        .expect("watcher must complete background RefreshAll")
        .unwrap();
    app.handle_core_event(reindex_ev, &mut ui);
    assert_eq!(
        diag.post_init_full_scans.load(Ordering::Acquire),
        full_before + 1
    );

    // 2. Action::SwitchVault delegates to background watcher (single scan, no duplicate sync_vault).
    app.dispatch(Action::SwitchVault(v2.id.clone()), &mut ui);
    let switch_ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
        .await
        .expect("watcher must complete background SwitchVault sync")
        .unwrap();
    app.handle_core_event(switch_ev, &mut ui);
    assert_eq!(app.active_vault.id, v2.id);
    assert_eq!(app.notes.len(), 1);
    assert_eq!(app.notes[0].rel_path, "Two.md");
    assert_eq!(diag.initial_scans.load(Ordering::Acquire), 2);
}

#[test]
fn test_ctrl_m_toggles_live_preview_and_source_mode() {
    use crate::ui::inline_editor::EditorMode;

    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("ModeNote.md"),
        "# Mode Heading\n\nSome **bold** text.\n",
    )
    .unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ModeVault");
    app.open_note(&mut ui, "ModeNote.md", false);

    // Pressing `i` enters Rendered WYSIWYG mode immediately (new default)
    let act_i = key_to_action(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        ui.focus,
        ui.canvas_mode,
        &ui.keymap,
        ui.is_text_input_active(),
    );
    assert_eq!(act_i, Some(Action::OpenNoteEditor));
    app.dispatch(act_i.unwrap(), &mut ui);
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::Rendered
    );

    // Ctrl+M maps to Action::ToggleEditorMode and cycles Rendered -> LivePreview -> Source -> Rendered
    let act_m = key_to_action(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL),
        ui.focus,
        ui.canvas_mode,
        &ui.keymap,
        ui.is_text_input_active(),
    );
    assert_eq!(act_m, Some(Action::ToggleEditorMode));
    app.dispatch(act_m.unwrap(), &mut ui);
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::LivePreview
    );

    app.dispatch(Action::ToggleEditorMode, &mut ui);
    assert_eq!(ui.inline_editor.as_ref().unwrap().mode, EditorMode::Source);

    // Clicking the `[Src]` pill in the inline header bar cycles back to Rendered
    let hitmap = draw_frame(&app, &mut ui, 120, 30);
    let pill = hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleEditorMode))
        .expect("mode toggle pill must be registered in hitmap");
    app.dispatch(
        Action::MouseClick {
            col: pill.x + 1,
            row: pill.y,
        },
        &mut ui,
    );
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::Rendered
    );
}

#[test]
fn test_click_rendered_note_line_edits_and_enter_preserves_navigation() {
    use crate::ui::inline_editor::EditorMode;

    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("ClickNote.md"),
        "# ClickNote\n\nPlain editable paragraph line\n\n- [ ] Direct toggle task\n\nSee [[TargetNote]] link\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("TargetNote.md"),
        "# TargetNote\n\nLinked!\n",
    )
    .unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "ClickVault");
    app.open_note(&mut ui, "ClickNote.md", false);
    ui.focus = Focus::Canvas;

    // 1. Clicking an ordinary rendered paragraph immediately enters LivePreview at that line/col
    let hitmap = draw_frame(&app, &mut ui, 120, 30);
    let para_idx = app
        .active_note
        .as_ref()
        .unwrap()
        .parsed
        .blocks
        .iter()
        .position(|b| {
            matches!(b, NoteBlock::Paragraph { spans, .. } if spans.iter().any(|s| s.plain_text().contains("Plain editable")))
        })
        .expect("paragraph block");
    let para_rect = hitmap
        .region_of(HitTarget::CanvasBlock(para_idx))
        .expect("paragraph CanvasBlock rect");
    app.dispatch(
        Action::MouseClick {
            col: para_rect.x + 6,
            row: para_rect.y,
        },
        &mut ui,
    );
    let ed = ui
        .inline_editor
        .as_ref()
        .expect("clicking rendered paragraph must enter inline editor immediately");
    assert_eq!(ed.mode, EditorMode::Rendered);
    let (ln, col) = ed.cursor_line_col();
    assert_eq!(ln, 3, "cursor must land on paragraph source line 3");
    assert!(
        col >= 5,
        "cursor col should land near clicked column, got {col}"
    );

    // Esc cleanly exits inline edit back to Canvas navigation
    app.dispatch(Action::FinishInlineEdit, &mut ui);
    assert!(ui.inline_editor.is_none());

    // 2. Pressing Enter on an ordinary text block keeps the reader open.
    ui.focus = Focus::Canvas;
    ui.canvas_selected_block = para_idx;
    app.dispatch(Action::Activate, &mut ui);
    assert!(ui.inline_editor.is_none());
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::Rendered
    );
    app.dispatch(Action::FinishInlineEdit, &mut ui);
    assert!(ui.inline_editor.is_none());

    // 3. Direct click on checkbox STILL toggles task without entering inline editor
    let hitmap2 = draw_frame(&app, &mut ui, 120, 30);
    let task_ln = app.active_note.as_ref().unwrap().parsed.tasks[0].line_no;
    let cb_rect = hitmap2
        .region_of(HitTarget::TaskCheckbox { line_no: task_ln })
        .expect("task checkbox rect");
    app.dispatch(
        Action::MouseClick {
            col: cb_rect.x + 2,
            row: cb_rect.y,
        },
        &mut ui,
    );
    assert!(ui.inline_editor.is_none());
    assert!(app.active_note.as_ref().unwrap().parsed.tasks[0].checked);

    // 4. Direct click on wikilink block STILL navigates to TargetNote without entering inline editor
    let hitmap3 = draw_frame(&app, &mut ui, 120, 30);
    let wl_idx = app
        .active_note
        .as_ref()
        .unwrap()
        .parsed
        .blocks
        .iter()
        .position(|b| b.first_wikilink().is_some())
        .expect("wikilink block");
    let wl_rect = hitmap3
        .region_of(HitTarget::WikilinkBlock(wl_idx))
        .expect("wikilink rect");
    app.dispatch(
        Action::MouseClick {
            col: wl_rect.x + 4,
            row: wl_rect.y,
        },
        &mut ui,
    );
    assert!(ui.inline_editor.is_none());
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "TargetNote.md"
    );
}

#[test]
fn test_esc_after_live_edit_keeps_typed_text_visible_across_long_notes_frontmatter_and_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let mut long_md = String::from("---\ntags: [work]\n---\n# Long Note\n\n");
    for i in 1..=25 {
        long_md.push_str(&format!("Paragraph line {i}\n\n"));
    }
    long_md.push_str(
        "- Parent item\n  - Nested child\n\n  Continuation paragraph after nested list\n",
    );
    fs::write(tmp.path().join("Long.md"), &long_md).unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "LongVault");
    app.open_note(&mut ui, "Long.md", false);

    // 1. Continuation paragraph inside list item after nested list is NOT dropped by parser.
    let body_start_line = {
        let detail = app.active_note.as_ref().unwrap();
        assert!(
            detail
                .parsed
                .body_plain
                .contains("Continuation paragraph after nested list"),
            "continuation paragraph after nested list must not be dropped"
        );
        detail.parsed.body_start_line
    };

    // 2. Pressing `e`/`i` (`OpenNoteEditor`) on a note with YAML frontmatter lands cursor on
    //    the first body line (AFTER closing `---`), NOT on line 0 inside frontmatter.
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    let (ln_on_open, _) = ui.inline_editor.as_ref().unwrap().cursor_line_col();
    assert_eq!(
        ln_on_open, body_start_line,
        "cursor must start at first body line, not inside YAML frontmatter"
    );

    // 3. Typing at the bottom of the long note and pressing Esc scrolls `note_view` to keep
    //    the newly typed text visible on screen immediately (never clipped below viewport).
    if let Some(ref mut ed) = ui.inline_editor {
        ed.composer.move_doc_end(false);
    }
    app.dispatch(
        Action::Paste("\n\nTypedAtBottomVisibleOnEsc".into()),
        &mut ui,
    );
    app.dispatch(Action::FinishInlineEdit, &mut ui);
    assert!(ui.inline_editor.is_none());
    assert!(ui.canvas_follow_selected);

    let backend = ratatui::backend::TestBackend::new(100, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..24 {
        for x in 0..100 {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(
        rendered.contains("TypedAtBottomVisibleOnEsc"),
        "newly typed text at bottom of note must remain visible immediately after Esc, got:\n{rendered}"
    );
}

fn sidebar_row_label(app: &AppState, ui: &UiState) -> String {
    match build_sidebar_entries(app, ui).get(ui.sidebar_selected) {
        Some(SidebarEntry::Folder { path, expanded, .. }) => {
            format!("F {path} {}", if *expanded { "open" } else { "closed" })
        }
        Some(SidebarEntry::Note { rel_path, .. }) => format!("N {rel_path}"),
        other => format!("{other:?}"),
    }
}

fn sidebar_row_of(app: &AppState, ui: &UiState, path: &str) -> usize {
    build_sidebar_entries(app, ui)
        .iter()
        .position(|e| match e {
            SidebarEntry::Folder { path: p, .. } => p == path,
            SidebarEntry::Note { rel_path, .. } => rel_path == path,
            _ => false,
        })
        .unwrap_or_else(|| panic!("no sidebar row for {path}"))
}

#[test]
fn p0_space_in_files_sidebar_toggles_folder_and_never_writes_open_notes_task() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Projects")).unwrap();
    fs::write(tmp.path().join("Projects/Plan.md"), "# Plan\n\nBody\n").unwrap();
    let todo_src = "# Todo\n\n- [ ] Ship it\n";
    let todo_path = tmp.path().join("Todo.md");
    fs::write(&todo_path, todo_src).unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "SpaceVault");
    app.open_note(&mut ui, "Todo.md", false);

    // The canvas selection rests on the task block: exactly the state that used to let a
    // sidebar Space fall through and flip this checkbox on disk.
    let task_block = app
        .active_note
        .as_ref()
        .unwrap()
        .parsed
        .blocks
        .iter()
        .position(|b| matches!(b, NoteBlock::Task { .. }))
        .expect("task block");
    ui.canvas_selected_block = task_block;
    ui.canvas_mode = CanvasMode::Note;
    ui.focus = Focus::Sidebar;
    ui.sidebar_tab = SidebarTab::Files;
    ui.sidebar_selected = sidebar_row_of(&app, &ui, "Projects");
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects open");

    let space = key_to_action(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        ui.focus,
        ui.canvas_mode,
        &ui.keymap,
        false,
    )
    .expect("Space maps to an action");
    assert_eq!(space, Action::ToggleSelectedTask);
    let task_checked = |app: &AppState| app.active_note.as_ref().unwrap().parsed.tasks[0].checked;

    // Space on a folder row collapses, then re-expands, that folder only.
    app.dispatch(space.clone(), &mut ui);
    assert!(ui.collapsed_folders.contains("Projects"));
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects closed");
    assert_eq!(fs::read_to_string(&todo_path).unwrap(), todo_src);
    assert!(!task_checked(&app));
    app.dispatch(space.clone(), &mut ui);
    assert!(ui.collapsed_folders.is_empty());
    assert_eq!(fs::read_to_string(&todo_path).unwrap(), todo_src);

    // Space on a file row is a no-op.
    ui.sidebar_selected = sidebar_row_of(&app, &ui, "Todo.md");
    app.dispatch(space.clone(), &mut ui);
    assert!(ui.collapsed_folders.is_empty());
    assert_eq!(fs::read_to_string(&todo_path).unwrap(), todo_src);

    // Other sidebar tabs, the inspector and the graph canvas never reach the note either.
    for tab in [SidebarTab::Tags, SidebarTab::Bookmarks, SidebarTab::Outline] {
        ui.sidebar_tab = tab;
        ui.sidebar_selected = 0;
        app.dispatch(Action::ToggleSelectedTask, &mut ui);
        assert_eq!(fs::read_to_string(&todo_path).unwrap(), todo_src, "{tab:?}");
    }
    ui.focus = Focus::Inspector;
    app.dispatch(Action::ToggleSelectedTask, &mut ui);
    ui.focus = Focus::Canvas;
    ui.canvas_mode = CanvasMode::Graph;
    app.dispatch(Action::ToggleSelectedTask, &mut ui);
    assert_eq!(fs::read_to_string(&todo_path).unwrap(), todo_src);
    assert!(!task_checked(&app));

    // With the note canvas focused, Space still toggles the selected task.
    ui.canvas_mode = CanvasMode::Note;
    ui.canvas_selected_block = task_block;
    app.dispatch(space, &mut ui);
    assert!(fs::read_to_string(&todo_path)
        .unwrap()
        .contains("- [x] Ship it"));
    assert!(task_checked(&app));
}

#[test]
fn p1_left_right_arrows_walk_the_files_tree() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Projects/Sub")).unwrap();
    fs::write(tmp.path().join("Projects/p.md"), "# p\n").unwrap();
    fs::write(tmp.path().join("Projects/Sub/s.md"), "# s\n").unwrap();
    fs::write(tmp.path().join("root.md"), "# root\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ArrowVault");
    ui.focus = Focus::Sidebar;
    ui.sidebar_tab = SidebarTab::Files;

    let key = |code| {
        key_to_action(
            KeyEvent::new(code, KeyModifiers::NONE),
            Focus::Sidebar,
            CanvasMode::Note,
            &KeyMap,
            false,
        )
        .unwrap()
    };
    let (left, right) = (key(KeyCode::Left), key(KeyCode::Right));
    assert_eq!((&left, &right), (&Action::MoveLeft, &Action::MoveRight));

    // Left: file -> its folder, expanded folder -> collapsed, collapsed folder -> parent.
    ui.sidebar_selected = sidebar_row_of(&app, &ui, "Projects/Sub/s.md");
    let mut walk = Vec::new();
    for _ in 0..5 {
        app.dispatch(left.clone(), &mut ui);
        walk.push(sidebar_row_label(&app, &ui));
    }
    assert_eq!(
        walk,
        [
            "F Projects/Sub open",
            "F Projects/Sub closed",
            "F Projects open",
            "F Projects closed",
            // A top-level row has no parent: Left stays put.
            "F Projects closed",
        ]
    );

    // Right: collapsed folder -> expanded, expanded folder -> first child, file -> opened.
    app.dispatch(right.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects open");
    app.dispatch(right.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "N Projects/p.md");
    app.dispatch(left.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects open");

    app.dispatch(Action::MoveDown, &mut ui);
    app.dispatch(Action::MoveDown, &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects/Sub closed");
    app.dispatch(right.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "F Projects/Sub open");
    app.dispatch(right.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "N Projects/Sub/s.md");

    // Root-level file: Left has no parent to go to.
    app.dispatch(Action::JumpBottom, &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "N root.md");
    app.dispatch(left.clone(), &mut ui);
    assert_eq!(sidebar_row_label(&app, &ui), "N root.md");

    // Arrows outside the Files tab leave the tree alone.
    ui.sidebar_selected = sidebar_row_of(&app, &ui, "Projects");
    for (focus, tab) in [
        (Focus::Canvas, SidebarTab::Files),
        (Focus::Sidebar, SidebarTab::Tags),
    ] {
        ui.focus = focus;
        ui.sidebar_tab = tab;
        app.dispatch(left.clone(), &mut ui);
        assert!(ui.collapsed_folders.is_empty(), "{focus:?} {tab:?}");
    }
    ui.focus = Focus::Sidebar;
    ui.sidebar_tab = SidebarTab::Files;

    // Right on a file opens it and moves focus to the canvas.
    ui.sidebar_selected = sidebar_row_of(&app, &ui, "Projects/Sub/s.md");
    app.dispatch(right, &mut ui);
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Projects/Sub/s.md"
    );
    assert_eq!(ui.focus, Focus::Canvas);
}

#[test]
fn p1_deeply_nested_tree_rows_keep_chevron_and_name_on_screen() {
    let tmp = tempfile::tempdir().unwrap();
    let deep_dir = tmp.path().join("A/B/C/D/E/F/G/H");
    fs::create_dir_all(&deep_dir).unwrap();
    fs::write(deep_dir.join("DeepNote.md"), "# DeepNote\n").unwrap();
    let (app, mut ui) = make_harness(tmp.path(), "DeepVault");
    ui.show_sidebar = true;
    ui.sidebar_tab = SidebarTab::Files;

    let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    // 120 cols -> 24-col sidebar whose right border sits at x = 23.
    let buf = terminal.backend().buffer();
    let rows: Vec<String> = (0..34u16)
        .map(|y| (0..23u16).map(|x| buf[(x, y)].symbol()).collect())
        .collect();
    let sidebar = rows.join("\n");
    assert!(
        rows.iter().any(|r| r.contains("▾ H (1)")),
        "deepest folder chevron, name and count must stay visible:\n{sidebar}"
    );
    assert!(
        rows.iter().any(|r| r.contains("▾ A (1)")),
        "parent-only top folder counts its descendant note:\n{sidebar}"
    );
    assert!(
        rows.iter().any(|r| r.contains("DeepNote")),
        "depth-8 note title must not be clipped:\n{sidebar}"
    );
}

#[test]
fn p1_nested_tag_rows_synthesize_parents_and_match_filter_counts() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("One.md"), "# One\n\n#a/b/c\n").unwrap();
    fs::write(tmp.path().join("Two.md"), "# Two\n\n#a/b #a/b/d\n").unwrap();
    fs::write(tmp.path().join("Three.md"), "# Three\n\n#a/x #other\n").unwrap();
    fs::write(tmp.path().join("Four.md"), "# Four\n\n#other\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "NestedTagVault");
    app.dispatch(Action::SetSidebarTab(SidebarTab::Tags), &mut ui);

    let tag_rows = |app: &AppState, ui: &UiState| -> Vec<(String, usize)> {
        build_sidebar_entries(app, ui)
            .into_iter()
            .filter_map(|e| match e {
                SidebarEntry::Tag { tag, count, .. } => Some((tag, count)),
                _ => None,
            })
            .collect()
    };
    let rows = tag_rows(&app, &ui);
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

    // Selecting any row lists exactly as many notes as that row displayed.
    for (idx, (tag, count)) in rows.iter().enumerate() {
        ui.sidebar_selected = idx;
        app.dispatch(Action::Activate, &mut ui);
        let entries = build_sidebar_entries(&app, &ui);
        assert_eq!(
            entries.first(),
            Some(&SidebarEntry::TagHeader {
                tag: tag.clone(),
                count: *count,
            }),
            "#{tag}"
        );
        let listed = entries
            .iter()
            .filter(|e| matches!(e, SidebarEntry::Note { .. }))
            .count();
        assert_eq!(listed, *count, "#{tag}");
        app.dispatch(Action::ClearTagFilter, &mut ui);
    }
}

#[test]
fn p1_short_inspector_hides_outline_from_keyboard_selection() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Doc.md"),
        "# Doc\n\n## One\n\nSee [[Other]].\n\n## Two\n\nText.\n",
    )
    .unwrap();
    fs::write(tmp.path().join("Other.md"), "# Other\n\nBack to [[Doc]].\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ShortInspectorVault");
    app.open_note(&mut ui, "Doc.md", false);
    let detail = app.active_note.as_ref().unwrap();
    let links = detail.backlinks.len() + detail.outgoing_links.len();
    let headings = detail.parsed.headings.len();
    assert!(links > 0 && headings > 0);
    ui.show_inspector = true;
    ui.focus = Focus::Inspector;

    // Tall terminal: the Outline is shown and its headings are selectable.
    let tall = draw_frame(&app, &mut ui, 120, 34);
    assert!(ui.inspector_outline_visible);
    assert!(tall.region_of(HitTarget::InspectorOutline(0)).is_some());
    app.dispatch(Action::JumpBottom, &mut ui);
    assert_eq!(ui.inspector_selected, links + headings - 1);

    // Short terminal (inspector < 18 rows): the Outline is hidden, so a selection inside it
    // is pulled back onto the last link and navigation can no longer reach the headings.
    let short = draw_frame(&app, &mut ui, 120, 18);
    assert!(!ui.inspector_outline_visible);
    assert!(short.region_of(HitTarget::InspectorOutline(0)).is_none());
    assert_eq!(ui.inspector_selected, links - 1);
    for action in [Action::JumpBottom, Action::MoveDown, Action::PageDown] {
        app.dispatch(action.clone(), &mut ui);
        assert_eq!(ui.inspector_selected, links - 1, "{action:?}");
    }

    // Growing the terminal again brings the headings back.
    draw_frame(&app, &mut ui, 120, 34);
    assert!(ui.inspector_outline_visible);
    app.dispatch(Action::JumpBottom, &mut ui);
    assert_eq!(ui.inspector_selected, links + headings - 1);
}

#[test]
fn theme_picker_live_previews_filters_commits_and_reverts_on_esc() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ThemePickerVault");
    let orig_theme = ui.theme.clone();

    // Global shortcut Ctrl+T and T map to OpenOverlay(OverlayKind::ThemePicker)
    assert_eq!(
        key_to_action(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            Focus::Canvas,
            CanvasMode::Note,
            &KeyMap,
            false
        ),
        Some(Action::OpenOverlay(OverlayKind::ThemePicker))
    );
    assert_eq!(
        key_to_action(
            KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT),
            Focus::Canvas,
            CanvasMode::Note,
            &KeyMap,
            false
        ),
        Some(Action::OpenOverlay(OverlayKind::ThemePicker))
    );

    // Open picker directly with builtin-only catalog so host themes never interfere
    let catalog = bitefoundry_theme::discover_themes(&[]);
    ui.theme_before_picker = Some(ui.theme.clone());
    ui.open_overlay(Overlay::ThemePicker(Box::new(
        bitefoundry_theme::ThemePickerState::new(catalog, "obsidian-dark"),
    )));
    assert!(matches!(ui.overlay, Some(Overlay::ThemePicker(_))));

    // MoveDown immediately live-previews the next theme (Daylight Light)
    app.dispatch(Action::MoveDown, &mut ui);
    assert_ne!(ui.theme, orig_theme);
    assert!(ui.theme.is_light);
    assert!(app.cfg.theme_name.is_none());

    // Typing filter characters live-filters and previews Dracula
    app.dispatch(Action::Input('d'), &mut ui);
    app.dispatch(Action::Input('r'), &mut ui);
    app.dispatch(Action::Input('a'), &mut ui);
    assert_eq!(
        ui.theme,
        crate::ui::theme::Theme::from_tokens(&bitefoundry_theme::dracula())
    );

    // First Esc clears filter without closing modal
    app.dispatch(Action::CloseOverlay, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::ThemePicker(_))));

    // Second Esc closes modal and reverts ui.theme back to exact original theme without saving
    app.dispatch(Action::CloseOverlay, &mut ui);
    assert!(ui.overlay.is_none());
    assert_eq!(ui.theme, orig_theme);
    assert!(app.cfg.theme_name.is_none());

    // Open Settings and press Enter on row 0 (Color Palette) -> switches to ThemePicker
    app.dispatch(Action::OpenOverlay(OverlayKind::Settings), &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::Settings(_))));
    app.dispatch(Action::Activate, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::ThemePicker(_))));

    // Filter to Dracula and press Enter -> commits theme_name and shows toast
    app.dispatch(Action::Input('d'), &mut ui);
    app.dispatch(Action::Input('r'), &mut ui);
    app.dispatch(Action::Input('a'), &mut ui);
    app.dispatch(Action::Activate, &mut ui);
    assert!(ui.overlay.is_none());
    assert_eq!(app.cfg.theme_name.as_deref(), Some("dracula"));
    assert_eq!(
        ui.theme,
        crate::ui::theme::Theme::from_tokens(&bitefoundry_theme::dracula())
    );
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message == "Theme: Dracula"));
}

#[test]
fn wave_m0_theme_picker_mouse_hover_filter_preview_confirm_and_backdrop_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ThemeMouseVault");
    let orig_theme = ui.theme.clone();

    let catalog = bitefoundry_theme::discover_themes(&[]);
    ui.theme_before_picker = Some(ui.theme.clone());
    ui.open_overlay(Overlay::ThemePicker(Box::new(
        bitefoundry_theme::ThemePickerState::new(catalog, "obsidian-dark"),
    )));
    let _ = draw_frame(&app, &mut ui, 120, 36);
    assert!(ui.theme_picker_layout.modal_area.width > 0);
    assert!(ui.theme_picker_layout.row_rects.len() >= 5);

    // Pick a row that is NOT currently selected.
    let current_sel = match ui.overlay.as_ref() {
        Some(Overlay::ThemePicker(p)) => p.selected,
        _ => panic!("expected ThemePicker"),
    };
    let (target_idx, target_rect) = ui
        .theme_picker_layout
        .row_rects
        .iter()
        .copied()
        .find(|(idx, _)| *idx != current_sel)
        .expect("another visible theme row");

    // Hovering updates theme_picker_hover without changing selection or theme.
    app.dispatch(
        Action::MouseMove {
            col: target_rect.x + 2,
            row: target_rect.y,
        },
        &mut ui,
    );
    assert_eq!(ui.theme_picker_hover, Some(target_idx));
    assert_eq!(ui.theme, orig_theme);

    // Clicking filter bar activates typing mode.
    let filter_rect = ui.theme_picker_layout.filter_area;
    app.dispatch(
        Action::MouseClick {
            col: filter_rect.x + 2,
            row: filter_rect.y,
        },
        &mut ui,
    );
    if let Some(Overlay::ThemePicker(ref p)) = ui.overlay {
        assert!(p.filter_active);
    } else {
        panic!("expected ThemePicker to remain open");
    }

    // First click on an unselected row selects & live-previews it without closing.
    app.dispatch(
        Action::MouseClick {
            col: target_rect.x + 2,
            row: target_rect.y,
        },
        &mut ui,
    );
    assert!(matches!(ui.overlay, Some(Overlay::ThemePicker(_))));
    assert_ne!(ui.theme, orig_theme);
    let previewed_theme = ui.theme.clone();

    // Clicking the already-selected row confirms & saves theme and clears hover.
    app.dispatch(
        Action::MouseClick {
            col: target_rect.x + 2,
            row: target_rect.y,
        },
        &mut ui,
    );
    assert!(ui.overlay.is_none());
    assert_eq!(ui.theme_picker_hover, None);
    assert_eq!(ui.theme, previewed_theme);
    assert!(app.cfg.theme_name.is_some());

    // Re-open picker, preview another row, then click outside modal -> reverts & cancels.
    let saved_theme = ui.theme.clone();
    let catalog2 = bitefoundry_theme::discover_themes(&[]);
    ui.theme_before_picker = Some(saved_theme.clone());
    ui.open_overlay(Overlay::ThemePicker(Box::new(
        bitefoundry_theme::ThemePickerState::new(catalog2, "obsidian-dark"),
    )));
    let _ = draw_frame(&app, &mut ui, 120, 36);
    app.dispatch(Action::MouseScrollDown { col: 60, row: 18 }, &mut ui);
    assert_ne!(ui.theme, saved_theme);

    // Click top-left corner (0, 0) outside modal_area -> cancels & reverts.
    assert!(!ui.theme_picker_layout.is_in_modal(0, 0));
    app.dispatch(Action::MouseClick { col: 0, row: 0 }, &mut ui);
    assert!(ui.overlay.is_none());
    assert_eq!(ui.theme, saved_theme);
    assert_eq!(ui.theme_picker_hover, None);
}

#[test]
fn wave_m0_image_preview_toolbar_mouse_controls() {
    let tmp = tempfile::tempdir().unwrap();
    let png = make_valid_png_bytes();
    fs::write(tmp.path().join("one.png"), &png).unwrap();
    fs::write(tmp.path().join("two.png"), &png).unwrap();
    fs::write(
        tmp.path().join("Gallery.md"),
        "# Gallery\n\n![[one.png]]\n\n![[two.png]]\n",
    )
    .unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ImgToolbarVault");
    app.open_note(&mut ui, "Gallery.md", false);
    app.dispatch(Action::OpenImagePreview, &mut ui);
    assert!(matches!(ui.overlay, Some(Overlay::ImagePreview(_))));

    let hm = draw_frame(&app, &mut ui, 120, 34);
    for btn in [
        ButtonId::ImagePrev,
        ButtonId::ImageNext,
        ButtonId::ImageZoomOut,
        ButtonId::ImageZoomIn,
        ButtonId::ImageFit,
        ButtonId::ImageProtocol,
    ] {
        assert!(
            hm.region_of(HitTarget::Button(btn)).is_some(),
            "expected ImagePreview toolbar button {btn:?} in HitMap"
        );
    }

    let click_btn = |app: &mut AppState, ui: &mut UiState, btn: ButtonId| {
        let map = draw_frame(app, ui, 120, 34);
        let r = map
            .region_of(HitTarget::Button(btn))
            .expect("toolbar button rect");
        app.dispatch(
            Action::MouseClick {
                col: r.x + 1,
                row: r.y,
            },
            ui,
        );
    };

    // Next / Prev image
    click_btn(&mut app, &mut ui, ButtonId::ImageNext);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.index,
            _ => 99,
        },
        1
    );
    click_btn(&mut app, &mut ui, ButtonId::ImagePrev);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.index,
            _ => 99,
        },
        0
    );

    // Zoom In / Zoom Out / Fit toggle
    click_btn(&mut app, &mut ui, ButtonId::ImageZoomIn);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.zoom_pct,
            _ => 0,
        },
        125
    );
    click_btn(&mut app, &mut ui, ButtonId::ImageZoomOut);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.zoom_pct,
            _ => 0,
        },
        100
    );
    click_btn(&mut app, &mut ui, ButtonId::ImageFit);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.zoom_pct,
            _ => 0,
        },
        150
    );
    click_btn(&mut app, &mut ui, ButtonId::ImageFit);
    assert_eq!(
        match ui.overlay.as_ref() {
            Some(Overlay::ImagePreview(ov)) => ov.zoom_pct,
            _ => 0,
        },
        100
    );

    // Protocol cycle pill
    let before_proto = app.cfg.image_protocol;
    click_btn(&mut app, &mut ui, ButtonId::ImageProtocol);
    assert_eq!(app.cfg.image_protocol, before_proto.next());
}

#[test]
fn wave_m1_drag_selection_extracts_korean_text_and_preserves_graph_priority() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("한글 노트.md"),
        "# 한글 노트 제목\n\n안녕하세요 Rust 테스트입니다.\n\nLink to [[Second]].\n",
    )
    .unwrap();
    fs::write(tmp.path().join("Second.md"), "# Second\n\nBody.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "DragSelectVault");
    app.open_note(&mut ui, "한글 노트.md", false);
    ui.focus = Focus::Canvas;

    let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    // Locate the row containing the Korean title inside the note content area.
    let pane = ui.last_note_content_area;
    assert!(pane.width > 10 && pane.height > 4);
    let title_row = pane.y;

    // Press -> Drag >= 2 cells -> Redraw (captures buffer & applies highlight) -> Release.
    app.dispatch(
        Action::MouseClick {
            col: pane.x,
            row: title_row,
        },
        &mut ui,
    );
    assert!(ui.drag_selection.is_pending());

    app.dispatch(
        Action::MouseDrag {
            col: pane.x + 15,
            row: title_row,
        },
        &mut ui,
    );
    assert!(ui.drag_selection.is_active());

    // Render frame while selection is active: verify REVERSED highlight.
    terminal
        .draw(|f| {
            ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    assert!(terminal.backend().buffer()[(pane.x, title_row)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));

    // Release commits the selection without copying; explicit Ctrl+C copies the Korean text,
    // queues OSC 52, and shows a toast.
    app.dispatch(
        Action::MouseUp {
            col: pane.x + 15,
            row: title_row,
        },
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    assert!(ui.pending_osc52.is_none());
    press(&mut app, &mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!ui.should_quit);
    let osc52 = ui
        .pending_osc52
        .as_deref()
        .expect("OSC 52 clipboard payload must be queued");
    assert!(osc52.contains("\x1b]52;c;"));
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.starts_with("Copied selection (")));

    // Verify direct buffer extraction of Korean text preserves wide glyphs cleanly.
    let buf = terminal.backend().buffer();
    let extracted = bitefoundry_tui_mouse::extract_selection_text(
        buf,
        pane,
        ratatui::layout::Position::new(pane.x, title_row),
        ratatui::layout::Position::new(pane.x + 15, title_row),
    );
    assert!(
        extracted.contains("한글"),
        "expected Korean text in extracted selection, got {extracted:?}"
    );

    // CRITICAL: In Graph mode, dragging on GraphCanvas or GraphNode must NOT trigger DragSelectionState!
    app.dispatch(Action::ToggleGraphView, &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Graph);
    terminal
        .draw(|f| {
            ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let graph_canvas = ui.graph_sim.canvas_area.get();
    app.dispatch(
        Action::MouseClick {
            col: graph_canvas.x + 2,
            row: graph_canvas.y + 2,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: graph_canvas.x + 10,
            row: graph_canvas.y + 4,
        },
        &mut ui,
    );
    assert!(
        !ui.drag_selection.is_active() && !ui.drag_selection.is_pending(),
        "Graph drag/pan must take priority over DragSelectionState"
    );
    app.dispatch(
        Action::MouseUp {
            col: graph_canvas.x + 10,
            row: graph_canvas.y + 4,
        },
        &mut ui,
    );
}

#[test]
fn wave_m1_click_tracker_450ms_double_click() {
    use bitefoundry_tui_mouse::{ClickKind, ClickTracker};
    use ratatui::layout::Position;
    use std::time::{Duration, Instant};

    let mut tracker = ClickTracker::new();
    let t0 = Instant::now();
    assert_eq!(
        tracker.record_at(Position::new(10, 5), t0),
        ClickKind::Single
    );
    // Within 450ms and ±1 col -> Double
    assert_eq!(
        tracker.record_at(Position::new(11, 5), t0 + Duration::from_millis(300)),
        ClickKind::Double
    );
    // Beyond 450ms -> resets to Single
    assert_eq!(
        tracker.record_at(Position::new(11, 5), t0 + Duration::from_millis(800)),
        ClickKind::Single
    );
}

#[test]
fn wave_m1_pane_divider_drag_clamping_and_note_scrollbar_drag() {
    let tmp = tempfile::tempdir().unwrap();
    let mut long_note = String::from("# Long Note\n\n");
    for i in 1..=80 {
        long_note.push_str(&format!("Paragraph line {i} with scrollable content.\n\n"));
    }
    fs::write(tmp.path().join("Long.md"), &long_note).unwrap();
    fs::write(tmp.path().join("Short.md"), "# Short\n\nOne line.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "DividerScrollVault");
    app.open_note(&mut ui, "Long.md", false);
    ui.show_sidebar = true;
    ui.show_inspector = true;

    let hm = draw_frame(&app, &mut ui, 120, 30);
    let default_sidebar_w = ui.last_sidebar_width;
    assert_eq!(default_sidebar_w, (120u16 / 5).clamp(22, 30));
    let div_rect = hm
        .region_of(HitTarget::PaneDivider(
            crate::ui::hitmap::DividerId::Sidebar,
        ))
        .expect("Sidebar PaneDivider must be registered");
    assert_eq!(div_rect.width, 3);

    // Drag sidebar divider right by +10 cols -> grows width.
    let start_col = div_rect.x + 1;
    app.dispatch(
        Action::MouseClick {
            col: start_col,
            row: div_rect.y + 4,
        },
        &mut ui,
    );
    assert!(ui.divider_drag.is_dragging());
    app.dispatch(
        Action::MouseDrag {
            col: start_col + 10,
            row: div_rect.y + 4,
        },
        &mut ui,
    );
    assert_eq!(ui.sidebar_width_override, Some(default_sidebar_w + 10));

    // Dragging far left clamps to minimum 16; far right clamps to term_width / 2 (60).
    app.dispatch(
        Action::MouseDrag {
            col: 0,
            row: div_rect.y + 4,
        },
        &mut ui,
    );
    assert_eq!(ui.sidebar_width_override, Some(16));
    app.dispatch(
        Action::MouseDrag {
            col: 119,
            row: div_rect.y + 4,
        },
        &mut ui,
    );
    assert_eq!(ui.sidebar_width_override, Some(60));
    app.dispatch(
        Action::MouseUp {
            col: 119,
            row: div_rect.y + 4,
        },
        &mut ui,
    );
    assert!(!ui.divider_drag.is_dragging());

    // Reset sidebar override and test NoteCanvas scrollbar track click + thumb drag.
    ui.sidebar_width_override = None;
    let hm2 = draw_frame(&app, &mut ui, 120, 30);
    let sb_col = ui.last_canvas_pane_area.right().saturating_sub(1);
    let sb_row_top = ui.last_canvas_pane_area.y;
    let sb_row_bottom = ui.last_canvas_pane_area.bottom().saturating_sub(1);
    let hit = hm2.hit(sb_row_top, sb_col);
    assert!(
        matches!(
            hit,
            Some(HitTarget::Scrollbar {
                id: crate::ui::hitmap::ScrollId::NoteCanvas,
                ..
            })
        ),
        "expected NoteCanvas scrollbar hit target, got {hit:?}"
    );

    // Click lower track (PageDown) -> advances canvas_scroll and disables follow_selected.
    app.dispatch(
        Action::MouseClick {
            col: sb_col,
            row: sb_row_bottom,
        },
        &mut ui,
    );
    assert!(!ui.canvas_follow_selected);
    assert!(ui.canvas_scroll > 0);

    // Redraw, grab thumb and drag to bottom -> reaches max scroll.
    let hm3 = draw_frame(&app, &mut ui, 120, 30);
    let geom = match hm3.hit(sb_row_top, sb_col) {
        Some(HitTarget::Scrollbar { geom, .. }) => geom,
        other => panic!("expected Scrollbar geom, got {other:?}"),
    };
    app.dispatch(
        Action::MouseClick {
            col: sb_col,
            row: geom.thumb_top,
        },
        &mut ui,
    );
    assert!(ui.scrollbar_drag.is_dragging());
    app.dispatch(
        Action::MouseDrag {
            col: sb_col,
            row: sb_row_bottom,
        },
        &mut ui,
    );
    assert_eq!(ui.canvas_scroll, geom.max_scroll());
    app.dispatch(
        Action::MouseUp {
            col: sb_col,
            row: sb_row_bottom,
        },
        &mut ui,
    );
    assert!(!ui.scrollbar_drag.is_dragging());

    // Sans/Serif masthead: the 2-row title band sits above the scrollbar track, so the Inspector
    // divider must still yield the scrollbar column of a long note and keep it on a short one.
    for typography in [
        crate::config::TypographyPreference::Sans,
        crate::config::TypographyPreference::Serif,
    ] {
        app.cfg.typography = typography;
        app.open_note(&mut ui, "Long.md", false);
        let hm = draw_frame(&app, &mut ui, 120, 30);
        assert!(!ui.masthead.rect.is_empty());
        let body_row = ui.masthead.rect.bottom();
        let sb_col = ui.last_canvas_pane_area.right() - 1;
        let hit = hm.hit(body_row, sb_col);
        assert!(
            matches!(hit, Some(HitTarget::Scrollbar { .. })),
            "{typography:?} long note: expected Scrollbar, got {hit:?}"
        );

        app.open_note(&mut ui, "Short.md", false);
        let hm = draw_frame(&app, &mut ui, 120, 30);
        assert!(!ui.masthead.rect.is_empty());
        let hit = hm.hit(body_row, sb_col);
        assert_eq!(
            hit,
            Some(HitTarget::PaneDivider(
                crate::ui::hitmap::DividerId::Inspector
            )),
            "{typography:?} short note"
        );
    }
}

#[test]
fn wave_m1_alt_m_toggles_mouse_capture_and_clears_hover() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "CaptureToggleVault");

    assert_eq!(
        key_to_action(
            KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT),
            Focus::Canvas,
            CanvasMode::Note,
            &KeyMap,
            false
        ),
        Some(Action::ToggleMouseCapture)
    );
    assert_eq!(
        key_to_action(
            KeyEvent::new(KeyCode::Char('M'), KeyModifiers::ALT),
            Focus::Overlay,
            CanvasMode::Note,
            &KeyMap,
            true
        ),
        Some(Action::ToggleMouseCapture)
    );

    assert!(ui.hover.capture_enabled);
    ui.hover.set_coords(20, 10);
    assert!(ui.hover.pos.is_some());

    app.dispatch(Action::ToggleMouseCapture, &mut ui);
    assert!(!ui.hover.capture_enabled);
    assert_eq!(ui.hover.pos, None);
    assert_eq!(ui.pending_mouse_capture_sync, Some(false));
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Mouse capture OFF")));

    app.dispatch(Action::ToggleMouseCapture, &mut ui);
    assert!(ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture_sync, Some(true));
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Mouse capture ON")));
}

fn render_text(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(f, app, ui);
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn wave_s2_pane_zoom_korean_ime_esc_unzoom_and_text_input_guard() {
    use crate::ui::event::resolve_key_with_leader;

    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody text.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ZoomVault");
    app.open_note(&mut ui, "Alpha.md", false);
    ui.show_sidebar = true;
    ui.show_inspector = true;
    ui.focus = Focus::Canvas;

    let normal_map = draw_frame(&app, &mut ui, 120, 34);
    assert!(normal_map
        .region_of(HitTarget::Pane(Focus::Sidebar))
        .is_some());
    assert!(normal_map
        .region_of(HitTarget::Pane(Focus::Inspector))
        .is_some());
    let normal_canvas_w = ui.last_canvas_pane_area.width;

    // `z` zooms active Note pane -> hides Sidebar & Inspector, expands Canvas, shows ZOOM + [z] Unzoom.
    let act_z = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(act_z, Some(Action::ToggleZoom));
    app.dispatch(act_z.unwrap(), &mut ui);
    assert_eq!(ui.zoomed_pane, Some(Focus::Canvas));

    let zoomed_map = draw_frame(&app, &mut ui, 120, 34);
    assert!(zoomed_map
        .region_of(HitTarget::Pane(Focus::Sidebar))
        .is_none());
    assert!(zoomed_map
        .region_of(HitTarget::Pane(Focus::Inspector))
        .is_none());
    assert!(ui.last_canvas_pane_area.width > normal_canvas_w);
    let zoomed_text = render_text(&app, &mut ui, 120, 34);
    assert!(zoomed_text.contains("ZOOM"), "text:\n{zoomed_text}");
    assert!(zoomed_text.contains("[z] Unzoom"), "text:\n{zoomed_text}");

    // `Esc` unzooms when no overlay/leader/editor is active.
    let act_esc = resolve_key_with_leader(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui);
    assert_eq!(act_esc, Some(Action::ToggleZoom));
    app.dispatch(act_esc.unwrap(), &mut ui);
    assert_eq!(ui.zoomed_pane, None);

    // Korean 2-beolsik `ㅋ` maps to `z` -> toggles zoom on Graph pane too, and `Esc` unzooms BEFORE exiting Graph!
    app.dispatch(Action::ToggleGraphView, &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Graph);
    let act_ko = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅋ'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(act_ko, Some(Action::ToggleZoom));
    app.dispatch(act_ko.unwrap(), &mut ui);
    assert_eq!(ui.zoomed_pane, Some(Focus::Canvas));

    let esc_unzoom_graph =
        resolve_key_with_leader(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui);
    assert_eq!(esc_unzoom_graph, Some(Action::ToggleZoom));
    app.dispatch(esc_unzoom_graph.unwrap(), &mut ui);
    assert_eq!(ui.zoomed_pane, None);
    assert_eq!(ui.canvas_mode, CanvasMode::Graph);

    // Second `Esc` (when unzoomed) exits Graph view back to Note mode.
    let esc_exit_graph =
        resolve_key_with_leader(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui);
    assert_eq!(esc_exit_graph, Some(Action::ToggleGraphView));
    app.dispatch(esc_exit_graph.unwrap(), &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Note);

    // While typing in inline editor, `z` types literal `'z'` and does NOT toggle zoom!
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    assert!(ui.is_text_input_active());
    let typing_z = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(typing_z, Some(Action::Input('z')));
    assert_eq!(ui.zoomed_pane, None);
}

#[test]
fn wave_s2_sidebar_list_focus_preview_scroll_and_korean_ime() {
    use crate::ui::event::resolve_key_with_leader;

    let tmp = tempfile::tempdir().unwrap();
    let mut long_note = String::from("# LongNote\n\n");
    for i in 1..=60 {
        long_note.push_str(&format!(
            "Paragraph line number {i} for preview scrolling.\n\n"
        ));
    }
    fs::write(tmp.path().join("LongNote.md"), &long_note).unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "PreviewScrollVault");
    app.open_note(&mut ui, "LongNote.md", false);
    draw_frame(&app, &mut ui, 120, 34);

    // Focus Sidebar (Files tab): Shift+J (+3), Shift+K (-3), Ctrl+D (+half-page), Ctrl+U (-half-page)
    // scroll note preview directly without moving focus off Sidebar!
    ui.focus = Focus::Sidebar;
    ui.sidebar_tab = SidebarTab::Files;
    ui.canvas_scroll = 0;

    let act_j = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(act_j, Some(Action::PreviewScrollDown));
    app.dispatch(act_j.unwrap(), &mut ui);
    assert_eq!(ui.focus, Focus::Sidebar);
    assert_eq!(ui.canvas_scroll, 3);
    assert!(!ui.canvas_follow_selected);

    // Korean 2-beolsik Shift+ㅓ -> 'J' (+3) and Shift+ㅏ -> 'K' (-3)
    let act_ko_j = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(act_ko_j, Some(Action::PreviewScrollDown));
    app.dispatch(act_ko_j.unwrap(), &mut ui);
    assert_eq!(ui.canvas_scroll, 6);

    let act_ko_k = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅏ'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(act_ko_k, Some(Action::PreviewScrollUp));
    app.dispatch(act_ko_k.unwrap(), &mut ui);
    assert_eq!(ui.canvas_scroll, 3);
    assert_eq!(ui.focus, Focus::Sidebar);

    // Outline tab + Ctrl+D / Ctrl+U (and Korean Ctrl+ㅇ / Ctrl+ㅕ)
    ui.sidebar_tab = SidebarTab::Outline;
    let act_cd = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(act_cd, Some(Action::PreviewScrollHalfPageDown));
    app.dispatch(act_cd.unwrap(), &mut ui);
    assert_eq!(ui.focus, Focus::Sidebar);
    assert!(ui.canvas_scroll > 10, "scroll={}", ui.canvas_scroll);

    let after_down = ui.canvas_scroll;
    let act_cu = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL),
        &mut ui,
    );
    assert_eq!(act_cu, Some(Action::PreviewScrollHalfPageUp));
    app.dispatch(act_cu.unwrap(), &mut ui);
    assert_eq!(ui.focus, Focus::Sidebar);
    assert!(ui.canvas_scroll < after_down);
}

#[test]
fn wave_s2_which_key_leader_chords_g_and_y_and_ssot_registry() {
    use crate::ui::action::{ObsidianActionScope, OBSIDIAN_ACTIONS};
    use crate::ui::event::resolve_key_with_leader;

    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Alpha.md"),
        "# Alpha\n\nSee [[Beta]].\n\nLine 2.\n\nLine 3.\n",
    )
    .unwrap();
    fs::write(tmp.path().join("Beta.md"), "# Beta\n\nTarget.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "LeaderVault");
    app.open_note(&mut ui, "Alpha.md", false);

    // SSOT check: registry exposes help groups, palette items, and leader chords for `g` and `y`.
    assert!(!OBSIDIAN_ACTIONS.help_groups().is_empty());
    assert!(OBSIDIAN_ACTIONS.is_leader('g', ObsidianActionScope::Canvas));
    assert!(OBSIDIAN_ACTIONS.is_leader('y', ObsidianActionScope::Canvas));

    // Pressing `g` activates leader state and renders docked `which-key` popup (`g · Go`).
    let start_g = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(start_g, Some(Action::StartLeader('g')));
    app.dispatch(start_g.unwrap(), &mut ui);
    assert_eq!(ui.leader.map(|l| l.leader), Some('g'));

    let popup_text = render_text(&app, &mut ui, 120, 34);
    assert!(popup_text.contains("g · Go"), "text:\n{popup_text}");
    assert!(
        popup_text.contains("Go to Sidebar / Files"),
        "text:\n{popup_text}"
    );
    let esc_hint = if ui.theme.supports_tonal_surfaces() {
        "Esc Cancel"
    } else {
        "[Esc] Cancel"
    };
    assert!(popup_text.contains(esc_hint), "text:\n{popup_text}");

    // `gs` focuses Sidebar/Files
    let chord_s = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(chord_s, Some(Action::LeaderChord('s')));
    app.dispatch(chord_s.unwrap(), &mut ui);
    assert!(ui.leader.is_none());
    assert_eq!(ui.focus, Focus::Sidebar);
    assert_eq!(ui.sidebar_tab, SidebarTab::Files);

    // `gr` opens Knowledge Graph view
    app.dispatch(Action::StartLeader('g'), &mut ui);
    app.dispatch(Action::LeaderChord('r'), &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Graph);
    assert_eq!(ui.focus, Focus::Canvas);

    // `gn` returns to Note canvas
    app.dispatch(Action::StartLeader('g'), &mut ui);
    app.dispatch(Action::LeaderChord('n'), &mut ui);
    assert_eq!(ui.canvas_mode, CanvasMode::Note);
    assert_eq!(ui.focus, Focus::Canvas);

    // `gb` focuses Backlinks / Inspector
    app.dispatch(Action::StartLeader('g'), &mut ui);
    app.dispatch(Action::LeaderChord('b'), &mut ui);
    assert_eq!(ui.focus, Focus::Inspector);
    assert!(ui.show_inspector);

    // `G` jumps to bottom, `gg` jumps back to top
    ui.focus = Focus::Canvas;
    let act_big_g = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT),
        &mut ui,
    );
    assert_eq!(act_big_g, Some(Action::JumpBottom));
    app.dispatch(act_big_g.unwrap(), &mut ui);
    assert!(ui.canvas_selected_block > 0);

    app.dispatch(Action::StartLeader('g'), &mut ui);
    app.dispatch(Action::LeaderChord('g'), &mut ui);
    assert_eq!(ui.canvas_selected_block, 0);
    assert_eq!(ui.canvas_scroll, 0);

    // `y` leader (`yp`, `yi`, `ym`, `yy`) + Esc cancel + Korean IME `ㅛ` -> `y`
    let start_y_ko = resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(start_y_ko, Some(Action::StartLeader('y')));
    app.dispatch(start_y_ko.unwrap(), &mut ui);
    let y_popup = render_text(&app, &mut ui, 120, 34);
    assert!(y_popup.contains("y · Yank"), "text:\n{y_popup}");

    // Esc cancels leader cleanly
    let cancel = resolve_key_with_leader(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui);
    assert_eq!(cancel, Some(Action::CancelLeader));
    app.dispatch(cancel.unwrap(), &mut ui);
    assert!(ui.leader.is_none());

    // `yp` copies vault path (and emits OSC 52 + toast)
    app.dispatch(Action::StartLeader('y'), &mut ui);
    app.dispatch(Action::LeaderChord('p'), &mut ui);
    assert!(ui.pending_osc52.take().is_some());
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Alpha.md")));

    // `yi` copies note title/ID
    app.dispatch(Action::StartLeader('y'), &mut ui);
    app.dispatch(Action::LeaderChord('i'), &mut ui);
    assert!(ui.pending_osc52.take().is_some());
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Alpha")));

    // `ym` & `yy` copy note Markdown
    for ch in ['m', 'y'] {
        app.dispatch(Action::StartLeader('y'), &mut ui);
        app.dispatch(Action::LeaderChord(ch), &mut ui);
        assert!(ui.pending_osc52.take().is_some());
    }
}

#[test]
fn wave_s2_color_tiers_and_ascii_icons_matrix_render_cleanly() {
    use bitefoundry_tui_chrome::ASCII_ICONS;

    use crate::ui::theme::Theme;

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Notes")).unwrap();
    fs::write(
        tmp.path().join("Notes/Matrix.md"),
        "# Matrix\n\nBody text with [[Missing]].\n",
    )
    .unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "MatrixVault");
    app.open_note(&mut ui, "Notes/Matrix.md", false);

    let tiers = [
        ("TrueColor", Theme::obsidian_dark()),
        ("Ansi256", Theme::ansi256()),
        ("Ansi16", Theme::ansi16()),
        ("NoColor", Theme::no_color()),
    ];

    for (name, theme) in tiers {
        ui.theme = theme;
        ui.icons = ASCII_ICONS;
        ui.zoomed_pane = Some(Focus::Canvas);
        let text = render_text(&app, &mut ui, 100, 28);
        assert!(
            text.contains("[S]"),
            "{name} ASCII top bar must use [S]:\n{text}"
        );
        assert!(
            text.contains("[Z] ZOOM"),
            "{name} ASCII zoom badge must use [Z] ZOOM:\n{text}"
        );
        assert!(
            text.contains("[z] Unzoom"),
            "{name} status bar must show [z] Unzoom:\n{text}"
        );
        assert!(
            text.contains("R 1 notes |"),
            "{name} ASCII status bar must avoid Unicode arrows:\n{text}"
        );

        ui.zoomed_pane = None;
        let unzoomed = render_text(&app, &mut ui, 100, 28);
        assert!(
            unzoomed.contains("# Note Stats"),
            "{name} ASCII inspector stats must use # Note Stats:\n{unzoomed}"
        );
    }
}

#[test]
fn wave_dd_sidebar_click_without_drag_activates_note_and_alt_click_keeps_selection() {
    use crate::ui::event::mouse_to_action;
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n\nBody A.\n").unwrap();
    fs::write(tmp.path().join("Beta.md"), "# Beta\n\nBody B.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ClickNoDragVault");
    app.open_note(&mut ui, "Alpha.md", false);

    let hm = draw_frame(&app, &mut ui, 120, 34);
    let entries = build_sidebar_entries(&app, &ui);
    let beta_idx = entries
        .iter()
        .position(|e| matches!(e, SidebarEntry::Note { rel_path, .. } if rel_path == "Beta.md"))
        .expect("Beta row");
    let beta_rect = hm
        .region_of(HitTarget::SidebarRow(beta_idx))
        .expect("Beta rect");

    // Down on Files-tab Note arms item_drag Pending, does NOT arm drag_selection or open Beta yet.
    app.dispatch(
        Action::MouseClick {
            col: beta_rect.x + 2,
            row: beta_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());
    assert!(!ui.drag_selection.is_pending() && !ui.drag_selection.is_active());
    assert_eq!(ui.sidebar_selected, beta_idx);
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Alpha.md"
    );

    // Up at the same position completes click-without-drag and opens Beta!
    app.dispatch(
        Action::MouseUp {
            col: beta_rect.x + 2,
            row: beta_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Beta.md"
    );
    assert_eq!(ui.focus, Focus::Canvas);

    // Alt+Down translates to MouseAltClick and keeps normal DragSelectionState text selection.
    let alt_ev = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: beta_rect.x + 2,
        row: beta_rect.y,
        modifiers: KeyModifiers::ALT,
    };
    let alt_act = mouse_to_action(alt_ev).expect("Alt+Click action");
    assert_eq!(
        alt_act,
        Action::MouseAltClick {
            col: beta_rect.x + 2,
            row: beta_rect.y
        }
    );
    app.dispatch(alt_act, &mut ui);
    assert!(ui.item_drag.is_idle());
    assert!(ui.drag_selection.is_pending());
    app.dispatch(
        Action::MouseUp {
            col: beta_rect.x + 2,
            row: beta_rect.y,
        },
        &mut ui,
    );
}

#[test]
fn wave_dd_drag_note_to_folder_and_vault_root_updates_links_and_handles_cancel() {
    use crate::ui::event::resolve_key_with_leader;

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Projects")).unwrap();
    fs::create_dir_all(tmp.path().join("Archive")).unwrap();
    fs::write(
        tmp.path().join("Projects/Existing.md"),
        "# Existing\n\nInside Projects.\n",
    )
    .unwrap();
    fs::write(
        tmp.path().join("Archive/Old.md"),
        "# Old\n\nSee [[Projects/Mover]] and [[Mover]].\n",
    )
    .unwrap();
    // Create a duplicate stem in Archive so wikilink rewriting must rewrite explicit paths cleanly.
    fs::write(tmp.path().join("Mover.md"), "# Mover\n\nMove me around.\n").unwrap();
    fs::write(
        tmp.path().join("Referrer.md"),
        "# Referrer\n\nCheck [Mover](Mover.md) and [[Mover]].\n",
    )
    .unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "DragDropVault");
    app.open_note(&mut ui, "Mover.md", false);

    // 1. Drag root note `Mover.md` onto `Projects` folder -> moves file & updates links!
    let hm = draw_frame(&app, &mut ui, 120, 34);
    let entries = build_sidebar_entries(&app, &ui);
    let mover_idx = entries
        .iter()
        .position(|e| matches!(e, SidebarEntry::Note { rel_path, .. } if rel_path == "Mover.md"))
        .expect("Mover row");
    let projects_idx = entries
        .iter()
        .position(|e| matches!(e, SidebarEntry::Folder { path, .. } if path == "Projects"))
        .expect("Projects folder row");
    let mover_rect = hm.region_of(HitTarget::SidebarRow(mover_idx)).unwrap();
    let projects_rect = hm.region_of(HitTarget::SidebarRow(projects_idx)).unwrap();

    app.dispatch(
        Action::MouseClick {
            col: mover_rect.x + 2,
            row: mover_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());

    // Drag across threshold onto Projects folder row
    app.dispatch(
        Action::MouseDrag {
            col: projects_rect.x + 4,
            row: projects_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    assert!(ui
        .item_drag
        .active_feedback()
        .is_some_and(|fb| fb.valid && fb.label == "Projects"));

    // Rendering while dragging draws the floating ghost and drop badge without panicking.
    let dragging_text = render_text(&app, &mut ui, 120, 34);
    assert!(
        dragging_text.contains("Drop") || dragging_text.contains("Mover"),
        "expected drag overlay in rendered frame:\n{dragging_text}"
    );

    // Drop onto Projects folder
    app.dispatch(
        Action::MouseUp {
            col: projects_rect.x + 4,
            row: projects_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(!tmp.path().join("Mover.md").exists());
    assert!(tmp.path().join("Projects/Mover.md").is_file());
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Projects/Mover.md"
    );
    let ref_body = fs::read_to_string(tmp.path().join("Referrer.md")).unwrap();
    assert!(
        ref_body.contains("Projects/Mover.md"),
        "expected markdown link in Referrer.md to update to Projects/Mover.md, got:\n{ref_body}"
    );
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Moved \"Mover\" → Projects")));

    // 2. Dragging `Projects/Mover.md` onto its OWN folder (`Projects`) marks invalid & cancels cleanly!
    let hm2 = draw_frame(&app, &mut ui, 120, 34);
    let entries2 = build_sidebar_entries(&app, &ui);
    let moved_idx = entries2
        .iter()
        .position(
            |e| matches!(e, SidebarEntry::Note { rel_path, .. } if rel_path == "Projects/Mover.md"),
        )
        .expect("Projects/Mover row");
    let proj_idx2 = entries2
        .iter()
        .position(|e| matches!(e, SidebarEntry::Folder { path, .. } if path == "Projects"))
        .expect("Projects folder row");
    let moved_rect = hm2.region_of(HitTarget::SidebarRow(moved_idx)).unwrap();
    let proj_rect2 = hm2.region_of(HitTarget::SidebarRow(proj_idx2)).unwrap();

    app.dispatch(
        Action::MouseClick {
            col: moved_rect.x + 2,
            row: moved_rect.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: proj_rect2.x + 5,
            row: proj_rect2.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    assert!(ui
        .item_drag
        .active_feedback()
        .is_some_and(|fb| !fb.valid && fb.label == "Already in folder"));
    app.dispatch(
        Action::MouseUp {
            col: proj_rect2.x + 5,
            row: proj_rect2.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(tmp.path().join("Projects/Mover.md").is_file());

    // 3. Pressing Esc cancels an active drag without moving any file!
    let archive_idx = entries2
        .iter()
        .position(|e| matches!(e, SidebarEntry::Folder { path, .. } if path == "Archive"))
        .expect("Archive folder row");
    let archive_rect = hm2.region_of(HitTarget::SidebarRow(archive_idx)).unwrap();

    app.dispatch(
        Action::MouseClick {
            col: moved_rect.x + 2,
            row: moved_rect.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: archive_rect.x + 4,
            row: archive_rect.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    let esc_act = resolve_key_with_leader(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui);
    assert_eq!(esc_act, Some(Action::CancelDragDrop));
    app.dispatch(esc_act.unwrap(), &mut ui);
    assert!(ui.item_drag.is_idle());
    app.dispatch(
        Action::MouseUp {
            col: archive_rect.x + 4,
            row: archive_rect.y,
        },
        &mut ui,
    );
    assert!(tmp.path().join("Projects/Mover.md").is_file());
    assert!(!tmp.path().join("Archive/Mover.md").exists());

    // 4. Dragging `Projects/Mover.md` onto empty sidebar space below rows moves it back to VaultRoot!
    let sb_rect = hm2
        .region_of(HitTarget::Pane(Focus::Sidebar))
        .expect("Sidebar pane");
    let empty_row = sb_rect.bottom().saturating_sub(1);
    assert_eq!(
        hm2.hit(empty_row, sb_rect.x + 2),
        Some(HitTarget::Pane(Focus::Sidebar))
    );

    app.dispatch(
        Action::MouseClick {
            col: moved_rect.x + 2,
            row: moved_rect.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: sb_rect.x + 4,
            row: empty_row,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    assert!(ui
        .item_drag
        .active_feedback()
        .is_some_and(|fb| fb.valid && *fb.position.target() == SidebarDropTarget::VaultRoot));
    app.dispatch(
        Action::MouseUp {
            col: sb_rect.x + 4,
            row: empty_row,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(tmp.path().join("Mover.md").is_file());
    assert!(!tmp.path().join("Projects/Mover.md").exists());
    assert_eq!(
        app.active_note.as_ref().unwrap().summary.rel_path,
        "Mover.md"
    );
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message.contains("Moved \"Mover\" → Vault root")));
    let archive_old_body = fs::read_to_string(tmp.path().join("Archive/Old.md")).unwrap();
    assert!(
        !archive_old_body.contains("[[Projects/Mover]]") && archive_old_body.contains("[[Mover]]"),
        "expected wikilink [[Projects/Mover]] in Archive/Old.md to rewrite to [[Mover]], got:\n{archive_old_body}"
    );

    // 5. Right-click and opening an overlay both cancel an active drag cleanly.
    let hm3 = draw_frame(&app, &mut ui, 120, 34);
    let entries3 = build_sidebar_entries(&app, &ui);
    let root_mover_idx = entries3
        .iter()
        .position(|e| matches!(e, SidebarEntry::Note { rel_path, .. } if rel_path == "Mover.md"))
        .expect("root Mover row");
    let root_mover_rect = hm3
        .region_of(HitTarget::SidebarRow(root_mover_idx))
        .unwrap();
    let archive_idx3 = entries3
        .iter()
        .position(|e| matches!(e, SidebarEntry::Folder { path, .. } if path == "Archive"))
        .expect("Archive row");
    let archive_rect3 = hm3.region_of(HitTarget::SidebarRow(archive_idx3)).unwrap();

    app.dispatch(
        Action::MouseClick {
            col: root_mover_rect.x + 2,
            row: root_mover_rect.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: archive_rect3.x + 4,
            row: archive_rect3.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    app.dispatch(
        Action::OpenContextMenu {
            col: archive_rect3.x + 4,
            row: archive_rect3.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(
        ui.overlay.is_none(),
        "right-click during drag cancels drag without opening context menu"
    );

    app.dispatch(
        Action::MouseClick {
            col: root_mover_rect.x + 2,
            row: root_mover_rect.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: archive_rect3.x + 4,
            row: archive_rect3.y,
        },
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    app.dispatch(Action::OpenOverlay(OverlayKind::Help), &mut ui);
    assert!(ui.item_drag.is_idle());
    assert!(ui.overlay.is_some());
    assert!(tmp.path().join("Mover.md").is_file());
    assert!(!tmp.path().join("Archive/Mover.md").exists());
}

fn press(app: &mut AppState, ui: &mut UiState, code: KeyCode, modifiers: KeyModifiers) {
    if let Some(action) = ui::event::resolve_key_with_leader(KeyEvent::new(code, modifiers), ui) {
        app.dispatch(action, ui);
    }
}

fn screen_rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buf = terminal.backend().buffer();
    (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

/// Screen cell where the ASCII `needle` starts, if it is visible.
fn find_on_screen(terminal: &Terminal<TestBackend>, needle: &str) -> Option<(u16, u16)> {
    let buf = terminal.backend().buffer();
    (0..buf.area.height).find_map(|y| {
        let cells: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        (0..cells.len())
            .find(|&i| cells[i..].concat().starts_with(needle))
            .map(|x| (x as u16, y))
    })
}

/// Drags across seven cells starting at `needle` and releases; returns the start cell.
fn drag_select(
    app: &mut AppState,
    ui: &mut UiState,
    terminal: &mut Terminal<TestBackend>,
    needle: &str,
) -> (u16, u16) {
    terminal.draw(|f| ui::draw(f, app, ui)).unwrap();
    let (x, y) = find_on_screen(terminal, needle).expect(needle);
    app.dispatch(Action::MouseClick { col: x, row: y }, ui);
    app.dispatch(Action::MouseDrag { col: x + 6, row: y }, ui);
    terminal.draw(|f| ui::draw(f, app, ui)).unwrap();
    app.dispatch(Action::MouseUp { col: x + 6, row: y }, ui);
    (x, y)
}

#[test]
fn b3_mouse_up_keeps_selection_until_explicit_copy_or_clear() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Keep.md"), "Body line here.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "KeepVault");
    app.open_note(&mut ui, "Keep.md", false);
    ui.focus = Focus::Canvas;
    let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();

    // Read-only inspector text: `y` is a normal-mode key here, not inline-editor input.
    let (x, y) = drag_select(&mut app, &mut ui, &mut terminal, "Words:");
    assert!(ui.inline_editor.is_none());
    assert!(
        ui.drag_selection.has_selection(),
        "mouse-up must keep the selection"
    );
    assert!(ui.pending_osc52.is_none(), "mouse-up must not auto-copy");
    let text = ui.drag_selection.selected_text().unwrap();
    assert!(text.starts_with("Words"), "{text:?}");
    let toast = format!("Copied selection ({} chars)", text.chars().count());
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert!(terminal.backend().buffer()[(x, y)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));

    for (code, mods) in [
        (KeyCode::Char('c'), KeyModifiers::CONTROL),
        (KeyCode::Char('y'), KeyModifiers::NONE),
    ] {
        ui.pending_osc52 = None;
        press(&mut app, &mut ui, code, mods);
        assert!(!ui.should_quit && ui.overlay.is_none() && ui.leader.is_none());
        assert!(
            ui.pending_osc52.is_some(),
            "{code:?} must copy the selection"
        );
        assert_eq!(
            ui.toasts.latest().map(|t| t.message.as_str()),
            Some(toast.as_str())
        );
        assert!(ui.drag_selection.has_selection());
    }

    press(&mut app, &mut ui, KeyCode::Esc, KeyModifiers::NONE);
    assert!(
        !ui.drag_selection.has_selection(),
        "Esc clears the selection"
    );

    drag_select(&mut app, &mut ui, &mut terminal, "Words:");
    assert!(ui.drag_selection.has_selection());
    app.dispatch(Action::MouseClick { col: x + 2, row: y }, &mut ui);
    app.dispatch(Action::MouseUp { col: x + 2, row: y }, &mut ui);
    assert!(
        !ui.drag_selection.has_selection(),
        "a plain click clears the selection"
    );

    // Without a selection, Ctrl+C keeps its quit behavior.
    press(&mut app, &mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(ui.should_quit);
}

#[test]
fn b3_scrolled_drag_selection_copies_offscreen_top_and_visible_bottom_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let body: String = (1..=60).map(|n| format!("Line {n:02}\n\n")).collect();
    fs::write(tmp.path().join("Long.md"), body).unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "LongVault");
    app.open_note(&mut ui, "Long.md", false);
    ui.focus = Focus::Canvas;
    let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();

    // A plain click on body text opens the inline editor; drag inside the settled editor.
    let (x, y) = find_on_screen(&terminal, "Line 01").expect("Line 01 visible");
    app.dispatch(Action::MouseClick { col: x, row: y }, &mut ui);
    app.dispatch(Action::MouseUp { col: x, row: y }, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert!(ui.inline_editor.is_some());
    let pane = ui.last_note_content_area;
    let (x, y) = find_on_screen(&terminal, "Line 01").expect("Line 01 in editor");

    app.dispatch(Action::MouseClick { col: x, row: y }, &mut ui);
    // Hold the pointer below the pane: every drag event edge-scrolls the note one row.
    for _ in 0..12 {
        app.dispatch(
            Action::MouseDrag {
                col: x + 7,
                row: pane.bottom(),
            },
            &mut ui,
        );
        terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    }
    let edge_scroll = ui.selection_scroll();
    // The activating drag only records the viewport; each later edge drag scrolls one row.
    assert_eq!(edge_scroll, 11, "edge drag must scroll");
    // A wheel scroll while dragging moves further down.
    app.dispatch(
        Action::MouseScrollDown {
            col: x + 2,
            row: pane.y + 3,
        },
        &mut ui,
    );
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert!(
        ui.selection_scroll() > edge_scroll,
        "wheel must scroll while dragging"
    );
    assert!(
        find_on_screen(&terminal, "Line 01").is_none(),
        "start row must be scrolled off"
    );
    app.dispatch(
        Action::MouseUp {
            col: x + 7,
            row: pane.bottom(),
        },
        &mut ui,
    );

    let rows = screen_rows(&terminal);
    let bottom_line = (pane.y..pane.bottom())
        .rev()
        .find_map(|r| {
            let row = &rows[r as usize];
            row.find("Line ").map(|i| row[i..i + 7].to_string())
        })
        .expect("a visible Line row");

    press(&mut app, &mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!ui.should_quit);
    let text = ui.drag_selection.selected_text().unwrap();
    assert!(
        text.starts_with("Line 01"),
        "off-screen start row missing: {text:?}"
    );
    assert!(text.contains("Line 05"), "{text:?}");
    assert!(
        text.contains(&bottom_line),
        "visible bottom {bottom_line:?} missing: {text:?}"
    );
    assert_eq!(
        ui.pending_osc52.as_deref(),
        Some(bitefoundry_tui_mouse::encode_osc52_auto(&text).as_str())
    );
}

#[test]
fn b4_theme_button_opens_picker_and_html_is_contextual() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Plain.md"), "Just **Markdown**.\n").unwrap();
    fs::write(
        tmp.path().join("Rich.md"),
        "Intro\n\n```html\n<b>hi</b>\n```\n",
    )
    .unwrap();
    fs::create_dir(tmp.path().join("other")).unwrap();
    fs::write(tmp.path().join("other/page.html"), "<p>unrelated</p>").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "HtmlVault");
    app.open_note(&mut ui, "Plain.md", false);
    ui.focus = Focus::Canvas;

    let map = draw_frame(&app, &mut ui, 120, 34);
    let r = map
        .region_of(HitTarget::Button(ButtonId::ThemePicker))
        .expect("T Theme button rect");
    app.dispatch(
        Action::MouseClick {
            col: r.x + 1,
            row: r.y,
        },
        &mut ui,
    );
    assert!(matches!(ui.overlay, Some(Overlay::ThemePicker(_))));
    app.dispatch(Action::CloseOverlay, &mut ui);

    let mut terminal = Terminal::new(TestBackend::new(140, 34)).unwrap();
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    let screen = screen_rows(&terminal).join("\n");
    assert!(
        !screen.contains("[H: HTML]") && !screen.contains("H HTML"),
        "{screen}"
    );

    app.open_note(&mut ui, "Rich.md", false);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    let screen = screen_rows(&terminal).join("\n");
    assert!(screen.contains("[H: HTML]"), "note pill missing:\n{screen}");
    assert!(screen.contains("H HTML"), "footer hint missing:\n{screen}");
    press(&mut app, &mut ui, KeyCode::Char('H'), KeyModifiers::SHIFT);
    assert!(matches!(ui.overlay, Some(Overlay::HtmlPreview(_))));
    app.dispatch(Action::CloseOverlay, &mut ui);

    app.open_note(&mut ui, "Plain.md", false);
    press(&mut app, &mut ui, KeyCode::Char('H'), KeyModifiers::SHIFT);
    assert!(
        ui.overlay.is_none(),
        "H must not open an unrelated vault .html file"
    );
    assert!(ui
        .toasts
        .latest()
        .is_some_and(|t| t.message == "No HTML content in active note"));
}

#[test]
fn b1_read_mode_headings_render_without_raw_hash_markers() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("Heads.md"),
        "Intro.\n\n# Alpha Head\n\n## Beta Head\n\n### Gamma Head\n\n#### Delta Head\n\nBody.\n",
    )
    .unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "HeadVault");
    app.open_note(&mut ui, "Heads.md", false);
    for ascii in [false, true] {
        if ascii {
            ui.icons = bitefoundry_tui_chrome::IconSet::ascii();
        }
        let mut terminal = Terminal::new(TestBackend::new(120, 34)).unwrap();
        terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
        let pane = ui.last_note_content_area;
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (pane.y..pane.bottom())
            .map(|y| {
                let row: String = (pane.x..pane.right())
                    .map(|x| buf[(x, y)].symbol())
                    .collect();
                row.trim().to_string()
            })
            .collect();
        for head in ["Alpha Head", "Beta Head", "Gamma Head", "Delta Head"] {
            assert!(
                rows.iter().any(|r| r == head),
                "{head} not bare (ascii={ascii}): {rows:?}"
            );
        }
        for raw in ["# ", "## ", "### ", "#### ", "▍ "] {
            assert!(
                !rows.iter().any(|r| r.contains(raw)),
                "raw {raw:?} (ascii={ascii})"
            );
        }
    }
}

fn canvas_text_rows(terminal: &Terminal<TestBackend>, pane: ratatui::layout::Rect) -> Vec<String> {
    let buf = terminal.backend().buffer();
    (pane.y..pane.bottom())
        .map(|y| {
            let mut row = String::new();
            let mut x = pane.x;
            while x < pane.right() {
                let sym = buf[(x, y)].symbol();
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                row.push_str(sym);
                x += w;
            }
            row.trim_end().to_string()
        })
        .collect()
}

#[test]
fn in_place_click_edit_preserves_exact_canvas_text_wrapping_and_scroll_zero_shift() {
    let tmp = tempfile::tempdir().unwrap();
    let md = concat!(
        "---\n",
        "status: active\n",
        "tags: [ux, tui]\n",
        "---\n",
        "# Zero Shift Note\n\n",
        "First wrapped paragraph with **bold words**, `inline_code`, [Official Docs](https://example.com/docs), ==highlighted== and 한글 자간 유지 확인 문장이 자연스럽게 다음 줄로 넘어갑니다.\n\n",
        "## Section Heading\n\n",
        "- Long bullet item that wraps cleanly onto a continuation line with hanging indentation matching note view exactly.\n",
        "1. First numbered list item that also wraps cleanly onto a second line with matching hanging indentation.\n\n",
        "> A wrapped blockquote line that keeps the exact quote gutter on every continuation line when clicked.\n\n",
        "> [!tip] Keep Sibling Intact\n",
        "> Callout body stays rendered while editing other blocks.\n\n",
        "| Feature | Status |\n",
        "|---|---|\n",
        "| Zero jump | Ready |\n",
    );
    fs::write(tmp.path().join("Zero Shift Note.md"), md).unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "ZeroShiftVault");
    app.open_note(&mut ui, "Zero Shift Note.md", false);
    ui.focus = Focus::Canvas;

    let mut terminal = Terminal::new(TestBackend::new(120, 44)).unwrap();
    let mut hitmap = HitMap::new();
    terminal
        .draw(|f| {
            ui::draw(f, &app, &mut ui);
            hitmap = ui.last_hitmap.clone();
        })
        .unwrap();

    let pane = ui.last_note_content_area;
    let before_rows = canvas_text_rows(&terminal, pane);
    let blocks = app.active_note.as_ref().unwrap().parsed.blocks.clone();

    // Clicking paragraph, heading, bullet, numbered item, and blockquote must keep EVERY row
    // of the entire canvas (including sibling callout & table) 100% character-identical!
    let target_indices: Vec<(&str, usize)> = vec![
        (
            "paragraph",
            blocks
                .iter()
                .position(|b| matches!(b, NoteBlock::Paragraph { .. }))
                .unwrap(),
        ),
        (
            "heading",
            blocks
                .iter()
                .position(|b| matches!(b, NoteBlock::Heading { level: 2, .. }))
                .unwrap(),
        ),
        (
            "bullet",
            blocks
                .iter()
                .position(|b| matches!(b, NoteBlock::BulletItem { .. }))
                .unwrap(),
        ),
        (
            "numbered",
            blocks
                .iter()
                .position(|b| matches!(b, NoteBlock::NumberedItem { .. }))
                .unwrap(),
        ),
        (
            "blockquote",
            blocks
                .iter()
                .position(|b| matches!(b, NoteBlock::Blockquote { .. }))
                .unwrap(),
        ),
    ];

    for (label, idx) in target_indices {
        let rect = hitmap
            .region_of(HitTarget::CanvasBlock(idx))
            .unwrap_or_else(|| panic!("{label} block rect missing"));
        app.dispatch(
            Action::MouseClick {
                col: rect.x + 6,
                row: rect.y,
            },
            &mut ui,
        );
        terminal
            .draw(|f| {
                ui::draw(f, &app, &mut ui);
                hitmap = ui.last_hitmap.clone();
            })
            .unwrap();

        let ed = ui
            .inline_editor
            .as_ref()
            .expect("click must keep in-place editor open");
        assert!(ed.in_place, "{label} click must stay in-place");
        assert_eq!(ui.canvas_scroll, 0, "{label} click must not jump scroll");
        assert!(
            ui.cursor_pos.is_some(),
            "{label} click must expose hardware cursor"
        );

        let after_rows = canvas_text_rows(&terminal, pane);
        assert_eq!(
            after_rows, before_rows,
            "clicking {label} shifted canvas text/wrapping"
        );
    }

    // Typing inside the active blockquote persists cleanly on Esc without jumping scroll.
    app.dispatch(Action::Input('!'), &mut ui);
    app.dispatch(Action::FinishInlineEdit, &mut ui);
    assert!(ui.inline_editor.is_none());
    assert_eq!(ui.canvas_scroll, 0);
    let saved = fs::read_to_string(tmp.path().join("Zero Shift Note.md")).unwrap();
    assert!(saved.contains('!'));
}

#[test]
fn in_place_click_second_wrapped_row_and_visual_arrow_navigation() {
    let tmp = tempfile::tempdir().unwrap();
    let md = concat!(
        "---\n",
        "tag: demo\n",
        "---\n",
        "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega.\n\n",
        "Second paragraph below.\n",
    );
    fs::write(tmp.path().join("WrapNav.md"), md).unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "WrapNavVault");
    app.open_note(&mut ui, "WrapNav.md", false);
    ui.focus = Focus::Canvas;

    let mut terminal = Terminal::new(TestBackend::new(90, 28)).unwrap();
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();

    let (row1_x, row1_y) = find_on_screen(&terminal, "Alpha beta").expect("row 1 visible");
    let row2_y = row1_y + 1;
    let pane = ui.last_note_content_area;
    let row2_text = canvas_text_rows(&terminal, pane)[(row2_y - pane.y) as usize].clone();
    assert!(
        !row2_text.is_empty(),
        "paragraph must wrap onto a second visual row"
    );

    // Clicking on row 2 lands the cursor directly on row 2 (never jumping back to row 1).
    app.dispatch(
        Action::MouseClick {
            col: row1_x + 4,
            row: row2_y,
        },
        &mut ui,
    );
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert_eq!(
        ui.cursor_pos.map(|(_, y)| y),
        Some(row2_y),
        "cursor must stay on clicked wrapped row 2"
    );

    // Typing inserts right at row 2's character, not line 0.
    let cursor_before = ui.inline_editor.as_ref().unwrap().composer.cursor();
    assert!(
        cursor_before > 30,
        "cursor byte must be on wrapped row 2, got {cursor_before}"
    );
    app.dispatch(Action::Input('Z'), &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert!(ui
        .inline_editor
        .as_ref()
        .unwrap()
        .composer
        .text()
        .contains('Z'));

    // Visual Up moves to row 1 of the same paragraph; another Up clamps at body start (never frontmatter).
    app.dispatch(Action::CursorUp, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert_eq!(ui.cursor_pos.map(|(_, y)| y), Some(row1_y));

    app.dispatch(Action::CursorUp, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    let body_start = app.active_note.as_ref().unwrap().parsed.body_start_line;
    assert!(
        ui.inline_editor.as_ref().unwrap().cursor_line_col().0 >= body_start,
        "Up in in-place mode must not drop into hidden YAML frontmatter"
    );

    // Visual Down steps through the wrapped paragraph and seamlessly enters the second paragraph.
    for _ in 0..5 {
        app.dispatch(Action::CursorDown, &mut ui);
        terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    }
    let second_para_idx = app
        .active_note
        .as_ref()
        .unwrap()
        .parsed
        .blocks
        .iter()
        .position(|b| matches!(b, NoteBlock::Paragraph { spans, .. } if spans.iter().any(|s| s.plain_text().contains("Second paragraph"))))
        .unwrap();
    assert_eq!(ui.canvas_selected_block, second_para_idx);
}

#[test]
fn in_place_ctrl_m_cycles_live_preview_source_and_edit_pill_promotes() {
    use crate::ui::inline_editor::EditorMode;

    let tmp = tempfile::tempdir().unwrap();
    let md = "Text with **bold** span.\n\n| ColA | ColB |\n|---|---|\n| 1 | 2 |\n";
    fs::write(tmp.path().join("Modes.md"), md).unwrap();

    let (mut app, mut ui) = make_harness(tmp.path(), "ModesVault");
    app.open_note(&mut ui, "Modes.md", false);
    ui.focus = Focus::Canvas;

    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();

    let (x, y) = find_on_screen(&terminal, "Text with").expect("paragraph visible");
    app.dispatch(Action::MouseClick { col: x, row: y }, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();

    // 1. Rendered in-place: hides `**` and keeps sibling table box rendered.
    let pane = ui.last_note_content_area;
    let rendered_rows = canvas_text_rows(&terminal, pane).join("\n");
    assert!(!rendered_rows.contains("**bold**"));
    assert!(rendered_rows.contains('┌'), "sibling table must stay boxed");

    // 2. Ctrl+M -> LivePreview in-place: active line reveals `**bold**`, sibling table STILL boxed!
    app.dispatch(Action::ToggleEditorMode, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::LivePreview
    );
    assert!(!ui.inline_editor.as_ref().unwrap().uses_full_canvas());
    let live_rows = canvas_text_rows(&terminal, pane).join("\n");
    assert!(live_rows.contains("**bold**"));
    assert!(
        live_rows.contains('┌'),
        "sibling table must stay boxed in LivePreview"
    );

    // 3. Ctrl+M -> Source: delegates to full-canvas raw source editor.
    app.dispatch(Action::ToggleEditorMode, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert_eq!(ui.inline_editor.as_ref().unwrap().mode, EditorMode::Source);
    assert!(ui.inline_editor.as_ref().unwrap().uses_full_canvas());
    let src_rows = canvas_text_rows(&terminal, pane).join("\n");
    assert!(src_rows.contains("[Src]"));

    // 4. Ctrl+M -> Rendered: returns to in-place mode with sibling table boxed again.
    app.dispatch(Action::ToggleEditorMode, &mut ui);
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    assert_eq!(
        ui.inline_editor.as_ref().unwrap().mode,
        EditorMode::Rendered
    );
    assert!(!ui.inline_editor.as_ref().unwrap().uses_full_canvas());
    assert!(canvas_text_rows(&terminal, pane).join("\n").contains('┌'));

    // 5. Explicit `OpenNoteEditor` (clicking `[✎ Edit]` pill) promotes to full-canvas editor.
    app.dispatch(Action::OpenNoteEditor, &mut ui);
    assert!(ui.inline_editor.as_ref().unwrap().uses_full_canvas());
    assert!(!ui.inline_editor.as_ref().unwrap().in_place);
}

#[test]
fn html_hint_follows_live_edits_without_reopening_the_note() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Plain.md"), "# Plain\n\nText.\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "HtmlFlagVault");
    app.open_note(&mut ui, "Plain.md", false);
    assert!(!app.active_note_has_html);
    assert!(!render_text(&app, &mut ui, 140, 34).contains("H HTML"));

    app.dispatch(Action::OpenNoteEditor, &mut ui);
    app.dispatch(
        Action::Paste("\n\n```html\n<b>hi</b>\n```\n\n".into()),
        &mut ui,
    );
    assert!(app.active_note_has_html);
    // The editor has its own footer; the note footer shows the hint once editing ends.
    app.dispatch(Action::FinishInlineEdit, &mut ui);
    assert!(ui.inline_editor.is_none());
    assert!(render_text(&app, &mut ui, 140, 34).contains("H HTML"));
}

#[test]
fn preview_cache_keeps_only_the_active_note_thumbnails_and_drops_modal_decodes_on_close() {
    let tmp = tempfile::tempdir().unwrap();
    let png = make_valid_png_bytes();
    fs::write(tmp.path().join("alpha_pic.png"), &png).unwrap();
    fs::write(tmp.path().join("beta_pic.png"), &png).unwrap();
    fs::write(tmp.path().join("A.md"), "# A\n\n![[alpha_pic.png]]\n").unwrap();
    fs::write(tmp.path().join("B.md"), "# B\n\n![[beta_pic.png]]\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "ThumbVault");
    let cached = |app: &AppState, kind: &str, name: &str| {
        app.preview_cache
            .keys()
            .any(|k| k.starts_with(kind) && k.contains(name))
    };

    app.open_note(&mut ui, "A.md", false);
    assert!(cached(&app, "inline:", "alpha_pic.png"));
    app.open_note(&mut ui, "B.md", false);
    assert!(cached(&app, "inline:", "beta_pic.png"));
    assert!(!cached(&app, "inline:", "alpha_pic.png"));
    app.open_note(&mut ui, "A.md", false);
    assert!(cached(&app, "inline:", "alpha_pic.png"));
    assert!(!cached(&app, "inline:", "beta_pic.png"));

    app.dispatch(Action::OpenImagePreview, &mut ui);
    app.prepare_active_overlay(&mut ui, 120, 34);
    assert!(cached(&app, "modal:", "alpha_pic.png"));
    app.dispatch(Action::CloseOverlay, &mut ui);
    assert!(ui.overlay.is_none());
    app.prepare_active_overlay(&mut ui, 120, 34);
    assert!(!cached(&app, "modal:", ""));
    assert!(cached(&app, "inline:", "alpha_pic.png"));
}

#[test]
fn quick_switcher_reuses_results_until_query_or_vault_data_changes() {
    use crate::ui::overlays::quick_switcher::{QuickSwitcherOverlay, SwitcherItem};

    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "SwitcherCacheVault");
    let notes = |items: &[SwitcherItem]| -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                SwitcherItem::Note { rel_path, .. } => Some(rel_path.clone()),
                _ => None,
            })
            .collect()
    };
    let mut switcher = QuickSwitcherOverlay::new();
    switcher.query = "gamma".into();
    let first = switcher.items(&app);
    assert!(std::rc::Rc::ptr_eq(&first, &switcher.items(&app)));
    assert!(notes(&first).is_empty());

    // A note indexed while the switcher is open appears once the vault reloads.
    fs::write(tmp.path().join("Gamma.md"), "# Gamma\n").unwrap();
    app.storage.sync_vault(&app.active_vault).unwrap();
    app.reload_from_storage(&mut ui);
    assert_eq!(notes(&switcher.items(&app)), ["Gamma.md"]);

    switcher.query = "alpha".into();
    assert_eq!(notes(&switcher.items(&app)), ["Alpha.md"]);
}

#[test]
fn reused_hitmap_forgets_targets_from_the_previous_frame() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Alpha.md"), "# Alpha\n").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "HitmapReuseVault");
    app.dispatch(Action::OpenOverlay(OverlayKind::QuickSwitcher), &mut ui);
    let with_overlay = draw_frame(&app, &mut ui, 120, 34);
    assert!(with_overlay.region_of(HitTarget::OverlayBackdrop).is_some());

    app.dispatch(Action::CloseOverlay, &mut ui);
    let after = draw_frame(&app, &mut ui, 120, 34);
    assert!(after.region_of(HitTarget::OverlayBackdrop).is_none());
    assert!(ui
        .last_hitmap
        .region_of(HitTarget::OverlayBackdrop)
        .is_none());
    assert!(after.region_of(HitTarget::Pane(Focus::Sidebar)).is_some());
}

mod masthead;

#[test]
fn config_errors_stay_visible_after_settings_and_vault_changes() {
    let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("file");
    fs::write(&file, "blocked").unwrap();
    let _env = crate::config::EnvVarGuard::set(&[("OBSIDIAN_CONFIG_DIR", file.to_str())]);
    let (mut app, mut ui) = make_harness(tmp.path(), "Config");
    app.cfg.load_failed = false;
    let next = tempfile::tempdir().unwrap();
    let vault = vault_from_dir(next.path(), Some("Other"));
    app.vaults.push(vault.clone());
    for action in [
        Action::CommitTheme {
            id: "dark".into(),
            label: "Dark".into(),
            tokens: Box::new(ui.theme.to_tokens()),
        },
        Action::TogglePageWidth,
        Action::CycleImageProtocol,
        Action::SwitchVault(vault.id),
    ] {
        ui.toasts = Default::default();
        app.dispatch(action, &mut ui);
        let toast = ui.toasts.latest().unwrap();
        assert_eq!(toast.level, ui::toast::ToastKind::Warning);
        assert!(toast.message.contains("config save failed"));
    }
}

#[test]
fn missing_bookmark_target_reports_error_without_changing_ui() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Note.md"), "Text").unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Missing");
    app.open_note(&mut ui, "Note.md", false);
    fs::remove_file(tmp.path().join("Note.md")).unwrap();
    app.storage.sync_vault(&app.active_vault).unwrap();
    assert!(app
        .storage
        .toggle_bookmark(&app.active_vault.id, "Note.md")
        .is_err());
    app.dispatch(Action::ToggleBookmark, &mut ui);
    assert_eq!(
        ui.toasts.latest().unwrap().level,
        ui::toast::ToastKind::Error
    );
    assert!(!app.active_note.unwrap().summary.is_bookmarked);
}

#[test]
fn graph_footer_zoom_signs_handle_clicks() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "Graph");
    ui.canvas_mode = CanvasMode::Graph;
    let mut terminal = Terminal::new(TestBackend::new(140, 32)).unwrap();
    terminal.draw(|f| ui::draw(f, &app, &mut ui)).unwrap();
    let cells = &terminal.backend().buffer().content;
    let pos = cells
        .windows(3)
        .rposition(|c| c[0].symbol() == "+" && c[1].symbol() == "/" && c[2].symbol() == "-")
        .unwrap() as u16;
    let (col, row) = (pos % 140, pos / 140);
    let zoom = ui.graph_sim.zoom;
    app.dispatch(Action::MouseClick { col, row }, &mut ui);
    assert!(ui.graph_sim.zoom > zoom);
    app.dispatch(Action::MouseClick { col: col + 2, row }, &mut ui);
    assert!((ui.graph_sim.zoom - zoom).abs() < 1e-6);
}
