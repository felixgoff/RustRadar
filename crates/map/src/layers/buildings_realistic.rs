//! The realistic map's buildings (item R4; doc 04 §7.1–7.3; row 9 of doc 04 §1; row 7 of doc 03
//! §3): `buildings-city-realistic` (`cityBuildingLayer` with `realistic`, G:1039-1092, through
//! `BuildingLayer`, `building-layer.ts`, with `BuildingExtension`, `realistic.ts`), each building
//! in its own façade, roof and colour, a window to each bay, lit by the realistic map's light and
//! its windows lit at night. The tessellation is `rustradar_scene::tess::buildings`'s realistic
//! half ([`tess::tessellate_realistic`]); the shader is `shaders/building.wgsl`.
//!
//! What today's app does, and so this layer:
//! - **When.** With the *buildings* setting on, on the realistic basemap, whenever the camera is
//!   under the clouds, on the globe too (the old app: the flat map only, G:2694), as
//!   [`super::buildings::Buildings`] draws the other basemaps' (its [`BuildingSelect`], reach and
//!   dissolves; far out the realistic light's haze softens them into the distance). The scene builder
//!   sets `SceneInput::buildings` from the setting (`app::scene_builder::base`); this layer works
//!   out the projection and the basemap. When it stops drawing it drops its tiles, as deck
//!   finalizes a layer that leaves the list.
//! - **Tiles** by their distance from the camera (`LodMVTLayer`): [`BuildingSelect`] over
//!   `tess::city_lod()` (`CITY_LOD`: levels 13, 14, 16, bias 0.5, out to the view's reach) with the look-ahead while
//!   zooming, OpenFreeMap's `building` layer at zooms 13 and 14 and Streets GL's `buildings` at its
//!   zoom 16 ([`sources`], `cityBuildingSources`; `io::STREETS_GL` asks for no other zoom, as
//!   `sglFetch` does), 8 requests at once (`maxRequests: 8`), refined by `keepCoarserUntilIn`
//!   ([`Refinement::KeepCoarserUntilIn`]: a coarser tile in place of finer ones until they are all
//!   in, never with them). Decoded on the worker pool, uploaded within the frame's budget, drawn
//!   coarse to fine. So at V5 (zoom 15.5, pitched 60°) every tile is Streets GL's.
//! - **Each tile**, far (zoom 13) or near, extruded: its walls and flat roofs in the building
//!   shader ([`BuildingShader`]: Streets GL's texture arrays, `textures::BuildingTextures`, through
//!   the realistic light, `look::LightUniform`), each building's look seeded by its place in the
//!   world, so it keeps its colour, façade and roof as tiles refine (the old app laid its far tiles
//!   flat and unlit). With `NO_CULL` (depth tested and written), clipped to the tile's square by
//!   fragment (the shader's `discard`), as the plain buildings, and crossfaded between levels as
//!   they are ([`super::buildings::LodFade`]: complementary screen-door bands, roofs included).
//! - **Textures** (doc 04 §5.3): the realistic map's set, started by the first realistic layer that
//!   draws ([`super::ground::load_textures`]); the stand-ins (white, flat, no glow) are bound until
//!   every file is in, and the layer is pending meanwhile (the shots wait for them).
//!
//! For the items after this one: R5 (foot shade, shadows) draws each near tile's
//! [`TileMeshes::footprints`] (cast heights) before its buildings, R6 (pitched roofs,
//! [`super::roofs`]) each Streets GL tile's roof mesh after them, through `vs_roof` and `fs_roof` of
//! the same shader; both go in [`Layer::draw`]'s loop below, tile by tile, in that order
//! (`renderSubLayers`: `[...ground, buildings, ...over]`). R6 also decodes the tiles
//! ([`super::roofs::decode`]): Streets GL's with Overture's heights where they have none
//! (`sglBuildingFetch`) and their roofs. A tile whose heights are not in yet stands as its own data
//! has it until they are, and is then loaded again; the layer is pending meanwhile.
//!
//! - **On the 3D terrain** (item Z3, `terrain::ground`; deck's `TerrainExtension`): a near tile's
//!   buildings and pitched roofs stand on the ground vertex by vertex (an extruded layer is *offset*: each vertex is
//!   raised by the ground under it; the walls' foot shading keeps its own height), through a vertex buffer of the ground's heights under them
//!   ([`Standing`]), worked out on the worker pool as the plain buildings' is
//!   ([`super::buildings`]); the foot shade and shadows are draped into the terrain's covers.
//!
//! How it is checked (the tests below): V5 from the fixtures at noon, each of the nearest walls
//! facing the camera sampled along its top storey on the screen: its brightness repeats once a bay
//! (a window to each bay, `textures::BUILDING_TEXTURES`' window layers); at midwinter night the
//! windows' middles are brighter and warmer than the wall between them. Far tiles stand as the near
//! ones. The layer asks for Streets GL's tiles only on the realistic flat
//! map with the setting on.
//!
//! Deviations, invisible: the walls are vertices of their own with their bays and storeys worked
//! out on the CPU (doc 04 §16.3), not deck's instanced sides; the textures' mip bias is a scale of
//! the gradients (`building.wgsl`'s header); the clip is per pixel, as deck's discard.

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::geo::Basemap;
use rustradar_core::model::Runway;
use rustradar_scene::camera::{lng_lat_to_world, mercator_units_per_meter};
use rustradar_scene::night_windows::AIRSIDE_M;
use rustradar_scene::streets_gl::SGL_ZOOM;
use rustradar_scene::airport_models::ReplaceMask;
use rustradar_scene::tess::buildings::{self as tess, Footprints, RealisticTile, RealisticVertex};
use rustradar_scene::tiles::osm_tile_to_lng_lat;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use super::airport_models::ModelCasters;
use super::building_shadows::BuildingShadows;
use super::buildings::{BuildingSelect, LodFade, extent, faded_frame, shadow_frame, stood};
use super::roofs::{self, Overture, Roofs};
use super::{ByteSize, DrawCx, Init, Layer, Pass, PrepareCx, Refinement, Source, TileIndex, TileSet, TileSetOptions};
use crate::frame::FrameSlot;
use crate::io;
use crate::layers::terrain::ground::{Ground, Standing};
use crate::jobs::Cancel;
use crate::layers::ground::load_textures;
use crate::look::{LightUniform, Look};
use crate::pipelines::fill;
use crate::pipelines::{Desc, build_blended};
use crate::shaders;
use crate::state::{DrawState, color_target, no_color};
use crate::textures::Sampling;

/// `shaders/building.wgsl`.
pub const SHADER: &str = include_str!("../shaders/building.wgsl");

/// The bind group of the buildings' textures (after the light's, group 2).
pub const BUILDING_GROUP: u32 = 3;

/// [`RealisticVertex`]'s buffer: position, normal, uv (`Float32x3`, `Float32x3`, `Float32x2`), the
/// tint (`Unorm8x4`) and the style (`Uint8x4`), locations 0–4.
pub const VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<RealisticVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Uint8x4],
};

/// Vertex buffer 1: the 3D terrain's height under each vertex ([`Standing`], item Z3), location 5.
pub const GROUND_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<f32>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![5 => Float32],
};

/// Vertex buffer 2: each vertex's building's anchor (`tess::Anchors::per_vertex`), location 6:
/// where the airport models' replace masks are read for the building.
pub const ANCHOR_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: 4,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![6 => Unorm16x2],
};

/// The realistic buildings' sources by zoom (`cityBuildingSources` with `realistic`): OpenFreeMap
/// at 13 and 14, Streets GL at its zoom.
pub fn sources() -> Vec<Source> {
    vec![Source::at(io::OPENFREEMAP, tess::SOURCE_ZOOMS.to_vec()), Source::at(io::STREETS_GL, vec![SGL_ZOOM])]
}

