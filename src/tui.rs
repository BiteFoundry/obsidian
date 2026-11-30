//! Interactive Terminal UI runtime: raw mode, Windows `CONIN$` mouse capture,
//! bracketed paste (Unix), Kitty/iTerm2/Sixel pixel overlay with ghost-erase tracking,
//! background vault watcher events, and seamless `$EDITOR` handoff with automatic re-indexing.

use std::{
    borrow::Cow,
    collections::VecDeque,
    io::{self, BufWriter, Stdout, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::Result;
use bitefoundry_tui_chrome::{
    coalesce_pushed_event, earliest_deadline, is_safe_terminal_area, resolve_external_editor,
    restore_terminal_best_effort, run_with_suspended_tui, EventReader, FramePacer, SyncGuard,
    TerminalGuard as ChromeTerminalGuard, BATCH_EVENT_CAP, BATCH_TIME_CAP, WHICH_KEY_TIMEOUT,
};
use ratatui::{
    backend::CrosstermBackend,
    buffer::{Buffer, CellDiffOption},
    crossterm::{
        event::{
            Event as CrosstermEvent, KeyboardEnhancementFlags, MouseEvent, MouseEventKind,
            PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
        },
        execute,
        terminal::supports_keyboard_enhancement,
    },
    layout::Rect,
    Terminal,
};
use tokio::sync::mpsc;

use crate::{
    config::{AppConfig, ImageProtocolPreference, VaultProfile},
    img_preview::{self, ActivePixelGraphic, TerminalGraphicsCaps, TerminalImageProtocol},
    models::CoreEvent,
    storage::Storage,
    sync,
    ui::{
        self,
        app::{AppState, UiState},
        event,
        overlays::Overlay,
    },
};

static KITTY_USED_GLOBAL: AtomicBool = AtomicBool::new(false);

/// VT DECSET sequences for X10 + button-motion + any-event hover (`?1003h`) + SGR mouse reporting,
/// sourced from [`bitefoundry_tui_mouse`]. Writing these explicitly ensures ConPTY / Windows Terminal
/// / xterm.js / Unix terminals report wheel, drag, and hover events cleanly.
#[allow(dead_code)]
pub(crate) const VT_ENABLE_MOUSE: &str = bitefoundry_tui_mouse::VT_ENABLE_MOUSE_ANY;
#[allow(dead_code)]
pub(crate) const VT_DISABLE_MOUSE: &str = bitefoundry_tui_mouse::VT_DISABLE_MOUSE;

#[allow(dead_code)]
pub(crate) fn write_vt_mouse_enable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_enable_mouse_any(w)
}

#[allow(dead_code)]
pub(crate) fn write_vt_mouse_disable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_disable_mouse(w)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PixelReconcilePlan {
    erase_and_redraw: bool,
    delete_kitty: bool,
    erase_rects: Vec<Rect>,
    emit_desired: bool,
}

#[derive(Debug, Default)]
struct PixelLayerTracker {
    active: Vec<ActivePixelGraphic>,
    last_term_size: (u16, u16),
}

impl PixelLayerTracker {
    fn plan_transition(
        &self,
        desired: &[ActivePixelGraphic],
        term_size: (u16, u16),
        kitty_used: bool,
    ) -> PixelReconcilePlan {
        let term_resized = self.last_term_size != term_size;
        if self.active == desired && !term_resized {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: false,
            };
        }

        // Avoid full `terminal.clear()` flicker when only the `#crop:...` viewport changed
        // on the exact same rect and base image for Sixel without a terminal resize.
        let sixel_crop_only = !term_resized
            && self.active.len() == 1
            && desired.len() == 1
            && self.active[0].protocol == TerminalImageProtocol::Sixel
            && desired[0].protocol == TerminalImageProtocol::Sixel
            && self.active[0].rect == desired[0].rect
            && parse_pixel_key(&self.active[0].cache_key).0
                == parse_pixel_key(&desired[0].cache_key).0;

        if sixel_crop_only {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: true,
            };
        }

        let had_active = !self.active.is_empty();
        let delete_kitty = had_active
            && (kitty_used
                || self
                    .active
                    .iter()
                    .any(|g| g.protocol == TerminalImageProtocol::Kitty));
        let erase_rects = self
            .active
            .iter()
            .map(|prev| {
                Rect::new(
                    prev.rect.x,
                    prev.rect.y,
                    prev.rect.width.max(prev.cols),
                    prev.rect.height.max(prev.rows),
                )
            })
            .collect();

        PixelReconcilePlan {
            erase_and_redraw: had_active,
            delete_kitty,
            erase_rects,
            emit_desired: !desired.is_empty(),
        }
    }

    fn commit(&mut self, desired: Vec<ActivePixelGraphic>, term_size: (u16, u16)) {
        self.active = desired;
        self.last_term_size = term_size;
    }

    fn clear(&mut self) {
        self.active.clear();
        self.last_term_size = (0, 0);
    }
}

/// Overlay Z-order guard: allows modal pixel graphics for `ImagePreview`, inline HTML graphics
/// (`html:`) for `HtmlPreview`, and inline note graphics (`inline:`) when no overlay is open.
fn pixel_graphics_allowed_for_overlays(overlay: Option<&Overlay>, cache_key: &str) -> bool {
    match overlay {
        Some(Overlay::ImagePreview(_)) => {
            !cache_key.starts_with("inline:") && !cache_key.starts_with("html:")
        }
        Some(Overlay::HtmlPreview(_)) => cache_key.starts_with("html:"),
        None => cache_key.starts_with("inline:"),
        Some(_) => false,
    }
}

fn parse_pixel_key(key: &str) -> (&str, Option<(u16, u16, u16, u16)>) {
    if let Some((base, crop_str)) = key.rsplit_once("#crop:") {
        let mut parts = crop_str.split(',');
        if let (Some(sx), Some(sy), Some(vw), Some(vh), None) = (
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next(),
        ) {
            return (base, Some((sx, sy, vw, vh)));
        }
    }
    (key, None)
}

type TuiTerminal = Terminal<CrosstermBackend<BufWriter<Stdout>>>;

struct TerminalGuard {
    chrome: ChromeTerminalGuard,
    keyboard_enhanced: bool,
    kitty_used: bool,
    pixel_tracker: PixelLayerTracker,
}

