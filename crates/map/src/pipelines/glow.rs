//! The `glow` pipeline: lights seen as glows on the realistic map, at night above all (lamps,
//! airfield lights, vehicle and aircraft lights). Its shader is `shaders/glow.wgsl`, which says how
//! a light is placed, sized, depth-tested and shaded; [`twin`] is the same in f64.
//!
//! - [`Instance`]: one light, a point of a local Mercator frame ([`Anchor`]) with its height in
//!   metres (the terrain's height already in it: a layer stands its lights itself, as
//!   [`crate::layers::Drape::Offset`] layers do), its glow's radius in metres, intensity, colour,
//!   flash and the least and most it may be on the screen.
//! - [`GlowStyle`]: how bright a set of lights is by day and at night; [`Params`] is a frame's
//!   values of it on the GPU (group 2), with the clock the flashes run on and the air's haze.
//! - [`Sprites`]: a layer's lights on the GPU (an instance buffer and its [`Params`]); [`Glow`]: the
//!   pipeline, one per layer that draws lights.
//!
//! Every light is a quad of four vertices made from the vertex index (WebGPU's point lists are one
//! pixel), its light added onto the map (`One, One`: an LDR glow, as the map's own colours are
//! gamma-space bytes) and tested against the depth without writing it. A layer whose lights flash
//! keeps the frame loop going while they are lit ([`Sprites::animating`],
//! [`crate::layers::Layer::animating`]).

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::num::clamp01;
use rustradar_scene::camera::lng_lat_to_world;

use super::{Desc, build_blended};
use crate::frame::{Frame, FrameSlot, ViewFrame};
use crate::layers::{DrawCx, Init};
use crate::look::Look;
use crate::shaders;
use crate::state::DrawState;

/// `shaders/glow.wgsl`.
pub const SHADER: &str = include_str!("../shaders/glow.wgsl");

/// The bind group of the [`Params`].
pub const PARAMS_GROUP: u32 = 2;

/// A light's quad: a triangle strip of four corners made from the vertex index.
pub const QUAD_VERTICES: u32 = 4;

/// The flashes' clock wraps every this many seconds (an hour: f32 keeps a tenth of a millisecond).
pub const SECONDS_WRAP: f64 = 3600.0;

/// The least and most a light's glow is round on the screen unless it says otherwise, CSS pixels.
pub const DEFAULT_PIXELS: [f32; 2] = [3.0, 24.0];

/// How much white a light's core adds, against its brightest channel (`glow.wgsl`'s `WHITEN`).
pub const WHITEN: f64 = 0.15;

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
    /// Its flash: period (seconds, 0 for a steady light), phase (0 to 1 of the period), the share of
    /// the period it is on, and 1 for a smooth rise and fall (a rotating beacon) or 0 for a sharp one.
    pub flash: [f32; 4],
    /// The glow's radius on the screen at least and at most, CSS pixels.
    pub pixels: [f32; 2],
}

impl Instance {
    /// The instance buffer layout: position, size, intensity, colour, flash and pixels at locations
    /// 0 to 5.
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Instance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32, 2 => Float32, 3 => Unorm8x4, 4 => Float32x4, 5 => Float32x2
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
        }
    }

    /// Flashing sharply every `period` seconds, on for `duty` of it from `phase` of it.
    pub fn flashing(self, period: f64, phase: f64, duty: f64) -> Self {
        Instance { flash: [period as f32, phase as f32, duty as f32, 0.0], ..self }
    }

    /// Sweeping by every `period` seconds (a rotating beacon): rising and falling smoothly over
    /// `duty` of it from `phase` of it.
    pub fn sweeping(self, period: f64, phase: f64, duty: f64) -> Self {
        Instance { flash: [period as f32, phase as f32, duty as f32, 1.0], ..self }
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

    /// The local position of `[lon, lat]` at `h` metres (u east, v south).
    pub fn local(&self, lon_lat: [f64; 2], h: f64) -> [f32; 3] {
        let w = DVec2::from_array(lng_lat_to_world(lon_lat)) - self.world;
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
    pub pad: [f32; 3],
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
            pad: [0.0; 3],
        }
    }
}

