//! An airport's buildings and furniture from OpenStreetMap through the Overpass API, for the
//! realistic map: terminals, jet bridges, gates, stands, aprons, the control tower, hangars,
//! floodlight masts and multi-storey car parks (`AirportFeature`s), one bundle per airport.
//!
//! Asked for the airports nearest a realistic view close in, one airport per call, as the taxi
//! lines are ([`crate::taxiways`]): kept in memory and on disk for a month (airports' layouts
//! change slowly), a failure gives an empty bundle and is not asked again for ten minutes, and
//! only one Overpass request of the app's is out at a time ([`crate::taxiways::overpass_slot`]).
//! The data is © OpenStreetMap contributors (ODbL). The airport's signs and painted lines come with
//! it from X-Plane's Scenery Gateway ([`crate::xplane`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::CmdResult;
use crate::taxiways::{URLS, form_encode, icao, now_s, overpass_slot};

pub use rustradar_core::airport_osm::parse;
pub use rustradar_core::model::{AirportFeature as Feature, AirportFeatureKind as Kind};

pub(crate) const USER_AGENT: &str = concat!(
    "RustRadar/",
    env!("CARGO_PKG_VERSION"),
    " (desktop flight radar; airport buildings and floodlights for the 3D map; +https://github.com/felixgoff/RustRadar)"
);
/// A big airport's bundle takes the server some seconds.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Radius around the airport's reference point, metres (the taxi lines' too).
pub const RADIUS_M: f64 = 4_000.0;
/// Refetch after a month; a stale copy is still used if the refetch fails.
const MAX_AGE_S: i64 = 30 * 86_400;
/// After a failure, don't ask again for the same airport for this long.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
/// The cache folder's subfolder: `airport_osm/{ICAO}.json`.
pub const CACHE_DIR: &str = "airport_osm";

/// The cache file: the features with when they were fetched.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cached {
    /// Unix seconds.
    pub fetched_at: i64,
    /// What the query asked for then ([`ASKED`]): a copy from before is fetched again.
    #[serde(default)]
    pub asked: u32,
    pub features: Vec<Feature>,
}

/// Counted up when [`query`] asks for more (1: building parts and roofs).
const ASKED: u32 = 1;

#[derive(Default)]
struct Cache {
    /// By ICAO code.
    features: HashMap<String, Arc<Vec<Feature>>>,
    /// No calls for that airport before this moment: the last one failed.
    failed: HashMap<String, Instant>,
}

fn state() -> &'static tokio::sync::Mutex<Cache> {
    static CACHE: OnceLock<tokio::sync::Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = fr24::client_builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .gzip(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(CLIENT.get_or_init(|| c))
}

/// The Overpass QL query for the bundle within [`RADIUS_M`] of a point.
pub fn query(lat: f64, lon: f64) -> String {
    let around = format!("(around:{RADIUS_M:.0},{lat:.6},{lon:.6})");
    format!(
        "[out:json][timeout:50];(\
         nwr[\"aeroway\"~\"^(terminal|gate|parking_position|jet_bridge|apron|hangar|tower)$\"]{around};\
         nwr[\"building\"~\"^(terminal|hangar|control_tower)$\"]{around};\
         nwr[\"man_made\"~\"^(mast|tower)$\"][\"tower:type\"~\"^(lighting|aircraft_control)$\"]{around};\
         nwr[\"amenity\"=\"parking\"][\"parking\"=\"multi-storey\"]{around};\
         way[\"building\"=\"parking\"]{around};\
         nwr[\"building:part\"]{around};\
         );out geom qt;"
    )
}

async fn fetch(lat: f64, lon: f64) -> Result<Vec<Feature>, String> {
    let http = client()?;
    let body = format!("data={}", form_encode(&query(lat, lon)));
    let _slot = overpass_slot().await;
    let mut last_error = String::new();
    for url in URLS {
        let answer = http
            .post(url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.clone())
            .send()
            .await
            .and_then(|r| r.error_for_status());
        let text = match answer {
            Ok(r) => r.text().await,
            Err(e) => Err(e),
        };
        match text {
            Ok(text) => match parse(&text) {
                Ok(features) => return Ok(features),
                Err(e) => last_error = e,
            },
            Err(e) => last_error = format!("couldn't download the airport's buildings: {e}"),
        }
    }
    Err(last_error)
}

