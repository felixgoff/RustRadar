//! Lightning on the realistic map (`scene::lightning` says when and what shape): bolts from the clouds'
//! base to the ground and channels crawling under it from zoom [`NEAR_ZOOM`] in, and patches of cloud
//! lit from inside seen from above. The brightest flash also lights the sky and the land
//! (`Look::flash`, `lib/rlight.wgsl`'s `rl_flash`, `sky.wgsl`'s `lit_clouds`).
//!
//! **Where**: each place the satellite saw lit (`backend::lightning`) flashes at random moments of its
//! own, so a busy storm is where many lie together; where it saw none near by, round the view's middle
//! while the forecast says it thunders. The places are kilometres across: where in them a bolt comes
//! down is made up.
//!
//! **Frames**: every frame while something flashes near the view (from afar [`FAR_FRAME_MS`]), none
//! until the next flash ([`Flashes::next_frame_ms`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytemuck::{Pod, Zeroable};
use rustradar_core::geo::Basemap;
use rustradar_scene::camera::{ViewState, mercator_units_per_meter};
use rustradar_scene::clouds::{CLOUD_HEIGHT_M, cloud_opacity};
use rustradar_scene::lightning::{Flash, Piece, Storm, channel, lights};

use super::terrain::ground::Ground;
use super::{DrawCx, Init, Layer, Pass, PrepareCx};
use crate::frame::{FrameSlot, ViewFrame};
use crate::look::{self, LightUniform};
use crate::pipelines::glow::{Anchor, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build_blended};
use crate::renderer::SceneInput;
use crate::shaders;
use crate::state::DrawState;

/// `shaders/lightning.wgsl`.
pub const SHADER: &str = include_str!("../shaders/lightning.wgsl");

/// From here in the channels are drawn.
pub const NEAR_ZOOM: f64 = 10.0;
/// How high the clouds' base is over the ground, metres (`sky.wgsl`'s `CLOUD_BASE_M`).
pub const BASE_M: f64 = 1500.0;
/// The height over the ground a flash lights the land from, metres.
const LIT_FROM_M: f64 = 900.0;
/// A place the satellite saw lit: how far from its middle a flash may be (degrees: half a pixel of the
/// picture), and how often there is one, seconds (it saw at least one in five minutes).
const SEEN: (f64, f64) = (0.035, 120.0);
/// Where the forecast alone says it thunders: a grid of cells so many degrees wide round the view's
/// middle, each with a flash so often, seconds: one in about 20 s over all nine.
const FORECAST_DEG: f64 = 0.1;
const FORECAST_S: f64 = 180.0;
/// ...from this zoom in (it is the forecast of one place), and not this near what the satellite saw.
const FORECAST_ZOOM: f64 = 7.0;
const FORECAST_APART_KM: f64 = 50.0;
/// Close in a flash shows, or lights the sky, this near the view's middle at least, km.
const NEAR_KM: f64 = 20.0;
/// At most so many flashes at once close in, and from afar.
const MOST: [usize; 2] = [6, 40];
const FAR_FRAME_MS: f64 = 33.0;
/// The glows by day and at night.
const STYLE: GlowStyle = GlowStyle { day: 0.25, night: 1.0 };

/// Where there was lightning, `[lon, lat]`; none unless the map should show it.
#[derive(Debug, Clone, Default)]
pub struct Input(pub Option<Arc<[[f32; 2]]>>);

/// The cloud picture on the GPU, handed on by the clouds' layer; none until it is in.
#[derive(Debug, Clone, Default)]
pub struct CloudPicture(Arc<Mutex<Option<wgpu::TextureView>>>);

impl CloudPicture {
    pub fn set(&self, view: Option<wgpu::TextureView>) {
        if let Ok(mut v) = self.0.lock() {
            *v = view;
        }
    }

    fn get(&self) -> Option<wgpu::TextureView> {
        self.0.lock().ok().and_then(|v| v.clone())
    }
}

pub(super) fn km_apart([lon, lat]: [f64; 2], view: &ViewState) -> f64 {
    let (a, b) = (lat.to_radians(), view.latitude.to_radians());
    let half = |d: f64| (0.5 * d).sin().powi(2);
    let h = half(a - b) + a.cos() * b.cos() * half((lon - view.longitude).to_radians());
    2.0 * 6371.0 * h.clamp(0.0, 1.0).sqrt().asin()
}

