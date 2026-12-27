//! Sweden's tall obstacles, 100 m and up, with the lights they carry: LFV's list of what stands in the
//! way of aircraft (its AIP, CC BY 4.0), the wind turbines among them with the hub and the rotor of
//! Vindbrukskollen, the county boards' register (free to use with Länsstyrelsen named).
//!
//! Both are had whole and put together ([`join`]) as one list, JSON rows of
//! `[longitude, latitude, kind, light, height, hub, rotor]` (metres; hub and rotor 0 where not known),
//! which `scene::obstacles` puts into the landmarks' tiles. Kept on disk ([`FILE`]) for as long as an
//! edition of the AIP is good; an older one where a new one is not to be had.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::CmdResult;

const FILE: &str = "obstacles.json";
const MAX_AGE: Duration = Duration::from_secs(28 * 86_400);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

const LFV: &str = "https://daim.lfv.se/geoserver/wfs?service=WFS&version=2.0.0&request=GetFeature&typeNames=mais:OBSE&outputFormat=application/json&srsName=EPSG:4326&propertyName=GEOMETRY,TYPE_DESC,LIGHTING_DESC,HEIGHT_VALUE,HEIGHT_UNIT";
/// The turbines that stand, a page of [`PAGE`] from one on.
const REGISTER: &str = "https://ext-geodata-applikationer.lansstyrelsen.se/arcgis/rest/services/VBK/lst_vbk_read/MapServer/5/query?where=1%3D1&outFields=*&outSR=4326&f=json";
const PAGE: usize = 2000;

/// The two lists have a turbine at most this far apart, metres (95 in 100 are in both).
const SAME_M: f64 = 100.0;
/// Heights that differ by more than this are not of one turbine, or are mistaken, metres.
const AGREE_M: f64 = 15.0;

/// `[longitude, latitude, kind, light, height, hub, rotor]`.
type Row = [f64; 7];

/// The list, kept under `tiles`.
pub async fn list(tiles: &Path) -> CmdResult<Vec<u8>> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let file = tiles.join(FILE);
    let fresh = || {
        let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
        if age.is_some_and(|a| a < MAX_AGE) { std::fs::read(&file).ok() } else { None }
    };
    if let Some(kept) = fresh() {
        return Ok(kept);
    }
    let _one = ONE.lock().await;
    // (the first tiles ask together: the first has it by now)
    if let Some(kept) = fresh() {
        return Ok(kept);
    }
    match fetch().await {
        Ok(rows) => {
            let list = serde_json::to_vec(&rows).map_err(|e| e.to_string())?;
            let _ = std::fs::create_dir_all(tiles);
            // (moved into place whole: tiles are read while it is written)
            let new = file.with_extension("new");
            let _ = std::fs::write(&new, &list).and_then(|()| std::fs::rename(&new, &file));
            Ok(list)
        }
        Err(e) => std::fs::read(&file).map_err(|_| e),
    }
}

async fn fetch() -> CmdResult<Vec<Row>> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    let http = CLIENT
        .get_or_init(|| fr24::client_builder().user_agent(crate::USER_AGENT).timeout(REQUEST_TIMEOUT).gzip(true).build().ok())
        .as_ref()
        .ok_or("no HTTP client")?;
    if FAILED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
        return Err("LFV's obstacles failed a moment ago".into());
    }
    let (obstacles, register) = tokio::join!(features(http, LFV), async {
        let mut all = Vec::new();
        loop {
            let page = features(http, &format!("{REGISTER}&resultOffset={}&resultRecordCount={PAGE}", all.len())).await?;
            let last = page.len() < PAGE;
            all.extend(page);
            if last {
                return Ok::<_, String>(all);
            }
        }
    });
    let rows = obstacles.map(|o| {
        // (without the register, every turbine has its height still)
        join(&o, &register.inspect_err(|e| log::warn!("wind turbine register: {e}")).unwrap_or_default())
    });
    if !rows.as_ref().is_ok_and(|r| !r.is_empty()) {
        *FAILED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        return Err(rows.err().unwrap_or_else(|| "LFV's obstacles: none".into()));
    }
    rows
}

/// The `features` of a service's answer (an error of its own comes with a 200).
async fn features(http: &reqwest::Client, url: &str) -> CmdResult<Vec<Value>> {
    let asked = async { http.get(url).send().await?.error_for_status()?.bytes().await };
    let answer = asked.await.map_err(|e| e.to_string())?;
    let mut json: Value = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
    match json["features"].take() {
        Value::Array(features) => Ok(features),
        _ => Err("not an answer".into()),
    }
}

/// `scene::obstacles`' kinds, by LFV's word for it: a wind turbine, a mast, a chimney, or something
/// else, of which only the light is drawn. A crane is gone before long.
fn kind_of(what: &str) -> Option<f64> {
    let what = what.to_lowercase();
    match &*what {
        "wind turbine" => Some(0.0),
        "mast" => Some(1.0),
        w if w.contains("chimney") => Some(2.0),
        "crane" => None,
        _ => Some(3.0),
    }
}

/// `scene::obstacles`' lights, by LFV's codes: not known, steady red, flashing red, flashing white,
/// and flashing white by day with steady red at night.
fn light_of(code: &str) -> f64 {
    match code {
        "FR" => 1.0,
        "FLGR" | "FR/FLGR" => 2.0,
        "FLGW" | "FW" => 3.0,
        "FR/FLGW" => 4.0,
        _ => 0.0,
    }
}

