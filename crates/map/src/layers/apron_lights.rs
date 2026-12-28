//! The realistic map's apron floodlights at night: the floodlight masts round the aprons and
//! stands of the airports near the view, made by `scene::apron_lights` from their OpenStreetMap
//! bundles ([`Input`]: mapped masts, else generated at the stand heads and along the aprons'
//! edges), and their light on the ground as light maps baked with them. Two layers:
//! - [`ApronLightMaps`] (`apron-light-maps`, drawn after the ground and its paint, before the
//!   buildings): makes the lights, and draws the light maps as grids lying on the ground
//!   (`shaders/apron_light.wgsl`) that light the ground's own colour, so at night a pier's stands
//!   are a floodlit apron of its own shape, its concrete and markings showing, under the dark sky.
//!   The buildings, vehicles and aircraft drawn after it are not touched by it (the aircraft take
//!   the light of the ground under them themselves, [`Floodlit::on`]).
//! - [`ApronLights`] (`apron-lights`, drawn after the buildings, testing the depth without writing
//!   it so the buildings in front hide them): the masts' lamp heads as glows (`pipelines::glow`).
//!
//! The first hands what it made to the second and to the aircraft through a [`Floodlit`] they
//! share, each frame.
//!
//! **When**: on the realistic basemap with its ground shown, from zoom [`MIN_ZOOM`], while the
//! lamps are lit: the heads through the blue hour and at night as the street lamps'
//! ([`street_lights::lamp_gain`]), the light on the ground with the night's darkness
//! ([`map_gain`]: a little through the blue hour, as the floodlights come on at dusk; about half
//! with the sun 5° down, all of it at night; the ground is lighter in the blue hour already). By day nothing is made, uploaded or drawn, and a build under way is
//! dropped, so the picture is the one without them.
//!
//! **Made** on the worker pool from each new bundle (the airports near the view change as it pans,
//! their bundles come in; a new bundle the same as the one made is not made again); the lights
//! drawn stay until the new ones are in. A light map is a texture of up to [`MAX_TEXELS`] a side,
//! uploaded once (within the frame's upload budget).
//!
//! On the 3D terrain the heads and the light maps' grids ([`GRID`] cells a side) stand on the
//! ground under them (`Drape::Offset`: drawn in the map pass), stood again on the worker pool when
//! that ground changes ([`OnGround`]); until then they stand as they stood.

use std::sync::{Arc, Mutex};

use rustradar_core::geo::Basemap;
use rustradar_core::model::AirportFeature;
use rustradar_scene::apron_lights::{ApronLights as Built, LightMap, MAX_TEXELS, Mast, build};

use super::airfield_lights::full_share;
use super::airport_models::{OnGround, tile_of, tiles_between};
use super::street_lights;
use super::terrain::ground::Ground;
use super::{DrawCx, Drape, Init, Layer, PrepareCx};
use crate::frame::FrameSlot;
use crate::jobs::{Job, JobPoll};
use crate::look::Look;
use crate::pipelines::bitmap::{self, Vertex};
use crate::pipelines::fill::Mesh;
use crate::pipelines::glow::{self, Anchor, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build_blended};
use crate::shaders;

/// `shaders/apron_light.wgsl`.
pub const SHADER: &str = include_str!("../shaders/apron_light.wgsl");
/// The light map's bind group.
const MAP_GROUP: u32 = 3;

