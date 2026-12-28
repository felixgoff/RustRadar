//!include lib/rlight.wgsl
// airport_model.wgsl: the realistic map's airport models (`layers::airport_models`; the geometry
// is `scene::airport_models`, `ModelVertex`): every face drawn by its material, its joints, panes
// and lights worked out here from its own coordinates in metres, the grain, relief and roughness
// of its concrete, gravel, felt and sheet metal from the buildings' scanned materials
// (`scanned`), lit by `lib/rlight.wgsl`.
//
// - Curtain-wall glazing (a terminal): a mullion every `MULLION_M` (a heavier one every
//   `POST_M`), a transom up each storey, a spandrel at each floor, a solid parapet at the top; the
//   glass mirrors the sky (and the apron below it) by Fresnel, and through it the hall shows: a
//   ray into the building hits its storey's floor, ceiling or back wall `HALL_DEPTH_M` in, lit at
//   night by rows of ceiling lights `LIGHT_ROW_M` apart (their pools on the floor, the strips on
//   the ceiling, the fixtures just behind the glass under each slab). At night whole floors are
//   lit or dark as the hour has it (`rlight.rooms`, a hall's), each in runs of `SECTION_M`
//   sections (`RUN_SECTIONS`) lit together, a few dark in a lit floor and a few lit in a dark
//   one, mostly in a neutral white, some runs warm; the mullions dark, the slab edges and
//   spandrels catching the light of a lit floor (`SLAB_GLOW`). The apron floodlights light only
//   the frame (glass mirrors, it is not lit), so an unlit façade stays darker than the apron.
// - Hangars: ribbed cladding over a plinth, a band of clerestory panels lit at night in most;
//   their doors in tall leaves, some left ajar at night with the lit hall showing; barrel roofs
//   with standing seams and rooflight strips.
// - A tower's shaft floodlit at night (`FLAG_FLOODLIT`), its cab's leaning glass between mullions
//   at each facet.
// - Jet bridges painted, a band of windows along their sides dimly lit at night.
// - Car parks: slab edges over openings with the cars inside and the decks' lights at night; the
//   roof deck's asphalt with its painted bays and, at night, the pools of its lamp posts (on
//   `DECK_LAMP_M`'s grid in the deck's own frame) on it and on the cars parked there
//   (`FLAG_DECK_LIT`: a car's `extent` is its place in that frame).
// - The apron floodlights' light (`ModelParams::flood`, the light on the ground under a vertex)
//   on walls and sides, none on roofs (it is the ground's light under them, not theirs).
//
// - Taxiway signs: a letter a panel, in dots (`SIGN_GLYPHS`), lit from inside at night.
//
// Fine lines are filtered over the pixel (`fwidth`, taken where the control flow is uniform),
// fading to their mean light where they crowd, so far off a wall is its mean colour.

// `scene::airport_models`' materials (`ModelVertex::material`'s first byte) and flags (third)
const MAT_GLASS: u32 = 1u;
const MAT_CLADDING: u32 = 2u;
const MAT_ROOF: u32 = 3u;
const MAT_PLANT: u32 = 4u;
const MAT_HANGAR_WALL: u32 = 5u;
const MAT_DOOR: u32 = 6u;
const MAT_HANGAR_ROOF: u32 = 7u;
const MAT_CONCRETE: u32 = 8u;
const MAT_CAB_GLASS: u32 = 9u;
const MAT_BRIDGE: u32 = 10u;
const MAT_DARK: u32 = 11u;
const MAT_STEEL: u32 = 12u;
const MAT_DECK: u32 = 13u;
const MAT_DECK_TOP: u32 = 14u;
const MAT_CAR: u32 = 15u;
const MAT_SKYLIGHT: u32 = 16u;
const MAT_SIGN: u32 = 17u;
const MAT_PAINTED: u32 = 18u;
const FLAG_FLOODLIT: u32 = 1u;
const FLAG_CABIN: u32 = 2u;
const FLAG_DECK_LIT: u32 = 4u;
// `scene::airport_models::PARAPET_M`, and the car park's bays (`buildings::BAY_M`, `AISLE_M`)
const PARAPET_M: f32 = 1.1;
const BAY_M: vec2<f32> = vec2<f32>(2.6, 5.0);
const AISLE_M: f32 = 6.5;
// a car park's roof lamps (`buildings::DECK_LAMP_SPACING_M`, from the deck's frame's origin
// `BAY_EDGE_M` in: the first lamp `DECK_LAMP_FIRST_M` along each way), their pool's radius and
// light (linear), its colour (`DECK_LAMP`)
const DECK_LAMP_SPACING_M: f32 = 30.0;
const DECK_LAMP_FIRST_M: f32 = 12.5;
const DECK_POOL_M: f32 = 9.0;
const DECK_POOL: vec3<f32> = vec3<f32>(1.0, 0.67, 0.35);

