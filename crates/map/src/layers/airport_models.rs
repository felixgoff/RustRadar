//! The realistic map's airport models (`scene::airport_models`): terminals in curtain-wall
//! glazing with plant on their roofs, hangars with their doors and barrel roofs, car parks with
//! cars on their roofs, control towers, the floodlight masts' poles and the jet bridges of the
//! airports near the view, made from their OpenStreetMap bundles (`SceneInput::airport_osm`).
//! Two layers:
//! - [`AirportModels`] (`airport-models`, prepared and drawn just before the realistic buildings):
//!   makes the models on the worker pool from each new bundle, uploads them, draws them in
//!   `shaders/airport_model.wgsl` (lit by the realistic light; glazing that mirrors the sky by day
//!   and shows the lit hall behind it at night, the tower's shaft floodlit), and hands the
//!   buildings' shader and shadows the replace masks and the models' own shadows' footprints
//!   ([`Replaced`], [`ModelCasters`]) so the tile buildings the models stand in for are left out
//!   whole (by their anchors), their shadows with them, the same frame. A new build replaces the
//!   old one on the GPU only once it is uploaded (the tile buildings never come back between); a
//!   build with nothing to draw is done at once.
//! - [`AirportModelLights`] (`airport-model-lights`, with the other glows after the buildings):
//!   the towers' red obstruction lights (by day too, the top one flashing) and the car parks' roof
//!   lamps at night.
//!
//! **Jet bridges** go to the aircraft parked by them ([`models::bridges::dock`]): a bridge moves to
//! the door of one that parks there and back when it leaves, its vertices alone written again; for
//! an aircraft that was not drawn before, it is there at once. Its shadow follows once it stands.
//!
//! **When**: on the realistic basemap with its buildings shown, from zoom [`MIN_ZOOM`]; otherwise
//! nothing is drawn and no tile building is left out (what was made is kept for when they show
//! again). On the 3D terrain every vertex stands on the ground under it (`Drape::Offset`), stood
//! again when that ground changes: each foot once ([`Made::feet`]: a wall's top and bottom share
//! one), into a buffer kept for it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use glam::DVec2;
use rustradar_core::geo::Basemap;
use rustradar_core::model::AirportFeature;
use rustradar_core::motion::aircraft::Phase;
use rustradar_scene::aircraft::GroupModel;
use rustradar_scene::airport_models::bridges::{Cab, Parked, dock};
use rustradar_scene::airport_models::{self as models, AirportModels as Built, Caster, MASK_TEXELS, ModelLight, ModelVertex, ReplaceMask};
use rustradar_scene::tess::buildings::Footprints;
use rustradar_scene::camera::world_to_lng_lat;

use super::aircraft::assets::published;
use super::apron_lights::Floodlit;
use super::ground::load_textures;
use super::buildings_realistic::{Replaced, ReplacedMasks};
use super::{DrawCx, Drape, Init, Layer, PrepareCx, TileIndex};
use crate::frame::FrameSlot;
use crate::jobs::{Job, JobPoll};
use crate::look::LightUniform;
use crate::pipelines::fill::Mesh;
use crate::pipelines::glow::{Anchor, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build};
use crate::shaders;
use crate::state::DrawState;
use crate::textures::Sampling;

/// `shaders/airport_model.wgsl`.
pub const SHADER: &str = include_str!("../shaders/airport_model.wgsl");

/// Drawn from this zoom on (as the tile buildings stand up).
pub const MIN_ZOOM: f64 = 13.0;
/// When the models are made among the pool's jobs: after the tiles in view.
const BUILD_PRIORITY: f64 = 9.0;

/// [`ModelVertex`]'s buffer, its place turned into its anchor's frame: place, normal, surface
/// coordinates, extent (`Float32x3`, `Float32x3`, `Float32x2`, `Float32x2`), material
/// (`Uint8x4`) and tint (`Unorm8x4`), locations 0–5.
pub const VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<ModelVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x2, 4 => Uint8x4, 5 => Unorm8x4],
};

/// Vertex buffer 1: the 3D terrain's height under each vertex, and the apron floodlights' light
/// on the ground under it (`apron_lights::Floodlit`: RGB, 0 to 1; by day none), location 6.
pub const GROUND_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: 4 * size_of::<f32>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![6 => Float32x4],
};

/// `airport_model.wgsl`'s `ModelParams` (group 3): how much of the floodlights' light on the
/// ground the models take (`apron_lights::map_gain` times [`FLOOD_SHARE`]).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelParams {
    pub flood: f32,
    /// How many times higher than an apron's they reach.
    pub reach: f32,
    pub pad: [f32; 2],
}

/// The share of the apron floodlights' light on the ground under them the models take (they
/// stand in it: a bridge's side, a terminal's apron front, a hangar's door).
pub const FLOOD_SHARE: f64 = 0.4;

/// The obstruction lights' and the roof lamps' glows: least and most CSS pixels round.
pub const LIGHT_PIXELS: [f64; 2] = [2.0, 12.0];

