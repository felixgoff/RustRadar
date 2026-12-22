//! Jet bridges (passenger boarding bridges): mapped ones from their OpenStreetMap lines
//! (`aeroway=jet_bridge`, the end nearer a terminal the rotunda's, the other the cab's), else made
//! at each contact stand where no bridge is mapped near it.
//!
//! A made bridge (a stand whose stop point lies within [`CONTACT_M`] of a terminal, its nose
//! pointing at it, a gate within [`GATE_NEAR_M`] or the terminal within [`CLOSE_CONTACT_M`]):
//! - its cab stands at the aircraft's forward left door ([`DOOR_BACK_M`] behind the stop point,
//!   beside a narrow-body's fuselage, [`FUSELAGE_HALF_M`] off its centreline), facing it;
//! - its rotunda [`ROTUNDA_OUT_M`] out from the terminal's wall nearest the cab, on a fixed link;
//! - between them the tunnel, between [`LENGTH_M`] long (else none is made).
//!
//! Every bridge: a fixed link from the wall, the rotunda on its column, the tunnel in three
//! telescoping sections each a little bigger than the last ([`STEP_M`]), sloping from the
//! terminal's floor ([`ROOT_Z_M`]) down to the door's sill ([`CAB_Z_M`]), the drive bogie under
//! its outer section, and the cab with its dark bellows facing the aircraft.

use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use super::mesh::Mesh;
use super::{BRIDGE, CONCRETE, DARK, Material, STEEL, hash};
use crate::apron_lights::{Local, Ring, stand_of};

/// A stand is a contact stand where its stop point is within this far of a terminal...
pub const CONTACT_M: f64 = 60.0;
/// ...with a gate this near it, or the terminal this near.
pub const GATE_NEAR_M: f64 = 90.0;
pub const CLOSE_CONTACT_M: f64 = 35.0;
/// ...its nose towards the terminal (the cosine of the angle between them at least this)...
pub const FACING: f64 = 0.5;
/// ...and no mapped bridge this near its stop point.
pub const MAPPED_NEAR_M: f64 = 45.0;
/// Two made cabs at least this far apart (a stand mapped twice, its left and right variants).
pub const CAB_APART_M: f64 = 8.0;
/// The forward door this far behind the stop point, this far off the centreline.
pub const DOOR_BACK_M: f64 = 3.0;
pub const FUSELAGE_HALF_M: f64 = 2.0;
/// A made bridge's rotunda this far out from the wall; its tunnel at least and at most this long.
pub const ROTUNDA_OUT_M: f64 = 5.0;
pub const LENGTH_M: [f64; 2] = [4.0, 45.0];
/// The floor's height at the terminal and at the cab, metres.
pub const ROOT_Z_M: f64 = 4.6;
pub const CAB_Z_M: f64 = 3.4;
/// The tunnel's innermost section, wide and high; each further one bigger by this.
pub const TUNNEL_M: [f64; 2] = [2.4, 2.7];
pub const STEP_M: f64 = 0.16;
pub const ROTUNDA_R_M: f64 = 2.3;
/// The cab: deep, wide and high.
pub const CAB_M: [f64; 3] = [3.0, 3.6, 3.0];

/// Bridges' paint (sRGB): greys from a pale one to a silver.
const TINTS: [[u8; 3]; 3] = [[176, 180, 184], [196, 198, 200], [158, 163, 168]];

/// How many bridges were mapped and made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Made {
    pub mapped: usize,
    pub made: usize,
}

