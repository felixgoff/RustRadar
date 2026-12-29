//! The bridges under Streets GL's roads. Its tiles do not say which roads are bridges, so each comes
//! with the road layer of OpenMapTiles' tile over it ([`with_bridges`], where the tiles are
//! fetched), and a road that lies along one of its bridges takes that bridge's height
//! ([`Decks::heights`]): the ground, the traffic and the lamps close in all read it here, and it is
//! the height they have further off, on OpenMapTiles' own tiles (`bridges::bridge_parts`). On the 3D
//! terrain it takes that bridge's deck the same way ([`Decks::points`], `bridges::Spans`).

use rustradar_core::mvt::{self, GeomType};

use crate::bridges::{self, Lines, OnPiece, PIECE_M, Spans, TileIndex, bridge_parts, omt_deck};
use crate::street_lights::OMT_ROADS;

/// The zoom of OpenMapTiles' finest tiles, whose roads are handed over.
pub const OMT_ZOOM: u32 = 14;
/// A road lies along a line within this many metres of it...
const NEAR_M: f64 = 8.0;
/// ...running the same way: the cosine between them (25°).
const ALONG_COS: f64 = 0.9;

/// Whether a Streets GL `pathType` is a way on foot or by cycle (OpenMapTiles' class `path`): those
/// and the roads each lie along their own (the Öresund bridge's walkway runs right under its road).
pub fn on_foot(path_type: &str) -> bool {
    matches!(path_type, "footway" | "cycleway" | "path" | "steps" | "pedestrian" | "platform" | "bridleway" | "corridor")
}

/// OpenMapTiles' tile over a Streets GL one, whose roads [`with_bridges`] takes.
pub fn parent(tile: TileIndex) -> TileIndex {
    let up = tile.z.saturating_sub(OMT_ZOOM);
    TileIndex { x: tile.x >> up, y: tile.y >> up, z: tile.z - up }
}

/// Streets GL's tile `sgl` with the roads of its [`parent`] `omt` (as they are, when they have a
/// bridge) as one more layer.
pub fn with_bridges(sgl: Vec<u8>, omt: &[u8]) -> Vec<u8> {
    let bridges = mvt::layer(omt, OMT_ROADS).is_some_and(|l| l.values.contains(&Some(mvt::Value::Str("bridge"))));
    if bridges { mvt::with_layer(sgl, omt, OMT_ROADS) } else { sgl }
}

/// A line of the parent tile in the tile's metres (east, south, up), and its bounds.
struct Deck {
    points: Vec<[f64; 3]>,
    /// On the 3D terrain: the piece of the bridges it is on, and how far along each point is, metres.
    on: Option<(usize, Vec<f64>)>,
    low: [f64; 2],
    high: [f64; 2],
    /// A path's, not a road's ([`on_foot`]).
    foot: bool,
}

/// The parent tile's roads near a Streets GL tile: its bridges at their heights, the rest at 0.
#[derive(Default)]
pub struct Decks {
    lines: Vec<Deck>,
    /// The tile's side, metres.
    size_m: f64,
    /// The parent tile's bridges for the 3D terrain, in its units.
    pub(crate) spans: Spans,
}

/// A point of a road that [`Decks`] raise ([`Decks::points`]).
pub(crate) struct Point {
    /// The vertex of the road it is at, or the last before it.
    pub vertex: usize,
    /// The tile's metres, east and south.
    pub at: [f64; 2],
    /// How high it is on the flat map, metres.
    pub height: f64,
    /// On the 3D terrain: the piece of [`Decks::spans`] it is on and how far along, `None` on the ground.
    pub on: Option<OnPiece>,
    /// Past the tile's edge.
    pub outside: bool,
}

