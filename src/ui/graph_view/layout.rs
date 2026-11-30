use std::{
    collections::HashMap,
    f64::consts::{FRAC_PI_2, PI, TAU},
};

use crate::models::{GraphData, GraphNode};

const MAX_RING1_NODES: usize = 10;

/// Clips a 2D line segment `(x1, y1) -> (x2, y2)` to the unit viewport `[0.0, 1.0] x [0.0, 1.0]`
/// using the Liang-Barsky parametric clipping algorithm.
///
/// Returns `None` if the segment lies entirely outside the unit rectangle or has non-finite coordinates.
pub fn clip_line_unit_rect(x1: f64, y1: f64, x2: f64, y2: f64) -> Option<(f64, f64, f64, f64)> {
    if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
        return None;
    }

    let dx = x2 - x1;
    let dy = y2 - y1;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;

    let checks = [
        (-dx, x1),      // x >= 0.0
        (dx, 1.0 - x1), // x <= 1.0
        (-dy, y1),      // y >= 0.0
        (dy, 1.0 - y1), // y <= 1.0
    ];

    for (p, q) in checks {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }

    if t0 > t1 {
        return None;
    }

    Some((
        (x1 + t0 * dx).clamp(0.0, 1.0),
        (y1 + t0 * dy).clamp(0.0, 1.0),
        (x1 + t1 * dx).clamp(0.0, 1.0),
        (y1 + t1 * dy).clamp(0.0, 1.0),
    ))
}

/// Deterministic sort order for graph nodes: focal first, then `(depth, Reverse(degree), id)`.
pub(super) fn sorted_graph_nodes(graph: &GraphData) -> Vec<&GraphNode> {
    let center_id = graph.center.as_deref();
    let mut sorted: Vec<&GraphNode> = graph.nodes.iter().collect();
    sorted.sort_by(|a, b| {
        let is_center_a = center_id == Some(a.id.as_str());
        let is_center_b = center_id == Some(b.id.as_str());
        let deg_a = a.in_degree + a.out_degree;
        let deg_b = b.in_degree + b.out_degree;
        (!is_center_a)
            .cmp(&!is_center_b)
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| deg_b.cmp(&deg_a))
            .then_with(|| a.id.cmp(&b.id))
    });
    sorted
}

/// Returns the deterministic focal/center node ID (`graph.center` in Local mode, or highest-degree hub in Global mode).
pub(super) fn focal_node_id(graph: &GraphData) -> Option<&str> {
    if let Some(center) = graph.center.as_deref() {
        if graph.nodes.iter().any(|n| n.id == center) {
            return Some(center);
        }
    }
    sorted_graph_nodes(graph).first().map(|n| n.id.as_str())
}

#[derive(Clone, Copy)]
struct RepParams {
    ideal: f64,
    cutoff: f64,
    cutoff_sq: f64,
}

#[inline(always)]
fn apply_repulsion(
    i: usize,
    j: usize,
    xs: &[f64],
    ys: &[f64],
    fx: &mut [f64],
    fy: &mut [f64],
    params: RepParams,
) {
    let dx = xs[i] - xs[j];
    let dy = (ys[i] - ys[j]) * 1.25;
    let dist_sq = dx * dx + dy * dy;
    if dist_sq >= params.cutoff_sq {
        return;
    }
    let dist = dist_sq.max(1e-5).sqrt();
    let overlap = 1.0 - dist / params.cutoff;
    let rep = (overlap * overlap * params.ideal * 0.45).min(0.032);
    let (ux, uy) = if dist > 1e-4 {
        (dx / dist, dy / dist)
    } else {
        let fallback_ang = ((i * 31 + j * 17) as f64) * 0.618;
        (fallback_ang.cos(), fallback_ang.sin())
    };
    let rx = ux * rep;
    let ry = uy * rep * 0.80;
    fx[i] += rx;
    fy[i] += ry;
    fx[j] -= rx;
    fy[j] -= ry;
}

