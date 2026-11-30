use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    f64::consts::{FRAC_PI_2, PI},
};

use ratatui::layout::Rect;

use crate::models::{GraphData, GraphNode};

use super::{
    layout::{compute_graph_layout, focal_node_id},
    GRAPH_ZOOM_MAX, GRAPH_ZOOM_MIN,
};

const SETTLE_FRAME_LIMIT: u16 = 45;

/// Lightweight live spring-physics & camera state for Interactive Knowledge Graph (`G`).
/// Rests at `energy == 0.0` (0% CPU, zero jitter) unless a node is actively dragged.
#[derive(Debug, Clone)]
pub struct GraphSim {
    pub positions: HashMap<String, (f64, f64)>,
    pub rest_positions: HashMap<String, (f64, f64)>,
    pub velocities: HashMap<String, (f64, f64)>,
    pub zoom: f64,
    pub pan_x: f64,
    pub pan_y: f64,
    pub dragging_node: Option<usize>,
    pub drag_started_selected: bool,
    pub drag_moved: bool,
    pub drag_anchor_id: Option<String>,
    pub focal_hub_id: Option<String>,
    pub panning: bool,
    pub last_mouse: Option<(u16, u16)>,
    pub hovered_node: Option<usize>,
    pub energy: f64,
    pub settle_frames: u16,
    pub canvas_area: Cell<Rect>,
    pub pane_area: Cell<Rect>,
    /// Tracks `Some(graph.center)` after the first sync so we distinguish initial sync
    /// (`None`) from Global scope (`Some(None)`) and Local scope (`Some(Some(id))`).
    last_scope_key: Option<Option<String>>,
}

impl Default for GraphSim {
    fn default() -> Self {
        Self {
            positions: HashMap::new(),
            rest_positions: HashMap::new(),
            velocities: HashMap::new(),
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            dragging_node: None,
            drag_started_selected: false,
            drag_moved: false,
            drag_anchor_id: None,
            focal_hub_id: None,
            panning: false,
            last_mouse: None,
            hovered_node: None,
            energy: 0.0,
            settle_frames: 0,
            canvas_area: Cell::new(Rect::default()),
            pane_area: Cell::new(Rect::default()),
            last_scope_key: None,
        }
    }
}

impl GraphSim {
    /// Only runs physics when a node is actively being dragged (`drag_moved == true`)
    /// or its direct 1-hop neighbors are gently settling immediately after a drag.
    /// Simple click/select never wakes physics.
    pub fn is_active(&self) -> bool {
        (self.dragging_node.is_some() && self.drag_moved)
            || (self.energy > 0.0012 && self.settle_frames < SETTLE_FRAME_LIMIT)
    }

    pub fn max_pan(&self) -> f64 {
        (self.zoom * 1.25).max(1.2)
    }

    /// Synchronizes layout with updated `GraphData`.
    ///
    /// - When `graph.center` changes (switching center note or toggling Local/Global scope),
    ///   recomputes a fresh deterministic layout and resets camera (`zoom = 1.0`, `pan = 0.0`).
    /// - When `graph.center` is unchanged (e.g. live inline editing or minor graph refresh),
    ///   preserves `zoom`, `pan_x`, `pan_y`, and all existing node positions, placing only
    ///   newly added nodes cleanly near their connected neighbor.
    pub fn sync_from_graph(&mut self, graph: &GraphData) {
        let scope_key = Some(graph.center.clone());
        let center_changed = self.last_scope_key != scope_key;

        if graph.nodes.is_empty() {
            self.clear_for_empty_graph(scope_key, center_changed);
            return;
        }

        if center_changed || self.positions.is_empty() {
            self.reseed_layout(graph, scope_key, center_changed);
            return;
        }

        // Same center & already positioned: preserve camera and existing node positions!
        let current_ids: HashSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
        self.positions
            .retain(|id, _| current_ids.contains(id.as_str()));
        self.rest_positions
            .retain(|id, _| current_ids.contains(id.as_str()));
        self.velocities
            .retain(|id, _| current_ids.contains(id.as_str()));
        if self
            .focal_hub_id
            .as_deref()
            .is_none_or(|id| !current_ids.contains(id))
        {
            self.focal_hub_id = focal_node_id(graph).map(String::from);
        }

        self.place_added_nodes(graph);

        if self.dragging_node.is_some_and(|i| i >= graph.nodes.len()) {
            self.dragging_node = None;
            self.drag_moved = false;
        }
        if self.hovered_node.is_some_and(|i| i >= graph.nodes.len()) {
            self.hovered_node = None;
        }
        if self
            .drag_anchor_id
            .as_deref()
            .is_some_and(|id| !current_ids.contains(id))
        {
            self.drag_anchor_id = None;
        }
    }

