//! The realistic map's street lamps at night: a lamp's head glowing over each lit road and its
//! light on the ground round it, made by `scene::street_lights` from the same road tiles as the
//! realistic ground and drawn as glows (`pipelines::glow`) and pools of light
//! (`shaders/lamp_pool.wgsl`).
//!
//! **When**: on the realistic basemap with its ground shown, on the flat map (the city ground's
//! zooms), while the lamps are lit: through the blue hour and at night ([`GlowStyle::NIGHT`]). By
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
//! [`Footing`], again when that changes); its pool is a flat part, drawn into the terrain's covers
//! while the terrain is shown and in the map pass otherwise.

use rustradar_core::geo::Basemap;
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

/// A lamp's glow: its radius as a share of its head's height and a metre more, and the least and
/// most it is on the screen, CSS pixels.
pub const GLOW_PER_HEAD: f64 = 0.3;
pub const GLOW_PIXELS: [f64; 2] = [1.6, 12.0];
/// A pool of light: its radius as a share of the lamp's head's height, and how bright its middle
/// is against the lamp's colour.
pub const POOL_PER_HEAD: f64 = 2.2;
pub const POOL_STRENGTH: f64 = 0.3;
/// `lamp_pool.wgsl`'s `POOL_PX`, `POOL_FALLOFF` and `POOL_LIFT_M`.
pub const POOL_PX: [f64; 2] = [2.0, 6.0];
pub const POOL_FALLOFF: f64 = 2.0;
pub const POOL_LIFT_M: f64 = 0.3;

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

/// The decode step, on the worker pool: a tile's lamps (none: nothing to draw).
pub fn decode(tile: TileIndex, bytes: &[u8]) -> Option<Vec<Lamp>> {
    let lamps = street_lights::decode(street_lights::TileIndex { x: tile.x, y: tile.y, z: tile.z }, bytes, tile.z >= SGL_ZOOM);
    (!lamps.is_empty()).then_some(lamps)
}

/// How much of the blue hour the pools of light show: the lamps are on through it
/// ([`GlowStyle::lit`]), but their light on the ground hardly tells against the evening's.
pub const POOL_TWILIGHT: f64 = 0.25;

/// How bright the pools are under `look`: at night, and a little in the blue hour.
pub fn pool_gain(look: &crate::look::Look) -> f64 {
    rustradar_core::num::clamp01(look.night + POOL_TWILIGHT * look.twilight)
}

/// `lamp_pool.wgsl`'s `Pool`: a lamp's light on the ground.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Pool {
    /// The middle of its light: the tile's units (east, south) and metres up.
    pub position: [f32; 3],
    /// Its radius in the tile's units.
    pub radius: f32,
    /// Its colour (sRGB bytes; the last not read).
    pub colour: [u8; 4],
    /// How bright its middle is, against the colour.
    pub strength: f32,
    /// Its radius in metres.
    pub radius_m: f32,
}

impl Pool {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Pool>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Unorm8x4, 3 => Float32, 4 => Float32],
    };
}

/// A lamp as a glow, the ground under its road `ground_m` up.
pub fn glow_of(lamp: &Lamp, ground_m: f64) -> Instance {
    let [u, v] = lamp.at;
    let h = ground_m + lamp.base_m + lamp.head_m;
    Instance::new([u as f32, v as f32, h as f32], lamp.kind.colour(), GLOW_PER_HEAD * lamp.head_m + 1.0, lamp.intensity)
        .pixels(GLOW_PIXELS[0], GLOW_PIXELS[1])
        .detail(lamp.spacing_m)
}

/// A lamp's pool of light in a tile `size_m` across, its road `ground_m` up.
pub fn pool_of(lamp: &Lamp, size_m: f64, ground_m: f64) -> Pool {
    let [u, v] = lamp.pool_at;
    let [r, g, b] = lamp.kind.colour();
    let radius_m = POOL_PER_HEAD * lamp.head_m;
    Pool {
        position: [u as f32, v as f32, (ground_m + lamp.base_m) as f32],
        radius: (radius_m / size_m) as f32,
        colour: [r, g, b, 255],
        strength: (POOL_STRENGTH * lamp.intensity.min(1.5)) as f32,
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

    /// Stands the lamps of `tile` on `footing` (the ground under it, none: the sea's level).
    fn stand(&mut self, device: &wgpu::Device, tile: TileIndex, footing: Footing) {
        let size_m = rustradar_scene::bridges::metres_per_unit(rustradar_scene::bridges::TileIndex { x: tile.x, y: tile.y, z: tile.z });
        let ground = |at: [f64; 2]| if footing.is_empty() { 0.0 } else { footing.at(tile, at[0], at[1]) };
        let glows: Vec<Instance> = self.lamps.iter().map(|l| glow_of(l, ground(l.at))).collect();
        let pools: Vec<Pool> = self.lamps.iter().map(|l| pool_of(l, size_m, ground(l.pool_at))).collect();
        self.glows = Some(glow::instance_buffer(device, "street lamps", &glows));
        self.pools = Some(wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor { label: Some("street lamps' pools"), contents: bytemuck::cast_slice(&pools), usage: wgpu::BufferUsages::VERTEX },
        ));
        self.stood_on = Some(footing);
    }
}

