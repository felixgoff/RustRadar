// lib/rlight.wgsl: the realistic map's light (doc 04 §4; `realistic.ts`'s `rlight` shader module,
// after Streets GL): the uniform every realistic layer reads, the terms its vertex shader works out
// (deck's varyings `rl_eye`, `rl_sun`, `rl_t`, `rl_c`), and the fragment library (physically based
// shading in linear light, the sky's light, aerial perspective, the screen's gamma). Its Rust twin
// is `look::twin` (f64), which the tests hold the GPU to; keep the two in step.
//
// A realistic shader starts with `//!include lib/rlight.wgsl` (it pulls in lib/project.wgsl), binds
// `look::LightUniform` as group 2, and:
// - in its vertex shader, `let p = project_local(local); let rl = rl_vertex(p.rel, rl_mercator(local_offset(local.xy)));`
//   and hands `rl`'s four fields to the fragment shader (four `@location`s, interpolated);
// - in its fragment shader, rebuilds the `RlVary` and calls the library with it.
//
// How the GLSL became WGSL (doc 04 §16.2): the varyings are a struct passed to every function
// that read them; the mutable global `rl_glint` is `rl_shade`'s last parameter; `mod` is written
// out (`rl_mod`); `smoothstep(0.0, -0.2, up)` is `1.0 - smoothstep(-0.2, 0.0, up)`; `pow(1 − v·h, 5)`
// takes `max(…, 0)` first (the GLSL leaves a base of −1e-7 to the driver). `rl_cells` takes
// derivatives: call it in uniform control flow only.
//
// Where the port differs from deck's frames (the values are the same):
// - deck measures `rl_m` from the layer's common origin (flat) or the view centre's longitude and
//   latitude (globe); here it is measured from the view centre in both, from the vertex's world
//   Mercator offset (`local_offset`), so one uniform per frame serves every draw (`origin` and
//   `cloud_origin` are the view centre's within the periods);
// - the globe's common space is turned to the render frame (lib/project.wgsl), so `sun_globe` is
//   given in the render frame (`look::RLight::new`), and the east, north and up of a point are
//   worked out there: east = the Earth's axis × up, as deck's `vec3(-up.y, up.x, 0)` is ẑ × up.

//!include lib/project.wgsl

// web mercator's units (512 round the world) per degree of longitude (deck's MERCATOR_PER_DEGREE
// as the TypeScript writes it into the shader: toFixed(10))
const RL_MERCATOR_PER_DEGREE: f32 = 1.4222222222;
// ...and per metre at the equator (toExponential(10))
const RL_MERCATOR_PER_METRE: f32 = 1.2776039596e-5;
const RL_PI: f32 = 3.14159265;
// `scene::look::AERIAL_RAMP`
const RL_AERIAL_RAMP: f32 = 0.4;
// how much of its colour what is lost in the air loses besides (`look::twin::AERIAL_GREY`)
const RL_AERIAL_GREY: f32 = 0.3;
// the night sky's light on the land, against the day's grey: bluer, as the eye sees it at night
// (`look::twin::NIGHT_TINT`)
const RL_NIGHT_TINT: vec3<f32> = vec3<f32>(0.5, 0.8, 1.6);
// a sunny day: the sun warm and the sky's light, which is all the shade gets, blue
// (`look::twin::SUN_TINT`, `SHADE_TINT`)
const RL_SUN_TINT: vec3<f32> = vec3<f32>(1.06, 1.0, 0.92);
const RL_SHADE_TINT: vec3<f32> = vec3<f32>(0.93, 0.99, 1.08);
// the sky's light on a clear day (`scene::look::SKY_LIGHT`): what the rough reflection of the sky
// (`rl_irradiance` over `ambient`, about 1) is worth; at night it dims with the sky's own light
const RL_SKY_LIGHT: f32 = 0.26;
// `layers::sky::AFTERGLOW*`: the blue hour's afterglow, which the sky mixes in on the screen low
// over the horizon towards the sun (sky.wgsl's `afterglow`); the haze and the sky's reflections
// take it the same way, so the land meets the sky without a seam (`look::twin::afterglow_*`)
const RL_AFTERGLOW: vec3<f32> = vec3<f32>(1.0, 0.64, 0.48);
const RL_AFTERGLOW_MIX: f32 = 0.5;
const RL_AFTERGLOW_DEG: f32 = 7.0;
const RL_AFTERGLOW_POWER: f32 = 2.0;

