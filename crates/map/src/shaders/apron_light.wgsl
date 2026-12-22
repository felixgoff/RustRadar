//!include lib/project.wgsl
// apron_light.wgsl: the apron floodlights' light on the ground at night (the realistic map's
// `apron_lights` layer). A light map baked on the CPU (`scene::apron_lights::LightMap`: the masts'
// and stands' pools added up, mostly on the pavement) drawn as a grid lying on the ground over its
// group of masts, its light added onto the map (blending One, One, as the glows) and tested against
// the depth without writing it, so walls and aircraft in front hide it. Its brightness follows
// the lamps' (`pipelines::glow`'s `Params` at group 2: the night's gain and the air's haze); the
// map is group 3.

// `pipelines::glow::Params`
struct Params {
    seconds: f32,
    gain: f32,
    haze_start: f32,
    haze_density: f32,
    haze_aerial: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

@group(2) @binding(0) var<uniform> params: Params;
@group(3) @binding(0) var light_map: texture_2d<f32>;
@group(3) @binding(1) var light_sampler: sampler;

struct Vary {
    @builtin(position) position: vec4<f32>,
    @location(0) tex: vec2<f32>,
    // the night's gain through the air between the camera and the vertex
    @location(1) fade: f32,
}

// `look::AERIAL_RAMP`
const AERIAL_RAMP: f32 = 0.4;
// `apron_lights::MAP_STRENGTH`: the map's full light against the screen's white
const MAP_STRENGTH: f32 = 0.42;

// How much of the light gets through `d` metres of air (glow.wgsl's `clear`).
fn clear(d: f32) -> f32 {
    let x = d * params.haze_aerial;
    return sqrt(exp(-max(d - params.haze_start, 0.0) * params.haze_density - x * (AERIAL_RAMP + x)));
}

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) tex: vec2<f32>) -> Vary {
    var out: Vary;
    let p = project_local(position);
    let d = length(globals.camera_render - p.rel) / globals.centre.z;
    out.position = p.clip;
    out.tex = tex;
    out.fade = params.gain * clear(d) * MAP_STRENGTH;
    return out;
}

@fragment
fn fs(in: Vary) -> @location(0) vec4<f32> {
    let light = textureSample(light_map, light_sampler, in.tex).rgb;
    return vec4<f32>(light * in.fade, 0.0);
}
