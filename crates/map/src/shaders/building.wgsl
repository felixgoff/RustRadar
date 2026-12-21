//!include lib/rlight.wgsl
// building.wgsl: the realistic map's buildings (doc 04 §7.3; `realistic.ts`'s `rbuildModule`,
// `rbuildInject` and `roofInject`, `R:559-763`): walls with Streets GL's façades, a window to each
// bay and whole storeys, flat roofs in their roofing, lit by `lib/rlight.wgsl`, the windows lit at
// night. The Rust side is `layers::buildings_realistic`; the geometry is
// `scene::tess::buildings::tessellate_realistic` (`RealisticVertex`).
//
// Entry points:
// - `vs_building` + `fs_building`: an extruded tile's walls and flat roofs (deck's extruded
//   SolidPolygonLayer with `BuildingExtension`);
// - `vs_roof` + `fs_roof`: pitched roofs' meshes (item R6; `RoofExtension`'s `roofInject`): the
//   same vertex, its tangent across the slope (`cross(up, n)`) and no foot shading (`rb_z` 10), the
//   same fragment not clipped to the tile (the roofs' SimpleMeshLayer has no `ClipExtension`).
//   Today every corner of them arrives as a plain plaster wall (deck drops `rr_info`:
//   `layers::roofs::AS_DRAWN`), so the roof branch's `ROOF_FACE` and `ROOF_OWN_COLOUR` stay unused.
//
// What differs from the GLSL, and why (doc 04 §16.2):
// - deck's varyings `rb_uv`, `rb_n`, `rb_z` and `rb_info` are worked out on the CPU per vertex
//   (`RealisticVertex`: the wall's bays and storeys in `uv`, the façade, roof and kind in `style`,
//   the building's `fillColors` in `tint`), so the vertex shader only passes them on; a wall's
//   tangent (`rb_along / |rb_along|`) is its normal turned a quarter, `cross(up, n)` =
//   `(−n.y, n.x)`: deck's side of a counter-clockwise ring runs from its edge's end back to its
//   start (`pos` the next vertex), and `RealisticVertex::uv` grows the same way;
// - WGSL takes derivatives and implicit-LOD samples only in uniform control flow, and the GLSL
//   samples its window and plain-wall layers inside a branch on the fragment's façade. So the
//   texture coordinates' derivatives are taken once, after the wall and roof branches have joined
//   (where the GLSL takes `dFdx(uv)`), and every sample is `textureSampleGrad` at them; the
//   GLSL's mip `bias` (`detail`, `clamp(log2(dist / 1500 m), 0, 4)`) scales the gradients by
//   `2^detail`, which raises the level by `detail` as the bias does;
// - `textureLod(rbuild_glow, vec3(0.5, 0.5, layer), 16.0)` (a layer's mean glow) is
//   `textureSampleLevel` at level 16, clamped to the last level as there;
// - `mod(code, 5.0)` and `floor(code / 5.0)` are the façade and roof as integers;
// - the tile's clip (MVTLayer's `ClipExtension` by fragment, `clip_isInBounds` on the tile's
//   `[0, 1]` square) is a `discard` at the end, after every derivative.

// `textures::BuildingTextures`: the colour (sRGB), normal, mask (R roughness, G metalness, B how
// much the building's own colour tints it) and glow (R window light) arrays, 16 layers in
// `textures::BUILDING_TEXTURES`' order, and their sampler (repeat both ways, anisotropy 8).
@group(3) @binding(0) var building_color: texture_2d_array<f32>;
@group(3) @binding(1) var building_normal: texture_2d_array<f32>;
@group(3) @binding(2) var building_mask: texture_2d_array<f32>;
@group(3) @binding(3) var building_glow: texture_2d_array<f32>;
@group(3) @binding(4) var building_sampler: sampler;

