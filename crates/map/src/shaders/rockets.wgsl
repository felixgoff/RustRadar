//!include lib/rlight.wgsl
// rockets.wgsl: a rocket's flame, smoke and trail (`layers::rockets`). Smoke and glows are discs turned to
// the camera, the flame and the far trail strips between two ends. Their colours are multiplied by how
// thick they are already: a thickness of 0 only adds light. All of it is kept inside the depth drawn (the
// flat map ends a few kilometres off, a rocket goes far higher).

const SMOKE: f32 = 0.86;
const FIRE: vec3<f32> = vec3<f32>(1.0, 0.5, 0.17);
// the haze lies low: it thins to a third in so many metres
const HAZE_M: f32 = 2500.0;

// how many CSS pixels a metre is at a clip position
fn pixels_at(w: f32) -> f32 {
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    return globals.pixels_per_unit * globals.centre.z * focal_w / w;
}

fn kept(clip: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clip.xy, min(clip.z, clip.w * 0.99999), clip.w);
}

// from here to the camera, as long as the air between is thick
fn through_air(eye: vec3<f32>, height: f32) -> vec3<f32> {
    let camera = max(height + eye.z, 0.0);
    let low = min(height, camera) / HAZE_M;
    let x = max(abs(height - camera) / HAZE_M, 1e-3);
    return eye * (exp(-max(low, 0.0)) * (1.0 - exp(-x)) / x);
}

struct PuffIn {
    @location(0) at: vec3<f32>,
    // its radius, metres, and at least so many CSS pixels
    @location(1) size: vec2<f32>,
    // how thick, how much the flame lights it, a random number, and 1 for a glow
    @location(2) kind: vec4<f32>,
    // smoke: the sun's light there; a glow: its colour
    @location(3) light: vec3<f32>,
}

struct PuffOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(linear) at: vec2<f32>,
    @location(1) @interpolate(flat) kind: vec4<f32>,
    @location(2) @interpolate(flat) light: vec3<f32>,
    @location(3) @interpolate(flat) eye: vec3<f32>,
    @location(4) @interpolate(flat) sun: vec3<f32>,
    @location(5) @interpolate(flat) whole: vec3<f32>,
}

@vertex
fn vs_puff(@builtin(vertex_index) index: u32, s: PuffIn) -> PuffOut {
    var out: PuffOut;
    let p = project_local(s.at);
    if (p.clip.w <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    let radius = max(s.size.x * pixels_at(p.clip.w), s.size.y);
    out.clip = kept(p.clip + vec4<f32>(corner * radius * 2.0 / globals.viewport.xy * p.clip.w, 0.0, 0.0));
    // (as deep as its top, or what lies on the ground cuts a straight line through it)
    let top = project_local(s.at + vec3<f32>(0.0, 0.0, select(min(s.size.x, 60.0), s.size.x, s.kind.w > 0.5)));
    if (top.clip.w > 0.0) {
        out.clip.z = min(out.clip.z, top.clip.z / top.clip.w * p.clip.w);
    }
    out.at = corner;
    out.kind = s.kind;
    out.light = s.light;
    let rl = rl_vertex(p.rel, vec2<f32>(0.0));
    out.sun = rl.sun;
    out.eye = through_air(rl.eye, s.at.z);
    out.whole = rl.eye;
    return out;
}

@fragment
fn fs_puff(in: PuffOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.at, in.at);
    let rl = RlVary(in.eye, in.sun, vec2<f32>(0.0), vec2<f32>(0.0));
    if (in.kind.w > 0.5) {
        let shine = max(exp(-5.0 * r2) - 0.0067, 0.0) + 0.6 * exp(-40.0 * r2);
        return vec4<f32>(in.light * shine * in.kind.x * rl_clear(rl), 0.0);
    }
    let t = in.at * 0.16 + in.kind.z * vec2<f32>(7.0, 3.0);
    let n = 0.5 * rl_noise(t, 9.0) + 0.3 * rl_noise(t, 23.0) + 0.2 * rl_noise(t, 53.0);
    // (billows eat into its edge, or each would show as a ball)
    let thick = in.kind.x * (1.0 - smoothstep(0.2, 1.0, sqrt(r2) + 1.1 * (n - 0.5) * (1.0 - r2))) * (1.0 - smoothstep(0.8, 1.0, r2));
    // a ball, lit from where the sun is
    let v = normalize(in.eye);
    let right = normalize(cross(vec3<f32>(0.0, 0.0, 1.0), v) + vec3<f32>(1e-4, 0.0, 0.0));
    let up = cross(v, right);
    let round = normalize(right * in.at.x + up * in.at.y + v * (0.5 + 1.6 * n));
    let turned = clamp(0.5 + 0.5 * dot(round, normalize(in.sun)), 0.0, 1.0);
    let sun = in.light * (0.3 + 0.7 * turned) / max(rlight.exposure, 1e-6);
    let fire = FIRE * in.kind.y * (0.9 + 0.5 * n) / max(rlight.exposure, 1e-6);
    // (the sky's light, less blue than on the ground and stronger at dusk: smoke scatters all of it)
    let sky = rl_irradiance(rl, round);
    let pale = mix(sky, vec3<f32>(dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722))), 0.6) * (1.0 + 1.5 * rlight.twilight);
    let c = SMOKE * (0.85 + 0.3 * n) * (sun + pale) + fire
        // (what a flash or the rocket's own flame lights the ground with)
        + rl_flash(RlVary(in.whole, in.sun, rl.t, rl.c), vec3<f32>(SMOKE), round, v, 1.0);
    return vec4<f32>(rl_display(rl_aerial(rl, c)) * thick, thick);
}

