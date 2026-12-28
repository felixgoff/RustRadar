//! The aircraft (item A3; doc 03 §1–2, §5.1–5.3, §6): at each scene refresh, the flights shown,
//! posed by the motion model at the feed clock, turned into what the aircraft layers draw
//! ([`rustradar_scene::aircraft::AircraftScene`]: mesh groups with their gear, icons, label
//! candidates, the taxiways wanted).
//!
//! What it reads of the state, as `buildLayers()` reads the globe's props:
//! - `flights`: [`state::aircraft::Aircraft::shown`](crate::state::aircraft::Aircraft::shown), the
//!   filtered flights with the selected row in its place;
//! - `exaggeration`, `aircraftLabels` (the label font is embedded, so always ready), and
//!   `showAircraft` (the mode or "also show" has aircraft) from the settings;
//! - the published models, read once ([`assets::published`]): `aircraftModels.loaded` and
//!   `forFlight`;
//! - `motion.pose(f, now)` with `now` the feed clock, for each flight not culled: this needs the
//!   motion model mutably (a pose takes the flight's report in and animates the gear), which is
//!   why [`super::SceneBuilder::build`] hands the builders `&mut AppState`;
//! - `liveries.forFlight(f)` at the local clock, for each aircraft drawn with airline colours
//!   ([`state::liveries::Liveries::for_flight`](crate::state::liveries::Liveries::for_flight)),
//!   with the reference data's airlines.
//!
//! - the selected flight's row shown and whether the camera follows it (`selected`, `follow`:
//!   [`state::flight`](crate::state::flight), item A8): the row takes the feed's place in the
//!   flights drawn.
//!
//! - the flight under the pointer (`hoveredId`: [`state::pick`](crate::state::pick), item A9),
//!   drawn highlighted.
//!
//! The result is [`Aircraft::latest`], handed to the aircraft layers as `SceneInput`'s
//! `aircraft.scene` (`rustradar_map::layers::aircraft::Input`, item A4).

use rustradar_core::settings::shown_kinds;
use rustradar_map::SceneInput;
use rustradar_map::layers::aircraft::assets;
use rustradar_scene::aircraft::{AircraftBuilder, AircraftScene, Inputs};
use rustradar_scene::aircraft_labels::Labeller;

use crate::state::AppState;

/// The aircraft: icons, meshes, gear and label candidates for every aircraft shown.
#[derive(Debug, Default)]
pub struct Aircraft {
    builder: AircraftBuilder,
    /// The aircraft of the latest scene refresh.
    pub latest: AircraftScene,
    /// The aircraft labels' set across refreshes (item A7).
    labels: Labeller,
}

impl Aircraft {
    /// What the drawing reads of the state and of the scene being built.
    pub fn inputs(state: &AppState, scene: &SceneInput) -> Inputs {
        let settings = &state.persisted.settings;
        Inputs {
            view: scene.view,
            size: scene.size,
            exaggeration: settings.exaggeration,
            show_aircraft: shown_kinds(settings.mode, &settings.also_show).aircraft,
            // the map's label font is embedded: ready from the first frame (`fontsReady`)
            labelling: settings.aircraft_labels,
            selected: state.flight.selected().map(|f| f.id),
            follow: state.flight.following(),
            hovered: state.pick.hovered_id(),
        }
    }

    /// Fills its layers' inputs in `scene` from `state` (see [`super::SceneBuilder::build`]).
    pub fn build(&mut self, state: &mut AppState, scene: &mut SceneInput) {
        let inputs = Self::inputs(state, scene);
        let label_scale = state.persisted.settings.label_size;
        let (feed_now, local_now) = (scene.feed_now_ms, scene.local_now_ms);
        let AppState { aircraft, motion, liveries, taxiways, flight, weather, .. } = state;
        let reference = aircraft.reference().map(|r| &**r);
        let shown = aircraft.shown(flight.selected());
        self.latest = self.builder.build(
            &inputs,
            assets::published(),
            shown.iter(),
            |f| motion.pose(f, feed_now),
            |f| liveries.for_flight(f, reference, local_now),
        );
        // the taxiway networks of the airports aircraft are on the ground at, close in (A11)
        taxiways.taxiways_for(&self.latest.taxi_wanted, motion, local_now);
        // and the air pressure at the airports they are low near, so they land at the right height
        weather.pressures_for(&self.latest.taxi_wanted, motion, feed_now, local_now);
        // what the aircraft layers draw until the next refresh
        scene.aircraft.scene = self.latest.clone();
        // their labels (A7), laid out again only when the feed, the height line or the aircraft
        // labelled change
        scene.aircraft.labels = self.labels.build(&self.latest, inputs.labelling, aircraft.generation(), |row| shown.get(row), label_scale);
    }
}