/// The models as made on the pool: their vertices in `anchor`'s frame, each one's foot (its place
/// on the ground: a wall's top and bottom share one) for standing them on the ground, the replace
/// masks, and their shadows' footprints.
pub struct Made {
    pub anchor: Anchor,
    pub models: Built,
    /// The vertices' feet (the anchor's frame), and which is each vertex's.
    pub feet: Vec<[f32; 2]>,
    pub foot_of: Vec<u32>,
    pub masks: Arc<Vec<ReplaceMask>>,
    pub casters: Option<Arc<ModelCasters>>,
}

/// Turns a vertex's place (metres from `origin`) into `anchor`'s frame.
fn to_anchor(origin: [f64; 2], anchor: &Anchor, v: &mut ModelVertex) {
    let [u, w, _] = anchor.local(models::place_of(origin, [v.position[0], v.position[1]]), 0.0);
    v.position = [u, w, v.position[2]];
}

/// Makes the models of `features`, their vertices turned into an anchor's frame (u east, v south,
/// metres up).
pub fn make(features: &[AirportFeature]) -> Made {
    let mut models = models::build(features);
    let (origin, anchor) = (models.origin, Anchor::at(models.origin));
    let mut feet: Vec<[f32; 2]> = Vec::new();
    let mut foot_of: Vec<u32> = Vec::with_capacity(models.vertices.len());
    let mut seen: std::collections::HashMap<[u32; 2], u32> = std::collections::HashMap::new();
    for v in &mut models.vertices {
        to_anchor(origin, &anchor, v);
        let [u, w, _] = v.position;
        let foot = *seen.entry([u.to_bits(), w.to_bits()]).or_insert_with(|| {
            feet.push([u, w]);
            (feet.len() - 1) as u32
        });
        foot_of.push(foot);
    }
    let masks = Arc::new(std::mem::take(&mut models.masks));
    let casters = ModelCasters::of(&models.casters).map(Arc::new);
    Made { anchor, models, feet, foot_of, masks, casters }
}

/// The `[lon, lat]` of a place `p` in `anchor`'s frame.
fn lon_lat_of(anchor: &Anchor, p: [f32; 2]) -> [f64; 2] {
    let w = anchor.world + DVec2::new(f64::from(p[0]), -f64::from(p[1])) * Anchor::SCALE;
    world_to_lng_lat(w.to_array())
}

/// What the models' layer hands the lights' layer each frame: the lights, their anchor and the
/// ground they stand on (`None` while the models are not drawn).
#[derive(Debug, Clone, Default)]
pub struct ModelsShown(Arc<Mutex<Option<Shown>>>);

/// The lights shown, their anchor and the ground under them.
type Shown = (Arc<Vec<ModelLight>>, Anchor, super::terrain::ground::Ground);

impl ModelsShown {
    fn get(&self) -> Option<Shown> {
        self.0.lock().ok().and_then(|s| s.clone())
    }

    fn set(&self, shown: Option<Shown>) {
        if let Ok(mut s) = self.0.lock() {
            *s = shown;
        }
    }
}

/// The models on the GPU, and what they were made from.
struct OnGpu {
    of: Arc<Made>,
    lights: Arc<Vec<ModelLight>>,
    mesh: Mesh<ModelVertex>,
    ground: wgpu::Buffer,
    masks: Option<wgpu::TextureView>,
    corners: Vec<[[f64; 2]; 2]>,
    /// The shadows' footprints, the bridges' as they last stood.
    casters: Option<Arc<ModelCasters>>,
    docking: Docking,
}

/// The jet bridges' cabs: where each is and is going.
#[derive(Default)]
struct Docking {
    cabs: Vec<Cab>,
    to: Vec<Cab>,
    /// The aircraft parked by them, and all drawn, when last looked.
    parked: Vec<Parked>,
    drawn: HashSet<u32>,
    /// When the cabs last moved, local ms.
    at_ms: f64,
    moving: bool,
}

/// `airport_model.wgsl`'s pipeline and its group 3 (its params and the buildings' scanned
/// materials), for a layer that draws `ModelVertex`es: the airport models and `layers::objects`.
pub(super) struct ModelShader {
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    params_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Group 3, and whether it was made with the real textures.
    params_group: Option<(bool, wgpu::BindGroup)>,
    pub(super) textures_loading: bool,
}

/// The airport models.
pub struct AirportModels {
    shader: ModelShader,
    light: LightUniform,
    floodlit: Floodlit,
    replaced: Replaced,
    shown_to: ModelsShown,
    /// What the models were made from, and what was made.
    built: Option<Arc<Vec<AirportFeature>>>,
    made: Option<Arc<Made>>,
    building: Option<(Arc<Vec<AirportFeature>>, Job<Made>)>,
    /// What is on the GPU (an older build's until the newer one's is uploaded, so the tile
    /// buildings never come back between).
    gpu: Option<OnGpu>,
    /// Whether what was made waits for the frame's upload budget.
    waiting: bool,
    /// The ground the vertices stand on ([`super::terrain::ground::Ground::version`]: 0 without
    /// the 3D terrain), and the floodlights' light they were given (none by day).
    stood_on: Option<(u64, Option<Arc<rustradar_scene::apron_lights::ApronLights>>)>,
    /// The ground buffer's contents, kept to be written again.
    baked: Vec<[f32; 4]>,
    /// Whether the masks are handed over, and a counter of their versions.
    masks_shown: bool,
    versions: u64,
    /// Whether this frame handed the buildings new masks (one more frame to settle on).
    fresh_masks: bool,
    slot: Option<FrameSlot>,
}

