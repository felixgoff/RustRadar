// sky.wgsl: the sky behind the realistic map (doc 04 §3.6, doc 03 §12; today the map container's
// CSS background, `skyCss`), drawn first over the whole map target: a vertical gradient from `top`
// at the top of the screen to `horizon` at `horizon.a` of the way down (eased: `1 − (1 − t)²`, softer
// than CSS's straight one), `horizon` below it, and over it the sun's glow, a radial gradient of
// four stops, composited with normal alpha blending. At night, over it all, the towns' light in the
// haze over the horizon (as bright as the towns that way) and the stars (fixed to the sky: they
// turn with the camera). Far out, in space: the stars whatever the hour, the sun, and (`fs_air`, over
// the ground) the Earth's atmosphere.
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
    // where the camera looks: CSS pixels right of and below the canvas's middle; z: how much of
    // space shows, 0 to 1
    middle: vec4<f32>,
    // towards the sun: east, north and up at the view's centre
    sun: vec4<f32>,
    // the lightning: from the camera to it, metres east, north and up, and how bright, 0 for none
    flash: vec4<f32>,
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
// how bright space's stars are, of the night's
const SPACE_STARS: f32 = 1.6;
// space's sun: its disc's radius (CSS pixels, a little over the real one's) and its glare
const SUN_PX: f32 = 9.0;
const SUN_GLARE: vec3<f32> = vec3<f32>(1.0, 0.93, 0.8);
// the atmosphere seen from space: how much of it there is at the globe's edge, how fast it thins
// with height (globe units: thicker than the real one, which would hardly show) and, over the
// ground, with the cosine of the angle it is seen at, and looking up out of it (globe units); its
// colour by day, at dusk and at night
const AIR_EDGE: f32 = 0.8;
const AIR_THIN: vec2<f32> = vec2<f32>(1.2, 5.0);
const AIR_SLANT: f32 = 0.16;
const AIR_OVERHEAD: f32 = 25.0;
const AIR_DAY: vec3<f32> = vec3<f32>(0.5, 0.75, 1.0);
const AIR_DUSK: vec3<f32> = vec3<f32>(1.0, 0.62, 0.4);
const AIR_NIGHT: vec3<f32> = vec3<f32>(0.2, 0.36, 0.62);
const KM_PER_DEGREE: f32 = 111.32;
const LUM: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@group(2) @binding(0) var<uniform> sky: Sky;
// the Earth's lights at night (`textures::EARTH_NIGHT`; black until the realistic textures load)
// and a sampler round the world, not over the poles
@group(2) @binding(1) var earth_night: texture_2d<f32>;
@group(2) @binding(2) var globe_sampler: sampler;
// how strong the northern and southern lights are (`layers::sky::Aurora`)
@group(2) @binding(3) var aurora: texture_2d<f32>;

// The northern lights: green, and red high up. In the night sky they hang in curtains about so far off,
// km, from `AURORA_KM` over the ground; seen from space they lie over the night side.
const AURORA_GREEN: vec3<f32> = vec3<f32>(0.35, 1.0, 0.6);
const AURORA_RED: vec3<f32> = vec3<f32>(0.8, 0.3, 0.55);
const AURORA_KM: f32 = 100.0;
const CURTAINS_KM: vec3<f32> = vec3<f32>(760.0, 430.0, 230.0);
const EARTH_KM: f32 = 6371.0;

// How likely they are to be seen over a place (radians), 0 to 1.
fn aurora_over(lon: f32, lat: f32) -> f32 {
    let uv = vec2<f32>((degrees(lon) + 0.5) / 360.0, (90.5 - degrees(lat)) / 181.0);
    return textureSampleLevel(aurora, globe_sampler, uv, 0.0).r;
}

