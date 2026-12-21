//!include lib/project.wgsl
// glow.wgsl: lights seen as glows (the realistic map at night: lamps, airfield lights, vehicle and
// aircraft lights). One instance per light (`pipelines::glow::Instance`), a quad built from the
// vertex index that faces the camera, added onto the map (blending One, One) and tested against
// the depth without writing it. `pipelines::glow` holds the Rust side and the CPU twin of every
// formula here (`twin`): keep the two in step.
//
// - Place: the light is a point of local Mercator (`frame` at group 1, `position.z` metres up, the
//   terrain's height already in it: the layers stand their lights themselves, `Drape::Offset`).
// - Size: the light's glow is `size` metres round; at the light's depth that is
//   `size · pixels a metre at the view centre · focal_w / w` CSS pixels, clamped to the
//   instance's min and max, so far lights stay seen and near ones do not swamp the screen. A light
//   held at its min glows a little less (`twin::far_fade`, at least `FAR_FADE_FLOOR`), so a far
//   field of lamps is not quite as bright as a near one but still reads as bright points.
// - Depth: the quad's upper corners are at the light's own depth; its lower corners at that depth
//   pulled towards the camera by as far as the ground below the glow is nearer (the glow's radius
//   in metres, but at most `PULL_SIZES` times the light's own size, over the sine of the angle the
//   camera looks down at, and a metre more), so the ground under the light, nearer the camera
//   below it on the screen, does not cut the lower half of its glow. Walls and hills in front of
//   it still hide it: its upper half at its own depth, its lower half unless they stand within the
//   pull in front of it, which the cap keeps to metres even for a far light held at its least
//   size (`twin::pull`). One w for every corner, so the falloff is not bent by perspective.
// - Falloff (`twin::falloff`): a sharp core, a halo and a wide faint skirt, three Gaussians in
//   pixels (each a share of the radius, `SIGMA_SHARE`, but at least `SIGMA_MIN` px: a far light is
//   still a point, with a halo round it), taken down to 0 at the quad's edge. Their shape is the
//   instance's, worked out once in the vertex stage.
//   The core whitens a little towards its middle (`WHITEN`), as a bright lamp burns white, but
//   a coloured light keeps its colour.
// - Light: the instance's colour × intensity × the style's gain (by night, `Params::gain`) × how
//   much gets through the air (`twin::clear`) × its flash (`twin::flash`).
// - Beam (`twin::seen`): a light may show another colour (`alt`) from some ways. Its `beam` is a
//   direction along the ground (east, north), a number and a mode: 0 the same all round; 1 split,
//   `colour` towards the direction and `alt` away from it, changing over where the cosine of the
//   angle between the direction and the way to the camera crosses the number (a runway's edge
//   lights white one way and yellow the other, a threshold green to the approach and red to the
//   runway); 2 a PAPI box, seen from in front only, `colour` (white) where the camera is higher
//   over it than the number (the tangent of its angle) and `alt` (red) below.
// - Detail (`twin::detail`): a light of a row (`alt.a`: its lights' spacing in whole metres, 0
//   none) fades out where the row's lights stand under `DETAIL_PX.x` CSS pixels apart on the
//   screen and shows whole from `DETAIL_PX.y`, so far centrelines and taxiways do not run together
//   into solid lines.
// - Carpet (`twin::carpet`): a light of a carpet of lights over the ground (all round, `beam.z`
//   the metres between it and the next) dims by the share of a square `CARPET_PX` a side each has
//   to itself on the screen (the ground foreshortened by the angle it is seen at, its sine at
//   least `CARPET_GRAZING`), so a far town's lamps add up to a carpet as bright as a lamp, not a
//   white glare of glows piled on glows.