impl ModelShader {
    pub(super) fn new(init: &Init<'_>, label: &str, light: &LightUniform) -> Self {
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
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(label),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<ModelParams>() as u64),
                    },
                    count: None,
                },
                texture(1),
                texture(2),
                texture(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size_of::<ModelParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = shaders::module(device, label, SHADER);
        let pipeline = build(
            init,
            &Desc {
                label,
                module: &module,
                vertex_entry: "vs_model",
                fragment_entry: "fs_model",
                buffers: &[Some(VERTEX_LAYOUT), Some(GROUND_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: DrawState::NO_CULL,
                groups: &[light.layout(), &params_layout],
            },
        );
        ModelShader { pipeline, params, params_layout, sampler: Sampling::Repeat.sampler(device), params_group: None, textures_loading: false }
    }

    /// Its group for this frame, the floodlights' light taken `flood` strong.
    pub(super) fn prepare(&mut self, cx: &mut PrepareCx<'_>, flood: f32) {
        self.prepare_lit(cx, flood, 1.0);
    }

    /// [`Self::prepare`], the floodlights reaching `reach` times as high as an apron's.
    pub(super) fn prepare_lit(&mut self, cx: &mut PrepareCx<'_>, flood: f32, reach: f32) {
        load_textures(cx);
        self.textures_loading = cx.textures.pending();
        let ready = cx.textures.ready;
        if self.params_group.as_ref().is_none_or(|(with, _)| *with != ready) {
            let t = &cx.textures.buildings;
            let group = cx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("models: params"),
                layout: &self.params_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t.color.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&t.normal.view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t.mask.view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            self.params_group = Some((ready, group));
        }
        cx.gpu.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&ModelParams { flood, reach, pad: [0.0; 2] }));
    }

    /// Sets the pipeline and its groups; false before the first [`Self::prepare`].
    pub(super) fn bind(&self, pass: &mut wgpu::RenderPass<'_>, light: &LightUniform) -> bool {
        let Some((_, params)) = &self.params_group else { return false };
        pass.set_pipeline(&self.pipeline);
        light.bind(pass);
        pass.set_bind_group(3, params, &[]);
        true
    }
}

impl AirportModels {
    /// Handing its masks to `replaced` (the realistic buildings') and its lights to `shown_to`,
    /// lit at night by the apron floodlights of `floodlit`.
    pub fn new(init: &Init<'_>, replaced: Replaced, shown_to: ModelsShown, floodlit: Floodlit) -> Self {
        let light = LightUniform::new(&init.gpu.device);
        AirportModels {
            shader: ModelShader::new(init, "airport models", &light),
            light,
            floodlit,
            replaced,
            shown_to,
            built: None,
            made: None,
            building: None,
            gpu: None,
            waiting: false,
            stood_on: None,
            baked: Vec::new(),
            masks_shown: false,
            versions: 0,
            fresh_masks: false,
            slot: None,
        }
    }

    /// What was made (tests).
    pub fn made(&self) -> Option<&Built> {
        self.made.as_deref().map(|m| &m.models)
    }

