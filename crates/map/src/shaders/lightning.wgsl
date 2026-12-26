//!include lib/rlight.wgsl
// lightning.wgsl: lightning (`layers::lightning`). A channel is strips turned to the camera, one a
// piece: a thin white core and the glow of the air round it, the brighter of it and what is behind it
// kept (the pieces overlap where they meet). A cloud lit from inside, seen from above, is a patch with
// uneven edges, added on, as bright as the cloud picture is thick there.

// the core's width: metres, and at least and at most CSS pixels; the glow's: metres and the same
const CORE_M: f32 = 3.0;
const CORE_PX: vec2<f32> = vec2<f32>(1.1, 3.0);
const GLOW_M: f32 = 22.0;
const GLOW_PX: vec2<f32> = vec2<f32>(3.0, 22.0);
const WHITE: vec3<f32> = vec3<f32>(0.92, 0.94, 1.0);
const VIOLET: vec3<f32> = vec3<f32>(0.5, 0.42, 1.0);
const GLOW: vec3<f32> = vec3<f32>(0.34, 0.38, 1.0);
// how much more of the blue than of the red is lost in the air
const REDDEN: vec3<f32> = vec3<f32>(0.9, 1.0, 1.12);

struct PieceIn {
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    // how bright, how far cooled
    @location(2) light: vec2<f32>,
}

struct PieceOut {
    @builtin(position) clip: vec4<f32>,
    // CSS pixels along and across it from its first end (times w: straight on the screen)
    @location(0) @interpolate(linear) at: vec2<f32>,
    // its length, the core's and the glow's half widths, CSS pixels
    @location(1) @interpolate(flat) size: vec3<f32>,
    @location(2) @interpolate(flat) light: vec2<f32>,
    // how much gets through the air
    @location(3) @interpolate(flat) clear: f32,
}

@vertex
fn vs_piece(@builtin(vertex_index) index: u32, s: PieceIn) -> PieceOut {
    var out: PieceOut;
    let a = project_local(s.a);
    let b = project_local(s.b);
    if (a.clip.w <= 0.0 || b.clip.w <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let screen = globals.viewport.xy;
    let way = (b.clip.xy / b.clip.w - a.clip.xy / a.clip.w) * 0.5 * screen;
    let length = length(way);
    let along = select(vec2<f32>(1.0, 0.0), way / max(length, 1e-6), length > 1e-6);
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let px = globals.pixels_per_unit * globals.centre.z * focal_w / min(a.clip.w, b.clip.w);
    // (the weaker the thinner)
    let core = 0.5 * clamp(CORE_M * px, CORE_PX.x, CORE_PX.y) * mix(0.45, 1.0, min(s.light.x, 1.0));
    let glow = clamp(GLOW_M * px, GLOW_PX.x, GLOW_PX.y);
    let reach = 2.6 * glow;
    let end = f32(index >> 1u);
    let side = f32(index & 1u) * 2.0 - 1.0;
    let near_end = select(a.clip, b.clip, end > 0.5);
    let beyond = along * (end * 2.0 - 1.0) * reach + vec2<f32>(-along.y, along.x) * side * reach;
    out.clip = near_end + vec4<f32>(beyond * 2.0 / screen * near_end.w, 0.0, 0.0);
    out.at = vec2<f32>(end * length + (end * 2.0 - 1.0) * reach, side * reach);
    out.size = vec3<f32>(length, core, glow);
    out.light = s.light;
    let rl = rl_vertex(a.rel, vec2<f32>(0.0));
    out.clear = rl_clear(RlVary(rl.eye, rl.sun, rl.t, rl.c));
    return out;
}

@fragment
fn fs_piece(in: PieceOut) -> @location(0) vec4<f32> {
    let off = length(vec2<f32>(in.at.x - clamp(in.at.x, 0.0, in.size.x), in.at.y));
    let core = 1.0 - smoothstep(in.size.y - 0.5, in.size.y + 0.5, off);
    let r = off / in.size.z;
    let glow = 0.75 * exp(-3.0 * r) + 0.25 * exp(-r * r);
    let bright = in.light.x;
    let colour = mix(WHITE, VIOLET, 0.8 * in.light.y);
    let lit = colour * core * bright * 3.0 + GLOW * glow * bright * 0.16;
    let through = pow(vec3<f32>(in.clear), REDDEN);
    return vec4<f32>(pow(min(lit * through, vec3<f32>(rl_peak())), vec3<f32>(1.0 / 2.2)), 1.0);
}

@group(3) @binding(0) var clouds: texture_2d<f32>;
@group(3) @binding(1) var clouds_sampler: sampler;

struct PatchIn {
    @location(0) at: vec3<f32>,
    // how far it reaches: local units, degrees of longitude and latitude
    @location(1) reach: vec3<f32>,
    @location(2) place: vec2<f32>,
    // how bright, how much it is seen from space (the cloud picture counts, the haze below the clouds'
    // tops does not), a random number
    @location(3) light: vec3<f32>,
}

struct PatchOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) light: vec3<f32>,
    @location(3) @interpolate(flat) clear: f32,
}

@vertex
fn vs_patch(@builtin(vertex_index) index: u32, s: PatchIn) -> PatchOut {
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    var out: PatchOut;
    let p = project_local(s.at + vec3<f32>(corner.x * s.reach.x, -corner.y * s.reach.x, 0.0));
    out.clip = p.clip;
    out.at = corner;
    let place = s.place + corner * s.reach.yz;
    // (the picture runs from 85° north to 85° south)
    out.uv = vec2<f32>((place.x + 180.0) / 360.0, (85.0 - place.y) / 170.0);
    out.light = s.light;
    let rl = rl_vertex(project_local(s.at).rel, vec2<f32>(0.0));
    out.clear = mix(rl_clear(RlVary(rl.eye, rl.sun, rl.t, rl.c)), 1.0, s.light.y);
    return out;
}

@fragment
fn fs_patch(in: PatchOut) -> @location(0) vec4<f32> {
    // (never quite dark: the picture is hours old at worst, the lightning minutes)
    let cover = mix(1.0, 0.3 + 0.7 * smoothstep(0.33, 0.62, textureSample(clouds, clouds_sampler, in.uv).r), in.light.y);
    // brightest off its middle (from space: close by it is over its bolt), its edge uneven
    let own = in.light.z * 6.2832;
    let t = in.at * 0.25 + in.light.z * 7.0;
    let n = 0.6 * rl_noise(t, 8.0) + 0.4 * rl_noise(t, 19.0);
    let off = in.at - mix(0.04, 0.22, in.light.y) * vec2<f32>(sin(own), cos(own));
    let r = length(off) * (0.75 + 0.7 * n);
    let shape = exp(-7.0 * r * r) * (0.45 + 0.9 * n) * (1.0 - smoothstep(0.75, 1.0, max(abs(in.at.x), abs(in.at.y))));
    return vec4<f32>(vec3<f32>(0.66, 0.74, 1.0) * min(in.light.x, 4.0) * shape * cover * in.clear, 1.0);
}
