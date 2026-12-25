//! The realistic map's landmarks and street furniture (`scene::objects`): wind turbines, power
//! lines on their pylons, tanks, masts, chimneys, lighthouses and sea marks, and close in walls,
//! fences, hedges and benches. Solid parts are drawn in the airport models' shader
//! ([`super::airport_models::ModelShader`]), thin ones as struts (`shaders/strut.wgsl`), their lights
//! as glows.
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
use rustradar_scene::lod::{Lod, TILE_SIZE};
use rustradar_scene::objects::{self, LANDMARKS_ZOOM, MARKS_ZOOM, Objects, Strut};
use rustradar_scene::streets_gl::SGL_ZOOM;

use super::airport_models::{LIGHT_PIXELS, ModelShader};
use super::terrain::ground::Footing;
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
    StrutInstance { a: up(s.a, s.mix[0]), b: up(s.b, s.mix[1]), width_m: s.width_m, colour: [r, g, b, 255] }
}

/// A tile's models on the GPU, on the ground of their footing.
struct TileObjects {
    of: Objects,
    mesh: Option<Mesh<rustradar_scene::airport_models::ModelVertex>>,
    ground: Option<wgpu::Buffer>,
    struts: Option<wgpu::Buffer>,
    lights: Option<wgpu::Buffer>,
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
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
        };
        let mesh = (!of.indices.is_empty()).then(|| Mesh::new(&gpu.device, "objects", &of.vertices, &of.indices));
        let mut t = TileObjects {
            mesh,
            ground: buffer("objects: ground", 16 * of.vertices.len()),
            struts: buffer("objects: struts", size_of::<StrutInstance>() * of.struts.len()),
            lights: buffer("objects: lights", size_of::<Instance>() * of.lights.len()),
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
            let under: Vec<[f32; 4]> = self.of.feet.iter().map(|f| [ground(*f), 0.0, 0.0, 0.0]).collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&under));
        }
        let ground = |at: [f32; 2]| if footing.is_empty() { 0.0 } else { footing.at(tile, f64::from(at[0]), f64::from(at[1])) as f32 };
        if let Some(b) = &self.struts {
            let struts: Vec<StrutInstance> = self.of.struts.iter().map(|s| instance(s, ground)).collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&struts));
        }
        if let Some(b) = &self.lights {
            let lights: Vec<Instance> = self
                .of
                .lights
                .iter()
                .map(|l| {
                    let i = Instance::new([l.at[0], l.at[1], l.height_m + ground(l.at)], l.colour, l.size_m.into(), 1.0).pixels(LIGHT_PIXELS[0], LIGHT_PIXELS[1]);
                    i.flashing(FLASH_S, f64::from((l.at[0] * 911.0 + l.at[1] * 577.0) as i32 % 3) / 3.0, 1.0 / 3.0)
                })
                .collect();
            gpu.queue.write_buffer(b, 0, bytemuck::cast_slice(&lights));
        }
        self.stood_on = footing;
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
    /// This frame's tiles: their set, their frame.
    drawn: Vec<(usize, FrameSlot, TileIndex)>,
    /// The ground they were last checked against, and whether some still stand on an older one.
    checked: Option<u64>,
    behind: bool,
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
                        let made = decode(objects::TileIndex { x: tile.x, y: tile.y, z: tile.z }, &bytes).ok_or("not the answer asked for")?;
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
            glow,
            drawn: Vec::new(),
            checked: None,
            behind: false,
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
        let scene = cx.scene;
        if !(scene.buildings.shown && scene.basemap == Basemap::Realistic) || cx.view.is_globe() {
            self.sets.iter_mut().filter(|s| !s.is_empty()).for_each(TileSet::clear);
            return;
        }
        let ground = scene.stands_on.clone();
        let mut changed = false;
        for set in &mut self.sets {
            changed |= cx.update_tiles(set, |gpu, tile, made| TileObjects::new(gpu, tile, made, ground.footing(tile)));
        }
        let check = changed || self.behind || self.checked != Some(ground.version());
        self.checked = Some(ground.version());
        self.behind = false;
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
                self.drawn.push((k, cx.tile_frame(tile, 0.0), tile));
            }
        }
        if self.drawn.is_empty() {
            return;
        }
        self.light.prepare(cx);
        self.solid.prepare(cx, 0.0);
        // (only at night: a flash that hardly shows by day would keep the map drawing)
        self.lamps.set_params(&cx.gpu.queue, &Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT));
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
            }
        }
        pass.set_pipeline(&self.struts);
        self.light.bind(pass);
        for (slot, t) in self.tiles() {
            let Some(struts) = &t.struts else { continue };
            cx.bind_frame(pass, slot);
            pass.set_vertex_buffer(0, struts.slice(..));
            pass.draw(0..4, 0..t.of.struts.len() as u32);
        }
        if self.lamps.gain() > 0.0 {
            self.lamps.bind(pass, &self.glow);
            for (slot, t) in self.tiles() {
                let Some(lights) = &t.lights else { continue };
                Sprites::draw_bound(pass, cx, slot, lights, t.of.lights.len() as u32);
            }
        }
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        let lit = self.lamps.gain() > 0.0 && self.tiles().any(|(_, t)| !t.of.lights.is_empty());
        lit.then(|| (0..3).filter_map(|k| glow::next_flash_ms([FLASH_S, f64::from(k) / 3.0, 1.0 / 3.0, 0.0], now_ms)).reduce(f64::min))?
    }

    fn pending(&self) -> bool {
        self.behind || (!self.drawn.is_empty() && self.solid.textures_loading) || self.sets.iter().any(TileSet::loading)
    }
}
