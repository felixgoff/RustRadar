//!include lib/project.wgsl
// lib/traffic.wgsl: where a vehicle of the realistic map's road traffic is at the frame's clock
// (`layers::traffic`; the CPU twin is `scene::traffic::twin`: keep the two in step). Each tile's
// lanes are texels every `LANE_STEP_M` metres (u, v in the tile's units, metres up with the ground
// under them), in rows of `LANE_ROW`; a vehicle is a conveyor round its lane:
// `s = fract(s₀ + laps · seconds / wrap) · L`, so the CPU does nothing a frame but write the clock.
// Its place is the two texels round `s`, its way the texels round those blended along (so it turns
// smoothly); it grows in over `FADE_M` at its lane's start and shrinks away at its end, and drives
// only while the hour's share of the traffic is over its rank. Each texel's `w` is how lit its
// road is (`scene::traffic::lit`: 1 where the street lamps stand). The traffic fades out over the
// last `FAR_SHARE` of `MAX_DISTANCE_M` from the camera (`car_far`), where its tiles end.

// `layers::traffic::TrafficUniform`
struct Traffic {
    // the clock, seconds, wrapped at `TRAFFIC_WRAP_S` (`glow::seconds`)
    seconds: f32,
    // the hour's share of the busiest hour's traffic (`scene::traffic::hour_share`)
    share: f32,
    // how bright the vehicles' lamps are, 0 by day to 1 at night
    lamps: f32,
    // how dark the vehicles' contact shadows are
    shade: f32,
}

@group(3) @binding(0) var lane_texels: texture_2d<f32>;
@group(3) @binding(1) var<uniform> traffic: Traffic;

// `scene::traffic`'s `LANE_STEP_M`, `LANE_ROW`, `WRAP_S`, `FADE_M`, `RANK_FADE`; `layers::traffic`'s
// `MAX_DISTANCE_M` and `FAR_SHARE`
const MAX_DISTANCE_M: f32 = 8000.0;
const FAR_SHARE: f32 = 0.25;
const LANE_STEP_M: f32 = 4.0;
const LANE_ROW: u32 = 1024u;
const TRAFFIC_WRAP_S: f32 = 3600.0;
const FADE_M: f32 = 6.0;
const RANK_FADE: f32 = 0.04;

// `scene::traffic::Car`
struct CarIn {
    // its lane: the first texel, how many
    @location(3) lane: vec2<u32>,
    // its place along the lane at the clock's 0 (a share) and its laps an hour
    @location(4) motion: vec2<f32>,
    // its colour, and in `a` its rank
    @location(5) colour: vec4<f32>,
    // its length (×25.5 m), width and height (×5.1 m); its kind and its lane's spacing (×255:
    // the low 3 bits and the high 5, `scene::traffic::Car::size`)
    @location(6) size: vec4<f32>,
}

struct CarPlace {
    // its middle on the road: local u, v (its tile's units) and metres up
    at: vec3<f32>,
    // its way, east and north (a unit vector)
    way: vec2<f32>,
    // how much of it shows (0 to 1: its lane's ends, the hour's traffic)
    shown: f32,
    // how lit its road is (0 to 1)
    lit: f32,
}

fn lane_texel(i: u32) -> vec4<f32> {
    return textureLoad(lane_texels, vec2<i32>(i32(i % LANE_ROW), i32(i / LANE_ROW)), 0);
}

// Its length, width and height, metres.
fn car_size_m(car: CarIn) -> vec3<f32> {
    return vec3<f32>(car.size.x * 25.5, car.size.y * 5.1, car.size.z * 5.1);
}

// Its kind (`scene::traffic::VehicleKind` as a number).
fn car_kind(car: CarIn) -> u32 {
    return u32(car.size.w * 255.0 + 0.5) & 7u;
}

// Its lane's mean spacing at the busiest hour, metres (`scene::traffic::spacing_of`).
fn car_spacing_m(car: CarIn) -> f32 {
    return 4.0 * exp2(f32(u32(car.size.w * 255.0 + 0.5) >> 3u) * 0.25);
}

// How much of the traffic `rel` (the render frame) shows by its distance from the camera: all of
// it to `1 − FAR_SHARE` of `MAX_DISTANCE_M`, none past it (`layers::traffic::far`).
fn car_far(rel: vec3<f32>) -> f32 {
    let d = length(globals.camera_render - rel) / globals.centre.z;
    return 1.0 - smoothstep((1.0 - FAR_SHARE) * MAX_DISTANCE_M, MAX_DISTANCE_M, d);
}

// Local units a metre in this draw's frame.
fn local_per_metre() -> f32 {
    return globals.centre.z / frame.scale;
}

// Where the vehicle is now (`twin::along`, `twin::place`, `twin::fade`, `twin::shown`).
fn car_place(car: CarIn) -> CarPlace {
    var out: CarPlace;
    let n = max(car.lane.y, 2u);
    let length = f32(n - 1u) * LANE_STEP_M;
    let s = fract(car.motion.x + car.motion.y * (traffic.seconds / TRAFFIC_WRAP_S)) * length;
    let k = s / LANE_STEP_M;
    let i = min(u32(k), n - 2u);
    let f = clamp(k - f32(i), 0.0, 1.0);
    let base = car.lane.x;
    let a = lane_texel(base + i);
    let b = lane_texel(base + i + 1u);
    let before = lane_texel(base + select(i - 1u, 0u, i == 0u));
    let after = lane_texel(base + min(i + 2u, n - 1u));
    out.at = mix(a.xyz, b.xyz, f);
    out.lit = mix(a.w, b.w, f);
    let d = mix(b.xy - before.xy, after.xy - a.xy, f);
    // (the tile's v runs south)
    out.way = normalize(vec2<f32>(d.x, -d.y) + vec2<f32>(1e-12, 0.0));
    let ends = smoothstep(0.0, FADE_M, s) * smoothstep(0.0, FADE_M, length - s);
    out.shown = ends * clamp((traffic.share - car.colour.a) / RANK_FADE, 0.0, 1.0);
    return out;
}