/// Drawn from this zoom on, coming in with the runways' lights.
pub const MIN_ZOOM: f64 = super::airfield_lights::MIN_ZOOM;
/// When the lights are made among the pool's jobs: after the tiles in view.
const BUILD_PRIORITY: f64 = 10.0;
/// A light map's grid on the ground: cells a side.
pub const GRID: usize = 24;
/// The grid lies this far over the ground, metres (as the street lamps' pools).
pub const LIFT_M: f64 = street_lights::POOL_LIFT_M;
/// `apron_light.wgsl`'s `MAP_MULTIPLY` and `MAP_ADD`: for a light of 1 at the night's full gain,
/// what each of the two multiplying draws multiplies the ground by, less one, and the light added.
pub const MAP_MULTIPLY: f64 = 1.0;
pub const MAP_ADD: f64 = 0.1;
/// `apron_light.wgsl`'s `MAP_BALANCE`: the multiplying light by channel (the lamps' warm white out
/// of the night's blue ground).
pub const MAP_BALANCE: [f64; 3] = [1.0, 0.92, 0.74];
/// The light on the ground comes on with the night from this [`Look::night`] (the sun about 3.5°
/// down), full at 1 (7° down); it multiplies the ground by its power 1.5 (the blue hour's ground
/// is lighter already), so 5° down about half of it.
pub const MAP_NIGHT_FROM: f64 = 0.6;
/// Through the blue hour at least this share of it, as much as [`Look::twilight`] (b10's review:
/// the street lamps lit and the aprons still dark at dusk, where the floodlights are on by then).
pub const MAP_BLUE_HOUR: f64 = 0.35;

/// A mast's lamp heads as one glow: its radius, metres, how bright, and its least and most
/// radius on the screen, CSS pixels.
pub const HEAD_SIZE_M: f64 = 4.5;
pub const HEAD_INTENSITY: f64 = 1.6;
pub const HEAD_PIXELS: [f64; 2] = [2.0, 14.0];
/// Seen from behind its lamps (the cosine of the angle from their facing under this), a mast's
/// heads show dimmer, this share of their colour.
pub const HEAD_BEHIND: f64 = -0.35;
pub const HEAD_BACK_SHARE: f64 = 0.3;

/// An aircraft this low (metres up) on a lit apron takes its light ([`Floodlit::on`])...
pub const AIRCRAFT_LOW_M: f64 = 30.0;
/// ...this much of it (the light added onto its colour).
pub const AIRCRAFT_SHARE: f64 = 0.4;

/// What the scene builder hands over (`SceneInput::airport_osm`): the OSM bundles of the airports
/// near the view, joined. A new `Arc` makes the lights again (unless it holds the same).
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub features: Arc<Vec<AirportFeature>>,
}

/// How bright the light on the ground is under `look`: none until the sun is about 3.5° down,
/// about 0.6 at 5° (its power 1.5 multiplying the ground: about half), all of it from 7° (b8's
/// review: through the blue hour the lit aprons were the brightest thing on the screen).
pub fn map_gain(look: &Look) -> f64 {
    rustradar_core::num::clamp01((look.night - MAP_NIGHT_FROM) / (1.0 - MAP_NIGHT_FROM)).max(MAP_BLUE_HOUR * look.twilight)
}

/// This frame's floodlights, as the light-map layer made them: for the heads' layer and the
/// aircraft.
#[derive(Debug, Clone, Default)]
pub struct Lit {
    /// None while they are off (another basemap, by day, zoomed out).
    pub lights: Option<Arc<Built>>,
    /// The light on the ground's gain ([`map_gain`]).
    pub gain: f64,
}

/// [`Lit`] shared between the layers, written by [`ApronLightMaps::prepare`] (drawn, and so
/// prepared, before the others).
#[derive(Debug, Clone, Default)]
pub struct Floodlit(Arc<Mutex<Lit>>);

impl Floodlit {
    pub fn get(&self) -> Lit {
        self.0.lock().map(|l| l.clone()).unwrap_or_default()
    }

    fn set(&self, lit: Lit) {
        if let Ok(mut l) = self.0.lock() {
            *l = lit;
        }
    }

    /// The floodlight on an aircraft at `[lon, lat, metres up]` (RGB as the screen shows it, to
    /// add onto its colour times its colour; alpha unused): the light on the ground under it while
    /// it is low.
    pub fn on(lit: &Lit, [lon, lat, h]: [f64; 3]) -> [u8; 4] {
        let Some(lights) = &lit.lights else { return [0; 4] };
        if lit.gain <= 0.0 || h > AIRCRAFT_LOW_M {
            return [0; 4];
        }
        let l = lights.light_at([lon, lat]);
        let k = lit.gain * AIRCRAFT_SHARE * 255.0;
        [(l[0] * k).round() as u8, (l[1] * k).round() as u8, (l[2] * k).round() as u8, 0]
    }
}

