//! Top-level 3-pane Obsidian Terminal UI root renderer.

use bitefoundry_tui_mouse::{divider_hit_rect, render_drag_drop_overlay};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, CanvasMode, Focus, UiState},
    chrome::truncate_width,
    graph_view,
    hitmap::{ButtonId, DividerId, HitMap, HitTarget},
    inspector, note_view,
    sidebar::{self, build_sidebar_entries, SidebarEntry},
    toast::ToastKind,
};

pub(super) fn modal_border(block: Block<'_>, ascii: bool) -> Block<'_> {
    if ascii {
        block.border_set(bitefoundry_tui_chrome::ASCII_BORDER_SET)
    } else {
        block
    }
}

pub(super) use modal_border as chrome_border;

pub(super) fn truncate_chrome(text: &str, width: usize, ascii: bool) -> String {
    let mut label = truncate_width(text, width);
    if ascii && text.width() > width && label.ends_with('…') {
        label.pop();
        label.push('.');
    }
    label
}

pub fn draw(frame: &mut Frame, app: &AppState, ui: &mut UiState) {
    let area = frame.area();
    ui.term_width = area.width;
    ui.term_height = area.height;
    ui.pending_pixel_graphics.clear();
    ui.cursor_pos = None;
    ui.masthead = Default::default();

    frame.render_widget(
        Block::default().style(Style::default().bg(ui.theme.bg_canvas).fg(ui.theme.fg)),
        area,
    );

    if area.width < 20 || area.height < 6 {
        return;
    }
    // Refill last frame's hitmap so its allocation is reused.
    let mut hitmap = std::mem::take(&mut ui.last_hitmap);
    hitmap.clear();

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .split(area);

    draw_top_bar(frame, vertical[0], app, ui, &mut hitmap);
    draw_workspace(frame, vertical[1], app, ui, &mut hitmap);
    draw_status_bar(frame, vertical[2], app, ui, &mut hitmap);

    let (dnd_accent, dnd_ghost, dnd_invalid) = if ui.theme.no_color {
        (
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            Style::default().add_modifier(Modifier::REVERSED),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::DIM),
        )
    } else {
        (
            Style::default()
                .fg(ui.theme.bg_canvas)
                .bg(ui.theme.accent)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(ui.theme.fg_primary)
                .bg(ui.theme.bg_selected)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(ui.theme.bg_canvas)
                .bg(ui.theme.error)
                .add_modifier(Modifier::BOLD),
        )
    };
    render_drag_drop_overlay(
        frame.buffer_mut(),
        &ui.item_drag,
        dnd_accent,
        dnd_ghost,
        dnd_invalid,
    );

    if ui.overlay.is_none() {
        if let Some(leader) = ui.leader {
            let scope = crate::ui::action::ObsidianActionScope::from_ui(ui.focus, ui.canvas_mode);
            let title = crate::ui::action::leader_title(leader.leader);
            let popup_area = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(1));
            let _ = bitefoundry_tui_chrome::render_which_key_for_leader(
                frame.buffer_mut(),
                popup_area,
                &crate::ui::action::OBSIDIAN_ACTIONS,
                leader.leader,
                scope,
                title,
                &ui.theme.styles,
            );
        }
    }

    if let Some(mut overlay) = ui.overlay.take() {
        ui.cursor_pos = None;
        hitmap.clear();
        hitmap.add(area, HitTarget::OverlayBackdrop);
        if !matches!(overlay, crate::ui::overlays::Overlay::ContextMenu(_)) && !ui.icons.is_ascii()
        {
            bitefoundry_tui_chrome::apply_backdrop_scrim(
                frame.buffer_mut(),
                area,
                ui.theme.styles.tokens(),
            );
        }
        overlay.draw(frame, area, app, ui, &mut hitmap);
        ui.overlay = Some(overlay);
    }

    // Snapshot rows scrolled through by an active/committed selection and keep it highlighted.
    // A bare press is skipped: opening the inline editor may re-scroll the pane under it.
    if ui.drag_selection.is_active_or_selected() {
        let sel_scroll = ui.selection_scroll();
        ui.drag_selection
            .record_and_highlight(frame.buffer_mut(), sel_scroll, Style::default());
    }

    ui.last_hitmap = hitmap;
}

