//!include lib/rlight.wgsl
// lib/seen_ground.wgsl: what of the realistic ground changes with where it is seen from: the sky and
// the sun mirrored in its water, and the towns' glow, which grows with the distance. Shared by
// `ground.wgsl` and `terrain.wgsl`: a terrain square's cover keeps its picture while the camera
// moves, so it holds the ground without these (its water marked by `WATER_COVER`) and the surface
// adds them as each frame sees it. Before they were in the covers, and squares drawn at different
// moments did not match.

// The alpha a cover keeps for its water (land's is 1; what is drawn over water raises it).
const WATER_COVER: f32 = 0.5;
// water mirrors the night's hazy horizon, more at a glancing angle, so it stays apart from the land
const WATER_NIGHT_MIRROR: f32 = 4.0;
// By day water is a deep teal, not the whitish sky it mirrors (its bright glints stay white).
const WATER_DAY_TINT: vec3<f32> = vec3<f32>(0.38, 0.74, 0.82);
// The towns' lights as the Black Marble has them, on all the far ground however far the camera is,
// less the dim grey it has its land in (linear: the picture is sRGB, so sampling decodes it), dim
// towns lifted by CITY_LIGHTS_LIFT so they outlast the picture's smaller mips far out. Lamps shine
// through haze: the air takes at most the rest of CITY_LIGHTS_THROUGH. The picture's texels are
// some 10 km, so closer than CITY_LIGHTS_FULL_M its wash fades (to CITY_LIGHTS_NEAR at the least),
// leaving the towns to their roads' glow and lamps.
const CITY_LIGHTS: vec3<f32> = vec3<f32>(0.65, 0.5, 0.32);
const CITY_LIGHTS_LIFT: f32 = 0.7;
const CITY_LIGHTS_FULL_M: f32 = 1.2e6;
const CITY_LIGHTS_NEAR: f32 = 0.1;
const NIGHT_PICTURE_LAND: f32 = 0.015;
const CITY_LIGHTS_THROUGH: f32 = 0.6;

struct Waves {
    normal: vec3<f32>,
    // how much of them is too small to see from up here (0 to 1)
    unseen: f32,
}

// Streets GL's ripples (`water_normal`) at `t` (its derivatives `dtdx`, `dtdy`), two of them
// drifting across each other.
fn water_waves(water_normal: texture_2d<f32>, repeat_sampler: sampler, t: vec2<f32>, dtdx: vec2<f32>, dtdy: vec2<f32>) -> Waves {
    let k = max(1.0, floor(rlight.period_metres / 18.0 + 0.5));
    let w = t * k;
    let n1 = textureSampleGrad(water_normal, repeat_sampler, w + vec2<f32>(rlight.time * 0.011, rlight.time * 0.007), dtdx * k, dtdy * k).xyz * 2.0 - 1.0;
    let n2 = textureSampleGrad(water_normal, repeat_sampler, w * 1.7 - vec2<f32>(rlight.time * 0.008, -rlight.time * 0.012), dtdx * (k * 1.7), dtdy * (k * 1.7)).xyz * 2.0 - 1.0;
    // (`rl_cells`)
    let cells = abs(dtdx) + abs(dtdy);
    return Waves(
        normalize(vec3<f32>(n1.xy + n2.xy, n1.z * n2.z) * vec3<f32>(0.6, 0.6, 1.0)),
        smoothstep(0.04, 0.5, k * max(cells.x, cells.y)),
    );
}

// Water's look of `albedo`, seen along `v`: its own colour and the sun and sky it mirrors (0: the
// mirror alone).
fn water_light(rl: RlVary, albedo: vec3<f32>, waves: Waves, v: vec3<f32>, rough: f32) -> vec3<f32> {
    // ripples too small to see from up here still break up the sun's reflection: a soft sheen, not
    // a mirror's spot
    let lit = rl_shade(rl, albedo, waves.normal, v, mix(rough, 0.25, waves.unseen), 0.0, 1.0, rl_sun_visible(rl), 1.0 - 0.8 * waves.unseen);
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

// How much the far ground's lamps are lit here: none close by (a close view's near ground has its
// own street lamps) nor where the sun is up.
fn far_lamps(rl: RlVary) -> f32 {
    let dark = 1.0 - smoothstep(-0.12, 0.03, rl.sun.z);
    return max(rlight.globe, smoothstep(15000.0, 30000.0, length(rl.eye))) * dark;
}

// The Black Marble's colour at `place` (`earth_place`; its derivatives `dx`, `dy`), smooth (a cubic
// B-spline of its texels, in four linear samples) where the camera is so close that its texels
// would show as squares.
fn night_picture(earth_night: texture_2d<f32>, globe_sampler: sampler, place: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(earth_night));
    let texels = (abs(dx) + abs(dy)) * size;
    let far = smoothstep(0.1, 0.4, max(texels.x, texels.y));
    // (a mip sharper than its own, as `ground_colour` samples it)
    let seen = textureSampleGrad(earth_night, globe_sampler, place, dx * 0.5, dy * 0.5).rgb;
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
        mix(textureSampleLevel(earth_night, globe_sampler, b, 0.0).rgb, textureSampleLevel(earth_night, globe_sampler, vec2<f32>(a.x, b.y), 0.0).rgb, near.x),
        mix(textureSampleLevel(earth_night, globe_sampler, vec2<f32>(b.x, a.y), 0.0).rgb, textureSampleLevel(earth_night, globe_sampler, a, 0.0).rgb, near.x),
        near.y,
    );
    return mix(smooth_night, seen, far);
}

// The towns' glow from up high, `night` the Black Marble's colour here (`night_picture`), over
// `water` (0 to 1) only from far out: closer in its wide texels would light the sea off a town.
fn city_glow(rl: RlVary, night: vec3<f32>, water: f32) -> vec3<f32> {
    let wash = clamp(pow(length(rl.eye) / CITY_LIGHTS_FULL_M, 0.6), CITY_LIGHTS_NEAR, 1.0);
    let lights = pow(max(night - NIGHT_PICTURE_LAND, vec3<f32>(0.0)), vec3<f32>(CITY_LIGHTS_LIFT)) * CITY_LIGHTS;
    return lights * wash * mix(1.0, smoothstep(0.3, 0.8, wash), water);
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
    let seen = rl_display(lit) * t + rl_display(air) * (1.0 - t);
    return rl_display(rl_linear(seen) / max(rlight.exposure, 1e-6) + lamps);
}

// `rg_e` for a point `d` (world Mercator offset from the view centre): its longitude and latitude
// on the globe (`geometry.worldPosition`), the view's centre on the flat map (`rlight.anchor`), as
// equirectangular coordinates into the whole-Earth pictures.
fn earth_place(d: vec2<f32>) -> vec2<f32> {
    var ll = rlight.anchor;
    if (globals.mode != MODE_FLAT) {
        let dx = d.x - 512.0 * round(d.x / 512.0);
        let centre_lat = atan2(globals.centre.y, globals.centre.x);
        ll = vec2<f32>(rlight.anchor.x + degrees(dx * RADIANS_PER_UNIT), degrees(centre_lat + delta_latitude(d.y * RADIANS_PER_UNIT)));
    }
    return vec2<f32>((ll.x + 180.0) / 360.0, (90.0 - ll.y) / 180.0);
}
