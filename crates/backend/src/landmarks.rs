//! What stands out on the map that Overture's tiles leave out: chimneys, lighthouses, sea marks
//! level crossings (with the roads and tracks through them), ski lifts and ski slopes, from OpenStreetMap through the Overpass API, a map square of [`ZOOM`] at a time
//! (`map::layers::objects::OSM_MARKS` asks, `scene::objects::marks` reads the answer).
//!
//! Kept on disk for a month (`{tiles}/osm-marks-3/{x}-{y}.json`), one Overpass request of the app's
//! at a time ([`crate::taxiways::overpass_slot`]), none for ten minutes after one failed. The data
//! is © OpenStreetMap contributors (ODbL).

use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::CmdResult;
use crate::taxiways::{URLS, form_encode, overpass_slot};

/// The zoom of the squares asked for (`scene::objects::MARKS_ZOOM`).
pub const ZOOM: u32 = 10;
/// (2: with the level crossings; 3: with the ski lifts and slopes)
const FOLDER: &str = "osm-marks-3";
const MAX_AGE: Duration = Duration::from_secs(30 * 86_400);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// The Overpass QL query for the square `x`/`y`. (A chimney mapped as a building is drawn as one.)
pub fn query(x: u32, y: u32) -> String {
    let n = f64::from(1u32 << ZOOM);
    let lon = |x: u32| f64::from(x) / n * 360.0 - 180.0;
    let lat = |y: u32| (std::f64::consts::PI * (1.0 - 2.0 * f64::from(y) / n)).sinh().atan().to_degrees();
    format!(
        "[out:json][timeout:25][bbox:{:.6},{:.6},{:.6},{:.6}];(\
         nwr[\"man_made\"=\"chimney\"][!\"building\"];\
         nwr[\"man_made\"=\"lighthouse\"];\
         node[\"seamark:type\"~\"^((buoy|beacon)_.*|light_major|light_minor)$\"];\
         node[\"aerialway\"=\"pylon\"];\
         );out tags bb qt;\
         node[\"railway\"=\"level_crossing\"]->.c;.c out tags bb qt;\
         (way(bn.c)[\"highway\"];way(bn.c)[\"railway\"~\"^(rail|light_rail|narrow_gauge|preserved)$\"];);out tags geom qt;\
         (way[\"piste:type\"=\"downhill\"];\
         way[\"aerialway\"~\"^(cable_car|gondola|mixed_lift|chair_lift|drag_lift|t-bar|j-bar|platter|rope_tow)$\"];);out tags geom qt;",
        lat(y + 1),
        lon(x),
        lat(y),
        lon(x + 1),
    )
}

/// [`query`]'s answer as one URL (for `cargo xtask fixtures`).
pub fn url(x: u32, y: u32) -> String {
    format!("{}?data={}", URLS[0], form_encode(&query(x, y)))
}

/// Square `x`/`y`'s answer if it is on disk, however old (for the ground, which does not wait for it).
pub fn kept(tiles: &Path, x: u32, y: u32) -> Option<Vec<u8>> {
    std::fs::read(tiles.join(FOLDER).join(format!("{x}-{y}.json"))).ok()
}

/// The Overpass answer for square `z/x/y` (none for another zoom), kept under `tiles`.
pub async fn tile(tiles: &Path, z: u32, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
    if z != ZOOM || x >> ZOOM != 0 || y >> ZOOM != 0 {
        return Ok(None);
    }
    let file = tiles.join(FOLDER).join(format!("{x}-{y}.json"));
    let kept = std::fs::read(&file).ok();
    let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    if kept.is_some() && age.is_some_and(|a| a < MAX_AGE) {
        return Ok(kept);
    }
    match fetch(x, y).await {
        Ok(answer) => {
            let _ = std::fs::create_dir_all(tiles.join(FOLDER));
            let _ = std::fs::write(&file, &answer);
            Ok(Some(answer))
        }
        Err(e) => kept.map(Some).ok_or(e),
    }
}

async fn fetch(x: u32, y: u32) -> CmdResult<Vec<u8>> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    let http = CLIENT
        .get_or_init(|| fr24::client_builder().user_agent(crate::USER_AGENT).timeout(REQUEST_TIMEOUT).gzip(true).build().ok())
        .as_ref()
        .ok_or("no HTTP client")?;
    // the squares queue among themselves, so an airport waits for one of them at most
    static QUEUE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _queue = QUEUE.lock().await;
    let _slot = overpass_slot().await;
    if FAILED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
        return Err("Overpass failed a moment ago".into());
    }
    let body = format!("data={}", form_encode(&query(x, y)));
    let mut error = String::new();
    for url in URLS {
        let asked = http.post(url).header("Content-Type", "application/x-www-form-urlencoded").body(body.clone()).send().await;
        let answer = match asked.and_then(reqwest::Response::error_for_status) {
            Ok(r) => r.bytes().await,
            Err(e) => Err(e),
        };
        match answer {
            Ok(b) if complete(&b) => return Ok(b.to_vec()),
            Ok(_) => error = "Overpass: not a whole answer".into(),
            Err(e) => error = e.to_string(),
        }
    }
    *FAILED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    Err(error)
}

/// Whether an answer is one (Overpass reports a timeout as a 200 with an error remark).
fn complete(answer: &[u8]) -> bool {
    serde_json::from_slice::<Value>(answer).is_ok_and(|v| v["elements"].is_array() && !v["remark"].as_str().is_some_and(|r| r.contains("error")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_square_s_query_and_its_kept_answer() {
        // Malmö's square: 55.58° to 55.78° north, 12.66° to 13.01° east
        assert!(query(548, 320).contains("[bbox:55.578345,12.656250,55.776573,"), "{}", query(548, 320));
        assert!(complete(br#"{"elements": []}"#));
        assert!(!complete(br#"{"elements": [], "remark": "runtime error: Query timed out"}"#) && !complete(b"busy"));
        let dir = std::env::temp_dir().join(format!("rustradar-landmarks-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
        std::fs::write(dir.join(FOLDER).join("548-320.json"), "kept").unwrap();
        assert_eq!(tile(&dir, ZOOM, 548, 320).await.unwrap().as_deref(), Some(&b"kept"[..]));
        assert_eq!(tile(&dir, 9, 1, 1).await.unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
