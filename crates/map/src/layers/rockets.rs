//! Rocket launches on the realistic map (`scene::rockets` says where the rocket is and what smoke there
//! is): the rocket on its pad from a day before, with its name and a countdown over it seen from any
//! height; its flame, smoke and climb; from far off its trail as a line. The flame lights the land through
//! the lightning's slot ([`light`]; a flash goes first).
//!
//! **Frames**: every frame while one in view flies or its smoke hangs there; else when the countdown over
//! one in view next changes.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use rustradar_core::geo::Basemap;
use rustradar_core::launches::{Launch, Precision, Shown, Status};
use rustradar_scene::airport_models::ModelVertex;
use rustradar_scene::airport_models::mesh::Mesh;
use rustradar_scene::camera::{SEEN_M, ViewState, mercator_units_per_meter};
use rustradar_scene::launch_pads;
use rustradar_scene::look::Look;
use rustradar_scene::rockets::{self, IGNITION_S, ORBIT_S};
use rustradar_scene::text::{FontSettings, GlyphAtlas};

use super::airport_models::ModelShader;
use super::lightning::{Buffer, NEAR_ZOOM, km_apart};
use super::objects::{PAD_LIGHT, PAD_LIGHT_REACH};
use super::markers::{CODE_COLOR, CODE_FACE, MARKER_LINE, PLACE_FACE, PLACE_NAME_COLOR, lay_out};
use super::{DrawCx, Drape, Init, Layer, Pass, PrepareCx};
use crate::frame::{FrameSlot, ViewFrame};
use crate::look::{self, LightUniform};
use crate::pipelines::circle::{self, Circle, CircleStyle, MARKER};
use crate::pipelines::glow::Anchor;
use crate::pipelines::text::{AtlasTexture, BackgroundStyle, Label, TextBatch, TextPipeline, TextStyle};
use crate::pipelines::{Desc, build_blended};
use crate::renderer::SceneInput;
use crate::shaders;
use crate::state::DrawState;

/// `shaders/rockets.wgsl`.
pub const SHADER: &str = include_str!("../shaders/rockets.wgsl");

const EARTH_KM: f64 = 6371.0;
/// The smoke gives way to the trail's line from the second of these zooms out to the first.
const SMOKE_ZOOM: [f64; 2] = [8.5, 9.5];
/// The rocket itself is drawn from so many CSS pixels tall; under the second a dot marks its pad.
const MODEL_PX: f64 = 1.5;
const DOT_PX: f64 = 14.0;
const DOT: [u8; 4] = [255, 138, 60, 255];
/// The countdown goes by the second in the last ten minutes, before that by the minute, ms.
const SECONDS_MS: f64 = 600_000.0;

/// The launches there are; none unless the map should show them.
#[derive(Debug, Clone, Default)]
pub struct Input(pub Option<Arc<[Launch]>>);

/// Each launch that shows at `now_ms`, and what of it.
fn showing(scene: &SceneInput, now_ms: f64) -> impl Iterator<Item = (&Launch, Shown)> {
    let on = scene.basemap == Basemap::Realistic;
    let all = scene.launches.0.as_deref().filter(|_| on).unwrap_or_default();
    all.iter().map(move |l| (l, rockets::shown(l, now_ms))).filter(|(_, s)| *s != Shown::Nothing)
}

/// Whether `[lon, lat, height]` is in `view` or just off it, before the globe's edge.
fn in_view(view: &ViewFrame, [lon, lat, h]: [f64; 3]) -> bool {
    // (what is high up may stand out over the globe's edge)
    if h < 10_000.0 && view.viewport.past_horizon([lon, lat, 0.0]) {
        return false;
    }
    let [w, high] = view.size;
    let edge = |up_km: f64| (EARTH_KM / (EARTH_KM + up_km.max(0.0))).acos() * EARTH_KM;
    let camera_km = look::camera_metres(&view.view, high) / 1000.0;
    if km_apart([lon, lat], &view.view) > edge(camera_km) + edge(h / 1000.0) {
        return false;
    }
    let [x, y, _] = view.viewport.project([lon, lat, h]);
    (-0.15 * w..1.15 * w).contains(&x) && (-0.15 * high..1.15 * high).contains(&y)
}

