// lib/deck.wgsl: deck.gl 9.4 shader helpers its point, path and text layers share (`circle.wgsl`,
// `icon.wgsl`, `path.wgsl`, `text.wgsl`, and the realistic map's paths in `ground.wgsl` and
// `overlay.wgsl`). Includes lib/project.wgsl.
//!include lib/project.wgsl

// deck's `UNIT`
const UNIT_COMMON: u32 = 0u;
const UNIT_METERS: u32 = 1u;
const UNIT_PIXELS: u32 = 2u;

// deck's `SMOOTH_EDGE_RADIUS` (shaderlib/misc/geometry), CSS pixels
const SMOOTH_EDGE_RADIUS: f32 = 0.5;

// `smoothedge(edge, x)`
fn smoothedge(edge: f32, x: f32) -> f32 {
    return smoothstep(edge - SMOOTH_EDGE_RADIUS, edge + SMOOTH_EDGE_RADIUS, x);
}

// -(float(flag) * 2. - 1.)
fn flip_if_true(flag: bool) -> f32 {
    return select(1.0, -1.0, flag);
}

// `project_size_to_pixel(size, unit)`; deck's `project_size()` factor is 1 on the globe and on the
// flat map above zoom 12 (its auto-offset mode): metres use the view centre's scale.
fn project_size_to_pixel(size: f32, unit: u32) -> f32 {
    if (unit == UNIT_METERS) {
        return size * globals.centre.z * globals.pixels_per_unit;
    }
    if (unit == UNIT_COMMON) {
        return size * globals.pixels_per_unit;
    }
    return size;
}
