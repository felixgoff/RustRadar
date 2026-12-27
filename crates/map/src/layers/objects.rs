//! The realistic map's landmarks and street furniture (`scene::objects`): wind turbines, power
//! lines on their pylons, tanks, masts, chimneys, lighthouses and sea marks, and close in walls,
//! fences, hedges and benches, and the level crossings, whose barriers close for the trains drawn
//! ([`Closing`]). Solid parts are drawn in the airport models' shader
//! ([`super::airport_models::ModelShader`]), thin ones as struts (`shaders/strut.wgsl`), their lights
//! as glows. The wind turbines face the wind and turn with it (`scene::objects::turned`), made anew
//! each frame they are large enough to see turning ([`TURNS_PX`]).
//!
//! **Tiles**: three sets ([`SETS`]), each of one zoom, asked for within its own distance of the
//! camera: Overture's `base` theme ([`OVERTURE_BASE`]), the squares of what only OpenStreetMap has
//! ([`OSM_MARKS`]), and Streets GL's tiles the ground reads anyway. Decoded on the worker pool,
//! uploaded within the frame's budget.
//!
//! **When**: on the realistic basemap with its buildings shown, on the flat map. Everything stands on
//! the 3D terrain (`Drape::Offset`), again when the ground under its tile changes.
//!
//! shortcut: they cast no shadows (the shadow maps are the buildings' and trees'); hand them their
//! footprints as the airport models do if they look afloat.

use rustradar_core::geo::Basemap;
use rustradar_scene::airport_models::FLOODLIT;
use rustradar_scene::crossings::Crossing;
use rustradar_scene::lod::{Lod, TILE_SIZE};
use rustradar_scene::objects::{self, LANDMARKS_ZOOM, Light, MARKS_ZOOM, Objects, Shows, Strut};
use rustradar_scene::streets_gl::SGL_ZOOM;
use rustradar_scene::trains::DrawnCar;

use super::airport_models::{LIGHT_PIXELS, ModelShader};
use super::terrain::ground::Footing;
use super::traffic::tile_pixels_a_metre;
use super::{DrawCx, Drape, Init, Layer, LodSelect, PrepareCx, Refinement, Source, TileIndex, TileSet, TileSetOptions};
use crate::frame::FrameSlot;
use crate::gpu::Gpu;
use crate::io;
use crate::look::LightUniform;
use crate::pipelines::fill::Mesh;
use crate::pipelines::glow::{self, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build};
use crate::shaders;
use crate::state::DrawState;

/// `shaders/strut.wgsl`.
pub const STRUT_SHADER: &str = include_str!("../shaders/strut.wgsl");

/// The source of Overture's `base` tiles (`backend::overture::base_tile`).
pub const OVERTURE_BASE: &str = "overture-base";
/// The source of the chimneys, lighthouses and sea marks (`backend::landmarks`).
pub const OSM_MARKS: &str = "osm-marks";

