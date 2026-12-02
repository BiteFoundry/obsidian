use std::collections::{HashMap, HashSet};

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    symbols::Marker,
    text::Span,
    widgets::{
        canvas::{Canvas, Line as CanvasLine},
        Block, Paragraph,
    },
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::{GraphData, GraphNode},
    ui::{
        app::{AppState, Focus, UiState},
        hitmap::{HitMap, HitTarget},
        render::truncate_chrome,
    },
};

use super::{
    hud::{draw_footer_bar, draw_header_hud},
    layout::{clip_line_unit_rect, compute_graph_layout, focal_node_id},
    GRAPH_HIGH_ZOOM_THRESHOLD, GRAPH_LOW_ZOOM_THRESHOLD,
};

struct PlacedNode {
    idx: usize,
    rect: Rect,
    badge: String,
    style: Style,
}

pub fn draw(frame: &mut Frame, area: Rect, app: &AppState, ui: &UiState, hitmap: &mut HitMap) {
    let theme = &ui.theme;
    ui.graph_sim.pane_area.set(area);
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_canvas)),
        area,
    );

    if area.width < 20 || area.height < 8 {
        return;
    }

    hitmap.add(area, HitTarget::Pane(Focus::Canvas));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(5),
            Constraint::Length(2),
        ])
        .split(area);

    let graph = &app.graph;
    let selected_idx = ui.graph_selected.min(graph.nodes.len().saturating_sub(1));
    let selected_node = graph.nodes.get(selected_idx);

    draw_header_hud(frame, chunks[0], app, ui, hitmap);

    let canvas_area = chunks[1];
    ui.graph_sim.canvas_area.set(canvas_area);
    hitmap.add(canvas_area, HitTarget::GraphCanvas);

    let fallback_pos;
    let world_positions = if ui.graph_sim.positions.is_empty() {
        fallback_pos = compute_graph_layout(graph);
        &fallback_pos
    } else {
        &ui.graph_sim.positions
    };
    let focal_id = focal_node_id(graph);

    draw_edge_canvas(
        frame,
        canvas_area,
        graph,
        world_positions,
        focal_id,
        selected_idx,
        ui,
    );
    draw_node_pills(
        frame,
        canvas_area,
        graph,
        world_positions,
        focal_id,
        selected_idx,
        ui,
        hitmap,
    );
    draw_footer_bar(frame, chunks[2], selected_node, ui);
}

fn draw_edge_canvas(
    frame: &mut Frame,
    canvas_area: Rect,
    graph: &GraphData,
    world_positions: &HashMap<String, (f64, f64)>,
    focal_id: Option<&str>,
    selected_idx: usize,
    ui: &UiState,
) {
    let theme = &ui.theme;
    let active_hi_idx = ui.graph_sim.hovered_node.unwrap_or(selected_idx);
    let sel_id = graph.nodes.get(active_hi_idx).map(|n| n.id.as_str());

    let accent_color = theme.accent;
    let accent_deep = theme.accent_deep;
    let muted_edge = theme.fg_subtle;
    let bg_canvas = theme.bg_canvas;

    let canvas = Canvas::default()
        .marker(if ui.icons.is_ascii() {
            Marker::Custom('.')
        } else {
            Marker::Braille
        })
        .background_color(bg_canvas)
        .x_bounds([0.0, 1.0])
        .y_bounds([0.0, 1.0])
        .paint(|ctx| {
            // Draw secondary edges first (clipped strictly to [0.0, 1.0]^2)
            for edge in &graph.edges {
                let is_hi = sel_id == Some(edge.source.as_str())
                    || sel_id == Some(edge.target.as_str())
                    || focal_id == Some(edge.source.as_str())
                    || focal_id == Some(edge.target.as_str());
                if is_hi {
                    continue;
                }
                if let (Some(&(wx1, wy1)), Some(&(wx2, wy2))) = (
                    world_positions.get(&edge.source),
                    world_positions.get(&edge.target),
                ) {
                    let (vx1, vy1) = ui.graph_sim.world_to_view(wx1, wy1);
                    let (vx2, vy2) = ui.graph_sim.world_to_view(wx2, wy2);
                    if let Some((cx1, cy1, cx2, cy2)) = clip_line_unit_rect(vx1, vy1, vx2, vy2) {
                        ctx.draw(&CanvasLine {
                            x1: cx1,
                            y1: 1.0 - cy1,
                            x2: cx2,
                            y2: 1.0 - cy2,
                            color: muted_edge,
                        });
                    }
                }
            }
            // Draw focal & hovered/selected edges on top in vivid Obsidian purple
            for edge in &graph.edges {
                let is_sel_edge =
                    sel_id == Some(edge.source.as_str()) || sel_id == Some(edge.target.as_str());
                let is_focal_edge = focal_id == Some(edge.source.as_str())
                    || focal_id == Some(edge.target.as_str());
                if !is_sel_edge && !is_focal_edge {
                    continue;
                }
                if let (Some(&(wx1, wy1)), Some(&(wx2, wy2))) = (
                    world_positions.get(&edge.source),
                    world_positions.get(&edge.target),
                ) {
                    let (vx1, vy1) = ui.graph_sim.world_to_view(wx1, wy1);
                    let (vx2, vy2) = ui.graph_sim.world_to_view(wx2, wy2);
                    if let Some((cx1, cy1, cx2, cy2)) = clip_line_unit_rect(vx1, vy1, vx2, vy2) {
                        ctx.draw(&CanvasLine {
                            x1: cx1,
                            y1: 1.0 - cy1,
                            x2: cx2,
                            y2: 1.0 - cy2,
                            color: if is_sel_edge {
                                accent_color
                            } else {
                                accent_deep
                            },
                        });
                    }
                }
            }
        });

    frame.render_widget(canvas, canvas_area);
}

