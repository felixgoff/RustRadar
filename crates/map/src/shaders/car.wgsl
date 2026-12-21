//!include lib/rlight.wgsl
//!include lib/traffic.wgsl
// car.wgsl: the realistic map's road traffic (`layers::traffic`): each vehicle a low-poly mesh of
// `scene::traffic::mesh` (a unit box scaled to the vehicle), driven along its lane by
// `lib/traffic.wgsl` and lit by `lib/rlight.wgsl` (paint with a clear coat, glass that mirrors the
// sky, dark tyres and trim, the lamps' lenses glowing at night; under the street lamps at night
// lit by their light, `LAMP_FILL`, its clear coat and glass mirroring it); and its contact shadow,
// a soft dark patch on the road under it. A vehicle smaller on the screen than `MIN_PX` is not
// drawn (its lamps still are, by `glow.wgsl`'s `vs_vehicle`).

// `scene::traffic::MeshVertex`
struct VertexIn {
    // the unit box's place: x forward, y left (−½ to ½), z up (0 to 1)
    @location(0) position: vec3<f32>,
    // its normal in the unit box (snorm)
    @location(1) normal: vec4<f32>,
    // its part (`scene::traffic::Part`, ×255)
    @location(2) part: vec4<f32>,
}

struct CarOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`, `rl_sun`, `rl_t`, `rl_c`
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    // east, north and up
    @location(4) normal: vec3<f32>,
    // the body's colour (sRGB) and in `a` the part
    @location(5) @interpolate(flat) colour: vec4<f32>,
    // how lit its road is (`CarPlace::lit`)
    @location(6) @interpolate(flat) lit: f32,
}

// `layers::traffic::MIN_PX`: a vehicle shorter than this on the screen, CSS pixels, is not drawn
const MIN_PX: f32 = 1.2;
// `layers::traffic`'s lenses' light at night (as the screen shows it)
const HEAD_LENS: vec3<f32> = vec3<f32>(1.0, 0.93, 0.78);
const TAIL_LENS: vec3<f32> = vec3<f32>(0.85, 0.06, 0.03);
// `layers::traffic::NIGHT_FILL`: at night a vehicle is lit a little by the street (shop windows,
// the lamps further off), as linear light added to its sky's...
const NIGHT_FILL: vec3<f32> = vec3<f32>(0.05, 0.042, 0.032);
// ...and `layers::traffic::LAMP_FILL` more on a lit road, under the street lamps, whose light
// its clear coat and glass mirror too (`LAMP_SHINE`: from above, by Fresnel)
const LAMP_FILL: vec3<f32> = vec3<f32>(0.3, 0.24, 0.16);
const LAMP_SHINE: f32 = 2.5;
// the contact shadow reaches this far past the vehicle's sides and ends, metres
const SHADOW_PAD_M: vec2<f32> = vec2<f32>(0.45, 0.3);

// How many CSS pixels a metre is at the render frame's `rel`.
fn pixels_a_metre(clip_w: f32) -> f32 {
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    return globals.pixels_per_unit * globals.centre.z * focal_w / max(clip_w, 1e-6);
}

@vertex
fn vs_car(v: VertexIn, car: CarIn) -> CarOut {
    var out: CarOut;
    let place = car_place(car);
    let size = car_size_m(car);
    let ground = project_local(place.at);
    let shown = place.shown * car_far(ground.rel);
    if (shown <= 0.0 || ground.clip.w <= 0.0 || size.x * pixels_a_metre(ground.clip.w) < MIN_PX) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let way = place.way;
    let left = vec2<f32>(-way.y, way.x);
    // (grown in and shrunk away about its middle on the road)
    let m = v.position * size * shown;
    let offset = vec3<f32>(way * m.x + left * m.y, m.z) * globals.centre.z;
    let rel = ground.rel + offset;
    let rl = rl_vertex(rel, rl_mercator(local_offset(place.at.xy) + offset.xy));
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    let n = normalize(v.normal.xyz / size);
    out.normal = vec3<f32>(way * n.x + left * n.y, n.z);
    out.colour = vec4<f32>(car.colour.rgb, v.part.x);
    out.lit = place.lit;
    return out;
}

@fragment
fn fs_car(f: CarOut) -> @location(0) vec4<f32> {
    let rl = RlVary(f.eye, f.sun, f.t, f.c);
    let part = u32(f.colour.a * 255.0 + 0.5);
    let n = normalize(f.normal);
    let v = normalize(f.eye);
    // paint: the body's colour under a clear coat
    var albedo = rl_linear(f.colour.rgb);
    var rough = 0.28;
    var metal = 0.12;
    var lens = vec3<f32>(0.0);
    switch part {
        // glass: dark, mirroring the sky
        case 1u: {
            albedo = vec3<f32>(0.012, 0.015, 0.02);
            rough = 0.06;
            metal = 0.0;
        }
        // tyres
        case 2u: {
            albedo = vec3<f32>(0.022);
            rough = 0.9;
            metal = 0.0;
        }
        // head lamps: clear lenses by day, alight at night
        case 3u: {
            albedo = vec3<f32>(0.55, 0.56, 0.56);
            rough = 0.12;
            metal = 0.0;
            lens = HEAD_LENS;
        }
        // tail lamps
        case 4u: {
            albedo = vec3<f32>(0.32, 0.015, 0.012);
            rough = 0.2;
            metal = 0.0;
            lens = TAIL_LENS;
        }
        // a truck's box
        case 5u: {
            albedo = vec3<f32>(0.62, 0.62, 0.6);
            rough = 0.55;
            metal = 0.0;
        }
        // trim
        case 6u: {
            albedo = vec3<f32>(0.03);
            rough = 0.5;
            metal = 0.0;
        }
        default: {}
    }
    let sun = rl_sun_visible(rl);
    // at night: the street's light on it, the lamps' over a lit road, and their light mirrored
    // from above by its clear coat or glass (none on the tyres and trim)
    let fill = (NIGHT_FILL + LAMP_FILL * f.lit) * traffic.lamps;
    let fresnel = 0.04 + 0.96 * pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 5.0);
    let coat = select(0.0, 1.0, part <= 1u || part == 5u);
    let mirrored = LAMP_FILL * (f.lit * traffic.lamps * LAMP_SHINE * coat * fresnel) * pow(max(reflect(-v, n).z, 0.0), 3.0);
    let lit = rl_shade(rl, albedo, n, v, rough, metal, 1.0, sun, 1.0) + albedo * fill * (0.6 + 0.4 * max(n.z, 0.0)) + mirrored;
    let shown = rl_display(rl_aerial(rl, lit));
    return vec4<f32>(min(shown + lens * traffic.lamps * rl_clear(rl), vec3<f32>(1.0)), 1.0);
}

struct ShadowOut {
    @builtin(position) clip: vec4<f32>,
    // where in the patch, −1 to 1 along and across
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) strength: f32,
}

@vertex
fn vs_shadow(@builtin(vertex_index) index: u32, car: CarIn) -> ShadowOut {
    var out: ShadowOut;
    let corner = vec2<f32>(f32(index & 1u) * 2.0 - 1.0, f32(index >> 1u) * 2.0 - 1.0);
    let place = car_place(car);
    let size = car_size_m(car);
    let ground = project_local(place.at);
    let shown = place.shown * car_far(ground.rel);
    if (shown <= 0.0 || traffic.shade <= 0.0 || ground.clip.w <= 0.0 || size.x * pixels_a_metre(ground.clip.w) < MIN_PX) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let way = place.way;
    let left = vec2<f32>(-way.y, way.x);
    let half = (0.5 * size.xy + SHADOW_PAD_M) * shown;
    let en = way * corner.x * half.x + left * corner.y * half.y;
    let rel = ground.rel + vec3<f32>(en, 0.04) * globals.centre.z;
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.at = corner;
    out.strength = traffic.shade;
    return out;
}

@fragment
fn fs_shadow(f: ShadowOut) -> @location(0) vec4<f32> {
    let a = f.strength * (1.0 - smoothstep(0.55, 1.0, abs(f.at.x))) * (1.0 - smoothstep(0.35, 1.0, abs(f.at.y)));
    if (a < 0.01) {
        discard;
    }
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

// ---------------------------------------------------------------- the head lamps' light on the road
// At night a vehicle's head lamps light the road ahead of it: a faint warm wedge from its nose,
// `BEAM_M` long, widening from its width to `BEAM_SPREAD_M` more, added onto the road (no depth
// written) and fading out along it; not drawn while it is under `BEAM_PX` CSS pixels long.

// `layers::traffic`'s `BEAM_M`, `BEAM_SPREAD_M`, `BEAM_PX`, `BEAM_STRENGTH`, `BEAM_COLOUR`
const BEAM_M: f32 = 22.0;
const BEAM_SPREAD_M: f32 = 4.0;
const BEAM_PX: vec2<f32> = vec2<f32>(8.0, 24.0);
const BEAM_STRENGTH: f32 = 0.16;
const BEAM_COLOUR: vec3<f32> = vec3<f32>(1.0, 0.9, 0.72);

struct BeamOut {
    @builtin(position) clip: vec4<f32>,
    // along the beam from the nose (0 to 1) and across it (−1 to 1)
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) light: vec3<f32>,
}

@vertex
fn vs_beam(@builtin(vertex_index) index: u32, car: CarIn) -> BeamOut {
    var out: BeamOut;
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u) * 2.0 - 1.0);
    let place = car_place(car);
    let size = car_size_m(car);
    let ground = project_local(place.at);
    let px = BEAM_M * pixels_a_metre(ground.clip.w);
    let strength = BEAM_STRENGTH * traffic.lamps * place.shown * car_far(ground.rel) * smoothstep(BEAM_PX.x, BEAM_PX.y, px);
    if (strength <= 0.0 || ground.clip.w <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let way = place.way;
    let left = vec2<f32>(-way.y, way.x);
    let x = 0.5 * size.x + corner.x * BEAM_M;
    let y = corner.y * (0.45 * size.y + corner.x * BEAM_SPREAD_M);
    let rel = ground.rel + vec3<f32>(way * x + left * y, 0.05) * globals.centre.z;
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.at = corner;
    out.light = BEAM_COLOUR * strength;
    return out;
}

@fragment
fn fs_beam(f: BeamOut) -> @location(0) vec4<f32> {
    let along = clamp(f.at.x, 0.0, 1.0);
    let a = smoothstep(0.0, 0.12, along) * (1.0 - along) * (1.0 - along) * (1.0 - f.at.y * f.at.y);
    return vec4<f32>(f.light * a, 0.0);
}
