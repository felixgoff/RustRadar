//! The realistic map's airfield lights: runway edge, threshold and end, centreline and touchdown
//! zone lights, approach lighting systems with their sequenced flashers, PAPI, runway end strobes,
//! taxiway centreline and edge lights and runway guard lights at every painted airport, made by
//! `scene::airfield_lights` from the same runways and taxi lines as the paint
//! ([`super::airport_paint::Input`]) and drawn as glows (`pipelines::glow`).
//!
//! **When**: on the realistic basemap with its ground shown, from zoom [`MIN_ZOOM`] (further out
//! than the paint: runway lights show from afar; the scene builder hands over the runways from
//! there on, and the taxi lines it has). The lights come on as the sky darkens (through the blue
//! hour, full at night); by day they are off, except faintly in low visibility (fog, rain:
//! [`day_weight`]), as runway and taxiway lights are switched on then. The sequenced flashers,
//! strobes and guard lights flash on their own clock and ask for frames while lit and in view
//! from [`FLASH_FRAMES_MIN_ZOOM`] ([`Flashes`], [`Layer::next_frame_ms`]); by day in clear air
//! nothing is made or drawn and the loop sleeps.
//!
//! **From far off** ([`far`]), where it is night there, each airport is one bright white light: the
//! large ones from far out over the globe, smaller ones nearer. Once its runways are long enough on
//! the screen ([`LINE_PIXELS`]) it is a line of light along each of them instead, until its own
//! lights take over ([`full_share`]).
//!
//! **Made** on the worker pool from each new input (the airports near the view change as it pans,
//! their taxi lines come in), only while the lights are on: the lights drawn stay until the new
//! ones are in.
//!
//! Drawn after the trees, so walls, trees and the ground in front of a light hide it (it tests the
//! depth without writing it), under the aircraft and labels. On the 3D terrain each light stands
//! on the ground under it (`Drape::Offset`), stood again on the worker pool when that ground
//! changes ([`OnGround`]); until then they stand as they stood.

use std::sync::Arc;

use rustradar_core::geo::sphere::distance_m;
use rustradar_core::geo::{Basemap, meters_per_pixel};
use rustradar_core::model::{Runway, TaxiLine};
use rustradar_core::num::clamp01;
use rustradar_core::sun::{local_sun, sun_direction};
use rustradar_core::weather::Conditions;
use rustradar_scene::airfield_lights::{Beam, FLASH_WHITE, Light, build};
use rustradar_scene::airport_paint::RunwayQuad;

use super::airport_models::{OnGround, tile_of};
use super::terrain::ground::Ground;
use super::{DrawCx, Drape, Init, Layer, PrepareCx};
use crate::frame::{FrameSlot, ViewFrame};
use crate::jobs::{Job, JobPoll};
use crate::look::CAMERA_HEIGHTS;
use crate::pipelines::glow::{Anchor, Glow, GlowStyle, Instance, Params, Sprites, next_flash_ms};

/// Drawn from this zoom on (an airport's runways fifty pixels long or so).
pub const MIN_ZOOM: f64 = 9.5;
/// The flashing lights ask for frames from this zoom on (closer, one flasher of the rabbit a
/// pixel or two from the next): further out they are drawn as the frames that come find them.
pub const FLASH_FRAMES_MIN_ZOOM: f64 = 12.0;
/// The flashing lights' groups ([`Flashes`]) are cells this many degrees square.
pub const FLASH_CELL_DEG: f64 = 0.05;
/// When the lights are made among the pool's jobs: after the tiles in view.
const BUILD_PRIORITY: f64 = 10.0;

/// How much of their night's light the lights show by day in the thickest weather (fog): runway
/// and taxiway lights are on in low visibility.
pub const LOW_VISIBILITY_DAY: f64 = 0.45;
/// The weather's haze near the ground (`Conditions::haze`, per metre) from which the visibility
/// counts as low (rain's, about 15 km), and at which it is at its lowest (fog's is 4.5e-3: under a
/// kilometre).
pub const LOW_VISIBILITY_HAZE: [f64; 2] = [1.5e-4, 1.5e-3];

/// An airport as [`far`] lights it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Airport {
    /// `[lon, lat]`.
    pub at: [f64; 2],
    /// Flightradar24's score: Heathrow 211 000, Malmö 8 000, an airfield a few hundred.
    pub size: f64,
}

