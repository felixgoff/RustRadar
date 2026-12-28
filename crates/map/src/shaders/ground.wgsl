//!include lib/seen_ground.wgsl
//!include lib/deck.wgsl
// ground.wgsl: the realistic map's ground (doc 04 §6.8; `realistic-ground.ts`'s `GroundExtension`,
// `RG:463-624`): areas and lines in Streets GL's ground textures, procedural water and fields,
// snow, wetness and, far out, the Earth's own colours, lit by `lib/rlight.wgsl`. The Rust side is
// `layers::ground` (the pipelines, the surface table, the textures); the tiles' geometry is
// `scene::tess::ground`.
//
// Entry points: `vs_area`/`fs_area` for filled areas (deck's SolidPolygonLayer: the ground-land
// rectangle, the tiles' polygons; `vs_platform`/`fs_area` for extruded ones whose sides face their
// own way, the platforms), `vs_line`/`fs_line` for lines (deck's PathLayer with widths in
// metres, round joints and caps, `geometry.uv` for the textures laid along a line; GLSL's
// `RL_LINE`: a line's sides lie a way out from its middle, and lines take no town lights),
// `vs_strip`/`fs_strip` for those of them a few dots wide on the flat map.
//
// What differs from the GLSL, and why (doc 04 §16.2):
// - a feature's paint arrives as explicit integers, tint and surface id (`Uint8x4`, flat), not as
//   a colour whose alpha is 255 less the id; an id of 42 or more draws nothing (alpha 0), as there;
// - the surface table (`GS_LAYER`, `GS_METRES`, …) is a uniform the Rust side fills from
//   `scene::ground`'s `SURFACES`, two rows a surface;
// - WGSL takes derivatives only in uniform control flow, and the GLSL samples its textures and calls
//   `rl_cells` inside branches on the surface. So every derivative is taken first, of `rl_t`,
//   `rl_c` and the line's `uv`, and what the GLSL differentiates is scaled from them: `rl_cells(k·t)`
//   is `k·rl_cells(t)` for the constant scales `k` it uses, and a texture is sampled with
//   `textureSampleGrad` at the derivatives of its coordinates (the scale, a field's rotation and the
//   picture's turned `v` applied to them). Where a field's rotation changes between neighbouring
//   pixels (its edge) the GLSL's implicit derivatives jump and pick a blurred level for a pixel; here
//   they do not. The Earth's pictures are sampled before any branch;
// - `textureLod(arr, vec3(0.5, 0.5, layer), 16.0)` (a layer's mean colour) is `textureSampleLevel`
//   at level 16, clamped to the last level as there;
// - the global `rl_glint` is `rl_shade`'s last parameter; `mat2(…)` is `mat2x2` (column-major in
//   both).

const SURFACE_COUNT: u32 = 42u;
// Out of view, for an area with no surface: a `discard` in `fs_area` would have the GPU colour every
// area under the one seen.
const NOWHERE: vec4<f32> = vec4<f32>(2.0, 2.0, 2.0, 1.0);
const FARMLAND: u32 = 3u;
const FIELD: u32 = 17u;
const CROP: u32 = 21u;
const PISTE: u32 = 22u;
const ICE: u32 = 14u;
const GRASS: u32 = 4u;
// `scene::ground::LAND`, and how far the grass and the unmapped land are drawn to one another
const OLIVE: vec3<f32> = vec3<f32>(96.0, 98.0, 62.0) / 255.0;
const GRASS_DRIFT: f32 = 0.65;
// The crops' colours (linear) in the middle of January, March, May, July, September and November,
// for each `scene::crop_fields::kind_of`.
const CROPS: array<vec3<f32>, 36> = array<vec3<f32>, 36>(
    // grain sown in the autumn: green over the winter, ripe in July, then ploughed
    vec3<f32>(0.08, 0.09, 0.04), vec3<f32>(0.08, 0.11, 0.04), vec3<f32>(0.06, 0.14, 0.03),
    vec3<f32>(0.36, 0.26, 0.10), vec3<f32>(0.17, 0.13, 0.08), vec3<f32>(0.09, 0.10, 0.045),
    // other grain: bare soil until May, ripe in August, stubble
    vec3<f32>(0.12, 0.09, 0.06), vec3<f32>(0.12, 0.09, 0.06), vec3<f32>(0.11, 0.12, 0.05),
    vec3<f32>(0.24, 0.24, 0.09), vec3<f32>(0.27, 0.21, 0.12), vec3<f32>(0.13, 0.10, 0.065),
    // oilseed: in flower in May
    vec3<f32>(0.07, 0.10, 0.04), vec3<f32>(0.08, 0.12, 0.04), vec3<f32>(0.55, 0.46, 0.03),
    vec3<f32>(0.16, 0.17, 0.07), vec3<f32>(0.20, 0.16, 0.09), vec3<f32>(0.07, 0.11, 0.04),
    // grass
    vec3<f32>(0.11, 0.12, 0.05), vec3<f32>(0.10, 0.12, 0.045), vec3<f32>(0.07, 0.15, 0.035),
    vec3<f32>(0.11, 0.16, 0.05), vec3<f32>(0.09, 0.15, 0.045), vec3<f32>(0.10, 0.13, 0.05),
    // crops in rows: soil until they close in June
    vec3<f32>(0.12, 0.09, 0.06), vec3<f32>(0.12, 0.09, 0.06), vec3<f32>(0.13, 0.105, 0.065),
    vec3<f32>(0.05, 0.12, 0.03), vec3<f32>(0.06, 0.11, 0.03), vec3<f32>(0.13, 0.10, 0.065),
    // fallow
    vec3<f32>(0.15, 0.13, 0.08), vec3<f32>(0.15, 0.13, 0.08), vec3<f32>(0.11, 0.14, 0.05),
    vec3<f32>(0.19, 0.18, 0.09), vec3<f32>(0.19, 0.16, 0.09), vec3<f32>(0.15, 0.13, 0.08),
);
// the sea's ice under its snow
const ICE_COLOUR: vec3<f32> = vec3<f32>(0.62, 0.68, 0.74);
const UP: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);
const LUM: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
// At night (the port's own): what is paved takes a little of the towns' light besides the sky's,
// so roads and aprons read a few levels over the grass (`layers::ground::twin::PAVED_NIGHT_LIGHT`)
const PAVED_NIGHT_LIGHT: vec3<f32> = vec3<f32>(0.026, 0.026, 0.029);
// (as if it were at least this pale: dark asphalt too catches the towns' light)
const PAVED_NIGHT_FLOOR: f32 = 0.14;
// The towns' roads from up high at night, on the zoomed-out ground (no street lamps there), more
// where the Black Marble has a town; its built land glows by `built_lights`.
const ROAD_GLOW: f32 = 0.3;

