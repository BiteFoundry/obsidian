//! Desktop-typography masthead: fixed title band layout, title selection, pixel gating and the
//! frame-level pixel/native write contract.

use bitefoundry_media::TypographyPreference;
use ratatui::layout::Rect;

use super::*;
use crate::{img_preview::TerminalGraphicsCaps, ui::theme::Theme};

fn editorial_dark() -> Theme {
    Theme::from_tokens(&bitefoundry_theme::builtin_theme("editorial-dark").unwrap())
}

fn pixel_caps(protocol: TerminalImageProtocol) -> TerminalGraphicsCaps {
    TerminalGraphicsCaps {
        protocol,
        cell_px: (9, 18),
        cell_px_exact: true,
    }
}

/// A vault with `files`, `open` opened in the reader with `typography`, the editorial-dark theme
/// and Kitty graphics.
fn masthead_harness(
    root: &std::path::Path,
    files: &[(&str, &str)],
    open: &str,
    typography: TypographyPreference,
) -> (AppState, UiState) {
    for (name, body) in files {
        fs::write(root.join(name), body).unwrap();
    }
    let (mut app, mut ui) = make_harness(root, "MastheadVault");
    app.cfg.typography = typography;
    app.graphics_caps = pixel_caps(TerminalImageProtocol::Kitty);
    ui.theme = editorial_dark();
    app.open_note(&mut ui, open, false);
    ui.focus = Focus::Canvas;
    (app, ui)
}

fn long_body(title: &str) -> String {
    let mut body = format!("# {title}\n\n");
    for i in 0..40 {
        body.push_str(&format!("Body line {i:02} text.\n\n"));
    }
    body
}

fn draw_terminal(
    app: &AppState,
    ui: &mut UiState,
    width: u16,
    height: u16,
) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui::draw(f, app, ui)).unwrap();
    terminal
}

/// Visible text of `rect` with spaces removed, so wide-glyph padding does not matter.
fn compact_text(terminal: &Terminal<TestBackend>, rect: Rect) -> String {
    canvas_text_rows(terminal, rect).join("\n").replace(' ', "")
}

#[test]
fn off_keeps_the_scrolled_title_and_sans_serif_pin_it_in_a_two_row_band() {
    let tmp = tempfile::tempdir().unwrap();
    let files = [("한글 제목.md", "# 한글 제목\n\nFirst body paragraph.\n")];
    let (mut app, mut ui) = masthead_harness(
        tmp.path(),
        &files,
        "한글 제목.md",
        TypographyPreference::Off,
    );
    app.active_note.as_mut().unwrap().summary.is_bookmarked = true;

    let terminal = draw_terminal(&app, &mut ui, 120, 30);
    assert_eq!(ui.masthead.rect, Rect::default());
    let off_body = ui.last_note_content_area;
    let first = compact_text(
        &terminal,
        Rect {
            height: 1,
            ..off_body
        },
    );
    assert!(first.contains("한글제목") && first.contains('★'), "{first}");

    let mut layouts = Vec::new();
    for typography in [TypographyPreference::Sans, TypographyPreference::Serif] {
        app.cfg.typography = typography;
        let terminal = draw_terminal(&app, &mut ui, 120, 30);
        let m = ui.masthead;
        let body = ui.last_note_content_area;
        assert_eq!(
            m.rect,
            Rect {
                height: 2,
                ..off_body
            }
        );
        assert_eq!(
            body,
            Rect {
                y: off_body.y + 2,
                height: off_body.height - 2,
                ..off_body
            }
        );
        assert!(compact_text(&terminal, m.title_rect).contains("한글제목"));
        // The bookmark star sits right of the title rect, never under the title graphic.
        assert!(!compact_text(&terminal, m.title_rect).contains('★'));
        let star_cols = Rect {
            x: m.title_rect.right(),
            width: m.rect.right() - m.title_rect.right(),
            ..m.rect
        };
        assert!(compact_text(&terminal, star_cols).contains('★'));
        // The body no longer repeats the title (and the duplicate H1 stays suppressed).
        let body_text = compact_text(&terminal, body);
        assert!(!body_text.contains("한글제목"), "{body_text}");
        assert!(body_text.contains("Firstbodyparagraph."), "{body_text}");
        layouts.push((m, body));
    }
    assert_eq!(layouts[0], layouts[1], "Sans and Serif share one layout");

    app.cfg.typography = TypographyPreference::Off;
    let terminal = draw_terminal(&app, &mut ui, 120, 30);
    assert_eq!(ui.masthead.rect, Rect::default());
    assert_eq!(ui.last_note_content_area, off_body);
    assert!(compact_text(
        &terminal,
        Rect {
            height: 1,
            ..off_body
        }
    )
    .contains("한글제목"));
}

