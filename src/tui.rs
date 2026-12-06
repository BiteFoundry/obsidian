//! Interactive Terminal UI runtime: raw mode, Windows `CONIN$` mouse capture,
//! bracketed paste / ConPTY burst detection, Kitty/iTerm2/Sixel pixel overlay via
//! `bitefoundry-media::pixel_layer`, background vault watcher events, and `$EDITOR` handoff.

use std::{
    io::{self, BufWriter, Stdout, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::Result;
use bitefoundry_media::pixel_layer::{
    flush_kitty_cleanup_if_used, mark_always_update_rects, reconcile_and_emit_pixels,
    PixelLayerTracker, PixelReconcilePlan,
};
use bitefoundry_tui_chrome::{
    guard::is_safe_terminal_area,
    terminal::{
        event_invalidates_hitmap, install_panic_hook, next_loop_deadline, open_resilient_terminal,
        refresh_cell_px_paused, register_panic_cleanup, resolve_external_editor,
        run_with_suspended_tui, EventReader, FramePacer, PasteBurstDetector, SafeCursorBackend,
        SyncGuard, TermEventBacklog, TerminalGuard, TerminalOptions, BATCH_EVENT_CAP,
        BATCH_TIME_CAP,
    },
    WHICH_KEY_TIMEOUT,
};
use ratatui::{
    backend::{Backend, CrosstermBackend},
    buffer::Buffer,
    crossterm::event::Event as CrosstermEvent,
    layout::Rect,
    Terminal,
};
use tokio::sync::mpsc;

use crate::{
    config::{AppConfig, VaultProfile},
    img_preview::{self, ActivePixelGraphic},
    models::CoreEvent,
    storage::Storage,
    sync,
    ui::{
        self,
        app::{AppState, UiState},
        event::handle_crossterm_event,
        overlays::Overlay,
    },
};

const GRAPH_PHYSICS_INTERVAL: Duration = Duration::from_millis(33);
type TuiTerminal = Terminal<SafeCursorBackend<CrosstermBackend<BufWriter<Stdout>>>>;
static KITTY_EVER_USED: AtomicBool = AtomicBool::new(false);

fn cleanup_kitty_on_panic() {
    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), KITTY_EVER_USED.load(Ordering::Relaxed));
}

fn is_graph_animating(ui: &UiState) -> bool {
    ui.canvas_mode == ui::app::CanvasMode::Graph && ui.graph_sim.is_active()
}