impl TerminalGuard {
    fn enter(
        image_protocol: ImageProtocolPreference,
    ) -> Result<(Self, TuiTerminal, TerminalGraphicsCaps)> {
        let chrome = ChromeTerminalGuard::enter(false, cfg!(not(windows)))?;
        // Probe graphics & cell pixel dimensions while raw mode is active, BEFORE enabling
        // mouse capture so Windows VT probing never clobbers ConPTY mouse mode.
        let graphics_caps = img_preview::probe_terminal_graphics_caps(image_protocol);
        chrome.set_mouse_capture(true)?;

        let mut stdout = io::stdout();
        let keyboard_enhanced = if supports_keyboard_enhancement().unwrap_or(false) {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )
            .is_ok()
        } else {
            false
        };

        let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;

        Ok((
            Self {
                chrome,
                keyboard_enhanced,
                kitty_used: false,
                pixel_tracker: PixelLayerTracker::default(),
            },
            terminal,
            graphics_caps,
        ))
    }

    fn set_mouse_capture(&self, enabled: bool) {
        let _ = self.chrome.set_mouse_capture(enabled);
    }

    fn suspend_extensions(&mut self) {
        let mut stdout = io::stdout();
        if self.kitty_used || KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ = stdout.write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
    }

    fn resume_extensions(&mut self, mouse_enabled: bool) {
        let _ = self.chrome.set_mouse_capture(mouse_enabled);
        let mut stdout = io::stdout();
        if self.keyboard_enhanced {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            );
        }
    }

    fn restore(&mut self) {
        self.suspend_extensions();
        let _ = self.chrome.restore();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn install_panic_hook(keyboard_enhanced: bool) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut stdout = io::stdout();
        if KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ = stdout.write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        restore_terminal_best_effort();
        prev(info);
    }));
}

const GRAPH_PHYSICS_INTERVAL: Duration = Duration::from_millis(33);

fn is_graph_animating(ui: &UiState) -> bool {
    ui.canvas_mode == ui::app::CanvasMode::Graph && ui.graph_sim.is_active()
}

fn next_ui_deadline(_app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    let physics = is_graph_animating(ui).then(|| now + GRAPH_PHYSICS_INTERVAL);
    let autosave = ui
        .inline_editor
        .as_ref()
        .and_then(|ed| ed.next_autosave_deadline());
    let toast_or_leader = earliest_deadline(
        ui.toasts.next_expiry(),
        ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
    );
    earliest_deadline(earliest_deadline(physics, autosave), toast_or_leader)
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
    inline_editor_open: bool,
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
            inline_editor_open: ui.inline_editor.is_some(),
            page_width: ui.page_width,
            active_note_epoch: app.active_note_epoch,
            sidebar_width_override: ui.sidebar_width_override,
            inspector_width_override: ui.inspector_width_override,
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

fn event_invalidates_hitmap(ev: &CrosstermEvent) -> bool {
    matches!(
        ev,
        CrosstermEvent::Resize(_, _)
            | CrosstermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_)
                    | MouseEventKind::Up(_)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown,
                ..
            })
    )
}

