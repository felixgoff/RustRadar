//! Jet bridges (passenger boarding bridges): mapped ones from their OpenStreetMap lines
//! (`aeroway=jet_bridge`, the end nearer a terminal the wall's, the other the cab's), else made
//! at each contact stand where no bridge is mapped near it.
//!
//! A mapped bridge drawn with bends (most are: a fixed link out of the building, a bend, then the
//! tunnel) has its rotunda at its last bend sharper than [`BEND_DEG`], the stretches before it its
//! fixed link on columns, and its tunnel straight from the rotunda to the line's end, the cab
//! facing along it; drawn straight, its rotunda [`ROTUNDA_OUT_M`] out from the wall.
//!
//! A made bridge (a stand whose stop point lies within [`CONTACT_M`] of a terminal, its nose
//! pointing at it, a gate within [`GATE_NEAR_M`] or the terminal within [`CLOSE_CONTACT_M`]):
//! - its cab stands at the aircraft's forward left door ([`DOOR_BACK_M`] behind the stop point,
//!   beside a narrow-body's fuselage, [`FUSELAGE_HALF_M`] off its centreline), facing it;
//! - its rotunda [`ROTUNDA_OUT_M`] out from the terminal's wall nearest the cab, on a fixed link;
//! - between them the tunnel, between [`LENGTH_M`] long (else none is made).
//!
//! Where bridges would cross or touch (a stand mapped for two aircraft sizes, each with its own
//! bridge), only one is made ([`APART_M`]).
//!
//! **Docked** ([`dock`]): a bridge whose cab can reach the forward left door of an aircraft parked
//! there turns about its rotunda and stretches or shortens its tunnel to it; one at rest that would
//! touch a parked aircraft is drawn in. [`Bridge::toward`] moves one a moment on.
//!
//! Every bridge: a fixed link from the wall, the rotunda on its column, the tunnel in three
//! telescoping sections each a little bigger than the last ([`STEP_M`]), sloping from the
//! terminal's floor ([`ROOT_Z_M`]) down to the door's sill ([`CAB_Z_M`]), the drive bogie under
//! its outer section, and the cab with its dark bellows facing the aircraft.

use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use super::mesh::Mesh;
use super::{BRIDGE, CONCRETE, DARK, Material, ModelVertex, STEEL, hash};
use crate::apron_lights::{Local, Ring, segment_distance, stand_of};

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

/// Bridges' paint (sRGB): mid greys to a silver (b9's review: paler ones glowed white under the
/// floodlights).
const TINTS: [[u8; 3]; 3] = [[160, 164, 168], [178, 180, 183], [146, 151, 156]];

/// A mapped bridge drawn with bends: its rotunda at the last bend sharper than this (degrees),
/// the stretches before it its fixed link, a straight telescoping tunnel from it to the cab at
/// least [`MIN_TUNNEL_M`] long.
pub const BEND_DEG: f64 = 30.0;
pub const MIN_TUNNEL_M: f64 = 6.0;
/// Two bridges whose tunnels (or a tunnel and another's fixed link) come nearer than this are one
/// too many (a stand mapped for two aircraft sizes, each with its bridge): the first kept (mapped
/// before made, then the shorter), metres.
pub const APART_M: f64 = 3.2;
/// A fixed link stands on a column this often, metres.
pub const LINK_COLUMN_M: f64 = 14.0;

/// How many bridges were mapped and made, and where they run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Made {
    pub mapped: usize,
    pub made: usize,
    /// Each stretch of every bridge (its fixed link's and its tunnel), local metres.
    pub paths: Vec<[DVec2; 2]>,
    /// The outline of each stretch (for its shadow), local metres.
    pub tunnels: Vec<Vec<DVec2>>,
    pub bridges: Vec<Bridge>,
}

/// A made bridge, to be moved: where its rotunda and its cab at rest are, its vertices in the
/// models' and its tunnel's outline among [`Made::tunnels`].
#[derive(Debug, Clone, PartialEq)]
pub struct Bridge {
    link: Vec<DVec2>,
    pub rest: Cab,
    seed: u64,
    pub vertices: std::ops::Range<usize>,
    pub tunnel: usize,
}