impl ByteSize for RealisticTile {
    fn byte_size(&self) -> usize {
        RealisticTile::byte_size(self)
    }
}

/// The decode step, on the worker pool (`None` for a tile with no buildings), without Overture's
/// heights (the layer's own decode has them: [`roofs::decode`]).
pub fn decode(tile: TileIndex, bytes: &[u8], cancel: &Cancel) -> Result<Option<RealisticTile>, String> {
    roofs::decode(tile, bytes, cancel, None)
}

/// A tile on the GPU.
pub struct TileMeshes {
    /// Standing in the building shader (zoom ≥ 14), or flat and unlit.
    pub extruded: bool,
    /// Streets GL's (zoom 16).
    pub sgl: bool,
    pub mesh: fill::Mesh<RealisticVertex>,
    /// How many of its indices, from the first, lie inside the tile (`RealisticTile::inside`).
    pub inside: u32,
    /// What the tile's shadows and foot shade are cast from (R5).
    pub footprints: Footprints,
    /// Its pitched roofs (R6), drawn after its buildings.
    pub roofs: Option<fill::Mesh<RealisticVertex>>,
    /// The 3D terrain's height under each vertex of its buildings, then of its roofs, from
    /// `first_roof` on (item Z3; a far tile's stays at the sea: it is draped).
    pub standing: Standing,
    pub first_roof: u32,
    /// Each vertex's building's anchor (its buildings', its roofs'), and each footprint's
    /// (`tess::Anchors::at`: the shadows of a building an airport model stands in for are left out
    /// with it).
    pub anchors: wgpu::Buffer,
    pub roof_anchors: wgpu::Buffer,
    pub anchor_at: Vec<[f32; 2]>,
    /// How high it stands and how far out of the tile it reaches, metres.
    pub extent: [f64; 2],
}

impl TileMeshes {
    /// Draws `indices` of its buildings with `pipeline` in the tile frame `slot`.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &BuildingShader, pipeline: &wgpu::RenderPipeline, slot: FrameSlot, indices: std::ops::Range<u32>) {
        if indices.is_empty() {
            return;
        }
        shader.begin(pass, pipeline);
        cx.bind_frame(pass, slot);
        self.standing.bind(pass, 1);
        pass.set_vertex_buffer(2, self.anchors.slice(..));
        self.mesh.bind(pass);
        pass.draw_indexed(indices, 0, 0..1);
    }
}

/// A buffer of `anchors`' per-vertex anchors for a mesh of `vertices` vertices.
fn anchor_buffer(device: &wgpu::Device, anchors: &tess::Anchors, vertices: usize) -> wgpu::Buffer {
    let mut contents: Vec<u8> = bytemuck::cast_slice(&anchors.per_vertex(vertices)).to_vec();
    // (wgpu refuses an empty vertex buffer)
    contents.resize(contents.len().max(16), 0);
    wgpu::util::DeviceExt::create_buffer_init(device, &wgpu::util::BufferInitDescriptor { label: Some("building anchors"), contents: &contents, usage: wgpu::BufferUsages::VERTEX })
}

/// The upload step, on the main thread.
pub fn upload(device: &wgpu::Device, tile: TileIndex, (decoded, standing): (RealisticTile, Standing)) -> TileMeshes {
    TileMeshes {
        extent: extent(tile, decoded.vertices.iter().chain(&decoded.roofs).map(|v| v.position)),
        extruded: decoded.extruded,
        sgl: decoded.sgl,
        mesh: fill::Mesh::new(device, "realistic buildings", &decoded.vertices, &decoded.indices),
        inside: decoded.inside,
        roofs: roofs::upload(device, &decoded.roofs),
        standing,
        first_roof: decoded.vertices.len() as u32,
        anchors: anchor_buffer(device, &decoded.anchors, decoded.vertices.len()),
        roof_anchors: anchor_buffer(device, &decoded.roof_anchors, decoded.roofs.len()),
        anchor_at: decoded.anchors.at,
        footprints: decoded.footprints,
    }
}

/// At most this many runways are told to the shader (`building.wgsl`'s `MAX_RUNWAYS`): the nearest
/// airports' first.
pub const MAX_RUNWAYS: usize = 16;

/// At most this many replace masks (`building.wgsl`'s `MAX_MASKS`).
pub const MAX_MASKS: usize = rustradar_scene::airport_models::MAX_MASKS;

/// `building.wgsl`'s `Airfields` (group 3, binding 5): the runways in view as world Mercator
/// offsets from the view centre, for its walls to tell whether they stand at an aerodrome
/// (`night_windows::WindowKind::at`: a big block of no mapped kind is a terminal's hall there, a
/// tower a hotel); and the airport models' replace masks' boxes ([`Replaced`]). 336 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Airfields {
    /// Each runway's centreline: its two ends' `(x, y)`.
    pub runways: [[f32; 4]; MAX_RUNWAYS],
    pub count: u32,
    /// [`AIRSIDE_M`] in world Mercator units at the view's latitude.
    pub reach: f32,
    /// How many of `mask_boxes` hold a mask.
    pub masks: u32,
    pub pad: f32,
    /// Each mask's north-west corner `(x, y)` and its size (east, and north: negative), world
    /// Mercator from the view centre.
    pub mask_boxes: [[f32; 4]; MAX_MASKS],
}

/// The airport models' replace masks (`scene::airport_models::ReplaceMask`), as their layer last
/// uploaded them: a texture array (a layer a mask) and each mask's corners. The buildings' shader
/// leaves the tile buildings out where they are set (a model stands in for them).
#[derive(Debug, Clone, Default)]
pub struct ReplacedMasks {
    /// Made anew with each new set of masks (0: none yet).
    pub version: u64,
    pub view: Option<wgpu::TextureView>,
    /// `[north-west, south-east]` corners, `[lon, lat]`, a layer each.
    pub corners: Vec<[[f64; 2]; 2]>,
    /// The masks themselves (the shadows read them at each tile building's anchor).
    pub masks: Arc<Vec<ReplaceMask>>,
    /// The models' own shadows' footprints.
    pub casters: Option<Arc<ModelCasters>>,
}

/// [`ReplacedMasks`] shared between the airport models (which write it) and the buildings' shader.
#[derive(Debug, Clone, Default)]
pub struct Replaced(Arc<std::sync::Mutex<ReplacedMasks>>);

impl Replaced {
    pub fn get(&self) -> ReplacedMasks {
        self.0.lock().map(|m| m.clone()).unwrap_or_default()
    }

    /// The version held (without cloning the rest).
    pub fn version(&self) -> u64 {
        self.0.lock().map(|m| m.version).unwrap_or(0)
    }

    pub fn set(&self, masks: ReplacedMasks) {
        if let Ok(mut m) = self.0.lock() {
            *m = masks;
        }
    }
}

impl Airfields {
    /// `runways` (the nearest airports' first) from the view centre `reference` (world Mercator),
    /// at `latitude`.
    pub fn new(runways: &[Runway], reference: DVec2, latitude: f64) -> Airfields {
        let mut out = Airfields::zeroed();
        let offset = |lon: f64, lat: f64| {
            let mut d = DVec2::from_array(lng_lat_to_world([lon, lat])) - reference;
            d.x -= 512.0 * (d.x / 512.0).round();
            d.as_vec2()
        };
        for (slot, r) in out.runways.iter_mut().zip(runways) {
            let [a, b] = [&r.ends[0], &r.ends[1]].map(|e| offset(e.lon, e.lat));
            *slot = [a.x, a.y, b.x, b.y];
            out.count += 1;
        }
        out.reach = (AIRSIDE_M * mercator_units_per_meter(latitude)) as f32;
        out
    }