/// LFV's obstacles, the turbines with the hub and rotor of the nearest one in the register, if the two
/// agree and its numbers add up.
fn join(obstacles: &[Value], register: &[Value]) -> Vec<Row> {
    // (squares some 1100 m high and 400 to 640 m wide: what is within SAME_M is in one of the nine round it)
    let square = |lon: f64, lat: f64| ((lon * 100.0).floor() as i64, (lat * 100.0).floor() as i64);
    let mut near: HashMap<(i64, i64), Vec<[f64; 5]>> = HashMap::new();
    for t in register {
        let (at, of) = (&t["geometry"], &t["attributes"]);
        if let [Some(lon), Some(lat), Some(top), Some(hub), Some(rotor)] = [&at["x"], &at["y"], &of["TOTALHOJD"], &of["NAVHOJD"], &of["ROTDIAMETER"]].map(Value::as_f64)
            && rotor > 0.0
            && (hub + 0.5 * rotor - top).abs() <= AGREE_M
        {
            near.entry(square(lon, lat)).or_default().push([lon, lat, top, hub, rotor]);
        }
    }
    let row = |o: &Value| -> Option<Row> {
        let (at, of) = (&o["geometry"]["coordinates"], &o["properties"]);
        let (lon, lat) = (at[0].as_f64()?, at[1].as_f64()?);
        let kind = kind_of(of["TYPE_DESC"].as_str()?)?;
        let height = of["HEIGHT_VALUE"].as_f64().filter(|h| (20.0..=700.0).contains(h) && of["HEIGHT_UNIT"] == "M")?;
        let light = light_of(of["LIGHTING_DESC"].as_str().unwrap_or_default());
        let (x, y) = square(lon, lat);
        let away = |t: &[f64; 5]| ((t[0] - lon) * lat.to_radians().cos()).hypot(t[1] - lat) * 111_320.0;
        let turbine = (-1..=1)
            .flat_map(|i| (-1..=1).map(move |j| (x + i, y + j)))
            .filter_map(|s| near.get(&s))
            .flatten()
            .min_by(|a, b| away(a).total_cmp(&away(b)))
            .filter(|t| kind == 0.0 && away(t) <= SAME_M && (t[2] - height).abs() <= AGREE_M);
        let [hub, rotor] = turbine.map_or([0.0; 2], |t| [t[3], t[4]]);
        Some([lon, lat, kind, light, height, hub, rotor])
    };
    obstacles.iter().filter_map(row).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_turbine_has_its_size_from_the_register() {
        let obstacle = |lon: f64, what: &str, light: Value, height: f64| json!({"geometry": {"coordinates": [lon, 57.0]}, "properties": {"TYPE_DESC": what, "LIGHTING_DESC": light, "HEIGHT_VALUE": height, "HEIGHT_UNIT": "M"}});
        let turbine = |lon: f64, top: Value, hub: f64, rotor: f64| json!({"geometry": {"x": lon, "y": 57.0}, "attributes": {"TOTALHOJD": top, "NAVHOJD": hub, "ROTDIAMETER": rotor}});
        let listed = [
            obstacle(18.0, "Wind turbine", json!("FLGW"), 200.0),
            // (nothing near it in the register; what is there is of another height; its numbers do not add up)
            obstacle(18.1, "Wind turbine", json!("FLGR"), 150.0),
            obstacle(18.2, "Wind turbine", json!("FR"), 150.0),
            obstacle(18.3, "Wind turbine", json!("FR/FLGW"), 150.0),
            obstacle(18.0, "Mast", Value::Null, 335.0),
            obstacle(18.0, "Tower, Chimney", json!("unknown"), 140.0),
            obstacle(18.0, "Church", json!("FR"), 107.0),
            obstacle(18.0, "Crane", json!("FR"), 110.0),
        ];
        // (across a square's edge from it)
        let register = [turbine(17.9995, json!(200), 125.0, 150.0), turbine(18.103, json!(150), 100.0, 100.0), turbine(18.2, json!(75), 45.0, 60.0), turbine(18.3, json!(1), 100.0, 100.0), turbine(18.0, Value::Null, 0.0, 0.0)];
        assert_eq!(
            join(&listed, &register),
            [
                [18.0, 57.0, 0.0, 3.0, 200.0, 125.0, 150.0],
                [18.1, 57.0, 0.0, 2.0, 150.0, 0.0, 0.0],
                [18.2, 57.0, 0.0, 1.0, 150.0, 0.0, 0.0],
                [18.3, 57.0, 0.0, 4.0, 150.0, 0.0, 0.0],
                [18.0, 57.0, 1.0, 0.0, 335.0, 0.0, 0.0],
                [18.0, 57.0, 2.0, 0.0, 140.0, 0.0, 0.0],
                [18.0, 57.0, 3.0, 1.0, 107.0, 0.0, 0.0],
            ]
        );
    }

    #[tokio::test]
    async fn the_kept_list_is_used() {
        let dir = std::env::temp_dir().join(format!("rustradar-obstacles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), "[]").unwrap();
        assert_eq!(list(&dir).await.unwrap(), b"[]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The services as they are: `cargo test -p rustradar-backend -- --ignored the_services`, the list
    /// left in `$OBSTACLES_OUT` if that is set.
    #[tokio::test]
    #[ignore = "asks LFV and Länsstyrelsen"]
    async fn the_services_answer() {
        let rows = fetch().await.unwrap();
        let turbines: Vec<&Row> = rows.iter().filter(|r| r[2] == 0.0).collect();
        let sized = turbines.iter().filter(|r| r[5] > 0.0).count();
        eprintln!("{} obstacles, {} turbines, {sized} with their size", rows.len(), turbines.len());
        assert!(rows.len() > 5000 && sized * 10 > turbines.len() * 8);
        if let Some(out) = std::env::var_os("OBSTACLES_OUT") {
            std::fs::write(out, serde_json::to_vec(&rows).unwrap()).unwrap();
        }
    }
}
