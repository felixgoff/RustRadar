//!include lib/project.wgsl
// lamp_pool.wgsl: the light street lamps throw on the ground round them at night (the realistic
// map's `street_lights` layer). One instance per lamp (`layers::street_lights::Pool`), a square
// lying on the ground round the middle of its light, built from the vertex index, its light added
// onto the map (blending One, One, as the glows) and tested against the depth without writing it,
// so walls and trees in front hide it. Its brightness follows the lamps' (`pipelines::glow`'s
// `Params` at group 2: the night's gain and the air's haze).
//
// - Falloff (`street_lights::twin::pool`): `(1 − r²)² · e^(−k r²)` over the pool's radius `r`
//   (0 in the middle, 1 at the edge): bright under the lamp, soft and gone at the edge.
// - Far off a pool narrower than a few pixels fades out (`POOL_PX`): the lamps' own glows carry
//   the light there, and a field of sub-pixel pools would only shimmer.

// `pipelines::glow::Params`
struct Params {
    seconds: f32,
    gain: f32,
    haze_start: f32,
    haze_density: f32,
    haze_aerial: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

@group(2) @binding(0) var<uniform> params: Params;

struct Pool {
    // the middle of the light: local u, v (frame units) and metres up
    @location(0) position: vec3<f32>,
    // its radius in frame units
    @location(1) radius: f32,
    // its colour as the screen shows it (sRGB bytes)
    @location(2) colour: vec4<f32>,
    // how bright at its middle (0 to 1 of the colour)
    @location(3) strength: f32,
    // its radius in metres
    @location(4) radius_m: f32,
}

struct Vary {
    @builtin(position) position: vec4<f32>,
    // where the pixel is in the pool, −1 to 1 each way
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) light: vec3<f32>,
}

// `look::AERIAL_RAMP`
const AERIAL_RAMP: f32 = 0.4;
// `street_lights::POOL_PX`: a pool this many CSS pixels round fades out below the first, shows
// whole from the second
const POOL_PX: vec2<f32> = vec2<f32>(2.0, 6.0);
// `street_lights::POOL_FALLOFF`
const POOL_FALLOFF: f32 = 2.0;
// `street_lights::POOL_LIFT_M`: the pool lies this far over its ground (a bridge's deck writes
// its depth)
const POOL_LIFT_M: f32 = 0.3;

// How much of the light gets through `d` metres of air (glow.wgsl's `clear`).
fn clear(d: f32) -> f32 {
    let x = d * params.haze_aerial;
    return sqrt(exp(-max(d - params.haze_start, 0.0) * params.haze_density - x * (AERIAL_RAMP + x)));
}

@vertex
fn vs(@builtin(vertex_index) index: u32, pool: Pool) -> Vary {
    var out: Vary;
    let corner = vec2<f32>(f32(index & 1u) * 2.0 - 1.0, f32(index >> 1u) * 2.0 - 1.0);
    let middle = project_local(pool.position);
    let units_per_metre = globals.centre.z;
    let d = length(globals.camera_render - middle.rel) / units_per_metre;
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let pixels = pool.radius_m * globals.pixels_per_unit * units_per_metre * focal_w / max(middle.clip.w, 1e-6);
    let strength = pool.strength * params.gain * clear(d) * smoothstep(POOL_PX.x, POOL_PX.y, pixels);
    if (strength <= 0.0 || middle.clip.w <= 0.0) {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let p = project_local(vec3<f32>(pool.position.xy + corner * pool.radius, pool.position.z + POOL_LIFT_M));
    out.position = p.clip;
    out.at = corner;
    out.light = pool.colour.rgb * strength;
    return out;
}

@fragment
fn fs(in: Vary) -> @location(0) vec4<f32> {
    let r2 = dot(in.at, in.at);
    if (r2 >= 1.0) {
        discard;
    }
    let edge = 1.0 - r2;
    return vec4<f32>(in.light * (edge * edge * exp(-POOL_FALLOFF * r2)), 0.0);
}
