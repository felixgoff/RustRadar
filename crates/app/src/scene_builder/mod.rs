//! The scene refresh (plan 1.4.9, 2.2 step 4): the state turned into a [`SceneInput`], one builder
//! per kind, and how often that happens ([`Pacer`], [`SceneBuilder::waits`], doc 01 §2.6).
//!
//! [`SceneBuilder::build`] makes the scene common to all layers (view, canvas, map scale, basemap,
//! clocks, the earth) and hands it to each builder in turn; [`SceneBuilder::step`] makes only what
//! moves in it again: the vehicles with their labels, rings, routes and trail. Builders read the
//! state and fill their layers' inputs; each keeps what it needs between refreshes in its own
//! struct. They start as stubs that add nothing:
//!
//! | Builder | Fills | Item |
//! |---|---|---|
//! | [`base`] | the vector map (dark basemap), the night, the place labels, the plain buildings | B2, B4, B5, B7 |
//! | [`aircraft`] | aircraft icons, meshes, shadows, labels and their pick records | A3 |
//! | [`flight`] | the selected flight's trail, route, markers and ring | A8 |
//! | [`trains`] | train icons, cars, the selected train's route | T2, T6 |
//! | [`ships`] | ship icons, models, the selection | H2, H4 |
//! | [`radar`] | the weather radar | W5 |
//! | [`realistic`] | the realistic map's ground, buildings, trees, sky | stage 8 |
//! | [`airfields`] | the realistic map's painted runways and taxiways | — |

pub mod aircraft;
pub mod airfields;
pub mod base;
pub mod flight;
pub mod radar;
pub mod realistic;
pub mod ships;
pub mod trains;

use std::collections::HashMap;

use rustradar_core::geo::{effective_exaggeration, elevation, meters_per_pixel};
use rustradar_core::motion::aircraft::Pose;
use rustradar_core::sun::{local_sun, shadow_opacity, sun_direction};
use rustradar_map::layers::{earth, rail};
use rustradar_map::renderer::map_scale;
use rustradar_map::SceneInput;
use rustradar_scene::camera::{ViewState, Viewport};

use crate::state::{AppState, Clocks};

/// How long the scene may go unrefreshed while the camera moves (doc 01 §2.6, G:3232-3243): every
/// frame when it is locked on a vehicle (and no move of the app's runs) close in, else by zoom;
/// motion is invisible zoomed out.
pub fn refresh_interval_ms(zoom: f64, locked: bool) -> f64 {
    if locked && zoom > 7.0 {
        0.0
    } else if zoom > 7.0 {
        50.0
    } else if zoom > 4.0 {
        150.0
    } else {
        500.0
    }
}

/// How long the scene goes unrefreshed at most while the camera rests, ms (far out the interval of
/// [`refresh_interval_ms`] is longer still).
const STILL_MS: f64 = 250.0;
/// How far a vehicle may go on the screen between two refreshes before its steps show, px.
const STEP_PX: f64 = 0.5;
/// Metres per degree of latitude.
const M_PER_DEG: f64 = 111_320.0;

/// How long the scene may wait for its next refresh, ms ([`SceneBuilder::waits`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waits {
    /// The whole of it.
    pub whole: f64,
    /// What moves in it.
    pub vehicles: f64,
}

/// What a refresh makes again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Everything ([`SceneBuilder::build`]).
    Whole,
    /// What moves ([`SceneBuilder::step`]).
    Vehicles,
}

/// When the scene is refreshed: after its [`Waits`], and whole at once when forced (a change of
/// settings, selection, hover or data, a finished tile).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pacer {
    /// When the whole scene was last made (local ms).
    whole_at: f64,
    /// When what moves in it last was.
    vehicles_at: f64,
    forced: bool,
}

impl Pacer {
    /// Rebuild at the next frame whatever the waits.
    pub fn force(&mut self) {
        self.forced = true;
    }

