//! Sweden's crop fields as farmers report them each year (Jordbruksverket's `Jordbruksskiften`, its
//! latest year), a map square of [`ZOOM`] at a time: the outlines and crop codes as GeoJSON
//! (`scene::crop_fields` reads them into the ground's tiles).
//!
//! Kept on disk for a season (`{tiles}/fields/{x}-{y}.json`), four requests at a time at most, none for
//! two minutes after one failed. The service is Jordbruksverket's, published as open data.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::CmdResult;

/// The zoom of the squares asked for (`scene::crop_fields::ZOOM`).
pub const ZOOM: u32 = 13;
const FOLDER: &str = "fields";
const MAX_AGE: Duration = Duration::from_secs(90 * 86_400);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(2 * 60);

/// The request for the square `x`/`y`.
/// shortcut: at most 3000 fields a square (near Lund there are 130), page through them if one has more.
pub fn url(x: u32, y: u32) -> String {
    let n = f64::from(1u32 << ZOOM);
    let lon = |x: u32| f64::from(x) / n * 360.0 - 180.0;
    let lat = |y: u32| (std::f64::consts::PI * (1.0 - 2.0 * f64::from(y) / n)).sinh().atan().to_degrees();
    format!(
        "https://epub.sjv.se/inspire/inspire/wfs?service=WFS&version=1.1.0&request=GetFeature&typeName=inspire:senaste_arslager_skifte\
         &propertyName=geom,grdkod_mar&maxFeatures=3000&outputFormat=application/json&srsName=EPSG:4326&bbox={:.6},{:.6},{:.6},{:.6},EPSG:4326",
        lon(x),
        lat(y + 1),
        lon(x + 1),
        lat(y),
    )
}

fn file(tiles: &Path, x: u32, y: u32) -> PathBuf {
    tiles.join(FOLDER).join(format!("{x}-{y}.json"))
}

/// The fields of square `x`/`y` on disk under `tiles`, however old, and whether they are this season's.
pub fn kept(tiles: &Path, x: u32, y: u32) -> Option<(Vec<u8>, bool)> {
    let file = file(tiles, x, y);
    let bytes = std::fs::read(&file).ok()?;
    let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    Some((bytes, age.is_some_and(|a| a < MAX_AGE)))
}

/// The fields of square `x`/`y`, this season's: asked for unless they are kept under `tiles`.
pub async fn square(tiles: &Path, x: u32, y: u32) -> CmdResult<Vec<u8>> {
    // (a square has its lane, the one beside it another)
    static LANES: [tokio::sync::Mutex<()>; 4] = [const { tokio::sync::Mutex::const_new(()) }; 4];
    let _lane = LANES[(x as usize + 2 * y as usize) % LANES.len()].lock().await;
    // (asked for twice at once: the first has it by now)
    if let Some((kept, true)) = kept(tiles, x, y) {
        return Ok(kept);
    }
    let answer = fetch(x, y).await?;
    crate::tiles::write_file(&file(tiles, x, y), &answer).map_err(|e| format!("crop fields {x}/{y} not kept: {e}"))?;
    Ok(answer)
}

async fn fetch(x: u32, y: u32) -> CmdResult<Vec<u8>> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    let http = CLIENT
        .get_or_init(|| fr24::client_builder().user_agent(crate::USER_AGENT).timeout(REQUEST_TIMEOUT).gzip(true).build().ok())
        .as_ref()
        .ok_or("no HTTP client")?;
    if FAILED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
        return Err("Jordbruksverket's fields failed a moment ago".into());
    }
    let asked = async { http.get(url(x, y)).send().await?.error_for_status()?.bytes().await };
    let error = match asked.await {
        // (an error of the service's comes as XML with a 200)
        Ok(b) if serde_json::from_slice::<Value>(&b).is_ok_and(|v| v["features"].is_array()) => return Ok(b.to_vec()),
        Ok(_) => "Jordbruksverket's fields: not an answer".to_owned(),
        Err(e) => e.to_string(),
    };
    *FAILED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_square_s_request_and_its_kept_answer() {
        // east of Lund
        assert!(url(4398, 2563).contains("&bbox=13.271484,55.677584,13.315430,55.702355,EPSG:4326"), "{}", url(4398, 2563));
        let dir = std::env::temp_dir().join(format!("rustradar-fields-{}", std::process::id()));
        assert_eq!(kept(&dir, 4398, 2563), None);
        crate::tiles::write_file(&file(&dir, 4398, 2563), b"kept").unwrap();
        assert_eq!(kept(&dir, 4398, 2563), Some((b"kept".to_vec(), true)));
        assert_eq!(square(&dir, 4398, 2563).await.unwrap(), b"kept");
        let old = SystemTime::now() - MAX_AGE;
        std::fs::File::options().append(true).open(file(&dir, 4398, 2563)).unwrap().set_modified(old).unwrap();
        assert_eq!(kept(&dir, 4398, 2563), Some((b"kept".to_vec(), false)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
