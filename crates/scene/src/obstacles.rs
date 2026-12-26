//! Sweden's tall obstacles (`backend::obstacles`' list) in the landmarks' tiles: as one more layer of
//! Overture's `base` tile, [`LAYER`], and the chimneys in the Overpass answer, where what is mapped of
//! them is. Added where the tiles are fetched, as the crop fields are (`crate::crop_fields`);
//! [`crate::objects`] pairs them with the map's own ([`pair`]).

use std::f64::consts::PI;

use glam::DVec2;
use rustradar_core::mvt;
use serde_json::Value;

use crate::tiles::TileIndex;

const LAYER: &str = "obstacles";
const EXTENT: f64 = 4096.0;
/// A mapped turbine at most this far from a listed one is it, metres; anything else that far.
pub const TURBINE_M: f64 = 100.0;
pub const OTHER_M: f64 = 60.0;

/// What it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Turbine,
    Mast,
    Chimney,
    /// A building, a church, a bridge: drawn as what it is elsewhere.
    Other,
}

/// The light it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lit {
    #[default]
    Unknown,
    Red,
    FlashingRed,
    /// Day and night.
    FlashingWhite,
    /// By day, and steady red at night.
    WhiteThenRed,
}

/// One of them: where (metres round the tile's corner, east and north), how high, and a turbine's hub
/// and rotor where they are known (metres).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Obstacle {
    pub at: DVec2,
    pub kind: Kind,
    pub lit: Lit,
    pub height: f64,
    pub hub_and_rotor: Option<[f64; 2]>,
}

/// The list's rows for `tile`, those just outside it too, as `[u, v, kind, light, height, hub, rotor]`:
/// the place in the tile's units, the lengths in decimetres. The chimneys, or all but them.
fn rows(tile: TileIndex, list: &[u8], chimneys: bool) -> Vec<[f64; 7]> {
    let n = 2f64.powi(tile.z as i32);
    let all: Vec<[f64; 7]> = serde_json::from_slice(list).unwrap_or_default();
    let place = |[lon, lat, kind, lit, lengths @ ..]: [f64; 7]| {
        let rad = lat.to_radians();
        let (x, y) = ((lon + 180.0) / 360.0 * n - f64::from(tile.x), (1.0 - rad.tan().asinh() / PI) / 2.0 * n - f64::from(tile.y));
        let margin = TURBINE_M * n / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * rad.cos());
        let [height, hub, rotor] = lengths.map(|m| 10.0 * m);
        let near = [x, y].iter().all(|c| (-margin..1.0 + margin).contains(c));
        (near && (kind == 2.0) == chimneys).then_some([x, y, kind, lit, height, hub, rotor])
    };
    all.into_iter().filter_map(place).collect()
}

/// Overture's `base` tile `tile` (none: nothing there) with the obstacles in it but the chimneys.
pub fn with_obstacles(tile: TileIndex, bytes: Option<Vec<u8>>, list: &[u8]) -> Option<Vec<u8>> {
    let areas: Vec<mvt::Area> = rows(tile, list, false)
        .into_iter()
        .map(|[x, y, kind, lit, height, hub, rotor]| {
            let [x, y] = [x, y].map(|c| (c * EXTENT).round());
            let tags = [("kind", kind), ("lit", lit), ("height", height), ("hub", hub), ("rotor", rotor)];
            // (a tile's points are not written: a little square round it)
            let ring = [[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0], [-2.0, -2.0]].map(|[u, v]| [x + u, y + v]);
            mvt::Area { tags: tags.map(|(k, v)| (k, v.round() as u64)).to_vec(), rings: vec![ring.to_vec()] }
        })
        .collect();
    if areas.is_empty() { bytes } else { Some(mvt::with_areas(bytes.unwrap_or_default(), LAYER, EXTENT as u64, &areas)) }
}

/// The Overpass answer for `tile` ([`crate::objects::marks`]) with the chimneys in it.
pub fn with_chimneys(tile: TileIndex, answer: Vec<u8>, list: &[u8]) -> Vec<u8> {
    let rows = rows(tile, list, true);
    let Some(start) = answer.iter().position(|b| *b == b'{').filter(|_| !rows.is_empty()) else { return answer };
    let Ok(rows) = serde_json::to_vec(&rows) else { return answer };
    // (one more member before its own, so that a large answer is not read and written again)
    [&answer[..=start], b"\"obstacles\":", &rows, b",", &answer[start + 1..]].concat()
}

fn obstacle([x, y, kind, lit, height, hub, rotor]: [f64; 7], size_m: f64) -> Option<Obstacle> {
    let kind = *[Kind::Turbine, Kind::Mast, Kind::Chimney, Kind::Other].get(kind as usize)?;
    let lit = [Lit::Unknown, Lit::Red, Lit::FlashingRed, Lit::FlashingWhite, Lit::WhiteThenRed].get(lit as usize).copied().unwrap_or_default();
    let [height, hub, rotor] = [height, hub, rotor].map(|d| 0.1 * d);
    Some(Obstacle { at: DVec2::new(x, -y) * size_m, kind, lit, height, hub_and_rotor: (hub > 0.0 && rotor > 0.0).then_some([hub, rotor]) })
}

/// The obstacles in a tile from [`with_obstacles`], `size_m` metres across.
pub fn in_tile(bytes: &[u8], size_m: f64) -> Vec<Obstacle> {
    let mut out = Vec::new();
    for layer in mvt::layers_named(bytes, &[LAYER]) {
        for f in layer.features() {
            let corner = f.rings().first().and_then(|r| r.iter().copied().reduce(|a, b| (a.0.min(b.0), a.1.min(b.1))));
            let Some((u, v)) = corner else { continue };
            let [kind, lit, height, hub, rotor] = ["kind", "lit", "height", "hub", "rotor"].map(|k| f.num(k).unwrap_or(0.0));
            out.extend(obstacle([(u + 2.0) / layer.extent, (v + 2.0) / layer.extent, kind, lit, height, hub, rotor], size_m));
        }
    }
    out
}

/// The chimneys in an answer from [`with_chimneys`].
pub fn in_answer(json: &Value, size_m: f64) -> Vec<Obstacle> {
    let rows: Vec<[f64; 7]> = serde_json::from_value(json["obstacles"].clone()).unwrap_or_default();
    rows.into_iter().filter_map(|r| obstacle(r, size_m)).collect()
}

/// Which of `listed` each of the `mapped` is, if one within `within` metres is: the nearest two first,
/// each only once.
pub fn pair(mapped: &[DVec2], listed: &[Obstacle], kind: Kind, within: f64) -> Vec<Option<usize>> {
    let mut near: Vec<(f64, usize, usize)> = Vec::new();
    for (l, o) in listed.iter().enumerate().filter(|(_, o)| o.kind == kind) {
        near.extend(mapped.iter().enumerate().map(|(m, p)| (p.distance(o.at), m, l)).filter(|n| n.0 <= within));
    }
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut of = vec![None; mapped.len()];
    let mut taken = vec![false; listed.len()];
    for (_, m, l) in near {
        if of[m].is_none() && !taken[l] {
            (of[m], taken[l]) = (Some(l), true);
        }
    }
    of
}

/// Those of `kind` in `listed` that no mapped thing is, by what [`pair`] found.
pub fn unmapped<'a>(listed: &'a [Obstacle], kind: Kind, pairs: &[Option<usize>]) -> Vec<&'a Obstacle> {
    listed.iter().enumerate().filter(|(l, o)| o.kind == kind && !pairs.contains(&Some(*l))).map(|(_, o)| o).collect()
}
