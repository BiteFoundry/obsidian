//! Interactive HTML Preview Overlay (`H` or clicking `[H: HTML]` / vault `.html` files),
//! backed by [`bitefoundry_tui_preview::HtmlPreviewState`] and [`bitefoundry_html::HtmlViewSession`].

use std::{
    fs,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
};

use bitefoundry_html::{looks_like_html_bytes, looks_like_svg_bytes, HtmlTheme};
use bitefoundry_tui_preview::{
    draw_html_preview_modal, html_theme_from_semantic, mask_pixel_cells, HtmlPreviewOutcome,
    HtmlPreviewState, HtmlRenderContext, PixelLayerPlacement,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::{
    img_preview::TerminalGraphicsCaps,
    models::{NoteBlock, NoteDetail},
    ui::{
        action::Action,
        app::{PendingPixelGraphic, UiState},
        hitmap::{ButtonId, HitMap, HitTarget},
        overlays::OverlayOutcome,
        theme::Theme,
    },
    vault::{
        fs::{is_html_file_path, resolve_attachment_path},
        parser::spans_to_plain,
    },
};

/// An HTML snippet or linked `.html`/`.htm`/`.xhtml` document discovered in a Markdown note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlCandidate {
    pub title: String,
    pub source_label: String,
    pub html: String,
    pub block_idx: Option<usize>,
    pub file_path: Option<PathBuf>,
}

/// Tracks where an open `HtmlPreviewOverlay` loaded its HTML from so live disk updates can refresh it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HtmlPreviewSource {
    #[default]
    Inline,
    File(PathBuf),
    NoteBlock {
        note_rel_path: String,
        block_idx: usize,
    },
}

/// Returns `true` if a fenced code block language tag denotes HTML.
pub fn is_html_code_language(lang: &str) -> bool {
    let token = lang
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(token.as_str(), "html" | "htm" | "xhtml" | "html5")
}

/// Returns `true` when raw text from a Markdown block looks like an embedded HTML snippet.
pub fn looks_like_embedded_html(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if looks_like_html_bytes(trimmed.as_bytes()) || looks_like_svg_bytes(trimmed.as_bytes()) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const EXTRA_PREFIXES: &[&str] = &[
        "<details",
        "<summary",
        "<input",
        "<select",
        "<textarea",
        "<label",
        "<a ",
        "<img ",
        "<svg",
        "<canvas",
    ];
    EXTRA_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix) && trimmed.contains('>'))
}

/// Reconstructs verbatim raw text for a block in `detail.raw_markdown` when available,
/// falling back to the parsed inline spans.
pub fn extract_raw_block_text(detail: &NoteDetail, block_idx: usize) -> Option<String> {
    let lines: Vec<&str> = detail.raw_markdown.lines().collect();
    raw_block_text(detail, &lines, block_idx)
}

/// [`extract_raw_block_text`] over `detail.raw_markdown` already split into `lines`.
fn raw_block_text(detail: &NoteDetail, lines: &[&str], block_idx: usize) -> Option<String> {
    let block = detail.parsed.blocks.get(block_idx)?;
    let start_line = block.line_no();
    if !detail.raw_markdown.is_empty() && start_line >= 1 {
        let start_idx = start_line - 1;
        if start_idx < lines.len() {
            let end_idx = detail
                .parsed
                .blocks
                .get(block_idx + 1)
                .map(|next| next.line_no().saturating_sub(1).min(lines.len()))
                .unwrap_or(lines.len());
            if end_idx > start_idx {
                let mut slice = &lines[start_idx..end_idx];
                while slice.last().is_some_and(|l| l.trim().is_empty()) {
                    slice = &slice[..slice.len() - 1];
                }
                let joined = slice.join("\n");
                if !joined.trim().is_empty() {
                    return Some(joined);
                }
            }
        }
    }

    match block {
        NoteBlock::HtmlEmbed { raw_html, .. } => Some(raw_html.clone()),
        NoteBlock::CodeBlock { code, .. } => Some(code.clone()),
        NoteBlock::Paragraph { spans, .. } => Some(spans_to_plain(spans)),
        _ => None,
    }
}