/// Where a bridge's cab is and the way it faces (local metres, a unit vector).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cab {
    pub at: DVec2,
    pub facing: DVec2,
}

/// An aircraft parked by the bridges, local metres: its nose, the way it points, how long it is
/// and half as wide as its fuselage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parked {
    pub id: u32,
    pub nose: DVec2,
    pub heading: DVec2,
    pub length_m: f64,
    pub half_m: f64,
}

/// A docked tunnel at least and at most this long; its cab at rest at most this far from the door.
const DOCKED_M: [f64; 2] = [7.0, 50.0];
const DOCK_REACH_M: f64 = 40.0;
/// How fast a cab moves (metres a second) and a bridge and its cab turn (radians a second).
const CAB_MS: f64 = 1.5;
const TURN: f64 = 0.12;

impl Parked {
    /// One centred at `centre`, pointing to `heading` (degrees).
    pub fn new(id: u32, centre: DVec2, heading: f64, length_m: f64, span_m: f64) -> Self {
        let heading = DVec2::from_angle((90.0 - heading).to_radians());
        // (fuselages: regional jets', single-aisles', twin-aisles')
        let half_m = if span_m > 43.0 { 3.0 } else if length_m > 32.0 { 2.0 } else { 1.5 };
        Parked { id, nose: centre + heading * (0.5 * length_m), heading, length_m, half_m }
    }

    /// The cab at its forward left door, its bellows on the fuselage.
    pub fn door(&self) -> Cab {
        let left = self.heading.perp();
        let back = if self.half_m > 2.5 { 7.0 } else { 5.0 };
        Cab { at: self.nose - self.heading * back + left * (self.half_m + 0.5 * CAB_M[0] + 0.6), facing: -left }
    }

    /// How far a tunnel comes from its middle line.
    fn from(&self, tunnel: [DVec2; 2]) -> f64 {
        segments_apart(tunnel, [self.nose, self.nose - self.heading * self.length_m])
    }
}

impl Bridge {
    pub fn rotunda(&self) -> DVec2 {
        self.link[self.link.len() - 1]
    }

    /// Whether its cab can stand at `door` of `p`.
    fn reaches(&self, p: &Parked, door: Cab) -> bool {
        let (r, way) = (self.rotunda(), door.at - self.rotunda());
        let rest = self.rest.at - r;
        (DOCKED_M[0]..=DOCKED_M[1]).contains(&way.length())
            && door.at.distance(self.rest.at) <= DOCK_REACH_M
            && way.angle_to(rest).abs() < 1.7
            && way.normalize().dot(door.facing) > -0.3
            && p.from([r, door.at]) > p.half_m + 0.5
    }

    /// `cab` moved toward `to` for `s` seconds: turned about the rotunda, stretched, the cab turned.
    pub fn toward(&self, cab: Cab, to: Cab, s: f64) -> Cab {
        let r = self.rotunda();
        let (a, b) = (cab.at - r, to.at - r);
        let turned = |from: DVec2, to: DVec2| {
            let t = from.angle_to(to);
            if t.abs() <= TURN * s { to.normalize_or_zero() } else { DVec2::from_angle(TURN * s * t.signum()).rotate(from.normalize_or_zero()) }
        };
        let way = b.length() - a.length();
        let out = if way.abs() <= CAB_MS * s { b.length() } else { a.length() + CAB_MS * s * way.signum() };
        let next = Cab { at: r + turned(a, b) * out, facing: turned(cab.facing, to.facing) };
        if next.at.distance(to.at) < 1e-3 && next.facing.distance(to.facing) < 1e-3 { to } else { next }
    }

    /// Its vertices with its cab at `cab`, as many as it was made with.
    pub fn mesh(&self, cab: Cab) -> Vec<ModelVertex> {
        let mut mesh = Mesh::default();
        bridge(&mut mesh, &self.link, cab.at, cab.facing, self.seed);
        mesh.vertices
    }

