//! The railways' lines without their tiles' rounding.
//!
//! OpenRailwayMap's tiles round every point to a grid of 1.2 m at Stockholm and 1.3 m in Skåne, so
//! close by, a straight track has a small corner at each of its points. [`smooth_lines`] moves them
//! to the weighted mean of their line 30 m either way. The drawn track and the trains both read
//! the tiles through it, so the trains stay on the track.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use crate::geo::EARTH_CIRCUMFERENCE_M;
use crate::mvt::{Feature, GeomType, Layer, Line};

/// The deepest zoom of the tiles: the trains' own, and what is drawn close by. The others are drawn
/// from so far off that a step of their grid is a third of a pixel at most.
const ZOOM: u32 = 12;
/// How far along its line, each way, a point is averaged, metres.
const REACH: f64 = 30.0;
/// How far a point may go, in the tile's units: as far as the rounding can have moved it, half a
/// unit each way. (The mean alone cuts a tight curve by up to 3 m.)
const LIMIT: f64 = FRAC_1_SQRT_2;
/// The cosine of the sharpest turn of a line running on, 25°: a sharper one is a real corner...
const RUNS_ON: f64 = 0.906_307_787;
/// ...if it is as sharp between points this far off, metres: the rounding turns pieces of a metre
/// or two by up to 45°.
const BASE: f64 = 10.0;
/// Points are added about this far apart, metres...
const STEP: f64 = 5.0;
/// ...where the line turns by more than 1° (the sine of it)...
const BEND: f64 = 0.017_45;
/// ...and none this near the tile's edge, metres: the trains' network is cut there, and pieces
/// shorter than this have no direction in it. (So a point of the tile's own on the edge stays.)
const CLEAR: f64 = 3.0;

type Point = (f64, f64);

/// The line features of `layer`, each with its lines, those of a railway tile of zoom [`ZOOM`]
/// smoothed (`y` is its row). Lines that touched still do, at the very same point; dead ends,
/// crossings and real corners stay where they are.
pub fn smooth_lines<'a>(layer: &Layer<'a>, z: u32, y: u32) -> Vec<(Feature<'a>, Vec<Line>)> {
    let mut features: Vec<_> = layer
        .features()
        .filter(|f| f.kind == GeomType::LineString)
        .map(|f| {
            let lines = f.lines();
            (f, lines)
        })
        .collect();
    if layer.name == "railway_line_high" && z == ZOOM {
        let across = f64::from(1u32 << z);
        let unit_m = EARTH_CIRCUMFERENCE_M / (PI * (1.0 - (2.0 * f64::from(y) + 1.0) / across)).cosh() / across / layer.extent;
        smooth(&mut features.iter_mut().flat_map(|(_, lines)| lines).collect::<Vec<_>>(), unit_m, layer.extent);
    }
    features
}

/// No end of a line.
const NONE: usize = usize::MAX;

