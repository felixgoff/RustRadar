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
//! strobes and guard lights flash on their own clock and ask for frames while lit
//! ([`Layer::next_frame_ms`]); by day in clear air nothing is drawn and the loop sleeps.
//!
//! Drawn after the trees, so walls, trees and the ground in front of a light hide it (it tests the
//! depth without writing it), under the aircraft and labels. On the 3D terrain each light stands
//! on the ground under it (`Drape::Offset`), stood again when that ground changes.

use std::sync::Arc;

use rustradar_core::geo::Basemap;
use rustradar_core::model::{Runway, TaxiLine};
use rustradar_core::num::clamp01;
use rustradar_core::weather::Conditions;
use rustradar_scene::airfield_lights::{Beam, Light, build};

use super::{DrawCx, Drape, Init, Layer, PrepareCx};
use crate::frame::FrameSlot;
use crate::pipelines::glow::{Anchor, Glow, GlowStyle, Instance, Params, Sprites};

/// Drawn from this zoom on (an airport's runways a hundred pixels long or so).
pub const MIN_ZOOM: f64 = 11.0;

/// How much of their night's light the lights show by day in the thickest weather (fog): runway
/// and taxiway lights are on in low visibility.
pub const LOW_VISIBILITY_DAY: f64 = 0.45;
/// The weather's haze near the ground (`Conditions::haze`, per metre) from which the visibility
/// counts as low (rain's, about 15 km), and at which it is at its lowest (fog's is 4.5e-3: under a
/// kilometre).
pub const LOW_VISIBILITY_HAZE: [f64; 2] = [1.5e-4, 1.5e-3];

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
pub fn instance(light: &Light, position: [f32; 3]) -> Instance {
    let (size, intensity, [min, max]) = light.kind.glow();
    let mut i = Instance::new(position, light.colour, size, intensity).pixels(min, max);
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

/// The lights: the glow pipeline, the steady lights and the flashing ones (each set with its own
/// clock and frames), the lights of the last input.
pub struct AirfieldLights {
    glow: Glow,
    steady: Sprites,
    flashing: Sprites,
    anchor: Anchor,
    lights: Vec<Light>,
    built: Option<Built>,
    /// The ground the instances stand on ([`super::terrain::ground::Ground::version`]).
    stood_on: Option<u64>,
    slot: Option<FrameSlot>,
}

impl AirfieldLights {
    pub fn new(init: &Init<'_>) -> Self {
        let glow = Glow::new(init, "airfield lights");
        let device = &init.gpu.device;
        AirfieldLights {
            steady: Sprites::new(device, &glow, "airfield lights"),
            flashing: Sprites::new(device, &glow, "airfield flashers"),
            glow,
            anchor: Anchor::at([0.0, 0.0]),
            lights: Vec::new(),
            built: None,
            stood_on: None,
            slot: None,
        }
    }
}

impl Layer for AirfieldLights {
    fn name(&self) -> &'static str {
        "airfield-lights"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let scene = cx.scene;
        let input = &scene.airport_paint;
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && scene.view.zoom >= MIN_ZOOM && !input.runways.is_empty();
        if !shown {
            self.slot = None;
            return;
        }
        let fresh = self.built.as_ref().is_some_and(|(r, t)| Arc::ptr_eq(r, &input.runways) && Arc::ptr_eq(t, &input.taxi_lines));
        if !fresh {
            self.lights = build(&input.runways, &input.taxi_lines);
            if let Some(first) = self.lights.first() {
                self.anchor = Anchor::at(first.at);
            }
            self.built = Some((input.runways.clone(), input.taxi_lines.clone()));
            self.stood_on = None;
        }
        // (standing on the 3D terrain's ground, again when that changes)
        let ground = &scene.stands_on;
        if self.stood_on != Some(ground.version()) {
            let place = |l: &Light| instance(l, self.anchor.local(l.at, l.height_m + ground.at(l.at)));
            let steady: Vec<Instance> = self.lights.iter().filter(|l| l.flash.is_none()).map(place).collect();
            let flashing: Vec<Instance> = self.lights.iter().filter(|l| l.flash.is_some()).map(place).collect();
            self.steady.write(&cx.gpu.device, &cx.gpu.queue, &steady);
            self.flashing.write(&cx.gpu.device, &cx.gpu.queue, &flashing);
            self.stood_on = Some(ground.version());
        }
        let params = Params::new(&cx.look, cx.local_now_ms, &style(scene.sky.weather.as_ref()));
        self.steady.set_params(&cx.gpu.queue, &params);
        self.flashing.set_params(&cx.gpu.queue, &params);
        self.slot = Some(cx.frames.push(&self.anchor.frame(cx.view)));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if !cx.pass.draws(self.drape()) {
            return;
        }
        self.steady.draw(pass, &self.glow, cx, slot);
        self.flashing.draw(pass, &self.glow, cx, slot);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.slot?;
        self.flashing.next_frame_ms(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use glam::DVec3;
    use rustradar_core::model::{RunwayEnd, TaxiKind};
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::airfield_lights::Kind;
    use rustradar_scene::airport_paint::RunwayQuad;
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
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0 }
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
        assert!(lights.len() > 1500 && flashing >= 4, "{} {flashing}", lights.len());
        let Some((night, next)) = shot(v4, NIGHT, true, "b3-airfield-lights-essa-v4-night.png") else { return };
        let (dark, _) = shot(v4, NIGHT, false, "b3-airfield-lights-essa-v4-night-before.png").expect("a GPU");
        eprintln!("{} lights, {flashing} flashing, next frame {next:?}", lights.len());
        assert!(next.is_some_and(|t| t > NIGHT && t < NIGHT + 1300.0), "{next:?}");
        let bright = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[0].max(p[1]).max(p[2]) > 200).count();
        let green = |img: &Image| img.rgba.chunks_exact(4).filter(|p| p[1] > 100 && i32::from(p[1]) > i32::from(p[0]) + 40 && i32::from(p[1]) > i32::from(p[2]) + 10).count();
        let (b, b0) = (bright(&night), bright(&dark));
        eprintln!("bright pixels {b0} -> {b}, green {} -> {}", green(&dark), green(&night));
        assert!(b > b0 + 1000, "{b0} -> {b}");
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