// `layers::ground::GroundUniform`.
struct Ground {
    // per surface id two rows: (GS_LAYER, GS_METRES, GS_ROUGH, GS_SNOW) and
    // (GS_PAVED, GS_FLAT_R, GS_FLAT_G, GS_FLAT_B)
    surfaces: array<vec4<f32>, 84>,
    // the lines' widthMinPixels and widthMaxPixels; the rest unused
    line: vec4<f32>,
}

@group(3) @binding(0) var<uniform> ground: Ground;
// rground_color (sRGB) and rground_normal: the ground's texture arrays (doc 04 §5.2)
@group(3) @binding(1) var ground_color: texture_2d_array<f32>;
@group(3) @binding(2) var ground_normal: texture_2d_array<f32>;
// rground_water, rground_earth (sRGB; alpha 0 until loaded), rground_night (sRGB)
@group(3) @binding(3) var water_normal: texture_2d<f32>;
@group(3) @binding(4) var earth_color: texture_2d<f32>;
@group(3) @binding(5) var earth_night: texture_2d<f32>;
// repeat both ways (the ground's arrays, the water); round the world, not over the poles (the Earth)
@group(3) @binding(6) var repeat_sampler: sampler;
@group(3) @binding(7) var globe_sampler: sampler;
// where snow lies (red) and the sea is frozen (green), from the North Pole to the equator (no more south
// of it: the last row is bare)
@group(3) @binding(8) var snow_map: texture_2d<f32>;
// how much greener the land is than in July, the Earth's picture's month (red, 128 as green), and how dry
// (green), the world over (`layers::ground::Plants`)
@group(3) @binding(9) var plant_map: texture_2d<f32>;