/// Computes 100% deterministic, well-spaced 2D coordinates in `[0.08, 0.92] x [0.08, 0.92]`.
///
/// - Sorts nodes deterministically by `(is_not_center, depth, Reverse(degree), id)`
/// - Places the focal node (or top hub in Global mode) pinned at `(0.50, 0.50)`
/// - Places 1-hop neighbors evenly on an inner ellipse
/// - Distributes outer nodes across a uniform-area golden-angle Fermat spiral (no single-ring pileups!)
/// - Runs deterministic cooled short-range spring-repulsion relaxation with strict `[0.08, 0.92]` bounds
pub fn compute_graph_layout(graph: &GraphData) -> HashMap<String, (f64, f64)> {
    let n = graph.nodes.len();
    let mut pos: HashMap<String, (f64, f64)> = HashMap::with_capacity(n);
    if n == 0 {
        return pos;
    }

    let sorted = sorted_graph_nodes(graph);
    if n == 1 {
        pos.insert(sorted[0].id.clone(), (0.50, 0.50));
        return pos;
    }

    let (mut xs, mut ys) = seed_initial_positions(&sorted, graph.center.is_some());
    let edge_pairs = build_canonical_edges(graph, &sorted);
    relax_layout(&mut xs, &mut ys, &edge_pairs);

    for (idx, gn) in sorted.iter().enumerate() {
        pos.insert(gn.id.clone(), (xs[idx], ys[idx]));
    }
    pos
}

fn seed_initial_positions(sorted: &[&GraphNode], center_is_local: bool) -> (Vec<f64>, Vec<f64>) {
    let n = sorted.len();
    let mut xs = vec![0.50_f64; n];
    let mut ys = vec![0.50_f64; n];

    let mut ring1: Vec<usize> = Vec::new();
    let mut outer: Vec<usize> = Vec::new();
    for (idx, &node) in sorted.iter().enumerate().skip(1) {
        if (center_is_local && node.depth <= 1 && ring1.len() < MAX_RING1_NODES)
            || (!center_is_local && ring1.len() < 8)
        {
            ring1.push(idx);
        } else {
            outer.push(idx);
        }
    }

    // Inner ellipse for 1-hop / top-degree neighbors
    if !ring1.is_empty() {
        let r1_count = ring1.len() as f64;
        let rx = if outer.is_empty() { 0.32 } else { 0.21 };
        let ry = if outer.is_empty() { 0.30 } else { 0.20 };
        for (i, &node_idx) in ring1.iter().enumerate() {
            let angle = -FRAC_PI_2 + (i as f64 / r1_count) * TAU;
            xs[node_idx] = (0.50 + rx * angle.cos()).clamp(0.08, 0.92);
            ys[node_idx] = (0.50 + ry * angle.sin()).clamp(0.08, 0.92);
        }
    }

    // Uniform-area golden-angle Fermat spiral for outer nodes across [r_min, r_max]
    if !outer.is_empty() {
        let golden_angle = PI * (3.0 - 5.0_f64.sqrt());
        let r_min = if ring1.is_empty() { 0.16_f64 } else { 0.27_f64 };
        let r_max = 0.42_f64;
        let r_min_sq = r_min * r_min;
        let r_span_sq = r_max * r_max - r_min_sq;
        let m = outer.len() as f64;
        for (i, &node_idx) in outer.iter().enumerate() {
            let frac = (i as f64 + 0.5) / m;
            let r = (r_min_sq + r_span_sq * frac).sqrt();
            let theta = -FRAC_PI_2 + (i as f64 + 1.0) * golden_angle;
            xs[node_idx] = (0.50 + r * theta.cos()).clamp(0.08, 0.92);
            ys[node_idx] = (0.50 + r * 0.96 * theta.sin()).clamp(0.08, 0.92);
        }
    }

    (xs, ys)
}

fn build_canonical_edges(graph: &GraphData, sorted: &[&GraphNode]) -> Vec<(usize, usize)> {
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(sorted.len());
    for (idx, gn) in sorted.iter().enumerate() {
        id_to_idx.insert(gn.id.as_str(), idx);
    }

    let mut edge_pairs: Vec<(usize, usize)> = graph
        .edges
        .iter()
        .filter(|e| e.source != e.target)
        .filter_map(|e| {
            let &u = id_to_idx.get(e.source.as_str())?;
            let &v = id_to_idx.get(e.target.as_str())?;
            Some(if u < v { (u, v) } else { (v, u) })
        })
        .collect();
    edge_pairs.sort_unstable();
    edge_pairs.dedup();
    edge_pairs
}

