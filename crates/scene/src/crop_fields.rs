//! Sweden's crop fields (Jordbruksverket's, a square of [`ZOOM`] as GeoJSON) as one more layer of
//! the ground's tiles over it, [`LAYER`]: each field's crop ([`kind_of`]), the lie of its rows and a
//! shade of its own ([`paint_of`] paints it). Added where the tiles are fetched, as the bridges under
//! Streets GL's roads are (`sgl_bridges`).

use std::f64::consts::PI;

use rustradar_core::mvt;
use serde_json::Value;

use crate::ground::{CROP, NONE, Properties, Rgba};
use crate::tiles::TileIndex;

pub const LAYER: &str = "fields";
/// The zoom of the squares of fields, and the coarsest tiles they are drawn in.
pub const ZOOM: u32 = 13;
const EXTENT: f64 = 4096.0;

/// The square of fields over a tile of the ground, in Sweden.
pub fn square(tile: TileIndex) -> Option<TileIndex> {
    let up = tile.z.checked_sub(ZOOM)?;
    let over = TileIndex::new(tile.x >> up, tile.y >> up, ZOOM);
    crate::landcover::in_sweden(over.x, over.y, ZOOM).then_some(over)
}

/// What a field looks like through the year, by its crop code (Jordbruksverket's `Grödkodslista`):
/// 0 grain sown in the autumn, 1 other grain and what looks like it, 2 oilseed, 3 grass, 4 crops in
/// rows, 5 fallow. None for a code of no such look (a wood, a mire, a fruit garden).
/// (`ground.wgsl`'s `CROPS` has their colours.)
pub fn kind_of(code: u64) -> Option<u8> {
    Some(match code {
        1 | 4 | 7 | 8 | 307 | 315..=317 => 0,
        2 | 3 | 5 | 10..=16 | 29..=37 | 39..=43 | 87 | 306 => 1,
        20..=28 | 38 => 2,
        6 | 49 | 50 | 52 | 53 | 57..=59 | 61..=63 | 80 | 81 | 301 | 302 | 304 | 308 => 3,
        9 | 45..=48 | 70 | 74 | 79 | 85 | 300 | 303 | 309 | 311 | 313 => 4,
        60 | 66 | 77 | 88 | 310 | 318 => 5,
        _ => return None,
    })
}

/// The paint of a field of [`LAYER`]: red the lie of its rows (0 to 180°), green its [`kind_of`],
/// blue its shade.
pub fn paint_of(p: &Properties) -> Rgba {
    let at = |k: &str| p.get(k).and_then(Value::as_f64).map(|v| v as u8);
    match (at("rows"), at("kind"), at("shade")) {
        (Some(rows), Some(kind), Some(shade)) => [rows, kind, shade, 255 - CROP],
        _ => NONE,
    }
}

/// `tile`'s `bytes` with the fields of its [`square`] (`geojson`) that reach into it as [`LAYER`].
pub fn with_fields(tile: TileIndex, bytes: Vec<u8>, geojson: &[u8]) -> Vec<u8> {
    let Ok(json) = serde_json::from_slice::<Value>(geojson) else { return bytes };
    let n = 2f64.powi(tile.z as i32);
    let place = |p: &Value| -> Option<[f64; 2]> {
        let (lon, lat) = (p[0].as_f64()?, p[1].as_f64()?.to_radians());
        let (x, y) = ((lon + 180.0) / 360.0 * n, (1.0 - lat.tan().asinh() / PI) / 2.0 * n);
        Some([(x - f64::from(tile.x)) * EXTENT, (y - f64::from(tile.y)) * EXTENT])
    };
    let mut fields = Vec::new();
    for f in json["features"].as_array().into_iter().flatten() {
        let Some(kind) = f["properties"]["grdkod_mar"].as_u64().and_then(kind_of) else { continue };
        let shape = &f["geometry"]["coordinates"];
        let polygons = match f["geometry"]["type"].as_str() {
            Some("Polygon") => std::slice::from_ref(shape),
            Some("MultiPolygon") => shape.as_array().map_or(&[][..], Vec::as_slice),
            _ => continue,
        };
        for polygon in polygons {
            let rings: Option<Vec<Vec<[f64; 2]>>> = polygon.as_array().into_iter().flatten().map(|r| r.as_array()?.iter().map(place).collect()).collect();
            let Some(rings) = rings.filter(|r| r.first().is_some_and(|r| r.len() >= 4)) else { continue };
            // (a tile is drawn cut to its square, so one that only touches it needs no cutting here)
            if (0..2).any(|i| rings[0].iter().all(|p| p[i] < 0.0) || rings[0].iter().all(|p| p[i] > EXTENT)) {
                continue;
            }
            // (the same in every tile the field is in)
            let first = &polygon[0][0];
            let seed = (first[0].as_f64().unwrap_or(0.0) * 12.9898 + first[1].as_f64().unwrap_or(0.0) * 78.233).sin() * 43758.5453;
            let shade = ((seed - seed.floor()) * 255.0) as u64;
            fields.push(mvt::Area { tags: vec![("kind", u64::from(kind)), ("rows", rows(&rings[0])), ("shade", shade)], rings });
        }
    }
    if fields.is_empty() { bytes } else { mvt::with_areas(bytes, LAYER, EXTENT as u64, &fields) }
}