struct StripIn {
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    // half its width at each end, metres, at least so many CSS pixels, and for a flame 1 and how much its
    // shock diamonds show (0 to 1)
    @location(2) size: vec4<f32>,
    @location(3) colour: vec4<f32>,
}

struct StripOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(linear) at: vec2<f32>,
    @location(1) @interpolate(flat) colour: vec4<f32>,
    @location(2) @interpolate(flat) flame: f32,
}

@vertex
fn vs_strip(@builtin(vertex_index) index: u32, s: StripIn) -> StripOut {
    var out: StripOut;
    let a = project_local(s.a);
    let b = project_local(s.b);
    if (a.clip.w <= 0.0 || b.clip.w <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let screen = globals.viewport.xy;
    let way = (b.clip.xy / b.clip.w - a.clip.xy / a.clip.w) * 0.5 * screen;
    let long = length(way);
    let along = select(vec2<f32>(0.0, 1.0), way / max(long, 1e-6), long > 1e-6);
    let end = f32(index >> 1u);
    let side = f32(index & 1u) * 2.0 - 1.0;
    let here = select(a.clip, b.clip, end > 0.5);
    let half = max(select(s.size.x, s.size.y, end > 0.5) * pixels_at(here.w), s.size.z);
    out.clip = kept(here + vec4<f32>(vec2<f32>(-along.y, along.x) * side * half * 2.0 / screen * here.w, 0.0, 0.0));
    out.at = vec2<f32>(end, side);
    out.flame = s.size.w;
    let eye = rl_vertex(a.rel, vec2<f32>(0.0));
    let clear = rl_clear(RlVary(through_air(eye.eye, s.a.z), eye.sun, eye.t, eye.c));
    out.colour = s.colour * clear;
    return out;
}

@fragment
fn fs_strip(in: StripOut) -> @location(0) vec4<f32> {
    if (in.flame > 0.5) {
        return vec4<f32>(flame(in.at, in.colour.rgb, in.flame - 1.0), 0.0);
    }
    let across = max(exp(-3.5 * in.at.y * in.at.y) - 0.03, 0.0);
    return in.colour * across;
}

// A flame's light: from the nozzles' width it opens, its edge torn by what streams past, about a white core
// that dies first; `at` along it (0 to 1) and across (-1 to 1).
fn flame(at: vec2<f32>, colour: vec3<f32>, diamonds: f32) -> vec3<f32> {
    let s = at.x;
    // (in thin air it bursts out from the nozzle: a cone)
    let low = sqrt(diamonds);
    let open = smoothstep(0.0, 0.6, s);
    let y = at.y / mix(0.34 * low, 1.0, mix(sqrt(open), open, low));
    // (`rl_noise` repeats every whole step)
    let past = fract(rlight.time * 1.7);
    let n = 0.6 * rl_noise(vec2<f32>(0.31 * at.y + 0.5, 0.9 * s - past), 11.0) + 0.4 * rl_noise(vec2<f32>(0.4 * at.y + 0.2, 1.4 * s - past), 29.0);
    let left = 1.0 - s;
    let body = (1.0 - smoothstep(0.1, 1.0, abs(y) + 1.2 * (n - 0.5) * smoothstep(0.0, 0.5, s))) * left * left * (0.7 + 0.6 * n);
    let core = exp(-9.0 * y * y) * left * left * left;
    let shock = 0.5 + 0.5 * cos(62.0 * s);
    let bright = diamonds * shock * shock * exp(-5.0 * s - 26.0 * y * y);
    let edge = 1.0 - smoothstep(0.85, 1.0, abs(at.y));
    return (colour * body + mix(colour, vec3<f32>(1.0, 0.95, 0.85), 0.75) * (1.5 * core + 0.9 * bright)) * edge * smoothstep(0.0, 0.015, s);
}
