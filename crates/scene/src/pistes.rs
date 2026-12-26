//! Ski slopes, from the Overpass answer [`crate::objects::marks`] reads (`piste:type=downhill`), as one
//! more layer of the ground's tiles over them, [`LAYER`], as the crop fields are
//! (`crate::crop_fields`): grass, white in the winter half of the year (`ground.wgsl`'s `PISTE`), and
//! no trees on it.
//!
//! shortcut: a slope mapped only as a relation is left out; read `out geom`'s members if one is missed.

use std::f64::consts::PI;

use glam::DVec2;
use rustradar_core::mvt;
use serde_json::Value;

use crate::objects::MARKS_ZOOM;
use crate::tiles::TileIndex;

pub const LAYER: &str = "pistes";
/// The coarsest tiles they are drawn in.
const FROM_ZOOM: u32 = 13;
const EXTENT: f64 = 4096.0;
/// A slope mapped as a line is so wide, metres.
const WIDTH_M: f64 = 30.0;
const LIFT_WIDTH_M: f64 = 10.0;

/// The square of [`crate::objects::marks`] over a tile of the ground.
pub fn square(tile: TileIndex) -> Option<TileIndex> {
    let up = tile.z.checked_sub(MARKS_ZOOM).filter(|_| tile.z >= FROM_ZOOM)?;
    Some(TileIndex::new(tile.x >> up, tile.y >> up, MARKS_ZOOM))
}

/// Whether an answer has slopes in it (its query names the tag, the answer only where one is).
pub fn any(marks: &[u8]) -> bool {
    marks.windows(12).any(|w| w == b"\"piste:type\"")
}

/// `tile`'s `bytes` with the slopes of its [`square`]'s answer that reach into it as [`LAYER`].
pub fn with_pistes(tile: TileIndex, bytes: Vec<u8>, marks: &[u8]) -> Vec<u8> {
    if !any(marks) {
        return bytes;
    }
    let Ok(json) = serde_json::from_slice::<Value>(marks) else { return bytes };
    let n = 2f64.powi(tile.z as i32);
    let mut areas = Vec::new();
    let mut add = |ring: Vec<DVec2>| {
        let (min, max) = ring.iter().fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
        // (a tile is drawn cut to its square)
        if min.max_element() < EXTENT && max.min_element() > 0.0 {
            areas.push(mvt::Area { tags: Vec::new(), rings: vec![ring.iter().map(|p| p.to_array()).collect()] });
        }
    };
    for e in json["elements"].as_array().into_iter().flatten() {
        // (a lift near the ground has its way cut through the woods, too)
        let width = match e["tags"]["aerialway"].as_str() {
            _ if e["tags"]["piste:type"] == "downhill" => WIDTH_M,
            Some("cable_car" | "gondola" | "mixed_lift") | None => continue,
            Some(_) => LIFT_WIDTH_M,
        };
        let line: Vec<DVec2> = e["geometry"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let (lon, lat) = (p["lon"].as_f64()?, p["lat"].as_f64()?.to_radians());
                let at = DVec2::new((lon + 180.0) / 360.0 * n, (1.0 - lat.tan().asinh() / PI) / 2.0 * n);
                Some((at - DVec2::new(f64::from(tile.x), f64::from(tile.y))) * EXTENT)
            })
            .collect();
        if line.len() > 3 && line.first() == line.last() {
            add(line);
            continue;
        }
        let Some(lat) = e["geometry"][0]["lat"].as_f64() else { continue };
        let half = 0.5 * width * EXTENT * n / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * lat.to_radians().cos());
        for w in line.windows(2) {
            // (each piece pointed at its ends, so a bend has no gap)
            let along = (w[1] - w[0]).normalize_or_zero() * half;
            let side = along.perp();
            add(vec![w[0] - along, w[0] - side, w[1] - side, w[1] + along, w[1] + side, w[0] + side, w[0] - along]);
        }
    }
    if areas.is_empty() { bytes } else { mvt::with_areas(bytes, LAYER, EXTENT as u64, &areas) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ground::{PISTE, SGL_GROUND_LAYERS};
    use crate::tess::ground::tessellate;

    #[test]
    fn a_slope_s_line_is_a_strip_and_its_area_is_kept() {
        let way = |points: &[[f64; 2]]| {
            let geometry: Vec<Value> = points.iter().map(|p| serde_json::json!({"lon": p[0], "lat": p[1]})).collect();
            serde_json::json!({"type": "way", "tags": {"piste:type": "downhill"}, "geometry": geometry})
        };
        let tile = TileIndex::new(35149, 17720, 16);
        let answer = |way: Value| serde_json::json!({"elements": [way]}).to_string();
        let drawn = |json: &str| tessellate(tile, &with_pistes(tile, Vec::new(), json.as_bytes()), &SGL_GROUND_LAYERS, true, &|| false).unwrap();
        // straight down through the tile
        let lon = (f64::from(tile.x) + 0.5) / 65536.0 * 360.0 - 180.0;
        let line = drawn(&answer(way(&[[lon, 63.43], [lon, 63.40]])));
        assert!(line.vertices.iter().all(|v| v.surface == PISTE));
        let across = line.vertices.iter().map(|v| (v.position[0] - 0.5).abs()).fold(0.0, f32::max);
        let metres = f64::from(across) * 2.0 * rustradar_core::geo::EARTH_CIRCUMFERENCE_M * 63.415f64.to_radians().cos() / 65536.0;
        assert!((metres - WIDTH_M).abs() < 0.5, "{metres}");
        // an area: a square's two triangles
        let (w, s, d) = (lon - 0.001, 63.40, 0.03);
        assert_eq!(drawn(&answer(way(&[[w, s], [w + d, s], [w + d, s + d], [w, s + d], [w, s]]))).indices.len(), 6);
        assert_eq!(with_pistes(tile, vec![1], b"{\"elements\": []}"), [1]);
        assert_eq!(square(tile), Some(TileIndex::new(549, 276, 10)));
        assert_eq!(square(TileIndex::new(1, 1, 12)), None);
    }
}