    /// What to refresh in the frame at `now_ms` (`loop(t)`), if anything, and takes the refresh.
    pub fn due(&mut self, now_ms: f64, waits: Waits) -> Option<Refresh> {
        let [whole, step] = [self.whole_at + waits.whole, self.vehicles_at + waits.vehicles];
        // (a step that the whole would follow before the next step is made whole)
        if std::mem::take(&mut self.forced) || now_ms >= whole || (now_ms >= step && now_ms + waits.vehicles > whole) {
            (self.whole_at, self.vehicles_at) = (now_ms, now_ms);
            return Some(Refresh::Whole);
        }
        (now_ms >= step).then(|| {
            self.vehicles_at = now_ms;
            Refresh::Vehicles
        })
    }

    /// When the next refresh is due (local ms): the event loop sleeps until then when nothing else
    /// needs a frame.
    pub fn next_due_ms(&self, waits: Waits) -> f64 {
        if self.forced { f64::NEG_INFINITY } else { (self.whole_at + waits.whole).min(self.vehicles_at + waits.vehicles) }
    }
}

/// How fast the vehicles go on the screen, seen from one refresh to the next.
#[derive(Debug, Default)]
struct Pace {
    /// The last refresh's local clock, ms.
    at_ms: f64,
    /// Where it drew each aircraft's nose and shadow, `[lon, lat, metres]`.
    aircraft: HashMap<u32, [[f64; 3]; 2]>,
    /// Where it drew the trains, then the ships, in the order of these lists (their generations),
    /// and how strongly (a train fades on its way to a place far off).
    listed: ([u64; 2], Vec<([f64; 3], u8)>),
    /// How long until the fastest of them has gone [`STEP_PX`], ms.
    step_ms: f64,
}

/// The builders, each with what it keeps between refreshes.
#[derive(Debug, Default)]
pub struct SceneBuilder {
    pub base: base::Base,
    pub aircraft: aircraft::Aircraft,
    pub flight: flight::Flight,
    pub trains: trains::Trains,
    pub ships: ships::Ships,
    pub radar: radar::Radar,
    pub realistic: realistic::Realistic,
    pub airfields: airfields::Airfields,
    /// The ship hovered in the ships list as last handed to [`ships::Ships::hovered`] (U15).
    ship_list_hover: Option<u64>,
    /// The last whole scene before its vehicles were put in: what [`Self::step`] puts them in again.
    still: Option<SceneInput>,
    pace: Pace,
}

impl SceneBuilder {
    /// The scene of `state` now: the camera's view on its canvas, the basemap, the map scale for a
    /// display of `scale_factor`, the frame's clocks, the earth; then every builder's layers.
    /// `state` is mutable for the aircraft: posing a flight feeds the motion model.
    pub fn build(&mut self, state: &mut AppState, clocks: Clocks, scale_factor: f64) -> SceneInput {
        let basemap = state.basemap();
        let mut scene = SceneInput::new(state.controller.view(), state.controller.size(), map_scale(basemap, scale_factor), basemap);
        scene.local_now_ms = clocks.local_ms;
        scene.feed_now_ms = clocks.feed_ms;
        // the sphere on the globe and the land rectangle on the dark map (doc 01 §5.4–5.5); each
        // layer works out from the view and the basemap whether it draws
        scene.earth = earth::Input::SHOWN;
        self.realistic.build(state, &mut scene);
        self.airfields.build(state, &mut scene);
        self.base.build(state, &mut scene);
        // the rail map (T4; G:2679) on every basemap, coloured by speed unless it shows the blocks
        let settings = &state.persisted.settings;
        scene.rail = rail::Input { shown: settings.rail_map, speeds: rustradar_scene::rail::rail_speeds(settings.rail_map, settings.rail_shows) };
        // the shaded relief (R12; G:2649-2671): always on realistic, on dark and satellite with the
        // *terrain* setting; the layer works out the basemap's rule
        scene.hillshade = rustradar_map::layers::hillshade::Input { shown: true, terrain: settings.terrain };
        // the 3D terrain (Z1, Z2; G:2639-2645, `relief = terrain`): on every basemap and both
        // projections, the flat layers draped over it; from far out the flat map alone
        let relief = rustradar_map::layers::terrain::rise(&scene.view, scene.size[1]) > 0.0;
        scene.terrain = rustradar_map::layers::terrain::Input { shown: settings.terrain && relief };
        self.radar.build(state, &mut scene);
        self.still = Some(scene);
        self.flight.made = None;
        self.step(state, clocks)
    }

