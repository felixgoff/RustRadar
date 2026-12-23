//! The `glow` pipeline: lights seen as glows on the realistic map, at night above all (lamps,
//! airfield lights, vehicle and aircraft lights). Its shader is `shaders/glow.wgsl`, which says how
//! a light is placed, sized, depth-tested and shaded; [`twin`] is the same in f64.
//!
//! - [`Instance`]: one light, a point of a local Mercator frame ([`Anchor`]) with its height in
//!   metres (the terrain's height already in it: a layer stands its lights itself, as
//!   [`crate::layers::Drape::Offset`] layers do), its glow's radius in metres, intensity, colour,
//!   flash and the least and most it may be on the screen; its colour may depend on the way it is
//!   seen from ([`Instance::split`]: a runway's edge light white one way and yellow the other, a
//!   threshold green to the approach and red to the runway; [`Instance::papi`]: a PAPI box white
//!   from above its angle and red from below, unseen from behind).
//! - [`GlowStyle`]: how bright a set of lights is by day and at night; [`Params`] is a frame's
//!   values of it on the GPU (group 2), with the clock the flashes run on and the air's haze.
//! - [`Sprites`]: a layer's lights on the GPU (an instance buffer and its [`Params`]); [`Glow`]: the
//!   pipeline, one per layer that draws lights.
//! - Vehicles: the road traffic's head and tail lamps go through the same shader's `vs_vehicle`
//!   (`layers::traffic`), which makes each lamp's [`Instance`] in the vertex stage from a vehicle's
//!   instance and the frame's clock (`shaders/lib/traffic.wgsl`) and hands it to the same quad and
//!   falloff, with a set's [`Params`].
//!
//! Every light is a quad of four vertices made from the vertex index (WebGPU's point lists are one
//! pixel), its light added onto the map (`One, One`: an LDR glow, as the map's own colours are
//! gamma-space bytes) and tested against the depth without writing it. A layer whose lights flash
//! asks for a frame when they next change while they are lit ([`Sprites::next_frame_ms`],
//! [`crate::layers::Layer::next_frame_ms`]): a sharp flash at its edges only, a sweep at
//! [`SWEEP_FRAME_MS`]; the frame loop sleeps in between. A set of lights of [`GlowStyle::ALWAYS`]
//! flashes by day too (faintly), and so asks for frames all day: a layer that would rather not
//! wake the loop by day for a faint flash gates its flashing sets on the night itself.

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::num::clamp01;
use rustradar_scene::camera::lng_lat_to_world;

use super::{Desc, build_blended};
use crate::frame::{Frame, FrameSlot, ViewFrame};
use crate::layers::{DrawCx, Init};
use crate::look::Look;
use crate::shaders;
use crate::state::{DrawState, WATER_STENCIL};

/// `shaders/glow.wgsl`.
pub const SHADER: &str = include_str!("../shaders/glow.wgsl");

/// The bind group of the [`Params`].
pub const PARAMS_GROUP: u32 = 2;

/// A light's quad: a triangle strip of four corners made from the vertex index.
pub const QUAD_VERTICES: u32 = 4;

/// The flashes' clock wraps every this many seconds (an hour: f32 keeps a tenth of a millisecond).
/// A flash's period divides it ([`flash_period`]), so no flash jumps when it wraps.
pub const SECONDS_WRAP: f64 = 3600.0;

/// How often a sweeping light (a rotating beacon) asks for a frame while it is lit, ms (25 a
/// second: its rise and fall is smooth enough).
pub const SWEEP_FRAME_MS: f64 = 40.0;

/// The least and most a light's glow is round on the screen unless it says otherwise, CSS pixels
/// (at least 5, so a far light keeps a halo round its core: [`SIGMA_MIN`]).
pub const DEFAULT_PIXELS: [f32; 2] = [5.0, 24.0];

/// How much white a light's core adds, against its brightest channel (`glow.wgsl`'s `WHITEN`).
pub const WHITEN: f64 = 0.15;

/// The falloff's core, halo and skirt: each Gaussian's sigma as a share of the quad's radius...
pub const SIGMA_SHARE: [f64; 3] = [0.08, 0.18, 0.38];
/// ...but at least so many pixels (a far light held at its least size is a bright point with a
/// halo, not a dim dot)...
pub const SIGMA_MIN: [f64; 3] = [0.7, 1.2, 2.5];
/// ...and its weight.
pub const WEIGHTS: [f64; 3] = [1.0, 0.35, 0.1];

/// The least of its light a light held at its least size keeps ([`twin::far_fade`]).
pub const FAR_FADE_FLOOR: f64 = 0.6;

/// A glow's lower corners are pulled towards the camera by at most this many of the light's own
/// sizes (over the grazing angle's sine: [`twin::pull`]).
pub const PULL_SIZES: f64 = 2.0;

/// A split light ([`Instance::split`]) changes colour over this much of the cosine either side of
/// its number (`glow.wgsl`'s `BEAM_SPLIT_BLEND`).
pub const BEAM_SPLIT_BLEND: f64 = 0.12;
/// A PAPI box ([`Instance::papi`]) goes from red to white over this much of the tangent of the
/// camera's angle over it either side of its own (about a twentieth of a degree each way).
pub const PAPI_BLEND: f64 = 0.0012;
/// ...and is out from behind, from where the cosine of the angle off its beam along the ground is
/// the first, fully in from the second (seen from straight above, about two thirds in).
pub const PAPI_SIDE: [f64; 2] = [-0.2, 0.15];
/// A light in a row ([`Instance::detail`]) fades out where its row's lights stand closer than the
/// first of these many CSS pixels apart on the screen, and shows whole from the second.
pub const DETAIL_PX: [f64; 2] = [1.5, 4.0];
/// A light of a carpet of lights ([`Instance::carpet`]) dims as the carpet crowds on the screen:
/// by the share of a square this many CSS pixels a side that each light has to itself there
/// ([`twin::carpet`]), so a far town's lights, piled glow on glow, add up to a lit carpet no
/// brighter than its lights, not a white glare.
pub const CARPET_PX: f64 = 5.0;
/// The least sine of the angle a carpet is seen at that crowds it ([`twin::carpet`]).
pub const CARPET_GRAZING: f64 = 0.08;

/// Reflections on the water (`glow.wgsl`'s `vs_reflect`, [`twin::mirror`]): a light is seen
/// mirrored over this many radians either side of its mirror point (the ripples' glitter path)...
pub const REFLECT_ANGLE: f64 = 0.045;
/// ...or down to `1 − REFLECT_SPREAD` of that by a hash of the light (a row's columns are not a
/// comb)...
pub const REFLECT_SPREAD: f64 = 0.4;
/// ...brightest at it, falling off as a Gaussian of this share of that reach...
pub const REFLECT_SIGMA: f64 = 0.45;
/// ...this share of its glow's radius wide either side...
pub const REFLECT_WIDTH: f64 = 0.6;
/// ...lying on the water, its corners pulled towards the camera by this share of the distance (and
/// a metre) so the water under it does not hide it...
pub const REFLECT_PULL: f64 = 0.002;
/// ...as bright as the water reflects at the angle it is seen at (Schlick's, at least this: rough
/// water glints from above too), times this...
pub const REFLECT_FLOOR: f64 = 0.1;
pub const REFLECT_GAIN: f64 = 1.2;
/// ...broken into ripples this many radians tall (bands fixed in angle from the mirror point, about
/// 2.5 CSS pixels: they stay put while the camera zooms or tilts), each shifted sideways by up to
/// this many half widths...
pub const REFLECT_BAND_RAD: f64 = 0.0022;
pub const REFLECT_JITTER: f64 = 1.0;
/// ...mirrored the less for a glow under this many CSS pixels across (far lights' columns of a
/// pixel or two would make a sheet of the far water), a column at least this many CSS pixels
/// either side...
pub const REFLECT_FULL_PX: f64 = 3.0;
pub const REFLECT_MIN_HALF_PX: f64 = 0.75;
/// ...and not drawn under this much light in a channel.
pub const REFLECT_MIN: f64 = 0.01;

/// The reflections' draw state: seen through the depth (bridges, ships and walls in front hide
/// them) where the ground marked water in the stencil ([`WATER_STENCIL`], read alone), writing
/// neither.
pub const REFLECT_STATE: DrawState = DrawState {
    stencil: Some(wgpu::StencilFaceState {
        compare: wgpu::CompareFunction::Equal,
        fail_op: wgpu::StencilOperation::Keep,
        depth_fail_op: wgpu::StencilOperation::Keep,
        pass_op: wgpu::StencilOperation::Keep,
    }),
    stencil_masks: [WATER_STENCIL, 0],
    ..DrawState::SURFACE_NO_CULL
};

/// How a light's colour depends on where it is seen from ([`Instance::beam`]).
pub const BEAM_ALL_ROUND: f32 = 0.0;
pub const BEAM_SPLIT: f32 = 1.0;
pub const BEAM_PAPI: f32 = 2.0;

/// Seen through the depth, but never writing it: lights do not hide what is drawn after them.
pub const STATE: DrawState = DrawState::SURFACE_NO_CULL;

/// The colour target: the light added onto the map, its alpha left as it is.
pub fn color_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
    let keep = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
    wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState { color: add, alpha: keep }), write_mask: wgpu::ColorWrites::ALL }
}

/// One light.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Instance {
    /// Local Mercator u (east), v (south) in its [`Anchor`]'s units, and metres up.
    pub position: [f32; 3],
    /// The glow's radius, metres.
    pub size: f32,
    /// How bright: 1 a plain lamp.
    pub intensity: f32,
    /// Its colour as the screen shows it (sRGB bytes; the last is not read).
    pub colour: [u8; 4],
    /// Its flash: period (seconds, 0 for a steady light; one that divides [`SECONDS_WRAP`], as
    /// [`flash_period`] makes it), phase (0 to 1 of the period), the share of the period it is on,
    /// and 1 for a smooth rise and fall (a rotating beacon) or 0 for a sharp one.
    pub flash: [f32; 4],
    /// The glow's radius on the screen at least and at most, CSS pixels.
    pub pixels: [f32; 2],
    /// The colour seen from other ways ([`Instance::beam`]; sRGB bytes), and last how far apart
    /// the lights of its row stand, whole metres ([`Instance::detail`]; 0 for a light that always
    /// shows).
    pub alt: [u8; 4],
    /// A direction along the ground (east, north: a unit vector), a number and how the colour
    /// depends on the way to the camera: [`BEAM_ALL_ROUND`], [`BEAM_SPLIT`] ([`Instance::split`])
    /// or [`BEAM_PAPI`] ([`Instance::papi`]); [`twin::seen`].
    pub beam: [f32; 4],
}