/// The storms under the clouds near `view`: the satellite's `places`, else the forecast's.
fn storms(places: &[[f32; 2]], thunder: bool, view: &ViewState) -> Vec<Storm> {
    let mut nearest = f64::INFINITY;
    let mut storms: Vec<Storm> = places
        .iter()
        .map(|p| {
            let lon_lat = p.map(f64::from);
            nearest = nearest.min(km_apart(lon_lat, view));
            Storm { lon_lat, reach_deg: SEEN.0, period_s: SEEN.1 }
        })
        .collect();
    if thunder && view.zoom >= FORECAST_ZOOM && nearest > FORECAST_APART_KM {
        // (cells of the world, not of the view: they stay put while the map moves)
        let row = (view.latitude / FORECAST_DEG).floor();
        for y in -1..=1 {
            let lat = (row + f64::from(y) + 0.5) * FORECAST_DEG;
            let wide = 360.0 / (360.0 * lat.to_radians().cos().max(0.05) / FORECAST_DEG).round();
            let column = (view.longitude / wide).floor();
            storms.extend((-1..=1).map(|x| Storm { lon_lat: [(column + f64::from(x) + 0.5) * wide, lat], reach_deg: 0.5 * FORECAST_DEG, period_s: FORECAST_S }));
        }
    }
    storms
}

/// Whether a flash at `at` shows in `view`, or lights its sky.
fn in_reach(view: &ViewFrame, at: [f64; 2]) -> bool {
    let [w, h] = view.size;
    let km = km_apart(at, &view.view);
    let camera_km = look::camera_metres(&view.view, h) / 1000.0;
    if view.view.zoom >= NEAR_ZOOM {
        return km < (2.0 * camera_km).max(NEAR_KM);
    }
    // (before the globe's horizon, and on the screen or just off it)
    let horizon = (6371.0 / (6371.0 + camera_km)).acos() * 6371.0;
    let [x, y, _] = view.viewport.project([at[0], at[1], 0.0]);
    km < horizon + 200.0 && (-0.05 * w..1.05 * w).contains(&x) && (-0.05 * h..1.05 * h).contains(&y)
}

/// The flashes of a frame, worked out before its layers, whose light they share.
#[derive(Debug, Default)]
pub struct Flashes {
    running: Vec<Flash>,
    next_ms: Option<f64>,
    near: bool,
}

impl Flashes {
    /// This frame's: what flashes in or near `view` at `now_ms`.
    pub fn update(&mut self, scene: &SceneInput, view: &ViewFrame, now_ms: f64) {
        self.running.clear();
        self.next_ms = None;
        self.near = view.view.zoom >= NEAR_ZOOM;
        if scene.basemap != Basemap::Realistic {
            return;
        }
        let thunder = scene.sky.weather.is_some_and(|w| w.thunder > 0.0);
        // shortcut: every place each frame, a few thousand in the stormiest hours; keep those in reach
        // between frames if it shows in the frame's time
        for storm in storms(scene.lightning.0.as_deref().unwrap_or_default(), thunder, &view.view) {
            if !in_reach(view, storm.lon_lat) {
                continue;
            }
            self.running.extend(storm.flash(now_ms));
            let next = storm.next_ms(now_ms);
            self.next_ms = Some(self.next_ms.map_or(next, |n| n.min(next)));
        }
        self.running.sort_by(|a, b| b.start_ms.total_cmp(&a.start_ms));
        self.running.truncate(MOST[usize::from(!self.near)]);
    }

    /// The light over the sky and the land at `now_ms` (`Look::flash`).
    pub fn light(&self, view: &ViewFrame, ground: &Ground, now_ms: f64) -> [f64; 4] {
        let Some((flash, light)) = lights(&self.running, now_ms).filter(|_| self.near) else { return [0.0; 4] };
        let [lon, lat] = flash.lon_lat;
        let eye = look::twin::to_camera(view, [lon, lat, ground.at([lon, lat]) + LIT_FROM_M]);
        [-eye.x, -eye.y, -eye.z, light]
    }

    /// When the picture next changes after `now_ms`.
    pub fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        let now = if self.near { now_ms } else { now_ms + FAR_FRAME_MS };
        if self.running.iter().any(|f| f.end_ms() > now_ms) { Some(now) } else { self.next_ms }
    }
}

/// `lightning.wgsl`'s `PieceIn`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct PieceInstance {
    a: [f32; 3],
    b: [f32; 3],
    /// How bright, how far cooled.
    light: [f32; 2],
}

const PIECE_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<PieceInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
};

/// `lightning.wgsl`'s `PatchIn`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct PatchInstance {
    /// Its middle (local) and height.
    at: [f32; 3],
    /// How far it reaches: local units and degrees of longitude and latitude.
    reach: [f32; 3],
    /// Its middle, degrees.
    place: [f32; 2],
    /// How bright, how much it is seen from space (the cloud picture counts, the haze does not), a
    /// random number.
    light: [f32; 3],
}