/// The cached copy if it is fresh, otherwise a new download (falling back to the stale copy if the
/// download fails).
async fn load(lat: f64, lon: f64, cache_file: &Path) -> Result<Vec<Feature>, String> {
    let cached = std::fs::read(cache_file).ok().and_then(|bytes| serde_json::from_slice::<Cached>(&bytes).ok());
    if let Some(data) = &cached
        && now_s() - data.fetched_at < MAX_AGE_S
        && data.asked == ASKED
    {
        return Ok(data.features.clone());
    }
    match fetch(lat, lon).await {
        Ok(features) => {
            if let Some(dir) = cache_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let data = Cached { fetched_at: now_s(), asked: ASKED, features };
            if let Ok(bytes) = serde_json::to_vec(&data) {
                let _ = std::fs::write(cache_file, bytes);
            }
            Ok(data.features)
        }
        Err(e) => cached.map(|c| c.features).ok_or(e),
    }
}

/// The airport's bundle (its ICAO code and reference point) within [`RADIUS_M`], from
/// OpenStreetMap. Cached in memory and on disk for a month (under `cache_dir`,
/// [`crate::Dirs::cache`]); empty when it can't be had (offline, Overpass busy).
pub async fn airport(code: &str, lat: f64, lon: f64, cache_dir: &Path) -> CmdResult<Arc<Vec<Feature>>> {
    let code = icao(code).ok_or("not an ICAO airport code")?;
    if !(lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0) {
        return Err("not a position".into());
    }
    // one airport at a time: a second ask for the same one waits for the first answer
    let mut cache = state().lock().await;
    if let Some(features) = cache.features.get(&code) {
        return Ok(features.clone());
    }
    if cache.failed.get(&code).is_some_and(|until| Instant::now() < *until) {
        return Ok(Default::default());
    }
    let file = cache_dir.join(CACHE_DIR).join(format!("{code}.json"));
    // shortcut: without X-Plane's answer the airport goes without signs until the app starts again;
    // ask again after RETRY_AFTER if that shows
    let (osm, xplane) = tokio::join!(load(lat, lon, &file), crate::xplane::airport(&code, cache_dir));
    match osm {
        Ok(mut features) => {
            match xplane {
                Ok(more) => features.extend(more),
                Err(e) => eprintln!("airport signs for {code}: {e}"),
            }
            let features = Arc::new(features);
            cache.failed.remove(&code);
            cache.features.insert(code, features.clone());
            Ok(features)
        }
        Err(e) => {
            eprintln!("airport buildings for {code}: {e}");
            cache.failed.insert(code, Instant::now() + RETRY_AFTER);
            Ok(Default::default())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_query() {
        let q = query(37.619, -122.375);
        assert!(q.contains("(around:4000,37.619000,-122.375000)"));
        assert!(q.contains("tower:type"));
        assert!(q.ends_with("out geom qt;"));
    }

    /// The cache file answers without the network.
    #[tokio::test]
    async fn answers_from_the_cache_folder() {
        let dir = std::env::temp_dir().join(format!("rustradar-airport-osm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(CACHE_DIR)).unwrap();
        let mast = r#"{"elements": [{"type": "node", "id": 1, "lat": 37.6, "lon": -122.4, "tags": {"man_made": "mast", "tower:type": "lighting"}}]}"#;
        let cached = Cached { fetched_at: now_s(), asked: ASKED, features: parse(mast).unwrap() };
        std::fs::write(dir.join(CACHE_DIR).join("ZQAO.json"), serde_json::to_vec(&cached).unwrap()).unwrap();
        let sign = Feature { kind: Kind::Sign, ..cached.features[0].clone() };
        crate::xplane::keep(&dir, "ZQAO", vec![sign]);
        let features = airport("zqao", 37.6, -122.4, &dir).await.unwrap();
        assert_eq!(features.iter().map(|f| f.kind).collect::<Vec<_>>(), [Kind::LightMast, Kind::Sign]);
        assert_eq!(features[0].kind, Kind::LightMast);
        assert!(airport("XY", 0.0, 0.0, &dir).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks the real Overpass API; run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn downloads_san_francisco() {
        let features = fetch(37.619, -122.375).await.unwrap();
        assert!(features.iter().filter(|f| f.kind == Kind::Stand).count() > 100);
        assert!(features.iter().any(|f| f.kind == Kind::LightMast));
    }
}
