//! The realistic map's apron floodlights at night: where each floodlight mast stands round an
//! airport's aprons and stands, which way its lamps face, and the light they throw on the apron,
//! made from the airport's OpenStreetMap bundle (`rustradar_core::airport_osm`). The map's
//! `apron_lights` layer draws the lamp heads as glows and the light maps as light on the ground.
//!
//! **Masts**:
//! - **Mapped** (`man_made=mast` with `tower:type=lighting`): kept where they light an apron or a
//!   stand (within [`MAPPED_REACH_M`] of one); sports grounds' and car parks' masts round the
//!   airport are left out. A mapped mast's height is its `height`, else [`MAST_HEIGHT_M`].
//! - **Generated** where none is mapped, as airports light their aprons (high masts at the stand
//!   heads, about one for two stands, and along the apron's edge):
//!   1. a stand whose stop point no mast is within [`COVER_M`] of gets one [`STAND_SETBACK_M`]
//!      behind where the nose stops (between the aircraft and the building, nearer where the
//!      building is nearer), at the head between it and the next stand on its right
//!      ([`STAND_SIDE_M`]: clear of the nose and of the jet bridge at the forward left door),
//!      facing out over the stand;
//!   2. along an apron's edge every [`EDGE_SPACING_M`], [`EDGE_INSET_M`] inside it, where no mast
//!      is within [`COVER_M`], facing in; then over the inside of a deep apron on a grid of
//!      [`INSIDE_SPACING_M`], facing all round.
//!
//!   Aprons smaller than [`MIN_APRON_M2`] with no stand (a small field's tie-down area) stay dark.
//!   A stand's stop point is its line's end nearer a terminal, jet bridge, gate or hangar (OSM
//!   draws stands either way), else its last point; a stand mapped as a point is its own, one
//!   mapped as an area its middle.
//!
//! **Light**: an LED floodlight's warm white, an older sodium mast's orange on
//! [`SODIUM_SHARE`] of them (by the mast's place on the Earth, so the same mast every time,
//! whatever else the bundle holds). A mast's pool lies [`POOL_AHEAD`] of its height ahead of it
//! along its lamps' facing, [`POOL_PER_HEIGHT`] of its height round, and each stand has a smaller
//! one of its own over the aircraft ([`STAND_POOL_M`]); the terminals' fronts and the jet bridges
//! over a lit apron have a row of small ones ([`FRONT_SPACING_M`]: the lamps under the eaves and
//! the bridges' own), so the light is brightest along the gate line and falls off across the
//! apron, as at a real pier (ICAO's stands want about 20 lux, even to 4:1).
//!
//! **Light maps** ([`LightMap`]): the pools are added up on the CPU into textures over each group
//! of masts ([`bake`]: [`TEXEL_M`] a texel, a big airport's group cut into maps of at most
//! [`MAX_TEXELS`] a side), on the pavement: the lit aprons (less their mapped holes: grass
//! islands) and the stands, the gaps between them narrower than [`PAVEMENT_GAP_M`] filled, light
//! fully, with a soft edge ([`MASK_SOFT_M`]); the light spills off
//! them only over [`SPILL_M`] by its distance from their edge, not round each pool; and a lit
//! apron has some light all over it ([`APRON_BASE`]), so at night the aprons read as floodlit
//! islands of their own shape, not as round blots. A pool's light falls off as `(1 − c)² · e^(−c)`
//! over `c`, its squared distance from the middle against its radius's; the sum is kept as
//! `1 − e^(−x)` so where many overlap it saturates softly, not to a flat white (on the amount of
//! light, its colour the pools' mean: warm however many overlap). The map lights the ground's own
//! colour (the map layer multiplies the ground by it), so the concrete's slabs, stains and
//! markings show through it and grass stays darker than concrete under the same light.

use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

/// A mast's lamp heads stand this high when its height is not mapped, metres.
pub const MAST_HEIGHT_M: f64 = 25.0;
/// A mapped height is taken within this (a tag of 3 m or 200 m is not a floodlight mast's).
pub const MAST_HEIGHT_RANGE_M: [f64; 2] = [12.0, 45.0];
/// A mapped mast this close to an apron or a stand's stop point lights it, metres.
pub const MAPPED_REACH_M: f64 = 90.0;
/// A stand or a place on an apron edge this close to a mast is lit by it, metres.
pub const COVER_M: f64 = 70.0;
/// A generated mast stands this far behind a stand's stop point, metres...
pub const STAND_SETBACK_M: f64 = 12.0;
/// ...to its right, half way to the next stand on that side (within this, metres), else this far:
/// at the head between two stands, clear of the aircraft's nose and its jet bridge.
pub const STAND_SIDE_M: [f64; 2] = [10.0, 30.0];
pub const STAND_SIDE_LONE_M: f64 = 20.0;
/// Along an apron's edge a mast at most this often, metres...
pub const EDGE_SPACING_M: f64 = 110.0;
/// ...this far inside it.
pub const EDGE_INSET_M: f64 = 8.0;
/// Inside a deep apron, places this far apart are looked at for a mast (one more where none is
/// within [`INSIDE_COVER`] of [`COVER_M`]).
pub const INSIDE_SPACING_M: f64 = 150.0;
pub const INSIDE_COVER: f64 = 1.6;
/// An apron smaller than this with no stand on it gets no mast, square metres.
pub const MIN_APRON_M2: f64 = 5000.0;
/// A stand's stop point is its end within this of a building, metres.
pub const STOP_NEAR_M: f64 = 250.0;
/// At most this many masts an airport (a bound on what is drawn).
pub const MAX_MASTS: usize = 3000;
/// A mast's pool of light: its middle this share of the mast's height ahead along its facing, its
/// radius this share of its height.
pub const POOL_AHEAD: f64 = 0.9;
pub const POOL_PER_HEIGHT: f64 = 4.0;
/// Each stand's own pool: its radius, metres, how bright against a mast's, and how far out from
/// the stop point (over the aircraft), metres.
pub const STAND_POOL_M: f64 = 45.0;
pub const STAND_POOL_STRENGTH: f64 = 0.45;
pub const STAND_POOL_OUT_M: f64 = 22.0;
/// The gate line's light: a small pool this often along a terminal's front over a lit apron
/// (and along a jet bridge), metres, this far out from the wall, this big round, this bright
/// against a mast's.
pub const FRONT_SPACING_M: f64 = 20.0;
pub const FRONT_OUT_M: f64 = 10.0;
pub const FRONT_POOL_M: f64 = 42.0;
pub const FRONT_STRENGTH: f64 = 0.35;
/// The light maps: metres a texel, texels a side at most (a bigger group is cut into several
/// maps), masts this far apart in one group at most, metres.
pub const TEXEL_M: f64 = 3.5;
pub const MAX_TEXELS: u32 = 1024;
pub const GROUP_GAP_M: f64 = 1500.0;
/// Off the pavement the light falls off over this many metres from its edge...
pub const SPILL_M: f64 = 20.0;
/// ...from this share of what it is on it.
pub const SPILL: f64 = 0.5;
/// The pavement's edge is this soft, metres.
pub const MASK_SOFT_M: f64 = 5.0;
/// A stand off any mapped apron: its pavement taken as this far round the aircraft, metres.
pub const STAND_PAVEMENT_M: f64 = 40.0;
/// The gaps in the lit pavement narrower than this are filled, metres: the lanes between piers'
/// stands and the aprons' unmapped parts between them (OSM often maps an airport's aprons in
/// pieces, its stands off them); the ground's own colour shows what is grass there.
pub const PAVEMENT_GAP_M: f64 = 250.0;
/// How strongly the sum of the pools is kept (`1 − e^(−k·x)`).
pub const MAP_EXPOSURE: f64 = 1.1;
/// A lit apron's light everywhere on it besides its masts' pools (the many lamps' light from
/// afar), in a pool's middle's units.
pub const APRON_BASE: f64 = 0.4;
/// The lamps' colours (as the screen shows them): an LED floodlight's warm white, a sodium lamp's.
pub const LED: [u8; 3] = [255, 236, 212];
pub const SODIUM: [u8; 3] = [255, 176, 100];
/// The share of masts with sodium lamps.
pub const SODIUM_SHARE: f64 = 0.12;

