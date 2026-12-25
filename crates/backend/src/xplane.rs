//! An airport's taxiway signs and painted lines from X-Plane's Scenery Gateway
//! (<https://gateway.x-plane.com>): its recommended scenery's `apt.dat`, read into the airport's
//! bundle ([`crate::airport_osm::airport`]) as [`Kind::Sign`]s and [`Kind::PaintLine`]s.
//!
//! The Gateway answers without a login: the airport names its recommended scenery, the scenery is
//! JSON holding a zip (base64) with `{ICAO}.dat` in it (apt.dat 12.00's text) and, for an airport
//! with scenery, `{ICAO}.txt` (its objects as DSF text: more painted lines, [`scenery_lines`]).
//! Kept on disk for a month under [`CACHE_DIR`], as OpenStreetMap's part is. The data is its
//! contributors', under the GNU GPL: the app shows it and never ships it.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine;
use serde_json::Value;

use crate::airport_osm::{Cached, Feature, Kind};
use crate::taxiways::now_s;

const API: &str = "https://gateway.x-plane.com/apiv1";
/// (it is waited for with OpenStreetMap's part: not for long)
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_AGE_S: i64 = 30 * 86_400;
/// The cache folder's subfolder: `xplane/{ICAO}.json`.
pub const CACHE_DIR: &str = "xplane";
/// Counted up when [`fetch`] reads more: a copy from before is fetched again.
const ASKED: u32 = 2;
/// The most a file may unzip to (Paris's `apt.dat` is 1.4 MB, its scenery 9.5 MB).
const MAX_FILE_BYTES: u64 = 32 << 20;
/// A sign's face height by its size code (1 to 3: taxiway signs, 4 and 5: distance remaining), metres.
const FACE_M: [f64; 5] = [0.46, 0.61, 0.76, 1.2, 0.76];

/// `code`'s signs and lines: the copy under `cache_dir` if it is fresh, else the Gateway's (else the
/// old copy). None for an airport the Gateway doesn't have.
pub async fn airport(code: &str, cache_dir: &Path) -> Result<Vec<Feature>, String> {
    let file = cache_dir.join(CACHE_DIR).join(format!("{code}.json"));
    let cached = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Cached>(&b).ok());
    if let Some(c) = &cached
        && now_s() - c.fetched_at < MAX_AGE_S
        && c.asked == ASKED
    {
        return Ok(cached.map(|c| c.features).unwrap_or_default());
    }
    match fetch(code).await {
        Ok(features) => {
            keep(cache_dir, code, features.clone());
            Ok(features)
        }
        Err(e) => cached.map(|c| c.features).ok_or(e),
    }
}

/// Writes `code`'s copy.
pub(crate) fn keep(cache_dir: &Path, code: &str, features: Vec<Feature>) {
    let dir = cache_dir.join(CACHE_DIR);
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(bytes) = serde_json::to_vec(&Cached { fetched_at: now_s(), asked: ASKED, features }) {
        let _ = std::fs::write(dir.join(format!("{code}.json")), bytes);
    }
}

async fn fetch(code: &str) -> Result<Vec<Feature>, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let http = CLIENT
        .get_or_init(|| fr24::client_builder().user_agent(crate::USER_AGENT).timeout(TIMEOUT).gzip(true).build().ok())
        .as_ref()
        .ok_or("no HTTP client")?;
    let ask = async |path: String| -> Result<Option<Value>, String> {
        let answer = http.get(format!("{API}/{path}")).send().await.map_err(|e| e.to_string())?;
        if answer.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        answer.error_for_status().map_err(|e| e.to_string())?.json().await.map(Some).map_err(|e| e.to_string())
    };
    let Some(airport) = ask(format!("airport/{code}")).await? else { return Ok(Vec::new()) };
    let Some(id) = airport["airport"]["recommendedSceneryId"].as_u64() else { return Ok(Vec::new()) };
    let scenery = ask(format!("scenery/{id}")).await?.ok_or("its scenery is gone")?;
    let blob = scenery["scenery"]["masterZipBlob"].as_str().ok_or("a scenery without its zip")?;
    let zip = base64::engine::general_purpose::STANDARD.decode(blob).map_err(|e| e.to_string())?;
    let mut features = parse(&unzip(&zip, ".dat").ok_or("no apt.dat in its zip")?);
    features.extend(unzip(&zip, ".txt").map(|text| scenery_lines(&text)).unwrap_or_default());
    Ok(features)
}

