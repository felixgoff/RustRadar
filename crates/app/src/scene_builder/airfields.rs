//! The realistic map's painted and lit airports (`map::layers::airport_paint`,
//! `map::layers::airfield_lights`): from zoom [`LIGHTS_MIN_ZOOM`] on the realistic basemap, the
//! airports nearest the view hand over their runways (OurAirports', asked for as the selected
//! flight's route asks for them) and, for the nearest [`TAXI_AIRPORTS`], their OSM taxi lines
//! (wanted from the taxiway state, which also hands them to the motion model, from the paint's
//! [`MIN_ZOOM`] on; further out the lines it already has) and their OpenStreetMap bundles (wanted
//! from the airport OSM state from the apron floodlights' own zoom on,
//! `map::layers::apron_lights`), joined in their codes' order with what two bundles both hold
//! (airports a few kilometres apart) only once. The inputs keep their `Arc`s while what they are
//! made from is the same (the same airports in any order), so the map makes its paint and lights
//! again only when something arrived or the airports in view changed. From [`LINES_MIN_ZOOM`] on the
//! [`MAX_LINES`] largest in view hand over where their runways are, for the lines of light they are
//! from further off.

use std::collections::HashSet;
use std::sync::Arc;

use rustradar_core::geo::{Basemap, meters_per_pixel};
use rustradar_core::model::{Airport, AirportFeature, LiveFlight, Runway, TaxiLine};
use rustradar_map::SceneInput;
use rustradar_map::layers::aircraft::assets::published;
use rustradar_map::layers::airfield_lights::{self, MIN_ZOOM as LIGHTS_MIN_ZOOM};
use rustradar_map::layers::airport_paint::{Input, MIN_ZOOM};
use rustradar_map::layers::apron_lights;
use rustradar_map::look::CAMERA_HEIGHTS;
use rustradar_scene::airport_models;
use rustradar_scene::camera::ViewState;

use crate::state::AppState;

/// At most this many airports are painted at once.
pub const MAX_AIRPORTS: usize = 4;
/// The nearest this many also want their taxiways and OSM bundles.
pub const TAXI_AIRPORTS: usize = 2;
/// The runways of the largest airports in view are asked for from this zoom on (a long runway some
/// ten pixels), at most this many.
pub const LINES_MIN_ZOOM: f64 = 7.0;
pub const MAX_LINES: usize = 60;
/// An airport's runways reach this far from its reference point, metres.
const AIRPORT_REACH_M: f64 = 5000.0;

/// How long `f` is, metres, for the stand it parks on: 0 for what doesn't park on one (no published
/// aeroplane with landing gear: ground vehicles, balloons, helicopters).
fn length_of(f: &LiveFlight) -> f64 {
    published().and_then(|m| m.for_flight(&f.typecode, &f.icon)).filter(|a| a.gear.is_some()).map_or(0.0, |a| a.length)
}

/// What one painted airport was made from: its code, its runways' place and count, its lines, its
/// OSM bundle.
type Key = (String, usize, usize, usize, usize);

/// The painted airports, kept between refreshes.
#[derive(Debug, Default)]
pub struct Airfields {
    key: Vec<Key>,
    input: Input,
    osm: apron_lights::Input,
    /// Every airport, for their lights from far off, and the reference list they are of.
    all: Arc<Vec<airfield_lights::Airport>>,
    all_of: (usize, usize),
    /// The largest in view with their runways: code, runways' place and count, whether lit in full.
    lines_key: Vec<(String, usize, usize, bool)>,
    lines: Arc<Vec<airfield_lights::Field>>,
}

/// The furthest ground whose airports are lit in a view towards the horizon, metres (as far as the
/// street lamps are).
const HORIZON_M: f64 = 40_000.0;