/// A floodlight mast.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mast {
    /// `[lon, lat]`.
    pub at: [f64; 2],
    /// Its lamp heads' height over the ground, metres.
    pub height_m: f64,
    /// Which way its lamps face along the ground (east, north: a unit vector), `[0, 0]` all round.
    pub aim: [f64; 2],
    pub colour: [u8; 3],
    /// Whether OpenStreetMap maps it (else it was generated).
    pub mapped: bool,
}

/// A mast's (or a stand's, or the gate line's) light on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pool {
    /// Its middle, `[lon, lat]`.
    pub at: [f64; 2],
    /// Its radius, metres.
    pub radius_m: f64,
    pub colour: [u8; 3],
    /// How bright against a mast's.
    pub strength: f64,
}

/// The floodlights' light on the ground over (part of) a group of masts, a texture: each texel
/// the light on the ground under it (the screen's RGB, `1 − e^(−x)` of the pools' sum), rows from
/// the north, texels from the west.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightMap {
    /// `[lon, lat]` of its north-west corner, and of its south-east one.
    pub north_west: [f64; 2],
    pub south_east: [f64; 2],
    /// Texels across (east), down (south).
    pub size: [u32; 2],
    /// RGBA8, the alpha unused (255).
    pub rgba: Vec<u8>,
}

impl LightMap {
    /// The texel's light at `[lon, lat]` (0 to 1 each), black outside the map.
    pub fn at(&self, [lon, lat]: [f64; 2]) -> [f64; 3] {
        let [w, n] = self.north_west;
        let [e, s] = self.south_east;
        let (u, v) = ((lon - w) / (e - w), (n - lat) / (n - s));
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return [0.0; 3];
        }
        let i = ((u * f64::from(self.size[0])) as usize + (v * f64::from(self.size[1])) as usize * self.size[0] as usize) * 4;
        [0, 1, 2].map(|k| f64::from(self.rgba[i + k]) / 255.0)
    }
}

/// An airport's floodlights.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApronLights {
    pub masts: Vec<Mast>,
    /// The masts' pools, the stands', then the gate line's.
    pub pools: Vec<Pool>,
    /// Their light on the ground: maps side by side over each group of masts.
    pub maps: Vec<LightMap>,
}

impl ApronLights {
    /// The light on the ground at `[lon, lat]` (0 to 1 each): its map's, black off every map.
    pub fn light_at(&self, at: [f64; 2]) -> [f64; 3] {
        self.maps.iter().map(|m| m.at(at)).find(|l| l.iter().any(|&c| c > 0.0)).unwrap_or([0.0; 3])
    }
}

/// Metres east and north of a reference point, and back (equirectangular: an airport's few
/// kilometres).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Local {
    origin: [f64; 2],
    /// Metres a degree east, north.
    k: [f64; 2],
}

impl Local {
    pub(crate) fn new(origin: [f64; 2]) -> Self {
        let m = 111_320.0;
        Local { origin, k: [m * origin[1].to_radians().cos().max(0.01), m] }
    }

    pub(crate) fn to(&self, [lon, lat]: [f64; 2]) -> DVec2 {
        let mut dlon = lon - self.origin[0];
        dlon = (dlon + 180.0).rem_euclid(360.0) - 180.0;
        DVec2::new(dlon * self.k[0], (lat - self.origin[1]) * self.k[1])
    }

    pub(crate) fn from(&self, p: DVec2) -> [f64; 2] {
        let lon = self.origin[0] + p.x / self.k[0];
        [(lon + 180.0).rem_euclid(360.0) - 180.0, self.origin[1] + p.y / self.k[1]]
    }
}

/// An area in local metres: its outer ring, its holes, its box.
#[derive(Debug, Clone)]
pub(crate) struct Ring {
    pub(crate) points: Vec<DVec2>,
    pub(crate) holes: Vec<Vec<DVec2>>,
    pub(crate) min: DVec2,
    pub(crate) max: DVec2,
}

impl Ring {
    pub(crate) fn new(points: Vec<DVec2>, holes: Vec<Vec<DVec2>>) -> Self {
        let min = points.iter().copied().reduce(DVec2::min).unwrap_or_default();
        let max = points.iter().copied().reduce(DVec2::max).unwrap_or_default();
        Ring { points, holes, min, max }
    }

    /// Every ring's edges: the outer one's, then the holes'.
    pub(crate) fn edges(&self) -> impl Iterator<Item = (DVec2, DVec2)> + '_ {
        std::iter::once(&self.points).chain(&self.holes).flat_map(|p| (0..p.len()).map(move |i| (p[i], p[(i + 1) % p.len()])))
    }

    /// Twice-signed area of the outer ring: positive counter-clockwise (east, north).
    pub(crate) fn signed_area(&self) -> f64 {
        let p = &self.points;
        (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f64>() * 0.5
    }

    /// Whether `q` is inside it (even-odd: not in a hole).
    pub(crate) fn contains(&self, q: DVec2) -> bool {
        if q.x < self.min.x || q.y < self.min.y || q.x > self.max.x || q.y > self.max.y {
            return false;
        }
        let mut inside = false;
        for (a, b) in self.edges() {
            if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
        }
        inside
    }

    /// Metres from `q` to the area (0 inside it).
    pub(crate) fn distance(&self, q: DVec2) -> f64 {
        if self.contains(q) {
            return 0.0;
        }
        self.edges().map(|(a, b)| segment_distance(q, a, b)).fold(f64::INFINITY, f64::min)
    }

    pub(crate) fn near(&self, q: DVec2, d: f64) -> bool {
        q.x >= self.min.x - d && q.y >= self.min.y - d && q.x <= self.max.x + d && q.y <= self.max.y + d && self.distance(q) <= d
    }
}

