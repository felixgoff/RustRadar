//! The realistic map's road traffic: cars, SUVs, vans, trucks and buses driving on the roads, by
//! day and night, their head and tail lamps alight after dusk. `scene::traffic` makes each tile's
//! lanes and vehicles (on the worker pool); the GPU drives them (`shaders/lib/traffic.wgsl`), so a
//! frame costs the CPU one small uniform and a few draws a tile.
//!
//! **When**: on the realistic basemap with its ground shown, on the flat map, from zoom
//! [`MIN_ZOOM`]; the bodies from [`MESH_ZOOM`] (further out they are under a pixel), the lamps
//! through the blue hour and at night ([`lamp_gain`]). The traffic follows the hour where the
//! view is ([`scene::traffic::hour_share`]): busy at the rush hours, thin at night.
//!
//! **Tiles**: Streets GL's zoom 16 close in (every street), OpenFreeMap's zoom 14 further off (the
//! main roads), picked by distance as the ground's are ([`traffic_lod`]), nothing past
//! [`MAX_DISTANCE_M`]. A tile is its lanes' texels in a texture of its own (group 3, with the
//! frame's [`TrafficUniform`]) and its vehicles' instances (`scene::traffic::Car`), by kind.
//!
//! **Drawn** after the trees and before the airfield's lights and the street lamps (the bodies are
//! solid: glows drawn before them would be cut by them): each tile's contact shadows (a soft dark
//! patch under each vehicle, `DrawState::SHADOW`), its bodies (`shaders/car.wgsl`: one instanced
//! draw a kind, lit by the realistic light, the lamps' lenses alight at night) and at night its
//! lamps (`glow.wgsl`'s `vs_vehicle`, the glow pipeline's look: two white lamps ahead, two red
//! ones behind, each seen from its own side). On the 3D terrain the lanes stand on the ground
//! under them (`Drape::Offset`: the texels raised on the CPU by the ground under their tile,
//! again when it changes, within the frame's upload budget).
//!
//! **Frames**: while vehicles are drawn the layer asks for frames ([`Layer::next_frame_ms`]) as
//! often as their motion on the screen needs ([`frame_ms`]: 60 a second close in, fewer further
//! out, where they crawl across the pixels); when none is (zoomed out, another basemap, by day out
//! of the bodies' zooms) the loop sleeps.

use rustradar_core::geo::Basemap;
use rustradar_scene::lod::{Lod, TILE_SIZE};
use rustradar_scene::streets_gl::SGL_ZOOM;
use rustradar_scene::traffic::{self, Car, MeshVertex, TileTraffic, VehicleKind};

use super::terrain::ground::Footing;
use super::{ByteSize, DrawCx, Drape, Init, Layer, LodSelect, PrepareCx, Refinement, Source, TileIndex, TileSet, TileSetOptions};
use crate::frame::FrameSlot;
use crate::io;
use crate::layers::vector_map::MAX_REQUESTS;
use crate::look::LightUniform;
use crate::pipelines::glow::{self, Glow, GlowStyle, Params, Sprites};
use crate::pipelines::{Desc, build, build_blended};
use crate::shaders;
use crate::state::DrawState;

/// `shaders/car.wgsl`.
pub const SHADER: &str = include_str!("../shaders/car.wgsl");

/// No traffic under this zoom (the city ground starts at 12; at 13 a car is a pixel at most).
pub const MIN_ZOOM: f64 = 13.0;
/// The bodies are drawn from this zoom (the lamps from [`MIN_ZOOM`]).
pub const MESH_ZOOM: f64 = 14.0;
/// No traffic further than this from the camera, metres.
pub const MAX_DISTANCE_M: f64 = 8_000.0;
/// `car.wgsl`'s `MIN_PX`: a vehicle shorter than this on the screen, CSS pixels, has no body.
pub const MIN_PX: f64 = 1.2;
/// How often the layer asks for a frame while vehicles drive, ms: often enough that the fastest
/// near the camera move at most [`FRAME_PX`] a frame ([`frame_ms`]), 60 a second at most, 10 at
/// least.
pub const FRAME_MS: [f64; 2] = [1000.0 / 60.0, 100.0];
pub const FRAME_PX: f64 = 1.0;
/// The fastest vehicle, m/s, and how much nearer the camera the nearest are than the view's
/// centre (their pixels a metre that many times the centre's, tilted).
pub const FASTEST_MPS: f64 = 32.0;
pub const NEAR: f64 = 2.5;