// `look::RLight`: doc 04 §4.1's block, member for member (240 bytes; `globe` at 160, `cover` at 164,
// `haze_aerial` at 168, `twilight` at 172, `tone` at 176, `rooms` at 192, `lamps` at 208).
struct RLight {
    sun_dir: vec3<f32>,
    sun_up: f32,
    sun_color: vec3<f32>,
    ambient: f32,
    sky_zenith: vec3<f32>,
    exposure: f32,
    sky_horizon: vec3<f32>,
    haze_density: f32,
    haze_color: vec3<f32>,
    wet: f32,
    ground_color: vec3<f32>,
    snow: f32,
    sun_globe: vec3<f32>,
    haze_start: f32,
    origin: vec2<f32>,
    period: f32,
    period_metres: f32,
    cloud_origin: vec2<f32>,
    cloud_period: f32,
    cloud_shadow: f32,
    anchor: vec2<f32>,
    night: f32,
    time: f32,
    globe: f32,
    // 1 while the 3D terrain is on: the flat ground, which fills in for it far out and under squares
    // still to come, takes its air as the terrain does (`lib/seen_ground.wgsl`)
    cover: f32,
    // aerial perspective: the air's depth `x = metres · haze_aerial` takes `x · (0.4 + x)` of the light
    haze_aerial: f32,
    // the blue hour, 0 to 1 (`scene::look::Look::twilight`; in doc 04's block a spare slot)
    twilight: f32,
    // x: the day's soft highlights, 0 to 1 (`scene::look::Look::shoulder`); y: how far through the year
    // it is, 0 to 1 (`scene::look::Look::season`)
    tone: vec3<f32>,
    // the blue hour's afterglow, 0 to 1 (`scene::look::afterglow`; the sky's `top.a`)
    afterglow: f32,
    // the share of rooms lit at the place's hour by kind of building: homes, offices, shops, halls
    // (`scene::night_windows::rooms_lit`; `building.wgsl`'s windows at night)
    rooms: vec4<f32>,
    // x: how much of the street lamps shows, 0 to 1 (`layers::PrepareCx::street_lamps`);
    // y, z: how steep the water's ripples and the sea's waves are, 1 the usual (`look::sea_of`);
    // w: 1 while `flash` is a rocket's flame (`scene::look::Look::fire`)
    lamps: vec4<f32>,
    // the lightning lighting the land (`scene::look::Look::flash`): from the camera to it, metres east,
    // north and up, and how bright, 0 for none
    flash: vec4<f32>,
}

@group(2) @binding(0) var<uniform> rlight: RLight;

// deck's four varyings: to the camera from here (metres east, north, up), towards the sun here
// (east, north, up: on the globe in the place's own frame, so `sun.z` is the sun's height there),
// and where it is for what is fixed to the world, in texture periods and cloud periods.
struct RlVary {
    eye: vec3<f32>,
    sun: vec3<f32>,
    t: vec2<f32>,
    c: vec2<f32>,
}

// ------------------------------------------------------------------ vertex part

// East, north and up at a point `p` of the globe (the render frame, from the Earth's centre).
fn rl_frame(p: vec3<f32>) -> mat3x3<f32> {
    let up = normalize(p);
    // the Earth's axis in the render frame (common space's +z turned by Rx(φc))
    let pole = vec3<f32>(0.0, -globals.centre.y, globals.centre.x);
    // (deck nudges east by 1e-9 so the pole has one too)
    let east = normalize(cross(pole, up) + vec3<f32>(1e-9, 0.0, 0.0));
    return mat3x3<f32>(east, cross(up, east), up);
}