    /// Uploads `made` (within the frame's budget) in place of what is on the GPU; whether it is.
    fn upload(&mut self, cx: &mut PrepareCx<'_>, made: &Arc<Made>) -> bool {
        if self.gpu.as_ref().is_some_and(|g| Arc::ptr_eq(&g.of, made)) {
            return true;
        }
        let m = &made.models;
        let layers = mask_layers(made.masks.len());
        let bytes = size_of_val(m.vertices.as_slice()) + 4 * m.indices.len() + 16 * m.vertices.len() + layers * (MASK_TEXELS * MASK_TEXELS) as usize;
        if !cx.budget.take(bytes) {
            return false;
        }
        let device = &cx.gpu.device;
        let mesh = Mesh::new(device, "airport models", &m.vertices, &m.indices);
        let ground = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("airport models: ground"),
            size: (16 * m.vertices.len().max(1)) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        // (on the sea until stood on the ground)
        ground.unmap();
        let masks = (!made.masks.is_empty()).then(|| {
            let n = MASK_TEXELS;
            // (GL makes a one-layer texture a plain 2D one, which a 2D-array view cannot show: at
            // least two layers, the spare one empty)
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("airport models: replace masks"),
                size: wgpu::Extent3d { width: n, height: n, depth_or_array_layers: layers as u32 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (layer, mask) in made.masks.iter().enumerate() {
                cx.gpu.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 }, aspect: wgpu::TextureAspect::All },
                    &mask.texels,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n), rows_per_image: Some(n) },
                    wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 1 },
                );
            }
            texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
        });
        let corners = made.masks.iter().map(|k| [k.north_west, k.south_east]).collect();
        let lights = Arc::new(m.lights.clone());
        let rest: Vec<Cab> = m.bridges.iter().map(|b| b.rest).collect();
        let docking = Docking { cabs: rest.clone(), to: rest, ..Default::default() };
        self.gpu = Some(OnGpu { of: made.clone(), lights, mesh, ground, masks, corners, casters: made.casters.clone(), docking });
        self.stood_on = None;
        // (the new masks handed over in the same frame)
        self.masks_shown = false;
        true
    }

    /// Hands the buildings' shader the masks of what is on the GPU (or none), when that changes.
    fn show_masks(&mut self, show: bool) {
        let show = show && self.gpu.is_some();
        if show == self.masks_shown {
            return;
        }
        self.versions += 1;
        let masks = match (&self.gpu, show) {
            (Some(g), true) => ReplacedMasks {
                version: self.versions,
                view: g.masks.clone(),
                corners: g.corners.clone(),
                masks: g.of.masks.clone(),
                casters: g.casters.clone(),
            },
            _ => ReplacedMasks { version: self.versions, ..Default::default() },
        };
        self.replaced.set(masks);
        self.masks_shown = show;
        self.fresh_masks = true;
    }

    /// Moves the jet bridges to the aircraft parked by them, for this frame; those that moved.
    fn dock(&mut self, cx: &PrepareCx<'_>) -> Vec<usize> {
        let Some(g) = &mut self.gpu else { return Vec::new() };
        let (m, d) = (&g.of.models, &mut g.docking);
        if m.bridges.is_empty() {
            return Vec::new();
        }
        let near = |at: DVec2| m.bridges.iter().any(|b| b.rotunda().distance_squared(at) < 120.0 * 120.0);
        let mut parked = Vec::new();
        let mut drawn = HashSet::new();
        for group in &cx.scene.aircraft.scene.groups {
            let GroupModel::Published { name, .. } = &group.model else { continue };
            let Some(model) = published().and_then(|p| p.get(name)).filter(|a| a.gear.is_some()) else { continue };
            for i in &group.instances {
                drawn.insert(i.id);
                let at = m.local([i.pose.lon, i.pose.lat]);
                if i.pose.phase == Phase::Parked && near(at) {
                    parked.push(Parked::new(i.id, at, i.pose.heading, model.length, model.span));
                }
            }
        }
        parked.sort_by_key(|p| p.id);
        let s = ((cx.local_now_ms - d.at_ms) / 1000.0).clamp(0.0, 0.25);
        d.at_ms = cx.local_now_ms;
        let mut changed = vec![false; d.cabs.len()];
        if parked != d.parked {
            for (k, (cab, serves)) in dock(&m.bridges, &parked).into_iter().enumerate() {
                d.to[k] = cab;
                // (the first aircraft drawn: nothing to move from)
                if d.drawn.is_empty() || serves.is_some_and(|id| !d.drawn.contains(&id)) {
                    d.cabs[k] = cab;
                    changed[k] = true;
                }
            }
            d.parked = parked;
        }
        d.drawn = drawn;
        for (k, b) in m.bridges.iter().enumerate() {
            if d.cabs[k] != d.to[k] {
                d.cabs[k] = b.toward(d.cabs[k], d.to[k], s);
                changed[k] = true;
            }
        }
        let was = std::mem::replace(&mut d.moving, d.cabs != d.to);
        if !d.moving && (was || changed.contains(&true)) {
            g.casters = ModelCasters::of(&m.casters_with(&d.cabs)).map(Arc::new);
            self.masks_shown = false;
        }
        (0..changed.len()).filter(|&k| changed[k]).collect()
    }

    fn off(&mut self) {
        self.slot = None;
        self.waiting = false;
        self.show_masks(false);
        self.shown_to.set(None);
    }
}

/// A replace mask texture has at least this many layers (GL's one-layer texture is a plain 2D one,
/// as `textures::stand_in`'s).
pub const MIN_MASK_LAYERS: usize = 2;

/// The layers of a texture of `masks` replace masks.
pub fn mask_layers(masks: usize) -> usize {
    masks.max(MIN_MASK_LAYERS)
}

/// The models' shadows' footprints in a tile's frame of their own (the zoom-16 tile at their
/// origin; places beyond it in its units): those with the foot shade along their walls (the
/// buildings standing on the ground) and all that cast a shadow.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCasters {
    pub tile: TileIndex,
    pub foot: Footprints,
    pub cast: Footprints,
}

impl ModelCasters {
    /// The zoom of [`Self::tile`].
    pub const ZOOM: u32 = 16;

