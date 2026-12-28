//! The realistic map's street lamps at night: a lamp's head glowing over each lit road and its
//! light on the ground round it, made by `scene::street_lights` from the same road tiles as the
//! realistic ground and drawn as glows (`pipelines::glow`) and pools of light
//! (`shaders/lamp_pool.wgsl`).
//!
//! **When**: on the realistic basemap with its ground shown, from zoom [`LOAD_ZOOM`], fading in over
//! [`FADE_ZOOMS`] as the ground's own far lights fade out (`PrepareCx::street_lamps`), those never
//! before the lamps in view are in; while the lamps are lit: through the blue hour and at night ([`GlowStyle::NIGHT`]). By
//! day nothing is asked for, made, uploaded or drawn and the picture is the one without them.
//!
//! **Tiles**: the city ground's own selection by distance (`ground::city::ground_lod`, nothing
//! past [`MAX_DISTANCE_M`]), so the lamps stand on the roads the ground draws: Streets GL's zoom 16
//! close in (its mapped lamps too), OpenFreeMap's zooms [`street_lights::MIN_TILE_ZOOM`] to 14
//! further off, thinned the coarser they are; nothing comes from coarser tiles (no source serves
//! them, so they settle empty at once). A coarser tile stands in for finer ones until they are all
//! in, never with them. Each tile is decoded into its lamps on the worker pool and uploaded within
//! the frame's upload budget (its glows' and pools' instance buffers).
//!
//! **Drawn** after the trees, so walls and trees in front hide a lamp and its pool (both test the
//! depth without writing it); the glows are lit as the airfield lights' are. A lamp stands on the
//! 3D terrain's ground (`Drape::Part`: its glow raised on the CPU by the ground under its tile,
//! [`Footing`], again when that changes: written over its buffers, a few tiles a frame within the
//! frame's upload budget); its pool is a flat part, drawn into the terrain's covers while the
//! terrain is shown and in the map pass otherwise.
//!
//! **Light**: near, a lamp is a bright point with a halo; its light on the ground an ellipse along
//! its road ([`pool_of`]), long enough that a road's lamps light it as a strip with brighter
//! patches under the lamps, not a row of round spots. Far off, the lamps are a carpet
//! (`Instance::carpet`, by each lamp's spread over the ground): as they crowd on the screen each
//! dims, so a far town is an amber carpet of points, not a white glare. Through the blue hour the
//! lamps are on but tell less against the evening ([`lamp_gain`], [`pool_gain`]).

use rustradar_core::geo::Basemap;
use rustradar_core::num::{clamp01, smoothstep};
use rustradar_scene::lod::{Lod, TILE_SIZE};
use rustradar_scene::street_lights::{self, Lamp};
use rustradar_scene::streets_gl::SGL_ZOOM;

use super::ground::city::ground_lod;
use super::terrain::ground::Footing;
use super::{DrawCx, Drape, Init, Layer, LodSelect, PrepareCx, Refinement, Source, TileIndex, TileSet, TileSetOptions};
use crate::frame::FrameSlot;
use crate::io;
use crate::layers::vector_map::MAX_REQUESTS;
use crate::pipelines::glow::{self, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build_blended};
use crate::shaders;

/// `shaders/lamp_pool.wgsl`.
pub const POOL_SHADER: &str = include_str!("../shaders/lamp_pool.wgsl");

/// No lamps are drawn further than this from the camera, metres (the ground goes on to 80 km).
pub const MAX_DISTANCE_M: f64 = 40_000.0;

/// A lamp's glow: its radius as a share of its head's height and [`GLOW_BASE_M`] more (a
/// motorway's tall lamp hardly bigger than a side street's), and the least and most it is on the
/// screen, CSS pixels (near, a residential street's lamp is a bright point with a halo some 20 px
/// round).
pub const GLOW_PER_HEAD: f64 = 0.45;
pub const GLOW_BASE_M: f64 = 3.0;
pub const GLOW_PIXELS: [f64; 2] = [1.6, 20.0];
/// How much brighter a lamp's glow is than its intensity says (its halo tells round its white
/// core near, as a street lamp's does).
pub const GLOW_GAIN: f64 = 1.25;
/// A pool of light: its half-width across the road as a share of the lamp's head's height, its
/// half-length along the road as a share of the lamp's spacing (but at least its half-width and
/// at most [`POOL_LONG`] of it), and how bright its middle is against the lamp's colour: a high
/// lamp's light spread wider is dimmer ([`POOL_HIGH_M`]: from a head this high).
pub const POOL_PER_HEAD: f64 = 1.4;
pub const POOL_ALONG: f64 = 0.8;
pub const POOL_LONG: f64 = 2.4;
pub const POOL_STRENGTH: f64 = 0.26;
pub const POOL_HIGH_M: f64 = 8.0;
/// `lamp_pool.wgsl`'s `POOL_PX`, `POOL_FALLOFF` and `POOL_LIFT_M`.
pub const POOL_PX: [f64; 2] = [2.0, 6.0];
pub const POOL_FALLOFF: f64 = 0.6;
pub const POOL_LIFT_M: f64 = 0.3;

