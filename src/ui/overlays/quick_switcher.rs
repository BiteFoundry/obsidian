//! Obsidian Quick Switcher & Command Palette (`/` / `Ctrl+O` / `Ctrl+K` / `Ctrl+P`).
//!
//! Fuzzy searches note metadata and full-text indexes, plus commands (`>` prefix or inline).

use std::{cell::RefCell, rc::Rc};

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::ui::{
    action::{Action, ObsidianActionId, OBSIDIAN_ACTIONS},
    app::{AppState, UiState},
    chrome::selection_offset,
    hitmap::{HitMap, HitTarget},
    overlays::{centered_rect, OverlayOutcome},
    render::truncate_chrome,
};

#[derive(Debug, Clone)]
pub enum SwitcherItem {
    Note {
        rel_path: String,
        title: String,
        folder: String,
        tags: Vec<String>,
        backlinks: usize,
    },
    HtmlFile {
        rel_path: String,
        title: String,
        folder: String,
    },
    Command {
        label: String,
        shortcut: String,
        action: Action,
    },
}

#[derive(Debug, Clone, Default)]
pub struct QuickSwitcherOverlay {
    pub query: String,
    pub selected: usize,
    cache: RefCell<Option<CachedItems>>,
}

/// `(query, data_gen, items)` of the last search, reused by arrows, wheel and redraws.
type CachedItems = (String, u64, Rc<[SwitcherItem]>);