    fn clear_for_empty_graph(&mut self, scope_key: Option<Option<String>>, center_changed: bool) {
        self.last_scope_key = scope_key;
        self.positions.clear();
        self.rest_positions.clear();
        self.velocities.clear();
        self.focal_hub_id = None;
        self.dragging_node = None;
        self.drag_anchor_id = None;
        self.drag_moved = false;
        self.panning = false;
        self.hovered_node = None;
        self.energy = 0.0;
        self.settle_frames = 0;
        if center_changed {
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        }
    }

    fn reseed_layout(
        &mut self,
        graph: &GraphData,
        scope_key: Option<Option<String>>,
        reset_camera: bool,
    ) {
        self.last_scope_key = scope_key;
        let layout = compute_graph_layout(graph);
        self.focal_hub_id = focal_node_id(graph).map(String::from);
        self.positions = layout.clone();
        self.rest_positions = layout;
        self.velocities.clear();
        if reset_camera {
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        }
        self.dragging_node = None;
        self.drag_anchor_id = None;
        self.drag_moved = false;
        self.panning = false;
        self.hovered_node = None;
        self.energy = 0.0;
        self.settle_frames = 0;
    }

    fn place_added_nodes(&mut self, graph: &GraphData) {
        let mut new_nodes: Vec<&GraphNode> = graph
            .nodes
            .iter()
            .filter(|n| !self.positions.contains_key(&n.id))
            .collect();
        if new_nodes.is_empty() {
            return;
        }
        new_nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let golden_angle = PI * (3.0 - 5.0_f64.sqrt());
        let mut fallback_layout: Option<HashMap<String, (f64, f64)>> = None;

        for (slot_idx, node) in new_nodes.iter().enumerate() {
            let mut neighbor_ids: Vec<&str> = graph
                .edges
                .iter()
                .filter_map(|e| {
                    if e.source == node.id {
                        Some(e.target.as_str())
                    } else if e.target == node.id {
                        Some(e.source.as_str())
                    } else {
                        None
                    }
                })
                .filter(|nid| self.positions.contains_key(*nid))
                .collect();
            neighbor_ids.sort_unstable();
            neighbor_ids.dedup();

            let pos = if let Some(&anchor_nid) = neighbor_ids.first() {
                let (ax, ay) = self.positions[anchor_nid];
                let base_angle = if (ax - 0.5).abs() < 1e-4 && (ay - 0.5).abs() < 1e-4 {
                    -FRAC_PI_2
                } else {
                    (ay - 0.5).atan2(ax - 0.5)
                };
                let angle = base_angle + (slot_idx as f64 + 0.5) * golden_angle;
                let dist = 0.16;
                (
                    (ax + dist * angle.cos()).clamp(0.08, 0.92),
                    (ay + dist * 0.92 * angle.sin()).clamp(0.08, 0.92),
                )
            } else {
                let layout = fallback_layout.get_or_insert_with(|| compute_graph_layout(graph));
                layout.get(&node.id).copied().unwrap_or((0.5, 0.5))
            };
            self.positions.insert(node.id.clone(), pos);
            self.rest_positions.insert(node.id.clone(), pos);
        }
    }

