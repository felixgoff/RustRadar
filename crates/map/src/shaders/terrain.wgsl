//!include lib/seen_ground.wgsl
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
//   only shades the relief, as a share of what flat ground would get. Then, in linear light as the
//   flat ground has them, what its cover leaves out because it changes with the view
//   (lib/seen_ground.wgsl): the sky in its water, the towns' glow, and the air (`TERRAIN_AIR`).
//   So flat terrain looks as the flat ground under it, and squares drawn at different moments match.
// - `rise` (`terrain::rise`): how much of its relief the surface has, 0 (flat, the draped colours
//   as they are) from far out, where the flat map takes over, to 1 close in.
//
// Bind groups: 0 globals, 1 frame (lib/project.wgsl), 2 the light (`look::RLight`, binding 0, as
// lib/rlight.wgsl has it), the rig (binding 1), the style (binding 2), the rise (3) and the pictures
// and samplers of lib/seen_ground.wgsl (4 to 7), 3 the tile's cover.

@group(2) @binding(1) var<uniform> lights: Lights;
@group(2) @binding(2) var<uniform> style: Style;
@group(2) @binding(3) var<uniform> rise: vec4<f32>;
@group(2) @binding(4) var water_normal: texture_2d<f32>;
@group(2) @binding(5) var earth_night: texture_2d<f32>;
@group(2) @binding(6) var repeat_sampler: sampler;
@group(2) @binding(7) var globe_sampler: sampler;
// the tile's cover (a transparent texel where it has none), premultiplied RGBA, row 0 north
@group(3) @binding(0) var cover: texture_2d<f32>;
@group(3) @binding(1) var cover_sampler: sampler;

// The water's roughness (`scene::ground`'s surface table has the same).
const WATER_ROUGH: f32 = 0.05;

struct Varyings {
    // (invariant: `fs_water`'s pass meets the depth the surface's wrote)
    @builtin(position) @invariant clip: vec4<f32>,
    // the fragment in the render frame, relative to the view centre (common units)
    @location(0) rel: vec3<f32>,
    // where it is in its tile, tile units (`u` east, `v` south)
    @location(1) uv: vec2<f32>,
    // `rl_vertex`'s
    @location(2) eye: vec3<f32>,
    @location(3) sun: vec3<f32>,
    @location(6) t: vec2<f32>,
    @location(7) c: vec2<f32>,
    // where it is on the pictures of the Earth (`earth_place`)
    @location(8) place: vec2<f32>,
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
    let local = vec3<f32>(position.xy, max(position.z, 0.0) * rise.x);
    let p = project_local(local);
    let d = local_offset(local.xy);
    let rl = rl_vertex(p.rel, rl_mercator(d));
    var out: Varyings;
    out.clip = p.clip;
    out.rel = p.rel;
    out.uv = position.xy;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.place = earth_place(d);
    out.normal = surface_normal(local, select(slope * rise.x, vec2<f32>(0.0), position.z <= 0.0));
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
    return vec4<f32>(mix(color.rgb, rgb, rise.x), color.a * style.opacity);
}

// How the rig shades ground facing `normal` against flat ground here, without its highlight: `shade`
// of white, both at once (`shade` works the highlight out even in black, 5 % of a mountain view on
// an Apple M2).
fn relief(in: Varyings, normal: vec3<f32>) -> f32 {
    let v = unit(globals.camera_render - in.rel);
    let up = unit(in.up);
    let camera = max(vec2<f32>(dot(normal, v), dot(up, v)), vec2<f32>(0.0));
    let key = max(-vec2<f32>(dot(normal, lights.key_render), dot(up, lights.key_render)), vec2<f32>(0.0));
    let light = style.ambient * lights.ambient.g + style.diffuse * (camera * lights.camera.g + key * lights.key.g);
    return light.x / max(light.y, 1e-3);
}

// How much of a draped colour is grass or bare land (not pavement, paint, sand or water).
fn vegetation(c: vec3<f32>) -> f32 {
    let g = max(c.g, 1e-3);
    return smoothstep(0.1, 0.2, (c.g - c.b) / g) * (1.0 - smoothstep(1.12, 1.25, c.r / g));
}

const EDGE_M: f32 = 7.0;