/// A tile set: its source, its zoom, how far from the camera it goes (metres), how high its things
/// stand (metres), and its decoder.
type Set = (&'static str, u32, f64, f64, fn(objects::TileIndex, &[u8]) -> Option<Objects>);

const SETS: [Set; 3] = [
    (OVERTURE_BASE, LANDMARKS_ZOOM, 12_000.0, 200.0, |t, b| Some(objects::landmarks(t, b))),
    (OSM_MARKS, MARKS_ZOOM, 12_000.0, 150.0, objects::marks),
    (io::STREETS_GL, SGL_ZOOM, 900.0, 5.0, |t, b| Some(objects::details(t, b))),
];

/// The lights flash every so many seconds, a third of it on, each in one of three turns: so the map
/// is drawn again once a second for all of them together.
const FLASH_S: f64 = 3.0;
/// The white obstacle lights by day, made to be seen in it.
const BY_DAY: GlowStyle = GlowStyle { day: 1.0, night: 0.0 };

/// Whether a light is lit by night, or by day.
fn shows(l: &Light, day: bool) -> bool {
    l.shows == Shows::Always || (l.shows == Shows::Day) == day
}

/// A turbine's rotor at least this wide on the screen, CSS pixels, is seen to turn; the map is drawn
/// again for it once its tips have gone about a pixel, within these, ms.
const TURNS_PX: f64 = 12.0;
const TURN_MS: [f64; 2] = [1000.0 / 30.0, 100.0];

/// The floodlights' light on a launch pad (as `airport_model.wgsl` takes it), and how many times further
/// up than an apron's they reach.
pub(super) const PAD_LIGHT: [f32; 3] = [0.56, 0.54, 0.5];
pub(super) const PAD_LIGHT_REACH: f32 = 5.0;

/// A crossing's arms take so long to come down or go up, and its two lights each stay on so long, ms.
const ARMS_MS: f64 = 6000.0;
const BLINK_MS: f64 = 500.0;
/// A train that has come no nearer for so long stands (at a platform by the road): it opens again, ms.
const STANDS_MS: f64 = 15_000.0;
/// A train on a bridge this high passes over the road, metres.
const OVER_M: f64 = 2.5;

/// How far down a crossing's arms are, and the train it is closed for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Closing {
    /// 0 upright to 1 down.
    down: f64,
    closed: bool,
    /// The nearest train on its way, how far off it was when it last came nearer (metres), and when.
    nearest: Option<(f64, f64)>,
    /// The clock at the last step (none: not looked at yet).
    at_ms: Option<f64>,
}

impl Closing {
    /// On to `now_ms`, with the `cars` drawn then.
    fn step(&mut self, crossing: &Crossing, cars: &[DrawnCar], now_ms: f64) {
        let near = cars
            .iter()
            .filter(|c| !c.level.tunnel && c.level.height < OVER_M)
            .filter_map(|c| crossing.train_in(c.at, c.heading, c.length))
            .reduce(f64::min);
        self.nearest = near.map(|d| match self.nearest {
            // (further off than it was: the next train's)
            Some((was, since)) if (was - 1.0..was + 30.0).contains(&d) => (was, since),
            _ => (d, now_ms),
        });
        self.closed = self.nearest.is_some_and(|(d, since)| d <= 0.0 || now_ms - since < STANDS_MS);
        let goal = f64::from(u8::from(self.closed));
        self.down = match self.at_ms {
            Some(at) => self.down + (goal - self.down).clamp(-(now_ms - at).abs() / ARMS_MS, (now_ms - at).abs() / ARMS_MS),
            None => goal,
        };
        self.at_ms = Some(now_ms);
    }

    fn moves(&self) -> bool {
        self.down != f64::from(u8::from(self.closed))
    }
}

/// Which of a crossing's two lights is on at `now_ms`: of the second.
fn second_lit(now_ms: f64) -> bool {
    (now_ms / BLINK_MS).rem_euclid(2.0) >= 1.0
}

impl crate::tiles::ByteSize for Objects {
    fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice()) + 4 * self.indices.len() + 16 * self.vertices.len() + size_of_val(self.struts.as_slice())
    }
}

/// `strut.wgsl`'s `StrutIn`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct StrutInstance {
    a: [f32; 3],
    b: [f32; 3],
    width_m: f32,
    colour: [u8; 4],
}

const STRUT_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<StrutInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Unorm8x4],
};

fn instance(s: &Strut, ground: impl Fn([f32; 2]) -> f32) -> StrutInstance {
    let under = s.feet.map(ground);
    let up = |[u, v, h]: [f32; 3], t: f32| [u, v, h + under[0] + (under[1] - under[0]) * t];
    let [r, g, b] = s.colour;
    let lit = if s.lit { 255 } else { 0 };
    StrutInstance { a: up(s.a, s.mix[0]), b: up(s.b, s.mix[1]), width_m: s.width_m, colour: [r, g, b, lit] }
}

fn scene_tile(t: TileIndex) -> objects::TileIndex {
    objects::TileIndex { x: t.x, y: t.y, z: t.z }
}

