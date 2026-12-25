// occlusion.wgsl: the realistic map's corners by day (`crate::occlusion`): where walls meet the
// ground or each other less of the sky is seen, so less of its light gets in.
//
// `fs_occlusion` (half size) reads the map pass's depth and asks at each point how much rises
// around it within `radius` (after McGuire's Scalable Ambient Obscurance); `fs_blur` evens out its
// 4 × 4 pattern, within one surface; `fs_apply` multiplies the map picture by it.
// Its textures hold r: the open share, gb: the distance (`pack`), a: 1 but under labels and icons.

// `occlusion::Uniform`
struct Occlusion {
    // 1 / the projection's x and y scale
    unproject: vec2<f32>,
    near: f32,
    far: f32,
    // the ground in view space: its normal, and how far along it (the flat map's ground writes no
    // depth)
    ground: vec4<f32>,
    // metres to the view's unit
    metres: f32,
    // how far round a point counts, metres
    radius: f32,
    strength: f32,
    // the map's texels to a view unit, a unit away
    texels: f32,
    // the projection's shift: where the camera looks is off the picture's middle
    centre: vec2<f32>,
}

// (one sample a texel on a device without MSAA: `occlusion::shader`)
@group(0) @binding(0) var depth: texture_depth_multisampled_2d;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var<uniform> o: Occlusion;

const SAMPLES: i32 = 12;

@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// Where the map's texel `at` is in view space (metres, the camera looking along −z); z 0 for sky.
fn place(at: vec2<i32>) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(depth));
    let texel = clamp(at, vec2<i32>(0), size - 1);
    let ndc = (vec2<f32>(texel) + 0.5) / vec2<f32>(size) * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let ray = vec3<f32>((ndc + o.centre) * o.unproject, -1.0);
    let d = textureLoad(depth, texel, 0);
    var z = o.near * o.far / (o.far - d * (o.far - o.near));
    if (d >= 1.0) {
        let towards = dot(o.ground.xyz, ray);
        z = select(0.0, o.ground.w / towards, o.ground.w * towards > 0.0);
    }
    return ray * z * o.metres;
}

// a distance (metres) in two 8-bit channels, finer the nearer
fn pack(z: f32) -> vec2<f32> {
    let v = clamp(log2(max(z, 1.0)) / 20.0, 0.0, 1.0) * 255.0;
    return vec2<f32>(floor(v) / 255.0, fract(v));
}
fn unpack(c: vec2<f32>) -> f32 {
    return exp2((c.x * 255.0 + c.y) / 255.0 * 20.0);
}

@fragment
fn fs_occlusion(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let cell = vec2<i32>(position.xy);
    let at = cell * 2;
    let p = place(at);
    let z = -p.z;
    // the radius on the screen: not worth it where it is a texel or two
    let reach = min(o.radius / max(z, 1e-3) * o.texels, 90.0);
    let fade = smoothstep(2.0, 6.0, reach);
    let map = vec2<i32>(textureDimensions(source)) - 1;
    let mask = min(min(textureLoad(source, min(at, map), 0).a, textureLoad(source, min(at + vec2<i32>(1, 0), map), 0).a),
        min(textureLoad(source, min(at + vec2<i32>(0, 1), map), 0).a, textureLoad(source, min(at + vec2<i32>(1, 1), map), 0).a));
    if (z <= 0.0 || fade <= 0.0) {
        return vec4<f32>(1.0, pack(max(z, 0.0)), mask);
    }
    // the surface's slope, from the neighbours nearest in depth (the same surface's)
    let e = place(at + vec2<i32>(2, 0)) - p;
    let w = p - place(at - vec2<i32>(2, 0));
    let n = p - place(at - vec2<i32>(0, 2));
    let s = place(at + vec2<i32>(0, 2)) - p;
    let normal = normalize(cross(select(s, n, abs(n.z) < abs(s.z)), select(w, e, abs(e.z) < abs(w.z))));
    // the samples wind outwards, turned by the texel's place in a 4 × 4 block
    let turn = f32((cell.x & 3) * 4 + (cell.y & 3)) * 0.3927;
    let radius = max(reach * z / o.texels, 1e-3);
    let r2 = radius * radius;
    var sum = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let along = (f32(i) + 0.5) / f32(SAMPLES);
        let angle = f32(i) * 2.399963 + turn;
        let q = place(at + vec2<i32>(vec2<f32>(cos(angle), sin(angle)) * max(along * reach, 1.5)));
        if (q.z == 0.0) {
            continue;
        }
        let v = q - p;
        let vv = dot(v, v);
        // (depth's own steps far off must not shade a flat ground)
        let up = dot(v, normal) - 0.02 * radius - 0.0005 * z;
        let near = max(1.0 - vv / r2, 0.0);
        sum += near * max(up, 0.0) / sqrt(vv + 1e-4);
    }
    let open = clamp(1.0 - 3.8 * sum / f32(SAMPLES), 0.0, 1.0);
    return vec4<f32>(mix(1.0, open, fade), pack(z), mask);
}

@fragment
fn fs_blur(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    let cell = vec2<i32>(position.xy);
    let here = textureLoad(source, cell, 0);
    let z = unpack(here.gb);
    var sum = 0.0;
    var weights = 0.0;
    for (var y = -2; y < 2; y++) {
        for (var x = -2; x < 2; x++) {
            let c = textureLoad(source, clamp(cell + vec2<i32>(x, y), vec2<i32>(0), size - 1), 0);
            let w = max(1.0 - abs(unpack(c.gb) - z) / o.radius, 0.001);
            sum += c.r * w;
            weights += w;
        }
    }
    return vec4<f32>(sum / weights, here.gba);
}

@fragment
fn fs_apply(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy);
    let z = max(-place(at).z, 1.0);
    let size = vec2<i32>(textureDimensions(source));
    // the four half-size texels round this one, by nearness and by surface
    let p = (vec2<f32>(at) + 0.5) * 0.5 - 0.5;
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    var sum = 0.0;
    var weights = 0.0;
    var mask = 1.0;
    for (var i = 0; i < 4; i++) {
        let step = vec2<i32>(i & 1, i >> 1u);
        let c = textureLoad(source, clamp(base + step, vec2<i32>(0), size - 1), 0);
        let b = mix(1.0 - f, f, vec2<f32>(step));
        let w = b.x * b.y * max(1.0 - abs(unpack(c.gb) - z) / o.radius, 0.001);
        sum += c.r * w;
        weights += w;
        mask = min(mask, c.a);
    }
    let open = mix(1.0, sum / max(weights, 1e-6), o.strength * mask);
    return vec4<f32>(vec3<f32>(open), 1.0);
}