#[test]
fn eight_reader_rows_get_the_band_and_seven_keep_the_title_in_the_body() {
    let tmp = tempfile::tempdir().unwrap();
    let files = [("Cut Title.md", "# Cut Title\n\nBody under the cut.\n")];
    let (mut app, mut ui) = masthead_harness(
        tmp.path(),
        &files,
        "Cut Title.md",
        TypographyPreference::Off,
    );
    draw_terminal(&app, &mut ui, 100, 30);
    let chrome_rows = 30 - ui.last_note_content_area.height;

    app.cfg.typography = TypographyPreference::Sans;
    // Same width throughout: only the reader height decides, and the cached body follows it.
    for (reader_rows, banded) in [(8, true), (7, false), (8, true), (7, false)] {
        let terminal = draw_terminal(&app, &mut ui, 100, chrome_rows + reader_rows);
        let body = ui.last_note_content_area;
        let first = compact_text(&terminal, Rect { height: 1, ..body });
        if banded {
            assert_eq!(ui.masthead.rect.height, 2);
            assert_eq!(body.height, reader_rows - 2);
            assert!(!first.contains("CutTitle"), "{first}");
        } else {
            assert_eq!(ui.masthead.rect, Rect::default());
            assert_eq!(body.height, reader_rows);
            assert!(first.contains("CutTitle"), "{first}");
        }
    }
}

#[test]
fn wrapped_title_fills_the_band_and_switching_modes_keeps_the_same_body_line_on_top() {
    let tmp = tempfile::tempdir().unwrap();
    let title = "A considerably long masthead title that has to wrap";
    let name = format!("{title}.md");
    let body = long_body(title);
    let (mut app, mut ui) = masthead_harness(
        tmp.path(),
        &[(&name, &body)],
        &name,
        TypographyPreference::Off,
    );
    ui.show_sidebar = false;
    app.active_note.as_mut().unwrap().summary.is_bookmarked = true;

    draw_terminal(&app, &mut ui, 48, 30);
    ui.canvas_follow_selected = false;
    ui.canvas_scroll = 8;
    let terminal = draw_terminal(&app, &mut ui, 48, 30);
    let top = |t: &Terminal<TestBackend>, ui: &UiState| {
        compact_text(
            t,
            Rect {
                height: 4,
                ..ui.last_note_content_area
            },
        )
    };
    let off_top = top(&terminal, &ui);
    assert!(off_top.contains("Bodyline"), "{off_top}");

    app.cfg.typography = TypographyPreference::Serif;
    let terminal = draw_terminal(&app, &mut ui, 48, 30);
    let m = ui.masthead;
    assert_eq!(m.rect.height, 2);
    let rows = canvas_text_rows(&terminal, m.title_rect);
    assert!(rows[0].starts_with("A considerably"), "{rows:?}");
    assert!(
        !rows[1].trim().is_empty(),
        "the title wraps onto the second band row: {rows:?}"
    );
    assert!(!compact_text(&terminal, m.title_rect).contains('★'));
    assert_eq!(
        top(&terminal, &ui),
        off_top,
        "fixed title keeps the same body line on top"
    );

    app.cfg.typography = TypographyPreference::Off;
    let terminal = draw_terminal(&app, &mut ui, 48, 30);
    assert_eq!(
        top(&terminal, &ui),
        off_top,
        "rejoining title keeps the same body line on top"
    );
}