/// The street lamps' layer.
pub struct StreetLights {
    tiles: TileSet<Vec<Lamp>, TileLamps>,
    glow: Glow,
    /// The lamps' [`Params`] (no instances of its own: each tile keeps its lamps), and their pools'
    /// ([`pool_gain`]).
    lights: Sprites,
    pool_params: Sprites,
    pools: wgpu::RenderPipeline,
    /// Drawn this frame (realistic, the ground shown, the flat map, the lamps lit).
    on: bool,
    /// This frame's tiles, each with its frame.
    drawn: Vec<(FrameSlot, TileIndex)>,
    /// The ground ([`super::terrain::ground::Ground::version`]) the tiles drawn were last checked
    /// against.
    checked: Option<u64>,
}

impl StreetLights {
    pub fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let glow = Glow::new(init, "street lamps");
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
            LodSelect::new(lamp_lod(), TILE_SIZE),
            TileSetOptions { max_requests: MAX_REQUESTS, refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
            |tile, bytes, _cancel| Ok(decode(tile, &bytes)),
        );
        StreetLights { tiles, glow, lights, pool_params, pools, on: false, drawn: Vec::new(), checked: None }
    }

    /// The tile set (tests).
    pub fn tiles(&self) -> &TileSet<Vec<Lamp>, TileLamps> {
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
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && !cx.view.is_globe();
        let style = GlowStyle::NIGHT;
        // (by day nothing is asked for or drawn; the tiles kept stay for the evening)
        self.on = shown && style.gain(&cx.look) > 0.0;
        if !self.on {
            if !shown && !self.tiles.is_empty() {
                self.tiles.clear();
            }
            return;
        }
        // (uploaded within the frame's budget, standing on the ground of the moment; stood again
        // below when the ground under a tile changes: the 3D terrain's tiles coming in)
        let ground = scene.stands_on.clone();
        let changed = cx.update_tiles(&mut self.tiles, |gpu, tile, lamps| {
            let mut t = TileLamps { lamps, glows: None, pools: None, stood_on: None };
            t.stand(&gpu.device, tile, ground.footing(tile));
            t
        });
        let check = changed || self.checked != Some(ground.version());
        self.checked = Some(ground.version());
        let visible: Vec<TileIndex> = self.tiles.visible().map(|(t, _)| t).collect();
        for tile in visible {
            if check {
                let footing = ground.footing(tile);
                if let Some(t) = self.tiles.get_mut(tile)
                    && t.stood_on.as_ref() != Some(&footing)
                {
                    t.stand(&cx.gpu.device, tile, footing);
                }
            }
            self.drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        let params = Params::new(&cx.look, cx.local_now_ms, &style);
        self.lights.set_params(&cx.gpu.queue, &params);
        self.pool_params.set_params(&cx.gpu.queue, &Params { gain: pool_gain(&cx.look) as f32, ..params });
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !self.on || !cx.pass.draws(self.drape()) || self.lights.gain() <= 0.0 {
            return;
        }
        // the pools: flat on the ground (into the covers on the 3D terrain)
        if cx.draws_draped() {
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
        for &(slot, tile) in &self.drawn {
            let Some(t) = self.tiles.get(tile) else { continue };
            let Some(glows) = &t.glows else { continue };
            let count = (glows.size() / size_of::<Instance>() as u64) as u32;
            self.lights.draw_buffer(pass, &self.glow, cx, slot, glows, count);
        }
    }

    fn drape(&self) -> Drape {
        Drape::Part
    }

    fn pending(&self) -> bool {
        self.on && self.tiles.loading()
    }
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
    use crate::headless::{FORMAT, Image, render_with};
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
        assert_eq!(size_of::<Pool>(), 28);
        let offsets: Vec<u64> = Pool::LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(offsets, [0, 12, 16, 20, 24]);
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
            mapped: false,
        };
        let g = glow_of(&lamp, 10.0);
        assert_eq!(g.position, [0.25, 0.5, 25.0]);
        assert_eq!(g.colour[..3], street_lights::LampKind::Sodium.colour());
        assert_eq!(g.alt[3], 30);
        let p = pool_of(&lamp, 1000.0, 10.0);
        assert_eq!(p.position, [0.25, 0.502, 16.0]);
        assert!((f64::from(p.radius) - POOL_PER_HEAD * 9.0 / 1000.0).abs() < 1e-7);
        assert!((f64::from(p.strength) - POOL_STRENGTH * 0.9).abs() < 1e-7);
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

    /// The layer, telling how many lamps it drew in its last frame.
    struct Probe {
        lights: StreetLights,
        lamps: Rc<Cell<usize>>,
    }

    impl Layer for Probe {
        fn name(&self) -> &'static str {
            "street-lights"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.lights.prepare(cx);
            let l = &self.lights;
            self.lamps.set(l.drawn().filter_map(|t| l.tiles().get(t)).map(TileLamps::len).sum());
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.lights.draw(pass, cx);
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
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        renderer.remove_layer("street-lights");
        let lamps = Rc::new(Cell::new(0));
        if lit {
            let lights = StreetLights::new(&renderer.init(&gpu));
            renderer.add_layer(Box::new(Probe { lights, lamps: lamps.clone() }));
        }
        let image = render_with(&gpu, &mut renderer, &scene(now), 1.0).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        let pending = renderer.pending_layers().contains(&"street-lights");
        Some((image, lamps.get(), pending))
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