    /// Of `casters` (none: `None`).
    pub fn of(casters: &[Caster]) -> Option<ModelCasters> {
        let first = casters.iter().flat_map(|c| c.rings.iter().flatten()).next()?;
        let scale = f64::from(1u32 << Self::ZOOM);
        let units = |p: [f64; 2]| {
            let [x, y] = rustradar_scene::camera::lng_lat_to_world(p);
            [x / 512.0 * scale, (512.0 - y) / 512.0 * scale]
        };
        let [x0, y0] = units(*first);
        let tile = TileIndex::new(x0.floor() as u32, y0.floor() as u32, Self::ZOOM);
        let mut foot = Footprints::default();
        let mut cast = Footprints::default();
        for c in casters {
            let add = |f: &mut Footprints| {
                f.polygon_starts.push((f.positions.len() / 2) as u32);
                for ring in &c.rings {
                    f.ring_starts.push((f.positions.len() / 2) as u32);
                    // (closed, as a tile's)
                    for p in ring.iter().chain(ring.first()) {
                        let [x, y] = units(*p);
                        f.positions.extend_from_slice(&[(x - f64::from(tile.x)) as f32, (y - f64::from(tile.y)) as f32]);
                    }
                }
                f.heights.push(c.height_m as f32);
            };
            add(&mut cast);
            if c.foot {
                add(&mut foot);
            }
        }
        for f in [&mut foot, &mut cast] {
            f.polygon_starts.push((f.positions.len() / 2) as u32);
            f.ring_starts.push((f.positions.len() / 2) as u32);
        }
        Some(ModelCasters { tile, foot, cast })
    }
}

impl Layer for AirportModels {
    fn name(&self) -> &'static str {
        "airport-models"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.fresh_masks = false;
        let scene = cx.scene;
        let input = &scene.airport_osm;
        let shown = scene.buildings.shown && scene.basemap == Basemap::Realistic && scene.view.zoom >= MIN_ZOOM && !input.features.is_empty();
        if !shown {
            self.building = None;
            self.off();
            return;
        }
        let fresh = self.built.as_ref().is_some_and(|b| Arc::ptr_eq(b, &input.features));
        if !fresh && !self.building.as_ref().is_some_and(|(from, _)| Arc::ptr_eq(from, &input.features)) {
            if self.built.as_ref().is_some_and(|b| **b == *input.features) {
                // (the same bundles again, panned away and back: kept)
                self.built = Some(input.features.clone());
                self.building = None;
            } else {
                let features = input.features.clone();
                let job = cx.tiles.pool.spawn(BUILD_PRIORITY, move |_| make(&features));
                self.building = Some((input.features.clone(), job));
            }
        }
        if let Some((from, job)) = &mut self.building {
            let made = match job.poll() {
                JobPoll::Pending => None,
                JobPoll::Done(made) => Some(made),
                // (a build that failed is not tried again for the same input)
                JobPoll::Cancelled | JobPoll::Lost => Some(Made {
                    anchor: Anchor::at([0.0, 0.0]),
                    models: Built::default(),
                    feet: Vec::new(),
                    foot_of: Vec::new(),
                    masks: Arc::default(),
                    casters: None,
                }),
            };
            if let Some(made) = made {
                self.built = Some(from.clone());
                self.building = None;
                self.made = Some(Arc::new(made));
            }
        }
        let Some(made) = self.made.clone() else {
            self.off();
            return;
        };
        if made.models.indices.is_empty() {
            // (nothing to draw: done, no tile building left out)
            self.gpu = None;
            self.off();
            return;
        }
        // (until the new build is uploaded, the old one stays drawn with its masks)
        self.waiting = !self.upload(cx, &made);
        let mut moved = self.dock(cx);
        let Some(g) = &self.gpu else {
            self.off();
            self.waiting = true;
            return;
        };
        let on = g.of.clone();
        // standing on the 3D terrain's ground, again when that changes; in the floodlights' light
        // at night, again when they change
        let ground = &scene.stands_on;
        let terrain = ground.heights().is_some();
        let version = if terrain { ground.version() } else { 0 };
        let lit = self.floodlit.get();
        let same = |(v, l): &(u64, Option<Arc<_>>)| {
            *v == version
                && match (l, &lit.lights) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (a, b) => a.is_none() && b.is_none(),
                }
        };
        let foot_at = |foot: [f32; 2]| {
            if !terrain && lit.lights.is_none() {
                return [0.0; 4];
            }
            let at = lon_lat_of(&on.anchor, foot);
            let h = if terrain { ground.at(at) as f32 } else { 0.0 };
            let l = lit.lights.as_ref().map_or([0.0; 3], |lights| lights.light_at(at));
            [h, l[0] as f32, l[1] as f32, l[2] as f32]
        };
        if !self.stood_on.as_ref().is_some_and(same) {
            // (each foot once: a wall's top and bottom, a roof's corner on its walls')
            let feet: Vec<[f32; 4]> = on.feet.iter().map(|&foot| foot_at(foot)).collect();
            self.baked.clear();
            self.baked.extend(on.foot_of.iter().map(|&k| feet[k as usize]));
            if !self.baked.is_empty() {
                cx.gpu.queue.write_buffer(&g.ground, 0, bytemuck::cast_slice(&self.baked));
            }
            self.stood_on = Some((version, lit.lights.clone()));
            // (made at rest: those away from it stood where they are)
            moved = (0..on.models.bridges.len()).filter(|&k| g.docking.cabs[k] != on.models.bridges[k].rest).collect();
        }
        for k in moved {
            let b = &on.models.bridges[k];
            let mut vertices = b.mesh(g.docking.cabs[k]);
            debug_assert_eq!(vertices.len(), b.vertices.len());
            for v in &mut vertices {
                to_anchor(on.models.origin, &on.anchor, v);
            }
            let stands: Vec<[f32; 4]> = vertices.iter().map(|v| foot_at([v.position[0], v.position[1]])).collect();
            g.mesh.rewrite(&cx.gpu.queue, b.vertices.start, &vertices);
            cx.gpu.queue.write_buffer(&g.ground, 16 * b.vertices.start as u64, bytemuck::cast_slice(&stands));
        }
        let flood_gain = if lit.lights.is_some() { (lit.gain * FLOOD_SHARE) as f32 } else { 0.0 };
        self.shader.prepare(cx, flood_gain);
        let lights = g.lights.clone();
        self.show_masks(true);
        self.shown_to.set(Some((lights, on.anchor, ground.clone())));
        self.light.prepare(cx);
        self.slot = Some(cx.frames.push(&on.anchor.frame(cx.view)));
    }

    fn pending(&self) -> bool {
        self.building.is_some() || self.fresh_masks || self.waiting || (self.slot.is_some() && self.shader.textures_loading)
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let (Some(slot), Some(g)) = (self.slot, &self.gpu) else { return };
        if !cx.pass.draws(self.drape()) || g.mesh.index_count() == 0 || !self.shader.bind(pass, &self.light) {
            return;
        }
        cx.bind_frame(pass, slot);
        pass.set_vertex_buffer(1, g.ground.slice(..));
        g.mesh.draw(pass);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        // (every frame while a jet bridge moves)
        (self.slot.is_some() && self.gpu.as_ref().is_some_and(|g| g.docking.moving)).then_some(now_ms)
    }
}