/// The zoom the lamps load from, and the zooms they take the place of the ground's own far lights
/// over.
pub const LOAD_ZOOM: f64 = 11.2;
pub const FADE_ZOOMS: [f64; 2] = [11.5, 12.3];
/// How long lamps that came in late take to, ms.
const EASE_MS: f64 = 700.0;

/// The lamps' tiles by distance: the city ground's, but nothing past [`MAX_DISTANCE_M`].
pub fn lamp_lod() -> Lod {
    Lod { max_distance: MAX_DISTANCE_M, ..ground_lod() }
}

/// Where the lamps' tiles come from: OpenFreeMap's from [`street_lights::MIN_TILE_ZOOM`] to 14,
/// Streets GL's at its zoom; no source for coarser tiles (they settle empty).
pub fn sources() -> Vec<Source> {
    let omt: Vec<u32> = (street_lights::MIN_TILE_ZOOM..=14).collect();
    vec![Source::at(io::OPENFREEMAP, omt), Source::at(io::STREETS_GL, vec![SGL_ZOOM])]
}

/// A tile's lamps, and whether the tile has water they may be mirrored on
/// (`scene::tess::ground::has_water`).
pub struct Decoded {
    pub lamps: Vec<Lamp>,
    pub water: bool,
}

impl crate::tiles::ByteSize for Decoded {
    fn byte_size(&self) -> usize {
        crate::tiles::ByteSize::byte_size(&self.lamps)
    }
}

/// The decode step, on the worker pool: a tile's lamps (none: nothing to draw).
pub fn decode(tile: TileIndex, bytes: &[u8]) -> Option<Decoded> {
    let lamps = street_lights::decode(street_lights::TileIndex { x: tile.x, y: tile.y, z: tile.z }, bytes, tile.z >= SGL_ZOOM);
    (!lamps.is_empty()).then(|| Decoded { lamps, water: rustradar_scene::tess::ground::has_water(bytes) })
}

/// How much of the blue hour the lamps and their pools of light show: the lamps are on through it
/// (from when [`GlowStyle::lit`] is), but they tell less against the evening's sky than the
/// airfield's lights do, and their light on the ground hardly at all.
pub const LAMP_TWILIGHT: f64 = 0.4;
pub const POOL_TWILIGHT: f64 = 0.15;

/// How bright the lamps are under `look`: at night, less in the blue hour, none by day.
pub fn lamp_gain(look: &crate::look::Look) -> f64 {
    clamp01(look.night + LAMP_TWILIGHT * look.twilight)
}

/// How bright the pools are under `look`: at night, and a little in the blue hour.
pub fn pool_gain(look: &crate::look::Look) -> f64 {
    clamp01(look.night + POOL_TWILIGHT * look.twilight)
}

/// `lamp_pool.wgsl`'s `Pool`: a lamp's light on the ground.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Pool {
    /// The middle of its light: the tile's units (east, south) and metres up.
    pub position: [f32; 3],
    /// Its half-width across its road in the tile's units.
    pub radius: f32,
    /// Its half-length along its road: the way along (east, south) in the tile's units.
    pub along: [f32; 2],
    /// Its colour (sRGB bytes; the last not read).
    pub colour: [u8; 4],
    /// How bright its middle is, against the colour.
    pub strength: f32,
    /// Its half-width in metres.
    pub radius_m: f32,
}

impl Pool {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Pool>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x2, 3 => Unorm8x4, 4 => Float32, 5 => Float32],
    };
}

/// A lamp as a glow, the ground under its road `ground_m` up.
pub fn glow_of(lamp: &Lamp, ground_m: f64) -> Instance {
    let [u, v] = lamp.at;
    let h = ground_m + lamp.base_m + lamp.head_m;
    Instance::new([u as f32, v as f32, h as f32], lamp.kind.colour(), GLOW_PER_HEAD * lamp.head_m + GLOW_BASE_M, GLOW_GAIN * lamp.intensity)


        .pixels(GLOW_PIXELS[0], GLOW_PIXELS[1])
        .detail(lamp.spacing_m)
        .carpet(lamp.spread_m)
}

/// A lamp's pool of light in a tile `size_m` across, its road `ground_m` up: an ellipse along its
/// road (round for a mapped lamp, whose road is not known).
pub fn pool_of(lamp: &Lamp, size_m: f64, ground_m: f64) -> Pool {
    let [u, v] = lamp.pool_at;
    let [r, g, b] = lamp.kind.colour();
    let radius_m = POOL_PER_HEAD * lamp.head_m;
    let long_m = (POOL_ALONG * lamp.spacing_m).clamp(radius_m, POOL_LONG * radius_m);
    let way = lamp.along[0].hypot(lamp.along[1]);
    let along = if way > 1e-9 { lamp.along.map(|a| a / way * long_m / size_m) } else { [radius_m / size_m, 0.0] };
    Pool {
        position: [u as f32, v as f32, (ground_m + lamp.base_m) as f32],
        radius: (radius_m / size_m) as f32,
        along: along.map(|a| a as f32),
        colour: [r, g, b, 255],
        strength: (POOL_STRENGTH * lamp.intensity.min(1.5) * (POOL_HIGH_M / lamp.head_m).min(1.0)) as f32,
        radius_m: radius_m as f32,
    }
}