#[allow(clippy::too_many_arguments)]
fn draw_node_pills(
    frame: &mut Frame,
    canvas_area: Rect,
    graph: &GraphData,
    world_positions: &HashMap<String, (f64, f64)>,
    focal_id: Option<&str>,
    selected_idx: usize,
    ui: &UiState,
    hitmap: &mut HitMap,
) {
    let zoom = ui.graph_sim.zoom;
    let low_zoom = zoom < GRAPH_LOW_ZOOM_THRESHOLD;
    let top_hubs = select_top_hubs(graph, low_zoom);
    let visible =
        collect_and_sort_visible_nodes(graph, world_positions, focal_id, selected_idx, ui);

    let title_max_w: usize = if zoom >= GRAPH_HIGH_ZOOM_THRESHOLD {
        26
    } else if zoom >= 1.0 {
        18
    } else {
        14
    };

    let mut placed_rects: Vec<Rect> = Vec::with_capacity(visible.len());
    let mut placed_nodes: Vec<PlacedNode> = Vec::with_capacity(visible.len());

    for (idx, node, nx, ny) in visible {
        let placed = place_single_node_pill(
            idx,
            node,
            nx,
            ny,
            canvas_area,
            focal_id,
            selected_idx,
            low_zoom,
            &top_hubs,
            title_max_w,
            ui,
            &placed_rects,
        );
        placed_rects.push(placed.rect);
        placed_nodes.push(placed);
    }

    // Draw & register HitMap in reverse priority order so highest-priority nodes (focal/selected/hovered)
    // always paint on top and win hit-testing.
    for item in placed_nodes.into_iter().rev() {
        frame.render_widget(
            Paragraph::new(Span::styled(item.badge, item.style)),
            item.rect,
        );
        hitmap.add(item.rect, HitTarget::GraphNode(item.idx));
    }
}

fn select_top_hubs(graph: &GraphData, low_zoom: bool) -> HashSet<usize> {
    if !low_zoom {
        return HashSet::new();
    }
    let mut by_deg: Vec<(usize, usize, &str)> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (i, n.in_degree + n.out_degree, n.id.as_str()))
        .collect();
    by_deg.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(b.2)));
    by_deg.into_iter().take(3).map(|(i, _, _)| i).collect()
}

fn collect_and_sort_visible_nodes<'a>(
    graph: &'a GraphData,
    world_positions: &HashMap<String, (f64, f64)>,
    focal_id: Option<&str>,
    selected_idx: usize,
    ui: &UiState,
) -> Vec<(usize, &'a GraphNode, f64, f64)> {
    let mut visible: Vec<(usize, &GraphNode, f64, f64)> = graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(idx, node)| {
            let &(wx, wy) = world_positions.get(&node.id)?;
            let (nx, ny) = ui.graph_sim.world_to_view(wx, wy);
            if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
                return None;
            }
            Some((idx, node, nx, ny))
        })
        .collect();

    visible.sort_by(|&(idx_a, a, _, _), &(idx_b, b, _, _)| {
        let drag_a = ui.graph_sim.dragging_node == Some(idx_a);
        let drag_b = ui.graph_sim.dragging_node == Some(idx_b);
        let focal_a = focal_id == Some(a.id.as_str());
        let focal_b = focal_id == Some(b.id.as_str());
        let sel_a = idx_a == selected_idx;
        let sel_b = idx_b == selected_idx;
        let hov_a = ui.graph_sim.hovered_node == Some(idx_a);
        let hov_b = ui.graph_sim.hovered_node == Some(idx_b);
        let deg_a = a.in_degree + a.out_degree;
        let deg_b = b.in_degree + b.out_degree;
        (!drag_a)
            .cmp(&!drag_b)
            .then_with(|| (!focal_a).cmp(&!focal_b))
            .then_with(|| (!sel_a).cmp(&!sel_b))
            .then_with(|| (!hov_a).cmp(&!hov_b))
            .then_with(|| deg_b.cmp(&deg_a))
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.id.cmp(&b.id))
    });
    visible
}