fn draw_top_bar(frame: &mut Frame, area: Rect, app: &AppState, ui: &UiState, hitmap: &mut HitMap) {
    let theme = &ui.theme;
    let ascii = ui.icons.is_ascii();
    let tonal = theme.supports_tonal_surfaces() && !ascii;
    let bar_bg = theme.bar_surface_bg();
    let pill_bg = theme.pill_surface_bg();
    frame.render_widget(Block::default().style(Style::default().bg(bar_bg)), area);

    // Sidebar toggle pill on far left
    let sidebar_pill = match (ascii, tonal) {
        (true, _) => "[S]",
        (false, true) => " ◧ ",
        (false, false) => "[◧]",
    };
    let sidebar_w = sidebar_pill.width() as u16;
    let sidebar_style = if ui.show_sidebar && ui.zoomed_pane.is_none() {
        Style::default()
            .fg(theme.accent)
            .bg(if tonal { pill_bg } else { bar_bg })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_muted).bg(bar_bg)
    };
    hitmap.add_line(
        area.x,
        area.y,
        sidebar_w,
        HitTarget::Button(ButtonId::ToggleSidebar),
    );

    let vault_label = format!(
        " {} {} {} ",
        ui.icons.bullet,
        app.active_vault.display_name(),
        ui.icons.chevron_down
    );
    let vault_w = vault_label.width() as u16;
    hitmap.add_line(
        area.x + sidebar_w,
        area.y,
        vault_w,
        HitTarget::Button(ButtonId::VaultSwitcher),
    );

    let zoom_badge = ui.zoomed_pane.map(|_| format!(" {} ZOOM ", ui.icons.zoom));
    let zoom_w = zoom_badge.as_deref().map_or(0, |b| b.width() as u16);
    if zoom_w > 0 {
        hitmap.add_line(
            area.x + sidebar_w + vault_w,
            area.y,
            zoom_w,
            HitTarget::Button(ButtonId::ToggleZoom),
        );
    }

    let (folder, title) = match &app.active_note {
        Some(d) => (d.summary.folder.as_str(), d.summary.title.as_str()),
        None => ("", "No Note Selected"),
    };

    // Right-aligned action pills
    let pills: [(&str, bool, ButtonId); 5] = [
        (
            "Graph g r",
            ui.canvas_mode == CanvasMode::Graph,
            ButtonId::ToggleGraph,
        ),
        ("Daily D", false, ButtonId::OpenDaily),
        ("Backlinks B", ui.show_inspector, ButtonId::ToggleInspector),
        ("Cfg ,", false, ButtonId::Settings),
        ("? Help", false, ButtonId::Help),
    ];

    let right_width: u16 = pills
        .iter()
        .map(|(txt, _, _)| (txt.width() + 3) as u16)
        .sum::<u16>()
        + 1;

    let show_right = area.width > right_width + 12;
    let left_width = if show_right {
        area.width.saturating_sub(right_width)
    } else {
        area.width
    };
    let left_prefix_w = (sidebar_w + vault_w + zoom_w) as usize;
    let left_avail = left_width.saturating_sub(2) as usize;
    let mut left_spans = vec![
        Span::styled(sidebar_pill, sidebar_style),
        Span::styled(
            vault_label,
            Style::default()
                .fg(theme.accent)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(badge) = zoom_badge {
        left_spans.push(Span::styled(
            badge,
            theme.brand_pill_style(true).add_modifier(Modifier::BOLD),
        ));
    }

    if left_avail > left_prefix_w + 6 {
        let crumb_budget = left_avail.saturating_sub(left_prefix_w + 3);
        left_spans.push(Span::styled(" / ", theme.subtle_style().bg(bar_bg)));
        if !folder.is_empty() && crumb_budget > 20 {
            left_spans.push(Span::styled(
                truncate_chrome(folder, crumb_budget / 2, ascii),
                theme.muted_style().bg(bar_bg),
            ));
            left_spans.push(Span::styled(" / ", theme.subtle_style().bg(bar_bg)));
        }
        left_spans.push(Span::styled(
            truncate_chrome(title, crumb_budget.saturating_sub(6), ascii),
            Style::default()
                .fg(theme.fg_primary)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(bar_bg)),
        Rect::new(area.x, area.y, left_width, 1),
    );

    // Draw right pills
    if show_right {
        let mut rx = area.x + left_width;
        for (label, active, btn) in pills {
            let text = if tonal {
                format!(" {label} ")
            } else {
                format!("[{label}]")
            };
            let w = text.width() as u16;
            let style = if active {
                theme.brand_pill_style(true).add_modifier(Modifier::BOLD)
            } else if tonal {
                Style::default().fg(theme.fg_secondary).bg(pill_bg)
            } else {
                Style::default().fg(theme.accent_soft).bg(bar_bg)
            };
            frame.render_widget(
                Paragraph::new(Span::styled(text, style)),
                Rect::new(rx, area.y, w, 1),
            );
            hitmap.add_line(rx, area.y, w, HitTarget::Button(btn));
            rx += w + 1;
        }
    }
}

fn draw_workspace(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    hitmap: &mut HitMap,
) {
    let zoomed = ui.zoomed_pane.is_some();
    let show_left = !zoomed && ui.show_sidebar && area.width >= 60;
    let show_right = !zoomed && ui.show_inspector && area.width >= 88;

    let default_left_w: u16 = if show_left {
        (area.width / 5).clamp(22, 30)
    } else {
        0
    };
    let default_right_w: u16 = if show_right {
        (area.width / 4).clamp(26, 34)
    } else {
        0
    };

    let left_w: u16 = if show_left {
        match ui.sidebar_width_override {
            Some(custom) => {
                let max_w = area
                    .width
                    .saturating_sub(if show_right {
                        default_right_w.min(20) + 24
                    } else {
                        24
                    })
                    .min(area.width / 2)
                    .max(16);
                custom.clamp(16, max_w)
            }
            None => default_left_w,
        }
    } else {
        0
    };

    let right_w: u16 = if show_right {
        match ui.inspector_width_override {
            Some(custom) => {
                let max_w = area
                    .width
                    .saturating_sub(left_w + 24)
                    .min(area.width / 2)
                    .max(20);
                custom.clamp(20, max_w)
            }
            None => default_right_w,
        }
    } else {
        0
    };

    ui.last_sidebar_width = left_w;
    ui.last_inspector_width = right_w;

    let mut constraints = Vec::new();
    if show_left {
        constraints.push(Constraint::Length(left_w));
    }
    constraints.push(Constraint::Min(24));
    if show_right {
        constraints.push(Constraint::Length(right_w));
    }

    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(constraints)
        .split(area);

    let mut pane_idx = 0usize;
    let left_pane = if show_left {
        let p = panes[pane_idx];
        ui.last_sidebar_inner = Rect::new(p.x, p.y, p.width.saturating_sub(1), p.height);
        sidebar::draw(frame, p, app, ui, hitmap);
        pane_idx += 1;
        Some(p)
    } else {
        ui.last_sidebar_inner = Rect::default();
        None
    };

    let canvas_area = panes[pane_idx];
    ui.last_canvas_pane_area = canvas_area;
    pane_idx += 1;
    match ui.canvas_mode {
        CanvasMode::Note => note_view::draw(frame, canvas_area, app, ui, hitmap),
        CanvasMode::Graph => graph_view::draw(frame, canvas_area, app, ui, hitmap),
    }

    let right_pane = if show_right {
        let p = panes[pane_idx];
        ui.last_inspector_inner = Rect::new(
            p.x.saturating_add(1),
            p.y,
            p.width.saturating_sub(1),
            p.height,
        );
        let outline_visible = inspector::draw(frame, p, app, ui, hitmap);
        ui.inspector_outline_visible = outline_visible;
        // A pane too short for the Outline drops its headings from the selectable items, so a
        // selection left there by a taller terminal moves back onto a visible row.
        app.clamp_inspector_selection(ui);
        Some(p)
    } else {
        ui.last_inspector_inner = Rect::default();
        None
    };

    // Register vertical pane divider grab targets (3-cell wide hit rects) AFTER panes so
    // grabbing `│` always wins over pane edges; highlight `│` in accent only on hover or drag.
    if let Some(p) = left_pane {
        let divider_x = p.right().saturating_sub(1);
        let hit = divider_hit_rect(divider_x, area.y, area.height, 1);
        hitmap.add(hit, HitTarget::PaneDivider(DividerId::Sidebar));
        if ui.divider_drag.active_id() == Some(DividerId::Sidebar) || ui.hover.is_hovered(hit) {
            highlight_vertical_divider(frame, divider_x, area.y, area.height, ui.theme.accent);
        }
    }
    if let Some(p) = right_pane {
        let divider_x = p.x;
        let left_has_scrollbar = divider_x > area.x
            && matches!(
                hitmap.hit(area.bottom().saturating_sub(1), divider_x.saturating_sub(1)),
                Some(HitTarget::Scrollbar { .. })
            );
        let hit = if left_has_scrollbar {
            Rect::new(
                divider_x,
                area.y,
                2u16.min(area.right().saturating_sub(divider_x)),
                area.height,
            )
        } else {
            divider_hit_rect(divider_x, area.y, area.height, 1)
        };
        hitmap.add(hit, HitTarget::PaneDivider(DividerId::Inspector));
        if ui.divider_drag.active_id() == Some(DividerId::Inspector) || ui.hover.is_hovered(hit) {
            highlight_vertical_divider(frame, divider_x, area.y, area.height, ui.theme.accent);
        }
    }
}

fn highlight_vertical_divider(
    frame: &mut Frame,
    x: u16,
    y: u16,
    height: u16,
    accent: ratatui::style::Color,
) {
    let buf = frame.buffer_mut();
    let area = buf.area;
    if x < area.left() || x >= area.right() {
        return;
    }
    let y_start = y.max(area.top());
    let y_end = y.saturating_add(height).min(area.bottom());
    let style = Style::default().fg(accent).add_modifier(Modifier::BOLD);
    for row in y_start..y_end {
        if let Some(cell) = buf.cell_mut((x, row)) {
            cell.set_style(style);
        }
    }
}

fn draw_status_bar(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let theme = &ui.theme;
    let bar_bg = theme.bar_surface_bg();
    frame.render_widget(Block::default().style(Style::default().bg(bar_bg)), area);

    if let Some(toast) = ui.toasts.current() {
        let color = match toast.level {
            ToastKind::Success => theme.success,
            ToastKind::Warning => theme.warning,
            ToastKind::Error => theme.error,
            ToastKind::Info => theme.accent_soft,
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" {} ", ui.icons.active_dot),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(toast.message.clone(), Style::default().fg(color)),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(bar_bg)),
            area,
        );
        return;
    }

    if let Some(ed) = ui.inline_editor.as_ref() {
        let (ln, col) = ed.cursor_line_col();
        let right = format!(" Ln {ln}, Col {col} ");
        let right_w = right.width() as u16;
        let left_limit = if area.width > right_w + 10 {
            area.x + area.width.saturating_sub(right_w)
        } else {
            area.x + area.width
        };
        let ascii = ui.icons.is_ascii();
        let status_prefix = if ed.in_place {
            use crate::ui::inline_editor::{ExternalConflict, InlineSaveStatus};
            let badge = match &ed.save_status {
                InlineSaveStatus::Saved => {
                    if ascii {
                        " EDIT | Saved "
                    } else {
                        " ✎ Saved "
                    }
                }
                InlineSaveStatus::Editing => {
                    if ascii {
                        " EDIT | Saving... "
                    } else {
                        " ✎ Editing... "
                    }
                }
                InlineSaveStatus::Conflict(ExternalConflict::Modified) => " ! Conflict ",
                InlineSaveStatus::Conflict(ExternalConflict::Deleted) => " ! Deleted ",
                InlineSaveStatus::Error(_) => " ! Save Error ",
            };
            let color = match &ed.save_status {
                InlineSaveStatus::Saved => theme.success,
                InlineSaveStatus::Editing => theme.warning,
                InlineSaveStatus::Conflict(_) | InlineSaveStatus::Error(_) => theme.error,
            };
            Some((badge, color))
        } else {
            None
        };
        let hint = if ascii {
            " Esc Done | Ctrl+M Render/Live/Src | Ctrl+S Save | Ctrl+Z/Y Undo/Redo | Ctrl+V Paste | Ctrl+E External $EDITOR"
        } else {
            " Esc Done · Ctrl+M Render/Live/Src · Ctrl+S Save · Ctrl+Z/Y Undo/Redo · Ctrl+V Paste · Ctrl+E External $EDITOR"
        };
        let left_w = left_limit.saturating_sub(area.x) as usize;
        let left_line = if let Some((badge, color)) = status_prefix {
            let badge_w = badge.width();
            let rem = left_w.saturating_sub(badge_w);
            Line::from(vec![
                Span::styled(
                    truncate_chrome(badge, left_w, ascii),
                    Style::default()
                        .fg(color)
                        .bg(bar_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_chrome(hint, rem, ascii),
                    theme.muted_style().bg(bar_bg),
                ),
            ])
        } else {
            Line::from(Span::styled(
                truncate_chrome(hint, left_w, ascii),
                theme.muted_style().bg(bar_bg),
            ))
        };
        frame.render_widget(
            Paragraph::new(left_line).style(Style::default().bg(bar_bg)),
            Rect::new(area.x, area.y, left_limit.saturating_sub(area.x), 1),
        );
        if area.width > right_w + 10 {
            let rx = area.x + area.width - right_w;
            frame.render_widget(
                Paragraph::new(Span::styled(right, theme.subtle_style()))
                    .style(Style::default().bg(bar_bg)),
                Rect::new(rx, area.y, right_w, 1),
            );
        }
        return;
    }

    let stats_right = if ui.icons.is_ascii() {
        format!(" R {} notes | {} tags ", app.notes.len(), app.tags.len())
    } else {
        format!(" ↻ {} notes · {} tags ", app.notes.len(), app.tags.len())
    };
    let stats_w = stats_right.width() as u16;
    let narrow = area.width < 80;
    let show_stats = !narrow && area.width > stats_w + 10;
    let left_limit = if show_stats {
        area.x + area.width.saturating_sub(stats_w)
    } else {
        area.x + area.width
    };

    let base_items: &[(&str, Option<ButtonId>)] = match ui.canvas_mode {
        CanvasMode::Graph => &[
            ("g r Note", Some(ButtonId::ToggleGraph)),
            ("l Local/Global", Some(ButtonId::GraphToggleScope)),
            ("+/- Zoom", None),
            ("0/r Reset", Some(ButtonId::GraphResetView)),
            ("[/] Depth", None),
            ("/ Search", Some(ButtonId::QuickSwitcher)),
            (", Settings", Some(ButtonId::Settings)),
            ("T Theme", Some(ButtonId::ThemePicker)),
        ],
        CanvasMode::Note => &[
            ("/ Search", Some(ButtonId::QuickSwitcher)),
            ("g r Graph", Some(ButtonId::ToggleGraph)),
            ("D Daily", Some(ButtonId::OpenDaily)),
            ("a Append", Some(ButtonId::QuickAppend)),
            ("n New", Some(ButtonId::NewNote)),
            ("e Edit", Some(ButtonId::EditNote)),
            (", Settings", Some(ButtonId::Settings)),
            ("T Theme", Some(ButtonId::ThemePicker)),
            ("u Links", Some(ButtonId::LinkExtractor)),
            ("h Hrefs", Some(ButtonId::ToggleHrefs)),
            ("v Img", Some(ButtonId::ImagePreview)),
            ("H HTML", Some(ButtonId::HtmlPreview)),
        ],
    };
    let graph_toggle = if ui.canvas_mode == CanvasMode::Graph {
        "g r Note"
    } else {
        "g r Graph"
    };
    let compact_items = [
        ("/ Search", Some(ButtonId::QuickSwitcher)),
        (graph_toggle, Some(ButtonId::ToggleGraph)),
        (", Cfg", Some(ButtonId::Settings)),
        ("T Theme", Some(ButtonId::ThemePicker)),
        ("? Help", Some(ButtonId::Help)),
    ];
    let base_items = if narrow { &compact_items } else { base_items };

    let sep_glyph = if ui.icons.is_ascii() { " | " } else { " · " };
    let mut items: Vec<(&str, Option<ButtonId>)> = Vec::with_capacity(base_items.len() + 1);
    if ui.zoomed_pane.is_some() && !narrow {
        items.push(("[z] Unzoom", Some(ButtonId::ToggleZoom)));
    }
    items.extend_from_slice(base_items);
    // `H HTML` only when the active note has HTML or the focused sidebar row is an `.html` file.
    let html_context = app.active_note_has_html
        || (ui.focus == Focus::Sidebar && {
            let is_html =
                |e: Option<&SidebarEntry>| matches!(e, Some(SidebarEntry::HtmlFile { .. }));
            if ui.sidebar_tab == crate::models::SidebarTab::Files {
                is_html(sidebar::cached_file_tree(app, ui).get(ui.sidebar_selected))
            } else {
                is_html(build_sidebar_entries(app, ui).get(ui.sidebar_selected))
            }
        });
    if !html_context {
        items.retain(|&(_, btn)| btn != Some(ButtonId::HtmlPreview));
    }
    if ui.zoomed_pane.is_some() && narrow {
        items.push(("[z] Unzoom", Some(ButtonId::ToggleZoom)));
    }

    let mut cur_x = area.x.saturating_add(1);
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    for (idx, &(label, btn_opt)) in items.iter().enumerate() {
        let sep = if idx > 0 { sep_glyph } else { "" };
        let sep_w = sep.width() as u16;
        let lbl_w = label.width() as u16;
        if cur_x.saturating_add(sep_w).saturating_add(lbl_w) > left_limit {
            break;
        }
        if !sep.is_empty() {
            spans.push(Span::styled(sep.to_string(), theme.subtle_style()));
            cur_x += sep_w;
        }
        spans.push(Span::styled(label.to_string(), theme.muted_style()));
        if let Some(btn) = btn_opt {
            hitmap.add_line(cur_x, area.y, lbl_w, HitTarget::Button(btn));
        } else if label == "+/- Zoom" {
            hitmap.add_line(cur_x, area.y, 1, HitTarget::Button(ButtonId::GraphZoomIn));
            hitmap.add_line(
                cur_x + 2,
                area.y,
                1,
                HitTarget::Button(ButtonId::GraphZoomOut),
            );
        }
        cur_x += lbl_w;
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.bg_header)),
        Rect::new(area.x, area.y, left_limit.saturating_sub(area.x), 1),
    );

    if show_stats {
        let rx = area.x + area.width - stats_w;
        frame.render_widget(
            Paragraph::new(Span::styled(stats_right, theme.subtle_style()))
                .style(Style::default().bg(theme.bg_header)),
            Rect::new(rx, area.y, stats_w, 1),
        );
        hitmap.add_line(rx, area.y, stats_w, HitTarget::Button(ButtonId::ReindexNow));
    }
}
