//! The realistic map's painted and lit airports (`map::layers::airport_paint`,
//! `map::layers::airfield_lights`): from zoom [`LIGHTS_MIN_ZOOM`] on the realistic basemap, the
//! airports nearest the view hand over their runways (OurAirports', asked for as the selected
//! flight's route asks for them) and, for the nearest [`TAXI_AIRPORTS`], their OSM taxi lines
//! (wanted from the taxiway state, which also hands them to the motion model, from the paint's
//! [`MIN_ZOOM`] on; further out the lines it already has) and their OpenStreetMap bundles (wanted
//! from the airport OSM state alongside, for the apron floodlights, `map::layers::apron_lights`).
//! The inputs keep their `Arc`s while what they are made from is the same, so the map makes its
//! paint and lights again only when something arrived or the airports in view changed.

use std::sync::Arc;

use rustradar_core::geo::{Basemap, meters_per_pixel};
use rustradar_core::model::{Airport, AirportFeature, Runway, TaxiLine};
use rustradar_map::SceneInput;
use rustradar_map::layers::airfield_lights::MIN_ZOOM as LIGHTS_MIN_ZOOM;
use rustradar_map::layers::airport_paint::{Input, MIN_ZOOM};
use rustradar_map::layers::apron_lights;

use crate::state::AppState;

/// At most this many airports are painted at once.
pub const MAX_AIRPORTS: usize = 4;
/// The nearest this many also want their taxiways and OSM bundles.
pub const TAXI_AIRPORTS: usize = 2;
/// An airport's runways reach this far from its reference point, metres.
const AIRPORT_REACH_M: f64 = 5000.0;

/// What one painted airport was made from: its code, its runways' place and count, its lines, its
/// OSM bundle.
type Key = (String, usize, usize, usize, usize);

/// The painted airports, kept between refreshes.
#[derive(Debug, Default)]
pub struct Airfields {
    key: Vec<Key>,
    input: Input,
    osm: apron_lights::Input,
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
/// painted from the paint's zoom), and whether their taxi lines are asked for.
pub fn wanted(basemap: Basemap, zoom: f64) -> (bool, bool) {
    let realistic = basemap == Basemap::Realistic;
    (realistic && zoom >= LIGHTS_MIN_ZOOM.min(MIN_ZOOM), realistic && zoom >= MIN_ZOOM)
}

impl Airfields {
    /// Fills `scene.airport_paint` from `state`.
    pub fn build(&mut self, state: &mut AppState, scene: &mut SceneInput) {
        let view = scene.view;
        let (runways, taxi) = wanted(scene.basemap, view.zoom);
        if !runways {
            scene.airport_paint = Input::default();
            scene.airport_osm = apron_lights::Input::default();
            return;
        }
        let now = scene.local_now_ms;
        // the ground the canvas sees, pitched views further
        let [w, h] = scene.size;
        let stretch = (1.0 / view.pitch.to_radians().cos().max(0.25)).min(4.0);
        let radius = meters_per_pixel(view.zoom, view.latitude) * 0.5 * w.hypot(h) * stretch + AIRPORT_REACH_M;
        let AppState { aircraft, flight, taxiways, airport_osm, .. } = state;
        let near = airports_near(aircraft.reference_airports(), [view.longitude, view.latitude], radius, MAX_AIRPORTS);
        let mut key = Vec::with_capacity(near.len());
        for (i, airport) in near.iter().enumerate() {
            let code = airport.icao.trim().to_uppercase();
            let (ptr, len) = flight.field_runways(airport, now).map_or((0, 0), |r| (r.as_ptr() as usize, r.len()));
            if i < TAXI_AIRPORTS && taxi {
                taxiways.want(airport, now);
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
            let osm_key = |k: &[Key]| k.iter().filter(|k| k.4 != 0).map(|k| k.4).collect::<Vec<_>>();
            if osm_key(&key) != osm_key(&self.key) {
                let features: Vec<AirportFeature> = key.iter().filter_map(|(code, ..)| airport_osm.features(code)).flat_map(|f| f.iter().cloned()).collect();
                self.osm = apron_lights::Input { features: Arc::new(features) };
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
        assert_eq!(wanted(Basemap::Realistic, 10.9), (false, false));
        assert_eq!(wanted(Basemap::Realistic, 11.5), (true, false));
        assert_eq!(wanted(Basemap::Realistic, 12.0), (true, true));
        assert_eq!(wanted(Basemap::Dark, 15.0), (false, false));
        const { assert!(LIGHTS_MIN_ZOOM < MIN_ZOOM) };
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
        let end = |ident: &str, lat: f64, lon: f64| RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0 };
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
