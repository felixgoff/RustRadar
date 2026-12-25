//! Writes the poses of `tests/data/golden/motion-*.json` anew from their own events, after a
//! deliberate change of how aircraft move (compare the motion before committing them):
//! `cargo run -p rustradar-core --example motion_golden -- <out dir> <file>...`

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use rustradar_core::model::{Airport, LiveFlight, TaxiLine};
use rustradar_core::motion::aircraft::{Measured, Motion};
use serde_json::{Value, from_value};

/// The file's camelCase measured state (its absent values left out).
fn measured(v: &Value) -> Option<Measured> {
    let v = v.as_object()?;
    let n = |key: &str| v.get(key).and_then(Value::as_f64);
    let flag = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
    Some(Measured {
        position_ms: n("positionMs"),
        lat: n("lat"),
        lon: n("lon"),
        mlat: flag("mlat"),
        seen_ms: n("seenMs").expect("seenMs"),
        on_ground: flag("onGround"),
        alt_baro: n("altBaro"),
        nav_qnh: n("navQnh"),
        gs: n("gs"),
        track: n("track"),
        true_heading: n("trueHeading"),
        mag_heading: n("magHeading"),
        roll: n("roll"),
        track_rate: n("trackRate"),
        baro_rate: n("baroRate"),
        geom_rate: n("geomRate"),
        tas: n("tas"),
        nav_altitude_mcp: n("navAltitudeMcp"),
        nav_altitude_fms: n("navAltitudeFms"),
        nav_heading: n("navHeading"),
        nav_modes: v.get("navModes").map(|m| from_value(m.clone()).expect("navModes")),
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("an output folder");
    for file in args {
        let text = std::fs::read_to_string(&file).expect("a golden file");
        let golden: Value = serde_json::from_str(&text).expect("JSON");
        let airports: Vec<Airport> = from_value(golden["airports"].clone()).expect("airports");
        let ids: Vec<u32> = from_value(golden["ids"].clone()).expect("ids");
        let phases: Vec<String> = from_value(golden["phases"].clone()).expect("phases");
        let (start, step) = (golden["startMs"].as_f64().expect("startMs"), golden["stepMs"].as_f64().expect("stepMs"));
        let mut events = golden["events"].as_array().expect("events").iter().peekable();
        let mut m = Motion::new();
        m.set_airports(&airports.into_iter().map(Arc::new).collect::<Vec<_>>());
        let mut current: HashMap<u32, LiveFlight> = HashMap::new();
        let mut rows = Vec::new();
        for frame in 0..golden["frames"].as_u64().expect("frames") {
            let now = start + frame as f64 * step;
            while let Some(e) = events.next_if(|e| e["atMs"].as_f64().expect("atMs") <= now) {
                match e["type"].as_str().expect("type") {
                    "report" => {
                        let f: LiveFlight = from_value(e["flight"].clone()).expect("flight");
                        current.insert(f.id, f);
                    }
                    "measure" => m.measure(e["id"].as_u64().expect("id") as u32, measured(&e["measured"]).as_ref(), now),
                    "taxiways" => {
                        let lines: Option<Vec<TaxiLine>> = from_value(e["lines"].clone()).expect("lines");
                        m.set_taxiways(e["icao"].as_str().expect("icao"), lines.as_deref());
                    }
                    other => panic!("unknown event {other}"),
                }
            }
            for id in &ids {
                let Some(f) = current.get(id) else { continue };
                let p = m.pose(f, now);
                let phase = phases.iter().position(|n| n == p.phase.as_str()).expect("phase");
                rows.push(format!(
                    "[{frame},{id},{},{},{},{},{},{},{},{},{phase},{}]",
                    p.lon, p.lat, p.alt_ft, p.heading, p.track, p.pitch, p.bank, p.gear, m.drawn_time(*id, now)
                ));
            }
        }
        let head = text.split_once("\"poses\": [").expect("poses").0;
        let name = Path::new(&file).file_name().expect("a file name");
        std::fs::write(Path::new(&out).join(name), format!("{head}\"poses\": [\n{}\n]\n}}\n", rows.join(",\n"))).expect("written");
    }
}
