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
//! again). Only the airports in view are drawn ([`Airport`]); their masks, shadows and lights do
//! not depend on it.
//!
//! On the 3D terrain every vertex stands on the ground under it (`Drape::Offset`), stood again on
//! the worker pool when the ground under the airports changes ([`OnGround`]), each foot once
//! ([`Made::feet`]: a wall's top and bottom share one). Until that is done they stand as they stood;
//! a new build is not drawn before it stands.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use glam::DVec2;
use rustradar_core::geo::Basemap;
use rustradar_core::model::AirportFeature;
use rustradar_core::motion::aircraft::Phase;
use rustradar_scene::aircraft::GroupModel;
use rustradar_scene::airport_models::bridges::{Cab, Parked, dock};
use rustradar_scene::airport_models::{self as models, AirportModels as Built, Caster, MASK_TEXELS, ModelLight, ModelVertex, ReplaceMask};
use rustradar_scene::apron_lights::ApronLights;
use rustradar_scene::tess::buildings::Footprints;
use rustradar_scene::camera::{WORLD_SIZE, lng_lat_to_world, world_to_lng_lat};

use super::aircraft::assets::published;
use super::apron_lights::Floodlit;
use super::ground::load_textures;
use super::buildings_realistic::{Replaced, ReplacedMasks};
use super::terrain::ground::{Footing, Ground};
use super::{DrawCx, Drape, Init, Layer, PrepareCx, TileIndex};
use crate::frame::FrameSlot;
use crate::jobs::{Job, JobPoll, Pool};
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

/// The zoom of the tiles the ground under an airport is compared by ([`OnGround`]) and airports are
/// told apart by ([`Airport`]): a kilometre or two across.
const TILE_ZOOM: u32 = 14;

/// The tile of [`TILE_ZOOM`] at `[lon, lat]`.
pub(super) fn tile_of(lon_lat: [f64; 2]) -> TileIndex {
    let [x, y] = lng_lat_to_world(lon_lat);
    let tiles = f64::from(1u32 << TILE_ZOOM) / WORLD_SIZE;
    TileIndex::new((x.rem_euclid(WORLD_SIZE) * tiles) as u32, ((WORLD_SIZE - y) * tiles) as u32, TILE_ZOOM)
}

/// The tiles of the rectangle round `corners`.
pub(super) fn tiles_between(corners: &[TileIndex]) -> impl Iterator<Item = TileIndex> + use<> {
    let span = |of: fn(&TileIndex) -> u32| corners.iter().map(of).min().unwrap_or_default()..=corners.iter().map(of).max().unwrap_or_default();
    let (across, down) = (span(|t| t.x), span(|t| t.y));
    across.flat_map(move |x| down.clone().map(move |y| TileIndex::new(x, y, TILE_ZOOM)))
}

/// Something of the airports' that stands on the 3D terrain (heights, lights in their places),
/// worked out on the worker pool, and again when the ground under it changes: until then it stands
/// as it stood (as [`super::terrain::ground::Standing::stand_on`] has it for one tile's mesh).
pub(super) struct OnGround<T> {
    /// The tiles it stands in.
    tiles: Vec<TileIndex>,
    /// The ground last looked at, and what of it is under `tiles`: what it stands on, or will once
    /// `rising` is done.
    on: Option<(u64, Vec<Footing>)>,
    rising: Option<Job<T>>,
}

impl<T: Send + 'static> OnGround<T> {
    /// Something in `tiles`, not worked out yet.
    pub(super) fn new(tiles: impl IntoIterator<Item = TileIndex>) -> Self {
        let mut own = Vec::new();
        for tile in tiles {
            if !own.contains(&tile) {
                own.push(tile);
            }
        }
        OnGround { tiles: own, on: None, rising: None }
    }

    /// What `work` made on the pool, once when it is done; has it done (again) where the ground
    /// under the tiles is not what it was last done on.
    pub(super) fn stand(&mut self, pool: &Pool, ground: &Ground, work: impl FnOnce(&Ground) -> T + Send + 'static) -> Option<T> {
        let stood = match self.rising.as_mut().map(Job::poll) {
            Some(JobPoll::Pending) => return None,
            Some(JobPoll::Done(stood)) => Some(stood),
            // (work that failed is not tried again on the same ground)
            Some(JobPoll::Cancelled | JobPoll::Lost) | None => None,
        };
        self.rising = None;
        if self.on.as_ref().is_none_or(|(version, _)| *version != ground.version()) {
            let under: Vec<Footing> = self.tiles.iter().map(|&t| ground.footing(t)).collect();
            if self.on.as_ref().is_none_or(|(_, on)| *on != under) {
                let ground = ground.clone();
                self.rising = Some(pool.spawn(0.0, move |_| work(&ground)));
            }
            self.on = Some((ground.version(), under));
        }
        stood
    }

    /// Whether some is to come.
    pub(super) fn pending(&self) -> bool {
        self.rising.is_some()
    }

    /// Has it worked out anew at the next [`Self::stand`]; what is under way is dropped.
    fn restart(&mut self) {
        self.on = None;
        self.rising = None;
    }
}