impl Instance {
    /// The instance buffer layout: position, size, intensity, colour, flash, pixels, the other
    /// colour and the beam at locations 0 to 7.
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Instance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32, 2 => Float32, 3 => Unorm8x4, 4 => Float32x4, 5 => Float32x2, 6 => Unorm8x4, 7 => Float32x4
        ],
    };

    /// A steady light at `position` (an [`Anchor`]'s [`Anchor::local`]) glowing `size` metres
    /// round, `intensity` bright, in `colour`, within [`DEFAULT_PIXELS`].
    pub fn new(position: [f32; 3], colour: [u8; 3], size: f64, intensity: f64) -> Self {
        Instance {
            position,
            size: size as f32,
            intensity: intensity as f32,
            colour: [colour[0], colour[1], colour[2], 255],
            flash: [0.0; 4],
            pixels: DEFAULT_PIXELS,
            alt: [0; 4],
            beam: [0.0; 4],
        }
    }

    /// Showing `alt` instead of its colour seen from away from `toward` (east, north): its colour
    /// where the cosine of the angle between `toward` and the way to the camera is over
    /// `boundary`, `alt` where it is under it (a runway's edge light white one way and yellow the
    /// other; seen from straight above, the cosine is 0).
    pub fn split(self, alt: [u8; 3], toward: [f64; 2], boundary: f64) -> Self {
        let [x, y] = unit(toward);
        Instance { alt: [alt[0], alt[1], alt[2], self.alt[3]], beam: [x, y, boundary as f32, BEAM_SPLIT], ..self }
    }

    /// A PAPI box aimed along `toward` (east, north: out along the approach): from in front, its
    /// colour (white) where the camera is higher over it than the angle whose tangent is `tan`,
    /// `alt` (red) where lower; from behind, nothing.
    pub fn papi(self, alt: [u8; 3], toward: [f64; 2], tan: f64) -> Self {
        let [x, y] = unit(toward);
        Instance { alt: [alt[0], alt[1], alt[2], self.alt[3]], beam: [x, y, tan as f32, BEAM_PAPI], ..self }
    }

    /// One of a row of lights `spacing_m` metres apart (rounded to whole metres, at most 255): it
    /// fades out where they would run together on the screen ([`twin::detail`]), so a far
    /// centreline does not read as a solid line; 0 (the default) for a light that always shows.
    pub fn detail(self, spacing_m: f64) -> Self {
        let mut alt = self.alt;
        alt[3] = spacing_m.round().clamp(0.0, 255.0) as u8;
        Instance { alt, ..self }
    }

    /// One of a carpet of lights over the ground, each with a square `spread_m` metres a side to
    /// itself: it dims where they crowd on the screen ([`twin::carpet`]). Only for a light that
    /// shows the same all round (its beam's number holds the spread).
    pub fn carpet(self, spread_m: f64) -> Self {
        debug_assert!(self.beam[3] == BEAM_ALL_ROUND);
        let mut beam = self.beam;
        beam[2] = spread_m.max(0.0) as f32;
        Instance { beam, ..self }
    }

    /// Flashing sharply every `period` seconds ([`flash_period`]), on for `duty` of it from
    /// `phase` of it.
    pub fn flashing(self, period: f64, phase: f64, duty: f64) -> Self {
        Instance { flash: [flash_period(period) as f32, phase as f32, duty as f32, 0.0], ..self }
    }

    /// Sweeping by every `period` seconds ([`flash_period`], a rotating beacon): rising and falling
    /// smoothly over `duty` of it from `phase` of it.
    pub fn sweeping(self, period: f64, phase: f64, duty: f64) -> Self {
        Instance { flash: [flash_period(period) as f32, phase as f32, duty as f32, 1.0], ..self }
    }

    /// At least `min` and at most `max` CSS pixels round on the screen.
    pub fn pixels(self, min: f64, max: f64) -> Self {
        Instance { pixels: [min as f32, max as f32], ..self }
    }

    /// Whether it flashes (the frame loop has to run while it is lit).
    pub fn flashes(&self) -> bool {
        self.flash[0] > 0.0
    }
}

/// `v` made a unit vector (as f32), `[1, 0]` for none.
fn unit([x, y]: [f64; 2]) -> [f32; 2] {
    let l = x.hypot(y);
    if l.is_nan() || l <= 1e-12 {
        return [1.0, 0.0];
    }
    [(x / l) as f32, (y / l) as f32]
}

/// The flash period nearest `period` seconds that divides [`SECONDS_WRAP`] (a whole number of
/// flashes an hour), so the flash runs on without a jump when the clock wraps: 1.7 s becomes
/// 1.6997 s; a period of an hour or more stays an hour.
pub fn flash_period(period: f64) -> f64 {
    if period <= 0.0 {
        return 0.0;
    }
    SECONDS_WRAP / (SECONDS_WRAP / period).round().max(1.0)
}

/// Where a set of lights is measured from: a local Mercator frame anchored at a point, in units of
/// [`Anchor::SCALE`] world units (about 1.2 km), so f32 keeps millimetres within tens of kilometres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    /// The world Mercator point (deck's 512 units, y north) local u, v are measured from.
    pub world: DVec2,
}

impl Anchor {
    /// World units per local unit (a power of two, as frames need).
    pub const SCALE: f64 = 1.0 / 64.0;

    /// The frame round `[lon, lat]`.
    pub fn at(lon_lat: [f64; 2]) -> Self {
        Anchor { world: DVec2::from_array(lng_lat_to_world(lon_lat)) }
    }

    /// The local position of `[lon, lat]` at `h` metres (u east, v south): the nearer way round
    /// the world, so a light just across the antimeridian from its anchor is a few metres east or
    /// west of it, not a world away.
    pub fn local(&self, lon_lat: [f64; 2], h: f64) -> [f32; 3] {
        let mut w = DVec2::from_array(lng_lat_to_world(lon_lat)) - self.world;
        w.x = (w.x + 256.0).rem_euclid(512.0) - 256.0;
        [(w.x / Self::SCALE) as f32, (-w.y / Self::SCALE) as f32, h as f32]
    }

    /// Its frame in `view`, to push for the frame's draws.
    pub fn frame(&self, view: &ViewFrame) -> Frame {
        view.local(self.world, Self::SCALE, 0.0)
    }
}

/// How bright a set of lights is by day and at night (1 as given). Lights come on as the sky
/// darkens: through the blue hour, fully at night ([`GlowStyle::lit`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlowStyle {
    pub day: f64,
    pub night: f64,
}

impl GlowStyle {
    /// Off by day, full at night: street lamps, lit signs.
    pub const NIGHT: GlowStyle = GlowStyle { day: 0.0, night: 1.0 };
    /// On day and night (airfield and aircraft lights, faint against the day).
    pub const ALWAYS: GlowStyle = GlowStyle { day: 0.35, night: 1.0 };

    /// How dark it is for the lights, 0 by day to 1 at night: the night, and more than half the
    /// blue hour.
    pub fn lit(look: &Look) -> f64 {
        clamp01(look.night + 0.6 * look.twilight)
    }

    /// How bright the lights are under `look`.
    pub fn gain(&self, look: &Look) -> f64 {
        let lit = Self::lit(look);
        self.day + (self.night - self.day) * lit
    }
}

/// `glow.wgsl`'s `Params`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Params {
    /// The local clock, seconds, wrapped at [`SECONDS_WRAP`].
    pub seconds: f32,
    /// How bright the lights are ([`GlowStyle::gain`]).
    pub gain: f32,
    /// The air's haze ([`Look::haze_start`], [`Look::haze_density`], [`Look::haze_aerial`]).
    pub haze_start: f32,
    pub haze_density: f32,
    pub haze_aerial: f32,
    /// How much the lights are mirrored on the water ([`GlowStyle::lit`]: 0 by day, when no
    /// reflection is drawn).
    pub reflect: f32,
    pub pad: [f32; 2],
}

impl Params {
    /// A frame's: under `look` at the local clock `now_ms`, lights of `style`.
    pub fn new(look: &Look, now_ms: f64, style: &GlowStyle) -> Self {
        Params {
            seconds: seconds(now_ms) as f32,
            gain: style.gain(look) as f32,
            haze_start: look.haze_start as f32,
            haze_density: look.haze_density as f32,
            haze_aerial: look.haze_aerial as f32,
            reflect: GlowStyle::lit(look) as f32,
            pad: [0.0; 2],
        }
    }
}

/// The flashes' clock at the local clock `now_ms`: seconds, wrapped at [`SECONDS_WRAP`].
pub fn seconds(now_ms: f64) -> f64 {
    (now_ms / 1000.0).rem_euclid(SECONDS_WRAP)
}

