//!include lib/rlight.wgsl
// strut.wgsl: the thin bars and wires of the realistic map's objects (`layers::objects`,
// `scene::objects::Strut`): pylons, masts, fences, power lines. One instance a strut, a strip
// between its two ends turned to the camera, as wide as it is but never under `HAIR_PX`: a thinner
// one is that wide and fainter instead, so a lattice far off fades and does not shimmer. Tested
// against the depth without writing it.

// the least it is wide, CSS pixels, and the faintest that is still drawn
const HAIR_PX: f32 = 1.0;
const FAINTEST: f32 = 0.06;
// the floodlights' light on a launch pad's
const FLOOD: vec3<f32> = vec3<f32>(0.34, 0.32, 0.27);

struct StrutIn {
    // its ends: local u, v (frame units) and metres up, the ground included
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    @location(2) width_m: f32,
    // sRGB; a: 1 where floodlights light it at night
    @location(3) colour: vec4<f32>,
}

struct StrutOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    @location(4) @interpolate(flat) colour: vec4<f32>,
    @location(5) @interpolate(flat) lit: f32,
}

@vertex
fn vs_strut(@builtin(vertex_index) index: u32, s: StrutIn) -> StrutOut {
    var out: StrutOut;
    let a = project_local(s.a);
    let b = project_local(s.b);
    let end = index >> 1u;
    let here = select(s.a, s.b, end == 1u);
    var p = a;
    if (end == 1u) {
        p = b;
    }
    let size = globals.viewport.xy;
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let w = max(min(a.clip.w, b.clip.w), 1e-6);
    let pixels = s.width_m * globals.pixels_per_unit * globals.centre.z * focal_w / w;
    let shown = clamp(1.4 * pixels / HAIR_PX, 0.0, 1.0);
    let way = (b.clip.xy / b.clip.w - a.clip.xy / a.clip.w) * size;
    if (a.clip.w <= 0.0 || b.clip.w <= 0.0 || shown < FAINTEST) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let along = select(vec2<f32>(1.0, 0.0), normalize(way), dot(way, way) > 1e-12);
    let side = f32(index & 1u) * 2.0 - 1.0;
    let half = 0.5 * max(s.width_m * globals.pixels_per_unit * globals.centre.z * focal_w / p.clip.w, HAIR_PX);
    out.clip = p.clip;
    out.clip += vec4<f32>(vec2<f32>(-along.y, along.x) * (side * half * 2.0) / size * p.clip.w, 0.0, 0.0);
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(here.xy)));
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.colour = vec4<f32>(s.colour.rgb, shown);
    out.lit = s.colour.a * max(rlight.night, rlight.twilight);
    return out;
}

@fragment
fn fs_strut(o: StrutOut) -> @location(0) vec4<f32> {
    let rl = RlVary(o.eye, o.sun, o.t, o.c);
    let v = normalize(rl.eye);
    // (round: the side seen is lit from about where it faces)
    let n = normalize(v + vec3<f32>(0.0, 0.0, 0.6));
    let albedo = rl_linear(o.colour.rgb);
    let c = rl_shade(rl, albedo, n, v, 0.6, 0.2, 1.0, rl_sun_visible(rl), 1.0) + albedo * (o.lit * FLOOD);
    return vec4<f32>(rl_display(rl_aerial(rl, c)), o.colour.a);
}