/// A mast's heads as a glow at `position` (an [`Anchor::local`]).
pub fn head(mast: &Mast, position: [f32; 3]) -> Instance {
    let i = Instance::new(position, mast.colour, HEAD_SIZE_M, HEAD_INTENSITY).pixels(HEAD_PIXELS[0], HEAD_PIXELS[1]);
    if mast.aim == [0.0, 0.0] {
        return i;
    }
    let back = mast.colour.map(|c| (f64::from(c) * HEAD_BACK_SHARE).round() as u8);
    i.split(back, mast.aim, HEAD_BEHIND)
}

/// A light map's grid, [`GRID`] cells a side, its vertices at `place(lon_lat)` (an
/// [`Anchor::local`] on the ground) with the map's texture coordinates.
pub fn grid(map: &LightMap, place: impl Fn([f64; 2]) -> [f32; 3]) -> (Vec<Vertex>, Vec<u32>) {
    let [w, n] = map.north_west;
    let [e, s] = map.south_east;
    let mut vertices = Vec::with_capacity((GRID + 1) * (GRID + 1));
    for j in 0..=GRID {
        for i in 0..=GRID {
            let (u, v) = (i as f64 / GRID as f64, j as f64 / GRID as f64);
            vertices.push(Vertex { position: place([w + (e - w) * u, n + (s - n) * v]), tex: [u as f32, v as f32] });
        }
    }
    let row = (GRID + 1) as u32;
    let mut indices = Vec::with_capacity(GRID * GRID * 6);
    for j in 0..GRID as u32 {
        for i in 0..GRID as u32 {
            let a = j * row + i;
            indices.extend_from_slice(&[a, a + 1, a + row, a + 1, a + row + 1, a + row]);
        }
    }
    (vertices, indices)
}

/// The multiplying draws' colour target: `dst + src · dst`, its alpha left as it is.
fn multiply_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    let multiply = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
    let keep = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
    wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState { color: multiply, alpha: keep }), write_mask: wgpu::ColorWrites::ALL }
}

/// A light map on the GPU: its texture's bind group, and its grid on the ground.
struct MapOnGpu {
    group: wgpu::BindGroup,
    mesh: Mesh<Vertex>,
}

/// The light maps' grids ([`grid`]) standing on the ground, and their anchor.
type Grids = (Anchor, Vec<(Vec<Vertex>, Vec<u32>)>);

/// Where the masts of `lights` and their light on the ground are measured from.
fn anchor(lights: &Built) -> Anchor {
    Anchor::at(lights.masts.first().map_or([0.0; 2], |m| m.at))
}

/// The floodlights' light on the ground: makes the lights, draws the light maps.
pub struct ApronLightMaps {
    floodlit: Floodlit,
    /// The maps' [`Params`] (no instances).
    params: Sprites,
    multiply: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    map_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The light maps drawn, in `anchor`'s frame.
    maps: Vec<MapOnGpu>,
    anchor: Anchor,
    lights: Arc<Built>,
    /// The bind groups of `lights`' maps uploaded so far.
    groups: Vec<wgpu::BindGroup>,
    /// The grids of `lights`' maps.
    standing: OnGround<Grids>,
    /// What `lights` were made from.
    built: Option<Arc<Vec<AirportFeature>>>,
    /// The lights being made on the pool, and from what.
    building: Option<(Arc<Vec<AirportFeature>>, Job<Built>)>,
    slot: Option<FrameSlot>,
}