struct GroundOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`, `rl_sun`, `rl_t`, `rl_c`
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    // `rg_e`: where it is on the pictures of the Earth
    @location(4) e: vec2<f32>,
    // tint (0–255) and surface id
    @location(5) @interpolate(flat) paint: vec4<u32>,
    // `rg_wall`: an extruded area's side's normal, else 0
    @location(6) wall: vec3<f32>,
    // lines: deck's `geometry.uv` (`vPathPosition`), the corner's offset and the segment's length
    // in half widths (`vCornerOffset`, `vPathLength`); 0 for areas
    @location(7) uv: vec2<f32>,
    @location(8) corner_offset: vec2<f32>,
    @location(9) path_length: f32,
    // the 3D track's (`vs_track`, `vs_sleeper`): how much of it is drawn here, 1 near the camera
    // to 0 far from it; 0 elsewhere (unread)
    @location(10) fade: f32,
}

// ------------------------------------------------------------------ areas

@vertex
fn vs_area(@location(0) position: vec3<f32>, @location(1) paint: vec4<u32>) -> GroundOut {
    let p = project_local(position);
    let d = local_offset(position.xy);
    let rl = rl_vertex(p.rel, rl_mercator(d));
    var out: GroundOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.e = earth_place(d);
    out.paint = paint;
    out.wall = vec3<f32>(0.0);
    out.uv = vec2<f32>(0.0);
    out.corner_offset = vec2<f32>(0.0);
    out.path_length = 0.0;
    if (paint.w >= SURFACE_COUNT) {
        out.clip = NOWHERE;
    }
    return out;
}

// A station's platform standing up (item R9, `layers::ground::rails`; `railGroundLayers`' extruded
// SolidPolygonLayer, `material: false`): an area whose sides face their own way. deck sets
// `rg_wall = geometry.normal` on a side's vertices (`IS_SIDE_VERTEX`) and leaves it 0 on the top;
// here a side's normal is level (east, north) and the top's up, so its level part is `rg_wall`.
// On the 3D terrain each vertex stands on the ground under it (`ground`, metres; 0 at sea level:
// deck's offset mode for an extruded layer, item G3).
@vertex
fn vs_platform(@location(0) position: vec3<f32>, @location(1) paint: vec4<u32>, @location(2) normal: vec3<f32>, @location(3) ground: f32) -> GroundOut {
    let p = project_local(position + vec3<f32>(0.0, 0.0, ground));
    let d = local_offset(position.xy);
    let rl = rl_vertex(p.rel, rl_mercator(d));
    var out: GroundOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.e = earth_place(d);
    out.paint = paint;
    out.wall = vec3<f32>(normal.xy, 0.0);
    out.uv = vec2<f32>(0.0);
    out.corner_offset = vec2<f32>(0.0);
    out.path_length = 0.0;
    if (paint.w >= SURFACE_COUNT) {
        out.clip = NOWHERE;
    }
    return out;
}

// ------------------------------------------------------------------ the track in 3D

// The railway's track in 3D close in (item R13; `scene::track`, `layers::ground::rails`): its
// ballast bed, rails and sleepers, in the ground's own surfaces, each vertex on its base (a
// bridge's deck, or on the 3D terrain the ground under it). It is drawn in full to
// TRACK_FULL_M from the camera and dissolves away by TRACK_GONE_M (a screen door: the flat track
// under it shows through), so there is no edge where it starts.
const TRACK_FULL_M: f32 = 700.0;
const TRACK_GONE_M: f32 = 1050.0;

fn track_vertex(local: vec3<f32>, paint: vec4<u32>, normal: vec3<f32>) -> GroundOut {
    let p = project_local(local);
    let d = local_offset(local.xy);
    let rl = rl_vertex(p.rel, rl_mercator(d));
    var out: GroundOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.e = earth_place(d);
    out.paint = paint;
    // a face that is not level lights by its own facing; a level one by its texture's
    out.wall = select(vec3<f32>(0.0), normal, normal.z < 0.999);
    let metres = length(p.rel - globals.camera_render) / globals.centre.z;
    out.fade = 1.0 - smoothstep(TRACK_FULL_M, TRACK_GONE_M, metres);
    return out;
}

// The bed and the rails: `position` metres over the vertex's `base`.
@vertex
fn vs_track(@location(0) position: vec3<f32>, @location(1) paint: vec4<u32>, @location(2) normal: vec3<f32>, @location(3) base: f32) -> GroundOut {
    return track_vertex(position + vec3<f32>(0.0, 0.0, base), paint, normal);
}

// A sleeper: the box's corner (metres along the track, across it to the left, up) placed at the
// instance's middle `at`, turned to its way `dir` (tile units per metre along the track).
@vertex
fn vs_sleeper(
    @location(0) corner: vec3<f32>,
    @location(1) paint: vec4<u32>,
    @location(2) normal: vec3<f32>,
    @location(3) base: f32,
    @location(4) at: vec2<f32>,
    @location(5) dir: vec2<f32>,
) -> GroundOut {
    // left of the way: a quarter turn in east and north (v runs south)
    let left = vec2<f32>(dir.y, -dir.x);
    let uv = at + dir * corner.x + left * corner.y;
    let along = normalize(vec2<f32>(dir.x, -dir.y));
    let across = vec2<f32>(-along.y, along.x);
    let n = vec3<f32>(along * normal.x + across * normal.y, normal.z);
    return track_vertex(vec3<f32>(uv, corner.z + base), paint, n);
}

// An interleaved gradient noise per pixel, 0 to 1: the screen door's threshold.
fn track_door(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(floor(p), vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_track(g: GroundOut) -> @location(0) vec4<f32> {
    let colour = ground_colour(g, true);
    if (g.fade <= track_door(g.clip.xy)) {
        discard;
    }
    return colour;
}

// ------------------------------------------------------------------ the water's stencil

// `vs_water`/`fs_water`: a tile's areas again, at night, the water alone (a surface whose layer is
// −1), writing no colour: its pipeline sets the stencil's water bit where they cover
// (`state::WATER_STENCIL`, `layers::ground::city`), for the lights' reflections on it
// (`glow.wgsl`'s `vs_reflect`). Any other area is a triangle of no size, off the screen.
struct WaterOut {
    @builtin(position) clip: vec4<f32>,
}

@vertex
fn vs_water(@location(0) position: vec3<f32>, @location(1) paint: vec4<u32>) -> WaterOut {
    var out: WaterOut;
    let id = paint.w;
    if (id >= SURFACE_COUNT || ground.surfaces[2u * id].x >= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    out.clip = project_local(position).clip;
    return out;
}

@fragment
fn fs_water() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

// ------------------------------------------------------------------ lines

const EPSILON: f32 = 0.001;
// `scene::geom::path::PathSegment::types`
const START_CAP: u32 = 1u;
const END_CAP: u32 = 2u;

// `scene::geom::path::PathSegment`, as far as the ground reads it (no dashes)
struct Segment {
    @location(1) left: vec3<f32>,
    @location(2) start: vec3<f32>,
    @location(3) end: vec3<f32>,
    @location(4) right: vec3<f32>,
    @location(5) width: f32,
    @location(6) paint: vec4<u32>,
    @location(7) types: u32,
}

// Half a line's width at the view's centre, common units (`project_size_to_pixel(width, UNIT.meters)`).
fn half_width(segment: Segment) -> f32 {
    // (a terrain cover pass is squeezed onto the hills: its hairlines twice as wide, or they fade)
    let min_pixels = ground.line.x * select(1.0, 2.0, globals.mercator.y > 0.5);
    return 0.5 * clamp(segment.width * globals.centre.z * globals.pixels_per_unit, min_pixels, ground.line.y) / globals.pixels_per_unit;
}

// A line's vertex at `rel`, `m` its place for the light (`rl_vertex`), its middle `d` from the view's centre.
fn line_vertex(rel: vec3<f32>, m: vec2<f32>, d: vec2<f32>, paint: vec4<u32>) -> GroundOut {
    let rl = rl_vertex(rel, m);
    var out: GroundOut;
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.e = earth_place(d);
    out.paint = paint;
    return out;
}

// deck 9.4's `path-layer-vertex.glsl` (not billboarded, no dashes, no antialiasing) with the
// ground's props: `widthUnits: "meters"`, `widthScale` 1, `widthMinPixels` and `widthMaxPixels`
// from the uniform, `jointRounded` and `capRounded`; worked out as `shaders/path.wgsl` does (the
// offsets in the plane of east and north at the point).
@vertex
fn vs_line(@location(0) corner: vec2<f32>, segment: Segment) -> GroundOut {
    // corner.x: 0 at the segment's start, 1 at its end; corner.y: −1 or 1 the side, 0 the joint
    let is_end = corner.x > 0.0;
    let side_of_path = corner.y;
    let is_joint = select(0.0, 1.0, side_of_path == 0.0);
    let prev_local = select(segment.left, segment.start, is_end);
    let curr_local = select(segment.start, segment.end, is_end);
    let next_local = select(segment.end, segment.right, is_end);

    let curr_position = project_local(curr_local).rel;
    let width = half_width(segment);

    // getLineJoinOffset (the flat map's plane is the tile's own: the neighbours need no projecting)
    let half_widths = vec2<f32>(frame.scale, -frame.scale) / width;
    var delta_a = (curr_local.xy - prev_local.xy) * half_widths;
    var delta_b = (next_local.xy - curr_local.xy) * half_widths;
    if (globals.mode != MODE_FLAT) {
        let rotation = local_basis(curr_local.xy);
        delta_a = ((curr_position - project_local(prev_local).rel) * rotation).xy / width;
        delta_b = ((project_local(next_local).rel - curr_position) * rotation).xy / width;
    }
    let len_a = length(delta_a);
    let len_b = length(delta_b);
    let dir_a = delta_a / max(len_a, 1e-20);
    let dir_b = delta_b / max(len_b, 1e-20);
    let perp_a = vec2<f32>(-dir_a.y, dir_a.x);
    let perp_b = vec2<f32>(-dir_b.y, dir_b.x);
    var tangent = dir_a + dir_b;
    tangent = select(perp_a, normalize(tangent), length(tangent) > 0.0);
    let miter_vec = vec2<f32>(-tangent.y, tangent.x);
    let dir = select(dir_b, dir_a, is_end);
    let perp = select(perp_b, perp_a, is_end);
    let l = select(len_b, len_a, is_end);

    let sin_half_a = abs(dot(miter_vec, perp));
    let cos_half_a = abs(dot(dir_a, miter_vec));
    let turn_direction = flip_if_true(dir_a.x * dir_b.y >= dir_a.y * dir_b.x);
    let corner_position = side_of_path * turn_direction;

    var miter_size = 1.0 / max(sin_half_a, EPSILON);
    if (corner_position < 0.0) {
        miter_size = min(miter_size, max(len_a, len_b) / max(cos_half_a, EPSILON));
    }
    var offset_vec = select(miter_vec * miter_size, perp, corner_position >= 0.5)
        * (side_of_path + is_joint * turn_direction);

    let is_start_cap = len_a == 0.0 || (!is_end && (segment.types & START_CAP) != 0u);
    let is_end_cap = len_b == 0.0 || (is_end && (segment.types & END_CAP) != 0u);
    if (is_start_cap || is_end_cap) {
        // capType 1 (round)
        offset_vec = mix(perp * side_of_path, dir * 4.0 * flip_if_true(is_start_cap), is_joint);
    }

    let offset_from_start_of_path = offset_vec + delta_a * select(0.0, 1.0, is_end);
    // the vertex's offset east and north (common units), and in the render frame
    let side = offset_vec * width;
    var rel = curr_position + vec3<f32>(side, 0.0);

    // the light's terms where the vertex is (on the globe: its middle's place, out across the
    // line's width; on the flat map: its own place)
    let d = local_offset(curr_local.xy);
    var m = rel.xy;
    if (globals.mode != MODE_FLAT) {
        rel = curr_position + local_basis(curr_local.xy) * vec3<f32>(side, 0.0);
        m = rl_mercator(d) + rl_line_side(d, side / globals.centre.z);
    }

    var out = line_vertex(rel, m, d, segment.paint);
    // vPathPosition (no dashes): across −1 to 1, along from the segment's start in half widths
    out.uv = vec2<f32>(dot(offset_from_start_of_path, perp), dot(offset_from_start_of_path, dir));
    out.corner_offset = offset_vec;
    out.path_length = l;
    return out;
}

// A line's piece as one plain strip, on the flat map where the line is a few dots wide
// (`layers::ground::STRIP_DOTS`): two triangles, its sides out to where they meet the next piece's
// (past a sharp bend its own square end), an open end as much further as a round one covers.
// Nothing is cut from it (`fs_strip`): a `discard` has the GPU colour all the ground beneath as well.
@vertex
fn vs_strip(@location(0) corner: vec2<f32>, segment: Segment) -> GroundOut {
    let is_end = corner.x > 0.0;
    let at = select(segment.start, segment.end, is_end);
    let width = half_width(segment);
    // the ways to here and on from here, half widths east and north
    let half_widths = vec2<f32>(frame.scale, -frame.scale) / width;
    let here = (at.xy - select(segment.left.xy, segment.start.xy, is_end)) * half_widths;
    let on = (select(segment.end.xy, segment.right.xy, is_end) - at.xy) * half_widths;
    let own = select(on, here, is_end);
    let next = select(here, on, is_end);
    let l = length(own);
    let next_l = length(next);
    let dir = own / max(l, 1e-20);
    var offset = vec2<f32>(-dir.y, dir.x) * corner.y;
    let middle = dir + next / max(next_l, 1e-20);
    if (next_l == 0.0 || (segment.types & select(START_CAP, END_CAP, is_end)) != 0u) {
        offset += dir * select(-0.785, 0.785, is_end);
    } else if (dot(middle, middle) > 1.8) {
        offset = vec2<f32>(-middle.y, middle.x) * (2.0 * corner.y / dot(middle, middle));
    }
    let d = local_offset(at.xy);
    let rel = flat_rel(d, at.z + frame.z_offset) + vec3<f32>(offset * width, 0.0);
    var out = line_vertex(rel, rel.xy, d, segment.paint);
    out.uv = vec2<f32>(corner.y, dot(offset, dir) + select(0.0, l, is_end));
    return out;
}

// ------------------------------------------------------------------ the surfaces

// a layer's mean colour (the texture's last level)
fn mean_colour(layer: f32) -> vec3<f32> {
    return textureSampleLevel(ground_color, repeat_sampler, vec2<f32>(0.5, 0.5), i32(layer), 16.0).rgb;
}

// How much of a low sun's sheen the land shows: blades and grit shade each other, so far less than
// a smooth sheet as rough (`layers::ground::twin::LAND_GLINT`).
const LAND_GLINT: f32 = 0.2;

// The land's colours as they look from up high: everything a little greyer, and the greens
// (Streets GL's grass and leaves are a spring green) muted towards olive and dry grass, at the
// same brightness (`layers::ground::twin::natural`).
fn natural(c: vec3<f32>) -> vec3<f32> {
    let l = dot(c, LUM);
    // (by day alone, a little greyer and without the yellow)
    let day = rlight.tone.x;
    let muted = mix(vec3<f32>(l), c, mix(0.85, 0.72, day));
    let green = smoothstep(0.0, 0.5, (muted.g - max(muted.r, muted.b)) / max(l, 1e-4));
    return muted * mix(vec3<f32>(1.0), mix(vec3<f32>(1.15, 0.97, 0.8), vec3<f32>(0.92, 1.0, 0.95), day), green);
}

// Dry grass, and what is greener than it was.
const STRAW: vec3<f32> = vec3<f32>(0.33, 0.25, 0.12);
const LUSH: vec3<f32> = vec3<f32>(0.10, 0.17, 0.045);

// `c` as far towards `other` as `share` says, `light` times as light as it was.
fn towards(c: vec3<f32>, other: vec3<f32>, light: f32, share: f32) -> vec3<f32> {
    return mix(c, other * (light * dot(c, LUM) / dot(other, LUM)), share);
}

// How far the surface `id` of `tint` turns to straw in a drought: a lawn or park, often watered, less
// than a meadow or a heath, a wood not at all but scrub (`scene::ground::area`).
fn dries_of(id: u32, tint: vec3<u32>) -> f32 {
    let plain = tint.b == 255u;
    if (id == FARMLAND || id == FIELD) {
        return 0.75;
    }
    if (id == GRASS || id == 1u) {
        return select(0.75, 0.38, plain || id == 1u);
    }
    return select(0.0, 0.6, id == 2u && !plain);
}

// The nearest field's point so far (`near`: its square, and how far off it is, squared) against the one
// in square `o`, 0.1 or more inside its sides: not worked out where even that would be farther.
fn nearer_field(p: vec2<f32>, o: vec2<f32>, near: vec3<f32>) -> vec3<f32> {
    let least = max(max(o + 0.1 - p, p - o - 0.9), vec2<f32>(0.0));
    if (dot(least, least) >= near.z) {
        return near;
    }
    let q = o + 0.1 + 0.8 * vec2<f32>(rl_hash(o, 40.0), rl_hash(o + 17.0, 40.0));
    let dist = dot(p - q, p - q);
    return select(near, vec3<f32>(o, dist), dist < near.z);
}

// `fs:DECKGL_FILTER_COLOR`: the colour of the ground of `g`, an area's or a line's (`line`, GLSL's
// `RL_LINE`).
fn ground_colour(g: GroundOut, line: bool) -> vec4<f32> {
    // what the GLSL differentiates, in uniform control flow
    let dtdx = dpdx(g.t);
    let dtdy = dpdy(g.t);
    let cells_t = rl_cells(g.t);
    let cells_c = rl_cells(g.c);
    let duvdx = dpdx(g.uv);
    let duvdy = dpdy(g.uv);
    let earth = textureSample(earth_color, globe_sampler, g.e);
    let dedx = dpdx(g.e);
    let dedy = dpdy(g.e);
    let lying = textureSample(snow_map, globe_sampler, vec2<f32>(g.e.x, 2.0 * g.e.y)).rg;
    let plants = textureSample(plant_map, globe_sampler, g.e).rg;
    // (a terrain cover outlasts the view it was drawn in: it is lit as seen from straight above)
    let draped = globals.mercator.y > 0.5;
    // (read where it shows alone: in the zoomed-out ground's lamps, and a cover's built land)
    var night = vec4<f32>(0.0);
    if (ground.line.x > 0.0 && (draped || rlight.night > 0.0)) {
        night = textureSampleBias(earth_night, globe_sampler, g.e, -1.0);
    }

    let id = g.paint.w;
    if (id >= SURFACE_COUNT) {
        return vec4<f32>(0.0);
    }
    let rl = RlVary(g.eye, g.sun, g.t, g.c);
    let row = ground.surfaces[2u * id];
    let more = ground.surfaces[2u * id + 1u];
    let paint = vec3<f32>(g.paint.xyz) / 255.0;
    var tint = rl_linear(paint);
    var layer = row.x;
    let v = select(normalize(rl.eye), UP, draped);
    var n = UP;
    var albedo: vec3<f32>;
    var lit: vec3<f32>;
    var rough = row.z;
    // texture coordinates: fixed to the world, whole repeats to the period; or along a line, across
    // its width (and their derivatives)
    var uv: vec2<f32>;
    var gx: vec2<f32>;
    var gy: vec2<f32>;
    if (row.y > 0.0) {
        let k = max(1.0, floor(rlight.period_metres / row.y + 0.5));
        uv = g.t * k;
        gx = dtdx * k;
        gy = dtdy * k;
    } else {
        uv = vec2<f32>(g.uv.x * 0.5 + 0.5, g.uv.y * 0.5);
        gx = duvdx * 0.5;
        gy = duvdy * 0.5;
    }
    if (layer < 0.0) {
        // water: waves under a mirror of the sky
        let water = vec3<f32>(0.014, 0.026, 0.03) * tint * 2.0;
        // frozen: snowy ice, no waves and no mirror
        let ice = smoothstep(0.3, 0.7, lying.g);
        var frozen = vec3<f32>(0.0);
        if (ice > 0.0) {
            frozen = rl_shade(rl, ICE_COLOUR, UP, v, 0.7, 0.0, 1.0, rl_sun_visible(rl), LAND_GLINT);
        }
        if (draped && ice > 0.5) {
            return vec4<f32>(seen_ground(rl, frozen, vec3<f32>(0.0), rlight.cover > 0.5), 1.0);
        }
        if (draped) {
            // its own colour alone, marked as water: the surface adds what it mirrors
            let still = Waves(UP, 1.0);
            let own = water_light(rl, water, still, v, rough) - water_light(rl, vec3<f32>(0.0), still, v, rough);
            return vec4<f32>(rl_display(max(own, vec3<f32>(0.0))), WATER_COVER);
        }
        let waves = water_waves(water_normal, repeat_sampler, g.t, dtdx, dtdy, night_picture(earth_night, globe_sampler, g.e, dedx, dedy).a);
        lit = water_light(rl, water, waves, v, rough) + water_night(rl, waves.normal, v);
        lit = mix(lit, frozen, ice);
    } else {
        // Fields: the land round points scattered over it (40 to the clouds' period), so each
        // field has straight edges and its own shape, size and lie; to each its crop (one of
        // Streets GL's three) and its rows turned its own way; the crops' colours drawn closer
        // together the smaller the fields look, and fields too small to see take the crops' mean.
        // A field mapped as one (Streets GL's tiles) has its crop, rows and shade in its colour, as one
        // of Jordbruksverket's has, whose crop is known (CROP).
        var c3 = vec3<f32>(0.0);
        var crops = 0.0;
        var even = 0.0;
        var shade = 1.0;
        let field = id == FARMLAND || id == FIELD || id == CROP;
        if (field) {
            let p = g.c * 40.0;
            var seed: f32;
            var a: f32;
            if (id == FIELD || id == CROP) {
                seed = paint.b;
                layer += floor(select(paint.g, paint.b, id == CROP) * 2.999);
                a = 3.14159 * paint.r;
                tint = vec3<f32>(1.0);
            } else {
                // (its own square first, then those beside it: most points have none nearer in the others)
                let cell = floor(p);
                var near = nearer_field(p, cell, vec3<f32>(cell, 1e9));
                near = nearer_field(p, cell + vec2<f32>(-1.0, 0.0), near);
                near = nearer_field(p, cell + vec2<f32>(1.0, 0.0), near);
                near = nearer_field(p, cell + vec2<f32>(0.0, -1.0), near);
                near = nearer_field(p, cell + vec2<f32>(0.0, 1.0), near);
                near = nearer_field(p, cell + vec2<f32>(-1.0, -1.0), near);
                near = nearer_field(p, cell + vec2<f32>(1.0, -1.0), near);
                near = nearer_field(p, cell + vec2<f32>(-1.0, 1.0), near);
                near = nearer_field(p, cell + vec2<f32>(1.0, 1.0), near);
                seed = rl_hash(near.xy + 29.0, 40.0);
                layer += floor(seed * 2.999);
                a = 6.2832 * fract(seed * 7.31);
            }
            let turn = mat2x2<f32>(vec2<f32>(cos(a), sin(a)), vec2<f32>(-sin(a), cos(a)));
            uv = turn * uv;
            gx = turn * gx;
            gy = turn * gy;
            even = mix(0.5, 0.85, smoothstep(0.004, 0.04, 40.0 * cells_c));
            shade = 0.93 + 0.14 * fract(seed * 3.7);
            crops = smoothstep(0.35, 0.9, 3.0 * cells_t);
            if (id == CROP) {
                // the crop's own colour this time of the year, however small the field looks (the table
                // read where it is: a copy in a variable takes a GPU's time at every dot of the ground)
                let month = fract(rlight.tone.y - 1.0 / 24.0) * 6.0;
                let from_ = min(u32(month), 5u);
                let kind = 6u * min(g.paint.y, 5u);
                c3 = mix(CROPS[kind + from_], CROPS[kind + (from_ + 1u) % 6u], fract(month)) * shade;
                even = 1.0;
                shade = 1.0;
            } else {
                let first = ground.surfaces[2u * FARMLAND].x;
                c3 = (mean_colour(first) + mean_colour(first + 1.0) + mean_colour(first + 2.0)) / 3.0;
            }
        }
        // (the images are stored top row first: v runs up them)
        let at = vec2<f32>(uv.x, -uv.y);
        let at_dx = vec2<f32>(gx.x, -gx.y);
        let at_dy = vec2<f32>(gy.x, -gy.y);
        var c = textureSampleGrad(ground_color, repeat_sampler, at, i32(layer), at_dx, at_dy);
        if (row.y > 0.0 && !field) {
            // here and there the same picture a quarter turned, so its cracks and stains do not march
            // over the ground in rows
            let turned = textureSampleGrad(ground_color, repeat_sampler, vec2<f32>(at.y, -at.x) + 0.37, i32(layer), vec2<f32>(at_dx.y, -at_dx.x), vec2<f32>(at_dy.y, -at_dy.x));
            c = mix(c, turned, smoothstep(0.4, 0.6, rl_noise(g.t, 41.0)));
        }
        if (field) {
            let own = mean_colour(layer);
            var rgb = c.rgb * mix(vec3<f32>(1.0), c3 / max(own, vec3<f32>(1e-3)), even) * shade;
            rgb = mix(rgb, c3, crops);
            c = vec4<f32>(rgb, c.a);
        }
        // (two axes, and in blue how rough against the surface's own: 0.5 as rough)
        let nr = textureSampleGrad(ground_normal, repeat_sampler, at, i32(layer), at_dx, at_dy).xyz;
        let nm = nr.xy * 2.0 - 1.0;
        n = select(normalize(vec3<f32>(nm, sqrt(max(1.0 - dot(nm, nm), 0.09)))), normalize(g.wall), dot(g.wall, g.wall) > 0.0);
        rough = clamp(rough * nr.z * 2.0, 0.05, 1.0);
        // a little unevenness over tens of metres, so the repeats don't show (gone where it would
        // only speckle)
        let grain = 1.0 - smoothstep(0.25, 1.0, 32.0 * cells_t);
        albedo = c.rgb * tint * (1.0 + 0.28 * grain * (rl_noise(g.t, 32.0) - 0.5));
        // the grass and the unmapped land drift between the same greens and dry olives over tens of
        // metres, and near to each other, so neither lies in one flat colour nor ends in a hard edge
        // (gone from further off, where they tell the land's kinds apart)
        let metres = cells_t * rlight.period_metres;
        if (!line && (id == 0u || id == 1u || id == GRASS)) {
            let lush = smoothstep(0.25, 0.75, 0.5 * rl_noise(g.c, 60.0) + 0.3 * rl_noise(g.t, 17.0) + 0.2 * rl_noise(g.t, 61.0));
            let olive = mean_colour(ground.surfaces[0].x) * rl_linear(OLIVE);
            let green = mean_colour(ground.surfaces[2u * GRASS].x);
            let own = max(mean_colour(layer) * tint, vec3<f32>(1e-3));
            albedo *= mix(vec3<f32>(1.0), mix(olive, green, lush) / own, GRASS_DRIFT * (1.0 - smoothstep(3.0, 12.0, metres)));
        }
        if (!draped) {
            albedo *= close_detail(g.t, cells_t, more.x);
        }
        // a road or path: its plain colour in its texture's shades (the 3D track's steel and
        // concrete: plain, facing their own way)
        if (more.y >= 0.0 && row.y > 0.0) {
            albedo = more.yzw * tint * c.rgb / max(mean_colour(layer), vec3<f32>(1e-3));
        } else if (more.y >= 0.0) {
            albedo = more.yzw * tint;
            n = select(UP, normalize(g.wall), dot(g.wall, g.wall) > 0.0);
        }
        // Zoomed out the map's data hardly says what the land is: there its colour is the Earth's
        // own, from the picture of it, taking over as a pixel grows past 100 m or so. Closer in,
        // land nothing is mapped on keeps the Earth's colour where that is dry (sand, rock), in the
        // terrain's detail; where it is green, Streets GL's biome green, or straw in a drought.
        let far = earth.a * smoothstep(120.0, 1200.0, cells_t * rlight.period_metres);
        // (the Earth's picture is July's: browner or greener by what the plants have changed since)
        let change = 1.6 * (plants.r * 255.0 - 128.0) / 127.0;
        let now = towards(towards(earth.rgb, STRAW, 1.2, clamp(-change, 0.0, 0.7)), LUSH, 0.85, clamp(change, 0.0, 0.7));
        var dries = select(dries_of(id, g.paint.xyz), 0.0, line);
        if (id == 0u) {
            // (the detail's own unevenness, around its tinted mean, on the Earth's colour)
            let mean = mean_colour(layer) * tint;
            let dry = earth.a * smoothstep(0.03, 0.15, (now.r - now.g) / (now.r + now.g + 1e-4));
            albedo = mix(albedo, now * dot(albedo, LUM) / max(dot(mean, LUM), 1e-4), dry);
            dries = 0.75 * (1.0 - dry);
        }
        albedo = towards(natural(albedo), STRAW, 1.35, plants.g * dries);
        if (id != ICE) {
            albedo = mix(albedo, now, far);
        }
        // snow lies on the land, slush on the roads: what falls, and what lies there today (from far out
        // less of it over dark land, forest, whose trees shed it); rain darkens what is paved and makes it shine
        // (the weather where the camera is: not the whole world's, zoomed out)
        let shed = mix(1.0, mix(0.35, 1.0, smoothstep(0.015, 0.14, dot(earth.rgb, LUM))), far);
        var snow = select(max(rlight.tone.z * (1.0 - far), lying.r * shed) * row.w, 1.0, id == ICE);
        if (id == PISTE) {
            // white in its hemisphere's winter half of the year
            let since = abs(fract(rlight.tone.y - 0.04 + select(0.0, 0.5, g.e.y > 0.5) + 0.5) - 0.5);
            snow = max(snow, 1.0 - smoothstep(0.23, 0.27, since));
        }
        var wet = rlight.wet * mix(0.35, 1.0, more.x) * (1.0 - far);
        if (line && (id == 32u || id == 33u) && g.paint.y < 255u) {
            // a main road as it is reported to be (`scene::ground::as_reported`): dry, wet, snow or
            // ice, all over or in patches; nothing else lies on it but what falls
            let state = 254u - g.paint.y;
            let there = select(1.0, smoothstep(0.42, 0.62, rl_noise(g.t, 211.0)), state >= 4u) * (1.0 - far);
            let kind = state % 4u;
            snow = max(rlight.tone.z * row.w * (1.0 - far), there * select(select(0.0, 1.0, kind == 2u), 0.45, kind == 3u));
            wet = max(wet, select(0.0, there, kind == 1u || kind == 3u));
        }
        albedo = mix(albedo, vec3<f32>(0.82, 0.84, 0.88) * mix(0.75, 1.0, row.w), snow);
        albedo *= 1.0 - 0.45 * wet;
        rough = mix(rough, 0.12, wet * more.x * (1.0 - rlight.tone.z));
        n = normalize(mix(n, UP, wet * 0.6));
        lit = rl_shade(rl, albedo, n, v, rough, 0.0, 1.0, rl_sun_visible(rl), mix(LAND_GLINT, 1.0, wet * more.x));
        lit += max(albedo, vec3<f32>(PAVED_NIGHT_FLOOR)) * PAVED_NIGHT_LIGHT * (more.x * rlight.night);
    }
    var lamps = vec3<f32>(0.0);
    var built = 0.0;
    // (only the zoomed-out ground draws its lines no thinner than a hairline)
    if (ground.line.x > 0.0) {
        let town = town_at(night.rgb);
        if (line && (id == 32u || id == 33u)) {
            lamps = TOWN_GLOW * ROAD_GLOW * (0.15 + 0.85 * town) * (1.0 - rlight.globe) * step(1e-6, rlight.night);
        } else if (!line && (id == 5u || id == 9u || id == 10u)) {
            built = 1.0;
        } else if (id == 0u) {
            // (in the middle of a city the map often doesn't say the land is built)
            built = 0.35 * smoothstep(0.5, 1.0, town);
        }
    }
    // on lines only from far out, where they have no glow of their own (and not in a cover: the
    // surface adds it)
    let far = far_lamps(rl);
    if (!draped && far > 0.0) {
        lamps += built_lights(built, night.rgb, g.e, dedx, dedy);
        // (none closer by)
        if (length(rl.eye) > CITY_LIGHTS_GONE_M.x) {
            lamps += city_glow(rl, night_picture(earth_night, globe_sampler, g.e, dedx, dedy).rgb, g.e, dedx, dedy, select(0.0, 1.0, layer < 0.0)) * select(1.0, rlight.globe, line);
        }
    }
    let alpha = select(1.0, mix(1.0, BUILT_COVER, built), draped);
    return vec4<f32>(seen_ground(rl, lit, lamps * far * lamps_through(rl, v), rlight.cover > 0.5), alpha);
}

@fragment
fn fs_area(g: GroundOut) -> @location(0) vec4<f32> {
    return ground_colour(g, false);
}

// path-layer-fragment.glsl (no antialiasing): round joints and caps cut to their circles, then the
// ground's colour (worked out first, for its derivatives).
@fragment
fn fs_line(g: GroundOut) -> @location(0) vec4<f32> {
    let colour = ground_colour(g, true);
    if ((g.uv.y < 0.0 || g.uv.y > g.path_length) && length(g.corner_offset) > 1.0) {
        discard;
    }
    return colour;
}

@fragment
fn fs_strip(g: GroundOut) -> @location(0) vec4<f32> {
    return ground_colour(g, true);
}