/// The least [`Airport::size`] lit from so far off that the map is at zoom 5 there; from each zoom
/// nearer, one [`FAR_SIZE_STEP`]th of it.
pub const FAR_SIZE: f64 = 20_000.0;
pub const FAR_SIZE_STEP: f64 = 2.7;
/// The zooms the one light of an airport without known runways fades out over.
pub const FAR_FADE: [f64; 2] = [11.0, 12.5];
/// How long an airport's longest runway is on the screen, CSS pixels, as its one light turns into
/// the lines of its runways.
pub const LINE_PIXELS: [f64; 2] = [9.0, 20.0];
/// A line's lights: how far apart on the screen (at most [`LINE_LIGHTS`] a runway), how large, CSS
/// pixels, and how bright.
const LINE_STEP: f64 = 2.0;
const LINE_LIGHTS: f64 = 400.0;
const LINE_GLOW: f64 = 4.0;
const LINE_INTENSITY: f64 = 0.5;
/// Its glow on the screen, CSS pixels round: a small airport's and a large one's.
pub const FAR_PIXELS: [f64; 2] = [9.0, 20.0];
/// How far round the ground it lights, metres, which also lifts it clear of the ground near it.
const FAR_SIZE_M: f64 = 400.0;

/// The runways of an airport ([`Airport::at`]) near the view.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub at: [f64; 2],
    /// The lit runways' two ends, `[lon, lat]`.
    pub runways: Vec<[[f64; 2]; 2]>,
    /// Whether its own lights are drawn too, from [`MIN_ZOOM`] (`SceneInput::airport_paint` has it).
    pub full: bool,
}

/// The two ends of `runways` that have lights.
pub fn lit_ends(runways: &[Runway]) -> Vec<[[f64; 2]; 2]> {
    let lit = runways.iter().filter(|r| r.lighted != Some(false) && RunwayQuad::of(r).is_some());
    lit.map(|r| [0, 1].map(|i| [r.ends[i].lon, r.ends[i].lat])).collect()
}

/// How much of the airports' own lights shows at `zoom`, the lines of their runways fading.
pub fn full_share(zoom: f64) -> f64 {
    clamp01(zoom - MIN_ZOOM)
}

/// The zoom a level map shows its middle at from as far off as `at` is from the camera of `view`.
fn zoom_there(view: &ViewFrame, at: [f64; 2]) -> f64 {
    let eye = view.viewport.camera_position - view.common_centre;
    let metres = (view.common_offset(at, 0.0).as_dvec3() - eye).length() / view.viewport.distance_scales.units_per_meter[2];
    let metres_a_pixel = metres / (CAMERA_HEIGHTS * view.viewport.height);
    (meters_per_pixel(0.0, at[1]) / metres_a_pixel).log2()
}

/// The lights `airports` (the largest first), of which `fields` have their runways, are from far off
/// in `view` at `now_ms`: where, how large (CSS pixels) and how bright.
pub fn far(airports: &[Airport], fields: &[Field], view: &ViewFrame, now_ms: f64) -> Vec<([f64; 2], f64, f64)> {
    let sun = sun_direction(now_ms);
    let least = |zoom: f64| FAR_SIZE / FAR_SIZE_STEP.powf(zoom - 5.0);
    let centre = view.view;
    // (what can be in view: tilted, as far as the horizon)
    let span = (2000.0 / centre.zoom.exp2()).max(3.0);
    let near = |[lon, lat]: [f64; 2]| {
        let east = (lon - centre.longitude + 180.0).rem_euclid(360.0) - 180.0;
        (lat - centre.latitude).abs() < span && east.abs() * lat.to_radians().cos() < span
    };
    airports
        .iter()
        // (nothing in view is nearer than a zoom or so more than its middle)
        .take_while(|a| a.size >= least(centre.zoom + 2.0))
        .filter(|a| near(a.at))
        .flat_map(|a| {
            let zoom = zoom_there(view, a.at);
            // (from the sun on the horizon to the end of the blue hour)
            let dark = clamp01(-local_sun(sun, a.at[1], a.at[0])[2] / 0.12);
            let light = dark * clamp01((a.size / least(zoom)).log2());
            let mut lights = Vec::new();
            let mut one = light * (1.0 - clamp01((zoom - FAR_FADE[0]) / (FAR_FADE[1] - FAR_FADE[0])));
            if let Some(field) = fields.iter().find(|f| f.at == a.at && !f.runways.is_empty()) {
                let long = |[p, q]: &[[f64; 2]; 2]| distance_m(*p, *q) / meters_per_pixel(zoom, a.at[1]);
                let longest = field.runways.iter().map(long).fold(0.0, f64::max);
                let lines = clamp01((longest - LINE_PIXELS[0]) / (LINE_PIXELS[1] - LINE_PIXELS[0]));
                one = light * (1.0 - lines);
                let line = light * lines * if field.full { 1.0 - full_share(centre.zoom) } else { 1.0 };
                for ends in field.runways.iter().filter(|_| line > 0.01) {
                    let [p, q] = *ends;
                    let n = (long(ends) / LINE_STEP).clamp(1.0, LINE_LIGHTS).ceil();
                    // (an end across the antimeridian: the way round to it)
                    let east = (q[0] - p[0] + 180.0).rem_euclid(360.0) - 180.0;
                    lights.extend((0..=n as usize).map(|i| i as f64 / n).map(|t| ([p[0] + t * east, p[1] + t * (q[1] - p[1])], LINE_GLOW, LINE_INTENSITY * line)));
                }
            }
            if one > 0.01 {
                lights.push((a.at, FAR_PIXELS[0] + (FAR_PIXELS[1] - FAR_PIXELS[0]) * clamp01((a.size / 500.0).log10() / 2.0), 1.6 * one));
            }
            lights
        })
        .collect()
}

