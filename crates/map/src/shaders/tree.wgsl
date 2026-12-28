//!include lib/rlight.wgsl
// tree.wgsl: the realistic map's trees (doc 04 §8.3-8.4; `realistic.ts`'s `rtreeModule` and
// `rtreeInject`, `R:765-829`, on `tree-layer.ts`'s SimpleMeshLayer of `tree-models.ts`'s cards):
// Streets GL's picture of a whole tree on two crossed cards, its shape cut out, lit by
// `lib/rlight.wgsl` as a rounded crown (the crown's volume normal map with the leaves' own on it),
// in the season's colours. The Rust side is `layers::trees`; `shaders/tree_shadow.wgsl` lays the
// same cards on the ground as the trees' shadows.
//
// The vertex is deck's SimpleMeshLayer on the flat map (trees are drawn from zoom 14 only):
// the instance's place on the ground (`project_local` of its tile units) plus the card's corner
// through the instance's 3×3 matrix, metres east, north and up, in common units at the view
// centre's scale (`project_size` with `WEB_MERCATOR_AUTO_OFFSET`: `globals.centre.z`); the card's
// normal through the same matrix (`project_normal`), east, north and up on the flat map (`rt_n`).
//
// What differs from the GLSL, and why (doc 04 §16.2):
// - WGSL takes derivatives and implicit-LOD samples only in uniform control flow, and the GLSL
//   discards the fragments outside the picture's shape before it samples the colour and the
//   normals and takes the derivatives of the eye vector and the UV. So every sample and
//   derivative is taken first, then the fragment is left out: the same fragments, the same
//   colour. (`discard` alone lets the shader run on, and most of a card is empty: `return` too);
// - `retint ? a : b` is a `select` of both;
// - `textureLod(rtree_color, vec3(0.5, 0.5, layer), 16.0)` (the picture's mean colour) is
//   `textureSampleLevel` at level 16, clamped to the last level as there;
// - `mod(code, 10.0)` is written out; `smoothstep(0.95, 0.35, uv.y)` is `1 − smoothstep(0.35,
//   0.95, uv.y)`;
// - `if (dot(card, v) < 0.0) card = -card;` is a `select`.

// `textures::TreeTextures`: the trees' colour (sRGB), normal and mask arrays, 5 layers in
// `textures::TREE_TEXTURES`' order (repeat both ways, anisotropy 8), the crown's volume normal
// map (clamped), and what the shadows take (`tree_shadow.wgsl`).
@group(3) @binding(0) var tree_color: texture_2d_array<f32>;
@group(3) @binding(1) var tree_normal: texture_2d_array<f32>;
@group(3) @binding(2) var tree_mask: texture_2d_array<f32>;
@group(3) @binding(3) var tree_volume: texture_2d<f32>;
@group(3) @binding(4) var tree_sampler: sampler;
@group(3) @binding(5) var volume_sampler: sampler;

// `layers::trees::TreeUniform`, as `tree_shadow.wgsl`'s, and between which distances from the camera,
// metres, a far tree's two cards turn into one.
struct TreeUniform {
    shadow: vec4<f32>,
    step: vec4<f32>,
    turn: vec4<f32>,
}

@group(3) @binding(6) var<uniform> trees: TreeUniform;

// `scene::trees::card_arrays`: a card's corner (metres across and up for a unit tree), its normal
// and its picture's UV (v 0 at the top of the tree).
struct CardIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}

// `layers::trees::TreeInstance`: where the tree stands (its tile's units, v south), its matrix's
// columns (metres east, north, up), its colour and code (alpha `200 + layer·10 + 5 if retinted`).
struct TreeIn {
    @location(3) place: vec2<f32>,
    @location(4) c0: vec3<f32>,
    @location(5) c1: vec3<f32>,
    @location(6) c2: vec3<f32>,
    @location(7) colour: vec4<f32>,
    // from a buffer of its own: the 3D terrain's height under the tree, metres (Z3: deck's offset
    // mode raises each instance by the ground under its anchor)
    @location(8) ground: f32,
}

struct TreeOut {
    @builtin(position) clip: vec4<f32>,
    // `rl_eye`, `rl_sun`, `rl_t`, `rl_c`
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    // `geometry.uv`, `rt_n`
    @location(4) uv: vec2<f32>,
    @location(5) normal: vec3<f32>,
    // the instance's colour (deck's `vColor`)
    @location(6) @interpolate(flat) colour: vec4<f32>,
}

