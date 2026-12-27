//! Level crossings, from the Overpass answer [`crate::objects::marks`] reads (`railway=level_crossing`
//! with the roads and tracks through them): their crossed signs, posts, red lights and barriers, which
//! close for a train drawn on its way there ([`Crossing::train_in`]).
//!
//! A barrier follows its `crossing:barrier` tag. Most crossings have none: there a road has half
//! barriers and lights, a track, drive or footpath its signs only.
//!
//! shortcut: the signs stand on the right everywhere; mirror them where the road drives on the left.

use std::collections::HashMap;

use glam::{DVec2, DVec3};
use serde_json::Value;

use crate::objects::{Builder, Strut};

const RED: [u8; 3] = [200, 30, 26];
const WHITE: [u8; 3] = [236, 238, 238];
const POST: [u8; 3] = [92, 98, 102];
/// A light's lens, dark and lit.
const DARK_LENS: [u8; 3] = [52, 14, 14];
const LIT_LENS: [u8; 3] = [255, 48, 32];

/// Tracks this near each other along one road are one crossing, metres.
const ONE_CROSSING_M: f64 = 25.0;
/// From the outermost track's middle to the barrier, metres.
const CLEAR_M: f64 = 4.5;
/// It closes for a train this far off, metres.
pub const WARNED_M: f64 = 600.0;
/// The arm's stripes, metres, and its height closed.
const STRIPE_M: f64 = 0.75;
const ARM_M: f64 = 1.0;

/// An arm that comes down from its post, or none (`length_m` 0), and the post's two lights.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Post {
    /// Where it stands and the ways across the road and along it, tile units (a metre long each).
    at: DVec2,
    across: DVec2,
    length_m: f64,
    lights: bool,
}

/// A level crossing that moves.
#[derive(Debug, Clone, PartialEq)]
pub struct Crossing {
    /// Where its tracks cross, `[lon, lat]`, and the way each runs (east, north).
    tracks: Vec<([f64; 2], DVec2)>,
    posts: Vec<Post>,
}

/// A lamp of a crossing's: where (tile units), how high (metres), and which of the two it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    pub at: [f32; 2],
    pub height_m: f32,
    pub second: bool,
}

impl Crossing {
    /// How far off, metres, a train's car is that is on its way here (0 or less: on the crossing), if
    /// it is: `at` is the car's middle, `heading` the way it goes (degrees), `length` its length.
    pub fn train_in(&self, at: [f64; 2], heading: f64, length: f64) -> Option<f64> {
        let way = DVec2::from_angle((90.0 - heading).to_radians());
        let metres = DVec2::new(111_320.0 * at[1].to_radians().cos(), 111_320.0);
        self.tracks
            .iter()
            .filter_map(|&(place, track)| {
                let to = DVec2::new(place[0] - at[0], place[1] - at[1]) * metres;
                let d = to.length();
                let reach = 0.5 * length + CLEAR_M;
                if d <= reach {
                    // (standing on it, not passing beside it)
                    return (to.perp_dot(track).abs() < 3.0).then_some(d - reach);
                }
                if d > WARNED_M || to.dot(way) <= 0.5 * d {
                    return None;
                }
                // on one bend from here to there, the way there turns from the car's as the track does
                // from it; beside the track by `off` metres it does not
                let track = if to.dot(track) < 0.0 { -track } else { track };
                let off = 0.5 * d * (way.angle_to(to) - to.angle_to(track)).abs();
                (off < 6.0 + 0.03 * d).then_some(d - reach)
            })
            .reduce(f64::min)
    }