/// The glow pipeline for the map pass (shared: clones are the same pipeline).
#[derive(Clone)]
pub struct Glow {
    pipeline: wgpu::RenderPipeline,
    /// The lights' reflections on the water (`vs_reflect`, `fs_reflect`; [`REFLECT_STATE`]).
    reflect: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl Glow {
    pub fn new(init: &Init<'_>, label: &str) -> Self {
        let device = &init.gpu.device;
        let layout = super::fill::uniform_layout(device, "glow params", size_of::<Params>());
        let module = shaders::module(device, label, SHADER);
        let pipeline = build_blended(
            init,
            &Desc {
                label,
                module: &module,
                vertex_entry: "vs",
                fragment_entry: "fs",
                buffers: &[Some(Instance::LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: STATE,
                groups: &[&layout],
            },
            color_target(init.color_format),
        );
        let reflect = build_blended(
            init,
            &Desc {
                label,
                module: &module,
                vertex_entry: "vs_reflect",
                fragment_entry: "fs_reflect",
                buffers: &[Some(Instance::LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: REFLECT_STATE,
                groups: &[&layout],
            },
            color_target(init.color_format),
        );
        Glow { pipeline, reflect, layout }
    }

    /// The [`Params`]' bind group layout (group 2), for another pipeline drawn with a set's params
    /// ([`Sprites::params_group`]).
    pub fn params_layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }
}

/// A buffer of `instances` for [`Sprites::draw_buffer`] (a layer that keeps its lights by tile).
pub fn instance_buffer(device: &wgpu::Device, label: &str, instances: &[Instance]) -> wgpu::Buffer {
    wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(instances), usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST },
    )
}

/// A set of lights on the GPU: the instances (rewritten when they change, the buffer growing by
/// doubling) and their [`Params`] (written each frame).
pub struct Sprites {
    buffer: wgpu::Buffer,
    capacity: usize,
    count: u32,
    /// The flashes of the lights that flash, each once (and their bits, kept for the next write).
    flashes: Vec<[f32; 4]>,
    flash_bits: Vec<[u32; 4]>,
    params: wgpu::Buffer,
    group: wgpu::BindGroup,
    gain: f32,
    /// [`Params::reflect`]: whether the reflections are drawn.
    reflect: f32,
    label: String,
}

impl Sprites {
    const INITIAL_CAPACITY: usize = 16;

    /// No lights yet, for `glow`'s pipeline.
    pub fn new(device: &wgpu::Device, glow: &Glow, label: &str) -> Self {
        let (params, group) = super::fill::uniform_group(device, "glow params", &glow.layout, &Params::zeroed());
        Sprites {
            buffer: Self::allocate(device, label, Self::INITIAL_CAPACITY),
            capacity: Self::INITIAL_CAPACITY,
            count: 0,
            flashes: Vec::new(),
            flash_bits: Vec::new(),
            params,
            group,
            gain: 0.0,
            reflect: 0.0,
            label: label.to_string(),
        }
    }

    fn allocate(device: &wgpu::Device, label: &str, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (capacity * size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Replaces the lights.
    pub fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, instances: &[Instance]) {
        if instances.len() > self.capacity {
            self.capacity = instances.len().next_power_of_two();
            self.buffer = Self::allocate(device, &self.label, self.capacity);
        }
        if !instances.is_empty() {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(instances));
        }
        self.count = instances.len() as u32;
        // (by their bits, sorted as plain integers: thousands of an aircraft layer's flashes come
        // down to a hundred or so, every time the lights move)
        self.flash_bits.clear();
        self.flash_bits.extend(instances.iter().filter(|i| i.flashes()).map(|i| i.flash.map(f32::to_bits)));
        self.flash_bits.sort_unstable();
        self.flash_bits.dedup();
        self.flashes.clear();
        self.flashes.extend(self.flash_bits.iter().map(|b| b.map(f32::from_bits)));
    }

    /// This frame's [`Params`] (each frame: the clock moves).
    pub fn set_params(&mut self, queue: &wgpu::Queue, params: &Params) {
        self.gain = params.gain;
        self.reflect = params.reflect;
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
    }

    /// How many lights there are.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The [`Params`]' bind group (group 2), for another pipeline drawn with them.
    pub fn params_group(&self) -> &wgpu::BindGroup {
        &self.group
    }

    /// How bright the lights are this frame ([`Params::gain`]).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Draws `count` lights of `buffer` (an [`instance_buffer`]) with these sprites' [`Params`], in
    /// the frame `slot`: lights kept apart from the set's own (by tile), lit as the set is.
    pub fn draw_buffer(&self, pass: &mut wgpu::RenderPass<'_>, glow: &Glow, cx: &DrawCx<'_>, slot: FrameSlot, buffer: &wgpu::Buffer, count: u32) {
        if count == 0 || self.gain <= 0.0 {
            return;
        }
        if self.reflects() && cx.water {
            self.bind_reflect(pass, glow);
            Self::draw_bound(pass, cx, slot, buffer, count);
        }
        self.bind(pass, glow);
        Self::draw_bound(pass, cx, slot, buffer, count);
    }

    /// Sets `glow`'s pipeline and these sprites' [`Params`], for several [`Sprites::draw_bound`]s
    /// after it.
    pub fn bind(&self, pass: &mut wgpu::RenderPass<'_>, glow: &Glow) {
        pass.set_pipeline(&glow.pipeline);
        pass.set_bind_group(PARAMS_GROUP, &self.group, &[]);
    }

    /// Whether the lights' reflections on the water are drawn this frame (at night, while lit; and
    /// only while the ground marks some water, [`DrawCx::water`]).
    pub fn reflects(&self) -> bool {
        self.reflect > 0.0 && self.gain > 0.0
    }

    /// [`Sprites::bind`] for the reflections' pipeline (when [`Sprites::reflects`]): the same
    /// [`Sprites::draw_bound`]s after it draw the lights' reflections on the water.
    pub fn bind_reflect(&self, pass: &mut wgpu::RenderPass<'_>, glow: &Glow) {
        pass.set_pipeline(&glow.reflect);
        pass.set_bind_group(PARAMS_GROUP, &self.group, &[]);
    }

    /// Draws `count` lights of `buffer` in the frame `slot`, with the pipeline and params of the
    /// last [`Sprites::bind`].
    pub fn draw_bound(pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, slot: FrameSlot, buffer: &wgpu::Buffer, count: u32) {
        if count == 0 {
            return;
        }
        cx.bind_frame(pass, slot);
        pass.set_vertex_buffer(0, buffer.slice(..u64::from(count) * size_of::<Instance>() as u64));
        pass.draw(0..QUAD_VERTICES, 0..count);
    }

    /// When a light next flashes on or off after the local clock's `now_ms`, while the lights are
    /// on ([`next_flash_ms`]); `None` for none that flashes.
    pub fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        if self.count == 0 || self.gain <= 0.0 {
            return None;
        }
        self.flashes.iter().filter_map(|f| next_flash_ms(f.map(f64::from), now_ms)).reduce(f64::min)
    }

    /// Draws the lights in the frame `slot` (pushed from their [`Anchor::frame`]), and at night
    /// their reflections on the water first.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, glow: &Glow, cx: &DrawCx<'_>, slot: FrameSlot) {
        if self.count == 0 || self.gain <= 0.0 {
            return;
        }
        cx.bind_frame(pass, slot);
        pass.set_bind_group(PARAMS_GROUP, &self.group, &[]);
        pass.set_vertex_buffer(0, self.buffer.slice(..u64::from(self.count) * size_of::<Instance>() as u64));
        if self.reflects() && cx.water {
            pass.set_pipeline(&glow.reflect);
            pass.draw(0..QUAD_VERTICES, 0..self.count);
        }
        pass.set_pipeline(&glow.pipeline);
        pass.draw(0..QUAD_VERTICES, 0..self.count);
    }
}

/// When the flash `[period, phase, duty, smooth]` next changes after the local clock's `now_ms`
/// (on the flashes' clock, [`seconds`]): a sharp one at its next edge (a millisecond past it, so
/// the frame drawn then sees it), a sweep [`SWEEP_FRAME_MS`] on while it is lit, else when it next
/// comes on. `None` for a light that does not change (steady, always on or never on).
pub fn next_flash_ms([period, phase, duty, smooth]: [f64; 4], now_ms: f64) -> Option<f64> {
    if period <= 0.0 || duty <= 0.0 || duty >= 1.0 {
        return None;
    }
    let u = (seconds(now_ms) / period + phase).rem_euclid(1.0);
    let lit = u < duty;
    if lit && smooth > 0.5 {
        return Some(now_ms + SWEEP_FRAME_MS);
    }
    let to_edge = if lit { duty - u } else { 1.0 - u };
    Some(now_ms + to_edge * period * 1000.0 + 1.0)
}

/// `glow.wgsl` in f64.
pub mod twin {
    use glam::DVec3;

    use super::{
        BEAM_PAPI, BEAM_SPLIT, BEAM_SPLIT_BLEND, CARPET_GRAZING, CARPET_PX, DETAIL_PX, FAR_FADE_FLOOR, PAPI_BLEND, PAPI_SIDE, PULL_SIZES, SIGMA_MIN, SIGMA_SHARE, WEIGHTS,
        WHITEN,
    };
    use rustradar_scene::look::AERIAL_RAMP;

    /// The glow's radius on the screen, CSS pixels: `size` metres at `pixels_a_metre`, within
    /// `[min, max]`.
    pub fn radius(size: f64, pixels_a_metre: f64, [min, max]: [f64; 2]) -> f64 {
        (size * pixels_a_metre).clamp(min, max)
    }

    /// A light held at its least size glows a little less: `natural` pixels against the `least`.
    pub fn far_fade(natural: f64, least: f64) -> f64 {
        (FAR_FADE_FLOOR + (1.0 - FAR_FADE_FLOOR) * natural / least.max(1e-3)).clamp(FAR_FADE_FLOOR, 1.0)
    }

    /// How much of a light in a row of lights `spacing_m` apart shows at `pixels_a_metre` (CSS
    /// pixels): none where they stand under [`DETAIL_PX`]'s first apart on the screen, all from its
    /// second; all for no row (`spacing_m` 0, under half a metre).
    pub fn detail(spacing_m: f64, pixels_a_metre: f64) -> f64 {
        if spacing_m <= 0.5 {
            return 1.0;
        }
        smoothstep(DETAIL_PX[0], DETAIL_PX[1], spacing_m * pixels_a_metre)
    }

    /// How much of a light of a carpet shows, each light `spread_m` metres from the next over the
    /// ground (0: no carpet, all of it), at `pixels_a_metre` (CSS pixels) seen at `grazing` (the
    /// sine of the angle the camera looks down onto the ground at): the share of a square of
    /// [`CARPET_PX`] a side that each has to itself on the screen (the ground foreshortened by the
    /// grazing angle, at least [`CARPET_GRAZING`]), at most all.
    pub fn carpet(spread_m: f64, pixels_a_metre: f64, grazing: f64) -> f64 {
        if spread_m <= 0.0 {
            return 1.0;
        }
        let s = spread_m * pixels_a_metre / CARPET_PX;
        (s * s * grazing.max(CARPET_GRAZING)).min(1.0)
    }


    /// How far (metres) the glow's lower corners are pulled towards the camera: its `radius` in
    /// metres at `pixels_a_metre`, but at most [`PULL_SIZES`] of the light's `size`, over `grazing`
    /// (the sine of the angle the camera looks down onto the ground at, at least 0.25), and a
    /// metre; at most half the `distance` to the camera.
    pub fn pull(radius: f64, pixels_a_metre: f64, size: f64, grazing: f64, distance: f64) -> f64 {
        let reach = (radius / pixels_a_metre).min(PULL_SIZES * size);
        (reach / grazing.max(0.25) + 1.0).min(0.5 * distance)
    }

    /// How much of the light gets through `d` metres of air with the haze's start, density and
    /// aerial perspective: the square root of `rl_clear`'s.
    pub fn clear(d: f64, [start, density, aerial]: [f64; 3]) -> f64 {
        let x = d * aerial;
        (-(d - start).max(0.0) * density - x * (AERIAL_RAMP + x)).exp().sqrt()
    }

    /// How bright the flash `[period, phase, duty, smooth]` is at the clock's `seconds`.
    pub fn flash(seconds: f64, [period, phase, duty, smooth]: [f64; 4]) -> f64 {
        if period <= 0.0 {
            return 1.0;
        }
        let u = (seconds / period + phase).rem_euclid(1.0);
        if u >= duty {
            return 0.0;
        }
        if smooth > 0.5 {
            let k = (u / duty.max(1e-3)).clamp(0.0, 1.0);
            return 0.5 - 0.5 * (std::f64::consts::TAU * k).cos();
        }
        1.0
    }

    fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// The colour (0–1) a light of `colour`, `alt` and `beam` shows towards `to_camera` (a unit
    /// vector; east, north, up), and how much of it shows: `glow.wgsl`'s `seen`.
    pub fn seen(colour: [f64; 3], alt: [f64; 3], beam: [f64; 4], to_camera: DVec3) -> ([f64; 3], f64) {
        let mode = beam[3] as f32;
        if mode < 0.5 * BEAM_SPLIT {
            return (colour, 1.0);
        }
        let dir = DVec3::new(beam[0], beam[1], 0.0).normalize_or(DVec3::X);
        let c = to_camera.dot(dir);
        let mix = |t: f64| std::array::from_fn(|i| alt[i] + (colour[i] - alt[i]) * t);
        if mode < 0.5 * (BEAM_SPLIT + BEAM_PAPI) {
            return (mix(smoothstep(beam[2] - BEAM_SPLIT_BLEND, beam[2] + BEAM_SPLIT_BLEND, c)), 1.0);
        }
        let rise = to_camera.z;
        let level = (to_camera - DVec3::Z * rise).length().max(1e-4);
        let white = smoothstep(beam[2] - PAPI_BLEND, beam[2] + PAPI_BLEND, rise / level);
        (mix(white), smoothstep(PAPI_SIDE[0], PAPI_SIDE[1], c / level))
    }

    /// The falloff at `r` pixels from the middle of a quad `radius` pixels round: the core alone,
    /// and the core, halo and skirt together less what they are at the edge (so 0 there).
    pub fn falloff(r: f64, radius: f64) -> (f64, f64) {
        let sigma: [f64; 3] = std::array::from_fn(|i| (SIGMA_SHARE[i] * radius).max(SIGMA_MIN[i]));
        let g = |r: f64, i: usize| (-0.5 * r * r / (sigma[i] * sigma[i])).exp();
        let sum = |r: f64| (0..3).map(|i| WEIGHTS[i] * g(r, i)).sum::<f64>();
        (g(r, 0), (sum(r) - sum(radius)).max(0.0))
    }