/// One airport's models, drawn when any of its tiles is in view.
pub struct Airport {
    /// The tiles its triangles lie in, and those its jet bridges can swing into.
    pub tiles: Vec<TileIndex>,
    /// Its triangles, of the mesh's indices.
    pub indices: Range<u32>,
}

/// A jet bridge's cab stays within this much more than its rest's distance from its rotunda,
/// metres (`bridges::DOCKED_M` and `DOCK_REACH_M`, and the cab itself).
const SWING_M: f64 = 60.0;

/// Puts each airport's triangles together, in the order they were; `tile` has the tile a vertex
/// stands in. An airport is all that lies in tiles that touch.
fn by_airport(models: &mut Built, tile: impl Fn(u32) -> TileIndex) -> Vec<Airport> {
    let mut tiles: Vec<TileIndex> = Vec::new();
    let mut mark = |corners: &[TileIndex]| {
        for t in tiles_between(corners) {
            if !tiles.contains(&t) {
                tiles.push(t);
            }
        }
    };
    for t in models.indices.chunks_exact(3) {
        mark(&[tile(t[0]), tile(t[1]), tile(t[2])]);
    }
    for b in &models.bridges {
        let reach = b.rest.at.distance(b.rotunda()) + SWING_M;
        mark(&[-reach, reach].map(|r| tile_of(models.lon_lat((b.rotunda() + r).as_vec2().to_array()))));
    }
    let mut airports: Vec<Vec<TileIndex>> = Vec::new();
    for t in tiles {
        let touches = |a: &Vec<TileIndex>| a.iter().any(|o| o.x.abs_diff(t.x) <= 1 && o.y.abs_diff(t.y) <= 1);
        let (one, mut others): (Vec<_>, Vec<_>) = airports.into_iter().partition(touches);
        others.push(one.into_iter().flatten().chain([t]).collect());
        airports = others;
    }
    let mut indices = Vec::with_capacity(models.indices.len());
    let airports = airports.into_iter().map(|tiles| {
        let start = indices.len() as u32;
        for t in models.indices.chunks_exact(3).filter(|t| tiles.contains(&tile(t[0]))) {
            indices.extend_from_slice(t);
        }
        Airport { tiles, indices: start..indices.len() as u32 }
    });
    let airports = airports.collect();
    models.indices = indices;
    airports
}

/// The models as made on the pool: their vertices in `anchor`'s frame, each one's foot (its place
/// on the ground: a wall's top and bottom share one) for standing them on the ground, the replace
/// masks, and their shadows' footprints.
pub struct Made {
    pub anchor: Anchor,
    pub models: Built,
    pub airports: Vec<Airport>,
    /// How high the highest of them is over the ground, metres.
    pub tall: f64,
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
    let tiles: Vec<TileIndex> = feet.iter().map(|&foot| tile_of(lon_lat_of(&anchor, foot))).collect();
    let airports = by_airport(&mut models, |v| tiles[foot_of[v as usize] as usize]);
    let tall = models.vertices.iter().map(|v| f64::from(v.position[2])).fold(0.0, f64::max);
    let masks = Arc::new(std::mem::take(&mut models.masks));
    let casters = ModelCasters::of(&models.casters).map(Arc::new);
    Made { anchor, models, airports, tall, feet, foot_of, masks, casters }
}

/// The models standing on the ground.
struct Stood {
    /// What is under each vertex ([`GROUND_LAYOUT`]), the jet bridges' with their cabs at `cabs`.
    under: Vec<[f32; 4]>,
    cabs: Vec<Cab>,
    lights: Arc<PlacedLights>,
}

