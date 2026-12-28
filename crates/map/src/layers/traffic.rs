//! The realistic map's road traffic: cars, SUVs, vans, trucks and buses driving on the roads, by
//! day and night, their head and tail lamps alight after dusk. `scene::traffic` makes each tile's
//! lanes and vehicles (on the worker pool); the GPU drives them (`shaders/lib/traffic.wgsl`), so a
//! frame costs the CPU one small uniform and a few draws a tile.
//!
//! **When**: on the realistic basemap with its ground shown, on the flat map, from zoom
//! [`MIN_ZOOM`] (the bodies from [`MESH_ZOOM`]), within [`MAX_DISTANCE_M`] of the camera: a
//! pitched view's near streets from zoom 13, a top-down one's from about 14 (at 13 its camera is
//! further off than that); the lamps through the blue hour and at night ([`lamp_gain`]). The
//! traffic follows the clock where the view is (`scene::traffic::local_hour`,
//! `scene::traffic::hour_share`): busy at the rush hours, half of it at ten at night, thin in the
//! small hours; it fades out over the last [`FAR_SHARE`] of its distance ([`far`]).
//!
//! **Tiles**: Streets GL's zoom 16 close in (every street), OpenFreeMap's zoom 14 further off (the
//! main roads), picked by distance as the ground's are ([`traffic_lod`]). A tile is its lanes'
//! texels in a texture of its own (group 3, with the frame's [`TrafficUniform`]) and its vehicles'
//! instances (`scene::traffic::Car`), by kind. An airport's access roads are busier near its
//! runways: the runways the app hands the airport paint, kept as they come
//! (`scene::traffic::landside`); the tiles they reach are made again when new ones come.
//!
//! **Drawn** after the trees and before the airfield's lights and the street lamps (the bodies are
//! solid: glows drawn before them would be cut by them), each tile as far as its nearest vehicles
//! show on the screen ([`Detail`]): its contact shadows (a soft dark patch under each vehicle,
//! `DrawState::SHADOW`) and bodies (`shaders/car.wgsl`: one instanced draw a kind, lit by the
//! realistic light, the lamps' lenses alight at night, the street lamps' light on them on a lit
//! road; a tile whose cars are a few pixels long draws them all as one box,
//! `scene::traffic::box_mesh`; none where they are under a pixel), the head lamps' light on the
//! road close in, and at night its lamps (`glow.wgsl`'s `vs_vehicle`, the glow pipeline's look:
//! two white lamps ahead, two red ones behind, each seen from its own side; far off a pair runs
//! into one and a busy lane's dim to a fine line, [`lamp_twin`]). On the 3D terrain the lanes stand
//! on the ground under them (`Drape::Offset`: the texels raised on the CPU by the ground under
//! their tile, again when it changes, within the frame's upload budget).
//!
//! **Frames**: while vehicles show the layer asks for frames ([`Layer::next_frame_ms`]) as often
//! as their motion on the screen needs ([`frame_ms`]: the fastest at the nearest drawn tile a pixel
//! a frame, 30 a second at most); when none shows (zoomed out, another basemap, by day where the
//! bodies are under a pixel) the loop sleeps.

use std::sync::{Arc, Mutex, PoisonError};

use rustradar_core::geo::Basemap;
use rustradar_core::model::Runway;
use rustradar_scene::camera::CAMERA_HEIGHTS;
use rustradar_scene::lod::{Lod, LodViewport, TILE_SIZE, tile_distance_m};
use rustradar_scene::road_widths::RoadWidths;
use rustradar_scene::streets_gl::SGL_ZOOM;
use rustradar_scene::traffic::{self, Car, MeshVertex, RunwayEnds, TileTraffic, VehicleKind};

use super::ground::city::{stretches_come, stretches_reach};
use super::ground::roads::{ROAD_TRAFFIC, Roads};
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
/// No traffic further than this from the camera, metres (`lib/traffic.wgsl`'s `MAX_DISTANCE_M`)...
pub const MAX_DISTANCE_M: f64 = 8_000.0;
/// ...fading out over this last share of it (`FAR_SHARE`).
pub const FAR_SHARE: f64 = 0.25;

