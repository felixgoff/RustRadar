//!include lib/rlight.wgsl
// lib/seen_ground.wgsl: what of the realistic ground changes with where it is seen from: the sky and
// the sun mirrored in its water, and the towns' glow, which grows with the distance. Shared by
// `ground.wgsl` and `terrain.wgsl`: a terrain square's cover keeps its picture while the camera
// moves, so it holds the ground without these (its water marked by `WATER_COVER`, its built land by
// `BUILT_COVER`) and the surface adds them as each frame sees it. Before they were in the covers, and
// squares drawn at different moments did not match.

// The alpha a cover keeps for its water (land's is 1; what is drawn over water raises it).
const WATER_COVER: f32 = 0.5;
// ...and for its built land, whose lights the surface adds (`built_lights`): 250 of 255, so near the
// land's that a shore, which passes it on its way to the water, hardly lights up. Water is what is
// under WATER_BELOW.
const BUILT_COVER: f32 = 0.9804;
const WATER_BELOW: f32 = 0.97;
// water mirrors the night's hazy horizon, more at a glancing angle, so it stays apart from the land
const WATER_NIGHT_MIRROR: f32 = 4.0;
// By day water is a deep teal, not the whitish sky it mirrors (its bright glints stay white).
const WATER_DAY_TINT: vec3<f32> = vec3<f32>(0.38, 0.74, 0.82);
// The towns' lights as the Black Marble has them, on all the far ground however far the camera is,
// less the dim grey it has its land in (linear: the picture is sRGB, so sampling decodes it), dim
// towns lifted by CITY_LIGHTS_LIFT so they outlast the picture's smaller mips far out. Lamps shine
// through haze: the air takes at most the rest of CITY_LIGHTS_THROUGH. The picture's texels are
// some 10 km, so its wash fades closer than CITY_LIGHTS_FULL_M and is gone by CITY_LIGHTS_GONE_M,
// leaving the towns to the points of light in their built land (`town_points`), their roads' glow
// and lamps; before that, where its texels would show as blobs, it too breaks up into points.
const CITY_LIGHTS: vec3<f32> = vec3<f32>(0.65, 0.5, 0.32);
const CITY_LIGHTS_LIFT: f32 = 0.7;
const CITY_LIGHTS_FULL_M: f32 = 1.2e6;
const CITY_LIGHTS_GONE_M: vec2<f32> = vec2<f32>(1.2e5, 7.0e5);
const NIGHT_PICTURE_LAND: f32 = 0.015;
const CITY_LIGHTS_THROUGH: f32 = 0.6;
// The points of light of a town seen from afar: how far apart (screen pixels) and how large, and
// their colours, from sodium to white.
const POINT_SPACING: f32 = 3.2;
const POINT_SIGMA: f32 = 0.6;
const POINT_WARM: vec3<f32> = vec3<f32>(1.0, 0.56, 0.22);
const POINT_WHITE: vec3<f32> = vec3<f32>(1.0, 0.86, 0.66);

// The towns from up high at night: their roads and built land glow, more where the Black Marble has
// a town.
const TOWN_GLOW: vec3<f32> = vec3<f32>(1.0, 0.6, 0.25);
const BUILT_GLOW: f32 = 0.022;
// the built land's points of light (`town_points`): how bright, and how many of them are lit in a
// village and in a city
const BUILT_POINTS: vec2<f32> = vec2<f32>(0.7, 1.5);
const BUILT_SHARE: vec2<f32> = vec2<f32>(0.35, 0.95);

struct Waves {
    normal: vec3<f32>,
    // how much of them is too small to see from up here (0 to 1)
    unseen: f32,
}

