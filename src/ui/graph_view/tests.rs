use ratatui::layout::Rect;

use super::*;
use crate::models::{GraphData, GraphEdge, GraphNode, LinkStatus};

fn make_node(id: &str, depth: usize, deg: usize) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        title: id.trim_end_matches(".md").to_string(),
        folder: String::new(),
        resolved: true,
        status: LinkStatus::Resolved,
        depth,
        in_degree: deg,
        out_degree: 0,
        tags: Vec::new(),
    }
}

fn make_edge(src: &str, dst: &str) -> GraphEdge {
    GraphEdge {
        source: src.to_string(),
        target: dst.to_string(),
        is_embed: false,
    }
}

#[test]
fn test_clip_line_unit_rect_cases() {
    // 1. Fully inside
    let inside = clip_line_unit_rect(0.2, 0.3, 0.8, 0.7).unwrap();
    assert!((inside.0 - 0.2).abs() < 1e-9);
    assert!((inside.1 - 0.3).abs() < 1e-9);
    assert!((inside.2 - 0.8).abs() < 1e-9);
    assert!((inside.3 - 0.7).abs() < 1e-9);

    // 2. Partially outside (one endpoint out on right)
    let partial = clip_line_unit_rect(0.5, 0.5, 1.5, 0.5).unwrap();
    assert!((partial.0 - 0.5).abs() < 1e-9);
    assert!((partial.1 - 0.5).abs() < 1e-9);
    assert!((partial.2 - 1.0).abs() < 1e-9);
    assert!((partial.3 - 0.5).abs() < 1e-9);

    // 3. Crossing viewport diagonally from (-0.5, -0.5) to (1.5, 1.5)
    let cross = clip_line_unit_rect(-0.5, -0.5, 1.5, 1.5).unwrap();
    assert!((cross.0 - 0.0).abs() < 1e-9);
    assert!((cross.1 - 0.0).abs() < 1e-9);
    assert!((cross.2 - 1.0).abs() < 1e-9);
    assert!((cross.3 - 1.0).abs() < 1e-9);

    // 4. Crossing viewport off-diagonal: (-0.5, 0.25) -> (1.5, 0.75)
    // y(x) = 0.25 + 0.25 * (x + 0.5) => x=0 -> y=0.375, x=1 -> y=0.625
    let diag = clip_line_unit_rect(-0.5, 0.25, 1.5, 0.75).unwrap();
    assert!((diag.0 - 0.0).abs() < 1e-9);
    assert!((diag.1 - 0.375).abs() < 1e-9);
    assert!((diag.2 - 1.0).abs() < 1e-9);
    assert!((diag.3 - 0.625).abs() < 1e-9);

    // 5. Fully outside (parallel & non-parallel)
    assert!(clip_line_unit_rect(-2.0, 0.5, -0.1, 0.5).is_none());
    assert!(clip_line_unit_rect(0.2, 1.5, 0.8, 1.5).is_none());
    assert!(clip_line_unit_rect(1.2, 0.2, 1.8, 0.9).is_none());
    assert!(clip_line_unit_rect(-0.3, 0.8, 0.1, 1.2).is_none());
    assert!(clip_line_unit_rect(f64::NAN, 0.5, 0.5, 0.5).is_none());

    // Corner touch at (0.0, 1.0)
    let corner = clip_line_unit_rect(-0.2, 0.8, 0.2, 1.2).unwrap();
    assert!((corner.0 - 0.0).abs() < 1e-9 && (corner.1 - 1.0).abs() < 1e-9);
    assert!((corner.2 - 0.0).abs() < 1e-9 && (corner.3 - 1.0).abs() < 1e-9);
}