/// Smooths `lines`, all those of a tile `extent` units across of `unit_m` metres each. An end of a
/// line goes by twice the line's number, and one more for its last point.
fn smooth(lines: &mut [&mut Line], unit_m: f64, extent: f64) {
    // every point's old place, and as (place, number, end), those in one place together
    let old: Vec<Point> = lines.iter().flat_map(|line| line.iter().copied()).collect();
    let (mut starts, mut points) = (Vec::with_capacity(lines.len()), Vec::with_capacity(old.len()));
    for (i, line) in lines.iter().enumerate() {
        starts.push(points.len());
        for (k, p) in line.iter().enumerate() {
            let end = if k == 0 { 2 * i } else if k == line.len() - 1 { 2 * i + 1 } else { NONE };
            points.push((u64::from(p.0 as i32 as u32) << 32 | u64::from(p.1 as i32 as u32), points.len(), end));
        }
    }
    points.sort_unstable();
    let shared = || points.chunk_by(|a, b| a.0 == b.0).filter(|there| there.len() > 1);

    // the points' new places as they are known, and the end each end runs straight on into
    let (mut new, mut on) = (vec![None; old.len()], vec![NONE; 2 * lines.len()]);
    for there in shared() {
        let ends: Vec<usize> = there.iter().map(|p| p.2).filter(|&end| end != NONE).collect();
        if there.len() > ends.len() + 1 {
            // tracks crossing: neither moves
            there.iter().for_each(|p| new[p.1] = Some(old[p.1]));
        } else if there.len() == ends.len() {
            // lines meeting: the two running straightest on are one
            let way = |&end: &usize| {
                let line = &lines[end / 2];
                if end & 1 == 0 { towards(line[0], &line[1..], unit_m) } else { towards(line[line.len() - 1], line[..line.len() - 1].iter().rev(), unit_m) }
            };
            let ways: Vec<Point> = ends.iter().map(way).collect();
            let mut best = -RUNS_ON;
            for a in 0..ends.len() {
                for b in a + 1..ends.len() {
                    let turn = cos(ways[a], ways[b]);
                    if turn < best {
                        best = turn;
                        ends.iter().for_each(|&end| on[end] = NONE);
                        (on[ends[a]], on[ends[b]]) = (ends[b], ends[a]);
                    }
                }
            }
        }
    }

    let mut done = vec![false; lines.len()];
    for i in 0..lines.len() {
        if done[i] {
            continue;
        }
        // back to where the line starts that this one is a part of (or round to here again)
        let mut start = 2 * i;
        while on[start] != NONE && on[start] ^ 1 != 2 * i {
            start = on[start] ^ 1;
        }
        // its points' numbers, and its parts: the end each starts at, and where among the points
        let (mut run, mut parts) = (Vec::new(), Vec::new());
        let mut end = start;
        loop {
            let part = starts[end / 2]..starts[end / 2] + lines[end / 2].len();
            let met = usize::from(!run.is_empty());
            parts.push((end, run.len() - met));
            if end & 1 == 0 { run.extend(part.skip(met)) } else { run.extend(part.rev().skip(met)) }
            done[end / 2] = true;
            end = on[end ^ 1];
            if end == NONE || end == start {
                break;
            }
        }
        parts.push((NONE, run.len() - 1));
        let p: Vec<Point> = run.iter().map(|&n| old[n]).collect();
        let (line, at) = mean(&p, |v| new[run[v]].is_some(), &parts, unit_m, extent);
        for v in 1..run.len() - 1 {
            new[run[v]] = Some(line[at[v]]);
        }
        for w in parts.windows(2) {
            let ((end, a), (_, b)) = (w[0], w[1]);
            let part = &mut *lines[end / 2];
            part.clear();
            part.extend_from_slice(&line[at[a]..=at[b]]);
            if end & 1 == 1 {
                part.reverse();
            }
        }
    }
    // the other lines' ends there go along
    for there in shared() {
        if let Some(to) = there.iter().find_map(|p| new[p.1]) {
            for &(.., end) in there.iter().filter(|p| p.2 != NONE) {
                let line = &mut lines[end / 2];
                let k = if end & 1 == 0 { 0 } else { line.len() - 1 };
                line[k] = to;
            }
        }
    }
}