// One size of waves: the slope east and north of `water_normal`, laid `turn` to the period and turned
// to its angle (whole numbers, so it repeats with the period), moving with its wind (its +x) by
// `speed` tiles a second.
fn wave_slope(water_normal: texture_2d<f32>, repeat_sampler: sampler, t: vec2<f32>, dtdx: vec2<f32>, dtdy: vec2<f32>, turn: vec2<f32>, speed: f32) -> vec2<f32> {
    let lay = mat2x2<f32>(turn.x, -turn.y, turn.y, turn.x);
    let n = textureSampleGrad(water_normal, repeat_sampler, lay * t - vec2<f32>(rlight.time * speed, 0.0), lay * dtdx, lay * dtdy).xy * 2.0 - 1.0;
    return n * lay / length(turn);
}

// The water's waves at `t` (its derivatives `dtdx`, `dtdy`), `open` (0 to 1) how open the sea is
// there (`night_picture`'s alpha): ripples everywhere, and over them waves of some 20 m and a
// swell of some 60 m that grow with it, as steep as the wind and the sea's height today make them, two of each drifting across each other.
fn water_waves(water_normal: texture_2d<f32>, repeat_sampler: sampler, t: vec2<f32>, dtdx: vec2<f32>, dtdy: vec2<f32>, open: f32) -> Waves {
    let k = max(1.0, floor(rlight.period_metres / 18.0 + 0.5));
    var slope = 0.6 * rlight.lamps.y * (wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(k, 0.0), 0.05)
        + wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(round(k * 1.3), round(k * 0.9)), 0.06));
    // (the root: a sound or a bay has its own waves long before it has a swell)
    slope += rlight.lamps.z * sqrt(open) * (wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(7.0, 2.0), 0.05)
        + wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(9.0, -4.0), 0.055));
    slope += rlight.lamps.z * open * open * (wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(2.0, 1.0), 0.03)
        + wave_slope(water_normal, repeat_sampler, t, dtdx, dtdy, vec2<f32>(3.0, 0.0), 0.035));
    // (`rl_cells`)
    let cells = abs(dtdx) + abs(dtdy);
    return Waves(normalize(vec3<f32>(slope, 1.0)), smoothstep(0.04, 0.5, k * max(cells.x, cells.y)));
}

// Water's look of `albedo`, seen along `v`: its own colour and the sun and sky it mirrors (0: the
// mirror alone).
fn water_light(rl: RlVary, albedo: vec3<f32>, waves: Waves, v: vec3<f32>, rough: f32) -> vec3<f32> {
    // ripples too small to see from up here still break up the sun's reflection: a soft sheen, not
    // a mirror's spot (from space, where it is as wide as a sea, softer and fainter still)
    let lit = rl_shade(rl, albedo, waves.normal, v, mix(rough, mix(0.25, 0.45, rlight.globe), waves.unseen), 0.0, 1.0, rl_sun_visible(rl), 1.0 - mix(0.8, 0.975, rlight.globe) * waves.unseen);
    let by_day = (1.0 - max(rlight.night, rlight.twilight)) * (1.0 - smoothstep(0.4, 1.0, dot(lit, vec3<f32>(0.2126, 0.7152, 0.0722))));
    return lit * mix(vec3<f32>(1.0), WATER_DAY_TINT, by_day);
}

// The night's hazy horizon in water.
fn water_night(rl: RlVary, n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let glance = 0.02 + 0.98 * pow(1.0 - max(dot(n, v), 0.0), 5.0);
    // (less in the blue hour, whose haze is bright: the water a deep blue, not a pale sheet)
    // (the hazy horizon it mirrors warmer towards where the sun has set, in the blue hour)
    let mirrored = rl_haze_toward(rl, reflect(-v, n));
    return mirrored * glance * WATER_NIGHT_MIRROR * rlight.night * (1.0 - 0.75 * rlight.twilight);
}