#[test]
fn test_zoom_at_preserves_world_point_and_clamps_range() {
    let mut sim = GraphSim::default();
    sim.canvas_area.set(Rect::new(10, 4, 81, 21));

    let cursor_col = 70; // vx = 60/80 = 0.75
    let cursor_row = 9; // vy = 5/20 = 0.25

    let (wx_before, wy_before) = sim.screen_to_world_raw(cursor_col, cursor_row).unwrap();

    // Zoom in multiple times
    for _ in 0..5 {
        sim.zoom_at(cursor_col, cursor_row, GRAPH_WHEEL_FACTOR);
        let (wx_after, wy_after) = sim.screen_to_world_raw(cursor_col, cursor_row).unwrap();
        assert!(
            (wx_after - wx_before).abs() < 1e-9 && (wy_after - wy_before).abs() < 1e-9,
            "world coordinate under cursor must stay invariant on zoom in: before=({wx_before},{wy_before}) after=({wx_after},{wy_after})"
        );
    }

    // Zoom back out multiple times
    for _ in 0..8 {
        sim.zoom_at(cursor_col, cursor_row, 1.0 / GRAPH_WHEEL_FACTOR);
        let (wx_after, wy_after) = sim.screen_to_world_raw(cursor_col, cursor_row).unwrap();
        assert!(
            (wx_after - wx_before).abs() < 1e-9 && (wy_after - wy_before).abs() < 1e-9,
            "world coordinate under cursor must stay invariant on zoom out: before=({wx_before},{wy_before}) after=({wx_after},{wy_after})"
        );
    }

    // Clamp upper bound to 6.0
    for _ in 0..40 {
        sim.zoom_at(cursor_col, cursor_row, 1.5);
    }
    assert!((sim.zoom - GRAPH_ZOOM_MAX).abs() < 1e-9);

    // Clamp lower bound to 0.25
    for _ in 0..40 {
        sim.zoom_at(cursor_col, cursor_row, 0.5);
    }
    assert!((sim.zoom - GRAPH_ZOOM_MIN).abs() < 1e-9);
}

#[test]
fn test_sync_from_graph_preserves_camera_and_existing_positions_for_same_center() {
    let mut graph = GraphData {
        center: Some("Center.md".into()),
        depth: 2,
        nodes: vec![
            make_node("Center.md", 0, 3),
            make_node("Alpha.md", 1, 2),
            make_node("Beta.md", 1, 1),
        ],
        edges: vec![
            make_edge("Center.md", "Alpha.md"),
            make_edge("Center.md", "Beta.md"),
        ],
    };

    let mut sim = GraphSim::default();
    sim.sync_from_graph(&graph);

    // User zooms, pans, and drags Alpha
    sim.zoom = 2.15;
    sim.pan_x = 0.32;
    sim.pan_y = -0.18;
    sim.positions.insert("Alpha.md".into(), (0.22, 0.77));
    let beta_before = sim.positions["Beta.md"];

    // Live edit adds a new node Gamma linked to Alpha (same center!)
    graph.nodes.push(make_node("Gamma.md", 2, 1));
    graph.edges.push(make_edge("Alpha.md", "Gamma.md"));
    sim.sync_from_graph(&graph);

    assert!((sim.zoom - 2.15).abs() < 1e-9, "zoom must be preserved");
    assert!((sim.pan_x - 0.32).abs() < 1e-9, "pan_x must be preserved");
    assert!(
        (sim.pan_y - (-0.18)).abs() < 1e-9,
        "pan_y must be preserved"
    );
    assert_eq!(sim.positions["Alpha.md"], (0.22, 0.77));
    assert_eq!(sim.positions["Beta.md"], beta_before);
    assert!(sim.positions.contains_key("Gamma.md"));
    let (gx, gy) = sim.positions["Gamma.md"];
    assert!((0.08..=0.92).contains(&gx) && (0.08..=0.92).contains(&gy));
    let dist_to_alpha = ((gx - 0.22).powi(2) + (gy - 0.77).powi(2)).sqrt();
    assert!(
        dist_to_alpha < 0.25,
        "new node should spawn cleanly near its connected neighbor (dist={dist_to_alpha})"
    );

    // Switching center resets camera
    graph.center = Some("Alpha.md".into());
    sim.sync_from_graph(&graph);
    assert!((sim.zoom - 1.0).abs() < 1e-9);
    assert!((sim.pan_x - 0.0).abs() < 1e-9);
    assert!((sim.pan_y - 0.0).abs() < 1e-9);
}