/// The launches to click on in `view` (one that flies while it is there to follow): what each is called,
/// and where it and its words are on the screen, `[left, top, right, bottom]`.
pub fn picks(scene: &SceneInput, view: &ViewState, size: [f64; 2]) -> Vec<(String, [f64; 4])> {
    let now = scene.local_now_ms;
    if showing(scene, now).next().is_none() {
        return Vec::new();
    }
    let view = ViewFrame::new(view, size, 1.0, 0.0);
    let of = |(l, shown): (&Launch, Shown)| {
        let t = if let Shown::Flying(t) = shown { t } else { 0.0 };
        let ground = scene.stands_on.at(l.pad);
        let foot = rockets::foot(l, t, ground);
        let [x, y, _] = view.viewport.project(foot);
        let [lon, lat, up] = rockets::middle(l, t, ground);
        let [mx, my, _] = view.viewport.project([lon, lat, up]);
        let (tx, ty) = (2.0 * mx - x, 2.0 * my - y);
        let across = [x.min(tx) - 70.0, x.max(tx) + 70.0];
        (t < ORBIT_S && in_view(&view, foot)).then(|| (l.name.clone(), [across[0], y.min(ty) - 46.0, across[1], y.max(ty) + 6.0]))
    };
    showing(scene, now).filter_map(of).collect()
}

/// A rocket's flame's light on the land (`Look::flash`) while there is one near the view: by night strong,
/// by day hardly more than the sun's.
pub fn light(scene: &SceneInput, view: &ViewFrame, look: &Look, now_ms: f64) -> Option<[f64; 4]> {
    if view.view.zoom < NEAR_ZOOM {
        return None;
    }
    let lit = showing(scene, now_ms).filter_map(|(l, shown)| {
        let Shown::Flying(t) = shown else { return None };
        let bright = rockets::flame(t) * (0.25 + 0.6 * look.night.max(look.twilight));
        (bright > 0.0 && km_apart(l.pad, &view.view) < 60.0).then_some((l, t, bright))
    });
    let (l, t, bright) = lit.max_by(|a, b| a.2.total_cmp(&b.2))?;
    let [lon, lat, h] = rockets::foot(l, t, scene.stands_on.at(l.pad));
    // (from a little up: at its foot it would only graze the ground)
    let eye = look::twin::to_camera(view, [lon, lat, h + 0.6 * l.length_m]);
    Some([-eye.x, -eye.y, -eye.z, bright])
}

/// The sun's light `height` metres up where its height over the ground's horizon has the sine `up`: up there
/// it still shines after it has set below, red as it goes. Under the clouds (`cloud` of the sky) little.
fn sunlight(up: f64, height: f64, cloud: f64) -> [f64; 3] {
    let smooth = |a: f64, b: f64, x: f64| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let dip = (EARTH_KM / (EARTH_KM + height.max(0.0) / 1000.0)).acos();
    let over = (up.clamp(-1.0, 1.0).asin() + dip).to_degrees();
    let bright = smooth(-0.6, 1.5, over) * (1.0 - 0.9 * cloud * (1.0 - smooth(1500.0, 4000.0, height)));
    let white = smooth(0.0, 9.0, over);
    [1.0, 0.5 + 0.46 * white, 0.24 + 0.68 * white].map(|c| c * bright)
}

/// What stands over the rocket under its name.
fn countdown(launch: &Launch, shown: Shown, now_ms: f64) -> String {
    let left = launch.net_ms - now_ms;
    let clock = |ms: f64| format!("{}:{:02}", (ms / 60_000.0) as u64, (ms / 1000.0) as u64 % 60);
    match shown {
        Shown::Flying(t) if t >= 0.0 => format!("Lifted off {} ago", clock(-left)),
        _ if launch.status == Status::Hold => "On hold".into(),
        _ if launch.precision != Precision::Minute => "Launch planned".into(),
        _ if left <= 0.0 => "Waiting for lift-off".into(),
        _ => {
            let what = if launch.status == Status::Go { "Lift-off" } else { "Planned" };
            let minutes = (left / 60_000.0).ceil() as u64;
            match (left <= SECONDS_MS, minutes / 60) {
                (true, _) => format!("{what} in {}", clock(left + 999.0)),
                (_, 0) => format!("{what} in {minutes} min"),
                (_, h) => format!("{what} in {h} h {} min", minutes % 60),
            }
        }
    }
}