/// A tile's models on the GPU, on the ground of their footing.
struct TileObjects {
    of: Objects,
    mesh: Option<Mesh<rustradar_scene::airport_models::ModelVertex>>,
    ground: Option<wgpu::Buffer>,
    struts: Option<wgpu::Buffer>,
    /// The lights by night, those by day, and how many of each; whether any of them flashes.
    lights: [Option<wgpu::Buffer>; 2],
    lit: [u32; 2],
    flashes: [bool; 2],
    /// The crossings' moving parts and lamps, how closed each is, and whether they are drawn as they
    /// are now.
    arms: Option<wgpu::Buffer>,
    lamps: Option<wgpu::Buffer>,
    closings: Vec<Closing>,
    /// The turbines' heads and blades: their vertices, indices and ground, and how they stand (the wind,
    /// how far round).
    heads: Option<[wgpu::Buffer; 3]>,
    posed: Option<([f64; 2], f64)>,
    counts: [u32; 3],
    stood_on: Footing,
}

impl TileObjects {
    fn bytes(&self) -> usize {
        16 * self.of.vertices.len() + size_of::<StrutInstance>() * self.of.struts.len()
    }

    fn new(gpu: &Gpu, tile: TileIndex, mut of: Objects, footing: Footing) -> Self {
        let buffer = |label, size: usize| {
            (size > 0).then(|| {
                gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: size as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
        };
        let mesh = (!of.indices.is_empty()).then(|| Mesh::new(&gpu.device, "objects", &of.vertices, &of.indices));
        let mut moving = Vec::new();
        of.crossings.iter().for_each(|c| c.struts(0.0, None, &mut moving));
        let still = objects::turned(scene_tile(tile), &of.turbines, [0.0; 2], 0.0);
        let index = buffer("turbines: indices", 4 * still.indices.len());
        if let Some(b) = &index {
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&still.indices));
        }
        let heads = index.and_then(|i| {
            let size = size_of::<rustradar_scene::airport_models::ModelVertex>();
            Some([buffer("turbines: heads", size * still.vertices.len())?, i, buffer("turbines: ground", 16 * still.vertices.len())?])
        });
        let lit = [false, true].map(|day| of.lights.iter().filter(|l| shows(l, day)).count());
        let counts = [moving.len(), of.crossings.iter().flat_map(Crossing::lamps).count(), still.indices.len()];
        let mut t = TileObjects {
            arms: buffer("crossings: arms", size_of::<StrutInstance>() * counts[0]),
            lamps: buffer("crossings: lamps", size_of::<Instance>() * counts[1]),
            closings: vec![Closing::default(); of.crossings.len()],
            heads,
            posed: None,
            counts: counts.map(|n| n as u32),
            mesh,
            ground: buffer("objects: ground", 16 * of.vertices.len()),
            struts: buffer("objects: struts", size_of::<StrutInstance>() * of.struts.len()),
            lights: lit.map(|n| buffer("objects: lights", size_of::<Instance>() * n)),
            lit: lit.map(|n| n as u32),
            flashes: [false, true].map(|day| of.lights.iter().any(|l| shows(l, day) && !l.steady)),
            stood_on: footing.clone(),
            of: Objects::default(),
        };
        // (only their feet are needed again)
        of.indices = Vec::new();
        t.of = of;
        t.stand(gpu, tile, footing);
        t
    }