impl ApronLightMaps {
    /// Handing what it makes to `floodlit`; its params laid out as `glow`'s.
    pub fn new(init: &Init<'_>, glow: &Glow, floodlit: Floodlit) -> Self {
        let device = &init.gpu.device;
        let map_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("apron light map"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = shaders::module(device, "apron light maps", SHADER);
        let pipeline = |label: &str, entry: &str, target: wgpu::ColorTargetState| {
            build_blended(
                init,
                &Desc {
                    label,
                    module: &module,
                    vertex_entry: "vs",
                    fragment_entry: entry,
                    buffers: &[Some(Vertex::LAYOUT)],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    state: glow::STATE,
                    groups: &[glow.params_layout(), &map_layout],
                },
                target,
            )
        };
        let multiply = pipeline("apron light maps (multiplying)", "fs_multiply", multiply_target(init.color_format));
        let add = pipeline("apron light maps (adding)", "fs_add", glow::color_target(init.color_format));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("apron light map"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            // (the whole chain: far off and at a slant the light is the mean of what is under the
            // pixel, so the pavement's edges do not shimmer as the view pans)
            anisotropy_clamp: 8,
            ..Default::default()
        });
        ApronLightMaps {
            floodlit,
            params: Sprites::new(device, glow, "apron light maps"),
            multiply,
            add,
            map_layout,
            sampler,
            maps: Vec::new(),
            anchor: Anchor::at([0.0, 0.0]),
            lights: Arc::default(),
            groups: Vec::new(),
            standing: OnGround::new([]),
            built: None,
            building: None,
            slot: None,
        }
    }

    /// The lights made (tests).
    pub fn lights(&self) -> &Built {
        &self.lights
    }

    /// Uploads the light maps not yet on the GPU, within the frame's budget; whether all are.
    fn upload_maps(&mut self, cx: &mut PrepareCx<'_>) -> bool {
        while self.groups.len() < self.lights.maps.len() {
            let map = &self.lights.maps[self.groups.len()];
            if !cx.budget.take(map.rgba.len() * 4 / 3) {
                return false;
            }
            let texture = bitmap::upload_rgba8(cx.gpu, "apron light map", map.size, &map.rgba, true);
            let view = texture.create_view(&Default::default());
            let group = cx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("apron light map"),
                layout: &self.map_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            self.groups.push(group);
        }
        true
    }

    fn off(&mut self) {
        self.slot = None;
        self.floodlit.set(Lit::default());
    }
}

impl Layer for ApronLightMaps {
    fn name(&self) -> &'static str {
        "apron-light-maps"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let scene = cx.scene;
        let input = &scene.airport_osm;
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && scene.view.zoom >= MIN_ZOOM && !input.features.is_empty();
        // (off, or out by day: nothing made, uploaded or drawn, nothing waited for)
        if !shown || GlowStyle::NIGHT.gain(&cx.look) <= 0.0 {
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
                let job = cx.tiles.pool.spawn(BUILD_PRIORITY, move |_| build(&features));
                self.building = Some((input.features.clone(), job));
            }
        }
        if let Some((from, job)) = &mut self.building {
            let made = match job.poll() {
                JobPoll::Pending => None,
                JobPoll::Done(lights) => Some(lights),
                // (a build that failed is not tried again for the same input)
                JobPoll::Cancelled | JobPoll::Lost => Some(Built::default()),
            };
            if let Some(lights) = made {
                self.built = Some(from.clone());
                self.building = None;
                self.standing = OnGround::new(lights.maps.iter().flat_map(|m| tiles_between(&[m.north_west, m.south_east].map(tile_of))));
                self.lights = Arc::new(lights);
                self.groups.clear();
            }
        }
        if self.built.is_none() || self.lights.masts.is_empty() {
            self.off();
            return;
        }
        let gain = map_gain(&cx.look) * full_share(scene.view.zoom);
        self.floodlit.set(Lit { lights: Some(self.lights.clone()), gain });
        // (standing on the 3D terrain's ground, again when that changes under them; the maps drawn
        // stay until the new ones are uploaded and stand)
        if self.upload_maps(cx) {
            let lights = self.lights.clone();
            let place = move |ground: &Ground| {
                let anchor = anchor(&lights);
                (anchor, lights.maps.iter().map(|map| grid(map, |at| anchor.local(at, ground.at(at) + LIFT_M))).collect())
            };
            if let Some((anchor, grids)) = self.standing.stand(&cx.tiles.pool, &scene.stands_on, place) {
                self.anchor = anchor;
                let mesh = |(vertices, indices): &(Vec<_>, Vec<_>)| Mesh::new(&cx.gpu.device, "apron light map", vertices, indices);
                self.maps = self.groups.iter().zip(&grids).map(|(group, grid)| MapOnGpu { group: group.clone(), mesh: mesh(grid) }).collect();
            }
        }
        let params = Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT);
        self.params.set_params(&cx.gpu.queue, &Params { gain: gain as f32, ..params });
        self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
    }

    fn pending(&self) -> bool {
        self.building.is_some() || (self.slot.is_some() && (self.groups.len() < self.lights.maps.len() || self.standing.pending()))
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if !cx.pass.draws(self.drape()) || self.params.gain() <= 0.0 {
            return;
        }
        // the ground multiplied twice, then the light added
        for pipeline in [&self.multiply, &self.multiply, &self.add] {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(glow::PARAMS_GROUP, self.params.params_group(), &[]);
            cx.bind_frame(pass, slot);
            for map in &self.maps {
                pass.set_bind_group(MAP_GROUP, &map.group, &[]);
                map.mesh.draw(pass);
            }
        }
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }
}