    /// With the replace masks of `corners` (`[north-west, south-east]`, `[lon, lat]`) from the
    /// view centre `reference`.
    pub fn with_masks(mut self, corners: &[[[f64; 2]; 2]], reference: DVec2) -> Airfields {
        let offset = |lon_lat: [f64; 2]| {
            let mut d = DVec2::from_array(lng_lat_to_world(lon_lat)) - reference;
            d.x -= 512.0 * (d.x / 512.0).round();
            d
        };
        self.masks = 0;
        for (slot, [nw, se]) in self.mask_boxes.iter_mut().zip(corners) {
            let (a, b) = (offset(*nw), offset(*se));
            *slot = [a.x as f32, a.y as f32, (b.x - a.x) as f32, (b.y - a.y) as f32];
            self.masks += 1;
        }
        self
    }
}

/// What every draw of the building shader shares: the module, the light (group 2) and the
/// textures with their sampler and the runways in view (group 3, made again when the textures
/// swap in). A layer keeps one, makes its pipelines with it and calls [`Self::prepare`] each frame
/// it draws.
pub struct BuildingShader {
    module: wgpu::ShaderModule,
    light: LightUniform,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// [`Airfields`], written each frame.
    airfields: wgpu::Buffer,
    /// The airport models' replace masks, and an empty one while there are none.
    replaced: Replaced,
    no_masks: wgpu::TextureView,
    /// Group 3, made from the textures as they were (`bound`: ready or not, and the masks'
    /// version).
    group: Option<wgpu::BindGroup>,
    bound: Option<(bool, u64)>,
    /// The masks bound.
    corners: Vec<[[f64; 2]; 2]>,
}

impl BuildingShader {
    pub fn new(init: &Init<'_>, label: &str) -> Self {
        Self::with_replaced(init, label, Replaced::default())
    }

    /// Leaving out the tile buildings where `replaced`'s masks are set.
    pub fn with_replaced(init: &Init<'_>, label: &str, replaced: Replaced) -> Self {
        let device = &init.gpu.device;
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("buildings"),
            entries: &[
                texture(0),
                texture(1),
                texture(2),
                texture(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Airfields>() as u64),
                    },
                    count: None,
                },
                // (the replace masks: read at a building's anchor in the vertex stage too)
                wgpu::BindGroupLayoutEntry { visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ..texture(6) },
            ],
        });
        // (GL makes a one-layer texture a plain 2D one, which a 2D-array view cannot show: two)
        let no_masks = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("buildings: no replace masks"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: super::airport_models::MIN_MASK_LAYERS as u32 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let airfields = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("buildings: airfields"),
            size: size_of::<Airfields>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        BuildingShader {
            module: shaders::module(device, label, SHADER),
            light: LightUniform::new(device),
            layout,
            sampler: Sampling::Repeat.sampler(device),
            airfields,
            replaced,
            no_masks,
            group: None,
            bound: None,
            corners: Vec::new(),
        }
    }

    /// A pipeline of `vertex_entry` (`vs_building`, `vs_roof`) and `fragment_entry`
    /// (`fs_building`, `fs_roof`, `fs_whole`; `fs_depth`, which writes no colour) with `state`, for
    /// [`RealisticVertex`]'s buffer.
    pub fn pipeline(&self, init: &Init<'_>, label: &str, vertex_entry: &str, fragment_entry: &str, state: DrawState) -> wgpu::RenderPipeline {
        let target = if fragment_entry == "fs_depth" { no_color } else { color_target };
        build_blended(
            init,
            &Desc {
                label,
                module: &self.module,
                vertex_entry,
                fragment_entry,
                buffers: &[Some(VERTEX_LAYOUT), Some(GROUND_LAYOUT), Some(ANCHOR_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state,
                groups: &[self.light.layout(), &self.layout],
            },
            target(init.color_format),
        )
    }

    /// This frame's light (written, and returned), and group 3 made again if the textures have
    /// swapped since.
    pub fn prepare(&mut self, cx: &PrepareCx<'_>) -> Look {
        let ready = cx.textures.ready;
        let version = self.replaced.version();
        if self.bound != Some((ready, version)) {
            let masks = self.replaced.get();
            self.corners = if masks.view.is_some() { masks.corners.clone() } else { Vec::new() };
            let mask_view = masks.view.as_ref().unwrap_or(&self.no_masks);
            let t = &cx.textures.buildings;
            self.group = Some(cx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("buildings"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&t.color.view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t.normal.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&t.mask.view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t.glow.view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 5, resource: self.airfields.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(mask_view) },
                ],
            }));
            self.bound = Some((ready, masks.version));
        }
        let airfields = Airfields::new(&cx.scene.airport_paint.runways, cx.view.reference(), cx.view.view.latitude).with_masks(&self.corners, cx.view.reference());
        cx.gpu.queue.write_buffer(&self.airfields, 0, bytemuck::bytes_of(&airfields));
        self.light.prepare(cx)
    }

    /// Whether an airport model's replace mask reaches `tile`, or what hangs over its edge.
    fn masked(&self, tile: TileIndex) -> bool {
        let at = |d: f64| osm_tile_to_lng_lat(f64::from(tile.x) + d, f64::from(tile.y) + d, tile.z);
        let ([west, north], [east, south]) = (at(-0.5), at(1.5));
        self.corners.iter().any(|[nw, se]| nw[0] < east && se[0] > west && nw[1] > south && se[1] < north)
    }

    /// The airport models' masks it leaves the tile buildings out by.
    pub fn replaced(&self) -> &Replaced {
        &self.replaced
    }

    /// Sets `pipeline` and binds groups 2 and 3. After [`Self::prepare`].
    pub fn begin(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        pass.set_pipeline(pipeline);
        self.light.bind(pass);
        if let Some(group) = &self.group {
            pass.set_bind_group(BUILDING_GROUP, group, &[]);
        }
    }
}

/// Row 9 of doc 04 §1: `buildings-city-realistic`.
pub struct BuildingsRealistic {
    tiles: TileSet<(RealisticTile, Standing), TileMeshes>,
    /// The heights its Streets GL tiles lack (R6).
    overture: Overture,
    /// This frame's ground, for the workers ([`stood`]).
    ground: Arc<Mutex<Ground>>,
    shader: BuildingShader,
    /// Every tile: walls and roofs in the building shader.
    walls: wgpu::RenderPipeline,
    /// ...what of them nothing is left out of (`fs_whole`), and its depth (`fs_depth`).
    whole: wgpu::RenderPipeline,
    depth: wgpu::RenderPipeline,
    /// Whether this frame draws, and whether the textures were still loading.
    shown: bool,
    textures_loading: bool,
    /// This frame's light.
    look: Option<Look>,
    /// This frame's tiles in draw order, each with its frame (and whether all of it is drawn) and
    /// its shadows' frame (and whether its buildings are in view: the shadows are draped whatever
    /// the view).
    drawn: Vec<((FrameSlot, bool), FrameSlot, TileIndex, bool)>,
    /// The airport models' shadows' frame this frame (none: none drawn).
    models_shadow: Option<FrameSlot>,
    /// The near tiles' foot shade and shadows (R5).
    shadows: BuildingShadows,
    /// Streets GL's tiles' pitched roofs (R6).
    roofs: Roofs,
    /// Tiles on screen standing on an older ground until a worker has their heights on this one (Z3).
    unstood: usize,
    /// The crossfade as tiles refine.
    fade: LodFade,
}

impl BuildingsRealistic {
    pub fn new(init: &Init<'_>) -> Self {
        Self::with_replaced(init, Replaced::default())
    }