    fn stand(&mut self, gpu: &Gpu, tile: TileIndex, footing: Footing) {
        // (a thing's many vertices share its foot)
        let mut last = ([f32::NAN; 2], 0.0);
        let mut ground = |at: [f32; 2]| {
            if footing.is_empty() {
                return 0.0;
            }
            if last.0 != at {
                last = (at, footing.at(tile, f64::from(at[0]), f64::from(at[1])) as f32);
            }
            last.1
        };
        if let Some(b) = &self.ground {
            let under: Vec<[f32; 4]> = self.of.feet.iter().zip(&self.of.vertices).map(|(f, v)| {
                let [r, g, b] = if v.material[2] & FLOODLIT != 0 { PAD_LIGHT } else { [0.0; 3] };
                [ground(*f), r, g, b]
            }).collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&under));
        }
        let ground = |at: [f32; 2]| if footing.is_empty() { 0.0 } else { footing.at(tile, f64::from(at[0]), f64::from(at[1])) as f32 };
        if let Some(b) = &self.struts {
            let struts: Vec<StrutInstance> = self.of.struts.iter().map(|s| instance(s, ground)).collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&struts));
        }
        for (day, b) in [false, true].into_iter().zip(&self.lights) {
            let Some(b) = b else { continue };
            let lights: Vec<Instance> = self
                .of
                .lights
                .iter()
                .filter(|l| shows(l, day))
                .map(|l| {
                    let i = Instance::new([l.at[0], l.at[1], l.height_m + ground(l.at)], l.colour, l.size_m.into(), 1.0).pixels(LIGHT_PIXELS[0], LIGHT_PIXELS[1]);
                    if l.steady {
                        return i;
                    }
                    i.flashing(FLASH_S, f64::from((l.at[0] * 911.0 + l.at[1] * 577.0) as i32 % 3) / 3.0, 1.0 / 3.0)
                })
                .collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&lights));
        }
        self.stood_on = footing;
        self.posed = None;
        self.stand_arms(gpu, tile, None);
    }

    /// The crossings on to `now_ms` with the `cars` drawn: their arms and lights again if any is or was
    /// closed.
    fn step(&mut self, gpu: &Gpu, tile: TileIndex, cars: &[DrawnCar], now_ms: f64) {
        let mut busy = false;
        for (closing, crossing) in self.closings.iter_mut().zip(&self.of.crossings) {
            busy |= closing.down > 0.0;
            closing.step(crossing, cars, now_ms);
            busy |= closing.down > 0.0 || closing.closed;
        }
        if busy {
            self.stand_arms(gpu, tile, Some(now_ms));
        }
    }

    /// The turbines' heads in `wind`, their blades' tips `gone` metres round.
    fn turn(&mut self, gpu: &Gpu, tile: TileIndex, wind: [f64; 2], gone: f64) {
        let Some([vertices, _, under]) = &self.heads else { return };
        if self.posed == Some((wind, gone)) {
            return;
        }
        let heads = objects::turned(scene_tile(tile), &self.of.turbines, wind, gone);
        gpu.queue.write_buffer(vertices, 0, bytemuck::cast_slice(&heads.vertices));
        if self.posed.is_none() {
            let ground = |at: [f32; 2]| if self.stood_on.is_empty() { 0.0 } else { self.stood_on.at(tile, f64::from(at[0]), f64::from(at[1])) as f32 };
            let feet: Vec<[f32; 4]> = heads.feet.iter().map(|f| [ground(*f), 0.0, 0.0, 0.0]).collect();
            gpu.queue.write_buffer(under, 0, bytemuck::cast_slice(&feet));
        }
        self.posed = Some((wind, gone));
    }

    fn stand_arms(&self, gpu: &Gpu, tile: TileIndex, now_ms: Option<f64>) {
        let (Some(arms), Some(lamps)) = (&self.arms, &self.lamps) else { return };
        let ground = |at: [f32; 2]| if self.stood_on.is_empty() { 0.0 } else { self.stood_on.at(tile, f64::from(at[0]), f64::from(at[1])) as f32 };
        let (mut struts, mut lights) = (Vec::new(), Vec::new());
        let second = now_ms.is_some_and(second_lit);
        for (closing, crossing) in self.closings.iter().zip(&self.of.crossings) {
            crossing.struts(closing.down, closing.closed.then_some(second), &mut struts);
            lights.extend(crossing.lamps().map(|l| {
                let on = closing.closed && l.second == second;
                Instance::new([l.at[0], l.at[1], l.height_m + ground(l.at)], [255, 40, 28], 1.2, f64::from(u8::from(on)))
            }));
        }
        let struts: Vec<StrutInstance> = struts.iter().map(|s| instance(s, ground)).collect();
        gpu.queue.write_buffer(arms, 0, bytemuck::cast_slice(&struts));
        gpu.queue.write_buffer(lamps, 0, bytemuck::cast_slice(&lights));
    }
}