/// When [`countdown`] next changes, or the engines light.
fn next_change(launch: &Launch, now_ms: f64) -> Option<f64> {
    let left = launch.net_ms - now_ms;
    if launch.precision != Precision::Minute || left <= 0.0 {
        return None;
    }
    let step = if left > SECONDS_MS { 60_000.0 } else { 1000.0 };
    let change = launch.net_ms - ((left / step).ceil() - 1.0) * step;
    let lights = launch.net_ms - 1000.0 * IGNITION_S;
    Some(if lights > now_ms { change.min(lights) } else { change })
}

/// `rockets.wgsl`'s `PuffIn`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct PuffInstance {
    at: [f32; 3],
    size: [f32; 2],
    kind: [f32; 4],
    light: [f32; 3],
}

/// `rockets.wgsl`'s `StripIn`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct StripInstance {
    a: [f32; 3],
    b: [f32; 3],
    size: [f32; 4],
    colour: [f32; 4],
}

const PUFF_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<PuffInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4, 3 => Float32x3],
};

const STRIP_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<StripInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4],
};

/// One launch's things this frame.
struct Drawn {
    slot: FrameSlot,
    strips: std::ops::Range<u32>,
    puffs: std::ops::Range<u32>,
    /// Its rocket's indices and first vertex.
    model: Option<(std::ops::Range<u32>, i32)>,
}

pub struct Rockets {
    light: LightUniform,
    solid: ModelShader,
    puffs: wgpu::RenderPipeline,
    strips: wgpu::RenderPipeline,
    puff_buffer: Buffer,
    strip_buffer: Buffer,
    vertices: Buffer,
    ground: Buffer,
    indices: Option<wgpu::Buffer>,
    /// The rockets made, by their names and sizes.
    models: Vec<((String, f64, bool), Mesh)>,
    dots: Circle,
    dot_style: circle::Style,
    marks: circle::Instances,
    atlas: GlyphAtlas,
    texture: AtlasTexture,
    text: TextPipeline,
    texts: TextBatch,
    drawn: Vec<Drawn>,
    next_ms: Option<f64>,
}

/// What is drawn over what is behind it by its alpha, its colour already multiplied by it (alpha 0: light
/// added); the map's own alpha stays.
fn laid_over(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    let mut target = crate::pipelines::glow::color_target(format);
    if let Some(blend) = &mut target.blend {
        blend.color.dst_factor = wgpu::BlendFactor::OneMinusSrcAlpha;
    }
    target
}

impl Rockets {
    pub fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let light = LightUniform::new(device);
        let module = shaders::module(device, "rockets", SHADER);
        let pipeline = |label, vertex_entry, fragment_entry, layout| {
            let desc = Desc {
                label,
                module: &module,
                vertex_entry,
                fragment_entry,
                buffers: &[Some(layout)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: DrawState::SURFACE_NO_CULL,
                groups: &[light.layout()],
            };
            build_blended(init, &desc, laid_over(init.color_format))
        };
        let dots = Circle::new(init, "launch pads", MARKER);
        let mut atlas = GlyphAtlas::new(FontSettings::LABELS);
        let texture = AtlasTexture::new(init.gpu, "launch glyphs", &mut atlas);
        let text = TextPipeline::new(init, "launch texts", DrawState::LABEL);
        let buffer = |label| Buffer { label, buffer: None };
        Rockets {
            puffs: pipeline("rockets' smoke", "vs_puff", "fs_puff", PUFF_LAYOUT),
            strips: pipeline("rockets' flames", "vs_strip", "fs_strip", STRIP_LAYOUT),
            solid: ModelShader::new(init, "rockets", &light),
            light,
            puff_buffer: buffer("rockets' smoke"),
            strip_buffer: buffer("rockets' flames"),
            vertices: buffer("rockets"),
            ground: buffer("rockets: ground"),
            indices: None,
            models: Vec::new(),
            dot_style: dots.style(device, &CircleStyle { billboard: true, filled: true, stroked: true, ..CircleStyle::PIXELS }),
            marks: circle::Instances::new(device, "launch pads"),
            dots,
            texts: text.batch(device, "launch texts", &texture),
            atlas,
            texture,
            text,
            drawn: Vec::new(),
            next_ms: None,
        }
    }