/// How much of the traffic shows `d_m` metres from the camera (`lib/traffic.wgsl`'s `car_far`).
pub fn far(d_m: f64) -> f64 {
    let t = ((d_m - (1.0 - FAR_SHARE) * MAX_DISTANCE_M) / (FAR_SHARE * MAX_DISTANCE_M)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// `car.wgsl`'s `MIN_PX`: a vehicle shorter than this on the screen, CSS pixels, has no body.
pub const MIN_PX: f64 = 1.2;
/// The longest vehicle, metres: no tile's bodies are drawn where it would be under [`MIN_PX`].
pub const LONGEST_M: f64 = 12.5;
/// A tile's vehicles are drawn as boxes where a car this long, metres, is under [`BOX_PX`] at the
/// tile's nearest.
pub const BOX_CAR_M: f64 = 4.6;
pub const BOX_PX: f64 = 6.0;
/// How long between frames while vehicles show, ms: often enough that the fastest at the nearest
/// tile drawn moves at most [`FRAME_PX`] a frame ([`frame_ms`]), 30 a second at most, 10 at least.
pub const FRAME_MS: [f64; 2] = [1000.0 / 30.0, 100.0];
pub const FRAME_PX: f64 = 1.0;
/// The fastest vehicle, m/s.
pub const FASTEST_MPS: f64 = 32.0;

/// How long between frames while vehicles show, `pixels_a_metre` at the nearest tile drawn.
pub fn frame_ms(pixels_a_metre: f64) -> f64 {
    let px_per_s = FASTEST_MPS * pixels_a_metre.max(1e-9);
    (1000.0 * FRAME_PX / px_per_s).clamp(FRAME_MS[0], FRAME_MS[1])
}

/// How far a vehicle reaches out of its tile, metres.
const TALLEST_M: f64 = 10.0;

/// How many CSS pixels a metre is at most in `tile` (at its nearest to the camera; its ground between
/// `heights`, metres) in `viewport`:
/// the focal length (deck's camera is [`CAMERA_HEIGHTS`] viewport heights from its target) over
/// the distance, half again for the screen's edges, where a point at a distance is nearer the
/// camera's plane.
pub fn tile_pixels_a_metre<V: LodViewport>(viewport: &V, tile: TileIndex, heights: [f64; 2]) -> f64 {
    1.5 * CAMERA_HEIGHTS * viewport.height() / tile_distance_m(viewport, tile, heights).max(1.0)
}

/// What of a tile is drawn, by how many CSS pixels a metre its nearest vehicles are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detail {
    /// The bodies and their shadows (the longest vehicle over [`MIN_PX`]).
    pub bodies: bool,
    /// As boxes (a car under [`BOX_PX`]).
    pub boxes: bool,
    /// The head lamps' light on the road (its length over `BEAM_PX`'s first).
    pub beams: bool,
}

impl Detail {
    pub fn at(pixels_a_metre: f64) -> Detail {
        Detail { bodies: LONGEST_M * pixels_a_metre >= MIN_PX, boxes: BOX_CAR_M * pixels_a_metre < BOX_PX, beams: BEAM_M * pixels_a_metre >= BEAM_PX[0] }
    }
}

/// How much of the blue hour the lamps show (they come on as the street lamps do).
pub const LAMP_TWILIGHT: f64 = 0.55;
/// `car.wgsl`'s `NIGHT_FILL`: the street's light on the vehicles at night (linear, as the sky's);
/// `LAMP_FILL`, the street lamps' more on a lit road, and `LAMP_SHINE`, how much of it their clear
/// coat mirrors.
pub const NIGHT_FILL: [f64; 3] = [0.05, 0.042, 0.032];
pub const LAMP_FILL: [f64; 3] = [0.3, 0.24, 0.16];
pub const LAMP_SHINE: f64 = 2.5;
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

/// The decode step, on the worker pool: a tile's traffic with the `runways` and the real traffic
/// `known` (none: nothing drives there).
pub fn decode(tile: TileIndex, bytes: &[u8], runways: &[RunwayEnds], known: &RoadWidths) -> Option<TileTraffic> {
    let t = traffic::decode(tile, bytes, tile.z >= SGL_ZOOM, runways, known);
    (!t.is_empty()).then(|| TileTraffic { water: rustradar_scene::tess::ground::has_water(bytes), ..t })
}

/// At most this many runways are kept for the traffic (the oldest go first).
pub const MAX_RUNWAYS: usize = 64;

/// A runway's ends as the traffic takes them.
pub fn runway_ends(r: &Runway) -> RunwayEnds {
    [[r.ends[0].lat, r.ends[0].lon], [r.ends[1].lat, r.ends[1].lon]]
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
    /// The frame's: the clock `now_ms` where the view is (`lat`, `lon`), under `look`.
    pub fn new(now_ms: f64, lat: f64, lon: f64, look: &crate::look::Look) -> Self {
        TrafficUniform {
            seconds: glow::seconds(now_ms) as f32,
            share: traffic::hour_share(traffic::local_hour(now_ms, lat, lon)) as f32,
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

/// `glow.wgsl`'s vehicles' lamps: the head lamps' and the tail lamps' colours, glows' radii
/// (metres) and least and most CSS pixels, and the cosine (between a lamp's way and the way to
/// the camera) under which it is out.
pub const HEAD_COLOUR: [f64; 3] = [1.0, 0.9, 0.72];
pub const HEAD_SIZE_M: f64 = 0.7;
pub const HEAD_PX: [f64; 2] = [1.8, 8.0];
pub const TAIL_COLOUR: [f64; 3] = [1.0, 0.07, 0.02];
pub const TAIL_SIZE_M: f64 = 0.5;
pub const TAIL_PX: [f64; 2] = [1.6, 6.0];
pub const LAMP_BEAM_COS: f64 = -0.3;
/// A vehicle's pair of lamps runs into one sprite as it closes from the second to the first of
/// these, CSS pixels apart on the screen ([`lamp_twin::pair`]).
pub const LAMP_MERGE_PX: [f64; 2] = [1.5, 3.0];
/// A lane's lamps dim as they crowd under this many CSS pixels apart along it, to at least the
/// floor ([`lamp_twin::crowd`]).
pub const LAMP_CROWD_PX: f64 = 10.0;
pub const LAMP_CROWD_FLOOR: f64 = 0.08;
/// A head lamp whose glow's natural size goes from the second to the first of these CSS pixels
/// turns to this colour and dims to this share ([`lamp_twin::head_far`]).
pub const HEAD_FAR_PX: [f64; 2] = [0.3, 2.0];
pub const HEAD_FAR_COLOUR: [f64; 3] = [1.0, 0.78, 0.52];
pub const HEAD_FAR_DIM: f64 = 0.7;

/// `glow.wgsl`'s `vs_vehicle` in f64: how a vehicle's lamps thin out far off.
pub mod lamp_twin {
    use super::{HEAD_FAR_DIM, HEAD_FAR_PX, LAMP_CROWD_FLOOR, LAMP_CROWD_PX, LAMP_MERGE_PX};

    fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// How far apart a pair of lamps `apart_px` CSS pixels apart on the screen stand (1 where
    /// they are, 0 run into one) and how much of its light the second keeps (the same).
    pub fn pair(apart_px: f64) -> f64 {
        smoothstep(LAMP_MERGE_PX[0], LAMP_MERGE_PX[1], apart_px)
    }

    /// How much of its light a lamp of a lane keeps where the lane's vehicles stand `spacing_m`
    /// apart at the busiest hour, `share` of them driving, a metre along it `along_px` CSS pixels.
    pub fn crowd(spacing_m: f64, share: f64, along_px: f64) -> f64 {
        (spacing_m / share.max(0.05) * along_px / LAMP_CROWD_PX).clamp(LAMP_CROWD_FLOOR, 1.0)
    }

    /// How far a head lamp whose glow is `natural_px` CSS pixels round is (0 near, 1 far: warm
    /// and dim), and how much of its light it keeps.
    pub fn head_far(natural_px: f64) -> (f64, f64) {
        let far = 1.0 - smoothstep(HEAD_FAR_PX[0], HEAD_FAR_PX[1], natural_px);
        (far, 1.0 - (1.0 - HEAD_FAR_DIM) * far)
    }
}

/// Each vehicle is drawn as four lamps of six vertices (`glow.wgsl`'s `vs_vehicle`).
pub const LAMP_VERTICES: u32 = 24;

impl ByteSize for TileTraffic {
    fn byte_size(&self) -> usize {
        TileTraffic::byte_size(self)
    }
}

/// The five meshes and the far box in one buffer: each one's first vertex and its indices.
struct Meshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    ranges: [(i32, std::ops::Range<u32>); 5],
    boxed: (i32, std::ops::Range<u32>),
}

impl Meshes {
    fn new(device: &wgpu::Device) -> Self {
        let mut vertices: Vec<MeshVertex> = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        let mut add = |(v, i): (Vec<MeshVertex>, Vec<u16>)| {
            let base = vertices.len() as i32;
            let start = indices.len() as u32;
            vertices.extend(v);
            indices.extend(i);
            (base, start..indices.len() as u32)
        };
        let ranges = VehicleKind::ALL.map(|kind| add(traffic::mesh(kind)));
        let boxed = add(traffic::box_mesh());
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
            boxed,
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
    /// Whether its tile has water (its lamps' reflections are drawn only then).
    water: bool,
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

/// The runways the tiles are made with, shared with the decoding on the worker pool.
type SharedRunways = Arc<Mutex<Arc<Vec<RunwayEnds>>>>;

/// The traffic's layer.
pub struct Traffic {
    tiles: TileSet<TileTraffic, TileCars>,
    meshes: Meshes,
    bodies: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    lamps: wgpu::RenderPipeline,
    /// The lamps mirrored on the water at night (`vs_vehicle_reflect`).
    reflections: wgpu::RenderPipeline,
    beams: wgpu::RenderPipeline,
    /// The lamps' [`Params`] (the glow pipeline's group 2).
    lamp_params: Sprites,
    light: LightUniform,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// The runways known (oldest first), shared with the decoding, and the scene's last list.
    runways: Vec<RunwayEnds>,
    shared: SharedRunways,
    /// The vehicles a day and speed limits known (Sweden).
    roads: Roads,
    seen: Option<Arc<Vec<Runway>>>,
    /// What is drawn this frame: anything, the bodies, the lamps.
    on: bool,
    bodies_on: bool,
    lamps_on: bool,
    drawn: Vec<(FrameSlot, TileIndex, Detail)>,
    /// How many vehicles the tiles drawn hold.
    vehicles: u32,
    /// Whether any shows this frame (a body over a pixel, or a lamp), and how long until the next
    /// frame then ([`frame_ms`]).
    moving: bool,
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
        let reflections = build_blended(
            init,
            &Desc {
                label: "vehicles' lamps on the water",
                module: &glow_module,
                vertex_entry: "vs_vehicle_reflect",
                fragment_entry: "fs_reflect",
                buffers: &[Some(CAR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: glow::REFLECT_STATE,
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
        let shared: SharedRunways = Arc::default();
        let for_decode = Arc::clone(&shared);
        let roads = Roads::new(ROAD_TRAFFIC);
        let known = roads.survey();
        let tiles = init.tile_set(
            sources(),
            LodSelect::new(traffic_lod(), TILE_SIZE).reaching(TALLEST_M),
            TileSetOptions { max_requests: MAX_REQUESTS, refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
            move |tile, bytes, _cancel| {
                let runways = Arc::clone(&for_decode.lock().unwrap_or_else(PoisonError::into_inner));
                Ok(decode(tile, &bytes, &runways, &known.read()))
            },
        );
        Traffic {
            tiles,
            meshes: Meshes::new(device),
            bodies,
            reflections,
            shadows,
            lamps,
            beams,
            lamp_params: Sprites::new(device, glow, "vehicles' lamps"),
            light,
            layout,
            uniform,
            runways: Vec::new(),
            shared,
            roads,
            seen: None,
            on: false,
            bodies_on: false,
            lamps_on: false,
            drawn: Vec::new(),
            vehicles: 0,
            moving: false,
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

    /// The runways known (tests).
    pub fn runways(&self) -> &[RunwayEnds] {
        &self.runways
    }

    /// Takes in the scene's runways: the new ones kept (the oldest past [`MAX_RUNWAYS`] let go),
    /// handed to the decoding, and the tiles they or those let go reach made again.
    fn take_runways(&mut self, runways: &Arc<Vec<Runway>>) {
        if self.seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, runways)) {
            return;
        }
        self.seen = Some(Arc::clone(runways));
        let mut changed: Vec<RunwayEnds> = Vec::new();
        for r in runways.iter().map(runway_ends) {
            if !self.runways.contains(&r) && !changed.contains(&r) {
                changed.push(r);
            }
        }
        if changed.is_empty() {
            return;
        }
        self.runways.extend_from_slice(&changed);
        while self.runways.len() > MAX_RUNWAYS {
            changed.push(self.runways.remove(0));
        }
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(self.runways.clone());
        self.tiles.reload_where(|tile| traffic::runways_reach(tile, &changed));
    }

    /// The frame's uniform, light and lamps' params, `lamps` their brightness.
    fn write_frame(&mut self, cx: &mut PrepareCx<'_>, lamps: f64) {
        let view = &cx.view.view;
        let uniform = TrafficUniform::new(cx.local_now_ms, view.latitude, view.longitude, &cx.look);
        cx.gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if self.bodies_on {
            self.light.prepare(cx);
        }
        let params = Params { gain: lamps as f32, ..Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT) };
        self.lamp_params.set_params(&cx.gpu.queue, &params);
    }

    /// Draws `drawn`'s tiles, each found by `tile`.
    fn draw_tiles<'a>(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, tile: &dyn Fn(TileIndex) -> Option<&'a TileCars>) {
        let each = |pass: &mut wgpu::RenderPass<'_>, which: &dyn Fn(Detail) -> bool, draw: &dyn Fn(&mut wgpu::RenderPass<'_>, &TileCars, Detail)| {
            for &(slot, index, detail) in &self.drawn {
                let Some(t) = tile(index) else { continue };
                if t.is_empty() || !which(detail) {
                    continue;
                }
                cx.bind_frame(pass, slot);
                pass.set_bind_group(3, &t.group, &[]);
                draw(pass, t, detail);
            }
        };
        if self.bodies_on {
            pass.set_pipeline(&self.shadows);
            self.light.bind(pass);
            each(pass, &|d| d.bodies, &|pass, t, _| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..glow::QUAD_VERTICES, 0..t.len());
            });
            pass.set_pipeline(&self.bodies);
            self.light.bind(pass);
            pass.set_vertex_buffer(0, self.meshes.vertices.slice(..));
            pass.set_index_buffer(self.meshes.indices.slice(..), wgpu::IndexFormat::Uint16);
            each(pass, &|d| d.bodies, &|pass, t, detail| {
                pass.set_vertex_buffer(1, t.cars.slice(..));
                if detail.boxes {
                    let (base, indices) = &self.meshes.boxed;
                    pass.draw_indexed(indices.clone(), *base, 0..t.len());
                    return;
                }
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
            each(pass, &|d| d.bodies && d.beams, &|pass, t, _| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..glow::QUAD_VERTICES, 0..t.len());
            });
        }
        if self.lamps_on && self.lamp_params.reflects() && cx.water {
            pass.set_pipeline(&self.reflections);
            pass.set_bind_group(glow::PARAMS_GROUP, self.lamp_params.params_group(), &[]);
            each(pass, &|_| true, &|pass, t, _| {
                if t.water {
                    pass.set_vertex_buffer(0, t.cars.slice(..));
                    pass.draw(0..LAMP_VERTICES, 0..t.len());
                }
            });
        }
        if self.lamps_on {
            pass.set_pipeline(&self.lamps);
            pass.set_bind_group(glow::PARAMS_GROUP, self.lamp_params.params_group(), &[]);
            each(pass, &|_| true, &|pass, t, _| {
                pass.set_vertex_buffer(0, t.cars.slice(..));
                pass.draw(0..LAMP_VERTICES, 0..t.len());
            });
        }
    }
}

impl Layer for Traffic {
    fn name(&self) -> &'static str {
        "traffic"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.vehicles = 0;
        self.moving = false;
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
        self.take_runways(&scene.airport_paint.runways);
        let stretches = stretches_come(&mut self.roads, cx);
        if !stretches.is_empty() {
            self.tiles.reload_where(|tile| stretches_reach(tile, &stretches));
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
        let mut nearest = 0.0f64;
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
            if !cx.in_view(tile, TALLEST_M, TALLEST_M) {
                continue;
            }
            let Some(t) = self.tiles.get(tile).filter(|t| !t.is_empty()) else { continue };
            let px = tile_pixels_a_metre(&cx.view.viewport, tile, cx.ground_under(tile));
            let detail = Detail::at(px);
            if (self.bodies_on && detail.bodies) || self.lamps_on {
                self.moving = true;
                nearest = nearest.max(px);
            }
            self.vehicles += t.len();
            self.drawn.push((cx.tile_frame(tile, 0.0), tile, detail));
        }
        self.visible = visible;
        self.scratch = scratch;
        self.frame_ms = frame_ms(nearest);
        self.write_frame(cx, lamps);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !self.on || cx.pass != super::Pass::Map || self.vehicles == 0 {
            return;
        }
        self.draw_tiles(pass, cx, &|tile| self.tiles.get(tile));
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn pending(&self) -> bool {
        self.on && (self.tiles.loading() || self.behind || self.roads.pending())
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        (self.on && self.moving).then_some(now_ms + self.frame_ms)
    }
}

/// What a tile's upload needs of the layer (its tile set borrowed meanwhile).
struct Uploader<'a> {
    layout: &'a wgpu::BindGroupLayout,
    uniform: &'a wgpu::Buffer,
}

impl Uploader<'_> {
    /// A tile's traffic uploaded: its lanes' texture and bind group, its vehicles' buffer (a tile
    /// of more lanes than the GPU's textures hold rows keeps the vehicles of those it holds).
    fn upload(&self, gpu: &crate::gpu::Gpu, tile: TileIndex, mut t: TileTraffic, footing: Footing, scratch: &mut Vec<[f32; 4]>) -> TileCars {
        let device = &gpu.device;
        let most = (gpu.device.limits().max_texture_dimension_2d.min(traffic::MAX_LANE_ROWS) * traffic::LANE_ROW) as usize;
        if t.texels.len() > most {
            t.texels.truncate(most);
            let mut kinds = [0u32; 6];
            let mut kept = Vec::with_capacity(t.cars.len());
            for k in 0..5 {
                kept.extend(t.cars[t.kinds[k] as usize..t.kinds[k + 1] as usize].iter().filter(|c| (c.lane[0] + c.lane[1]) as usize <= most));
                kinds[k + 1] = kept.len() as u32;
            }
            t.cars = kept;
            t.kinds = kinds;
        }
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
        let mut out = TileCars { texels: t.texels, kinds: t.kinds, texture, group, cars, stood_on: None, water: t.water };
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
        assert_eq!(wgsl_const(lib(), "MAX_DISTANCE_M"), [MAX_DISTANCE_M]);
        assert_eq!(wgsl_const(lib(), "FAR_SHARE"), [FAR_SHARE]);
        assert_eq!(wgsl_const(SHADER, "MIN_PX"), [MIN_PX]);
        assert_eq!(wgsl_const(SHADER, "NIGHT_FILL"), NIGHT_FILL);
        assert_eq!(wgsl_const(SHADER, "LAMP_FILL"), LAMP_FILL);
        assert_eq!(wgsl_const(SHADER, "LAMP_SHINE"), [LAMP_SHINE]);
        assert_eq!(wgsl_const(SHADER, "BEAM_M"), [BEAM_M]);
        assert_eq!(wgsl_const(SHADER, "BEAM_SPREAD_M"), [BEAM_SPREAD_M]);
        assert_eq!(wgsl_const(SHADER, "BEAM_PX"), BEAM_PX);
        assert_eq!(wgsl_const(SHADER, "BEAM_STRENGTH"), [BEAM_STRENGTH]);
        assert_eq!(wgsl_const(SHADER, "BEAM_COLOUR"), BEAM_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_COLOUR"), HEAD_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "TAIL_COLOUR"), TAIL_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "LAMP_BEAM_COS"), [LAMP_BEAM_COS]);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_SIZE_M"), [HEAD_SIZE_M]);
        assert_eq!(wgsl_const(glow::SHADER, "TAIL_SIZE_M"), [TAIL_SIZE_M]);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_PX"), HEAD_PX);
        assert_eq!(wgsl_const(glow::SHADER, "TAIL_PX"), TAIL_PX);
        assert_eq!(wgsl_const(glow::SHADER, "LAMP_MERGE_PX"), LAMP_MERGE_PX);
        assert_eq!(wgsl_const(glow::SHADER, "LAMP_CROWD_PX"), [LAMP_CROWD_PX]);
        assert_eq!(wgsl_const(glow::SHADER, "LAMP_CROWD_FLOOR"), [LAMP_CROWD_FLOOR]);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_FAR_PX"), HEAD_FAR_PX);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_FAR_COLOUR"), HEAD_FAR_COLOUR);
        assert_eq!(wgsl_const(glow::SHADER, "HEAD_FAR_DIM"), [HEAD_FAR_DIM]);
        // (a lane's spacing in its vehicles' kind byte, as `car_spacing_m` reads it)
        for code in [0u8, 7, 31] {
            assert!((rustradar_scene::traffic::spacing_of(code) - 4.0 * 2f64.powf(f64::from(code) * 0.25)).abs() < 1e-9);
        }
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

    /// Frames come as often as the vehicles' motion on the screen needs: 30 a second close in
    /// (this was 60, which made the whole map render two or three times as often as the app's own
    /// refresh close in), a few far out; a tile draws its vehicles as far as they show (bodies
    /// over a pixel, boxes under a few, the beams from a few pixels long); the traffic fades out
    /// over the last quarter of its distance.
    #[test]
    fn frames_and_detail_follow_the_screen() {
        assert_eq!(FRAME_MS[0], 1000.0 / 30.0);
        assert_eq!(frame_ms(10.0), FRAME_MS[0]);
        assert_eq!(frame_ms(0.01), FRAME_MS[1]);
        let mid = frame_ms(0.5);
        assert!(mid > FRAME_MS[0] && mid < FRAME_MS[1]);
        // (the fastest at the nearest tile a pixel a frame)
        assert!((FASTEST_MPS * 0.5 * mid / 1000.0 - FRAME_PX).abs() < 1e-9);
        assert_eq!(Detail::at(10.0), Detail { bodies: true, boxes: false, beams: true });
        assert_eq!(Detail::at(0.5), Detail { bodies: true, boxes: true, beams: true });
        assert_eq!(Detail::at(0.2), Detail { bodies: true, boxes: true, beams: false });
        assert_eq!(Detail::at(0.05), Detail { bodies: false, boxes: true, beams: false });
        assert_eq!(far(0.0), 1.0);
        assert_eq!(far(0.75 * MAX_DISTANCE_M), 1.0);
        assert!((far(0.875 * MAX_DISTANCE_M) - 0.5).abs() < 1e-9);
        assert_eq!(far(MAX_DISTANCE_M), 0.0);
    }

    /// Far off a vehicle's lamps thin out: a pair runs into one lamp's light, not two; a lane's
    /// lamps crowding along it dim so that the light a pixel of the lane stays about one lamp's
    /// over a few pixels, however dense it is; a far head lamp is warmer and dimmer.
    #[test]
    fn far_lamps_thin_to_fine_lines() {
        assert_eq!(lamp_twin::pair(4.0), 1.0);
        assert_eq!(lamp_twin::pair(1.0), 0.0);
        // (two lamps 1 px apart: the first whole, the second gone: one lamp's light)
        let merged = 1.0 + lamp_twin::pair(1.0);
        assert_eq!(merged, 1.0);
        for (spacing, along) in [(20.0, 0.05), (40.0, 0.05), (20.0, 0.1), (60.0, 0.02)] {
            let apart = spacing * along;
            let per_px = lamp_twin::crowd(spacing, 1.0, along) / apart;
            assert!((per_px - 1.0 / LAMP_CROWD_PX).abs() < 1e-9 || lamp_twin::crowd(spacing, 1.0, along) == LAMP_CROWD_FLOOR, "{spacing} {along}: {per_px}");
        }
        assert_eq!(lamp_twin::crowd(60.0, 1.0, 1.0), 1.0);
        // (at night half the vehicles drive: twice as far apart)
        assert!(lamp_twin::crowd(40.0, 0.5, 0.05) > lamp_twin::crowd(40.0, 1.0, 0.05));
        assert_eq!(lamp_twin::head_far(5.0), (0.0, 1.0));
        assert_eq!(lamp_twin::head_far(0.1), (1.0, HEAD_FAR_DIM));
    }

    /// The lamps come on through the blue hour and are full at night, off by day; the roads are
    /// busier at noon than at night; the contact shadows lighter at night.
    #[test]
    fn the_frame_s_traffic() {
        let look = |night: f64, twilight: f64| crate::look::Look { night, twilight, ..crate::look::Look::default() };
        assert_eq!(lamp_gain(&look(0.0, 0.0)), 0.0);
        assert_eq!(lamp_gain(&look(1.0, 0.0)), 1.0);
        assert!(lamp_gain(&look(0.0, 1.0)) > 0.4);
        let noon = TrafficUniform::new(NOON, V5.latitude, V5.longitude, &look(0.0, 0.0));
        let night = TrafficUniform::new(NIGHT, V5.latitude, V5.longitude, &look(1.0, 0.0));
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
        // (13:12 by the sun's hour and summer time, a fixed sun: only the traffic moves over the
        // hour, whose share of the day's traffic is the same from 12 to 14)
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

    /// The traffic with its lamps' reflections on the water or without (else as the layer is).
    struct Mirrored(Traffic, bool);

    impl Layer for Mirrored {
        fn name(&self) -> &'static str {
            "traffic"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.0.prepare(cx);
            if !self.1 {
                let params = Params { gain: self.0.lamp_params.gain(), reflect: 0.0, ..Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT) };
                self.0.lamp_params.set_params(&cx.gpu.queue, &params);
            }
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.0.draw(pass, cx);
        }

        fn drape(&self) -> Drape {
            self.0.drape()
        }

        fn pending(&self) -> bool {
            self.0.pending()
        }
    }

    /// Stockholm at 22:00 (V5, with its water): the vehicles' lamps mirrored on the water hold
    /// still from one frame to the next, not drawn anew each frame with other lengths and ripples
    /// (b10's flicker: each lamp's hash was its place, which moves). A few milliseconds on (the
    /// vehicles a few centimetres further) next to nothing changes where the reflections light the
    /// water (about 1% of it; with the place's hash about 8%).
    #[test]
    fn the_lamps_reflections_hold_still_from_frame_to_frame() {
        let Some(gpu) = gpu() else { return };
        // (the vehicles alone: the street lamps' reflections hold still anyway)
        let shot = |now: f64, reflect: bool, name: &str| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
            for layer in ["traffic", "street-lights"] {
                renderer.remove_layer(layer);
            }
            let traffic = Traffic::new(&renderer.init(&gpu));
            renderer.add_layer(Box::new(Mirrored(traffic, reflect)));
            let image = render_with(&gpu, &mut renderer, &scene(now), 1.0).expect("rendered");
            image.save_png(&shots_dir().join(name)).expect("png");
            image
        };
        let first = shot(NIGHT, true, "b10-traffic-reflections.png");
        let next = shot(NIGHT + 4.0, true, "b10-traffic-reflections-4ms.png");
        let plain = shot(NIGHT, false, "b10-traffic-reflections-none.png");
        let sum = |p: &[u8]| p[..3].iter().map(|&c| i32::from(c)).sum::<i32>();
        let (mut mirrored, mut flickered) = (0, 0);
        for ((a, b), c) in first.rgba.chunks_exact(4).zip(next.rgba.chunks_exact(4)).zip(plain.rgba.chunks_exact(4)) {
            if sum(a) > sum(c) + 6 {
                mirrored += 1;
                if a.iter().zip(b.iter()).take(3).any(|(x, y)| x.abs_diff(*y) > 12) {
                    flickered += 1;
                }
            }
        }
        eprintln!("{mirrored} pixels lit by the lamps' reflections, {flickered} of them changed 4 ms on");
        assert!(mirrored > 100, "{mirrored}");
        assert!(flickered * 30 < mirrored, "{flickered} of {mirrored}");
    }

    /// One synthetic tile's traffic drawn by itself: the GPU's vehicles against their CPU twin.
    struct OneTile {
        traffic: Traffic,
        tile: TileIndex,
        data: Option<TileTraffic>,
        cars: Option<TileCars>,
    }

    impl Layer for OneTile {
        fn name(&self) -> &'static str {
            "one tile's traffic"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            if let Some(data) = self.data.take() {
                let uploader = Uploader { layout: &self.traffic.layout, uniform: &self.traffic.uniform };
                self.cars = Some(uploader.upload(cx.gpu, self.tile, data, Footing::default(), &mut Vec::new()));
            }
            let lamps = lamp_gain(&cx.look);
            let t = &mut self.traffic;
            (t.on, t.bodies_on, t.lamps_on, t.vehicles) = (true, true, lamps > 0.0, 1);
            t.drawn = vec![(cx.tile_frame(self.tile, 0.0), self.tile, Detail { bodies: true, boxes: false, beams: false })];
            t.write_frame(cx, lamps);
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            if cx.pass == crate::layers::Pass::Map {
                self.traffic.draw_tiles(pass, cx, &|tile| self.cars.as_ref().filter(|_| tile == self.tile));
            }
        }
    }

    /// `[lat, lon]` of the share `(u, v)` of `tile`.
    fn lat_lon(tile: TileIndex, [u, v]: [f64; 2]) -> [f64; 2] {
        let n = 2f64.powi(tile.z as i32);
        let (x, y) = ((f64::from(tile.x) + u) / n, (f64::from(tile.y) + v) / n);
        [(std::f64::consts::PI * (1.0 - 2.0 * y)).sinh().atan().to_degrees(), 360.0 * x - 180.0]
    }

    /// A car on a lane east across a tile in Stockholm drawn on the GPU lands where its twin
    /// (`scene::traffic::twin::along`, `twin::place`) puts it, within a pixel, seen from above by
    /// day; at night its head lamps (white) lie ahead of its tail lamps (red) seen from above, and
    /// seen along the lane only its tail lamps show from behind and its head lamps from ahead.
    #[test]
    fn a_vehicle_on_the_gpu_drives_where_its_twin_does() {
        let Some(gpu) = gpu() else { return };
        let tile = TileIndex { x: 36058, y: 19112, z: 16 };
        let size = rustradar_scene::bridges::metres_per_unit(tile);
        let step = traffic::LANE_STEP_M / size;
        let texels: Vec<[f32; 4]> = (0..120).map(|i| [(0.1 + step * f64::from(i)) as f32, 0.5, 0.0, 0.0]).collect();
        let car = Car { lane: [0, 120], motion: [0.37, 40.0], colour: [200, 40, 40, 0], size: [45, 90, 72, VehicleKind::Sedan as u8] };
        let data = TileTraffic { texels: texels.clone(), cars: vec![car], kinds: [0, 1, 1, 1, 1, 1], lanes: 1, water: false };
        let render = |now: f64, pitch: f64, bearing: f64, with: bool, centre: [f64; 2], name: &str| -> (Image, crate::renderer::MapRenderer) {
            let view = ViewState { latitude: centre[0], longitude: centre[1], zoom: 19.0, pitch, bearing, position: None };
            let mut scene = SceneInput::new(view, [600.0, 400.0], 1.0, Basemap::Dark);
            scene.local_now_ms = now;
            scene.feed_now_ms = now;
            // (the sun where it is at `now`: day or night)
            scene.sky = sky::Input { shown: false, weather: Some(PRESETS.sunny), daylight: true };
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.remove_layer("traffic");
            if with {
                let traffic = Traffic::new(&renderer.init(&gpu));
                renderer.add_layer(Box::new(OneTile { traffic, tile, data: Some(data.clone()), cars: None }));
            }
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            image.save_png(&shots_dir().join(name)).expect("png");
            (image, renderer)
        };
        let twin_at = |now: f64| {
            let seconds = f64::from(glow::seconds(now) as f32);
            let (at, way) = traffic::twin::place(&texels, traffic::twin::along(&car, seconds));
            (lat_lon(tile, [at[0], at[1]]), way)
        };
        let (at, way) = twin_at(NOON);
        assert!(way[0] > 0.99, "{way:?}");
        // (the view centred on the twin's place, so the body's height does not move it on the
        // screen: an error along the lane or across it shows as the car off the middle)
        let centre = at;
        let (day, renderer) = render(NOON, 0.0, 0.0, true, centre, "b6-twin-day.png");
        let (plain, _) = render(NOON, 0.0, 0.0, false, centre, "b6-twin-day-before.png");
        let vp = &renderer.view().viewport;
        let [x, y, _] = vp.world_to_pixels(vp.project_position([at[1], at[0], 0.7]));
        let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
        for py in 0..400u32 {
            for px in 0..600u32 {
                let (a, b) = (day.pixel(px, py), plain.pixel(px, py));
                if a.iter().zip(b.iter()).any(|(p, q)| p.abs_diff(*q) > 12) {
                    n += 1.0;
                    sx += f64::from(px) + 0.5;
                    sy += f64::from(py) + 0.5;
                }
            }
        }
        let (gx, gy) = (sx / n, sy / n);
        eprintln!("the car: twin ({x:.2}, {y:.2}), GPU ({gx:.2}, {gy:.2}) of {n} px");
        assert!(n > 100.0, "{n}");
        assert!((gx - x).abs() < 1.0 && (gy - y).abs() < 1.0, "twin ({x}, {y}), GPU ({gx}, {gy})");

        // at night: the head lamps ahead (east, right on the screen) of the tail lamps
        let centre = twin_at(NIGHT).0;
        let white = |p: [u8; 4]| p[0] > 150 && p[1] > 130 && p[2] > 90 && i32::from(p[0]) - i32::from(p[2]) < 110;
        let redp = |p: [u8; 4]| p[0] > 110 && i32::from(p[0]) > 2 * i32::from(p[1]) + 20 && i32::from(p[0]) > 2 * i32::from(p[2]) + 20;
        let centroid = |img: &Image, f: &dyn Fn([u8; 4]) -> bool| {
            let (mut n, mut sx) = (0.0f64, 0.0f64);
            for py in 0..400u32 {
                for px in 0..600u32 {
                    if f(img.pixel(px, py)) {
                        n += 1.0;
                        sx += f64::from(px);
                    }
                }
            }
            (n, sx / n.max(1.0))
        };
        let (top, _) = render(NIGHT, 0.0, 0.0, true, centre, "b6-twin-night-top.png");
        let ((nw, xw), (nr, xr)) = (centroid(&top, &white), centroid(&top, &redp));
        eprintln!("from above: {nw} white px at x {xw:.1}, {nr} red px at x {xr:.1}");
        assert!(nw > 4.0 && nr > 4.0 && xw > xr + 10.0, "{nw} {xw} {nr} {xr}");
        // seen from behind (looking east, the way it drives) and from ahead
        let behind = render(NIGHT, 60.0, 90.0, true, centre, "b6-twin-night-behind.png").0;
        let ahead = render(NIGHT, 60.0, 270.0, true, centre, "b6-twin-night-ahead.png").0;
        let (wb, rb) = (centroid(&behind, &white).0, centroid(&behind, &redp).0);
        let (wa, ra) = (centroid(&ahead, &white).0, centroid(&ahead, &redp).0);
        eprintln!("from behind: {wb} white, {rb} red; from ahead: {wa} white, {ra} red");
        assert!(rb > 4.0 && wb == 0.0, "behind: {wb} white, {rb} red");
        assert!(wa > 4.0 && ra == 0.0, "ahead: {wa} white, {ra} red");
    }
}