/// How much of the night's light the airfield lights show by day in `weather` (none: clear air):
/// none in clear air, a little in rain, [`LOW_VISIBILITY_DAY`] in fog.
pub fn day_weight(weather: Option<&Conditions>) -> f64 {
    let Some(w) = weather else { return 0.0 };
    let [a, b] = LOW_VISIBILITY_HAZE;
    let t = clamp01((w.haze - a) / (b - a));
    LOW_VISIBILITY_DAY * t * t * (3.0 - 2.0 * t)
}

/// The lights' style in `weather`: [`day_weight`] by day, full at night.
pub fn style(weather: Option<&Conditions>) -> GlowStyle {
    GlowStyle { day: day_weight(weather), night: 1.0 }
}

/// A light as a glow at `position` (an [`Anchor::local`] with the ground's height in it).
///
/// A light standing for a group (a barrette, a piece of a crossbar) glows over its spread and as
/// bright as the square root of its lights; a light of a row fades where the row runs together
/// ([`Instance::detail`]).
pub fn instance(light: &Light, position: [f32; 3]) -> Instance {
    let (size, intensity, [min, max]) = light.kind.glow();
    let size = size.max(light.spread_m + 0.5 * size);
    let intensity = intensity * f64::from(light.count.max(1)).sqrt();
    let mut i = Instance::new(position, light.colour, size, intensity).pixels(min, max).detail(light.spacing_m);
    i = match light.beam {
        Beam::AllRound => i,
        Beam::Split { alt, toward, boundary } => i.split(alt, toward, boundary),
        Beam::Papi { red, toward, tan } => i.papi(red, toward, tan),
    };
    match light.flash {
        Some(f) => i.flashing(f.period_s, f.phase, f.duty),
        None => i,
    }
}

/// The runways and lines the lights were made from.
type Built = (Arc<Vec<Runway>>, Arc<Vec<TaxiLine>>);

/// A cell's flashing lights ([`Flashes`]): their box (`[min lon, min lat, max lon, max lat]`),
/// their flashes (as their instances have them) and whether they are seen.
#[derive(Debug)]
struct FlashGroup {
    bounds: [f64; 4],
    flashes: Vec<[f64; 4]>,
    seen: bool,
}

/// The flashing lights by place, so only those in view ask for frames: a group each cell of
/// [`FLASH_CELL_DEG`].
#[derive(Debug, Default)]
pub struct Flashes {
    groups: Vec<FlashGroup>,
}

impl Flashes {
    /// The flashing ones of `lights`, by cell.
    pub fn new(lights: &[Light]) -> Self {
        let mut cells: std::collections::BTreeMap<(i64, i64), FlashGroup> = Default::default();
        for l in lights.iter().filter(|l| l.flash.is_some()) {
            let [lon, lat] = l.at;
            let key = ((lon / FLASH_CELL_DEG).floor() as i64, (lat / FLASH_CELL_DEG).floor() as i64);
            let g = cells.entry(key).or_insert(FlashGroup { bounds: [f64::MAX, f64::MAX, f64::MIN, f64::MIN], flashes: Vec::new(), seen: false });
            let b = g.bounds;
            g.bounds = [b[0].min(lon), b[1].min(lat), b[2].max(lon), b[3].max(lat)];
            g.flashes.push(instance(l, [0.0; 3]).flash.map(f64::from));
        }
        Flashes { groups: cells.into_values().collect() }
    }