impl Decks {
    /// Those handed over with `tile`'s `bytes`; none when no bridge comes near it.
    pub fn read(tile: TileIndex, bytes: &[u8]) -> Decks {
        if tile.z <= OMT_ZOOM {
            return Decks::default();
        }
        let Some(layer) = mvt::layer(bytes, OMT_ROADS) else { return Decks::default() };
        let mut lines = Lines { size: 2, path_indices: vec![0], ..Lines::default() };
        for f in layer.features().filter(|f| f.kind == GeomType::LineString) {
            // (the tracks have bridges of their own, `ground_rails`)
            if matches!(f.text("class"), Some("rail" | "transit" | "ferry")) {
                continue;
            }
            let id = lines.properties.len() as u32;
            lines.properties.push(f.json_properties());
            for line in f.lines() {
                for (x, y) in line {
                    lines.positions.extend([x / layer.extent, y / layer.extent]);
                    lines.feature_ids.push(id);
                }
                lines.path_indices.push(lines.feature_ids.len() as u32);
            }
        }
        let over = parent(tile);
        let Some(parts) = bridge_parts(&lines, over, &omt_deck) else { return Decks::default() };
        let size_m = bridges::metres_per_unit(tile);
        let k = f64::from(1u32 << (tile.z - over.z));
        let place = |[u, v]: [f64; 2]| [(u * k - (f64::from(tile.x) - f64::from(over.x) * k)) * size_m, (v * k - (f64::from(tile.y) - f64::from(over.y) * k)) * size_m];
        // the lines whose first point is `on` the bridges' pieces or not, near the tile
        let near = |lines: &Lines, on: &dyn Fn(usize) -> Option<OnPiece>| -> Vec<Deck> {
            let paths = lines.path_indices.windows(2).map(|w| {
                let vertices = w[0] as usize..w[1] as usize;
                let points: Vec<[f64; 3]> = lines.positions[vertices.start * lines.size..vertices.end * lines.size]
                    .chunks_exact(lines.size)
                    .map(|p| {
                        let [x, y] = place([p[0], p[1]]);
                        [x, y, p.get(2).copied().unwrap_or(0.0)]
                    })
                    .collect();
                let bound = |f: fn(f64, f64) -> f64, start: f64| points.iter().fold([start; 2], |b, p| [f(b[0], p[0]), f(b[1], p[1])]);
                let foot = lines.feature_ids.get(vertices.start).and_then(|&f| lines.properties.get(f as usize)).is_some_and(|p| p.get("class").and_then(|c| c.as_str()) == Some("path"));
                let on = on(vertices.start).map(|(piece, _)| (piece, vertices.filter_map(|i| Some(on(i)?.1)).collect()));
                Deck { low: bound(f64::min, f64::INFINITY), high: bound(f64::max, f64::NEG_INFINITY), foot, points, on }
            });
            // (the tile's own lines reach a tenth of it past its edges)
            paths.filter(|d| (0..2).all(|i| d.low[i] <= 1.2 * size_m && d.high[i] >= -0.2 * size_m)).collect()
        };
        let mut found = near(&parts.raised, &|i| parts.on[i]);
        if !found.is_empty() {
            // (the last metres up to a bridge before the lines on the ground they are of)
            found.extend(near(&parts.standing, &|i| parts.on[i]).into_iter().filter(|d| d.on.as_ref().is_some_and(|(p, _)| *p >= parts.pieces.len())));
            found.extend(near(&parts.ground, &|_| None));
        }
        Decks { lines: found, size_m, spans: parts.spans }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// How high the road (or path, `foot`) at `p`, running along the unit vector `way`, is, and where on
    /// the bridges' pieces: as the nearest of its kind running its way has it, `None` with none near. (The
    /// last metres up to a bridge lie where their line on the ground does, but for a rounding: on them.)
    fn at(&self, p: [f64; 2], way: [f64; 2], foot: bool) -> Option<(f64, Option<OnPiece>)> {
        let (mut best, mut raised) = (None::<(f64, f64)>, None::<(f64, OnPiece)>);
        for deck in &self.lines {
            if deck.foot != foot || (0..2).any(|i| p[i] < deck.low[i] - NEAR_M || p[i] > deck.high[i] + NEAR_M) {
                continue;
            }
            for (k, w) in deck.points.windows(2).enumerate() {
                let (a, b) = (w[0], w[1]);
                let d = [b[0] - a[0], b[1] - a[1]];
                let len = d[0].hypot(d[1]);
                if len <= 1e-9 || ((d[0] * way[0] + d[1] * way[1]) / len).abs() < ALONG_COS {
                    continue;
                }
                let t = (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (len * len)).clamp(0.0, 1.0);
                let off = (a[0] + d[0] * t - p[0]).hypot(a[1] + d[1] * t - p[1]);
                if off > NEAR_M {
                    continue;
                }
                if best.is_none_or(|b| off < b.0) {
                    best = Some((off, a[2] + (b[2] - a[2]) * t));
                }
                if let Some((piece, along)) = &deck.on && raised.is_none_or(|r| off < r.0) {
                    raised = Some((off, (*piece, along[k] + (along[k + 1] - along[k]) * t)));
                }
            }
        }
        best.map(|(off, h)| (h, raised.filter(|r| r.0 < off + 0.01).map(|r| r.1)))
    }

    /// The road (or path, `foot`) `path` (the tile's metres, east and south) cut into pieces of at most [`PIECE_M`]:
    /// each point with its height, and the vertex of `path` it follows. `None` for a road on the
    /// ground all along.
    pub fn heights(&self, path: &[[f64; 2]], foot: bool) -> Option<Vec<(usize, [f64; 3])>> {
        let points = self.points(path, foot);
        points.iter().any(|p| p.height > 0.0).then(|| points.into_iter().map(|p| (p.vertex, [p.at[0], p.at[1], p.height])).collect())
    }

    /// The same points, with where they are on the 3D terrain; none for a tile without bridges.
    pub(crate) fn points(&self, path: &[[f64; 2]], foot: bool) -> Vec<Point> {
        if self.is_empty() {
            return Vec::new();
        }
        let outside = |[x, y]: [f64; 2]| x < 0.0 || y < 0.0 || x > self.size_m || y > self.size_m;
        let mut points: Vec<(Point, bool)> = Vec::new();
        for (i, w) in path.windows(2).enumerate() {
            let d = [w[1][0] - w[0][0], w[1][1] - w[0][1]];
            let len = d[0].hypot(d[1]);
            if !len.is_finite() || len <= 1e-9 {
                continue;
            }
            let way = [d[0] / len, d[1] / len];
            let n = (len / PIECE_M).ceil().max(1.0) as usize;
            let last = i + 2 == path.len();
            for k in 0..n + usize::from(last) {
                let t = k as f64 / n as f64;
                let at = [w[0][0] + d[0] * t, w[0][1] + d[1] * t];
                let deck = self.at(at, way, foot);
                let (height, on) = deck.unwrap_or_default();
                points.push((Point { vertex: if k == n { i + 1 } else { i }, at, height, on, outside: outside(at) }, deck.is_some()));
            }
        }
        // the parent's lines end sooner past the tile's edge than the tile's own: there the road
        // stays as high as where they end
        for i in 1..points.len() {
            if !points[i].1 && points[i].0.outside && points[i - 1].1 {
                (points[i].0.height, points[i].1) = (points[i - 1].0.height, true);
            }
        }
        for i in (0..points.len().saturating_sub(1)).rev() {
            if !points[i].1 && points[i].0.outside && points[i + 1].1 {
                (points[i].0.height, points[i].1) = (points[i + 1].0.height, true);
            }
        }
        // on the 3D terrain a road stays on its bridge also where one that passes under it at a sharp angle
        // is nearer
        for i in 1..points.len().saturating_sub(1) {
            if let (Some((piece, from)), None, Some((next, to))) = (points[i - 1].0.on, points[i].0.on, points[i + 1].0.on) && piece == next {
                let [a, b] = [i - 1, i + 1].map(|k| (points[k].0.at[0] - points[i].0.at[0]).hypot(points[k].0.at[1] - points[i].0.at[1]));
                points[i].0.on = Some((piece, (from * b + to * a) / (a + b)));
            }
        }
        points.into_iter().map(|p| p.0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Öresund bridge: a walkway on the deck of its railway, right under the road.
    #[test]
    fn a_road_takes_its_own_bridge_s_height_not_the_walkway_s_under_it() {
        let line = |y: f64, h: f64, foot: bool| Deck { points: vec![[0.0, y, h], [100.0, y, h]], on: None, low: [0.0, y], high: [100.0, y], foot };
        let decks = Decks { lines: vec![line(50.0, 6.0, true), line(51.0, 24.0, false)], size_m: 100.0, spans: Spans::default() };
        // (past the tile's edge it stays up)
        let path = [[-20.0, 50.0], [100.0, 50.0]];
        let at = |foot| decks.heights(&path, foot).unwrap().iter().map(|(_, p)| p[2]).collect::<Vec<_>>();
        assert!(at(false).iter().all(|&h| h == 24.0));
        assert!(at(true).iter().all(|&h| h == 6.0));
        // a road across it is on the ground
        assert!(decks.heights(&[[50.0, 0.0], [50.0, 100.0]], false).is_none());
        assert!(on_foot("footway") && !on_foot("motorway"));
    }

    /// The road's last metres up to a bridge lie where its line on the ground does: a point there is on them,
    /// whichever is nearer by a rounding.
    #[test]
    fn a_road_is_on_the_last_metres_up_to_its_bridge_not_on_the_ground_under_them() {
        let line = |from: f64, to: f64, y: f64, h: f64, piece: Option<usize>| {
            Deck { points: vec![[from, y, h], [to, y, h]], on: piece.map(|p| (p, vec![0.0, to - from])), low: [from, y], high: [to, y], foot: false }
        };
        for off in [-1e-9, 1e-9] {
            let lines = vec![line(50.0, 100.0, 50.0 + off, 6.0, Some(0)), line(30.0, 50.0, 50.0 + off, 0.0, Some(1)), line(0.0, 50.0, 50.0, 0.0, None)];
            let decks = Decks { lines, size_m: 100.0, spans: Spans::default() };
            let points = decks.points(&[[0.0, 50.0], [100.0, 50.0]], false);
            assert!(points.iter().all(|p| p.on.map(|on| on.0) == if p.at[0] < 30.0 - 1e-6 { None } else { Some(usize::from(p.at[0] < 50.0 - 1e-6)) }), "{off}");
            assert_eq!(points.iter().filter(|p| p.height > 0.0).count(), points.iter().filter(|p| p.at[0] > 50.0 - 1e-6).count());
        }
    }

    /// A road that passes under a bridge at a sharp angle is nearer than the bridge where they cross: the road on
    /// the bridge stays up there on the 3D terrain (the flat map has it as it was).
    #[test]
    fn a_road_stays_on_its_bridge_over_one_at_a_sharp_angle() {
        let line = |a: [f64; 2], b: [f64; 2], h: f64, on: bool| {
            let [low, high] = [f64::min, f64::max].map(|f| [f(a[0], b[0]), f(a[1], b[1])]);
            Deck { points: vec![[a[0], a[1], h], [b[0], b[1], h]], on: on.then(|| (3, vec![0.0, 100.0])), low, high, foot: false }
        };
        // (the zoom 16 road lies half a metre beside the bridge's line)
        let lines = vec![line([0.0, 50.0], [100.0, 50.0], 6.0, true), line([0.0, 34.2], [100.0, 69.2], 0.0, false)];
        let decks = Decks { lines, size_m: 100.0, spans: Spans::default() };
        let points = decks.points(&[[1.0, 50.5], [98.0, 50.5]], false);
        assert!(points.iter().any(|p| p.height == 0.0));
        for p in &points {
            let (piece, along) = p.on.expect("on the bridge");
            assert!(piece == 3 && (along - p.at[0]).abs() < 1e-6, "{along} at {:?}", p.at);
        }
    }
}