// `pipelines::glow::Params`
struct Params {
    // the local clock, seconds, wrapped (`glow::SECONDS_WRAP`)
    seconds: f32,
    // how bright the lights are now (`GlowStyle::gain` for the frame's night)
    gain: f32,
    // the air's haze: from where it starts (metres), its density (per metre) and aerial perspective
    // (per metre), as `lib/rlight.wgsl`'s `rl_clear`
    haze_start: f32,
    haze_density: f32,
    haze_aerial: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

@group(2) @binding(0) var<uniform> params: Params;

struct Light {
    // local Mercator u, v (frame units) and metres up
    @location(0) position: vec3<f32>,
    // the glow's radius, metres
    @location(1) size: f32,
    // how bright, 1 a plain lamp
    @location(2) intensity: f32,
    // its colour as the screen shows it (sRGB bytes)
    @location(3) colour: vec4<f32>,
    // its flash: period (s, 0 steady), phase (0 to 1), the share of the period it is on, and 1 for a
    // smooth rise and fall (a rotating beacon) or 0 for a sharp one (a strobe)
    @location(4) flash: vec4<f32>,
    // the glow's radius on the screen at least and at most, CSS pixels
    @location(5) pixels: vec2<f32>,
    // the colour seen from other ways (sRGB bytes; `beam`), and in `a` its row's spacing in metres
    // over 255 (`Detail`)
    @location(6) alt: vec4<f32>,
    // a direction along the ground (east, north), a number and a mode (0 all round, 1 split, 2 a
    // PAPI box)
    @location(7) beam: vec4<f32>,
}

struct Vary {
    @builtin(position) position: vec4<f32>,
    // where the pixel is in the quad, CSS pixels from its middle
    @location(0) at: vec2<f32>,
    // the colour times everything but the falloff
    @location(1) @interpolate(flat) light: vec3<f32>,
    // the quad's radius, CSS pixels
    @location(2) @interpolate(flat) radius: f32,
    // the falloff's shape: −½/σ² of the core, the halo and the skirt, and their weighted sum at the
    // quad's edge (what is taken off so it is 0 there)
    @location(3) @interpolate(flat) shape: vec4<f32>,
}

// `look::AERIAL_RAMP`
const AERIAL_RAMP: f32 = 0.4;
// how much white the core adds (`glow::WHITEN`)
const WHITEN: f32 = 0.15;
// `glow::twin`'s: the falloff's sigmas (a share of the radius, at least so many pixels) and
// weights, the least a light held at its least size keeps, and how many of its sizes the lower
// corners are pulled towards the camera at most
const SIGMA_SHARE: vec3<f32> = vec3<f32>(0.08, 0.18, 0.38);
const SIGMA_MIN: vec3<f32> = vec3<f32>(0.7, 1.2, 2.5);
const WEIGHTS: vec3<f32> = vec3<f32>(1.0, 0.35, 0.1);
const FAR_FADE_FLOOR: f32 = 0.6;
const PULL_SIZES: f32 = 2.0;
// `glow::BEAM_SPLIT_BLEND`: over how much of the cosine a split light changes colour, either side
// of its number; `glow::PAPI_BLEND`: over how much of the tangent a PAPI box goes from red to
// white; `glow::PAPI_SIDE`: the cosine from in front at which a PAPI box is out and fully in
const BEAM_SPLIT_BLEND: f32 = 0.12;
const PAPI_BLEND: f32 = 0.0012;
const PAPI_SIDE: vec2<f32> = vec2<f32>(-0.2, 0.15);
// `glow::DETAIL_PX`: a row's lights this many CSS pixels apart fade out below the first, show whole
// from the second
const DETAIL_PX: vec2<f32> = vec2<f32>(1.5, 4.0);
// `glow::CARPET_PX` and `glow::CARPET_GRAZING`
const CARPET_PX: f32 = 5.0;
const CARPET_GRAZING: f32 = 0.08;

// How much of the light gets through `d` metres of air: `rl_clear`'s, its square root (a bright
// point of light outlasts the haze that greys a wall).
fn clear(d: f32) -> f32 {
    let x = d * params.haze_aerial;
    let t = exp(-max(d - params.haze_start, 0.0) * params.haze_density - x * (AERIAL_RAMP + x));
    return sqrt(t);
}

// How bright the flash is at the clock's `seconds` (`twin::flash`).
fn flash(f: vec4<f32>) -> f32 {
    if (f.x <= 0.0) {
        return 1.0;
    }
    let u = fract(params.seconds / f.x + f.y);
    if (f.w > 0.5) {
        // a beam sweeping past: a raised cosine over the share it is on
        let k = clamp(u / max(f.z, 1e-3), 0.0, 1.0);
        return select(0.0, 0.5 - 0.5 * cos(6.2831853 * k), u < f.z);
    }
    return select(0.0, 1.0, u < f.z);
}

// The light held at its least size glows less (`twin::far_fade`).
fn far_fade(natural: f32, least: f32) -> f32 {
    return clamp(FAR_FADE_FLOOR + (1.0 - FAR_FADE_FLOOR) * natural / max(least, 1e-3), FAR_FADE_FLOOR, 1.0);
}

// The light's colour seen from `to_camera` (a unit vector), with its beam along the ground `dir`
// (a unit vector) and `up` (`twin::seen`): its colour and how much of it shows.
fn seen(light: Light, to_camera: vec3<f32>, dir: vec3<f32>, up: vec3<f32>) -> vec4<f32> {
    let mode = light.beam.w;
    if (mode < 0.5) {
        return vec4<f32>(light.colour.rgb, 1.0);
    }
    let c = dot(to_camera, dir);
    if (mode < 1.5) {
        let t = smoothstep(light.beam.z - BEAM_SPLIT_BLEND, light.beam.z + BEAM_SPLIT_BLEND, c);
        return vec4<f32>(mix(light.alt.rgb, light.colour.rgb, t), 1.0);
    }
    let rise = dot(to_camera, up);
    let level = max(length(to_camera - up * rise), 1e-4);
    let white = smoothstep(light.beam.z - PAPI_BLEND, light.beam.z + PAPI_BLEND, rise / level);
    let front = smoothstep(PAPI_SIDE.x, PAPI_SIDE.y, c / level);
    return vec4<f32>(mix(light.alt.rgb, light.colour.rgb, white), front);
}

// −½/σ² of the core, the halo and the skirt of a quad `radius` pixels round, and their weighted
// sum at its edge (`twin::falloff`).
fn shape(radius: f32) -> vec4<f32> {
    let sigma = max(SIGMA_SHARE * radius, SIGMA_MIN);
    let s2 = -0.5 / (sigma * sigma);
    return vec4<f32>(s2, dot(exp(radius * radius * s2), WEIGHTS));
}

@vertex
fn vs(@builtin(vertex_index) index: u32, light: Light) -> Vary {
    var out: Vary;
    let corner = vec2<f32>(f32(index & 1u) * 2.0 - 1.0, f32(index >> 1u) * 2.0 - 1.0);
    let p = project_local(light.position);
    let units_per_metre = globals.centre.z;
    let to_camera = globals.camera_render - p.rel;
    let d = length(to_camera) / units_per_metre;
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let w = max(p.clip.w, 1e-6);
    let pixels_a_metre = globals.pixels_per_unit * units_per_metre * focal_w / w;
    let natural = light.size * pixels_a_metre;
    let radius = clamp(natural, light.pixels.x, light.pixels.y);
    // the colour this way (east, north and up here in the render frame), for a light with a beam
    var shown = vec4<f32>(light.colour.rgb, 1.0);
    if (light.beam.w > 0.5) {
        let basis = local_basis(light.position.xy);
        let beam = normalize(basis[0] * light.beam.x + basis[1] * light.beam.y + vec3<f32>(1e-6, 0.0, 0.0));
        shown = seen(light, normalize(to_camera), beam, basis[2]);
    }
    // a light of a row fades where the row's lights run together (`twin::detail`)
    let spacing = light.alt.a * 255.0;
    let detail = select(1.0, smoothstep(DETAIL_PX.x, DETAIL_PX.y, spacing * pixels_a_metre), spacing > 0.5);
    var up = vec3<f32>(0.0, 0.0, 1.0);
    if (globals.mode == MODE_GLOBE) {
        up = normalize(p.rel + globals.centre_offset + vec3<f32>(0.0, -GLOBE_RADIUS, 0.0));
    }
    let sine = abs(dot(normalize(to_camera), up));
    // a light of a carpet dims where the carpet crowds (`twin::carpet`)
    var carpet = 1.0;
    if (light.beam.w < 0.5 && light.beam.z > 0.0) {
        let s = light.beam.z * pixels_a_metre / CARPET_PX;
        carpet = min(s * s * max(sine, CARPET_GRAZING), 1.0);
    }
    let strength = light.intensity * params.gain * clear(d) * flash(light.flash) * far_fade(natural, light.pixels.x) * shown.w * detail * carpet;
    // nothing to draw (no light, or black this way): a quad of no size off the screen
    if (strength <= 0.0 || p.clip.w <= 0.0 || dot(shown.rgb, vec3<f32>(1.0)) <= 0.0) {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    // the lower corners' depth: the light's pulled towards the camera by as far as the ground
    // under its glow's lower edge is nearer (its radius in metres, at most `PULL_SIZES` of its
    // size, over the sine of the angle the camera looks down onto the ground at, at most 4 times
    // it) and a metre, at most half way to the camera (`twin::pull`)
    let grazing = max(sine, 0.25);

    let reach = min(radius / pixels_a_metre, PULL_SIZES * light.size);
    let pull = min((reach / grazing + 1.0) * units_per_metre, 0.5 * length(to_camera));
    let pulled = globals.centre_cam * vec4<f32>(p.rel + normalize(to_camera) * pull, 1.0);
    let ndc = p.clip.xy / w + corner * radius * 2.0 / globals.viewport.xy * vec2<f32>(1.0, -1.0);
    // (corner.y > 0: a lower corner, down the screen)
    let z = select(p.clip.z / w, pulled.z / pulled.w, corner.y > 0.0);
    out.position = vec4<f32>(ndc * w, z * w, w);
    out.at = corner * radius;
    out.light = shown.rgb * strength;
    out.radius = radius;
    out.shape = shape(radius);
    return out;
}

// The three Gaussians of `shape` at `r` pixels from the middle, 0 at the quad's edge
// (`twin::falloff`): the core, and the core plus halo plus skirt.
fn falloff(r: f32, shape: vec4<f32>) -> vec2<f32> {
    let g = exp(r * r * shape.xyz);
    return vec2<f32>(g.x, max(dot(g, WEIGHTS) - shape.w, 0.0));
}

@fragment
fn fs(in: Vary) -> @location(0) vec4<f32> {
    let r = length(in.at);
    if (r >= in.radius) {
        discard;
    }
    let f = falloff(r, in.shape);
    // the core whitens a little
    let rgb = in.light * f.y + vec3<f32>(WHITEN * f.x * max(in.light.r, max(in.light.g, in.light.b)));
    return vec4<f32>(rgb, 0.0);
}
