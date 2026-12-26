//! How high Sweden's buildings are and how their roofs lie, from Lantmäteriet's measured heights
//! (`rustradar_core::lm_heights`): the dots inside an outline against each roof [`crate::roofs`]
//! can build, the closest one taken ([`measure`]).
//!
//! What no such roof fits (a block of many roofs, a house since pulled down), and what is mapped in
//! detail, stays as it is mapped ([`plain`]).

use rustradar_core::lm_heights::{ACROSS, BYTES, DOTS, GROUND_ACROSS, GROUND_STEP, metres};
use serde_json::Value;

use crate::roofs::{RoofInput, rise_over};
use crate::streets_gl::{Properties, sgl_building};

type P = [f64; 2];

/// Dots this near an outline are left out, metres: a roof hangs over its walls, and outlines are a
/// little off.
const EDGE_M: f64 = 0.8;
/// The longest building measured, metres: one over a tile's edge is then in both tiles' dots.
const LONGEST_M: f64 = 150.0;
const FEWEST_DOTS: usize = 16;
/// About as many dots of a building are looked at.
const MOST_DOTS: f64 = 4000.0;
/// How far off its dots a roof may be, metres on average: a pitched one, a flat one.
const PITCHED_OFF_M: f64 = 0.5;
const FLAT_OFF_M: f64 = 0.8;
/// The share of the dots a roof answers for: the rest are chimneys, dormers and trees.
const SHARE: f64 = 0.8;

/// The heights round one map tile.
pub struct Heights(Vec<u16>);

impl Heights {
    /// An answer's bytes; none when they are not one.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        (bytes.len() == BYTES).then(|| Heights(bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect()))
    }

    /// The surface at a dot, and the bare ground by it, metres over the sea.
    fn at(&self, column: usize, row: usize) -> Option<(f64, f64)> {
        let ground = ACROSS * ACROSS + row / GROUND_STEP * GROUND_ACROSS + column / GROUND_STEP;
        Some((metres(self.0[row * ACROSS + column])?, metres(self.0[ground])?))
    }
}

/// A building as measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// To the top of its roof, metres over the ground round it.
    pub height: f64,
    pub roof_height: f64,
    /// `flat`, `gabled`, `hipped`, `pyramidal` or `skillion`.
    pub roof_type: &'static str,
    /// The ridge runs across the longer side.
    pub across: bool,
    /// The way a `skillion` slopes down, degrees from north (never 0: that reads as not mapped).
    pub direction: Option<f64>,
}

impl Measured {
    /// Puts it in a building's properties, in place of what is mapped.
    pub fn give(&self, p: &mut Properties) {
        p.insert("height".into(), Value::from(self.height));
        p.insert("roofHeight".into(), Value::from(self.roof_height));
        p.insert("roofType".into(), Value::from(self.roof_type));
        p.insert("roofOrientation".into(), Value::from(if self.across { "across" } else { "along" }));
        p.insert("roofDirection".into(), self.direction.map_or(Value::Null, Value::from));
        // (0 roof metres reads as not mapped, and its levels count instead)
        p.remove("roofLevels");
    }
}

/// Whether a building is mapped simply enough to be measured: walls from the ground up, under a roof
/// of one of the shapes tried here. (A tower's onion is better mapped than measured.)
pub fn plain(p: &Properties) -> bool {
    let b = sgl_building(p);
    b.min_height <= 0.0 && ["flat", "gabled", "hipped", "pyramidal", "skillion"].contains(&b.roof_type) && p.get("buildingType").and_then(Value::as_str) != Some("roof")
}