    /// Its arms (`down` from 0, upright, to 1, closed) and its lenses (`lit`: the one of the two that
    /// is). As many whatever they are.
    pub fn struts(&self, down: f64, lit: Option<bool>, out: &mut Vec<Strut>) {
        for post in &self.posts {
            let foot = post.at.as_vec2().to_array();
            let mut strut = |a: DVec3, b: DVec3, width_m: f32, colour| {
                let place = |p: DVec3| [p.x as f32, p.y as f32, p.z as f32];
                out.push(Strut { a: place(a), b: place(b), width_m, colour, lit: false, feet: [foot; 2], mix: [0.0; 2] });
            };
            if post.length_m > 0.0 {
                let (sin, cos) = ((1.0 - down) * 85f64.to_radians()).sin_cos();
                let along = |m: f64| (post.at + post.across * (m * cos)).extend(ARM_M + m * sin);
                let n = (post.length_m / STRIPE_M).ceil() as usize;
                for k in 0..n {
                    let m = |k: usize| post.length_m * k as f64 / n as f64;
                    strut(along(m(k)), along(m(k + 1)), 0.14, if k % 2 == 0 { RED } else { WHITE });
                }
            }
            for (second, at) in post.lenses() {
                strut(at.extend(2.05), at.extend(2.35), 0.3, if lit == Some(second) { LIT_LENS } else { DARK_LENS });
            }
        }
    }

    pub fn lamps(&self) -> impl Iterator<Item = Lamp> + '_ {
        self.posts.iter().flat_map(Post::lenses).map(|(second, at)| Lamp { at: at.as_vec2().to_array(), height_m: 2.2, second })
    }
}

impl Post {
    fn lenses(&self) -> impl Iterator<Item = (bool, DVec2)> + use<> {
        let post = *self;
        [false, true].into_iter().filter(move |_| post.lights).map(move |second| (second, post.at + post.across * if second { 0.35 } else { -0.35 }))
    }
}

/// A way of the answer through a crossing: the way it runs there (metres, east and north) and its tags.
struct Through<'a> {
    way: DVec2,
    tags: &'a Value,
}