// How much of a tree at `rel` stands: all of it, down to nothing at the edge of the trees' reach.
fn grown(rel: vec3<f32>) -> f32 {
    return 1.0 - smoothstep(trees.step.z, trees.step.w, distance(rel, globals.camera_render) / globals.centre.z);
}

@vertex
fn vs_tree(card: CardIn, tree: TreeIn) -> TreeOut {
    let m = mat3x3<f32>(tree.c0, tree.c1, tree.c2);
    let ground = project_local(vec3<f32>(tree.place, tree.ground));
    // (`project_size`: metres to common units at the view centre)
    let offset = (m * card.position) * globals.centre.z * grown(ground.rel);
    let rel = ground.rel + offset;
    let rl = rl_vertex(rel, rl_mercator(local_offset(tree.place) + offset.xy));
    var out: TreeOut;
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.uv = card.uv;
    out.normal = m * card.normal;
    out.colour = tree.colour;
    return out;
}

// The instance's alpha: which picture, and whether its colour is the season's.
fn tree_code(colour: vec4<f32>) -> f32 {
    return floor(colour.a * 255.0 + 0.5) - 200.0;
}

fn tree_layer(code: f32) -> i32 {
    return i32(floor(code / 10.0 + 0.01));
}

@fragment
fn fs_tree(f: TreeOut) -> @location(0) vec4<f32> {
    let rl = RlVary(f.eye, f.sun, f.t, f.c);
    let color = f.colour;
    let code = tree_code(color);
    let layer = tree_layer(code);
    let retint = code - 10.0 * floor(code / 10.0) > 2.5;
    // every sample and derivative first (uniform control flow), then the shape's cut
    let mask = textureSample(tree_mask, tree_sampler, f.uv, layer).r;
    let leaf = textureSample(tree_color, tree_sampler, f.uv, layer).rgb;
    let mean = textureSampleLevel(tree_color, tree_sampler, vec2<f32>(0.5), layer, 16.0).rgb;
    let volume = textureSample(tree_volume, volume_sampler, f.uv).xyz;
    let leaves = textureSample(tree_normal, tree_sampler, f.uv, layer).xyz;
    let dp1 = dpdx(-f.eye);
    let dp2 = dpdy(-f.eye);
    let duv1 = dpdx(f.uv);
    let duv2 = dpdy(f.uv);
    if (mask < 0.5 || lod_dissolved(f.clip.xy)) {
        discard;
        return vec4<f32>(0.0);
    }

    var albedo = select(leaf * pow(color.r / 0.8627, 2.2), leaf * rl_linear(color.rgb) / max(mean, vec3<f32>(1e-3)), retint);
    // the leaves as they look from up high: greyer and a little deeper than the pictures' spring green
    albedo = mix(vec3<f32>(dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722))), albedo, 0.75) * 0.5;
    let v = normalize(f.eye);
    // the card's face towards the camera, and the way the picture runs across and up it there,
    // from how its texture coordinates change from pixel to pixel (Streets GL's getTBN): the
    // picture's left is on the same side of the tree from either side of the card, as its top is
    let n0 = normalize(f.normal);
    let card = select(n0, -n0, dot(n0, v) < 0.0);
    let dp2perp = cross(dp2, card);
    let dp1perp = cross(card, dp1);
    let facing = sign(dot(card, cross(dp1, dp2)));
    let across = (dp2perp * duv1.x + dp1perp * duv2.x) * facing;
    // (v runs down the picture)
    let up = -(dp2perp * duv1.y + dp1perp * duv2.y) * facing;
    let scale = inverseSqrt(max(max(dot(across, across), dot(up, up)), 1e-20));
    // reoriented normal mapping: the leaves' normals on the crown's
    let t = volume * 2.0 - 1.0 + vec3<f32>(0.0, 0.0, 1.0);
    let u = (leaves * 2.0 - 1.0) * vec3<f32>(-1.0, -1.0, 1.0);
    let m = normalize(t * dot(t, u) - u * t.z);
    let n = normalize((across * m.x + up * m.y) * scale + card * max(m.z, 0.05));
    let sun = rl_sun_visible(rl);
    // snow on the tops of the crowns; the inside and underneath shaded
    albedo = mix(albedo, vec3<f32>(0.75), rlight.snow * smoothstep(0.2, 0.7, n.z) * 0.8);
    let ao = mix(0.6, 1.0, 1.0 - smoothstep(0.35, 0.95, f.uv.y));
    var lit = rl_shade(rl, albedo, n, v, 0.9, 0.0, ao, sun, 1.0);
    // the sun through the leaves, seen from the shaded side
    lit += albedo * rl_sun_light(rl) * 0.3 * pow(max(dot(-v, rl_to_sun(rl)), 0.0), 3.0) * sun;
    return vec4<f32>(rl_display(rl_aerial(rl, lit)), 1.0);
}

