// bloom.wgsl: the realistic map's bloom (`bloom::Bloom`), after its pass and before the composite:
// what is brighter than a threshold spills light round it, as bright lights do in the eye and in
// a camera. The threshold falls as the night comes, so lamps and lit windows bloom at night while
// by day the bloom is off (`bloom::bloom_look`).
//
// 1. `fs_bright`: each texel of the half-size first level is the mean of the four map texels it
//    covers, each counted by how far its brightest channel is over the threshold (a smooth knee),
//    so a light of a single pixel blooms as well as a big one; and by its alpha, the bloom's mask
//    (the overlays drawn over the map, labels and icons, take their coverage out of it), so text
//    does not bloom.
// 2. `fs_down`: each smaller level, half the size of the one before, is a box of 4 bilinear taps
//    of it (a 4×4 texel footprint), times `strength` (2: each level holds twice the light of the
//    one before, so the faint wide glow of a small light keeps its levels).
// 3. `fs_up`: from the smallest up, each level is added onto the one above it (blend `Constant,
//    One`: its weight is the blend constant), read with a 3×3 tent, times `strength` (½: back to
//    the scale of the level above): a wide soft falloff made of the levels' sums.
// 4. `fs_final`: the map with the first level over it, `strength` strong, as a screen blend (what
//    is bright already brightens less), less where much of the wide neighbourhood is bright (the
//    smallest level, `wide`: a lit façade or a bright sky blooms less than a lamp, and stays
//    readable), dithered by half a level against the levels' banding; then the composite's sRGB
//    rule (composite.wgsl).
//
// The levels are 8-bit (WebGL2-class devices render to no float texture for sure): the first holds
// `HEADROOM` of the light, so sums over 1 are not clipped, and each smaller one twice as much as
// the one above it (a wide bright area clips there: it blooms less, which keeps it readable).

// `bloom::BloomUniform`
struct Bloom {
    // the size of what is drawn, pixels
    target_size: vec2<f32>,
    // 1 / the source's size (texels)
    texel: vec2<f32>,
    // the bright pass: from this brightness (0–1), over this knee
    threshold: f32,
    knee: f32,
    // how strong the bloom is over the map (`fs_final`); what a level's light is scaled by
    // (`fs_down`, `fs_up`)
    strength: f32,
    // bit 0: the surface is sRGB, linearise (fs_final)
    flags: u32,
}

// what the first level holds of the light (`bloom::HEADROOM`), how much more each smaller one
// holds (`bloom::LEVEL_GAIN`), and how much the bloom falls where the wide neighbourhood is bright
// (`bloom::AREA_DAMPING`)
const HEADROOM: f32 = 0.5;
const LEVEL_GAIN: f32 = 2.0;
const AREA_DAMPING: f32 = 12.0;

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var glow: texture_2d<f32>;
@group(0) @binding(2) var clamped: sampler;
@group(0) @binding(3) var<uniform> bloom: Bloom;
@group(0) @binding(4) var wide: texture_2d<f32>;

// One triangle that covers the screen.
@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// The sRGB decoding curve, exactly (composite.wgsl's).
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// What of `c` is over the threshold (`post::bright`).
fn bright(c: vec3<f32>) -> vec3<f32> {
    let peak = max(c.r, max(c.g, c.b));
    return c * smoothstep(bloom.threshold, bloom.threshold + bloom.knee, peak);
}

@fragment
fn fs_bright(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    let at = vec2<i32>(position.xy) * 2;
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < 4; i = i + 1) {
        let p = min(at + vec2<i32>(i & 1, i >> 1u), size - vec2<i32>(1));
        // (counted by the texel's alpha, the bloom's mask: 1 on the map, less under its labels,
        // icons and markers, which stay crisp: `state::OVERLAY_BLEND`)
        let texel = textureLoad(source, p, 0);
        sum = sum + bright(texel.rgb) * texel.a;
    }
    return vec4<f32>(sum * (0.25 * HEADROOM), 1.0);
}

@fragment
fn fs_down(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy / bloom.target_size;
    let d = bloom.texel;
    let sum = textureSampleLevel(source, clamped, uv + vec2<f32>(-d.x, -d.y), 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(d.x, -d.y), 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(-d.x, d.y), 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(d.x, d.y), 0.0).rgb;
    return vec4<f32>(sum * (0.25 * bloom.strength), 1.0);
}

@fragment
fn fs_up(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy / bloom.target_size;
    let d = bloom.texel;
    var sum = textureSampleLevel(source, clamped, uv, 0.0).rgb * 4.0;
    sum = sum + (textureSampleLevel(source, clamped, uv + vec2<f32>(d.x, 0.0), 0.0).rgb
        + textureSampleLevel(source, clamped, uv - vec2<f32>(d.x, 0.0), 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(0.0, d.y), 0.0).rgb
        + textureSampleLevel(source, clamped, uv - vec2<f32>(0.0, d.y), 0.0).rgb) * 2.0;
    sum = sum + textureSampleLevel(source, clamped, uv + d, 0.0).rgb
        + textureSampleLevel(source, clamped, uv - d, 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(d.x, -d.y), 0.0).rgb
        + textureSampleLevel(source, clamped, uv + vec2<f32>(-d.x, d.y), 0.0).rgb;
    return vec4<f32>(sum * (bloom.strength / 16.0), 1.0);
}

// a hash of the pixel, 0 to 1
fn dither(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_final(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy / bloom.target_size;
    let picture = textureSampleLevel(source, clamped, uv, 0.0).rgb;
    // the mean light over the threshold round here, from the smallest level (it holds HEADROOM ·
    // LEVEL_GAIN³ of it, clipped: up to a quarter of the light)
    let around = textureSampleLevel(wide, clamped, uv, 0.0).rgb / (HEADROOM * LEVEL_GAIN * LEVEL_GAIN * LEVEL_GAIN);
    let area = max(around.r, max(around.g, around.b));
    let spill = textureSampleLevel(glow, clamped, uv, 0.0).rgb * (bloom.strength / HEADROOM / (1.0 + AREA_DAMPING * area));
    // (on an HDR surface what is over 1 has no room for more)
    let over = select(min(spill, vec3<f32>(1.0)), vec3<f32>(0.0), picture > vec3<f32>(1.0));
    var rgb = vec3<f32>(1.0) - (vec3<f32>(1.0) - picture) * (vec3<f32>(1.0) - over);
    // half a level up or down where the bloom adds some, against its banding
    rgb = rgb + (dither(position.xy) - 0.5) / 255.0 * step(0.5 / 255.0, max(spill.r, max(spill.g, spill.b)));
    rgb = max(rgb, vec3<f32>(0.0));
    if ((bloom.flags & 1u) != 0u) {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
