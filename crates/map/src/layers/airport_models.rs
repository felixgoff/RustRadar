//! The realistic map's airport models (`scene::airport_models`): terminals in curtain-wall
//! glazing with plant on their roofs, hangars with their doors and barrel roofs, car parks with
//! cars on their roofs, control towers, the floodlight masts' poles and the jet bridges of the
//! airports near the view, made from their OpenStreetMap bundles (`SceneInput::airport_osm`).
//! Two layers:
//! - [`AirportModels`] (`airport-models`, prepared and drawn just before the realistic buildings):
//!   makes the models on the worker pool from each new bundle, uploads them, draws them in
//!   `shaders/airport_model.wgsl` (lit by the realistic light; glazing that mirrors the sky by day
//!   and shows the lit hall behind it at night, the tower's shaft floodlit), and hands the
//!   buildings' shader the replace masks ([`Replaced`]) so the tile buildings the models stand in
//!   for are left out, the same frame.
//! - [`AirportModelLights`] (`airport-model-lights`, with the other glows after the buildings):
//!   the towers' red obstruction lights (by day too, the top one flashing) and the car parks' roof
//!   lamps at night.
//!
//! **When**: on the realistic basemap with its buildings shown, from zoom [`MIN_ZOOM`]; otherwise
//! nothing is drawn and no tile building is left out (what was made is kept for when they show
//! again). On the 3D terrain every vertex stands on the ground under it (`Drape::Offset`), stood
//! again when that ground changes.

use std::sync::{Arc, Mutex};

use glam::DVec2;
use rustradar_core::geo::Basemap;
use rustradar_core::model::AirportFeature;
use rustradar_scene::airport_models::{self as models, AirportModels as Built, MASK_TEXELS, ModelLight, ModelVertex};
use rustradar_scene::camera::world_to_lng_lat;

use super::apron_lights::Floodlit;
use super::buildings_realistic::{Replaced, ReplacedMasks};
use super::{DrawCx, Drape, Init, Layer, PrepareCx};
use crate::frame::FrameSlot;
use crate::jobs::{Job, JobPoll};
use crate::look::LightUniform;
use crate::pipelines::fill::Mesh;
use crate::pipelines::glow::{Anchor, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build};
use crate::shaders;
use crate::state::DrawState;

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
    pub pad: [f32; 3],
}

/// The share of the apron floodlights' light on the ground under them the models take (they
/// stand in it: a bridge's side, a terminal's apron front, a hangar's door).
pub const FLOOD_SHARE: f64 = 0.4;

/// The obstruction lights' and the roof lamps' glows: least and most CSS pixels round.
pub const LIGHT_PIXELS: [f64; 2] = [2.0, 12.0];

/// The models as made on the pool: their vertices in `anchor`'s frame.
pub struct Made {
    pub anchor: Anchor,
    pub models: Built,
}

/// Makes the models of `features`, their vertices turned into an anchor's frame (u east, v south,
/// metres up).
pub fn make(features: &[AirportFeature]) -> Made {
    let mut models = models::build(features);
    let (origin, anchor) = (models.origin, Anchor::at(models.origin));
    for v in &mut models.vertices {
        let [u, w, _] = anchor.local(models::place_of(origin, [v.position[0], v.position[1]]), 0.0);
        v.position = [u, w, v.position[2]];
    }
    Made { anchor, models }
}