/// The text of the first file ending in `ext` in a zip (stored or deflated).
fn unzip(zip: &[u8], ext: &str) -> Option<String> {
    let u16_at = |at: usize| Some(usize::from(u16::from_le_bytes(zip.get(at..at + 2)?.try_into().ok()?)));
    let u32_at = |at: usize| usize::try_from(u32::from_le_bytes(zip.get(at..at + 4)?.try_into().ok()?)).ok();
    let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let (count, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    for _ in 0..count {
        if zip.get(at..at + 4)? != b"PK\x01\x02" {
            return None;
        }
        let name = u16_at(at + 28)?;
        if zip.get(at + 46..at + 46 + name)?.ends_with(ext.as_bytes()) {
            let local = u32_at(at + 42)?;
            let from = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let data = zip.get(from..from + u32_at(at + 20)?)?;
            let mut out = Vec::new();
            match u16_at(at + 10)? {
                0 => out.extend_from_slice(data),
                8 => {
                    flate2::read::DeflateDecoder::new(data).take(MAX_FILE_BYTES).read_to_end(&mut out).ok()?;
                }
                _ => return None,
            }
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
        at += 46 + name + u16_at(at + 30)? + u16_at(at + 32)?;
    }
    None
}

fn feature(kind: Kind, r#ref: &str, points: Vec<[f64; 2]>) -> Feature {
    Feature { kind, r#ref: Some(r#ref.to_owned()), height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points, area: false, holes: Vec::new() }
}

/// A node of a pavement's edge or a line: its place, its Bézier control point (`[lon, lat]`), and
/// the painted line on from it (0: none).
struct Node {
    at: [f64; 2],
    control: Option<[f64; 2]>,
    line: u32,
}

/// The signs and painted lines of an `apt.dat`.
pub fn parse(dat: &str) -> Vec<Feature> {
    let mut out = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    // (an airport's boundary, 130, has nodes too, and no paint)
    let mut painted = false;
    for row in dat.lines() {
        let mut words = row.split_whitespace();
        let Some(code) = words.next().and_then(|w| w.parse::<u32>().ok()) else { continue };
        match code {
            20 => {
                let Some((at, heading, size, text)) = sign_row(row) else { continue };
                let ahead = 10.0 / 111_320.0;
                let (east, north) = heading.to_radians().sin_cos();
                let there = [at[0] + ahead * east / at[1].to_radians().cos().max(0.01), at[1] + ahead * north];
                out.push(Feature { height_m: Some(FACE_M[size - 1]), ..feature(Kind::Sign, text, vec![at, there]) });
            }
            100..=130 if !(111..=116).contains(&code) => {
                nodes.clear();
                painted = code != 130;
            }
            111..=116 if painted => {
                let mut number = || words.next().and_then(|w| w.parse::<f64>().ok()).filter(|v| v.is_finite());
                let mut place = || {
                    let (lat, lon) = (number()?, number()?);
                    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some([lon, lat])
                };
                let Some(at) = place() else { continue };
                let control = if code % 2 == 0 { place() } else { None };
                let line = words.filter_map(|w| w.parse::<u32>().ok()).find(|c| (1..100).contains(c)).unwrap_or(0);
                nodes.push(Node { at, control, line });
                if code >= 113 {
                    lines(&nodes, code < 115, &mut out);
                    nodes.clear();
                }
            }
            _ => {}
        }
    }
    out
}

/// The painted lines of a scenery's DSF text: its polygons of a `lib/airport/lines/{code}_*.lin`,
/// the code apt.dat's. The polygon types are named after the polygons that use them.
fn scenery_lines(text: &str) -> Vec<Feature> {
    let types: Vec<u32> = text
        .lines()
        .filter_map(|row| row.strip_prefix("POLYGON_DEF "))
        .map(|name| name.trim().strip_prefix("lib/airport/lines/").filter(|n| n.ends_with(".lin")).and_then(|n| n.split('_').next()?.parse().ok()).unwrap_or(0))
        .collect();
    let mut out = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    let (mut line, mut closed) = (0, false);
    for row in text.lines() {
        let mut words = row.split_whitespace();
        match words.next() {
            Some("BEGIN_POLYGON") => {
                line = words.next().and_then(|w| types.get(w.parse::<usize>().ok()?).copied()).unwrap_or(0);
                closed = words.next() == Some("1");
            }
            Some("POLYGON_POINT") if line > 0 => {
                let v: Vec<f64> = words.filter_map(|w| w.parse().ok()).collect();
                let place = |at: usize| v.get(at..at + 2).filter(|p| p[0].abs() <= 180.0 && p[1].abs() <= 90.0).map(|p| [p[0], p[1]]);
                if let Some(at) = place(0) {
                    nodes.push(Node { at, control: place(2), line });
                }
            }
            Some("END_WINDING") => {
                lines(&nodes, closed, &mut out);
                nodes.clear();
            }
            _ => {}
        }
    }
    out
}

/// A sign's row: `20 lat lon heading 0 size text`.
fn sign_row(row: &str) -> Option<([f64; 2], f64, usize, &str)> {
    let mut w = row.split_whitespace().skip(1);
    let mut number = || w.next()?.parse::<f64>().ok().filter(|v| v.is_finite());
    let (lat, lon, heading) = (number()?, number()?, number()?);
    let size = w.nth(1)?.parse::<usize>().ok().filter(|s| (1..=FACE_M.len()).contains(s))?;
    let text = w.next()?;
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some(([lon, lat], heading, size, text))
}

/// The painted lines along `nodes` (a loop when `closed`): one per run of the same line type, its
/// curves in straight pieces.
fn lines(nodes: &[Node], closed: bool, out: &mut Vec<Feature>) {
    let mut run: (u32, Vec<[f64; 2]>) = (0, Vec::new());
    let mut finish = |(line, points): (u32, Vec<[f64; 2]>)| {
        if line > 0 && points.len() > 1 {
            out.push(feature(Kind::PaintLine, &line.to_string(), points));
        }
    };
    let segments = if closed { nodes.len() } else { nodes.len().saturating_sub(1) };
    for i in 0..segments {
        let (a, b) = (&nodes[i], &nodes[(i + 1) % nodes.len()]);
        if a.line != run.0 {
            finish(std::mem::replace(&mut run, (a.line, vec![a.at])));
        }
        if a.line == 0 {
            continue;
        }
        // (a node's control point is on its way out: on its way in, the mirror of it)
        let into = b.control.map(|c| [2.0 * b.at[0] - c[0], 2.0 * b.at[1] - c[1]]);
        let bend = match (a.control, into) {
            (None, None) => None,
            (Some(c), None) | (None, Some(c)) => {
                // (a quadratic curve as a cubic one)
                let toward = |p: [f64; 2]| [p[0] + (c[0] - p[0]) * 2.0 / 3.0, p[1] + (c[1] - p[1]) * 2.0 / 3.0];
                Some([toward(a.at), toward(b.at)])
            }
            (Some(c), Some(d)) => Some([c, d]),
        };
        if let Some([c, d]) = bend {
            let k = a.at[1].to_radians().cos();
            let metres = ((b.at[0] - a.at[0]) * k).hypot(b.at[1] - a.at[1]) * 111_320.0;
            let steps = (metres / 4.0).ceil().clamp(2.0, 16.0) as usize;
            for s in 1..steps {
                let t = s as f64 / steps as f64;
                let u = 1.0 - t;
                let at = |k: usize| u * u * u * a.at[k] + 3.0 * u * u * t * c[k] + 3.0 * u * t * t * d[k] + t * t * t * b.at[k];
                run.1.push([at(0), at(1)].map(|v| (v * 1e7).round() / 1e7));
            }
        }
        run.1.push(b.at);
    }
    finish(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAT: &str = "I
1200 Generated by WorldEditor

1     26 0 0 ESMS Malmo
20  55.52574374  013.37597348 90.0 0 3 {@L}Y{@Y}E{^r}
20  55.5  013.3 90.0 0 9 {@L}Y
110 1 0.25 0.0 apron
111  55.0 13.0 3 102
111  55.0 13.001 3
111  55.001 13.001
113  55.001 13.0 20
120 a hold
112  55.0 13.0 55.0 13.001 54
111  55.001 13.002 1
115  55.002 13.002
130 the boundary
111  55.0 13.0 1
113  55.1 13.0 1
";

    #[test]
    fn reads_signs_and_painted_lines() {
        let all = parse(DAT);
        let signs: Vec<_> = all.iter().filter(|f| f.kind == Kind::Sign).collect();
        assert_eq!(signs.len(), 1, "one of an unknown size is left out");
        assert_eq!((signs[0].r#ref.as_deref(), signs[0].height_m), (Some("{@L}Y{@Y}E{^r}"), Some(0.76)));
        // (who reads it looks east)
        let [[x0, y0], [x1, y1]] = signs[0].points[..] else { panic!() };
        assert!(x1 > x0 && (y1 - y0).abs() < 1e-9);
        let lines: Vec<_> = all.iter().filter(|f| f.kind == Kind::PaintLine).map(|f| (f.r#ref.clone().unwrap(), f.points.len())).collect();
        // the apron's two yellow edges in one, its closing white one, the curve in pieces, the line on
        assert_eq!(lines, [("3".into(), 3), ("20".into(), 2), ("54".into(), 17), ("1".into(), 2)]);
        let curve = all.iter().find(|f| f.r#ref.as_deref() == Some("54")).unwrap();
        // (out along its control point: east first)
        assert!(curve.points[1][0] - 13.0 > 5.0 * (curve.points[1][1] - 55.0));
    }

    #[test]
    fn reads_the_scenery_s_painted_lines() {
        let text = "BEGIN_POLYGON 1 0 2
BEGIN_WINDING
POLYGON_POINT 13.0 55.0
POLYGON_POINT 13.001 55.0
END_WINDING
END_POLYGON
BEGIN_POLYGON 0 1 2
BEGIN_WINDING
POLYGON_POINT 13.0 55.0
POLYGON_POINT 13.001 55.0
END_WINDING
END_POLYGON
BEGIN_POLYGON 2 1 4
BEGIN_WINDING
POLYGON_POINT 13.0 55.0 13.0 55.0
POLYGON_POINT 13.001 55.0 13.001 55.0
POLYGON_POINT 13.001 55.001 13.001 55.001
END_WINDING
END_POLYGON
POLYGON_DEF lib/airport/pavement/asphalt_1D.pol
POLYGON_DEF lib/airport/lines/60_single_taxi_wide_b.lin
POLYGON_DEF lib/airport/lines/20_road_edge.lin
";
        let all = scenery_lines(text);
        let refs: Vec<_> = all.iter().map(|f| f.r#ref.as_deref().unwrap()).collect();
        assert_eq!(refs, ["60", "20"], "the pavement is no line");
        assert_eq!(all[0].points, [[13.0, 55.0], [13.001, 55.0]]);
        assert_eq!(all[1].points.first(), all[1].points.last(), "a closed one ends where it began");
    }

    #[test]
    fn unzips_the_airport_s_file() {
        // `a.txt` stored and `ZZZZ.dat` ("20 x\n" twenty times) deflated, by Python's zipfile
        let zip = base64::engine::general_purpose::STANDARD.decode(ZIP).unwrap();
        assert_eq!(unzip(&zip, ".dat").unwrap(), "20 x\n".repeat(20));
        assert_eq!(unzip(&zip[..zip.len() - 30], ".dat"), None);
        assert_eq!(unzip(b"no zip", ".dat"), None);
    }

    const ZIP: &str = "UEsDBBQAAAAAAKGImV2GphA2BQAAAAUAAAAFAAAAYS50eHRoZWxsb1BLAwQUAAAACAChiJldNF6q2QoAAABkAAAACAAAAFpaWlouZGF0MzJQqOAyoi0BAFBLAQIUAxQAAAAAAKGImV2GphA2BQAAAAUAAAAFAAAAAAAAAAAAAACAAQAAAABhLnR4dFBLAQIUAxQAAAAIAKGImV00XqrZCgAAAGQAAAAIAAAAAAAAAAAAAACAASgAAABaWlpaLmRhdFBLBQYAAAAAAgACAGkAAABYAAAAAAA=";

    /// Asks the real Gateway; run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn downloads_malmo() {
        let all = fetch("ESMS").await.unwrap();
        assert!(all.iter().filter(|f| f.kind == Kind::Sign).count() > 30);
        assert!(all.iter().filter(|f| f.kind == Kind::PaintLine).count() > 50);
    }
}
