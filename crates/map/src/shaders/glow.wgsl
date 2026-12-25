//!include lib/project.wgsl
//!include lib/traffic.wgsl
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
    // how much the lights are mirrored on the water (`GlowStyle::lit`: 0 by day, none drawn)
    reflect: f32,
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

// The quad's corner of the strip's vertex `index` (0 to 3).
fn quad_corner(index: u32) -> vec2<f32> {
    return vec2<f32>(f32(index & 1u) * 2.0 - 1.0, f32(index >> 1u) * 2.0 - 1.0);
}

@vertex
fn vs(@builtin(vertex_index) index: u32, light: Light) -> Vary {
    return light_quad(quad_corner(index), light);
}

// What a light at `p` shows this frame: its colour times everything but the falloff (black for
// none), its glow's radius in CSS pixels, CSS pixels a metre at its depth and the sine of the angle
// the camera looks down onto the ground at there; shared by its glow and its reflection.
struct Seen {
    light: vec3<f32>,
    radius: f32,
    pixels_a_metre: f32,
    sine: f32,
}

fn light_seen(light: Light, p: MapPosition) -> Seen {
    var out: Seen;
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
    out.light = select(vec3<f32>(0.0), shown.rgb * strength, strength > 0.0 && p.clip.w > 0.0);
    out.radius = radius;
    out.pixels_a_metre = pixels_a_metre;
    out.sine = sine;
    return out;
}

