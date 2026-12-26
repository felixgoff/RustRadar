//! The airports' OpenStreetMap bundles for the realistic map (its apron floodlights, and the
//! terminals, jet bridges and masts drawn from them): which airports' bundles are loaded, at most
//! [`MAX_LOADED`], the least recently wanted let go of, and an airport that failed asked again
//! after [`RETRY_MS`].
//!
//! Who asks: the realistic map's airfields ([`crate::scene_builder::airfields`]), for the airports
//! nearest a view close in, as it asks for their taxi lines ([`AirportOsm::want`]).
//!
//! Where the bundles come from, chosen at the first poll: the `--fixture` folder's
//! [`FIXTURE_DIR`]`/{ICAO}.json` (the parsed features, the backend's cache file `{fetchedAt,
//! features}`, or a raw Overpass answer; read at each request, a missing file answers as a failed
//! call), else the backend ([`rustradar_backend::airport_osm::airport`] with its cache folder, the
//! airport's signs and painted lines from [`rustradar_backend::xplane::airport`]), else none: nothing is ever asked. [`AirportOsm::with_source`] sets the source instead (tests,
//! and shots without a fixture folder, which must not reach the network).
//!
//! Each [`AirportOsm::poll`] takes the answers that arrived: a bundle is loaded at now, its signs
//! added when they come (the buildings don't wait for them), and the least recently wanted beyond
//! [`MAX_LOADED`] let go of; a failed one leaves only when it was asked. A bundle loaded or let go of asks for a scene refresh.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustradar_backend::{airport_osm, xplane};
use rustradar_core::model::{Airport, AirportFeature};

use super::Cx;
use super::aircraft::Answer;
use crate::requests::Requests;

/// Bundles kept at once.
pub const MAX_LOADED: usize = 4;

/// An airport whose bundle failed to load is asked again after this long, ms,
/// counted from when it was asked.
pub const RETRY_MS: f64 = 5.0 * 60_000.0;

/// The `--fixture` folder's bundles: `DIR/airport_osm/{ICAO}.json`, as the backend's cache folder
/// names them.
pub const FIXTURE_DIR: &str = airport_osm::CACHE_DIR;

/// An airport's bundle, empty when it has none or it cannot be had.
pub type FeaturesAnswer = Result<Arc<Vec<AirportFeature>>, String>;

/// Where the bundles come from: the backend, the `--fixture` folder, or a test's.
pub trait AirportOsmSource: Send {
    /// The bundle of `icao` (trimmed, upper case, four characters) whose reference point is
    /// `lat`, `lon`.
    fn airport_osm(&mut self, icao: &str, lat: f64, lon: f64) -> Answer<FeaturesAnswer>;

    /// The signs and painted lines of `icao`.
    fn airport_signs(&mut self, _icao: &str) -> Answer<FeaturesAnswer> {
        Answer::ready(Ok(Arc::default()))
    }
}

/// The backend's (Overpass, cached in memory and under the cache folder), on its runtime.
struct BackendSource {
    cache: PathBuf,
    requests: Requests,
}

impl AirportOsmSource for BackendSource {
    fn airport_osm(&mut self, icao: &str, lat: f64, lon: f64) -> Answer<FeaturesAnswer> {
        let (icao, cache) = (icao.to_owned(), self.cache.clone());
        self.requests.request(async move { airport_osm::airport(&icao, lat, lon, &cache).await }).into()
    }

    fn airport_signs(&mut self, icao: &str) -> Answer<FeaturesAnswer> {
        let (icao, cache) = (icao.to_owned(), self.cache.clone());
        self.requests.request(async move { xplane::airport(&icao, &cache).await.map(Arc::new) }).into()
    }
}

/// The `--fixture` folder's [`FIXTURE_DIR`], read when asked.
struct FixtureSource {
    dir: PathBuf,
}

/// The fixture file's bundle for `code`, or why there is none: the features as the backend
/// answers them, its cache file, or a raw Overpass answer.
pub fn read_fixture(dir: &Path, code: &str) -> FeaturesAnswer {
    let path = dir.join(FIXTURE_DIR).join(format!("{code}.json"));
    let error = |e: &dyn std::fmt::Display| format!("fixture {}: {e}", path.display());
    let text = std::fs::read_to_string(&path).map_err(|e| error(&e))?;
    let mut value: serde_json::Value = serde_json::from_str(&text).map_err(|e| error(&e))?;
    if value.get("elements").is_some() {
        return airport_osm::parse(&text).map(Arc::new).map_err(|e| error(&e));
    }
    if let Some(features) = value.get_mut("features") {
        value = features.take();
    }
    serde_json::from_value::<Vec<AirportFeature>>(value).map(Arc::new).map_err(|e| error(&e))
}