/// The floodlights' lamp heads.
pub struct ApronLights {
    glow: Glow,
    heads: Sprites,
    floodlit: Floodlit,
    anchor: Anchor,
    /// The lights whose heads are drawn, or will be once they stand.
    lights: Option<Arc<Built>>,
    /// Their heads standing on the ground, and their anchor.
    standing: OnGround<(Anchor, Vec<Instance>)>,
    slot: Option<FrameSlot>,
}

impl ApronLights {
    /// Drawing the heads of what `floodlit` holds with `glow` (shared with the other lights).
    pub fn with_glow(init: &Init<'_>, glow: Glow, floodlit: Floodlit) -> Self {
        ApronLights {
            heads: Sprites::new(&init.gpu.device, &glow, "apron floodlights"),
            glow,
            floodlit,
            anchor: Anchor::at([0.0, 0.0]),
            lights: None,
            standing: OnGround::new([]),
            slot: None,
        }
    }
}

impl Layer for ApronLights {
    fn name(&self) -> &'static str {
        "apron-lights"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let Some(lights) = self.floodlit.get().lights else {
            self.slot = None;
            return;
        };
        if !self.lights.as_ref().is_some_and(|l| Arc::ptr_eq(l, &lights)) {
            self.standing = OnGround::new(lights.masts.iter().map(|m| tile_of(m.at)));
            self.lights = Some(lights.clone());
        }
        let place = move |ground: &Ground| {
            let anchor = anchor(&lights);
            (anchor, lights.masts.iter().map(|m| head(m, anchor.local(m.at, m.height_m + ground.at(m.at)))).collect::<Vec<_>>())
        };
        if let Some((anchor, heads)) = self.standing.stand(&cx.tiles.pool, &cx.scene.stands_on, place) {
            self.anchor = anchor;
            self.heads.write(&cx.gpu.device, &cx.gpu.queue, &heads);
        }
        let params = Params::new(&cx.look, cx.local_now_ms, &GlowStyle::NIGHT);
        self.heads.set_params(&cx.gpu.queue, &Params { gain: (street_lights::lamp_gain(&cx.look) * full_share(cx.scene.view.zoom)) as f32, ..params });
        self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if !cx.pass.draws(self.drape()) {
            return;
        }
        self.heads.draw(pass, &self.glow, cx, slot);
    }

    fn pending(&self) -> bool {
        self.slot.is_some() && self.standing.pending()
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }
}