/// Whether a point is in a polygon (its outline, then its holes), and how far it is from its edges.
fn inside(rings: &[Vec<P>], q: P) -> (bool, f64) {
    let (mut inside, mut near) = (false, f64::INFINITY);
    for ring in rings {
        for (i, &a) in ring.iter().enumerate() {
            let b = ring[(i + 1) % ring.len()];
            if (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                inside = !inside;
            }
            let d = [b[0] - a[0], b[1] - a[1]];
            let t = (((q[0] - a[0]) * d[0] + (q[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-12)).clamp(0.0, 1.0);
            near = near.min((a[0] + t * d[0] - q[0]).hypot(a[1] + t * d[1] - q[1]));
        }
    }
    (inside, near)
}

fn bounds(ring: &[P]) -> [f64; 4] {
    ring.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

/// Which of a tile's buildings stand in another's outline, or have another in theirs: a building
/// mapped part by part.
pub fn in_parts(outlines: &[&[Vec<P>]]) -> Vec<bool> {
    let boxes: Vec<[f64; 4]> = outlines.iter().map(|o| bounds(&o[0])).collect();
    let mut out = vec![false; outlines.len()];
    for (i, part) in outlines.iter().enumerate() {
        let n = part[0].len() as f64;
        let middle = part[0].iter().fold([0.0, 0.0], |m, p| [m[0] + p[0] / n, m[1] + p[1] / n]);
        for (j, b) in boxes.iter().enumerate() {
            if i != j && middle[0] > b[0] && middle[0] < b[2] && middle[1] > b[1] && middle[1] < b[3] && inside(outlines[j], middle).0 {
                (out[i], out[j]) = (true, true);
            }
        }
    }
    out
}

fn median(values: &mut [f64]) -> f64 {
    let k = values.len() / 2;
    *values.select_nth_unstable_by(k, f64::total_cmp).1
}

/// The straight line nearest some `(weight, x, y)`: its height at 0 and its climb.
fn line(points: impl Iterator<Item = (f64, f64, f64)>) -> (f64, f64) {
    let (mut n, mut x, mut y, mut xx, mut xy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (w, px, py) in points {
        (n, x, y, xx, xy) = (n + w, x + w * px, y + w * py, xx + w * px * px, xy + w * px * py);
    }
    let spread = n * xx - x * x;
    let climb = if spread > 1e-9 { (n * xy - x * y) / spread } else { 0.0 };
    ((y - climb * x) / n, climb)
}

/// A roof's eaves and climb fitted to its dots (`(how far up the roof, height)`), and how far off the
/// nearest [`SHARE`] of them it is on average.
fn fit(dots: &[(f64, f64)]) -> (f64, f64, f64) {
    const STEPS: usize = 8;
    let mut steps: [Vec<f64>; STEPS] = Default::default();
    for &(up, h) in dots {
        steps[((up * STEPS as f64) as usize).min(STEPS - 1)].push(h);
    }
    // first the medians going up it, which no tree over a corner moves, then the dots near that
    let medians = steps.iter_mut().enumerate().filter(|(_, s)| !s.is_empty()).map(|(i, s)| (s.len() as f64, (i as f64 + 0.5) / STEPS as f64, median(s)));
    let (mut eaves, mut climb) = line(medians);
    let mut off = 0.0;
    for round in 0..4 {
        let mut near: Vec<(f64, f64, f64)> = dots.iter().map(|&(up, h)| ((h - eaves - climb * up).abs(), up, h)).collect();
        let keep = ((dots.len() as f64 * SHARE) as usize).max(1);
        near.select_nth_unstable_by(keep - 1, |a, b| a.0.total_cmp(&b.0));
        near.truncate(keep);
        off = near.iter().map(|d| d.0).sum::<f64>() / keep as f64;
        if round < 3 {
            (eaves, climb) = line(near.iter().map(|d| (1.0, d.1, d.2)));
        }
    }
    (eaves, climb, off)
}

/// The building whose outline is `rings` (its outline, then its holes), in metres east and north
/// of its tile's north-west corner, the tile `tile_metres` across; none where no roof fits.
pub fn measure(rings: &[Vec<P>], tile_metres: f64, heights: &Heights) -> Option<Measured> {
    let outline = rings.first()?;
    let [west, south, east, north] = bounds(outline);
    let (wide, long) = (east - west, north - south);
    let dot = tile_metres / DOTS as f64;
    if wide.hypot(long) > LONGEST_M {
        return None;
    }
    // every dot, or every second, fourth... of the map's (two tiles then look at the same ones)
    let step = ((wide * long / (dot * dot) / MOST_DOTS).sqrt().max(1.0).log2().ceil().exp2()) as usize;
    let margin = ((ACROSS - DOTS) / 2) as f64;
    let from = |v: f64| ((v / dot + margin).max(0.0) as usize).next_multiple_of(step);
    let to = |v: f64| ((v / dot + margin).max(0.0) as usize).min(ACROSS - 1);
    let mut dots: Vec<(P, f64)> = Vec::new();
    let (mut grounds, mut all) = (0.0, 0usize);
    for row in (from(-north)..=to(-south)).step_by(step) {
        for column in (from(west)..=to(east)).step_by(step) {
            let q = [(column as f64 - margin + 0.5) * dot, -(row as f64 - margin + 0.5) * dot];
            let (is_in, edge) = inside(rings, q);
            if !is_in || edge < EDGE_M {
                continue;
            }
            all += 1;
            if let Some((surface, ground)) = heights.at(column, row) {
                grounds += ground;
                dots.push((q, surface));
            }
        }
    }
    if dots.len() < FEWEST_DOTS || dots.len() * 10 < all * 7 {
        return None;
    }
    // (over the ground's middle height: the roof is level though the ground is not)
    let ground = grounds / dots.len() as f64;
    let mut hs: Vec<f64> = dots.iter().map(|d| d.1 - ground).collect();
    let flat = median(&mut hs);
    let (_, _, flat_off) = fit(&hs.iter().map(|&h| (0.0, h)).collect::<Vec<_>>());

    let axes = crate::roofs::bounding_rectangle(outline);
    let ways = axes.axes.iter().flat_map(|a| [[a[0], a[1]], [-a[0], -a[1]]]).map(|a| 360.0 - (-a[0].atan2(a[1]).to_degrees()).rem_euclid(360.0));
    let tried = [("gabled", false, None), ("gabled", true, None), ("hipped", false, None), ("pyramidal", false, None)].into_iter().chain(ways.map(|d| ("skillion", false, Some(d))));
    let mut best: Option<(f64, Measured)> = None;
    for (shape, across, direction) in tried {
        let input = RoofInput { ring: outline, holes: &[], base: 0.0, height: 1.0, shape, orientation: across.then_some("across"), direction };
        let Some(rise) = rise_over(&input) else { continue };
        let (eaves, climb, off) = fit(&dots.iter().map(|&(q, h)| (rise(q), h - ground)).collect::<Vec<_>>());
        // (steeper than about 70° over half its narrower side is no roof)
        let run = axes.half[0].min(axes.half[1]);
        if climb < 0.7 || climb > 2.7 * run || off > PITCHED_OFF_M || off > 0.6 * flat_off || eaves < 1.0 {
            continue;
        }
        if best.as_ref().is_none_or(|b| off < 0.95 * b.0) {
            best = Some((off, Measured { height: eaves + climb, roof_height: climb, roof_type: shape, across, direction }));
        }
    }
    let flat = (flat_off <= FLAT_OFF_M && flat >= 1.8).then_some(Measured { height: flat, roof_height: 0.0, roof_type: "flat", across: false, direction: None });
    best.map(|b| b.1).or(flat).filter(|m| m.height < 300.0)
}

#[cfg(test)]
mod tests {
    use rustradar_core::lm_heights::{NONE, code};

    use super::*;

    /// A zoom-16 tile's width at Stockholm.
    const TILE_M: f64 = 311.8;

    /// Heights round a tile whose surface is `surface(east, north)`, metres, over ground 12 m up.
    fn heights(surface: impl Fn(P) -> Option<f64>) -> Heights {
        let dot = TILE_M / DOTS as f64;
        let mut out: Vec<u16> = (0..ACROSS * ACROSS)
            .map(|k| {
                let q = [((k % ACROSS) as f64 - 256.0 + 0.5) * dot, -((k / ACROSS) as f64 - 256.0 + 0.5) * dot];
                surface(q).map_or(NONE, |h| code(h as f32))
            })
            .collect();
        out.extend(vec![code(12.0); GROUND_ACROSS * GROUND_ACROSS]);
        Heights(out)
    }

    /// A house `half` metres each way from its middle, turned 30°.
    fn house(half: P) -> Vec<P> {
        let (s, c) = 30f64.to_radians().sin_cos();
        [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| [x * half[0], y * half[1]]).map(|[x, y]| [120.0 + x * c - y * s, -90.0 + x * s + y * c]).to_vec()
    }

    /// Noise to a quarter of a metre, the same at the same place.
    fn noise(q: P) -> f64 {
        let v = (q[0] * 127.1 + q[1] * 311.7).sin() * 43758.5453;
        (v - v.floor() - 0.5) * 0.5
    }

    /// The house with a roof of `shape`, 6 m to its eaves and `up` over them, a chimney in it and a
    /// tree over its corner.
    fn seen(ring: &[P], shape: &'static str, across: bool, direction: Option<f64>, up: f64) -> Heights {
        let input = RoofInput { ring, holes: &[], base: 0.0, height: 1.0, shape, orientation: across.then_some("across"), direction };
        let rise = rise_over(&input);
        let rings = [ring.to_vec()];
        heights(move |q| {
            let ground = 12.0 + noise(q) * 0.2;
            let tree = (q[0] - rings[0][0][0]).hypot(q[1] - rings[0][0][1]) < 3.5;
            let chimney = (q[0] - 121.0).abs() < 0.6 && (q[1] + 88.0).abs() < 0.6;
            Some(match inside(&rings, q).0 {
                _ if tree => ground + 14.0,
                true if chimney => ground + 6.0 + up + 1.5,
                true => ground + 6.0 + up * rise.as_ref().map_or(0.0, |r| r(q)) + noise(q),
                false => ground,
            })
        })
    }

    #[test]
    fn roofs_are_told_apart_by_their_dots() {
        let ring = house([9.0, 5.0]);
        for (shape, across, direction, up) in
            [("gabled", false, None, 3.5), ("gabled", true, None, 3.5), ("hipped", false, None, 3.0), ("skillion", false, Some(60.0), 2.5), ("skillion", false, Some(330.0), 2.0), ("flat", false, None, 0.0)]
        {
            let m = measure(std::slice::from_ref(&ring), TILE_M, &seen(&ring, shape, across, direction, up)).unwrap_or_else(|| panic!("no {shape}"));
            assert_eq!((m.roof_type, m.across), (shape, across), "{m:?}");
            assert!((m.height - 6.0 - up).abs() < 0.3 && (m.roof_height - up).abs() < 0.3, "{shape}: {m:?}");
            match (m.direction, direction) {
                (Some(a), Some(b)) => assert!((a - b).abs() < 1.0, "{a}° for {b}°"),
                (a, b) => assert_eq!(a, b),
            }
        }
        let square = house([6.0, 6.0]);
        let m = measure(std::slice::from_ref(&square), TILE_M, &seen(&square, "pyramidal", false, None, 4.0)).unwrap();
        assert!(["pyramidal", "hipped"].contains(&m.roof_type) && (m.height - 10.0).abs() < 0.3, "{m:?}");
    }

    /// A slope facing due north is 360°, never the 0° that reads as not mapped.
    #[test]
    fn a_slope_to_the_north_has_a_direction() {
        let ring = vec![[100.0, -100.0], [116.0, -100.0], [116.0, -90.0], [100.0, -90.0]];
        let m = measure(std::slice::from_ref(&ring), TILE_M, &seen(&ring, "skillion", false, Some(360.0), 2.5)).unwrap();
        assert_eq!((m.roof_type, m.direction), ("skillion", Some(360.0)));
    }

    #[test]
    fn what_no_roof_fits_is_left_as_mapped() {
        let ring = house([20.0, 15.0]);
        // two halves a storey apart, a house pulled down, no heights, one too long
        let halves = heights(|q| Some(if q[0] < 120.0 { 22.0 } else { 34.0 }));
        assert_eq!(measure(std::slice::from_ref(&ring), TILE_M, &halves), None);
        assert_eq!(measure(std::slice::from_ref(&ring), TILE_M, &heights(|_| Some(12.1))), None);
        assert_eq!(measure(&[ring], TILE_M, &heights(|_| None)), None);
        assert_eq!(measure(&[house([100.0, 20.0])], TILE_M, &heights(|_| Some(20.0))), None);
        assert!(Heights::read(&[0; 10]).is_none());
        let props = |v: Value| v.as_object().unwrap().clone().into_iter().collect::<Properties>();
        assert!(plain(&props(serde_json::json!({"height": 8, "roofType": "gabled"}))));
        for mapped in [serde_json::json!({"roofType": "onion"}), serde_json::json!({"minHeight": 4, "height": 9}), serde_json::json!({"buildingType": "roof"})] {
            assert!(!plain(&props(mapped)));
        }
        let (whole, part, apart) = ([house([9.0, 5.0])], [house([2.0, 2.0])], [house([9.0, 5.0]).iter().map(|p| [p[0] + 60.0, p[1]]).collect::<Vec<P>>()]);
        assert_eq!(in_parts(&[&whole, &part, &apart]), [true, true, false]);
    }

    /// A house over a tile's edge measures the same from the tile beside it.
    #[test]
    fn both_tiles_see_the_same_roof() {
        let ring: Vec<P> = house([9.0, 5.0]).iter().map(|p| [p[0] + TILE_M - 120.0, p[1]]).collect();
        let beside: Vec<P> = ring.iter().map(|p| [p[0] - TILE_M, p[1]]).collect();
        let here = seen(&ring, "gabled", false, None, 3.5);
        let there = Heights((0..ACROSS * ACROSS).map(|k| if k % ACROSS < DOTS { here.0[k + DOTS] } else { NONE }).chain(here.0[ACROSS * ACROSS..].iter().copied()).collect());
        let (a, b) = (measure(&[ring], TILE_M, &here).unwrap(), measure(&[beside], TILE_M, &there).unwrap());
        assert!((a.height - b.height).abs() < 1e-6 && a.roof_type == b.roof_type, "{a:?} {b:?}");
    }

    #[test]
    fn a_measured_roof_is_read_as_it_was_measured() {
        let mut p: Properties = [("height".to_owned(), Value::from(5)), ("roofLevels".to_owned(), Value::from(2))].into_iter().collect();
        Measured { height: 7.25, roof_height: 0.0, roof_type: "flat", across: false, direction: None }.give(&mut p);
        let b = sgl_building(&p);
        assert_eq!((b.height, b.roof_height, b.roof_type), (7.25, 0.0, "flat"));
        Measured { height: 9.5, roof_height: 3.0, roof_type: "gabled", across: true, direction: None }.give(&mut p);
        let b = sgl_building(&p);
        assert_eq!((b.height, b.roof_height, b.roof_type), (9.5, 3.0, "gabled"));
    }
}
