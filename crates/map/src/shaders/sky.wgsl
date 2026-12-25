// sky.wgsl: the sky behind the realistic map (doc 04 §3.6, doc 03 §12; today the map container's
// CSS background, `skyCss`), drawn first over the whole map target: a vertical gradient from `top`
// at the top of the screen to `horizon` at `horizon.a` of the way down (eased: `1 − (1 − t)²`, softer
// than CSS's straight one), `horizon` below it, and over it the sun's glow, a radial gradient of
// four stops, composited with normal alpha blending. At night, over it all, the towns' light in the
// haze over the horizon (as bright as the towns that way) and the stars (fixed to the sky: they
// turn with the camera).
// As CSS does: positions in CSS pixels at each pixel's centre, colours interpolated in sRGB bytes
// (the map target holds gamma-space values), the glow's stops in premultiplied alpha. Its CPU twin
// is `layers::sky::twin`.

//!include lib/project.wgsl

// `layers::sky::SkyUniform`
struct Sky {
    // the colour at the top of the screen (0–1 sRGB); a: the blue hour's afterglow, 0 to 1
    top: vec4<f32>,
    // the colour at the horizon and below it; a: where the horizon is, 0 (top) to 1 (bottom)
    horizon: vec4<f32>,
    // the glow's centre (CSS pixels from the top left), its alpha at 0 and 14 px, at 40 px
    glow_at: vec4<f32>,
    // the glow's colour at 40 and 320 px; a: 1 when there is a glow
    glow: vec4<f32>,
    // the camera, for what is fixed to the sky: its bearing and pitch (radians), its focal length
    // (CSS pixels); w: the sun's azimuth (radians from north, east of it)
    camera: vec4<f32>,
    // the night sky (`scene::look::NightSky`): x the stars' brightness, y the towns' glow, 0 to 1;
    // z, w the camera's longitude and latitude (degrees), where the towns' lights are looked up
    night: vec4<f32>,
    // where the camera looks: CSS pixels right of and below the canvas's middle
    middle: vec4<f32>,
}

// `layers::sky::CITY_GLOW*`: the towns' light in the haze over the horizon (sRGB: a pale blue grey,
// as the eye sees a lit haze at night), how much of it is mixed in at the horizon at full night,
// fading `CITY_GLOW_DEG` degrees an e-fold above and below it (the land's far edge lies a degree
// or two down); `CITY_GLOW_FLOOR` of it wherever there are no towns (the airglow, the towns past
// the horizon), the rest as bright as the lights round the horizon's way (NASA's Black Marble at
// `CITY_GLOW_REACH_KM`, weighted `CITY_GLOW_WEIGHT`, at mip levels `CITY_GLOW_LEVEL` (about as
// coarse as the place is far), their
// brightness's square root times `CITY_GLOW_GAIN`); none past `CITY_GLOW_SKIP_DEG` either way
const CITY_GLOW: vec3<f32> = vec3<f32>(0.4, 0.45, 0.56);
const CITY_GLOW_MIX: f32 = 0.42;
const CITY_GLOW_DEG: f32 = 5.0;
const CITY_GLOW_FLOOR: f32 = 0.25;
const CITY_GLOW_REACH_KM: vec3<f32> = vec3<f32>(6.0, 18.0, 45.0);
const CITY_GLOW_WEIGHT: vec3<f32> = vec3<f32>(0.25, 0.35, 0.4);
const CITY_GLOW_LEVEL: vec3<f32> = vec3<f32>(0.0, 1.0, 2.0);
const CITY_GLOW_GAIN: f32 = 2.5;
const CITY_GLOW_SKIP_DEG: f32 = 30.0;
// `layers::sky::AFTERGLOW*`: the blue hour's afterglow over the horizon the sun has set behind (a
// warm rose), mixed in at the horizon towards the sun at `AFTERGLOW_MIX` of full twilight, fading
// an e-fold every `AFTERGLOW_DEG` degrees up the sky and round the horizon as the power
// `AFTERGLOW_POWER` of `(1 + cos)/2` of the azimuth from the sun's
const AFTERGLOW: vec3<f32> = vec3<f32>(1.0, 0.64, 0.48);
const AFTERGLOW_MIX: f32 = 0.5;
const AFTERGLOW_DEG: f32 = 7.0;
const AFTERGLOW_POWER: f32 = 2.0;
// `layers::sky::STAR_*`: the stars' lattice (degrees a cell: `STAR_CELLS` round the sky), the share
// of cells with a star, their spread (a Gaussian's sigma, device pixels, integrated over each
// pixel) and gain, and where they come out over the horizon (degrees)
const STAR_CELL_DEG: f32 = 0.36;
const STAR_CELLS: i32 = 1000;
const STAR_SHARE: f32 = 0.05;
const STAR_SIGMA_PX: f32 = 0.7;
const STAR_GAIN: f32 = 3.0;
const STAR_FROM_DEG: f32 = 0.3;
const STAR_FULL_DEG: f32 = 3.0;
const KM_PER_DEGREE: f32 = 111.32;
const LUM: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@group(2) @binding(0) var<uniform> sky: Sky;
// the Earth's lights at night (`textures::EARTH_NIGHT`; black until the realistic textures load)
// and a sampler round the world, not over the poles
@group(2) @binding(1) var earth_night: texture_2d<f32>;
@group(2) @binding(2) var globe_sampler: sampler;