    /// The last [`Self::build`]'s scene as the camera sees it now, with only what moves made again:
    /// the vehicles and what goes with them. `state` is mutable as there.
    pub fn step(&mut self, state: &mut AppState, clocks: Clocks) -> SceneInput {
        let mut scene = self.still.clone().expect("a whole scene is built first");
        (scene.view, scene.size) = (state.controller.view(), state.controller.size());
        (scene.local_now_ms, scene.feed_now_ms) = (clocks.local_ms, clocks.feed_ms);
        // the ship hovered in the ships list while ships are the focus (U15), handed over when it
        // changes
        let list_hover = state.hovered_ship.filter(|_| state.persisted.settings.mode == rustradar_core::settings::Mode::Ships);
        if list_hover != self.ship_list_hover {
            self.ship_list_hover = list_hover;
            self.ships.hovered = list_hover;
        }
        self.ships.build(state, &mut scene);
        // the train hovered in the trains list while trains are the focus, none once they are not
        // (U14)
        if state.persisted.settings.mode == rustradar_core::settings::Mode::Trains {
            self.trains.hovered = state.hovered_train.clone();
        } else if state.hovered_train.is_some() {
            self.trains.hovered = None;
        }
        self.trains.build(state, &mut scene);
        // the signal blocks (T5) see this refresh's trains as drawn (G:2733-2735)
        let on_map: Vec<&rustradar_core::model::Train> = state.trains.on_map().iter().collect();
        state.blocks.build(&state.persisted.settings, &on_map, self.trains.builder().drawn(), &mut scene);
        // dev mode: the reports each train is drawn from (T9; G:2741, `import.meta.env.DEV`)
        if state.dev_mode() {
            let now_ms = scene.local_now_ms.floor() as i64;
            scene.trains.sightings = rustradar_map::layers::sightings::Input::of(&on_map, state.trains.selected(), self.trains.builder().drawn(), now_ms);
        }
        self.flight.build(state, &mut scene);
        self.aircraft.build(state, &mut scene);
        self.track(state, clocks);
        scene
    }

    /// How long the scene may wait for its next refresh with the camera at `view`, `locked` as in
    /// [`refresh_interval_ms`]: the whole of it that interval while the camera moves and
    /// [`STILL_MS`] while it rests, what moves in it until the fastest on the screen has gone
    /// [`STEP_PX`].
    pub fn waits(&self, view: &ViewState, locked: bool) -> Waits {
        let interval = refresh_interval_ms(view.zoom, false);
        let rests = self.still.as_ref().is_some_and(|still| still.view == *view);
        let whole = if rests { interval.max(STILL_MS) } else { interval };
        let vehicles = if refresh_interval_ms(view.zoom, locked) == 0.0 { 0.0 } else { self.pace.step_ms };
        Waits { whole, vehicles: vehicles.min(whole) }
    }

