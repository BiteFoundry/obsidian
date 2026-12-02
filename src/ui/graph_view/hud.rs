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
        hitmap::{ButtonId, HitMap, HitTarget},
        render::{chrome_border, truncate_chrome},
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
    let ascii = ui.icons.is_ascii();
    let sep = if ascii { "|" } else { "·" };
    let (focal, hop1, hop2, ghost) = if ascii {
        ("@", "*", "o", ".")
    } else {
        ("◉", "●", "○", "◌")
    };

    let scope_label = if ui.graph_global {
        "Global Vault Graph".to_string()
    } else {
        format!(
            "Local Graph {sep} Depth {} {sep} {}",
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
    let reset_pill = if header_area.width >= 74 {
        "[Reset]"
    } else {
        ""
    };
    let scope = if ui.graph_global { "Global" } else { "Local" };
    let scope_pill = format!("[l {scope} {}]", ui.icons.chevron_down);

    let zoom_out_w = zoom_out_pill.width() as u16;
    let zoom_pct_w = zoom_pct_text.width() as u16;
    let zoom_in_w = zoom_in_pill.width() as u16;
    let reset_w = reset_pill.width() as u16;
    let scope_pill_w = scope_pill.width() as u16;
    let reset_group_w = if reset_w > 0 { reset_w + 1 } else { 0 };
    let controls_w = zoom_out_w + zoom_pct_w + zoom_in_w + 1 + reset_group_w + scope_pill_w;
    let show_controls = header_area.width > controls_w + 10;

    let left_w = if show_controls {
        header_area.width.saturating_sub(controls_w + 1)
    } else {
        header_area.width
    };
    let counts_str = if left_w >= 44 {
        format!(
            "   {} nodes {sep} {} edges",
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
            format!(" {focal} "),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_chrome(&scope_label, title_budget, ascii),
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(counts_str, theme.muted_style()),
    ]);
    let legend = [
        Span::styled(
            format!("   {focal} Focal"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {hop1} 1-hop"),
            Style::default().fg(theme.accent_soft),
        ),
        Span::styled(format!("  {hop2} 2-hop"), Style::default().fg(theme.info)),
        Span::styled(format!("  {ghost} Ghost"), theme.muted_style()),
    ];
    let hints = [
        "    [Wheel/+/-] Zoom",
        "  [0/r] Reset",
        "  [Drag] Move/Pan",
        "  [l] Scope",
        "  [[/]] Depth",
        "  [Enter] Open",
    ];
    let mut available = usize::from(header_area.width);
    let legend_line = Line::from_iter(
        legend
            .into_iter()
            .chain(hints.map(|hint| Span::styled(hint, theme.subtle_style())))
            .take_while(|span| {
                let width = span.width();
                let fits = width <= available;
                available = available.saturating_sub(width);
                fits
            }),
    );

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
            &scope_pill,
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

    if reset_w > 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(reset_pill, btn_style)),
            Rect::new(rx, py, reset_w, 1),
        );
        hitmap.add_line(rx, py, reset_w, HitTarget::Button(ButtonId::GraphResetView));
        rx += reset_w + 1;
    }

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
    let ascii = ui.icons.is_ascii();
    let footer_block = chrome_border(Block::default(), ascii)
        .borders(Borders::TOP)
        .border_style(Style::default().fg(theme.divider))
        .style(Style::default().bg(theme.bg_card));
    let footer_inner = footer_block.inner(footer_area);
    frame.render_widget(footer_block, footer_area);

    if let Some(sel) = selected_node {
        let prefix = " Selected: ";
        let status = if sel.resolved {
            let sep = if ascii { "|" } else { "·" };
            format!("   (in: {} {sep} out: {})", sel.in_degree, sel.out_degree)
        } else {
            "   (unresolved link (Enter to create))".to_string()
        };
        let available = usize::from(footer_inner.width).saturating_sub(prefix.width());
        let status = if available > status.width() {
            status.as_str()
        } else {
            ""
        };
        let title = truncate_chrome(&sel.title, available - status.width(), ascii);
        let mut available = available.saturating_sub(title.width() + status.width());
        let mut spans = vec![
            Span::styled(prefix, theme.muted_style()),
            Span::styled(
                title,
                Style::default()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(status, theme.muted_style()),
        ];
        for (i, tag) in sel.tags.iter().take(3).enumerate() {
            let gap = if i == 0 { "   " } else { " " };
            let tag = format!(" #{tag} ");
            let width = gap.width() + tag.width();
            if width > available {
                break;
            }
            spans.push(Span::raw(gap));
            spans.push(Span::styled(tag, theme.tag_pill_style()));
            available -= width;
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), footer_inner);
    }
}