// `RealisticVertex::style`'s fourth byte
const STYLE_WALL: u32 = 1u;
const STYLE_BAYS: u32 = 2u;
// ...a wall of a building with no lit windows at night (a shed, a warehouse, a big low box:
// `scene::tess::buildings::STYLE_DARK`)
const STYLE_DARK: u32 = 4u;
// ...and, for a wall, its third: the building's kind of lit windows (`scene::night_windows::WindowKind`)
// in its low bits, five bits of the building's seed over them
const KIND_BITS: u32 = 7u;
const SEED_SHIFT: u32 = 3u;
const KIND_HALL: u32 = 3u;
const KIND_DARK: u32 = 4u;
// At night (the port's own; `scene::night_windows` is the CPU twin, bit for bit where it hashes, and
// the map's tests hold these constants to it): each building lights its kind's share of rooms at the
// place's hour (`rlight.rooms`) round its own (`BUILDING_SPREAD`), in suites of a few bays on a
// storey, each lit as a whole or not (by kind `SUITE_ON` of a lit suite's windows, `SUITE_OFF` of
// the building's share of a dark one's), each storey a little more or less lit (`FLOOR_SPREAD`);
// each suite in its own light, warm (some amber) or cool white by kind; glazing (a hall's, its
// storeys `HALL_STOREYS` of the wall's, or a glass tower's) `GLAZED_LIGHT` as bright; far off,
// blocks of `2ⁿ` windows and storeys at least `BLOCK_PX` wide, each in the mean light of the suite
// of the window at its middle, spread over it
const BUILDING_SPREAD: vec4<f32> = vec4<f32>(1.2, 1.2, 1.2, 0.4);
const MAX_SHARE: f32 = 0.97;
const SUITE_ON: vec4<f32> = vec4<f32>(0.9, 0.9, 0.9, 1.0);
const SUITE_OFF: vec4<f32> = vec4<f32>(0.15, 0.15, 0.15, 0.0);
const FLOOR_SPREAD: f32 = 0.5;
const SUITE_BAYS: vec2<f32> = vec2<f32>(2.0, 4.0);
const HALL_SUITE_BAYS: vec2<f32> = vec2<f32>(4.0, 6.0);
const HALL_STOREYS: f32 = 2.0;
const WARM_SHARE: vec4<f32> = vec4<f32>(0.85, 0.4, 0.6, 0.75);
const AMBER_SHARE: f32 = 0.4;
const AMBER: vec3<f32> = vec3<f32>(1.0, 0.5, 0.2);
const WARM_WHITE: vec3<f32> = vec3<f32>(1.0, 0.72, 0.42);
const COOL_WHITE: vec3<f32> = vec3<f32>(0.75, 0.85, 1.0);
const PANE_BRIGHT: vec2<f32> = vec2<f32>(0.7, 0.6);
const PANE_AREA: f32 = 0.25;
const GLAZED_AREA: f32 = 0.67;
const GLAZED_LIGHT: f32 = 0.45;
const BLOCK_PX: f32 = 2.5;
const MAX_LEVEL: f32 = 5.0;
const SALT_SHARE: u32 = 1u;
const SALT_SUITE_BAYS: u32 = 2u;
const SALT_FLOOR_SHIFT: u32 = 3u;
const SALT_FLOOR: u32 = 4u;
const SALT_SUITE: u32 = 5u;
const SALT_PANE: u32 = 6u;
const SALT_TINT: u32 = 7u;
const SALT_BRIGHT: u32 = 8u;
// ...a window in a wall: a pane in the middle of its bay (its corners, in the bay's; `PANE_AREA` of
// it); a hall's or a glass tower's glazing: three panes to a bay between thin mullions, most of
// each storey's height (`GLAZED_AREA`), brightest at the top, where a strip of ceiling lights shows
const WINDOW_PANE: vec4<f32> = vec4<f32>(0.25, 0.3, 0.75, 0.8);
const GLAZED_PANE: vec4<f32> = vec4<f32>(0.08, 0.1, 0.92, 0.9);
const CEILING_STRIP: vec2<f32> = vec2<f32>(0.88, 0.05);
// ...and how bright a lit window is (linear, before the exposure)
const NIGHT_WINDOW: f32 = 0.45;
// ...and its third, for a roof: the face's own coordinates, and its own mapped colour
const ROOF_FACE: u32 = 1u;
const ROOF_OWN_COLOUR: u32 = 2u;
const UP: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);