fn relax_layout(xs: &mut [f64], ys: &mut [f64], edge_pairs: &[(usize, usize)]) {
    let n = xs.len();
    let ideal = (0.58 / (n as f64).sqrt()).clamp(0.10, 0.26);
    let rep_cutoff = ideal * 1.55;
    let rep_params = RepParams {
        ideal,
        cutoff: rep_cutoff,
        cutoff_sq: rep_cutoff * rep_cutoff,
    };

    let mut vx = vec![0.0_f64; n];
    let mut vy = vec![0.0_f64; n];
    let mut fx = vec![0.0_f64; n];
    let mut fy = vec![0.0_f64; n];

    // Uniform spatial grid for O(N) short-range repulsion when n > 64.
    // Because dy is scaled by 1.25, a pair can interact only if |dx| < rep_cutoff and |dy_raw| < rep_cutoff / 1.25.
    let use_grid = n > 64;
    let inv_cell_x = 1.0 / rep_cutoff;
    let inv_cell_y = 1.25 / rep_cutoff;
    let grid_w = (((0.84 * inv_cell_x).floor() as usize) + 1).max(1);
    let grid_h = (((0.84 * inv_cell_y).floor() as usize) + 1).max(1);
    let mut cell_head = if use_grid {
        vec![-1i32; grid_w * grid_h]
    } else {
        Vec::new()
    };
    let mut next_node = if use_grid { vec![-1i32; n] } else { Vec::new() };

    const ITERS: usize = 30;
    for iter in 0..ITERS {
        fx.fill(0.0);
        fy.fill(0.0);

        if !use_grid {
            for i in 0..n {
                for j in (i + 1)..n {
                    apply_repulsion(i, j, xs, ys, &mut fx, &mut fy, rep_params);
                }
            }
        } else {
            apply_grid_repulsion(
                xs,
                ys,
                &mut fx,
                &mut fy,
                rep_params,
                inv_cell_x,
                inv_cell_y,
                grid_w,
                grid_h,
                &mut cell_head,
                &mut next_node,
            );
        }

        // Gentle edge spring attraction toward adaptive ideal distance
        for &(u, v) in edge_pairs {
            let dx = xs[v] - xs[u];
            let dy = ys[v] - ys[u];
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let pull = ((dist - ideal) * 0.055).clamp(-0.018, 0.018);
            let efx = (dx / dist) * pull;
            let efy = (dy / dist) * pull;
            fx[u] += efx;
            fy[u] += efy;
            fx[v] -= efx;
            fy[v] -= efy;
        }

        let cool = 1.0 - (iter as f64 / ITERS as f64) * 0.72;
        let max_step = 0.028 * cool;
        for i in 1..n {
            let nvx = ((vx[i] + fx[i]) * 0.65).clamp(-max_step, max_step);
            let nvy = ((vy[i] + fy[i]) * 0.65).clamp(-max_step, max_step);
            vx[i] = nvx;
            vy[i] = nvy;
            xs[i] = (xs[i] + nvx).clamp(0.08, 0.92);
            ys[i] = (ys[i] + nvy).clamp(0.08, 0.92);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_grid_repulsion(
    xs: &[f64],
    ys: &[f64],
    fx: &mut [f64],
    fy: &mut [f64],
    rep_params: RepParams,
    inv_cell_x: f64,
    inv_cell_y: f64,
    grid_w: usize,
    grid_h: usize,
    cell_head: &mut [i32],
    next_node: &mut [i32],
) {
    let n = xs.len();
    cell_head.fill(-1);
    // Insert in reverse so each cell's linked list iterates in ascending node index order.
    for i in (0..n).rev() {
        let cx = (((xs[i] - 0.08) * inv_cell_x) as isize).clamp(0, grid_w as isize - 1) as usize;
        let cy = (((ys[i] - 0.08) * inv_cell_y) as isize).clamp(0, grid_h as isize - 1) as usize;
        let cell = cy * grid_w + cx;
        next_node[i] = cell_head[cell];
        cell_head[cell] = i as i32;
    }
    for i in 0..n {
        let cx = (((xs[i] - 0.08) * inv_cell_x) as isize).clamp(0, grid_w as isize - 1);
        let cy = (((ys[i] - 0.08) * inv_cell_y) as isize).clamp(0, grid_h as isize - 1);
        let min_ny = (cy - 1).max(0) as usize;
        let max_ny = (cy + 1).min(grid_h as isize - 1) as usize;
        let min_nx = (cx - 1).max(0) as usize;
        let max_nx = (cx + 1).min(grid_w as isize - 1) as usize;
        for ny in min_ny..=max_ny {
            let row_off = ny * grid_w;
            for nx in min_nx..=max_nx {
                let mut cur = cell_head[row_off + nx];
                while cur >= 0 {
                    let j = cur as usize;
                    if i < j {
                        apply_repulsion(i, j, xs, ys, fx, fy, rep_params);
                    }
                    cur = next_node[j];
                }
            }
        }
    }
}