    pub fn reset_view(&mut self, graph: &GraphData) {
        self.last_scope_key = Some(graph.center.clone());
        let layout = compute_graph_layout(graph);
        self.focal_hub_id = focal_node_id(graph).map(String::from);
        self.positions = layout.clone();
        self.rest_positions = layout;
        self.velocities.clear();
        self.zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.dragging_node = None;
        self.drag_anchor_id = None;
        self.drag_moved = false;
        self.panning = false;
        self.energy = 0.0;
        self.settle_frames = 0;
    }

    pub fn world_to_view(&self, wx: f64, wy: f64) -> (f64, f64) {
        (
            0.5 + (wx - 0.5) * self.zoom + self.pan_x,
            0.5 + (wy - 0.5) * self.zoom + self.pan_y,
        )
    }

    /// Exact unclamped inverse of `world_to_view` for a screen cell `(col, row)`.
    pub fn screen_to_world_raw(&self, col: u16, row: u16) -> Option<(f64, f64)> {
        let area = self.canvas_area.get();
        if area.width < 2 || area.height < 2 {
            return None;
        }
        let vx = (col as f64 - area.x as f64) / (area.width.saturating_sub(1) as f64);
        let vy = (row as f64 - area.y as f64) / (area.height.saturating_sub(1) as f64);
        let wx = 0.5 + (vx - 0.5 - self.pan_x) / self.zoom;
        let wy = 0.5 + (vy - 0.5 - self.pan_y) / self.zoom;
        Some((wx, wy))
    }

    /// Screen cell `(col, row)` mapped into clamped world coordinates for dragging a node.
    pub fn screen_to_world(&self, col: u16, row: u16) -> Option<(f64, f64)> {
        let (wx, wy) = self.screen_to_world_raw(col, row)?;
        Some((wx.clamp(0.04, 0.96), wy.clamp(0.06, 0.94)))
    }

    pub fn move_dragged_node(&mut self, graph: &GraphData, col: u16, row: u16) {
        let Some(idx) = self.dragging_node else {
            return;
        };
        let Some(node) = graph.nodes.get(idx) else {
            return;
        };
        if let Some((wx, wy)) = self.screen_to_world(col, row) {
            self.positions.insert(node.id.clone(), (wx, wy));
            self.rest_positions.insert(node.id.clone(), (wx, wy));
            self.velocities.insert(node.id.clone(), (0.0, 0.0));
            self.drag_anchor_id = Some(node.id.clone());
            self.drag_moved = true;
            self.energy = 0.02;
            self.settle_frames = 0;
        }
    }

    pub fn pan_by_screen_delta(&mut self, dcol: i32, drow: i32) {
        let area = self.canvas_area.get();
        if area.width < 2 || area.height < 2 {
            return;
        }
        let max_pan = self.max_pan();
        self.pan_x = (self.pan_x + (dcol as f64) / (area.width as f64)).clamp(-max_pan, max_pan);
        self.pan_y = (self.pan_y + (drow as f64) / (area.height as f64)).clamp(-max_pan, max_pan);
    }

    /// Zooms smoothly around the center of the current viewport, preserving whatever world point
    /// is centered on screen and clamping zoom to `[0.25, 6.0]`.
    pub fn zoom_by(&mut self, factor: f64) {
        let old_zoom = self.zoom;
        let new_zoom = (old_zoom * factor).clamp(GRAPH_ZOOM_MIN, GRAPH_ZOOM_MAX);
        if (new_zoom - old_zoom).abs() < 1e-12 {
            return;
        }
        let ratio = new_zoom / old_zoom;
        self.zoom = new_zoom;
        let max_pan = self.max_pan();
        self.pan_x = (self.pan_x * ratio).clamp(-max_pan, max_pan);
        self.pan_y = (self.pan_y * ratio).clamp(-max_pan, max_pan);
    }