/// How far from the middle of `view` the ground a canvas of `[w, h]` CSS pixels sees reaches, metres.
fn reach_m(view: &ViewState, [w, h]: [f64; 2]) -> f64 {
    let metres_a_pixel = meters_per_pixel(view.zoom, view.latitude);
    // to the canvas's corners, and tilted, to where the ray through its top edge meets the ground
    let level = 0.5 * w.hypot(h) * metres_a_pixel;
    let camera = CAMERA_HEIGHTS * h * metres_a_pixel;
    let pitch = view.pitch.to_radians();
    let top = pitch + (0.5 / CAMERA_HEIGHTS).atan();
    let ahead = if top < std::f64::consts::FRAC_PI_2 { camera * (pitch.cos() * top.tan() - pitch.sin()) } else { f64::INFINITY };
    level.max(ahead.min(HORIZON_M))
}

/// Metres between two points, roughly (equirectangular).
fn distance_m([lon0, lat0]: [f64; 2], [lon1, lat1]: [f64; 2]) -> f64 {
    let k = 111_320.0;
    let dx = (lon1 - lon0) * k * (0.5 * (lat0 + lat1)).to_radians().cos();
    let dy = (lat1 - lat0) * k;
    dx.hypot(dy)
}

/// The airports within `radius_m` of `centre`, nearest first, at most `n`.
pub fn airports_near(airports: &[Arc<Airport>], centre: [f64; 2], radius_m: f64, n: usize) -> Vec<&Airport> {
    let mut near: Vec<(f64, &Airport)> = airports
        .iter()
        .filter(|a| !a.icao.trim().is_empty())
        .map(|a| (distance_m(centre, [a.lon, a.lat]), &**a))
        .filter(|(d, _)| *d <= radius_m)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    near.into_iter().take(n).map(|(_, a)| a).collect()
}

/// Whether at `zoom` on `basemap` the airports in view hand over their runways (to be lit, and
/// painted from the paint's zoom), whether their taxi lines are asked for, and whether their OSM
/// bundles are (from the floodlights' zoom: b8's review found them asked for only from the
/// paint's, a zoom later than the floodlights are drawn).
pub fn wanted(basemap: Basemap, zoom: f64) -> (bool, bool, bool) {
    let realistic = basemap == Basemap::Realistic;
    let runways = realistic && zoom >= LIGHTS_MIN_ZOOM.min(MIN_ZOOM);
    (runways, realistic && zoom >= MIN_ZOOM, runways && zoom >= apron_lights::MIN_ZOOM)
}

/// The OSM bundles `bundles` (in their airports' codes' order) joined, what more than one holds
/// (the same element in two airports' overlapping bundles) only once.
pub fn join_bundles<'a>(bundles: impl IntoIterator<Item = &'a [AirportFeature]>) -> Vec<AirportFeature> {
    let mut seen: HashSet<(rustradar_core::model::AirportFeatureKind, Vec<[u64; 2]>)> = HashSet::new();
    let mut out = Vec::new();
    for f in bundles.into_iter().flatten() {
        if seen.insert((f.kind, f.points.iter().map(|p| p.map(f64::to_bits)).collect())) {
            out.push(f.clone());
        }
    }
    out
}

impl Airfields {
    /// Fills `scene.airfields`; `full`: the nearest are lit in full.
    fn build_lines(&mut self, state: &mut AppState, scene: &mut SceneInput, full: bool) {
        let view = scene.view;
        if scene.basemap != Basemap::Realistic || view.zoom < LINES_MIN_ZOOM {
            return;
        }
        let AppState { aircraft, flight, .. } = state;
        let radius = reach_m(&view, scene.size) + AIRPORT_REACH_M;
        let mut near: Vec<(usize, &Airport)> = airports_near(aircraft.reference_airports(), [view.longitude, view.latitude], radius, usize::MAX).into_iter().enumerate().collect();
        // (the nearest are lit in full whatever their size)
        near.sort_by(|a, b| (b.0 < MAX_AIRPORTS).cmp(&(a.0 < MAX_AIRPORTS)).then(b.1.size.cmp(&a.1.size)));
        near.truncate(MAX_LINES);
        let mut key = Vec::with_capacity(near.len());
        for (i, airport) in &near {
            if let Some(r) = flight.field_runways(airport, scene.local_now_ms) {
                key.push((airport.icao.clone(), r.as_ptr() as usize, r.len(), full && *i < MAX_AIRPORTS));
            }
        }
        if key != self.lines_key {
            let field = |(i, a): &(usize, &Airport)| {
                let runways = airfield_lights::lit_ends(flight.field_runways(a, scene.local_now_ms)?);
                Some(airfield_lights::Field { at: [a.lon, a.lat], runways, full: full && *i < MAX_AIRPORTS })
            };
            self.lines = Arc::new(near.iter().filter_map(field).collect());
            self.lines_key = key;
        }
        scene.airfields = self.lines.clone();
    }

