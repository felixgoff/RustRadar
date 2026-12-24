//! An airport's buildings and furniture as OpenStreetMap maps them, from an Overpass `out geom`
//! answer ([`parse`]): terminals, jet bridges, gates, stands, aprons, the control tower, hangars,
//! floodlight masts and multi-storey car parks, as [`AirportFeature`]s. The backend asks Overpass
//! for them (`RS:airport_osm.rs`); the realistic map lights and builds from them. The data is ©
//! OpenStreetMap contributors (ODbL).

use serde_json::Value;

use crate::model::{AirportFeature as Feature, AirportFeatureKind as Kind};

/// Overpass reports a timeout or lack of memory as a 200 with no elements and an error remark:
/// that is a failure, not an empty area.
fn overpass_failed(json: &Value) -> Result<(), String> {
    match json["remark"].as_str() {
        Some(remark) if remark.contains("error") => Err(format!("Overpass: {remark}")),
        _ => Ok(()),
    }
}

/// What an element's tags make it, if anything the bundle keeps.
fn kind_of(tags: &Value) -> Option<Kind> {
    let tag = |k: &str| tags[k].as_str().unwrap_or_default();
    let tower_type = tag("tower:type");
    if matches!(tag("man_made"), "mast" | "tower") && tower_type == "lighting" {
        return Some(Kind::LightMast);
    }
    match tag("aeroway") {
        "terminal" => return Some(Kind::Terminal),
        "jet_bridge" => return Some(Kind::JetBridge),
        "gate" => return Some(Kind::Gate),
        "parking_position" => return Some(Kind::Stand),
        "apron" => return Some(Kind::Apron),
        "tower" => return Some(Kind::Tower),
        "hangar" => return Some(Kind::Hangar),
        _ => {}
    }
    if tag("man_made") == "tower" && tower_type == "aircraft_control" {
        return Some(Kind::Tower);
    }
    match tag("building") {
        "terminal" => return Some(Kind::Terminal),
        "hangar" => return Some(Kind::Hangar),
        "control_tower" => return Some(Kind::Tower),
        "parking" => return Some(Kind::ParkingDeck),
        _ => {}
    }
    if !matches!(tag("building:part"), "" | "no") {
        return Some(Kind::BuildingPart);
    }
    (tag("amenity") == "parking" && tag("parking") == "multi-storey").then_some(Kind::ParkingDeck)
}

/// A length tag in metres: `"20"`, `"20 m"`, `"67.36"`, `"65 ft"`, `"65'"`; none if not a number.
pub fn metres(v: &str) -> Option<f64> {
    let v = v.trim();
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let n: f64 = v[..end].parse().ok()?;
    let unit = v[end..].trim();
    let m = match unit {
        "" | "m" => n,
        "ft" | "'" | "feet" => n * 0.3048,
        _ => return None,
    };
    (m.is_finite() && m > 0.0 && m < 1000.0).then_some(m)
}

fn round(v: f64) -> f64 {
    (v * 1e7).round() / 1e7
}