fn pill_overlaps_any(cand: Rect, placed: &[Rect]) -> bool {
    placed.iter().any(|r| {
        r.y == cand.y
            && cand.x < r.x.saturating_add(r.width + 1)
            && r.x < cand.x.saturating_add(cand.width + 1)
    })
}

#[allow(clippy::too_many_arguments)]
fn place_single_node_pill(
    idx: usize,
    node: &GraphNode,
    nx: f64,
    ny: f64,
    canvas_area: Rect,
    focal_id: Option<&str>,
    selected_idx: usize,
    low_zoom: bool,
    top_hubs: &HashSet<usize>,
    title_max_w: usize,
    ui: &UiState,
    placed_rects: &[Rect],
) -> PlacedNode {
    let theme = &ui.theme;
    let max_y = canvas_area.y + canvas_area.height.saturating_sub(1);
    let cx = canvas_area.x + ((nx * (canvas_area.width.saturating_sub(1) as f64)).round() as u16);
    let cy = canvas_area.y + ((ny * (canvas_area.height.saturating_sub(1) as f64)).round() as u16);

    let is_focal = focal_id == Some(node.id.as_str());
    let is_sel = idx == selected_idx;
    let is_hovered = ui.graph_sim.hovered_node == Some(idx);
    let is_dragging = ui.graph_sim.dragging_node == Some(idx);

    let ascii = ui.icons.is_ascii();
    let (dragging, focal, ghost, hop1, hop2) = if ascii {
        ("+", "@", ".", "*", "o")
    } else {
        ("✥", "◉", "◌", "●", "○")
    };
    let glyph = if is_dragging {
        dragging
    } else if is_focal {
        focal
    } else if !node.resolved {
        ghost
    } else if node.depth <= 1 {
        hop1
    } else {
        hop2
    };

    let show_title =
        !low_zoom || is_focal || is_sel || is_hovered || is_dragging || top_hubs.contains(&idx);
    // Consistent width across hover/select/normal states (NEVER widens on hover!)
    let badge = if show_title {
        let short_title = truncate_chrome(&node.title, title_max_w, ascii);
        format!(" {glyph} {short_title} ")
    } else {
        format!(" {glyph} ")
    };

    let badge_w = (badge.width() as u16).min(canvas_area.width);
    let x0 = cx
        .saturating_sub(badge_w / 2)
        .max(canvas_area.x)
        .min(canvas_area.x + canvas_area.width.saturating_sub(badge_w));
    let base_y = cy.clamp(canvas_area.y, max_y);

    let mut chosen_y = base_y;
    if !is_dragging && pill_overlaps_any(Rect::new(x0, chosen_y, badge_w, 1), placed_rects) {
        'search: for delta in 1i16..=6 {
            for cand_y in [base_y as i16 + delta, base_y as i16 - delta] {
                if cand_y >= canvas_area.y as i16 && cand_y <= max_y as i16 {
                    let r = Rect::new(x0, cand_y as u16, badge_w, 1);
                    if !pill_overlaps_any(r, placed_rects) {
                        chosen_y = cand_y as u16;
                        break 'search;
                    }
                }
            }
        }
    }

    let style = if is_sel || is_dragging {
        Style::default()
            .fg(theme.bg_canvas)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else if is_hovered {
        Style::default()
            .fg(theme.fg_primary)
            .bg(theme.bg_selected)
            .add_modifier(Modifier::BOLD)
    } else if is_focal {
        Style::default()
            .fg(theme.accent_soft)
            .bg(theme.bg_selected)
            .add_modifier(Modifier::BOLD)
    } else if !node.resolved {
        Style::default().fg(theme.fg_muted).bg(theme.bg_canvas)
    } else if node.depth <= 1 {
        Style::default().fg(theme.fg_primary).bg(theme.bg_card)
    } else {
        Style::default().fg(theme.info).bg(theme.bg_canvas)
    };

    PlacedNode {
        idx,
        rect: Rect::new(x0, chosen_y, badge_w, 1),
        badge,
        style,
    }
}