/// How long between frames while vehicles drive in a view of `metres_per_pixel` at its centre.
pub fn frame_ms(metres_per_pixel: f64) -> f64 {
    let px_per_s = FASTEST_MPS * NEAR / metres_per_pixel.max(1e-6);
    (1000.0 * FRAME_PX / px_per_s).clamp(FRAME_MS[0], FRAME_MS[1])
}
/// How much of the blue hour the lamps show (they come on as the street lamps do).
pub const LAMP_TWILIGHT: f64 = 0.55;
/// `car.wgsl`'s `NIGHT_FILL`: the street's light on the vehicles at night (linear, as the sky's).
pub const NIGHT_FILL: [f64; 3] = [0.05, 0.042, 0.032];
/// The contact shadows' darkness by day, and the share of it left at night.
pub const SHADE: f64 = 0.5;
pub const SHADE_NIGHT: f64 = 0.45;

/// The traffic's tiles by distance: zoom 16 near, 14 further, nothing past [`MAX_DISTANCE_M`].
pub fn traffic_lod() -> Lod {
    Lod { levels: vec![traffic::MIN_TILE_ZOOM, SGL_ZOOM], bias: 0.5, max_distance: MAX_DISTANCE_M }
}

/// Where the tiles come from: OpenFreeMap's zoom 14, Streets GL's zoom 16.
pub fn sources() -> Vec<Source> {
    vec![Source::at(io::OPENFREEMAP, vec![traffic::MIN_TILE_ZOOM]), Source::at(io::STREETS_GL, vec![SGL_ZOOM])]
}

/// The decode step, on the worker pool: a tile's traffic (none: nothing drives there).
pub fn decode(tile: TileIndex, bytes: &[u8]) -> Option<TileTraffic> {
    let t = traffic::decode(tile, bytes, tile.z >= SGL_ZOOM);
    (!t.is_empty()).then_some(t)
}

/// How bright the lamps are under `look`: at night, more than half in the blue hour, none by day.
pub fn lamp_gain(look: &crate::look::Look) -> f64 {
    rustradar_core::num::clamp01(look.night + LAMP_TWILIGHT * look.twilight)
}

/// `lib/traffic.wgsl`'s `Traffic`: the frame's clock, the hour's share of the traffic, the lamps'
/// brightness and the contact shadows' darkness.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TrafficUniform {
    pub seconds: f32,
    pub share: f32,
    pub lamps: f32,
    pub shade: f32,
}

impl TrafficUniform {
    /// The frame's: the local clock `now_ms` at the view's longitude `lon`, under `look`.
    pub fn new(now_ms: f64, lon: f64, look: &crate::look::Look) -> Self {
        TrafficUniform {
            seconds: glow::seconds(now_ms) as f32,
            share: traffic::hour_share(traffic::local_hour(now_ms, lon)) as f32,
            lamps: lamp_gain(look) as f32,
            shade: (SHADE * (1.0 - SHADE_NIGHT * look.night)) as f32,
        }
    }
}

/// A mesh vertex's layout (`car.wgsl`'s `VertexIn`).
pub const MESH_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<MeshVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4],
};

/// A vehicle's layout (`lib/traffic.wgsl`'s `CarIn`).
pub const CAR_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<Car>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![3 => Uint32x2, 4 => Float32x2, 5 => Unorm8x4, 6 => Unorm8x4],
};