// cos of the latitude half way from the view centre to a point `dlat` radians north of it, at
// least 0.01 (deck's `rl_cos`)
fn rl_cos_mid(dlat: f32) -> f32 {
    let half = sin_vers(0.5 * dlat);
    return max(globals.centre.x * (1.0 - half.y) - globals.centre.y * half.x, 0.01);
}

// Where a point lies for what is fixed to the world (deck's `rl_m`), from its world Mercator offset
// `d` from the view centre (`local_offset`): on the flat map `d` itself; on the globe web mercator's
// units from the view's centre, flattened there so they fit the flat map's:
// (Δλ, Δφ / cos(φc + Δφ/2)) in degrees · 512/360.
fn rl_mercator(d: vec2<f32>) -> vec2<f32> {
    if (globals.mode == MODE_FLAT) {
        return d;
    }
    let dx = d.x - 512.0 * round(d.x / 512.0);
    let dlat = delta_latitude(d.y * RADIANS_PER_UNIT);
    return vec2<f32>(dx, degrees(dlat) * RL_MERCATOR_PER_DEGREE / rl_cos_mid(dlat));
}

// A line's vertex on the globe (deck's `RL_LINE`): what lies `side` metres east and north of its
// middle `d` adds this to `rl_mercator(d)`. (On the flat map a line's vertex has its own place.)
fn rl_line_side(d: vec2<f32>, side: vec2<f32>) -> vec2<f32> {
    if (globals.mode == MODE_FLAT) {
        return vec2<f32>(0.0);
    }
    return side * (RL_MERCATOR_PER_METRE / rl_cos_mid(delta_latitude(d.y * RADIANS_PER_UNIT)));
}

// The light's terms at a vertex at `rel` (`MapPosition.rel`: the render frame, from the view
// centre) whose place for what is fixed to the world is `m` (`rl_mercator`).
fn rl_vertex(rel: vec3<f32>, m: vec2<f32>) -> RlVary {
    var out: RlVary;
    let to_camera = (globals.camera_render - rel) / globals.centre.z;
    if (globals.mode == MODE_FLAT) {
        // the flat map's common space is east, north and up already
        out.eye = to_camera;
        out.sun = rlight.sun_dir;
    } else {
        let enu = rl_frame(rel + globals.centre_offset + vec3<f32>(0.0, -GLOBE_RADIUS, 0.0));
        out.eye = to_camera * enu;
        out.sun = rlight.sun_globe * enu;
    }
    out.t = (rlight.origin + m) / rlight.period;
    out.c = (rlight.cloud_origin + m) / rlight.cloud_period;
    return out;
}

// ------------------------------------------------------------------ fragment library

fn rl_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// the brightest the screen shows, times its white: 1, but on an HDR one (`MapRenderer::set_headroom`)
fn rl_peak() -> f32 {
    return 1.0 + globals.mercator.z;
}

// the screen's gamma alone: what is worked on further before it is shown (`rl_display`)
fn rl_plain(c: vec3<f32>) -> vec3<f32> {
    return pow(clamp(c * rlight.exposure, vec3<f32>(0.0), vec3<f32>(rl_peak())), vec3<f32>(1.0 / 2.2));
}

// `scene::look::SHOULDER_FROM`
const RL_SHOULDER_FROM: f32 = 0.45;

// a colour as the screen shows it: by day its highlights roll off softly (`scene::look::shoulder`),
// the rest as it is (in a terrain cover, which the surface shows later, `rl_plain`)
fn rl_display(c: vec3<f32>) -> vec3<f32> {
    if (rlight.tone.x <= 0.0 || globals.mercator.y > 0.5) {
        return rl_plain(c);
    }
    let v = max(c * rlight.exposure, vec3<f32>(0.0));
    let room = rl_peak() - RL_SHOULDER_FROM;
    // (`v` itself up to the shoulder, without a `select` on it: with one Metal's compiler made every
    // realistic shader so slow that a city's frame took 26 ms, not 17)
    let soft = min(v, vec3<f32>(RL_SHOULDER_FROM)) + room * (1.0 - exp(-max(v - RL_SHOULDER_FROM, vec3<f32>(0.0)) / room));
    return pow(mix(min(v, vec3<f32>(rl_peak())), soft, rlight.tone.x), vec3<f32>(1.0 / 2.2));
}