const PATCH_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<PatchInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x3],
};

/// Instances made anew each frame.
pub(super) struct Buffer {
    pub(super) label: &'static str,
    pub(super) buffer: Option<wgpu::Buffer>,
}

impl Buffer {
    pub(super) fn write<T: Pod>(&mut self, cx: &PrepareCx<'_>, of: &[T]) {
        let bytes: &[u8] = bytemuck::cast_slice(of);
        if self.buffer.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
            self.buffer = Some(cx.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: bytes.len().next_power_of_two().max(4096) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(b) = &self.buffer {
            cx.gpu.queue.write_buffer(b, 0, bytes);
        }
    }
}

/// What a flash's instances are measured from, and its channel's pieces there.
struct Made {
    anchor: Anchor,
    pieces: Vec<Piece>,
    ends: Vec<[[f32; 3]; 2]>,
}

impl Made {
    fn new(flash: &Flash, ground: &Ground) -> Self {
        let [lon, lat] = flash.lon_lat;
        let pieces = channel(flash, BASE_M);
        let to_local = mercator_units_per_meter(lat) / Anchor::SCALE;
        let foot = ground.at([lon, lat]);
        let north = 1.0 / 111_320.0;
        let east = north / lat.to_radians().cos().max(0.05);
        // on the ground under each point below, over the foot's at the clouds
        let stand = |p: [f32; 3]| {
            let [x, y, z] = p.map(f64::from);
            let up = (z / BASE_M).clamp(0.0, 1.0);
            let under = if up >= 1.0 { foot } else { ground.at([lon + x * east, lat + y * north]) };
            [(x * to_local) as f32, (-y * to_local) as f32, (z + under + (foot - under) * up) as f32]
        };
        let ends = pieces.iter().map(|p| [stand(p.a), stand(p.b)]).collect();
        Made { anchor: Anchor::at(flash.lon_lat), pieces, ends }
    }
}

pub struct Lightning {
    light: LightUniform,
    bolts: wgpu::RenderPipeline,
    patches: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    picture: CloudPicture,
    /// The cloud picture bound, or its stand-in.
    bound: Option<(Option<wgpu::TextureView>, wgpu::BindGroup)>,
    glow: Glow,
    /// The channels of the flashes there are, by their seeds.
    made: HashMap<u64, Made>,
    pieces: Buffer,
    lit: Buffer,
    glows: Vec<Sprites>,
    /// This frame's: each channel's frame and pieces, each patch's frame, each glow's frame.
    channels: Vec<(FrameSlot, std::ops::Range<u32>)>,
    clouds: Vec<FrameSlot>,
    shines: Vec<FrameSlot>,
}

/// The brighter of the channel and what is behind it: its pieces overlap where they meet, and adding
/// them would bead it.
fn brighter(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    let mut target = crate::pipelines::glow::color_target(format);
    if let Some(blend) = &mut target.blend {
        blend.color.operation = wgpu::BlendOperation::Max;
    }
    target
}

impl Lightning {
    pub fn new(init: &Init<'_>, glow: Glow, picture: CloudPicture) -> Self {
        let device = &init.gpu.device;
        let light = LightUniform::new(device);
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lightning"),
            entries: &[
                entry(0, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let module = shaders::module(device, "lightning", SHADER);
        let pipeline = |label, vertex_entry, fragment_entry, buffer, groups: &[&wgpu::BindGroupLayout], target| {
            build_blended(
                init,
                &Desc { label, module: &module, vertex_entry, fragment_entry, buffers: &[Some(buffer)], topology: wgpu::PrimitiveTopology::TriangleStrip, state: DrawState::SURFACE_NO_CULL, groups },
                target,
            )
        };
        Lightning {
            bolts: pipeline("lightning", "vs_piece", "fs_piece", PIECE_LAYOUT, &[light.layout()], brighter(init.color_format)),
            patches: pipeline("lit clouds", "vs_patch", "fs_patch", PATCH_LAYOUT, &[light.layout(), &layout], crate::pipelines::glow::color_target(init.color_format)),
            light,
            layout,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("lit clouds"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
            picture,
            bound: None,
            glow,
            made: HashMap::new(),
            pieces: Buffer { label: "lightning", buffer: None },
            lit: Buffer { label: "lit clouds", buffer: None },
            glows: Vec::new(),
            channels: Vec::new(),
            clouds: Vec::new(),
            shines: Vec::new(),
        }
    }

    fn bind_picture(&mut self, cx: &PrepareCx<'_>) {
        let picture = self.picture.get();
        if self.bound.as_ref().is_some_and(|(p, _)| *p == picture) {
            return;
        }
        let stand_in = || cx.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("no clouds"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = picture.clone().unwrap_or_else(|| stand_in().create_view(&Default::default()));
        let group = cx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lit clouds"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.bound = Some((picture, group));
    }

    /// The clouds lit from inside, seen from above them.
    fn light_clouds(&mut self, cx: &mut PrepareCx<'_>) {
        self.bind_picture(cx);
        let zoom = cx.view.view.zoom;
        let far = cloud_opacity(zoom);
        let mut patches = Vec::new();
        for f in &cx.flashes.running {
            // (the sun where it flashes, not where the view is: from space both day and night show)
            let there = ViewState { longitude: f.lon_lat[0], latitude: f.lon_lat[1], ..cx.view.view };
            let [_, _, up] = look::sun_at(cx.scene.sky.daylight, cx.local_now_ms, &there);
            let day = ((up + 0.1) / 0.12).clamp(0.0, 1.0);
            let bright = f.glow(cx.local_now_ms) * (1.0 - 0.85 * day);
            if bright <= 0.01 {
                continue;
            }
            let [lon, lat] = f.lon_lat;
            let own = (f.seed % 1000) as f64 / 1000.0;
            let metres = rustradar_core::geo::meters_per_pixel(zoom, lat);
            // wide from space, where it shines through the tops (what is seen is a third of its reach);
            // at least a few pixels
            let near = if cx.flashes.near { 4000.0 } else { 14_000.0 };
            let reach = (near + (4000.0 + 30_000.0 * own) * far).max(10.0 * metres);
            let anchor = Anchor::at(f.lon_lat);
            let high = if far > 0.0 { CLOUD_HEIGHT_M } else { cx.scene.stands_on.at(f.lon_lat) + BASE_M };
            let north = reach / 111_320.0;
            patches.push(PatchInstance {
                at: anchor.local(f.lon_lat, high),
                reach: [reach * mercator_units_per_meter(lat) / Anchor::SCALE, north / lat.to_radians().cos().max(0.05), north].map(|v| v as f32),
                place: [lon as f32, lat as f32],
                light: [(bright * if cx.flashes.near { 0.5 } else { 2.2 + 3.0 * far }) as f32, far as f32, own as f32],
            });
            self.clouds.push(cx.frames.push(&anchor.frame(cx.view)));
        }
        if !patches.is_empty() {
            self.lit.write(cx, &patches);
        }
    }

    /// The channels, and their light in the air round them.
    fn light_channels(&mut self, cx: &mut PrepareCx<'_>) {
        let now = cx.local_now_ms;
        self.made.retain(|seed, _| cx.flashes.running.iter().any(|f| f.seed == *seed));
        let mut pieces = Vec::new();
        for f in &cx.flashes.running {
            if f.end_ms() <= now {
                continue;
            }
            let made = self.made.entry(f.seed).or_insert_with(|| Made::new(f, &cx.scene.stands_on));
            let from = pieces.len() as u32;
            let mut glows = Vec::new();
            for (k, (p, [a, b])) in made.pieces.iter().zip(&made.ends).enumerate() {
                let [bright, cooled] = f.bright(p, now);
                if bright <= 0.004 {
                    continue;
                }
                pieces.push(PieceInstance { a: *a, b: *b, light: [bright as f32, cooled as f32] });
                // (its light adds to the lit cloud behind it: a narrow shine and a wide one)
                if p.order == 0 && k % 2 == 0 {
                    glows.push(Instance::new(*a, [170, 180, 255], 45.0, 0.1 * bright).pixels(2.0, 40.0));
                }
                if p.order == 0 && k % 8 == 0 {
                    glows.push(Instance::new(*a, [150, 160, 255], 300.0, 0.06 * bright).pixels(2.0, 160.0));
                }
                // where it comes down
                if p.b[2] == 0.0 {
                    glows.push(Instance::new(*b, [225, 228, 255], 45.0, 0.9 * bright).pixels(2.0, 50.0));
                }
            }
            if from == pieces.len() as u32 {
                continue;
            }
            let slot = cx.frames.push(&made.anchor.frame(cx.view));
            self.channels.push((slot, from..pieces.len() as u32));
            let n = self.shines.len();
            if self.glows.len() <= n {
                self.glows.push(Sprites::new(&cx.gpu.device, &self.glow, "lightning's glow"));
            }
            self.glows[n].write(&cx.gpu.device, &cx.gpu.queue, &glows);
            self.glows[n].set_params(&cx.gpu.queue, &Params::new(&cx.look, now, &STYLE));
            self.shines.push(slot);
        }
        if !pieces.is_empty() {
            self.pieces.write(cx, &pieces);
        }
    }
}

impl Layer for Lightning {
    fn name(&self) -> &'static str {
        "lightning"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.channels.clear();
        self.clouds.clear();
        self.shines.clear();
        if cx.flashes.running.is_empty() {
            self.made.clear();
            return;
        }
        self.light.prepare(cx);
        let above = look::camera_altitude(&cx.view.view, cx.view.size[1]) > BASE_M;
        if !cx.flashes.near || above {
            self.light_clouds(cx);
        }
        if cx.flashes.near {
            self.light_channels(cx);
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if cx.pass != Pass::Map {
            return;
        }
        if let (Some(buffer), Some((_, picture))) = (&self.lit.buffer, &self.bound)
            && !self.clouds.is_empty()
        {
            pass.set_pipeline(&self.patches);
            self.light.bind(pass);
            pass.set_bind_group(look::RLIGHT_GROUP + 1, picture, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (i, slot) in (0..).zip(&self.clouds) {
                cx.bind_frame(pass, *slot);
                pass.draw(0..4, i..i + 1);
            }
        }
        for (glow, slot) in self.glows.iter().zip(&self.shines) {
            glow.draw(pass, &self.glow, cx, *slot);
        }
        if let Some(buffer) = &self.pieces.buffer
            && !self.channels.is_empty()
        {
            pass.set_pipeline(&self.bolts);
            self.light.bind(pass);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (slot, pieces) in &self.channels {
                cx.bind_frame(pass, *slot);
                pass.draw(0..4, pieces.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_797_800_400_000.0;

    fn view(lat: f64, lon: f64, zoom: f64) -> ViewFrame {
        let view = ViewState { latitude: lat, longitude: lon, zoom, pitch: 45.0, bearing: 0.0, position: None };
        ViewFrame::new(&view, [1100.0, 720.0], 1.0, 0.0)
    }

    /// The realistic map over lightning at `places`.
    fn scene(places: &[[f32; 2]]) -> SceneInput {
        SceneInput { basemap: Basemap::Realistic, lightning: Input(Some(places.into())), ..Default::default() }
    }

    #[test]
    fn the_forecast_s_thunder_counts_where_the_satellite_saw_none_near() {
        let at = view(55.6, 13.0, 13.0).view;
        let near = [[13.1_f32, 55.7]];
        let far = [[20.0_f32, 50.0]];
        assert_eq!(storms(&near, true, &at).len(), 1);
        assert_eq!(storms(&far, false, &at).len(), 1);
        assert_eq!(storms(&far, true, &at).len(), 10);
        // the cells stay where they are as the view moves a little
        let moved = view(55.601, 13.001, 13.0).view;
        assert_eq!(storms(&[], true, &at), storms(&[], true, &moved));
        assert_eq!(storms(&[], true, &view(55.6, 13.0, 5.0).view).len(), 0);
    }

    /// Nothing wakes the map without a storm in reach, and between its flashes nothing until the next.
    #[test]
    fn only_a_flash_in_reach_draws_frames() {
        let mut flashes = Flashes::default();
        let malmo = view(55.6, 13.0, 13.0);
        for places in [&[][..], &[[20.0, 50.0]]] {
            flashes.update(&scene(places), &malmo, NOW);
            assert_eq!(flashes.next_frame_ms(NOW), None);
            assert_eq!(flashes.light(&malmo, &Ground::default(), NOW), [0.0; 4]);
        }
        let storm = scene(&[[13.02, 55.62]]);
        flashes.update(&storm, &malmo, NOW);
        let next = flashes.next_frame_ms(NOW).expect("a next flash");
        assert!(next > NOW && next < NOW + 240_000.0);
        flashes.update(&storm, &malmo, next + 25.0);
        assert_eq!(flashes.next_frame_ms(next + 25.0), Some(next + 25.0));
        let [x, y, _, bright] = flashes.light(&malmo, &Ground::default(), next + 25.0);
        // (its place seen from the camera, which stands south of the view's middle)
        assert!(bright > 0.0 && x.abs() < 8_000.0 && (0.0..12_000.0).contains(&y), "{x} {y} {bright}");
        // the other maps have none
        flashes.update(&SceneInput { basemap: Basemap::Dark, ..storm }, &malmo, next + 25.0);
        assert_eq!(flashes.next_frame_ms(next + 25.0), None);
    }
}