/// `[lon, lat]` points of an Overpass `geometry` list.
fn points(geometry: &Value) -> Vec<[f64; 2]> {
    geometry
        .as_array()
        .map(|g| {
            g.iter()
                .filter_map(|p| {
                    let lat = p["lat"].as_f64().filter(|v| v.abs() <= 90.0)?;
                    let lon = p["lon"].as_f64().filter(|v| v.abs() <= 180.0)?;
                    Some([round(lon), round(lat)])
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Joins a multipolygon's outer ways into closed rings (ways that share their ends, in any
/// direction); pieces that close nothing are dropped.
pub fn rings(mut pieces: Vec<Vec<[f64; 2]>>) -> Vec<Vec<[f64; 2]>> {
    let mut out = Vec::new();
    pieces.retain(|p| p.len() >= 2);
    while let Some(mut ring) = pieces.pop() {
        loop {
            if ring.len() >= 4 && ring.first() == ring.last() {
                out.push(ring);
                break;
            }
            let end = *ring.last().expect("two points at least");
            let Some(i) = pieces.iter().position(|p| p[0] == end || p[p.len() - 1] == end) else { break };
            let mut next = pieces.swap_remove(i);
            if next[0] != end {
                next.reverse();
            }
            ring.extend_from_slice(&next[1..]);
        }
    }
    out
}

/// Whether the closed ring `ring` holds `[lon, lat]` (even-odd).
pub fn contains(ring: &[[f64; 2]], [x, y]: [f64; 2]) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().skip(1)) {
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
    }
    inside
}

/// The features in an Overpass `out geom` JSON answer. Elements of no kind the bundle keeps, and
/// ones without a located point, are left out; a closed way of an areal kind is an area, a
/// multipolygon one area per outer ring, with its inner rings as its holes.
pub fn parse(body: &str) -> Result<Vec<Feature>, String> {
    let json: Value = serde_json::from_str(body).map_err(|e| format!("bad Overpass answer: {e}"))?;
    overpass_failed(&json)?;
    let elements = json["elements"].as_array().ok_or("the Overpass answer has no elements")?;
    let mut out = Vec::new();
    for el in elements {
        let tags = &el["tags"];
        let Some(kind) = kind_of(tags) else { continue };
        let tag = |k: &str| tags[k].as_str().map(str::trim).filter(|s| !s.is_empty());
        let r#ref = tag("ref").map(str::to_owned);
        let height_m = tag("height").and_then(metres);
        let levels = tag("building:levels").or_else(|| tag("levels")).and_then(|v| v.parse::<f64>().ok()).filter(|l| l.is_finite() && *l > 0.0 && *l < 200.0);
        // (a level counted at its building's own storey height where both are mapped, else 4 m)
        let storey = height_m.zip(levels).map_or(4.0, |(h, l)| h / l);
        let min_height_m = tag("min_height").and_then(metres).or_else(|| tag("building:min_level").and_then(|v| v.parse::<f64>().ok()).filter(|l| (1.0..200.0).contains(l)).map(|l| l * storey));
        let roof = tag("roof:shape").map(str::to_owned);
        let roof_height_m = tag("roof:height").and_then(metres);
        let feature = |points: Vec<[f64; 2]>, area: bool| Feature {
            kind,
            r#ref: r#ref.clone(),
            height_m,
            levels,
            min_height_m,
            roof: roof.clone(),
            roof_height_m,
            points,
            area,
            holes: Vec::new(),
        };
        match el["type"].as_str() {
            Some("node") => {
                let (Some(lat), Some(lon)) = (el["lat"].as_f64(), el["lon"].as_f64()) else { continue };
                if lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                    out.push(feature(vec![[round(lon), round(lat)]], false));
                }
            }
            Some("way") => {
                let pts = points(&el["geometry"]);
                if pts.is_empty() {
                    continue;
                }
                let closed = pts.len() >= 4 && pts.first() == pts.last();
                let area = closed && kind.is_areal() && tags["area"].as_str() != Some("no");
                out.push(feature(pts, area));
            }
            Some("relation") => {
                let members = |inner: bool| -> Vec<Vec<[f64; 2]>> {
                    el["members"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|m| m["type"].as_str() == Some("way"))
                        .filter(|m| if inner { m["role"].as_str() == Some("inner") } else { matches!(m["role"].as_str(), Some("outer" | "")) })
                        .map(|m| points(&m["geometry"]))
                        .collect()
                };
                let mut inner = if kind.is_areal() { rings(members(true)) } else { Vec::new() };
                for ring in rings(members(false)) {
                    let mut f = feature(ring, kind.is_areal());
                    // (each inner ring to the outer one it lies in)
                    let (mine, rest): (Vec<_>, Vec<_>) = inner.into_iter().partition(|h: &Vec<[f64; 2]>| f.area && contains(&f.points, h[0]));
                    f.holes = mine;
                    inner = rest;
                    out.push(f);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "version": 0.6,
      "elements": [
        {"type": "node", "id": 1, "lat": 37.6151234567, "lon": -122.3901, "tags": {"man_made": "mast", "tower:type": "lighting"}},
        {"type": "node", "id": 2, "lat": 37.616, "lon": -122.391, "tags": {"aeroway": "gate", "ref": " D10 "}},
        {"type": "way", "id": 3, "geometry": [{"lat": 37.61, "lon": -122.39}, {"lat": 37.611, "lon": -122.391}], "tags": {"aeroway": "parking_position", "ref": "D10"}},
        {"type": "way", "id": 4, "geometry": [{"lat": 37.61, "lon": -122.39}, {"lat": 37.61, "lon": -122.38}, {"lat": 37.62, "lon": -122.38}, {"lat": 37.61, "lon": -122.39}],
         "tags": {"aeroway": "terminal", "building": "yes", "height": "20 m", "building:levels": "4"}},
        {"type": "way", "id": 5, "geometry": [{"lat": 37.61, "lon": -122.39}, {"lat": 37.612, "lon": -122.392}], "tags": {"aeroway": "jet_bridge", "highway": "corridor"}},
        {"type": "way", "id": 6, "geometry": [{"lat": 37.6, "lon": -122.4}, {"lat": 37.6, "lon": -122.39}, {"lat": 37.61, "lon": -122.39}, {"lat": 37.6, "lon": -122.4}], "tags": {"aeroway": "apron"}},
        {"type": "relation", "id": 7, "tags": {"type": "multipolygon", "aeroway": "terminal", "height": "40"},
         "members": [
           {"type": "way", "ref": 70, "role": "outer", "geometry": [{"lat": 0.0, "lon": 0.0}, {"lat": 0.0, "lon": 1.0}]},
           {"type": "way", "ref": 71, "role": "outer", "geometry": [{"lat": 1.0, "lon": 0.0}, {"lat": 0.0, "lon": 1.0}]},
           {"type": "way", "ref": 72, "role": "outer", "geometry": [{"lat": 1.0, "lon": 0.0}, {"lat": 0.0, "lon": 0.0}]},
           {"type": "way", "ref": 73, "role": "inner", "geometry": [{"lat": 0.1, "lon": 0.1}, {"lat": 0.2, "lon": 0.1}, {"lat": 0.2, "lon": 0.2}, {"lat": 0.1, "lon": 0.1}]}
         ]},
        {"type": "way", "id": 8, "geometry": [{"lat": 37.6, "lon": -122.4}, {"lat": 37.6, "lon": -122.39}, {"lat": 37.61, "lon": -122.39}, {"lat": 37.6, "lon": -122.4}],
         "tags": {"amenity": "parking", "parking": "multi-storey", "levels": "6"}},
        {"type": "node", "id": 9, "lat": 37.62, "lon": -122.38, "tags": {"aeroway": "tower", "man_made": "tower", "tower:type": "aircraft_control", "height": "221'"}},
        {"type": "node", "id": 10, "lat": 37.62, "lon": -122.38, "tags": {"man_made": "mast", "tower:type": "communication"}},
        {"type": "node", "id": 11, "lat": 37.62, "lon": -122.38, "tags": {"aeroway": "holding_position"}},
        {"type": "way", "id": 12, "geometry": [], "tags": {"aeroway": "hangar"}},
        {"type": "way", "id": 13, "geometry": [{"lat": 37.6, "lon": -122.4}, {"lat": 37.6, "lon": -122.39}, {"lat": 37.61, "lon": -122.39}, {"lat": 37.6, "lon": -122.4}],
         "tags": {"building:part": "yes", "height": "24", "building:levels": "6", "building:min_level": "2", "roof:shape": "gabled", "roof:height": "5"}}
      ]
    }"#;

    #[test]
    fn keeps_the_airports_features() {
        let f = parse(SAMPLE).unwrap();
        let kinds: Vec<Kind> = f.iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            [Kind::LightMast, Kind::Gate, Kind::Stand, Kind::Terminal, Kind::JetBridge, Kind::Apron, Kind::Terminal, Kind::ParkingDeck, Kind::Tower, Kind::BuildingPart],
            "communication masts, holding positions and empty ways are left out"
        );
        assert_eq!(f[0].points, [[-122.3901, 37.6151235]]);
        assert_eq!(f[1].r#ref.as_deref(), Some("D10"));
        assert!(!f[2].area && f[2].points.len() == 2);
        assert!(f[3].area);
        assert_eq!((f[3].height_m, f[3].levels), (Some(20.0), Some(4.0)));
        assert!(!f[4].area);
        assert!(f[5].area);
        // the multipolygon's three outer pieces joined into one ring, the inner one its hole
        assert!(f[6].area && f[6].points.len() == 4 && f[6].points[0] == f[6].points[3]);
        assert_eq!(f[6].holes, [vec![[0.1, 0.1], [0.1, 0.2], [0.2, 0.2], [0.1, 0.1]]]);
        assert!(f.iter().enumerate().all(|(i, f)| i == 6 || f.holes.is_empty()));
        assert_eq!(f[6].height_m, Some(40.0));
        assert_eq!(f[7].levels, Some(6.0));
        assert!((f[8].height_m.unwrap() - 67.36).abs() < 0.01);
        assert_eq!((f[9].min_height_m, f[9].roof.as_deref(), f[9].roof_height_m), (Some(8.0), Some("gabled"), Some(5.0)));
    }

    #[test]
    fn reads_lengths() {
        assert_eq!(metres("20"), Some(20.0));
        assert_eq!(metres(" 12.5 m"), Some(12.5));
        assert!((metres("100 ft").unwrap() - 30.48).abs() < 1e-9);
        assert_eq!(metres("tall"), None);
        assert_eq!(metres("5 storeys"), None);
        assert_eq!(metres("0"), None);
    }

    #[test]
    fn joins_rings() {
        let r = rings(vec![vec![[0.0, 0.0], [1.0, 0.0]], vec![[1.0, 1.0], [1.0, 0.0]], vec![[1.0, 1.0], [0.0, 0.0]], vec![[5.0, 5.0], [6.0, 6.0]]]);
        assert_eq!(r.len(), 1, "the open piece is dropped");
        assert_eq!(r[0].len(), 4);
        assert_eq!(r[0][0], r[0][3]);
    }

    #[test]
    fn an_error_remark_is_a_failure() {
        assert!(parse(r#"{"elements": [], "remark": "runtime error: Query timed out"}"#).is_err());
        assert!(parse("<html>busy</html>").is_err());
        assert!(parse(r#"{"elements": []}"#).unwrap().is_empty());
    }

    #[test]
    fn serializes_compactly() {
        let f = parse(SAMPLE).unwrap();
        let json = serde_json::to_value(&f[0]).unwrap();
        assert_eq!(json["kind"], "light_mast");
        assert!(json.get("ref").is_none() && json.get("area").is_none() && json.get("heightM").is_none() && json.get("holes").is_none());
    }
}