impl Made {
    /// The indices of the airports of which any tile is `in_view`.
    fn seen(&self, in_view: impl Fn(TileIndex) -> bool) -> Vec<Range<u32>> {
        self.airports.iter().filter(|a| a.tiles.iter().any(|&t| in_view(t))).map(|a| a.indices.clone()).collect()
    }

    /// The height of `ground` under `foot`, and the light of the floodlights `lit` on it.
    fn under(&self, foot: [f32; 2], ground: &Ground, lit: Option<&ApronLights>) -> [f32; 4] {
        let at = lon_lat_of(&self.anchor, foot);
        let l = lit.map_or([0.0; 3], |lights| lights.light_at(at));
        [ground.at(at) as f32, l[0] as f32, l[1] as f32, l[2] as f32]
    }

    /// The vertices of jet bridge `k` with its cab at `cab`, and what is under each.
    fn bridge(&self, k: usize, cab: Cab, ground: &Ground, lit: Option<&ApronLights>) -> (Vec<ModelVertex>, Vec<[f32; 4]>) {
        let b = &self.models.bridges[k];
        let mut vertices = b.mesh(cab);
        debug_assert_eq!(vertices.len(), b.vertices.len());
        for v in &mut vertices {
            to_anchor(self.models.origin, &self.anchor, v);
        }
        let under = vertices.iter().map(|v| self.under([v.position[0], v.position[1]], ground, lit)).collect();
        (vertices, under)
    }

    /// Stands the models on `ground` in the light of the floodlights `lit`, their bridges' cabs at
    /// `cabs`.
    fn stand(&self, cabs: Vec<Cab>, ground: &Ground, lit: Option<&ApronLights>) -> Stood {
        // (each foot once: a wall's top and bottom, a roof's corner on its walls')
        let feet: Vec<[f32; 4]> = self.feet.iter().map(|&foot| self.under(foot, ground, lit)).collect();
        let mut under: Vec<[f32; 4]> = self.foot_of.iter().map(|&k| feet[k as usize]).collect();
        for (k, b) in self.models.bridges.iter().enumerate().filter(|&(k, b)| cabs[k] != b.rest) {
            under[b.vertices.clone()].copy_from_slice(&self.bridge(k, cabs[k], ground, lit).1);
        }
        let place = |l: &ModelLight| glow(l, self.anchor.local(l.at, l.height_m + ground.at(l.at)));
        let lights = [true, false].map(|always| self.models.lights.iter().filter(|l| l.always == always).map(place).collect());
        Stood { under, cabs, lights: Arc::new(lights) }
    }
}

/// The `[lon, lat]` of a place `p` in `anchor`'s frame.
fn lon_lat_of(anchor: &Anchor, p: [f32; 2]) -> [f64; 2] {
    let w = anchor.world + DVec2::new(f64::from(p[0]), -f64::from(p[1])) * Anchor::SCALE;
    world_to_lng_lat(w.to_array())
}

/// What the models' layer hands the lights' layer each frame: the lights where they stand and
/// their anchor (`None` while the models are not drawn).
#[derive(Debug, Clone, Default)]
pub struct ModelsShown(Arc<Mutex<Option<Shown>>>);

/// The models' lights as glows: those lit by day too, and those only at night.
type PlacedLights = [Vec<Instance>; 2];