    /// Leaving out the tile buildings the airport models stand in for (`replaced`).
    pub fn with_replaced(init: &Init<'_>, replaced: Replaced) -> Self {
        // (Streets GL's tiles with Overture's heights where they have none: R6)
        let overture = Overture::new(init.tiles);
        let ground = Arc::<Mutex<Ground>>::default();
        let (heights, gpu, under) = (overture.clone(), init.gpu.clone(), Arc::clone(&ground));
        let tiles = init.tile_set(
            sources(),
            BuildingSelect::new(tess::city_lod()),
            TileSetOptions {
                max_requests: tess::MAX_REQUESTS,
                max_cache_bytes: Some(tess::CACHE_BYTES),
                refinement: Refinement::KeepCoarserUntilIn,
                ..Default::default()
            },
            move |tile, bytes, cancel| {
                Ok(roofs::decode(tile, &bytes, cancel, Some(&heights))?.map(|decoded| {
                    let vertices = decoded.vertices.iter().chain(&decoded.roofs);
                    let standing = if decoded.extruded { stood(&gpu, &under, tile, vertices.map(|v| v.position)) } else { Standing::at_sea(&gpu.device, vertices.count()) };
                    (decoded, standing)
                }))
            },
        );
        let shader = BuildingShader::with_replaced(init, "realistic buildings", replaced);
        let pipeline = |fragment_entry| {
            let state = DrawState { behind: fragment_entry == "fs_depth", ..DrawState::NO_CULL };
            shader.pipeline(init, "realistic buildings", "vs_building", fragment_entry, state)
        };
        let [walls, whole, depth] = ["fs_building", "fs_whole", "fs_depth"].map(pipeline);
        let shadows = BuildingShadows::new(init);
        let roofs = Roofs::new(init, &shader);
        BuildingsRealistic {
            tiles,
            overture,
            ground,
            shader,
            walls,
            whole,
            depth,
            shown: false,
            textures_loading: false,
            look: None,
            drawn: Vec::new(),
            models_shadow: None,
            shadows,
            roofs,
            unstood: 0,
            fade: LodFade::default(),
        }
    }

    /// The tile set (tests).
    pub fn tiles(&self) -> &TileSet<(RealisticTile, Standing), TileMeshes> {
        &self.tiles
    }

    /// This frame's tiles in draw order (coarse to fine).
    pub fn drawn(&self) -> impl Iterator<Item = TileIndex> + '_ {
        self.drawn.iter().map(|&(_, _, tile, _)| tile)
    }

    /// The light of the last frame drawn.
    pub fn look(&self) -> Option<&Look> {
        self.look.as_ref()
    }
}

impl Layer for BuildingsRealistic {
    fn name(&self) -> &'static str {
        "buildings-realistic"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.models_shadow = None;
        self.shown = cx.scene.buildings.shown && cx.scene.basemap == Basemap::Realistic;
        if !self.shown {
            // deck drops a layer that leaves the list, its tiles with it
            if !self.tiles.is_empty() {
                self.tiles.clear();
                self.overture.arrived(|_| false);
            }
            self.textures_loading = false;
            self.look = None;
            self.shadows.clear();
            self.fade.clear();
            return;
        }
        let again = self.overture.arrived(|tile| self.tiles.state(tile).is_some());
        if !again.is_empty() {
            self.tiles.reload_where(|tile| again.contains(&tile));
        }
        *self.ground.lock().unwrap_or_else(PoisonError::into_inner) = cx.scene.stands_on.clone();
        cx.update_tiles(&mut self.tiles, |gpu, tile, decoded| upload(&gpu.device, tile, decoded));
        load_textures(cx);
        self.textures_loading = cx.textures.pending();
        self.look = Some(self.shader.prepare(cx));
        self.shadows.prepare(cx, &self.tiles, self.shader.replaced());
        self.models_shadow = self.shadows.models_tile().map(|tile| {
            // (an airport's models are drawn from zoom 13 only: their shadows in full)
            let mut frame = cx.view.tile(tile, 0.0);
            frame.pad = [0.0, 1.0];
            cx.frames.push(&frame)
        });
        // standing on the 3D terrain where it is drawn (Z3)
        let visible: Vec<TileIndex> = self.tiles.visible().map(|(t, _)| t).collect();
        self.unstood = 0;
        for &tile in &visible {
            if let Some(m) = self.tiles.get_mut(tile)
                && m.extruded
            {
                self.unstood += usize::from(m.standing.stand_on(&cx.gpu.queue, &cx.tiles.pool, tile, &cx.scene.stands_on));
            }
        }
        let tiles = &self.tiles;
        for (tile, band) in self.fade.update(Instant::now(), &visible, |t| tiles.get(t).is_some()) {
            let (slot, whole) = faded_frame(cx, tile, band);
            let seen = tiles.get(tile).is_some_and(|m| cx.in_view(tile, m.extent[0], m.extent[1]));
            self.drawn.push(((slot, whole && !self.shader.masked(tile)), shadow_frame(cx, tile), tile, seen));
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !self.shown || !cx.pass.draws(self.drape()) {
            return;
        }
        // stage 9: the foot shade and the shadows draped over the 3D terrain, the buildings standing
        let (draped, standing) = (cx.draws_draped(), cx.pass == Pass::Map);
        if draped && let Some(slot) = self.models_shadow {
            self.shadows.draw_models(pass, cx, slot);
        }
        for &((slot, whole), shadow_slot, tile, seen) in &self.drawn {
            let Some(meshes) = self.tiles.get(tile) else { continue };
            if meshes.mesh.index_count() == 0 {
                continue;
            }
            // the tile's foot shade, then its shadows, on the ground under its buildings (kept by a
            // tile dissolving out to the end: each pixel is darkened once anyway)
            if draped {
                self.shadows.draw_tile(pass, cx, shadow_slot, tile);
            }
            if !standing || !seen {
                continue;
            }
            if whole {
                meshes.draw(pass, cx, &self.shader, &self.whole, slot, 0..meshes.inside);
            }
            // a Streets GL tile's pitched roofs over its buildings (R6)
            if let Some(roofs) = &meshes.roofs {
                self.roofs.draw(pass, cx, &self.shader, (slot, whole), roofs, (&meshes.standing, meshes.first_roof), &meshes.roof_anchors);
            }
        }
        // what may be left out in part comes last, so the GPU skips it behind the rest
        for &((slot, whole), _, tile, _) in self.drawn.iter().filter(|&&(.., seen)| standing && seen) {
            if let Some(meshes) = self.tiles.get(tile) {
                meshes.draw(pass, cx, &self.shader, &self.walls, slot, if whole { meshes.inside } else { 0 }..meshes.mesh.index_count());
            }
        }
    }

    fn draw_depth(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        for &((slot, whole), _, tile, seen) in self.drawn.iter().filter(|_| self.shown) {
            if let Some(meshes) = self.tiles.get(tile).filter(|_| whole && seen) {
                meshes.draw(pass, cx, &self.shader, &self.depth, slot, 0..meshes.inside);
            }
        }
    }

    fn drape(&self) -> super::Drape {
        super::Drape::Part
    }

    fn pending(&self) -> bool {
        self.shown
            && (self.tiles.loading()
                || self.textures_loading
                || self.shadows.pending()
                || self.unstood > 0
                || self.fade.busy()
                || self.overture.awaited_by(|tile| self.tiles.is_selected(tile) || self.tiles.is_visible(tile)))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path as FilePath, PathBuf};
    use std::sync::mpsc::Receiver;
    use std::sync::{Arc, Mutex};

    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::lod::distance_tile_indices;
    use rustradar_scene::tess::buildings::{GLASS, STYLE_BAYS, STYLE_WALL};

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::{DirTiles, FetchRequest, FetchResult, TileFetcher};
    use crate::layers::{buildings, earth, ground, sky};
    use crate::renderer::{MapRenderer, SceneInput};
    use crate::target::CLEAR_RGB;