#[test]
fn title_drag_copies_from_the_band_while_the_body_is_scrolled() {
    let tmp = tempfile::tempdir().unwrap();
    let body = long_body("Pinned Masthead");
    let files = [("Pinned Masthead.md", body.as_str())];
    let (mut app, mut ui) = masthead_harness(
        tmp.path(),
        &files,
        "Pinned Masthead.md",
        TypographyPreference::Sans,
    );
    draw_terminal(&app, &mut ui, 100, 30);
    ui.canvas_follow_selected = false;
    ui.canvas_scroll = 6;
    let terminal = draw_terminal(&app, &mut ui, 100, 30);
    let m = ui.masthead;
    let (start, end) = (
        ratatui::layout::Position::new(m.rect.x, m.rect.y),
        ratatui::layout::Position::new(m.rect.x + 7, m.rect.y),
    );
    let expected = bitefoundry_tui_mouse::extract_selection_text(
        terminal.backend().buffer(),
        m.rect,
        start,
        end,
    );
    assert_eq!(expected, "Pinned M");

    app.dispatch(
        Action::MouseClick {
            col: start.x,
            row: start.y,
        },
        &mut ui,
    );
    app.dispatch(
        Action::MouseDrag {
            col: end.x,
            row: end.y,
        },
        &mut ui,
    );
    assert!(ui.drag_selection.is_active());
    assert_eq!(ui.drag_selection.pane(), Some(m.rect));
    assert!(
        ui.inline_editor.is_none(),
        "a title drag never opens click-to-edit"
    );
    let terminal = draw_terminal(&app, &mut ui, 100, 30);
    assert!(terminal.backend().buffer()[(start.x, start.y)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));
    assert_eq!(ui.canvas_scroll, 6, "the body keeps its scroll");

    app.dispatch(
        Action::MouseUp {
            col: end.x,
            row: end.y,
        },
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    press(&mut app, &mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        ui.pending_osc52.as_deref(),
        Some(bitefoundry_tui_mouse::encode_osc52_auto(&expected).as_str())
    );
    assert_eq!(ui.canvas_scroll, 6);
}

#[test]
fn palette_cycles_typography_and_shows_the_current_label() {
    use crate::ui::overlays::quick_switcher::{QuickSwitcherOverlay, SwitcherItem};

    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut ui) = make_harness(tmp.path(), "PaletteVault");
    let label = |app: &AppState| {
        let mut switcher = QuickSwitcherOverlay::new();
        switcher.query = ">masthead".into();
        switcher
            .items(app)
            .iter()
            .find_map(|item| match item {
                SwitcherItem::Command {
                    label,
                    action: Action::CycleTypography,
                    ..
                } => Some(label.clone()),
                _ => None,
            })
            .expect("the palette lists the typography command")
    };
    assert_eq!(label(&app), "Cycle desktop masthead typography (Off)");
    for expected in [
        TypographyPreference::Sans,
        TypographyPreference::Serif,
        TypographyPreference::Off,
    ] {
        app.dispatch(Action::CycleTypography, &mut ui);
        assert_eq!(app.cfg.typography, expected);
        assert!(ui
            .toasts
            .latest()
            .is_some_and(|t| t.message.contains(expected.label())));
        assert_eq!(
            label(&app),
            format!("Cycle desktop masthead typography ({})", expected.label())
        );
    }
}

#[test]
fn click_to_edit_targets_the_body_below_the_band() {
    use crate::ui::inline_editor::EditorMode;

    let tmp = tempfile::tempdir().unwrap();
    let files = [(
        "ClickNote.md",
        "# ClickNote\n\nPlain editable paragraph line\n\nSecond paragraph\n",
    )];
    let (mut app, mut ui) = masthead_harness(
        tmp.path(),
        &files,
        "ClickNote.md",
        TypographyPreference::Sans,
    );
    let hitmap = draw_frame(&app, &mut ui, 120, 30);
    let body = ui.last_note_content_area;
    assert_eq!(body.y, ui.masthead.rect.bottom());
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
        .unwrap();
    let para = hitmap.region_of(HitTarget::CanvasBlock(para_idx)).unwrap();
    assert!(para.y >= body.y);
    app.dispatch(
        Action::MouseClick {
            col: para.x + 6,
            row: para.y,
        },
        &mut ui,
    );
    let ed = ui.inline_editor.as_ref().expect("click-to-edit opens");
    assert_eq!(ed.mode, EditorMode::Rendered);
    let (line, col) = ed.cursor_line_col();
    assert_eq!(line, 3);
    assert!(col >= 5, "{col}");

    // The in-place editor keeps the band and the body origin where they were.
    let band = ui.masthead;
    draw_frame(&app, &mut ui, 120, 30);
    assert_eq!(ui.masthead, band);
    assert_eq!(ui.last_note_content_area, body);
}