// One triangle that covers the screen.
@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// PCG's output permutation of a 32-bit state (`layers::sky::pcg`)
fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// a cell's random number in [0, 1], the `salt`-th (`layers::sky::cell_random`)
fn cell_random(cell: vec2<i32>, salt: u32) -> f32 {
    return f32(pcg(bitcast<u32>(cell.x) * 1597334677u ^ pcg(bitcast<u32>(cell.y) + salt * 2654435769u))) / 4294967295.0;
}

// Towards where the CSS pixel `css` looks, as east, north and up (`layers::sky::direction`).
fn direction(css: vec2<f32>) -> vec3<f32> {
    let sb = sin(sky.camera.x);
    let cb = cos(sky.camera.x);
    let sp = sin(sky.camera.y);
    let cp = cos(sky.camera.y);
    let forward = vec3<f32>(sb * sp, cb * sp, -cp);
    let right = vec3<f32>(cb, -sb, 0.0);
    let up = vec3<f32>(sb * cp, cb * cp, sp);
    let f = sky.camera.z;
    let at = css - 0.5 * globals.viewport.xy - sky.middle.xy;
    return forward + right * (at.x / f) - up * (at.y / f);
}

// How bright the towns are towards the horizon's `azimuth` (radians from north, east of it) from
// the camera, 0 to 1 (`layers::sky::lights_towards`, given the lights).
fn lights_towards(azimuth: f32) -> f32 {
    let way = vec2<f32>(sin(azimuth) / max(cos(radians(sky.night.w)), 0.05), cos(azimuth)) / KM_PER_DEGREE;
    let near = lit_at(way * CITY_GLOW_REACH_KM.x, CITY_GLOW_LEVEL.x);
    let middle = lit_at(way * CITY_GLOW_REACH_KM.y, CITY_GLOW_LEVEL.y);
    let far = lit_at(way * CITY_GLOW_REACH_KM.z, CITY_GLOW_LEVEL.z);
    let sum = dot(CITY_GLOW_WEIGHT, vec3<f32>(near, middle, far));
    return clamp(sum * CITY_GLOW_GAIN, 0.0, 1.0);
}

// The lights' brightness (its square root, nearer how bright it looks) `step` degrees (east,
// north) from the camera, at mip `level`.
fn lit_at(step: vec2<f32>, level: f32) -> f32 {
    let at = sky.night.zw + step;
    let uv = vec2<f32>((at.x + 180.0) / 360.0, (90.0 - at.y) / 180.0);
    return sqrt(max(dot(textureSampleLevel(earth_night, globe_sampler, uv, level).rgb, LUM), 0.0));
}

// erf, to about 3e-4 (Winitzki's approximation; `layers::sky::erf`)
fn erf(x: f32) -> f32 {
    let x2 = x * x;
    let t = x2 * (1.2732395 + 0.147 * x2) / (1.0 + 0.147 * x2);
    return sign(x) * sqrt(1.0 - exp(-t));
}

// The share of a star's light (a Gaussian of `STAR_SIGMA_PX`) that falls on a pixel `off` device
// pixels from its centre (`layers::sky::pixel_share`).
fn pixel_share(off: vec2<f32>) -> f32 {
    let k = 1.0 / (STAR_SIGMA_PX * 1.41421356);
    let x = 0.5 * (erf((off.x + 0.5) * k) - erf((off.x - 0.5) * k));
    let y = 0.5 * (erf((off.y + 0.5) * k) - erf((off.y - 0.5) * k));
    return x * y;
}