    /// Fills `scene.airport_paint` from `state`.
    pub fn build(&mut self, state: &mut AppState, scene: &mut SceneInput) {
        let view = scene.view;
        let (runways, taxi, osm_wanted) = wanted(scene.basemap, view.zoom);
        let airports = state.aircraft.reference_airports();
        let of = (airports.as_ptr() as usize, airports.len());
        if of != self.all_of {
            let mut all: Vec<_> = airports.iter().map(|a| airfield_lights::Airport { at: [a.lon, a.lat], size: a.size as f64 }).collect();
            all.sort_by(|a, b| b.size.total_cmp(&a.size));
            (self.all, self.all_of) = (Arc::new(all), of);
        }
        scene.airports = self.all.clone();
        self.build_lines(state, scene, runways);
        if !runways {
            scene.airport_paint = Input::default();
            scene.airport_osm = apron_lights::Input::default();
            return;
        }
        let now = scene.local_now_ms;
        let radius = reach_m(&view, scene.size) + AIRPORT_REACH_M;
        let AppState { aircraft, flight, taxiways, airport_osm, motion, .. } = state;
        let near = airports_near(aircraft.reference_airports(), [view.longitude, view.latitude], radius, MAX_AIRPORTS);
        let mut key = Vec::with_capacity(near.len());
        for (i, airport) in near.iter().enumerate() {
            let code = airport.icao.trim().to_uppercase();
            let (ptr, len) = flight.field_runways(airport, now).map_or((0, 0), |r| (r.as_ptr() as usize, r.len()));
            if i < TAXI_AIRPORTS && taxi {
                taxiways.want(airport, now);
            }
            if i < TAXI_AIRPORTS && osm_wanted {
                airport_osm.want(airport, now);
            }
            let lines = taxiways.lines(&code).map_or(0, |l| Arc::as_ptr(l) as usize);
            let osm = airport_osm.features(&code).map_or(0, |f| Arc::as_ptr(f) as usize);
            key.push((code, ptr, len, lines, osm));
        }
        if key != self.key {
            // (the paint and the airfield lights made again only when theirs changed, the
            // floodlights only when the bundles did)
            let paint_key = |k: &[Key]| k.iter().map(|(c, p, n, l, _)| (c.clone(), *p, *n, *l)).collect::<Vec<_>>();
            if paint_key(&key) != paint_key(&self.key) {
                let mut runways: Vec<Runway> = Vec::new();
                for airport in &near {
                    if let Some(r) = flight.field_runways(airport, now) {
                        runways.extend_from_slice(r);
                    }
                }
                let lines: Vec<TaxiLine> = key.iter().filter_map(|(code, ..)| taxiways.lines(code)).flat_map(|l| l.iter().cloned()).collect();
                self.input = Input { runways: Arc::new(runways), taxi_lines: Arc::new(lines) };
            }
            // (by code, not nearest first: the same bundles in the same order whichever is nearer)
            let osm_key = |k: &[Key]| {
                let mut v: Vec<(String, usize)> = k.iter().filter(|k| k.4 != 0).map(|k| (k.0.clone(), k.4)).collect();
                v.sort();
                v
            };
            let now_key = osm_key(&key);
            if now_key != osm_key(&self.key) {
                let bundles: Vec<Arc<Vec<AirportFeature>>> = now_key.iter().filter_map(|(code, _)| airport_osm.features(code).cloned()).collect();
                self.osm = apron_lights::Input { features: Arc::new(join_bundles(bundles.iter().map(|b| b.as_slice()))) };
                // (parked aircraft are drawn on them)
                motion.set_stands(airport_models::stands(&self.osm.features), length_of);
            }
            self.key = key;
        }
        scene.airport_paint = self.input.clone();
        scene.airport_osm = self.osm.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn airport(icao: &str, lat: f64, lon: f64) -> Arc<Airport> {
        Arc::new(Airport { icao: icao.into(), lat, lon, ..Airport::default() })
    }

    /// The runways from the lights' zoom on (further out than the paint's), the taxi lines asked
    /// for from the paint's; on the realistic map only.
    #[test]
    fn runways_from_the_lights_zoom_and_taxi_lines_from_the_paints() {
        assert_eq!(wanted(Basemap::Realistic, 9.4), (false, false, false));
        assert_eq!(wanted(Basemap::Realistic, 11.5), (true, false, true), "the bundles from the floodlights' zoom");
        assert_eq!(wanted(Basemap::Realistic, 12.0), (true, true, true));
        assert_eq!(wanted(Basemap::Dark, 15.0), (false, false, false));
        const { assert!(LIGHTS_MIN_ZOOM < MIN_ZOOM) };
        const { assert!(apron_lights::MIN_ZOOM <= LIGHTS_MIN_ZOOM) };
    }

    /// Zoomed in on a landing aircraft and looking ahead of it, the airport 8 km on is still lit;
    /// from straight above only what the canvas shows is.
    #[test]
    fn a_view_towards_the_horizon_reaches_the_airport_ahead() {
        let reach = |zoom: f64, pitch: f64| reach_m(&ViewState { latitude: 55.7, longitude: 12.75, zoom, pitch, bearing: 221.0, position: None }, [1470.0, 890.0]);
        for zoom in [12.5, 14.0, 16.0, 18.0] {
            assert_eq!(reach(zoom, 75.0), HORIZON_M, "zoom {zoom}");
            assert!(reach(zoom, 0.0) < 5.0e6 / zoom.exp2() * 10.0, "zoom {zoom}");
        }
        assert!(reach(14.0, 45.0) < reach(14.0, 65.0) && reach(14.0, 65.0) < HORIZON_M);
    }

    /// Two airports' overlapping bundles: what both hold once, in the order given.
    #[test]
    fn overlapping_bundles_are_joined_once() {
        use rustradar_core::model::AirportFeatureKind as Kind;
        let f = |kind: Kind, p: [f64; 2]| AirportFeature { kind, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: vec![p], area: false, holes: Vec::new() };
        let lfpb = vec![f(Kind::LightMast, [2.44, 48.97]), f(Kind::Stand, [2.45, 48.97])];
        let lfpg = vec![f(Kind::LightMast, [2.44, 48.97]), f(Kind::LightMast, [2.55, 49.0]), f(Kind::Stand, [2.44, 48.97])];
        let joined = join_bundles([lfpb.as_slice(), lfpg.as_slice()]);
        assert_eq!(joined, [lfpb[0].clone(), lfpb[1].clone(), lfpg[1].clone(), lfpg[2].clone()]);
    }

    #[test]
    fn the_nearest_airports_within_reach() {
        let all = [airport("ESSA", 59.6519, 17.9186), airport("ESSB", 59.3544, 17.9417), airport("", 59.65, 17.92), airport("ESOW", 59.5894, 16.6336)];
        let near = airports_near(&all, [17.93, 59.64], 40_000.0, 4);
        assert_eq!(near.iter().map(|a| a.icao.as_str()).collect::<Vec<_>>(), ["ESSA", "ESSB"]);
        assert_eq!(airports_near(&all, [17.93, 59.64], 100_000.0, 1)[0].icao, "ESSA");
        assert!(airports_near(&all, [0.0, 0.0], 40_000.0, 4).is_empty());
    }
}

#[cfg(test)]
mod fixture_tests {
    use rustradar_core::model::{ReferenceData, RunwayEnd};
    use rustradar_scene::camera::ViewState;