/// Forces Ratatui 0.30's buffer diff engine to re-emit every cell overlapping previously erased
/// pixel-graphics rectangles without calling `terminal.clear()` or rendering a second pass.
fn mark_rects_always_update(buf: &mut Buffer, rects: &[Rect]) {
    let buf_area = buf.area;
    for &rect in rects {
        let clipped = rect.intersection(buf_area);
        if clipped.is_empty() {
            continue;
        }
        for y in clipped.top()..clipped.bottom() {
            for x in clipped.left()..clipped.right() {
                buf[(x, y)].set_diff_option(CellDiffOption::AlwaysUpdate);
            }
        }
    }
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut AppState,
    ui: &mut UiState,
    guard: &mut TerminalGuard,
) -> Result<()> {
    let size = terminal.size()?;
    if !is_safe_terminal_area(Rect::new(0, 0, size.width, size.height)) {
        return Ok(());
    }
    ui.term_width = size.width;
    ui.term_height = size.height;

    // Ensure HD modal image is rendered before draw (and auto-route HTML attachments to HtmlPreview)
    app.prepare_active_overlay(ui, size.width, size.height);

    let sync_guard = SyncGuard::begin()?;

    terminal.autoresize()?;
    {
        let mut frame = terminal.get_frame();
        let _ = ui::draw(&mut frame, app, ui);
    }

    enum DeferredPixelSource {
        Direct(String),
        CacheFull {
            base_key: String,
        },
        CacheCrop {
            base_key: String,
            sx: u16,
            sy: u16,
            vw: u16,
            vh: u16,
        },
    }

    let mut desired: Vec<ActivePixelGraphic> = Vec::new();
    let mut deferred_sources: Vec<DeferredPixelSource> = Vec::new();

    for pending in std::mem::take(&mut ui.pending_pixel_graphics) {
        if !pixel_graphics_allowed_for_overlays(ui.overlay.as_ref(), &pending.cache_key) {
            continue;
        }
        // Never allow pixel graphics to touch the bottom-most status row (`term_height - 1`).
        let safe_max_h = ui
            .term_height
            .saturating_sub(1)
            .saturating_sub(pending.rect.y);
        let safe_max_w = ui.term_width.saturating_sub(pending.rect.x);
        let fit_w = pending.rect.width.min(safe_max_w);
        let fit_h = pending.rect.height.min(safe_max_h);

        if fit_w == 0 || fit_h == 0 {
            continue;
        }

        if let Some(direct_payload) = pending.payload {
            if direct_payload.is_empty() {
                continue;
            }
            let graphic = ActivePixelGraphic {
                cache_key: pending.cache_key,
                rect: Rect::new(pending.rect.x, pending.rect.y, fit_w, fit_h),
                protocol: pending.protocol,
                cols: fit_w,
                rows: fit_h,
                payload_len: direct_payload.len(),
            };
            desired.push(graphic);
            deferred_sources.push(DeferredPixelSource::Direct(direct_payload));
            continue;
        }

        if fit_w < 4 || fit_h < 2 {
            continue;
        }

        let (base_key, crop) = parse_pixel_key(&pending.cache_key);
        if let Some(rendered) = app.preview_cache.get(base_key) {
            // Plan transition using O(1) cell dimensions BEFORE any expensive PNG/Sixel
            // viewport crop encoding; payloads are only built when `plan.emit_desired` is true.
            let planned: Option<(u16, u16, usize, DeferredPixelSource)> =
                if let Some((sx, sy, vw, vh)) = crop {
                    let eff_vw = vw.min(safe_max_w);
                    let eff_vh = vh.min(safe_max_h);
                    if sx == 0 && sy == 0 && rendered.cols <= eff_vw && rendered.rows <= eff_vh {
                        rendered.pixel_payload.as_deref().map(|p| {
                            (
                                rendered.cols,
                                rendered.rows,
                                p.len(),
                                DeferredPixelSource::CacheFull {
                                    base_key: base_key.to_string(),
                                },
                            )
                        })
                    } else {
                        rendered
                            .viewport_pixel_dims(sx, sy, eff_vw, eff_vh)
                            .map(|(dw, dh)| {
                                (
                                    dw,
                                    dh,
                                    0,
                                    DeferredPixelSource::CacheCrop {
                                        base_key: base_key.to_string(),
                                        sx,
                                        sy,
                                        vw: eff_vw,
                                        vh: eff_vh,
                                    },
                                )
                            })
                            .or_else(|| {
                                if rendered.cols <= eff_vw && rendered.rows <= eff_vh {
                                    rendered.pixel_payload.as_deref().map(|p| {
                                        (
                                            rendered.cols,
                                            rendered.rows,
                                            p.len(),
                                            DeferredPixelSource::CacheFull {
                                                base_key: base_key.to_string(),
                                            },
                                        )
                                    })
                                } else {
                                    None
                                }
                            })
                    }
                } else if rendered.cols <= fit_w && rendered.rows <= fit_h {
                    rendered.pixel_payload.as_deref().map(|p| {
                        (
                            rendered.cols,
                            rendered.rows,
                            p.len(),
                            DeferredPixelSource::CacheFull {
                                base_key: base_key.to_string(),
                            },
                        )
                    })
                } else {
                    rendered
                        .viewport_pixel_dims(0, 0, fit_w, fit_h)
                        .map(|(dw, dh)| {
                            (
                                dw,
                                dh,
                                0,
                                DeferredPixelSource::CacheCrop {
                                    base_key: base_key.to_string(),
                                    sx: 0,
                                    sy: 0,
                                    vw: fit_w,
                                    vh: fit_h,
                                },
                            )
                        })
                };

            if let Some((draw_cols, draw_rows, payload_len, source)) = planned {
                let graphic = ActivePixelGraphic {
                    cache_key: pending.cache_key,
                    rect: Rect::new(pending.rect.x, pending.rect.y, draw_cols, draw_rows),
                    protocol: pending.protocol,
                    cols: draw_cols,
                    rows: draw_rows,
                    payload_len,
                };
                desired.push(graphic);
                deferred_sources.push(source);
            }
        }
    }

    let term_size = (ui.term_width, ui.term_height);
    let plan = guard
        .pixel_tracker
        .plan_transition(&desired, term_size, guard.kitty_used);

    if plan.erase_and_redraw {
        if plan.delete_kitty {
            let _ = terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_all_sequence().as_bytes());
        }
        for rect in &plan.erase_rects {
            let erase = img_preview::erase_pixel_rect_sequence(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                ui.term_width,
                ui.term_height,
            );
            if !erase.is_empty() {
                let _ = terminal.backend_mut().write_all(erase.as_bytes());
            }
        }
        let _ = terminal.backend_mut().flush();
        mark_rects_always_update(terminal.current_buffer_mut(), &plan.erase_rects);
    }

    terminal.apply_buffer_with_cursor(None)?;

    if plan.emit_desired {
        for (graphic, source) in desired.iter().zip(deferred_sources) {
            let payload: Option<Cow<'_, str>> = match source {
                DeferredPixelSource::Direct(p) => Some(Cow::Owned(p)),
                DeferredPixelSource::CacheFull { base_key } => app
                    .preview_cache
                    .get(&base_key)
                    .and_then(|r| r.pixel_payload.as_deref())
                    .map(Cow::Borrowed),
                DeferredPixelSource::CacheCrop {
                    base_key,
                    sx,
                    sy,
                    vw,
                    vh,
                } => app
                    .preview_cache
                    .get(&base_key)
                    .and_then(|r| r.viewport_pixel_payload(sx, sy, vw, vh))
                    .map(|(p, _, _)| Cow::Owned(p)),
            };
            if let Some(payload) = payload {
                let move_seq = format!("\x1b[{};{}H", graphic.rect.y + 1, graphic.rect.x + 1);
                let _ = terminal.backend_mut().write_all(move_seq.as_bytes());
                let _ = terminal.backend_mut().write_all(payload.as_bytes());
                if graphic.protocol == TerminalImageProtocol::Kitty {
                    guard.kitty_used = true;
                    KITTY_USED_GLOBAL.store(true, Ordering::Relaxed);
                }
            }
        }
        let _ = terminal.backend_mut().flush();
    } else if plan.delete_kitty {
        guard.kitty_used = false;
    }

    guard.pixel_tracker.commit(desired, term_size);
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