pub(crate) fn segment_distance(q: DVec2, a: DVec2, b: DVec2) -> f64 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 { ((q - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    q.distance(a + ab * t)
}

/// A ring's points without the closing repeat, at least three.
pub(crate) fn open(local: &Local, points: &[[f64; 2]]) -> Option<Vec<DVec2>> {
    let mut pts: Vec<DVec2> = points.iter().map(|&p| local.to(p)).collect();
    if pts.len() >= 2 && pts.first() == pts.last() {
        pts.pop();
    }
    (pts.len() >= 3).then_some(pts)
}

/// An area feature's rings in local metres.
pub(crate) fn area_of(local: &Local, f: &AirportFeature) -> Option<Ring> {
    Some(Ring::new(open(local, &f.points)?, f.holes.iter().filter_map(|h| open(local, h)).collect()))
}

/// A stand: where the nose stops and the way it points (east, north; zero for a point stand with
/// no building near).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stand {
    pub stop: DVec2,
    pub nose: DVec2,
}

/// The nearest of `points` to `q` and how far, if any is within `reach`.
pub(crate) fn nearest(points: &[DVec2], q: DVec2, reach: f64) -> Option<(DVec2, f64)> {
    points.iter().map(|&p| (p, p.distance(q))).filter(|&(_, d)| d <= reach).min_by(|a, b| a.1.total_cmp(&b.1))
}

/// A stand from its feature (local metres), its stop point the end nearer `buildings`' points; a
/// stand mapped as a point stops there, one mapped as an area (a closed way) at its middle, its
/// nose towards the nearest building.
pub(crate) fn stand_of(points: &[DVec2], buildings: &[DVec2]) -> Option<Stand> {
    let (&first, &last) = (points.first()?, points.last()?);
    if points.len() == 1 || first.distance(last) < 1.0 {
        let ring = &points[..points.len() - usize::from(points.len() > 1)];
        let stop = ring.iter().copied().sum::<DVec2>() / ring.len() as f64;
        let nose = nearest(buildings, stop, STOP_NEAR_M).map_or(DVec2::ZERO, |(b, _)| (b - stop).normalize_or_zero());
        return Some(Stand { stop, nose });
    }
    let d = |p: DVec2| nearest(buildings, p, STOP_NEAR_M).map_or(f64::INFINITY, |(_, d)| d);
    let reversed = d(first) < d(last);
    let (stop, before) = if reversed { (first, points[1]) } else { (last, points[points.len() - 2]) };
    Some(Stand { stop, nose: (stop - before).normalize_or_zero() })
}

/// Hashes two whole numbers to 0..1.
pub(crate) fn hash01(x: i64, y: i64) -> f64 {
    let x = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    let x = (x ^ (x >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((x ^ (x >> 29)) >> 11) as f64 / (1u64 << 53) as f64
}

/// The lamps' colour of a mast at `[lon, lat]`: by its place on the Earth (to about a metre), so
/// the same mast is the same colour whatever bundles it was made with.
pub fn colour_at([lon, lat]: [f64; 2]) -> [u8; 3] {
    if hash01((lon * 1e5).round() as i64, (lat * 1e5).round() as i64) < SODIUM_SHARE { SODIUM } else { LED }
}

/// Masts by place, for "is one within so far".
struct Placed {
    masts: Vec<(DVec2, f64, DVec2, bool)>,
}

impl Placed {
    fn within(&self, q: DVec2, d: f64) -> bool {
        self.masts.iter().any(|(p, ..)| p.distance_squared(q) <= d * d)
    }

    fn add(&mut self, at: DVec2, height: f64, aim: DVec2, mapped: bool) {
        if self.masts.len() < MAX_MASTS {
            self.masts.push((at, height, aim, mapped));
        }
    }
}

/// The reference point of `features`' local metres: the south-west corner of their box (the same
/// whatever order they come in).
pub(crate) fn origin(features: &[AirportFeature]) -> Option<[f64; 2]> {
    let first = features.iter().find_map(|f| f.points.first().copied())?;
    let local = Local::new(first);
    let min = features.iter().flat_map(|f| f.points.iter()).map(|&p| local.to(p)).reduce(DVec2::min)?;
    Some(local.from(min))
}

/// Where an airport's floodlight masts stand, from its OSM `features`: the mapped ones that light an
/// apron or a stand, then those generated (the module's header), and what they were placed by.
struct Placing {
    local: Local,
    aprons: Vec<Ring>,
    stands: Vec<Stand>,
    placed: Placed,
}

fn place(features: &[AirportFeature]) -> Option<Placing> {
    let local = Local::new(origin(features)?);
    let of = |k: Kind| features.iter().filter(move |f| f.kind == k);
    let aprons: Vec<Ring> = of(Kind::Apron).filter(|f| f.area).filter_map(|f| area_of(&local, f)).collect();
    let terminals: Vec<Ring> = of(Kind::Terminal).chain(of(Kind::Hangar)).filter(|f| f.area).filter_map(|f| area_of(&local, f)).collect();
    // the points a stand's nose stops towards
    let buildings: Vec<DVec2> = features
        .iter()
        .filter(|f| matches!(f.kind, Kind::Terminal | Kind::Hangar | Kind::JetBridge | Kind::Gate))
        .flat_map(|f| f.points.iter().map(|&p| local.to(p)))
        .collect();
    let stands: Vec<Stand> = of(Kind::Stand)
        .filter_map(|f| {
            let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
            stand_of(&pts, &buildings)
        })
        .collect();
    let mut placed = Placed { masts: Vec::new() };

    // mapped masts that light an apron or a stand
    for f in of(Kind::LightMast) {
        let Some(&p) = f.points.first() else { continue };
        let at = local.to(p);
        let lights = aprons.iter().any(|a| a.near(at, MAPPED_REACH_M)) || stands.iter().any(|s| s.stop.distance(at) <= MAPPED_REACH_M);
        if !lights {
            continue;
        }
        let height = f.height_m.filter(|h| (MAST_HEIGHT_RANGE_M[0]..=MAST_HEIGHT_RANGE_M[1]).contains(h)).unwrap_or(MAST_HEIGHT_M);
        // facing the stands near it, else into its apron
        let near: Vec<DVec2> = stands.iter().map(|s| s.stop - s.nose * 15.0).filter(|q| q.distance(at) <= MAPPED_REACH_M * 1.5).collect();
        let aim = if near.is_empty() {
            aprons.iter().find(|a| a.contains(at) || a.near(at, MAPPED_REACH_M)).map_or(DVec2::ZERO, |a| {
                let middle = a.points.iter().copied().sum::<DVec2>() / a.points.len() as f64;
                (middle - at).normalize_or_zero()
            })
        } else {
            (near.iter().copied().sum::<DVec2>() / near.len() as f64 - at).normalize_or_zero()
        };
        placed.add(at, height, aim, true);
    }

    // a mast behind the stop point of each stand not yet lit, between it and its neighbour on its
    // right (its jet bridge is at the forward left door); the stands taken west to east, south to
    // north (the same masts whatever order the bundle comes in)
    let mut by_place: Vec<&Stand> = stands.iter().collect();
    by_place.sort_by(|a, b| a.stop.x.total_cmp(&b.stop.x).then(a.stop.y.total_cmp(&b.stop.y)));
    for s in by_place {
        if placed.within(s.stop, COVER_M) {
            continue;
        }
        let right = -s.nose.perp();
        let next = stands
            .iter()
            .map(|o| o.stop - s.stop)
            .filter(|d| d.dot(right) > 5.0 && d.dot(s.nose).abs() < STAND_SIDE_M[1] && d.length() < 3.0 * STAND_SIDE_M[1])
            .map(|d| 0.5 * d.dot(right))
            .fold(f64::INFINITY, f64::min);
        let side = if next.is_finite() { next.clamp(STAND_SIDE_M[0], STAND_SIDE_M[1]) } else { STAND_SIDE_LONE_M };
        let head = s.stop + right * side;
        // (closer to the stop where the building comes nearer: never in it)
        let at = [1.0, 0.66, 0.33, 0.0].into_iter().map(|k| head + s.nose * (k * STAND_SETBACK_M)).find(|&at| !terminals.iter().any(|t| t.contains(at))).unwrap_or(head);
        placed.add(at, MAST_HEIGHT_M, -s.nose, false);
    }

    // along the edges of aprons not yet lit, then inside deep ones
    for a in &aprons {
        let area = a.signed_area();
        let has_stand = stands.iter().any(|s| a.contains(s.stop));
        if area.abs() < MIN_APRON_M2 && !has_stand {
            continue;
        }
        let ccw = area > 0.0;
        let n = a.points.len();
        let mut walked = 0.0;
        let mut next = 0.5 * EDGE_SPACING_M;
        for i in 0..n {
            let (p, q) = (a.points[i], a.points[(i + 1) % n]);
            let len = p.distance(q);
            if len <= 1e-6 {
                continue;
            }
            let d = (q - p) / len;
            let inward = if ccw { d.perp() } else { -d.perp() };
            while next <= walked + len {
                let at = p + d * (next - walked) + inward * EDGE_INSET_M;
                next += EDGE_SPACING_M;
                if a.contains(at) && !placed.within(at, COVER_M) && !terminals.iter().any(|t| t.contains(at)) {
                    placed.add(at, MAST_HEIGHT_M, inward, false);
                }
            }
            walked += len;
        }
        let (min, max) = (a.min, a.max);
        let mut y = min.y + 0.5 * INSIDE_SPACING_M;
        while y < max.y {
            let mut x = min.x + 0.5 * INSIDE_SPACING_M;
            while x < max.x {
                let at = DVec2::new(x, y);
                if a.contains(at) && !placed.within(at, INSIDE_COVER * COVER_M) && !terminals.iter().any(|t| t.contains(at)) {
                    placed.add(at, MAST_HEIGHT_M, DVec2::ZERO, false);
                }
                x += INSIDE_SPACING_M;
            }
            y += INSIDE_SPACING_M;
        }
    }

    Some(Placing { local, aprons, stands, placed })
}

/// The floodlight masts of an airport from its OSM `features` (as [`build`] places them), without
/// their light: the map's airport models stand a pole under each, by day too.
pub fn masts(features: &[AirportFeature]) -> Vec<Mast> {
    let Some(Placing { local, placed, .. }) = place(features) else { return Vec::new() };
    placed.masts.iter().map(|&(at, height_m, aim, mapped)| Mast { at: local.from(at), height_m, aim: aim.to_array(), colour: colour_at(local.from(at)), mapped }).collect()
}

/// An airport's floodlights from its OSM `features`.
pub fn build(features: &[AirportFeature]) -> ApronLights {
    let Some(Placing { local, aprons, stands, placed }) = place(features) else { return ApronLights::default() };
    let of = |k: Kind| features.iter().filter(move |f| f.kind == k);
    // the pools: each mast's, and each lit stand's over its aircraft
    let colours: Vec<[u8; 3]> = placed.masts.iter().map(|m| colour_at(local.from(m.0))).collect();
    let mut pools: Vec<(DVec2, f64, [u8; 3], f64)> = Vec::with_capacity(placed.masts.len() + stands.len());
    for (&(at, height, aim, _), &colour) in placed.masts.iter().zip(&colours) {
        pools.push((at + aim * POOL_AHEAD * height, POOL_PER_HEIGHT * height, colour, 1.0));
    }
    let aircraft: Vec<DVec2> = stands.iter().map(|s| s.stop - s.nose * STAND_POOL_OUT_M).collect();
    for &a in &aircraft {
        if let Some(k) = (0..placed.masts.len()).min_by(|&x, &y| placed.masts[x].0.distance_squared(a).total_cmp(&placed.masts[y].0.distance_squared(a))) {
            pools.push((a, STAND_POOL_M, colours[k], STAND_POOL_STRENGTH));
        }
    }
    // (the aprons a mast lights: the others stay dark but for the light spilling onto them)
    let lit: Vec<Ring> = aprons.iter().filter(|a| placed.masts.iter().any(|m| a.near(m.0, MAPPED_REACH_M))).cloned().collect();
    // the gate line: along the terminals' fronts and the jet bridges over a lit apron
    let on_lit = |q: DVec2| lit.iter().any(|a| a.contains(q)) || aircraft.iter().any(|s| s.distance(q) <= STAND_PAVEMENT_M);
    if !placed.masts.is_empty() {
        for t in of(Kind::Terminal).filter(|f| f.area).filter_map(|f| area_of(&local, f)) {
            let ccw = t.signed_area() > 0.0;
            walk(&t.points, true, |p, d| {
                let out = if ccw { -d.perp() } else { d.perp() };
                let q = p + out * FRONT_OUT_M;
                if on_lit(q) {
                    pools.push((q, FRONT_POOL_M, LED, FRONT_STRENGTH));
                }
            });
        }
        for f in of(Kind::JetBridge).filter(|f| !f.area) {
            let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
            walk(&pts, false, |p, _| {
                if on_lit(p) {
                    pools.push((p, FRONT_POOL_M, LED, FRONT_STRENGTH));
                }
            });
        }
    }
    // (a stand off every mapped apron is its own pavement)
    let loose: Vec<DVec2> = aircraft.iter().copied().filter(|&s| !aprons.iter().any(|a| a.contains(s))).collect();
    let pavement = Pavement { aprons: &lit, stands: &loose };
    let reach = pools.iter().map(|p| p.1).fold(0.0, f64::max) + POOL_AHEAD * MAST_HEIGHT_RANGE_M[1] + SPILL_M;
    let maps = groups(&placed.masts.iter().map(|m| m.0).collect::<Vec<_>>())
        .into_iter()
        .flat_map(|[min, max]| tiles(min - DVec2::splat(reach), max + DVec2::splat(reach)))
        .map(|tile| bake(&local, &pools, tile, &pavement))
        .collect();
    ApronLights {
        masts: placed.masts.iter().zip(&colours).map(|(&(at, height_m, aim, mapped), &colour)| Mast { at: local.from(at), height_m, aim: aim.to_array(), colour, mapped }).collect(),
        pools: pools.iter().map(|&(at, radius_m, colour, strength)| Pool { at: local.from(at), radius_m, colour, strength }).collect(),
        maps,
    }
}

/// Calls `each(place, direction)` every [`FRONT_SPACING_M`] along `points` (round the ring when
/// `closed`), half a spacing in.
fn walk(points: &[DVec2], closed: bool, mut each: impl FnMut(DVec2, DVec2)) {
    let n = points.len();
    let segments = if closed { n } else { n.saturating_sub(1) };
    let (mut walked, mut next) = (0.0, 0.5 * FRONT_SPACING_M);
    for i in 0..segments {
        let (p, q) = (points[i], points[(i + 1) % n]);
        let len = p.distance(q);
        if len <= 1e-6 {
            continue;
        }
        let d = (q - p) / len;
        while next <= walked + len {
            each(p + d * (next - walked), d);
            next += FRONT_SPACING_M;
        }
        walked += len;
    }
}

/// The masts' groups for the light maps: boxes (local metres, `[min, max]`) round masts each
/// within [`GROUP_GAP_M`] of another of its group.
fn groups(masts: &[DVec2]) -> Vec<[DVec2; 2]> {
    let n = masts.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    // (by cells as big as the gap: only neighbouring cells' masts are compared)
    let cell = |p: DVec2| ((p.x / GROUP_GAP_M).floor() as i64, (p.y / GROUP_GAP_M).floor() as i64);
    let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
    for (i, &p) in masts.iter().enumerate() {
        cells.entry(cell(p)).or_default().push(i);
    }
    for (i, &p) in masts.iter().enumerate() {
        let (cx, cy) = cell(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for &j in cells.get(&(cx + dx, cy + dy)).map_or(&[][..], |v| v.as_slice()) {
                    if j > i && p.distance(masts[j]) <= GROUP_GAP_M {
                        let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                        parent[a] = b;
                    }
                }
            }
        }
    }
    let mut boxes: std::collections::BTreeMap<usize, [DVec2; 2]> = Default::default();
    for (i, &p) in masts.iter().enumerate() {
        let r = root(&mut parent, i);
        let b = boxes.entry(r).or_insert([p, p]);
        *b = [b[0].min(p), b[1].max(p)];
    }
    boxes.into_values().collect()
}

/// A light map's place: its north-west corner (local metres) and its texels across and down.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tile {
    north_west: DVec2,
    size: [usize; 2],
}

/// The box `[min, max]` (local metres) cut into light maps side by side, [`TEXEL_M`] a texel and
/// at most [`MAX_TEXELS`] a side, about the same size each.
fn tiles(min: DVec2, max: DVec2) -> Vec<Tile> {
    let total = ((max - min) / TEXEL_M).ceil().max(DVec2::ONE);
    let [nx, ny] = [total.x as usize, total.y as usize];
    let cuts = |n: usize| {
        let k = n.div_ceil(MAX_TEXELS as usize);
        // texels in each of the k pieces, the first ones a texel more where n does not divide
        (0..k).map(move |i| n / k + usize::from(i < n % k))
    };
    let top = min.y + ny as f64 * TEXEL_M;
    let mut out = Vec::new();
    let mut y = 0;
    for h in cuts(ny) {
        let mut x = 0;
        for w in cuts(nx) {
            out.push(Tile { north_west: DVec2::new(min.x + x as f64 * TEXEL_M, top - y as f64 * TEXEL_M), size: [w, h] });
            x += w;
        }
        y += h;
    }
    out
}

/// Where the pavement is: the lit aprons (less their holes), and round the stands' aircraft that
/// are on no mapped apron.
struct Pavement<'a> {
    aprons: &'a [Ring],
    stands: &'a [DVec2],
}

