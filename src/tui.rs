//! Interactive Terminal UI runtime: raw mode, Windows `CONIN$` mouse capture,
//! bracketed paste (Unix), Kitty/iTerm2/Sixel pixel overlay with ghost-erase tracking,
//! background vault watcher events, and seamless `$EDITOR` handoff with automatic re-indexing.

use std::{
    borrow::Cow,
    io::{self, BufWriter, Stdout, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::Result;
#[cfg(not(windows))]
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::{
    event::{
        DisableMouseCapture, EnableMouseCapture, Event as CrosstermEvent, KeyboardEnhancementFlags,
        MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute, queue,
    terminal::{
        disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, BeginSynchronizedUpdate,
        EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    },
};
use ratatui::{backend::CrosstermBackend, layout::Rect, Terminal};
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

pub(crate) fn write_vt_mouse_enable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_enable_mouse_any(w)
}

pub(crate) fn write_vt_mouse_disable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_disable_mouse(w)
}

#[cfg(windows)]
mod win_console {
    use std::ptr::null_mut;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;

    const ENABLE_WINDOW_INPUT: u32 = 0x0008;
    const ENABLE_MOUSE_INPUT: u32 = 0x0010;
    const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
    pub const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

    /// Raw-mode + ConPTY mouse capture console input mode (`0x0098`):
    /// enables `ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS`,
    /// explicitly clearing `ENABLE_QUICK_EDIT_MODE`, `ENABLE_VIRTUAL_TERMINAL_INPUT`,
    /// `ENABLE_LINE_INPUT`, `ENABLE_ECHO_INPUT`, and `ENABLE_PROCESSED_INPUT`.
    pub const TUI_MOUSE_CAPTURE_MODE: u32 =
        ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS;

    /// Raw-mode console input mode with mouse capture OFF (`Alt+M`, `0x00C8`):
    /// re-enables `ENABLE_QUICK_EDIT_MODE` for native terminal drag selection while clearing
    /// `ENABLE_MOUSE_INPUT` and preserving raw keyboard input (`ENABLE_WINDOW_INPUT`).
    pub const TUI_MOUSE_DISABLED_MODE: u32 =
        ENABLE_WINDOW_INPUT | ENABLE_QUICK_EDIT_MODE | ENABLE_EXTENDED_FLAGS;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut std::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    }

    fn with_conin_handle<T>(f: impl FnOnce(isize) -> Option<T>) -> Option<T> {
        const CONIN_WIDE: [u16; 7] = [
            b'C' as u16,
            b'O' as u16,
            b'N' as u16,
            b'I' as u16,
            b'N' as u16,
            b'$' as u16,
            0,
        ];
        let conin = unsafe {
            CreateFileW(
                CONIN_WIDE.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if conin != 0 && conin != INVALID_HANDLE_VALUE {
            let res = f(conin);
            unsafe {
                CloseHandle(conin);
            }
            return res;
        }
        let std_in = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if std_in != 0 && std_in != INVALID_HANDLE_VALUE {
            f(std_in)
        } else {
            None
        }
    }

    pub fn snapshot_console_mode() -> Option<u32> {
        with_conin_handle(|h| {
            let mut mode = 0u32;
            if unsafe { GetConsoleMode(h, &mut mode) } != 0 {
                Some(mode)
            } else {
                None
            }
        })
    }

    pub fn enforce_windows_mouse_capture() {
        let _ = with_conin_handle(|h| {
            unsafe {
                SetConsoleMode(h, TUI_MOUSE_CAPTURE_MODE);
            }
            Some(())
        });
    }

    pub fn enable_windows_quick_edit() {
        let _ = with_conin_handle(|h| {
            unsafe {
                SetConsoleMode(h, TUI_MOUSE_DISABLED_MODE);
            }
            Some(())
        });
    }

    pub fn restore_console_mode(orig_mode: Option<u32>) {
        if let Some(mode) = orig_mode {
            let _ = with_conin_handle(|h| {
                unsafe {
                    SetConsoleMode(h, mode | ENABLE_EXTENDED_FLAGS);
                }
                Some(())
            });
        }
    }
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
    keyboard_enhanced: bool,
    kitty_used: bool,
    mouse_capture_enabled: bool,
    pixel_tracker: PixelLayerTracker,
    #[cfg(windows)]
    orig_conin_mode: Option<u32>,
}

impl TerminalGuard {
    fn enter(
        image_protocol: ImageProtocolPreference,
    ) -> Result<(Self, TuiTerminal, TerminalGraphicsCaps)> {
        #[cfg(windows)]
        let orig_conin_mode = win_console::snapshot_console_mode();

        enable_raw_mode()?;
        // Probe graphics & cell pixel dimensions while raw mode is active, BEFORE entering
        // alternate screen / mouse capture so Windows VT probe never clobbers ConPTY mouse mode.
        let graphics_caps = img_preview::probe_terminal_graphics_caps(image_protocol);

        let mut stdout = io::stdout();
        #[cfg(not(windows))]
        {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste
            )?;
            write_vt_mouse_enable(&mut stdout)?;
        }
        #[cfg(windows)]
        {
            execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
            write_vt_mouse_enable(&mut stdout)?;
        }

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

        #[cfg(windows)]
        {
            win_console::enforce_windows_mouse_capture();
            let _ = write_vt_mouse_enable(&mut stdout);
        }

        let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;

        Ok((
            Self {
                keyboard_enhanced,
                kitty_used: false,
                mouse_capture_enabled: true,
                pixel_tracker: PixelLayerTracker::default(),
                #[cfg(windows)]
                orig_conin_mode,
            },
            terminal,
            graphics_caps,
        ))
    }

    fn set_mouse_capture(&mut self, enabled: bool) {
        self.mouse_capture_enabled = enabled;
        let mut stdout = io::stdout();
        if enabled {
            let _ = execute!(stdout, EnableMouseCapture);
            #[cfg(windows)]
            win_console::enforce_windows_mouse_capture();
            let _ = write_vt_mouse_enable(&mut stdout);
        } else {
            let _ = write_vt_mouse_disable(&mut stdout);
            let _ = execute!(stdout, DisableMouseCapture);
            #[cfg(windows)]
            win_console::enable_windows_quick_edit();
        }
    }

    fn resume_after_editor(&mut self) -> Result<Terminal<CrosstermBackend<BufWriter<Stdout>>>> {
        self.pixel_tracker.clear();
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        #[cfg(not(windows))]
        {
            execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
            if self.mouse_capture_enabled {
                execute!(stdout, EnableMouseCapture)?;
                write_vt_mouse_enable(&mut stdout)?;
            }
        }
        #[cfg(windows)]
        {
            execute!(stdout, EnterAlternateScreen)?;
            if self.mouse_capture_enabled {
                execute!(stdout, EnableMouseCapture)?;
                write_vt_mouse_enable(&mut stdout)?;
            }
        }

        if self.keyboard_enhanced {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            );
        }

        #[cfg(windows)]
        {
            if self.mouse_capture_enabled {
                win_console::enforce_windows_mouse_capture();
                let _ = write_vt_mouse_enable(&mut stdout);
            } else {
                win_console::enable_windows_quick_edit();
            }
        }

        let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;
        Ok(terminal)
    }

    fn restore(&self) {
        let mut stdout = io::stdout();
        if self.kitty_used || KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ = stdout.write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = write_vt_mouse_disable(&mut stdout);
        #[cfg(not(windows))]
        let _ = execute!(
            stdout,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        #[cfg(windows)]
        let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        #[cfg(windows)]
        win_console::restore_console_mode(self.orig_conin_mode);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn install_panic_hook(keyboard_enhanced: bool, orig_conin_mode: Option<u32>) {
    #[cfg(not(windows))]
    let _ = orig_conin_mode;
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
        let _ = write_vt_mouse_disable(&mut stdout);
        #[cfg(not(windows))]
        let _ = execute!(
            stdout,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        #[cfg(windows)]
        let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        #[cfg(windows)]
        win_console::restore_console_mode(orig_conin_mode);
        prev(info);
    }));
}

const EVENT_READER_POLL: Duration = Duration::from_millis(25);
const MAX_COALESCED_EVENTS: usize = 32;

enum ReaderMsg {
    Event(CrosstermEvent),
    Eof,
}

/// Lock-free terminal event reader backed by a dedicated OS thread and Tokio unbounded channel.
///
/// Avoids `crossterm::event::EventStream` polling stalls and Windows `INTERNAL_EVENT_READER`
/// contention while allowing clean pause/resume around external `$EDITOR` and Windows VT probes.
struct TerminalEventReader {
    rx: mpsc::UnboundedReceiver<ReaderMsg>,
    tx: mpsc::UnboundedSender<ReaderMsg>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TerminalEventReader {
    fn start() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut reader = Self {
            rx,
            tx,
            stop,
            handle: None,
        };
        reader.resume();
        reader
    }

    #[cfg(test)]
    fn from_channel(
        tx: mpsc::UnboundedSender<ReaderMsg>,
        rx: mpsc::UnboundedReceiver<ReaderMsg>,
    ) -> Self {
        Self {
            rx,
            tx,
            stop: Arc::new(AtomicBool::new(true)),
            handle: None,
        }
    }

    fn resume(&mut self) {
        if self.handle.is_some() {
            return;
        }
        self.stop.store(false, Ordering::Release);
        let stop = self.stop.clone();
        let tx = self.tx.clone();
        self.handle = std::thread::Builder::new()
            .name("tui-event-reader".to_string())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match crossterm::event::poll(EVENT_READER_POLL) {
                        Ok(true) => match crossterm::event::read() {
                            Ok(ev) => {
                                if tx.send(ReaderMsg::Event(ev)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                let _ = tx.send(ReaderMsg::Eof);
                                break;
                            }
                        },
                        Ok(false) => continue,
                        Err(_) => {
                            let _ = tx.send(ReaderMsg::Eof);
                            break;
                        }
                    }
                }
            })
            .ok();
    }

    fn pause(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    async fn recv(&mut self) -> Option<CrosstermEvent> {
        match self.rx.recv().await {
            Some(ReaderMsg::Event(ev)) => Some(ev),
            Some(ReaderMsg::Eof) | None => None,
        }
    }

    fn try_recv(&mut self) -> std::result::Result<CrosstermEvent, mpsc::error::TryRecvError> {
        match self.rx.try_recv() {
            Ok(ReaderMsg::Event(ev)) => Ok(ev),
            Ok(ReaderMsg::Eof) => Err(mpsc::error::TryRecvError::Disconnected),
            Err(err) => Err(err),
        }
    }
}