/// Handles a single crossterm event, returning `(break_coalesce, state_changed)`.
fn handle_crossterm_event(
    ev: CrosstermEvent,
    app: &mut AppState,
    ui: &mut UiState,
    resized_to: &mut Option<(u16, u16)>,
) -> (bool, bool) {
    match ev {
        CrosstermEvent::Key(key) => {
            if let Some(act) = event::resolve_key_with_leader(key, ui) {
                app.dispatch(act, ui);
                (false, true)
            } else {
                (false, false)
            }
        }
        CrosstermEvent::Mouse(mouse) => {
            if !ui.hover.capture_enabled {
                return (false, false);
            }
            if mouse.kind == MouseEventKind::Moved {
                let prev_pos = ui.hover.pos;
                if !ui.hover.set_coords(mouse.column, mouse.row) {
                    return (false, false);
                }
                let prev_graph_hover = ui.graph_sim.hovered_node;
                let prev_picker_hover = ui.theme_picker_hover;
                let prev_hit = prev_pos.and_then(|p| ui.last_hitmap.hit(p.y, p.x));
                let new_hit = ui.last_hitmap.hit(mouse.row, mouse.column);
                let prev_in_canvas = prev_pos.is_some_and(|p| ui.last_canvas_pane_area.contains(p));
                let new_in_canvas = ui
                    .last_canvas_pane_area
                    .contains(ratatui::layout::Position::new(mouse.column, mouse.row));

                if let Some(act) = event::mouse_to_action(mouse) {
                    app.dispatch(act, ui);
                }

                let is_hover_sensitive = |t: Option<ui::hitmap::HitTarget>| {
                    matches!(
                        t,
                        Some(
                            ui::hitmap::HitTarget::PaneDivider(_)
                                | ui::hitmap::HitTarget::Scrollbar { .. }
                                | ui::hitmap::HitTarget::Button(
                                    ui::hitmap::ButtonId::ImagePrev
                                        | ui::hitmap::ButtonId::ImageNext
                                        | ui::hitmap::ButtonId::ImageZoomOut
                                        | ui::hitmap::ButtonId::ImageZoomIn
                                        | ui::hitmap::ButtonId::ImageFit
                                        | ui::hitmap::ButtonId::ImageProtocol
                                        | ui::hitmap::ButtonId::ConfirmCancel
                                )
                        )
                    )
                };
                let visual_changed = ui.graph_sim.hovered_node != prev_graph_hover
                    || ui.theme_picker_hover != prev_picker_hover
                    || (prev_hit != new_hit
                        && (is_hover_sensitive(prev_hit) || is_hover_sensitive(new_hit)))
                    || (ui.overlay.is_none()
                        && ui.canvas_mode == ui::app::CanvasMode::Note
                        && prev_in_canvas != new_in_canvas);
                (false, visual_changed)
            } else if let Some(act) = event::mouse_to_action(mouse) {
                app.dispatch(act, ui);
                (true, true)
            } else {
                (false, false)
            }
        }
        CrosstermEvent::Paste(pasted) => {
            if ui.is_text_input_active() {
                app.dispatch(ui::action::Action::Paste(pasted), ui);
                (false, true)
            } else {
                (false, false)
            }
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            *resized_to = Some((w, h));
            (true, true)
        }
        _ => (false, false),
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
    // Load existing cached stats from SQLite immediately so frame 0 renders without blocking
    // on a full filesystem scan; the background watcher runs the single initial reconciliation.
    let initial_stats = storage.index_stats(&vault, 0, 0, 0, 0).ok();
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl =
        sync::spawn_vault_watcher(vault.clone(), storage.clone(), cfg.watch_poll_ms, events_tx);

    let (mut guard, mut terminal, graphics_caps) = TerminalGuard::enter(cfg.image_protocol)?;
    install_panic_hook(guard.keyboard_enhanced);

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

    draw_frame(&mut terminal, &mut app, &mut ui, &mut guard)?;

    let (term_ev_tx, mut term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
    let mut pacer = FramePacer::default();
    pacer.mark_rendered(Instant::now());

    let mut dirty = false;
    let mut force_immediate_draw = false;
    let mut pending_resize: Option<(u16, u16)> = None;
    let mut next_physics_at: Option<Instant> = None;
    let mut term_backlog: VecDeque<CrosstermEvent> = VecDeque::new();

    loop {
        if let Some((w, h)) = pending_resize.take() {
            #[cfg(windows)]
            {
                event_reader.pause();
                img_preview::refresh_cell_pixel_size(&mut app.graphics_caps);
                guard.set_mouse_capture(ui.hover.capture_enabled);
                event_reader.resume();
            }
            #[cfg(not(windows))]
            {
                img_preview::refresh_cell_pixel_size(&mut app.graphics_caps);
            }
            handle_terminal_resize(&mut app, &mut ui, w, h);
            dirty = true;
            force_immediate_draw = true;
        }

        if let Some(enabled) = ui.pending_mouse_capture_sync.take() {
            guard.set_mouse_capture(enabled);
            dirty = true;
        }
        if let Some(osc52_seq) = ui.pending_osc52.take() {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(osc52_seq.as_bytes());
            let _ = stdout.flush();
        }

        // Handle pending native localhost HTML serving & browser launch (`o` inside HtmlPreview)
        if let Some((title, html)) = app.pending_html_serve.take() {
            let _ = app.serve_html_and_open(&title, &html, &mut ui, true).await;
            dirty = true;
            force_immediate_draw = true;
            continue;
        }

        // Handle external `$EDITOR` launch cleanly via shared `run_with_suspended_tui`
        if let Some(edit_path) = app.pending_external_editor.take() {
            guard.pixel_tracker.clear();
            guard.suspend_extensions();
            let edit_res = run_with_suspended_tui(
                &mut terminal,
                &mut guard.chrome,
                Some(&event_reader),
                || {
                    launch_external_editor(&edit_path)
                        .map_err(|err| io::Error::other(err.to_string()))
                },
            )
            .map_err(anyhow::Error::from);
            guard.resume_extensions(ui.hover.capture_enabled);
            let _ = terminal.hide_cursor();
            let sync_res = edit_res.and_then(|()| {
                let canon_root = std::fs::canonicalize(&app.active_vault.path).ok();
                if let Some(rel) = crate::vault::fs::rel_path_in_vault(
                    &app.active_vault.path,
                    canon_root.as_deref(),
                    &edit_path,
                ) {
                    app.storage
                        .sync_paths(&app.active_vault, &[rel], &[])
                        .map(|o| o.stats)
                } else {
                    app.storage.sync_vault(&app.active_vault)
                }
            });
            match sync_res {
                Ok(_) => {
                    app.reload_from_storage_without_html_scan(&mut ui);
                    ui.toasts.success("Reloaded note after external edit");
                }
                Err(e) => ui.toasts.error(format!("Editor failed: {e}")),
            }
            dirty = true;
            force_immediate_draw = true;
            continue;
        }

        if dirty {
            let now = Instant::now();
            if force_immediate_draw || pacer.next_render_delay(now).is_none() {
                draw_frame(&mut terminal, &mut app, &mut ui, &mut guard)?;
                pacer.mark_rendered(Instant::now());
                dirty = false;
                force_immediate_draw = false;
            }
        }

        if ui.should_quit {
            break;
        }

        let mut reader_eof = false;
        let mut need_redraw_before_coalesce = false;
        if term_backlog.is_empty() {
            let now = Instant::now();
            if !is_graph_animating(&ui) {
                next_physics_at = None;
            } else if next_physics_at.is_none() {
                next_physics_at = Some(now + GRAPH_PHYSICS_INTERVAL);
            }
            let toast_or_leader = earliest_deadline(
                ui.toasts.next_expiry(),
                ui.leader.map(|l| l.expiry(WHICH_KEY_TIMEOUT)),
            );
            let ui_deadline = if let Some(phys_at) = next_physics_at {
                let autosave = ui
                    .inline_editor
                    .as_ref()
                    .and_then(|ed| ed.next_autosave_deadline());
                earliest_deadline(earliest_deadline(Some(phys_at), autosave), toast_or_leader)
            } else {
                next_ui_deadline(&app, &ui, now)
            };
            let render_deadline = if dirty {
                pacer.next_render_deadline(now)
            } else {
                None
            };
            let wake_deadline = earliest_deadline(ui_deadline, render_deadline);

            tokio::select! {
                () = async {
                    match wake_deadline {
                        Some(deadline) => {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let tick_now = Instant::now();
                    let before_toasts = ui.toasts.len();
                    ui.toasts.tick(tick_now);
                    if ui.toasts.len() != before_toasts {
                        dirty = true;
                    }
                    if ui
                        .leader
                        .is_some_and(|l| l.is_expired(tick_now, WHICH_KEY_TIMEOUT))
                    {
                        ui.leader = None;
                        dirty = true;
                    }
                    if app.tick_inline_autosave(&mut ui) {
                        dirty = true;
                    }
                    if is_graph_animating(&ui) {
                        if next_physics_at.is_none_or(|at| tick_now >= at) {
                            app.dispatch(ui::action::Action::GraphTick, &mut ui);
                            dirty = true;
                            next_physics_at = is_graph_animating(&ui)
                                .then(|| tick_now + GRAPH_PHYSICS_INTERVAL);
                        }
                    } else {
                        next_physics_at = None;
                    }
                }
                Some(core_ev) = events_rx.recv() => {
                    let before = LayoutSnapshot::capture(&app, &ui);
                    app.handle_core_event(core_ev, &mut ui);
                    dirty = true;
                    if LayoutSnapshot::capture(&app, &ui) != before {
                        need_redraw_before_coalesce = true;
                    }
                }
                maybe_ev = term_ev_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => {
                            let mut coalesced = Vec::with_capacity(1);
                            coalesce_pushed_event(&mut coalesced, ev);
                            while matches!(
                                coalesced.last(),
                                Some(CrosstermEvent::Mouse(MouseEvent {
                                    kind: MouseEventKind::Moved,
                                    ..
                                }))
                            ) {
                                match term_ev_rx.try_recv() {
                                    Ok(next_ev) => {
                                        let is_moved = matches!(
                                            next_ev,
                                            CrosstermEvent::Mouse(MouseEvent {
                                                kind: MouseEventKind::Moved,
                                                ..
                                            })
                                        );
                                        coalesce_pushed_event(&mut coalesced, next_ev);
                                        if !is_moved {
                                            break;
                                        }
                                    }
                                    Err(mpsc::error::TryRecvError::Disconnected) => {
                                        reader_eof = true;
                                        break;
                                    }
                                    Err(mpsc::error::TryRecvError::Empty) => break,
                                }
                            }
                            term_backlog.extend(coalesced);
                        }
                        None => reader_eof = true,
                    }
                }
            }
        }
        if reader_eof {
            break;
        }

        if let Some(ev) = term_backlog.pop_front() {
            let invalidates = event_invalidates_hitmap(&ev);
            let before = LayoutSnapshot::capture(&app, &ui);
            let (brk, changed) = handle_crossterm_event(ev, &mut app, &mut ui, &mut pending_resize);
            dirty |= changed;
            if brk || invalidates || LayoutSnapshot::capture(&app, &ui) != before {
                need_redraw_before_coalesce = true;
            }
        }
        if ui.should_quit {
            break;
        }

        // Dual-bounded event draining (BATCH_EVENT_CAP = 4096, BATCH_TIME_CAP = 16ms) with
        // hover-storm coalescing, stopping immediately after clicks, wheel scrolls, resizes,
        // or any layout/overlay/mode change so subsequent clicks hit-test a fresh hitmap.
        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && !ui.should_quit
            && app.pending_external_editor.is_none()
            && app.pending_html_serve.is_none()
            && !need_redraw_before_coalesce
        {
            let mut progressed = false;
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match events_rx.try_recv() {
                    Ok(core_ev) => {
                        let before = LayoutSnapshot::capture(&app, &ui);
                        app.handle_core_event(core_ev, &mut ui);
                        dirty = true;
                        drained += 1;
                        progressed = true;
                        if LayoutSnapshot::capture(&app, &ui) != before {
                            need_redraw_before_coalesce = true;
                            break;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Empty)
                    | Err(mpsc::error::TryRecvError::Disconnected) => break,
                }
            }
            if need_redraw_before_coalesce {
                break;
            }
            if term_backlog.is_empty() {
                let mut coalesced: Vec<CrosstermEvent> = Vec::new();
                while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                    match term_ev_rx.try_recv() {
                        Ok(ev) => {
                            let stops_pull = event_invalidates_hitmap(&ev);
                            coalesce_pushed_event(&mut coalesced, ev);
                            drained += 1;
                            progressed = true;
                            if stops_pull {
                                break;
                            }
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            reader_eof = true;
                            break;
                        }
                        Err(mpsc::error::TryRecvError::Empty) => break,
                    }
                }
                term_backlog.extend(coalesced);
            }
            while let Some(ev) = term_backlog.pop_front() {
                if ui.should_quit
                    || app.pending_external_editor.is_some()
                    || app.pending_html_serve.is_some()
                {
                    term_backlog.push_front(ev);
                    break;
                }
                let invalidates = event_invalidates_hitmap(&ev);
                let before = LayoutSnapshot::capture(&app, &ui);
                progressed = true;
                let (brk, changed) =
                    handle_crossterm_event(ev, &mut app, &mut ui, &mut pending_resize);
                dirty |= changed;
                if ui.should_quit {
                    break;
                }
                if brk || invalidates || LayoutSnapshot::capture(&app, &ui) != before {
                    need_redraw_before_coalesce = true;
                    break;
                }
                if batch_start.elapsed() >= BATCH_TIME_CAP {
                    break;
                }
            }
            if reader_eof || ui.should_quit || need_redraw_before_coalesce || !progressed {
                break;
            }
        }
        if need_redraw_before_coalesce {
            force_immediate_draw = true;
        }
        if reader_eof || ui.should_quit {
            break;
        }
    }

    event_reader.pause();
    drop(event_reader);
    app.html_server.shutdown();
    Ok(())
}

fn handle_terminal_resize(app: &mut AppState, ui: &mut UiState, w: u16, h: u16) {
    ui.term_width = w;
    ui.term_height = h;
    let reroute = if let Some(Overlay::ImagePreview(ref mut ov)) = ui.overlay {
        let bg_rgb = img_preview::color_to_rgb(ui.theme.bg_elevated, (19, 19, 24));
        app.ensure_modal_image_cached(ov, w, h, bg_rgb)
    } else {
        None
    };
    if let Some(html_ov) = reroute {
        let name = html_ov.title.clone();
        ui.open_overlay(Overlay::HtmlPreview(html_ov));
        ui.toasts.info(format!(
            "Detected HTML in '{name}' — routed to interactive HTML preview"
        ));
    }
    if app.cfg.inline_images {
        if let Some(images) = app.active_note.as_ref().map(|d| d.images.clone()) {
            app.cache_inline_images_list(&images, ui);
        }
    }
}

pub fn launch_external_editor(path: &Path) -> Result<()> {
    let editor = resolve_external_editor();
    ui::composer::run_editor_command(&editor, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{NoteDetail, NoteImageRef, NoteSummary, ParsedNote};
    use crate::ui::overlays::image_preview::ImagePreviewOverlay;

    fn sample_graphic(
        key: &str,
        rect: Rect,
        protocol: TerminalImageProtocol,
        payload_len: usize,
    ) -> ActivePixelGraphic {
        ActivePixelGraphic {
            cache_key: key.to_string(),
            rect,
            protocol,
            cols: rect.width,
            rows: rect.height,
            payload_len,
        }
    }

    #[test]
    fn test_parse_pixel_key_extracts_base_and_crop() {
        assert_eq!(
            parse_pixel_key("modal:img.png:92:100:Sixel#crop:2,10,80,25"),
            ("modal:img.png:92:100:Sixel", Some((2, 10, 80, 25)))
        );
        assert_eq!(
            parse_pixel_key("modal:img.png:92:100:Sixel"),
            ("modal:img.png:92:100:Sixel", None)
        );
        assert_eq!(
            parse_pixel_key("modal:img.png:92:100:Sixel#crop:bad"),
            ("modal:img.png:92:100:Sixel#crop:bad", None)
        );
    }

    #[test]
    fn test_pixel_tracker_close_switch_unchanged_and_resize() {
        let mut tracker = PixelLayerTracker::default();
        let img_a = sample_graphic(
            "modal:a.png:80:100:Sixel#crop:0,0,80,24",
            Rect::new(4, 3, 80, 24),
            TerminalImageProtocol::Sixel,
            4096,
        );
        let img_b = sample_graphic(
            "modal:b.png:80:100:Kitty#crop:0,0,70,20",
            Rect::new(6, 4, 70, 20),
            TerminalImageProtocol::Kitty,
            3072,
        );

        // Initial paint
        let p0 = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 34), false);
        assert!(!p0.erase_and_redraw);
        assert!(p0.emit_desired);
        tracker.commit(vec![img_a.clone()], (120, 34));

        // Unchanged tick -> no erase, no re-emit
        let p1 = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 34), false);
        assert!(!p1.erase_and_redraw);
        assert!(!p1.emit_desired);

        // Closing image preview -> erase_and_redraw with img_a rect
        let p_close = tracker.plan_transition(&[], (120, 34), false);
        assert!(p_close.erase_and_redraw);
        assert!(!p_close.delete_kitty);
        assert_eq!(p_close.erase_rects, vec![img_a.rect]);
        assert!(!p_close.emit_desired);

        // Switching image A -> image B -> erase A & emit B
        let p_switch = tracker.plan_transition(std::slice::from_ref(&img_b), (120, 34), false);
        assert!(p_switch.erase_and_redraw);
        assert_eq!(p_switch.erase_rects, vec![img_a.rect]);
        assert!(p_switch.emit_desired);
        tracker.commit(vec![img_b.clone()], (120, 34));

        // Resize with Kitty active -> delete_kitty + erase + re-emit
        let p_resize = tracker.plan_transition(std::slice::from_ref(&img_b), (130, 34), true);
        assert!(p_resize.erase_and_redraw);
        assert!(p_resize.delete_kitty);
        assert!(p_resize.emit_desired);
    }

    #[test]
    fn test_overlay_z_order_guard_suppresses_pixels_under_non_image_modals() {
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
            images: vec![NoteImageRef {
                raw_target: "photo.png".into(),
                display_name: "photo.png".into(),
                mime_type: "image/png".into(),
                abs_path: std::path::PathBuf::from("photo.png"),
                line_no: 1,
            }],
        };
        let img_ov =
            Overlay::ImagePreview(ImagePreviewOverlay::from_note(&detail, Some(0)).unwrap());
        let html_ov =
            Overlay::HtmlPreview(crate::ui::overlays::html_preview::HtmlPreviewOverlay::new(
                "Doc",
                "doc.html",
                "<p>hi</p>".to_string(),
            ));
        let help_ov = Overlay::Help { scroll: 0 };

        assert!(pixel_graphics_allowed_for_overlays(
            Some(&img_ov),
            "modal:photo.png:80:100:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&img_ov),
            "inline:photo.png"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&img_ov),
            "html:1:80x6:Sixel"
        ));
        assert!(pixel_graphics_allowed_for_overlays(
            Some(&html_ov),
            "html:1:80x6:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&html_ov),
            "modal:photo.png:80:100:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&help_ov),
            "modal:photo.png:80:100:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            Some(&help_ov),
            "html:1:80x6:Sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            None,
            "modal:photo.png:80:100:Sixel"
        ));
    }

    #[test]
    fn test_mark_rects_always_update_forces_diff_only_in_erased_rects() {
        let area = Rect::new(0, 0, 10, 4);
        let prev = Buffer::empty(area);
        let mut next = Buffer::empty(area);

        // Clipping an out-of-bounds rect must never panic and only mark cells inside the overlap.
        mark_rects_always_update(&mut next, &[Rect::new(2, 1, 3, 2), Rect::new(8, 3, 10, 5)]);

        let diff_coords: Vec<(u16, u16)> = prev
            .diff(&next)
            .into_iter()
            .map(|(x, y, _)| (x, y))
            .collect();
        assert_eq!(
            diff_coords,
            vec![
                (2, 1),
                (3, 1),
                (4, 1),
                (2, 2),
                (3, 2),
                (4, 2),
                (8, 3),
                (9, 3),
            ]
        );
    }

    #[test]
    fn test_vt_mouse_enable_and_disable_ansi_sequences() {
        let mut enable_buf = Vec::new();
        write_vt_mouse_enable(&mut enable_buf).unwrap();
        assert_eq!(
            String::from_utf8(enable_buf).unwrap(),
            bitefoundry_tui_mouse::VT_ENABLE_MOUSE_ANY
        );
        assert!(VT_ENABLE_MOUSE.contains("\x1b[?1003h"));

        let mut disable_buf = Vec::new();
        write_vt_mouse_disable(&mut disable_buf).unwrap();
        assert_eq!(
            String::from_utf8(disable_buf).unwrap(),
            bitefoundry_tui_mouse::VT_DISABLE_MOUSE
        );
        assert!(VT_DISABLE_MOUSE.contains("\x1b[?1003l"));
    }

    #[test]
    fn resize_refreshes_modal_preview_and_sixel_crop_only_skips_clear() {
        use crate::{
            sync::{FocusTarget, SyncCommand, SyncController},
            vault::vault_from_dir,
        };
        use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
        use std::io::Cursor;
        use tokio::sync::{mpsc, watch};

        // Part 1: Resize immediately reloads active ImagePreview modal for the new viewport & cell_px
        let tmp = tempfile::tempdir().unwrap();
        let img: RgbaImage = ImageBuffer::from_pixel(64, 64, Rgba([90, 160, 240, 255]));
        let mut png_buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut png_buf, ImageFormat::Png)
            .unwrap();
        let img_path = tmp.path().join("photo.png");
        std::fs::write(&img_path, png_buf.into_inner()).unwrap();

        let vault = vault_from_dir(tmp.path(), Some("ResizeVault"));
        let cfg = AppConfig {
            load_failed: true,
            ..AppConfig::default()
        };
        let storage = Storage::open_in_memory().unwrap();
        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);

        let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
        app.graphics_caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        let mut ui = UiState::from_config(&cfg);
        ui.term_width = 100;
        ui.term_height = 30;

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
            images: vec![NoteImageRef {
                raw_target: "photo.png".into(),
                display_name: "photo.png".into(),
                mime_type: "image/png".into(),
                abs_path: img_path.clone(),
                line_no: 1,
            }],
        };

        let ov = ImagePreviewOverlay::from_note(&detail, Some(0)).unwrap();
        let target = ov.current().unwrap().clone();
        ui.open_overlay(Overlay::ImagePreview(ov));
        app.prepare_active_overlay(&mut ui, 100, 30);

        let (vc0, vr0) = ImagePreviewOverlay::viewport_dimensions(100, 30);
        let old_key = ImagePreviewOverlay::cache_key(
            &target,
            vc0,
            vr0,
            100,
            (8, 16),
            TerminalImageProtocol::Sixel,
        );
        assert!(app.preview_cache.contains_key(&old_key));

        // Simulate DPI/font change + terminal resize -> modal preview immediately re-rendered
        app.graphics_caps.cell_px = (12, 24);
        handle_terminal_resize(&mut app, &mut ui, 140, 42);
        assert_eq!((ui.term_width, ui.term_height), (140, 42));

        let (vc1, vr1) = ImagePreviewOverlay::viewport_dimensions(140, 42);
        let new_key = ImagePreviewOverlay::cache_key(
            &target,
            vc1,
            vr1,
            100,
            (12, 24),
            TerminalImageProtocol::Sixel,
        );
        assert!(
            app.preview_cache.contains_key(&new_key),
            "expected resized modal preview cache key {new_key}"
        );

        // Part 2: Sixel crop-only scroll on the exact same rect/base key skips erase_and_redraw
        let mut tracker = PixelLayerTracker::default();
        let crop0 = sample_graphic(
            "modal:photo.png:134x38:100%:12x24:Sixel#crop:0,0,80,24",
            Rect::new(4, 3, 80, 24),
            TerminalImageProtocol::Sixel,
            4096,
        );
        let crop1 = sample_graphic(
            "modal:photo.png:134x38:100%:12x24:Sixel#crop:0,10,80,24",
            Rect::new(4, 3, 80, 24),
            TerminalImageProtocol::Sixel,
            4096,
        );
        tracker.commit(vec![crop0], (140, 42));

        let scroll_plan = tracker.plan_transition(std::slice::from_ref(&crop1), (140, 42), false);
        assert!(!scroll_plan.erase_and_redraw);
        assert!(!scroll_plan.delete_kitty);
        assert!(scroll_plan.erase_rects.is_empty());
        assert!(scroll_plan.emit_desired);

        // Terminal resize with Sixel active still triggers erase_and_redraw
        let resize_plan = tracker.plan_transition(std::slice::from_ref(&crop1), (150, 42), false);
        assert!(resize_plan.erase_and_redraw);
        assert!(resize_plan.emit_desired);
    }

    #[tokio::test]
    async fn event_reader_channel_try_recv_is_non_blocking_and_wakes_immediately() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let (tx, mut rx) = mpsc::unbounded_channel::<CrosstermEvent>();

        // Empty queue returns immediately without blocking.
        let t0 = Instant::now();
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(t0.elapsed() < Duration::from_millis(5));

        // Async recv wakes immediately on single keystroke without waiting for any tick.
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = tx_bg.send(CrosstermEvent::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            )));
        });
        let t1 = Instant::now();
        let ev = tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .expect("recv must wake immediately");
        assert!(matches!(
            ev,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('a'),
                ..
            }))
        ));
        assert!(t1.elapsed() < Duration::from_millis(80));

        // Subsequent try_recv does not poison future async recv wakers.
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let _ = tx.send(CrosstermEvent::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        )));
        let ev2 = tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .expect("second recv must wake immediately after try_recv");
        assert!(matches!(
            ev2,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('b'),
                ..
            }))
        ));

        // Dropping all senders reports clean EOF.
        drop(tx);
        assert!(rx.recv().await.is_none());
    }

    #[test]
    fn next_ui_deadline_returns_none_when_idle_and_earliest_when_active() {
        use crate::{
            sync::{FocusTarget, SyncCommand, SyncController},
            ui::inline_editor::{InlineNoteEditor, INLINE_AUTOSAVE_DEBOUNCE_MS},
            vault::vault_from_dir,
        };
        use tokio::sync::{mpsc, watch};

        let tmp = tempfile::tempdir().unwrap();
        let vault = vault_from_dir(tmp.path(), Some("DeadlineVault"));
        let cfg = AppConfig {
            load_failed: true,
            ..AppConfig::default()
        };
        let storage = Storage::open_in_memory().unwrap();
        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
        let app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
        let mut ui = UiState::from_config(&cfg);
        let now = Instant::now();

        // Completely idle: Note mode, no toast, no dirty inline editor -> None (0 wakeups/sec).
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Graph mode with settled physics -> still None!
        ui.canvas_mode = ui::app::CanvasMode::Graph;
        assert!(!ui.graph_sim.is_active());
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Graph mode with active physics settling -> 33ms conditional physics deadline.
        ui.graph_sim.energy = 0.5;
        ui.graph_sim.settle_frames = 0;
        assert!(ui.graph_sim.is_active());
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + GRAPH_PHYSICS_INTERVAL)
        );

        // Switching back to Note mode immediately silences graph physics ticks.
        ui.canvas_mode = ui::app::CanvasMode::Note;
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Settled graph_sim back in Graph mode -> None.
        ui.graph_sim.energy = 0.0;
        ui.canvas_mode = ui::app::CanvasMode::Graph;
        assert_eq!(next_ui_deadline(&app, &ui, now), None);
        ui.canvas_mode = ui::app::CanvasMode::Note;

        // Active toast while idle -> exact toast expiry deadline.
        let toast_expiry = now + Duration::from_secs(4);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Saved".to_string(),
            kind: crate::ui::toast::ToastKind::Success,
            created: now,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(toast_expiry));

        // Dirty inline editor autosave (250ms) wins over 4s toast.
        let mut ed = InlineNoteEditor::new("Note.md", "Note", "hello", 0);
        ed.mark_dirty();
        ed.dirty_since = Some(now);
        ui.inline_editor = Some(ed);
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + Duration::from_millis(INLINE_AUTOSAVE_DEBOUNCE_MS))
        );

        // Active graph physics (33ms) wins over 250ms autosave and 4s toast.
        ui.canvas_mode = ui::app::CanvasMode::Graph;
        ui.graph_sim.energy = 0.5;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + GRAPH_PHYSICS_INTERVAL)
        );

        // Toast expiring sooner than 33ms wins over graph physics.
        let soon_expiry = now + Duration::from_millis(12);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Soon".to_string(),
            kind: crate::ui::toast::ToastKind::Info,
            created: now,
            ttl: Duration::from_millis(12),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(soon_expiry));

        // Clear toasts, inline editor, and settle graph -> idle returns None,
        // while an active which-key leader wakes at leader.expiry(WHICH_KEY_TIMEOUT).
        ui.toasts.clear();
        ui.inline_editor = None;
        ui.graph_sim.energy = 0.0;
        ui.canvas_mode = ui::app::CanvasMode::Note;
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new('g', now));
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + WHICH_KEY_TIMEOUT)
        );
        // Active 33ms graph physics still takes priority over the 3s leader timeout!
        ui.canvas_mode = ui::app::CanvasMode::Graph;
        ui.graph_sim.energy = 0.5;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + GRAPH_PHYSICS_INTERVAL)
        );
        ui.leader = None;
        ui.graph_sim.energy = 0.0;
        assert_eq!(next_ui_deadline(&app, &ui, now), None);
    }

    #[test]
    fn layout_snapshot_is_copy_and_tracks_active_note_epoch() {
        use crate::{
            sync::{FocusTarget, SyncCommand, SyncController},
            vault::vault_from_dir,
        };
        use tokio::sync::{mpsc, watch};

        fn assert_copy<T: Copy>() {}
        assert_copy::<LayoutSnapshot>();

        let tmp = tempfile::tempdir().unwrap();
        let vault = vault_from_dir(tmp.path(), Some("SnapshotVault"));
        let cfg = AppConfig {
            load_failed: true,
            ..AppConfig::default()
        };
        let storage = Storage::open_in_memory().unwrap();
        let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
        let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
        let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
        let mut ui = UiState::from_config(&cfg);

        let snap1 = LayoutSnapshot::capture(&app, &ui);
        let snap1_copy = snap1;
        assert_eq!(snap1, snap1_copy);

        // Changing zoomed_pane or leader immediately invalidates LayoutSnapshot!
        ui.zoomed_pane = Some(ui::app::Focus::Canvas);
        let snap_zoom = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap1, snap_zoom);
        ui.zoomed_pane = None;

        ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new(
            'g',
            Instant::now(),
        ));
        let snap_leader = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap1, snap_leader);
        ui.leader = None;

        let note_a = NoteDetail {
            summary: NoteSummary {
                rel_path: "Alpha.md".into(),
                title: "Alpha".into(),
                ..Default::default()
            },
            raw_markdown: String::new(),
            parsed: ParsedNote::default(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
            images: Vec::new(),
        };
        let note_b = NoteDetail {
            summary: NoteSummary {
                rel_path: "Beta.md".into(),
                title: "Beta".into(),
                ..Default::default()
            },
            raw_markdown: String::new(),
            parsed: ParsedNote::default(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
            images: Vec::new(),
        };

        app.set_active_note(Some(note_a.clone()));
        let snap2 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap1, snap2);
        assert_eq!(snap2.active_note_epoch, snap1.active_note_epoch + 1);

        // Reloading the exact same note does not spuriously bump the epoch.
        app.set_active_note(Some(note_a));
        assert_eq!(LayoutSnapshot::capture(&app, &ui), snap2);

        app.set_active_note(Some(note_b));
        let snap3 = LayoutSnapshot::capture(&app, &ui);
        assert_ne!(snap2, snap3);
        assert_eq!(snap3.active_note_epoch, snap2.active_note_epoch + 1);
    }
}