// Their curtains over `rgb`, looking towards `azimuth` and `elevation` (radians).
fn curtains(rgb_in: vec3<f32>, azimuth: f32, elevation: f32) -> vec3<f32> {
    var rgb = rgb_in;
    let here = radians(sky.night.zw);
    for (var k = 0; k < 3; k++) {
        // (whole waves round the horizon: no seam)
        let a = azimuth + 1.7 * f32(k);
        let off = CURTAINS_KM[k] * (1.0 + 0.16 * sin(3.0 * a) + 0.07 * sin(11.0 * a + 2.0 * sin(5.0 * a))) / EARTH_KM;
        // how high the line of sight is there
        let high = EARTH_KM * (cos(elevation) / max(cos(elevation + off), 0.05) - 1.0);
        let rays = 0.62 + 0.38 * sin(83.0 * a + 3.0 * sin(17.0 * a)) * sin(131.0 * a + 2.0 * sin(29.0 * a));
        let up = smoothstep(AURORA_KM - 10.0, AURORA_KM + 8.0, high) * exp(-max(high - AURORA_KM, 0.0) / (30.0 + 60.0 * rays));
        let north = sin(here.y) * cos(off) + cos(here.y) * sin(off) * cos(azimuth);
        let lat = asin(clamp(north, -1.0, 1.0));
        let lon = here.x + atan2(sin(azimuth) * sin(off) * cos(here.y), cos(off) - sin(here.y) * north);
        let folds = 0.6 + 0.4 * sin(7.0 * a + 2.0 * sin(4.0 * a));
        let light = 0.75 * pow(clamp(2.5 * aurora_over(lon, lat) - 0.05, 0.0, 1.0), 0.6) * up * rays * folds;
        rgb += (mix(AURORA_GREEN, AURORA_RED, smoothstep(130.0, 220.0, high)) - rgb) * light;
    }
    return rgb;
}

// The clouds' base over the height a flash lights the land from (`layers::lightning`'s `BASE_M` less
// `LIT_FROM_M`), metres; how far through the cloud its light reaches, metres; its colour.
const FLASH_BASE_M: f32 = 600.0;
const FLASH_REACH_M: f32 = 2200.0;
const FLASH_COLOUR: vec3<f32> = vec3<f32>(0.74, 0.8, 1.0);

// smooth noise, a cell to the unit, the same again every `round` cells of x
fn cloud_noise(p: vec2<f32>, round: i32) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let k = f * f * (3.0 - 2.0 * f);
    let a = vec2<i32>(i);
    let b = vec2<i32>((a.x + 1) % round, a.y + 1);
    return mix(
        mix(cell_random(a, 9u), cell_random(vec2<i32>(b.x, a.y), 9u), k.x),
        mix(cell_random(vec2<i32>(a.x, b.y), 9u), cell_random(b, 9u), k.x),
        k.y,
    );
}

// the cells of the clouds' noise where nothing goes round
const CLOUD_CELLS: i32 = 1 << 30;