fn next_ui_deadline(
    ui: &UiState,
    pacer_deadline: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let autosave = (!matches!(ui.overlay, Some(Overlay::Confirm(_))))
        .then(|| {
            ui.inline_editor
                .as_ref()
                .and_then(|e| e.next_autosave_deadline())
        })
        .flatten();
    next_loop_deadline(
        is_graph_animating(ui),
        GRAPH_PHYSICS_INTERVAL,
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
        pacer_deadline,
        autosave,
        now,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutSnapshot {
    overlay: Option<std::mem::Discriminant<Overlay>>,
    focus: ui::app::Focus,
    canvas_mode: ui::app::CanvasMode,
    zoomed_pane: Option<ui::app::Focus>,
    leader: Option<char>,
    show_sidebar: bool,
    show_inspector: bool,
    sidebar_tab: crate::models::SidebarTab,
    inline_editor_full_canvas: bool,
    page_width: crate::config::PageWidthMode,
    active_note_epoch: u64,
    sidebar_width_override: Option<u16>,
    inspector_width_override: Option<u16>,
    term_size: (u16, u16),
}

impl LayoutSnapshot {
    fn capture(app: &AppState, ui: &UiState) -> Self {
        Self {
            overlay: ui.overlay.as_ref().map(std::mem::discriminant),
            focus: ui.focus,
            canvas_mode: ui.canvas_mode,
            zoomed_pane: ui.zoomed_pane,
            leader: ui.leader.map(|l| l.leader),
            show_sidebar: ui.show_sidebar,
            show_inspector: ui.show_inspector,
            sidebar_tab: ui.sidebar_tab,
            inline_editor_full_canvas: ui
                .inline_editor
                .as_ref()
                .is_some_and(|e| e.uses_full_canvas()),
            page_width: ui.page_width,
            active_note_epoch: app.active_note_epoch,
            sidebar_width_override: ui.sidebar_width_override,
            inspector_width_override: ui.inspector_width_override,
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

/// Marks the frame's buffer before it is applied: every erased pixel area (with its terminal
/// erase margin) is repainted, and on a frame that keeps its pixels in place the cells under a
/// masthead title graphic are skipped so no native text write lands on it.
pub(crate) fn mark_pixel_frame(
    buf: &mut Buffer,
    plan: &PixelReconcilePlan,
    desired: &[ActivePixelGraphic],
) {
    if plan.erase_and_redraw {
        mark_always_update_rects(buf, &plan.erase_rects);
    } else if !plan.emit_desired {
        for graphic in desired.iter().filter(|g| g.cache_key.starts_with("typo:")) {
            bitefoundry_tui_preview::mask_pixel_cells(buf, graphic.rect);
        }
    }
}

/// Starts loading the desktop fonts once, on a blocking worker, when the masthead needs them;
/// the worker sends one signal when they are ready so the reader redraws with them.
fn start_font_warmup(
    app: &AppState,
    started: &mut bool,
    fonts_ready_tx: &mpsc::UnboundedSender<()>,
) {
    if !cfg!(feature = "svg-graphics")
        || *started
        || !app.cfg.typography.is_enabled()
        || bitefoundry_media::fonts_ready()
    {
        return;
    }
    *started = true;
    let tx = fonts_ready_tx.clone();
    tokio::task::spawn_blocking(move || {
        if bitefoundry_media::warm_fonts_blocking() {
            let _ = tx.send(());
        }
    });
}

fn draw_frame(
    terminal: &mut TuiTerminal,
    app: &mut AppState,
    ui: &mut UiState,
    pixel_tracker: &mut PixelLayerTracker,
) -> Result<()> {
    let size = terminal.size()?;
    if !is_safe_terminal_area(Rect::new(0, 0, size.width, size.height)) {
        return Ok(());
    }
    ui.term_width = size.width;
    ui.term_height = size.height;
    app.prepare_active_overlay(ui, size.width, size.height);

    let sync_guard = SyncGuard::begin()?;
    terminal.autoresize()?;
    {
        let mut frame = terminal.get_frame();
        ui::draw(&mut frame, app, ui);
    }

    let (desired, sources) = app.collect_desired_pixels(ui);
    let mut stdout = io::stdout();
    let _ = reconcile_and_emit_pixels(
        pixel_tracker,
        &mut stdout,
        &desired,
        (ui.term_width, ui.term_height),
        |_w, plan| {
            mark_pixel_frame(terminal.current_buffer_mut(), plan, &desired);
            terminal.apply_buffer_with_cursor(None).map(|_| ())
        },
        |idx, _| app.resolve_pixel_source(sources.get(idx)?),
    )?;
    if pixel_tracker.was_kitty_used() {
        KITTY_EVER_USED.store(true, Ordering::Relaxed);
    }

    if let Some((cx, cy)) = ui.cursor_pos {
        let _ = terminal.show_cursor();
        let _ = terminal.set_cursor_position((cx, cy));
    } else {
        let _ = terminal.hide_cursor();
    }
    let _ = terminal.backend_mut().flush();
    sync_guard.finish()?;
    Ok(())
}

fn pull_backlog_from_rx(
    rx: &mut mpsc::UnboundedReceiver<CrosstermEvent>,
    backlog: &mut TermEventBacklog,
    cap: usize,
) -> bool {
    for _ in 0..cap {
        match rx.try_recv() {
            Ok(ev) => backlog.push(ev),
            Err(mpsc::error::TryRecvError::Empty) => return false,
            Err(mpsc::error::TryRecvError::Disconnected) => return true,
        }
    }
    false
}

fn dispatch_or_coalesce_paste_burst(
    first: CrosstermEvent,
    backlog: &mut TermEventBacklog,
    app: &mut AppState,
    ui: &mut UiState,
    pending_resize: &mut Option<(u16, u16)>,
) -> (bool, bool) {
    if cfg!(windows) && ui.is_text_input_active() {
        if let CrosstermEvent::Key(first_key) = first {
            if PasteBurstDetector::is_candidate_key(&first_key)
                && matches!(
                    backlog.peek(),
                    Some(CrosstermEvent::Key(k)) if PasteBurstDetector::is_candidate_key(k)
                )
            {
                let mut burst = PasteBurstDetector::new();
                burst.push(first_key);
                while matches!(
                    backlog.peek(),
                    Some(CrosstermEvent::Key(k)) if PasteBurstDetector::is_candidate_key(k)
                ) && burst.len() < BATCH_EVENT_CAP
                {
                    if let Some(CrosstermEvent::Key(k)) = backlog.pop() {
                        burst.push(k);
                    }
                }
                return match burst.into_paste_or_keys() {
                    Ok(pasted) => {
                        app.dispatch(ui::action::Action::Paste(pasted), ui);
                        (false, true)
                    }
                    Err(keys) => (
                        false,
                        keys.into_iter().fold(false, |acc, k| {
                            acc | handle_crossterm_event(
                                CrosstermEvent::Key(k),
                                app,
                                ui,
                                pending_resize,
                            )
                            .1
                        }),
                    ),
                };
            }
        }
    }
    handle_crossterm_event(first, app, ui, pending_resize)
}

fn run_external_editor_handoff(
    edit_path: &Path,
    terminal: &mut TuiTerminal,
    guard: &mut TerminalGuard,
    event_reader: &EventReader,
    pixel_tracker: &mut PixelLayerTracker,
    app: &mut AppState,
    ui: &mut UiState,
) {
    pixel_tracker.clear();
    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), pixel_tracker.was_kitty_used());
    let edit_res = run_with_suspended_tui(terminal, guard, Some(event_reader), || {
        launch_external_editor(edit_path).map_err(|err| io::Error::other(err.to_string()))
    })
    .map_err(anyhow::Error::from);
    let _ = terminal.hide_cursor();
    let sync_res = edit_res.and_then(|()| {
        let canon = std::fs::canonicalize(&app.active_vault.path).ok();
        if let Some(rel) =
            crate::vault::fs::rel_path_in_vault(&app.active_vault.path, canon.as_deref(), edit_path)
        {
            app.storage
                .sync_paths(&app.active_vault, &[rel], &[])
                .map(|o| o.stats)
        } else {
            app.storage.sync_vault(&app.active_vault)
        }
    });
    match sync_res {
        Ok(_) => {
            app.reload_from_storage_without_html_scan(ui);
            if ui
                .inline_editor
                .as_ref()
                .is_none_or(|ed| ed.external_conflict.is_none())
            {
                ui.toasts.success("Reloaded note after external edit");
            }
        }
        Err(e) => ui.toasts.error(format!("Editor failed: {e}")),
    }
}

pub async fn run_tui_with_theme(
    cfg: AppConfig,
    vault: VaultProfile,
    storage: Storage,
    theme_override: Option<&str>,
) -> Result<()> {
    run_tui_with_options(cfg, vault, storage, theme_override, false).await
}

pub async fn run_tui_with_options(
    cfg: AppConfig,
    vault: VaultProfile,
    storage: Storage,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
) -> Result<()> {
    if !vault.path.is_dir() {
        anyhow::bail!("Vault directory does not exist: {}", vault.path.display());
    }
    let initial_stats = storage.index_stats(&vault, 0, 0, 0, 0).ok();
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl =
        sync::spawn_vault_watcher(vault.clone(), storage.clone(), cfg.watch_poll_ms, events_tx);

    register_panic_cleanup(cleanup_kitty_on_panic);
    install_panic_hook();
    let mut guard = TerminalGuard::enter_with_options(TerminalOptions {
        mouse: false,
        bracketed_paste: cfg!(not(windows)),
        focus_change: false,
        keyboard_enhancement: true,
    })?;
    let graphics_caps = img_preview::probe_terminal_graphics_caps(cfg.image_protocol);
    guard.set_mouse_capture(true)?;

    let mut terminal = open_resilient_terminal(BufWriter::with_capacity(64 * 1024, io::stdout()))?;
    terminal.hide_cursor()?;
    terminal.clear()?;
    let mut pixel_tracker = PixelLayerTracker::new();

    let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
    app.graphics_caps = graphics_caps;
    app.last_index_stats = initial_stats;
    let mut ui = UiState::from_config_with_options(&cfg, theme_override, no_nerd_fonts);
    if let Ok(sz) = terminal.size() {
        ui.term_width = sz.width;
        ui.term_height = sz.height;
    }
    app.reload_from_storage(&mut ui);
    if cfg.load_failed {
        ui.toasts
            .warning("config.toml could not be parsed: using defaults, settings will not be saved");
    }

    draw_frame(&mut terminal, &mut app, &mut ui, &mut pixel_tracker)?;
    let (term_ev_tx, mut term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
    let mut pacer = FramePacer::default();
    pacer.mark_rendered(Instant::now());
    let (mut dirty, mut force_immediate_draw) = (false, false);
    let mut pending_resize: Option<(u16, u16)> = None;
    let mut term_backlog = TermEventBacklog::new();
    let (fonts_ready_tx, mut fonts_ready_rx) = mpsc::unbounded_channel::<()>();
    let mut font_warmup_started = false;

    loop {
        start_font_warmup(&app, &mut font_warmup_started, &fonts_ready_tx);
        if let Some((w, h)) = pending_resize.take() {
            refresh_cell_px_paused(Some(&event_reader), &guard, || {
                img_preview::refresh_cell_pixel_size(&mut app.graphics_caps);
            });
            app.handle_terminal_resize(&mut ui, w, h);
            dirty = true;
            force_immediate_draw = true;
        }
        if let Some(enabled) = ui.pending_mouse_capture_sync.take() {
            let _ = guard.set_mouse_capture(enabled);
            dirty = true;
        }
        if let Some(osc52_seq) = ui.pending_osc52.take() {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(osc52_seq.as_bytes());
            let _ = stdout.flush();
        }
        if let Some((title, html)) = app.pending_html_serve.take() {
            let _ = app.serve_html_and_open(&title, &html, &mut ui, true).await;
            dirty = true;
            force_immediate_draw = true;
            continue;
        }
        if let Some(edit_path) = app.pending_external_editor.take() {
            run_external_editor_handoff(
                &edit_path,
                &mut terminal,
                &mut guard,
                &event_reader,
                &mut pixel_tracker,
                &mut app,
                &mut ui,
            );
            dirty = true;
            force_immediate_draw = true;
            continue;
        }
        if dirty && (force_immediate_draw || pacer.next_render_delay(Instant::now()).is_none()) {
            draw_frame(&mut terminal, &mut app, &mut ui, &mut pixel_tracker)?;
            pacer.mark_rendered(Instant::now());
            dirty = false;
            force_immediate_draw = false;
        }
        if ui.should_quit {
            break;
        }

        let (mut reader_eof, mut need_redraw) = (false, false);
        if term_backlog.is_empty() {
            let now = Instant::now();
            let wake_deadline = next_ui_deadline(
                &ui,
                dirty.then(|| pacer.next_render_deadline(now).unwrap_or(now)),
                now,
            );
            tokio::select! {
                () = async {
                    match wake_deadline {
                        Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let tick_now = Instant::now();
                    dirty |= ui.toasts.tick(tick_now);
                    if ui.leader.is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT)) {
                        ui.leader = None;
                        dirty = true;
                    }
                    dirty |= app.tick_inline_autosave(&mut ui);
                    if is_graph_animating(&ui) {
                        app.dispatch(ui::action::Action::GraphTick, &mut ui);
                        dirty = true;
                    }
                }
                Some(()) = fonts_ready_rx.recv() => dirty = true,
                Some(core_ev) = events_rx.recv() => {
                    let before = LayoutSnapshot::capture(&app, &ui);
                    app.handle_core_event(core_ev, &mut ui);
                    dirty = true;
                    need_redraw |= LayoutSnapshot::capture(&app, &ui) != before;
                }
                maybe_ev = term_ev_rx.recv() => match maybe_ev {
                    Some(ev) => {
                        term_backlog.push(ev);
                        reader_eof |= pull_backlog_from_rx(&mut term_ev_rx, &mut term_backlog, BATCH_EVENT_CAP);
                    }
                    None => reader_eof = true,
                }
            }
        }
        if reader_eof {
            break;
        }

        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && !ui.should_quit
            && app.pending_external_editor.is_none()
            && app.pending_html_serve.is_none()
            && !need_redraw
        {
            let mut progressed = false;
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                let Ok(core_ev) = events_rx.try_recv() else {
                    break;
                };
                let before = LayoutSnapshot::capture(&app, &ui);
                app.handle_core_event(core_ev, &mut ui);
                dirty = true;
                drained += 1;
                progressed = true;
                if LayoutSnapshot::capture(&app, &ui) != before {
                    need_redraw = true;
                    break;
                }
            }
            if need_redraw {
                break;
            }
            reader_eof |= pull_backlog_from_rx(
                &mut term_ev_rx,
                &mut term_backlog,
                BATCH_EVENT_CAP.saturating_sub(drained),
            );
            for ev in term_backlog.drain_batch(
                BATCH_EVENT_CAP.saturating_sub(drained),
                BATCH_TIME_CAP.saturating_sub(batch_start.elapsed()),
            ) {
                let invalidates = event_invalidates_hitmap(&ev);
                let before = LayoutSnapshot::capture(&app, &ui);
                let (brk, changed) = dispatch_or_coalesce_paste_burst(
                    ev,
                    &mut term_backlog,
                    &mut app,
                    &mut ui,
                    &mut pending_resize,
                );
                dirty |= changed;
                drained += 1;
                progressed = true;
                if ui.should_quit
                    || app.pending_external_editor.is_some()
                    || app.pending_html_serve.is_some()
                {
                    break;
                }
                if brk || invalidates || LayoutSnapshot::capture(&app, &ui) != before {
                    need_redraw = true;
                    break;
                }
            }
            if reader_eof || ui.should_quit || need_redraw || !progressed {
                break;
            }
        }
        force_immediate_draw |= need_redraw;
        if reader_eof || ui.should_quit {
            break;
        }
    }

    event_reader.pause();
    drop(event_reader);
    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), pixel_tracker.was_kitty_used());
    app.html_server.shutdown();
    Ok(())
}