/// The crossings of an answer's `elements`, their signs and posts built with `b`; `place` is where a
/// longitude and latitude are in its metres. Those not in its tile are left out.
pub(crate) fn build(b: &mut Builder, elements: &[Value], place: impl Fn([f64; 2]) -> DVec2) -> Vec<Crossing> {
    let nodes: Vec<(&Value, [f64; 2])> = elements
        .iter()
        .filter(|e| e["tags"]["railway"] == "level_crossing")
        .filter_map(|e| Some((&e["tags"], [e["lon"].as_f64()?, e["lat"].as_f64()?])))
        .collect();
    if nodes.is_empty() {
        return Vec::new();
    }
    // the ways through each node (a way's points are the nodes' own numbers)
    let key = |[lon, lat]: [f64; 2]| ((lon * 1e7).round() as i64, (lat * 1e7).round() as i64);
    let index: HashMap<(i64, i64), usize> = nodes.iter().enumerate().map(|(i, (_, at))| (key(*at), i)).collect();
    let mut roads: Vec<Option<Through>> = nodes.iter().map(|_| None).collect();
    let mut rails: Vec<Option<DVec2>> = vec![None; nodes.len()];
    for e in elements {
        let Some(points) = e["geometry"].as_array() else { continue };
        let points: Vec<[f64; 2]> = points.iter().filter_map(|p| Some([p["lon"].as_f64()?, p["lat"].as_f64()?])).collect();
        for (k, &p) in points.iter().enumerate() {
            let Some(&i) = index.get(&key(p)) else { continue };
            let way = (place(points[(k + 1).min(points.len() - 1)]) - place(points[k.saturating_sub(1)])).normalize_or_zero();
            if way == DVec2::ZERO {
                continue;
            }
            if e["tags"]["highway"].is_string() {
                roads[i].get_or_insert(Through { way, tags: &e["tags"] });
            } else if e["tags"]["railway"].is_string() {
                rails[i].get_or_insert(way);
            }
        }
    }
    let mut left: Vec<usize> = (0..nodes.len()).filter(|&i| roads[i].is_some() && rails[i].is_some()).collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let Some(road) = &roads[first] else { continue };
        let along = road.way;
        // the road's other tracks here
        let start = place(nodes[first].1);
        let mut tracks = vec![first];
        left.retain(|&i| {
            let to = place(nodes[i].1) - start;
            let same = to.length() < ONE_CROSSING_M && to.perp_dot(along).abs() < 4.0;
            if same {
                tracks.push(i);
            }
            !same
        });
        let at: Vec<f64> = tracks.iter().map(|&i| (place(nodes[i].1) - start).dot(along)).collect();
        let [near, far] = [at.iter().copied().fold(f64::MAX, f64::min), at.iter().copied().fold(f64::MIN, f64::max)];
        if !b.mine(start + along * (0.5 * (near + far))) || b.full() {
            continue;
        }
        let tag = |k: &str| tracks.iter().find_map(|&i| nodes[i].0[k].as_str()).unwrap_or_default();
        let (half_width, is_road) = match road.tags["highway"].as_str().unwrap_or_default() {
            "motorway" | "trunk" | "primary" | "secondary" => (4.0, true),
            "tertiary" => (3.3, true),
            "unclassified" | "residential" | "living_street" => (2.8, true),
            "service" | "track" => (2.0, false),
            _ => (1.3, false),
        };
        // how many arms each side has, and how far across the road each goes
        let (arms, reach) = match tag("crossing:barrier") {
            "" if is_road => (1, half_width),
            "" | "no" => (0, 0.0),
            "full" => (1, 2.0 * half_width),
            "double_half" => (2, half_width),
            _ => (1, half_width),
        };
        let lights = arms > 0 || tag("crossing:light") == "yes";
        // (further back where the road crosses at a slant)
        let clear = CLEAR_M / rails[first].map_or(1.0, |t| t.perp_dot(along).abs().max(0.4));
        let mut posts = Vec::new();
        for (towards, edge) in [(along, near - clear), (-along, -(far + clear))] {
            // for who comes this way, on their right; a second arm's post on their left
            let right = -towards.perp();
            let line = start + towards * edge;
            for side in [1.0, -1.0].into_iter().take(arms.max(1)) {
                let across = -right * side;
                let foot = line + right * (side * (half_width + 0.9));
                b.strut(foot.extend(0.0), foot.extend(3.1), 0.12, POST, foot);
                if side > 0.0 {
                    // the crossed sign, facing them
                    for tilt in [0.45, -0.45] {
                        let end = |s: f64| (foot + right * (0.6 * s)).extend(2.8 + tilt * s);
                        for (from, to, colour) in [(-1.0, -0.5, RED), (-0.5, 0.5, WHITE), (0.5, 1.0, RED)] {
                            b.strut(end(from), end(to), 0.16, colour, foot);
                        }
                    }
                }
                let [origin, across] = [b.tile_units(foot), b.tile_units(across)];
                posts.push(Post { at: origin, across, length_m: if arms > 0 { reach + 0.7 } else { 0.0 }, lights });
            }
        }
        if lights {
            let tracks = tracks.iter().filter_map(|&i| Some((nodes[i].1, rails[i]?))).collect();
            out.push(Crossing { tracks, posts });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::objects::{MARKS_ZOOM, TileIndex, marks};
    use crate::camera::lng_lat_to_world;

    /// Two tracks going north over a road going east at 55.6° north, 12.9° east, 5 m apart.
    fn crossing(tags: &str, highway: &str) -> crate::objects::Objects {
        let lon = |m: f64| 12.9 + m / (111_320.0 * 55.6f64.to_radians().cos());
        let lat = |m: f64| 55.6 + m / 111_320.0;
        let node = |x: f64| format!(r#"{{"type": "node", "lat": {:.7}, "lon": {:.7}, "tags": {{"railway": "level_crossing"{tags}}}}}"#, lat(0.0), lon(x));
        let p = |x: f64, y: f64| format!(r#"{{"lat": {:.7}, "lon": {:.7}}}"#, lat(y), lon(x));
        let way = |tag: &str, points: &[String]| format!(r#"{{"type": "way", "tags": {{{tag}}}, "geometry": [{}]}}"#, points.join(","));
        let json = format!(
            r#"{{"elements": [{}]}}"#,
            [
                node(0.0),
                node(5.0),
                way(&format!(r#""highway": "{highway}""#), &[p(-50.0, 0.0), p(0.0, 0.0), p(5.0, 0.0), p(50.0, 0.0)]),
                way(r#""railway": "rail""#, &[p(0.0, -50.0), p(0.0, 0.0), p(0.0, 50.0)]),
                way(r#""railway": "rail""#, &[p(5.0, -50.0), p(5.0, 0.0), p(5.0, 50.0)]),
            ]
            .join(",")
        );
        let [x, y] = lng_lat_to_world([12.9, 55.6]).map(|v| v / 512.0 * 1024.0);
        marks(TileIndex { x: x as u32, y: (1024.0 - y) as u32, z: MARKS_ZOOM }, json.as_bytes()).expect("an answer")
    }

    #[test]
    fn it_closes_for_a_train_on_its_way_and_no_other() {
        let objects = crossing("", "tertiary");
        assert_eq!(objects.crossings.len(), 1, "the two tracks are one crossing");
        let c = &objects.crossings[0];
        // a car so many metres east and north of the first track's crossing, going `heading`
        let car = |east: f64, north: f64, heading: f64| c.train_in([12.9 + east / (111_320.0 * 55.6f64.to_radians().cos()), 55.6 + north / 111_320.0], heading, 25.0);
        assert!(car(0.0, -400.0, 0.0).is_some_and(|d| (380.0..390.0).contains(&d)), "{:?}", car(0.0, -400.0, 0.0));
        assert!(car(5.0, 400.0, 180.0).is_some(), "down the other track");
        assert_eq!(car(0.0, -400.0, 180.0), None, "leaving");
        assert_eq!(car(0.0, -700.0, 0.0), None, "too far off");
        assert_eq!(car(90.0, -400.0, 0.0), None, "on a line beside it");
        assert_eq!(car(15.0, 5.0, 0.0), None, "passing beside it");
        assert!(car(0.0, 10.0, 0.0).is_some_and(|d| d <= 0.0), "its last car still on it");
        assert_eq!(car(0.0, 30.0, 0.0), None, "past");
        // round a bend of 800 m: 400 m back along it, the track turned by half a radian
        let (sin, cos) = 0.5f64.sin_cos();
        assert!(car(800.0 * (1.0 - cos), -800.0 * sin, -(0.5f64.to_degrees())).is_some(), "on the bend");
    }

    #[test]
    fn barriers_follow_the_tag_and_the_road() {
        let arms = |tags: &str, highway: &str| crossing(tags, highway).crossings.first().map(|c| c.posts.iter().map(|p| p.length_m).collect::<Vec<_>>());
        assert_eq!(arms("", "tertiary"), Some(vec![4.0, 4.0]));
        assert_eq!(arms("", "track"), None, "signs only");
        assert_eq!(arms(r#", "crossing:barrier": "no""#, "tertiary"), None);
        assert_eq!(arms(r#", "crossing:barrier": "double_half""#, "tertiary"), Some(vec![4.0; 4]));
        assert!(!crossing("", "track").struts.is_empty());
        // an arm comes down from upright to a metre over the road, in as many pieces
        let c = &crossing("", "tertiary").crossings[0];
        let top = |down: f64| {
            let mut s = Vec::new();
            c.struts(down, None, &mut s);
            (s.len(), s.iter().filter(|s| s.width_m == 0.14).map(|s| s.b[2]).fold(0.0, f32::max))
        };
        assert!(top(0.0).1 > 4.9 && (top(1.0).1 - 1.0).abs() < 1e-3 && top(0.0).0 == top(1.0).0, "{:?} {:?}", top(0.0), top(1.0));
    }
}