// --- far trees (`layers::trees::Way`) -----------------------------------------------------------------
//
// A tree some hundred metres off is a few dots wide, and the card's empty part, the dots its edges
// share and the crown's bumps cost more than they show. So its light is worked out once, at the
// card's corners, only the shape and the leaves' colour are read from the pictures, and further off
// one card that faces the camera (and one that faces the sun, for the shadow) does for the two
// crossed ones. The numbers are fitted to the near trees' looks: a wood is as dense and as bright.

struct FarOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // the crown's normal on the sun's direction, and its upward part: straight lines across the card
    @location(1) faces: vec2<f32>,
    // what the leaves' colour is multiplied by; the picture
    @location(2) @interpolate(flat) tint: vec4<f32>,
    // the sun's light; the part of it that comes through the leaves
    @location(3) @interpolate(flat) sun: vec4<f32>,
    // the sky's light; the sun's reflection
    @location(4) @interpolate(flat) sky: vec4<f32>,
    // what is seen whatever the leaves' colour: the air, and the sky the leaves mirror; `rl_clear`
    @location(5) @interpolate(flat) air: vec4<f32>,
}

// How far a tree at `rel` has turned from two cards (0) into one (1).
fn turned(rel: vec3<f32>) -> f32 {
    return smoothstep(trees.turn.x, trees.turn.y, distance(rel, globals.camera_render) / globals.centre.z);
}

// The way a far tree's card runs, metres: the one that faces `to` more turns there, the other shrinks
// away. (The first card is always the one that stays. Two crossed cards cover as much as one this
// wide, the more the higher they are seen from.)
fn far_card(card: CardIn, tree: TreeIn, to: vec3<f32>, turn: f32) -> vec2<f32> {
    let first = card.normal.x < 0.5;
    let level = max(length(to.xy), 1e-6);
    let square = vec2<f32>(-to.y, to.x) / level;
    let second_faces = abs(dot(tree.c1.xy, square)) > abs(dot(tree.c0.xy, square));
    let own = select(tree.c1.xy, tree.c0.xy, first != second_faces);
    if (!first) {
        return own * (1.0 - turn);
    }
    let wide = length(own) * (1.3 - 0.38 * level / max(length(to), 1e-6));
    return mix(own, square * select(-wide, wide, dot(own, square) > 0.0), turn);
}

@vertex
fn vs_tree_far(card: CardIn, tree: TreeIn) -> FarOut {
    let ground = project_local(vec3<f32>(tree.place, tree.ground));
    let size = globals.centre.z * grown(ground.rel);
    let turn = turned(ground.rel);
    let to_camera = globals.camera_render - ground.rel;
    let across = far_card(card, tree, to_camera, turn);
    let tall = tree.c2.z;
    var out: FarOut;
    out.clip = globals.centre_cam * vec4<f32>(ground.rel + vec3<f32>(across * (card.uv.x - 0.5), tall * card.position.z) * size, 1.0);
    out.uv = card.uv;

    let code = tree_code(tree.colour);
    let layer = tree_layer(code);
    let retint = code - 10.0 * floor(code / 10.0) > 2.5;
    let mean = textureSampleLevel(tree_color, tree_sampler, vec2<f32>(0.5), layer, 16.0).rgb;
    // (cards seen aslant read coarser pictures, brighter round the crown: one that faces the camera makes up for it)
    let tint = select(vec3<f32>(pow(tree.colour.r / 0.8627, 2.2)), rl_linear(tree.colour.rgb) / max(mean, vec3<f32>(1e-3)), retint);
    out.tint = vec4<f32>(tint * (1.0 + 0.08 * turn), f32(layer));

    // the crown's normal: the mean of the pictures', a slope across and up the card (less of one up a
    // tall tree), once turned spread as the two cards' would be
    let wide = length(tree.c0.xy);
    let least = min(wide, tall);
    let steep = least / tall;
    let high = 0.5 - card.uv.y;
    let run = across / max(length(across), 1e-6);
    let face = vec2<f32>(run.y, -run.x) * select(-1.0, 1.0, dot(vec2<f32>(run.y, -run.x), to_camera.xy) > 0.0);
    let level = (run * 1.3 * (card.uv.x - 0.5) * least / wide + face * (0.72 - 0.85 * high)) * mix(1.0, 0.8, turn) + tree.c0.xy / wide * 0.35 * turn;
    let n = vec3<f32>(level, (0.54 + 1.3 * high) * steep) * inverseSqrt(0.5 + 0.5 * steep * steep);
    // the light in the middle of the crown
    let rl = rl_vertex(ground.rel + vec3<f32>(0.0, 0.0, 0.5 * tall * size), rl_mercator(local_offset(tree.place)));
    let l = rl_to_sun(rl);
    let v = normalize(rl.eye);
    out.faces = vec2<f32>(dot(n, l), n.z);
    let fresnel = 0.04 + 0.96 * pow(max(1.0 - dot(v, normalize(l + v)), 0.0), 5.0);
    out.sun = vec4<f32>(rl_sun_light(rl) * rl_sun_visible(rl) * (1.0 - fresnel), 0.3 * pow(max(dot(-v, l), 0.0), 3.0) / (1.0 - fresnel));
    let up = vec3<f32>(0.0, 0.0, 1.0);
    let sky = rl_irradiance(rl, up) + rl_flash(rl, vec3<f32>(1.0), up, v, 0.9);
    out.sky = vec4<f32>(sky, 0.4 * fresnel / (1.0 - fresnel));
    let mirrored = 0.0072 * mix(1.0 / max(rlight.ambient, 1e-3), 1.0 / RL_SKY_LIGHT, rlight.night);
    out.air = vec4<f32>(rl_aerial(rl, sky * mirrored), rl_clear(rl));
    return out;
}