/// The nearest point to `q` on `ring`'s outline (its holes' too), and how far.
fn nearest_on(ring: &Ring, q: DVec2) -> (DVec2, f64) {
    let mut best = (q, f64::INFINITY);
    for (a, b) in ring.edges() {
        let ab = b - a;
        let t = if ab.length_squared() > 0.0 { ((q - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
        let p = a + ab * t;
        let d = p.distance(q);
        if d < best.1 {
            best = (p, d);
        }
    }
    best
}

/// The terminal nearest `q`, its nearest wall point and how far.
fn nearest_terminal(terminals: &[Ring], q: DVec2) -> Option<(usize, DVec2, f64)> {
    terminals.iter().enumerate().map(|(i, t)| (i, nearest_on(t, q))).map(|(i, (p, d))| (i, p, d)).min_by(|a, b| a.2.total_cmp(&b.2))
}

/// The bridges of `features` (mapped, else made at the contact stands), into `mesh`.
pub(crate) fn build(mesh: &mut Mesh, local: &Local, features: &[AirportFeature], terminals: &[Ring]) -> Made {
    let mut made = Made::default();
    let lines: Vec<Vec<DVec2>> = features
        .iter()
        .filter(|f| f.kind == Kind::JetBridge && !f.area && f.points.len() >= 2)
        .map(|f| {
            let mut pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
            pts.dedup_by(|a, b| a.distance(*b) < 0.2);
            pts
        })
        .filter(|p| p.len() >= 2)
        .collect();
    for line in &lines {
        let dist = |p: DVec2| nearest_terminal(terminals, p).map_or(f64::INFINITY, |t| t.2);
        let mut line = line.clone();
        if dist(line[line.len() - 1]) < dist(line[0]) {
            line.reverse();
        }
        let seed = ((line[0].x * 10.0).round() as i64 as u64) ^ ((line[0].y * 10.0).round() as i64 as u64).rotate_left(29);
        // (the cab faces on along its last stretch; the rotunda a little out from the wall)
        let n = line.len();
        let along = (line[n - 1] - line[n - 2]).normalize_or_zero();
        let first = (line[1] - line[0]).normalize_or_zero();
        let wall = nearest_terminal(terminals, line[0]).filter(|t| t.2 <= 15.0).map_or(line[0], |t| t.1);
        let out = (line[0] - wall).length();
        let mut path = line.clone();
        if out < 2.0 && line[0].distance(line[1]) > 2.0 * ROTUNDA_OUT_M {
            path[0] = line[0] + first * (ROTUNDA_OUT_M - out).max(0.0);
        }
        bridge(mesh, wall, &path, along, seed);
        made.mapped += 1;
    }
    // made at the contact stands
    let gates: Vec<DVec2> = features.iter().filter(|f| f.kind == Kind::Gate).filter_map(|f| f.points.first()).map(|&p| local.to(p)).collect();
    let buildings: Vec<DVec2> = features
        .iter()
        .filter(|f| matches!(f.kind, Kind::Terminal | Kind::Hangar | Kind::JetBridge | Kind::Gate))
        .flat_map(|f| f.points.iter().map(|&p| local.to(p)))
        .collect();
    let mapped: Vec<DVec2> = lines.iter().flatten().copied().collect();
    let mut cabs: Vec<DVec2> = Vec::new();
    for f in features.iter().filter(|f| f.kind == Kind::Stand) {
        let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
        let Some(stand) = stand_of(&pts, &buildings) else { continue };
        if stand.nose == DVec2::ZERO {
            continue;
        }
        let Some((t, wall, d)) = nearest_terminal(terminals, stand.stop) else { continue };
        if d > CONTACT_M || (wall - stand.stop).normalize_or_zero().dot(stand.nose) < FACING {
            continue;
        }
        if mapped.iter().any(|p| p.distance(stand.stop) <= MAPPED_NEAR_M) {
            continue;
        }
        if d > CLOSE_CONTACT_M && !gates.iter().any(|g| g.distance(stand.stop) <= GATE_NEAR_M) {
            continue;
        }
        let left = stand.nose.perp();
        let door = stand.stop - stand.nose * DOOR_BACK_M;
        let cab = door + left * (FUSELAGE_HALF_M + 0.5 * CAB_M[0]);
        if cabs.iter().any(|c| c.distance(cab) < CAB_APART_M) || terminals[t].contains(cab) {
            continue;
        }
        let (wall, _) = nearest_on(&terminals[t], cab);
        let out = (cab - wall).normalize_or_zero();
        let rotunda = wall + out * ROTUNDA_OUT_M;
        let len = rotunda.distance(cab);
        if !(LENGTH_M[0]..=LENGTH_M[1]).contains(&len) || out == DVec2::ZERO {
            continue;
        }
        let seed = ((stand.stop.x * 10.0).round() as i64 as u64) ^ ((stand.stop.y * 10.0).round() as i64 as u64).rotate_left(29);
        bridge(mesh, wall, &[rotunda, cab], -left, seed);
        cabs.push(cab);
        made.made += 1;
    }
    made
}

/// One bridge: from `wall` (where its fixed link leaves the terminal) to its rotunda at `path[0]`,
/// its tunnel along `path` to its cab at the last point, the cab facing `facing` (east, north).
pub fn bridge(mesh: &mut Mesh, wall: DVec2, path: &[DVec2], facing: DVec2, seed: u64) {
    let tint = TINTS[(hash(seed, 31) * TINTS.len() as f64) as usize % TINTS.len()];
    let paint = Material::new(BRIDGE, (hash(seed, 32) * 255.0) as u8).tinted(tint);
    let dark = Material::new(DARK, 0);
    let steel = Material::new(STEEL, 0);
    let rotunda = path[0];
    let top = ROOT_Z_M + TUNNEL_M[1] + 0.5;
    // the fixed link and the rotunda on its column
    if wall.distance(rotunda) > 1.0 {
        mesh.tube(wall.extend(ROOT_Z_M), rotunda.extend(ROOT_Z_M), TUNNEL_M[0] + 0.3, TUNNEL_M[1] + 0.2, 0.0, [false, false], paint);
    }
    mesh.prism(rotunda, 0.55, 0.45, 0.0, ROOT_Z_M - 0.4, 8, false, [ROOT_Z_M, 0.0], Material::new(CONCRETE, 0));
    mesh.prism(rotunda, ROTUNDA_R_M, ROTUNDA_R_M, ROOT_Z_M - 0.4, top, 10, true, [top - ROOT_Z_M + 0.4, 0.0], paint);
    // the tunnel: from the rotunda's edge to the cab's back, in three sections growing outwards
    let total: f64 = path.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total <= ROTUNDA_R_M + 0.5 * CAB_M[0] {
        cab(mesh, path[path.len() - 1], facing, paint, dark);
        return;
    }
    let (start, end) = (ROTUNDA_R_M * 0.8, total - 0.3 * CAB_M[0]);
    let at = |s: f64| {
        let mut left = s;
        let n = path.len();
        for i in 0..n - 1 {
            let len = path[i].distance(path[i + 1]);
            if left <= len || i == n - 2 {
                return path[i] + (path[i + 1] - path[i]) * (left / len.max(1e-9)).clamp(0.0, 1.0);
            }
            left -= len;
        }
        path[n - 1]
    };
    let floor = |s: f64| ROOT_Z_M + (CAB_Z_M - ROOT_Z_M) * (s / total).clamp(0.0, 1.0);
    let sections = 3;
    let piece = (end - start) / sections as f64;
    for k in 0..sections {
        let (s0, s1) = (start + piece * k as f64 - if k > 0 { 0.6 } else { 0.0 }, start + piece * (k + 1) as f64);
        let grow = STEP_M * k as f64;
        // (each stretch of a mapped bend its own straight piece)
        let mut cuts = vec![s0];
        let mut walked = 0.0;
        for w in path.windows(2) {
            walked += w[0].distance(w[1]);
            if walked > s0 && walked < s1 {
                cuts.push(walked);
            }
        }
        cuts.push(s1);
        for c in cuts.windows(2) {
            let (a, b) = (at(c[0]), at(c[1]));
            mesh.tube(a.extend(floor(c[0]) - 0.5 * grow), b.extend(floor(c[1]) - 0.5 * grow), TUNNEL_M[0] + grow, TUNNEL_M[1] + grow, c[0], [k == 0, true], paint);
        }
    }
    // the drive bogie under the outer section
    let s = start + piece * 2.3;
    let (p, q) = (at(s - 0.5), at(s + 0.5));
    let along = (q - p).normalize_or_zero();
    let side = along.perp();
    let z = floor(s) - STEP_M;
    let w = 0.5 * (TUNNEL_M[0] + 2.0 * STEP_M);
    for k in [-1.0, 1.0] {
        mesh.cuboid(p + side * (k * (w - 0.25)), along, [0.18, 0.18], 0.8, z, false, steel);
    }
    mesh.cuboid(p, along, [0.25, w], 0.6, 1.0, false, steel);
    mesh.cuboid(p, along, [0.6, w + 0.25], 0.0, 0.8, false, dark);
    cab(mesh, path[path.len() - 1], facing, paint, dark);
}

/// A bridge's cab at `c`, facing `facing`, and its bellows.
fn cab(mesh: &mut Mesh, c: DVec2, facing: DVec2, paint: Material, dark: Material) {
    let f = facing.normalize_or_zero();
    let f = if f == DVec2::ZERO { DVec2::X } else { f };
    let [deep, wide, high] = CAB_M;
    mesh.cuboid(c, f, [0.5 * deep, 0.5 * wide], CAB_Z_M - 0.25, CAB_Z_M + high, true, paint);
    let bellows = c + f * (0.5 * deep + 0.3);
    // (closed boxes: their undersides show at a low pitch)
    mesh.cuboid(bellows, f, [0.3, 0.5 * wide + 0.15], CAB_Z_M - 0.35, CAB_Z_M + high + 0.15, true, dark);
}