/// Desktop-font rendering needs the `svg-graphics` feature; without it the masthead keeps the
/// native title, which the layout tests above cover.
#[cfg(feature = "svg-graphics")]
mod pixels {
    use std::time::Instant;

    use bitefoundry_media::pixel_layer::{
        reconcile_and_emit_pixels, PixelLayerTracker, PixelReconcileOutcome,
    };
    use bitefoundry_tui_chrome::LeaderState;
    use ratatui::{buffer::Buffer, style::Color};

    use super::*;
    use crate::{
        config::{EnvVarGuard, ThemePreset, TEST_ENV_LOCK},
        ui::masthead::prepare_masthead_pixel,
    };

    fn masthead_pixel(app: &mut AppState, ui: &UiState) -> Option<String> {
        let title = app.active_note.as_ref()?.summary.title.clone();
        prepare_masthead_pixel(
            ui,
            &title,
            app.cfg.typography,
            app.graphics_caps,
            &mut app.typo_cache,
        )
        .map(|(graphic, _)| graphic.cache_key)
    }

    /// The masthead graphic, gated by everything that must show the native title instead.
    #[test]
    fn masthead_pixel_shows_only_on_a_plain_colored_reader() {
        assert!(bitefoundry_media::warm_fonts_blocking());
        let tmp = tempfile::tempdir().unwrap();
        let files = [
            ("Plain.md", "# Plain Title\n\nParagraph one.\n"),
            ("한글.md", "# 한글 제목\n\nBody.\n"),
            ("Launch 🚀.md", "# Launch 🚀\n\nBody.\n"),
        ];
        let (mut app, mut ui) =
            masthead_harness(tmp.path(), &files, "Plain.md", TypographyPreference::Sans);
        app.active_note.as_mut().unwrap().summary.is_bookmarked = true;
        draw_frame(&app, &mut ui, 120, 30);
        let m = ui.masthead;
        let title = app.active_note.as_ref().unwrap().summary.title.clone();
        let (graphic, payload) = prepare_masthead_pixel(
            &ui,
            &title,
            app.cfg.typography,
            app.graphics_caps,
            &mut app.typo_cache,
        )
        .expect("kitty + editorial-dark renders the masthead");
        assert!(graphic.cache_key.starts_with("typo:"));
        assert_eq!(graphic.rect, m.title_rect);
        assert!(!payload.is_empty());
        assert!(!graphic.rect.contains(ratatui::layout::Position::new(
            m.title_rect.right() + 1,
            m.rect.y
        )));
        let (desired, _) = app.collect_desired_pixels(&mut ui);
        assert!(desired.iter().any(|g| g.cache_key.starts_with("typo:")));

        // Overlays, the which-key popup and an off preference keep the native title.
        ui.overlay = Some(Overlay::Help { scroll: 0 });
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        ui.overlay = None;
        ui.leader = Some(LeaderState::new(' ', Instant::now()));
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        ui.leader = None;
        assert!(masthead_pixel(&mut app, &ui).is_some());
        app.cfg.typography = TypographyPreference::Off;
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        app.cfg.typography = TypographyPreference::Serif;
        assert!(masthead_pixel(&mut app, &ui).is_some());

        // An active or committed title selection shows the native, highlighted title.
        let (a, b) = (m.rect.x, m.rect.x + 6);
        app.dispatch(
            Action::MouseClick {
                col: a,
                row: m.rect.y,
            },
            &mut ui,
        );
        app.dispatch(
            Action::MouseDrag {
                col: b,
                row: m.rect.y,
            },
            &mut ui,
        );
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        app.dispatch(
            Action::MouseUp {
                col: b,
                row: m.rect.y,
            },
            &mut ui,
        );
        assert!(ui.drag_selection.has_selection());
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        ui.drag_selection.clear();
        assert!(masthead_pixel(&mut app, &ui).is_some());

        // The in-place editor hides the graphic too.
        let hitmap = draw_frame(&app, &mut ui, 120, 30);
        let para = hitmap
            .region_of(HitTarget::CanvasBlock(1))
            .or_else(|| hitmap.region_of(HitTarget::CanvasBlock(0)))
            .unwrap();
        app.dispatch(
            Action::MouseClick {
                col: para.x + 2,
                row: para.y,
            },
            &mut ui,
        );
        assert!(ui.inline_editor.is_some());
        draw_frame(&app, &mut ui, 120, 30);
        assert_eq!(masthead_pixel(&mut app, &ui), None);
        app.dispatch(Action::FinishInlineEdit, &mut ui);

        // Korean renders; emoji keeps the native title.
        app.open_note(&mut ui, "한글.md", false);
        draw_frame(&app, &mut ui, 120, 30);
        assert!(masthead_pixel(&mut app, &ui).is_some());
        app.open_note(&mut ui, "Launch 🚀.md", false);
        draw_frame(&app, &mut ui, 120, 30);
        assert!(ui.masthead.rect.height == 2);
        assert_eq!(masthead_pixel(&mut app, &ui), None);
    }