#[cfg(test)]
#[path = "../../tests/common/fixtures.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rustradar_core::model::{BoundingBox, FlightDetails, LiveSnapshot, SessionInfo, TopFlight, TrailPoint};
    use rustradar_scene::aircraft::{GroupModel, ICON_FILL};
    use rustradar_scene::aircraft_models::{ModelKind, model_size};
    use rustradar_core::geo::elevation;
    use rustradar_scene::camera::{ViewState, viewport_for};
    use serde_json::Value;

    use super::fixtures::{self, ARLANDA, STOCKHOLM, WORLD};
    use super::*;
    use crate::scene_builder::{Pacer, Refresh, SceneBuilder};
    use crate::state::aircraft::{Answer, Feeds, LoadedReference};
    use crate::state::flight::{FIXTURE_DETAILS, SelectOptions};
    use crate::state::{Startup, aircraft};

    /// The clock of the app's shots (`tests/common`'s `NOW_MS`): 2026-06-21 10:00 UTC.
    const NOW_MS: f64 = 1_782_036_000_000.0;

    /// The synthetic snapshot, answered at once.
    struct Synthetic(LiveSnapshot);

    impl Feeds for Synthetic {
        fn live_flights(&mut self, _area: Option<BoundingBox>, _categories: Option<Vec<u8>>) -> Answer<Result<LiveSnapshot, String>> {
            Answer::ready(Ok(self.0.clone()))
        }

        fn top_flights(&mut self) -> Answer<Result<Vec<TopFlight>, String>> {
            Answer::ready(Ok(Vec::new()))
        }

        fn reference_data(&mut self) -> Answer<Result<LoadedReference, String>> {
            Answer::ready(Err("no reference data in this test".into()))
        }

        fn session_info(&mut self) -> Option<SessionInfo> {
            None
        }
    }

    /// `(lat, lon, zoom, pitch, bearing)`.
    type At = (f64, f64, f64, f64, f64);

    /// The named views of plan section 8.
    const V1: At = (35.0, 10.0, 1.9, 0.0, 0.0);
    const V3: At = (59.33, 18.07, 9.0, 0.0, 0.0);
    const V4: At = (59.6519, 17.9186, 13.5, 45.0, 30.0);

    /// The aircraft of a scene refresh at `at` on the shots' 1100 × 720 canvas at the shots' clock,
    /// with the synthetic snapshot in and aircraft labels on (the rest default: exaggeration 10),
    /// through the whole scene builder.
    fn scene_at((latitude, longitude, zoom, pitch, bearing): At) -> AircraftScene {
        let view = ViewState { longitude, latitude, zoom, bearing, pitch, position: None };
        let mut state = AppState::new(Startup::default(), None, None, None, view, [1100.0, 720.0]);
        state.aircraft = aircraft::Aircraft::with_feeds(Some(Box::new(Synthetic(fixtures::synthetic_snapshot(NOW_MS)))));
        state.persisted.settings.aircraft_labels = true;
        state.poll(NOW_MS);
        assert_eq!(state.aircraft.flights().len(), WORLD + STOCKHOLM + ARLANDA, "the snapshot is in");
        let clocks = state.clocks(NOW_MS);
        assert_eq!(clocks.feed_ms, NOW_MS, "the feed clock synced to the snapshot's server time");
        let mut builder = SceneBuilder::default();
        builder.build(&mut state, clocks, 1.0);
        std::mem::take(&mut builder.aircraft.latest)
    }

    /// How often the scene at `at` is made whole, and how often only what moves in it, in a second of
    /// a 60 Hz screen (after the first tenth, where no motion is known yet).
    fn refreshes_a_second((latitude, longitude, zoom, pitch, bearing): At) -> [usize; 2] {
        let view = ViewState { longitude, latitude, zoom, bearing, pitch, position: None };
        let mut state = AppState::new(Startup::default(), None, None, None, view, [1100.0, 720.0]);
        state.aircraft = aircraft::Aircraft::with_feeds(Some(Box::new(Synthetic(fixtures::synthetic_snapshot(NOW_MS)))));
        state.poll(NOW_MS);
        let (mut builder, mut pacer) = (SceneBuilder::default(), Pacer::default());
        let mut made = [0; 2];
        for frame in 0..66 {
            let now = NOW_MS + f64::from(frame) * 1000.0 / 60.0;
            let clocks = state.clocks(now);
            let Some(refresh) = pacer.due(now, builder.waits(&view, false)) else { continue };
            match refresh {
                Refresh::Whole => builder.build(&mut state, clocks, 1.0),
                Refresh::Vehicles => builder.step(&mut state, clocks),
            };
            made[refresh as usize] += usize::from(frame >= 6);
        }
        made
    }

    #[test]
    fn slow_or_far_out_traffic_asks_for_few_refreshes_and_a_fast_aircraft_for_every_frame() {
        // zoomed out, and at zoom 9 over Stockholm, where an airliner needs a tenth of a second for half
        // a pixel (20 whole ones each, before)
        assert_eq!(refreshes_a_second(V1), [2, 0]);
        assert_eq!(refreshes_a_second(V3), [4, 7]);
        // over one that flies low
        let snapshot = fixtures::synthetic_snapshot(NOW_MS);
        let low = snapshot.flights[WORLD..].iter().filter(|f| !f.on_ground).min_by_key(|f| f.alt).unwrap();
        assert_eq!(refreshes_a_second((low.lat.into(), low.lon.into(), 13.0, 0.0, 0.0)), [4, 56]);
    }

    /// Between two whole builds the vehicles and the picked flight's label, ring, trail and route are
    /// made just as a whole build at that moment makes them.
    #[test]
    fn a_step_draws_what_moves_as_a_whole_build_does() {
        let (latitude, longitude, zoom, pitch, bearing) = V4;
        let view = ViewState { longitude, latitude, zoom, bearing, pitch, position: None };
        let dir = std::env::temp_dir().join(format!("rustradar-step-fixture-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(FIXTURE_DETAILS)).unwrap();
        let snapshot = fixtures::synthetic_snapshot(NOW_MS);
        fixtures::write_fixture(&dir, &snapshot).unwrap();
        // one that flies near the airport, and where it came from
        let picked = snapshot.flights.iter().rfind(|f| !f.on_ground).unwrap();
        let point = |i: u64| TrailPoint {
            timestamp: NOW_MS as u64 / 1000 - 60 * (3 - i),
            latitude: picked.lat - 0.03 * (3 - i) as f32,
            longitude: picked.lon,
            altitude: picked.alt,
            ground_speed: 200,
            track: 0,
            vertical_speed: 0,
            source: 0,
        };
        let details = FlightDetails { trail: (0..3).map(point).collect(), ..Default::default() };
        std::fs::write(dir.join(FIXTURE_DETAILS).join(format!("{}.json", picked.id)), serde_json::to_vec(&details).unwrap()).unwrap();
        let [stepped, whole] = [Refresh::Vehicles, Refresh::Whole].map(|refresh| {
            let startup = Startup { fixture: Some(dir.clone()), ..Default::default() };
            let mut state = AppState::new(startup, None, None, None, view, [1100.0, 720.0]);
            state.persisted.settings.aircraft_labels = true;
            state.poll(NOW_MS);
            state.select_flight(Some(picked.id), SelectOptions::default(), NOW_MS);
            state.poll(NOW_MS);
            let mut builder = SceneBuilder::default();
            let clocks = state.clocks(NOW_MS);
            let before = builder.build(&mut state, clocks, 1.0);
            let clocks = state.clocks(NOW_MS + 100.0);
            let scene = match refresh {
                Refresh::Whole => builder.build(&mut state, clocks, 1.0),
                Refresh::Vehicles => builder.step(&mut state, clocks),
            };
            let [was, is] = [&before, &scene].map(|s| s.route.trail.as_ref().unwrap().path.clone());
            assert!(is.len() == 4 && is[..3] == was[..3] && is[3] != was[3], "the trail's end goes with the aircraft");
            (scene.aircraft.scene, scene.aircraft.labels, scene.route, scene.markers, scene.labels.marked)
        });
        assert!(stepped == whole);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `(group id, instances, gear)` of each mesh group, in order.
    fn groups(scene: &AircraftScene) -> Vec<(String, usize, usize)> {
        scene.groups.iter().map(|g| (g.id(), g.instances.len(), g.gear.len())).collect()
    }

    fn owned(groups: &[(&str, usize, usize)]) -> Vec<(String, usize, usize)> {
        groups.iter().map(|&(id, n, gear)| (id.to_owned(), n, gear)).collect()
    }

    #[test]
    fn golden_counts_at_v1() {
        let scene = scene_at(V1);
        let f = scene.frame;
        assert!(f.use_icons && !f.flat);
        assert_eq!((f.depth, f.livery_amount, f.detail), (0.0, 0.0, 0));
        // the near side of the globe: published models as icons, the rest as flat built-in meshes
        assert_eq!(scene.icons.len(), 78);
        assert_eq!(groups(&scene), owned(&[("k-narrow", 15, 0), ("k-balloon", 8, 0), ("k-ground", 5, 0)]));
        assert!(scene.labelled.is_empty(), "below zoom 4 only the selected aircraft is labelled");
        assert!(scene.taxi_wanted.is_empty());
    }

    #[test]
    fn golden_counts_at_v3() {
        let scene = scene_at(V3);
        assert!(scene.frame.use_icons);
        assert_eq!((scene.frame.depth, scene.frame.livery_amount), (1.0, 1.0));
        assert_eq!(scene.icons.len(), 25);
        assert_eq!(groups(&scene), owned(&[("k-balloon", 3, 0), ("k-ground", 3, 0), ("k-narrow", 5, 0)]));
        // every one drawn but the nameless
        assert_eq!(scene.labelled.len(), 33);
        assert!(scene.groups.iter().flat_map(|g| &g.instances).all(|m| m.parts.is_some()), "liveries at zoom 9");
    }

    #[test]
    fn golden_counts_at_v4() {
        let scene = scene_at(V4);
        let f = scene.frame;
        assert!(!f.use_icons && f.flat && f.taxiways);
        assert_eq!(f.detail, 1);
        assert_eq!(scene.icons.len(), 0);
        // Arlanda's six on the ground and one arrival overhead; gear on the two published models
        // with gear standing on it (the helicopter has none)
        assert_eq!(
            groups(&scene),
            owned(&[
                ("t-b77w", 1, 0),
                ("t-q400", 1, 1),
                ("t-c172", 1, 1),
                ("t-heli", 1, 0),
                ("k-balloon", 1, 0),
                ("k-ground", 1, 0),
                ("k-narrow", 1, 0),
            ])
        );
        assert_eq!(scene.labelled.len(), 7);
        assert_eq!(scene.taxi_wanted.len(), 7);
        for g in &scene.groups {
            if let GroupModel::Published { lod, .. } = g.model {
                assert_eq!(lod, 1, "{}", g.id());
            }
        }
    }

    fn close(actual: f64, expected: &Value, tolerance: f64, what: &str) {
        let expected = expected.as_f64().unwrap_or_else(|| panic!("{what}: {expected}"));
        assert!((actual - expected).abs() <= tolerance * expected.abs().max(1.0), "{what}: {actual} against today's {expected}");
    }

    fn ids(values: &Value) -> Vec<u32> {
        values.as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect()
    }

    /// The published models new since `tests/data/aircraft-scene.json` was written: every type
    /// whose model changed since then now has one of these.
    const NEW_MODELS: [&str; 25] = [
        "a306", "a310", "at72", "b712", "b733", "b77w", "be20", "c130", "c17", "c172", "c421", "crj200", "d328", "e145", "f100",
        "f50", "h25b", "j328", "js41", "l410", "lj45", "md11", "md83", "md90", "sf34",
    ];

    /// Whether `ours` may stand where the record has `recorded`: the same model, or a group or icon
    /// of a model new since the record (`t-<name>` for a group).
    fn same_or_new(ours: &str, recorded: &str) -> bool {
        let name = |s: &str| s.strip_prefix("t-").map(str::to_owned).unwrap_or_else(|| s.to_owned());
        ours == recorded || (ours.starts_with("t-") == recorded.starts_with("t-") && NEW_MODELS.contains(&name(ours).as_str()))
    }

    /// Leaves out of the record `r` the flights `hidden`, which today's loop still drew.
    fn without(r: &mut Value, hidden: impl Fn(u32) -> bool, order: impl Fn(u32) -> usize) {
        let gone = |id: &Value| hidden(id.as_u64().unwrap() as u32);
        for list in ["icons", "labelled"] {
            r[list].as_array_mut().unwrap().retain(|v| !gone(&v["id"]));
        }
        r["taxi"].as_array_mut().unwrap().retain(|id| !gone(id));
        let groups = r["groups"].as_array_mut().unwrap();
        for g in groups.iter_mut() {
            let shown: Vec<bool> = g["ids"].as_array().unwrap().iter().map(|id| !gone(id)).collect();
            for list in ["ids", "z"] {
                let mut shown = shown.iter();
                g[list].as_array_mut().unwrap().retain(|_| *shown.next().unwrap());
            }
            g["gear"].as_array_mut().unwrap().retain(|id| !gone(id));
        }
        groups.retain(|g| !g["ids"].as_array().unwrap().is_empty());
        // the groups come in the order of their first flights
        groups.sort_by_key(|g| order(g["ids"][0].as_u64().unwrap() as u32));
    }

    /// Every view of `tests/data/aircraft-scene.json`, which today's loop wrote for the same
    /// snapshot under bun (`scripts/port/aircraft-scene.ts`): the same icons, groups, heights,
    /// gear, labels and taxiway asks, sizes and angles to 1e-9.
    ///
    /// The record predates the 65-model asset set (Bluebell's airframes, 25 more models), and the
    /// TypeScript app that wrote it is gone, so it cannot be written again from its source. What
    /// the model set decides is checked against today's index instead: an icon's model is
    /// `for_flight`'s pick (the recorded one, or one of [`NEW_MODELS`]), its `size_m` and a
    /// label's are that model's size (the built-in size where there is none, as recorded), the
    /// icon sizes follow the size rule from that `size_m`, and a group's id is the recorded one or
    /// a new model's. Everything else (which flights are icons, meshes and labels, in what order,
    /// ids, angles, heights, gear, taxiways) is the record's.
    #[test]
    fn matches_todays_loop_on_the_synthetic_snapshot() {
        let mut records: Vec<Value> = serde_json::from_str(include_str!("../../tests/data/aircraft-scene.json")).unwrap();
        assert_eq!(records.len(), 6);
        let snapshot = fixtures::synthetic_snapshot(NOW_MS);
        let models = assets::published().unwrap();
        // the published model a flight is drawn as, if any, and its size
        let model = |id: u32| {
            let f = snapshot.flights.iter().find(|f| f.id == id).unwrap_or_else(|| panic!("flight {id}"));
            models.for_flight(&f.typecode, &f.icon).ok_or_else(|| rustradar_scene::aircraft_models::size_of(&f.icon))
        };
        let (mut renamed, mut resized) = (0, 0);
        for r in &mut records {
            // per flight drawn as a published model, the slack its height has for the record's
            // other wheels (below)
            let mut wheel_slack: HashMap<u32, f64> = HashMap::new();
            let name = r["name"].as_str().unwrap().to_owned();
            assert_eq!((r["width"].as_f64(), r["height"].as_f64(), r["exaggeration"].as_f64()), (Some(1100.0), Some(720.0), Some(10.0)));
            let v = r["view"].clone();
            let at = |k: &str| v[k].as_f64().unwrap();
            let scene = scene_at((at("latitude"), at("longitude"), at("zoom"), at("pitch"), at("bearing")));
            let f = scene.frame;
            // (ours leaves out what is past the globe's horizon)
            let viewport = viewport_for(&ViewState { longitude: f.longitude, latitude: f.latitude, zoom: f.zoom, pitch: f.pitch, bearing: f.bearing, position: None }, [1100.0, 720.0]);
            without(r, |id| {
                let flight = snapshot.flights.iter().find(|f| f.id == id).unwrap();
                viewport.past_horizon([f64::from(flight.lon), f64::from(flight.lat), elevation(f64::from(flight.alt), f.exaggeration)])
            }, |id| snapshot.flights.iter().position(|f| f.id == id).unwrap());
            assert_eq!(f.flat, r["flat"].as_bool().unwrap(), "{name}");
            assert_eq!(f.depth, r["depth"].as_f64().unwrap(), "{name}");
            assert_eq!(f.detail as u64, r["detail"].as_u64().unwrap(), "{name}");
            assert_eq!(f.use_icons, r["useIcons"].as_bool().unwrap(), "{name}");

            let icons = r["icons"].as_array().unwrap();
            assert_eq!(scene.icons.len(), icons.len(), "{name}: icons");
            for (icon, want) in scene.icons.iter().zip(icons) {
                let what = format!("{name} icon {}", icon.id);
                assert_eq!(u64::from(icon.id), want["id"].as_u64().unwrap(), "{what}");
                // icons are of published models only: today's pick, the recorded one or a new one
                let pick = model(icon.id).unwrap_or_else(|_| panic!("{what}: no published model"));
                let recorded = want["name"].as_str().unwrap();
                assert_eq!(icon.name, pick.name, "{what}");
                assert!(same_or_new(&icon.name, recorded), "{what}: {} where the record has {recorded}", icon.name);
                renamed += usize::from(icon.name != recorded);
                assert_eq!(icon.size_m, pick.size, "{what}");
                // today's floor was 8 px zoomed out (rising to 24 at zoom 10); ours is 12: the
                // record is checked under its floor, our size under ours
                let ratio = (icon.size_m / model_size(ModelKind::Narrow)).powf(0.8).clamp(0.6, 2.0);
                let size = |floor: f64| ICON_FILL * (floor * ratio).max(icon.size_m / f.mpp);
                let todays_floor = 8.0 + 16.0 * ((at("zoom") - 3.0) / 7.0).clamp(0.0, 1.0);
                // the recorded size followed the recorded model's size: the same model's within
                // its change since (at most atr42's 12 %), a new model's anything
                let (ours, today) = (size(todays_floor), want["size"].as_f64().unwrap());
                if icon.name == recorded {
                    assert!((ours / today - 1.0).abs() <= 0.13, "{what}: {ours} against today's {today}");
                    resized += usize::from((ours - today).abs() > 1e-12 * today);
                }
                let outline_scale = want["outline"].as_f64().unwrap() / want["size"].as_f64().unwrap();
                let least = size(f.min_px).max(ICON_FILL * rustradar_scene::aircraft::MIN_PX_FAR);
                assert!((icon.size_px - least).abs() <= 1e-9, "{what}: {} against {least}", icon.size_px);
                assert!((icon.outline_size_px - icon.size_px * outline_scale).abs() <= 1e-9, "{what} outline");
                close(icon.angle, &want["angle"], 1e-9, &what);
            }

            let groups = r["groups"].as_array().unwrap();
            assert_eq!(scene.groups.len(), groups.len(), "{name}: groups");
            for (g, want) in scene.groups.iter().zip(groups) {
                let what = format!("{name} {}", g.id());
                let recorded = want["id"].as_str().unwrap();
                assert!(same_or_new(&g.id(), recorded), "{what}: where the record has {recorded}");
                assert_eq!(g.instances.iter().map(|m| m.id).collect::<Vec<_>>(), ids(&want["ids"]), "{what}");
                for (m, z) in g.instances.iter().zip(want["z"].as_array().unwrap()) {
                    // a published model is raised by how far its wheels hang below it, at its
                    // drawn scale; the record's models' wheels hung up to a fifth higher or lower
                    // (b738's 0.3 m on the gear, c172's for pa28's at the floor's 95×)
                    if let GroupModel::Published { name, .. } = &g.model {
                        assert_eq!(model(m.id).map(|p| &p.name), Ok(name), "{what} {}", m.id);
                        let real = models.get(name).unwrap();
                        let stands_on = real.gear.as_ref().map_or(&real.lods[f.detail.min(real.lods.len() - 1)].mesh.positions, |g| &g.mesh.positions);
                        let lift = -rustradar_scene::aircraft::lowest_z(stands_on) * m.scale[2];
                        wheel_slack.insert(m.id, 0.2 * lift);
                    }
                    // raised onto its wheels at its drawn size, which the 12 px floor (today's 8)
                    // makes a little bigger far out: less extra lift than half its size
                    let today = z.as_f64().unwrap();
                    let slack = m.size_m / 2.0 + wheel_slack.get(&m.id).copied().unwrap_or(0.0);
                    assert!((m.position[2] - today).abs() <= slack, "{what} {} height: {} against today's {today}", m.id, m.position[2]);
                }
                assert_eq!(g.gear.iter().map(|gear| g.instances[gear.instance].id).collect::<Vec<_>>(), ids(&want["gear"]), "{what} gear");
            }

            let labelled = r["labelled"].as_array().unwrap();
            assert_eq!(scene.labelled.iter().map(|l| l.id).collect::<Vec<_>>(), labelled.iter().map(|l| l["id"].as_u64().unwrap() as u32).collect::<Vec<_>>(), "{name}: labelled");
            for (l, want) in scene.labelled.iter().zip(labelled) {
                let what = format!("{name} label {}", l.id);
                // above the aircraft at its drawn size (see the heights above)
                let today = want["z"].as_f64().unwrap();
                let slack = l.size_m / 2.0 + wheel_slack.get(&l.id).copied().unwrap_or(0.0);
                assert!((l.position[2] - today).abs() <= slack, "{what}: {} against today's {today}", l.position[2]);
                match model(l.id) {
                    Ok(published) => assert_eq!(l.size_m, published.size, "{what}"),
                    Err(built_in) => {
                        assert_eq!(l.size_m, built_in, "{what}");
                        close(l.size_m, &want["size"], 1e-12, &what);
                    }
                }
            }
            assert_eq!(scene.taxi_wanted.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ids(&r["taxi"]), "{name}: taxiways");
        }
        eprintln!("{renamed} icons of a model new since the record, {resized} of the same model resized");
    }

    #[test]
    fn aircraft_off_draw_nothing() {
        let view = ViewState { longitude: 18.07, latitude: 59.33, zoom: 9.0, bearing: 0.0, pitch: 0.0, position: None };
        let mut state = AppState::new(Startup::default(), None, None, None, view, [1100.0, 720.0]);
        state.aircraft = aircraft::Aircraft::with_feeds(Some(Box::new(Synthetic(fixtures::synthetic_snapshot(NOW_MS)))));
        state.poll(NOW_MS);
        state.persisted.settings.mode = rustradar_core::settings::Mode::Trains;
        let clocks = state.clocks(NOW_MS);
        let mut builder = SceneBuilder::default();
        builder.build(&mut state, clocks, 1.0);
        let scene = &builder.aircraft.latest;
        assert!(scene.icons.is_empty() && scene.groups.is_empty() && scene.labelled.is_empty());
    }
}