/// `(1 − c)² · e^(−c)` for `c` the squared distance against the radius's (0 past it): flat enough
/// under the mast that neighbours' pools run together.
pub fn falloff(c: f64) -> f64 {
    if c >= 1.0 { 0.0 } else { (1.0 - c) * (1.0 - c) * (-c).exp() }
}

/// The light map over `tile`: the pools added up, on the pavement.
fn bake(local: &Local, pools: &[(DVec2, f64, [u8; 3], f64)], tile: Tile, pavement: &Pavement<'_>) -> LightMap {
    let texel = TEXEL_M;
    let [w, h] = tile.size;
    let north_west = tile.north_west;
    // texel (i, j)'s middle: from the north-west corner
    let middle = |i: usize, j: usize| DVec2::new(north_west.x + (i as f64 + 0.5) * texel, north_west.y - (j as f64 + 0.5) * texel);
    let texel_of = |p: DVec2| ((p.x - north_west.x) / texel, (north_west.y - p.y) / texel);

    // the pavement mask: the aprons' outer rings filled by rows, the loose stands' discs, the gaps
    // between them filled; then the aprons' holes (grass islands) cut out
    let mut mask = vec![0f32; w * h];
    let fill = |mask: &mut [f32], ring: &[DVec2], value: f32| {
        let (top, bottom) = ring.iter().fold((f64::NEG_INFINITY, f64::INFINITY), |(t, b), p| (t.max(p.y), b.min(p.y)));
        let (_, j0) = texel_of(DVec2::new(0.0, top));
        let (_, j1) = texel_of(DVec2::new(0.0, bottom));
        let mut xs: Vec<f64> = Vec::new();
        for j in (j0.floor().max(0.0) as usize)..(j1.ceil().max(0.0) as usize).min(h) {
            let y = middle(0, j).y;
            xs.clear();
            for (k, &p) in ring.iter().enumerate() {
                let q = ring[(k + 1) % ring.len()];
                if (p.y > y) != (q.y > y) {
                    xs.push(p.x + (y - p.y) / (q.y - p.y) * (q.x - p.x));
                }
            }
            xs.sort_by(f64::total_cmp);
            for pair in xs.chunks_exact(2) {
                let i0 = ((pair[0] - north_west.x) / texel - 0.5).ceil().max(0.0) as usize;
                let i1 = (((pair[1] - north_west.x) / texel - 0.5).floor() + 1.0).clamp(0.0, w as f64) as usize;
                for i in i0..i1.max(i0) {
                    mask[j * w + i] = value;
                }
            }
        }
    };
    for a in pavement.aprons {
        fill(&mut mask, &a.points, 1.0);
    }
    let r = (STAND_PAVEMENT_M / texel).ceil() as i64;
    for &s in pavement.stands {
        let (ci, cj) = texel_of(s);
        for dj in -r..=r {
            for di in -r..=r {
                let (i, j) = (ci as i64 + di, cj as i64 + dj);
                if i >= 0 && j >= 0 && (i as usize) < w && (j as usize) < h && middle(i as usize, j as usize).distance(s) <= STAND_PAVEMENT_M {
                    mask[j as usize * w + i as usize] = 1.0;
                }
            }
        }
    }
    close(&mut mask, w, h, ((0.25 * PAVEMENT_GAP_M / texel).round() as usize).max(1));
    for hole in pavement.aprons.iter().flat_map(|a| &a.holes) {
        fill(&mut mask, hole, 0.0);
    }
    // the spill: the mask spread over SPILL_M (two box blurs, each half of it either way)
    let mut spill = mask.clone();
    soften(&mut spill, w, h, ((0.5 * SPILL_M / texel).round() as usize).max(1));
    soften(&mut mask, w, h, ((0.5 * MASK_SOFT_M / texel).round() as usize).max(1));

    // the pools added up: how much light, and its colour (the pools' weighted mean)
    let mut sum = vec![[0f32; 4]; w * h];
    for &(at, radius, colour, strength) in pools {
        let (ci, cj) = texel_of(at);
        let rt = radius / texel;
        let (i0, i1) = ((ci - rt).floor().max(0.0) as usize, ((ci + rt).ceil().max(0.0) as usize).min(w));
        let (j0, j1) = ((cj - rt).floor().max(0.0) as usize, ((cj + rt).ceil().max(0.0) as usize).min(h));
        let tint = colour.map(|c| f32::from(c) / 255.0);
        for j in j0..j1 {
            for i in i0..i1 {
                let c = middle(i, j).distance_squared(at) / (radius * radius);
                if c < 1.0 {
                    let k = (falloff(c) * strength) as f32;
                    let t = &mut sum[j * w + i];
                    t[0] += k;
                    for (t, l) in t[1..].iter_mut().zip(tint) {
                        *t += k * l;
                    }
                }
            }
        }
    }
    let mut rgba = vec![255u8; w * h * 4];
    let led = LED.map(|c| f64::from(c) / 255.0);
    for (k, ((s, m), sp)) in sum.iter().zip(&mask).zip(&spill).enumerate() {
        let m = f64::from(*m);
        // on the pavement, and off it falling off from its edge
        let on = m + (1.0 - m) * SPILL * (2.0 * f64::from(*sp)).min(1.0);
        let weight = f64::from(s[0]) + APRON_BASE * m;
        let x = weight * on * MAP_EXPOSURE;
        // (saturating on the amount, not on each channel: the many pools' sum stays warm)
        let level = 1.0 - (-x).exp();
        for c in 0..3 {
            let tint = if weight > 0.0 { (f64::from(s[c + 1]) + led[c] * APRON_BASE * m) / weight } else { led[c] };
            rgba[k * 4 + c] = (level * tint * 255.0).round() as u8;
        }
    }
    LightMap {
        north_west: local.from(north_west),
        south_east: local.from(DVec2::new(north_west.x + w as f64 * texel, north_west.y - h as f64 * texel)),
        size: [w as u32, h as u32],
        rgba,
    }
}