    #[tokio::test]
    async fn masthead_pixel_follows_the_theme_surface() {
        let _lock = TEST_ENV_LOCK.lock().await;
        assert!(bitefoundry_media::warm_fonts_blocking());
        let tmp = tempfile::tempdir().unwrap();
        let files = [("Theme.md", "# Theme Title\n\nBody.\n")];
        let (mut app, mut ui) =
            masthead_harness(tmp.path(), &files, "Theme.md", TypographyPreference::Sans);

        // editorial-dark paints an exact RGB bar surface, so even Sixel gets the graphic.
        assert!(matches!(ui.theme.bar_surface_bg(), Color::Rgb(..)));
        app.graphics_caps = pixel_caps(TerminalImageProtocol::Sixel);
        draw_frame(&app, &mut ui, 120, 30);
        assert!(masthead_pixel(&mut app, &ui).is_some());

        // A fresh Auto config on a truecolor terminal also has an RGB surface.
        {
            let _env = EnvVarGuard::set(&[("NO_COLOR", None), ("COLORTERM", Some("truecolor"))]);
            ui.theme = Theme::detect(ThemePreset::Auto);
        }
        draw_frame(&app, &mut ui, 120, 30);
        assert!(masthead_pixel(&mut app, &ui).is_some());

        // Terminal-inherit, no-color and ansi16 keep the native title (still in the fixed band).
        for theme in [
            Theme::from_tokens(&bitefoundry_theme::builtin_theme("default").unwrap()),
            Theme::no_color(),
            Theme::ansi16(),
        ] {
            ui.theme = theme;
            draw_frame(&app, &mut ui, 120, 30);
            assert_eq!(ui.masthead.rect.height, 2);
            assert_eq!(masthead_pixel(&mut app, &ui), None);
        }
    }

    /// One frame the way `tui::draw_frame` runs it, recording the native cells written.
    struct FrameProbe {
        terminal: Terminal<TestBackend>,
        tracker: PixelLayerTracker,
        previous: Buffer,
    }

    struct ProbedFrame {
        outcome: PixelReconcileOutcome,
        pixel_bytes: usize,
        writes: Vec<(u16, u16)>,
        applied: Buffer,
    }

    impl FrameProbe {
        fn new(width: u16, height: u16) -> Self {
            Self {
                terminal: Terminal::new(TestBackend::new(width, height)).unwrap(),
                tracker: PixelLayerTracker::new(),
                previous: Buffer::empty(Rect::new(0, 0, width, height)),
            }
        }