    /// Its tunnel's outline with its cab at `cab`.
    pub fn outline(&self, cab: Cab) -> Vec<DVec2> {
        outline(self.rotunda(), cab.at)
    }
}

/// The outline of a stretch from `a` to `b`.
fn outline(a: DVec2, b: DVec2) -> Vec<DVec2> {
    let side = (b - a).normalize_or_zero().perp() * (0.5 * TUNNEL_M[0] + 0.3);
    vec![a - side, b - side, b + side, a + side]
}

/// Where each bridge's cab belongs with `parked` there: at the door of the aircraft it serves (one
/// bridge each, the nearest that reaches it clear of the others), else at rest, drawn in from an
/// aircraft in its way. Beside it the aircraft served.
pub fn dock(bridges: &[Bridge], parked: &[Parked]) -> Vec<(Cab, Option<u32>)> {
    let mut out: Vec<(Cab, Option<u32>)> = bridges.iter().map(|b| (b.rest, None)).collect();
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (i, b) in bridges.iter().enumerate() {
        for (j, p) in parked.iter().enumerate() {
            let door = p.door();
            if b.reaches(p, door) {
                pairs.push((door.at.distance(b.rest.at), i, j));
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    for (_, i, j) in pairs {
        let p = &parked[j];
        let tunnel = [bridges[i].rotunda(), p.door().at];
        let clash = |(k, b): (usize, &Bridge)| k != i && out[k].1.is_some() && segments_apart(tunnel, [b.rotunda(), out[k].0.at]) < APART_M;
        if out[i].1.is_some() || out.iter().any(|o| o.1 == Some(p.id)) || bridges.iter().enumerate().any(clash) {
            continue;
        }
        out[i] = (p.door(), Some(p.id));
    }
    for i in 0..bridges.len() {
        let (b, r) = (&bridges[i], bridges[i].rotunda());
        if out[i].1.is_some() {
            continue;
        }
        let docked: Vec<[DVec2; 2]> = (0..bridges.len()).filter(|&k| out[k].1.is_some()).map(|k| [bridges[k].rotunda(), out[k].0.at]).collect();
        let free = |at: DVec2| parked.iter().all(|p| p.from([r, at]) > p.half_m + 0.5 * CAB_M[1] + 1.0) && docked.iter().all(|&t| segments_apart(t, [r, at]) >= APART_M);
        let way = b.rest.at - r;
        let mut shorter = (0..8).map(|k| r + way * (1.0 - 0.1 * f64::from(k))).filter(|at| at.distance(r) >= MIN_TUNNEL_M);
        if let Some(at) = shorter.clone().find(|&at| free(at)).or(shorter.next_back()) {
            out[i].0.at = at;
        }
    }
    out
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

/// How far apart two segments come (0 where they cross).
pub fn segments_apart([a, b]: [DVec2; 2], [c, d]: [DVec2; 2]) -> f64 {
    let side = |p: DVec2, q: DVec2, r: DVec2| (q - p).perp_dot(r - p);
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    if ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0)) && d1 != 0.0 && d2 != 0.0 && d3 != 0.0 && d4 != 0.0 {
        return 0.0;
    }
    segment_distance(a, c, d).min(segment_distance(b, c, d)).min(segment_distance(c, a, b)).min(segment_distance(d, a, b))
}

/// A bridge to be made: its fixed link from the wall to its rotunda (the link's last point), its
/// cab and the way the cab faces.
#[derive(Debug, Clone)]
struct Plan {
    link: Vec<DVec2>,
    cab: DVec2,
    facing: DVec2,
    seed: u64,
    mapped: bool,
}

impl Plan {
    fn rotunda(&self) -> DVec2 {
        self.link[self.link.len() - 1]
    }

    fn tunnel(&self) -> [DVec2; 2] {
        [self.rotunda(), self.cab]
    }

    fn links(&self) -> impl Iterator<Item = [DVec2; 2]> + '_ {
        self.link.windows(2).map(|w| [w[0], w[1]])
    }

    /// Whether it comes too near `other`: their tunnels, or its tunnel and the other's link.
    fn clashes(&self, other: &Plan) -> bool {
        let (a, b) = (self.tunnel(), other.tunnel());
        segments_apart(a, b) < APART_M || other.links().any(|l| segments_apart(a, l) < APART_M) || self.links().any(|l| segments_apart(b, l) < APART_M)
    }
}

/// A mapped bridge's plan from its line (local metres, from the end at the terminal).
fn mapped_plan(line: &[DVec2], terminals: &[Ring]) -> Plan {
    let n = line.len();
    let seed = ((line[0].x * 10.0).round() as i64 as u64) ^ ((line[0].y * 10.0).round() as i64 as u64).rotate_left(29);
    let wall = nearest_terminal(terminals, line[0]).filter(|t| t.2 <= 15.0).map_or(line[0], |t| t.1);
    let cab = line[n - 1];
    // the rotunda at the last sharp bend that leaves the tunnel long enough
    let bend = (1..n - 1).rev().find(|&i| {
        let (d0, d1) = ((line[i] - line[i - 1]).normalize_or_zero(), (line[i + 1] - line[i]).normalize_or_zero());
        d0.dot(d1) < BEND_DEG.to_radians().cos() && line[i].distance(cab) >= MIN_TUNNEL_M
    });
    let mut link = vec![wall];
    match bend {
        Some(r) => link.extend_from_slice(&line[..=r]),
        None => {
            // (no bend: the rotunda a little out from the wall along the line)
            let out = (line[0] - wall).length();
            let first = (line[1] - line[0]).normalize_or_zero();
            let rotunda = if out < 2.0 && line[0].distance(line[1]) > 2.0 * ROTUNDA_OUT_M { line[0] + first * (ROTUNDA_OUT_M - out).max(0.0) } else { line[0] };
            link.push(rotunda);
        }
    }
    link.dedup_by(|a, b| a.distance(*b) < 0.2);
    let facing = (cab - link[link.len() - 1]).normalize_or_zero();
    Plan { link, cab, facing, seed, mapped: true }
}

/// The bridges of `features` (mapped, else made at the contact stands), into `mesh`.
pub(crate) fn build(mesh: &mut Mesh, local: &Local, features: &[AirportFeature], terminals: &[Ring]) -> Made {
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
    let mut plans: Vec<Plan> = Vec::new();
    for line in &lines {
        let dist = |p: DVec2| nearest_terminal(terminals, p).map_or(f64::INFINITY, |t| t.2);
        let mut line = line.clone();
        if dist(line[line.len() - 1]) < dist(line[0]) {
            line.reverse();
        }
        plans.push(mapped_plan(&line, terminals));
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
        plans.push(Plan { link: vec![wall, rotunda], cab, facing: -left, seed, mapped: false });
        cabs.push(cab);
    }
    // one bridge where several would cross (the same in whatever order the bundle comes)
    let key = |p: &Plan| (!p.mapped, (p.rotunda().distance(p.cab) * 10.0).round() as i64, (p.cab.x * 10.0).round() as i64, (p.cab.y * 10.0).round() as i64);
    plans.sort_by_key(key);
    let mut kept: Vec<Plan> = Vec::new();
    for p in plans {
        if !kept.iter().any(|k| k.clashes(&p)) {
            kept.push(p);
        }
    }
    let mut made = Made::default();
    for p in &kept {
        let first = mesh.vertices.len();
        bridge(mesh, &p.link, p.cab, p.facing, p.seed);
        let vertices = first..mesh.vertices.len();
        if p.mapped {
            made.mapped += 1;
        } else {
            made.made += 1;
        }
        for [a, b] in p.links().chain(std::iter::once(p.tunnel())) {
            made.paths.push([a, b]);
            if a != b {
                made.tunnels.push(outline(a, b));
            }
        }
        // (a stub of a tunnel, its cab against its rotunda, stays as it is)
        if p.rotunda().distance(p.cab) >= MIN_TUNNEL_M {
            made.bridges.push(Bridge { link: p.link.clone(), rest: Cab { at: p.cab, facing: p.facing }, seed: p.seed, vertices, tunnel: made.tunnels.len() - 1 });
        }
    }
    made
}

/// One bridge: its fixed link along `link` from the wall (its first point) to its rotunda (its
/// last), on columns; its tunnel straight from the rotunda to its cab at `cab`, the cab facing
/// `facing` (east, north).
pub fn bridge(mesh: &mut Mesh, link: &[DVec2], cab_at: DVec2, facing: DVec2, seed: u64) {
    let tint = TINTS[(hash(seed, 31) * TINTS.len() as f64) as usize % TINTS.len()];
    let paint = Material::new(BRIDGE, (hash(seed, 32) * 255.0) as u8).tinted(tint);
    let dark = Material::new(DARK, 0);
    let steel = Material::new(STEEL, 0);
    let concrete = Material::new(CONCRETE, 0);
    let rotunda = link[link.len() - 1];
    let top = ROOT_Z_M + TUNNEL_M[1] + 0.5;
    // the fixed link, on a column at each bend and every so often
    let mut u = 0.0;
    for (k, w) in link.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let len = a.distance(b);
        if len <= 1.0 {
            continue;
        }
        mesh.tube(a.extend(ROOT_Z_M), b.extend(ROOT_Z_M), TUNNEL_M[0] + 0.3, TUNNEL_M[1] + 0.2, u, [false, false], paint);
        let columns = (len / LINK_COLUMN_M).floor() as usize;
        for c in 1..=columns {
            let t = c as f64 / (columns + 1) as f64;
            mesh.prism(a.lerp(b, t), 0.4, 0.32, 0.0, ROOT_Z_M, 6, false, [ROOT_Z_M, 0.0], concrete);
        }
        if k > 0 {
            mesh.prism(a, 0.45, 0.38, 0.0, ROOT_Z_M, 6, false, [ROOT_Z_M, 0.0], concrete);
        }
        u += len;
    }
    mesh.prism(rotunda, 0.55, 0.45, 0.0, ROOT_Z_M - 0.4, 8, false, [ROOT_Z_M, 0.0], concrete);
    mesh.prism(rotunda, ROTUNDA_R_M, ROTUNDA_R_M, ROOT_Z_M - 0.4, top, 10, true, [top - ROOT_Z_M + 0.4, 0.0], paint);
    // the tunnel: from the rotunda's edge to the cab's back, in three sections growing outwards
    let total = rotunda.distance(cab_at);
    if total <= ROTUNDA_R_M + 0.5 * CAB_M[0] {
        cab(mesh, cab_at, facing, paint, dark);
        return;
    }
    let along = (cab_at - rotunda) / total;
    let (start, end) = (ROTUNDA_R_M * 0.8, total - 0.3 * CAB_M[0]);
    let at = |s: f64| rotunda + along * s;
    let floor = |s: f64| ROOT_Z_M + (CAB_Z_M - ROOT_Z_M) * (s / total).clamp(0.0, 1.0);
    let sections = 3;
    let piece = (end - start) / sections as f64;
    for k in 0..sections {
        let (s0, s1) = (start + piece * k as f64 - if k > 0 { 0.6 } else { 0.0 }, start + piece * (k + 1) as f64);
        let grow = STEP_M * k as f64;
        mesh.tube(at(s0).extend(floor(s0) - 0.5 * grow), at(s1).extend(floor(s1) - 0.5 * grow), TUNNEL_M[0] + grow, TUNNEL_M[1] + grow, s0, [k == 0, true], paint);
    }
    // the drive bogie under the outer section
    let s = start + piece * 2.3;
    let p = at(s - 0.5);
    let side = along.perp();
    let z = floor(s) - STEP_M;
    let w = 0.5 * (TUNNEL_M[0] + 2.0 * STEP_M);
    for k in [-1.0, 1.0] {
        mesh.cuboid(p + side * (k * (w - 0.25)), along, [0.18, 0.18], 0.8, z, false, steel);
    }
    mesh.cuboid(p, along, [0.25, w], 0.6, 1.0, false, steel);
    mesh.cuboid(p, along, [0.6, w + 0.25], 0.0, 0.8, false, dark);
    cab(mesh, cab_at, facing, paint, dark);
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