    /// The model of `launch`'s rocket: its place in `models`.
    fn model(&mut self, launch: &Launch, upper: bool) -> usize {
        let key = (launch.rocket.clone(), launch.length_m, upper);
        self.models.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
            self.models.push((key, rockets::model(launch, upper)));
            self.models.len() - 1
        })
    }
}

/// The flame of a rocket `t` seconds up with its foot at `at`, pointing `down` (both local), and its shine.
#[allow(clippy::too_many_arguments)]
fn flame(launch: &Launch, t: f64, height: f64, day: f64, at: [f32; 3], down: [f64; 3], strips: &mut Vec<StripInstance>, puffs: &mut Vec<PuffInstance>) {
    let strong = rockets::flame(t);
    if strong <= 0.0 {
        return;
    }
    // (in thin air it spreads and pales)
    let thin = (1.0 + height / 12_000.0).min(7.0);
    // (on the pad it goes no further than the ground)
    let long = (launch.length_m * (0.55 + 0.6 * strong) * thin.sqrt()).min((height + 4.0) / (-down[2]).max(0.05));
    let wide = 0.5 * launch.diameter_m * thin;
    let pale = (1.3 / thin.sqrt()).min(1.0) * (1.0 - 0.15 * day);
    let to = |l: f64| [0, 1, 2].map(|k| (f64::from(at[k]) + down[k] * l) as f32);
    let (outer, shine) = if rockets::second(t) { ([0.14, 0.2, 0.42], [0.6, 0.7, 0.9]) } else { ([1.0, 0.44, 0.1], [1.0, 0.66, 0.32]) };
    // (its last: how much of the shock diamonds shows, as in the thick air low down)
    let size = [2.6 * wide, 3.2 * wide, 0.0, 1.0 + 1.0 / (thin * thin)].map(|v| v as f32);
    let [r, g, b] = outer.map(|c| (c * 1.6 * pale) as f32);
    strips.push(StripInstance { a: to(0.0), b: to(long), size, colour: [r, g, b, 0.0] });
    let mut glow = |l: f64, radius: f64, px: f64, k: f64| {
        puffs.push(PuffInstance { at: to(l), size: [radius as f32, px as f32], kind: [(k * strong.sqrt() * (1.0 - 0.25 * day)) as f32, 0.0, 0.0, 1.0], light: shine.map(|c| c as f32) });
    };
    glow(0.12 * long, 6.0 * wide / thin.sqrt(), 6.0, 0.6);
    glow(0.3 * long, 3.2 * launch.length_m, 9.0, 0.2);
}