const _: () = assert!(MAX_TEXELS <= 2048, "a light map within WebGL2's texture size");

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::DirTiles;
    use crate::layers::{earth, ground, sky};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;
    /// 2026-12-20 21:00 UTC: 22:00 in Stockholm.
    const NIGHT: f64 = 1_797_800_400_000.0;
    const SIZE: [f64; 2] = [1100.0, 720.0];

    fn shots_dir() -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    /// Arlanda's OSM bundle (the scene crate's fixture: an Overpass answer).
    fn essa() -> Arc<Vec<AirportFeature>> {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../scene/tests/data/airport_osm/ESSA.json")).expect("fixture");
        Arc::new(rustradar_core::airport_osm::parse(&text).expect("parsed"))
    }

    fn scene(view: ViewState, now: f64, features: &Arc<Vec<AirportFeature>>) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene.post.bloom = true;
        scene.airport_osm = Input { features: features.clone() };
        scene
    }

    /// The shot, with the floodlights or their layer left out.
    fn shot(view: ViewState, now: f64, lit: bool, name: &str) -> Option<Image> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        if !lit {
            renderer.remove_layer("apron-light-maps");
            renderer.remove_layer("apron-lights");
        }
        let image = render_with(&gpu, &mut renderer, &scene(view, now, &essa()), 1.0).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        Some(image)
    }

    /// The shader's constants are their Rust twins'.
    #[test]
    fn shader_constants_match_their_twins() {
        use crate::pipelines::fill::tests::wgsl_const;
        assert_eq!(wgsl_const(SHADER, "MAP_MULTIPLY"), [MAP_MULTIPLY]);
        assert_eq!(wgsl_const(SHADER, "MAP_ADD"), [MAP_ADD]);
        assert_eq!(wgsl_const(SHADER, "MAP_BALANCE"), MAP_BALANCE);
        assert_eq!(wgsl_const(SHADER, "AERIAL_RAMP"), [rustradar_scene::look::AERIAL_RAMP]);
    }

    #[test]
    fn a_grid_covers_its_map() {
        let map = LightMap { north_west: [17.9, 59.66], south_east: [17.95, 59.63], size: [4, 3], rgba: vec![0; 48] };
        let (vertices, indices) = grid(&map, |[lon, lat]| [lon as f32, lat as f32, 0.0]);
        assert_eq!(vertices.len(), (GRID + 1) * (GRID + 1));
        assert_eq!(indices.len(), GRID * GRID * 6);
        assert_eq!(vertices[0].tex, [0.0, 0.0]);
        assert_eq!(vertices[0].position[..2], [17.9f32, 59.66f32]);
        let last = vertices.last().unwrap();
        assert_eq!(last.tex, [1.0, 1.0]);
        assert!((f64::from(last.position[0]) - 17.95).abs() < 1e-5 && (f64::from(last.position[1]) - 59.63).abs() < 1e-5);
        assert!(indices.iter().all(|&i| (i as usize) < vertices.len()));
    }

    #[test]
    fn heads_face_their_stands() {
        let mast = Mast { at: [0.0, 0.0], height_m: 25.0, aim: [0.0, -1.0], colour: [255, 214, 158], mapped: false };
        let i = head(&mast, [0.0; 3]);
        assert_eq!(i.beam[3], glow::BEAM_SPLIT);
        assert_eq!(i.beam[1], -1.0);
        assert_eq!(&i.alt[..3], &[77, 64, 47]);
        let round = head(&Mast { aim: [0.0, 0.0], ..mast }, [0.0; 3]);
        assert_eq!(round.beam[3], glow::BEAM_ALL_ROUND);
    }

    /// Arlanda at night (V4, tilted): the aprons are floodlit, warm, as islands round the piers;
    /// at noon nothing of them is drawn: the picture is the one without them, byte for byte.
    #[test]
    fn essa_aprons_are_floodlit_at_night_and_dark_by_day() {
        let v4 = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 13.5, pitch: 45.0, bearing: 30.0, position: None };
        let Some(night) = shot(v4, NIGHT, true, "b8-apron-lights-essa-v4-night.png") else { return };
        let dark = shot(v4, NIGHT, false, "b8-apron-lights-essa-v4-night-before.png").expect("a GPU");
        // warm and lit: red over 70 and above blue by 15
        let warm = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[0] > 70 && i32::from(p[0]) > i32::from(p[2]) + 15).count();
        let luma = |img: &Image| img.rgba.chunks_exact(4).map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])).sum::<f64>() / (img.rgba.len() / 4) as f64;
        let (w, w0) = (warm(&night), warm(&dark));
        eprintln!("warm lit pixels {w0} -> {w}, mean luma {:.1} -> {:.1}", luma(&dark), luma(&night));
        assert!(w > w0 + 4000, "{w0} -> {w}");
        assert!(luma(&night) > luma(&dark) + 1.0);
        let day = shot(v4, NOON, true, "b8-apron-lights-essa-v4-day.png").expect("a GPU");
        let plain = shot(v4, NOON, false, "b8-apron-lights-essa-v4-day-before.png").expect("a GPU");
        assert!(day.rgba == plain.rgba, "the day's picture is the one without the floodlights");
    }

    /// The layer makes its lights on the pool and keeps them while the bundle is the same; a new
    /// bundle makes them again; by day a build under way is dropped.
    #[test]
    fn builds_once_per_bundle() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        let v4 = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 13.5, pitch: 45.0, bearing: 30.0, position: None };
        let features = essa();
        renderer.update(scene(v4, NIGHT, &features));
        renderer.prepare(&gpu, NIGHT);
        assert!(renderer.pending_layers().contains(&"apron-light-maps"), "{:?}", renderer.pending_layers());
        renderer.update(scene(v4, NOON, &features));
        renderer.prepare(&gpu, NOON);
        assert!(!renderer.pending_layers().contains(&"apron-light-maps"), "{:?}", renderer.pending_layers());
    }

    /// The light on the ground: none with the sun up, a little just after sunset (b10's review: the
    /// floodlights are on at dusk; this pinned none at 2° down before), about half 5° down (the
    /// blue hour: b8's review found the aprons as bright then as at night, white sheets in the
    /// evening), all of it at night; the heads are on through the blue hour.
    #[test]
    fn the_light_on_the_ground_comes_with_the_dark() {
        let at = |alt: f64| {
            let sun = [0.0, -alt.to_radians().cos(), alt.to_radians().sin()];
            rustradar_scene::look::look_for(&PRESETS.sunny, sun, 2000.0)
        };
        assert_eq!(map_gain(&at(10.0)), 0.0);
        let sunset = map_gain(&at(-2.0));
        assert!(sunset > 0.1 && sunset <= MAP_BLUE_HOUR, "{sunset}");
        let dusk = map_gain(&at(-5.0));
        assert!((0.5..=0.7).contains(&dusk) && (0.4..=0.55).contains(&(dusk * dusk.sqrt())), "{dusk}");
        assert!(street_lights::lamp_gain(&at(-5.0)) > 0.9);
        assert_eq!(map_gain(&at(-20.0)), 1.0);
    }

    /// An aircraft on a lit stand takes the light of the ground under it; one far off, or up in
    /// the air over the apron, none; none while the light is off.
    #[test]
    fn aircraft_on_a_lit_stand_are_floodlit() {
        let lights = Arc::new(build(&essa()));
        let stand = lights.pools.iter().find(|p| p.radius_m == rustradar_scene::apron_lights::STAND_POOL_M).expect("a stand").at;
        let lit = Lit { lights: Some(lights.clone()), gain: 1.0 };
        let on = Floodlit::on(&lit, [stand[0], stand[1], 3.0]);
        assert!(on[0] > 60 && on[0] >= on[2], "{on:?}");
        assert_eq!(Floodlit::on(&lit, [stand[0], stand[1], 300.0]), [0; 4]);
        assert_eq!(Floodlit::on(&lit, [stand[0] + 1.0, stand[1], 3.0]), [0; 4]);
        assert_eq!(Floodlit::on(&Lit { gain: 0.0, ..lit.clone() }, [stand[0], stand[1], 3.0]), [0; 4]);
        assert_eq!(Floodlit::on(&Lit::default(), [stand[0], stand[1], 3.0]), [0; 4]);
    }
}
