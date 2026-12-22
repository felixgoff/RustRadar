//!include lib/project.wgsl
// apron_light.wgsl: the apron floodlights' light on the ground at night (the realistic map's
// `apron_light_maps` layer). A light map baked on the CPU (`scene::apron_lights::LightMap`: the
// masts', stands' and gate line's pools added up, on the pavement) drawn as a grid lying on the
// ground over its part of an airport, tested against the depth without writing it, before the
// buildings, vehicles and aircraft (which draw over it). The light lights the ground's own colour,
// so the concrete's slabs and markings show through it and grass stays darker than concrete:
// - `fs_multiply`, drawn twice with blending `Dst, One` (`dst · (1 + s)`): the ground times
//   `(1 + s)²`, `s` the map's light times `MAP_MULTIPLY` (at most 1 a draw: the colour target is
//   0 to 1);
// - `fs_add`, blending `One, One`: a little of the light added (`MAP_ADD`), the lamps' own warmth
//   where the ground under them is nearly black.
// Its brightness follows the night (`pipelines::glow`'s `Params` at group 2: `apron_lights::map_gain`
// and the air's haze); the map is group 3.

// `pipelines::glow::Params`
struct Params {
    seconds: f32,
    gain: f32,
    haze_start: f32,
    haze_density: f32,
    haze_aerial: f32,
    // (the glows' reflections on the water: unused here)
    reflect: f32,
    pad1: f32,
    pad2: f32,
}

@group(2) @binding(0) var<uniform> params: Params;
@group(3) @binding(0) var light_map: texture_2d<f32>;
@group(3) @binding(1) var light_sampler: sampler;

struct Vary {
    @builtin(position) position: vec4<f32>,
    @location(0) tex: vec2<f32>,
    // what multiplies the ground (a draw's `s` per unit of light) and what is added, through the
    // air between the camera and the vertex
    @location(1) multiply: f32,
    @location(2) add: f32,
}

// `look::AERIAL_RAMP`
const AERIAL_RAMP: f32 = 0.4;
// `apron_lights::MAP_MULTIPLY`: a draw's `s` for a light of 1 at the night's full gain
const MAP_MULTIPLY: f32 = 1.0;
// `apron_lights::MAP_BALANCE`: `s` by channel, the lamps' warm white out of the night's blue
// ground (the night's grade has turned the concrete blue: under the lamps it is their colour)
const MAP_BALANCE: vec3<f32> = vec3<f32>(1.0, 0.92, 0.74);
// `apron_lights::MAP_ADD`: the light added for a light of 1 at the night's full gain
const MAP_ADD: f32 = 0.1;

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
    let through = clear(d);
    out.position = p.clip;
    out.tex = tex;
    // (the multiplying light by the gain to the power 1.5: in the blue hour the ground is lighter
    // already)
    out.multiply = params.gain * sqrt(params.gain) * through * MAP_MULTIPLY;
    out.add = params.gain * through * MAP_ADD;
    return out;
}

@fragment
fn fs_multiply(in: Vary) -> @location(0) vec4<f32> {
    let light = textureSample(light_map, light_sampler, in.tex).rgb;
    return vec4<f32>(clamp(light * MAP_BALANCE * in.multiply, vec3<f32>(0.0), vec3<f32>(1.0)), 0.0);
}

@fragment
fn fs_add(in: Vary) -> @location(0) vec4<f32> {
    let light = textureSample(light_map, light_sampler, in.tex).rgb;
    return vec4<f32>(light * in.add, 0.0);
}