/// The `[lon, lat]` of a place `p` in `anchor`'s frame.
fn lon_lat_of(anchor: &Anchor, p: [f32; 3]) -> [f64; 2] {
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

/// The models on the GPU.
struct OnGpu {
    mesh: Mesh<ModelVertex>,
    ground: wgpu::Buffer,
    masks: Option<wgpu::TextureView>,
    corners: Vec<[[f64; 2]; 2]>,
}

/// The airport models.
pub struct AirportModels {
    pipeline: wgpu::RenderPipeline,
    light: LightUniform,
    params: wgpu::Buffer,
    params_group: wgpu::BindGroup,
    floodlit: Floodlit,
    replaced: Replaced,
    shown_to: ModelsShown,
    /// What the models were made from, and what was made.
    built: Option<Arc<Vec<AirportFeature>>>,
    made: Option<Arc<Made>>,
    lights: Arc<Vec<ModelLight>>,
    building: Option<(Arc<Vec<AirportFeature>>, Job<Made>)>,
    gpu: Option<OnGpu>,
    /// The ground the vertices stand on ([`super::terrain::ground::Ground::version`]), and the
    /// floodlights' light they were given (none by day).
    stood_on: Option<(u64, Option<Arc<rustradar_scene::apron_lights::ApronLights>>)>,
    /// The masks' versions: the last handed over, and a counter.
    masks_shown: bool,
    versions: u64,
    /// Whether this frame handed the buildings new masks (one more frame to settle on).
    fresh_masks: bool,
    slot: Option<FrameSlot>,
}

impl AirportModels {
    /// Handing its masks to `replaced` (the realistic buildings') and its lights to `shown_to`,
    /// lit at night by the apron floodlights of `floodlit`.
    pub fn new(init: &Init<'_>, replaced: Replaced, shown_to: ModelsShown, floodlit: Floodlit) -> Self {
        let device = &init.gpu.device;
        let light = LightUniform::new(device);
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("airport models: params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<ModelParams>() as u64),
                },
                count: None,
            }],
        });
        let (params, params_group) = crate::pipelines::fill::uniform_group(device, "airport models: params", &params_layout, &ModelParams { flood: 0.0, pad: [0.0; 3] });
        let module = shaders::module(device, "airport models", SHADER);
        let pipeline = build(
            init,
            &Desc {
                label: "airport models",
                module: &module,
                vertex_entry: "vs_model",
                fragment_entry: "fs_model",
                buffers: &[Some(VERTEX_LAYOUT), Some(GROUND_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: DrawState::NO_CULL,
                groups: &[light.layout(), &params_layout],
            },
        );
        AirportModels {
            pipeline,
            light,
            params,
            params_group,
            floodlit,
            replaced,
            shown_to,
            built: None,
            made: None,
            lights: Arc::default(),
            building: None,
            gpu: None,
            stood_on: None,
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

    /// Uploads the models made (within the frame's budget); whether they are on the GPU.
    fn upload(&mut self, cx: &mut PrepareCx<'_>) -> bool {
        if self.gpu.is_some() {
            return true;
        }
        let Some(made) = &self.made else { return false };
        let m = &made.models;
        let bytes = size_of_val(m.vertices.as_slice()) + 4 * m.indices.len() + m.masks.len() * (MASK_TEXELS * MASK_TEXELS) as usize;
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
        let masks = (!m.masks.is_empty()).then(|| {
            let n = MASK_TEXELS;
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("airport models: replace masks"),
                size: wgpu::Extent3d { width: n, height: n, depth_or_array_layers: m.masks.len() as u32 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (layer, mask) in m.masks.iter().enumerate() {
                cx.gpu.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 }, aspect: wgpu::TextureAspect::All },
                    &mask.texels,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n), rows_per_image: Some(n) },
                    wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 1 },
                );
            }
            texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
        });
        let corners = m.masks.iter().map(|k| [k.north_west, k.south_east]).collect();
        self.gpu = Some(OnGpu { mesh, ground, masks, corners });
        self.stood_on = None;
        self.masks_shown = false;
        true
    }

    /// Hands the buildings' shader the masks (or none), when that changes.
    fn show_masks(&mut self, show: bool) {
        let show = show && self.gpu.as_ref().is_some_and(|g| g.masks.is_some());
        if show == self.masks_shown {
            return;
        }
        self.versions += 1;
        let masks = match (&self.gpu, show) {
            (Some(g), true) => ReplacedMasks { version: self.versions, view: g.masks.clone(), corners: g.corners.clone() },
            _ => ReplacedMasks { version: self.versions, ..Default::default() },
        };
        self.replaced.set(masks);
        self.masks_shown = show;
        self.fresh_masks = true;
    }

    fn off(&mut self) {
        self.slot = None;
        self.show_masks(false);
        self.shown_to.set(None);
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
                JobPoll::Cancelled | JobPoll::Lost => Some(Made { anchor: Anchor::at([0.0, 0.0]), models: Built::default() }),
            };
            if let Some(made) = made {
                self.built = Some(from.clone());
                self.building = None;
                self.lights = Arc::new(made.models.lights.clone());
                self.made = Some(Arc::new(made));
                self.gpu = None;
                self.show_masks(false);
            }
        }
        let Some(made) = self.made.clone() else {
            self.off();
            return;
        };
        if made.models.indices.is_empty() || !self.upload(cx) {
            self.off();
            return;
        }
        // standing on the 3D terrain's ground, again when that changes; in the floodlights' light
        // at night, again when they change
        let ground = &scene.stands_on;
        let lit = self.floodlit.get();
        let same = |(v, l): &(u64, Option<Arc<_>>)| {
            *v == ground.version()
                && match (l, &lit.lights) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (a, b) => a.is_none() && b.is_none(),
                }
        };
        if !self.stood_on.as_ref().is_some_and(same)
            && let Some(g) = &self.gpu
        {
            let terrain = ground.heights().is_some();
            let mut data: Vec<[f32; 4]> = Vec::with_capacity(made.models.vertices.len());
            for v in &made.models.vertices {
                let at = (terrain || lit.lights.is_some()).then(|| lon_lat_of(&made.anchor, v.position));
                let h = at.filter(|_| terrain).map_or(0.0, |at| ground.at(at) as f32);
                let l = at.zip(lit.lights.as_ref()).map_or([0.0; 3], |(at, lights)| lights.light_at(at));
                data.push([h, l[0] as f32, l[1] as f32, l[2] as f32]);
            }
            if !data.is_empty() {
                cx.gpu.queue.write_buffer(&g.ground, 0, bytemuck::cast_slice(&data));
            }
            self.stood_on = Some((ground.version(), lit.lights.clone()));
        }
        let flood_gain = if lit.lights.is_some() { (lit.gain * FLOOD_SHARE) as f32 } else { 0.0 };
        cx.gpu.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&ModelParams { flood: flood_gain, pad: [0.0; 3] }));
        self.show_masks(true);
        self.shown_to.set(Some((self.lights.clone(), made.anchor, ground.clone())));
        self.light.prepare(cx);
        self.slot = Some(cx.frames.push(&made.anchor.frame(cx.view)));
    }

    fn pending(&self) -> bool {
        self.building.is_some() || self.fresh_masks || (self.made.is_some() && self.gpu.is_none() && self.built.is_some())
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let (Some(slot), Some(g)) = (self.slot, &self.gpu) else { return };
        if !cx.pass.draws(self.drape()) || g.mesh.index_count() == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        self.light.bind(pass);
        pass.set_bind_group(3, &self.params_group, &[]);
        cx.bind_frame(pass, slot);
        pass.set_vertex_buffer(1, g.ground.slice(..));
        g.mesh.draw(pass);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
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
    use super::*;
    use crate::pipelines::fill::tests::wgsl_members;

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
            ("FLAG_FLOODLIT", models::FLOODLIT),
            ("FLAG_CABIN", models::CABIN),
        ] {
            assert_eq!(constant(name), u32::from(value), "{name}");
        }
    }
}