// The clouds a flash lights from inside, over `rgb` at the CSS pixel `css`: seen on their base, uneven,
// fading with how far through them the light has come and how far off they are; and low over the
// horizon the haze it lights.
fn lit_clouds(rgb: vec3<f32>, css: vec2<f32>) -> vec3<f32> {
    let base = sky.flash.z + FLASH_BASE_M;
    let d = normalize(direction(css));
    if (base <= 0.0 || d.z < -0.02) {
        return rgb;
    }
    let far = base / max(d.z, 0.02);
    let at = d.xy * far - sky.flash.xy;
    let p = at / 700.0;
    let warp = vec2<f32>(cloud_noise(p * 0.7 + 3.0, CLOUD_CELLS), cloud_noise(p * 0.7 + 17.0, CLOUD_CELLS));
    let under = 0.5 * cloud_noise(p + 2.0 * warp, CLOUD_CELLS) + 0.3 * cloud_noise(p * 2.3 + 3.0 * warp, CLOUD_CELLS) + 0.2 * cloud_noise(p * 5.1, CLOUD_CELLS);
    // far off it is what hangs from the base that is seen, not its flat side; at the horizon, rain and haze
    let round = atan2(d.x, d.y) / 6.2832 + 0.5;
    let bend = 0.6 * cloud_noise(vec2<f32>(round * 24.0, d.z * 9.0), 24);
    let hang = 0.6 * cloud_noise(vec2<f32>(round * 40.0, d.z * 16.0 + bend), 40) + 0.4 * cloud_noise(vec2<f32>(round * 96.0, d.z * 40.0 + bend), 96);
    let n = mix(hang, under, 0.45 + 0.55 * smoothstep(0.1, 0.35, d.z));
    let texture = mix(0.35, smoothstep(0.15, 0.85, n), smoothstep(0.0, 0.09, d.z));
    // how near the line of sight goes to where the cloud is lit, a little over its base
    let lit = vec3<f32>(sky.flash.xy, base + 900.0);
    let off = lit - d * max(dot(lit, d), 0.0);
    let r2 = dot(off, off) / (FLASH_REACH_M * FLASH_REACH_M);
    let through = 0.85 / (1.0 + r2) + 0.18 / (1.0 + 0.04 * r2);
    let clear = exp(-length(sky.flash.xy) / 45000.0);
    // (the brightest still shows the cloud's shape)
    let light = (1.0 - exp(-1.3 * sky.flash.w * through * clear)) * (0.3 + 0.62 * texture);
    return rgb + (max(FLASH_COLOUR, rgb) - rgb) * light;
}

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
    let stars = mix(sky.night.x * smoothstep(STAR_FROM_DEG, STAR_FULL_DEG, elevation), SPACE_STARS, smoothstep(0.5, 1.0, sky.middle.z));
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
    // (hidden by day and behind cloud as the stars are)
    if (sky.night.x > 0.0 && elevation > 0.0) {
        rgb = mix(rgb, curtains(rgb, azimuth, radians(elevation)), min(sky.night.x, 1.0));
    }
    // the stars of the pixel's cell and its neighbours (each somewhere in its cell's middle, some
    // much brighter than others), their light over the pixel's square; the lattice is the Earth's
    // longitude and latitude, so they stay put while the map moves, each row of it cut into whole
    // cells about as wide as high, so no star is cut at ±180° nor squeezed at the poles
    if (stars > 0.0) {
        let lat = radians(sky.night.w);
        let out = d.z * cos(lat) - d.y * sin(lat);
        let north = d.z * sin(lat) + d.y * cos(lat);
        let around = fract((degrees(atan2(d.x, out)) + sky.night.z) / 360.0);
        let high = degrees(atan2(north, length(vec2<f32>(d.x, out))));
        let row = i32(floor(high / STAR_CELL_DEG));
        let device_px = STAR_CELL_DEG * 0.017453292 * sky.camera.z * globals.viewport.z;
        let squeeze = cos(radians(high));
        for (var dy = -1; dy <= 1; dy++) {
            let y = row + dy;
            // (the cosine by Bhaskara's formula: GPUs' own differ enough to round a row's cells differently)
            let middle = (f32(y) + 0.5) * STAR_CELL_DEG;
            let lat2 = middle * middle;
            let columns = max(i32(round(f32(STAR_CELLS) * (32400.0 - 4.0 * lat2) / (32400.0 + lat2))), 1);
            let at = vec2<f32>(around * f32(columns), high / STAR_CELL_DEG);
            let wide = squeeze * f32(STAR_CELLS) / f32(columns);
            for (var dx = -1; dx <= 1; dx++) {
                let c = vec2<i32>(i32(floor(at.x)) + dx, y);
                let cell = vec2<i32>((c.x + columns) % columns, c.y);
                if (cell_random(cell, 0u) >= STAR_SHARE) {
                    continue;
                }
                let star = vec2<f32>(c) + 0.25 + 0.5 * vec2<f32>(cell_random(cell, 1u), cell_random(cell, 2u));
                let off = (at - star) * vec2<f32>(wide, 1.0) * device_px;
                let b = cell_random(cell, 3u);
                let light = min(stars * (0.25 + 0.75 * b * b * b) * STAR_GAIN * pixel_share(off), 1.0);
                let tint = mix(vec3<f32>(0.8, 0.88, 1.0), vec3<f32>(1.0, 0.92, 0.8), cell_random(cell, 4u));
                rgb = rgb + (tint - rgb) * light;
            }
        }
    }
    return rgb;
}