/// The flashes' clock at the local clock `now_ms`: seconds, wrapped at [`SECONDS_WRAP`].
pub fn seconds(now_ms: f64) -> f64 {
    (now_ms / 1000.0).rem_euclid(SECONDS_WRAP)
}

/// The glow pipeline for the map pass.
pub struct Glow {
    pipeline: wgpu::RenderPipeline,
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
        Glow { pipeline, layout }
    }
}

/// A set of lights on the GPU: the instances (rewritten when they change, the buffer growing by
/// doubling) and their [`Params`] (written each frame).
pub struct Sprites {
    buffer: wgpu::Buffer,
    capacity: usize,
    count: u32,
    flashing: bool,
    params: wgpu::Buffer,
    group: wgpu::BindGroup,
    gain: f32,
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
            flashing: false,
            params,
            group,
            gain: 0.0,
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
        self.flashing = instances.iter().any(Instance::flashes);
    }

    /// This frame's [`Params`] (each frame: the clock moves).
    pub fn set_params(&mut self, queue: &wgpu::Queue, params: &Params) {
        self.gain = params.gain;
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
    }

    /// How many lights there are.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Whether some light flashes while the lights are on: the frame loop has to keep going.
    pub fn animating(&self) -> bool {
        self.flashing && self.count > 0 && self.gain > 0.0
    }

    /// Draws the lights in the frame `slot` (pushed from their [`Anchor::frame`]).
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, glow: &Glow, cx: &DrawCx<'_>, slot: FrameSlot) {
        if self.count == 0 || self.gain <= 0.0 {
            return;
        }
        pass.set_pipeline(&glow.pipeline);
        cx.bind_frame(pass, slot);
        pass.set_bind_group(PARAMS_GROUP, &self.group, &[]);
        pass.set_vertex_buffer(0, self.buffer.slice(..u64::from(self.count) * size_of::<Instance>() as u64));
        pass.draw(0..QUAD_VERTICES, 0..self.count);
    }
}

/// `glow.wgsl` in f64.
pub mod twin {
    use super::WHITEN;

    /// The glow's radius on the screen, CSS pixels: `size` metres at `pixels_a_metre`, within
    /// `[min, max]`.
    pub fn radius(size: f64, pixels_a_metre: f64, [min, max]: [f64; 2]) -> f64 {
        (size * pixels_a_metre).clamp(min, max)
    }

    /// A light held at its least size glows less: `natural` pixels against the `least`.
    pub fn far_fade(natural: f64, least: f64) -> f64 {
        (0.3 + 0.7 * natural / least.max(1e-3)).clamp(0.3, 1.0)
    }