// How much the far ground's lamps are lit here: close by only as far as the street lamps don't show
// yet, and none where the sun is up. (A cover outlasts the street lamps' coming: by distance alone.)
fn far_lamps(rl: RlVary) -> f32 {
    let dark = 1.0 - smoothstep(-0.12, 0.03, rl.sun.z);
    let far = smoothstep(15000.0, 30000.0, length(rl.eye));
    if (globals.mercator.y > 0.5) {
        return select(far, 1.0, globals.mode != MODE_FLAT) * dark;
    }
    return max(far, 1.0 - rlight.lamps.x) * dark;
}

// The Black Marble's colour at `place` (`earth_place`; its derivatives `dx`, `dy`), smooth (a cubic
// B-spline of its texels, in four linear samples) where the camera is so close that its texels
// would show as squares. Its alpha is how open the sea is (scripts/sea-texture.py): 0 at the shore,
// rising smoothly to 1 at 400 km from land.
fn night_picture(earth_night: texture_2d<f32>, globe_sampler: sampler, place: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(earth_night));
    let texels = (abs(dx) + abs(dy)) * size;
    let far = smoothstep(0.1, 0.4, max(texels.x, texels.y));
    // (a mip sharper than its own, as `ground_colour` samples it)
    let seen = textureSampleGrad(earth_night, globe_sampler, place, dx * 0.5, dy * 0.5);
    if (far == 1.0) {
        return seen;
    }
    let x = place * size - 0.5;
    let f = fract(x);
    let g = 1.0 - f;
    let w0 = g * g * g / 6.0;
    let w1 = (4.0 - 3.0 * f * f * (2.0 - f)) / 6.0;
    let w3 = f * f * f / 6.0;
    let near = w0 + w1;
    let a = (floor(x) - 0.5 + w1 / near) / size;
    let b = (floor(x) + 1.5 + w3 / (1.0 - near)) / size;
    let smooth_night = mix(
        mix(textureSampleLevel(earth_night, globe_sampler, b, 0.0), textureSampleLevel(earth_night, globe_sampler, vec2<f32>(a.x, b.y), 0.0), near.x),
        mix(textureSampleLevel(earth_night, globe_sampler, vec2<f32>(b.x, a.y), 0.0), textureSampleLevel(earth_night, globe_sampler, a, 0.0), near.x),
        near.y,
    );
    return mix(smooth_night, seen, far);
}

// Four numbers from 0 to 1 for a cell (pcg4d).
fn cell_hash(cell: vec2<i32>, level: i32) -> vec4<f32> {
    var v = vec4<u32>(vec2<u32>(cell), u32(level + 64), 7u) * 1664525u + 1013904223u;
    v += v.yzxy * v.wxyz;
    v ^= v >> vec4<u32>(16u);
    v += v.yzxy * v.wxyz;
    return vec4<f32>(v >> vec4<u32>(8u)) / 16777216.0;
}

// One size of `town_points`: a point in each cell of a lattice fixed to the Earth, 2^`level` of
// its half turn (pole to pole) wide, `share` of them lit. `a` and `b`: a pixel's step right and
// down, in half turns east and south.
fn points_at(place: vec2<f32>, a: vec2<f32>, b: vec2<f32>, level: i32, share: f32) -> vec3<f32> {
    let rows = exp2(f32(-level));
    let row = floor(place.y * rows);
    let columns = max(round(2.0 * rows * sin(3.14159265 * (row + 0.5) / rows)), 1.0);
    let at = vec2<f32>(place.x * columns, place.y * rows);
    let cell = vec2<f32>(floor(at.x), row);
    let h = cell_hash(vec2<i32>(cell), level);
    let off = (cell + 0.15 + 0.7 * h.xy - at) / rows;
    // (as pixels on the screen, so a point is round and as crisp at any distance or tilt)
    let det = a.x * b.y - b.x * a.y;
    let px = vec2<f32>(b.y * off.x - b.x * off.y, a.x * off.y - a.y * off.x) / select(det, 1e-20, abs(det) < 1e-20);
    let size = POINT_SIGMA * globals.viewport.z;
    let lit = step(h.z, share) * exp(-0.5 * dot(px, px) / (size * size));
    // (a few bright ones among many dim)
    let bright = 0.3 + 1.7 * h.w * h.w * h.w;
    return mix(POINT_WARM, POINT_WHITE, fract(h.w * 13.7)) * (lit * bright);
}