/// Closes `mask` (`w` × `h`, 0 or 1): fills its gaps narrower than about `4 r` texels (grown by
/// two box blurs `r` each way, then shrunk by as much).
fn close(mask: &mut [f32], w: usize, h: usize, r: usize) {
    soften(mask, w, h, r);
    for m in mask.iter_mut() {
        *m = if *m > 1e-3 { 1.0 } else { 0.0 };
    }
    soften(mask, w, h, r);
    for m in mask.iter_mut() {
        *m = if *m > 1.0 - 1e-3 { 1.0 } else { 0.0 };
    }
}

/// Softens `mask` (`w` × `h`) by two box blurs `r` texels each way.
fn soften(mask: &mut [f32], w: usize, h: usize, r: usize) {
    if r == 0 {
        return;
    }
    let mut tmp = vec![0f32; mask.len()];
    let mut prefix = Vec::with_capacity(w.max(h) + 1);
    for _ in 0..2 {
        // along rows, then along columns (running sums)
        for j in 0..h {
            prefix.clear();
            prefix.push(0.0);
            let mut acc = 0.0;
            for &v in &mask[j * w..(j + 1) * w] {
                acc += v;
                prefix.push(acc);
            }
            for i in 0..w {
                let (a, b) = (i.saturating_sub(r), (i + r + 1).min(w));
                tmp[j * w + i] = (prefix[b] - prefix[a]) / (b - a) as f32;
            }
        }
        for i in 0..w {
            prefix.clear();
            prefix.push(0.0);
            let mut acc = 0.0;
            for j in 0..h {
                acc += tmp[j * w + i];
                prefix.push(acc);
            }
            for j in 0..h {
                let (a, b) = (j.saturating_sub(r), (j + r + 1).min(h));
                mask[j * w + i] = (prefix[b] - prefix[a]) / (b - a) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `[lon, lat]` of a point `x` metres east and `y` north of a place in Stockholm's latitude.
    fn at(x: f64, y: f64) -> [f64; 2] {
        Local::new([18.0, 59.65]).from(DVec2::new(x, y))
    }

    fn feature(kind: Kind, pts: &[(f64, f64)], area: bool) -> AirportFeature {
        AirportFeature { kind, r#ref: None, height_m: None, levels: None, min_height_m: None, roof: None, roof_height_m: None, points: pts.iter().map(|&(x, y)| at(x, y)).collect(), area, holes: Vec::new() }
    }

    fn rect(kind: Kind, x0: f64, y0: f64, x1: f64, y1: f64) -> AirportFeature {
        feature(kind, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], true)
    }

    fn local(m: &Mast) -> DVec2 {
        Local::new([18.0, 59.65]).to(m.at)
    }

    /// A pier along y = 0..40 with eight stands south of it, 50 m apart, drawn from the lead-in
    /// (60 m out) to the stop (10 m off the wall) — half of them drawn the other way.
    fn pier() -> Vec<AirportFeature> {
        let mut f = vec![rect(Kind::Terminal, 0.0, 0.0, 400.0, 40.0), rect(Kind::Apron, -50.0, -150.0, 450.0, 0.0)];
        for i in 0..8 {
            let x = 25.0 + 50.0 * f64::from(i);
            let mut pts = vec![(x, -60.0), (x, -10.0)];
            if i % 2 == 1 {
                pts.reverse();
            }
            f.push(feature(Kind::Stand, &pts, false));
        }
        f
    }

    #[test]
    fn stands_stop_at_the_building_end() {
        let b = [DVec2::new(0.0, 0.0), DVec2::new(100.0, 0.0)];
        let s = stand_of(&[DVec2::new(10.0, -60.0), DVec2::new(10.0, -10.0)], &b).unwrap();
        assert_eq!(s.stop, DVec2::new(10.0, -10.0));
        assert!((s.nose - DVec2::Y).length() < 1e-9);
        let s = stand_of(&[DVec2::new(10.0, -10.0), DVec2::new(10.0, -60.0)], &b).unwrap();
        assert_eq!(s.stop, DVec2::new(10.0, -10.0), "drawn the other way");
        let p = stand_of(&[DVec2::new(0.0, -30.0)], &b).unwrap();
        assert!((p.nose - DVec2::Y).length() < 1e-9, "a point stand noses towards the building");
        let far = stand_of(&[DVec2::new(0.0, -3000.0)], &b).unwrap();
        assert_eq!(far.nose, DVec2::ZERO);
        // a stand mapped as an area (a closed way): its middle, its nose towards the building
        let square = [(0.0, -40.0), (20.0, -40.0), (20.0, -20.0), (0.0, -20.0), (0.0, -40.0)].map(|(x, y)| DVec2::new(x, y));
        let s = stand_of(&square, &b).unwrap();
        assert!((s.stop - DVec2::new(10.0, -30.0)).length() < 1e-9, "{:?}", s.stop);
        assert!(s.nose.y > 0.9);
    }

    /// One generated mast for about two stands, behind the noses (between the stands and the
    /// wall, not in the building), facing out; every stand within reach of one; the pools out over
    /// the stands.
    #[test]
    fn a_pier_gets_masts_at_its_stand_heads() {
        let lights = build(&pier());
        // (b9's review: the stand heads' masts between two stands, clear of the noses and the
        // jet bridges, so along the terminal's front; an apron's corner may get an edge mast)
        let stand_masts: Vec<&Mast> = lights.masts.iter().filter(|m| local(m).y > -20.0 && local(m).x > 0.0 && local(m).x < 400.0).collect();
        assert!((3..=5).contains(&stand_masts.len()), "{}", stand_masts.len());
        for m in &stand_masts {
            let p = local(m);
            assert!(p.y < 0.0 && p.y > -5.0, "{p}: behind the nose, out of the building");
            assert!((0..8).all(|i| (p.x - (25.0 + 50.0 * f64::from(i))).abs() >= STAND_SIDE_M[0]), "{p}: between the stands");
            assert!((DVec2::from(m.aim) + DVec2::Y).length() < 1e-9, "facing out: {:?}", m.aim);
            assert!(!m.mapped);
            assert_eq!(m.height_m, MAST_HEIGHT_M);
        }
        for i in 0..8 {
            let stop = DVec2::new(25.0 + 50.0 * f64::from(i), -10.0);
            assert!(lights.masts.iter().any(|m| local(m).distance(stop) <= COVER_M), "stand {i}");
        }
        // the masts' and the stands', then the gate line's: along the terminal's front over the
        // apron (its south face, 400 m, every FRONT_SPACING_M), none along its back (b8's review:
        // the light brightest along the gate line)
        let front: Vec<&Pool> = lights.pools[lights.masts.len() + 8..].iter().collect();
        assert!(front.iter().all(|p| p.radius_m == FRONT_POOL_M && p.strength == FRONT_STRENGTH));
        assert!((18..=21).contains(&front.len()), "{}", front.len());
        for p in &front {
            let q = Local::new([18.0, 59.65]).to(p.at);
            assert!((q.y + FRONT_OUT_M).abs() < 1e-6 && q.x > 0.0 && q.x < 400.0, "{q}");
        }
        let pool = Local::new([18.0, 59.65]).to(lights.pools[0].at);
        assert!((pool - local(&lights.masts[0])).y < -15.0, "the pool lies out over the stands");
        assert!((lights.pools[0].radius_m - POOL_PER_HEIGHT * MAST_HEIGHT_M).abs() < 1e-9);
        // the apron's far edge (150 m out) gets masts of its own
        assert!(lights.masts.iter().any(|m| local(m).y < -130.0));
        for m in &lights.masts {
            let p = local(m);
            assert!(!(p.x > 0.0 && p.x < 400.0 && p.y > 0.0 && p.y < 40.0), "{p} in the terminal");
        }
    }

    /// A mapped mast by the stands takes their place: fewer generated; mapped masts away from any
    /// apron (a sports ground) are left out; a mapped height is kept within reason.
    #[test]
    fn mapped_masts_light_their_stands_and_others_are_left_out() {
        let plain = build(&pier());
        let mut f = pier();
        for x in [50.0, 150.0, 250.0, 350.0] {
            f.push(feature(Kind::LightMast, &[(x, -5.0)], false));
        }
        let mut sports = feature(Kind::LightMast, &[(2000.0, 2000.0)], false);
        sports.height_m = Some(30.0);
        f.push(sports);
        let mut tall = feature(Kind::LightMast, &[(200.0, -100.0)], false);
        tall.height_m = Some(35.0);
        f.push(tall);
        let mut silly = feature(Kind::LightMast, &[(-40.0, -140.0)], false);
        silly.height_m = Some(300.0);
        f.push(silly);
        let lights = build(&f);
        let mapped: Vec<&Mast> = lights.masts.iter().filter(|m| m.mapped).collect();
        assert_eq!(mapped.len(), 6, "the sports ground's left out");
        assert!(mapped.iter().any(|m| m.height_m == 35.0));
        assert!(mapped.iter().any(|m| m.height_m == MAST_HEIGHT_M), "a height of 300 m is not a floodlight mast's");
        let generated_at_stands = |l: &ApronLights| {
            l.masts
                .iter()
                .filter(|m| {
                    let p = local(m);
                    !m.mapped && p.y > -20.0 && p.x > 0.0 && p.x < 400.0
                })
                .count()
        };
        assert_eq!(generated_at_stands(&lights), 0, "{}", generated_at_stands(&plain));
        assert!(generated_at_stands(&plain) > 0);
        // the mapped masts by the wall face the stands (south, the end ones towards the middle)
        assert!(mapped.iter().filter(|m| local(m).y > -10.0).all(|m| m.aim[1] < -0.3), "{mapped:?}");
    }

    /// An apron with no stands gets masts round its edge, inside it, facing in, about
    /// `EDGE_SPACING_M` apart, and one inside when it is deep; a small one none.
    #[test]
    fn aprons_without_stands_are_lit_round_their_edge() {
        let apron = rect(Kind::Apron, 0.0, 0.0, 440.0, 330.0);
        let lights = build(&[apron]);
        let edge: Vec<&Mast> = lights.masts.iter().filter(|m| DVec2::from(m.aim) != DVec2::ZERO).collect();
        let perimeter = 2.0 * (440.0 + 330.0);
        let expect = perimeter / EDGE_SPACING_M;
        assert!((edge.len() as f64) > 0.6 * expect && (edge.len() as f64) <= expect + 1.0, "{} of {expect}", edge.len());
        for m in &edge {
            let p = local(m);
            assert!(p.x > 0.0 && p.y > 0.0 && p.x < 440.0 && p.y < 330.0, "{p}");
            // facing in: towards the middle more than away
            assert!(DVec2::from(m.aim).dot(DVec2::new(220.0, 165.0) - p) > 0.0);
        }
        assert!(lights.masts.iter().all(|m| m.aim != [0.0, 0.0]), "its edges' masts reach its middle");
        let deep = build(&[rect(Kind::Apron, 0.0, 0.0, 600.0, 600.0)]);
        assert!(deep.masts.iter().any(|m| m.aim == [0.0, 0.0]), "one inside a deep apron");
        // a small one (60 x 60 m) with no stands: dark
        assert!(build(&[rect(Kind::Apron, 0.0, 0.0, 60.0, 60.0)]).masts.is_empty());
        // ...the same with a stand on it: lit
        let mut small = vec![rect(Kind::Apron, 0.0, 0.0, 60.0, 60.0)];
        small.push(feature(Kind::Stand, &[(30.0, 30.0)], false));
        assert!(!build(&small).masts.is_empty());
        // clockwise rings face in too
        let cw = feature(Kind::Apron, &[(0.0, 0.0), (0.0, 330.0), (440.0, 330.0), (440.0, 0.0), (0.0, 0.0)], true);
        let cw = build(&[cw]);
        for m in cw.masts.iter().filter(|m| m.aim != [0.0, 0.0]) {
            assert!(DVec2::from(m.aim).dot(DVec2::new(220.0, 165.0) - local(m)) > 0.0);
        }
        assert!(build(&[]).masts.is_empty());
    }

    #[test]
    fn colours_are_led_and_some_sodium_by_place() {
        let lights = build(&[rect(Kind::Apron, 0.0, 0.0, 3000.0, 2000.0)]);
        let sodium = lights.masts.iter().filter(|m| m.colour == SODIUM).count() as f64;
        let share = sodium / lights.masts.len() as f64;
        assert!(lights.masts.len() > 100 && (share - SODIUM_SHARE).abs() < 0.07, "{share} of {}", lights.masts.len());
        assert!(lights.masts.iter().all(|m| m.colour == SODIUM || m.colour == LED));
        assert_eq!(build(&[rect(Kind::Apron, 0.0, 0.0, 3000.0, 2000.0)]), lights, "the same every time");
        assert!(lights.pools.iter().zip(&lights.masts).all(|(p, m)| p.colour == m.colour));
        assert_eq!(lights.maps.len(), 1);
    }

    /// The pier's light map: bright over the stands, warm, less off the pavement than on it at
    /// the same distance from the masts (the terminal's side), none far off.
    #[test]
    fn the_light_lies_on_the_apron() {
        let lights = build(&pier());
        assert_eq!(lights.maps.len(), 1);
        let map = &lights.maps[0];
        assert!(map.size[0] <= MAX_TEXELS && map.size[1] <= MAX_TEXELS && map.rgba.len() == (map.size[0] * map.size[1] * 4) as usize);
        let stand = map.at(at(175.0, -35.0));
        assert!(stand[0] > 0.4 && stand[0] >= stand[1] && stand[1] >= stand[2], "{stand:?}");
        // 15 m either side of the wall's line of masts: on the apron, and over the terminal
        let on = map.at(at(200.0, -17.0))[1];
        let off = map.at(at(200.0, 13.0))[1];
        assert!(off < 0.75 * on, "{on} {off}");
        assert_eq!(map.at(at(200.0, 900.0)), [0.0; 3]);
        assert_eq!(map.at(at(5000.0, 0.0)), [0.0; 3], "outside the map");
        // softly saturating: never flat white where many pools meet
        assert!(map.rgba.chunks_exact(4).all(|t| t[2] < 255));
        // off the pavement the light falls off from its edge (not round each pool): some just
        // south of the apron's edge (y = -150), none past SPILL_M of it
        let (near, far) = (map.at(at(200.0, -153.0))[1], map.at(at(200.0, -150.0 - SPILL_M - 2.0 * TEXEL_M))[1]);
        assert!(near > 0.05 && far == 0.0, "{near} {far}");
    }

    /// A hole in an apron (a grass island in an apron relation) stays dark; the apron round it is
    /// lit, and no mast stands in it.
    #[test]
    fn an_aprons_holes_stay_dark() {
        let mut apron = rect(Kind::Apron, 0.0, 0.0, 600.0, 600.0);
        apron.holes = vec![[(200.0, 200.0), (400.0, 200.0), (400.0, 400.0), (200.0, 400.0), (200.0, 200.0)].iter().map(|&(x, y)| at(x, y)).collect()];
        let lights = build(&[apron]);
        let p = |x, y| lights.light_at(at(x, y))[1];
        let (hole, round) = (p(300.0, 300.0), p(300.0, 150.0));
        assert!(round > 0.3 && hole < 0.2 * round, "{hole} {round}");
        for m in &lights.masts {
            let q = local(m);
            assert!(!(q.x > 200.0 && q.x < 400.0 && q.y > 200.0 && q.y < 400.0), "{q} in the hole");
        }
    }

    /// Aprons mapped in pieces: a lane narrower than PAVEMENT_GAP_M between two is lit as one
    /// apron (the lanes between piers' stands, unmapped), a wider one stays dark.
    #[test]
    fn narrow_gaps_between_aprons_are_lit() {
        let lights = build(&[rect(Kind::Apron, 0.0, 0.0, 400.0, 400.0), rect(Kind::Apron, 520.0, 0.0, 920.0, 400.0), rect(Kind::Apron, 1500.0, 0.0, 1900.0, 400.0)]);
        let p = |x, y| lights.light_at(at(x, y))[1];
        assert!(p(460.0, 200.0) > 0.4 * p(200.0, 200.0), "{} {}", p(460.0, 200.0), p(200.0, 200.0));
        assert!(p(1210.0, 200.0) < 0.05, "{}", p(1210.0, 200.0));
    }

    /// A mast's colour is its place's on the Earth: the same bundle with another feature far off
    /// put first (another origin) gives the same masts the same colours.
    #[test]
    fn colours_stay_with_their_masts() {
        let plain = build(&pier());
        let mut f = vec![feature(Kind::Tower, &[(-6000.0, 9000.0)], false)];
        f.extend(pier());
        let moved = build(&f);
        assert_eq!(plain.masts.len(), moved.masts.len());
        for (a, b) in plain.masts.iter().zip(&moved.masts) {
            assert!((a.at[0] - b.at[0]).abs() < 1e-7 && (a.at[1] - b.at[1]).abs() < 1e-7);
            assert_eq!(a.colour, b.colour);
        }
        let many = build(&[rect(Kind::Apron, 0.0, 0.0, 3000.0, 2000.0)]);
        assert!(many.masts.iter().all(|m| m.colour == colour_at(m.at)));
    }

    /// A big airport's light is cut into maps side by side, each at most MAX_TEXELS a side at
    /// TEXEL_M a texel (b8's review: one map of coarse texels made a big airport's edges stair-step),
    /// and the light runs on across their seams.
    #[test]
    fn big_airports_are_cut_into_maps_of_fine_texels() {
        let lights = build(&[rect(Kind::Apron, 0.0, 0.0, 7000.0, 2500.0)]);
        assert!(lights.maps.len() >= 3, "{}", lights.maps.len());
        let l = Local::new([18.0, 59.65]);
        let mut area = 0.0;
        for m in &lights.maps {
            assert!(m.size[0] <= MAX_TEXELS && m.size[1] <= MAX_TEXELS);
            let (nw, se) = (l.to(m.north_west), l.to(m.south_east));
            assert!(((se.x - nw.x) / f64::from(m.size[0]) - TEXEL_M).abs() < 0.01);
            assert!(((nw.y - se.y) / f64::from(m.size[1]) - TEXEL_M).abs() < 0.01);
            area += (se.x - nw.x) * (nw.y - se.y);
        }
        // side by side, not overlapping: one box's area between them
        let nw = lights.maps.iter().map(|m| l.to(m.north_west)).reduce(|a, b| DVec2::new(a.x.min(b.x), a.y.max(b.y))).unwrap();
        let se = lights.maps.iter().map(|m| l.to(m.south_east)).reduce(|a, b| DVec2::new(a.x.max(b.x), a.y.min(b.y))).unwrap();
        assert!((area - (se.x - nw.x) * (nw.y - se.y)).abs() < 1.0, "{area}");
        // across the first seam the light is the same within a texel's change
        let seam = l.to(lights.maps[0].south_east).x;
        for y in [300.0, 1200.0, 2000.0] {
            let (a, b) = (lights.light_at(at(seam - 1.0, y)), lights.light_at(at(seam + 1.0, y)));
            assert!(a[1] > 0.2 && (a[1] - b[1]).abs() < 0.05, "{a:?} {b:?}");
        }
    }

    /// Two airports far apart: a map each, at the finest texels their size allows.
    #[test]
    fn far_apart_airports_get_a_map_each() {
        let mut f = pier();
        f.push(rect(Kind::Apron, 20_000.0, 0.0, 20_400.0, 300.0));
        let lights = build(&f);
        assert_eq!(lights.maps.len(), 2);
        for m in &lights.maps {
            let (w, e) = (Local::new([18.0, 59.65]).to(m.north_west), Local::new([18.0, 59.65]).to(m.south_east));
            let texel = (e.x - w.x) / f64::from(m.size[0]);
            assert!((texel - TEXEL_M).abs() < 0.01, "{texel}");
        }
        assert!(falloff(0.0) == 1.0 && falloff(1.0) == 0.0 && falloff(0.25) > falloff(0.5));
    }

    fn fixture(code: &str) -> Vec<AirportFeature> {
        let path = format!("{}/tests/data/airport_osm/{code}.json", env!("CARGO_MANIFEST_DIR"));
        rustradar_core::airport_osm::parse(&std::fs::read_to_string(path).expect("fixture")).expect("parsed")
    }

    /// San Francisco (70 mapped masts) and Arlanda (5): every stand within reach of a mast, a
    /// believable number made, most of them at San Francisco mapped.
    #[test]
    fn real_airports() {
        for (code, mapped_at_least, total) in [("KSFO", 60, 120..=420), ("ESSA", 4, 80..=360)] {
            let features = fixture(code);
            let lights = build(&features);
            let mapped = lights.masts.iter().filter(|m| m.mapped).count();
            eprintln!("{code}: {} masts, {mapped} mapped, {} features", lights.masts.len(), features.len());
            assert!(mapped >= mapped_at_least, "{code}: {mapped}");
            assert!(total.contains(&lights.masts.len()), "{code}: {}", lights.masts.len());
            let local = Local::new(features[0].points[0]);
            let buildings: Vec<DVec2> = features.iter().filter(|f| matches!(f.kind, Kind::Terminal | Kind::Hangar | Kind::JetBridge | Kind::Gate)).flat_map(|f| f.points.iter().map(|&p| local.to(p))).collect();
            let masts: Vec<DVec2> = lights.masts.iter().map(|m| local.to(m.at)).collect();
            for f in features.iter().filter(|f| f.kind == Kind::Stand) {
                let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
                let s = stand_of(&pts, &buildings).unwrap();
                assert!(masts.iter().any(|m| m.distance(s.stop) <= COVER_M + 1.0), "{code}: a stand at {:?} unlit", local.from(s.stop));
            }
        }
    }
}