impl Drop for TerminalEventReader {
    fn drop(&mut self) {
        self.pause();
    }
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut AppState,
    ui: &mut UiState,
    guard: &mut TerminalGuard,
) -> Result<()> {
    let size = terminal.size()?;
    ui.term_width = size.width;
    ui.term_height = size.height;

    // Ensure HD modal image is rendered before draw (and auto-route HTML attachments to HtmlPreview)
    app.prepare_active_overlay(ui, size.width, size.height);

    let _ = queue!(terminal.backend_mut(), BeginSynchronizedUpdate);

    let draw_res: Result<()> = (|| {
        terminal.draw(|f| {
            let _ = ui::draw(f, app, ui);
        })?;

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
                        if sx == 0 && sy == 0 && rendered.cols <= eff_vw && rendered.rows <= eff_vh
                        {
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
            terminal.clear()?;
            terminal.draw(|f| {
                let _ = ui::draw(f, app, ui);
            })?;
            ui.pending_pixel_graphics.clear();
        }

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
        Ok(())
    })();

    let _ = execute!(terminal.backend_mut(), EndSynchronizedUpdate);
    draw_res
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
            let text_input = ui.is_text_input_active();
            let effective_focus = if ui.overlay.is_some() {
                ui::app::Focus::Overlay
            } else {
                ui.focus
            };
            if let Some(act) =
                event::key_to_action(key, effective_focus, ui.canvas_mode, &ui.keymap, text_input)
            {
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
    #[cfg(windows)]
    let orig_conin_mode = guard.orig_conin_mode;
    #[cfg(not(windows))]
    let orig_conin_mode = None;
    install_panic_hook(guard.keyboard_enhanced, orig_conin_mode);

    let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
    app.graphics_caps = graphics_caps;
    app.last_index_stats = initial_stats;
    let mut ui = UiState::from_config_with_theme(&cfg, theme_override);
    if let Ok(sz) = terminal.size() {
        ui.term_width = sz.width;
        ui.term_height = sz.height;
    }
    app.reload_from_storage(&mut ui);
    if cfg.load_failed {
        ui.toasts
            .warning("config.toml could not be parsed: using defaults, settings will not be saved");
    }

    let mut reader = TerminalEventReader::start();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut physics_tick = tokio::time::interval(Duration::from_millis(33));
    physics_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut redraw = true;
    loop {
        if let Some(enabled) = ui.pending_mouse_capture_sync.take() {
            guard.set_mouse_capture(enabled);
            redraw = true;
        }
        if let Some(osc52_seq) = ui.pending_osc52.take() {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(osc52_seq.as_bytes());
            let _ = stdout.flush();
        }

        if redraw {
            draw_frame(&mut terminal, &mut app, &mut ui, &mut guard)?;
        }

        if ui.should_quit {
            break;
        }

        // Handle pending native localhost HTML serving & browser launch (`o` inside HtmlPreview)
        if let Some((title, html)) = app.pending_html_serve.take() {
            let _ = app.serve_html_and_open(&title, &html, &mut ui, true).await;
            redraw = true;
            continue;
        }

        // Handle external `$EDITOR` launch cleanly (pause reader -> restore terminal -> edit -> re-enter -> resume reader)
        if let Some(edit_path) = app.pending_external_editor.take() {
            reader.pause();
            guard.restore();
            let edit_res = launch_external_editor(&edit_path);
            terminal = guard.resume_after_editor()?;
            reader.resume();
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
            redraw = true;
            continue;
        }

        let graph_animating =
            ui.canvas_mode == ui::app::CanvasMode::Graph && ui.graph_sim.is_active();

        let mut resized_to: Option<(u16, u16)> = None;
        let mut reader_eof = false;
        redraw = tokio::select! {
            _ = physics_tick.tick(), if graph_animating => {
                app.dispatch(ui::action::Action::GraphTick, &mut ui);
                true
            }
            _ = tick.tick() => {
                let toast_expired = ui.toasts.prune();
                app.tick_inline_autosave(&mut ui) || toast_expired
            }
            Some(core_ev) = events_rx.recv() => {
                app.handle_core_event(core_ev, &mut ui);
                true
            }
            maybe_ev = reader.recv() => {
                let mut any_changed = false;
                match maybe_ev {
                    Some(ev) => {
                        let mut pending_move: Option<CrosstermEvent> = None;
                        let mut break_coalesce = false;
                        if matches!(
                            ev,
                            CrosstermEvent::Mouse(m) if m.kind == MouseEventKind::Moved
                        ) {
                            pending_move = Some(ev);
                        } else {
                            let (brk, changed) =
                                handle_crossterm_event(ev, &mut app, &mut ui, &mut resized_to);
                            break_coalesce = brk;
                            any_changed |= changed;
                        }
                        let mut drained = 0usize;
                        while !break_coalesce
                            && drained < MAX_COALESCED_EVENTS
                            && !ui.should_quit
                            && app.pending_external_editor.is_none()
                            && app.pending_html_serve.is_none()
                        {
                            match reader.try_recv() {
                                Ok(next_ev) => {
                                    drained += 1;
                                    if matches!(
                                        next_ev,
                                        CrosstermEvent::Mouse(m) if m.kind == MouseEventKind::Moved
                                    ) {
                                        pending_move = Some(next_ev);
                                        continue;
                                    }
                                    if let Some(mv) = pending_move.take() {
                                        let (_, mv_changed) = handle_crossterm_event(
                                            mv,
                                            &mut app,
                                            &mut ui,
                                            &mut resized_to,
                                        );
                                        any_changed |= mv_changed;
                                    }
                                    let (brk, changed) = handle_crossterm_event(
                                        next_ev,
                                        &mut app,
                                        &mut ui,
                                        &mut resized_to,
                                    );
                                    break_coalesce = brk;
                                    any_changed |= changed;
                                }
                                Err(mpsc::error::TryRecvError::Empty) => break,
                                Err(mpsc::error::TryRecvError::Disconnected) => {
                                    reader_eof = true;
                                    break;
                                }
                            }
                        }
                        if let Some(mv) = pending_move.take() {
                            let (_, mv_changed) =
                                handle_crossterm_event(mv, &mut app, &mut ui, &mut resized_to);
                            any_changed |= mv_changed;
                        }
                    }
                    None => reader_eof = true,
                }
                any_changed
            }
        };

        if reader_eof {
            break;
        }

        if let Some((w, h)) = resized_to {
            #[cfg(windows)]
            {
                reader.pause();
                img_preview::refresh_cell_pixel_size(&mut app.graphics_caps);
                if ui.hover.capture_enabled {
                    win_console::enforce_windows_mouse_capture();
                    let mut stdout = io::stdout();
                    let _ = write_vt_mouse_enable(&mut stdout);
                } else {
                    win_console::enable_windows_quick_edit();
                }
                reader.resume();
            }
            #[cfg(not(windows))]
            {
                img_preview::refresh_cell_pixel_size(&mut app.graphics_caps);
            }
            handle_terminal_resize(&mut app, &mut ui, w, h);
        }
    }

    reader.pause();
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
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|command| !command.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        });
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

    #[cfg(windows)]
    #[test]
    fn test_windows_mouse_capture_mode_bits() {
        // 0x0098 = ENABLE_WINDOW_INPUT (0x0008) | ENABLE_MOUSE_INPUT (0x0010) | ENABLE_EXTENDED_FLAGS (0x0080)
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE, 0x0098);
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE & 0x0040, 0); // QuickEdit cleared
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE & 0x0200, 0); // VTInput cleared

        // 0x00C8 = ENABLE_WINDOW_INPUT (0x0008) | ENABLE_QUICK_EDIT_MODE (0x0040) | ENABLE_EXTENDED_FLAGS (0x0080)
        assert_eq!(win_console::TUI_MOUSE_DISABLED_MODE, 0x00C8);
        assert_eq!(win_console::TUI_MOUSE_DISABLED_MODE & 0x0010, 0); // Mouse input cleared
        assert_ne!(win_console::TUI_MOUSE_DISABLED_MODE & 0x0040, 0); // QuickEdit restored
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
    async fn terminal_event_reader_try_recv_is_non_blocking_and_wakes_immediately() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use std::time::Instant;

        let (tx, rx) = mpsc::unbounded_channel();
        let mut reader = TerminalEventReader::from_channel(tx.clone(), rx);

        // Empty queue returns immediately without blocking.
        let t0 = Instant::now();
        assert!(matches!(
            reader.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(t0.elapsed() < Duration::from_millis(5));

        // Async recv wakes immediately on single keystroke without waiting for any tick.
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = tx_bg.send(ReaderMsg::Event(CrosstermEvent::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            ))));
        });
        let t1 = Instant::now();
        let ev = tokio::time::timeout(Duration::from_millis(100), reader.recv())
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
            reader.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let _ = tx.send(ReaderMsg::Event(CrosstermEvent::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        ))));
        let ev2 = tokio::time::timeout(Duration::from_millis(50), reader.recv())
            .await
            .expect("second recv must wake immediately after try_recv");
        assert!(matches!(
            ev2,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('b'),
                ..
            }))
        ));

        // Explicit EOF reports clean termination even while sender handle exists.
        let _ = tx.send(ReaderMsg::Eof);
        assert!(reader.recv().await.is_none());
    }
}