// The corner `corner` of `light`'s quad.
fn light_quad(corner: vec2<f32>, light: Light) -> Vary {
    var out: Vary;
    let p = project_local(light.position);
    let seen = light_seen(light, p);
    // nothing to draw (no light, or black this way): a quad of no size off the screen
    if (dot(seen.light, vec3<f32>(1.0)) <= 0.0) {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let units_per_metre = globals.centre.z;
    let to_camera = globals.camera_render - p.rel;
    let w = max(p.clip.w, 1e-6);
    let radius = seen.radius;
    let pixels_a_metre = seen.pixels_a_metre;
    let sine = seen.sine;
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
    out.light = seen.light;
    out.radius = radius;
    out.shape = shape(radius);
    return out;
}

// ---------------------------------------------------------------- reflections on the water
// `vs_reflect`/`fs_reflect` (`vs_vehicle_reflect` for the vehicles' lamps): at night each light is
// also seen mirrored in the water below and before it, as a column of broken light (the glitter
// path of a wind-rippled surface), drawn where the ground marked water in the stencil
// (`state::WATER_STENCIL`, `layers::ground::city`) and tested against the depth, so bridges,
// ships, piers and walls in front of it hide it. On the flat map only; on the 3D terrain its
// surface marks the water (`layers::terrain::cover`), and only water near the sea's height shows
// them (shortcut: the mirror lies at 0 metres; give it the water's height for mountain lakes). `glow::twin::mirror` is the geometry in f64.
// - The mirror image of a light `h` metres up stands `h` below the water, as the ground is (0
//   metres); the line from the eye to it meets the water at the mirror point.
// - The water's ripples tilt its facets, so the light is seen in the water over a band of angles
//   either side of the mirror point's (`REFLECT_ANGLE` radians up and down, the column's length,
//   down to `1 − REFLECT_SPREAD` of it by a hash of the light; no further out than under the light
//   itself): a quad lying on the water along the ground from
//   the light towards the camera, `REFLECT_WIDTH` of the glow's radius either side, which the
//   perspective turns into a column down the screen. Its corners are pulled a little towards the
//   camera (`REFLECT_PULL` of the distance and a metre), so the water under it does not hide it.
// - Its light: the light's own (as its glow's, `light_seen`) times the water's reflectance at the
//   angle it is seen at (Schlick's, at least `REFLECT_FLOOR`: rough water glints from above too)
//   times `REFLECT_GAIN` and the night's `reflect`; a Gaussian along the column (`REFLECT_SIGMA` of
//   its reach), its sides soft, and broken into ripples `REFLECT_BAND_RAD` radians tall (about
//   2.5 CSS pixels), each shifted sideways and lit its own way (a hash of the band and the
//   light's steady seed: still while the view is; `REFLECT_JITTER` half widths at most). A light
//   whose glow is under `REFLECT_FULL_PX` is mirrored the less (far ones would make a sheet), a
//   column at least `REFLECT_MIN_HALF_PX` either side. Under `REFLECT_MIN` a channel: none drawn.

// `glow::REFLECT_*`
const REFLECT_ANGLE: f32 = 0.045;
const REFLECT_SIGMA: f32 = 0.45;
const REFLECT_WIDTH: f32 = 0.6;
const REFLECT_PULL: f32 = 0.002;
const REFLECT_FLOOR: f32 = 0.1;
const REFLECT_GAIN: f32 = 1.2;
const REFLECT_BAND_RAD: f32 = 0.0022;
const REFLECT_FULL_PX: f32 = 3.0;
const REFLECT_MIN_HALF_PX: f32 = 0.75;
const REFLECT_MIN: f32 = 0.01;
const REFLECT_SPREAD: f32 = 0.4;
const REFLECT_JITTER: f32 = 1.0;

struct Mirror {
    @builtin(position) position: vec4<f32>,
    // along the ground from the mirror point towards the camera (render units), and across the
    // column in half widths
    @location(0) at: vec2<f32>,
    // the colour times everything but the column's shape
    @location(1) @interpolate(flat) light: vec3<f32>,
    // the eye's height over the water and the mirror point's distance along the ground from below
    // the eye (render units), the angle the eye looks down at the mirror point (radians), and CSS
    // pixels a radian there
    @location(2) @interpolate(flat) geometry: vec4<f32>,
    // the light's hash
    @location(3) @interpolate(flat) seed: u32,
    // the column's reach this light (radians)
    @location(4) @interpolate(flat) reach: f32,
}

fn hash_u32(x: u32) -> u32 {
    var h = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

// A light's hash by where it stands: steady for a light that stays put (a lamp, an airfield light).
fn place_seed(light: Light) -> u32 {
    return hash_u32(bitcast<u32>(light.position.x) ^ hash_u32(bitcast<u32>(light.position.y)));
}

// The corner `corner` (x across, y +1 towards the camera) of `light`'s reflection; `seed` the
// light's hash, the same frame after frame (its column's length and ripples).
fn reflect_quad(corner: vec2<f32>, light: Light, seed: u32) -> Mirror {
    var out: Mirror;
    out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    if (globals.mode != MODE_FLAT || params.reflect <= 0.0 || light.position.z <= 0.0) {
        return out;
    }
    // (the geometry first, and the light's own reckoning only for a column on the screen: on the
    // flat map the light's mirror image is as far under its foot as the light is over it)
    let p = project_local(light.position);
    let foot = project_local(vec3<f32>(light.position.xy, 0.0)).rel;
    let eye = globals.camera_render;
    let height = eye.z - foot.z;
    let below = p.rel.z - foot.z;
    let level = foot.xy - eye.xy;
    let far = length(level);
    if (height <= 0.0 || far <= 1e-6 || below <= 0.0) {
        return out;
    }
    let away = level / far;
    let mirror = far * height / (height + below);
    let dip = atan2(height, mirror);
    let m = vec3<f32>(eye.xy + away * mirror, foot.z);
    let m_clip = globals.centre_cam * vec4<f32>(m, 1.0);
    if (m_clip.w <= 0.0) {
        return out;
    }
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let pixels_a_unit = globals.pixels_per_unit * focal_w / m_clip.w;
    let pixels_a_radian = length(m - eye) * pixels_a_unit;
    // a mirror point further off the screen than the longest column and the widest glow: none
    let margin = 2.0 * (REFLECT_ANGLE * pixels_a_radian + light.pixels.y) / globals.viewport.xy;
    if (any(abs(m_clip.xy / m_clip.w) > vec2<f32>(1.0) + margin)) {
        return out;
    }
    let seen = light_seen(light, p);
    // the water's reflectance at the angle the mirror point is seen at; a light too small on the
    // screen to make out mirrored less (a far one's column of a pixel or two, else a sheet)
    let fresnel = REFLECT_FLOOR + (1.0 - REFLECT_FLOOR) * pow(1.0 - sin(dip), 5.0);
    let small = min(seen.radius / REFLECT_FULL_PX, 1.0);
    let light_rgb = seen.light * (params.reflect * REFLECT_GAIN * fresnel * small);
    if (max(light_rgb.r, max(light_rgb.g, light_rgb.b)) < REFLECT_MIN) {
        return out;
    }
    // the column's ends along the ground: the angles either side, no further out than the foot
    // (its reach a little longer or shorter by the light, so a row's columns are not a comb)
    let reach = REFLECT_ANGLE * (1.0 - REFLECT_SPREAD * f32(seed & 255u) / 255.0);
    let near = height / tan(min(dip + reach, 1.55));
    let out_far = min(height / tan(max(dip - reach, 0.002)), far);
    let along = select(out_far, near, corner.y > 0.0);
    let half = max(REFLECT_WIDTH * seen.radius, REFLECT_MIN_HALF_PX) / pixels_a_unit;
    var c = vec3<f32>(eye.xy + away * along + vec2<f32>(-away.y, away.x) * (corner.x * half), foot.z);
    let to_eye = eye - c;
    let distance = length(to_eye);
    c += to_eye / max(distance, 1e-6) * min(distance * REFLECT_PULL + globals.centre.z, 0.5 * distance);
    out.position = globals.centre_cam * vec4<f32>(c, 1.0);
    out.at = vec2<f32>(mirror - along, corner.x);
    out.light = light_rgb;
    out.geometry = vec4<f32>(height, mirror, dip, pixels_a_radian);
    out.seed = seed;
    out.reach = reach;
    return out;
}

@vertex
fn vs_reflect(@builtin(vertex_index) index: u32, light: Light) -> Mirror {
    return reflect_quad(quad_corner(index), light, place_seed(light));
}

@fragment
fn fs_reflect(in: Mirror) -> @location(0) vec4<f32> {
    let height = in.geometry.x;
    let off = atan2(height, max(in.geometry.y - in.at.x, 1e-6)) - in.geometry.z;
    // the ripple band this pixel is in, down the column from the mirror point (bands of a fixed
    // angle: the ripples stay as they are while the camera zooms or tilts)
    let band = i32(floor(off / REFLECT_BAND_RAD));
    let h = hash_u32(bitcast<u32>(band) ^ in.seed);
    let shift = f32(h & 1023u) / 1023.0 - 0.5;
    let lit = f32((h >> 10u) & 1023u) / 1023.0;
    let x = in.at.y - REFLECT_JITTER * shift;
    let side = clamp(1.0 - x * x, 0.0, 1.0);
    let s = off / (REFLECT_SIGMA * in.reach);
    let k = exp(-0.5 * s * s) * side * side * (0.25 + 0.75 * lit * lit);
    return vec4<f32>(in.light * k, 0.0);
}

// ---------------------------------------------------------------- vehicles' lamps
// `vs_vehicle`: a vehicle of the road traffic (`lib/traffic.wgsl`'s `CarIn`, `layers::traffic`)
// as its four lamps, two head lamps and two tail lamps, each a light of its own made here at the
// vehicle's place this frame: six vertices a lamp (a triangle list), lamp `index / 6`. A head lamp
// shows white ahead of the vehicle and fades out seen from behind it, a tail lamp red behind it
// (`twin::seen`'s split, black the other way); seen from above, both. They shrink away with the
// vehicle at its lane's ends. Far off, so that a busy road reads as fine dotted lines of white and
// red rather than a wall of glows (`layers::traffic::lamp_twin`):
// - a pair of lamps closer than `LAMP_MERGE_PX` on the screen runs into one sprite of one lamp's
//   light (the second fades out as it slides onto the first);
// - a lane's lamps dim as they crowd along it on the screen (its mean spacing at the hour,
//   `car_spacing_m` over the hour's share, under `LAMP_CROWD_PX` apart), to `LAMP_CROWD_FLOOR`, so
//   a dense far stream adds up to a line of light about as bright as one lamp;
// - a head lamp, seen from off its beam, is warmer and dimmer once its glow is under
//   `HEAD_FAR_PX` (`HEAD_FAR_COLOUR`, `HEAD_FAR_DIM`).

// `layers::traffic`'s lamps: colour, glow's radius (metres), intensity, least and most pixels,
// and the cosine (between the lamp's way and the way to the camera) under which it is out
const HEAD_COLOUR: vec3<f32> = vec3<f32>(1.0, 0.9, 0.72);
const HEAD_SIZE_M: f32 = 0.7;
const HEAD_INTENSITY: f32 = 2.0;
const HEAD_PX: vec2<f32> = vec2<f32>(1.8, 8.0);
const TAIL_COLOUR: vec3<f32> = vec3<f32>(1.0, 0.07, 0.02);
const TAIL_SIZE_M: f32 = 0.5;
const TAIL_INTENSITY: f32 = 1.8;
const TAIL_PX: vec2<f32> = vec2<f32>(1.6, 6.0);
const LAMP_BEAM_COS: f32 = -0.3;
// `layers::traffic`'s `LAMP_MERGE_PX`, `LAMP_CROWD_PX`, `LAMP_CROWD_FLOOR`, `HEAD_FAR_PX`,
// `HEAD_FAR_COLOUR`, `HEAD_FAR_DIM`
const LAMP_MERGE_PX: vec2<f32> = vec2<f32>(1.5, 3.0);
const LAMP_CROWD_PX: f32 = 10.0;
const LAMP_CROWD_FLOOR: f32 = 0.08;
const HEAD_FAR_PX: vec2<f32> = vec2<f32>(0.3, 2.0);
const HEAD_FAR_COLOUR: vec3<f32> = vec3<f32>(1.0, 0.78, 0.52);
const HEAD_FAR_DIM: f32 = 0.7;
// `scene::traffic::lamps`: each kind's head and tail lamps on its unit box (x forward, y left,
// z up; mirrored across)
const HEAD_SEDAN: vec3<f32> = vec3<f32>(0.5, 0.3351648351648352, 0.4206896551724138);
const TAIL_SEDAN: vec3<f32> = vec3<f32>(-0.5, 0.3516483516483516, 0.4482758620689655);
const HEAD_SUV: vec3<f32> = vec3<f32>(0.5, 0.34374999999999994, 0.4463276836158192);
const TAIL_SUV: vec3<f32> = vec3<f32>(-0.5, 0.359375, 0.46892655367231634);
const HEAD_VAN: vec3<f32> = vec3<f32>(0.5, 0.36, 0.3655913978494623);
const TAIL_VAN: vec3<f32> = vec3<f32>(-0.5, 0.425, 0.3870967741935484);
const HEAD_TRUCK: vec3<f32> = vec3<f32>(0.5, 0.376, 0.3416666666666667);
const TAIL_TRUCK: vec3<f32> = vec3<f32>(-0.5, 0.41200000000000003, 0.3333333333333333);
const HEAD_BUS: vec3<f32> = vec3<f32>(0.5, 0.39019607843137255, 0.20967741935483872);
const TAIL_BUS: vec3<f32> = vec3<f32>(-0.5, 0.4254901960784314, 0.27419354838709675);

fn vehicle_lamp(kind: u32, tail: bool) -> vec3<f32> {
    switch kind {
        case 1u: {
            return select(HEAD_SUV, TAIL_SUV, tail);
        }
        case 2u: {
            return select(HEAD_VAN, TAIL_VAN, tail);
        }
        case 3u: {
            return select(HEAD_TRUCK, TAIL_TRUCK, tail);
        }
        case 4u: {
            return select(HEAD_BUS, TAIL_BUS, tail);
        }
        default: {
            return select(HEAD_SEDAN, TAIL_SEDAN, tail);
        }
    }
}

// CSS pixels between two clip positions on the screen.
fn screen_apart(a: vec4<f32>, b: vec4<f32>) -> f32 {
    let d = a.xy / max(a.w, 1e-6) - b.xy / max(b.w, 1e-6);
    return length(d * 0.5 * globals.viewport.xy);
}

@vertex
fn vs_vehicle(@builtin(vertex_index) index: u32, car: CarIn) -> Vary {
    return light_quad(vehicle_corner(index), vehicle_light(index, car));
}

// `vs_vehicle`'s lamps mirrored on the water (`vs_reflect`), each lamp's hash its car's and its
// own (a moving lamp's place would give it new ripples every frame).
@vertex
fn vs_vehicle_reflect(@builtin(vertex_index) index: u32, car: CarIn) -> Mirror {
    let seed = hash_u32(car.lane.x ^ hash_u32(bitcast<u32>(car.motion.x) ^ hash_u32(index / 6u)));
    return reflect_quad(vehicle_corner(index), vehicle_light(index, car), seed);
}

// The quad's corner of a lamp's vertex `index`: six vertices a lamp (a triangle list).
fn vehicle_corner(index: u32) -> vec2<f32> {
    var quad = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    return quad_corner(quad[index % 6u]);
}

// The lamp `index / 6` of a vehicle as a light.
fn vehicle_light(index: u32, car: CarIn) -> Light {
    let lamp = index / 6u;
    let tail = lamp >= 2u;
    let second = (lamp & 1u) == 1u;
    let place = car_place(car);
    let size = car_size_m(car);
    let spot = vehicle_lamp(car_kind(car), tail);
    let left = vec2<f32>(-place.way.y, place.way.x);
    // (east, north metres to the place's local units: v runs south)
    let k = local_per_metre();
    let mid = project_local(place.at);
    // a metre across the vehicle and along its lane, on the screen
    let across = screen_apart(mid.clip, project_local(place.at + vec3<f32>(vec2<f32>(left.x, -left.y) * k, 0.0)).clip);
    let along = screen_apart(mid.clip, project_local(place.at + vec3<f32>(vec2<f32>(place.way.x, -place.way.y) * k, 0.0)).clip);
    // the pair runs into one as it closes up on the screen
    let pair = smoothstep(LAMP_MERGE_PX.x, LAMP_MERGE_PX.y, 2.0 * spot.y * size.y * across);
    let side = select(-1.0, 1.0, second);
    let m = vec3<f32>(spot.x, side * spot.y * pair, spot.z) * size * place.shown;
    let en = place.way * m.x + left * m.y;
    // the lane's lamps dim as they crowd along it
    let spacing = car_spacing_m(car) / max(traffic.share, 0.05);
    let crowd = clamp(spacing * along / LAMP_CROWD_PX, LAMP_CROWD_FLOOR, 1.0);
    let size_m = select(HEAD_SIZE_M, TAIL_SIZE_M, tail);
    let w = max(mid.clip.w, 1e-6);
    let focal_w = (globals.centre_cam * vec4<f32>(0.0, 0.0, 0.0, 1.0)).w;
    let natural = size_m * globals.pixels_per_unit * globals.centre.z * focal_w / w;
    // a head lamp far off: warmer, dimmer
    let far = select(1.0 - smoothstep(HEAD_FAR_PX.x, HEAD_FAR_PX.y, natural), 0.0, tail);
    var light: Light;
    light.position = vec3<f32>(place.at.xy + vec2<f32>(en.x, -en.y) * k, place.at.z + m.z);
    light.size = size_m;
    light.intensity = select(HEAD_INTENSITY, TAIL_INTENSITY, tail) * place.shown * crowd * car_far(mid.rel) * select(1.0, pair, second) * (1.0 - (1.0 - HEAD_FAR_DIM) * far);
    light.colour = vec4<f32>(select(mix(HEAD_COLOUR, HEAD_FAR_COLOUR, far), TAIL_COLOUR, tail), 1.0);
    light.flash = vec4<f32>(0.0);
    light.pixels = select(HEAD_PX, TAIL_PX, tail);
    light.alt = vec4<f32>(0.0);
    let toward = select(place.way, -place.way, tail);
    light.beam = vec4<f32>(toward, LAMP_BEAM_COS, 1.0);
    return light;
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