    /// A light's reflection on the water ([`mirror`]): along the ground from below the eye (the
    /// units of the heights), the mirror point, the angle the eye looks down at it (radians), and
    /// the column's ends towards the camera and away from it.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Mirror {
        pub at: f64,
        pub dip: f64,
        pub near: f64,
        pub far: f64,
    }

    /// `glow.wgsl`'s `reflect_quad`: the reflection of a light `light_h` over the water, `far` along
    /// the ground from below an eye `height` over it, its column reaching `reach` radians either
    /// side of the mirror point (no further out than below the light). `None` for an eye on or
    /// under the water, or right over the light.
    pub fn mirror(height: f64, light_h: f64, far: f64, reach: f64) -> Option<Mirror> {
        if height <= 0.0 || far <= 1e-6 {
            return None;
        }
        let at = far * height / (height + light_h);
        let dip = height.atan2(at);
        let near = height / (dip + reach).min(1.55).tan();
        let far = (height / (dip - reach).max(0.002).tan()).min(far);
        Some(Mirror { at, dip, near, far })
    }

    /// How much of a light the water reflects seen `dip` radians down onto it: Schlick's
    /// approximation of Fresnel's (water's 0.02 head on), at least [`super::REFLECT_FLOOR`].
    pub fn reflectance(dip: f64) -> f64 {
        super::REFLECT_FLOOR + (1.0 - super::REFLECT_FLOOR) * (1.0 - dip.sin()).powi(5)
    }

    /// The column's shape (its ripples aside): `off` radians from the mirror point along it (of a
    /// `reach`), `across` half widths from its middle.
    pub fn column(off: f64, reach: f64, across: f64) -> f64 {
        let s = off / (super::REFLECT_SIGMA * reach);
        let side = (1.0 - across * across).clamp(0.0, 1.0);
        (-0.5 * s * s).exp() * side * side
    }

    /// The light a pixel `r` pixels from the middle gets, 0–1 a channel before clamping: `light` is
    /// the colour (0–1) times everything but the falloff.
    pub fn pixel(light: [f64; 3], r: f64, radius: f64) -> [f64; 3] {
        if r >= radius {
            return [0.0; 3];
        }
        let (core, all) = falloff(r, radius);
        let peak = light[0].max(light[1]).max(light[2]);
        light.map(|c| c * all + WHITEN * core * peak)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use rustradar_core::geo::Basemap;
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::layers::{Layer, PrepareCx};
    use crate::pipelines::Desc;
    use crate::pipelines::fill::tests::{wgsl_const, wgsl_members};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-12-21 22:00 UTC: night over Europe.
    const NIGHT: f64 = 1_797_890_400_000.0;
    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;
    const ARLANDA: [f64; 2] = [17.9186, 59.6519];

    fn shots_dir() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("shot folder");
        dir
    }

    fn view([longitude, latitude]: [f64; 2], zoom: f64, pitch: f64, bearing: f64) -> ViewState {
        ViewState { longitude, latitude, zoom, pitch, bearing, position: None }
    }

    /// A test layer: lights given by place, with their params fixed or by the frame's look.
    pub(crate) struct Lights {
        glow: Glow,
        sprites: Sprites,
        anchor: Anchor,
        lights: Vec<([f64; 3], Instance)>,
        params: Option<Params>,
        style: GlowStyle,
        slot: Option<FrameSlot>,
        /// Whether the lights are mirrored on the water as the frame's look says (else never).
        reflect: bool,
    }

    impl Lights {
        pub(crate) fn new(init: &Init<'_>, at: [f64; 2], lights: Vec<([f64; 3], Instance)>, params: Option<Params>) -> Self {
            let glow = Glow::new(init, "test glow");
            let sprites = Sprites::new(&init.gpu.device, &glow, "test lights");
            Lights { glow, sprites, anchor: Anchor::at(at), lights, params, style: GlowStyle::NIGHT, slot: None, reflect: true }
        }
    }

    impl Layer for Lights {
        fn name(&self) -> &'static str {
            "test lights"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            let list: Vec<Instance> =
                self.lights.iter().map(|&([lon, lat, h], i)| Instance { position: self.anchor.local([lon, lat], h), ..i }).collect();
            self.sprites.write(&cx.gpu.device, &cx.gpu.queue, &list);
            let mut params = self.params.unwrap_or_else(|| Params::new(&cx.look, cx.local_now_ms, &self.style));
            if !self.reflect {
                params.reflect = 0.0;
            }
            self.sprites.set_params(&cx.gpu.queue, &params);
            self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            if let Some(slot) = self.slot {
                self.sprites.draw(pass, &self.glow, cx, slot);
            }
        }

        fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
            self.sprites.next_frame_ms(now_ms)
        }
    }

    /// Params with no haze and a gain of 1, at the clock's `seconds`.
    pub(crate) fn plain(seconds: f64) -> Params {
        Params { seconds: seconds as f32, gain: 1.0, haze_start: 0.0, haze_density: 0.0, haze_aerial: 0.0, reflect: 0.0, pad: [0.0; 2] }
    }

    #[test]
    fn the_layouts_are_the_shader_s() {
        assert_eq!(size_of::<Instance>(), 68);
        assert_eq!(wgsl_const(SHADER, "WHITEN"), [WHITEN]);
        assert_eq!(wgsl_const(SHADER, "AERIAL_RAMP"), [rustradar_scene::look::AERIAL_RAMP]);
        assert_eq!(wgsl_const(SHADER, "SIGMA_SHARE"), SIGMA_SHARE);
        assert_eq!(wgsl_const(SHADER, "SIGMA_MIN"), SIGMA_MIN);
        assert_eq!(wgsl_const(SHADER, "WEIGHTS"), WEIGHTS);
        assert_eq!(wgsl_const(SHADER, "FAR_FADE_FLOOR"), [FAR_FADE_FLOOR]);
        assert_eq!(wgsl_const(SHADER, "PULL_SIZES"), [PULL_SIZES]);
        assert_eq!(wgsl_const(SHADER, "BEAM_SPLIT_BLEND"), [BEAM_SPLIT_BLEND]);
        assert_eq!(wgsl_const(SHADER, "PAPI_BLEND"), [PAPI_BLEND]);
        assert_eq!(wgsl_const(SHADER, "PAPI_SIDE"), PAPI_SIDE);
        assert_eq!(wgsl_const(SHADER, "DETAIL_PX"), DETAIL_PX);
        assert_eq!(wgsl_const(SHADER, "CARPET_PX"), [CARPET_PX]);
        assert_eq!(wgsl_const(SHADER, "CARPET_GRAZING"), [CARPET_GRAZING]);
        let offsets: Vec<u64> = Instance::LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(offsets, [0, 12, 16, 20, 24, 40, 48, 52]);
        let (size, members) = wgsl_members(SHADER, "Params");
        assert_eq!(size as usize, size_of::<Params>());
        let names: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["seconds", "gain", "haze_start", "haze_density", "haze_aerial", "reflect", "pad1", "pad2"]);
        for (name, value) in [
            ("REFLECT_ANGLE", REFLECT_ANGLE),
            ("REFLECT_SPREAD", REFLECT_SPREAD),
            ("REFLECT_SIGMA", REFLECT_SIGMA),
            ("REFLECT_WIDTH", REFLECT_WIDTH),
            ("REFLECT_PULL", REFLECT_PULL),
            ("REFLECT_FLOOR", REFLECT_FLOOR),
            ("REFLECT_GAIN", REFLECT_GAIN),
            ("REFLECT_BAND_RAD", REFLECT_BAND_RAD),
            ("REFLECT_FULL_PX", REFLECT_FULL_PX),
            ("REFLECT_MIN_HALF_PX", REFLECT_MIN_HALF_PX),
            ("REFLECT_JITTER", REFLECT_JITTER),
            ("REFLECT_MIN", REFLECT_MIN),
        ] {
            assert_eq!(wgsl_const(SHADER, name), [value], "{name}");
        }
        let offsets: Vec<u32> = members.iter().map(|m| m.1).collect();
        assert_eq!(offsets, [0, 4, 8, 12, 16, 20, 24, 28]);
    }

    /// A light's reflection: the mirror point is where the light's mirror image under the water
    /// is seen (the angles down to it from the eye and up from it to the light are equal); its
    /// column reaches nearer the camera and, for a light high up, further out too, but never past
    /// the point below the light; the water reflects more the lower it is seen, at least its floor;
    /// the column is brightest at the mirror point and in its middle, and dies out at its sides.
    #[test]
    fn a_light_is_mirrored_in_the_water_before_it() {
        let (height, far) = (400.0, 3000.0);
        for light_h in [8.0, 60.0, 450.0] {
            let m = twin::mirror(height, light_h, far, REFLECT_ANGLE).expect("a reflection");
            let down = (height / m.at).atan();
            let up = (light_h / (far - m.at)).atan();
            assert!((down - up).abs() < 1e-12 && (down - m.dip).abs() < 1e-12, "{light_h}: {down} {up}");
            assert!(m.near < m.at && m.at <= m.far && m.far <= far, "{light_h}: {m:?}");
            // the column's ends at the reach either side of the mirror point's angle
            assert!(((height / m.near).atan() - (m.dip + REFLECT_ANGLE)).abs() < 1e-9);
        }
        // a lamp by the water: the column runs from below it towards the camera alone
        let lamp = twin::mirror(height, 8.0, far, REFLECT_ANGLE).expect("a reflection");
        assert!((lamp.far - far).abs() < 1e-9 && far - lamp.at < 80.0, "{lamp:?}");
        // high up (an aircraft), it reaches further out too
        let high = twin::mirror(height, 450.0, far, REFLECT_ANGLE).expect("a reflection");
        assert!(high.far < far && high.at < 1500.0, "{high:?}");
        assert!(twin::mirror(0.0, 8.0, far, REFLECT_ANGLE).is_none() && twin::mirror(height, 8.0, 0.0, REFLECT_ANGLE).is_none());
        // the water's reflectance: high at a glancing angle, its floor looking straight down
        assert!(twin::reflectance(0.02) > 0.85);
        assert!((twin::reflectance(std::f64::consts::FRAC_PI_2) - REFLECT_FLOOR).abs() < 1e-12);
        assert!(twin::reflectance(0.1) > twin::reflectance(0.3) && twin::reflectance(0.3) > twin::reflectance(0.8));
        // the column
        assert_eq!(twin::column(0.0, REFLECT_ANGLE, 0.0), 1.0);
        assert!(twin::column(REFLECT_ANGLE, REFLECT_ANGLE, 0.0) < 0.1);
        assert!(twin::column(0.0, REFLECT_ANGLE, 0.5) < 0.6 && twin::column(0.0, REFLECT_ANGLE, 1.0) == 0.0);
    }

    /// The local frame keeps a light's place to well under a centimetre 30 km out.
    #[test]
    fn an_anchor_measures_places_east_and_south() {
        let anchor = Anchor::at(ARLANDA);
        assert_eq!(anchor.local(ARLANDA, 12.0), [0.0, 0.0, 12.0]);
        let east = anchor.local([ARLANDA[0] + 0.01, ARLANDA[1]], 0.0);
        let north = anchor.local([ARLANDA[0], ARLANDA[1] + 0.01], 0.0);
        assert!(east[0] > 0.0 && east[1] == 0.0, "{east:?}");
        assert!(north[1] < 0.0 && north[0] == 0.0, "{north:?}");
        // back again through f32, half a degree out (about 30 km)
        let far = [ARLANDA[0] + 0.5, ARLANDA[1] + 0.25];
        let local = anchor.local(far, 0.0);
        let world = anchor.world + DVec2::new(f64::from(local[0]), -f64::from(local[1])) * Anchor::SCALE;
        let metres = (world - DVec2::from_array(lng_lat_to_world(far))).length() * 40_075_016.7 / 512.0 * ARLANDA[1].to_radians().cos();
        assert!(metres < 0.01, "{metres} m");
        // across the antimeridian (Fiji): a light 0.02° east of an anchor at 179.99° E is about
        // 2 km east of it, not a world away west
        let fiji = Anchor::at([179.99, -16.8]);
        let east = fiji.local([-179.99, -16.8], 0.0);
        let metres = f64::from(east[0]) * Anchor::SCALE * 40_075_016.7 / 512.0 * 16.8f64.to_radians().cos();
        assert!((metres - 2131.0).abs() < 5.0 && east[1].abs() < 1e-3, "{east:?}: {metres} m");
        let west = Anchor::at([-179.99, -16.8]).local([179.99, -16.8], 0.0);
        assert!((west[0] + east[0]).abs() < 1e-3, "{west:?}");
    }

    /// Lights come on through the blue hour and are full at night; a style's day and night are its
    /// ends. The flashes: sharp on for their share of the period from their phase, a sweep rising
    /// and falling smoothly, a steady light always on.
    #[test]
    fn styles_light_up_at_night_and_flashes_keep_time() {
        let mut look = crate::look::frame_look(&crate::layers::sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true }, &view(ARLANDA, 14.0, 0.0, 0.0), [800.0, 600.0], NOON);
        assert_eq!(look.night, 0.0);
        assert_eq!(GlowStyle::NIGHT.gain(&look), 0.0);
        assert!((GlowStyle::ALWAYS.gain(&look) - 0.35).abs() < 1e-12);
        look.twilight = 1.0;
        assert!((GlowStyle::NIGHT.gain(&look) - 0.6).abs() < 1e-12);
        look.night = 1.0;
        assert_eq!(GlowStyle::NIGHT.gain(&look), 1.0);
        assert_eq!(GlowStyle::ALWAYS.gain(&look), 1.0);
        // the clock
        assert_eq!(seconds(1_000_500.0), 1000.5);
        assert!((seconds(NIGHT) - (NIGHT / 1000.0) % 3600.0).abs() < 1e-9);
        assert!(seconds(-500.0) > 3599.0);
        // a strobe: on for 10 % of 1.2 s from a quarter in
        let strobe = [1.2, 0.25, 0.1, 0.0];
        assert_eq!(twin::flash(0.0, strobe), 0.0);
        assert_eq!(twin::flash(0.9 + 0.01, strobe), 1.0);
        assert_eq!(twin::flash(0.9 + 0.06, strobe), 1.0);
        assert_eq!(twin::flash(0.9 + 0.13, strobe), 0.0);
        // a beacon sweeping by: up and down over half its second
        let beacon = [1.0, 0.0, 0.5, 1.0];
        assert!(twin::flash(0.0, beacon) < 1e-12);
        assert!((twin::flash(0.25, beacon) - 1.0).abs() < 1e-12);
        assert!((twin::flash(0.125, beacon) - 0.5).abs() < 1e-12);
        assert_eq!(twin::flash(0.75, beacon), 0.0);
        assert_eq!(twin::flash(123.4, [0.0; 4]), 1.0);
        // periods divide the clock's hour, so no flash jumps when it wraps
        assert_eq!(flash_period(1.0), 1.0);
        assert_eq!(flash_period(1.2), 1.2);
        assert!((flash_period(1.7) - 3600.0 / 2118.0).abs() < 1e-12);
        assert_eq!(flash_period(5000.0), 3600.0);
        assert_eq!(flash_period(0.0), 0.0);
        let snapped = Instance::new([0.0; 3], [255; 3], 3.0, 1.0).flashing(1.7, 0.3, 0.2).flash.map(f64::from);
        let phase_at = |t: f64| (t / snapped[0] + snapped[1]).rem_euclid(1.0);
        assert!((phase_at(SECONDS_WRAP) - phase_at(0.0)).abs() < 1e-3, "the phase runs on through the wrap");
        // the next frame a flash needs: a sharp one at its edges only, a sweep steadily while lit,
        // a steady light none
        let at = |s: f64| 1_000_000.0 * SECONDS_WRAP + s * 1000.0;
        let strobe = [1.0, 0.0, 0.5, 0.0];
        let near = |next: Option<f64>, want: f64| next.is_some_and(|t| (t - want).abs() < 1e-3);
        assert!(near(next_flash_ms(strobe, at(0.25)), at(0.5) + 1.0));
        assert!(near(next_flash_ms(strobe, at(0.75)), at(1.0) + 1.0));
        let sweep = [2.0, 0.0, 0.25, 1.0];
        assert_eq!(next_flash_ms(sweep, at(0.1)), Some(at(0.1) + SWEEP_FRAME_MS));
        assert!(near(next_flash_ms(sweep, at(1.0)), at(2.0) + 1.0));
        assert_eq!(next_flash_ms([0.0; 4], at(0.3)), None);
        assert_eq!(next_flash_ms([1.0, 0.0, 1.0, 0.0], at(0.3)), None);
    }

    /// The falloff: the core at its middle, gone at the quad's edge, falling all the way; the
    /// glow's radius within its clamp; a light held at its least glows less.
    #[test]
    fn the_glow_falls_from_a_hot_core_to_nothing_at_its_edge() {
        for radius in [2.5, 6.0, 12.0, 24.0] {
            let (core, all) = twin::falloff(0.0, radius);
            assert_eq!(core, 1.0);
            assert!(all > 1.3, "{radius}: {all}");
            assert!(twin::falloff(radius, radius).1.abs() < 1e-12);
            let mut last = f64::INFINITY;
            for i in 0..=40 {
                let r = radius * f64::from(i) / 40.0;
                let (_, v) = twin::falloff(r, radius);
                assert!(v <= last + 1e-12 && v >= 0.0, "{radius} at {r}: {v}");
                last = v;
            }
        }
        assert_eq!(twin::radius(10.0, 0.5, [2.5, 24.0]), 5.0);
        assert_eq!(twin::radius(10.0, 0.01, [2.5, 24.0]), 2.5);
        assert_eq!(twin::radius(10.0, 50.0, [2.5, 24.0]), 24.0);
        assert_eq!(twin::far_fade(5.0, 2.5), 1.0);
        assert!((twin::far_fade(0.0, 2.5) - FAR_FADE_FLOOR).abs() < 1e-12);
        // a far light at its least size keeps a halo: its sigmas are floored in pixels, so 2 px
        // out it still has a fifth of its middle's light, and its core is a point
        let least = f64::from(DEFAULT_PIXELS[0]);
        let (core, middle) = twin::falloff(0.0, least);
        let (core2, two) = twin::falloff(2.0, least);
        assert_eq!(core, 1.0);
        assert!(core2 < 0.02 && two > 0.1 * middle, "{core2} {two} {middle}");
        // the pull: the glow's radius in metres close in, capped at its sizes far out
        assert!((twin::pull(10.0, 2.0, 5.0, 1.0, 1000.0) - 6.0).abs() < 1e-12);
        assert!((twin::pull(5.0, 1.0 / 4.6, 3.0, 0.25, 5000.0) - (PULL_SIZES * 3.0 / 0.25 + 1.0)).abs() < 1e-12);
        assert_eq!(twin::pull(10.0, 2.0, 5.0, 1.0, 4.0), 2.0);
        // a clear night: all of it close in, less far out
        assert_eq!(twin::clear(100.0, [0.0, 0.0, 0.0]), 1.0);
        assert!(twin::clear(20_000.0, [0.0, 0.0, 2e-5]) < twin::clear(2_000.0, [0.0, 0.0, 2e-5]));
    }

    /// A far light held at its least size still blooms: a plain lamp 5 km out on a clear night,
    /// at full gain, its middle a full knee over the night's bloom threshold (the haze and the far
    /// fade together leave it well over it), 12 km out still over the threshold.
    #[test]
    fn a_far_light_at_its_least_size_is_bright_enough_to_bloom() {
        let sky = crate::layers::sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        let look = crate::look::frame_look(&sky, &view(ARLANDA, 14.0, 60.0, 0.0), [1100.0, 720.0], NIGHT);
        let bloom = crate::bloom::bloom_look(look.night, look.twilight).expect("night");
        let haze = [look.haze_start, look.haze_density, look.haze_aerial];
        let least = f64::from(DEFAULT_PIXELS[0]);
        let peak = |d: f64| {
            let light = [1.0, 236.0 / 255.0, 200.0 / 255.0].map(|c| c * GlowStyle::NIGHT.gain(&look) * twin::clear(d, haze) * twin::far_fade(0.5, least));
            let p = twin::pixel(light, 0.0, least);
            p[0].max(p[1]).max(p[2])
        };
        eprintln!("a far light's middle: {:.2} at 5 km, {:.2} at 12 km; the threshold {:.2} over {:.2}", peak(5000.0), peak(12_000.0), bloom.threshold, bloom.knee);
        assert!(peak(5000.0) > bloom.threshold + bloom.knee);
        assert!(peak(12_000.0) > bloom.threshold);
    }

    /// One warm white light seen from straight above on a plain map: its middle burns white (at
    /// least 250 in every channel), the glow falls as its twin's to the background at its radius,
    /// and beyond it nothing is touched.
    #[test]
    fn one_light_glows_as_its_twin() {
        let Some(gpu) = gpu() else { return };
        let v = view(ARLANDA, 16.0, 0.0, 0.0);
        let size = [200.0, 160.0];
        let scene = SceneInput::new(v, size, 1.0, Basemap::Dark);
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let colour = [255, 236, 200];
        let light = Instance::new([0.0; 3], colour, 8.0, 1.0).pixels(2.5, 40.0);
        let init = renderer.init(&gpu);
        let lights = Lights::new(&init, ARLANDA, vec![([ARLANDA[0], ARLANDA[1], 0.0], light)], Some(plain(0.0)));
        renderer.add_layer(Box::new(lights));
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("b2-glow-one-light.png")).expect("png");
        let vf = renderer.view();
        let pixels_a_metre = vf.viewport.distance_scales.units_per_meter[2] * vf.viewport.scale;
        let radius = twin::radius(8.0, pixels_a_metre, [2.5, 40.0]);
        assert!(radius > 8.0 && radius < 40.0, "{radius} px");
        let background = image.pixel(2, 2);
        let middle = [size[0] / 2.0, size[1] / 2.0];
        let light = colour.map(|c| f64::from(c) / 255.0);
        let (mut worst, mut lit) = (0.0f64, 0);
        for y in 0..size[1] as u32 {
            for x in 0..size[0] as u32 {
                let r = ((f64::from(x) + 0.5 - middle[0]).powi(2) + (f64::from(y) + 0.5 - middle[1]).powi(2)).sqrt();
                let got = image.pixel(x, y);
                if r >= radius + 1.5 {
                    assert_eq!(got, background, "({x}, {y}) {r:.1} px out");
                    continue;
                }
                // (the quad's edge pixel is shared by its samples: skip the ring along it)
                if r > radius - 1.5 {
                    continue;
                }
                let want = twin::pixel(light, r, radius);
                for c in 0..3 {
                    let w = (f64::from(background[c]) + 255.0 * want[c]).min(255.0);
                    worst = worst.max((f64::from(got[c]) - w).abs());
                }
                lit += usize::from(got != background);
            }
        }
        let centre = image.pixel(middle[0] as u32, middle[1] as u32);
        eprintln!("one light: radius {radius:.1} px, centre {centre:?}, worst {worst:.1} levels, {lit} pixels lit");
        assert!(centre[..3].iter().all(|&c| c >= 250), "{centre:?}");
        assert!(worst <= 6.0, "worst {worst}");
        assert!(lit as f64 > 2.0 * radius * radius, "{lit}");
    }

    /// A light of a row 15 m apart fades where the row would run together on the screen
    /// (`twin::detail`): at zoom 11 over Arlanda (under a pixel apart) it is not drawn, at zoom 15
    /// (12 px apart) whole, as bright as a light of no row; a light of
    /// no row shows at both.
    #[test]
    fn a_row_s_light_fades_where_the_row_runs_together() {
        assert_eq!(twin::detail(0.0, 0.01), 1.0);
        assert_eq!(twin::detail(15.0, 0.05), 0.0);
        assert_eq!(twin::detail(15.0, 0.3), 1.0);
        assert!((twin::detail(15.0, 0.5 * (DETAIL_PX[0] + DETAIL_PX[1]) / 15.0) - 0.5).abs() < 1e-9);
        let Some(gpu) = gpu() else { return };
        let size = [120.0, 100.0];
        let middle = |image: &Image| image.pixel(size[0] as u32 / 2, size[1] as u32 / 2);
        let shot = |zoom: f64, spacing: f64| {
            let scene = SceneInput::new(view(ARLANDA, zoom, 0.0, 0.0), size, 1.0, Basemap::Dark);
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let light = Instance::new([0.0; 3], [255, 238, 208], 2.4, 0.6).pixels(1.8, 7.0).detail(spacing);
            let init = renderer.init(&gpu);
            renderer.add_layer(Box::new(Lights::new(&init, ARLANDA, vec![([ARLANDA[0], ARLANDA[1], 0.0], light)], Some(plain(0.0)))));
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            let pixels_a_metre = renderer.view().viewport.distance_scales.units_per_meter[2] * renderer.view().viewport.scale;
            (image, pixels_a_metre)
        };
        let (far, far_px) = shot(11.0, 15.0);
        let (far_plain, _) = shot(11.0, 0.0);
        let (near, near_px) = shot(15.0, 15.0);
        let (near_plain, _) = shot(15.0, 0.0);
        eprintln!("15 m: {:.2} px at zoom 11, {:.2} px at 15", 15.0 * far_px, 15.0 * near_px);
        assert!(15.0 * far_px < DETAIL_PX[0] && 15.0 * near_px > DETAIL_PX[1]);
        assert_eq!(middle(&far), far.pixel(2, 2), "far: not drawn");
        assert!(middle(&far_plain)[0] > far_plain.pixel(2, 2)[0] + 40, "a light of no row shows: {:?}", middle(&far_plain));
        assert_eq!(near.rgba, near_plain.rgba, "near: whole");
        assert!(middle(&near)[0] > near.pixel(2, 2)[0] + 40);
    }

    /// A light of a carpet 40 m apart dims where the carpet crowds on the screen (`twin::carpet`):
    /// seen from straight above at zoom 11 (about 2 px apart) to a sixth or so, at zoom 15 (30 px)
    /// not at all; a lower angle crowds it more.
    #[test]
    fn a_carpet_s_light_dims_where_the_carpet_crowds() {
        assert_eq!(twin::carpet(0.0, 0.01, 1.0), 1.0);
        assert_eq!(twin::carpet(40.0, 1.0, 1.0), 1.0);
        assert!((twin::carpet(40.0, CARPET_PX / 80.0, 1.0) - 0.25).abs() < 1e-9);
        assert!(twin::carpet(40.0, 0.2, 0.2) < twin::carpet(40.0, 0.2, 1.0));
        assert_eq!(twin::carpet(40.0, 0.2, 0.0), twin::carpet(40.0, 0.2, CARPET_GRAZING));
        let Some(gpu) = gpu() else { return };
        let size = [120.0, 100.0];
        let middle = |image: &Image| image.pixel(size[0] as u32 / 2, size[1] as u32 / 2);
        let shot = |zoom: f64, spread: f64| {
            let scene = SceneInput::new(view(ARLANDA, zoom, 0.0, 0.0), size, 1.0, Basemap::Dark);
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let mut light = Instance::new([0.0; 3], [255, 238, 208], 2.4, 1.0).pixels(1.8, 7.0);
            if spread > 0.0 {
                light = light.carpet(spread);
            }
            let init = renderer.init(&gpu);
            renderer.add_layer(Box::new(Lights::new(&init, ARLANDA, vec![([ARLANDA[0], ARLANDA[1], 0.0], light)], Some(plain(0.0)))));
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            let pixels_a_metre = renderer.view().viewport.distance_scales.units_per_meter[2] * renderer.view().viewport.scale;
            (image, pixels_a_metre)
        };
        let (far, far_px) = shot(11.0, 40.0);
        let (far_plain, _) = shot(11.0, 0.0);
        let (near, _) = shot(15.0, 40.0);
        let (near_plain, _) = shot(15.0, 0.0);
        let lit = |image: &Image| f64::from(middle(image)[0]) - f64::from(image.pixel(2, 2)[0]);
        let share = twin::carpet(40.0, far_px, 1.0);
        eprintln!("40 m: {:.2} px at zoom 11: {share:.3} of it; {:.1} -> {:.1}", 40.0 * far_px, lit(&far_plain), lit(&far));
        assert!(share < 0.3 && share > 0.02);
        assert!(lit(&far) < 0.5 * lit(&far_plain) && lit(&far) > 0.0, "{} {}", lit(&far), lit(&far_plain));
        assert_eq!(near.rgba, near_plain.rgba, "near: whole");
    }


    /// A flashing light: on when its share of the period is on at the local clock, gone a half
    /// period later; and while it may flash, the map asks for a frame at its next edge (the frame
    /// loop sleeps in between), but not by day for night lights, nor for steady ones. (This
    /// pinned `animating` while a light flashed, a frame at every vsync; it pins the next frame's
    /// time now: S3 of b2's review.)
    #[test]
    fn a_flashing_light_blinks_by_the_clock_and_keeps_the_map_animating() {
        let Some(gpu) = gpu() else { return };
        let v = view(ARLANDA, 16.0, 0.0, 0.0);
        let size = [120.0, 100.0];
        let shot = |now: f64, flash: bool| {
            let mut scene = SceneInput::new(v, size, 1.0, Basemap::Dark);
            scene.local_now_ms = now;
            scene.sky = crate::layers::sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let mut light = Instance::new([0.0; 3], [255, 40, 30], 6.0, 1.2);
            if flash {
                light = light.flashing(1.0, 0.0, 0.5);
            }
            let init = renderer.init(&gpu);
            renderer.add_layer(Box::new(Lights::new(&init, ARLANDA, vec![([ARLANDA[0], ARLANDA[1], 0.0], light)], None)));
            let image: Image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            (image.pixel(60, 50), image.pixel(2, 2), renderer.next_frame_ms(now), renderer.animating())
        };
        // the night's clock at a whole second, a quarter in, and three quarters in
        let whole = (NIGHT / 1000.0).floor() * 1000.0;
        let (on, background, next, animating) = shot(whole + 250.0, true);
        assert!(on[0] >= 250 && on[0] > background[0] + 100, "{on:?} on {background:?}");
        let near = |next: Option<f64>, want: f64| next.is_some_and(|t| (t - want).abs() < 1e-3);
        assert!(near(next, whole + 501.0), "a frame as it goes off: {next:?}");
        assert!(!animating, "not every frame");
        let (off, background, next, _) = shot(whole + 750.0, true);
        assert_eq!(off, background);
        assert!(near(next, whole + 1001.0), "a frame as it comes on again: {next:?}");
        // steady: lit, nothing to animate
        let (steady, _, next, _) = shot(whole + 750.0, false);
        assert!(steady[0] >= 250);
        assert_eq!(next, None);
        // a night light by day: off, nothing to animate
        let (day, background, next, _) = shot(NOON, true);
        assert_eq!(day, background);
        assert_eq!(next, None);
    }

    /// A depth-writing grey solid in an [`Anchor`]'s frame (a floor as the 3D terrain is, a wall
    /// as a building is): triangles of local positions.
    struct Solid {
        pipeline: wgpu::RenderPipeline,
        vertices: wgpu::Buffer,
        count: u32,
        anchor: Anchor,
        slot: Option<FrameSlot>,
    }

    const SOLID: &str = "//!include lib/project.wgsl