/// The mean of the line through `p`, and which of its points each of `p` is. Its ends stay, as do
/// those that `cross` another line and those on the tile's edge, and `parts` are where the tile's
/// lines in it start and end.
fn mean(p: &[Point], cross: impl Fn(usize) -> bool, parts: &[(usize, usize)], unit_m: f64, extent: f64) -> (Line, Vec<usize>) {
    let [reach, step, clear] = [REACH, STEP, CLEAR].map(|m| m / unit_m);
    let last = p.len() - 1;
    // how far along each point is, and the way on from it
    let (mut at, mut way) = (vec![0.0], Vec::with_capacity(last));
    for w in p.windows(2) {
        let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let length = (dx * dx + dy * dy).sqrt();
        at.push(at[at.len() - 1] + length);
        way.push(if length > 0.0 { (dx / length, dy / length) } else { (0.0, 0.0) });
    }
    // how far a place is from the tile's edge, and where the way from `u` to `w` crosses that, as
    // a share of it
    let off_edge = |q: Point| [q.0, q.0 - extent, q.1, q.1 - extent].map(f64::abs).into_iter().fold(f64::INFINITY, f64::min);
    let crossings = |u: Point, w: Point| {
        [(u.0, w.0), (u.0 - extent, w.0 - extent), (u.1, w.1), (u.1 - extent, w.1 - extent)]
            .into_iter()
            .filter(|(u, w)| u * w < 0.0 || (*u == 0.0 && *w != 0.0))
            .map(|(u, w)| u / (u - w))
    };
    // Where a part does so near one of its ends, the next tile may not have the line that goes on
    // from that end: the reach narrows to nothing there, so that both tiles still meet.
    let mut seams: Vec<f64> = Vec::new();
    for part in parts.windows(2) {
        let (a, b) = (part[0].1, part[1].1);
        let on_edge = (a..b).flat_map(|v| crossings(p[v], p[v + 1]).map(move |t| (v, t))).map(|(v, t)| at[v] + (at[v + 1] - at[v]) * t);
        seams.extend(on_edge.filter(|s| s - at[a] < reach || at[b] - s < reach));
    }
    let stays = |v: usize| {
        let sharp = |back: Point, on: Point| cos(back, on) > -RUNS_ON;
        v == last
            || cross(v)
            || off_edge(p[v]) == 0.0
            || (cos(way[v - 1], way[v]) < RUNS_ON && sharp(towards(p[v], p[..v].iter().rev(), unit_m), towards(p[v], &p[v + 1..], unit_m)))
    };

    // The points to be: how far along each is, and its place; and which of them are those of `p`.
    // Between two that stay, each corner pulls those within reach its way, and its image beyond
    // each of the two pushes them back, as if the line went on from there turned about: so it runs
    // out to them.
    let mut to: Vec<(f64, Point)> = Vec::with_capacity(6 * p.len());
    let mut own = Vec::with_capacity(p.len());
    let mut a = 0;
    for b in (1..=last).filter(|&v| stays(v)) {
        let first = to.len() + 1;
        for v in a..b {
            let place = |s: f64| (s, (p[v].0 + way[v].0 * (s - at[v]), p[v].1 + way[v].1 * (s - at[v])));
            own.push(to.len());
            to.push((at[v], p[v]));
            let length = at[v + 1] - at[v];
            // (a corner at either end reaches no further than this many)
            let n = (length / step).round().min(2.0 * REACH / STEP + 1.0);
            let gap = step.min(length / n);
            to.extend((1..n as u32).map(f64::from).map(|k| place(if 2.0 * k < n { at[v] + k * gap } else { at[v + 1] - (n - k) * gap })));
        }
        let most = reach.min(at[b] - at[a]);
        let mut corner = |place: f64, bend: Point| {
            let near = first + to[first..].partition_point(|q| q.0 <= place - most);
            for (s, q) in to[near..].iter_mut().take_while(|q| q.0 < place + most) {
                let r = seams.iter().fold(most, |r, seam| r.min((*s - seam).abs()));
                if r > 0.0 {
                    let w = r * pull((*s - place).abs() / r);
                    *q = (q.0 + bend.0 * w, q.1 + bend.1 * w);
                }
            }
        };
        for c in a + 1..b {
            let bend = (way[c].0 - way[c - 1].0, way[c].1 - way[c - 1].1);
            corner(at[c], bend);
            for end in [at[a], at[b]].into_iter().filter(|end| (at[c] - end).abs() < most) {
                corner(2.0 * end - at[c], (-bend.0, -bend.1));
            }
        }
        a = b;
    }
    own.push(to.len());
    to.push((at[last], p[last]));

    // each point of `p` back to its limit, and those added along with the two they are between: of
    // these, the ones where the line turns are kept, and one is put where it crosses the tile's
    // edge, so that it does so at the same place in both tiles
    let (mut line, mut kept) = (Vec::with_capacity(to.len()), vec![0]);
    line.push(p[0]);
    let mut back = (0.0, 0.0);
    for v in 1..=last {
        let (here, there) = (own[v - 1], own[v]);
        let was = back;
        let (x, y) = to[there].1;
        let over = (1.0 - LIMIT / (x - p[v].0).hypot(y - p[v].1)).max(0.0);
        back = ((x - p[v].0) * over, (y - p[v].1) * over);
        to[there].1 = (x - back.0, y - back.1);
        for (s, q) in &mut to[here + 1..there] {
            let t = (*s - at[v - 1]) / (at[v] - at[v - 1]);
            *q = (q.0 - was.0 - (back.0 - was.0) * t, q.1 - was.1 - (back.1 - was.1) * t);
        }
        for k in here + 1..=there {
            let (u, w) = (to[k - 1].1, to[k].1);
            let mut edges: Vec<f64> = crossings(u, w).collect();
            edges.sort_unstable_by(f64::total_cmp);
            for t in edges {
                let q = (u.0 + (w.0 - u.0) * t, u.1 + (w.1 - u.1) * t);
                if line[line.len() - 1] != q {
                    line.push(q);
                }
            }
            if k == there || (turns(line[line.len() - 1], w, to[k + 1].1) && off_edge(w) > clear) {
                line.push(w);
            }
        }
        kept.push(line.len() - 1);
    }
    (line, kept)
}