/// `car.wgsl`'s head lamps' light on the road ahead: how long, how much wider it gets, from how
/// many CSS pixels long it shows (and whole from), how bright and in what colour.
pub const BEAM_M: f64 = 22.0;
pub const BEAM_SPREAD_M: f64 = 4.0;
pub const BEAM_PX: [f64; 2] = [8.0, 24.0];
pub const BEAM_STRENGTH: f64 = 0.16;
pub const BEAM_COLOUR: [f64; 3] = [1.0, 0.9, 0.72];

/// `glow.wgsl`'s vehicles' lamps: the head lamps' and the tail lamps' colours, and the cosine
/// (between a lamp's way and the way to the camera) under which it is out.
pub const HEAD_COLOUR: [f64; 3] = [1.0, 0.9, 0.72];
pub const TAIL_COLOUR: [f64; 3] = [1.0, 0.07, 0.02];
pub const LAMP_BEAM_COS: f64 = -0.3;

/// Each vehicle is drawn as four lamps of six vertices (`glow.wgsl`'s `vs_vehicle`).
pub const LAMP_VERTICES: u32 = 24;

impl ByteSize for TileTraffic {
    fn byte_size(&self) -> usize {
        TileTraffic::byte_size(self)
    }
}

/// The five meshes in one buffer: each kind's first vertex and its indices.
struct Meshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    ranges: [(i32, std::ops::Range<u32>); 5],
}