#[test]
fn test_deterministic_layout_and_spiral_spread_for_large_graph() {
    let mut nodes = vec![make_node("Hub.md", 0, 12)];
    let mut edges = Vec::new();
    for i in 1..=26 {
        let depth = if i <= 6 { 1 } else { 2 };
        let id = format!("Note_{i:02}.md");
        nodes.push(make_node(&id, depth, if depth == 1 { 4 } else { 1 }));
        if depth == 1 {
            edges.push(make_edge("Hub.md", &id));
        } else {
            let parent = format!("Note_{:02}.md", (i % 6) + 1);
            edges.push(make_edge(&parent, &id));
        }
    }

    let graph_a = GraphData {
        center: Some("Hub.md".into()),
        depth: 2,
        nodes: nodes.clone(),
        edges: edges.clone(),
    };

    // Reversed input order must produce bit-for-bit identical layout!
    let mut rev_nodes = nodes;
    rev_nodes.reverse();
    let mut rev_edges = edges;
    rev_edges.reverse();
    let graph_b = GraphData {
        center: Some("Hub.md".into()),
        depth: 2,
        nodes: rev_nodes,
        edges: rev_edges,
    };

    let pos_a = compute_graph_layout(&graph_a);
    let pos_b = compute_graph_layout(&graph_b);
    assert_eq!(
        pos_a, pos_b,
        "layout must be 100% deterministic regardless of input order"
    );
    assert_eq!(
        pos_a["Hub.md"],
        (0.50, 0.50),
        "focal node must be pinned at center"
    );

    // All positions strictly within [0.08, 0.92]
    for (id, &(x, y)) in &pos_a {
        assert!(
            (0.08..=0.92).contains(&x) && (0.08..=0.92).contains(&y),
            "node {id} out of bounds: ({x}, {y})"
        );
    }

    // Outer nodes (>20 total) must spread across multiple distinct radii, not jam on a single circle!
    let outer_radii: Vec<f64> = (7..=26)
        .map(|i| {
            let (x, y) = pos_a[&format!("Note_{i:02}.md")];
            ((x - 0.5).powi(2) + (y - 0.5).powi(2)).sqrt()
        })
        .collect();
    let min_r = outer_radii.iter().copied().fold(f64::INFINITY, f64::min);
    let max_r = outer_radii.iter().copied().fold(0.0_f64, f64::max);
    assert!(
        max_r - min_r > 0.08,
        "outer nodes should spread across multiple radii (min_r={min_r}, max_r={max_r})"
    );

    // No two nodes should collapse on top of each other
    let pts: Vec<(f64, f64)> = pos_a.values().copied().collect();
    let mut min_pair_dist = f64::INFINITY;
    for i in 0..pts.len() {
        for j in (i + 1)..pts.len() {
            let d = ((pts[i].0 - pts[j].0).powi(2) + (pts[i].1 - pts[j].1).powi(2)).sqrt();
            if d < min_pair_dist {
                min_pair_dist = d;
            }
        }
    }
    assert!(
        min_pair_dist > 0.04,
        "nodes must remain well-separated without collapsing (min_pair_dist={min_pair_dist})"
    );
}

#[test]
fn test_click_without_drag_never_wakes_physics_or_moves_nodes() {
    let graph = GraphData {
        center: Some("Center.md".into()),
        depth: 2,
        nodes: vec![
            make_node("Center.md", 0, 2),
            make_node("A.md", 1, 1),
            make_node("B.md", 1, 1),
        ],
        edges: vec![
            make_edge("Center.md", "A.md"),
            make_edge("Center.md", "B.md"),
        ],
    };

    let mut sim = GraphSim::default();
    sim.sync_from_graph(&graph);
    let before = sim.positions.clone();
    assert_eq!(sim.energy, 0.0);
    assert!(!sim.is_active());

    // Simulate clicking node 1 without dragging
    sim.dragging_node = Some(1);
    sim.drag_moved = false;
    assert!(!sim.is_active());
    assert_eq!(sim.energy, 0.0);

    for _ in 0..10 {
        sim.step_physics(&graph);
    }
    assert_eq!(
        sim.positions, before,
        "clicking without drag must move 0 nodes"
    );
    assert_eq!(sim.energy, 0.0);
}

#[test]
fn test_drag_moves_node_keeps_focal_pinned_and_unrelated_nodes_stationary() {
    let graph = GraphData {
        center: Some("Center.md".into()),
        depth: 2,
        nodes: vec![
            make_node("Center.md", 0, 2),
            make_node("A.md", 1, 2),
            make_node("A_Child.md", 2, 1),
            make_node("B.md", 1, 1),
        ],
        edges: vec![
            make_edge("Center.md", "A.md"),
            make_edge("A.md", "A_Child.md"),
            make_edge("Center.md", "B.md"),
        ],
    };

    let mut sim = GraphSim::default();
    sim.canvas_area.set(Rect::new(0, 0, 101, 41));
    sim.sync_from_graph(&graph);
    let center_before = sim.positions["Center.md"];
    let b_before = sim.positions["B.md"];

    // Drag A.md (index 1) to (col=80, row=30)
    sim.dragging_node = Some(1);
    sim.move_dragged_node(&graph, 80, 30);
    assert!(sim.drag_moved);
    assert!(sim.is_active());

    for _ in 0..15 {
        sim.step_physics(&graph);
    }

    // Focal node stays strictly pinned; unrelated node B stays strictly motionless!
    assert_eq!(sim.positions["Center.md"], center_before);
    assert_eq!(sim.positions["B.md"], b_before);

    // Release and settle to 0 energy
    sim.dragging_node = None;
    sim.drag_moved = false;
    for _ in 0..60 {
        sim.step_physics(&graph);
    }
    assert_eq!(sim.energy, 0.0);
    assert!(!sim.is_active());
}
