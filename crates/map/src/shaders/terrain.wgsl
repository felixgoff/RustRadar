//!include lib/rlight.wgsl
//!include lib/mesh_light.wgsl
// terrain.wgsl: the 3D surface with what is draped over it (item Z2, `layers/terrain/cover.rs`;
// doc 04 §12, §14.3; plan 1.4.12). deck.gl's TerrainLayer (a SimpleMeshLayer per height tile)
// under `TerrainExtension`'s cover: the tile's mesh as `terrain_surface.wgsl` draws it (Z1), its
// colour the cover texture over the mesh colour, and on the realistic map the air between it and
// the camera (`TERRAIN_AIR`).
//
// - Vertex: the tile's RTIN mesh in its local Mercator frame (`(u, v)` in tile units, the height in
//   metres), the height first raised to the sea's (`SeaLevelExtension`); `(u, v)` is where the
//   tile's cover is sampled (deck: `(terrainMercPos − bounds.xy) / bounds.zw`, the cover's bounds
//   being the tile's square); the light's terms (`rl_vertex`) for the air.
// - Fragment: `TERRAIN_MODE_USE_COVER`'s `color = pixel + color · (1 − pixel.a)` (the cover holds
//   colours premultiplied by their coverage, drawn over a clear transparent texture), then
//   the smooth normal (from each vertex's slope) and Phong lighting on that colour, as
//   `terrain_surface.wgsl` lights the bare mesh (deck's `material: false` is the default Phong
//   material, which lights the draped colour too). `fs_air`, the realistic map's, does not light it
//   again (its cover is lit already, and the rig's highlight made the ground a mirror): the rig
//   only shades the relief, as a share of what flat ground would get. It adds `TERRAIN_AIR` at the end
//   (`realistic.ts:979-983`): `rgb = rgb · t + display(air) · (1 − t) · a`, with `t = rl_clear()`
//   and `air = rl_aerial(0) / max(1 − t, 1e-4)`, in display space over the draped colour.
//
// Bind groups: 0 globals, 1 frame (lib/project.wgsl), 2 the light (`look::RLight`, binding 0, as
// lib/rlight.wgsl has it), the rig (binding 1) and the style (binding 2), 3 the tile's cover.

@group(2) @binding(1) var<uniform> lights: Lights;
@group(2) @binding(2) var<uniform> style: Style;
// the tile's cover (a transparent texel where it has none), premultiplied RGBA, row 0 north
@group(3) @binding(0) var cover: texture_2d<f32>;
@group(3) @binding(1) var cover_sampler: sampler;

struct Varyings {
    @builtin(position) clip: vec4<f32>,
    // the fragment in the render frame, relative to the view centre (common units)
    @location(0) rel: vec3<f32>,
    // where it is in its tile, tile units (`u` east, `v` south)
    @location(1) uv: vec2<f32>,
    // `rl_vertex`'s `eye` and `sun` (what the air needs)
    @location(2) eye: vec3<f32>,
    @location(3) sun: vec3<f32>,
    // its smooth normal in the render frame, and flat ground's there
    @location(4) normal: vec3<f32>,
    @location(5) up: vec3<f32>,
}

// The surface's normal in the render frame from its slope (metres of height per tile unit east and
// south, averaged on the CPU over the triangles round the vertex), so the relief is lit smooth
// rather than facet by facet.
fn surface_normal(local: vec3<f32>, slope: vec2<f32>) -> vec3<f32> {
    let step = 1.0 / 256.0;
    let p0 = project_local(local).rel;
    let tu = project_local(local + vec3<f32>(step, 0.0, step * slope.x)).rel - p0;
    let tv = project_local(local + vec3<f32>(0.0, step, step * slope.y)).rel - p0;
    let up = project_local(local + vec3<f32>(0.0, 0.0, 1.0)).rel - p0;
    let n = cross(tu, tv);
    return unit(select(n, -n, dot(n, up) < 0.0));
}

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) slope: vec2<f32>) -> Varyings {
    // no lower than the sea, where the surface is flat
    let local = vec3<f32>(position.xy, max(position.z, 0.0));
    let p = project_local(local);
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(local.xy)));
    var out: Varyings;
    out.clip = p.clip;
    out.rel = p.rel;
    out.uv = position.xy;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.normal = surface_normal(local, select(slope, vec2<f32>(0.0), position.z <= 0.0));
    out.up = surface_normal(local, vec2<f32>(0.0));
    return out;
}

// The draped colour over the mesh colour (uniform control flow: the derivatives and the cover's
// sample come before any branch).
fn draped(in: Varyings) -> vec4<f32> {
    let pixel = textureSample(cover, cover_sampler, in.uv);
    return pixel + style.color * (1.0 - pixel.a);
}

@fragment
fn fs(in: Varyings) -> @location(0) vec4<f32> {
    let color = draped(in);
    let rgb = shade(lights, style, color.rgb, globals.camera_render, in.rel, unit(in.normal), lights.key_render);
    return vec4<f32>(rgb, color.a * style.opacity);
}

// How the rig shades ground facing `normal` against flat ground here, without its highlight.
fn relief(in: Varyings, normal: vec3<f32>) -> f32 {
    var matte = style;
    matte.specular = vec3<f32>(0.0);
    let white = vec3<f32>(1.0);
    let here = shade(lights, matte, white, globals.camera_render, in.rel, normal, lights.key_render);
    let flat_ground = shade(lights, matte, white, globals.camera_render, in.rel, unit(in.up), lights.key_render);
    return here.g / max(flat_ground.g, 1e-3);
}

// The realistic map's: with the air between the surface and the camera (`TERRAIN_AIR`).
@fragment
fn fs_air(in: Varyings) -> @location(0) vec4<f32> {
    let color = draped(in);
    let lit = vec4<f32>(color.rgb * relief(in, unit(in.normal)), color.a * style.opacity);
    let rl = RlVary(in.eye, in.sun, vec2<f32>(0.0), vec2<f32>(0.0));
    let t = rl_clear(rl);
    let air = rl_aerial(rl, vec3<f32>(0.0)) / max(1.0 - t, 1e-4);
    return vec4<f32>(lit.rgb * t + rl_display(air) * (1.0 - t) * lit.a, lit.a);
}