/// `lamp_pool.wgsl` in f64.
pub mod twin {
    use super::{POOL_FALLOFF, POOL_PX};

    /// A pool's light at `r` of its radius from its middle (0 to 1).
    pub fn pool(r: f64) -> f64 {
        let r2 = r * r;
        if r2 >= 1.0 {
            return 0.0;
        }
        (1.0 - r2).powi(2) * (-POOL_FALLOFF * r2).exp()
    }

    /// How much of a pool `pixels` CSS pixels round shows.
    pub fn shown(pixels: f64) -> f64 {
        let t = ((pixels - POOL_PX[0]) / (POOL_PX[1] - POOL_PX[0])).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// A tile's lamps on the GPU, standing on the ground of its [`Footing`].
pub struct TileLamps {
    lamps: Vec<Lamp>,
    /// Whether its tile has water (its lamps' reflections are drawn only then).
    water: bool,
    glows: Option<wgpu::Buffer>,
    pools: Option<wgpu::Buffer>,
    stood_on: Option<Footing>,
}

impl TileLamps {
    /// How many lamps it has.
    pub fn len(&self) -> usize {
        self.lamps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lamps.is_empty()
    }

    /// Its lamps.
    pub fn lamps(&self) -> &[Lamp] {
        &self.lamps
    }

    /// The bytes its buffers hold.
    fn bytes(&self) -> usize {
        self.lamps.len() * (size_of::<Instance>() + size_of::<Pool>())
    }

    /// Stands the lamps of `tile` on `footing` (the ground under it, none: the sea's level): made
    /// in `scratch` and written over its buffers (made the first time).
    fn stand(&mut self, gpu: &crate::gpu::Gpu, tile: TileIndex, footing: Footing, scratch: &mut Scratch) {
        let size_m = rustradar_scene::bridges::metres_per_unit(rustradar_scene::bridges::TileIndex { x: tile.x, y: tile.y, z: tile.z });
        let ground = |at: [f64; 2]| if footing.is_empty() { 0.0 } else { footing.at(tile, at[0], at[1]) };
        scratch.glows.clear();
        scratch.glows.extend(self.lamps.iter().map(|l| glow_of(l, ground(l.at))));
        scratch.pools.clear();
        scratch.pools.extend(self.lamps.iter().map(|l| pool_of(l, size_m, ground(l.pool_at))));
        match (&self.glows, &self.pools) {
            (Some(glows), Some(pools)) => {
                gpu.queue.write_buffer(glows, 0, bytemuck::cast_slice(&scratch.glows));
                gpu.queue.write_buffer(pools, 0, bytemuck::cast_slice(&scratch.pools));
            }
            _ => {
                self.glows = Some(glow::instance_buffer(&gpu.device, "street lamps", &scratch.glows));
                self.pools = Some(wgpu::util::DeviceExt::create_buffer_init(
                    &gpu.device,
                    &wgpu::util::BufferInitDescriptor {
                        label: Some("street lamps' pools"),
                        contents: bytemuck::cast_slice(&scratch.pools),
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    },
                ));
            }
        }
        self.stood_on = Some(footing);
    }
}

/// What a tile's lamps are made in before they are written (kept from frame to frame), and this
/// frame's tiles' list.
#[derive(Default)]
struct Scratch {
    glows: Vec<Instance>,
    pools: Vec<Pool>,
    visible: Vec<TileIndex>,
}

/// The street lamps' layer.
pub struct StreetLights {
    tiles: TileSet<Decoded, TileLamps>,
    glow: Glow,
    /// The lamps' [`Params`] (no instances of its own: each tile keeps its lamps), and their pools'
    /// ([`pool_gain`]).
    lights: Sprites,
    pool_params: Sprites,
    pools: wgpu::RenderPipeline,
    /// Drawn this frame (realistic, the ground shown, near enough, the lamps lit).
    on: bool,
    /// On the flat map this frame (from further out the pools are too small to see).
    flat: bool,
    /// How far the lamps in view have come in, 0 to 1, whether they are to, and when it was worked
    /// out (the local clock).
    arrived: f64,
    arriving: bool,
    eased_ms: f64,
    /// This frame's tiles, each with its frame.
    drawn: Vec<(FrameSlot, TileIndex)>,
    /// The ground ([`super::terrain::ground::Ground::version`]) the tiles drawn were last checked
    /// against, and whether some still stand on an older one (the frame's budget ran out).
    checked: Option<u64>,
    behind: bool,
    scratch: Scratch,
}

impl StreetLights {
    /// With a glow pipeline of its own (tests).
    pub fn new(init: &Init<'_>) -> Self {
        Self::with_glow(init, Glow::new(init, "street lamps"))
    }

    /// Drawing its lamps with `glow` (the airfield lights' pipeline: one compiled for both).
    pub fn with_glow(init: &Init<'_>, glow: Glow) -> Self {
        let device = &init.gpu.device;
        let lights = Sprites::new(device, &glow, "street lamps");
        let pool_params = Sprites::new(device, &glow, "street lamps' pools");
        let module = shaders::module(device, "street lamps' pools", POOL_SHADER);
        let pools = build_blended(
            init,
            &Desc {
                label: "street lamps' pools",
                module: &module,
                vertex_entry: "vs",
                fragment_entry: "fs",
                buffers: &[Some(Pool::LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: glow::STATE,
                groups: &[glow.params_layout()],
            },
            glow::color_target(init.color_format),
        );
        let tiles = init.tile_set(
            sources(),
            LodSelect::new(lamp_lod(), TILE_SIZE).reaching(15.0),
            TileSetOptions { max_requests: MAX_REQUESTS, refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
            |tile, bytes, _cancel| Ok(decode(tile, &bytes)),
        );
        StreetLights { tiles, glow, lights, pool_params, pools, on: false, flat: false, arrived: 0.0, arriving: false, eased_ms: 0.0, drawn: Vec::new(), checked: None, behind: false, scratch: Scratch::default() }
    }

    /// The tile set (tests).
    pub fn tiles(&self) -> &TileSet<Decoded, TileLamps> {
        &self.tiles
    }

    /// This frame's tiles.
    pub fn drawn(&self) -> impl Iterator<Item = TileIndex> + '_ {
        self.drawn.iter().map(|&(_, t)| t)
    }
}

impl Layer for StreetLights {
    fn name(&self) -> &'static str {
        "street-lights"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        let scene = cx.scene;
        let zoom = cx.view.view.zoom;
        self.flat = !cx.view.is_globe();
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && (self.flat || zoom >= LOAD_ZOOM);
        let style = GlowStyle::NIGHT;
        // (by day nothing is asked for or drawn; the tiles kept stay for the evening)
        self.on = shown && style.gain(&cx.look) > 0.0;
        if !self.on {
            (self.arrived, self.arriving) = (0.0, false);
            cx.street_lamps = 0.0;
            if !shown && !self.tiles.is_empty() {
                self.tiles.clear();
            }
            return;
        }
        // (uploaded within the frame's budget, standing on the ground of the moment; stood again
        // below when the ground under a tile changes: the 3D terrain's tiles coming in)
        let ground = scene.stands_on.clone();
        let scratch = &mut self.scratch;
        let changed = cx.update_tiles(&mut self.tiles, |gpu, tile, decoded| {
            let mut t = TileLamps { lamps: decoded.lamps, water: decoded.water, glows: None, pools: None, stood_on: None };
            t.stand(gpu, tile, ground.footing(tile), scratch);
            t
        });
        let check = changed || self.behind || self.checked != Some(ground.version());
        self.checked = Some(ground.version());
        self.behind = false;
        let mut visible = std::mem::take(&mut self.scratch.visible);
        visible.clear();
        visible.extend(self.tiles.visible().map(|(t, _)| t));
        for &tile in &visible {
            if check {
                let footing = ground.footing(tile);
                if let Some(t) = self.tiles.get_mut(tile)
                    && t.stood_on.as_ref() != Some(&footing)
                {
                    // (stood again within the frame's budget, the rest the next frames)
                    if cx.budget.take(t.bytes()) {
                        t.stand(cx.gpu, tile, footing, &mut self.scratch);
                    } else {
                        self.behind = true;
                    }
                }
            }
            self.drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        // (tiles still coming in beside others are no reason to go back to the far lights)
        if self.tiles.is_loaded() {
            self.arriving = true;
        } else if visible.is_empty() {
            self.arriving = false;
        }
        self.scratch.visible = visible;
        // (a picture's clock stands still: at once)
        let step = if cx.tiles.keeps_round() { ((cx.local_now_ms - self.eased_ms) / EASE_MS).clamp(0.0, 0.1) } else { 1.0 };
        self.eased_ms = cx.local_now_ms;
        self.arrived = clamp01(self.arrived + if self.arriving { step } else { -step });
        let share = self.arrived * smoothstep((zoom - FADE_ZOOMS[0]) / (FADE_ZOOMS[1] - FADE_ZOOMS[0]));
        cx.street_lamps = share as f32;
        let params = Params { gain: (lamp_gain(&cx.look) * share) as f32, ..Params::new(&cx.look, cx.local_now_ms, &style) };
        self.lights.set_params(&cx.gpu.queue, &params);
        self.pool_params.set_params(&cx.gpu.queue, &Params { gain: pool_gain(&cx.look) as f32, ..params });
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        // (a terrain cover has their pools from the start: nothing draws it again when the lamps come in)
        if !self.on || !cx.pass.draws(self.drape()) || cx.pass == super::Pass::Map && self.lights.gain() <= 0.0 {
            return;
        }
        // the pools: flat on the ground (into the covers on the 3D terrain)
        if self.flat && cx.draws_draped() {
            pass.set_pipeline(&self.pools);
            pass.set_bind_group(glow::PARAMS_GROUP, self.pool_params.params_group(), &[]);
            for &(slot, tile) in &self.drawn {
                let Some(t) = self.tiles.get(tile) else { continue };
                let Some(pools) = &t.pools else { continue };
                cx.bind_frame(pass, slot);
                pass.set_vertex_buffer(0, pools.slice(..));
                pass.draw(0..glow::QUAD_VERTICES, 0..t.lamps.len() as u32);
            }
        }
        if cx.pass != super::Pass::Map {
            return;
        }
        // their reflections on the water at night (a tile's with water), then the lamps
        if self.lights.reflects() && cx.water {
            self.lights.bind_reflect(pass, &self.glow);
            for &(slot, tile) in &self.drawn {
                let Some(t) = self.tiles.get(tile).filter(|t| t.water) else { continue };
                let Some(glows) = &t.glows else { continue };
                Sprites::draw_bound(pass, cx, slot, glows, t.lamps.len() as u32);
            }
        }
        self.lights.bind(pass, &self.glow);
        for &(slot, tile) in &self.drawn {
            let Some(t) = self.tiles.get(tile) else { continue };
            let Some(glows) = &t.glows else { continue };
            Sprites::draw_bound(pass, cx, slot, glows, t.lamps.len() as u32);
        }
    }

    fn drape(&self) -> Drape {
        Drape::Part
    }

    fn pending(&self) -> bool {
        self.on && (self.tiles.loading() || self.behind)
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        (self.on && self.arrived != f64::from(u8::from(self.arriving))).then_some(now_ms)
    }
}

/// In the lamps' place: neither them nor the ground's far lights, which show while the lamps don't.
#[cfg(test)]
pub(crate) struct Unlit;

#[cfg(test)]
impl Layer for Unlit {
    fn name(&self) -> &'static str {
        "unlit"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        cx.street_lamps = 1.0;
    }

    fn draw(&self, _pass: &mut wgpu::RenderPass<'_>, _cx: &DrawCx<'_>) {}
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;

    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_waiting};
    use crate::io::DirTiles;
    use crate::layers::{earth, ground, sky};
    use crate::pipelines::fill::tests::{wgsl_const, wgsl_members};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;
    /// 2026-12-20 21:00 UTC: 22:00 in Stockholm.
    const NIGHT: f64 = 1_797_800_400_000.0;
    const V5: ViewState = ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch: 60.0, bearing: 20.0, position: None };
    const V5_SIZE: [f64; 2] = [1440.0, 900.0];

    fn shots_dir() -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    #[test]
    fn the_layouts_are_the_shader_s() {
        assert_eq!(size_of::<Pool>(), 36);
        let offsets: Vec<u64> = Pool::LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(offsets, [0, 12, 16, 24, 28, 32]);
        assert_eq!(wgsl_const(POOL_SHADER, "POOL_PX"), POOL_PX);
        assert_eq!(wgsl_const(POOL_SHADER, "POOL_FALLOFF"), [POOL_FALLOFF]);
        assert_eq!(wgsl_const(POOL_SHADER, "POOL_LIFT_M"), [POOL_LIFT_M]);
        assert_eq!(wgsl_const(POOL_SHADER, "AERIAL_RAMP"), [rustradar_scene::look::AERIAL_RAMP]);
        // (the pools are drawn with the glows' params)
        assert_eq!(wgsl_members(POOL_SHADER, "Params"), wgsl_members(glow::SHADER, "Params"));
    }

    /// A pool is brightest under its middle and gone at its edge; a pool a pixel round is not
    /// drawn, one of a few pixels is.
    #[test]
    fn a_pool_falls_off_to_its_edge() {
        assert_eq!(twin::pool(0.0), 1.0);
        assert_eq!(twin::pool(1.0), 0.0);
        let steps: Vec<f64> = (0..=10).map(|k| twin::pool(f64::from(k) / 10.0)).collect();
        assert!(steps.windows(2).all(|w| w[1] < w[0]), "{steps:?}");
        assert!(twin::pool(0.5) > 0.2 && twin::pool(0.8) < 0.1);
        assert_eq!(twin::shown(1.0), 0.0);
        assert_eq!(twin::shown(POOL_PX[1]), 1.0);
    }

    /// The lamps' tiles: Streets GL's close in, OpenFreeMap's from zoom 12 to 14; none coarser,
    /// none past 40 km.
    #[test]
    fn tiles_come_from_the_ground_s_sources() {
        let sources = sources();
        let serves = |z: u32| sources.iter().filter(|s| s.zooms.as_ref().is_some_and(|zs| zs.contains(&z))).map(|s| &*s.name).collect::<Vec<_>>();
        assert!(serves(11).is_empty() && serves(15).is_empty());
        assert_eq!(serves(12), [io::OPENFREEMAP]);
        assert_eq!(serves(14), [io::OPENFREEMAP]);
        assert_eq!(serves(16), [io::STREETS_GL]);
        assert_eq!(lamp_lod().levels, ground_lod().levels);
        assert_eq!(lamp_lod().max_distance, MAX_DISTANCE_M);
    }

    /// A lamp's glow stands at its head over its road (a bridge's deck too) and the ground; its
    /// pool lies on the road, a radius of its head's height over the tile's size.
    #[test]
    fn a_lamp_stands_on_its_road() {
        let lamp = Lamp {
            at: [0.25, 0.5],
            pool_at: [0.25, 0.502],
            base_m: 6.0,
            head_m: 9.0,
            kind: street_lights::LampKind::Sodium,
            intensity: 0.9,
            spacing_m: 30.0,
            along: [0.0, 1.0],
            spread_m: 40.0,
            mapped: false,
        };
        let g = glow_of(&lamp, 10.0);
        assert_eq!(g.position, [0.25, 0.5, 25.0]);
        assert_eq!(g.colour[..3], street_lights::LampKind::Sodium.colour());
        assert_eq!(g.alt[3], 30);
        assert_eq!(g.beam, [0.0, 0.0, 40.0, glow::BEAM_ALL_ROUND]);
        let p = pool_of(&lamp, 1000.0, 10.0);
        assert_eq!(p.position, [0.25, 0.502, 16.0]);
        let radius = POOL_PER_HEAD * 9.0;
        assert!((f64::from(p.radius) - radius / 1000.0).abs() < 1e-7);
        assert!((f64::from(p.strength) - POOL_STRENGTH * 0.9 * POOL_HIGH_M / 9.0).abs() < 1e-7);
        // (along the road, south: its half-length a share of its spacing, within its bounds)
        let long = (POOL_ALONG * 30.0).clamp(radius, POOL_LONG * radius);
        assert!(long > radius);
        assert_eq!(p.along[0], 0.0);
        assert!((f64::from(p.along[1]) - long / 1000.0).abs() < 1e-7);
        // a mapped lamp's is round; a low lamp's no dimmer than its intensity says
        let mapped = pool_of(&Lamp { along: [0.0; 2], head_m: 4.5, mapped: true, ..lamp }, 1000.0, 0.0);
        assert_eq!(mapped.along, [mapped.radius, 0.0]);
        assert!((f64::from(mapped.strength) - POOL_STRENGTH * 0.9).abs() < 1e-7);
    }

    /// A main road's pools run into a strip of light along it: halfway between two lamps of a
    /// motorway or of a main road the road is lit at least two fifths as much as under a lamp, and
    /// no more than under it; across the road the light is gone within its pool's half-width. A
    /// side street's lamps, further apart for their height, light pools of their own.
    #[test]
    fn a_road_s_pools_run_into_a_strip() {
        use street_lights::RoadClass;
        for class in [RoadClass::Motorway, RoadClass::Primary, RoadClass::Minor] {
            let lamp = Lamp {
                at: [0.0; 2],
                pool_at: [0.0; 2],
                base_m: 0.0,
                head_m: class.head_m(),
                kind: street_lights::LampKind::WarmLed,
                intensity: 1.0,
                spacing_m: class.spacing_m(),
                along: [1.0, 0.0],
                spread_m: 0.0,
                mapped: false,
            };
            let p = pool_of(&lamp, 1.0, 0.0);
            let (long, wide) = (f64::from(p.along[0]), f64::from(p.radius));
            let at = |x: f64, y: f64| twin::pool(((x / long).powi(2) + (y / wide).powi(2)).sqrt());
            let strip = |x: f64| at(x, 0.0) + at(x - lamp.spacing_m, 0.0) + at(x + lamp.spacing_m, 0.0);
            let (under, between) = (strip(0.0), strip(0.5 * lamp.spacing_m));
            eprintln!("{class:?}: {long:.1} m long, {wide:.1} m wide: {under:.2} under a lamp, {between:.2} between");
            if class == RoadClass::Minor {
                assert!(between < 0.2 * under, "{under} {between}");
            } else {
                assert!(between > 0.4 * under && between <= under, "{under} {between}");
            }
            assert_eq!(at(0.0, wide), 0.0);
        }
    }

    /// The lamps are dimmer in the blue hour than the airfield's lights, their pools dimmer still;
    /// all are out by day and full at night.
    #[test]
    fn the_lamps_tell_less_in_the_blue_hour() {
        let look = |night: f64, twilight: f64| crate::look::Look { night, twilight, ..crate::look::Look::default() };
        let dusk = look(0.0, 1.0);
        assert!(lamp_gain(&dusk) < GlowStyle::NIGHT.gain(&dusk) && pool_gain(&dusk) < lamp_gain(&dusk) && pool_gain(&dusk) > 0.0);
        assert_eq!((lamp_gain(&look(0.0, 0.0)), pool_gain(&look(0.0, 0.0))), (0.0, 0.0));
        assert_eq!((lamp_gain(&look(1.0, 0.0)), pool_gain(&look(1.0, 0.0))), (1.0, 1.0));
    }

    fn scene(now: f64) -> SceneInput {
        let mut scene = SceneInput::new(V5, V5_SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene
    }

    /// The layer, telling how many lamps it drew in its last frame, and of how many tiles drawn
    /// they stood on the 3D terrain's ground.
    struct Probe {
        lights: StreetLights,
        lamps: Rc<Cell<usize>>,
        on_terrain: Rc<Cell<usize>>,
        /// Whether the lamps are mirrored in the water.
        mirrored: bool,
    }

    impl Layer for Probe {
        fn name(&self) -> &'static str {
            "street-lights"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.lights.prepare(cx);
            let l = &self.lights;
            self.lamps.set(l.drawn().filter_map(|t| l.tiles().get(t)).map(TileLamps::len).sum());
            self.on_terrain.set(l.drawn().filter_map(|t| l.tiles().get(t)).filter(|t| t.stood_on.as_ref().is_some_and(|f| !f.is_empty())).count());
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.lights.draw(pass, &DrawCx { water: cx.water && self.mirrored, ..*cx });
        }

        fn drape(&self) -> Drape {
            self.lights.drape()
        }

        fn pending(&self) -> bool {
            self.lights.pending()
        }
    }

    /// V5 rendered with or without the lamps (drawn last: after the aircraft, which V5 has none
    /// of), how many lamps were drawn and whether the layer still waited.
    fn shot(now: f64, lit: bool, name: &str) -> Option<(Image, usize, bool)> {
        shot_on(scene(now), Arc::new(DirTiles::fixtures()), lit, name).map(|(image, lamps, _, pending)| (image, lamps, pending))
    }

    /// `scene` rendered from `tiles` with or without the lamps: how many lamps were drawn, of how
    /// many tiles on the 3D terrain, and whether the layer still waited.
    fn shot_on(scene: SceneInput, tiles: Arc<dyn crate::io::TileFetcher>, lit: bool, name: &str) -> Option<(Image, usize, usize, bool)> {
        shot_mirrored(scene, tiles, lit, true, name)
    }

    /// [`shot_on`], the lamps `mirrored` in the water or not.
    fn shot_mirrored(scene: SceneInput, tiles: Arc<dyn crate::io::TileFetcher>, lit: bool, mirrored: bool, name: &str) -> Option<(Image, usize, usize, bool)> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(tiles, None);
        renderer.remove_layer("street-lights");
        let lamps = Rc::new(Cell::new(0));
        let on_terrain = Rc::new(Cell::new(0));
        if lit {
            let lights = StreetLights::new(&renderer.init(&gpu));
            renderer.add_layer(Box::new(Probe { lights, lamps: lamps.clone(), on_terrain: on_terrain.clone(), mirrored }));
        } else {
            renderer.add_layer(Box::new(Unlit));
        }
        // (the lamps show once all are in, which the 3D terrain takes minutes to on a software GPU)
        let image = render_waiting(&gpu, &mut renderer, &scene, 1.0, std::time::Duration::from_secs(600)).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        let pending = renderer.pending_layers().contains(&"street-lights");
        Some((image, lamps.get(), on_terrain.get(), pending))
    }