type Shown = (Arc<PlacedLights>, Anchor);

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
    lights: Arc<PlacedLights>,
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
    /// `made` standing on the ground, in the floodlights' light `lit` (none by day).
    standing: OnGround<Stood>,
    lit: Option<Arc<ApronLights>>,
    /// `made` as it stands, waiting for the frame's upload budget.
    stood: Option<Stood>,
    /// The indices of the airports in view.
    seen: Vec<Range<u32>>,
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
            standing: OnGround::new([]),
            lit: None,
            stood: None,
            seen: Vec::new(),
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
        let rest: Vec<Cab> = m.bridges.iter().map(|b| b.rest).collect();
        let docking = Docking { cabs: rest.clone(), to: rest, ..Default::default() };
        self.gpu = Some(OnGpu { of: made.clone(), lights: Arc::default(), mesh, ground, masks, corners, casters: made.casters.clone(), docking });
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
            self.stood = None;
            self.standing.restart();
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
                    airports: Vec::new(),
                    tall: 0.0,
                    feet: Vec::new(),
                    foot_of: Vec::new(),
                    masks: Arc::default(),
                    casters: None,
                }),
            };
            if let Some(made) = made {
                self.built = Some(from.clone());
                self.building = None;
                self.stood = None;
                self.standing = OnGround::new(made.airports.iter().flat_map(|a| a.tiles.iter().copied()));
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
        // standing on the 3D terrain's ground, again when that changes under them; in the
        // floodlights' light at night, again when they change
        let (ground, lit) = (&scene.stands_on, self.floodlit.get());
        if self.lit.as_ref().map(Arc::as_ptr) != lit.lights.as_ref().map(Arc::as_ptr) {
            self.lit = lit.lights.clone();
            self.standing.restart();
        }
        let shown = self.gpu.as_ref().filter(|g| Arc::ptr_eq(&g.of, &made));
        let cabs = shown.map_or_else(|| made.models.bridges.iter().map(|b| b.rest).collect(), |g| g.docking.cabs.clone());
        let (of, by) = (made.clone(), lit.lights.clone());
        if let Some(stood) = self.standing.stand(&cx.tiles.pool, ground, move |ground| of.stand(cabs, ground, by.as_deref())) {
            self.stood = Some(stood);
        }
        // (until the new build stands and is uploaded, the old one stays drawn with its masks)
        let stood = if self.stood.is_some() && self.upload(cx, &made) { self.stood.take() } else { None };
        let mut moved = self.dock(cx);
        let Some(g) = &mut self.gpu else {
            self.off();
            return;
        };
        let on = g.of.clone();
        if let Some(stood) = stood {
            cx.gpu.queue.write_buffer(&g.ground, 0, bytemuck::cast_slice(&stood.under));
            g.lights = stood.lights;
            // (and the bridges that moved while it was worked out)
            moved = (0..stood.cabs.len()).filter(|&k| moved.contains(&k) || g.docking.cabs[k] != stood.cabs[k]).collect();
        }
        for k in moved {
            let (vertices, under) = on.bridge(k, g.docking.cabs[k], ground, lit.lights.as_deref());
            let first = on.models.bridges[k].vertices.start;
            g.mesh.rewrite(&cx.gpu.queue, first, &vertices);
            cx.gpu.queue.write_buffer(&g.ground, 16 * first as u64, bytemuck::cast_slice(&under));
        }
        self.seen = on.seen(|tile| cx.in_view(tile, on.tall, 0.0));
        let flood_gain = if lit.lights.is_some() { (lit.gain * FLOOD_SHARE) as f32 } else { 0.0 };
        self.shader.prepare(cx, flood_gain);
        let lights = g.lights.clone();
        self.show_masks(true);
        self.shown_to.set(Some((lights, on.anchor)));
        self.light.prepare(cx);
        self.slot = Some(cx.frames.push(&on.anchor.frame(cx.view)));
    }

    fn pending(&self) -> bool {
        self.building.is_some() || self.standing.pending() || self.stood.is_some() || self.fresh_masks || (self.slot.is_some() && self.shader.textures_loading)
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let (Some(slot), Some(g)) = (self.slot, &self.gpu) else { return };
        if !cx.pass.draws(self.drape()) || self.seen.is_empty() || !self.shader.bind(pass, &self.light) {
            return;
        }
        cx.bind_frame(pass, slot);
        g.mesh.bind(pass);
        pass.set_vertex_buffer(1, g.ground.slice(..));
        for airport in &self.seen {
            pass.draw_indexed(airport.clone(), 0, 0..1);
        }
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
    written: Option<Arc<PlacedLights>>,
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
        let Some((lights, anchor)) = self.shown.get() else {
            self.slot = None;
            return;
        };
        if !self.written.as_ref().is_some_and(|w| Arc::ptr_eq(w, &lights)) {
            let [always, night] = &*lights;
            self.always.write(&cx.gpu.device, &cx.gpu.queue, always);
            self.night.write(&cx.gpu.device, &cx.gpu.queue, night);
            self.written = Some(lights);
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use rustradar_core::model::AirportFeatureKind as Kind;
    use rustradar_core::model::{Runway, RunwayEnd};
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::lod::tile_in_view;
    use rustradar_scene::terrain::heights::{GRID_SIDE, HeightGrid, Heights};

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::FORMAT;
    use crate::layers::{airport_paint, buildings, ground, sky, terrain};
    use crate::pipelines::fill::tests::wgsl_members;
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;
    /// 2026-12-20 21:00 UTC: 22:00 in Stockholm.
    const NIGHT: f64 = 1_797_800_400_000.0;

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
        scene.buildings = buildings::Input::SHOWN;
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

    /// A terrain tile's grid, `h` metres high.
    fn flat(h: f64) -> Arc<HeightGrid> {
        Arc::new(HeightGrid::from_fn(GRID_SIDE, move |_, _| h))
    }

    /// A terrain tile elsewhere, or one gone from there, is no work; one under a place is, on the
    /// pool: until it is done nothing new stands, then the place on the ground asked for.
    #[test]
    fn only_new_ground_under_it_is_worked_out_and_on_the_pool() {
        let (pool, main, at) = (Pool::new(1), std::thread::current().id(), [17.93, 59.65]);
        let (here, there) = (tile_of(at), tile_of([18.2, 59.3]));
        let [low, high] = [40.0, 45.0].map(flat);
        let ground = |tiles: &[(TileIndex, &Arc<HeightGrid>)]| Ground::new(Heights::new(tiles.iter().map(|&(t, g)| (t, g.clone()))));
        let mut place = OnGround::new([here]);
        let mut stand = |ground: Ground| place.stand(&pool, &ground, move |g| (g.at(at), std::thread::current().id() != main));
        assert_eq!(stand(Ground::default()), None);
        pool.wait_idle();
        assert_eq!(stand(ground(&[(here, &low)])), Some((0.0, true)));
        pool.wait_idle();
        assert_eq!(stand(ground(&[(here, &low), (there, &high)])), Some((40.0, true)));
        for tiles in [vec![(here, &low), (there, &low)], vec![(here, &low)]] {
            assert_eq!((stand(ground(&tiles)), pool.queued() + pool.running()), (None, 0));
        }
        assert_eq!(stand(ground(&[(here, &high)])), None);
        pool.wait_idle();
        assert_eq!(stand(Ground::default()), Some((45.0, true)));
    }

    /// The terrain, of a ground given.
    struct Terrain(Rc<RefCell<Ground>>);

    impl Layer for Terrain {
        fn name(&self) -> &'static str {
            "terrain"
        }

        fn prepare(&mut self, _: &mut PrepareCx<'_>) {}

        fn draw(&self, _: &mut wgpu::RenderPass<'_>, _: &DrawCx<'_>) {}

        fn ground(&self) -> Option<Ground> {
            Some(self.0.borrow().clone())
        }
    }

    /// At night by an airport the models, the floodlights, their light on the ground and the
    /// runways' lights wait for the pool when a terrain tile comes in under them, and none of them
    /// when one does elsewhere.
    #[test]
    fn a_terrain_tile_elsewhere_makes_the_airport_layers_no_work() {
        const LAYERS: [&str; 4] = ["apron-light-maps", "airport-models", "airfield-lights", "apron-lights"];
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        for other in renderer.layer_names().into_iter().filter(|l| !LAYERS.contains(l)) {
            renderer.remove_layer(other);
        }
        let terrain = Rc::new(RefCell::new(Ground::default()));
        renderer.add_layer(Box::new(Terrain(terrain.clone())));
        // metres east and north
        let at = |x: f64, y: f64| [17.93 + x / 56_254.0, 59.65 + y / 111_320.0];
        let square = |r: f64| vec![at(-r, -r), at(r, -r), at(r, r), at(-r, r), at(-r, -r)];
        let mast = AirportFeature { kind: Kind::LightMast, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: vec![at(0.0, -90.0)], area: false, holes: Vec::new() };
        let apron = AirportFeature { kind: Kind::Apron, points: square(150.0), area: true, ..mast.clone() };
        let terminal = AirportFeature { kind: Kind::Terminal, points: square(40.0), area: true, ..mast.clone() };
        let view = ViewState { latitude: 59.65, longitude: 17.93, zoom: 15.0, pitch: 45.0, bearing: 0.0, position: None };
        let mut night = scene(view, vec![mast, apron, terminal]);
        (night.local_now_ms, night.feed_now_ms) = (NIGHT, NIGHT);
        night.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        night.ground = ground::Input::SHOWN;
        night.terrain = terrain::Input { shown: true };
        let end = |ident: &str, y: f64| RunwayEnd { ident: ident.into(), lat: at(300.0, y)[1], lon: at(300.0, y)[0], elevation_ft: None, displaced_ft: 0.0, lights: None };
        let runway = Runway { length_ft: Some(1300.0), width_ft: Some(148.0), surface: "ASP".into(), ends: [end("18", 200.0), end("36", -200.0)], lighted: Some(true) };
        night.airport_paint = airport_paint::Input { runways: Arc::new(vec![runway]), ..Default::default() };
        renderer.update(night);
        let mut tiles = Vec::new();
        for (y, waiting) in [(9000.0, &[][..]), (0.0, &LAYERS[..])] {
            let since = std::time::Instant::now();
            while { renderer.prepare(&gpu, NIGHT); renderer.pending() } {
                assert!(since.elapsed().as_secs() < 60, "{:?}", renderer.pending_layers());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            tiles.push((tile_of(at(0.0, y)), flat(45.0)));
            *terrain.borrow_mut() = Ground::new(Heights::new(tiles.clone()));
            // (the layers stand on it from the frame after the terrain's)
            renderer.prepare(&gpu, NIGHT);
            renderer.prepare(&gpu, NIGHT);
            assert_eq!(renderer.pending_layers(), waiting, "a tile {y} m north");
        }
    }

    /// The scene crate's OSM bundle of `code`, what is at `from` moved `to`.
    fn bundle(code: &str, from: [f64; 2], to: [f64; 2]) -> Vec<AirportFeature> {
        let text = std::fs::read_to_string(format!("{}/../scene/tests/data/airport_osm/{code}.json", env!("CARGO_MANIFEST_DIR"))).expect("fixture");
        let mut features = rustradar_core::airport_osm::parse(&text).expect("parsed");
        for p in features.iter_mut().flat_map(|f| f.points.iter_mut().chain(f.holes.iter_mut().flatten())) {
            *p = [p[0] + to[0] - from[0], p[1] + to[1] - from[1]];
        }
        features
    }

    /// San Francisco alone is drawn as it was built; with Arlanda's buildings laid 17 km south of
    /// it there are two airports, each with all its triangles in tiles of its own. Behind the
    /// camera one is not drawn, ahead of it is.
    #[test]
    fn an_airport_behind_the_camera_is_not_drawn() {
        let (sfo, arlanda) = ([-122.379, 37.6213], [17.9186, 59.6519]);
        let mut features = bundle("KSFO", sfo, sfo);
        let alone = make(&features);
        assert_eq!(alone.airports.len(), 1);
        assert!(alone.models.indices == models::build(&features).indices);
        features.extend(bundle("ESSA", arlanda, [sfo[0], sfo[1] - 0.153]));
        let both = make(&features);
        assert_eq!(both.airports.len(), 2);
        let triangles = |indices: &[u32]| {
            let mut t: Vec<[u32; 3]> = indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
            t.sort_unstable();
            t
        };
        assert!(triangles(&both.models.indices) == triangles(&models::build(&features).indices));
        for a in &both.airports {
            let own = &both.models.indices[a.indices.start as usize..a.indices.end as usize];
            let tile = |&v: &u32| tile_of(lon_lat_of(&both.anchor, both.feet[both.foot_of[v as usize] as usize]));
            assert!(!own.is_empty() && own.iter().all(|v| a.tiles.contains(&tile(v))));
        }
        let seen = |zoom: f64, pitch: f64, bearing: f64| {
            let view = ViewFrame::new(&ViewState { latitude: sfo[1], longitude: sfo[0], zoom, pitch, bearing, position: None }, [1470.0, 890.0], 1.0, 0.0);
            both.seen(|t| tile_in_view(&view.viewport, t, [0.0, both.tall], 0.0))
        };
        let here = both.airports.iter().find(|a| a.tiles.contains(&tile_of(sfo))).expect("San Francisco");
        assert_eq!(seen(14.6, 60.0, 0.0), std::slice::from_ref(&here.indices));
        assert_eq!(seen(13.0, 75.0, 180.0).len(), 2);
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