    use crate::scene_builder::SceneBuilder;
    use crate::state::{AppState, Clocks, Startup};

    use super::*;

    const NOW: f64 = 1_782_036_000_000.0;

    /// Through the app: with the `--fixture` folder's reference data, runways and OSM bundle, a
    /// realistic view of Arlanda at zoom 14 hands the map its runways and bundle once they have
    /// been asked for and have come, and keeps the same input while nothing changes; the dark map
    /// hands none.
    #[test]
    fn the_scene_hands_the_map_the_runways_in_view() {
        let dir = std::env::temp_dir().join(format!("rustradar-airfields-fixture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let essa = Airport { id: 1, name: "Arlanda".into(), iata: "ARN".into(), icao: "ESSA".into(), lat: 59.6519, lon: 17.9186, ..Airport::default() };
        let reference = ReferenceData { fetched_at: 1, airlines: Vec::new(), airports: vec![essa] };
        std::fs::write(dir.join(crate::state::aircraft::FIXTURE_REFERENCE), serde_json::to_vec(&reference).unwrap()).unwrap();
        let end = |ident: &str, lat: f64, lon: f64| RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0, lights: None };
        let runway = Runway { length_ft: Some(10830.0), width_ft: Some(148.0), surface: "ASP".into(), ends: [end("01L", 59.6373, 17.9132), end("19R", 59.6664, 17.9238)], lighted: None };
        let runways = std::collections::HashMap::from([("ESSA".to_string(), vec![runway.clone()])]);
        std::fs::write(dir.join(crate::state::flight::FIXTURE_RUNWAYS), serde_json::to_vec(&runways).unwrap()).unwrap();
        // Arlanda's OSM bundle as Overpass answers it (the scene crate's fixture)
        let osm = dir.join(crate::state::airport_osm::FIXTURE_DIR);
        std::fs::create_dir_all(&osm).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../scene/tests/data/airport_osm/ESSA.json"), osm.join("ESSA.json")).unwrap();

        let view = ViewState { latitude: 59.65, longitude: 17.92, zoom: 14.0, pitch: 0.0, bearing: 0.0, position: None };
        let startup = Startup { basemap: Some(Basemap::Realistic), fixture: Some(dir.clone()), ..Default::default() };
        let mut state = AppState::new(startup, None, None, None, view, [1100.0, 720.0]);
        let clocks = Clocks { local_ms: NOW, feed_ms: NOW };
        let mut builder = SceneBuilder::default();
        let mut runways_seen = 0;
        let mut features_seen = 0;
        for _ in 0..20 {
            state.poll(NOW);
            let scene = builder.build(&mut state, clocks, 1.0);
            runways_seen = scene.airport_paint.runways.len();
            features_seen = scene.airport_osm.features.len();
            if runways_seen > 0 && features_seen > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(runways_seen, 1, "the fixture's runway handed over");
        assert!(features_seen > 300, "the fixture's OSM bundle handed over: {features_seen}");
        let (a, b) = (builder.build(&mut state, clocks, 1.0), builder.build(&mut state, clocks, 1.0));
        assert!(Arc::ptr_eq(&a.airport_osm.features, &b.airport_osm.features), "the same bundle while nothing changed");
        let (a, b) = (a.airport_paint, b.airport_paint);
        assert_eq!(a.runways[0], runway);
        assert!(Arc::ptr_eq(&a.runways, &b.runways) && Arc::ptr_eq(&a.taxi_lines, &b.taxi_lines), "the same input while nothing changed");
        // on the dark map: none
        state.persisted.settings.basemap = Basemap::Dark;
        let dark = builder.build(&mut state, clocks, 1.0);
        assert!(dark.airport_paint.runways.is_empty() && dark.airport_osm.features.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