// `scene::tess::buildings::RealisticVertex`.
struct BuildingIn {
    // tile units (v south) and metres up
    @location(0) position: vec3<f32>,
    // east, north, up
    @location(1) normal: vec3<f32>,
    // `rb_uv`
    @location(2) uv: vec2<f32>,
    // deck's `fillColors`: the building's colour and alpha (255 less façade + 5 · roof)
    @location(3) tint: vec4<f32>,
    // façade, roof, the roof's kind, wall and bay bits
    @location(4) style: vec4<u32>,
    // from a buffer of its own: the 3D terrain's height under the vertex, metres (Z3: deck's
    // offset mode, each vertex of an extruded layer raised by the ground under it)
    @location(5) ground: f32,
}

struct BuildingOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`, `rl_sun`, `rl_t`, `rl_c`
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    // `rb_uv`, `rb_n`, `rb_tangent`
    @location(4) uv: vec2<f32>,
    @location(5) normal: vec3<f32>,
    @location(6) tangent: vec3<f32>,
    // the tile units (for the clip) and `rb_z`
    @location(7) tile: vec3<f32>,
    // `rb_tint` (with deck's alpha) and the style
    @location(8) @interpolate(flat) tint: vec4<f32>,
    @location(9) @interpolate(flat) style: vec4<u32>,
}

fn building_out(v: BuildingIn, tangent: vec3<f32>, z: f32) -> BuildingOut {
    // (the height above the building's foot, `rb_z`, stays the vertex's own)
    let p = project_local(v.position + vec3<f32>(0.0, 0.0, v.ground));
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(v.position.xy)));
    var out: BuildingOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.uv = v.uv;
    out.normal = v.normal;
    out.tangent = tangent;
    out.tile = vec3<f32>(v.position.xy, z);
    out.tint = v.tint;
    out.style = v.style;
    return out;
}

// A wall: along it, against the way round its outline goes (deck's `rb_along`, from the next
// corner to this one), and its height above the ground; a roof: east, at the roof's height.
@vertex
fn vs_building(v: BuildingIn) -> BuildingOut {
    var tangent = vec3<f32>(1.0, 0.0, 0.0);
    if ((v.style.w & STYLE_WALL) != 0u) {
        tangent = vec3<f32>(-v.normal.y, v.normal.x, 0.0) / max(length(v.normal.xy), 1e-6);
    }
    return building_out(v, tangent, v.position.z);
}

// A pitched roof's mesh (R6, `roofInject`): its tangent across the slope, no foot shading.
@vertex
fn vs_roof(v: BuildingIn) -> BuildingOut {
    return building_out(v, normalize(cross(UP, v.normal) + vec3<f32>(1e-6, 0.0, 0.0)), 10.0);
}

// MVTLayer's tile clip: the fragment's place, straight down, within the tile's square (u in
// [0, 1), v, south, in (0, 1]).
fn outside_tile(tile: vec3<f32>) -> bool {
    return tile.x < 0.0 || tile.x >= 1.0 || tile.y <= 0.0 || tile.y > 1.0;
}

@fragment
fn fs_building(b: BuildingOut) -> @location(0) vec4<f32> {
    return building_colour(b, true);
}

// A pitched roof's mesh (R6): drawn whole, over the tile's edge too.
@fragment
fn fs_roof(b: BuildingOut) -> @location(0) vec4<f32> {
    return building_colour(b, false);
}

// The building shader's colour (`rbuildInject`'s fragment part), cut at the tile's square where
// `clipped`.
fn building_colour(b: BuildingOut, clipped: bool) -> vec4<f32> {
    let rl = RlVary(b.eye, b.sun, b.t, b.c);
    let facade = f32(b.style.x);
    let roof = f32(b.style.y);
    let wall = (b.style.w & STYLE_WALL) != 0u;
    let bays = (b.style.w & STYLE_BAYS) != 0u;
    // the building's own choices from its colour: the same all round it
    let which = fract(dot(b.tint.rgb, vec3<f32>(71.23, 43.17, 36.19)));
    var tint = rl_linear(b.tint.rgb);
    var layer: f32;
    var uv: vec2<f32>;
    if (wall) {
        // plaster, brick, block, wood: the wall alone, or a window to each bay; glass towers all glass
        layer = select(facade * 2.0 + select(0.0, 1.0, bays), 8.0, facade > 3.5);
        uv = b.uv;
    } else {
        // tar, concrete, metal, tiles, eternit and two of Streets GL's flat roofs, each its metres a
        // tile (whole tiles to the textures' period, so they meet where it repeats)
        layer = 9.0 + roof;
        var metres = 18.0;
        if (roof < 0.5) {
            metres = 4.0;
        } else if (roof < 1.5) {
            metres = 10.0;
        } else if (roof < 2.5) {
            metres = 4.0;
        } else if (roof < 3.5) {
            metres = 3.0;
        } else if (roof < 4.5) {
            metres = 5.0;
        }
        // a pitched roof's (R6) lie along its own face, in metres
        if (b.style.z >= ROOF_FACE) {
            uv = b.uv / metres;
        } else {
            uv = rl.t * max(1.0, floor(rlight.period_metres / metres + 0.5));
        }
        // Streets GL's roof colours, muted: tiles terracotta (or slate), metal grey (or copper),
        // concrete grey; its flat roofs a little under their textures' white, so the sun doesn't
        // burn them out; tar and eternit darker
        if (roof > 2.5 && roof < 3.5) {
            tint = select(vec3<f32>(0.24, 0.245, 0.27), vec3<f32>(0.3, 0.17, 0.13), which < 0.75);
        } else if (roof > 1.5 && roof < 2.5) {
            tint = select(vec3<f32>(0.34, 0.4, 0.38), vec3<f32>(0.52, 0.56, 0.6), which < 0.8);
        } else if (roof > 0.5 && roof < 1.5) {
            tint = vec3<f32>(0.497);
        } else if (roof > 4.5) {
            tint = vec3<f32>(0.8);
        } else {
            tint = vec3<f32>(0.55);
        }
        // one with its own colour mapped
        if (b.style.z >= ROOF_OWN_COLOUR) {
            tint = rl_linear(b.tint.rgb);
        }
    }
    // (the images are stored top row first: v runs up them)
    let at = vec2<f32>(uv.x, -uv.y);
    // the textures coarser further off (past a kilometre and a half, a mip level each doubling)
    let detail = clamp(log2(length(rl.eye) / 1500.0), 0.0, 4.0);
    // how big a bay and a storey are on screen: the side, in pixels, of a square of the same area
    // (here, where the wall and roof branches have joined: the derivatives hold)
    let du = dpdx(uv);
    let dv = dpdy(uv);
    let cell_px = inverseSqrt(max(abs(du.x * dv.y - du.y * dv.x), 1e-12));
    // windows from 6 px a bay, fading out under that, gone under 3 px: there the plain wall (until
    // the lit-windows rework from 10 and 5 px, so no wall at zoom 16 showed its windows, an airport
    // terminal's among them; the texture's mipmaps even out windows a few pixels big)
    let near = smoothstep(3.0, 6.0, cell_px);
    // the samples' gradients: the coordinates' own, the bias as a scale (`2^detail`)
    let bias = exp2(detail);
    let gx = vec2<f32>(du.x, -du.y) * bias;
    let gy = vec2<f32>(dv.x, -dv.y) * bias;
    let index = i32(layer);
    var c = textureSampleGrad(building_color, building_sampler, at, index, gx, gy).rgb;
    var nm = textureSampleGrad(building_normal, building_sampler, at, index, gx, gy).xyz * 2.0 - 1.0;
    var m = textureSampleGrad(building_mask, building_sampler, at, index, gx, gy).rgb;
    // a wall with windows (the same all over each wall)
    if (wall && facade < 3.5 && bays) {
        let plain = i32(facade * 2.0);
        c = mix(textureSampleGrad(building_color, building_sampler, at, plain, gx, gy).rgb, c, near);
        nm = mix(textureSampleGrad(building_normal, building_sampler, at, plain, gx, gy).xyz * 2.0 - 1.0, nm, near);
        m = mix(textureSampleGrad(building_mask, building_sampler, at, plain, gx, gy).rgb, m, near);
    }
    var albedo = c * mix(vec3<f32>(1.0), tint, m.b);
    if (!wall) {
        albedo = mix(albedo, vec3<f32>(0.8), rlight.snow * 0.92);
    }
    // the texture's u runs along the wall (or east), its v up the wall (or north)
    let n_face = normalize(b.normal);
    let t_face = normalize(b.tangent - n_face * dot(b.tangent, n_face) + vec3<f32>(1e-6));
    var b_face = UP;
    if (!wall) {
        b_face = normalize(cross(n_face, t_face));
    }
    let n = normalize(t_face * nm.x + b_face * nm.y + n_face * max(nm.z, 0.2));
    let v = normalize(rl.eye);
    // the ground shades the foot of a wall; rain makes everything shinier
    var ao = 1.0;
    if (wall) {
        ao = mix(0.55, 1.0, smoothstep(0.0, 2.5, b.tile.z));
    }
    let roughness = mix(m.r, 0.18, rlight.wet * 0.5);
    var lit = rl_shade(rl, albedo, n, v, roughness, m.g, ao, rl_sun_visible(rl), 1.0);
    // at night the lit windows (`night_light`); none on a dark building's walls, nor on the back
    // of a wall (seen through a gap at a roof's edge), fading out as a wall turns edge on
    let facing = dot(n_face, v);
    if (rlight.night > 0.0 && wall && bays && facing > 0.0 && (b.style.w & STYLE_DARK) == 0u && (b.style.z & KIND_BITS) < KIND_DARK) {
        let glow = textureSampleGrad(building_glow, building_sampler, at, index, gx, gy).r;
        lit += night_light(b, uv, du, dv, glow, facade > 3.5) * (NIGHT_WINDOW * rlight.night * smoothstep(0.0, 0.15, facing));
    }
    if ((clipped && outside_tile(b.tile)) || lod_dissolved(b.clip.xy)) {
        discard;
    }
    return vec4<f32>(rl_display(rl_aerial(rl, lit)), 1.0);
}

// `scene::night_windows::win_mix`: Chris Wellons' `lowbias32`
fn win_mix(x0: u32) -> u32 {
    var x = x0;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

// `win_hash`: 0 to 1, 24 bits
fn win_hash(a: u32, b: u32, c: u32) -> f32 {
    return f32(win_mix(a ^ win_mix(b ^ win_mix(c))) >> 8u) / 16777216.0;
}

fn salted(salt: u32, storey: u32) -> u32 {
    return (salt << 24u) | (storey & 0x00ffffffu);
}

// A wall's windows (`night_windows::Wall`): its building's kind, seed and share of rooms lit, the
// share of its suites lit, their width, the wall's own seed, and how bright its lit windows are.
struct NightWall {
    kind: u32,
    seed: u32,
    own: u32,
    share: f32,
    suites: f32,
    bays: f32,
    on: f32,
    off: f32,
    strength: f32,
}

fn night_wall(b: BuildingOut, glass: bool) -> NightWall {
    var w: NightWall;
    w.kind = min(b.style.z & KIND_BITS, KIND_HALL);
    let rgb = vec3<u32>(round(b.tint.rgb * 255.0));
    w.seed = (rgb.r << 16u) | (rgb.g << 8u) | rgb.b | ((b.style.z >> SEED_SHIFT) << 24u);
    // which way the wall faces, in fifths of a radian (`wall_of`)
    let facing = u32(floor(atan2(b.normal.y, b.normal.x) * 5.0) + 16.0);
    w.own = w.seed ^ (facing * 0x632be5abu);
    let spread = BUILDING_SPREAD;
    let rooms = rlight.rooms;
    w.share = clamp(rooms[w.kind] * (1.0 + spread[w.kind] * (win_hash(w.seed, salted(SALT_SHARE, 0u), 0u) - 0.5)), 0.0, MAX_SHARE);
    let on = SUITE_ON;
    let off = SUITE_OFF;
    w.on = on[w.kind];
    w.off = off[w.kind] * w.share;
    w.suites = clamp((w.share - w.off) / (w.on - w.off), 0.0, 1.0);
    let suite = select(SUITE_BAYS, HALL_SUITE_BAYS, w.kind == KIND_HALL);
    w.bays = suite.x + floor(win_hash(w.seed, salted(SALT_SUITE_BAYS, 0u), 0u) * suite.y);
    w.strength = select(1.0, GLAZED_LIGHT, glass || w.kind == KIND_HALL);
    return w;
}

// The suite the window `bay` along `storey` is in: its lit share of windows (`Wall::suite`) in its
// light (`Wall::tint`), times the wall's strength.
struct NightSuite {
    lit: f32,
    light: vec3<f32>,
}

fn night_suite(w: NightWall, bay: u32, storey: u32) -> NightSuite {
    let shift = floor(win_hash(w.seed, salted(SALT_FLOOR_SHIFT, storey), 0u) * w.bays);
    let suite = u32(floor((f32(bay) + shift) / w.bays));
    let floor_bias = (win_hash(w.seed, salted(SALT_FLOOR, storey), 0u) - 0.5) * FLOOR_SPREAD;
    let on = win_hash(w.own, salted(SALT_SUITE, storey), suite) < w.suites + floor_bias;
    let t = win_hash(w.own, salted(SALT_TINT, storey), suite);
    let shares = WARM_SHARE;
    let warm = shares[w.kind];
    var light = COOL_WHITE;
    if (t < warm * AMBER_SHARE) {
        light = AMBER;
    } else if (t < warm) {
        light = WARM_WHITE;
    }
    return NightSuite(select(w.off, w.on, on), light * w.strength);
}

// The light of the window `bay` along `storey` (`Wall::window`): 0 when dark, else its suite's
// light times its own brightness.
fn night_window(w: NightWall, bay: u32, storey: u32) -> vec3<f32> {
    let suite = night_suite(w, bay, storey);
    if (win_hash(w.own, salted(SALT_PANE, storey), bay) >= suite.lit) {
        return vec3<f32>(0.0);
    }
    return suite.light * (PANE_BRIGHT.x + PANE_BRIGHT.y * win_hash(w.own, salted(SALT_BRIGHT, storey), bay));
}

// The block of level `level` (`2^level` windows and storeys) that the grid's point `g` is in: the
// mean light of the suite of the window at its middle, spread over it (`Wall::block_light`).
fn night_block(w: NightWall, level: f32, g: vec2<f32>, area: f32) -> vec3<f32> {
    let size = exp2(level);
    let middle = max(floor(g / size) * size + size * 0.5, vec2<f32>(0.0));
    let suite = night_suite(w, u32(middle.x), u32(middle.y));
    return suite.light * (suite.lit * area);
}

// The lit windows' light at a wall's point `uv` (bays, storeys; `du`, `dv` its derivatives across
// the screen): each window from `BLOCK_PX` across its narrower side on the screen (so a wall seen
// edge on counts as far off) a pane cut out of its bay, each side antialiased and evened out
// where it is under a couple of pixels, giving way close in to the façade texture's window
// (`texture_window`); a hall's or a glass tower's glazing in three panes a bay, a strip of ceiling
// lights at the top; blocks of them under that, two levels blended. A hall's grid of windows has
// storeys `HALL_STOREYS` of the wall's (`Wall::grid`).
fn night_light(b: BuildingOut, uv: vec2<f32>, du: vec2<f32>, dv: vec2<f32>, texture_window: f32, glass: bool) -> vec3<f32> {
    let w = night_wall(b, glass);
    if (w.share <= 0.0) {
        return vec3<f32>(0.0);
    }
    let glazed = glass || w.kind == KIND_HALL;
    let area = select(PANE_AREA, GLAZED_AREA, glazed);
    let tall = select(1.0, HALL_STOREYS, w.kind == KIND_HALL);
    let g = vec2<f32>(uv.x, uv.y / tall);
    // how far the grid moves a pixel along each of its axes at most, and a window's pixels across
    let reach = max(abs(du) + abs(dv), vec2<f32>(1e-6)) * vec2<f32>(1.0, 1.0 / tall);
    let px = 1.0 / max(reach.x, reach.y);
    let level = clamp(log2(BLOCK_PX / px), 0.0, MAX_LEVEL);
    let low = floor(level);
    let blend = level - low;
    var near_light = vec3<f32>(0.0);
    if (low < 0.5) {
        // each window: its pane (in the grid; a glazed bay's three across it)
        var f = fract(g);
        var rect = WINDOW_PANE;
        var span = reach;
        if (glazed) {
            f.x = fract(g.x * 3.0);
            rect = GLAZED_PANE;
            span.x = reach.x * 3.0;
        }
        let size = rect.zw - rect.xy;
        let edge = clamp(min(f - rect.xy, rect.zw - f) / span + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
        let cover = mix(size, edge, smoothstep(vec2<f32>(1.0), vec2<f32>(2.5), size / span));
        var pane = cover.x * cover.y;
        if (glazed) {
            // brighter towards the ceiling, a strip of its lights at the top (evened out where it is
            // under a couple of pixels high), the pane's mean kept
            let y = clamp((f.y - rect.y) / (rect.w - rect.y), 0.0, 1.0);
            let strip_px = CEILING_STRIP.y * 2.0 * (rect.w - rect.y) / span.y;
            let strip = mix(CEILING_STRIP.y, 1.0 - smoothstep(0.0, CEILING_STRIP.y, abs(y - CEILING_STRIP.x)), smoothstep(1.0, 3.0, strip_px));
            pane *= 1.0 + 0.5 * (y - 0.5) + 1.4 * (strip - CEILING_STRIP.y);
        } else {
            pane = mix(pane, texture_window, smoothstep(5.0, 10.0, px));
        }
        near_light = night_window(w, u32(max(g.x, 0.0)), u32(max(g.y, 0.0))) * pane;
    } else {
        near_light = night_block(w, low, g, area);
    }
    if (blend <= 0.0) {
        return near_light;
    }
    return mix(near_light, night_block(w, min(low + 1.0, MAX_LEVEL), g, area), blend);
}

// The level-of-detail dissolve (`layers::buildings::LodFade`): a tile draws only the pixels whose
// screen-door threshold lies in its frame's band `[pad.x, pad.y)`; a tile coming in and the one it
// replaces hold complementary bands, so each pixel shows one of them while they cross over.
fn lod_dissolved(pixel: vec2<f32>) -> bool {
    let d = fract(52.9829189 * fract(dot(floor(pixel), vec2<f32>(0.06711056, 0.00583715))));
    return d < frame.pad.x || d >= frame.pad.y;
}