// The cover's colour `c` at `uv` with one kind of grass running into the next over a few ragged
// metres, not along the map's straight edges; pavement and paint stay sharp, and grass beside
// them is worn. `metres` a pixel spans, `per_metre` tile units a metre.
fn soft_edges(c: vec3<f32>, uv: vec2<f32>, t: vec2<f32>, metres: f32, per_metre: f32) -> vec3<f32> {
    let own = vegetation(c) * (1.0 - smoothstep(0.6, 2.0, metres));
    if (own <= 0.0) {
        return c;
    }
    let light = max(c.g, 1e-3);
    let turn = 6.2832 * rl_noise(t, floor(rlight.period_metres / 1.7));
    var sum = c;
    var weight = 1.0;
    var worn = 0.0;
    var varied = 0.0;
    // (outermost first: where the first four are all as here there is no edge near, so no more)
    for (var i = 11; i >= 0 && (i > 7 || varied > 0.06); i--) {
        // a spiral out to EDGE_M
        let a = turn + 2.4 * f32(i);
        let r = EDGE_M * sqrt((f32(i) + 0.5) / 12.0);
        let s = textureSampleLevel(cover, cover_sampler, uv + vec2<f32>(cos(a), sin(a)) * r * per_metre, 0.0).rgb;
        let grass = vegetation(s);
        varied = max(varied, length(s - c) / light);
        // (not over a shadow's edge)
        let ratio = s.g / light;
        let w = grass * smoothstep(0.6, 0.75, ratio) * (1.0 - smoothstep(1.35, 1.6, ratio));
        sum += s * w;
        weight += w;
        worn += (1.0 - grass) * (1.0 - r / EDGE_M);
    }
    let blended = sum / weight * mix(vec3<f32>(1.0), vec3<f32>(0.94, 0.93, 0.87), clamp(worn / 2.5, 0.0, 1.0));
    return mix(c, blended, own);
}

// The realistic map's: with what its cover leaves out and the air between the surface and the
// camera.
@fragment
fn fs_air(in: Varyings) -> @location(0) vec4<f32> {
    let pixel = textureSample(cover, cover_sampler, in.uv);
    let dpdx_place = dpdx(in.place);
    let dpdy_place = dpdy(in.place);
    let dtdx = dpdx(in.t);
    let dtdy = dpdy(in.t);
    let dpdx_uv = dpdx(in.uv);
    let rl = RlVary(in.eye, in.sun, in.t, in.c);
    let v = normalize(rl.eye);
    // (a cover's alpha: 1 on land, BUILT_COVER on built land, WATER_COVER on water, 0 where nothing is
    // draped)
    let bare = max(1.0 - pixel.a / WATER_COVER, 0.0);
    let water = clamp((WATER_BELOW - pixel.a) / (WATER_BELOW - WATER_COVER), 0.0, 1.0) * (1.0 - bare);
    let built = max(1.0 - abs(pixel.a - BUILT_COVER) / (1.0 - BUILT_COVER), 0.0);
    // (read where it shows alone: in how open the sea is, and where the far lamps are lit in the
    // built land and, from far out, in the towns' glow)
    let far = far_lamps(rl);
    var picture = vec4<f32>(0.0);
    if (water > 0.0 || (far > 0.0 && (built > 0.0 || length(rl.eye) > CITY_LIGHTS_GONE_M.x))) {
        picture = night_picture(earth_night, globe_sampler, in.place, dpdx_place, dpdy_place);
    }
    let cells = rl_cells(in.t);
    let metres = cells * rlight.period_metres;
    let per_metre = length(dpdx_uv) / max(length(dtdx) * rlight.period_metres, 1e-12);
    let soft = soft_edges(pixel.rgb, in.uv, in.t, metres, per_metre);
    let shown = (soft + style.color.rgb * bare) * relief(in, unit(in.normal));
    var lit = rl_linear(shown) / max(rlight.exposure, 1e-6);
    lit *= mix(close_detail(in.t, cells, 1.0 - vegetation(pixel.rgb)), 1.0, water);
    if (water > 0.0) {
        let waves = water_waves(water_normal, repeat_sampler, in.t, dtdx, dtdy, picture.a);
        lit += water * (water_light(rl, vec3<f32>(0.0), waves, v, WATER_ROUGH) + water_night(rl, waves.normal, v));
    }
    // (the cover's colour is lit already: over the sky's light on it, about its own)
    if (rlight.flash.w > 0.0) {
        let own = clamp(rl_linear(shown) / max(rlight.exposure * dot(rl_irradiance(rl, vec3<f32>(0.0, 0.0, 1.0)), vec3<f32>(0.3333)), 1e-4), vec3<f32>(0.0), vec3<f32>(0.6));
        lit += rl_flash(rl, own * (1.0 - water), vec3<f32>(0.0, 0.0, 1.0), v, 0.9);
    }
    var lamps = vec3<f32>(0.0);
    if (far > 0.0) {
        let towns = city_glow(rl, picture.rgb, in.place, dpdx_place, dpdy_place, water)
            + built_lights(built, picture.rgb, in.place, dpdx_place, dpdy_place);
        lamps = towns * far * lamps_through(rl, v);
    }
    return vec4<f32>(seen_ground(rl, lit, lamps, true), 1.0);
}

// The water's stencil at night, for the lights' reflections on it (`cover::WATER_MARK`): the
// surface drawn again where its cover is water, writing no colour.
@fragment
fn fs_water(in: Varyings) -> @location(0) vec4<f32> {
    // (half way between water's alpha and land's; 0 where nothing is draped)
    let a = textureSample(cover, cover_sampler, in.uv).a;
    if (a < 0.5 * WATER_COVER || a > 0.5 * (WATER_COVER + 1.0)) {
        discard;
    }
    return vec4<f32>(0.0);
}