/// Returns `true` if the specific block at `block_idx` is an HTML code block or embedded raw HTML.
/// `lines` is `detail.raw_markdown` split into lines.
pub fn block_is_html(detail: &NoteDetail, lines: &[&str], block_idx: usize) -> bool {
    let Some(block) = detail.parsed.blocks.get(block_idx) else {
        return false;
    };
    match block {
        NoteBlock::HtmlEmbed { .. } => true,
        NoteBlock::CodeBlock { language, code, .. } => {
            is_html_code_language(language) && !code.trim().is_empty()
        }
        NoteBlock::Paragraph { .. } => raw_block_text(detail, lines, block_idx)
            .is_some_and(|raw| looks_like_embedded_html(&raw)),
        NoteBlock::NoteEmbed { target, .. } => is_html_file_path(target),
        _ => false,
    }
}

/// Extracts all HTML candidates from a Markdown note.
pub fn extract_note_html_candidates(
    detail: &NoteDetail,
    vault_root: Option<&Path>,
) -> Vec<HtmlCandidate> {
    let mut out = Vec::new();
    let mut seen_files: Vec<String> = Vec::new();

    for (b_idx, block) in detail.parsed.blocks.iter().enumerate() {
        match block {
            NoteBlock::HtmlEmbed {
                raw_html, line_no, ..
            } if !raw_html.trim().is_empty() => {
                out.push(HtmlCandidate {
                    title: format!("{} (Embedded HTML)", detail.summary.title),
                    source_label: format!("inline HTML · line {line_no}"),
                    html: raw_html.clone(),
                    block_idx: Some(b_idx),
                    file_path: None,
                });
            }
            NoteBlock::CodeBlock {
                language,
                code,
                line_no,
            } if is_html_code_language(language) && !code.trim().is_empty() => {
                out.push(HtmlCandidate {
                    title: format!("{} (HTML)", detail.summary.title),
                    source_label: format!("```{} · line {}", language.trim(), line_no),
                    html: code.clone(),
                    block_idx: Some(b_idx),
                    file_path: None,
                });
            }
            NoteBlock::Paragraph { line_no, .. } => {
                if let Some(raw) = extract_raw_block_text(detail, b_idx) {
                    if looks_like_embedded_html(&raw) {
                        out.push(HtmlCandidate {
                            title: format!("{} (Embedded HTML)", detail.summary.title),
                            source_label: format!("inline HTML · line {line_no}"),
                            html: raw,
                            block_idx: Some(b_idx),
                            file_path: None,
                        });
                    }
                }
            }
            NoteBlock::NoteEmbed { target, .. } if is_html_file_path(target) => {
                if let Some(root) = vault_root {
                    if let Some(abs) =
                        resolve_attachment_path(root, &detail.summary.rel_path, target)
                    {
                        if let Ok(html) = fs::read_to_string(&abs) {
                            let key = abs.to_string_lossy().to_ascii_lowercase();
                            if !seen_files.contains(&key) {
                                seen_files.push(key);
                                out.push(HtmlCandidate {
                                    title: target.clone(),
                                    source_label: abs.display().to_string(),
                                    html,
                                    block_idx: Some(b_idx),
                                    file_path: Some(abs),
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(root) = vault_root {
        for ml in &detail.parsed.md_links {
            if is_html_file_path(&ml.url) {
                if let Some(abs) = resolve_attachment_path(root, &detail.summary.rel_path, &ml.url)
                {
                    let key = abs.to_string_lossy().to_ascii_lowercase();
                    if !seen_files.contains(&key) {
                        if let Ok(html) = fs::read_to_string(&abs) {
                            seen_files.push(key);
                            out.push(HtmlCandidate {
                                title: if ml.label.trim().is_empty() {
                                    ml.url.clone()
                                } else {
                                    ml.label.clone()
                                },
                                source_label: abs.display().to_string(),
                                html,
                                block_idx: None,
                                file_path: Some(abs),
                            });
                        }
                    }
                }
            }
        }
    }

    out
}

/// Fast check for whether the active note contains any HTML code block, raw HTML, or `.html` link.
pub fn note_has_html(detail: &NoteDetail) -> bool {
    let lines: Vec<&str> = detail.raw_markdown.lines().collect();
    if (0..detail.parsed.blocks.len()).any(|idx| block_is_html(detail, &lines, idx)) {
        return true;
    }
    detail
        .parsed
        .md_links
        .iter()
        .any(|ml| is_html_file_path(&ml.url))
}

/// Maps Obsidian's active `Theme` palette to `bitefoundry_html::HtmlTheme`.
pub fn html_theme_from_ui(theme: &Theme) -> HtmlTheme {
    html_theme_from_semantic(&theme.styles)
}

/// Interactive modal HTML preview overlay backed by [`bitefoundry_tui_preview::HtmlPreviewState`].
#[derive(Debug)]
pub struct HtmlPreviewOverlay {
    pub state: Box<HtmlPreviewState>,
    pub title: String,
    pub source_label: String,
    pub source: HtmlPreviewSource,
    pub last_modal_rect: Rect,
    pub last_content_rect: Rect,
    pub last_total_lines: usize,
    pub last_visible_lines: usize,
}

impl Deref for HtmlPreviewOverlay {
    type Target = HtmlPreviewState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for HtmlPreviewOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl HtmlPreviewOverlay {
    pub fn new(title: impl Into<String>, source_label: impl Into<String>, html: String) -> Self {
        let title_str = title.into();
        let opt_title = (!title_str.trim().is_empty()).then(|| title_str.clone());
        let state = HtmlPreviewState::new(opt_title, html);
        let resolved_title = state.title().to_string();
        Self {
            state: Box::new(state),
            title: resolved_title,
            source_label: source_label.into(),
            source: HtmlPreviewSource::Inline,
            last_modal_rect: Rect::default(),
            last_content_rect: Rect::default(),
            last_total_lines: 0,
            last_visible_lines: 0,
        }
    }

    pub fn with_source(mut self, source: HtmlPreviewSource) -> Self {
        self.source = source;
        self
    }

    /// Rebuilds the preview session when backing HTML changed on disk, preserving view mode and scroll.
    pub fn reload_html_if_changed(&mut self, html: String) -> bool {
        if self.state.raw_html() == html {
            return false;
        }
        let was_raw = self.state.session.raw_mode;
        let prev_scroll = self.state.session.scroll_y;
        let opt_title = (!self.title.trim().is_empty()).then(|| self.title.clone());
        let mut next = HtmlPreviewState::new(opt_title, html);
        let resolved = next.title().to_string();
        if !resolved.trim().is_empty() {
            self.title = resolved;
        }
        next.session.raw_mode = was_raw;
        next.session.scroll_y = prev_scroll;
        next.session.last_status = Some("Reloaded updated HTML".to_string());
        *self.state = next;
        true
    }

    pub fn modal_rect(area: Rect) -> Rect {
        HtmlPreviewState::modal_rect(area)
    }

    fn map_outcome(&self, outcome: HtmlPreviewOutcome) -> OverlayOutcome {
        match outcome {
            HtmlPreviewOutcome::Close => OverlayOutcome::Close,
            HtmlPreviewOutcome::OpenInBrowser => {
                OverlayOutcome::Dispatch(Action::ServeHtmlInBrowser {
                    title: self.title.clone(),
                    html: self.state.raw_html().to_string(),
                })
            }
            HtmlPreviewOutcome::CopyRaw => OverlayOutcome::Dispatch(Action::CopyUrlToClipboard(
                self.state.raw_html().to_string(),
            )),
            HtmlPreviewOutcome::OpenUrl(url) => OverlayOutcome::Dispatch(Action::OpenUrl(url)),
            HtmlPreviewOutcome::Toast(msg) => OverlayOutcome::Dispatch(Action::ShowInfoToast(msg)),
            HtmlPreviewOutcome::Continue
            | HtmlPreviewOutcome::ToggleMode
            | HtmlPreviewOutcome::ScrollChanged
            | HtmlPreviewOutcome::RequestReRender => OverlayOutcome::Handled,
        }
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
            Action::HtmlToggleRawMode => {
                self.state.toggle_mode();
                return OverlayOutcome::Handled;
            }
            Action::ServeHtmlInBrowser { .. } => {
                return OverlayOutcome::Dispatch(Action::ServeHtmlInBrowser {
                    title: self.title.clone(),
                    html: self.state.raw_html().to_string(),
                });
            }
            Action::MouseScrollDown { .. } => {
                let res = self.state.handle_scroll(3);
                return self.map_outcome(res);
            }
            Action::MouseScrollUp { .. } => {
                let res = self.state.handle_scroll(-3);
                return self.map_outcome(res);
            }
            Action::MouseClick { col, row } => {
                let layout = self.state.last_layout;
                if !layout.modal.is_empty()
                    && !layout
                        .modal
                        .contains(ratatui::layout::Position::new(*col, *row))
                {
                    return OverlayOutcome::Close;
                }
                let res = self.state.handle_mouse_click(*col, *row, &layout);
                return self.map_outcome(res);
            }
            Action::Paste(text) => {
                if self.state.is_editing_input() {
                    let res = self.state.handle_paste(text);
                    return self.map_outcome(res);
                }
                return OverlayOutcome::Handled;
            }
            _ => {}
        }

        if !self.state.is_editing_input() {
            match action {
                Action::OpenHtmlPreview | Action::Input('H') => return OverlayOutcome::Close,
                Action::MoveDown | Action::Input('j') => {
                    let res = self.state.handle_scroll(1);
                    return self.map_outcome(res);
                }
                Action::MoveUp | Action::Input('k') => {
                    let res = self.state.handle_scroll(-1);
                    return self.map_outcome(res);
                }
                Action::ToggleGraphView => {
                    let key = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
                    let res = self.state.handle_key(key);
                    return self.map_outcome(res);
                }
                _ => {}
            }
        }

        let key = match action {
            Action::CloseOverlay => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Action::Tab | Action::NextFocus => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            Action::PrevFocus => KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            Action::Activate | Action::OverlaySubmit => {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            }
            Action::Backspace => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            Action::PageDown => KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            Action::PageUp => KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            Action::CursorHome | Action::JumpTop => {
                KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)
            }
            Action::CursorEnd | Action::JumpBottom => {
                KeyEvent::new(KeyCode::End, KeyModifiers::NONE)
            }
            Action::Input(ch) => KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE),
            _ => return OverlayOutcome::Handled,
        };
        let res = self.state.handle_key(key);
        self.map_outcome(res)
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        caps: TerminalGraphicsCaps,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        self.state.show_link_urls = ui.show_inline_hrefs;
        let hovered = ui.hover.pos.map(|p| (p.x, p.y));
        let ctx = HtmlRenderContext::new(&ui.theme.styles)
            .with_graphics_caps(caps)
            .with_hovered_pos(hovered);
        let mut placements: Vec<PixelLayerPlacement> = Vec::new();
        let layout = draw_html_preview_modal(frame, area, &mut self.state, &ctx, &mut placements);

        self.last_modal_rect = layout.modal;
        self.last_content_rect = layout.viewport;
        self.last_total_lines = layout.total_lines;
        self.last_visible_lines = usize::from(layout.viewport.height);

        if !layout.is_empty() {
            hitmap.add(layout.modal, HitTarget::OverlayBody);
            if !layout.close_button.is_empty() {
                hitmap.add(
                    layout.close_button,
                    HitTarget::Button(ButtonId::ConfirmCancel),
                );
            }
            if !layout.browser_button.is_empty() {
                hitmap.add(
                    layout.browser_button,
                    HitTarget::Button(ButtonId::HtmlServeBrowser),
                );
            }
            if !layout.mode_button.is_empty() {
                hitmap.add(
                    layout.mode_button,
                    HitTarget::Button(ButtonId::HtmlToggleRaw),
                );
            }
        }

        for p in placements {
            mask_pixel_cells(frame.buffer_mut(), p.rect);
            ui.pending_pixel_graphics.push(PendingPixelGraphic {
                cache_key: p.cache_key,
                rect: p.rect,
                protocol: p.protocol,
                payload: p.payload,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, Terminal};

    use super::*;
    use crate::{
        config::AppConfig,
        models::{NoteDetail, NoteSummary},
        vault::parser::parse_markdown,
    };

    #[cfg(feature = "html-js")]
    fn render_overlay_text(
        overlay: &mut HtmlPreviewOverlay,
        ui: &mut UiState,
        width: u16,
        height: u16,
    ) -> (String, HitMap) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|frame| {
                ui.pending_pixel_graphics.clear();
                hitmap.clear();
                overlay.draw(
                    frame,
                    frame.area(),
                    TerminalGraphicsCaps::default(),
                    ui,
                    &mut hitmap,
                );
            })
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        (text, hitmap)
    }

    #[cfg(feature = "html-js")]
    #[test]
    fn test_html_preview_button_onclick_click_at_raw_toggle_and_serve_action() {
        let html = r#"<!DOCTYPE html>
<html>
<head><title>Interactive Counter</title></head>
<body>
  <h1>Counter Demo</h1>
  <p id="status">Count: 0</p>
  <button id="inc" onclick="window.__c=(window.__c||0)+1; document.getElementById('status').textContent='Count: '+window.__c;">Increment</button>
  <input type="text" name="note" value="hi" />
  <details><summary>Details</summary><p>Hidden Secret</p></details>
</body>
</html>"#;

        let cfg = AppConfig::default();
        let mut ui = UiState::from_config(&cfg);
        let mut overlay = HtmlPreviewOverlay::new("Counter", "demo.html", html.to_string());
        assert!(overlay.session.js_active);

        let (buf0, hitmap0) = render_overlay_text(&mut overlay, &mut ui, 100, 28);
        assert!(buf0.contains("Count: 0"));
        assert!(buf0.contains("[ Increment ]"));
        assert!(!buf0.contains("Hidden Secret"));
        assert!(hitmap0
            .region_of(HitTarget::Button(ButtonId::ConfirmCancel))
            .is_some());
        assert!(hitmap0
            .region_of(HitTarget::Button(ButtonId::HtmlToggleRaw))
            .is_some());
        assert!(hitmap0
            .region_of(HitTarget::Button(ButtonId::HtmlServeBrowser))
            .is_some());

        assert_eq!(overlay.handle(&Action::Tab), OverlayOutcome::Handled);
        assert_eq!(overlay.session.focused_control, Some(0));
        assert_eq!(overlay.handle(&Action::Activate), OverlayOutcome::Handled);
        assert!(render_overlay_text(&mut overlay, &mut ui, 100, 28)
            .0
            .contains("Count: 1"));

        let theme = html_theme_from_ui(&ui.theme);
        let width = overlay.last_content_rect.width;
        let btn_ctrl = overlay.session.render(width, &theme, false).controls[0].clone();
        let click_col = overlay.last_content_rect.x + btn_ctrl.col_start + 1;
        let click_row = overlay.last_content_rect.y + btn_ctrl.line as u16;
        assert_eq!(
            overlay.handle(&Action::MouseClick {
                col: click_col,
                row: click_row
            }),
            OverlayOutcome::Handled
        );
        assert!(render_overlay_text(&mut overlay, &mut ui, 100, 28)
            .0
            .contains("Count: 2"));

        assert_eq!(overlay.handle(&Action::Tab), OverlayOutcome::Handled);
        assert_eq!(overlay.handle(&Action::Input(' ')), OverlayOutcome::Handled);
        assert!(overlay.is_editing_input());
        overlay.handle(&Action::Input('!'));
        overlay.handle(&Action::Backspace);
        overlay.handle(&Action::Input('2'));
        assert_eq!(overlay.handle(&Action::Activate), OverlayOutcome::Handled);
        assert!(!overlay.is_editing_input());
        assert!(render_overlay_text(&mut overlay, &mut ui, 100, 28)
            .0
            .contains("hi2"));

        assert_eq!(overlay.handle(&Action::Input('m')), OverlayOutcome::Handled);
        assert!(overlay.session.raw_mode);
        assert_eq!(overlay.handle(&Action::Input('m')), OverlayOutcome::Handled);
        assert!(!overlay.session.raw_mode);

        let OverlayOutcome::Dispatch(Action::ServeHtmlInBrowser { title, html }) =
            overlay.handle(&Action::Input('o'))
        else {
            panic!("expected ServeHtmlInBrowser dispatch");
        };
        assert_eq!(title, "Counter");
        assert!(html.contains("Counter Demo"));

        assert_eq!(
            overlay.handle(&Action::MouseClick { col: 0, row: 0 }),
            OverlayOutcome::Close
        );
        assert_eq!(overlay.handle(&Action::Input('q')), OverlayOutcome::Close);
        assert_eq!(overlay.handle(&Action::CloseOverlay), OverlayOutcome::Close);
    }

    #[test]
    fn test_static_html_keeps_js_inactive_and_scrolls_with_scrollbar() {
        let mut body = String::from("<h1>Long Static Doc</h1>");
        for i in 1..=60 {
            body.push_str(&format!("<p>Paragraph line number {i} for scrolling.</p>"));
        }
        let cfg = AppConfig::default();
        let mut ui = UiState::from_config(&cfg);
        let mut overlay = HtmlPreviewOverlay::new("Static Doc", "static.html", body);
        assert!(!overlay.session.js_active);

        let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
        let mut hitmap = HitMap::new();
        let caps = TerminalGraphicsCaps::default();
        terminal
            .draw(|f| overlay.draw(f, f.area(), caps, &mut ui, &mut hitmap))
            .unwrap();
        assert!(overlay.last_total_lines > overlay.last_visible_lines);

        overlay.handle(&Action::Input('j'));
        assert_eq!(overlay.session.scroll_y, 1);
        overlay.handle(&Action::MouseScrollDown { col: 40, row: 10 });
        assert_eq!(overlay.session.scroll_y, 4);
        overlay.handle(&Action::Input('k'));
        assert_eq!(overlay.session.scroll_y, 3);
        overlay.handle(&Action::Input('G'));
        terminal
            .draw(|f| overlay.draw(f, f.area(), caps, &mut ui, &mut hitmap))
            .unwrap();
        let expected_max = (overlay.last_total_lines - overlay.last_visible_lines) as u16;
        assert_eq!(overlay.session.scroll_y, expected_max);
    }

    #[test]
    fn test_extract_note_html_code_blocks_raw_html_and_linked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let html_file = tmp.path().join("widget.html");
        fs::write(&html_file, "<h1>Vault Widget</h1><button>Go</button>").unwrap();

        let md = "# HTML Note\n\n```html\n<button onclick=\"alert('hi')\">Tap</button>\n```\n\n<details><summary>Expand</summary><p>Inside</p></details>\n\n[Widget](widget.html)\n";
        let parsed = parse_markdown("HTML Note.md", "HTML Note", md);
        let detail = NoteDetail {
            summary: NoteSummary {
                rel_path: "HTML Note.md".into(),
                title: "HTML Note".into(),
                ..Default::default()
            },
            raw_markdown: md.to_string(),
            parsed,
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
            images: Vec::new(),
        };

        assert!(note_has_html(&detail));
        let candidates = extract_note_html_candidates(&detail, Some(tmp.path()));
        assert_eq!(candidates.len(), 3);
        assert!(looks_like_embedded_html(
            "<svg width=\"10\" height=\"10\"></svg>"
        ));
    }
}