pub fn launch_external_editor(path: &Path) -> Result<()> {
    ui::composer::run_editor_command(&resolve_external_editor(), path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        models::{NoteDetail, NoteSummary, ParsedNote},
        sync::{FocusTarget, SyncCommand, SyncController},
        vault::vault_from_dir,
    };
    use tokio::sync::watch;

    #[test]
    fn deadlines_and_layout_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = AppConfig {
            load_failed: true,
            ..AppConfig::default()
        };
        let (focus_tx, _) = watch::channel(FocusTarget::default());
        let (cmd_tx, _) = mpsc::unbounded_channel::<SyncCommand>();
        let mut app = AppState::new(
            cfg.clone(),
            vault_from_dir(tmp.path(), Some("TuiVault")),
            Storage::open_in_memory().unwrap(),
            SyncController::from_channels(focus_tx, cmd_tx),
        );
        let mut ui = UiState::from_config(&cfg);
        let now = Instant::now();
        assert_eq!(next_ui_deadline(&ui, None, now), None);
        ui.canvas_mode = ui::app::CanvasMode::Graph;
        ui.graph_sim.energy = 0.5;
        assert_eq!(
            next_ui_deadline(&ui, None, now),
            Some(now + GRAPH_PHYSICS_INTERVAL)
        );
        ui.graph_sim.energy = 0.0;
        ui.canvas_mode = ui::app::CanvasMode::Note;

        let ttl = Duration::from_millis(12);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Soon".into(),
            level: crate::ui::toast::ToastKind::Info,
            created_at: now,
            ttl,
        });
        assert_eq!(next_ui_deadline(&ui, None, now), Some(now + ttl));

        let detail = NoteDetail {
            summary: NoteSummary {
                rel_path: "Note.md".into(),
                title: "Note".into(),
                ..Default::default()
            },
            raw_markdown: String::new(),
            parsed: ParsedNote::default(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
            images: Vec::new(),
        };
        let snap1 = LayoutSnapshot::capture(&app, &ui);
        app.set_active_note(Some(detail));
        assert_eq!(
            LayoutSnapshot::capture(&app, &ui).active_note_epoch,
            snap1.active_note_epoch + 1
        );
    }
}