/// The landmarks and street furniture.
pub struct MapObjects {
    sets: Vec<TileSet<Objects, TileObjects>>,
    light: LightUniform,
    solid: ModelShader,
    struts: wgpu::RenderPipeline,
    glow: Glow,
    lamps: Sprites,
    by_day: Sprites,
    /// This frame's tiles: their set, their frame.
    drawn: Vec<(usize, FrameSlot, TileIndex)>,
    /// The ground they were last checked against, and whether some still stand on an older one.
    checked: Option<u64>,
    behind: bool,
    /// How far round the turbines' tips have gone, metres, and the clock then; how long until they are
    /// to be drawn again, ms (none: none is seen to turn).
    gone: f64,
    turned_ms: f64,
    turn_ms: Option<f64>,
    /// Ski slopes came this frame: the ground, prepared before, takes them in the next.
    slopes_came: bool,
}

impl MapObjects {
    pub fn new(init: &Init<'_>, glow: Glow) -> Self {
        let device = &init.gpu.device;
        let light = LightUniform::new(device);
        let module = shaders::module(device, "struts", STRUT_SHADER);
        let struts = build(
            init,
            &Desc {
                label: "struts",
                module: &module,
                vertex_entry: "vs_strut",
                fragment_entry: "fs_strut",
                buffers: &[Some(STRUT_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: DrawState::SURFACE_NO_CULL,
                groups: &[light.layout()],
            },
        );
        let sets = SETS
            .iter()
            .map(|&(source, zoom, max_distance, reach, decode)| {
                init.tile_set(
                    vec![Source::at(source, vec![zoom])],
                    LodSelect::new(Lod { max_distance, ..Lod::new([zoom]) }, TILE_SIZE).reaching(reach),
                    TileSetOptions { refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
                    move |tile, bytes, _| {
                        let made = decode(scene_tile(tile), &bytes).ok_or("not the answer asked for")?;
                        Ok((!made.is_empty()).then_some(made))
                    },
                )
            })
            .collect();
        MapObjects {
            sets,
            solid: ModelShader::new(init, "objects", &light),
            light,
            struts,
            lamps: Sprites::new(device, &glow, "objects' lights"),
            by_day: Sprites::new(device, &glow, "objects' lights by day"),
            glow,
            drawn: Vec::new(),
            checked: None,
            behind: false,
            gone: 0.0,
            turned_ms: 0.0,
            turn_ms: None,
            slopes_came: false,
        }
    }

    fn tiles(&self) -> impl Iterator<Item = (FrameSlot, &TileObjects)> {
        self.drawn.iter().filter_map(|&(set, slot, tile)| Some((slot, self.sets[set].get(tile)?)))
    }
}

impl Layer for MapObjects {
    fn name(&self) -> &'static str {
        "objects"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.turn_ms = None;
        let scene = cx.scene;
        if !(scene.buildings.shown && scene.basemap == Basemap::Realistic) || cx.view.is_globe() {
            self.sets.iter_mut().filter(|s| !s.is_empty()).for_each(TileSet::clear);
            return;
        }
        let ground = scene.stands_on.clone();
        let mut changed = false;
        let tiles = cx.tiles;
        let slopes = tiles.slopes();
        for set in &mut self.sets {
            changed |= cx.update_tiles(set, |gpu, tile, made| {
                if made.pistes {
                    tiles.slopes_came(tile);
                }
                TileObjects::new(gpu, tile, made, ground.footing(tile))
            });
        }
        self.slopes_came = tiles.slopes() != slopes;
        let check = changed || self.behind || self.checked != Some(ground.version());
        self.checked = Some(ground.version());
        self.behind = false;
        let wind = cx.look.wind;
        let tip_mps = objects::tip_mps(wind[0].hypot(wind[1]));
        // (a second at most: none while they were not drawn)
        self.gone += tip_mps * ((cx.local_now_ms - self.turned_ms) / 1000.0).clamp(0.0, 1.0);
        self.turned_ms = cx.local_now_ms;
        for (k, set) in self.sets.iter_mut().enumerate() {
            let visible: Vec<TileIndex> = set.visible().map(|(t, _)| t).collect();
            for tile in visible {
                if check {
                    let footing = ground.footing(tile);
                    if let Some(t) = set.get_mut(tile)
                        && t.stood_on != footing
                    {
                        if cx.budget.take(t.bytes()) {
                            t.stand(cx.gpu, tile, footing);
                        } else {
                            self.behind = true;
                        }
                    }
                }
                if let Some(t) = set.get_mut(tile)
                    && !t.closings.is_empty()
                {
                    t.step(cx.gpu, tile, &scene.trains.scene.car_layers.cars, cx.local_now_ms);
                }
                if let Some(t) = set.get_mut(tile)
                    && let Some(rotor) = t.of.turbines.iter().map(|t| t.rotor).reduce(f64::max)
                {
                    let px = tile_pixels_a_metre(&cx.view.viewport, tile, cx.ground_under(tile));
                    let seen = tip_mps > 0.0 && rotor * px >= TURNS_PX;
                    if seen {
                        let ms = (1000.0 / (tip_mps * px)).clamp(TURN_MS[0], TURN_MS[1]);
                        self.turn_ms = Some(self.turn_ms.map_or(ms, |m| m.min(ms)));
                    }
                    let gone = if seen { self.gone } else { t.posed.map_or(self.gone, |p| p.1) };
                    t.turn(cx.gpu, tile, wind, gone);
                }
                self.drawn.push((k, cx.tile_frame(tile, 0.0), tile));
            }
        }
        if self.drawn.is_empty() {
            return;
        }
        self.light.prepare(cx);
        self.solid.prepare_lit(cx, cx.look.night.max(cx.look.twilight) as f32, PAD_LIGHT_REACH);
        // (most only at night: a flash that hardly shows by day would keep the map drawing)
        self.lamps.set_params(&cx.gpu.queue, &Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT));
        self.by_day.set_params(&cx.gpu.queue, &Params::new(&cx.look, cx.local_now_ms, &BY_DAY));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if self.drawn.is_empty() || !cx.pass.draws(self.drape()) {
            return;
        }
        if self.solid.bind(pass, &self.light) {
            for (slot, t) in self.tiles() {
                let (Some(mesh), Some(ground)) = (&t.mesh, &t.ground) else { continue };
                cx.bind_frame(pass, slot);
                pass.set_vertex_buffer(1, ground.slice(..));
                mesh.draw(pass);
                if let Some([vertices, indices, ground]) = &t.heads {
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.set_vertex_buffer(1, ground.slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..t.counts[2], 0, 0..1);
                }
            }
        }
        pass.set_pipeline(&self.struts);
        self.light.bind(pass);
        for (slot, t) in self.tiles() {
            for (struts, count) in [(&t.struts, t.of.struts.len() as u32), (&t.arms, t.counts[0])] {
                let Some(struts) = struts else { continue };
                cx.bind_frame(pass, slot);
                pass.set_vertex_buffer(0, struts.slice(..));
                pass.draw(0..4, 0..count);
            }
        }
        if self.lamps.gain() > 0.0 {
            self.lamps.bind(pass, &self.glow);
            for (slot, t) in self.tiles() {
                for (lights, count) in [(&t.lights[0], t.lit[0]), (&t.lamps, t.counts[1])] {
                    let Some(lights) = lights else { continue };
                    Sprites::draw_bound(pass, cx, slot, lights, count);
                }
            }
        }
        if self.by_day.gain() > 0.0 && self.tiles().any(|(_, t)| t.lit[1] > 0) {
            self.by_day.bind(pass, &self.glow);
            for (slot, t) in self.tiles() {
                if let Some(lights) = &t.lights[1] {
                    Sprites::draw_bound(pass, cx, slot, lights, t.lit[1]);
                }
            }
        }
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        let lit = [&self.lamps, &self.by_day].into_iter().enumerate().any(|(k, s)| s.gain() > 0.0 && self.tiles().any(|(_, t)| t.flashes[k]));
        let flash = lit.then(|| (0..3).filter_map(|k| glow::next_flash_ms([FLASH_S, f64::from(k) / 3.0, 1.0 / 3.0, 0.0], now_ms)).reduce(f64::min)).flatten();
        // the crossings: every frame while an arm moves, at each blink while one is closed
        let closings = || self.tiles().flat_map(|(_, t)| &t.closings);
        let crossing = if closings().any(Closing::moves) {
            Some(now_ms)
        } else {
            closings().any(|c| c.closed).then(|| ((now_ms / BLINK_MS).floor() + 1.0) * BLINK_MS)
        };
        let turbines = self.turn_ms.filter(|_| !self.drawn.is_empty()).map(|ms| now_ms + ms);
        [flash, crossing, turbines].into_iter().flatten().reduce(f64::min)
    }

    fn pending(&self) -> bool {
        self.behind || self.slopes_came || (!self.drawn.is_empty() && self.solid.textures_loading) || self.sets.iter().any(TileSet::loading)
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::TrainShape;
    use rustradar_scene::bridges::GROUND;
    use rustradar_scene::trains::CarShape;

    use super::*;

    /// A train comes, passes and leaves: down in time, up once it is past; one that stops lets it open.
    #[test]
    fn a_crossing_closes_for_a_train_and_opens_behind_it() {
        // a track north over a road east at 55.6° north, 12.9° east
        let json = r#"{"elements": [
            {"type": "node", "lat": 55.6, "lon": 12.9, "tags": {"railway": "level_crossing"}},
            {"type": "way", "tags": {"highway": "tertiary"}, "geometry": [{"lat": 55.6, "lon": 12.899}, {"lat": 55.6, "lon": 12.9}, {"lat": 55.6, "lon": 12.901}]},
            {"type": "way", "tags": {"railway": "rail"}, "geometry": [{"lat": 55.599, "lon": 12.9}, {"lat": 55.6, "lon": 12.9}, {"lat": 55.601, "lon": 12.9}]}]}"#;
        let made = objects::marks(objects::TileIndex { x: 548, y: 320, z: MARKS_ZOOM }, json.as_bytes()).expect("an answer");
        let crossing = &made.crossings[0];
        let car = |north: f64| DrawnCar {
            at: [12.9, 55.6 + north / 111_320.0],
            heading: 0.0,
            length: 25.0,
            train: 0,
            mesh: CarShape::Plain { lead: true, shape: TrainShape::HighSpeed },
            modelled: false,
            level: GROUND,
            pitch: 0.0,
            color: [255; 4],
            highlighted: false,
        };
        let mut c = Closing::default();
        c.step(crossing, &[car(-2000.0)], 0.0);
        assert_eq!((c.down, c.closed), (0.0, false));
        // 30 m/s, a frame each half second
        let run = |c: &mut Closing, from: f64, to: f64, t: &mut f64| {
            let mut north = from;
            while north < to {
                *t += 500.0;
                north += 15.0;
                c.step(crossing, &[car(north), car(north - 26.0)], *t);
            }
        };
        let mut t = 0.0;
        run(&mut c, -2000.0, -300.0, &mut t);
        assert_eq!((c.down, c.closed), (1.0, true), "down well before the train");
        run(&mut c, -300.0, 15.0, &mut t);
        assert!(c.closed, "its last car still on it");
        run(&mut c, 15.0, 60.0, &mut t);
        assert!(!c.closed && c.moves(), "opening behind it");
        run(&mut c, 60.0, 400.0, &mut t);
        assert_eq!(c.down, 0.0);
        // a train at a stop 200 m short of it
        for k in 0..60 {
            c.step(crossing, &[car(-200.0)], t + 500.0 * f64::from(k));
        }
        assert_eq!((c.down, c.closed), (0.0, false));
    }
}