@vertex
fn vs(@location(0) local: vec3<f32>) -> @builtin(position) vec4<f32> {
    return project_local(local).clip;
}

@fragment
fn fs() -> @location(0) vec4<f32> {
    return vec4<f32>(60.0 / 255.0, 60.0 / 255.0, 60.0 / 255.0, 1.0);
}
";

    impl Solid {
        fn new(init: &Init<'_>, anchor: Anchor, triangles: &[[f32; 3]]) -> Self {
            let device = &init.gpu.device;
            let module = shaders::module(device, "solid", SOLID);
            let pipeline = crate::pipelines::build(
                init,
                &Desc {
                    label: "solid",
                    module: &module,
                    vertex_entry: "vs",
                    fragment_entry: "fs",
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                    })],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    state: DrawState::NO_CULL,
                    groups: &[],
                },
            );
            let vertices = wgpu::util::DeviceExt::create_buffer_init(
                device,
                &wgpu::util::BufferInitDescriptor { label: Some("solid"), contents: bytemuck::cast_slice(triangles), usage: wgpu::BufferUsages::VERTEX },
            );
            Solid { pipeline, vertices, count: triangles.len() as u32, anchor, slot: None }
        }
    }

    impl Layer for Solid {
        fn name(&self) -> &'static str {
            "solid"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            if let Some(slot) = self.slot {
                pass.set_pipeline(&self.pipeline);
                cx.bind_frame(pass, slot);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.draw(0..self.count, 0..1);
            }
        }
    }

    /// `[lon, lat]` `east` and `north` metres from `at`.
    pub(crate) fn offset(at: [f64; 2], east: f64, north: f64) -> [f64; 2] {
        [at[0] + east / (111_320.0 * at[1].to_radians().cos()), at[1] + north / 110_540.0]
    }

    /// Lights on a ground that writes the depth, as the 3D terrain does, seen at 60°: a light just
    /// over it glows whole (the ground nearer the camera, below it on the screen, does not cut the
    /// lower half of its glow, as it would at the light's own depth); a light behind a wall is
    /// hidden by it.
    #[test]
    fn a_light_on_a_solid_ground_glows_whole_and_a_wall_hides_one() {
        let Some(gpu) = gpu() else { return };
        let v = view(ARLANDA, 17.0, 60.0, 0.0);
        let size = [240.0, 200.0];
        let scene = SceneInput::new(v, size, 1.0, Basemap::Dark);
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let init = renderer.init(&gpu);
        let anchor = Anchor::at(ARLANDA);
        let at = |east: f64, north: f64, h: f64| anchor.local(offset(ARLANDA, east, north), h);
        // the floor, 600 m square; a wall 40 m wide and 15 m tall 40 m north, facing the camera
        let (a, b, c, d) = (at(-300.0, -300.0, 0.0), at(300.0, -300.0, 0.0), at(300.0, 300.0, 0.0), at(-300.0, 300.0, 0.0));
        let (e, f, g, h) = (at(-20.0, 40.0, 0.0), at(20.0, 40.0, 0.0), at(20.0, 40.0, 15.0), at(-20.0, 40.0, 15.0));
        let solid = Solid::new(&init, anchor, &[a, b, c, a, c, d, e, f, g, e, g, h]);
        let light = Instance::new([0.0; 3], [255, 236, 200], 3.0, 1.0).pixels(3.0, 30.0);
        let open = (0.0, 0.0, 0.5);
        let hidden = (0.0, 60.0, 1.0);
        let lights = [open, hidden].map(|(e, n, h)| {
            let [lon, lat] = offset(ARLANDA, e, n);
            ([lon, lat, h], light)
        });
        let lit = Lights::new(&init, ARLANDA, lights.to_vec(), Some(plain(0.0)));
        renderer.add_layer(Box::new(solid));
        renderer.add_layer(Box::new(lit));
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("b2-glow-depth.png")).expect("png");
        let vp = &renderer.view().viewport;
        let screen = |[lon, lat, h]: [f64; 3]| {
            let [x, y, _] = vp.world_to_pixels(vp.project_position([lon, lat, h]));
            (x, y)
        };
        let floor = [60, 60, 60, 255];
        let (x, y) = screen(lights[0].0);
        // the glow's middle, by its light, near where the CPU puts it
        let (mut sum, mut mx, mut my) = (0.0, 0.0, 0.0);
        for py in (y as i64 - 20)..(y as i64 + 20) {
            for px in (x as i64 - 20)..(x as i64 + 20) {
                let added = f64::from(image.pixel(px as u32, py as u32)[0]) - f64::from(floor[0]);
                sum += added;
                mx += added * (px as f64 + 0.5);
                my += added * (py as f64 + 0.5);
            }
        }
        let (gx, gy) = (mx / sum, my / sum);
        eprintln!("the glow's middle ({gx:.2}, {gy:.2}), the light's ({x:.2}, {y:.2})");
        assert!((gx - x).abs() < 1.5 && (gy - y).abs() < 1.5);
        let centre = image.pixel(gx as u32, gy as u32);
        assert!(centre[..3].iter().all(|&c| c >= 250), "{centre:?}");
        // the glow's light 2 to 12 px above its middle and below it (a row's light, interpolated
        // between rows), and left and right of it: as much each way
        let added = |px: i64, py: i64| f64::from(image.pixel(px as u32, py as u32)[0]) - f64::from(floor[0]);
        let row = |yf: f64| {
            let (r, f) = ((yf - 0.5).floor(), (yf - 0.5).fract());
            (-12..=12).map(|dx| added(gx as i64 + dx, r as i64) * (1.0 - f) + added(gx as i64 + dx, r as i64 + 1) * f).sum::<f64>()
        };
        let column = |xf: f64| {
            let (c, f) = ((xf - 0.5).floor(), (xf - 0.5).fract());
            (-12..=12).map(|dy| added(c as i64, gy as i64 + dy) * (1.0 - f) + added(c as i64 + 1, gy as i64 + dy) * f).sum::<f64>()
        };
        let (mut above, mut below, mut left, mut right) = (0.0, 0.0, 0.0, 0.0);
        for k in 2..=12 {
            above += row(gy - f64::from(k));
            below += row(gy + f64::from(k));
            left += column(gx - f64::from(k));
            right += column(gx + f64::from(k));
        }
        eprintln!("the glow's light: above {above:.0}, below {below:.0}, left {left:.0}, right {right:.0}");
        assert!(above > 500.0, "{above}");
        assert!((below / above - 1.0).abs() < 0.1 && (right / left - 1.0).abs() < 0.1, "{above} {below} {left} {right}");
        // behind the wall: the wall
        let (x, y) = screen(lights[1].0);
        for (dx, dy) in [(-2.0, -2.0), (0.0, 0.0), (2.0, 2.0), (-2.0, 2.0), (2.0, -2.0)] {
            assert_eq!(image.pixel((x + dx) as u32, (y + dy) as u32), floor);
        }
    }

    /// Lights away from their anchor land where the CPU projects them: 150 m north, east and
    /// south-west of it, seen from above and at 60° (and turned 30°), each glow's middle (by its
    /// light) within 1.5 px of `world_to_pixels(project_position(..))`. Seen without a turn, each
    /// glow along its row is its twin's at the radius its own depth gives (pixels a metre measured
    /// at the light: a metre east of it, at its depth): far lights smaller, near ones larger.
    #[test]
    fn lights_off_the_anchor_land_where_the_cpu_puts_them_and_size_by_their_depth() {
        let Some(gpu) = gpu() else { return };
        let size = [360.0, 300.0];
        let colour = [255, 236, 200];
        let light = Instance::new([0.0; 3], colour, 10.0, 1.0).pixels(2.5, 60.0);
        let places = [(0.0, 150.0), (150.0, 0.0), (-106.0, -106.0)].map(|(e, n)| {
            let [lon, lat] = offset(ARLANDA, e, n);
            [lon, lat, 2.0]
        });
        for (pitch, bearing) in [(0.0, 0.0), (60.0, 0.0), (60.0, 30.0)] {
            let scene = SceneInput::new(view(ARLANDA, 14.5, pitch, bearing), size, 1.0, Basemap::Dark);
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let init = renderer.init(&gpu);
            let lights = places.iter().map(|&p| (p, light)).collect();
            renderer.add_layer(Box::new(Lights::new(&init, ARLANDA, lights, Some(plain(0.0)))));
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            image.save_png(&shots_dir().join(format!("b2-glow-places-{pitch}-{bearing}.png"))).expect("png");
            let vp = &renderer.view().viewport;
            let screen = |[lon, lat, h]: [f64; 3]| {
                let [x, y, _] = vp.world_to_pixels(vp.project_position([lon, lat, h]));
                [x, y]
            };
            for place in places {
                let [x, y] = screen(place);
                // a metre east of it at its depth (east is across the screen without a turn)
                let [xe, ye] = screen([place[0] + 1.0 / (111_320.0 * place[1].to_radians().cos()), place[1], place[2]]);
                let pixels_a_metre = (xe - x).hypot(ye - y);
                let radius = twin::radius(10.0, pixels_a_metre, [2.5, 60.0]);
                eprintln!("pitch {pitch} bearing {bearing}: {place:?} at ({x:.2}, {y:.2}), {pixels_a_metre:.3} px a metre");
                let background = image.pixel((x - radius - 4.0) as u32, y as u32);
                let reach = (radius + 2.0) as i64;
                let (mut sum, mut mx, mut my) = (0.0, 0.0, 0.0);
                for py in (y as i64 - reach)..=(y as i64 + reach) {
                    for px in (x as i64 - reach)..=(x as i64 + reach) {
                        let added = (f64::from(image.pixel(px as u32, py as u32)[0]) - f64::from(background[0])).max(0.0);
                        sum += added;
                        mx += added * (px as f64 + 0.5);
                        my += added * (py as f64 + 0.5);
                    }
                }
                let (gx, gy) = (mx / sum, my / sum);
                eprintln!("pitch {pitch} bearing {bearing}: light at ({x:.2}, {y:.2}), glow at ({gx:.2}, {gy:.2}), radius {radius:.2} px");
                assert!((gx - x).abs() < 1.5 && (gy - y).abs() < 1.5, "pitch {pitch} bearing {bearing}: ({gx}, {gy}) against ({x}, {y})");
                if bearing != 0.0 {
                    continue;
                }
                // along its row: its twin's at its radius, nothing past it
                let light = colour.map(|c| f64::from(c) / 255.0);
                let row = y.floor() as u32;
                let mut worst = 0.0f64;
                for px in (x - radius - 4.0) as u32..=(x + radius + 4.0) as u32 {
                    let r = (f64::from(px) + 0.5 - x).hypot(f64::from(row) + 0.5 - y);
                    let got = image.pixel(px, row);
                    if r >= radius + 1.5 {
                        assert_eq!(got, background, "pitch {pitch}: ({px}, {row}) {r:.1} px out of {radius:.1}");
                    } else if r <= radius - 1.5 {
                        let want = twin::pixel(light, r, radius);
                        for c in 0..3 {
                            worst = worst.max((f64::from(got[c]) - (f64::from(background[c]) + 255.0 * want[c]).min(255.0)).abs());
                        }
                    }
                }
                assert!(worst <= 6.0, "pitch {pitch}: worst {worst} levels at radius {radius}");
            }
        }
    }

    /// A far light behind a wall stays hidden: seen from about 3 km at 70°, a light (3 m, held at
    /// its least size, 5 px: some 17 m on the ground there) 30 m behind a 15 m wall draws nothing
    /// over the wall's face (the old pull, all corners by its radius in metres over the grazing
    /// angle's sine, about 50 m, drew its glow over it), while the same light with no wall in front
    /// glows.
    #[test]
    fn a_far_light_behind_a_wall_stays_hidden() {
        let Some(gpu) = gpu() else { return };
        // (the camera 1.5 heights of the canvas from the middle: 600 px at 0.29 px a metre)
        let v = view(ARLANDA, 13.5, 70.0, 0.0);
        let size = [400.0, 600.0];
        let scene = SceneInput::new(v, size, 1.0, Basemap::Dark);
        let anchor = Anchor::at(ARLANDA);
        let at = |east: f64, north: f64, h: f64| anchor.local(offset(ARLANDA, east, north), h);
        // the floor, 3 km square; the wall 100 m wide and 15 m tall across the middle
        let (a, b, c, d) = (at(-1500.0, -1500.0, 0.0), at(1500.0, -1500.0, 0.0), at(1500.0, 1500.0, 0.0), at(-1500.0, 1500.0, 0.0));
        let (e, f, g, h) = (at(-50.0, 0.0, 0.0), at(50.0, 0.0, 0.0), at(50.0, 0.0, 15.0), at(-50.0, 0.0, 15.0));
        let triangles = [a, b, c, a, c, d, e, f, g, e, g, h];
        let hidden = { let [lon, lat] = offset(ARLANDA, 0.0, 30.0); [lon, lat, 1.0] };
        let open = { let [lon, lat] = offset(ARLANDA, 200.0, 30.0); [lon, lat, 1.0] };
        let light = Instance::new([0.0; 3], [255, 236, 200], 3.0, 1.0);
        let shot = |lights: Vec<([f64; 3], Instance)>| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let init = renderer.init(&gpu);
            let solid = Solid::new(&init, anchor, &triangles);
            let lights = Lights::new(&init, ARLANDA, lights, Some(plain(0.0)));
            renderer.add_layer(Box::new(solid));
            renderer.add_layer(Box::new(lights));
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            let vp = renderer.view().viewport.clone();
            (image, vp)
        };
        let (bare, vp) = shot(Vec::new());
        let (lit, _) = shot(vec![(hidden, light), (open, light)]);
        lit.save_png(&shots_dir().join("b2-glow-far-wall.png")).expect("png");
        let screen = |[lon, lat, h]: [f64; 3]| {
            let [x, y, _] = vp.world_to_pixels(vp.project_position([lon, lat, h]));
            [x, y]
        };
        let [x, y] = screen(hidden);
        let [lon, lat] = offset(ARLANDA, 0.0, 0.0);
        let top = screen([lon, lat, 15.0])[1];
        let base = screen([lon, lat, 0.0])[1];
        eprintln!("the light at ({x:.1}, {y:.1}); the wall from {top:.1} to {base:.1} px down");
        assert!(top < y - 0.5 && base > y + 2.0, "the light is behind the wall's face");
        let distance = rustradar_scene::camera::camera_distance_m(v.zoom, v.latitude, size[1]);
        eprintln!("seen from {distance:.0} m");
        assert!((2500.0..3500.0).contains(&distance), "{distance}");
        // the wall's face round the light, as with no light at all
        for py in (top.ceil() as u32 + 1)..(base.floor() as u32) {
            for px in (x as u32 - 6)..=(x as u32 + 6) {
                assert_eq!(lit.pixel(px, py), bare.pixel(px, py), "({px}, {py}) on the wall");
            }
        }
        // the open one glows
        let [ox, oy] = screen(open);
        let core = lit.pixel(ox as u32, oy as u32);
        assert!(core[..3].iter().all(|&c| c >= 200), "{core:?}");
    }

    /// The debug view: a field of lights over Arlanda at night on the realistic map (V4, the
    /// committed fixtures, with the bloom), in rows of colours and sizes, some flashing, some up on
    /// 20 m masts; saved to `target/shots/b2-glow-arlanda-night.png` to look at. Lights in the field
    /// show; the map animates for the flashing ones.
    #[test]
    fn a_field_of_lights_over_arlanda_at_night() {
        let Some(gpu) = gpu() else { return };
        let fixtures = std::sync::Arc::new(crate::io::DirTiles::fixtures());
        // V4
        let v = view(ARLANDA, 13.5, 45.0, 30.0);
        let size = [900.0, 600.0];
        let mut scene = SceneInput::new(v, size, 1.0, Basemap::Realistic);
        scene.local_now_ms = NIGHT;
        scene.feed_now_ms = NIGHT;
        scene.earth = crate::layers::earth::Input::SHOWN;
        scene.sky = crate::layers::sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = crate::layers::ground::Input::SHOWN;
        scene.buildings = crate::layers::buildings::Input { shown: true };
        scene.post.bloom = true;
        let colours: [[u8; 3]; 5] = [[255, 236, 200], [255, 171, 84], [64, 255, 140], [70, 110, 255], [255, 60, 40]];
        let mut lights = Vec::new();
        // rows 250 m apart, lights 60 m apart along them
        for (row, colour) in colours.iter().enumerate() {
            for i in 0..30 {
                let east = -900.0 + 60.0 * f64::from(i);
                let north = -500.0 + 250.0 * row as f64;
                let lon = v.longitude + east / (111_320.0 * v.latitude.to_radians().cos());
                let lat = v.latitude + north / 110_540.0;
                let mut light = Instance::new([0.0; 3], *colour, 4.0 + row as f64, 1.0);
                if row == 4 && i % 3 == 0 {
                    light = light.flashing(1.0, f64::from(i) / 30.0, 0.5);
                }
                let h = if row == 1 { 20.0 } else { 1.0 };
                lights.push(([lon, lat, h], light));
            }
        }
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures, None);
        let init = renderer.init(&gpu);
        let count = lights.len();
        renderer.add_layer(Box::new(Lights::new(&init, [v.longitude, v.latitude], lights, None)));
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("b2-glow-arlanda-night.png")).expect("png");
        let next = renderer.next_frame_ms(NIGHT).expect("a light flashes");
        assert!(next > NIGHT && next <= NIGHT + 1001.0, "{next}");
        let bright = image.rgba.chunks_exact(4).filter(|p| p[0].max(p[1]).max(p[2]) > 200).count();
        eprintln!("{count} lights, {bright} bright pixels");
        assert!(bright > count, "{bright}");
    }

    /// Stockholm at night (V5, with its water): a grid of lamps 8 m up over the view, mirrored on
    /// the water as columns of light (some hundreds of pixels brighter), on the water alone (what
    /// they brighten was water's blue, not the land's grey, and is under a lamp on the screen: down
    /// from its glow); by day no reflection, nor any water marked: the picture is the one without.
    #[test]
    fn lights_are_mirrored_on_the_water_alone() {
        let Some(gpu) = gpu() else { return };
        let fixtures = std::sync::Arc::new(crate::io::DirTiles::fixtures());
        let v = ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch: 60.0, bearing: 20.0, position: None };
        let size = [800.0, 520.0];
        let mut lights = Vec::new();
        for i in 0..17 {
            for j in 0..13 {
                let lon = v.longitude + 0.0015 * (f64::from(i) - 8.0);
                let lat = v.latitude + 0.001 * (f64::from(j) - 4.0);
                lights.push(([lon, lat, 8.0], Instance::new([0.0; 3], [255, 200, 140], 6.0, 1.0)));
            }
        }
        let shot = |now: f64, reflect: bool, name: &str| {
            let mut scene = SceneInput::new(v, size, 1.0, Basemap::Realistic);
            scene.local_now_ms = now;
            scene.feed_now_ms = now;
            scene.earth = crate::layers::earth::Input::SHOWN;
            scene.sky = crate::layers::sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
            scene.ground = crate::layers::ground::Input::SHOWN;
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(fixtures.clone(), None);
            for layer in ["street-lights", "traffic"] {
                renderer.remove_layer(layer);
            }
            let init = renderer.init(&gpu);
            let mut layer = Lights::new(&init, [v.longitude, v.latitude], lights.clone(), None);
            layer.reflect = reflect;
            renderer.add_layer(Box::new(layer));
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            image.save_png(&shots_dir().join(name)).expect("png");
            image
        };
        let lit = shot(NIGHT, true, "b10-reflections-v5-night.png");
        let plain = shot(NIGHT, false, "b10-reflections-v5-night-none.png");
        let (mut brighter, mut on_water) = (0, 0);
        for (a, b) in lit.rgba.chunks_exact(4).zip(plain.rgba.chunks_exact(4)) {
            let sum = |p: &[u8]| p[..3].iter().map(|&c| u32::from(c)).sum::<u32>();
            if sum(a) > sum(b) + 6 {
                brighter += 1;
                // the night's water is blue over the grey of the land and the paving
                if i32::from(b[2]) > i32::from(b[0]) + 12 {
                    on_water += 1;
                }
            }
            assert!(sum(a) + 3 >= sum(b), "a reflection only adds light");
        }
        eprintln!("{brighter} pixels brighter, {on_water} of them water's");
        assert!(brighter > 400, "{brighter}");
        assert!(on_water as f64 > 0.9 * brighter as f64, "{on_water} of {brighter}");
        let day = shot(NOON, true, "b10-reflections-v5-day.png");
        let day_plain = shot(NOON, false, "b10-reflections-v5-day-none.png");
        assert!(day.rgba == day_plain.rgba, "by day nothing is mirrored");
    }

    /// A light's colour by the way it is seen from (`twin::seen`): a split light its colour towards
    /// its direction and the other away from it, half and half from straight above unless its
    /// boundary leans; a PAPI box white from above its angle, red from below, nothing from behind.
    #[test]
    fn beams_show_their_colours_by_the_way_they_are_seen() {
        use glam::DVec3;
        let (white, red) = ([1.0, 1.0, 1.0], [1.0, 0.0, 0.0]);
        let split = [0.0, -1.0, 0.0, f64::from(BEAM_SPLIT)];
        let from = |east: f64, north: f64, up: f64| DVec3::new(east, north, up).normalize();
        assert_eq!(twin::seen(white, red, split, from(0.0, -1.0, 0.5)), (white, 1.0));
        assert_eq!(twin::seen(white, red, split, from(0.0, 1.0, 0.5)), (red, 1.0));
        let (above, _) = twin::seen(white, red, split, from(0.0, 0.0, 1.0));
        assert!((above[1] - 0.5).abs() < 1e-12, "{above:?}");
        let leaning = [0.0, -1.0, -0.3, f64::from(BEAM_SPLIT)];
        assert_eq!(twin::seen(white, red, leaning, from(0.0, 0.0, 1.0)), (white, 1.0));
        assert_eq!(twin::seen(white, red, [0.0; 4], from(0.0, 1.0, 0.0)), (white, 1.0));
        // a PAPI box aimed south at 3°: white from 4° up, red from 2°, half from 3°; from behind
        // nothing, from above most of it
        let papi = [0.0, -1.0, 3f64.to_radians().tan(), f64::from(BEAM_PAPI)];
        let at = |deg: f64| from(0.0, -deg.to_radians().cos(), deg.to_radians().sin());
        assert_eq!(twin::seen(white, red, papi, at(4.0)), (white, 1.0));
        assert_eq!(twin::seen(white, red, papi, at(2.0)), (red, 1.0));
        assert!((twin::seen(white, red, papi, at(3.0)).0[1] - 0.5).abs() < 0.05);
        assert_eq!(twin::seen(white, red, papi, from(0.0, 1.0, 0.1)).1, 0.0);
        let (colour, shown) = twin::seen(white, red, papi, from(0.0, 0.0, 1.0));
        assert!(colour == white && shown > 0.5 && shown < 1.0, "{colour:?} {shown}");
        // the instance's builders (the other colour's last byte is the row's spacing: none, and
        // kept by a beam set after it)
        let i = Instance::new([0.0; 3], [255; 3], 3.0, 1.0).split([255, 0, 0], [0.0, -2.0], -0.3);
        assert_eq!((i.alt, i.beam), ([255, 0, 0, 0], [0.0, -1.0, -0.3, BEAM_SPLIT]));
        let i = Instance::new([0.0; 3], [255; 3], 3.0, 1.0).detail(14.6).split([255, 0, 0], [0.0, -2.0], -0.3);
        assert_eq!(i.alt, [255, 0, 0, 15]);
        let p = Instance::new([0.0; 3], [255; 3], 3.0, 1.0).papi([255, 0, 0], [3.0, 4.0], 0.05);
        assert_eq!(p.beam, [0.6, 0.8, 0.05, BEAM_PAPI]);
    }

    /// The beams on the GPU, seen from the south at 60°: a split light shows its colour towards
    /// the camera, another turned away its other colour; a PAPI box aimed at the camera is white
    /// seen from above its angle and red from below, one aimed away is not drawn.
    #[test]
    fn beams_on_the_gpu_show_the_colour_their_twin_does() {
        let Some(gpu) = gpu() else { return };
        let v = view(ARLANDA, 17.0, 60.0, 0.0);
        let size = [320.0, 160.0];
        let scene = SceneInput::new(v, size, 1.0, Basemap::Dark);
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let init = renderer.init(&gpu);
        let light = |colour: [u8; 3]| Instance::new([0.0; 3], colour, 3.0, 1.0).pixels(4.0, 8.0);
        let (green, red, white) = ([0, 255, 0], [255, 0, 0], [255, 255, 255]);
        let lights = [
            (-40.0, light(green).split(red, [0.0, -1.0], 0.0)),
            (-20.0, light(green).split(red, [0.0, 1.0], 0.0)),
            (0.0, light(white).papi(red, [0.0, -1.0], 0.2)),
            (20.0, light(white).papi(red, [0.0, -1.0], 2.0)),
            (40.0, light(white).papi(red, [0.0, 1.0], 0.2)),
        ];
        let places: Vec<([f64; 3], Instance)> = lights
            .iter()
            .map(|(east, i)| {
                let [lon, lat] = offset(ARLANDA, *east, 0.0);
                ([lon, lat, 0.0], *i)
            })
            .collect();
        renderer.add_layer(Box::new(Lights::new(&init, ARLANDA, places.clone(), Some(plain(0.0)))));
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("b3-glow-beams.png")).expect("png");
        let vp = &renderer.view().viewport;
        let at = |i: usize| {
            let [x, y, _] = vp.world_to_pixels(vp.project_position(places[i].0));
            image.pixel(x as u32, y as u32)
        };
        let background = image.pixel(2, 2);
        let (a, b, c, d, e) = (at(0), at(1), at(2), at(3), at(4));
        eprintln!("{a:?} {b:?} {c:?} {d:?} {e:?} on {background:?}");
        assert!(a[1] > 200 && a[0] < 100, "towards the camera: green {a:?}");
        assert!(b[0] > 200 && b[1] < 100, "away: red {b:?}");
        assert!(c[..3].iter().all(|&x| x > 200), "above its angle: white {c:?}");
        assert!(d[0] > 200 && d[1] < 100, "below its angle: red {d:?}");
        assert_eq!(e, background, "from behind: nothing");
    }
}