    /// The fixtures, their 3D terrain a plateau `height_m` up.
    fn plateau(height_m: f64) -> Arc<dyn crate::io::TileFetcher> {
        let v = ((height_m + 32768.0) * 256.0).round() as u32;
        let image = image::RgbImage::from_pixel(256, 256, image::Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8]));
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).expect("a PNG");
        let dir = DirTiles::fixtures();
        Arc::new(crate::io::FnFetcher(move |source: &str, tile: TileIndex| -> crate::io::FetchResult {
            if source == io::MAPTERHORN { Ok(Some(png.clone())) } else { dir.read(source, tile) }
        }))
    }

    /// Stockholm at night on the 3D terrain at the sea's height: the lamps are mirrored in its
    /// water as they are on the flat map.
    #[test]
    fn v5_s_lamps_are_mirrored_in_the_terrain_s_water() {
        let mut night = scene(NIGHT);
        night.size = [800.0, 500.0];
        let mirrored = |terrain: bool, name: &str| {
            let mut scene = night.clone();
            scene.terrain = crate::layers::terrain::Input { shown: terrain };
            let (with, ..) = shot_mirrored(scene.clone(), plateau(0.0), true, true, name)?;
            let (without, ..) = shot_mirrored(scene, plateau(0.0), true, false, "b5-street-lights-v5-unmirrored.png")?;
            let brighter = |(a, b): &(&[u8], &[u8])| i32::from(a[0]) > i32::from(b[0]) + 8;
            Some(with.rgba.chunks_exact(4).zip(without.rgba.chunks_exact(4)).filter(brighter).count())
        };
        let Some(flat) = mirrored(false, "b5-street-lights-v5-mirrored.png") else { return };
        let terrain = mirrored(true, "b5-street-lights-v5-terrain-mirrored.png").expect("a GPU");
        eprintln!("pixels lit by reflections: {flat} flat, {terrain} on the terrain");
        assert!(flat > 200 && terrain > flat / 2 && terrain < flat * 2, "{flat} {terrain}");
    }

    /// Stockholm at night on the 3D terrain (V5 over a plateau 40 m up, the camera's target on
    /// it): the lamps stand on the terrain's ground (stood again as its tiles come in, over their
    /// buffers) and their pools are drawn into its covers: the picture warmer for them, as on the
    /// flat map, and nothing left waiting to stand.
    #[test]
    fn v5_s_lamps_stand_on_the_terrain() {
        const PLATEAU_M: f64 = 40.0;
        let tiles = plateau(PLATEAU_M);
        // (closer in and smaller than V5: the 3D terrain is slow to settle on a software GPU)
        let mut night = scene(NIGHT);
        night.view = ViewState { zoom: 16.5, pitch: 50.0, position: Some([0.0, 0.0, PLATEAU_M]), ..V5 };
        night.size = [800.0, 500.0];
        night.terrain = crate::layers::terrain::Input { shown: true };
        let Some((lit, lamps, on_terrain, pending)) = shot_on(night.clone(), tiles.clone(), true, "b5-street-lights-v5-terrain-night.png") else { return };
        let (dark, _, _, _) = shot_on(night, tiles, false, "b5-street-lights-v5-terrain-night-before.png").expect("a GPU");
        let warm = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[0] > 140 && i32::from(p[0]) > i32::from(p[2]) + 40).count();
        eprintln!("{lamps} lamps, {on_terrain} tiles on the terrain; warm pixels {} -> {}", warm(&dark), warm(&lit));
        assert!(!pending);
        assert!(lamps > 300 && on_terrain > 2, "{lamps} {on_terrain}");
        assert!(warm(&lit) > warm(&dark) + 1000, "{} -> {}", warm(&dark), warm(&lit));
    }

    /// Notes how much of the lamps shows (`PrepareCx::street_lamps`) each frame.
    struct Share(Rc<Cell<f32>>);

    impl Layer for Share {
        fn name(&self) -> &'static str {
            "lamps' share"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.0.set(cx.street_lamps);
        }

        fn draw(&self, _pass: &mut wgpu::RenderPass<'_>, _cx: &DrawCx<'_>) {}
    }

    /// In the window, zooming in past the globe: the ground's far lights stay whole until the lamps
    /// are in, then give way frame by frame, never at once; zooming back out over the switch from
    /// the flat map to the globe nothing jumps, and far out the lamps are gone.
    #[test]
    fn the_far_lights_give_way_smoothly_to_lamps_that_are_in() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), Some(Arc::new(|| ())));
        let share = Rc::new(Cell::new(0.0));
        renderer.add_layer(Box::new(Share(share.clone())));
        let mut now = NIGHT;
        let mut frame = |zoom: f64| {
            now += 16.0;
            let mut s = scene(now);
            (s.view, s.size) = (ViewState { zoom, pitch: 0.0, bearing: 0.0, ..V5 }, [800.0, 500.0]);
            renderer.update(s);
            renderer.prepare(&gpu, now);
            let waits = renderer.pending_layers().contains(&"street-lights");
            std::thread::sleep(std::time::Duration::from_millis(2));
            (share.get(), waits)
        };
        assert_eq!(frame(12.6), (0.0, true), "nothing is in yet");
        let mut last = 0.0;
        for _ in 0..2000 {
            let (share, waits) = frame(12.6);
            assert!(share == 0.0 || !waits || last > 0.0, "lamps before they are in");
            assert!((0.0..0.05).contains(&(share - last)), "{last} -> {share}");
            last = share;
            if share == 1.0 {
                break;
            }
        }
        assert_eq!(last, 1.0);
        for i in 0..=120 {
            let (share, _) = frame(12.6 - f64::from(i) * 0.01);
            assert!((0.0..0.05).contains(&(last - share)), "{last} -> {share}");
            last = share;
        }
        assert_eq!(last, 0.0);
    }

    /// Stockholm at night (V5): thousands of lamps over the streets, the picture warmer and
    /// brighter for them; at noon nothing is drawn or waited for, and the picture is the one
    /// without them, byte for byte.
    #[test]
    fn v5_s_lamps_light_the_night_and_are_off_by_day() {
        let Some((night, lamps, _)) = shot(NIGHT, true, "b5-street-lights-v5-night.png") else { return };
        let (dark, _, _) = shot(NIGHT, false, "b5-street-lights-v5-night-before.png").expect("a GPU");
        let warm = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[0] > 140 && i32::from(p[0]) > i32::from(p[2]) + 40).count();
        let luma = |img: &Image| img.rgba.chunks_exact(4).map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])).sum::<f64>() / (img.rgba.len() / 4) as f64;
        eprintln!("{lamps} lamps; warm pixels {} -> {}, mean luma {:.1} -> {:.1}", warm(&dark), warm(&night), luma(&dark), luma(&night));
        assert!(lamps > 2000, "{lamps}");
        assert!(warm(&night) > warm(&dark) + 3000, "{} -> {}", warm(&dark), warm(&night));
        assert!(luma(&night) > luma(&dark) + 0.5 && luma(&night) < luma(&dark) + 15.0);
        let (day, lamps, pending) = shot(NOON, true, "b5-street-lights-v5-day.png").expect("a GPU");
        let (plain, _, _) = shot(NOON, false, "b5-street-lights-v5-day-before.png").expect("a GPU");
        assert_eq!(lamps, 0);
        assert!(!pending);
        assert!(day.rgba == plain.rgba, "the day's picture is the one without lamps");
    }
}
