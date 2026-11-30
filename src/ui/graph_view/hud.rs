use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::GraphNode,
    ui::{
        app::{AppState, UiState},
        chrome::truncate_width,
        hitmap::{ButtonId, HitMap, HitTarget},
    },
};

pub(super) fn draw_header_hud(
    frame: &mut Frame,
    header_area: Rect,
    app: &AppState,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let theme = &ui.theme;
    let graph = &app.graph;

    let scope_label = if ui.graph_global {
        "Global Vault Graph".to_string()
    } else {
        format!(
            "Local Graph · Depth {} · {}",
            ui.graph_depth,
            app.active_note
                .as_ref()
                .map(|n| n.summary.title.as_str())
                .unwrap_or("Vault")
        )
    };

    let zoom_out_pill = "[-]";
    let zoom_pct_text = format!(" {:>3.0}% ", ui.graph_sim.zoom * 100.0);
    let zoom_in_pill = "[+]";
    let reset_pill = "[Reset]";
    let scope_pill = if ui.graph_global {
        "[l Global ▾]"
    } else {
        "[l Local ▾]"
    };

    let zoom_out_w = zoom_out_pill.width() as u16;
    let zoom_pct_w = zoom_pct_text.width() as u16;
    let zoom_in_w = zoom_in_pill.width() as u16;
    let reset_w = reset_pill.width() as u16;
    let scope_pill_w = scope_pill.width() as u16;
    let controls_w = zoom_out_w + zoom_pct_w + zoom_in_w + 1 + reset_w + 1 + scope_pill_w + 1;
    let show_controls = header_area.width > controls_w + 10;

    let left_w = if show_controls {
        header_area.width.saturating_sub(controls_w)
    } else {
        header_area.width
    };
    let counts_str = if left_w >= 44 {
        format!(
            "   {} nodes · {} edges",
            graph.nodes.len(),
            graph.edges.len()
        )
    } else {
        format!("  {} nodes", graph.nodes.len())
    };
    let counts_w = counts_str.width();
    let title_budget = (left_w as usize).saturating_sub(3 + counts_w);

    let header_line = Line::from(vec![
        Span::styled(
            " ◉ ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_width(&scope_label, title_budget),
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(counts_str, theme.muted_style()),
    ]);
    let legend_line = Line::from(vec![
        Span::styled(
            "   ◉ Focal  ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("● 1-hop  ", Style::default().fg(theme.accent_soft)),
        Span::styled("○ 2-hop  ", Style::default().fg(theme.info)),
        Span::styled("◌ Ghost  ", theme.muted_style()),
        Span::styled(
            "  [Wheel/+/-] Zoom  [0/r] Reset  [Drag] Move/Pan  [l] Scope  [[/]] Depth  [Enter] Open",
            theme.subtle_style(),
        ),
    ]);

    frame.render_widget(
        Paragraph::new(header_line).style(Style::default().bg(theme.bg_canvas)),
        Rect::new(header_area.x, header_area.y, left_w, 1),
    );
    frame.render_widget(
        Paragraph::new(legend_line).style(Style::default().bg(theme.bg_canvas)),
        Rect::new(header_area.x, header_area.y + 1, header_area.width, 1),
    );

    if show_controls {
        draw_zoom_controls(
            frame,
            header_area,
            ui,
            hitmap,
            controls_w,
            zoom_out_pill,
            zoom_out_w,
            &zoom_pct_text,
            zoom_pct_w,
            zoom_in_pill,
            zoom_in_w,
            reset_pill,
            reset_w,
            scope_pill,
            scope_pill_w,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_zoom_controls(
    frame: &mut Frame,
    header_area: Rect,
    ui: &UiState,
    hitmap: &mut HitMap,
    controls_w: u16,
    zoom_out_pill: &str,
    zoom_out_w: u16,
    zoom_pct_text: &str,
    zoom_pct_w: u16,
    zoom_in_pill: &str,
    zoom_in_w: u16,
    reset_pill: &str,
    reset_w: u16,
    scope_pill: &str,
    scope_pill_w: u16,
) {
    let theme = &ui.theme;
    let py = header_area.y;
    let mut rx = header_area.x + header_area.width.saturating_sub(controls_w);
    let btn_style = Style::default()
        .fg(theme.accent_soft)
        .bg(theme.bg_card)
        .add_modifier(Modifier::BOLD);

    // [-] Zoom Out
    frame.render_widget(
        Paragraph::new(Span::styled(zoom_out_pill, btn_style)),
        Rect::new(rx, py, zoom_out_w, 1),
    );
    hitmap.add_line(
        rx,
        py,
        zoom_out_w,
        HitTarget::Button(ButtonId::GraphZoomOut),
    );
    rx += zoom_out_w;

    // {zoom%}
    let zoom_style = if (ui.graph_sim.zoom - 1.0).abs() > 0.03 {
        Style::default()
            .fg(theme.accent)
            .bg(theme.bg_canvas)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_muted).bg(theme.bg_canvas)
    };
    frame.render_widget(
        Paragraph::new(Span::styled(zoom_pct_text, zoom_style)),
        Rect::new(rx, py, zoom_pct_w, 1),
    );
    rx += zoom_pct_w;

    // [+] Zoom In
    frame.render_widget(
        Paragraph::new(Span::styled(zoom_in_pill, btn_style)),
        Rect::new(rx, py, zoom_in_w, 1),
    );
    hitmap.add_line(rx, py, zoom_in_w, HitTarget::Button(ButtonId::GraphZoomIn));
    rx += zoom_in_w + 1;

    // [Reset]
    frame.render_widget(
        Paragraph::new(Span::styled(reset_pill, btn_style)),
        Rect::new(rx, py, reset_w, 1),
    );
    hitmap.add_line(rx, py, reset_w, HitTarget::Button(ButtonId::GraphResetView));
    rx += reset_w + 1;

    // [l Local/Global ▾]
    let scope_style = if ui.graph_global {
        Style::default()
            .fg(theme.bg_canvas)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        btn_style
    };
    frame.render_widget(
        Paragraph::new(Span::styled(scope_pill, scope_style)),
        Rect::new(rx, py, scope_pill_w, 1),
    );
    hitmap.add_line(
        rx,
        py,
        scope_pill_w,
        HitTarget::Button(ButtonId::GraphToggleScope),
    );
}

pub(super) fn draw_footer_bar(
    frame: &mut Frame,
    footer_area: Rect,
    selected_node: Option<&GraphNode>,
    ui: &UiState,
) {
    let theme = &ui.theme;
    let footer_block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(theme.divider))
        .style(Style::default().bg(theme.bg_card));
    let footer_inner = footer_block.inner(footer_area);
    frame.render_widget(footer_block, footer_area);

    if let Some(sel) = selected_node {
        let status = if sel.resolved {
            format!("in: {} · out: {}", sel.in_degree, sel.out_degree)
        } else {
            "unresolved link (Enter to create)".to_string()
        };
        let mut spans = vec![
            Span::styled(" Selected: ", theme.muted_style()),
            Span::styled(
                sel.title.clone(),
                Style::default()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("   ({status})"), theme.muted_style()),
        ];
        if !sel.tags.is_empty() {
            spans.push(Span::raw("   "));
            for t in sel.tags.iter().take(3) {
                spans.push(Span::styled(format!(" #{t} "), theme.tag_pill_style()));
                spans.push(Span::raw(" "));
            }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), footer_inner);
    }
}