    /// Marks the groups seen: within `bounds` (`[min lon, min lat, max lon, max lat]`, the view's)
    /// grown by `margin` degrees, from [`FLASH_FRAMES_MIN_ZOOM`] at `zoom`.
    pub fn see(&mut self, bounds: [f64; 4], margin: f64, zoom: f64) {
        let close = zoom >= FLASH_FRAMES_MIN_ZOOM;
        for g in &mut self.groups {
            let b = g.bounds;
            // (a box east of the antimeridian against a view's past 180°, or the other way)
            let overlaps = |shift: f64| {
                b[0] + shift <= bounds[2] + margin && b[2] + shift >= bounds[0] - margin && b[1] <= bounds[3] + margin && b[3] >= bounds[1] - margin
            };
            g.seen = close && [0.0, 360.0, -360.0].into_iter().any(overlaps);
        }
    }

    /// When a seen light next flashes on or off after `now_ms` ([`next_flash_ms`]).
    pub fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.groups.iter().filter(|g| g.seen).flat_map(|g| g.flashes.iter()).filter_map(|f| next_flash_ms(*f, now_ms)).reduce(f64::min)
    }
}

/// Lights in their places on the ground: their anchor, the steady ones and the flashing ones.
struct Placed {
    anchor: Anchor,
    steady: Vec<Instance>,
    flashing: Vec<Instance>,
    flashes: Flashes,
}

impl Placed {
    fn new(lights: &[Light], ground: &Ground) -> Self {
        let anchor = Anchor::at(lights.first().map_or([0.0; 2], |l| l.at));
        let place = |l: &Light| instance(l, anchor.local(l.at, l.height_m + ground.at(l.at)));
        Placed {
            anchor,
            steady: lights.iter().filter(|l| l.flash.is_none()).map(place).collect(),
            flashing: lights.iter().filter(|l| l.flash.is_some()).map(place).collect(),
            flashes: Flashes::new(lights),
        }
    }
}

/// The lights: the glow pipeline, the steady lights and the flashing ones (each set with its own
/// clock and frames), the lights of the last input.
pub struct AirfieldLights {
    glow: Glow,
    steady: Sprites,
    flashing: Sprites,
    /// The airports far off, and their frame.
    far: Sprites,
    far_slot: Option<FrameSlot>,
    anchor: Anchor,
    lights: Arc<Vec<Light>>,
    /// What `lights` were made from.
    built: Option<Built>,
    /// The lights being made on the pool, and from what.
    building: Option<(Built, Job<Vec<Light>>)>,
    flashes: Flashes,
    /// `lights` standing on the ground.
    standing: OnGround<Placed>,
    slot: Option<FrameSlot>,
}

impl AirfieldLights {
    /// With a glow pipeline of its own (tests).
    pub fn new(init: &Init<'_>) -> Self {
        Self::with_glow(init, Glow::new(init, "airfield lights"))
    }

    /// Drawing its lights with `glow` (shared with the street lamps).
    pub fn with_glow(init: &Init<'_>, glow: Glow) -> Self {
        let device = &init.gpu.device;

        AirfieldLights {
            steady: Sprites::new(device, &glow, "airfield lights"),
            flashing: Sprites::new(device, &glow, "airfield flashers"),
            far: Sprites::new(device, &glow, "far airports"),
            far_slot: None,
            glow,
            anchor: Anchor::at([0.0, 0.0]),
            lights: Arc::default(),
            built: None,
            building: None,
            flashes: Flashes::default(),
            standing: OnGround::new([]),
            slot: None,
        }
    }
}

impl AirfieldLights {
    fn prepare_far(&mut self, cx: &mut PrepareCx<'_>) {
        let scene = cx.scene;
        self.far_slot = None;
        if !scene.ground.shown || scene.basemap != Basemap::Realistic || !scene.sky.daylight {
            return;
        }
        let lights = far(&scene.airports, &scene.airfields, cx.view, scene.local_now_ms);
        if lights.is_empty() {
            return;
        }
        let anchor = Anchor::at([cx.view.view.longitude, cx.view.view.latitude]);
        let instances: Vec<Instance> = lights
            .iter()
            .map(|&(at, pixels, light)| Instance::new(anchor.local(at, scene.stands_on.at(at)), FLASH_WHITE, FAR_SIZE_M, light).pixels(pixels, pixels))
            .collect();
        self.far.write(&cx.gpu.device, &cx.gpu.queue, &instances);
        // (each has its own night; the haze would hide them from any distance, so only thick weather does)
        let gain = 1.0 - day_weight(scene.sky.weather.as_ref()) / LOW_VISIBILITY_DAY;
        self.far.set_params(&cx.gpu.queue, &Params { gain: gain as f32, ..bytemuck::Zeroable::zeroed() });
        self.far_slot = Some(cx.frames.push(&anchor.frame(cx.view)));
    }
}