    /// 2026-06-21 10:00 UTC: noon in Stockholm (the reference pictures' clock).
    const MIDSUMMER: f64 = 1_782_036_000_000.0;
    /// 2026-12-21 22:00 UTC: night over Stockholm.
    const MIDWINTER_NIGHT: f64 = 1_797_890_400_000.0;
    /// V5 (plan section 8): Stockholm city, pitched, at today's pictures' size.
    const V5: ViewState = ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch: 60.0, bearing: 20.0, position: None };
    const V5_SIZE: [f64; 2] = [1440.0, 900.0];
    /// V5's place close in (zoom 18): a bay of 4 m some 13 px on the screen, where the windows show
    /// (at V5 itself a pixel is 1.7 m and the shader evens the windows out over the walls, as
    /// today's picture has them).
    const CLOSE: ViewState = ViewState { zoom: 18.0, ..V5 };
    const CLOSE_SIZE: [f64; 2] = [1100.0, 720.0];

    fn shots_dir() -> PathBuf {
        let dir = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    /// The realistic map at `view` on a `size` canvas at `now`, a fine day's weather: the sky, the
    /// earth, the ground, and the buildings when `buildings`.
    fn realistic(view: ViewState, size: [f64; 2], now: f64, buildings: bool) -> SceneInput {
        let mut scene = SceneInput::new(view, size, 1.0, Basemap::Realistic);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene.buildings = buildings::Input { shown: buildings };
        scene
    }

    fn luma(p: [u8; 4]) -> f64 {
        0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
    }

    #[test]
    fn the_vertex_layout_is_the_scene_s_and_the_shader_validates() {
        shaders::tests::validate("building.wgsl", &shaders::expand(SHADER).expect("libraries known"));
        assert_eq!(VERTEX_LAYOUT.array_stride, 40);
        let offsets: Vec<u64> = VERTEX_LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(
            offsets,
            [
                std::mem::offset_of!(RealisticVertex, position),
                std::mem::offset_of!(RealisticVertex, normal),
                std::mem::offset_of!(RealisticVertex, uv),
                std::mem::offset_of!(RealisticVertex, tint),
                std::mem::offset_of!(RealisticVertex, style),
            ]
            .map(|o| o as u64)
        );
        assert_eq!(sources().len(), 2);
    }

    /// The runways in view go to the shader as world Mercator offsets from the view centre (the
    /// nearest airports' first, at most [`MAX_RUNWAYS`]), with how far from one a building stands
    /// at its aerodrome; the uniform is the WGSL's.
    #[test]
    fn the_runways_in_view_go_to_the_shader_from_the_view_centre() {
        use crate::pipelines::fill::tests::wgsl_members;
        use rustradar_core::model::RunwayEnd;
        let end = |lat: f64, lon: f64| RunwayEnd { ident: String::new(), lat, lon, elevation_ft: None, displaced_ft: 0.0, lights: None };
        // SFO's 10L/28R, about 3.6 km long
        let runway = Runway { ends: [end(37.6286, -122.3934), end(37.6136, -122.3577)], ..Default::default() };
        let view = ViewState { latitude: 37.6150, longitude: -122.3870, zoom: 16.0, pitch: 0.0, bearing: 0.0, position: None };
        let frame = ViewFrame::new(&view, [800.0, 600.0], 1.0, 0.0);
        let a = Airfields::new(&vec![runway.clone(); 20], frame.reference(), view.latitude);
        assert_eq!(a.count as usize, MAX_RUNWAYS);
        let units = rustradar_scene::camera::mercator_units_per_meter(view.latitude);
        let [x0, y0, x1, y1] = a.runways[0].map(f64::from);
        let length = (x1 - x0).hypot(y1 - y0) / units;
        assert!((length - 3500.0).abs() < 300.0, "{length} m");
        // the view centre (the terminals) lies some 1.5 km south-west of it
        let t = (-(x0 * (x1 - x0) + y0 * (y1 - y0)) / ((x1 - x0).powi(2) + (y1 - y0).powi(2))).clamp(0.0, 1.0);
        let off = (x0 + (x1 - x0) * t).hypot(y0 + (y1 - y0) * t) / units;
        assert!(off < AIRSIDE_M && off > 500.0, "{off} m");
        assert!((f64::from(a.reach) / units - AIRSIDE_M).abs() < 1.0);
        assert_eq!(Airfields::new(&[], frame.reference(), 0.0).count, 0);
        let (size, members) = wgsl_members(SHADER, "Airfields");
        assert_eq!(size as usize, size_of::<Airfields>());
        assert_eq!(members.iter().map(|(n, o)| (n.as_str(), *o)).collect::<Vec<_>>(), [("runways", 0), ("count", 256), ("reach", 260), ("masks", 264), ("pad", 268), ("mask_boxes", 272)]);
    }

    #[test]
    fn fixture_tiles_decode_streets_gl_s_and_openfreemap_s() {
        let fixtures = DirTiles::fixtures();
        for (source, tile) in [(io::STREETS_GL, TileIndex::new(36057, 19267, 16)), (io::OPENFREEMAP, TileIndex::new(9014, 4818, 14)), (io::OPENFREEMAP, TileIndex::new(4507, 2409, 13))] {
            let bytes = fixtures.read(source, tile).expect("read").expect("a fixture tile");
            let decoded = decode(tile, &bytes, &Cancel::new()).expect("decoded").expect("buildings");
            assert_eq!(decoded.sgl, tile.z == SGL_ZOOM);
            assert_eq!(decoded.extruded, tile.z >= tess::CITY_CLOSE_ZOOM);
            assert_eq!(ByteSize::byte_size(&decoded), decoded.byte_size());
            let cancel = Cancel::new();
            cancel.cancel();
            assert!(decode(tile, &bytes, &cancel).is_err());
        }
        assert_eq!(decode(TileIndex::new(36057, 19267, 16), &[], &Cancel::new()), Ok(None));
    }

    /// The fixture tiles, with every request noted.
    struct Noted {
        tiles: DirTiles,
        asked: Mutex<Vec<(String, TileIndex)>>,
    }

    impl TileFetcher for Noted {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            self.asked.lock().unwrap_or_else(|e| e.into_inner()).push((request.source.to_string(), request.tile));
            self.tiles.fetch(request)
        }
    }

    /// The night windows' constants are their CPU twin's (`scene::night_windows`), so the GPU
    /// tests can hold the picture to it.
    #[test]
    fn the_night_windows_constants_are_the_twin_s() {
        use crate::pipelines::fill::tests::wgsl_const;
        use rustradar_scene::night_windows as nw;
        let one = |name: &str| wgsl_const(SHADER, name);
        assert_eq!(one("KIND_BITS"), [f64::from(nw::KIND_BITS)]);
        assert_eq!(one("SEED_SHIFT"), [f64::from(nw::SEED_SHIFT)]);
        assert_eq!(one("KIND_RESIDENTIAL"), [f64::from(nw::WindowKind::Residential as u8)]);
        assert_eq!(one("KIND_OFFICE"), [f64::from(nw::WindowKind::Office as u8)]);
        assert_eq!(one("KIND_HALL"), [f64::from(nw::WindowKind::Hall as u8)]);
        assert_eq!(one("KIND_DARK"), [f64::from(nw::WindowKind::Dark as u8)]);
        assert_eq!(one("KIND_BLOCK"), [f64::from(nw::WindowKind::Block as u8)]);
        assert_eq!(one("KIND_TOWER"), [f64::from(nw::WindowKind::Tower as u8)]);
        assert_eq!(one("MAX_RUNWAYS"), [MAX_RUNWAYS as f64]);
        // (the style bit the vertex shader sets is none of the tessellation's)
        assert_eq!(one("STYLE_AIRSIDE")[0] as u8 & (tess::STYLE_WALL | tess::STYLE_BAYS | tess::STYLE_DARK), 0);
        assert_eq!(one("BUILDING_SPREAD"), nw::BUILDING_SPREAD);
        assert_eq!(one("MAX_SHARE"), [nw::MAX_SHARE]);
        assert_eq!(one("SUITE_ON"), nw::SUITE_ON);
        assert_eq!(one("SUITE_OFF"), nw::SUITE_OFF);
        assert_eq!(one("GLAZED_LIGHT"), [nw::GLAZED_LIGHT]);
        assert_eq!(one("FLOOR_SPREAD"), [nw::FLOOR_SPREAD]);
        assert_eq!(one("SUITE_BAYS"), nw::SUITE_BAYS);
        assert_eq!(one("HALL_SUITE_BAYS"), nw::HALL_SUITE_BAYS);
        assert_eq!(one("WARM_SHARE"), nw::WARM_SHARE);
        assert_eq!(one("AMBER_SHARE"), nw::AMBER_SHARE);
        assert_eq!(one("AMBER"), nw::AMBER);
        assert_eq!(one("WARM_WHITE"), nw::WARM_WHITE);
        assert_eq!(one("COOL_WHITE"), nw::COOL_WHITE);
        assert_eq!(one("PANE_BRIGHT"), nw::PANE_BRIGHT);
        assert_eq!(one("WINDOW_PANE"), nw::WINDOW_PANE);
        assert_eq!(one("PANE_AREA"), [nw::PANE_AREA]);
        assert_eq!(one("GLAZED_PANE"), nw::GLAZED_PANE);
        assert_eq!(one("GLAZED_ACROSS"), [nw::GLAZED_ACROSS]);
        assert_eq!(one("HALL_ROWS"), nw::HALL_ROWS);
        assert_eq!(one("GLASS_ROWS"), nw::GLASS_ROWS);
        assert_eq!(one("GLASS_FILL"), [nw::GLASS_FILL]);
        assert_eq!(one("CEILING_STRIP"), nw::CEILING_STRIP);
        assert_eq!(one("HALL_GROUND"), [nw::HALL_GROUND]);
        assert_eq!(one("BLOCK_PX"), [nw::BLOCK_PX]);
        assert_eq!(one("MAX_LEVEL"), [nw::MAX_LEVEL]);
        // (the hash's salts and multipliers are pinned by the GPU read-back test of the windows)
    }

    /// The buildings of the realistic map ask for Streets GL's tiles (G:2694) only on the realistic
    /// basemap, on the flat map, with the setting on: at V5 every one the distance LOD picks (all
    /// zoom 16, none coarser); on the dark map, with the setting off or on the globe, none.
    #[test]
    fn streets_gl_s_buildings_are_asked_for_only_on_the_realistic_flat_map() {
        let Some(gpu) = gpu() else { return };
        let asked = |basemap: Basemap, view: ViewState, shown: bool| {
            let noted = Arc::new(Noted { tiles: DirTiles::fixtures(), asked: Mutex::new(Vec::new()) });
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(noted.clone(), None);
            let mut scene = SceneInput::new(view, V5_SIZE, 1.0, basemap);
            scene.local_now_ms = MIDSUMMER;
            scene.buildings = buildings::Input { shown };
            render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
            let asked = noted.asked.lock().unwrap_or_else(|e| e.into_inner()).clone();
            asked.into_iter().filter(|(source, _)| source == io::STREETS_GL).map(|(_, tile)| tile).collect::<Vec<_>>()
        };
        let wanted = distance_tile_indices(&ViewFrame::new(&V5, V5_SIZE, 1.0, 0.0).viewport, &tess::city_lod(), None, 0.0);
        assert!(!wanted.is_empty() && wanted.iter().all(|t| t.z == SGL_ZOOM), "{wanted:?}");
        let got = asked(Basemap::Realistic, V5, true);
        for tile in &wanted {
            assert!(got.contains(tile), "{tile:?} not asked");
        }
        assert!(got.iter().all(|t| t.z == SGL_ZOOM));
        assert!(asked(Basemap::Dark, V5, true).is_empty());
        assert!(asked(Basemap::Realistic, V5, false).is_empty());
        assert!(asked(Basemap::Realistic, ViewState { zoom: 12.0, ..V5 }, true).is_empty());
    }

    /// V5 from the fixtures by day and at night, beside the same shots without the buildings (the
    /// pixels that change are the buildings'): they stand over much of the view; at night their
    /// walls carry their windows' light (a pixel spans 1.7 m: windows far off gathered into single
    /// dots, each in the light of its suite), warmer and brighter than the ground beside them, the
    /// lights mostly warm. (Since the night batch's dark night the roofs are as dark as the ground:
    /// the lit walls are the brightest quarter of the buildings' pixels, not all of them.)
    #[test]
    fn v5_stands_full_of_buildings_whose_walls_glow_at_night() {
        let Some(gpu) = gpu() else { return };
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        // The street lamps (b5) are left out on purpose: this measures the buildings' own light
        // against the ground, and the lamps' glows and pools on the streets (some hidden by the
        // buildings) would count as the buildings' pixels; the lamps have their own test
        // (`street_lights::tests::v5_s_lamps_light_the_night_and_are_off_by_day`).
        renderer.remove_layer("street-lights");
        renderer.add_layer(Box::new(crate::layers::street_lights::Unlit));
        let mut shot = |now: f64, buildings: bool, name: &str| {
            let image = render_with(&gpu, &mut renderer, &realistic(V5, V5_SIZE, now, buildings), 1.0).expect("rendered");
            assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
            image.save_png(&shots_dir().join(name)).expect("png");
            image
        };
        let day = shot(MIDSUMMER, true, "r4-v5-day.png");
        let bare_day = shot(MIDSUMMER, false, "r4-v5-day-bare.png");
        let night = shot(MIDWINTER_NIGHT, true, "r4-v5-night.png");
        let bare_night = shot(MIDWINTER_NIGHT, false, "r4-v5-night-bare.png");
        assert!(fixtures.misses_in(&V5, V5_SIZE).is_empty(), "the fixtures lack {:?}", fixtures.misses_in(&V5, V5_SIZE));
        let differs = |a: [u8; 4], b: [u8; 4]| (0..3).map(|i| a[i].abs_diff(b[i]) as u32).sum::<u32>() > 6;
        let pixels = (V5_SIZE[0] * V5_SIZE[1]) as usize;
        let (mut covered, mut lit, mut ground) = (0usize, [0.0f64; 4], [0.0f64; 3]);
        let mut building = Vec::new();
        for y in 0..900 {
            for x in 0..1440 {
                if differs(day.pixel(x, y), bare_day.pixel(x, y)) {
                    covered += 1;
                }
                let (n, b) = (night.pixel(x, y), bare_night.pixel(x, y));
                if differs(n, b) {
                    lit[0] += 1.0;
                    lit[1] += luma(n);
                    lit[2] += f64::from(n[0]) - f64::from(n[2]);
                    lit[3] += luma(b);
                    building.push((luma(n), f64::from(n[0]) - f64::from(n[2])));
                } else {
                    ground[0] += 1.0;
                    ground[1] += luma(n);
                    ground[2] += f64::from(n[0]) - f64::from(n[2]);
                }
            }
        }
        let (walls, warmth, under) = (lit[1] / lit[0], lit[2] / lit[0], lit[3] / lit[0]);
        let (open, cold) = (ground[1] / ground[0], ground[2] / ground[0]);
        eprintln!(
            "V5: buildings over {:.1} % of the view by day; at night {:.0} px of buildings, luma {walls:.1} (r − b {warmth:.1}) over ground of {under:.1} where they stand and {open:.1} (r − b {cold:.1}) between them",
            100.0 * covered as f64 / pixels as f64,
            lit[0]
        );
        building.sort_by(|a, b| b.0.total_cmp(&a.0));
        let brightest = &building[..building.len() / 4];
        let lit_walls = brightest.iter().map(|p| p.0).sum::<f64>() / brightest.len() as f64;
        let lit_warmth = brightest.iter().map(|p| p.1).sum::<f64>() / brightest.len() as f64;
        // the lights themselves: the buildings' pixels well over the ground, warm and cool
        let lights: Vec<&(f64, f64)> = building.iter().filter(|p| p.0 > open + 60.0).collect();
        let warm_lights = lights.iter().filter(|p| p.1 > 10.0).count();
        let cool_lights = lights.iter().filter(|p| p.1 < -10.0).count();
        let lights_warmth = lights.iter().map(|p| p.1).sum::<f64>() / lights.len().max(1) as f64;
        eprintln!(
            "the brightest quarter: luma {lit_walls:.1} (r − b {lit_warmth:.1}); {} px of lights (r − b {lights_warmth:.1}), {warm_lights} warm, {cool_lights} cool",
            lights.len()
        );
        assert!(covered * 3 > pixels, "{covered} of {pixels}");
        // Deliberately looser means than when every wall glowed one flat beige: now each building
        // lights its kind's share of rooms at the hour (at 23:00 few offices, a third of the homes),
        // in suites of warm or cool light, and big low boxes stay dark, while the paved streets
        // between them take the town's light. Since the lit-windows rework's review the big blocks
        // of no mapped kind away from an aerodrome (the Riksdag, museums, offices) are offices with
        // windows, no longer glowing glass halls, and far windows are single dots rather than
        // blocks of light spread over the wall: far fewer of the buildings' pixels are lit, so the
        // brightest quarter of them is mostly walls between the lights (its warmth is no longer
        // asked for), and the lights themselves are held to be warm on the mean, mostly warm, some
        // cool.
        assert!(warmth > cold + 2.5, "warm: {warmth} against the ground's {cold}");
        assert!(lights_warmth > cold + 15.0 && lights_warmth > 0.0, "warm: {lights_warmth} against the ground's {cold}");
        assert!(lights.len() > 5000, "{} px of lights", lights.len());
        assert!(warm_lights > 2 * cool_lights && cool_lights * 20 > lights.len(), "{warm_lights} warm and {cool_lights} cool of {}", lights.len());
        assert!(walls > under + 8.0 && walls > open + 8.0, "{walls} against {under} and {open}");
        assert!(lit_walls > under + 30.0 && lit_walls > open + 30.0, "{lit_walls} against {under} and {open}");
    }

    /// One wall of a decoded tile: its ends (tile units), height, bays, storeys and façade, and
    /// its building's colour and lit windows' byte (`tess::wall_windows`).
    #[derive(Debug, Clone, Copy)]
    struct Wall {
        tile: TileIndex,
        a: [f64; 2],
        b: [f64; 2],
        height: f64,
        /// Its first bay's number (round its ring) and how many it has.
        from: f64,
        bays: f64,
        levels: f64,
        normal: [f64; 2],
        facade: u8,
        tint: [u8; 3],
        windows: u8,
    }

    impl Wall {
        /// `[lon, lat]` of the point `s` (0 to 1) along it.
        fn lng_lat(&self, s: f64) -> [f64; 2] {
            let [u, v] = [self.a[0] + (self.b[0] - self.a[0]) * s, self.a[1] + (self.b[1] - self.a[1]) * s];
            osm_tile_to_lng_lat(f64::from(self.tile.x) + u, f64::from(self.tile.y) + v, self.tile.z)
        }

        /// The pixel of the point `bays` along it and `storeys` up it.
        fn pixel(&self, view: &ViewFrame, bays: f64, storeys: f64) -> Option<[u32; 2]> {
            let [lon, lat] = self.lng_lat(bays / self.bays);
            let [x, y, _] = view.viewport.project([lon, lat, self.height * storeys / self.levels]);
            let (w, h) = (f64::from(view.globals.viewport[0]), f64::from(view.globals.viewport[1]));
            (x >= 2.0 && y >= 2.0 && x < w - 2.0 && y < h - 2.0).then_some([x as u32, y as u32])
        }
    }

    /// The walls with a window to each bay (no glass) of `tile`'s decoded buildings, each quad of
    /// `tess::tessellate_realistic` (four vertices, its wall style).
    fn walls_of(tile: TileIndex, decoded: &RealisticTile) -> Vec<Wall> {
        let v = &decoded.vertices;
        let mut out = Vec::new();
        let mut i = 0;
        while i < v.len() {
            if v[i].style[3] & STYLE_WALL == 0 {
                i += 1;
                continue;
            }
            let q = &v[i..i + 4];
            // (not a part on a roof, its storeys counted from its own foot)
            if q[0].style[3] & STYLE_BAYS != 0 && q[0].style[0] != GLASS && q[0].uv[1] == 0.0 {
                out.push(Wall {
                    tile,
                    a: [f64::from(q[0].position[0]), f64::from(q[0].position[1])],
                    b: [f64::from(q[1].position[0]), f64::from(q[1].position[1])],
                    height: f64::from(q[2].position[2]),
                    from: f64::from(q[0].uv[0]),
                    bays: f64::from(q[1].uv[0] - q[0].uv[0]),
                    levels: f64::from(q[2].uv[1]),
                    normal: [f64::from(q[0].normal[0]), f64::from(q[0].normal[1])],
                    facade: q[0].style[0],
                    tint: [q[0].tint[0], q[0].tint[1], q[0].tint[2]],
                    windows: q[0].style[2],
                });
            }
            i += 4;
        }
        out
    }

    /// The walls of `view`'s Streets GL tiles facing its camera, at least `min_bays` bays and three
    /// storeys, a bay and a storey at least 12 px on the screen and every one of their top storey's
    /// bays on it, nearest the camera first.
    fn near_walls(view: &ViewFrame, min_bays: f64) -> Vec<Wall> {
        let fixtures = DirTiles::fixtures();
        let camera = glam::Vec3::from(view.globals.camera_render).as_dvec3();
        let mut walls: Vec<(f64, Wall)> = Vec::new();
        for tile in distance_tile_indices(&view.viewport, &tess::city_lod(), None, 0.0) {
            let Ok(Some(bytes)) = fixtures.read(io::STREETS_GL, tile) else { continue };
            let Ok(Some(decoded)) = decode(tile, &bytes, &Cancel::new()) else { continue };
            for wall in walls_of(tile, &decoded) {
                if wall.bays < min_bays || wall.levels < 3.0 {
                    continue;
                }
                let middle = view.common_offset(wall.lng_lat(0.5), wall.height / 2.0).as_dvec3();
                let to_camera = (camera - middle).truncate().normalize();
                let normal = glam::DVec2::from_array(wall.normal).normalize();
                if normal.dot(to_camera) < 0.4 {
                    continue;
                }
                let top = wall.levels - 0.5;
                let at = |b: f64, s: f64| wall.pixel(view, b, s).map(|[x, y]| glam::DVec2::new(f64::from(x), f64::from(y)));
                let (Some(p0), Some(p1), Some(p2)) = (at(0.0, top - 0.5), at(1.0, top - 0.5), at(0.0, top + 0.5)) else { continue };
                if p0.distance(p1) < 12.0 || p0.distance(p2) < 12.0 {
                    continue;
                }
                if (0..=(wall.bays as u32)).any(|k| at(f64::from(k), top).is_none()) {
                    continue;
                }
                walls.push(((camera - middle).length(), wall));
            }
        }
        walls.sort_by(|a, b| a.0.total_cmp(&b.0));
        walls.into_iter().map(|(_, w)| w).collect()
    }

    /// Close in at V5's place (zoom 18), each of the nearest walls facing the camera sampled along
    /// its top storey: by day, on each of them that faces the sun, the middle of each bay (its
    /// window: dark glass in the façade's texture) differs from the bay's edges (the wall) by much
    /// more than the wall varies (on a wall in the shade the two are close, as the texture has
    /// them). At midwinter night (23:00 there) the windows lit are the ones the CPU twin of the
    /// windows (`scene::night_windows`) lights for that building's kind at that hour, in its light
    /// (warm or cool), well above the wall between them. (Until the lit-windows rework this asked
    /// for about half of the windows lit, warm, whatever the hour: each building's share now comes
    /// from its kind and the hour, so the test holds the GPU to the model window by window.)
    #[test]
    fn close_in_each_bay_has_a_window_and_at_night_the_twin_s_are_lit() {
        use rustradar_scene::night_windows as nw;
        let Some(gpu) = gpu() else { return };
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        let day = render_with(&gpu, &mut renderer, &realistic(CLOSE, CLOSE_SIZE, MIDSUMMER, true), 1.0).expect("rendered");
        day.save_png(&shots_dir().join("r4-close-day.png")).expect("png");
        let night = render_with(&gpu, &mut renderer, &realistic(CLOSE, CLOSE_SIZE, MIDWINTER_NIGHT, true), 1.0).expect("rendered");
        night.save_png(&shots_dir().join("r4-close-night.png")).expect("png");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        let view = ViewFrame::new(&CLOSE, CLOSE_SIZE, 1.0, 0.0);
        let walls = near_walls(&view, 4.0);
        eprintln!("{} walls to look at, the nearest: {:?}", walls.len(), walls.iter().take(6).collect::<Vec<_>>());
        assert!(walls.len() >= 4, "{walls:?}");
        // a bay's window (its middle) and its wall (its edges), on the top storey
        let sample = |image: &Image, wall: &Wall, k: f64, at: &[f64]| -> Option<[f64; 4]> {
            let mut sum = [0.0; 4];
            for &u in at {
                let [x, y] = wall.pixel(&view, k + u, wall.levels - 0.5)?;
                let p = image.pixel(x, y);
                for i in 0..3 {
                    sum[i] += f64::from(p[i]) / at.len() as f64;
                }
                sum[3] += luma(p) / at.len() as f64;
            }
            Some(sum)
        };
        const WINDOW: [f64; 2] = [0.42, 0.58];
        const EDGES: [f64; 2] = [0.08, 0.92];
        // towards the sun at noon, east and north, at the view's centre
        let to_sun = rustradar_core::sun::local_sun(rustradar_core::sun::sun_direction(MIDSUMMER), CLOSE.latitude, CLOSE.longitude);
        let sun = glam::DVec2::new(to_sun[0], to_sun[1]).normalize();
        // the rooms lit there at that hour, as the frame's light has them
        let rooms = nw::rooms_lit(nw::solar_hour(MIDWINTER_NIGHT, CLOSE.longitude));
        let (mut sunny, mut windowed) = (0, 0);
        let mut windows = Vec::new();
        let mut dark_wall = Vec::new();
        for wall in walls.iter().take(6) {
            let mut differences = Vec::new();
            let mut spread = Vec::new();
            // (no runway in view: a block or a tower of no mapped kind is an office)
            let kind = nw::WindowKind::from_code(wall.windows).at(false);
            let twin = nw::Wall::new(kind, nw::building_seed(wall.tint, wall.windows), nw::wall_of(wall.normal), rooms, false);
            let storey = (wall.levels - 0.5).floor() as u32;
            for k in 0..wall.bays as u32 {
                let (Some(window), Some(edge)) = (sample(&day, wall, f64::from(k), &WINDOW), sample(&day, wall, f64::from(k), &EDGES)) else { continue };
                differences.push(window[3] - edge[3]);
                spread.push(edge[3]);
                let (Some(window), Some(edge)) = (sample(&night, wall, f64::from(k), &WINDOW), sample(&night, wall, f64::from(k), &EDGES)) else { continue };
                if !twin.glazed {
                    dark_wall.push(edge[3]);
                }
                windows.push((twin.window(wall.from as u32 + k, storey), window));
            }
            let n = differences.len() as f64;
            let mean = differences.iter().sum::<f64>() / n;
            let edge_mean = spread.iter().sum::<f64>() / n;
            let edge_sd = (spread.iter().map(|e| (e - edge_mean).powi(2)).sum::<f64>() / n).sqrt();
            let facing = glam::DVec2::from_array(wall.normal).normalize().dot(sun);
            eprintln!(
                "wall of façade {} ({} bays, {} storeys, {facing:.2} to the sun, {kind:?}, {:.2} lit): window − wall {mean:.1} by day, the wall's own spread {edge_sd:.1}",
                wall.facade, wall.bays, wall.levels, twin.share
            );
            if facing > 0.6 {
                sunny += 1;
                if mean.abs() > 12.0 && mean.abs() > 3.0 * edge_sd {
                    windowed += 1;
                }
            }
        }
        let median = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let wall_luma = median(&mut dark_wall);
        // lit on the GPU: well above the wall between the windows
        let (mut agree, mut lit, mut lit_luma, mut tinted) = (0usize, 0usize, Vec::new(), 0usize);
        for (twin, gpu) in &windows {
            let on = gpu[3] > wall_luma + 30.0;
            let expected = *twin != [0.0; 3];
            agree += usize::from(on == expected);
            if on && expected {
                lit += 1;
                lit_luma.push(gpu[3]);
                // warm light warm on the screen, cool cool
                tinted += usize::from((twin[0] > twin[2]) == (gpu[0] > gpu[2] + 5.0));
            }
        }
        let share = agree as f64 / windows.len() as f64;
        eprintln!(
            "by day {windowed} of the {sunny} nearest walls in the sun show a window to each bay; at night {agree} of {} windows as the twin has them ({share:.2}), {lit} lit ({tinted} in its light), median luma {:.1} against the wall's {wall_luma:.1}",
            windows.len(),
            median(&mut lit_luma.clone())
        );
        assert!(sunny >= 2 && windowed == sunny, "{windowed} of {sunny} walls in the sun with windows");
        assert!(windows.len() >= 20 && share >= 0.9, "{agree} of {} windows as the twin has them", windows.len());
        assert!(lit >= 3 && lit < windows.len(), "{lit} of {} lit", windows.len());
        assert!(tinted * 10 >= lit * 9, "{tinted} of {lit} in their light");
        assert!(median(&mut lit_luma) > wall_luma + 40.0);
    }

    /// V4's place just onto the flat map (zoom 12.1): every building tile is a far one of zoom 13,
    /// and its buildings stand in their façades as the near tiles' do (the old app laid them flat
    /// and unlit): over the map's clear colour the walls show, lit, in many shades.
    #[test]
    fn far_tiles_stand_as_the_near_ones() {
        let Some(gpu) = gpu() else { return };
        let view = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 12.1, pitch: 45.0, bearing: 30.0, position: None };
        let size = [1440.0, 900.0];
        let frame = ViewFrame::new(&view, size, 1.0, 0.0);
        let wanted = distance_tile_indices(&frame.viewport, &tess::city_lod(), None, 0.0);
        assert!(!wanted.is_empty() && wanted.iter().all(|t| t.z == 13), "{wanted:?}");
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        let mut scene = SceneInput::new(view, size, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDSUMMER;
        scene.buildings = buildings::Input::SHOWN;
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("r4-far-standing.png")).expect("png");
        assert!(fixtures.misses_in(&view, size).is_empty(), "the fixtures lack {:?}", fixtures.misses_in(&view, size));
        for tile in &wanted {
            let bytes = fixtures.read(io::OPENFREEMAP, *tile).expect("read").expect("a fixture tile");
            if let Some(decoded) = decode(*tile, &bytes, &Cancel::new()).expect("decoded") {
                assert!(decoded.extruded && !decoded.footprints.is_empty());
            }
        }
        let drawn: Vec<[u8; 4]> = image.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).filter(|p| p[..3] != CLEAR_RGB).collect();
        let shades: std::collections::HashSet<[u8; 3]> = drawn.iter().map(|p| [p[0], p[1], p[2]]).collect();
        eprintln!("V4 at 12.1: {} px drawn in {} shades", drawn.len(), shades.len());
        assert!(drawn.len() > 2_000 && shades.len() > 500, "{} px, {} shades", drawn.len(), shades.len());
    }
}