// A town's lights from afar at `place` (`earth_place`; its derivatives `dx`, `dy`), as points that
// stay where they are on the ground, `share` of them lit: the lattice whose cells look
// POINT_SPACING wide, each size fading into the next as the camera nears.
fn town_points(place: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, share: f32) -> vec3<f32> {
    let east = 2.0 * sin(3.14159265 * place.y);
    let a = vec2<f32>(dx.x * east, dx.y);
    let b = vec2<f32>(dy.x * east, dy.y);
    let level = log2(max(max(length(a), length(b)) * POINT_SPACING * globals.viewport.z, 1e-7));
    let k = i32(floor(level));
    return mix(points_at(place, a, b, k, share), points_at(place, a, b, k + 1, share), fract(level));
}

// How much of a town the Black Marble's colour `night` is (0 to 1).
fn town_at(night: vec3<f32>) -> f32 {
    return smoothstep(0.1, 0.55, max(night.r, night.g));
}

// The lights of land that is `built` (0 to 1) at `place` (its derivatives `dx`, `dy`), `night` the
// Black Marble's colour there: a faint glow and points of light. None by day, nor on the globe from
// far out (`city_glow` has them there).
fn built_lights(built: f32, night: vec3<f32>, place: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec3<f32> {
    if (built <= 0.0 || rlight.night <= 0.0) {
        return vec3<f32>(0.0);
    }
    let town = town_at(night);
    let points = town_points(place, dx, dy, built * mix(BUILT_SHARE.x, BUILT_SHARE.y, town)) * mix(BUILT_POINTS.x, BUILT_POINTS.y, town);
    return (TOWN_GLOW * (BUILT_GLOW * (0.3 + 0.7 * town) * built) + points) * (1.0 - rlight.globe);
}

// The towns' glow from up high at `place` (its derivatives `dx`, `dy`), `night` the Black Marble's
// colour there (`night_picture`), over `water` (0 to 1) only from far out: closer in its wide
// texels would light the sea off a town.
fn city_glow(rl: RlVary, night: vec3<f32>, place: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, water: f32) -> vec3<f32> {
    let eye = length(rl.eye);
    let wash = min(pow(eye / CITY_LIGHTS_FULL_M, 0.6), 1.0) * smoothstep(CITY_LIGHTS_GONE_M.x, CITY_LIGHTS_GONE_M.y, eye);
    if (wash <= 0.0) {
        return vec3<f32>(0.0);
    }
    let lights = pow(max(night - NIGHT_PICTURE_LAND, vec3<f32>(0.0)), vec3<f32>(CITY_LIGHTS_LIFT)) * CITY_LIGHTS;
    // where a pixel is much smaller than its texels: points, more of them the brighter it is
    let texels = max(abs(dx.x) + abs(dy.x), 2.0 * (abs(dx.y) + abs(dy.y))) * 4096.0;
    let l = max(lights.r, max(lights.g, lights.b));
    let points = town_points(place, dx, dy, smoothstep(0.0, 0.3, l)) * (0.35 + 2.5 * l);
    let seen = mix(lights * 0.08 + points, lights, smoothstep(0.25, 0.9, texels));
    return seen * wash * mix(1.0, smoothstep(0.3, 0.8, wash), water);
}

// How much of the lamps' light gets through the air to the camera (down to the haze's own share at
// the horizon, so the land still meets the sky without a seam).
fn lamps_through(rl: RlVary, v: vec3<f32>) -> f32 {
    return max(rl_clear(rl), CITY_LIGHTS_THROUGH * smoothstep(0.02, 0.15, v.z));
}

// The ground as the screen shows it: `lit` through the air, then the `lamps` that shine through it.
// On the 3D terrain (`on_terrain`) the air mixes with the colours as displayed (`TERRAIN_AIR`), which
// leaves the ground clearer than light mixed as light does.
fn seen_ground(rl: RlVary, lit: vec3<f32>, lamps: vec3<f32>, on_terrain: bool) -> vec3<f32> {
    if (!on_terrain) {
        return rl_display(rl_aerial(rl, lit) + lamps);
    }
    let t = rl_clear(rl);
    let air = rl_aerial(rl, vec3<f32>(0.0)) / max(1.0 - t, 1e-4);
    let seen = rl_plain(lit) * t + rl_plain(air) * (1.0 - t);
    return rl_display(rl_linear(seen) / max(rlight.exposure, 1e-6) + lamps);
}

// `rg_e` for a point `d` (world Mercator offset from the view centre): its longitude and latitude
// (`geometry.worldPosition`) as equirectangular coordinates into the whole-Earth pictures.
fn earth_place(d: vec2<f32>) -> vec2<f32> {
    let dx = d.x - 512.0 * round(d.x / 512.0);
    let centre_lat = atan2(globals.centre.y, globals.centre.x);
    // (a terrain cover's centre latitude is its tile's, not the view centre `d` is measured from)
    let lat = degrees(centre_lat + delta_latitude((d.y + globals.mercator.x) * RADIANS_PER_UNIT));
    return vec2<f32>((rlight.anchor.x + degrees(dx * RADIANS_PER_UNIT) + 180.0) / 360.0, (90.0 - lat) / 180.0);
}

// `rl_noise` for lattices of many thousand cells, where its hash runs out of digits and shows as a
// weave: hashed in whole numbers.
fn fine_hash(cell: vec2<f32>, n: f32) -> f32 {
    let c = vec2<u32>(rl_mod(cell, n));
    var h = c.x * 0x9E3779B1u ^ c.y * 0x85EBCA77u;
    h = (h ^ (h >> 15u)) * 0x2C1B3C6Du;
    h = (h ^ (h >> 12u)) * 0x297A2D39u;
    return f32((h ^ (h >> 15u)) >> 8u) / 16777216.0;
}

fn fine_noise(t: vec2<f32>, n: f32) -> f32 {
    let p = t * n;
    let i = floor(p);
    var f = p - i;
    f = f * f * (3.0 - 2.0 * f);
    let x = vec2<f32>(1.0, 0.0);
    return mix(
        mix(fine_hash(i, n), fine_hash(i + x, n), f.x),
        mix(fine_hash(i + x.yx, n), fine_hash(i + x.xx, n), f.x),
        f.y,
    );
}

// One size of it, metres across, `depth` strong: none where a pixel is as large.
fn fine_grain(t: vec2<f32>, cells: f32, size: f32, depth: f32) -> f32 {
    let n = max(1.0, floor(rlight.period_metres / size));
    let seen = 1.0 - smoothstep(0.3, 1.0, n * cells);
    if (seen <= 0.0) {
        return 0.0;
    }
    return depth * seen * (fine_noise(t, n) - 0.5);
}

// What the ground's pictures are too coarse for right under the camera: blades and tufts on grass,
// grit on what is `paved` (0 to 1), as a factor of its colour. `cells` is `rl_cells(t)`: each size
// goes before a pixel is as large.
fn close_detail(t: vec2<f32>, cells: f32, paved: f32) -> f32 {
    return 1.0 + fine_grain(t, cells, mix(1.3, 0.9, paved), mix(0.14, 0.06, paved))
        + fine_grain(t, cells, mix(0.4, 0.2, paved), mix(0.2, 0.09, paved))
        + fine_grain(t, cells, mix(0.13, 0.06, paved), mix(0.26, 0.16, paved));
}