/// The way most of an outline's sides run, its long ones above all: 0 to 255 for 0 to 180°.
fn rows(ring: &[[f64; 2]]) -> u64 {
    let (s, c) = ring.windows(2).fold((0.0, 0.0), |(s, c), w| {
        let (dx, dy) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
        (s + 2.0 * dx * dy, c + dx * dx - dy * dy)
    });
    ((0.5 * f64::atan2(s, c)).rem_euclid(PI) / PI * 255.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tess::ground::tessellate;

    #[test]
    fn a_square_s_fields_are_drawn_in_the_tiles_they_reach() {
        let square_of = |w: f64, s: f64, d: f64| serde_json::json!([[w, s], [w + d, s], [w + d, s + d / 2.0], [w, s + d / 2.0], [w, s]]);
        let feature = |code: u64, rings: Vec<Value>| serde_json::json!({"properties": {"grdkod_mar": code}, "geometry": {"type": "Polygon", "coordinates": rings}});
        let json = serde_json::json!({"features": [
            feature(4, vec![square_of(13.28, 55.685, 0.01), square_of(13.283, 55.687, 0.002)]),
            feature(20, vec![square_of(13.30, 55.685, 0.01)]),
            // (salix: no field to look at)
            feature(65, vec![square_of(13.275, 55.68, 0.004)]),
        ]})
        .to_string();
        let tile = TileIndex::new(4398, 2563, 13);
        assert_eq!(square(TileIndex::new(4398 * 8 + 1, 2563 * 8 + 7, 16)), Some(tile));
        assert_eq!((square(TileIndex::new(2199, 1281, 12)), square(TileIndex::new(4096, 2700, 13))), (None, None));

        let drawn = |tile: TileIndex| {
            let bytes = with_fields(tile, Vec::new(), json.as_bytes());
            tessellate(tile, &bytes, &[LAYER], true, &|| false).unwrap()
        };
        let whole = drawn(tile);
        let kinds: std::collections::BTreeSet<[u8; 2]> = whole.vertices.iter().map(|v| [v.surface, v.tint[1]]).collect();
        assert_eq!(kinds.into_iter().collect::<Vec<_>>(), [[CROP, 0], [CROP, 2]]);
        // an outline with a hole is eight triangles, a plain one two
        assert_eq!(whole.indices.len() / 3, 10);
        // rows along the longer side, east and west
        assert!(whole.vertices.iter().all(|v| v.tint[0] < 3 || v.tint[0] > 252));
        // the tile's western half has the first alone
        let west = drawn(TileIndex::new(4398 * 2, 2563 * 2 + 1, 14));
        assert!(!west.is_empty() && west.vertices.iter().all(|v| v.tint[1] == 0));
        assert_eq!(with_fields(tile, vec![1], b"<xml>"), [1]);
    }
}