@fragment
fn fs_tree_far(f: FarOut) -> @location(0) vec4<f32> {
    let layer = i32(f.tint.w);
    let mask = textureSample(tree_mask, tree_sampler, f.uv, layer).r;
    let leaf = textureSample(tree_color, tree_sampler, f.uv, layer).rgb;
    if (mask < 0.5 || lod_dissolved(f.clip.xy)) {
        discard;
        return vec4<f32>(0.0);
    }
    // all from here as in `fs_tree`
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    var albedo = leaf * f.tint.rgb;
    albedo = mix(vec3<f32>(dot(albedo, luma)), albedo, 0.75) * 0.5;
    albedo = mix(albedo, vec3<f32>(0.75), rlight.snow * smoothstep(0.2, 0.7, f.faces.y) * 0.8);
    let ao = mix(0.6, 1.0, 1.0 - smoothstep(0.35, 0.95, f.uv.y));
    // (some of the leaves face the sun where the crown just does not)
    let n_dot_l = 0.5 * (f.faces.x + sqrt(f.faces.x * f.faces.x + 0.0225));
    let lit = f.sun.rgb * (albedo * (n_dot_l + f.sun.w) + f.sky.w * n_dot_l) + f.sky.rgb * albedo * (0.8 + 0.2 * f.faces.y) * ao;
    return vec4<f32>(rl_display(mix(lit, vec3<f32>(dot(lit, luma)), RL_AERIAL_GREY * (1.0 - f.air.w)) * f.air.w + f.air.rgb), 1.0);
}

struct FarShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // the picture, `rl_clear`
    @location(1) @interpolate(flat) layer_clear: vec2<f32>,
}

// As `tree_shadow.wgsl`, the cards turning to the sun.
@vertex
fn vs_tree_shadow_far(card: CardIn, tree: TreeIn) -> FarShadowOut {
    let ground = project_local(vec3<f32>(tree.place, tree.ground));
    let across = far_card(card, tree, vec3<f32>(-trees.step.xy, 1.0), turned(ground.rel));
    let along = (across * (card.uv.x - 0.5) + trees.step.xy * tree.c2.z * card.position.z) * grown(ground.rel);
    let rel = ground.rel + vec3<f32>(along, 0.05) * globals.centre.z;
    var out: FarShadowOut;
    out.clip = globals.centre_cam * vec4<f32>(rel, 1.0);
    out.uv = card.uv;
    out.layer_clear = vec2<f32>(f32(tree_layer(tree_code(tree.colour))), rl_clear(rl_vertex(ground.rel, local_offset(tree.place))));
    return out;
}

@fragment
fn fs_tree_shadow_far(f: FarShadowOut) -> @location(0) vec4<f32> {
    if (textureSample(tree_mask, tree_sampler, f.uv, i32(f.layer_clear.x)).r < 0.5 || lod_dissolved(f.clip.xy)) {
        discard;
    }
    return vec4<f32>(trees.shadow.rgb, trees.shadow.a * f.layer_clear.y);
}