    /// Cursor-centered zoom: keeps the world coordinate directly under screen cell `(col, row)`
    /// stationary on screen across zoom-in and zoom-out, clamping zoom to `[0.25, 6.0]`
    /// and pan dynamically to `[-max_pan, max_pan]` where `max_pan = (zoom * 1.25).max(1.2)`.
    pub fn zoom_at(&mut self, col: u16, row: u16, factor: f64) {
        let area = self.canvas_area.get();
        if area.width < 2 || area.height < 2 {
            self.zoom_by(factor);
            return;
        }

        let clamped_col = col.clamp(area.x, area.x + area.width.saturating_sub(1));
        let clamped_row = row.clamp(area.y, area.y + area.height.saturating_sub(1));
        let vx = (clamped_col - area.x) as f64 / (area.width.saturating_sub(1) as f64);
        let vy = (clamped_row - area.y) as f64 / (area.height.saturating_sub(1) as f64);

        let old_zoom = self.zoom;
        let new_zoom = (old_zoom * factor).clamp(GRAPH_ZOOM_MIN, GRAPH_ZOOM_MAX);
        if (new_zoom - old_zoom).abs() < 1e-12 {
            return;
        }

        // World point currently beneath (vx, vy)
        let wx = 0.5 + (vx - 0.5 - self.pan_x) / old_zoom;
        let wy = 0.5 + (vy - 0.5 - self.pan_y) / old_zoom;

        // Solve for new pan so world_to_view(wx, wy) == (vx, vy)
        self.zoom = new_zoom;
        let max_pan = self.max_pan();
        self.pan_x = (vx - 0.5 - (wx - 0.5) * new_zoom).clamp(-max_pan, max_pan);
        self.pan_y = (vy - 0.5 - (wy - 0.5) * new_zoom).clamp(-max_pan, max_pan);
    }

    /// Heavily damped elastic local adjustment triggered ONLY by actual node dragging.
    ///
    /// - Keeps non-neighbor nodes and the focal/center node strictly stationary (zero global collapse/drift).
    /// - Direct 1-hop neighbors of the dragged node gently flex with an elastic tether to their rest positions.
    pub fn step_physics(&mut self, graph: &GraphData) {
        if graph.nodes.is_empty() || !self.is_active() {
            self.energy = 0.0;
            return;
        }
        if self.positions.is_empty() {
            let layout = compute_graph_layout(graph);
            self.focal_hub_id = focal_node_id(graph).map(String::from);
            self.positions = layout.clone();
            self.rest_positions = layout;
        }

        let active_drag_id = if self.drag_moved {
            self.dragging_node
                .and_then(|idx| graph.nodes.get(idx))
                .map(|gn| gn.id.clone())
        } else {
            None
        };
        let Some(anchor_id) = active_drag_id
            .as_deref()
            .or(self.drag_anchor_id.as_deref())
            .map(str::to_string)
        else {
            self.velocities.clear();
            self.energy = 0.0;
            return;
        };

        if active_drag_id.is_none() {
            self.settle_frames = self.settle_frames.saturating_add(1);
            if self.settle_frames >= SETTLE_FRAME_LIMIT {
                self.velocities.clear();
                self.energy = 0.0;
                self.drag_anchor_id = None;
                return;
            }
        } else {
            self.settle_frames = 0;
        }

        let Some(&(ax, ay)) = self.positions.get(&anchor_id) else {
            self.energy = 0.0;
            self.drag_anchor_id = None;
            return;
        };

        let pinned_focal = graph.center.as_deref().or(self.focal_hub_id.as_deref());
        let neighbors = collect_drag_neighbors(graph, &anchor_id, pinned_focal);
        if neighbors.is_empty() {
            self.velocities.clear();
            self.energy = 0.0;
            if active_drag_id.is_none() {
                self.drag_anchor_id = None;
            }
            return;
        }

        let max_speed = self.step_neighbor_springs(&neighbors, ax, ay);
        if active_drag_id.is_some() {
            self.energy = max_speed.max(0.006);
        } else if max_speed <= 0.0012 {
            self.velocities.clear();
            self.energy = 0.0;
            self.drag_anchor_id = None;
        } else {
            self.energy = max_speed;
        }
    }

