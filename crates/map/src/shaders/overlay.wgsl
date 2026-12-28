//!include lib/rlight.wgsl
//!include lib/deck.wgsl
// overlay.wgsl: what the realistic map lays on its ground under each tile's buildings (item R5;
// doc 04 §7.4, §7.6, §12): `building-layer.ts`'s `-foot` and `-shadow` sublayers with
// `realistic.ts`'s `FootShadeExtension` and `HazeFadeExtension` (R:921-965). The Rust side is
// `layers::building_shadows`; both are drawn with the shadows' stencil rule (`DrawState::SHADOW`).
//
// Entry points:
// - `vs_shadow`/`fs_shadow`: the shadows, deck's SolidPolygonLayer as `fill.wgsl` draws it (filled,
//   not extruded, `material: false`: the colour as it is), its one colour (`getFillColor`, the
//   tile's alpha) from group 3, then what `HazeFadeExtension` injects at `fs:DECKGL_FILTER_COLOR`,
//   `color.a *= rl_clear();`.
// - `vs_foot`/`fs_foot`: the foot shade, the band `layers::building_shadows::foot_shade` lays along
//   the walls (the shape of deck's PathLayer), with what `FootShadeExtension` injects at
//   `fs:DECKGL_FILTER_COLOR`:
//     float across = 1.0 - min(abs(geometry.uv.x), 1.0);
//     color.a *= across * rl_clear();
//   (`geometry.uv` is the path's `vPathPosition`: across the line −1 to 1).
//
// What differs from the GLSL (doc 04 §16.2): the bind groups. `rlight` is group 2 (lib/rlight.wgsl),
// so the shadows' colour is group 3 (deck's own uniforms have no group of their own); the foot
// shade's colour is a constant here (the layer has only the one). `rl_clear` reads only
// `rl_eye`, so that is the one varying of the light handed on, as `hillshade.wgsl` does.

// ------------------------------------------------------------------ shadows

// How strong the tile's shadows and foot shade are in this view (`tess::shadow_presence`: gone
// high above the clouds and far out), handed on as its frame's `pad.y` (`[0, 2]`, a whole frame,
// reads 1).
fn shadow_presence() -> f32 {
    return clamp(frame.pad.y, 0.0, 1.0);
}

// `layers::building_shadows::ShadowUniform`: a tile's shadow colour, `[...shadowColor, alpha] / 255`.
struct TileShadow {
    color: vec4<f32>,
}

@group(3) @binding(0) var<uniform> tile_shadow: TileShadow;

struct ShadowOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`: to the camera from here, metres east, north and up
    @location(0) eye: vec3<f32>,
}

// a shadow's corner on the ground: (u, v) tile units, `v` south (`positionFormat: "XY"`)
@vertex
fn vs_shadow(@location(0) position: vec2<f32>) -> ShadowOut {
    let local = vec3<f32>(position, 0.0);
    let p = project_local(local);
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(position)));
    var out: ShadowOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    return out;
}

@fragment
fn fs_shadow(in: ShadowOut) -> @location(0) vec4<f32> {
    // vColor = vec4(colors.rgb, colors.a * layer.opacity), opacity 1
    var color = tile_shadow.color;
    // `fs:DECKGL_FILTER_COLOR` (HAZE_FADE)
    let rl = RlVary(in.eye, vec3<f32>(0.0, 0.0, 1.0), vec2<f32>(0.0), vec2<f32>(0.0));
    color.a = color.a * rl_clear(rl) * shadow_presence();
    return color;
}

// ------------------------------------------------------------------ the foot shade

// `layers::building_shadows::SHADOW_COLOR` at `FOOT_SHADE_ALPHA` (0.42), in 255ths
const FOOT_COLOR = vec4<f32>(6.0, 12.0, 28.0, 107.0) / 255.0;

struct FootOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`
    @location(0) eye: vec3<f32>,
    // across the band, −1 to 1 from edge to edge
    @location(1) across: f32,
}

// a corner of the band on the ground: (u, v) tile units, and across it
@vertex
fn vs_foot(@location(0) corner: vec3<f32>) -> FootOut {
    let p = project_local(vec3<f32>(corner.xy, 0.0));
    return FootOut(p.clip, rl_vertex(p.rel, rl_mercator(local_offset(corner.xy))).eye, corner.z);
}

@fragment
fn fs_foot(in: FootOut) -> @location(0) vec4<f32> {
    var color = FOOT_COLOR;
    // `fs:DECKGL_FILTER_COLOR` (FOOT_SHADE): darkest on the line, nothing at its edges, and into
    // the distance's air
    let across = 1.0 - min(abs(in.across), 1.0);
    let rl = RlVary(in.eye, vec3<f32>(0.0, 0.0, 1.0), vec2<f32>(0.0), vec2<f32>(0.0));
    color.a = color.a * across * rl_clear(rl) * shadow_presence();
    return color;
}