    /// Works out [`Self::pace`] from where the vehicles just drawn are on the screen and were at the
    /// refresh before. Zoomed out (7 and below) their motion is invisible and nothing is tracked.
    fn track(&mut self, state: &AppState, Clocks { local_ms, feed_ms }: Clocks) {
        let (view, [width, height]) = (state.controller.view(), state.controller.size());
        let pace = &mut self.pace;
        if view.zoom <= 7.0 {
            *pace = Pace { step_ms: f64::INFINITY, ..Pace::default() };
            return;
        }
        let interval = refresh_interval_ms(view.zoom, false);
        let elapsed = local_ms - std::mem::replace(&mut pace.at_ms, local_ms);
        let viewport = state.controller.viewport();
        // (those off the screen too that may show on it: a long train, a label)
        let margin = width.max(height) + 500.0 / meters_per_pixel(view.zoom, view.latitude);
        let step_ms = |was: Option<[f64; 3]>, is: [f64; 3]| {
            if was == Some(is) {
                return f64::INFINITY;
            }
            let [x, y, depth] = viewport.project(is);
            // (deeper than 1 is behind the camera)
            if depth > 1.0 || x < -margin || y < -margin || x > width + margin || y > height + margin {
                return f64::INFINITY;
            }
            // just come: how fast it goes shows at the next refresh, after the interval
            let Some(was) = was.filter(|_| elapsed > 0.0) else { return interval };
            let [x0, y0, _] = viewport.project(was);
            STEP_PX * elapsed / (x - x0).hypot(y - y0)
        };
        // an aircraft's nose, so a turn on the spot counts, and its shadow, which may cross the view
        // under one that is not in it
        let to_sun = local_sun(sun_direction(feed_ms), view.latitude, view.longitude);
        let seen = |[lon, lat, z]: [f64; 3], pose: &Pose, size_m: f64| {
            let at = |east: f64, north: f64, z: f64| [lon + east / (M_PER_DEG * lat.to_radians().cos()), lat + north / M_PER_DEG, z];
            let (sin, cos) = pose.heading.to_radians().sin_cos();
            let nose = at(size_m / 2.0 * sin, size_m / 2.0 * cos, z);
            let casts = shadow_opacity(pose.alt_ft, size_m, to_sun[2]) > 0.0;
            [nose, if casts { at(-z * to_sun[0] / to_sun[2], -z * to_sun[1] / to_sun[2], 0.0) } else { nose }]
        };
        let drawn = &self.aircraft.latest;
        let icons = drawn.icons.iter().map(|i| (i.id, seen(i.position, &i.pose, i.size_m)));
        let meshes = drawn.groups.iter().flat_map(|g| &g.instances).map(|m| (m.id, seen(m.position, &m.pose, m.size_m)));
        let was = std::mem::replace(&mut pace.aircraft, icons.chain(meshes).collect());
        let aircraft_ms = pace.aircraft.iter().flat_map(|(id, is)| {
            let was = was.get(id);
            [0, 1].map(|i| step_ms(was.map(|w| w[i]), is[i]))
        });
        let aircraft_ms = aircraft_ms.fold(f64::INFINITY, f64::min);
        // an aircraft whose steps would show on the interval moves in every frame
        let aircraft_ms = if aircraft_ms < interval { 0.0 } else { aircraft_ms };

        let (trains, ships) = (self.trains.builder().drawn(), self.ships.builder().drawn());
        let lists = [state.trains.on_map_generation(), state.ships.on_map_generation()];
        let places = (0..trains.len()).map(|i| (trains.positions[i], trains.color(i)[3])).chain(ships.positions.iter().map(|&at| (at, 0)));
        let (of, was) = std::mem::replace(&mut pace.listed, (lists, places.collect()));
        let was = |i: usize, seen: u8| was.get(i).filter(|w| of == lists && w.1 == seen).map(|w| w.0);
        pace.step_ms = pace.listed.1.iter().enumerate().map(|(i, &(is, seen))| step_ms(was(i, seen), is)).fold(aircraft_ms, f64::min);
    }

    /// Where the followed train or ship is drawn now, `[lon, lat]` (`vehicleAt`, G:3142-3153):
    /// its place in the last refresh's list, else its report; none when no train or ship is
    /// followed, or while the camera follows an aircraft.
    pub fn vehicle_at(&self, state: &AppState) -> Option<[f64; 2]> {
        if state.camera.following() {
            return None;
        }
        self.drawn_at(state, true)
    }

    /// Where on the canvas (CSS pixels) what is picked is drawn; none when nothing is, or behind the
    /// globe.
    pub fn picked_at(&self, state: &mut AppState, clocks: Clocks) -> Option<[f64; 2]> {
        let view = state.controller.view();
        let [lon, lat, z] = if let Some(flight) = state.flight.selected().cloned() {
            let pose = state.motion.pose(&flight, clocks.feed_ms);
            [pose.lon, pose.lat, elevation(pose.alt_ft, effective_exaggeration(state.persisted.settings.exaggeration, view.zoom))]
        } else {
            let [lon, lat] = self.drawn_at(state, false)?;
            [lon, lat, 0.0]
        };
        let viewport = state.controller.viewport();
        // over the horizon: the camera is `CAMERA_HEIGHTS` screens from the globe's face
        if let Viewport::Globe(globe) = &viewport {
            let [ground, camera] = [globe.project_position([lon, lat, 0.0]), globe.camera_position];
            if ground.dot(camera) < ground.length_squared() {
                return None;
            }
        }
        let [x, y, _] = viewport.project([lon, lat, z]);
        (x.is_finite() && y.is_finite()).then_some([x, y])
    }

