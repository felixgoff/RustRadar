//! Subdivision for the globe (S1.24; doc 01 §2): deck.gl's `GlobeView({ resolution: 5 })` cuts
//! what it draws so that no edge spans more than 5 degrees, and so must we, or straight edges
//! would cut through the sphere instead of following it: polygon fills through
//! [`super::grid_cut::cut_polygon_by_grid`] with `grid_resolution` 5 and `edge_types`, as deck's
//! SolidPolygonLayer does, then [`super::earcut::earcut`] per part; paths through
//! [`super::grid_cut::cut_polyline_by_grid`] with `grid_resolution` 5, as deck's PathLayer does.

/// deck.gl's globe tessellation step, degrees (`GlobeView({ resolution: 5 })`, G:3687).
pub const GLOBE_RESOLUTION_DEG: f64 = 5.0;