impl QuickSwitcherOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self, app: &AppState) -> Rc<[SwitcherItem]> {
        if let Some((query, data_gen, items)) = self.cache.borrow().as_ref() {
            if *query == self.query && *data_gen == app.data_gen {
                return Rc::clone(items);
            }
        }
        let items: Rc<[SwitcherItem]> = self.search(app).into();
        *self.cache.borrow_mut() = Some((self.query.clone(), app.data_gen, Rc::clone(&items)));
        items
    }

    fn search(&self, app: &AppState) -> Vec<SwitcherItem> {
        let raw = self.query.trim();
        let command_only = raw.starts_with('>');
        let needle = raw.trim_start_matches('>').trim().to_ascii_lowercase();

        let mut out = Vec::new();
        if !command_only {
            let mut scored: Vec<(i32, SwitcherItem)> = app
                .notes
                .iter()
                .filter_map(|n| {
                    let score = fuzzy_score(&needle, &n.title, &n.rel_path, &n.tags, &n.aliases)?;
                    Some((
                        score,
                        SwitcherItem::Note {
                            rel_path: n.rel_path.clone(),
                            title: n.title.clone(),
                            folder: n.folder.clone(),
                            tags: n.tags.clone(),
                            backlinks: n.backlink_count,
                        },
                    ))
                })
                .collect();
            scored.sort_by_key(|a| std::cmp::Reverse(a.0));
            out.extend(scored.into_iter().take(40).map(|(_, item)| item));

            if needle.chars().count() >= 2 {
                for hit in app
                    .storage
                    .search_notes(&app.active_vault.id, raw, 20)
                    .unwrap_or_default()
                {
                    if out.iter().any(|item| {
                        matches!(item, SwitcherItem::Note { rel_path, .. } if *rel_path == hit.rel_path)
                    }) {
                        continue;
                    }
                    let backlinks = app
                        .notes
                        .iter()
                        .find(|note| note.rel_path == hit.rel_path)
                        .map_or(0, |note| note.backlink_count);
                    out.push(SwitcherItem::Note {
                        rel_path: hit.rel_path,
                        title: hit.title,
                        folder: hit.folder,
                        tags: hit.tags,
                        backlinks,
                    });
                }
            }

            for h in &app.html_files {
                if needle.is_empty()
                    || h.title.to_ascii_lowercase().contains(&needle)
                    || h.rel_path.to_ascii_lowercase().contains(&needle)
                {
                    out.push(SwitcherItem::HtmlFile {
                        rel_path: h.rel_path.clone(),
                        title: h.title.clone(),
                        folder: h.folder.clone(),
                    });
                }
            }
        }

        for desc in OBSIDIAN_ACTIONS.all() {
            if !desc.id.show_in_palette() {
                continue;
            }
            let shortcut = desc.keys.join(" ");
            let label_low = desc.label.to_ascii_lowercase();
            let key_low = shortcut.to_ascii_lowercase();
            let chord_low = desc.keys.concat().to_ascii_lowercase();
            if needle.is_empty()
                || label_low.contains(&needle)
                || key_low.contains(&needle)
                || chord_low.contains(&needle)
            {
                let label = if desc.id == ObsidianActionId::CycleTypography {
                    format!("{} ({})", desc.label, app.cfg.typography.label())
                } else {
                    desc.label.to_string()
                };
                out.push(SwitcherItem::Command {
                    label,
                    shortcut,
                    action: desc.id.to_action(),
                });
            }
        }
        out
    }

    pub fn handle(&mut self, action: &Action, app: &AppState) -> OverlayOutcome {
        let items = || self.items(app);
        match action {
            Action::CloseOverlay => OverlayOutcome::Close,
            Action::Quit | Action::QuitConfirm => OverlayOutcome::NotHandled,
            Action::MoveUp => {
                let list = items();
                if !list.is_empty() {
                    let cur = self.selected.min(list.len() - 1);
                    self.selected = (cur + list.len() - 1) % list.len();
                }
                OverlayOutcome::Handled
            }
            Action::MoveDown | Action::Tab => {
                let list = items();
                if !list.is_empty() {
                    let cur = self.selected.min(list.len() - 1);
                    self.selected = (cur + 1) % list.len();
                }
                OverlayOutcome::Handled
            }
            Action::MouseScrollUp { .. } => {
                let list = items();
                if !list.is_empty() {
                    let cur = self.selected.min(list.len() - 1);
                    self.selected = cur.saturating_sub(1);
                }
                OverlayOutcome::Handled
            }
            Action::MouseScrollDown { .. } => {
                let list = items();
                if !list.is_empty() {
                    let cur = self.selected.min(list.len() - 1);
                    self.selected = (cur + 1).min(list.len() - 1);
                }
                OverlayOutcome::Handled
            }
            Action::Backspace => {
                self.query.pop();
                self.selected = 0;
                OverlayOutcome::Handled
            }
            Action::Input(ch) => {
                self.query.push(*ch);
                self.selected = 0;
                OverlayOutcome::Handled
            }
            Action::Paste(text) => {
                for ch in text.chars() {
                    if ch != '\r' && ch != '\n' {
                        self.query.push(ch);
                    }
                }
                self.selected = 0;
                OverlayOutcome::Handled
            }
            Action::Activate | Action::OverlaySubmit => {
                let list = items();
                if list.is_empty() {
                    return OverlayOutcome::Close;
                }
                let idx = self.selected.min(list.len() - 1);
                match &list[idx] {
                    SwitcherItem::Note { rel_path, .. } => {
                        OverlayOutcome::CloseAndDispatch(Action::OpenNote(rel_path.clone()))
                    }
                    SwitcherItem::HtmlFile { rel_path, .. } => {
                        OverlayOutcome::CloseAndDispatch(Action::OpenHtmlFile(rel_path.clone()))
                    }
                    SwitcherItem::Command { action, .. } => {
                        OverlayOutcome::CloseAndDispatch(action.clone())
                    }
                }
            }
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let theme = &ui.theme;
        let ascii = ui.icons.is_ascii();
        let max_w = area.width.saturating_sub(8).clamp(40, 82);
        let max_h = area.height.saturating_sub(6).clamp(10, 20);
        let rect = centered_rect(area, max_w, max_h);
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
        hitmap.add(rect, HitTarget::OverlayBody);

        let title = if ascii {
            "Quick Switcher | Enter Open | Esc Close"
        } else {
            "Quick Switcher · Enter Open · Esc Close"
        };
        let mut fs = bitefoundry_tui_chrome::FrameStyles::from_semantic(&theme.styles);
        fs.ascii = ascii;
        let inner =
            bitefoundry_tui_chrome::draw_elevated_card(frame.buffer_mut(), rect, title, None, &fs);
        if inner.width < 4 || inner.height < 3 {
            return;
        }

        // Input bar
        let input_rect = Rect::new(inner.x, inner.y, inner.width, 1);
        let cursor = if ascii { "|" } else { "▏" };
        let prompt_line = Line::from(vec![
            Span::styled(
                format!(" {} ", ui.icons.search),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            if self.query.is_empty() {
                Span::styled(
                    "Find notes (title or body) or >command...",
                    theme.muted_style(),
                )
            } else {
                Span::styled(
                    format!("{}{cursor}", self.query),
                    Style::default().fg(theme.fg_primary),
                )
            },
        ]);
        frame.render_widget(
            Paragraph::new(prompt_line).style(Style::default().bg(theme.bg_composer)),
            input_rect,
        );

        // Divider
        let div_rect = Rect::new(inner.x, inner.y + 1, inner.width, 1);
        let divider = if ascii { "-" } else { "─" };
        frame.render_widget(
            Paragraph::new(divider.repeat(inner.width as usize))
                .style(Style::default().fg(theme.divider)),
            div_rect,
        );

        let list = self.items(app);
        let list_h = inner.height.saturating_sub(2) as usize;
        if list.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "  No matching notes or commands.",
                    theme.muted_style(),
                )),
                Rect::new(inner.x, inner.y + 2, inner.width, 1),
            );
            return;
        }

        let sel = self.selected.min(list.len() - 1);
        let offset = selection_offset(sel, list_h, list.len());

        for (i, item) in list.iter().skip(offset).take(list_h).enumerate() {
            let idx = offset + i;
            let row_y = inner.y + 2 + i as u16;
            let row_rect = Rect::new(inner.x, row_y, inner.width, 1);
            let is_sel = idx == sel;
            let row_style = if is_sel {
                theme.selection()
            } else {
                Style::default().bg(theme.elevated_surface_bg())
            };

            let sel_marker = if is_sel {
                format!(" {} ", ui.icons.chevron_right)
            } else {
                "   ".to_string()
            };
            let line = match item {
                SwitcherItem::Note {
                    title,
                    folder,
                    tags,
                    backlinks,
                    ..
                } => {
                    let mut spans = vec![
                        Span::styled(
                            sel_marker,
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            if ascii { "* " } else { "▪ " },
                            Style::default().fg(theme.accent_soft),
                        ),
                        Span::styled(
                            truncate_chrome(title, 34, ascii),
                            Style::default()
                                .fg(theme.fg_primary)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ];
                    if !folder.is_empty() {
                        spans.push(Span::styled(
                            format!("  {}", truncate_chrome(folder, 18, ascii)),
                            theme.muted_style(),
                        ));
                    }
                    if let Some(first_tag) = tags.first() {
                        spans.push(Span::styled(
                            format!("  #{first_tag}"),
                            theme.tag_pill_style(),
                        ));
                    }
                    if *backlinks > 0 {
                        let arrow = if ascii { "<-" } else { "←" };
                        spans.push(Span::styled(
                            format!("  {arrow}{backlinks}"),
                            theme.muted_style(),
                        ));
                    }
                    Line::from(spans)
                }
                SwitcherItem::HtmlFile { title, folder, .. } => {
                    let mut spans = vec![
                        Span::styled(
                            sel_marker,
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            if ascii { "# " } else { "◈ " },
                            Style::default().fg(theme.info),
                        ),
                        Span::styled(
                            truncate_chrome(title, 34, ascii),
                            Style::default()
                                .fg(theme.fg_primary)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled("  [HTML]", Style::default().fg(theme.info)),
                    ];
                    if !folder.is_empty() {
                        spans.push(Span::styled(
                            format!("  {}", truncate_chrome(folder, 18, ascii)),
                            theme.muted_style(),
                        ));
                    }
                    Line::from(spans)
                }
                SwitcherItem::Command {
                    label, shortcut, ..
                } => Line::from(vec![
                    Span::styled(
                        sel_marker,
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        if ascii { "! " } else { "⚡ " },
                        Style::default().fg(theme.warning),
                    ),
                    Span::styled(
                        truncate_chrome(label, (inner.width as usize).saturating_sub(18), ascii),
                        Style::default().fg(theme.fg_primary),
                    ),
                    Span::styled(format!("  [{shortcut}]"), theme.muted_style()),
                ]),
            };

            frame.render_widget(Paragraph::new(line).style(row_style), row_rect);
            hitmap.add(row_rect, HitTarget::OverlayItem { index: idx });
        }
    }
}

fn fuzzy_score(
    needle: &str,
    title: &str,
    rel_path: &str,
    tags: &[String],
    aliases: &[String],
) -> Option<i32> {
    if needle.is_empty() {
        return Some(10);
    }
    let tl = title.to_ascii_lowercase();
    let pl = rel_path.to_ascii_lowercase();
    if tl == needle {
        return Some(1000);
    }
    if tl.starts_with(needle) {
        return Some(800);
    }
    if tl.contains(needle) {
        return Some(600);
    }
    if aliases
        .iter()
        .any(|a| a.to_ascii_lowercase().contains(needle))
    {
        return Some(500);
    }
    if tags.iter().any(|t| {
        let t_low = t.to_ascii_lowercase();
        let n_clean = needle.trim_start_matches('#');
        t_low.contains(n_clean)
    }) {
        return Some(450);
    }
    if pl.contains(needle) {
        return Some(350);
    }
    // Subsequence match on title
    let mut chars = needle.chars();
    let mut cur = chars.next()?;
    for c in tl.chars() {
        if c == cur {
            if let Some(next) = chars.next() {
                cur = next;
            } else {
                return Some(200);
            }
        }
    }
    None
}