// GLSL's `mod`: `x − y·floor(x/y)` (WGSL's `%` truncates)
fn rl_mod(x: vec2<f32>, y: f32) -> vec2<f32> {
    return x - y * floor(x / y);
}

// value noise on a lattice `n` cells to the period, repeating with it
fn rl_hash(cell: vec2<f32>, n: f32) -> f32 {
    let c = rl_mod(cell, n);
    return fract(sin(dot(c, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

fn rl_noise(t: vec2<f32>, n: f32) -> f32 {
    let p = t * n;
    let i = floor(p);
    var f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(rl_hash(i, n), rl_hash(i + vec2<f32>(1.0, 0.0), n), f.x),
        mix(rl_hash(i + vec2<f32>(0.0, 1.0), n), rl_hash(i + vec2<f32>(1.0, 1.0), n), f.x),
        f.y,
    );
}

// how many cells of a lattice in texture coordinates `t` one pixel spans (more than one: too fine
// to show); derivatives: uniform control flow only
fn rl_cells(t: vec2<f32>) -> f32 {
    let d = fwidth(t);
    return max(d.x, d.y);
}

// towards the sun from here
fn rl_to_sun(rl: RlVary) -> vec3<f32> {
    return normalize(rl.sun);
}

// the sun's light here: none where the globe has turned away from it (from far out, dimming and
// reddening through the evening as its light comes through more air)
fn rl_sun_light(rl: RlVary) -> vec3<f32> {
    let up = rl.sun.z;
    let far = rlight.globe;
    let dusk = mix(vec3<f32>(1.0), vec3<f32>(1.0, 0.62, 0.38), far * (1.0 - smoothstep(0.0, 0.3, up)));
    return rlight.sun_color * RL_SUN_TINT * dusk * smoothstep(mix(-0.02, -0.03, far), mix(0.02, 0.22, far), up);
}

// how much of the day's sky light there is here: all of it, but from far over the globe only where
// the sun is up here, fading through twilight to a little at night (all the way over to that halfway
// out, as the frame's light is half the day's by then)
fn rl_day_here(rl: RlVary) -> f32 {
    return mix(1.0, mix(0.015, 1.0, smoothstep(-0.12, 0.12, rl.sun.z)), smoothstep(0.0, 0.5, rlight.globe));
}

// how much of the blue hour's afterglow there is looking along `dir` (east, north, up), as the sky
// has it: towards the sun's azimuth, fading up the sky, as much below the horizon as at it
fn rl_afterglow_share(rl: RlVary, dir: vec3<f32>) -> f32 {
    let sun = rl_to_sun(rl).xy;
    let toward = 0.5 + 0.5 * dot(dir.xy, sun) / max(length(dir.xy) * length(sun), 1e-6);
    let elevation = degrees(asin(clamp(dir.z / max(length(dir), 1e-6), -1.0, 1.0)));
    return rlight.afterglow * RL_AFTERGLOW_MIX * pow(toward, RL_AFTERGLOW_POWER) * exp(-max(elevation, 0.0) / RL_AFTERGLOW_DEG);
}

// a linear colour mixed by `k` towards the afterglow on the screen (through the exposure and the
// gamma there and back), as the sky mixes it
fn rl_afterglow_mix(c: vec3<f32>, k: f32) -> vec3<f32> {
    let e = max(rlight.exposure, 1e-6);
    let shown = pow(clamp(c * e, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    return pow(mix(shown, RL_AFTERGLOW, k), vec3<f32>(2.2)) / e;
}

// the haze's colour seen along `dir`: in the blue hour warmer towards where the sun has set
fn rl_haze_toward(rl: RlVary, dir: vec3<f32>) -> vec3<f32> {
    if (rlight.afterglow <= 0.0) {
        return rlight.haze_color;
    }
    return rl_afterglow_mix(rlight.haze_color, rl_afterglow_share(rl, dir));
}

// the sky's light from a direction, with the sun's glow round it (and the blue hour's afterglow);
// below the horizon, the ground's
fn rl_sky(rl: RlVary, dir: vec3<f32>) -> vec3<f32> {
    let up = clamp(dir.z, -1.0, 1.0);
    var sky = mix(rlight.sky_horizon, rlight.sky_zenith, sqrt(max(up, 0.0)));
    let to_sun = max(dot(dir, rl_to_sun(rl)), 0.0);
    sky += rl_sun_light(rl) * (0.04 * pow(to_sun, 6.0) + 0.5 * pow(to_sun, 900.0));
    if (rlight.afterglow > 0.0) {
        sky = rl_afterglow_mix(sky, rl_afterglow_share(rl, dir));
    }
    // (the GLSL's smoothstep(0.0, -0.2, up), its edges turned round)
    return mix(sky, rlight.ground_color, 1.0 - smoothstep(-0.2, 0.0, up)) * rl_day_here(rl);
}

// all the light a surface facing `n` gets from the sky (a little less facing down): blue while the
// sun is strong, grey under cloud, a navy blue at night and through the blue hour
fn rl_irradiance(rl: RlVary, n: vec3<f32>) -> vec3<f32> {
    let sunny = clamp(dot(rlight.sun_color, vec3<f32>(0.2126, 0.7152, 0.0722)) / 0.6, 0.0, 1.0);
    let tint = mix(mix(vec3<f32>(1.0), RL_SHADE_TINT, sunny), RL_NIGHT_TINT, max(rlight.night, rlight.twilight));
    return vec3<f32>(rlight.ambient * rl_day_here(rl)) * mix(0.6, 1.0, clamp(0.5 + 0.5 * n.z, 0.0, 1.0)) * tint;
}

// the split-sum environment BRDF (Karis's fit for mobile, as Streets GL has it)
fn rl_env_brdf(n_dot_v: f32, roughness: f32) -> vec2<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a004 + r.zw;
}

// the lightning's colour (`look::twin::FLASH`)
const RL_FLASH: vec3<f32> = vec3<f32>(0.8, 0.88, 1.15);
// ...and a rocket's flame's (`FIRE`)
const RL_FIRE: vec3<f32> = vec3<f32>(1.5, 0.72, 0.26);

// a flash of lightning's light on a surface: from the bolt, strong within a kilometre; from the clouds
// it lights, faint and wide; and its glint on what is wet or smooth. As bright on the screen however
// bright the night is taken. (None in a terrain cover, which is kept: its surface adds it.)
fn rl_flash(rl: RlVary, diffuse: vec3<f32>, n: vec3<f32>, v: vec3<f32>, roughness: f32) -> vec3<f32> {
    if (rlight.flash.w <= 0.0 || globals.mercator.y > 0.5) {
        return vec3<f32>(0.0);
    }
    let to = rlight.flash.xyz + rl.eye;
    let d2 = dot(to, to);
    let l = to / max(sqrt(d2), 1.0);
    let h = normalize(l + v);
    let near = 1.0 / (1.0 + d2 / 1e6);
    let wide = 0.25 / (1.0 + d2 / 3e7);
    let sharp = clamp(2.0 / (roughness * roughness * roughness * roughness) - 2.0, 1.0, 90.0);
    let fresnel = 0.04 + 0.96 * pow(max(1.0 - dot(v, h), 0.0), 5.0);
    let glint = fresnel * (sharp + 2.0) / 8.0 * pow(max(dot(n, h), 0.0), sharp) * max(dot(n, l), 0.0) * wide;
    let lit = diffuse * (near * max(dot(n, l), 0.0) + wide * (0.5 + 0.5 * n.z)) + vec3<f32>(glint);
    return lit * mix(RL_FLASH, RL_FIRE, rlight.lamps.w) * rlight.flash.w / max(rlight.exposure, 1e-6);
}

// a surface lit by the sun (where `sun_visible`) and the sky: GGX, Smith-Schlick, Schlick's
// Fresnel; `glint` is how much of the sun's own reflection it shows (the GLSL's global `rl_glint`,
// 1 but where the water lowers it)
fn rl_shade(
    rl: RlVary,
    albedo: vec3<f32>,
    n: vec3<f32>,
    v: vec3<f32>,
    rough: f32,
    metalness: f32,
    ao: f32,
    sun_visible: f32,
    glint: f32,
) -> vec3<f32> {
    let l = rl_to_sun(rl);
    let roughness = clamp(rough, 0.04, 1.0);
    let n_dot_l = max(dot(n, l), 0.0);
    let n_dot_v = max(dot(n, v), 1e-3);
    let h = normalize(l + v);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);
    let f0 = mix(vec3<f32>(0.04), albedo, metalness);
    let fresnel = f0 + (1.0 - f0) * pow(max(1.0 - v_dot_h, 0.0), 5.0);
    let a = roughness * roughness;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let distribution = a2 / (RL_PI * d * d);
    let k = a * 0.5;
    let vis = 0.25 / max((n_dot_l * (1.0 - k) + k) * (n_dot_v * (1.0 - k) + k), 1e-4);
    let diffuse = albedo * (1.0 - metalness);
    let direct = ((1.0 - fresnel) * diffuse + fresnel * min(distribution * vis * RL_PI, 60.0) * glint) * rl_sun_light(rl) * n_dot_l * sun_visible;
    let brdf = rl_env_brdf(n_dot_v, roughness);
    let r = reflect(-v, n);
    let rough_sky = mix(1.0, rlight.ambient / RL_SKY_LIGHT, rlight.night);
    let env = mix(rl_sky(rl, r), rl_irradiance(rl, r) / max(rlight.ambient, 1e-3) * rough_sky, roughness);
    let specular = env * (f0 * brdf.x + brdf.y) * (1.0 - 0.5 * roughness);
    let lit = direct + (diffuse * rl_irradiance(rl, n) + specular) * ao;
    if (rlight.flash.w <= 0.0) {
        return lit;
    }
    return lit + rl_flash(rl, diffuse, n, v, roughness);
}

// how much of what is here gets through the air to the camera (`Look::clear_at`): the weather's
// haze (fog only from some way out, so the map stays readable) and aerial perspective, faint at the
// middle of the view and thick towards the horizon; draped on the 3D terrain its surface takes the
// air, as it is drawn
fn rl_clear(rl: RlVary) -> f32 {
    // (a terrain cover pass, stage 9, says so in `globals.mercator.y`: `layers::terrain::cover`)
    if (globals.mercator.y > 0.5) {
        return 1.0;
    }
    let d = length(rl.eye);
    let x = d * rlight.haze_aerial;
    return exp(-max(d - rlight.haze_start, 0.0) * rlight.haze_density - x * (RL_AERIAL_RAMP + x));
}

// the air between here and the camera: dimming and greying what is behind it and adding its own
// light (brighter towards the sun; in the blue hour the afterglow over the horizon there, as the
// sky just over it has it)
fn rl_aerial(rl: RlVary, c: vec3<f32>) -> vec3<f32> {
    let t = rl_clear(rl);
    let to_here = -rl.eye / max(length(rl.eye), 1e-3);
    let forward = pow(max(dot(to_here, rl_to_sun(rl)), 0.0), 8.0);
    var air = rlight.haze_color * rl_day_here(rl) + rl_sun_light(rl) * 0.06 * forward;
    if (rlight.afterglow > 0.0) {
        air = rl_afterglow_mix(air, rl_afterglow_share(rl, to_here));
    }
    let grey = vec3<f32>(dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)));
    return mix(c, grey, RL_AERIAL_GREY * (1.0 - t)) * t + air * (1.0 - t);
}

// how much of the sun the clouds let through here, drifting with the wind
fn rl_sun_visible(rl: RlVary) -> f32 {
    if (rlight.cloud_shadow <= 0.0) {
        return 1.0;
    }
    let c = rl.c + vec2<f32>(rlight.time * 0.0006, rlight.time * 0.00025);
    let n = 0.55 * rl_noise(c, 4.0) + 0.3 * rl_noise(c, 9.0) + 0.15 * rl_noise(c, 23.0);
    return 1.0 - rlight.cloud_shadow * smoothstep(0.46, 0.6, n);
}