    fn step_neighbor_springs(&mut self, neighbors: &[&str], ax: f64, ay: f64) -> f64 {
        let all_positions: Vec<(&str, (f64, f64))> = {
            let mut v: Vec<(&str, (f64, f64))> = self
                .positions
                .iter()
                .map(|(k, &p)| (k.as_str(), p))
                .collect();
            v.sort_by(|a, b| a.0.cmp(b.0));
            v
        };

        type NodeKinematics = (String, (f64, f64), (f64, f64));
        let mut max_speed = 0.0_f64;
        let mut next_updates: Vec<NodeKinematics> = Vec::with_capacity(neighbors.len());

        for &nid in neighbors {
            let Some(&(px, py)) = self.positions.get(nid) else {
                continue;
            };
            let (rx, ry) = self.rest_positions.get(nid).copied().unwrap_or((px, py));

            // 1. Elastic tether toward rest position (prevents collapse or runaway drift)
            let mut fx = (rx - px) * 0.14;
            let mut fy = (ry - py) * 0.14;

            // 2. Gentle spring toward the dragged node along the shared edge
            let dx = ax - px;
            let dy = ay - py;
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let ideal = 0.24;
            let pull = ((dist - ideal) * 0.055).clamp(-0.014, 0.014);
            fx += (dx / dist) * pull;
            fy += (dy / dist) * pull;

            // 3. Soft short-range repulsion so neighbors don't land directly on top of another node
            for &(other_id, (ox, oy)) in &all_positions {
                if other_id == nid {
                    continue;
                }
                let rdx = px - ox;
                let rdy = (py - oy) * 1.25;
                let dist_sq = rdx * rdx + rdy * rdy;
                if dist_sq >= 0.0196 {
                    continue;
                }
                let rdist = dist_sq.max(0.0025).sqrt();
                let rep = (0.00025 / dist_sq.max(0.004)).min(0.008);
                fx += (rdx / rdist) * rep;
                fy += (rdy / rdist) * rep * 0.80;
            }

            let (vx0, vy0) = self.velocities.get(nid).copied().unwrap_or((0.0, 0.0));
            let vx = ((vx0 + fx) * 0.58).clamp(-0.014, 0.014);
            let vy = ((vy0 + fy) * 0.58).clamp(-0.014, 0.014);
            let speed = (vx * vx + vy * vy).sqrt();
            if speed > max_speed {
                max_speed = speed;
            }

            let nx = (px + vx).clamp(0.05, 0.95);
            let ny = (py + vy).clamp(0.07, 0.93);
            next_updates.push((nid.to_string(), (nx, ny), (vx, vy)));
        }

        for (id, pos, vel) in next_updates {
            self.positions.insert(id.clone(), pos);
            self.velocities.insert(id, vel);
        }
        max_speed
    }
}

fn collect_drag_neighbors<'a>(
    graph: &'a GraphData,
    anchor_id: &str,
    pinned_focal: Option<&str>,
) -> Vec<&'a str> {
    let mut neighbors: Vec<&str> = graph
        .edges
        .iter()
        .filter_map(|e| {
            if e.source == anchor_id {
                Some(e.target.as_str())
            } else if e.target == anchor_id {
                Some(e.source.as_str())
            } else {
                None
            }
        })
        .filter(|&nid| nid != anchor_id && pinned_focal != Some(nid))
        .collect();
    neighbors.sort_unstable();
    neighbors.dedup();
    neighbors
}