impl Layer for AirfieldLights {
    fn name(&self) -> &'static str {
        "airfield-lights"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.prepare_far(cx);
        let scene = cx.scene;
        let input = &scene.airport_paint;
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && scene.view.zoom >= MIN_ZOOM && !input.runways.is_empty();
        let style = style(scene.sky.weather.as_ref());
        // (off, or out by day: nothing made, uploaded or drawn, and nothing waited for: a build
        // under way is dropped, so the map is not pending all day)
        if !shown || style.gain(&cx.look) <= 0.0 {
            self.slot = None;
            self.building = None;
            return;
        }
        let same = |(r, t): &Built| Arc::ptr_eq(r, &input.runways) && Arc::ptr_eq(t, &input.taxi_lines);
        let fresh = self.built.as_ref().is_some_and(same);
        if !fresh && !self.building.as_ref().is_some_and(|(from, _)| same(from)) {
            let (runways, lines) = (input.runways.clone(), input.taxi_lines.clone());
            let job = cx.tiles.pool.spawn(BUILD_PRIORITY, move |_| build(&runways, &lines));
            self.building = Some(((input.runways.clone(), input.taxi_lines.clone()), job));
        }
        if let Some((from, job)) = &mut self.building {
            let made = match job.poll() {
                JobPoll::Pending => None,
                JobPoll::Done(lights) => Some(lights),
                // (a build that failed is not tried again for the same input)
                JobPoll::Cancelled | JobPoll::Lost => Some(Vec::new()),
            };
            if let Some(lights) = made {
                self.built = Some(from.clone());
                self.building = None;
                self.standing = OnGround::new(lights.iter().map(|l| tile_of(l.at)));
                self.lights = Arc::new(lights);
            }
        }
        if self.built.is_none() {
            self.slot = None;
            return;
        }
        // (standing on the 3D terrain's ground, again when that changes under them)
        let lights = self.lights.clone();
        if let Some(placed) = self.standing.stand(&cx.tiles.pool, &scene.stands_on, move |ground| Placed::new(&lights, ground)) {
            self.steady.write(&cx.gpu.device, &cx.gpu.queue, &placed.steady);
            self.flashing.write(&cx.gpu.device, &cx.gpu.queue, &placed.flashing);
            self.anchor = placed.anchor;
            self.flashes = placed.flashes;
        }
        let params = Params::new(&cx.look, cx.local_now_ms, &style);
        let params = Params { gain: params.gain * full_share(scene.view.zoom) as f32, ..params };
        self.steady.set_params(&cx.gpu.queue, &params);
        self.flashing.set_params(&cx.gpu.queue, &params);
        self.flashes.see(cx.view.viewport.bounds(0.0), 0.01, scene.view.zoom);
        self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
    }

    fn pending(&self) -> bool {
        self.building.is_some() || (self.slot.is_some() && self.standing.pending())
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !cx.pass.draws(self.drape()) {
            return;
        }
        if let Some(slot) = self.far_slot {
            self.far.draw(pass, &self.glow, cx, slot);
        }
        let Some(slot) = self.slot else { return };
        self.steady.draw(pass, &self.glow, cx, slot);
        self.flashing.draw(pass, &self.glow, cx, slot);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.slot?;
        // (none while the flashers are out: `Sprites::next_frame_ms`)
        self.flashing.next_frame_ms(now_ms)?;
        self.flashes.next_frame_ms(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use glam::DVec3;
    use rustradar_core::model::{RunwayEnd, TaxiKind};
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::airfield_lights::Kind;
    use rustradar_scene::camera::{ViewState, world_to_lng_lat};

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::DirTiles;
    use crate::layers::{airport_paint, earth, ground, sky};
    use crate::pipelines::glow::twin;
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

    fn end(ident: &str, lat: f64, lon: f64) -> RunwayEnd {
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0, lights: None }
    }

    /// Arlanda's three runways as OurAirports has them.
    fn essa() -> Vec<Runway> {
        let r = |a: RunwayEnd, b: RunwayEnd, ft: f64| Runway { length_ft: Some(ft), width_ft: Some(148.0), surface: "ASP".into(), ends: [a, b], lighted: Some(true) };
        vec![
            r(end("01L", 59.637298583984375, 17.91320037841797), end("19R", 59.66640090942383, 17.923799514770508), 10830.0),
            r(end("01R", 59.626399993896484, 17.950700759887695), end("19L", 59.64849853515625, 17.95870018005371), 8201.0),
            r(end("08", 59.65840148925781, 17.936100006103516), end("26", 59.66389846801758, 17.97920036315918), 8202.0),
        ]
    }

    /// A point `along` metres from 01L's end and `right` of its centreline.
    fn on_01l(along: f64, right: f64) -> [f64; 2] {
        let q = RunwayQuad::of(&essa()[0]).expect("paved");
        world_to_lng_lat((q.ends[0] + q.along * along + q.right * right).to_array())
    }

    /// Two taxiways into 01L from the east, one along it.
    fn taxi_lines() -> Vec<TaxiLine> {
        let line = |pts: &[(f64, f64)]| TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: pts.iter().map(|&(a, r)| on_01l(a, r)).collect() };
        vec![line(&[(150.0, 0.0), (150.0, 120.0), (300.0, 180.0)]), line(&[(300.0, 180.0), (1500.0, 180.0), (1650.0, 0.0)]), line(&[(900.0, 180.0), (950.0, 0.0)])]
    }

    fn scene(view: ViewState, now: f64) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene.post.bloom = true;
        scene.airport_paint = airport_paint::Input { runways: Arc::new(essa()), taxi_lines: Arc::new(taxi_lines()) };
        scene
    }

    /// The shot (the runways painted, and lit or the lights' layer left out) and the next frame the
    /// map asks for.
    fn shot(view: ViewState, now: f64, lit: bool, name: &str) -> Option<(Image, Option<f64>)> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        if !lit {
            renderer.remove_layer("airfield-lights");
        }
        let image = render_with(&gpu, &mut renderer, &scene(view, now), 1.0).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        Some((image, renderer.next_frame_ms(now)))
    }

    /// From far out only large airports are lit, and only where it is night; nearer a small one is
    /// too; over an airport its own lights are enough.
    #[test]
    fn airports_far_off_are_lit_by_size_and_night() {
        let airports = [Airport { at: [17.9186, 59.6519], size: 82_895.0 }, Airport { at: [13.37, 55.53], size: 8_134.0 }, Airport { at: [14.73, 56.93], size: 181.0 }];
        let lit = |zoom: f64, [longitude, latitude]: [f64; 2], pitch: f64, now: f64| {
            let view = ViewFrame::new(&ViewState { latitude, longitude, zoom, pitch, bearing: 0.0, position: None }, SIZE, 1.0, 0.0);
            far(&airports, &[], &view, now).into_iter().map(|(at, ..)| at).collect::<Vec<_>>()
        };
        let [arlanda, malmo, small] = airports.map(|a| a.at);
        assert_eq!(lit(5.0, malmo, 0.0, NIGHT), [arlanda]);
        assert_eq!(lit(7.5, malmo, 0.0, NIGHT), [arlanda, malmo]);
        assert!(!lit(8.0, small, 0.0, NIGHT).contains(&small) && lit(11.0, small, 0.0, NIGHT).contains(&small));
        assert_eq!(lit(13.5, arlanda, 0.0, NIGHT), [[0.0; 2]; 0]);
        // (25 km south of it, looking north)
        assert_eq!(lit(13.5, [17.92, 59.43], 70.0, NIGHT), [arlanda]);
        assert_eq!(lit(5.0, malmo, 0.0, NOON), [[0.0; 2]; 0]);
    }

    /// Nearer, an airport's one light becomes a line along each runway, which gives way to its own
    /// lights; where those are not drawn the lines stay.
    #[test]
    fn one_light_becomes_the_lines_of_the_runways() {
        let airport = Airport { at: [17.9186, 59.6519], size: 82_895.0 };
        let lit = |zoom: f64, full: bool| {
            let view = ViewFrame::new(&ViewState { latitude: airport.at[1], longitude: airport.at[0], zoom, pitch: 0.0, bearing: 0.0, position: None }, SIZE, 1.0, 0.0);
            let lights = far(&[airport], &[Field { at: airport.at, runways: lit_ends(&essa()), full }], &view, NIGHT);
            (lights.iter().filter(|l| l.0 == airport.at).count(), lights.iter().filter(|l| l.0 != airport.at).count())
        };
        assert_eq!(lit(6.0, true), (1, 0));
        assert_eq!(lit(9.4, true).0, 0);
        assert!(lit(9.4, true).1 > 30);
        assert_eq!(lit(11.0, true), (0, 0));
        assert!(lit(11.0, false).1 > 100);
        assert!(lit_ends(&[Runway { lighted: Some(false), ..essa().remove(0) }]).is_empty());
    }

    /// Only the flashing lights in view ask for frames, from `FLASH_FRAMES_MIN_ZOOM`: Arlanda's
    /// over Arlanda, none over Stockholm or from further out; a group just past the antimeridian
    /// from a view across it.
    #[test]
    fn only_flashers_in_view_ask_for_frames() {
        let lights = build(&essa(), &taxi_lines());
        let mut flashes = Flashes::new(&lights);
        let arlanda = [17.88, 59.62, 17.99, 59.68];
        flashes.see(arlanda, 0.01, 14.0);
        let next = flashes.next_frame_ms(NIGHT);
        assert!(next.is_some_and(|t| t > NIGHT && t < NIGHT + 1300.0), "{next:?}");
        flashes.see([18.0, 59.30, 18.12, 59.36], 0.01, 14.0);
        assert_eq!(flashes.next_frame_ms(NIGHT), None, "Stockholm");
        flashes.see(arlanda, 0.01, FLASH_FRAMES_MIN_ZOOM - 0.5);
        assert_eq!(flashes.next_frame_ms(NIGHT), None, "far out");
        let guard = rustradar_scene::airfield_lights::Light::one(Kind::Guard, [-179.99, 52.0], 0.6, [255, 190, 60], Beam::AllRound, lights.iter().find_map(|l| l.flash));
        let mut past = Flashes::new(&[guard]);
        past.see([179.9, 51.9, 180.1, 52.1], 0.01, 14.0);
        assert!(past.next_frame_ms(NIGHT).is_some());
        past.see([170.0, 51.9, 171.0, 52.1], 0.01, 14.0);
        assert_eq!(past.next_frame_ms(NIGHT), None);
    }

    /// The lights are made on the pool; one being made when they go out (dawn) is dropped, so the
    /// map does not wait for it all day.
    #[test]
    fn a_build_under_way_is_not_waited_for_by_day() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        let v4 = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 13.5, pitch: 45.0, bearing: 30.0, position: None };
        renderer.update(scene(v4, NIGHT));
        renderer.prepare(&gpu, NIGHT);
        assert!(renderer.pending_layers().contains(&"airfield-lights"), "{:?}", renderer.pending_layers());
        renderer.update(scene(v4, NOON));
        renderer.prepare(&gpu, NOON);
        assert!(!renderer.pending_layers().contains(&"airfield-lights"), "{:?}", renderer.pending_layers());
    }

    /// In clear air the lights are off by day; in fog they show faintly.
    #[test]
    fn by_day_the_lights_are_on_only_in_low_visibility() {
        let view = ViewState { latitude: 59.65, longitude: 17.92, zoom: 14.0, pitch: 45.0, bearing: 0.0, position: None };
        let look = |weather, now| crate::look::frame_look(&sky::Input { shown: true, weather: Some(weather), daylight: true }, &view, SIZE, now);
        for clear in [PRESETS.sunny, PRESETS.cloudy] {
            assert_eq!(day_weight(Some(&clear)), 0.0);
            assert_eq!(style(Some(&clear)).gain(&look(clear, NOON)), 0.0);
        }
        assert_eq!(day_weight(None), 0.0);
        assert_eq!(day_weight(Some(&PRESETS.fog)), LOW_VISIBILITY_DAY);
        assert!((style(Some(&PRESETS.fog)).gain(&look(PRESETS.fog, NOON)) - LOW_VISIBILITY_DAY).abs() < 1e-12);
        let rain = day_weight(Some(&PRESETS.rain));
        assert!(rain > 0.0 && rain < 0.1 * LOW_VISIBILITY_DAY, "{rain}");
        assert_eq!(style(Some(&PRESETS.sunny)).gain(&look(PRESETS.sunny, NIGHT)), 1.0);
    }

    /// 01L's PAPI as glows, seen from its approach on a 3° path: two white and two red; from 6°
    /// all white, from 1.5° all red.
    #[test]
    fn papi_glows_read_the_glide_path() {
        let lights = build(&essa()[..1], &[]);
        let q = RunwayQuad::of(&essa()[0]).expect("paved");
        let dir = (q.ends[1] - q.ends[0]).normalize();
        let papi: Vec<Instance> = lights
            .iter()
            .filter(|l| l.kind == Kind::Papi)
            .filter(|l| {
                let p = glam::DVec2::from(rustradar_scene::camera::lng_lat_to_world(l.at)) - q.ends[0];
                p.dot(dir) / q.along.length() < 1000.0
            })
            .map(|l| instance(l, [0.0; 3]))
            .collect();
        assert_eq!(papi.len(), 4);
        // from 3 km out along the approach (south-south-west) at `deg` up
        let whites = |deg: f64| {
            let r = deg.to_radians();
            let to_camera = DVec3::new(-dir.x * r.cos(), -dir.y * r.cos(), r.sin());
            papi.iter()
                .filter(|i| {
                    let f = |c: [u8; 4]| [0, 1, 2].map(|k| f64::from(c[k]) / 255.0);
                    let (seen, shown) = twin::seen(f(i.colour), f(i.alt), i.beam.map(f64::from), to_camera);
                    assert!(shown > 0.99);
                    seen[1] > 0.5
                })
                .count()
        };
        assert_eq!(whites(3.0), 2);
        assert_eq!(whites(6.0), 4);
        assert_eq!(whites(1.5), 0);
    }

    /// Arlanda at night (V4, tilted): the runways' and taxiways' lights shine, a threshold bar
    /// green, and the guard lights flash (the map asks for a frame); at noon in clear air nothing
    /// of them is drawn and the map sleeps: the picture is the one without them, byte for byte.
    #[test]
    fn essa_lights_shine_at_night_and_are_off_by_day() {
        let v4 = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 13.5, pitch: 45.0, bearing: 30.0, position: None };
        let lights = build(&essa(), &taxi_lines());
        let flashing = lights.iter().filter(|l| l.flash.is_some()).count();
        // (a barrette is one glow since b3's review: count the lights the glows stand for)
        let represented: u32 = lights.iter().map(|l| l.count).sum();
        assert!(represented > 1500 && lights.len() > 1000 && flashing >= 4, "{represented} in {} {flashing}", lights.len());
        let Some((night, next)) = shot(v4, NIGHT, true, "b3-airfield-lights-essa-v4-night.png") else { return };
        let (dark, _) = shot(v4, NIGHT, false, "b3-airfield-lights-essa-v4-night-before.png").expect("a GPU");
        eprintln!("{} lights, {flashing} flashing, next frame {next:?}", lights.len());
        assert!(next.is_some_and(|t| t > NIGHT && t < NIGHT + 1300.0), "{next:?}");
        let bright = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[0].max(p[1]).max(p[2]) > 200).count();
        let green = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[1] > 100 && i32::from(p[1]) > i32::from(p[0]) + 40 && i32::from(p[1]) > i32::from(p[2]) + 10).count();
        let (b, b0) = (bright(&night), bright(&dark));
        eprintln!("bright pixels {b0} -> {b}, green {} -> {}", green(&dark), green(&night));
        // (b3's review: a barrette one glow, far centrelines faded, a runway white from above; the
        // lights are fine dotted lines now, not blobs, so fewer pixels are bright than the 1000
        // this asked for at first)
        assert!(b > b0 + 500, "{b0} -> {b}");
        assert!(green(&night) > green(&dark) + 30);
        // by day
        let (day, next) = shot(v4, NOON, true, "b3-airfield-lights-essa-v4-day.png").expect("a GPU");
        let (plain, _) = shot(v4, NOON, false, "b3-airfield-lights-essa-v4-day-before.png").expect("a GPU");
        assert_eq!(next, None);
        assert!(day.rgba == plain.rgba, "the day's picture is the one without lights");
    }

    /// Shots to look at: along 01L from its approach at night, low (the approach lights, the
    /// threshold, the centreline's colours) and close over the taxiways.
    #[test]
    fn essa_night_shots() {
        let [lon, lat] = on_01l(-300.0, 0.0);
        let approach = ViewState { latitude: lat, longitude: lon, zoom: 16.0, pitch: 72.0, bearing: 10.4, position: None };
        let Some(_) = shot(approach, NIGHT, true, "b3-airfield-lights-essa-approach.png") else { return };
        let [lon, lat] = on_01l(700.0, 120.0);
        let taxi = ViewState { latitude: lat, longitude: lon, zoom: 16.5, pitch: 50.0, bearing: 10.4, position: None };
        shot(taxi, NIGHT, true, "b3-airfield-lights-essa-taxi.png");
    }
}
