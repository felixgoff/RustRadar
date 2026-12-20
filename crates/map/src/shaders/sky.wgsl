// sky.wgsl: the sky behind the realistic map (doc 04 §3.6, doc 03 §12; today the map container's
// CSS background, `skyCss`), drawn first over the whole map target: a vertical gradient from `top`
// at the top of the screen to `horizon` at `horizon.a` of the way down (eased: `1 − (1 − t)²`, softer
// than CSS's straight one), `horizon` below it, and over it the sun's glow, a radial gradient of
// four stops, composited with normal alpha blending. At night, over it all, the towns' warm glow low
// over the horizon and the stars (fixed to the sky: they turn with the camera).
// As CSS does: positions in CSS pixels at each pixel's centre, colours interpolated in sRGB bytes
// (the map target holds gamma-space values), the glow's stops in premultiplied alpha. Its CPU twin
// is `layers::sky::twin`.

//!include lib/project.wgsl

// `layers::sky::SkyUniform`
struct Sky {
    // the colour at the top of the screen (0–1 sRGB); a unused
    top: vec4<f32>,
    // the colour at the horizon and below it; a: where the horizon is, 0 (top) to 1 (bottom)
    horizon: vec4<f32>,
    // the glow's centre (CSS pixels from the top left), its alpha at 0 and 14 px, at 40 px
    glow_at: vec4<f32>,
    // the glow's colour at 40 and 320 px; a: 1 when there is a glow
    glow: vec4<f32>,
    // the camera, for what is fixed to the sky: its bearing and pitch (radians), its focal length
    // (CSS pixels); w unused
    camera: vec4<f32>,
    // the night sky (`scene::look::NightSky`): x the stars' brightness, y the towns' glow, 0 to 1;
    // zw unused
    night: vec4<f32>,
}

// `layers::sky::CITY_GLOW`: the towns' light low over the horizon (sRGB), and how much of it is mixed
// in at the horizon at full night; it fades over `CITY_GLOW_DEG` degrees up
const CITY_GLOW: vec3<f32> = vec3<f32>(0.6, 0.42, 0.22);
const CITY_GLOW_MIX: f32 = 0.32;
const CITY_GLOW_DEG: f32 = 1.3;
const CITY_GLOW_BELOW_DEG: f32 = 1.5;
// `layers::sky::STAR_*`: the stars' lattice (degrees a cell), the share of cells with a star, their
// radius (CSS pixels) and where they come out over the horizon (degrees)
const STAR_CELL_DEG: f32 = 0.35;
const STAR_SHARE: f32 = 0.05;
const STAR_RADIUS_PX: f32 = 0.75;
const STAR_FROM_DEG: f32 = 0.3;
const STAR_FULL_DEG: f32 = 3.0;

@group(2) @binding(0) var<uniform> sky: Sky;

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
    return forward + right * ((css.x - 0.5 * globals.viewport.x) / f) + up * ((0.5 * globals.viewport.y - css.y) / f);
}

// The night sky's light over `rgb` at the CSS pixel `css` (`layers::sky::night_twin`).
fn night_sky(rgb_in: vec3<f32>, css: vec2<f32>) -> vec3<f32> {
    var rgb = rgb_in;
    let d = normalize(direction(css));
    let elevation = degrees(asin(clamp(d.z, -1.0, 1.0)));
    // the towns' light in the haze, strongest at the horizon (gone a little below it, where the
    // far land's haze takes over)
    let glow = sky.night.y * CITY_GLOW_MIX * exp(-max(elevation, 0.0) / CITY_GLOW_DEG) * smoothstep(-CITY_GLOW_BELOW_DEG, 0.0, elevation);
    rgb = mix(rgb, CITY_GLOW, glow);
    // the star of the pixel's cell, somewhere in its middle, some much brighter than others
    let stars = sky.night.x * smoothstep(STAR_FROM_DEG, STAR_FULL_DEG, elevation);
    if (stars > 0.0) {
        let azimuth = degrees(atan2(d.x, d.y));
        let at = vec2<f32>(azimuth, elevation) / STAR_CELL_DEG;
        let cell = vec2<i32>(floor(at));
        if (cell_random(cell, 0u) < STAR_SHARE) {
            let star = vec2<f32>(cell) + 0.25 + 0.5 * vec2<f32>(cell_random(cell, 1u), cell_random(cell, 2u));
            let off = (at - star) * STAR_CELL_DEG * vec2<f32>(cos(radians(elevation)), 1.0);
            let px = length(off) * sky.camera.z * 0.017453292;
            let b = cell_random(cell, 3u);
            let light = stars * (0.25 + 0.75 * b * b * b) * exp(-(px * px) / (STAR_RADIUS_PX * STAR_RADIUS_PX));
            let tint = mix(vec3<f32>(0.8, 0.88, 1.0), vec3<f32>(1.0, 0.92, 0.8), cell_random(cell, 4u));
            rgb = rgb + (tint - rgb) * light;
        }
    }
    return rgb;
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
    }
    if (sky.night.x > 0.0 || sky.night.y > 0.0) {
        rgb = night_sky(rgb, css);
    }
    return vec4<f32>(rgb, 1.0);
}