impl AirportOsmSource for FixtureSource {
    fn airport_osm(&mut self, icao: &str, _lat: f64, _lon: f64) -> Answer<FeaturesAnswer> {
        Answer::ready(read_fixture(&self.dir, icao))
    }
}

enum Source {
    /// Chosen at the first poll: the fixture folder, else the backend, else none.
    Auto,
    Off,
    On(Box<dyn AirportOsmSource>),
}

/// An airport's code as the bundles are kept by: trimmed, upper case, four characters.
fn code_of(airport: &Airport) -> Option<String> {
    let code = airport.icao.trim().to_uppercase();
    (code.len() == 4 && code.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(code)
}

/// A loaded bundle: its airport's code, when it was last wanted (local ms) and its features.
type Loaded = (String, f64, Arc<Vec<AirportFeature>>);

/// The loaded bundles, the requests out and when each airport was last asked for.
pub struct AirportOsm {
    source: Source,
    /// In the order they loaded.
    loaded: Vec<Loaded>,
    pending: Vec<(String, Answer<FeaturesAnswer>)>,
    /// The signs asked for, taken once their airport's bundle has answered.
    signs: Vec<(String, Answer<FeaturesAnswer>)>,
    tried_at: HashMap<String, f64>,
}

impl Default for AirportOsm {
    fn default() -> Self {
        AirportOsm::with(Source::Auto)
    }
}

impl std::fmt::Debug for AirportOsm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AirportOsm")
            .field("loaded", &self.loaded.iter().map(|(c, ms, f)| (c, ms, f.len())).collect::<Vec<_>>())
            .field("pending", &self.pending.iter().map(|(code, _)| code).collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl AirportOsm {
    fn with(source: Source) -> Self {
        AirportOsm { source, loaded: Vec::new(), pending: Vec::new(), signs: Vec::new(), tried_at: HashMap::new() }
    }

    /// The bundles from `source` instead of the fixture folder or the backend; `None`: from
    /// nowhere (nothing is ever asked).
    pub fn with_source(source: Option<Box<dyn AirportOsmSource>>) -> Self {
        AirportOsm::with(source.map_or(Source::Off, Source::On))
    }

    /// Loads the airport's bundle unless it is loaded (then it was wanted now), asked for, or was
    /// asked for less than [`RETRY_MS`] ago, at the local time `now_ms`. Cheap to repeat every
    /// frame; before the first poll (no source chosen yet) it does nothing.
    pub fn want(&mut self, airport: &Airport, now_ms: f64) {
        let Some(code) = code_of(airport) else { return };
        let Source::On(source) = &mut self.source else { return };
        if let Some((_, wanted, _)) = self.loaded.iter_mut().find(|(c, ..)| *c == code) {
            *wanted = now_ms;
            return;
        }
        let tried = self.tried_at.get(&code).copied().unwrap_or(f64::NEG_INFINITY);
        if self.pending.iter().any(|(c, _)| *c == code) || now_ms - tried < RETRY_MS {
            return;
        }
        self.tried_at.insert(code.clone(), now_ms);
        let answer = source.airport_osm(&code, airport.lat, airport.lon);
        if !self.signs.iter().any(|(c, _)| *c == code) {
            self.signs.push((code.clone(), source.airport_signs(&code)));
        }
        self.pending.push((code, answer));
    }

    /// This frame's step: the source chosen (the first time), the answers that arrived taken.
    pub fn poll(&mut self, cx: &mut Cx<'_>) {
        if matches!(self.source, Source::Auto) {
            self.source = if let Some(dir) = &cx.startup.fixture {
                Source::On(Box::new(FixtureSource { dir: dir.clone() }))
            } else if let (Some(backend), Some(requests)) = (cx.backend, cx.requests) {
                Source::On(Box::new(BackendSource { cache: backend.dirs().cache.clone(), requests: requests.clone() }))
            } else {
                Source::Off
            };
        }
        if self.take_answers(cx.clocks.local_ms) {
            cx.wants.scene = true;
        }
    }

    /// Takes the answers that have arrived at `now` (local ms); whether a bundle was loaded or let
    /// go of.
    fn take_answers(&mut self, now: f64) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.pending.len() {
            let Some(result) = self.pending[i].1.poll() else {
                i += 1;
                continue;
            };
            let (code, _) = self.pending.remove(i);
            match result {
                Ok(features) => {
                    // (let go of later, it may be asked for again at once)
                    self.tried_at.remove(&code);
                    self.loaded.retain(|(c, ..)| *c != code);
                    self.loaded.push((code, now, features));
                    changed = true;
                }
                Err(e) => log::debug!("airport buildings for {code}: {e}"),
            }
        }
        let mut i = 0;
        while i < self.signs.len() {
            let out = self.is_pending(&self.signs[i].0);
            let Some(result) = (if out { None } else { self.signs[i].1.poll() }) else {
                i += 1;
                continue;
            };
            let (code, _) = self.signs.remove(i);
            match result {
                Ok(signs) => {
                    if let Some((.., features)) = self.loaded.iter_mut().find(|(c, ..)| *c == code && !signs.is_empty()) {
                        *features = Arc::new([features.as_slice(), signs.as_slice()].concat());
                        changed = true;
                    }
                }
                // shortcut: without X-Plane's answer the airport goes without signs until it is
                // loaded again; ask again after RETRY_MS if that shows
                Err(e) => log::debug!("airport signs for {code}: {e}"),
            }
        }
        while self.loaded.len() > MAX_LOADED {
            // the least recently wanted (ties: the first loaded)
            let oldest = (0..self.loaded.len()).reduce(|a, b| if self.loaded[b].1 < self.loaded[a].1 { b } else { a });
            let Some(i) = oldest else { break };
            self.loaded.remove(i);
            changed = true;
        }
        changed
    }

    /// The loaded bundle of `code` (trimmed, upper case).
    pub fn features(&self, code: &str) -> Option<&Arc<Vec<AirportFeature>>> {
        self.loaded.iter().find(|(c, ..)| c == code).map(|(_, _, f)| f)
    }

    /// The loaded bundles' codes, in the order they loaded.
    pub fn loaded(&self) -> impl Iterator<Item = &str> + '_ {
        self.loaded.iter().map(|(c, ..)| c.as_str())
    }

    /// Whether a request for `code` is out.
    pub fn is_pending(&self, code: &str) -> bool {
        self.pending.iter().any(|(c, _)| c == code)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use rustradar_core::model::AirportFeatureKind;

    use super::*;

    /// Answers each ask from a channel a test feeds, and counts the asks.
    struct Script {
        asked: Arc<std::sync::Mutex<Vec<String>>>,
        answers: HashMap<String, mpsc::Receiver<FeaturesAnswer>>,
        signs: Option<mpsc::Receiver<FeaturesAnswer>>,
    }

    impl AirportOsmSource for Script {
        fn airport_osm(&mut self, icao: &str, _lat: f64, _lon: f64) -> Answer<FeaturesAnswer> {
            self.asked.lock().unwrap().push(icao.to_owned());
            match self.answers.remove(icao) {
                Some(rx) => rx.into(),
                None => Answer::ready(Err("none".into())),
            }
        }

        fn airport_signs(&mut self, _icao: &str) -> Answer<FeaturesAnswer> {
            self.signs.take().map_or_else(|| Answer::ready(Ok(Arc::default())), Into::into)
        }
    }

    fn airport(icao: &str) -> Airport {
        Airport { icao: icao.into(), lat: 59.65, lon: 17.92, ..Airport::default() }
    }

    fn mast() -> Arc<Vec<AirportFeature>> {
        Arc::new(vec![AirportFeature { kind: AirportFeatureKind::LightMast, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: vec![[17.92, 59.65]], area: false, holes: Vec::new() }])
    }

    #[test]
    fn asks_once_loads_and_lets_the_oldest_go() {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut answers = HashMap::new();
        let mut senders = Vec::new();
        for code in ["AAAA", "BBBB", "CCCC", "DDDD", "EEEE"] {
            let (tx, rx) = mpsc::channel();
            answers.insert(code.to_owned(), rx);
            senders.push(tx);
        }
        let mut osm = AirportOsm::with_source(Some(Box::new(Script { asked: asked.clone(), answers, signs: None })));
        osm.want(&airport(" aaaa "), 0.0);
        osm.want(&airport("AAAA"), 1.0);
        assert_eq!(*asked.lock().unwrap(), ["AAAA"], "asked once while out");
        assert!(osm.is_pending("AAAA"));
        assert!(!osm.take_answers(2.0));
        senders[0].send(Ok(mast())).unwrap();
        assert!(osm.take_answers(3.0));
        assert_eq!(osm.features("AAAA").map(|f| f.len()), Some(1));
        osm.want(&airport("AAAA"), 10.0);
        assert_eq!(asked.lock().unwrap().len(), 1, "a loaded bundle is not asked again");
        for (i, code) in ["BBBB", "CCCC", "DDDD", "EEEE"].into_iter().enumerate() {
            osm.want(&airport(code), 4.0 + i as f64);
            senders[i + 1].send(Ok(mast())).unwrap();
        }
        assert!(osm.take_answers(20.0));
        // AAAA was wanted at 10, the others loaded at 20: all five over the four kept, AAAA goes
        assert_eq!(osm.loaded().collect::<Vec<_>>(), ["BBBB", "CCCC", "DDDD", "EEEE"]);
        osm.want(&airport("AAAA"), 21.0);
        assert_eq!(asked.lock().unwrap().last().unwrap(), "AAAA", "one let go of is asked for again at once");
    }

    #[test]
    fn the_buildings_do_not_wait_for_the_signs() {
        let ((tx, rx), (signs_tx, signs_rx)) = (mpsc::channel(), mpsc::channel());
        let mut osm = AirportOsm::with_source(Some(Box::new(Script { asked: Arc::default(), answers: HashMap::from([("AAAA".to_owned(), rx)]), signs: Some(signs_rx) })));
        osm.want(&airport("AAAA"), 0.0);
        tx.send(Ok(mast())).unwrap();
        assert!(osm.take_answers(1.0));
        assert_eq!(osm.features("AAAA").map(|f| f.len()), Some(1), "shown without its signs");
        signs_tx.send(Ok(mast())).unwrap();
        assert!(osm.take_answers(2.0));
        assert_eq!(osm.features("AAAA").map(|f| f.len()), Some(2), "its signs added");
        assert!(!osm.take_answers(3.0));
    }

    #[test]
    fn a_failed_airport_is_asked_again_after_a_while() {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut osm = AirportOsm::with_source(Some(Box::new(Script { asked: asked.clone(), answers: HashMap::new(), signs: None })));
        osm.want(&airport("ZZZZ"), 0.0);
        assert!(!osm.take_answers(1.0));
        osm.want(&airport("ZZZZ"), RETRY_MS - 1.0);
        assert_eq!(asked.lock().unwrap().len(), 1);
        osm.want(&airport("ZZZZ"), RETRY_MS);
        assert_eq!(asked.lock().unwrap().len(), 2);
        // no code, no ask
        osm.want(&airport("ZZ"), 10.0 * RETRY_MS);
        assert_eq!(asked.lock().unwrap().len(), 2);
        // without a source nothing is asked
        let mut off = AirportOsm::with_source(None);
        off.want(&airport("AAAA"), 0.0);
        assert!(!off.is_pending("AAAA"));
    }

    #[test]
    fn reads_every_fixture_form() {
        let dir = std::env::temp_dir().join(format!("rustradar-airport-osm-fixture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(FIXTURE_DIR)).unwrap();
        let write = |code: &str, v: serde_json::Value| std::fs::write(dir.join(FIXTURE_DIR).join(format!("{code}.json")), v.to_string()).unwrap();
        write("LIST", serde_json::to_value(&*mast()).unwrap());
        write("CACH", serde_json::json!({"fetchedAt": 1, "features": &*mast()}));
        write("OVER", serde_json::json!({"elements": [{"type": "node", "id": 1, "lat": 59.65, "lon": 17.92, "tags": {"man_made": "mast", "tower:type": "lighting"}}]}));
        for code in ["LIST", "CACH", "OVER"] {
            assert_eq!(read_fixture(&dir, code).unwrap(), mast(), "{code}");
        }
        assert!(read_fixture(&dir, "NONE").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