    /// How much of the light gets through `d` metres of air with the haze's start, density and
    /// aerial perspective: the square root of `rl_clear`'s.
    pub fn clear(d: f64, [start, density, aerial]: [f64; 3]) -> f64 {
        let x = d * aerial;
        (-(d - start).max(0.0) * density - x * (0.4 + x)).exp().sqrt()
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

    /// The falloff at `r` pixels from the middle of a quad `radius` pixels round: the core alone,
    /// and the core, halo and skirt together less what they are at the edge (so 0 there).
    pub fn falloff(r: f64, radius: f64) -> (f64, f64) {
        let core = (0.08 * radius).max(0.7);
        let halo = 0.18 * radius;
        let skirt = 0.38 * radius;
        let g = |s: f64| (-0.5 * r * r / (s * s)).exp();
        let sum = |r: f64| {
            let g = |s: f64| (-0.5 * r * r / (s * s)).exp();
            g(core) + 0.35 * g(halo) + 0.1 * g(skirt)
        };
        (g(core), (sum(r) - sum(radius)).max(0.0))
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
mod tests {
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
    struct Lights {
        glow: Glow,
        sprites: Sprites,
        anchor: Anchor,
        lights: Vec<([f64; 3], Instance)>,
        params: Option<Params>,
        style: GlowStyle,
        slot: Option<FrameSlot>,
    }

    impl Lights {
        fn new(init: &Init<'_>, at: [f64; 2], lights: Vec<([f64; 3], Instance)>, params: Option<Params>) -> Self {
            let glow = Glow::new(init, "test glow");
            let sprites = Sprites::new(&init.gpu.device, &glow, "test lights");
            Lights { glow, sprites, anchor: Anchor::at(at), lights, params, style: GlowStyle::NIGHT, slot: None }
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
            let params = self.params.unwrap_or_else(|| Params::new(&cx.look, cx.local_now_ms, &self.style));
            self.sprites.set_params(&cx.gpu.queue, &params);
            self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            if let Some(slot) = self.slot {
                self.sprites.draw(pass, &self.glow, cx, slot);
            }
        }

        fn animating(&self) -> bool {
            self.sprites.animating()
        }
    }

    /// Params with no haze and a gain of 1, at the clock's `seconds`.
    fn plain(seconds: f64) -> Params {
        Params { seconds: seconds as f32, gain: 1.0, haze_start: 0.0, haze_density: 0.0, haze_aerial: 0.0, pad: [0.0; 3] }
    }

    #[test]
    fn the_layouts_are_the_shader_s() {
        assert_eq!(size_of::<Instance>(), 48);
        assert_eq!(wgsl_const(SHADER, "WHITEN"), [WHITEN]);
        let offsets: Vec<u64> = Instance::LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(offsets, [0, 12, 16, 20, 24, 40]);
        let (size, members) = wgsl_members(SHADER, "Params");
        assert_eq!(size as usize, size_of::<Params>());
        let names: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["seconds", "gain", "haze_start", "haze_density", "haze_aerial", "pad0", "pad1", "pad2"]);
        let offsets: Vec<u32> = members.iter().map(|m| m.1).collect();
        assert_eq!(offsets, [0, 4, 8, 12, 16, 20, 24, 28]);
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
        assert!((twin::far_fade(0.0, 2.5) - 0.3).abs() < 1e-12);
        // a clear night: all of it close in, less far out
        assert_eq!(twin::clear(100.0, [0.0, 0.0, 0.0]), 1.0);
        assert!(twin::clear(20_000.0, [0.0, 0.0, 2e-5]) < twin::clear(2_000.0, [0.0, 0.0, 2e-5]));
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

    /// A flashing light: on when its share of the period is on at the local clock, gone a half
    /// period later; and while it may flash, the map animates (the frame loop keeps going), but
    /// not by day for night lights, nor for steady ones.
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
            (image.pixel(60, 50), image.pixel(2, 2), renderer.animating())
        };
        // the night's clock at a whole second, a quarter in, and three quarters in
        let whole = (NIGHT / 1000.0).floor() * 1000.0;
        let (on, background, animating) = shot(whole + 250.0, true);
        assert!(on[0] >= 250 && on[0] > background[0] + 100, "{on:?} on {background:?}");
        assert!(animating);
        let (off, background, animating) = shot(whole + 750.0, true);
        assert_eq!(off, background);
        assert!(animating, "it flashes again soon");
        // steady: lit, nothing to animate
        let (steady, _, animating) = shot(whole + 750.0, false);
        assert!(steady[0] >= 250);
        assert!(!animating);
        // a night light by day: off, nothing to animate
        let (day, background, animating) = shot(NOON, true);
        assert_eq!(day, background);
        assert!(!animating);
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
    fn offset(at: [f64; 2], east: f64, north: f64) -> [f64; 2] {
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
        assert!(renderer.animating());
        let bright = image.rgba.chunks_exact(4).filter(|p| p[0].max(p[1]).max(p[2]) > 200).count();
        eprintln!("{count} lights, {bright} bright pixels");
        assert!(bright > count, "{bright}");
    }
}