/// How far a corner pulls the mean of its line `t` of the reach away, in reaches for each unit the
/// line's direction changes by: the weight 15/16 (1 − t²)² summed twice from there out. (Nearly a
/// cosine's bell, and quicker.)
fn pull(t: f64) -> f64 {
    let rest = (1.0 - t).max(0.0);
    rest.powi(4) * (5.0 + t * (4.0 + t)) / 32.0
}

/// The way from `p` to the first point of `line` at least [`BASE`] off, or to its last.
fn towards<'a>(p: Point, line: impl IntoIterator<Item = &'a Point>, unit_m: f64) -> Point {
    let mut way = (0.0, 0.0);
    for q in line {
        way = (q.0 - p.0, q.1 - p.1);
        if way.0.hypot(way.1) * unit_m >= BASE {
            break;
        }
    }
    way
}

/// The cosine of the angle between two ways (not a number if one leads nowhere).
fn cos(u: Point, v: Point) -> f64 {
    (u.0 * v.0 + u.1 * v.1) / ((u.0 * u.0 + u.1 * u.1) * (v.0 * v.0 + v.1 * v.1)).sqrt()
}

/// Whether a line turns by more than [`BEND`] at `b`.
fn turns(a: Point, b: Point, c: Point) -> bool {
    let (u, v) = ((b.0 - a.0, b.1 - a.1), (c.0 - b.0, c.1 - b.1));
    (u.0 * v.1 - u.1 * v.0).powi(2) > BEND * BEND * (u.0 * u.0 + u.1 * u.1) * (v.0 * v.0 + v.1 * v.1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::mvt;

    /// The committed tiles of zoom 12, Stockholm's large one first.
    const TILES: [(u32, u32); 7] = [(2253, 1204), (2254, 1204), (2253, 1203), (2251, 1196), (2251, 1197), (2252, 1196), (2252, 1197)];

    /// A committed tile's lines as it has them and smoothed as one of zoom `z`, and which are railways in use.
    struct Tile {
        raw: Vec<Line>,
        smooth: Vec<Line>,
        in_use: Vec<bool>,
    }

    fn tile((x, y): (u32, u32), z: u32) -> Tile {
        let path = format!("{}/../map/tests/data/tiles/openrailwaymap/12/{x}/{y}.pbf", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).unwrap();
        let mut t = Tile { raw: Vec::new(), smooth: Vec::new(), in_use: Vec::new() };
        for (f, lines) in smooth_lines(&mvt::layer(&bytes, "railway_line_high").unwrap(), z, y) {
            let raw = f.lines();
            assert_eq!(raw.len(), lines.len());
            let in_use = f.text("feature") == Some("rail") && f.text("state").is_none_or(|s| s == "present");
            t.in_use.extend(raw.iter().map(|_| in_use));
            t.raw.extend(raw);
            t.smooth.extend(lines);
        }
        t
    }

    /// The corners of the railways in use among `lines`, degrees, the smallest first.
    fn corners(lines: &[Line], in_use: &[bool]) -> Vec<f64> {
        let turn = |w: &[Point]| {
            let (u, v) = ((w[1].0 - w[0].0, w[1].1 - w[0].1), (w[2].0 - w[1].0, w[2].1 - w[1].1));
            (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1).abs().to_degrees()
        };
        let mut all: Vec<f64> = lines.iter().zip(in_use).filter(|l| *l.1).flat_map(|(l, _)| l.windows(3).map(turn)).collect();
        all.sort_by(f64::total_cmp);
        all
    }

    /// How far `p` is from `line`.
    fn off(p: Point, line: &Line) -> f64 {
        let to = |w: &[Point]| {
            let (u, v) = ((w[1].0 - w[0].0, w[1].1 - w[0].1), (p.0 - w[0].0, p.1 - w[0].1));
            let t = ((u.0 * v.0 + u.1 * v.1) / (u.0 * u.0 + u.1 * u.1)).clamp(0.0, 1.0);
            (v.0 - t * u.0).hypot(v.1 - t * u.1)
        };
        line.windows(2).map(to).fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn a_real_tile_s_small_corners_go_and_its_points_move_little() {
        let t = tile(TILES[0], 12);
        let share = |all: &[f64], k: f64| all[(all.len() as f64 * k) as usize];
        let (raw, smooth) = (corners(&t.raw, &t.in_use), corners(&t.smooth, &t.in_use));
        let over = |all: &[f64], degrees: f64| all.iter().filter(|c| **c > degrees).count();
        assert!(share(&raw, 0.5) > 2.4 && share(&raw, 0.95) > 9.0 && over(&raw, 3.0) > 800);
        assert!(share(&smooth, 0.5) < 1.4 && share(&smooth, 0.95) < 2.2 && over(&smooth, 3.0) < 20);
        // in units of 1.2 m
        let mut moved: Vec<f64> = t.raw.iter().zip(&t.smooth).flat_map(|(r, s)| r.iter().map(|p| off(*p, s))).collect();
        moved.sort_by(f64::total_cmp);
        assert!(share(&moved, 0.5) < 0.2 && moved[moved.len() - 1] < LIMIT + 1e-9);
    }

    #[test]
    fn what_touched_still_touches_and_crossings_and_dead_ends_stay() {
        let (mut joints, mut crossings, mut dead_ends) = (0, 0, 0);
        for t in TILES.map(|at| tile(at, 12)) {
            let mut places: HashMap<[u64; 2], Vec<(usize, usize)>> = HashMap::new();
            for (i, line) in t.raw.iter().enumerate() {
                for (k, p) in line.iter().enumerate() {
                    places.entry([p.0.to_bits(), p.1.to_bits()]).or_default().push((i, k));
                }
            }
            for (place, there) in places {
                // where a line ends there now
                let end = there.iter().find_map(|&(i, k)| match k {
                    0 => Some(t.smooth[i][0]),
                    _ if k == t.raw[i].len() - 1 => t.smooth[i].last().copied(),
                    _ => None,
                });
                let old = place.map(f64::from_bits).into();
                match (there.len(), end) {
                    (1, None) => continue,
                    (1, Some(end)) => {
                        assert_eq!(end, old);
                        dead_ends += 1;
                    }
                    (_, None) => crossings += 1,
                    _ => joints += 1,
                }
                for (i, k) in there {
                    let line = &t.smooth[i];
                    let new = end.unwrap_or(old);
                    let still = if k == 0 { line[0] == new } else if k == t.raw[i].len() - 1 { line[line.len() - 1] == new } else { line.contains(&new) };
                    assert!(still, "{old:?}");
                }
            }
        }
        assert!(joints > 400 && crossings > 40 && dead_ends > 200);
    }

    #[test]
    fn neighbouring_tiles_still_meet() {
        // where lines cross the edge at `edge` of the axis `k`, along it
        let crossings = |lines: &[Line], k: usize, edge: f64| -> Vec<f64> {
            let along = |w: &[Point]| {
                let [a, b] = [w[0], w[1]].map(|p| if k == 0 { (p.0 - edge, p.1) } else { (p.1 - edge, p.0) });
                ((a.0 < 0.0) != (b.0 < 0.0)).then(|| a.1 + (b.1 - a.1) * a.0 / (a.0 - b.0))
            };
            lines.iter().flat_map(|l| l.windows(2).filter_map(along)).collect()
        };
        let mut met = 0;
        for (a, b, k) in [(2, 0, 1), (0, 1, 0), (3, 4, 1), (4, 6, 0)] {
            let (a, b) = (tile(TILES[a], 12), tile(TILES[b], 12));
            let apart = |a: &[Line], b: &[Line]| {
                let (a, b) = (crossings(a, k, 4096.0), crossings(b, k, 0.0));
                assert_eq!(a.len(), b.len());
                a.iter().map(|p| b.iter().map(|q| (p - q).abs()).fold(f64::INFINITY, f64::min)).fold(0.0, f64::max)
            };
            let (raw, smooth) = (apart(&a.raw, &b.raw), apart(&a.smooth, &b.smooth));
            // (a centimetre more than they were, at most)
            assert!(smooth < raw + 0.01, "{raw} units apart, now {smooth}");
            met += crossings(&a.raw, k, 4096.0).len();
        }
        assert_eq!(met, 31);
    }

    #[test]
    fn a_real_corner_stays() {
        // a track there turns by 30° between pieces of 158 m and 30 m
        let t = tile(TILES[6], 12);
        let corner = (125.0, 1483.0);
        let i = t.raw.iter().position(|l| l.contains(&corner)).unwrap();
        let k = t.smooth[i].iter().position(|p| *p == corner).unwrap();
        assert!(corners(&[t.smooth[i][k - 1..=k + 1].to_vec()], &[true])[0] > 25.0);
    }

    #[test]
    fn a_far_zoom_stays_as_it_is() {
        let t = tile(TILES[0], 11);
        assert_eq!(t.raw, t.smooth);
    }

    #[test]
    fn a_line_over_a_tile_s_corner_goes_one_way() {
        // over two of its edges, whichever comes first
        let way = [(100.0, -50.0), (50.0, 0.0), (0.0, 50.0), (-50.0, 100.0)];
        for way in [way, [way[3], way[2], way[1], way[0]]] {
            let mut line = vec![way[0], way[3]];
            smooth(&mut [&mut line], 1.0, 4096.0);
            assert!(line.len() == 4 && line.iter().zip(way).all(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1) < 1e-9), "{line:?}");
        }
    }

    #[test]
    fn a_ring_stays_closed_and_points_in_one_place_do_no_harm() {
        let round = |k: i32| {
            let a = f64::from(k) * PI / 20.0;
            ((100.0 * a.cos()).round(), (100.0 * a.sin()).round())
        };
        let mut ring: Vec<Line> = vec![(0..=15).map(round).collect(), (15..=40).map(round).collect()];
        ring[1][25] = round(0);
        let mut whole: Line = (0..=40).map(round).collect();
        whole[40] = whole[0];
        let mut still: Line = vec![(5.0, 5.0); 2];
        let mut twice: Line = vec![(500.0, 0.0), (500.0, 0.0), (550.0, 1.0), (550.0, 1.0), (600.0, 0.0), (600.0, 0.0)];
        let [first, second] = &mut ring[..] else { unreachable!() };
        smooth(&mut [first, second, &mut whole, &mut still, &mut twice], 1.0, 4096.0);
        assert_eq!((ring[0][15], ring[0][0]), (ring[1][0], *ring[1].last().unwrap()));
        assert_eq!(whole[0], *whole.last().unwrap());
        assert_eq!(still, [(5.0, 5.0); 2]);
        for p in ring.iter().flatten().chain(&whole) {
            assert!((p.0.hypot(p.1) - 100.0).abs() < 1.5, "{p:?}");
        }
        assert!(twice.iter().all(|p| (500.0..=600.0).contains(&p.0) && (0.0..=1.0).contains(&p.1)), "{twice:?}");
    }
}