impl Meshes {
    fn new(device: &wgpu::Device) -> Self {
        let mut vertices: Vec<MeshVertex> = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        let ranges = VehicleKind::ALL.map(|kind| {
            let (v, i) = traffic::mesh(kind);
            let base = vertices.len() as i32;
            let start = indices.len() as u32;
            vertices.extend(v);
            indices.extend(i);
            (base, start..indices.len() as u32)
        });
        // (an even count of u16s: buffers are copied 4 bytes at a time)
        if indices.len() % 2 == 1 {
            indices.push(0);
        }
        let init = |label, contents: &[u8], usage| {
            wgpu::util::DeviceExt::create_buffer_init(device, &wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        Meshes {
            vertices: init("vehicles' meshes", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
            indices: init("vehicles' triangles", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
            ranges,
        }
    }
}

/// A tile's traffic on the GPU, standing on the ground of its [`Footing`].
pub struct TileCars {
    /// Its lanes' texels as decoded (metres up off the ground) and its vehicles' ranges by kind.
    texels: Vec<[f32; 4]>,
    kinds: [u32; 6],
    texture: wgpu::Texture,
    group: wgpu::BindGroup,
    cars: wgpu::Buffer,
    stood_on: Option<Footing>,
}

impl TileCars {
    /// How many vehicles.
    pub fn len(&self) -> u32 {
        self.kinds[5]
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The texture's width and height for `n` texels.
    fn extent(n: usize) -> (u32, u32) {
        let n = n.max(1) as u32;
        (n.min(traffic::LANE_ROW), n.div_ceil(traffic::LANE_ROW))
    }

    /// Writes the lanes standing on `footing` (none: the sea's level) into the texture, `scratch`
    /// made from them.
    fn stand(&mut self, queue: &wgpu::Queue, tile: TileIndex, footing: Footing, scratch: &mut Vec<[f32; 4]>) {
        let (w, h) = Self::extent(self.texels.len());
        scratch.clear();
        scratch.extend(self.texels.iter().map(|t| {
            let ground = if footing.is_empty() { 0.0 } else { footing.at(tile, f64::from(t[0]), f64::from(t[1])) };
            [t[0], t[1], t[2] + ground as f32, t[3]]
        }));
        scratch.resize((w * h) as usize, [0.0; 4]);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytemuck::cast_slice(scratch),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 16), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.stood_on = Some(footing);
    }

    /// The bytes it holds on the GPU.
    fn bytes(&self) -> usize {
        self.texels.len() * 16
    }
}

/// The traffic's layer.
pub struct Traffic {
    tiles: TileSet<TileTraffic, TileCars>,
    meshes: Meshes,
    bodies: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    lamps: wgpu::RenderPipeline,
    beams: wgpu::RenderPipeline,
    /// The lamps' [`Params`] (the glow pipeline's group 2).
    lamp_params: Sprites,
    light: LightUniform,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// What is drawn this frame: anything, the bodies, the lamps.
    on: bool,
    bodies_on: bool,
    lamps_on: bool,
    drawn: Vec<(FrameSlot, TileIndex)>,
    /// How many vehicles the tiles drawn hold.
    vehicles: u32,
    /// How long until the next frame while they drive ([`frame_ms`]).
    frame_ms: f64,
    checked: Option<u64>,
    behind: bool,
    scratch: Vec<[f32; 4]>,
    visible: Vec<TileIndex>,
}

impl Traffic {
    /// With a glow pipeline of its own (tests).
    pub fn new(init: &Init<'_>) -> Self {
        Self::with_glow(init, &Glow::new(init, "vehicles' lamps"))
    }

    /// Its lamps lit as `glow`'s lights are (its params' layout).
    pub fn with_glow(init: &Init<'_>, glow: &Glow) -> Self {
        let device = &init.gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("traffic"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(size_of::<TrafficUniform>() as u64) },
                    count: None,
                },
            ],
        });
        let light = LightUniform::new(device);
        let module = shaders::module(device, "vehicles", SHADER);
        let bodies = build(
            init,
            &Desc {
                label: "vehicles",
                module: &module,
                vertex_entry: "vs_car",
                fragment_entry: "fs_car",
                buffers: &[Some(MESH_LAYOUT), Some(CAR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: DrawState::DEFAULT,
                groups: &[light.layout(), &layout],
            },
        );
        let shadows = build(
            init,
            &Desc {
                label: "vehicles' shadows",
                module: &module,
                vertex_entry: "vs_shadow",
                fragment_entry: "fs_shadow",
                buffers: &[Some(CAR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: DrawState::SHADOW,
                groups: &[light.layout(), &layout],
            },
        );
        let beams = build_blended(
            init,
            &Desc {
                label: "vehicles' head lamps on the road",
                module: &module,
                vertex_entry: "vs_beam",
                fragment_entry: "fs_beam",
                buffers: &[Some(CAR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: glow::STATE,
                groups: &[light.layout(), &layout],
            },
            glow::color_target(init.color_format),
        );
        let glow_module = shaders::module(device, "vehicles' lamps", glow::SHADER);
        let lamps = build_blended(
            init,
            &Desc {
                label: "vehicles' lamps",
                module: &glow_module,
                vertex_entry: "vs_vehicle",
                fragment_entry: "fs",
                buffers: &[Some(CAR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: glow::STATE,
                groups: &[glow.params_layout(), &layout],
            },
            glow::color_target(init.color_format),
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("traffic"),
            size: size_of::<TrafficUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tiles = init.tile_set(
            sources(),
            LodSelect::new(traffic_lod(), TILE_SIZE),
            TileSetOptions { max_requests: MAX_REQUESTS, refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
            |tile, bytes, _cancel| Ok(decode(tile, &bytes)),
        );
        Traffic {
            tiles,
            meshes: Meshes::new(device),
            bodies,
            shadows,
            lamps,
            beams,
            lamp_params: Sprites::new(device, glow, "vehicles' lamps"),
            light,
            layout,
            uniform,
            on: false,
            bodies_on: false,
            lamps_on: false,
            drawn: Vec::new(),
            vehicles: 0,
            frame_ms: FRAME_MS[0],
            checked: None,
            behind: false,
            scratch: Vec::new(),
            visible: Vec::new(),
        }
    }

    /// The tile set (tests).
    pub fn tiles(&self) -> &TileSet<TileTraffic, TileCars> {
        &self.tiles
    }

    /// How many vehicles the tiles drawn this frame hold.
    pub fn vehicles(&self) -> u32 {
        self.vehicles
    }
}

impl Layer for Traffic {
    fn name(&self) -> &'static str {
        "traffic"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.vehicles = 0;
        let scene = cx.scene;
        let zoom = cx.view.view.zoom;
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && !cx.view.is_globe() && zoom >= MIN_ZOOM;
        let lamps = lamp_gain(&cx.look);
        self.bodies_on = shown && zoom >= MESH_ZOOM;
        self.lamps_on = shown && lamps > 0.0;
        self.on = self.bodies_on || self.lamps_on;
        if !self.on {
            if !shown && !self.tiles.is_empty() && scene.basemap != Basemap::Realistic {
                self.tiles.clear();
            }
            return;
        }
        let ground = scene.stands_on.clone();
        let mut scratch = std::mem::take(&mut self.scratch);
        // (the tile set is borrowed by its update: the upload builds from what it needs of self)
        let uploader = Uploader { layout: &self.layout, uniform: &self.uniform };
        let changed = cx.update_tiles(&mut self.tiles, |gpu, tile, t| uploader.upload(gpu, tile, t, ground.footing(tile), &mut scratch));
        let check = changed || self.behind || self.checked != Some(ground.version());
        self.checked = Some(ground.version());
        self.behind = false;
        let mut visible = std::mem::take(&mut self.visible);
        visible.clear();
        visible.extend(self.tiles.visible().map(|(t, _)| t));
        for &tile in &visible {
            if check {
                let footing = ground.footing(tile);
                if let Some(t) = self.tiles.get_mut(tile)
                    && t.stood_on.as_ref() != Some(&footing)
                {
                    if cx.budget.take(t.bytes()) {
                        t.stand(&cx.gpu.queue, tile, footing, &mut scratch);
                    } else {
                        self.behind = true;
                    }
                }
            }
            if let Some(t) = self.tiles.get(tile) {
                self.vehicles += t.len();
            }
            self.drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        self.visible = visible;
        self.scratch = scratch;
        self.frame_ms = frame_ms(f64::from(cx.view.globals.metres_per_pixel));
        let uniform = TrafficUniform::new(cx.local_now_ms, cx.view.view.longitude, &cx.look);
        cx.gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if self.bodies_on {
            self.light.prepare(cx);
        }
        let params = Params { gain: lamps as f32, ..Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT) };
        self.lamp_params.set_params(&cx.gpu.queue, &params);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !self.on || cx.pass != super::Pass::Map || self.vehicles == 0 {
            return;
        }
        let each = |pass: &mut wgpu::RenderPass<'_>, draw: &dyn Fn(&mut wgpu::RenderPass<'_>, &TileCars)| {
            for &(slot, tile) in &self.drawn {
                let Some(t) = self.tiles.get(tile) else { continue };
                if t.is_empty() {
                    continue;
                }
                cx.bind_frame(pass, slot);
                pass.set_bind_group(3, &t.group, &[]);
                draw(pass, t);
            }
        };
        if self.bodies_on {
            pass.set_pipeline(&self.shadows);
            self.light.bind(pass);
            each(pass, &|pass, t| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..glow::QUAD_VERTICES, 0..t.len());
            });
            pass.set_pipeline(&self.bodies);
            self.light.bind(pass);
            pass.set_vertex_buffer(0, self.meshes.vertices.slice(..));
            pass.set_index_buffer(self.meshes.indices.slice(..), wgpu::IndexFormat::Uint16);
            each(pass, &|pass, t| {
                pass.set_vertex_buffer(1, t.cars.slice(..));
                for (k, (base, indices)) in self.meshes.ranges.iter().enumerate() {
                    let (from, to) = (t.kinds[k], t.kinds[k + 1]);
                    if to > from {
                        pass.draw_indexed(indices.clone(), *base, from..to);
                    }
                }
            });
        }
        if self.bodies_on && self.lamps_on {
            pass.set_pipeline(&self.beams);
            self.light.bind(pass);
            each(pass, &|pass, t| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..glow::QUAD_VERTICES, 0..t.len());
            });
        }
        if self.lamps_on {
            pass.set_pipeline(&self.lamps);
            pass.set_bind_group(glow::PARAMS_GROUP, self.lamp_params.params_group(), &[]);
            each(pass, &|pass, t| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..LAMP_VERTICES, 0..t.len());
            });
        }
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn pending(&self) -> bool {
        self.on && (self.tiles.loading() || self.behind)
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        (self.on && self.vehicles > 0).then_some(now_ms + self.frame_ms)
    }
}

/// What a tile's upload needs of the layer (its tile set borrowed meanwhile).
struct Uploader<'a> {
    layout: &'a wgpu::BindGroupLayout,
    uniform: &'a wgpu::Buffer,
}

impl Uploader<'_> {
    /// A tile's traffic uploaded: its lanes' texture and bind group, its vehicles' buffer.
    fn upload(&self, gpu: &crate::gpu::Gpu, tile: TileIndex, t: TileTraffic, footing: Footing, scratch: &mut Vec<[f32; 4]>) -> TileCars {
        let device = &gpu.device;
        let (w, h) = TileCars::extent(t.texels.len());
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("traffic lanes"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("traffic lanes"),
            layout: self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: self.uniform.as_entire_binding() },
            ],
        });
        let cars = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor { label: Some("vehicles"), contents: bytemuck::cast_slice(&t.cars), usage: wgpu::BufferUsages::VERTEX },
        );
        let mut out = TileCars { texels: t.texels, kinds: t.kinds, texture, group, cars, stood_on: None };
        out.stand(&gpu.queue, tile, footing, scratch);
        out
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
    use rustradar_scene::traffic::{Part, VehicleKind, lamps};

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

    fn lib() -> &'static str {
        crate::shaders::TRAFFIC
    }

    /// The buffers' layouts are the WGSL's; every constant the shaders share with Rust is the same
    /// on both sides (the lanes' step and rows, the clock's wrap, the fades; the lamps' places on
    /// each kind's box; the beams, the lenses).
    #[test]
    fn the_layouts_and_constants_are_the_shaders() {
        assert_eq!(size_of::<Car>(), 24);
        assert_eq!(CAR_LAYOUT.attributes.iter().map(|a| a.offset).collect::<Vec<_>>(), [0, 8, 16, 20]);
        assert_eq!(size_of::<MeshVertex>(), 20);
        assert_eq!(MESH_LAYOUT.attributes.iter().map(|a| a.offset).collect::<Vec<_>>(), [0, 12, 16]);
        let (size, members) = wgsl_members(SHADER, "Traffic");
        assert_eq!(size as usize, size_of::<TrafficUniform>());
        assert_eq!(members.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["seconds", "share", "lamps", "shade"]);
        assert_eq!(wgsl_const(lib(), "LANE_STEP_M"), [traffic::LANE_STEP_M]);
        assert_eq!(wgsl_const(lib(), "LANE_ROW"), [f64::from(traffic::LANE_ROW)]);
        assert_eq!(wgsl_const(lib(), "TRAFFIC_WRAP_S"), [traffic::WRAP_S]);
        assert_eq!(traffic::WRAP_S, glow::SECONDS_WRAP);
        assert_eq!(wgsl_const(lib(), "FADE_M"), [traffic::FADE_M]);
        assert_eq!(wgsl_const(lib(), "RANK_FADE"), [traffic::RANK_FADE]);
        assert_eq!(wgsl_const(SHADER, "MIN_PX"), [MIN_PX]);
        assert_eq!(wgsl_const(SHADER, "NIGHT_FILL"), NIGHT_FILL);
        assert_eq!(wgsl_const(SHADER, "BEAM_M"), [BEAM_M]);
        assert_eq!(wgsl_const(SHADER, "BEAM_SPREAD_M"), [BEAM_SPREAD_M]);
        assert_eq!(wgsl_const(SHADER, "BEAM_PX"), BEAM_PX);
        assert_eq!(wgsl_const(SHADER, "BEAM_STRENGTH"), [BEAM_STRENGTH]);
        assert_eq!(wgsl_const(SHADER, "BEAM_COLOUR"), BEAM_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_COLOUR"), HEAD_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "TAIL_COLOUR"), TAIL_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "LAMP_BEAM_COS"), [LAMP_BEAM_COS]);
        // (each kind's lamps where its mesh has them)
        for (kind, name) in VehicleKind::ALL.iter().zip(["SEDAN", "SUV", "VAN", "TRUCK", "BUS"]) {
            let [head, tail] = lamps(*kind);
            for (wgsl, rust) in [(wgsl_const(glow::SHADER, &format!("HEAD_{name}")), head), (wgsl_const(glow::SHADER, &format!("TAIL_{name}")), tail)] {
                assert!(wgsl.iter().zip(rust).all(|(a, b)| (a - b).abs() < 1e-9), "{name}: {wgsl:?} {rust:?}");
            }
            let (v, _) = rustradar_scene::traffic::mesh(*kind);
            let lens = |part: Part| v.iter().filter(|p| p.part[0] == part as u8).map(|p| p.position).collect::<Vec<_>>();
            let near = |spot: [f64; 3], part: Part| lens(part).iter().any(|p| (f64::from(p[0]) - spot[0]).abs() < 0.06 && (f64::from(p[2]) - spot[2]).abs() < 0.1);
            assert!(near(head, Part::HeadLamp) && near(tail, Part::TailLamp), "{name}");
        }
    }

    /// Frames come as often as the vehicles' motion on the screen needs: 60 a second close in, a
    /// few far out.
    #[test]
    fn frames_follow_the_motion() {
        assert_eq!(frame_ms(0.3), FRAME_MS[0]);
        assert_eq!(frame_ms(100.0), FRAME_MS[1]);
        let mid = frame_ms(2.0);
        assert!(mid > FRAME_MS[0] && mid < FRAME_MS[1]);
        // (the fastest near the camera a pixel a frame)
        assert!((FASTEST_MPS * NEAR / 2.0 * mid / 1000.0 - FRAME_PX).abs() < 1e-9);
    }

    /// The lamps come on through the blue hour and are full at night, off by day; the roads are
    /// busier at noon than at night; the contact shadows lighter at night.
    #[test]
    fn the_frame_s_traffic() {
        let look = |night: f64, twilight: f64| crate::look::Look { night, twilight, ..crate::look::Look::default() };
        assert_eq!(lamp_gain(&look(0.0, 0.0)), 0.0);
        assert_eq!(lamp_gain(&look(1.0, 0.0)), 1.0);
        assert!(lamp_gain(&look(0.0, 1.0)) > 0.4);
        let noon = TrafficUniform::new(NOON, V5.longitude, &look(0.0, 0.0));
        let night = TrafficUniform::new(NIGHT, V5.longitude, &look(1.0, 0.0));
        assert!(noon.share > night.share + 0.2 && night.share > 0.2, "{noon:?} {night:?}");
        assert!(night.shade < noon.shade && night.shade > 0.0);
        assert_eq!(f64::from(noon.seconds), glow::seconds(NOON).round());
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

    /// The layer, telling how many vehicles its last frame drew.
    struct Probe {
        traffic: Traffic,
        vehicles: Rc<Cell<u32>>,
    }

    impl Layer for Probe {
        fn name(&self) -> &'static str {
            "traffic"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.traffic.prepare(cx);
            self.vehicles.set(self.traffic.vehicles());
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.traffic.draw(pass, cx);
        }

        fn drape(&self) -> Drape {
            self.traffic.drape()
        }

        fn pending(&self) -> bool {
            self.traffic.pending()
        }

        fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
            self.traffic.next_frame_ms(now_ms)
        }
    }

    /// `scene` from the fixtures with or without the traffic (drawn last): the picture, how many
    /// vehicles, whether it still waited and when it asked for its next frame.
    fn shot(scene: &SceneInput, with: bool, name: &str) -> Option<(Image, u32, bool, Option<f64>)> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        renderer.remove_layer("traffic");
        let vehicles = Rc::new(Cell::new(0));
        if with {
            let traffic = Traffic::new(&renderer.init(&gpu));
            renderer.add_layer(Box::new(Probe { traffic, vehicles: vehicles.clone() }));
        }
        let image = render_with(&gpu, &mut renderer, scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        let pending = renderer.pending_layers().contains(&"traffic");
        Some((image, vehicles.get(), pending, renderer.next_frame_ms(scene.local_now_ms)))
    }

    /// Pixels that differ between two pictures by more than a little.
    fn changed(a: &Image, b: &Image) -> usize {
        a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 12)).count()
    }

    /// Red tail lamps: red well over green and blue.
    fn red(img: &Image) -> usize {
        img.rgba.chunks_exact(4).filter(|p| p[0] > 110 && i32::from(p[0]) > 2 * i32::from(p[1]) + 20 && i32::from(p[0]) > 2 * i32::from(p[2]) + 20).count()
    }

    /// Stockholm at noon (V5): hundreds of vehicles on the streets, the picture changed on the roads
    /// only a little (vehicles are small), the layer asking for frames while they drive; a second
    /// later they have moved; an hour later (the clock's wrap) they are back where they were.
    #[test]
    fn v5_s_traffic_drives_by_day() {
        // (13:00 by the clock, 12:12 by the sun, a fixed sun: only the traffic moves over the hour,
        // whose share of the day's traffic is the same from 12 to 14)
        let t0 = NOON + 3_600_000.0;
        let mut noon = scene(t0);
        noon.sky.daylight = false;
        let Some((day, vehicles, pending, next)) = shot(&noon, true, "b6-traffic-v5-day.png") else { return };
        let (plain, _, _, _) = shot(&noon, false, "b6-traffic-v5-day-before.png").expect("a GPU");
        let cars = changed(&day, &plain);
        eprintln!("{vehicles} vehicles, {cars} pixels changed");
        assert!(vehicles > 300, "{vehicles}");
        assert!(!pending);
        assert!(cars > 500 && cars < day.rgba.len() / 4 / 20, "{cars}");
        assert!(next.is_some_and(|t| t <= t0 + FRAME_MS[1]), "{next:?}");
        let later = shot(&SceneInput { local_now_ms: t0 + 1000.0, feed_now_ms: t0 + 1000.0, ..noon.clone() }, true, "b6-traffic-v5-day-1s.png").expect("a GPU").0;
        let moved = changed(&day, &later);
        assert!(moved > cars / 4, "{moved} of {cars}");
        let hour = shot(&SceneInput { local_now_ms: t0 + 3_600_000.0, feed_now_ms: t0 + 3_600_000.0, ..noon.clone() }, true, "b6-traffic-v5-day-1h.png").expect("a GPU").0;
        let back = changed(&day, &hour);
        assert!(back < cars / 50, "{back} of {cars}");
    }

    /// Stockholm at 22:00 (V5): red tail lamps and white head lamps on the streets, fewer vehicles
    /// driving than at noon; on the dark basemap no traffic at all (nothing asked for, nothing
    /// drawn, no frames asked for: the picture the one without the layer).
    #[test]
    fn v5_s_traffic_lights_the_night_and_only_on_the_realistic_map() {
        let Some((night, vehicles, pending, _)) = shot(&scene(NIGHT), true, "b6-traffic-v5-night.png") else { return };
        let (plain, _, _, _) = shot(&scene(NIGHT), false, "b6-traffic-v5-night-before.png").expect("a GPU");
        eprintln!("{vehicles} vehicles; red pixels {} -> {}", red(&plain), red(&night));
        assert!(vehicles > 300 && !pending);
        assert!(red(&night) > red(&plain) + 150, "{} -> {}", red(&plain), red(&night));
        let mut dark = scene(NIGHT);
        dark.basemap = Basemap::Dark;
        let (with, vehicles, pending, next) = shot(&dark, true, "b6-traffic-v5-dark.png").expect("a GPU");
        let (without, _, _, _) = shot(&dark, false, "b6-traffic-v5-dark-before.png").expect("a GPU");
        assert_eq!((vehicles, pending, next), (0, false, None));
        assert!(with.rgba == without.rgba, "the dark map's picture is the one without traffic");
    }
}
