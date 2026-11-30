//! Center Canvas Mode B: Interactive Knowledge Graph View (`G` toggle).
//!
//! Renders a deterministic, rock-solid Force-Directed + Spiral Braille Canvas
//! (`ratatui::widgets::canvas::Canvas` with `Marker::Braille`) showing:
//! - Focal node (`◉ Note Title`) pinned at center & highlighted in iconic Obsidian purple `#a78bfa`
//! - 1-hop neighbors (`●`) arranged evenly on an inner ellipse
//! - Outer/secondary nodes (`○`) and unresolved ghost links (`◌`) distributed on a golden-angle Fermat spiral
//! - Liang-Barsky viewport-clipped Braille edges that stay crisp at every zoom level (`0.25x`..=`6.0x`)
//! - Smooth cursor-centered mouse wheel zoom, drag pan, elastic 1-hop node dragging, and clickable zoom HUD pills!

mod hud;
mod layout;
mod render;
mod sim;
#[cfg(test)]
mod tests;

pub use layout::{clip_line_unit_rect, compute_graph_layout};
pub use render::draw;
pub use sim::GraphSim;

pub const GRAPH_ZOOM_MIN: f64 = 0.25;
pub const GRAPH_ZOOM_MAX: f64 = 6.0;
pub const GRAPH_WHEEL_FACTOR: f64 = 1.15;
pub const GRAPH_LOW_ZOOM_THRESHOLD: f64 = 0.70;
pub const GRAPH_HIGH_ZOOM_THRESHOLD: f64 = 1.50;