// the curtain wall
const MULLION_M: f32 = 1.5;
const POST_M: f32 = 6.0;
const SPANDREL_M: f32 = 0.9;
const HALL_DEPTH_M: f32 = 14.0;
const LIGHT_ROW_M: f32 = 3.0;
const SECTION_M: f32 = 7.5;
// runs of sections lit together along a storey: at least and at most this many; a run against
// its floor's state (dark in a lit floor, lit in a dark one) this often
const RUN_SECTIONS: vec2<f32> = vec2<f32>(3.0, 7.0);
const RUN_AGAINST: f32 = 0.22;
// the hall's light at night (linear, before the exposure): the strips', the floor's under them,
// the back wall's; and a dark section's share of a lit one's
const STRIP_LIGHT: f32 = 1.6;
const FLOOR_LIGHT: f32 = 0.42;
const BACK_LIGHT: f32 = 0.3;
const DARK_SECTION: f32 = 0.12;
// the light of a lit run: mostly a neutral white, some warm (`WARM_RUNS` of them)
const HALL_WARM: vec3<f32> = vec3<f32>(1.0, 0.8, 0.56);
const HALL_NEUTRAL: vec3<f32> = vec3<f32>(0.9, 0.87, 0.78);
const WARM_RUNS: f32 = 0.3;
const HALL_GLOW: f32 = 0.08;
// a lit floor's slab edge and spandrel: their light (linear, light grey), and the frame's colour
const SLAB_GLOW: f32 = 0.14;
const MULLION: vec3<f32> = vec3<f32>(0.1, 0.105, 0.11);
// how much of the hall's light reaches the glass of the apron level (its ground storey)
const GROUND_STOREY: f32 = 0.6;
// the glass's tint and how much more than plain glass it mirrors (a coated curtain wall)
const GLASS_TINT: vec3<f32> = vec3<f32>(0.05, 0.075, 0.085);
const GLASS_MIRROR: f32 = 0.55;
// other lights at night: a hangar's, a bridge's windows, a car park's decks, a tower's cab, the
// floodlights on a tower's shaft
const HANGAR_LIGHT: vec3<f32> = vec3<f32>(0.6, 0.66, 0.72);
const BRIDGE_LIGHT: vec3<f32> = vec3<f32>(0.31, 0.28, 0.22);
// how much of the floodlights' light a bridge's side takes (its paint pale, the masts over it)
const BRIDGE_FLOOD: f32 = 0.45;
const DECK_LIGHT: vec3<f32> = vec3<f32>(0.42, 0.5, 0.44);
const CAB_LIGHT: vec3<f32> = vec3<f32>(0.16, 0.12, 0.08);
const FLOODLIGHT: vec3<f32> = vec3<f32>(0.3, 0.33, 0.44);

const UP: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);

// `layers::airport_models::ModelParams`: how much of the apron floodlights' light on the ground
// under it a face takes (0 by day)
struct ModelParams {
    flood: f32,
    // how many times higher than an apron's they reach
    reach: f32,
    pad0: f32,
    pad1: f32,
}
@group(3) @binding(0) var<uniform> params: ModelParams;
// the buildings' texture arrays (`textures::BUILDING_TEXTURES`): colour, normal, and roughness
@group(3) @binding(1) var scan_color: texture_2d_array<f32>;
@group(3) @binding(2) var scan_normal: texture_2d_array<f32>;
@group(3) @binding(3) var scan_mask: texture_2d_array<f32>;
@group(3) @binding(4) var scan_sampler: sampler;
// how a face takes the floodlights' light: as high as the masts' heads and fading over them
// (metres), and how bright against the light on the ground under it
const FLOOD_HEIGHT_M: vec2<f32> = vec2<f32>(6.0, 30.0);
const FLOOD_LIGHT: f32 = 1.3;

// `scene::airport_models::ModelVertex`, its place in its anchor's frame
struct ModelIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) extent: vec2<f32>,
    @location(4) material: vec4<u32>,
    @location(5) tint: vec4<f32>,
    // the 3D terrain's height under it, metres, and the floodlights' light on the ground there
    @location(6) ground: vec4<f32>,
}

struct ModelOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    @location(4) uv: vec2<f32>,
    @location(5) normal: vec3<f32>,
    @location(6) extent: vec2<f32>,
    @location(7) @interpolate(flat) material: vec4<u32>,
    @location(8) @interpolate(flat) tint: vec4<f32>,
    // the floodlights' light on it (linear, as it takes it)
    @location(9) flood: vec3<f32>,
}

@vertex
fn vs_model(v: ModelIn) -> ModelOut {
    let p = project_local(v.position + vec3<f32>(0.0, 0.0, v.ground.x));
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(v.position.xy)));
    var out: ModelOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.uv = v.uv;
    out.normal = v.normal;
    out.extent = v.extent;
    out.material = v.material;
    out.tint = v.tint;
    let high = 1.0 - smoothstep(FLOOD_HEIGHT_M.x, FLOOD_HEIGHT_M.y, v.position.z / params.reach);
    out.flood = rl_linear(v.ground.yzw) * (params.flood * FLOOD_LIGHT * high);
    return out;
}