// The night sky's light over `rgb` at the CSS pixel `css` (`layers::sky::night_twin`).
fn night_sky(rgb_in: vec3<f32>, css: vec2<f32>) -> vec3<f32> {
    var rgb = rgb_in;
    let d = normalize(direction(css));
    let elevation = degrees(asin(clamp(d.z, -1.0, 1.0)));
    let glows = sky.night.y > 0.0 && abs(elevation) < CITY_GLOW_SKIP_DEG;
    let stars = sky.night.x * smoothstep(STAR_FROM_DEG, STAR_FULL_DEG, elevation);
    if (!glows && stars <= 0.0) {
        return rgb;
    }
    let azimuth = atan2(d.x, d.y);
    // the towns' light in the haze, strongest at the horizon, the more the brighter the towns
    // that way
    if (glows) {
        let strength = sky.night.y * (CITY_GLOW_FLOOR + (1.0 - CITY_GLOW_FLOOR) * lights_towards(azimuth));
        rgb = mix(rgb, CITY_GLOW, strength * CITY_GLOW_MIX * exp(-abs(elevation) / CITY_GLOW_DEG));
    }
    // the stars of the pixel's cell and its neighbours (each somewhere in its cell's middle, some
    // much brighter than others), their light over the pixel's square; the lattice wraps round
    // the sky whole, so no star is cut where the azimuth turns from 180° to −180°
    if (stars > 0.0) {
        let at = vec2<f32>(degrees(azimuth), elevation) / STAR_CELL_DEG;
        let base = vec2<i32>(floor(at));
        let device_px = STAR_CELL_DEG * 0.017453292 * sky.camera.z * globals.viewport.z;
        let squeeze = cos(radians(elevation));
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let c = base + vec2<i32>(dx, dy);
                let cell = vec2<i32>(((c.x % STAR_CELLS) + STAR_CELLS) % STAR_CELLS, c.y);
                if (cell_random(cell, 0u) >= STAR_SHARE) {
                    continue;
                }
                let star = vec2<f32>(c) + 0.25 + 0.5 * vec2<f32>(cell_random(cell, 1u), cell_random(cell, 2u));
                let off = (at - star) * vec2<f32>(squeeze, 1.0) * device_px;
                let b = cell_random(cell, 3u);
                let light = min(stars * (0.25 + 0.75 * b * b * b) * STAR_GAIN * pixel_share(off), 1.0);
                let tint = mix(vec3<f32>(0.8, 0.88, 1.0), vec3<f32>(1.0, 0.92, 0.8), cell_random(cell, 4u));
                rgb = rgb + (tint - rgb) * light;
            }
        }
    }
    return rgb;
}

// The blue hour's afterglow over `rgb` at the CSS pixel `css` (`layers::sky::night_twin`'s last
// step).
fn afterglow(rgb: vec3<f32>, css: vec2<f32>) -> vec3<f32> {
    let d = normalize(direction(css));
    let elevation = degrees(asin(clamp(d.z, -1.0, 1.0)));
    let toward = 0.5 + 0.5 * cos(atan2(d.x, d.y) - sky.camera.w);
    let k = sky.top.a * AFTERGLOW_MIX * pow(toward, AFTERGLOW_POWER) * exp(-max(elevation, 0.0) / AFTERGLOW_DEG);
    return mix(rgb, AFTERGLOW, k);
}

// Between two of the glow's stops (rgb, alpha) at `t`, premultiplied: (rgb · alpha, alpha).
fn stop_mix(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
    return mix(vec4<f32>(a.rgb * a.a, a.a), vec4<f32>(b.rgb * b.a, b.a), t);
}

@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // CSS pixels: the map is drawn at `map_scale` map pixels per CSS pixel
    let css = position.xy / globals.viewport.z;
    // the horizon's line down the screen; at the very top every pixel has the horizon's colour
    let at = sky.horizon.a * globals.viewport.y;
    var t = 1.0;
    if (at > 0.0) {
        t = clamp(css.y / at, 0.0, 1.0);
    }
    // eased: the pale air low over the horizon reaching well up the sky, the blue only high up
    t = 1.0 - (1.0 - t) * (1.0 - t);
    var rgb = mix(sky.top.rgb, sky.horizon.rgb, t);
    if (sky.glow.a > 0.5) {
        let r = distance(css, sky.glow_at.xy);
        let alpha = sky.glow_at.z;
        let faint = sky.glow_at.w;
        let s0 = vec4<f32>(vec3<f32>(255.0, 252.0, 240.0) / 255.0, alpha);
        let s1 = vec4<f32>(vec3<f32>(255.0, 250.0, 235.0) / 255.0, alpha);
        let s2 = vec4<f32>(sky.glow.rgb, faint);
        let s3 = vec4<f32>(sky.glow.rgb, 0.0);
        var g = vec4<f32>(0.0);
        if (r < 14.0) {
            g = stop_mix(s0, s1, r / 14.0);
        } else if (r < 40.0) {
            g = stop_mix(s1, s2, (r - 14.0) / 26.0);
        } else if (r < 320.0) {
            g = stop_mix(s2, s3, (r - 40.0) / 280.0);
        }
        rgb = g.rgb + rgb * (1.0 - g.a);
        // the sun itself as bright as an HDR screen goes (elsewhere `mercator.z` is 0)
        rgb *= mix(1.0, pow(1.0 + globals.mercator.z, 1.0 / 2.2), alpha * (1.0 - smoothstep(10.0, 40.0, r)));
    }
    if (sky.night.x > 0.0 || sky.night.y > 0.0) {
        rgb = night_sky(rgb, css);
    }
    // (last, over the towns' glow too: the land's haze takes it over all it has, lib/rlight.wgsl's
    // `rl_aerial`, so the two meet at the horizon)
    if (sky.top.a > 0.0) {
        rgb = afterglow(rgb, css);
    }
    return vec4<f32>(rgb, 1.0);
}