    /// Where the picked train or ship is drawn now; `followed`: only one the camera follows.
    fn drawn_at(&self, state: &AppState, followed: bool) -> Option<[f64; 2]> {
        if let Some(train) = state.trains.selected().filter(|_| !followed || state.trains.following()) {
            let drawn = self.trains.builder().drawn();
            return Some(drawn.index_of(&train.id).map_or([train.lon, train.lat], |i| [drawn.positions[i][0], drawn.positions[i][1]]));
        }
        if let Some(ship) = state.ships.selected().filter(|_| !followed || state.ships.following()) {
            let drawn = self.ships.builder().drawn();
            return Some(drawn.index_of(ship.id).map_or([ship.lon, ship.lat], |i| [drawn.positions[i][0], drawn.positions[i][1]]));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::geo::Basemap;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::state::Startup;

    #[test]
    fn the_interval_follows_zoom_and_the_lock() {
        assert_eq!(refresh_interval_ms(1.9, false), 500.0);
        assert_eq!(refresh_interval_ms(4.0, false), 500.0);
        assert_eq!(refresh_interval_ms(4.5, false), 150.0);
        assert_eq!(refresh_interval_ms(7.0, false), 150.0);
        assert_eq!(refresh_interval_ms(7.5, false), 50.0);
        assert_eq!(refresh_interval_ms(7.5, true), 0.0);
        // locked far out still waits
        assert_eq!(refresh_interval_ms(7.0, true), 150.0);
        assert_eq!(refresh_interval_ms(3.0, true), 500.0);
    }

    #[test]
    fn the_pacer_refreshes_what_moves_in_between_and_everything_when_forced() {
        let waits = Waits { whole: 250.0, vehicles: 100.0 };
        let mut p = Pacer::default();
        assert_eq!(p.due(1000.0, waits), Some(Refresh::Whole), "the first frame");
        assert_eq!(p.due(1099.0, waits), None);
        assert_eq!(p.next_due_ms(waits), 1100.0);
        assert_eq!(p.due(1100.0, waits), Some(Refresh::Vehicles));
        assert_eq!(p.due(1200.0, waits), Some(Refresh::Whole), "due before the next step");
        assert_eq!(p.due(1201.0, Waits { vehicles: 250.0, ..waits }), None);
        assert_eq!(p.due(1450.0, Waits { vehicles: 250.0, ..waits }), Some(Refresh::Whole));
        p.force();
        assert_eq!(p.next_due_ms(waits), f64::NEG_INFINITY);
        assert_eq!(p.due(1451.0, waits), Some(Refresh::Whole), "forced");
        assert_eq!(p.due(1452.0, waits), None, "once");
        // a fast aircraft close in: every frame
        let fast = Waits { vehicles: 0.0, ..waits };
        assert_eq!(p.due(1452.0, fast), Some(Refresh::Vehicles));
        assert_eq!(p.due(1452.0, fast), Some(Refresh::Vehicles));
        assert_eq!(p.next_due_ms(fast), 1452.0);
    }

    #[test]
    fn the_scene_has_the_view_the_clocks_and_the_earth() {
        let view = ViewState { longitude: 18.07, latitude: 59.33, zoom: 9.0, bearing: 10.0, pitch: 30.0, position: None };
        for (basemap, scale, map_scale) in [(Basemap::Dark, 2.0, 2.0), (Basemap::Satellite, 1.0, 1.0), (Basemap::Realistic, 2.0, 1.5)] {
            let mut state = AppState::new(Startup { basemap: Some(basemap), ..Default::default() }, None, None, None, view, [1100.0, 720.0]);
            let clocks = Clocks { local_ms: 1.7e12, feed_ms: 1.7e12 + 300.0 };
            let scene = SceneBuilder::default().build(&mut state, clocks, scale);
            assert_eq!(scene.view, view);
            assert_eq!(scene.size, [1100.0, 720.0]);
            assert_eq!(scene.basemap, basemap);
            assert_eq!(scene.map_scale, map_scale);
            assert_eq!(scene.local_now_ms, 1.7e12);
            assert_eq!(scene.feed_now_ms, 1.7e12 + 300.0);
            assert!(scene.earth.shown);
        }
    }

    /// The rail map (T4) follows the setting on every basemap, coloured by speed unless it shows
    /// the signal blocks (`railSpeeds`).
    #[test]
    fn the_rail_map_follows_its_settings() {
        use rustradar_core::settings::RailShows;
        let view = ViewState { longitude: 18.07, latitude: 59.33, zoom: 9.0, bearing: 0.0, pitch: 0.0, position: None };
        let clocks = Clocks { local_ms: 1.7e12, feed_ms: 1.7e12 };
        for basemap in [Basemap::Dark, Basemap::Satellite, Basemap::Realistic] {
            let mut state = AppState::new(Startup { basemap: Some(basemap), ..Default::default() }, None, None, None, view, [1100.0, 720.0]);
            let scene = SceneBuilder::default().build(&mut state, clocks, 1.0);
            assert!(!scene.rail.shown, "off by default");
            for (shows, speeds) in [(RailShows::Speeds, true), (RailShows::Blocks, false)] {
                state.persisted.settings.rail_map = true;
                state.persisted.settings.rail_shows = shows;
                let scene = SceneBuilder::default().build(&mut state, clocks, 1.0);
                assert_eq!((scene.rail.shown, scene.rail.speeds), (true, speeds), "{basemap:?} {shows:?}");
            }
        }
    }

    /// Debug builds (the tests') hand the trains layer each sighted train's latest report and
    /// where it most likely is, and the selected train's label (T9).
    #[test]
    fn a_debug_build_marks_the_trains_sightings() {
        use rustradar_core::model::{Sighting, Train, TrainKind, TrainSource};
        use rustradar_core::settings::Mode;
        const NOW: f64 = 1_782_036_000_000.0;
        let now = NOW as i64;
        let view = ViewState { longitude: 18.07, latitude: 59.33, zoom: 14.0, bearing: 0.0, pitch: 0.0, position: None };
        let train = Train {
            id: "trafikverket:2026-06-21:523".into(),
            source: TrainSource::Trafikverket,
            name: "SJ 523".into(),
            kind: TrainKind::Intercity,
            lat: 59.33,
            lon: 18.07,
            heading: Some(90.0),
            speed_kmh: Some(60.0),
            destination: None,
            operator: Some("SJ".into()),
            delay_minutes: None,
            position_unix: now / 1000,
            frames: vec![(59.33, 18.07, now), (59.33, 18.08, now + 30_000)],
            reports: vec![Sighting { lat: 59.33, lon: 18.069, unix_ms: now - 2_000, speed_kmh: Some(60.0), latest: true }],
            predicted: vec![(59.33, 18.0705, now - 10_000), (59.33, 18.0805, now + 20_000)],
            cars: None,
            tail: Vec::new(),
            structures: Vec::new(),
            ended_unix: None,
            shape: None,
            model: None,
        };
        let dir = std::env::temp_dir().join(format!("rustradar-sightings-fixture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::state::trains::FIXTURE_TRAINS), serde_json::to_vec(&vec![train.clone()]).unwrap()).unwrap();
        let startup = Startup { basemap: Some(Basemap::Dark), fixture: Some(dir.clone()), ..Default::default() };
        let mut state = AppState::new(startup, None, None, None, view, [1100.0, 720.0]);
        state.persisted.settings.mode = Mode::Trains;
        state.poll(NOW);
        let clocks = Clocks { local_ms: NOW, feed_ms: NOW };
        let mut builder = SceneBuilder::default();
        let sightings = builder.build(&mut state, clocks, 1.0).trains.sightings;
        assert_eq!(sightings.latest, [[18.069, 59.33]]);
        assert_eq!(sightings.predicted.len(), 1);
        assert!(sightings.labels.is_empty(), "nothing selected");
        state.select_train(Some(train), NOW);
        state.poll(NOW);
        let sightings = builder.build(&mut state, clocks, 1.0).trains.sightings;
        assert!(sightings.predicted[0].selected);
        assert_eq!(sightings.labels.len(), 1);
        assert!(sightings.labels[0].1.starts_with("live 2 s · 60 km/h · drawn "), "{}", sightings.labels[0].1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