impl Layer for Rockets {
    fn name(&self) -> &'static str {
        "rockets"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.next_ms = None;
        let now = cx.local_now_ms;
        let scene = cx.scene;
        if showing(scene, now).next().is_none() {
            self.marks.write(&cx.gpu.device, &cx.gpu.queue, &[]);
            self.texts.set_glyphs(&cx.gpu.device, &cx.gpu.queue, &[]);
            self.models.clear();
            return;
        }
        let view = cx.view;
        let zoom = view.view.zoom;
        let near = ((zoom - SMOKE_ZOOM[0]) / (SMOKE_ZOOM[1] - SMOKE_ZOOM[0])).clamp(0.0, 1.0);
        let cloud = scene.sky.weather.map_or(0.0, |w| w.cloud);
        let day = 1.0 - cx.look.night.max(cx.look.twilight);
        let sun_over = |[lon, lat]: [f64; 2]| look::sun_at(scene.sky.daylight, now, &ViewState { longitude: lon, latitude: lat, ..view.view })[2];
        let (mut strips, mut puffs, mut vertices, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::<u32>::new());
        let mut under = Vec::new();
        let (mut marks, mut lines, mut smoke) = (Vec::new(), Vec::new(), Vec::new());
        for (launch, shown) in showing(scene, now) {
            let ground = scene.stands_on.at(launch.pad);
            let t = if let Shown::Flying(t) = shown { t } else { f64::NEG_INFINITY };
            let flying = t > f64::NEG_INFINITY;
            let at = rockets::foot(launch, t, ground);
            let trail = if flying { rockets::trail(t) } else { Vec::new() };
            let placed: Vec<[f64; 3]> = trail.iter().map(|p| {
                let [lon, lat] = rockets::place(launch, p[1]);
                [lon, lat, ground + rockets::mount(launch) + p[0]]
            }).collect();
            let pad = [launch.pad[0], launch.pad[1], ground];
            if !in_view(view, at) && !in_view(view, pad) && !placed.iter().any(|p| in_view(view, *p)) {
                continue;
            }
            let next = if flying { Some(now) } else { next_change(launch, now) };
            self.next_ms = [self.next_ms, next].into_iter().flatten().reduce(f64::min);

            let anchor = Anchor::at(launch.pad);
            let to_local = mercator_units_per_meter(launch.pad[1]) / Anchor::SCALE;
            let (first_strip, first_puff) = (strips.len() as u32, puffs.len() as u32);
            let azimuth = rockets::azimuth(launch);
            let lean = rockets::lean(t.max(0.0));
            let to_camera = look::twin::to_camera(view, at);
            let away = to_camera.length().max(1.0);
            let camera = look::camera_metres(&view.view, view.size[1]);
            // CSS pixels tall (`CAMERA_HEIGHTS` screen heights off, the screen's height is a height)
            let tall = launch.length_m * view.size[1] * look::CAMERA_HEIGHTS / away;

            let [up, along] = rockets::climb(t.max(0.0));
            // the trail from far off; the second stage's from near too
            for (pair, p) in placed.windows(2).zip(trail.windows(2)) {
                let first = p[0][0] < rockets::climb(rockets::STAGE_S)[0];
                let thick = p[1][2] * if first { 1.0 - near } else { 1.0 };
                if thick <= 0.004 {
                    continue;
                }
                let light = sunlight(sun_over([pair[1][0], pair[1][1]]), p[1][0], cloud);
                let lit = light[0];
                let alpha = 0.85 * thick * (0.12 + 0.88 * lit);
                let [r, g, b] = [0, 1, 2].map(|k| ((light[k] * 1.1).min(1.0).powf(1.0 / 2.2).max([0.16, 0.18, 0.22][k]) * alpha) as f32);
                let (metres, px) = if first { (120.0 + 0.012 * p[1][0], 2.4) } else { (160.0, 2.0) };
                // (narrow at the rocket, for whoever is beside it)
                let wide = |p: &[f64; 3]| metres.min(0.012 * (up - p[0]).hypot(along - p[1])) as f32;
                strips.push(StripInstance {
                    a: anchor.local([pair[0][0], pair[0][1]], pair[0][2]),
                    b: anchor.local([pair[1][0], pair[1][1]], pair[1][2]),
                    size: [wide(&p[0]), wide(&p[1]), px, 0.0],
                    colour: [r, g, b, alpha as f32],
                });
            }
            if flying {
                let up = sun_over(launch.pad);
                if near > 0.0 {
                    let eye = look::twin::to_camera(view, pad);
                    for p in rockets::smoke(launch, t, cx.look.wind) {
                        let [lon, lat] = rockets::place(launch, p.along);
                        let [u, v, h] = anchor.local([lon, lat], ground + p.at[2]);
                        let at = [u + (p.at[0] * to_local) as f32, v - (p.at[1] * to_local) as f32, h];
                        let off = [eye.x - f64::from(at[0]) / to_local, eye.y + f64::from(at[1]) / to_local, eye.z + ground - f64::from(h)];
                        let far = off.iter().map(|o| o * o).sum::<f64>();
                        smoke.push((far, PuffInstance {
                            at,
                            size: [p.radius as f32, 0.0],
                            kind: [(p.thick * near) as f32, (p.hot * (1.0 - 0.75 * day)) as f32, p.own as f32, 0.0],
                            light: sunlight(up, p.at[2], cloud).map(|c| c as f32),
                        }));
                    }
                    // (the furthest first: the near ones over them)
                    smoke.sort_by(|a, b| b.0.total_cmp(&a.0));
                    puffs.extend(smoke.drain(..).map(|s| s.1));
                }
            }
            // (the ship it stands on, if it is one)
            let ship = launch_pads::at(launch.pad).filter(|p| p.sails() && tall >= MODEL_PX && in_view(view, pad)).map(|p| {
                let (mesh, first, base) = (p.ship(), indices.len() as u32, vertices.len() as i32);
                let [x, y, _] = anchor.local(launch.pad, ground);
                vertices.extend(rockets::posed(&mesh, 0.0, 0.0, 1.0, [f64::from(x) / to_local, -f64::from(y) / to_local, 0.0], to_local));
                indices.extend_from_slice(&mesh.indices);
                let [r, g, b] = PAD_LIGHT;
                under.resize(vertices.len(), [ground as f32, r, g, b]);
                (first..indices.len() as u32, base)
            });
            self.drawn.push(Drawn { slot: cx.frames.push(&anchor.frame(view)), strips: first_strip..strips.len() as u32, puffs: first_puff..puffs.len() as u32, model: ship });

            // (measured from where it is: a thousand kilometres from its pad an f32 is too coarse for it)
            let anchor = Anchor::at([at[0], at[1]]);
            let to_local = mercator_units_per_meter(at[1]) / Anchor::SCALE;
            let (first_strip, first_puff) = (strips.len() as u32, puffs.len() as u32);
            let foot_local = anchor.local([at[0], at[1]], at[2]);
            if flying {
                let way = rockets::points(azimuth, lean);
                flame(launch, t, at[2] - ground, day, foot_local, [-way.x * to_local, way.y * to_local, -way.z], &mut strips, &mut puffs);
            }
            // the rocket: beyond where the map ends the same picture of it nearer
            let mut model = None;
            if tall >= MODEL_PX && t < ORBIT_S {
                let near = ((0.8 * SEEN_M).max(1.3 * camera) / away).min(1.0);
                let near = if view.is_globe() { 1.0 } else { near };
                let to = to_camera * (1.0 - near);
                let at = [f64::from(foot_local[0]) / to_local + to.x, -f64::from(foot_local[1]) / to_local + to.y, f64::from(foot_local[2]) + to.z];
                let k = self.model(launch, rockets::second(t));
                let mesh = &self.models[k].1;
                let (first, base) = (indices.len() as u32, vertices.len() as i32);
                vertices.extend(rockets::posed(mesh, azimuth, lean, near, at, to_local));
                indices.extend_from_slice(&mesh.indices);
                // (under the pad's floodlights until it has left them)
                let [r, g, b] = if at[2] - ground < 300.0 && !view.is_globe() { PAD_LIGHT } else { [0.0; 3] };
                under.resize(vertices.len(), [ground as f32, r, g, b]);
                vertices[base as usize..].iter_mut().for_each(|v| v.position[2] -= ground as f32);
                model = Some((first..indices.len() as u32, base));
            }
            self.drawn.push(Drawn { slot: cx.frames.push(&anchor.frame(view)), strips: first_strip..strips.len() as u32, puffs: first_puff..puffs.len() as u32, model });

            if t < ORBIT_S && in_view(view, at) {
                let top = [at[0], at[1], at[2] + launch.length_m * lean.cos()];
                if tall < DOT_PX && !flying {
                    marks.push(circle::Instance::at(view, [at[0], at[1]], at[2]).radius(4.5).fill(DOT).line(MARKER_LINE, 2.0));
                }
                lines.push((launch.name.replace(" | ", " · "), CODE_FACE, 13.0, CODE_COLOR, top, -34.0));
                lines.push((countdown(launch, shown, now), PLACE_FACE, 12.0, PLACE_NAME_COLOR, top, -18.0));
            }
        }
        let laid: Vec<_> = [CODE_FACE, PLACE_FACE].map(|face| lay_out(&mut self.atlas, face, lines.iter().filter(move |l| l.1 == face).map(|l| l.0.as_str()))).into_iter().collect();
        let glyphs: Vec<_> = lines
            .iter()
            .enumerate()
            .flat_map(|(k, (_, _, size, colour, at, up))| {
                let label = Label::at(view, *at, *size, *colour).with_pixel_offset([0.0, *up]);
                label.glyphs(&laid[k % 2][k / 2]).collect::<Vec<_>>()
            })
            .collect();
        self.texture.sync(cx.gpu, &mut self.atlas);
        let (device, queue) = (&cx.gpu.device, &cx.gpu.queue);
        self.marks.write(device, queue, &marks);
        self.texts.set_style(queue, &TextStyle::LABELS, &BackgroundStyle::DEFAULT, &FontSettings::LABELS, view);
        self.texts.set_glyphs(device, queue, &glyphs);
        if self.drawn.is_empty() {
            return;
        }
        self.light.prepare(cx);
        if !strips.is_empty() {
            self.strip_buffer.write(cx, &strips);
        }
        if !puffs.is_empty() {
            self.puff_buffer.write(cx, &puffs);
        }
        if !vertices.is_empty() {
            self.solid.prepare_lit(cx, cx.look.night.max(cx.look.twilight) as f32, PAD_LIGHT_REACH);
            self.ground.write(cx, &under);
            self.vertices.write::<ModelVertex>(cx, &vertices);
            let bytes: &[u8] = bytemuck::cast_slice(&indices);
            if self.indices.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
                self.indices = Some(cx.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("rockets: indices"),
                    size: bytes.len() as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            if let Some(b) = &self.indices {
                cx.gpu.queue.write_buffer(b, 0, bytes);
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if cx.pass != Pass::Map {
            return;
        }
        if self.drawn.iter().any(|d| d.model.is_some())
            && let (Some(vertices), Some(ground), Some(indices)) = (&self.vertices.buffer, &self.ground.buffer, &self.indices)
            && self.solid.bind(pass, &self.light)
        {
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_vertex_buffer(1, ground.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            for d in &self.drawn {
                let Some((of, base)) = &d.model else { continue };
                cx.bind_frame(pass, d.slot);
                pass.draw_indexed(of.clone(), *base, 0..1);
            }
        }
        for (pipeline, buffer, of) in [(&self.puffs, &self.puff_buffer, (|d| &d.puffs) as fn(&Drawn) -> &std::ops::Range<u32>), (&self.strips, &self.strip_buffer, |d| &d.strips)] {
            let Some(buffer) = &buffer.buffer else { continue };
            pass.set_pipeline(pipeline);
            self.light.bind(pass);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for d in self.drawn.iter().filter(|d| !of(d).is_empty()) {
                cx.bind_frame(pass, d.slot);
                pass.draw(0..4, of(d).clone());
            }
        }
        if self.marks.count() > 0 {
            self.dots.draw(pass, &self.dot_style, &self.marks);
        }
        if !self.texts.is_empty() {
            self.text.draw(pass, &self.texts);
        }
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.next_ms.map(|n| n.max(now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::renderer::MapRenderer;

    // midnight at the Cape
    const NET: f64 = 1_798_348_467_000.0;
    const PAD: [f64; 2] = [-80.577, 28.562];
    const SIZE: [f64; 2] = [480.0, 320.0];

    fn launch() -> Launch {
        Launch {
            name: "Falcon 9 | Test".into(),
            rocket: "Falcon 9".into(),
            net_ms: NET,
            precision: Precision::Minute,
            status: Status::Go,
            pad: PAD,
            length_m: 70.0,
            diameter_m: 3.65,
            orbit: "LEO".into(),
        }
    }

    fn view(zoom: f64, pitch: f64) -> ViewState {
        ViewState { longitude: PAD[0], latitude: PAD[1], zoom, pitch, bearing: 0.0, position: None }
    }

    fn scene(view: ViewState, launches: &[Launch]) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.sky = crate::layers::sky::Input { shown: true, weather: None, daylight: true };
        scene.launches = Input(Some(launches.into()));
        scene
    }

    #[test]
    fn the_countdown_says_what_is_known() {
        let l = launch();
        let at = |l: &Launch, s: f64| countdown(l, rockets::shown(l, NET + s * 1000.0), NET + s * 1000.0);
        assert_eq!(at(&l, -18_720.0), "Lift-off in 5 h 12 min");
        assert_eq!((at(&l, -1500.0), at(&l, -272.0), at(&l, -2.0)), ("Lift-off in 25 min".into(), "Lift-off in 4:32".into(), "Lift-off in 0:02".into()));
        assert_eq!(at(&l, 83.0), "Lifted off 1:23 ago");
        assert_eq!(at(&Launch { status: Status::Hold, ..l.clone() }, -60.0), "On hold");
        assert_eq!(at(&Launch { status: Status::Waiting, ..l.clone() }, 60.0), "Waiting for lift-off");
        assert_eq!(at(&Launch { precision: Precision::Day, ..l.clone() }, -60.0), "Launch planned");
        // a waiting rocket wakes the map when that changes, no sooner
        assert_eq!(next_change(&l, NET - 18_720_000.0), Some(NET - 18_660_000.0));
        assert_eq!((next_change(&l, NET - 272_000.0), next_change(&l, NET - 3500.0)), (Some(NET - 271_000.0), Some(NET - 3000.0)));
        assert_eq!(next_change(&Launch { precision: Precision::Day, ..l }, NET - 1000.0), None);
    }

    /// After sunset below the sun still shines on what is high up; under a grey sky not on what is low.
    #[test]
    fn the_high_trail_is_lit_after_sunset() {
        let set = (-4.0f64).to_radians().sin();
        assert_eq!(sunlight(set, 0.0, 0.0)[0], 0.0);
        assert!(sunlight(set, 60_000.0, 0.0)[0] > 0.7 && sunlight(set, 60_000.0, 1.0)[0] > 0.7);
        assert!(sunlight(0.7, 100.0, 1.0)[0] < 0.1 && sunlight(0.7, 100.0, 0.0)[2] > 0.7);
    }

    #[test]
    fn the_flame_lights_the_land_near_it() {
        let v = view(14.0, 50.0);
        let frame = ViewFrame::new(&v, SIZE, 1.0, 0.0);
        let s = scene(v, &[launch()]);
        let at = |t: f64| {
            let now = NET + t * 1000.0;
            light(&s, &frame, &look::frame_look(&s.sky, &v, SIZE, now), now)
        };
        assert_eq!(at(-60.0), None);
        let [_, _, up, bright] = at(5.0).unwrap();
        assert!(up < 0.0 && (0.7..1.2).contains(&bright), "{up} {bright}");
        assert_eq!(at(154.0), None, "between its stages");
    }

    /// It is there to click on while it stands or flies in view, and no longer once in orbit.
    #[test]
    fn it_can_be_clicked_on() {
        let v = view(15.0, 60.0);
        let at = |t: f64| {
            let mut s = scene(v, &[launch()]);
            s.local_now_ms = NET + t * 1000.0;
            picks(&s, &v, SIZE)
        };
        for t in [-600.0, 3.0] {
            let [(name, [left, top, right, bottom])] = &at(t)[..] else { panic!("one to click on") };
            assert_eq!(name, "Falcon 9 | Test");
            assert!((*left..*right).contains(&240.0) && (*top..*bottom).contains(&150.0), "{t} s: {left} {top} {right} {bottom}");
        }
        assert!(at(ORBIT_S + 10.0).is_empty());
    }

    /// The rocket, its light and its words on the map; from space its trail; nothing on the globe's far side.
    #[test]
    fn it_is_seen_from_near_and_from_space() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let mut shot = |v: ViewState, launches: &[Launch], t: f64| -> Image {
            let mut s = scene(v, launches);
            s.earth = crate::layers::earth::Input::SHOWN;
            s.local_now_ms = NET + t * 1000.0;
            render_with(&gpu, &mut renderer, &s, 1.0).expect("rendered")
        };
        let differ = |a: &Image, b: &Image| (0..a.height).flat_map(|y| (0..a.width).map(move |x| (x, y))).filter(|(x, y)| a.pixel(*x, *y).iter().zip(b.pixel(*x, *y)).any(|(p, q)| p.abs_diff(q) > 12)).count();
        for (zoom, pitch, t, least) in [(16.0, 60.0, -600.0, 400), (15.0, 60.0, 6.0, 8000), (3.0, 0.0, 400.0, 60)] {
            let n = differ(&shot(view(zoom, pitch), &[launch()], t), &shot(view(zoom, pitch), &[], t));
            assert!(n >= least, "zoom {zoom} at {t} s: {n}");
        }
        let far = ViewState { longitude: PAD[0] + 180.0, latitude: -PAD[1], ..view(2.0, 0.0) };
        assert_eq!(differ(&shot(far, &[launch()], 60.0), &shot(far, &[], 60.0)), 0);
    }
}