// Chris Wellons' `lowbias32`, and a hash of three whole numbers to 0..1
fn m_mix(x0: u32) -> u32 {
    var x = x0;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

fn m_hash(a: u32, b: u32, c: u32) -> f32 {
    return f32(m_mix(a ^ m_mix(b ^ m_mix(c))) >> 8u) / 16777216.0;
}

fn cell(x: f32) -> u32 {
    return u32(i32(floor(x)) + 65536);
}

// How much of a pixel `fw` across at `x` lines `width` wide every `period` cover: filtered, and
// their mean where they crowd.
fn grid_line(x: f32, period: f32, width: f32, fw: f32) -> f32 {
    let d = abs(fract(x / period + 0.5) - 0.5) * period;
    let w = max(fw, 1e-5);
    let cover = clamp((0.5 * width - d) / w + 0.5, 0.0, 1.0);
    return mix(cover, min(width / period, 1.0), smoothstep(0.25, 0.8, w / period));
}

// ...and one line `width` wide at `at` (the share of the pixel's width it covers).
fn one_line(x: f32, at: f32, width: f32, fw: f32) -> f32 {
    return band(x, at - 0.5 * width, at + 0.5 * width, fw);
}

// ...and a band from `a` to `b`.
fn band(x: f32, a: f32, b: f32, fw: f32) -> f32 {
    let w = max(fw, 1e-5);
    return clamp((min(b, x + 0.5 * w) - max(a, x - 0.5 * w)) / w, 0.0, 1.0);
}

// How dark it is for lights indoors to show: the night, and more than half the blue hour (as the
// glows' `GlowStyle::lit`).
fn lit() -> f32 {
    return clamp(rlight.night + 0.6 * rlight.twilight, 0.0, 1.0);
}

// A surface's shading: its albedo, roughness and metalness, and light of its own (linear).
struct Surface {
    albedo: vec3<f32>,
    rough: f32,
    metal: f32,
    emit: vec3<f32>,
}

fn surface(albedo: vec3<f32>, rough: f32, metal: f32) -> Surface {
    return Surface(albedo, rough, metal, vec3<f32>(0.0));
}

// `airport_models::signs::GLYPHS`' letters, 5 wide and 7 tall, their rows from the top: the first
// four rows' bits in `x`, the last three's in `y`. (A constant: a private variable is copied anew for
// every dot.)
const SIGN_GLYPHS = array<vec2<u32>, 50>(
    vec2<u32>(0u, 0u), vec2<u32>(714286u, 14899u), vec2<u32>(135364u, 14468u), vec2<u32>(410158u, 31778u), vec2<u32>(410158u, 14896u), vec2<u32>(305544u, 8479u),
    vec2<u32>(539711u, 14896u), vec2<u32>(492620u, 14897u), vec2<u32>(139807u, 2114u), vec2<u32>(476718u, 14897u), vec2<u32>(1001006u, 6416u), vec2<u32>(1033774u, 17969u),
    vec2<u32>(509487u, 15921u), vec2<u32>(34350u, 14881u), vec2<u32>(575023u, 15921u), vec2<u32>(492607u, 31777u), vec2<u32>(492607u, 1057u), vec2<u32>(951854u, 14897u),
    vec2<u32>(1033777u, 17969u), vec2<u32>(135310u, 14468u), vec2<u32>(270620u, 6440u), vec2<u32>(103729u, 17701u), vec2<u32>(33825u, 31777u), vec2<u32>(710513u, 17969u),
    vec2<u32>(841329u, 17969u), vec2<u32>(575022u, 14897u), vec2<u32>(509487u, 1057u), vec2<u32>(575022u, 22837u), vec2<u32>(509487u, 17701u), vec2<u32>(459838u, 15888u),
    vec2<u32>(135327u, 4228u), vec2<u32>(575025u, 14897u), vec2<u32>(575025u, 4433u), vec2<u32>(706097u, 18293u), vec2<u32>(141873u, 17962u), vec2<u32>(141873u, 4228u),
    vec2<u32>(139807u, 31778u), vec2<u32>(1015808u, 0u), vec2<u32>(139792u, 1058u), vec2<u32>(0u, 4224u), vec2<u32>(135300u, 4228u), vec2<u32>(1017984u, 130u),
    vec2<u32>(1024128u, 136u), vec2<u32>(153028u, 132u), vec2<u32>(135296u, 4565u), vec2<u32>(167392u, 521u), vec2<u32>(680896u, 50u), vec2<u32>(173568u, 483u),
    vec2<u32>(673824u, 984u), vec2<u32>(589806u, 15359u),
);
// how bright a sign's panel is at night, lit from inside
const SIGN_LIGHT: f32 = 0.55;

fn sign_dot(glyph: u32, at: vec2<i32>) -> f32 {
    if (at.x < 0 || at.y < 0 || at.x > 4 || at.y > 6) {
        return 0.0;
    }
    let bits = SIGN_GLYPHS[min(glyph, 49u)];
    let i = u32(at.y * 5 + at.x);
    return f32(select((bits.y >> (i - 20u)) & 1u, (bits.x >> i) & 1u, i < 20u));
}

// How much of a letter's ink is at `uv` of its panel (from its bottom left), a pixel `fw` of it.
fn sign_ink(glyph: u32, uv: vec2<f32>, fw: vec2<f32>) -> f32 {
    let p = vec2<f32>((uv.x - 0.12) / 0.76 * 5.0, (0.82 - uv.y) / 0.64 * 7.0) - 0.5;
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let top = mix(sign_dot(glyph, i), sign_dot(glyph, i + vec2<i32>(1, 0)), f.x);
    let low = mix(sign_dot(glyph, i + vec2<i32>(0, 1)), sign_dot(glyph, i + vec2<i32>(1, 1)), f.x);
    // (sharp near, soft where a dot is about a pixel, its mean where they are less)
    let dots = max(fw.x / 0.76 * 5.0, fw.y / 0.64 * 7.0);
    let soft = clamp(0.5 * dots, 0.06, 0.5);
    let ink = smoothstep(0.5 - soft, 0.5 + soft, mix(top, low, f.y));
    return mix(ink, select(0.2, 0.0, glyph == 0u), smoothstep(1.0, 3.0, dots));
}

// The scanned material of a face: its layer, the metres a repeat covers, how much its colour and
// its relief tell, and whether its sheets run the other way (`x` under 0: none).
struct Scan {
    layer: i32,
    metres: f32,
    colour: f32,
    relief: f32,
    turned: bool,
}

fn scan_of(kind: u32, seed: u32, side: bool) -> Scan {
    switch kind {
        case MAT_CLADDING: { return Scan(0, 4.0, 0.6, 0.6, false); }
        // (gravel on some roofs, rolls of felt on the rest)
        case MAT_ROOF: {
            if (seed < 128u) { return Scan(16, 4.0, 1.0, 1.0, false); }
            return Scan(9, 16.0, 0.9, 1.0, false);
        }
        // (its louvres)
        case MAT_PLANT: { return Scan(select(-1, 17, side), 2.0, 1.0, 1.0, false); }
        case MAT_HANGAR_WALL: { return Scan(11, 4.0, 1.0, 1.0, false); }
        case MAT_DOOR: { return Scan(17, 4.0, 1.0, 1.0, false); }
        case MAT_HANGAR_ROOF: { return Scan(11, 4.0, 1.0, 1.0, true); }
        case MAT_CONCRETE, MAT_DECK, MAT_DECK_TOP: { return Scan(10, 10.0, 1.0, 1.0, false); }
        case MAT_BRIDGE: { return Scan(11, 4.0, 0.6, 0.6, false); }
        default: { return Scan(-1, 1.0, 0.0, 0.0, false); }
    }
}

// Coated glass: the sky (and the ground below it) mirrored by Fresnel, the sun's glint, and what
// lies behind it (`inside`, linear light) let through.
fn glass(rl: RlVary, n: vec3<f32>, v: vec3<f32>, tint: vec3<f32>, inside: vec3<f32>) -> vec3<f32> {
    let n_dot_v = max(dot(n, v), 0.0);
    let fresnel = 0.06 + 0.94 * pow(1.0 - n_dot_v, 5.0);
    var r = reflect(-v, n);
    // (always the sky low over the horizon: a façade seen from above would mirror the apron and
    // the buildings across it, which are not drawn into it; the horizon's sky stands in)
    r = normalize(vec3<f32>(r.xy, abs(r.z) * 0.25 + 0.03));
    let mirrored = rl_sky(rl, r) * (0.85 * fresnel + GLASS_MIRROR * (1.0 - fresnel) * 0.1);
    let base = rl_shade(rl, tint, n, v, 0.05, 0.0, 1.0, rl_sun_visible(rl), 1.0);
    return base + mirrored + inside * (1.0 - fresnel) * 0.85;
}

// The hall behind a curtain wall at `u` along it, `h` up it (storey `k` of `storey` metres),
// seen along `v` (towards the camera) through the glass facing `n`: the floor, ceiling or back
// wall the ray in meets, in daylight and (at night) its ceiling lights' light.
fn hall(rl: RlVary, n: vec3<f32>, v: vec3<f32>, u: f32, h: f32, storey: f32, k: f32, seed: u32) -> vec3<f32> {
    let into = -v;
    let along = vec3<f32>(-n.y, n.x, 0.0);
    let du = dot(into, along);
    let dh = into.z;
    let din = max(-dot(into, n), 0.06);
    let y = h - k * storey;
    let floor_y = select(0.0, SPANDREL_M, k >= 1.0);
    let ceiling_y = storey - 0.7;
    var t = HALL_DEPTH_M / din;
    var hit = 0u;
    if (dh < -1e-4) {
        let tf = (floor_y - y) / dh;
        if (tf < t) {
            t = tf;
            hit = 1u;
        }
    }
    if (dh > 1e-4) {
        let tc = (ceiling_y - y) / dh;
        if (tc < t) {
            t = tc;
            hit = 2u;
        }
    }
    let hu = u + du * t;
    let depth = din * t;
    let storey_id = cell(k);
    let lights = hall_lights(u, k, seed);
    let on = lights.w;
    let light = lights.rgb * select(1.0, GROUND_STOREY, k < 0.5);
    // (rows of ceiling lights parallel to the wall)
    let row = 0.5 + 0.5 * cos(6.2831853 * depth / LIGHT_ROW_M);
    var albedo: vec3<f32>;
    var night: f32;
    if (hit == 1u) {
        // the floor: polished, pale; the lights' pools fading in
        albedo = vec3<f32>(0.42, 0.4, 0.37) * (0.85 + 0.3 * m_hash(seed, cell(hu / 3.0), cell(depth / 3.0)));
        night = FLOOR_LIGHT * (0.45 + 0.55 * row) * exp(-depth / 18.0);
    } else if (hit == 2u) {
        albedo = vec3<f32>(0.6);
        night = STRIP_LIGHT * smoothstep(0.75, 0.97, row) + 0.08;
    } else {
        // the back wall: shops, gates, signs
        albedo = mix(vec3<f32>(0.35, 0.33, 0.3), vec3<f32>(0.5, 0.45, 0.36), m_hash(seed, cell(hu / 4.0), 7u));
        night = BACK_LIGHT * (0.5 + m_hash(seed, cell(hu / 4.0), storey_id));
    }
    let day = albedo * rl_irradiance(rl, UP) * 0.35 * exp(-depth / 25.0);
    // (and the lit hall's glow behind the glass, whatever the ray meets: its light off every
    // surface inside, seen from above as from the apron)
    return day + albedo * light * (night * on * lit()) + light * (HALL_GLOW * on * lit());
}

// The lights of the hall behind a curtain wall at `u` along it on storey `k`: their colour, and
// how much of them is on (1 lit, `DARK_SECTION` dark). A storey is lit or dark as a whole by the
// hour's share of a hall's rooms (`rlight.rooms.w`), in runs of sections each lit together, a few
// runs against their floor.
fn hall_lights(u: f32, k: f32, seed: u32) -> vec4<f32> {
    let storey_id = cell(k);
    // the run of sections this pane is in: runs of a length of their own along the storey
    let run_m = SECTION_M * mix(RUN_SECTIONS.x, RUN_SECTIONS.y, m_hash(seed, storey_id, 3u));
    let run = cell(u / run_m);
    let share = clamp(rlight.rooms.w * 1.1, 0.0, 0.97);
    let floor_on = m_hash(seed, storey_id, 1u) < share;
    let against = m_hash(seed, storey_id, run) < RUN_AGAINST;
    let on = select(DARK_SECTION, 1.0, floor_on != against);
    let colour = select(HALL_NEUTRAL, HALL_WARM, m_hash(seed, storey_id, run ^ 0x5bd1e995u) < WARM_RUNS);
    return vec4<f32>(colour, on);
}

// The light of a car park's roof lamps at `p` in its deck's frame (linear, a white surface's): the
// pool of the nearest lamp on their grid.
fn deck_pools(p: vec2<f32>) -> vec3<f32> {
    let d = (fract((p - DECK_LAMP_FIRST_M) / DECK_LAMP_SPACING_M + 0.5) - 0.5) * DECK_LAMP_SPACING_M;
    let q = dot(d, d) / (DECK_POOL_M * DECK_POOL_M);
    return DECK_POOL * (1.1 * exp(-q) + 0.08);
}

// A terminal's curtain wall.
fn curtain_wall(rl: RlVary, o: ModelOut, n: vec3<f32>, v: vec3<f32>, fw: vec2<f32>, front: bool) -> vec3<f32> {
    let top = o.extent.x;
    let storey = max(o.extent.y, 3.0);
    let u = o.uv.x;
    let h = o.uv.y;
    let seed = o.material.y;
    let sun = rl_sun_visible(rl);
    let cladding = vec3<f32>(0.58, 0.6, 0.62);
    // the parapet and the back of the wall (seen over the roof): metal panels, a coping on top
    let parapet = band(h, top - PARAPET_M - 0.3, top + 1.0, fw.y);
    let coping = one_line(h, top - 0.12, 0.24, fw.y);
    let panel = rl_shade(rl, cladding * (1.0 - 0.25 * coping) * (1.0 - 0.06 * grid_line(u, 3.0, 0.05, fw.x)), n, v, 0.45, 0.3, 1.0, sun, 1.0);
    if (!front) {
        return panel;
    }
    let k = min(floor(h / storey), floor(max(top - PARAPET_M - 0.3, 0.0) / storey));
    let y = h - k * storey;
    // the frame: mullions, posts, the transom; the spandrel at the floor
    // (at night a little wider: dark against the lit glass, the grid still shows from afar)
    let wide = 1.0 + lit();
    let mullion = max(grid_line(u, MULLION_M, 0.08 * wide, fw.x), grid_line(u, POST_M, 0.22 * wide, fw.x));
    let transom = one_line(y, SPANDREL_M + 0.62 * (storey - SPANDREL_M), 0.07, fw.y);
    let spandrel = select(0.0, band(y, -1.0, SPANDREL_M, fw.y), k >= 1.0);
    let frame = max(max(mullion, transom), one_line(y, SPANDREL_M, 0.1, fw.y) * select(0.0, 1.0, k >= 1.0));
    // the fixtures just behind the glass under each slab, where the section is lit
    let inside = hall(rl, n, v, u, h, storey, k, seed);
    var pane = glass(rl, n, v, GLASS_TINT, inside);
    let lights = hall_lights(u, k, seed);
    let fixture = one_line(y, storey - 0.95, 0.22, fw.y) * smoothstep(0.0, 0.5, dot(inside, vec3<f32>(0.3)));
    pane += lights.rgb * fixture * (0.5 * lit());
    // the frame by day a light aluminium, at night dark against the lit glass (the floodlights'
    // light on it); a lit floor's slab edge and spandrel catching its light, light grey
    let floodlit = o.flood * (1.0 - smoothstep(0.5, 0.9, n.z));
    let frame_albedo = mix(vec3<f32>(0.55, 0.57, 0.6), MULLION, lit());
    let frame_c = rl_shade(rl, frame_albedo, n, v, 0.35, 0.5, 1.0, sun, 1.0) + frame_albedo * floodlit;
    let slab_albedo = vec3<f32>(0.42, 0.44, 0.46);
    // (the slab under a storey shows the light of the storey over it, the one whose floor it is)
    let slab_lit = hall_lights(u, k, seed).w;
    let slab_glow = vec3<f32>(SLAB_GLOW) * (lit() * smoothstep(0.5, 1.0, slab_lit));
    let spandrel_c = rl_shade(rl, slab_albedo, n, v, 0.35, 0.4, 1.0, sun, 1.0) + slab_albedo * floodlit + slab_glow;
    var c = mix(pane, frame_c, frame);
    c = mix(c, spandrel_c, spandrel);
    return mix(c, panel + cladding * floodlit, parapet);
}

@fragment
fn fs_model(o: ModelOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let rl = RlVary(o.eye, o.sun, o.t, o.c);
    // (the derivatives here, where the control flow is uniform)
    let fw = fwidth(o.uv);
    let duv_dx = dpdx(o.uv);
    let duv_dy = dpdy(o.uv);
    let dp_dx = -dpdx(o.eye);
    let dp_dy = -dpdy(o.eye);
    let v = normalize(rl.eye);
    var n = normalize(o.normal);
    if (!front) {
        n = -n;
    }
    let kind = o.material.x;
    let seed = o.material.y;
    let flags = o.material.z;
    let tint = rl_linear(o.tint.rgb);
    let u = o.uv.x;
    let h = o.uv.y;
    let sun = rl_sun_visible(rl);
    let side = abs(n.z) < 0.5;
    let night = lit();
    // its scanned material: its colour and roughness against their means, its relief
    let face = n;
    var grain = vec3<f32>(1.0);
    var worn = 1.0;
    let scan = scan_of(kind, seed, side);
    if (scan.layer >= 0) {
        // (the images are stored top row first: v runs up them)
        let across = select(vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), scan.turned) / scan.metres;
        let up = select(vec2<f32>(0.0, -1.0), vec2<f32>(-1.0, 0.0), scan.turned) / scan.metres;
        let at = vec2<f32>(dot(o.uv, across), dot(o.uv, up));
        let gx = vec2<f32>(dot(duv_dx, across), dot(duv_dx, up));
        let gy = vec2<f32>(dot(duv_dy, across), dot(duv_dy, up));
        let mean = textureSampleLevel(scan_color, scan_sampler, vec2<f32>(0.5), scan.layer, 16.0).rgb;
        let mean_rough = textureSampleLevel(scan_mask, scan_sampler, vec2<f32>(0.5), scan.layer, 16.0).r;
        grain = mix(vec3<f32>(1.0), textureSampleGrad(scan_color, scan_sampler, at, scan.layer, gx, gy).rgb / max(mean, vec3<f32>(1e-3)), scan.colour);
        worn = textureSampleGrad(scan_mask, scan_sampler, at, scan.layer, gx, gy).r / max(mean_rough, 1e-3);
        let nm = textureSampleGrad(scan_normal, scan_sampler, at, scan.layer, gx, gy).xyz * 2.0 - 1.0;
        // the image's two axes on the face, from how its place and its coordinates run over the
        // screen (none where the face is edge on)
        let det = gx.x * gy.y - gy.x * gx.y;
        let t = (dp_dx * gy.y - dp_dy * gx.y) * sign(det);
        let b = (dp_dx * gy.x - dp_dy * gx.x) * sign(det);
        if (dot(t, t) > 0.0 && dot(b, b) > 0.0) {
            // (`b` up the image: against its rows)
            n = normalize(face * max(nm.z, 0.3) + (normalize(t) * nm.x + normalize(b) * nm.y) * scan.relief);
        }
    }
    var s = surface(vec3<f32>(0.5), 0.6, 0.0);
    var c = vec3<f32>(0.0);
    var done = false;
    // (the share of the floodlights' light `s.albedo` takes, after: a bridge's less)
    var flood_share = 1.0;
    switch kind {
        case MAT_GLASS: {
            // (the floodlights' light on its frame only: worked out in it)
            c = curtain_wall(rl, o, n, v, fw, front);
            s.albedo = vec3<f32>(0.0);
            done = true;
        }
        case MAT_CLADDING: {
            s = surface(vec3<f32>(0.55, 0.57, 0.6) * (1.0 - 0.08 * grid_line(h, 1.2, 0.04, fw.y)), 0.45, 0.35);
            // (a tower's equipment level: a band of small windows)
            if (o.extent.y > 0.0 && side) {
                let w = band(h, 1.2, 2.6, fw.y) * (1.0 - grid_line(u, 1.6, 0.3, fw.x));
                s.albedo = mix(s.albedo, vec3<f32>(0.05, 0.06, 0.07), w);
                s.emit = CAB_LIGHT * (w * night * 2.0);
            }
        }
        case MAT_ROOF: {
            let blotch = rl_noise(o.uv / 160.0 + vec2<f32>(f32(seed) * 0.37), 8.0);
            let shade = 0.2 + 0.05 * (f32(seed) / 255.0 - 0.5) + 0.04 * (blotch - 0.5);
            let seams = grid_line(u, 2.0, 0.08, fw.x);
            s = surface(vec3<f32>(shade, shade * 1.01, shade * 0.99) * (1.0 - 0.1 * seams), 0.85, 0.0);
        }
        case MAT_PLANT: {
            let k = f32(seed) / 255.0;
            var albedo = mix(vec3<f32>(0.5, 0.52, 0.53), vec3<f32>(0.66, 0.64, 0.6), k);
            if (side) {
                albedo *= 1.0 - 0.15 * grid_line(h, 0.4, 0.12, fw.y);
            } else if (k > 0.45) {
                // fans on top
                let g = fract(o.uv / 2.2) - 0.5;
                albedo *= 1.0 - 0.55 * smoothstep(0.34, 0.3, length(g));
            }
            s = surface(albedo, 0.5, 0.4);
        }
        case MAT_HANGAR_WALL: {
            let eave = o.extent.x;
            var albedo = tint * 0.82;
            let plinth = band(h, -1.0, 1.0, fw.y);
            albedo = mix(albedo, vec3<f32>(0.4, 0.4, 0.38), plinth);
            let lights_on = m_hash(u32(seed), 3u, 9u) < 0.7;
            let band_lo = max(0.68 * eave, 3.0);
            let clerestory = band(h, band_lo, band_lo + 1.8, fw.y) * (1.0 - grid_line(u, 1.5, 0.1, fw.x)) * select(0.0, 1.0, side && eave > 0.0);
            albedo = mix(albedo, vec3<f32>(0.62, 0.66, 0.7), clerestory);
            s = surface(albedo, 0.45, 0.45);
            s.emit = HANGAR_LIGHT * (clerestory * night * select(0.05, 0.8, lights_on));
        }
        case MAT_DOOR: {
            let width = max(o.extent.y, 1.0);
            let leaves = max(round(width / 7.0), 2.0);
            let joint = grid_line(u, width / leaves, 0.12, fw.x);
            var albedo = tint * 0.775 * (1.0 - 0.5 * joint);
            albedo = mix(albedo, vec3<f32>(0.08), band(h, -1.0, 0.3, fw.y));
            s = surface(albedo, 0.4, 0.5);
            // some ajar at night, the lit hall showing between two leaves
            if (m_hash(u32(seed), 5u, 11u) < 0.35) {
                let gap = band(u, 0.5 * width - 1.0, 0.5 * width + 1.0, fw.x) * band(h, 0.0, o.extent.x - 0.5, fw.y);
                s.albedo = mix(s.albedo, vec3<f32>(0.05), gap * night);
                s.emit = HALL_WARM * (gap * night * 0.9);
            }
        }
        case MAT_HANGAR_ROOF: {
            let seams = grid_line(h, 0.6, 0.06, fw.y);
            let rooflight = grid_line(h, 12.0, 1.4, fw.y) * select(0.0, 1.0, o.extent.y > 0.0);
            var albedo = vec3<f32>(0.46, 0.48, 0.49) * (1.0 - 0.12 * seams);
            albedo = mix(albedo, vec3<f32>(0.68, 0.7, 0.68), rooflight);
            s = surface(albedo, 0.45, 0.5);
            s.emit = HANGAR_LIGHT * (rooflight * night * 0.25 * select(0.0, 1.0, m_hash(u32(seed), 3u, 9u) < 0.7));
        }
        case MAT_CONCRETE: {
            let lines = grid_line(h, 1.5, 0.03, fw.y);
            s = surface(vec3<f32>(0.56, 0.55, 0.52) * (1.0 - 0.08 * lines), 0.9, 0.0);
            if ((flags & FLAG_FLOODLIT) != 0u && o.extent.x > 0.0) {
                // floodlit from its foot: the light falling off up the shaft, in beams round it
                // with darker faces between
                let up = clamp(h / o.extent.x, 0.0, 1.0);
                let beam = 0.5 + 0.5 * cos(6.2831853 * u / 7.0);
                let beams = 0.15 + 0.85 * beam * beam * beam;
                s.emit = FLOODLIGHT * (night * exp(-2.6 * up) * beams);
            }
        }
        case MAT_CAB_GLASS: {
            let facet = max(o.extent.y, 1.0);
            let frame = max(grid_line(u, facet, 0.14, fw.x), max(band(h, -1.0, 0.9, fw.y), one_line(h, o.extent.x - 0.25, 0.3, fw.y)));
            let inside = CAB_LIGHT * night + vec3<f32>(0.03) * rl_irradiance(rl, UP);
            let pane = glass(rl, n, v, vec3<f32>(0.04, 0.08, 0.075), inside);
            let frame_c = rl_shade(rl, vec3<f32>(0.25, 0.26, 0.27), n, v, 0.4, 0.6, 1.0, sun, 1.0);
            c = mix(pane, frame_c, frame);
            done = true;
        }
        case MAT_BRIDGE: {
            var albedo = tint * (1.0 - 0.06 * grid_line(u, 0.55, 0.2, fw.x));
            s = surface(albedo, 0.45, 0.25);
            if (side) {
                let hb = max(o.extent.x, 2.0);
                let w = band(h, 0.42 * hb, 0.78 * hb, fw.y) * (1.0 - grid_line(u, 1.3, 0.12, fw.x));
                if (w > 0.0) {
                    let pane = glass(rl, n, v, vec3<f32>(0.03, 0.035, 0.04), BRIDGE_LIGHT * night);
                    let paint = rl_shade(rl, albedo, n, v, 0.45, 0.25, 1.0, sun, 1.0) + albedo * o.flood * BRIDGE_FLOOD;
                    c = mix(paint, pane, w);
                    s.albedo = vec3<f32>(0.0);
                    done = true;
                }
            }
            flood_share = BRIDGE_FLOOD;
        }
        case MAT_DARK: {
            s = surface(vec3<f32>(0.035, 0.035, 0.04), 0.6, 0.0);
        }
        case MAT_STEEL: {
            s = surface(vec3<f32>(0.5, 0.52, 0.53), 0.4, 0.7);
        }
        case MAT_DECK: {
            let top = o.extent.x;
            let storey = max(o.extent.y, 2.5);
            let k = floor(h / storey);
            let y = h - k * storey;
            let concrete = vec3<f32>(0.6, 0.59, 0.56) * grain;
            let slab = max(band(y, -1.0, 1.0, fw.y), band(h, top - PARAPET_M, top + 1.0, fw.y));
            let column = grid_line(u, 8.0, 0.5, fw.x);
            let solid = max(slab, column * select(0.0, 1.0, side));
            // the deck's inside: dark by day, its lights at night, cars parked by the edge
            let bay = cell(u / BAY_M.x);
            let car = select(0.0, 1.0, m_hash(u32(seed), bay, cell(k)) < 0.55) * band(y, 1.0, 2.35, fw.y) * band(fract(u / BAY_M.x), 0.12, 0.88, fw.x / BAY_M.x);
            let car_colour = mix(vec3<f32>(0.04), vec3<f32>(0.5, 0.5, 0.52), m_hash(u32(seed), bay, 77u));
            let inside_albedo = mix(vec3<f32>(0.05), car_colour, car);
            let inside = inside_albedo * (rl_irradiance(rl, n) * 0.4 + DECK_LIGHT * night * (1.0 + 0.6 * band(y, storey - 0.4, storey, fw.y)));
            let wall = rl_shade(rl, concrete, n, v, 0.85, 0.0, 1.0, sun, 1.0);
            c = mix(inside + DECK_LIGHT * (night * 0.8 * one_line(y, storey - 0.15, 0.2, fw.y)), wall, select(1.0, solid, side && front));
            done = true;
        }
        case MAT_DECK_TOP: {
            let row = fract(h / (2.0 * BAY_M.y + AISLE_M)) * (2.0 * BAY_M.y + AISLE_M);
            let in_bays = band(row, 0.0, 2.0 * BAY_M.y, fw.y);
            let lines = max(grid_line(u, BAY_M.x, 0.12, fw.x) * in_bays, max(one_line(row, 0.0, 0.12, fw.y), max(one_line(row, BAY_M.y, 0.12, fw.y), one_line(row, 2.0 * BAY_M.y, 0.12, fw.y))));
            s = surface(mix(vec3<f32>(0.13, 0.13, 0.135), vec3<f32>(0.62), lines), 0.85, 0.0);
            s.emit = s.albedo * grain * deck_pools(o.uv) * night;
        }
        case MAT_CAR: {
            // (on a car park's roof: its lamps' pools; `extent` its place in the deck's frame)
            let pools = select(vec3<f32>(0.0), deck_pools(o.extent), (flags & FLAG_DECK_LIT) != 0u) * night;
            if ((flags & FLAG_CABIN) != 0u && side) {
                c = glass(rl, n, v, vec3<f32>(0.02), vec3<f32>(0.0)) + vec3<f32>(0.03) * pools;
                s.albedo = vec3<f32>(0.1);
                done = true;
            } else {
                s = surface(tint, 0.3, 0.4);
                s.emit = tint * pools;
            }
        }
        case MAT_SKYLIGHT: {
            // glazing bars, a rim round the panes, the hall under them faintly lit at night
            let bars = max(grid_line(u, 1.5, 0.08, fw.x), 1.0 - band(h, 0.1, max(o.extent.x - 0.1, 0.2), fw.y));
            let pane = glass(rl, n, v, GLASS_TINT, HALL_NEUTRAL * (0.05 * night) + vec3<f32>(0.04) * rl_irradiance(rl, UP));
            c = mix(pane, rl_shade(rl, vec3<f32>(0.5, 0.52, 0.54), n, v, 0.35, 0.5, 1.0, sun, 1.0), bars);
            s.albedo = vec3<f32>(0.0);
            done = true;
        }
        case MAT_SIGN: {
            // its colours (`signs::LOCATION`, `DIRECTION`, `MANDATORY`, `DISTANCE`)
            let yellow = vec3<f32>(0.85, 0.52, 0.02);
            var panel = vec3<f32>(0.012);
            var ink = vec3<f32>(0.85);
            if (flags == 0u) {
                ink = yellow;
            } else if (flags == 1u) {
                panel = yellow;
                ink = vec3<f32>(0.012);
            } else if (flags == 2u) {
                panel = vec3<f32>(0.5, 0.012, 0.02);
            }
            s = surface(mix(panel, ink, sign_ink(seed, o.uv, fw)), 0.55, 0.0);
            s.emit = s.albedo * (SIGN_LIGHT * night);
        }
        case MAT_PAINTED: {
            s = surface(tint, 0.55, 0.0);
        }
        default: {}
    }
    s.albedo *= grain;
    s.rough = clamp(s.rough * worn, 0.05, 1.0);
    if (!done) {
        c = rl_shade(rl, s.albedo, n, v, s.rough, s.metal, 1.0, sun, 1.0) + s.emit;
    }
    // the floodlights' light on it: the walls and sides facing the apron, none on a roof (the light
    // under it, baked at its corners and spread over its triangles, is not on it)
    c += s.albedo * o.flood * (flood_share * max(1.0 - smoothstep(0.5, 0.9, face.z), select(0.0, 0.6, (flags & FLAG_FLOODLIT) != 0u)));
    return vec4<f32>(rl_display(rl_aerial(rl, c)), 1.0);
}