// Space's sun over `rgb` at the CSS pixel `css`: a white disc in its glare.
fn space_sun(rgb: vec3<f32>, css: vec2<f32>) -> vec3<f32> {
    let r = distance(normalize(direction(css)), sky.sun.xyz) * sky.camera.z;
    let disc = 1.0 - smoothstep(SUN_PX - 1.0, SUN_PX + 1.0, r);
    let glare = 0.75 * exp(-max(r - SUN_PX, 0.0) / 14.0) + 0.25 * exp(-r / 90.0);
    // (as bright as an HDR screen goes: elsewhere `mercator.z` is 0)
    let white = vec3<f32>(pow(1.0 + globals.mercator.z, 1.0 / 2.2));
    return mix(rgb, mix(mix(rgb, SUN_GLARE, glare), white, disc), min(4.0 * sky.middle.z, 1.0));
}

// The Earth's atmosphere at the CSS pixel `css`: its colour, lit where the sun is up under it, and
// how much of it there is, most at the globe's edge, where it is looked through edge on; `all`: as
// much over the whole globe.
fn air(css: vec2<f32>, all: bool) -> vec4<f32> {
    let look = normalize(direction(css));
    // (east, north and up in the render frame, lib/project.wgsl; from the Earth's centre)
    let d = vec3<f32>(look.x, -look.z, look.y);
    let sun = vec3<f32>(sky.sun.x, -sky.sun.z, sky.sun.y);
    let eye = globals.camera_render + globals.centre_offset - vec3<f32>(0.0, GLOBE_RADIUS, 0.0);
    // where the line of sight passes nearest the Earth's centre
    let along = -dot(eye, d);
    var at = eye + d * max(along, 0.0);
    let height = length(at) - GLOBE_RADIUS;
    var thick = (0.7 * exp(-height / AIR_THIN.x) + 0.3 * exp(-height / AIR_THIN.y)) * exp(min(along, 0.0) / AIR_OVERHEAD);
    // (the sun still shines through it as it sets)
    let from_sun = distance(look, sky.sun.xyz) * sky.camera.z / (1.5 * SUN_PX);
    thick *= 1.0 - 0.8 * exp(-from_sun * from_sun);
    if (height < 0.0) {
        at -= d * sqrt(-height * (2.0 * GLOBE_RADIUS + height));
        thick = select(exp(dot(d, normalize(at)) / AIR_SLANT), 1.0, all);
    }
    let sun_up = dot(normalize(at), sun);
    let day = smoothstep(-0.15, 0.2, sun_up);
    let dusk = 0.7 * exp(-sun_up * sun_up / 0.012);
    let colour = mix(mix(AIR_NIGHT, AIR_DAY, day), AIR_DUSK, dusk);
    let all_air = AIR_EDGE * thick * mix(0.25, 1.0, day) * sky.middle.z;
    // the northern lights over the night side, and a little past its edge
    let n = normalize(at);
    let lat0 = radians(sky.night.w);
    let place = vec2<f32>(atan2(n.x, -n.y * cos(lat0) - n.z * sin(lat0)), asin(clamp(n.z * cos(lat0) - n.y * sin(lat0), -1.0, 1.0)));
    let dark = 1.0 - smoothstep(-0.2, -0.05, sun_up);
    let lights = 0.5 * dark * (1.0 - exp(-3.0 * aurora_over(place.x + radians(sky.night.z), place.y))) * exp(-max(height, 0.0) / (0.5 * AIR_THIN.x)) * sky.middle.z;
    let both = lights + all_air * (1.0 - lights);
    return vec4<f32>((AURORA_GREEN * lights + colour * all_air * (1.0 - lights)) / max(both, 1e-5), both);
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
    if (sky.night.x > 0.0 || sky.night.y > 0.0 || sky.middle.z > 0.0) {
        rgb = night_sky(rgb, css);
    }
    if (sky.middle.z > 0.0) {
        // (behind the globe the air's colour, not space's: it shows past the edge of its flat facets)
        let behind = air(css, true);
        rgb = space_sun(mix(rgb, behind.rgb, behind.a), css);
    }
    // (last, over the towns' glow too: the land's haze takes it over all it has, lib/rlight.wgsl's
    // `rl_aerial`, so the two meet at the horizon)
    if (sky.top.a > 0.0) {
        rgb = afterglow(rgb, css);
    }
    if (sky.flash.w > 0.0) {
        rgb = lit_clouds(rgb, css);
    }
    return vec4<f32>(rgb, 1.0);
}

// The atmosphere from space, drawn over the ground.
@fragment
fn fs_air(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return air(position.xy / globals.viewport.z, false);
}