        fn frame(&mut self, app: &mut AppState, ui: &mut UiState) -> ProbedFrame {
            let size = self.terminal.size().unwrap();
            (ui.term_width, ui.term_height) = (size.width, size.height);
            {
                let mut frame = self.terminal.get_frame();
                ui::draw(&mut frame, app, ui);
            }
            let (desired, sources) = app.collect_desired_pixels(ui);
            let mut out = Vec::new();
            let (terminal, previous) = (&mut self.terminal, &mut self.previous);
            let mut writes = Vec::new();
            let mut applied = None;
            let outcome = reconcile_and_emit_pixels(
                &mut self.tracker,
                &mut out,
                &desired,
                (size.width, size.height),
                |_w, plan| {
                    let buf = terminal.current_buffer_mut();
                    crate::tui::mark_pixel_frame(buf, plan, &desired);
                    writes = previous
                        .diff(buf)
                        .into_iter()
                        .map(|(x, y, _)| (x, y))
                        .collect();
                    *previous = buf.clone();
                    applied = Some(buf.clone());
                    terminal.flush().unwrap();
                    terminal.swap_buffers();
                    Ok(())
                },
                |idx, _| app.resolve_pixel_source(sources.get(idx)?),
            )
            .unwrap();
            ProbedFrame {
                outcome,
                pixel_bytes: out.len(),
                writes,
                applied: applied.unwrap(),
            }
        }
    }

    fn typo_placements(frame: &ProbedFrame) -> usize {
        frame
            .outcome
            .committed
            .iter()
            .filter(|g| g.cache_key.starts_with("typo:"))
            .count()
    }

    #[test]
    fn steady_scroll_leaves_the_masthead_alone_and_erases_repaint_two_extra_cells() {
        assert!(bitefoundry_media::warm_fonts_blocking());
        let tmp = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(96, 72, image::Rgba([120, 80, 240, 255]));
        img.save(tmp.path().join("pic.png")).unwrap();
        let mut body = long_body("Frame Title");
        body.push_str("![[pic.png]]\n\nAfter the picture.\n");
        let (mut app, mut ui) = masthead_harness(
            tmp.path(),
            &[("Frame.md", &body)],
            "Frame.md",
            TypographyPreference::Sans,
        );
        let mut probe = FrameProbe::new(110, 30);

        let first = probe.frame(&mut app, &mut ui);
        assert_eq!(typo_placements(&first), 1);
        assert!(first.pixel_bytes > 0);
        let title = ui.masthead.title_rect;
        assert!(!title.is_empty());

        // Text-only scroll: no pixel bytes, no native cell written under the title graphic.
        ui.canvas_follow_selected = false;
        ui.canvas_scroll += 2;
        let scrolled = probe.frame(&mut app, &mut ui);
        assert!(
            scrolled.outcome.plan.is_noop(),
            "{:?}",
            scrolled.outcome.plan
        );
        assert_eq!(scrolled.pixel_bytes, 0);
        assert!(!scrolled.writes.is_empty(), "the body itself scrolled");
        assert!(scrolled
            .writes
            .iter()
            .all(|&(x, y)| !title.contains((x, y).into())));
        assert!((title.x..title.right()).all(|x| {
            scrolled.applied[(x, title.y)].diff_option == ratatui::buffer::CellDiffOption::Skip
        }));

        // The reader draws inline images as native cells: one entering and leaving the view leaves
        // the masthead graphic and the cells under it alone.
        for scroll in [1_000, 0] {
            ui.canvas_scroll = scroll;
            let moved = probe.frame(&mut app, &mut ui);
            assert!(moved.outcome.plan.is_noop(), "{:?}", moved.outcome.plan);
            assert_eq!(moved.pixel_bytes, 0);
            assert_eq!(typo_placements(&moved), 1);
            assert!(!moved.writes.is_empty());
            assert!(moved
                .writes
                .iter()
                .all(|&(x, y)| !title.contains((x, y).into())));
        }

        // A modal erases the graphic and repaints its cells plus two columns right and two rows below.
        ui.overlay = Some(Overlay::Help { scroll: 0 });
        let modal = probe.frame(&mut app, &mut ui);
        assert_eq!(typo_placements(&modal), 0);
        assert!(modal.outcome.plan.erase_and_redraw);
        assert!(modal.outcome.plan.erase_rects.contains(&title));
        for cell in [
            (title.x, title.y),
            (title.right() + 1, title.y),
            (title.x, title.bottom() + 1),
            (title.right() + 1, title.bottom() + 1),
        ] {
            assert!(modal.writes.contains(&cell), "{cell:?} repainted");
        }
    }
}