/// The glow of a model's light at `position` (its anchor's frame, ground included).
pub fn glow(light: &ModelLight, position: [f32; 3]) -> Instance {
    let i = Instance::new(position, light.colour, light.size_m, light.intensity).pixels(LIGHT_PIXELS[0], LIGHT_PIXELS[1]);
    if light.flash[0] > 0.0 { i.flashing(light.flash[0], 0.0, light.flash[1]) } else { i }
}

/// The models' lights: those lit by day too (obstruction lights) and those only at night.
pub struct AirportModelLights {
    glow: Glow,
    always: Sprites,
    night: Sprites,
    shown: ModelsShown,
    /// The lights written, and the ground they stand on.
    written: Option<(Arc<Vec<ModelLight>>, u64)>,
    slot: Option<FrameSlot>,
}

impl AirportModelLights {
    pub fn with_glow(init: &Init<'_>, glow: Glow, shown: ModelsShown) -> Self {
        AirportModelLights {
            always: Sprites::new(&init.gpu.device, &glow, "airport model lights"),
            night: Sprites::new(&init.gpu.device, &glow, "airport model lamps"),
            glow,
            shown,
            written: None,
            slot: None,
        }
    }
}

impl Layer for AirportModelLights {
    fn name(&self) -> &'static str {
        "airport-model-lights"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let Some((lights, anchor, ground)) = self.shown.get() else {
            self.slot = None;
            return;
        };
        if !self.written.as_ref().is_some_and(|(w, v)| Arc::ptr_eq(w, &lights) && *v == ground.version()) {
            let place = |l: &ModelLight| glow(l, anchor.local(l.at, l.height_m + ground.at(l.at)));
            let always: Vec<Instance> = lights.iter().filter(|l| l.always).map(place).collect();
            let night: Vec<Instance> = lights.iter().filter(|l| !l.always).map(place).collect();
            self.always.write(&cx.gpu.device, &cx.gpu.queue, &always);
            self.night.write(&cx.gpu.device, &cx.gpu.queue, &night);
            self.written = Some((lights, ground.version()));
        }
        self.always.set_params(&cx.gpu.queue, &Params::new(&cx.look, cx.local_now_ms, &GlowStyle::ALWAYS));
        self.night.set_params(&cx.gpu.queue, &Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT));
        self.slot = Some(cx.frames.push(&anchor.frame(cx.view)));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if !cx.pass.draws(self.drape()) {
            return;
        }
        self.always.draw(pass, &self.glow, cx, slot);
        self.night.draw(pass, &self.glow, cx, slot);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.slot?;
        self.always.next_frame_ms(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::AirportFeatureKind as Kind;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::FORMAT;
    use crate::pipelines::fill::tests::wgsl_members;
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;

    /// The shader validates; its vertex is the scene's `ModelVertex`, its params the Rust struct,
    /// and its material numbers the scene's.
    #[test]
    fn the_shader_validates_and_its_vertex_and_materials_are_the_scene_s() {
        let module = crate::shaders::tests::validate("airport_model.wgsl", &crate::shaders::expand(SHADER).expect("libraries known"));
        assert_eq!(VERTEX_LAYOUT.array_stride as usize, size_of::<ModelVertex>());
        let offsets: Vec<u64> = VERTEX_LAYOUT.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(
            offsets,
            [
                std::mem::offset_of!(ModelVertex, position),
                std::mem::offset_of!(ModelVertex, normal),
                std::mem::offset_of!(ModelVertex, uv),
                std::mem::offset_of!(ModelVertex, extent),
                std::mem::offset_of!(ModelVertex, material),
                std::mem::offset_of!(ModelVertex, tint),
            ]
            .map(|o| o as u64)
        );
        assert_eq!(GROUND_LAYOUT.array_stride, 16);
        let (size, members) = wgsl_members(SHADER, "ModelParams");
        assert_eq!(size as usize, size_of::<ModelParams>());
        assert_eq!(members[0], ("flood".to_string(), 0));
        // the materials' numbers
        let constant = |name: &str| {
            let (_, c) = module.constants.iter().find(|(_, c)| c.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no {name}"));
            match module.global_expressions[c.init] {
                wgpu::naga::Expression::Literal(wgpu::naga::Literal::U32(v)) => v,
                ref e => panic!("{name}: {e:?}"),
            }
        };
        for (name, value) in [
            ("MAT_GLASS", models::GLASS),
            ("MAT_CLADDING", models::CLADDING),
            ("MAT_ROOF", models::ROOF),
            ("MAT_PLANT", models::PLANT),
            ("MAT_HANGAR_WALL", models::HANGAR_WALL),
            ("MAT_DOOR", models::DOOR),
            ("MAT_HANGAR_ROOF", models::HANGAR_ROOF),
            ("MAT_CONCRETE", models::CONCRETE),
            ("MAT_CAB_GLASS", models::CAB_GLASS),
            ("MAT_BRIDGE", models::BRIDGE),
            ("MAT_DARK", models::DARK),
            ("MAT_STEEL", models::STEEL),
            ("MAT_DECK", models::DECK),
            ("MAT_DECK_TOP", models::DECK_TOP),
            ("MAT_CAR", models::CAR),
            ("MAT_SKYLIGHT", models::SKYLIGHT),
            ("MAT_SIGN", models::SIGN),
            ("MAT_PAINTED", models::PAINTED),
            ("FLAG_FLOODLIT", models::FLOODLIT),
            ("FLAG_CABIN", models::CABIN),
            ("FLAG_DECK_LIT", models::DECK_LIT),
        ] {
            assert_eq!(constant(name), u32::from(value), "{name}");
        }
        // the signs' letters: one for each of the scene's
        assert!(SHADER.contains(&format!("array<vec2<u32>, {}>(", models::signs::GLYPHS.chars().count())));
        // the car parks' roof lamps' grid, from the deck's frame's origin
        use crate::pipelines::fill::tests::wgsl_const;
        assert_eq!(wgsl_const(SHADER, "DECK_LAMP_SPACING_M"), [models::DECK_LAMP_SPACING_M]);
        assert_eq!(wgsl_const(SHADER, "DECK_LAMP_FIRST_M"), [0.5 * models::DECK_LAMP_SPACING_M - models::BAY_EDGE_M]);
    }

    /// (b9's review) A replace mask texture has two layers at least: GL makes a one-layer texture
    /// a plain 2D one, which the buildings' 2D-array view cannot show (as `textures::stand_in`).
    #[test]
    fn mask_textures_have_two_layers_at_least() {
        assert_eq!(mask_layers(0), 2);
        assert_eq!(mask_layers(1), 2);
        assert_eq!(mask_layers(3), 3);
    }

    fn scene(view: ViewState, features: Vec<AirportFeature>) -> SceneInput {
        let mut scene = SceneInput::new(view, [400.0, 300.0], 1.0, Basemap::Realistic);
        scene.local_now_ms = NOON;
        scene.feed_now_ms = NOON;
        scene.airport_osm = crate::layers::apron_lights::Input { features: Arc::new(features) };
        scene
    }

    /// Prepares frames until the models' layer is done (at most a few seconds); whether it is.
    fn settles(gpu: &crate::gpu::Gpu, renderer: &mut MapRenderer) -> bool {
        for _ in 0..200 {
            renderer.prepare(gpu, NOON);
            if !renderer.pending_layers().contains(&"airport-models") {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        false
    }

    /// (b9's review) A bundle that makes no model (only gates and a stand) leaves the layer done,
    /// not waiting for an upload that never comes; so does a bundle whose models are made after
    /// the style has been switched away and back.
    #[test]
    fn a_bundle_with_nothing_to_model_is_done() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let view = ViewState { latitude: 59.65, longitude: 17.93, zoom: 16.0, pitch: 45.0, bearing: 0.0, position: None };
        let at = |x: f64| [17.93 + x * 1e-4, 59.65];
        let gate = AirportFeature { kind: Kind::Gate, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: vec![at(0.0)], area: false, holes: Vec::new() };
        let stand = AirportFeature { kind: Kind::Stand, points: vec![at(1.0), at(3.0)], ..gate.clone() };
        renderer.update(scene(view, vec![gate.clone(), stand.clone()]));
        assert!(settles(&gpu, &mut renderer), "{:?}", renderer.pending_layers());
        // a terminal: made, uploaded, done; then a style without the models and back
        let terminal = AirportFeature { kind: Kind::Terminal, points: vec![at(0.0), at(4.0), [17.9304, 59.6502], [17.93, 59.6502], at(0.0)], area: true, ..gate.clone() };
        renderer.update(scene(view, vec![gate.clone(), terminal.clone()]));
        assert!(settles(&gpu, &mut renderer), "{:?}", renderer.pending_layers());
        let mut dark = scene(view, vec![gate.clone(), terminal.clone(), stand.clone()]);
        dark.basemap = Basemap::Dark;
        renderer.update(dark);
        assert!(settles(&gpu, &mut renderer), "{:?}", renderer.pending_layers());
        renderer.update(scene(view, vec![gate, terminal, stand]));
        assert!(settles(&gpu, &mut renderer), "{:?}", renderer.pending_layers());
    }

    /// A jet bridge moves, a frame at a time, to an aircraft that comes to park by it, then stands.
    #[test]
    fn a_bridge_moves_to_an_aircraft_that_parks() {
        use rustradar_core::liveries::DEFAULT_LIVERY;
        use rustradar_core::model::LiveFlight;
        use rustradar_core::motion::aircraft::Pose;
        use rustradar_scene::aircraft::{AircraftBuilder, Inputs};
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let view = ViewState { latitude: 59.65, longitude: 17.93, zoom: 17.5, pitch: 45.0, bearing: 0.0, position: None };
        // metres east and north
        let at = |x: f64, y: f64| [17.93 + x / 56_254.0, 59.65 + y / 111_320.0];
        let gate = AirportFeature { kind: Kind::Gate, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: vec![at(0.0, 0.0)], area: false, holes: Vec::new() };
        let terminal = AirportFeature { kind: Kind::Terminal, points: vec![at(-60.0, 0.0), at(60.0, 0.0), at(60.0, 40.0), at(-60.0, 40.0), at(-60.0, 0.0)], area: true, ..gate.clone() };
        let bridge = AirportFeature { kind: Kind::JetBridge, points: vec![at(-14.0, 0.0), at(-14.0, -10.0), at(-14.0, -30.0)], ..gate.clone() };
        let features = Arc::new(vec![gate, terminal, bridge]);
        let flight = LiveFlight { id: 1, lon: 17.93, lat: 59.65, typecode: "A320".into(), icon: "A320".into(), on_ground: true, ..Default::default() };
        let inputs = Inputs { view, size: [400.0, 300.0], exaggeration: 1.0, show_aircraft: true, labelling: false, selected: None, follow: false, hovered: None };
        let mut frame = |ms: f64, phase: Phase| {
            let [lon, lat] = at(0.0, -34.0);
            let pose = Pose { lon, lat, alt_ft: 0.0, heading: 0.0, track: 0.0, pitch: 0.0, bank: 0.0, gear: 1.0, phase };
            let mut s = scene(view, Vec::new());
            s.airport_osm.features = features.clone();
            s.buildings = crate::layers::buildings::Input::SHOWN;
            s.aircraft.scene = AircraftBuilder::new().build(&inputs, published(), [&flight], |_| pose, |_| DEFAULT_LIVERY);
            s.local_now_ms = NOON + ms;
            renderer.update(s);
            renderer.prepare(&gpu, NOON + ms);
            (renderer.next_frame_ms(NOON + ms) == Some(NOON + ms), !renderer.pending_layers().contains(&"airport-models"))
        };
        // taxiing in: the bridge waits
        let ready = std::time::Instant::now();
        while !frame(0.0, Phase::Taxi).1 {
            assert!(ready.elapsed().as_secs() < 60, "never made");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!frame(0.0, Phase::Taxi).0);
        let moving = (1..400).take_while(|&i| frame(f64::from(i) * 200.0, Phase::Parked).0).count();
        assert!((10..200).contains(&moving), "{moving} frames of a fifth of a second");
    }

    /// The models' shadows' footprints: in the zoom-16 tile at their first point, closed rings,
    /// the foot shade's only of what stands on the ground.
    #[test]
    fn the_models_shadows_are_in_a_tile_of_their_own() {
        let ring = vec![[17.93, 59.65], [17.931, 59.65], [17.931, 59.6505], [17.93, 59.6505]];
        let casters = [Caster { rings: vec![ring.clone()], height_m: 15.0, foot: true }, Caster { rings: vec![ring], height_m: 7.0, foot: false }];
        let c = ModelCasters::of(&casters).expect("casters");
        assert_eq!(c.tile.z, ModelCasters::ZOOM);
        assert_eq!((c.cast.len(), c.foot.len()), (2, 1));
        assert_eq!(c.cast.heights, [15.0, 7.0]);
        // (each ring closed: five corners; the first point in the tile's square)
        assert_eq!(c.cast.positions.len(), 2 * 2 * 5);
        assert!((0.0..1.0).contains(&c.cast.positions[0]) && (0.0..1.0).contains(&c.cast.positions[1]));
        assert_eq!(&c.cast.positions[..2], &c.cast.positions[8..10]);
        assert!(ModelCasters::of(&[]).is_none());
    }
}
