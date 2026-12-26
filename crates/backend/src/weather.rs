//! The weather where the map is looking, for the realistic map's light: how
//! cloudy and foggy it is, and whether it rains or snows. From MET Norway's
//! Locationforecast (api.met.no, CC BY 4.0), which asks to be told who is
//! calling (the client's User-Agent) and to be asked no more often than its
//! answers go stale: each place is kept for ten minutes. With it the wind, and in northern Europe how
//! high the sea is, from its Oceanforecast.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::CmdResult;

const FORECAST: &str = "https://api.met.no/weatherapi/locationforecast/2.0/complete";
const OCEAN: &str = "https://api.met.no/weatherapi/oceanforecast/2.0/complete";
/// Where Oceanforecast may have an answer (the seas round northern Europe, the Arctic): south, west,
/// north, east.
const OCEAN_BOX: [f64; 4] = [49.0, -32.0, 84.0, 60.0];
/// A place's weather is kept this long (MET's own answers are good for about half an hour).
const FRESH: Duration = Duration::from_secs(600);
/// Places this close share their weather: about 10 km.
const GRID_DEG: f64 = 0.1;
const MAX_CACHED: usize = 256;

// The weather now, as the realistic map needs it: `rustradar_core::model`.
pub use rustradar_core::model::Weather;

/// The weather in a Locationforecast answer: its first (current) time step.
pub fn parse(body: &Value) -> Option<Weather> {
    let step = body["properties"]["timeseries"].get(0)?;
    let now = &step["data"]["instant"]["details"];
    let next = &step["data"]["next_1_hours"];
    let fraction = |v: &Value| v.as_f64().map(|p| (p / 100.0).clamp(0.0, 1.0));
    Some(Weather {
        cloud: fraction(&now["cloud_area_fraction"])?,
        cloud_low: fraction(&now["cloud_area_fraction_low"]).unwrap_or(0.0),
        fog: fraction(&now["fog_area_fraction"]).unwrap_or(0.0),
        precipitation: next["details"]["precipitation_amount"].as_f64().unwrap_or(0.0).max(0.0),
        symbol: next["summary"]["symbol_code"].as_str().unwrap_or("").to_owned(),
        temperature: now["air_temperature"].as_f64().unwrap_or(10.0),
        sea_level_hpa: now["air_pressure_at_sea_level"].as_f64(),
        wind: now["wind_speed"].as_f64().zip(now["wind_from_direction"].as_f64()).map(|(speed, from)| {
            let (east, north) = from.to_radians().sin_cos();
            [-speed * east, -speed * north]
        }),
        waves: None,
    })
}

/// How high the sea is now in an Oceanforecast answer, metres.
fn parse_waves(body: &Value) -> Option<f64> {
    body["properties"]["timeseries"][0]["data"]["instant"]["details"]["sea_surface_wave_height"].as_f64()
}

/// One of MET's answers.
async fn ask(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let call = crate::devlog::start("MET Norway", "GET", url, None);
    let answer = async {
        let response = client.get(url).send().await.map_err(|e| format!("can't reach MET Norway: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("MET Norway answered {status}"));
        }
        response.bytes().await.map_err(|e| e.to_string())
    }
    .await;
    if let Some(c) = call {
        match &answer {
            Ok(body) => c.finish(200, body),
            Err(e) => c.fail(e),
        }
    }
    serde_json::from_slice(&answer?).map_err(|e| e.to_string())
}

/// The grid cell a place's weather is kept under.
fn cell(lat: f64, lon: f64) -> (i32, i32) {
    ((lat / GRID_DEG).round() as i32, (lon / GRID_DEG).round() as i32)
}

type Cache = HashMap<(i32, i32), (Instant, Weather)>;
fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The weather at `lat`, `lon` now.
pub async fn at(lat: f64, lon: f64) -> CmdResult<Weather> {
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 {
        return Err("no such place".into());
    }
    let key = cell(lat, lon);
    if let Some((at, weather)) = cache().lock().map_err(|e| e.to_string())?.get(&key)
        && at.elapsed() < FRESH
    {
        return Ok(weather.clone());
    }
    // the cell's middle, to two decimals as MET asks (no more than four)
    let (clat, clon) = (key.0 as f64 * GRID_DEG, key.1 as f64 * GRID_DEG);
    let place = format!("?lat={clat:.2}&lon={clon:.2}");
    let client = crate::rail::http().ok_or("no HTTP client")?;
    let [south, west, north, east] = OCEAN_BOX;
    let ocean = async {
        if !(south..=north).contains(&clat) || !(west..=east).contains(&clon) {
            return None;
        }
        // (on land and past its seas it has none: the wind tells then)
        parse_waves(&ask(client, &format!("{OCEAN}{place}")).await.ok()?)
    };
    let forecast_url = format!("{FORECAST}{place}");
    let (body, waves) = futures_util::future::join(ask(client, &forecast_url), ocean).await;
    let weather = Weather { waves, ..parse(&body?).ok_or("MET Norway's answer had no weather in it")? };
    let mut cache = cache().lock().map_err(|e| e.to_string())?;
    if cache.len() >= MAX_CACHED {
        cache.retain(|_, (at, _)| at.elapsed() < FRESH);
    }
    cache.insert(key, (Instant::now(), weather.clone()));
    Ok(weather)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_weather_now_is_read_from_the_first_time_step() {
        let body = json!({"properties": {"timeseries": [
            {"time": "2026-10-16T17:00:00Z", "data": {
                "instant": {"details": {"cloud_area_fraction": 99.5, "cloud_area_fraction_low": 95.6, "fog_area_fraction": 0.0, "air_temperature": 15.7, "air_pressure_at_sea_level": 1016.4}},
                "next_1_hours": {"summary": {"symbol_code": "cloudy"}, "details": {"precipitation_amount": 0.2}}
            }},
            {"time": "2026-10-16T18:00:00Z", "data": {"instant": {"details": {"cloud_area_fraction": 0.0}}}}
        ]}});
        let w = parse(&body).unwrap();
        assert!((w.cloud - 0.995).abs() < 1e-9);
        assert!((w.cloud_low - 0.956).abs() < 1e-9);
        assert_eq!(w.fog, 0.0);
        assert_eq!(w.symbol, "cloudy");
        assert!((w.precipitation - 0.2).abs() < 1e-9);
        assert!((w.temperature - 15.7).abs() < 1e-9);
        assert_eq!(w.sea_level_hpa, Some(1016.4));
        assert_eq!(w.wind, None);
    }

    #[test]
    fn the_wind_blows_to_the_other_side_of_where_it_is_from() {
        let body = json!({"properties": {"timeseries": [{"data": {"instant": {"details": {
            "cloud_area_fraction": 0.0, "wind_speed": 8.0, "wind_from_direction": 270.0, "sea_surface_wave_height": 1.3}}}}]}});
        let [east, north] = parse(&body).unwrap().wind.unwrap();
        assert!((east - 8.0).abs() < 1e-9 && north.abs() < 1e-9);
        assert_eq!(parse_waves(&body), Some(1.3));
        assert_eq!(parse_waves(&json!({})), None);
    }

    #[test]
    fn an_answer_without_weather_is_none() {
        assert_eq!(parse(&json!({})), None);
        assert_eq!(parse(&json!({"properties": {"timeseries": []}})), None);
    }

    #[test]
    fn nearby_places_share_a_cell() {
        assert_eq!(cell(55.604, 13.001), cell(55.596, 12.996));
        assert_ne!(cell(55.604, 13.001), cell(55.704, 13.001));
    }
}
