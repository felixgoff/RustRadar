//! Road traffic for the realistic map: cars, vans, trucks and buses driving on a tile's roads,
//! made once per tile from the same roads as the street lamps (`street_lights::read_omt`,
//! `street_lights::read_sgl`) and moved on the GPU. The map's `traffic` layer decodes each tile
//! with [`decode`] on the worker pool and draws the vehicles, their contact shadows and, at
//! night, their head and tail lights.
//!
//! - **Lanes.** A tile's road pieces are joined end to end where one runs on straight into the
//!   next ([`chain`]: the same class, lanes and way, turning less than [`JOIN_COS`]), cut to the
//!   tile's square, and laid out into lanes ([`lanes_of`]): a one-way road's lanes side by side
//!   about its line, a two-way road's each way on its own side (the right, or the left in the
//!   countries that drive on the left, [`drives_left`]). Lane counts as tagged (Streets GL's
//!   `lanes`, `lanesForward`, `lanesBackward`), else by class ([`per_way`]: a motorway's or trunk
//!   road's carriageway three); widths by class. Car parks' aisles and short or dead-end service
//!   roads carry no traffic ([`strands`]).
//! - **Texels.** Each lane is resampled every [`LANE_STEP_M`] metres into a run of texels (tile
//!   units east and south, metres up: on OpenFreeMap's tiles a bridge's deck as the ground raises
//!   it, `street_lights::deck_reaches`, and Streets GL's roads on the same decks, `sgl_bridges`;
//!   and how lit the road is, [`lit`]), so the GPU finds a vehicle's place with two
//!   texture reads.
//! - **Vehicles.** A conveyor per lane ([`twin::along`]): `s(t) = (s₀ + v·t) mod L`, every vehicle
//!   of a lane at the same speed, so none overtakes or runs into another; a vehicle shrinks away
//!   over [`FADE_M`] at the lane's ends (a junction, the tile's edge) and grows in at its start.
//!   How many by class ([`RoadClass`]: cars a km a lane at the busiest hour, [`per_km`]) and
//!   place ([`busy`]: side streets busier in town, an airport's access roads near its runways, a
//!   road of many lanes no busier in all than its class's usual), spaced with jitter and no closer
//!   than their lengths allow; speeds by class ([`speed_mps`]), each lane a little faster or
//!   slower, a lane's laps a whole number an hour ([`laps`]) so the motion runs on without a jump
//!   when the GPU's clock wraps. The mix by class ([`kind_of`]): sedans, SUVs, vans, trucks on the
//!   main roads, buses; colours from a palette weighted as the world's cars are ([`PALETTE`]).
//!   Where the vehicles a day or the speed limit are known (Sweden: `backend::roads`), those are
//!   what drives there instead ([`counted`]).
//! - **Time of day** ([`hour_share`], by the clock where the view is, [`local_hour`]): each
//!   vehicle has a rank, and only those under the hour's share of the busiest hour's traffic
//!   drive, so the roads empty at night without new tiles.
//! - **Meshes** ([`mesh`]): low-poly bodies made here, a unit box scaled by each vehicle's size,
//!   with the parts that the shader tells apart ([`Part`]): paint, glass, tyres and trim, head and
//!   tail lamps, a truck's box.
//!
//! Everything is a pure function of the tile's bytes, its index and the runways near it: the same
//! traffic every time.

pub mod world;

pub use world::{drives_left, local_hour};

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use crate::bridges::{self, TileIndex};
use crate::road_widths::{self, MATCH_M, RoadWidths};
use crate::street_lights::{self, Airside, Density, Lanes, RoadClass, TileRoads, mix};

/// Metres between a lane's texels.
pub const LANE_STEP_M: f64 = 4.0;
/// Texels a row of a tile's lane texture.
pub const LANE_ROW: u32 = 1024;
/// At most this many rows of texels a tile (WebGL2 allows 2048): lanes past them are left out.
pub const MAX_LANE_ROWS: u32 = 64;
/// The GPU clock's wrap, seconds (`pipelines::glow::SECONDS_WRAP`).
pub const WRAP_S: f64 = 3600.0;
/// Over how many metres a vehicle grows in at the start of its lane and shrinks away at its end.
pub const FADE_M: f64 = 6.0;
/// A lane shorter than this gets no vehicles, metres.
pub const MIN_LANE_M: f64 = 24.0;
/// Two pieces of road are one where the way turns by less than this cosine's angle.
pub const JOIN_COS: f64 = 0.7;
/// Ends this close are one node, metres.
const NODE_M: f64 = 0.25;
/// The least room between two vehicles of a lane, bumper to bumper, metres.
pub const MIN_GAP_M: f64 = 4.0;
/// The coarsest tile whose roads get traffic: OpenFreeMap's zoom 14 (main roads only, seen from
/// afar) and Streets GL's zoom 16 (every street, close in).
pub const MIN_TILE_ZOOM: u32 = 14;

/// What drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VehicleKind {
    Sedan,
    Suv,
    Van,
    Truck,
    Bus,
}

impl VehicleKind {
    pub const ALL: [VehicleKind; 5] = [VehicleKind::Sedan, VehicleKind::Suv, VehicleKind::Van, VehicleKind::Truck, VehicleKind::Bus];

    /// Its length, width and height, metres, for `u` from 0 to 1 (the lengths vary).
    pub fn size_m(self, u: f64) -> [f64; 3] {
        match self {
            VehicleKind::Sedan => [4.2 + 0.6 * u, 1.78 + 0.08 * u, 1.45],
            VehicleKind::Suv => [4.5 + 0.5 * u, 1.88 + 0.08 * u, 1.72 + 0.1 * u],
            VehicleKind::Van => [5.0 + 0.6 * u, 2.0, 2.2 + 0.25 * u],
            VehicleKind::Truck => [8.0 + 4.0 * u, 2.5, 3.4 + 0.4 * u],
            VehicleKind::Bus => [11.5 + 1.0 * u, 2.55, 3.1],
        }
    }

    /// The size its mesh is made at ([`mesh`] divides by it: a unit box).
    pub fn reference_m(self) -> [f64; 3] {
        self.size_m(0.5)
    }
}

/// The share of each kind of vehicle on a road of `class` (a link as its class): sedans the rest.
fn mix_of(class: RoadClass) -> [(VehicleKind, f64); 4] {
    use VehicleKind::*;
    match class {
        RoadClass::Motorway | RoadClass::Trunk => [(Truck, 0.08), (Bus, 0.01), (Van, 0.09), (Suv, 0.33)],
        RoadClass::Primary | RoadClass::Secondary => [(Truck, 0.03), (Bus, 0.03), (Van, 0.09), (Suv, 0.33)],
        RoadClass::Tertiary => [(Truck, 0.015), (Bus, 0.015), (Van, 0.08), (Suv, 0.33)],
        _ => [(Truck, 0.0), (Bus, 0.0), (Van, 0.1), (Suv, 0.33)],
    }
}

/// The kind of a vehicle on a road of `class` for `u` from 0 to 1.
pub fn kind_of(class: RoadClass, u: f64) -> VehicleKind {
    let mut acc = 0.0;
    for (kind, share) in mix_of(class) {
        acc += share;
        if u < acc {
            return kind;
        }
    }
    VehicleKind::Sedan
}

/// Body colours (sRGB) and how common each is: white, black, greys and silver above all, as the
/// world's cars are.
pub const PALETTE: [([u8; 3], f64); 13] = [
    ([226, 227, 224], 0.20),
    ([206, 203, 194], 0.05),
    ([20, 21, 24], 0.18),
    ([52, 54, 58], 0.09),
    ([102, 105, 109], 0.08),
    ([160, 163, 167], 0.11),
    ([26, 40, 78], 0.06),
    ([48, 88, 150], 0.05),
    ([142, 20, 22], 0.07),
    ([82, 22, 26], 0.03),
    ([34, 58, 44], 0.03),
    ([150, 132, 104], 0.03),
    ([214, 170, 40], 0.02),
];

/// A colour of [`PALETTE`] for `u` from 0 to 1.
pub fn colour_of(u: f64) -> [u8; 3] {
    let total: f64 = PALETTE.iter().map(|p| p.1).sum();
    let mut acc = 0.0;
    for &(c, w) in &PALETTE {
        acc += w / total;
        if u < acc {
            return c;
        }
    }
    PALETTE[0].0
}

/// Vehicles a km a lane at the busiest hour, by class (a link as half its class's).
pub fn per_km(class: RoadClass, link: bool) -> f64 {
    let k = match class {
        RoadClass::Motorway => 16.0,
        RoadClass::Trunk => 14.0,
        RoadClass::Primary => 13.0,
        RoadClass::Secondary => 9.0,
        RoadClass::Tertiary => 6.0,
        RoadClass::Minor => 2.5,
        RoadClass::Service => 1.0,
        RoadClass::Pedestrian => 0.0,
    };
    if link { 0.6 * k } else { k }
}

/// Speed by class, m/s: OpenStreetMap's usual limits (a link slower).
pub fn speed_mps(class: RoadClass, link: bool) -> f64 {
    let kmh = match (class, link) {
        (RoadClass::Motorway, false) => 108.0,
        (RoadClass::Trunk, false) => 90.0,
        (RoadClass::Motorway | RoadClass::Trunk, true) => 60.0,
        (RoadClass::Primary, _) => 58.0,
        (RoadClass::Secondary, _) => 50.0,
        (RoadClass::Tertiary, _) => 45.0,
        (RoadClass::Minor, _) => 30.0,
        (RoadClass::Service | RoadClass::Pedestrian, _) => 15.0,
    };
    kmh / 3.6
}

/// A lane's width by class, metres.
pub fn lane_width_m(class: RoadClass) -> f64 {
    match class {
        RoadClass::Motorway | RoadClass::Trunk => 3.6,
        RoadClass::Primary | RoadClass::Secondary => 3.3,
        _ => 3.0,
    }
}

/// Lanes each way, as tagged or, where the road does not say, by class (OpenFreeMap never says: a
/// motorway's or trunk road's carriageway three, about what Streets GL's tags give the busy
/// ones): (along its points, against them).
pub fn per_way(class: RoadClass, oneway: bool, lanes: &Lanes) -> (u8, u8) {
    let both = |total: u8| (total.div_ceil(2).max(1), (total / 2).max(1));
    if oneway {
        let n = if lanes.total > 0 {
            lanes.total
        } else if lanes.link {
            1
        } else {
            match class {
                RoadClass::Motorway | RoadClass::Trunk => 3,
                RoadClass::Primary => 2,
                _ => 1,
            }
        };
        return (n.min(6), 0);
    }
    let (f, b) = match (lanes.forward, lanes.backward, lanes.total) {
        (f, b, _) if f > 0 && b > 0 => (f, b),
        (f, 0, t) if f > 0 && t > f => (f, t - f),
        (0, b, t) if b > 0 && t > b => (t - b, b),
        (_, _, t) if t > 1 => both(t),
        _ => match class {
            RoadClass::Motorway => (3, 3),
            RoadClass::Trunk => (2, 2),
            _ => (1, 1),
        },
    };
    (f.min(5), b.min(5))
}

/// Each hour's share at its start, linear in between.
const SHARE: [f64; 25] = [
    0.3, 0.22, 0.17, 0.14, 0.16, 0.28, 0.5, 0.85, 1.0, 0.85, 0.75, 0.75, 0.78, 0.78, 0.78, 0.8, 0.92, 1.0, 0.92, 0.75, 0.64, 0.56, 0.5, 0.4, 0.3,
];

/// Vehicles a km a lane at the busiest hour where `per_day` go by a day on `lanes` lanes at `mps`:
/// as many as make the day's number with [`hour_share`]'s hours, never more than a queue's.
pub fn counted(per_day: u32, lanes: u32, mps: f64) -> f64 {
    let busiest_hour = f64::from(per_day) / SHARE[..24].iter().sum::<f64>();
    (busiest_hour / (mps * 3.6) / f64::from(lanes.max(1))).min(60.0)
}

/// The share of the busiest hour's traffic on the roads at the local hour `hour` (0 to 24):
/// the mornings' and evenings' rush full, half of it still at ten at night, little in the small
/// hours.
pub fn hour_share(hour: f64) -> f64 {
    let h = hour.rem_euclid(24.0);
    let i = h.floor() as usize;
    let f = h - i as f64;
    SHARE[i] + (SHARE[i + 1] - SHARE[i]) * f
}

/// The whole number of laps of a lane `length_m` long an hour nearest `speed_mps` (at least one):
/// the clock's wrap a whole number of laps, so no vehicle jumps when it wraps.
pub fn laps(speed_mps: f64, length_m: f64) -> f64 {
    (speed_mps * WRAP_S / length_m.max(1e-6)).round().max(1.0)
}

/// One vehicle on the GPU (`shaders/lib/traffic.wgsl`'s `CarIn`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Car {
    /// Its lane: the first texel, how many.
    pub lane: [u32; 2],
    /// Its place along the lane at the clock's 0, a share of the lane, and its laps an hour.
    pub motion: [f32; 2],
    /// Its colour (sRGB) and in `a` its rank (0 to 255: it drives where the hour's share is more).
    pub colour: [u8; 4],
    /// Its length (decimetres), width and height (2 cm steps), and in `w` its kind
    /// ([`VehicleKind`] as a number, the low 3 bits) and its lane's mean spacing at the busiest
    /// hour ([`spacing_code`], the high 5).
    pub size: [u8; 4],
}

/// A lane's mean spacing between its vehicles at the busiest hour, `m` metres, as 5 bits: a
/// quarter of a doubling a step from 4 m (to about 860 m).
pub fn spacing_code(m: f64) -> u8 {
    (4.0 * (m.max(4.0) / 4.0).log2()).round().clamp(0.0, 31.0) as u8
}

/// The spacing, metres, of [`spacing_code`]'s `code` (`lib/traffic.wgsl`'s `car_spacing_m`).
pub fn spacing_of(code: u8) -> f64 {
    4.0 * 2f64.powf(f64::from(code) / 4.0)
}

impl Car {
    /// Its length, width and height in metres.
    pub fn size_m(&self) -> [f64; 3] {
        [f64::from(self.size[0]) * 0.1, f64::from(self.size[1]) * 0.02, f64::from(self.size[2]) * 0.02]
    }

    /// Its kind.
    pub fn kind(&self) -> VehicleKind {
        VehicleKind::ALL[usize::from(self.size[3] & 7).min(4)]
    }

    /// Its lane's mean spacing at the busiest hour, metres ([`spacing_code`]).
    pub fn spacing_m(&self) -> f64 {
        spacing_of(self.size[3] >> 3)
    }

    /// Its rank, 0 to 1 ([`twin::shown`]).
    pub fn rank(&self) -> f64 {
        f64::from(self.colour[3]) / 255.0
    }
}

/// A tile's traffic: its lanes' texels (u, v in tile units, metres up, how lit, [`lit`]) in rows of
/// [`LANE_ROW`], and its vehicles by kind ([`VehicleKind::ALL`]'s order).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileTraffic {
    pub texels: Vec<[f32; 4]>,
    pub cars: Vec<Car>,
    /// Where each kind's vehicles start in `cars` (and the end).
    pub kinds: [u32; 6],
    /// How many lanes.
    pub lanes: usize,
    /// Whether the tile has water its lamps may be mirrored on (`tess::ground::has_water`: set by
    /// the map's decode).
    pub water: bool,
}

impl TileTraffic {
    pub fn is_empty(&self) -> bool {
        self.cars.is_empty()
    }

    /// The vehicles of `kind`.
    pub fn of(&self, kind: VehicleKind) -> &[Car] {
        let k = kind as usize;
        &self.cars[self.kinds[k] as usize..self.kinds[k + 1] as usize]
    }

    /// The bytes it holds.
    pub fn byte_size(&self) -> usize {
        self.texels.len() * 16 + self.cars.len() * size_of::<Car>()
    }
}

/// `mix` of several numbers, as a share 0 to 1.
fn unit(parts: &[u64]) -> f64 {
    let h = parts.iter().fold(0x2545_f491_4f6c_dd1du64, |h, &p| mix(h ^ p));
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// A road made dense (points no more than [`LANE_STEP_M`] apart, each with its deck's height),
/// as it is joined with others.
#[derive(Debug, Clone, PartialEq)]
pub struct Strand {
    pub class: RoadClass,
    pub link: bool,
    pub oneway: bool,
    /// Lanes along its points and against them.
    pub lanes: (u8, u8),
    /// Its lanes' share of their class's density, as it has more lanes than its class's usual
    /// ([`thinning`]).
    pub thin: f64,
    /// x east, y south (metres in the tile), metres up.
    pub points: Vec<[f64; 3]>,
}

/// A road with more lanes than its class's usual ([`per_way`]'s untagged count) carries no more
/// traffic in all than its class's usual lanes would, down to half a lane's density: Streets GL's
/// six-lane motorway as busy as OpenFreeMap's three-lane one, so the traffic does not halve where
/// the two meet.
pub fn thinning(class: RoadClass, oneway: bool, link: bool, lanes: (u8, u8)) -> f64 {
    let usual = per_way(class, oneway, &Lanes { link, ..Lanes::default() });
    let (u, n) = (f64::from(usual.0 + usual.1), f64::from(lanes.0 + lanes.1));
    (u / n.max(1.0)).clamp(0.5, 1.0)
}

/// An airport's own roads (its terminals' access roads and kerbs: primary, secondary and tertiary
/// roads, not their links, motorways, trunk roads, side streets or service roads) are up to this
/// much busier than their class...
pub const LANDSIDE: f64 = 2.0;
/// ...within the first of these many metres of a runway's centreline (the aerodrome: its
/// terminals, car parks and access roads), fading to their class's by the second.
pub const LANDSIDE_M: [f64; 2] = [1400.0, 2200.0];

/// How much busier than its class a road of `class` (`link`) is `d_m` metres from the nearest
/// runway's centreline ([`LANDSIDE`]).
pub fn landside(class: RoadClass, link: bool, d_m: f64) -> f64 {
    if link || !matches!(class, RoadClass::Primary | RoadClass::Secondary | RoadClass::Tertiary) {
        return 1.0;
    }
    let t = ((LANDSIDE_M[1] - d_m) / (LANDSIDE_M[1] - LANDSIDE_M[0])).clamp(0.0, 1.0);
    1.0 + (LANDSIDE - 1.0) * t * t * (3.0 - 2.0 * t)
}

/// How much busier than its class a side street or tertiary road is in a place as built up as
/// `built` (`street_lights::Density::at`: 1 a lit suburb): quieter in the country, busier in town.
pub fn urban(class: RoadClass, built: f64) -> f64 {
    match class {
        RoadClass::Minor => (0.3 + 1.2 * built).clamp(0.5, 4.0),
        RoadClass::Tertiary => (0.5 + 0.6 * built).clamp(0.7, 2.2),
        _ => 1.0,
    }
}

/// How much busier than its class a lane of `class` (`link`) is: the airport's ([`landside`],
/// `d_m` from the nearest runway), the town's ([`urban`], `built`) and its road's lanes'
/// ([`thinning`], `thin`), never denser than a motorway's.
pub fn busy(class: RoadClass, link: bool, d_m: f64, built: f64, thin: f64) -> f64 {
    let b = landside(class, link, d_m) * urban(class, built) * thin;
    let k = per_km(class, link);
    if k > 0.0 { b.min(per_km(RoadClass::Motorway, false) / k) } else { b }
}

/// How lit a road of `class` is where the place is as built up as `built` (1 where the street
/// lamps stand, `RoadClass::needs`; 0 where they do not), eased over a fifth either side.
pub fn lit(class: RoadClass, built: f64) -> f64 {
    let t = ((built / class.needs() - 0.8) / 0.4).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A runway's two ends, `[lat, lon]` degrees each.
pub type RunwayEnds = [[f64; 2]; 2];

/// `[lat, lon]` in `tile`'s metres (x east, y south from its north-west corner, `size_m` across).
pub fn tile_metres(tile: TileIndex, size_m: f64, [lat, lon]: [f64; 2]) -> [f64; 2] {
    use std::f64::consts::PI;
    let n = 2f64.powi(tile.z as i32);
    let u = (lon + 180.0) / 360.0 * n - f64::from(tile.x);
    let phi = lat.clamp(-85.06, 85.06).to_radians();
    let v = (1.0 - (phi.tan() + 1.0 / phi.cos()).ln() / PI) / 2.0 * n - f64::from(tile.y);
    [u * size_m, v * size_m]
}

/// The runways' centrelines in `tile`'s metres that come within [`LANDSIDE_M`]'s reach of it.
fn runways_near(tile: TileIndex, size_m: f64, runways: &[RunwayEnds]) -> Vec<[[f64; 2]; 2]> {
    let reach = LANDSIDE_M[1];
    runways
        .iter()
        .map(|r| r.map(|end| tile_metres(tile, size_m, end)))
        .filter(|[a, b]| {
            let (lo, hi) = ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]);
            hi[0] > -reach && hi[1] > -reach && lo[0] < size_m + reach && lo[1] < size_m + reach
        })
        .collect()
}

/// Whether any of `runways` comes near enough `tile` to make its roads busier ([`landside`]).
pub fn runways_reach(tile: TileIndex, runways: &[RunwayEnds]) -> bool {
    !runways_near(tile, bridges::metres_per_unit(tile), runways).is_empty()
}

/// How far `p` is from the nearest of `runways` (centrelines in the tile's metres), metres.
fn runway_distance(runways: &[[[f64; 2]; 2]], p: [f64; 2]) -> f64 {
    runways.iter().filter_map(|r| street_lights::distance_to(r, p)).fold(f64::INFINITY, f64::min)
}

/// A service road shorter than this carries no traffic (a driveway, a car park's aisle, a yard).
pub const SERVICE_MIN_M: f64 = 60.0;
/// A road's end within this of another road's line meets it.
const MEET_M: f64 = 1.5;

/// Whether `roads`' road `i` is a dead end: an end within the tile (not where it runs over its
/// edge) that meets no other road a vehicle drives on.
fn dead_end(roads: &TileRoads, i: usize, size_m: f64) -> bool {
    let road = &roads.roads[i];
    let ends = [road.points[0], road.points[road.points.len() - 1]];
    ends.iter().any(|&e| {
        let inside = e[0] > MEET_M && e[1] > MEET_M && e[0] < size_m - MEET_M && e[1] < size_m - MEET_M;
        inside
            && !roads.roads.iter().enumerate().any(|(j, other)| {
                j != i
                    && other.class != RoadClass::Pedestrian
                    && other.points.iter().any(|q| (q[0] - e[0]).abs() < 400.0 && (q[1] - e[1]).abs() < 400.0)
                    && street_lights::distance_to(&other.points, e).is_some_and(|d| d < MEET_M)
            })
    })
}

/// The point half way along `points`.
fn halfway(points: &[[f64; 2]]) -> [f64; 2] {
    let total: f64 = points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
    let mut left = 0.5 * total;
    for w in points.windows(2) {
        let len = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        if len >= left && len > 0.0 {
            let t = left / len;
            return [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t];
        }
        left -= len;
    }
    points[points.len() / 2]
}

/// Whether `p` is in a car park (inside an odd number of `roads`' parking rings).
fn in_car_park(roads: &TileRoads, p: [f64; 2]) -> bool {
    roads.parking.iter().filter(|r| r.len() >= 3 && street_lights::contains(r, p)).count() % 2 == 1
}

/// The points of `road` no more than [`LANE_STEP_M`] apart, each `height(d)` up at `d` metres
/// along it.
fn dense(points: &[[f64; 2]], height: impl Fn(f64, f64) -> f64) -> Vec<[f64; 3]> {
    let total: f64 = points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
    let mut out = Vec::with_capacity(points.len() + (total / LANE_STEP_M) as usize + 1);
    let mut along = 0.0;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if len <= 1e-9 {
            continue;
        }
        let n = (len / LANE_STEP_M).ceil().max(1.0) as usize;
        for k in 0..n {
            let t = k as f64 / n as f64;
            let d = along + t * len;
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, height(d, total)]);
        }
        along += len;
    }
    if let Some(&last) = points.last()
        && !out.is_empty()
    {
        out.push([last[0], last[1], height(total, total)]);
    }
    out
}

/// The strands of a tile's roads that carry traffic: no pedestrian streets, no service roads
/// airside, in a car park or ending nowhere (Streets GL's service roads are driveways and car
/// parks' aisles as often as roads); from a coarse tile (`main_only`) tertiary roads and up.
pub fn strands(roads: &TileRoads, size_m: f64, main_only: bool) -> Vec<Strand> {
    let airside = Airside::new(roads);
    let decks = street_lights::deck_reaches(roads, size_m);
    let mut out = Vec::new();
    for (i, road) in roads.roads.iter().enumerate() {
        let class = road.class;
        if class == RoadClass::Pedestrian || road.points.len() < 2 || (main_only && class > RoadClass::Tertiary) {
            continue;
        }
        let mid = road.points[road.points.len() / 2];
        if [road.points[0], mid, road.points[road.points.len() - 1]].iter().any(|&p| airside.at(p, class)) {
            continue;
        }
        if class == RoadClass::Service && (in_car_park(roads, halfway(&road.points)) || dead_end(roads, i, size_m)) {
            continue;
        }
        let mut points = dense(&road.points, |d, total| road.height(decks[i], d, total));
        if points.len() < 2 {
            continue;
        }
        let mut lanes = per_way(class, road.oneway, &road.lanes);
        if road.oneway && road.lanes.reversed {
            points.reverse();
        }
        if !road.oneway && lanes.1 == 0 {
            lanes.1 = 1;
        }
        let link = road.lanes.link;
        out.push(Strand { class, link, oneway: road.oneway, lanes, thin: thinning(class, road.oneway, link, lanes), points });
    }
    out
}

/// The way out of a strand's end (`end` 0: its start, 1: its finish), a unit vector.
fn out_of(s: &Strand, end: usize) -> [f64; 2] {
    let p = &s.points;
    let (a, b) = if end == 0 { (p[1], p[0]) } else { (p[p.len() - 2], p[p.len() - 1]) };
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l = dx.hypot(dy).max(1e-12);
    [dx / l, dy / l]
}

/// Strands joined end to end where one runs on straight into the next: the same class, link,
/// way and lanes (a one-way strand's finish into another's start; a two-way strand either way
/// round, turned to fit), turning less than [`JOIN_COS`] allows; at a node where several could
/// join, the straightest pairs first. A ring stays cut where it started.
pub fn chain(strands: Vec<Strand>) -> Vec<Strand> {
    let key = |p: [f64; 3]| ((p[0] / NODE_M).round() as i64, (p[1] / NODE_M).round() as i64);
    let mut nodes: HashMap<(i64, i64), Vec<(usize, usize)>> = HashMap::new();
    for (i, s) in strands.iter().enumerate() {
        nodes.entry(key(s.points[0])).or_default().push((i, 0));
        nodes.entry(key(s.points[s.points.len() - 1])).or_default().push((i, 1));
    }
    let same = |a: &Strand, b: &Strand| a.class == b.class && a.link == b.link && a.oneway == b.oneway;
    // the pairs that may join, straightest first
    // (how straight, and the two ends: a strand and which of its ends)
    type End = (usize, usize);
    let mut pairs: Vec<(f64, End, End)> = Vec::new();
    let mut keys: Vec<_> = nodes.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        let ends = &nodes[&k];
        for (x, &(a, ea)) in ends.iter().enumerate() {
            for &(b, eb) in &ends[x + 1..] {
                if a == b || !same(&strands[a], &strands[b]) {
                    continue;
                }
                let (sa, sb) = (&strands[a], &strands[b]);
                let fits = if sa.oneway {
                    ea != eb && sa.lanes.0 == sb.lanes.0
                } else if ea == eb {
                    sa.lanes == (sb.lanes.1, sb.lanes.0)
                } else {
                    sa.lanes == sb.lanes
                };
                if !fits {
                    continue;
                }
                let (oa, ob) = (out_of(sa, ea), out_of(sb, eb));
                let straight = -(oa[0] * ob[0] + oa[1] * ob[1]);
                if straight >= JOIN_COS {
                    pairs.push((straight, (a, ea), (b, eb)));
                }
            }
        }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    // each end joined once
    let mut link: Vec<[Option<(usize, usize)>; 2]> = vec![[None, None]; strands.len()];
    for (_, (a, ea), (b, eb)) in pairs {
        if link[a][ea].is_none() && link[b][eb].is_none() {
            link[a][ea] = Some((b, eb));
            link[b][eb] = Some((a, ea));
        }
    }
    let mut used = vec![false; strands.len()];
    let mut out = Vec::new();
    for start in 0..strands.len() {
        if used[start] {
            continue;
        }
        // walk back to the chain's first strand (or round a ring to where it started)
        let (mut first, mut entry) = (start, 0usize);
        let mut seen = vec![start];
        while let Some((prev, pe)) = link[first][entry] {
            if used[prev] || seen.contains(&prev) {
                break;
            }
            seen.push(prev);
            first = prev;
            // (entered the previous strand by its end `pe`: it is walked from its other end)
            entry = 1 - pe;
        }
        // then forward: each strand walked from its end `entry`
        let mut s = strands[first].clone();
        if entry == 1 {
            s.points.reverse();
            s.lanes = (s.lanes.1, s.lanes.0);
        }
        used[first] = true;
        let (mut at, mut exit) = (first, 1 - entry);
        while let Some((next, ne)) = link[at][exit] {
            if used[next] {
                break;
            }
            used[next] = true;
            let mut pts = strands[next].points.clone();
            if ne == 1 {
                pts.reverse();
            }
            s.points.extend(pts.into_iter().skip(1));
            at = next;
            exit = 1 - ne;
        }
        out.push(s);
    }
    out
}

/// `points` cut to the square `0..size` (each piece in it kept, the cut ends on its edge).
pub fn clip(points: &[[f64; 3]], size: f64) -> Vec<Vec<[f64; 3]>> {
    let inside = |p: [f64; 3]| p[0] >= 0.0 && p[1] >= 0.0 && p[0] <= size && p[1] <= size;
    let mut out = Vec::new();
    let mut run: Vec<[f64; 3]> = Vec::new();
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        // Liang–Barsky
        let d = [b[0] - a[0], b[1] - a[1]];
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        let mut keep = true;
        for (p, q) in [(-d[0], a[0]), (d[0], size - a[0]), (-d[1], a[1]), (d[1], size - a[1])] {
            if p.abs() < 1e-12 {
                if q < 0.0 {
                    keep = false;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
            }
        }
        if !keep || t0 > t1 {
            if run.len() >= 2 {
                out.push(std::mem::take(&mut run));
            }
            run.clear();
            continue;
        }
        let at = |t: f64| [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + (b[2] - a[2]) * t];
        if run.is_empty() || t0 > 0.0 {
            if run.len() >= 2 {
                out.push(std::mem::take(&mut run));
            }
            run.clear();
            run.push(at(t0));
        }
        run.push(at(t1));
        if t1 < 1.0 || !inside(b) {
            if run.len() >= 2 {
                out.push(std::mem::take(&mut run));
            }
            run.clear();
        }
    }
    if run.len() >= 2 {
        out.push(run);
    }
    out
}

/// `points` moved `by` metres to the right of their way (y south: the right of a way east is
/// south), mitred at each bend (no more than twice as far).
pub fn offset(points: &[[f64; 3]], by: f64) -> Vec<[f64; 3]> {
    let n = points.len();
    let dir = |i: usize| {
        let (a, b) = (points[i], points[i + 1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = dx.hypot(dy).max(1e-12);
        [dx / l, dy / l]
    };
    (0..n)
        .map(|i| {
            let d = if i == 0 {
                dir(0)
            } else if i == n - 1 {
                dir(n - 2)
            } else {
                let (a, b) = (dir(i - 1), dir(i));
                let s = [a[0] + b[0], a[1] + b[1]];
                let l = s[0].hypot(s[1]);
                if l < 1e-6 { b } else { [s[0] / l, s[1] / l] }
            };
            // (the mitre: as far as the bend needs, at most twice)
            let k = if i == 0 || i == n - 1 {
                1.0
            } else {
                let b = dir(i);
                (1.0 / (d[0] * b[0] + d[1] * b[1]).max(0.5)).min(2.0)
            };
            let right = [-d[1], d[0]];
            [points[i][0] + right[0] * by * k, points[i][1] + right[1] * by * k, points[i][2]]
        })
        .collect()
}

/// `points` resampled every [`LANE_STEP_M`] from their start (the remainder short of a step left
/// off).
pub fn resample(points: &[[f64; 3]]) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    let Some(&first) = points.first() else { return out };
    out.push(first);
    let mut next = LANE_STEP_M;
    let mut along = 0.0;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if len <= 1e-12 {
            continue;
        }
        while next <= along + len + 1e-9 {
            let t = ((next - along) / len).clamp(0.0, 1.0);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]);
            next += LANE_STEP_M;
        }
        along += len;
    }
    out
}

/// A lane: its points every [`LANE_STEP_M`] metres the way it is driven, and its road's class.
#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub class: RoadClass,
    pub link: bool,
    /// Its place from the slow side (0) to the fast side, 0 to 1.
    pub fast: f64,
    /// How much busier than its class it is ([`busy`]; its strand's [`Strand::thin`] as laid
    /// out).
    pub busy: f64,
    /// The speed its vehicles keep about, m/s.
    pub mps: f64,
    pub points: Vec<[f64; 3]>,
}

impl Lane {
    pub fn length_m(&self) -> f64 {
        (self.points.len().saturating_sub(1)) as f64 * LANE_STEP_M
    }
}

/// The lanes of a strand on the left (`left`) or on the right.
pub fn lanes_of(s: &Strand, left: bool) -> Vec<Lane> {
    let w = lane_width_m(s.class);
    let side = if left { -1.0 } else { 1.0 };
    let mut out = Vec::new();
    let mut add = |points: Vec<[f64; 3]>, by: f64, fast: f64| {
        let points = resample(&offset(&points, by));
        if points.len() >= 2 {
            out.push(Lane { class: s.class, link: s.link, fast, busy: s.thin, mps: speed_mps(s.class, s.link), points });
        }
    };
    if s.oneway {
        let n = s.lanes.0.max(1);
        for i in 0..n {
            // (lane 0 the leftmost seen along the way: the fast one where traffic keeps right)
            let by = (f64::from(i) - 0.5 * f64::from(n - 1)) * w;
            let rank = if n == 1 { 0.0 } else { f64::from(i) / f64::from(n - 1) };
            add(s.points.clone(), by, if left { rank } else { 1.0 - rank });
        }
        return out;
    }
    let (f, b) = s.lanes;
    for i in 0..f {
        let rank = if f == 1 { 0.0 } else { 1.0 - f64::from(i) / f64::from(f - 1) };
        add(s.points.clone(), side * (f64::from(i) + 0.5) * w, rank);
    }
    let back: Vec<[f64; 3]> = s.points.iter().rev().copied().collect();
    for i in 0..b {
        let rank = if b == 1 { 0.0 } else { 1.0 - f64::from(i) / f64::from(b - 1) };
        add(back.clone(), side * (f64::from(i) + 0.5) * w, rank);
    }
    out
}

/// A tile's traffic from its roads (its index for the seeds, its size in metres; `left` where
/// traffic keeps left; `main_only` for a coarse tile; the `runways` of the airports the app knows
/// of, for their access roads, [`landside`]; the vehicles a day and speed limits `known`).
pub fn place(tile: TileIndex, size_m: f64, roads: &TileRoads, left: bool, main_only: bool, runways: &[RunwayEnds], known: &RoadWidths) -> TileTraffic {
    let seed = [u64::from(tile.x), u64::from(tile.y), u64::from(tile.z)];
    let density = Density::new(roads, size_m);
    let runways = runways_near(tile, size_m, runways);
    let mut texels: Vec<[f32; 4]> = Vec::new();
    let mut by_kind: [Vec<Car>; 5] = Default::default();
    let mut lanes = 0usize;
    let pieces = chain(strands(roads, size_m, main_only));
    let most = (LANE_ROW * MAX_LANE_ROWS) as usize;
    for (ci, strand) in pieces.iter().enumerate() {
        // (a service road's chain too short to be more than a driveway or an aisle)
        if strand.class == RoadClass::Service && polyline_m(&strand.points) < SERVICE_MIN_M {
            continue;
        }
        for (pi, points) in clip(&strand.points, size_m).into_iter().enumerate() {
            let s = Strand { points, ..strand.clone() };
            let (per_day, limit) = driven(tile, size_m, &s.points, known);
            let mps = limit.unwrap_or_else(|| speed_mps(s.class, s.link));
            let density_known = per_day.map(|n| counted(n, u32::from(s.lanes.0) + if s.oneway { 0 } else { u32::from(s.lanes.1) }, mps));
            for (li, mut lane) in lanes_of(&s, left).into_iter().enumerate() {
                let length = lane.length_m();
                if length < MIN_LANE_M || texels.len() + lane.points.len() > most {
                    continue;
                }
                let mid = lane.points[lane.points.len() / 2];
                let mid = [mid[0], mid[1]];
                lane.busy = busy(lane.class, lane.link, runway_distance(&runways, mid), density.at(mid), s.thin);
                lane.mps = mps;
                if let Some(k) = density_known {
                    lane.busy = k / per_km(lane.class, lane.link);
                }
                let lane_seed = [seed[0], seed[1], seed[2], ci as u64, pi as u64, li as u64];
                let r = |k: u64| unit(&[lane_seed[0], lane_seed[1], lane_seed[2], lane_seed[3], lane_seed[4], lane_seed[5], k]);
                let start = texels.len() as u32;
                let count = lane.points.len() as u32;
                let cars = cars_of(&lane, r);
                if cars.is_empty() {
                    continue;
                }
                lanes += 1;
                let class = lane.class;
                texels.extend(lane.points.iter().map(|p| [(p[0] / size_m) as f32, (p[1] / size_m) as f32, p[2] as f32, lit(class, density.at([p[0], p[1]])) as f32]));
                let spacing = spacing_code(length / cars.len() as f64) << 3;
                for (phase, laps, kind, size, colour, rank) in cars {
                    let size = [
                        (size[0] * 10.0).round().clamp(1.0, 255.0) as u8,
                        (size[1] * 50.0).round().clamp(1.0, 255.0) as u8,
                        (size[2] * 50.0).round().clamp(1.0, 255.0) as u8,
                        kind as u8 | spacing,
                    ];
                    by_kind[kind as usize].push(Car { lane: [start, count], motion: [phase as f32, laps as f32], colour: [colour[0], colour[1], colour[2], rank], size });
                }
            }
        }
    }
    let mut kinds = [0u32; 6];
    let mut cars = Vec::with_capacity(by_kind.iter().map(Vec::len).sum());
    for (k, list) in by_kind.into_iter().enumerate() {
        cars.extend(list);
        kinds[k + 1] = cars.len() as u32;
    }
    TileTraffic { texels, cars, kinds, lanes, water: false }
}

/// The vehicles a day and the speed (m/s) `known` halfway along a road's `points` (metres in its tile).
fn driven(tile: TileIndex, size_m: f64, points: &[[f64; 3]], known: &RoadWidths) -> (Option<u32>, Option<f64>) {
    if known.version() == 0 || points.len() < 2 {
        return (None, None);
    }
    let i = (points.len() / 2).max(1);
    let (a, b) = (points[i - 1], points[i]);
    let n = 2f64.powi(tile.z as i32);
    let p = road_widths::lon_lat((tile.x, tile.y), n, (a[0] + b[0]) / 2.0 / size_m, (a[1] + b[1]) / 2.0 / size_m);
    let heading = (b[0] - a[0]).atan2(a[1] - b[1]).to_degrees();
    (
        known.stretch_where(p, heading, MATCH_M, |s| s.per_day > 0).map(|s| s.per_day),
        known.stretch_where(p, heading, MATCH_M, |s| s.kmh > 0).map(|s| f64::from(s.kmh) / 3.6),
    )
}

/// The length of `points` along the ground, metres.
fn polyline_m(points: &[[f64; 3]]) -> f64 {
    points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

/// The vehicles of a lane, `r(k)` its random numbers: each one's place along it (a share), its
/// laps an hour, kind, size, colour and rank.
#[allow(clippy::type_complexity)]
fn cars_of(lane: &Lane, r: impl Fn(u64) -> f64) -> Vec<(f64, f64, VehicleKind, [f64; 3], [u8; 3], u8)> {
    let length = lane.length_m();
    let expected = length / 1000.0 * per_km(lane.class, lane.link) * lane.busy;
    let n = (expected + r(0)).floor() as usize;
    if n == 0 {
        return Vec::new();
    }
    // the lane's speed: the class's, the fast side quicker, each lane a little off
    let speed = lane.mps * (0.9 + 0.12 * lane.fast) * (0.95 + 0.08 * r(1));
    let laps = laps(speed, length);
    let gap = length / n as f64;
    let mut out: Vec<(f64, f64, VehicleKind, [f64; 3], [u8; 3], u8)> = Vec::with_capacity(n);
    let mut last: Option<(f64, f64)> = None;
    for i in 0..n {
        let k = 10 + 8 * i as u64;
        let kind = kind_of(lane.class, r(k));
        let size = kind.size_m(r(k + 1));
        let at = (i as f64 + 0.5 + 0.6 * (r(k + 2) - 0.5)) * gap;
        // (no closer to the one ahead than their lengths and a gap)
        if let Some((prev, prev_len)) = last
            && at - prev < 0.5 * (prev_len + size[0]) + MIN_GAP_M
        {
            continue;
        }
        let colour = match kind {
            // (buses and trucks' cabs lighter, the palette's darker colours rarer)
            VehicleKind::Bus | VehicleKind::Truck => colour_of(0.6 * r(k + 3)),
            _ => colour_of(r(k + 3)),
        };
        let rank = (r(k + 4) * 255.0).round() as u8;
        out.push((at / length, laps, kind, size, colour, rank));
        last = Some((at, size[0]));
    }
    // (the first and the last a lap apart too)
    if out.len() >= 2 {
        let (first, last) = (out[0], out[out.len() - 1]);
        if (first.0 + 1.0 - last.0) * length < 0.5 * (first.3[0] + last.3[0]) + MIN_GAP_M {
            out.pop();
        }
    }
    out
}

/// A tile's traffic from its bytes: Streets GL's (`sgl`: every street) or OpenMapTiles' (the main
/// roads), with the `runways` the app knows of and the traffic `known`; none below
/// [`MIN_TILE_ZOOM`].
pub fn decode(tile: TileIndex, bytes: &[u8], sgl: bool, runways: &[RunwayEnds], known: &RoadWidths) -> TileTraffic {
    if tile.z < MIN_TILE_ZOOM {
        return TileTraffic::default();
    }
    let size_m = bridges::metres_per_unit(tile);
    let roads = if sgl { street_lights::read_sgl(tile, bytes, size_m) } else { street_lights::read_omt(bytes, size_m) };
    let [lat, lon] = centre(tile);
    place(tile, size_m, &roads, drives_left(lat, lon), !sgl, runways, known)
}

/// A tile's middle, `[lat, lon]` degrees.
pub fn centre(tile: TileIndex) -> [f64; 2] {
    use std::f64::consts::PI;
    let n = 2f64.powi(tile.z as i32);
    let (u, v) = ((f64::from(tile.x) + 0.5) / n, (f64::from(tile.y) + 0.5) / n);
    [(PI * (1.0 - 2.0 * v)).sinh().atan().to_degrees(), 360.0 * u - 180.0]
}

/// `lib/traffic.wgsl` in f64: where a vehicle is at a time.
pub mod twin {
    use super::{Car, FADE_M, LANE_STEP_M, WRAP_S};

    /// How far along its lane `car` is at the GPU clock's `seconds` (wrapped at [`WRAP_S`]),
    /// metres.
    pub fn along(car: &Car, seconds: f64) -> f64 {
        let length = f64::from(car.lane[1] - 1) * LANE_STEP_M;
        let u = f64::from(car.motion[0]) + f64::from(car.motion[1]) * seconds / WRAP_S;
        u.rem_euclid(1.0) * length
    }

    /// How much of a vehicle `s` metres along a lane `length` long shows: it grows in over
    /// [`FADE_M`] at the start and shrinks away over it at the end.
    pub fn fade(s: f64, length: f64) -> f64 {
        let step = |x: f64| {
            let t = (x / FADE_M).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        step(s) * step(length - s)
    }

    /// Whether a vehicle of `rank` (0 to 1) drives when the hour's share is `share`, how much
    /// (over a 25th of the ranks, so they come and go one by one).
    pub fn shown(rank: f64, share: f64) -> f64 {
        ((share - rank) / super::RANK_FADE).clamp(0.0, 1.0)
    }

    /// The place (texels' units: u, v, metres up) and way (u, v, a unit vector) of a vehicle `s`
    /// metres along the lane `texels`.
    pub fn place(texels: &[[f32; 4]], s: f64) -> ([f64; 3], [f64; 2]) {
        let n = texels.len();
        let k = (s / LANE_STEP_M).max(0.0);
        let i = (k.floor() as usize).min(n - 2);
        let f = k - i as f64;
        let t = |j: usize| texels[j.min(n - 1)].map(f64::from);
        let (a, b) = (t(i), t(i + 1));
        let at = [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f];
        // (the way between the texels round it, blended along, so it turns smoothly)
        let dir = |p: usize, q: usize| {
            let (p, q) = (t(p), t(q));
            [q[0] - p[0], q[1] - p[1]]
        };
        let d0 = dir(i.saturating_sub(1), i + 1);
        let d1 = dir(i, i + 2);
        let d = [d0[0] + (d1[0] - d0[0]) * f, d0[1] + (d1[1] - d0[1]) * f];
        let l = d[0].hypot(d[1]).max(1e-12);
        (at, [d[0] / l, d[1] / l])
    }
}

/// A vehicle comes and goes over this much of the ranks as the hour's share passes its own.
pub const RANK_FADE: f64 = 0.04;

/// What part of a vehicle a mesh's vertex is (the shader's materials).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Part {
    Paint = 0,
    Glass = 1,
    Tyre = 2,
    HeadLamp = 3,
    TailLamp = 4,
    /// A truck's box.
    Cargo = 5,
    /// Bumpers, grilles, trim.
    Trim = 6,
}

/// A vehicle mesh's vertex: a unit box's place (x forward, y left, from −½ to ½; z up from 0 to
/// 1), its normal in that box (as it is scaled to the vehicle: `normalize(n / size)`), its part.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct MeshVertex {
    pub position: [f32; 3],
    pub normal: [i8; 4],
    pub part: [u8; 4],
}

/// A tapered box: its bottom from x0 to x1 (metres forward), y ±w, at z, and its top so.
#[derive(Debug, Clone, Copy)]
struct Taper {
    bottom: [f64; 4],
    top: [f64; 4],
}

/// The faces of a tapered box that show: top, front, back and the sides (each a part).
struct Faces {
    top: Part,
    front: Part,
    back: Part,
    sides: Part,
}

/// A mesh being made, in metres, for a vehicle of `size` (the unit box's).
struct Maker {
    size: [f64; 3],
    vertices: Vec<MeshVertex>,
    indices: Vec<u16>,
}

impl Maker {
    /// A flat quad `a b c d` (anticlockwise seen from outside).
    fn quad(&mut self, q: [[f64; 3]; 4], part: Part) {
        let e1 = [q[1][0] - q[0][0], q[1][1] - q[0][1], q[1][2] - q[0][2]];
        let e2 = [q[3][0] - q[0][0], q[3][1] - q[0][1], q[3][2] - q[0][2]];
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        // (the unit box's normal: n · size, normalised)
        let m = [n[0] * self.size[0], n[1] * self.size[1], n[2] * self.size[2]];
        let l = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt().max(1e-12);
        let normal = [(m[0] / l * 127.0).round() as i8, (m[1] / l * 127.0).round() as i8, (m[2] / l * 127.0).round() as i8, 0];
        let base = self.vertices.len() as u16;
        for p in q {
            self.vertices.push(MeshVertex {
                position: [(p[0] / self.size[0]) as f32, (p[1] / self.size[1]) as f32, (p[2] / self.size[2]) as f32],
                normal,
                part: [part as u8, 0, 0, 0],
            });
        }
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn taper(&mut self, t: Taper, f: Faces) {
        let [bx0, bx1, bw, bz] = t.bottom;
        let [tx0, tx1, tw, tz] = t.top;
        // corners: bottom back right, bottom front right, bottom front left, bottom back left; top so
        let b = [[bx0, -bw, bz], [bx1, -bw, bz], [bx1, bw, bz], [bx0, bw, bz]];
        let u = [[tx0, -tw, tz], [tx1, -tw, tz], [tx1, tw, tz], [tx0, tw, tz]];
        self.quad([u[0], u[1], u[2], u[3]], f.top);
        self.quad([b[1], b[2], u[2], u[1]], f.front);
        self.quad([b[3], b[0], u[0], u[3]], f.back);
        self.quad([b[0], b[1], u[1], u[0]], f.sides);
        self.quad([b[2], b[3], u[3], u[2]], f.sides);
    }

    /// A box from `x` to `x + dx`... as a taper with straight sides.
    fn cuboid(&mut self, [x0, x1]: [f64; 2], w: f64, [z0, z1]: [f64; 2], f: Faces) {
        self.taper(Taper { bottom: [x0, x1, w, z0], top: [x0, x1, w, z1] }, f);
    }

    /// A pair of lamps (or trim) on the front (`front`) or back face at x, y from `y0` to `y1`
    /// either side, z from `z0` to `z1`.
    fn pair(&mut self, x: f64, front: bool, [y0, y1]: [f64; 2], [z0, z1]: [f64; 2], part: Part) {
        for side in [-1.0, 1.0] {
            let (ya, yb) = if side > 0.0 { (y0, y1) } else { (-y1, -y0) };
            if front {
                self.quad([[x, ya, z0], [x, yb, z0], [x, yb, z1], [x, ya, z1]], part);
            } else {
                self.quad([[x, yb, z0], [x, ya, z0], [x, ya, z1], [x, yb, z1]], part);
            }
        }
    }

    /// The wheels of an axle at `x`: a dark box across the vehicle's width, a little wider.
    fn axle(&mut self, x: f64, r: f64, w: f64) {
        self.cuboid([x - r, x + r], w, [0.0, 2.0 * r], Faces { top: Part::Tyre, front: Part::Tyre, back: Part::Tyre, sides: Part::Tyre });
    }
}

/// The mesh of a vehicle of `kind`: vertices of a unit box and their triangles' indices.
pub fn mesh(kind: VehicleKind) -> (Vec<MeshVertex>, Vec<u16>) {
    use Part::*;
    let size = kind.reference_m();
    let [l, w, h] = size;
    let (hl, hw) = (0.5 * l, 0.5 * w);
    let mut m = Maker { size, vertices: Vec::new(), indices: Vec::new() };
    let paint = |sides: Part| Faces { top: Paint, front: Paint, back: Paint, sides };
    match kind {
        VehicleKind::Sedan | VehicleKind::Suv => {
            let suv = kind == VehicleKind::Suv;
            let (clear, belt) = if suv { (0.36, 0.98) } else { (0.28, 0.8) };
            // the body: its nose and tail sloped in a little
            m.taper(Taper { bottom: [-hl, hl, hw, clear], top: [-hl + 0.12, hl - 0.22, hw - 0.02, belt] }, paint(Paint));
            // the cabin: windscreen, rear window and side windows round a painted roof
            let (back, front, top_back, top_front) = if suv { (-hl + 0.25, 0.75, -hl + 0.3, 0.05) } else { (-hl + 0.75, 0.95, -0.95, 0.32) };
            m.taper(
                Taper { bottom: [back, front, hw - 0.05, belt], top: [top_back, top_front, hw - 0.2, h] },
                Faces { top: Paint, front: Glass, back: Glass, sides: Glass },
            );
            let lamp = belt - 0.2;
            m.pair(hl - 0.22 + 0.21 * 0.12 + 0.012, true, [hw - 0.5, hw - 0.1], [lamp - 0.06, lamp + 0.08], HeadLamp);
            m.pair(-hl + 0.12 * 0.5 - 0.012, false, [hw - 0.45, hw - 0.08], [lamp - 0.02, lamp + 0.12], TailLamp);
            m.pair(hl + 0.012, true, [0.0, hw - 0.05], [clear, clear + 0.16], Trim);
            m.pair(-hl - 0.012, false, [0.0, hw - 0.05], [clear, clear + 0.16], Trim);
            let r = if suv { 0.36 } else { 0.32 };
            m.axle(hl - 0.95, r, hw + 0.01);
            m.axle(-hl + 0.95, r, hw + 0.01);
        }
        VehicleKind::Van => {
            m.taper(Taper { bottom: [-hl, hl, hw, 0.35], top: [-hl, hl - 0.35, hw, 1.05] }, paint(Paint));
            // the cab's glass up front, the load space's painted sides behind it
            m.taper(Taper { bottom: [hl - 1.45, hl - 0.35, hw - 0.02, 1.05], top: [hl - 1.45, hl - 0.95, hw - 0.06, h] }, Faces { top: Paint, front: Glass, back: Paint, sides: Glass });
            m.cuboid([-hl, hl - 1.45], hw - 0.02, [1.05, h], paint(Paint));
            m.pair(hl - 0.35 * 0.25 + 0.012, true, [hw - 0.45, hw - 0.1], [0.78, 0.92], HeadLamp);
            m.pair(-hl - 0.012, false, [hw - 0.25, hw - 0.05], [0.7, 1.1], TailLamp);
            m.pair(hl + 0.012, true, [0.0, hw - 0.05], [0.35, 0.55], Trim);
            m.axle(hl - 0.9, 0.34, hw + 0.01);
            m.axle(-hl + 0.95, 0.34, hw + 0.01);
        }
        VehicleKind::Truck => {
            let cab = 2.1;
            // the chassis, the cab (glass up front) and the box behind it
            m.cuboid([-hl, hl], hw - 0.15, [0.45, 1.05], Faces { top: Trim, front: Trim, back: Trim, sides: Trim });
            m.cuboid([hl - cab, hl], hw, [1.05, 1.9], paint(Paint));
            m.taper(Taper { bottom: [hl - cab, hl, hw, 1.9], top: [hl - cab, hl - 0.25, hw - 0.05, 2.95] }, Faces { top: Paint, front: Glass, back: Paint, sides: Paint });
            m.cuboid([-hl, hl - cab - 0.25], hw, [1.05, h], Faces { top: Cargo, front: Cargo, back: Cargo, sides: Cargo });
            m.pair(hl + 0.012, true, [hw - 0.5, hw - 0.12], [1.15, 1.32], HeadLamp);
            m.pair(-hl - 0.012, false, [hw - 0.35, hw - 0.08], [1.1, 1.3], TailLamp);
            m.axle(hl - 1.2, 0.5, hw - 0.02);
            m.axle(-hl + 1.8, 0.5, hw - 0.02);
            m.axle(-hl + 0.8, 0.5, hw - 0.02);
        }
        VehicleKind::Bus => {
            // painted below the windows and over them, a band of glass between
            m.cuboid([-hl, hl], hw, [0.35, 1.2], paint(Paint));
            m.cuboid([-hl, hl], hw, [1.2, 2.55], Faces { top: Paint, front: Glass, back: Glass, sides: Glass });
            m.cuboid([-hl + 0.05, hl - 0.05], hw - 0.02, [2.55, h], paint(Paint));
            m.pair(hl + 0.012, true, [hw - 0.45, hw - 0.1], [0.55, 0.75], HeadLamp);
            m.pair(-hl - 0.012, false, [hw - 0.3, hw - 0.08], [0.6, 1.1], TailLamp);
            m.axle(hl - 2.6, 0.5, hw - 0.02);
            m.axle(-hl + 3.0, 0.5, hw - 0.02);
        }
    }
    (m.vertices, m.indices)
}

/// The mesh of every vehicle too small on the screen for its shape to tell (a few pixels): a
/// painted body and a glazed cabin over it, two boxes of the unit box (20 triangles).
pub fn box_mesh() -> (Vec<MeshVertex>, Vec<u16>) {
    use Part::*;
    let mut m = Maker { size: [1.0; 3], vertices: Vec::new(), indices: Vec::new() };
    m.cuboid([-0.5, 0.5], 0.5, [0.1, 0.6], Faces { top: Paint, front: Paint, back: Paint, sides: Paint });
    m.cuboid([-0.3, 0.2], 0.42, [0.6, 1.0], Faces { top: Paint, front: Glass, back: Glass, sides: Glass });
    (m.vertices, m.indices)
}

/// Where a vehicle's lamps are on its unit box: the head lamps' middle (x forward, y either side,
/// z up) and the tail lamps'.
pub fn lamps(kind: VehicleKind) -> [[f64; 3]; 2] {
    let [l, w, h] = kind.reference_m();
    let (hl, hw) = (0.5 * l, 0.5 * w);
    let unit = |p: [f64; 3]| [p[0] / l, p[1] / w, p[2] / h];
    match kind {
        VehicleKind::Sedan => [unit([hl, hw - 0.3, 0.61]), unit([-hl, hw - 0.27, 0.65])],
        VehicleKind::Suv => [unit([hl, hw - 0.3, 0.79]), unit([-hl, hw - 0.27, 0.83])],
        VehicleKind::Van => [unit([hl, hw - 0.28, 0.85]), unit([-hl, hw - 0.15, 0.9])],
        VehicleKind::Truck => [unit([hl, hw - 0.31, 1.23]), unit([-hl, hw - 0.22, 1.2])],
        VehicleKind::Bus => [unit([hl, hw - 0.28, 0.65]), unit([-hl, hw - 0.19, 0.85])],
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::RoadPiece;

    use super::*;
    use crate::street_lights::Road;

    const SIZE: f64 = 600.0;

    fn road(class: RoadClass, points: &[[f64; 2]], oneway: bool) -> Road {
        Road { class, points: points.to_vec(), oneway, deck_m: 0.0, lanes: Lanes::default(), heights: Vec::new() }
    }

    fn tile_of(roads: Vec<Road>) -> TileRoads {
        TileRoads { roads, ..Default::default() }
    }

    const TILE: TileIndex = TileIndex { x: 36032, y: 19158, z: 16 };

    /// The busiest hour's vehicles a km a lane on a long straight road of each class come close to
    /// the class's density (in open country: no buildings, so the side streets and tertiary roads
    /// at their least, [`urban`]), every lane its way, the traffic the same every time.
    /// [`super::place`] where nothing is known of the traffic.
    fn place(tile: TileIndex, size_m: f64, roads: &TileRoads, left: bool, main_only: bool, runways: &[RunwayEnds]) -> TileTraffic {
        super::place(tile, size_m, roads, left, main_only, runways, &RoadWidths::default())
    }

    /// A road with a count and a limit: a day's vehicles over its hours, at that speed; one without
    /// is its class's.
    #[test]
    fn a_counted_road_has_as_many_cars_as_drive_there() {
        // 14 800 a day: 1 000 at the busiest hour, on two lanes at 100 km/h five a km each
        assert!((counted(14_800, 2, 100.0 / 3.6) - 5.0).abs() < 0.05);
        assert_eq!(counted(1_000_000, 1, 10.0), 60.0);
        let n = 2f64.powi(TILE.z as i32);
        let y = SIZE / 2.0;
        let at = |x: f64| road_widths::lon_lat((TILE.x, TILE.y), n, x, 0.5);
        let line = vec![at(0.0), at(1.0)];
        let mut known = RoadWidths::new();
        known.arrived(vec![RoadPiece { line: line.clone(), per_day: 500, ..Default::default() }, RoadPiece { line, kmh: 40, ..Default::default() }]);
        let points = [[0.0, y, 0.0], [SIZE, y, 0.0]];
        assert_eq!(driven(TILE, SIZE, &points, &known), (Some(500), Some(40.0 / 3.6)));
        assert_eq!(driven(TILE, SIZE, &[[0.0, 0.0, 0.0], [SIZE, 0.0, 0.0]], &known), (None, None));
        // an all but empty main road: far fewer than its class's
        let roads = tile_of(vec![road(RoadClass::Primary, &[[0.0, y], [SIZE, y]], false)]);
        let usual = place(TILE, SIZE, &roads, false, false, &[]).cars.len();
        let real = super::place(TILE, SIZE, &roads, false, false, &[], &known).cars.len();
        assert!(real < usual, "{real} of {usual}");
    }

    #[test]
    fn density_by_class_and_lane() {
        for class in [RoadClass::Motorway, RoadClass::Primary, RoadClass::Tertiary, RoadClass::Minor] {
            let mut total = 0usize;
            let mut lanes = 0usize;
            let mut km = 0.0;
            for row in 0..10 {
                let y = 30.0 + 55.0 * f64::from(row);
                let t = place(TILE, SIZE, &tile_of(vec![road(class, &[[0.0, y], [SIZE, y]], false)]), false, false, &[]);
                total += t.cars.len();
                lanes += t.lanes;
                km += 2.0 * f64::from(per_way(class, false, &Lanes::default()).0) * SIZE / 1000.0;
                assert_eq!(t, place(TILE, SIZE, &tile_of(vec![road(class, &[[0.0, y], [SIZE, y]], false)]), false, false, &[]));
            }
            let density = total as f64 / km;
            let aim = per_km(class, false) * urban(class, 0.0);
            eprintln!("{class:?}: {total} vehicles on {lanes} lanes, {density:.1} a km a lane (aim {aim})");
            assert!((density - aim).abs() < 0.3 * aim + 0.5, "{density}");
        }
        // no traffic on pedestrian streets; a coarse tile only on the main roads
        let walk = tile_of(vec![road(RoadClass::Pedestrian, &[[0.0, 300.0], [SIZE, 300.0]], false)]);
        assert!(place(TILE, SIZE, &walk, false, false, &[]).is_empty());
        let side = tile_of(vec![road(RoadClass::Minor, &[[0.0, 300.0], [SIZE, 300.0]], false); 20]);
        assert!(!place(TILE, SIZE, &side, false, false, &[]).is_empty());
        assert!(place(TILE, SIZE, &side, false, true, &[]).is_empty());
    }

    /// Side streets are busier in town than in the country; a lane is as lit as the street lamps
    /// make it (none in open country, full where they stand); a road of more lanes than its class's
    /// usual is no busier in all, down to half a lane's density; nothing is denser than a motorway.
    #[test]
    fn busy_by_place_and_lanes() {
        assert!(urban(RoadClass::Minor, 3.0) > 3.0 * urban(RoadClass::Minor, 0.0));
        assert_eq!(urban(RoadClass::Motorway, 3.0), 1.0);
        assert_eq!(lit(RoadClass::Minor, 0.0), 0.0);
        assert_eq!(lit(RoadClass::Minor, RoadClass::Minor.needs() * 1.25), 1.0);
        let n = 200;
        let houses: Vec<[f64; 2]> = (0..n * n).map(|k| [SIZE * f64::from(k % n) / f64::from(n), SIZE * f64::from(k / n) / f64::from(n)]).collect();
        let street = |y: f64| road(RoadClass::Minor, &[[0.0, y], [SIZE, y]], false);
        let town = TileRoads { roads: (0..10).map(|k| street(30.0 + 55.0 * f64::from(k))).collect(), buildings: houses, ..Default::default() };
        let per_lane_km = |t: &TileTraffic| t.cars.len() as f64 / (t.texels.len() as f64 * LANE_STEP_M / 1000.0);
        let in_town = place(TILE, SIZE, &town, false, false, &[]);
        // (a lone lane in the country: a few tiles' worth)
        let out: Vec<TileTraffic> = (0..10).map(|k| place(TileIndex { x: TILE.x + k, ..TILE }, SIZE, &tile_of(vec![street(300.0)]), false, false, &[])).collect();
        let country = out.iter().map(|t| t.cars.len()).sum::<usize>() as f64 / (out.iter().map(|t| t.texels.len()).sum::<usize>() as f64 * LANE_STEP_M / 1000.0);
        assert!(per_lane_km(&in_town) > 3.0 * country, "{} {country}", per_lane_km(&in_town));
        assert!(in_town.texels.iter().all(|t| t[3] == 1.0) && out.iter().all(|t| t.texels.iter().all(|t| t[3] == 0.0)));
        // (OpenFreeMap's three lanes a carriageway and Streets GL's six: the same flow)
        assert_eq!(per_way(RoadClass::Motorway, true, &Lanes::default()), (3, 0));
        assert_eq!(thinning(RoadClass::Motorway, true, false, (3, 0)), 1.0);
        assert_eq!(thinning(RoadClass::Motorway, true, false, (6, 0)), 0.5);
        assert_eq!(thinning(RoadClass::Motorway, true, false, (12, 0)), 0.5);
        assert_eq!(thinning(RoadClass::Minor, false, false, (1, 1)), 1.0);
        let carriageway = |lanes: u8| {
            let mut r = road(RoadClass::Motorway, &[[0.0, 300.0], [SIZE, 300.0]], true);
            r.lanes.total = lanes;
            (0..20).map(|k| place(TileIndex { x: TILE.x + k, ..TILE }, SIZE, &tile_of(vec![r.clone()]), false, false, &[]).cars.len()).sum::<usize>() as f64
        };
        let (three, six) = (carriageway(3), carriageway(6));
        assert!((six / three - 1.0).abs() < 0.15, "{three} {six}");
        assert!(busy(RoadClass::Primary, false, 0.0, 9.0, 1.0) * per_km(RoadClass::Primary, false) <= per_km(RoadClass::Motorway, false) + 1e-9);
    }

    /// `tile`'s metres `p` as `[lat, lon]` (the inverse of [`tile_metres`]).
    fn lat_lon(tile: TileIndex, size_m: f64, p: [f64; 2]) -> [f64; 2] {
        let n = 2f64.powi(tile.z as i32);
        let (u, v) = ((f64::from(tile.x) + p[0] / size_m) / n, (f64::from(tile.y) + p[1] / size_m) / n);
        [(std::f64::consts::PI * (1.0 - 2.0 * v)).sinh().atan().to_degrees(), 360.0 * u - 180.0]
    }

    /// An airport's access roads near its runways are busier than their class, up to
    /// [`LANDSIDE`], fading out past [`LANDSIDE_M`]; its motorways, side streets and service roads
    /// are not; the runways are the world's, so a road running over a tile's edge is as busy
    /// either side of it (whichever tile holds the aprons).
    #[test]
    fn an_airport_s_roads_are_busy() {
        assert_eq!(landside(RoadClass::Tertiary, false, 500.0), LANDSIDE);
        assert_eq!(landside(RoadClass::Tertiary, false, LANDSIDE_M[1]), 1.0);
        assert_eq!(landside(RoadClass::Tertiary, true, 0.0), 1.0);
        for class in [RoadClass::Motorway, RoadClass::Trunk, RoadClass::Minor, RoadClass::Service] {
            assert_eq!(landside(class, false, 0.0), 1.0, "{class:?}");
        }
        // two tiles side by side, ten tertiary roads running from one into the other over their
        // edge, a runway 600 m north of them; an apron in the west tile only
        let (west, east) = (TILE, TileIndex { x: TILE.x + 1, ..TILE });
        let size = bridges::metres_per_unit(TILE);
        let runway = [lat_lon(west, size, [size - 1000.0, -600.0]), lat_lon(west, size, [size + 1000.0, -600.0])];
        let rows = |dx: f64| (0..10).map(|k| road(RoadClass::Tertiary, &[[size - 300.0 + dx, 30.0 + 30.0 * f64::from(k)], [size + 300.0 + dx, 30.0 + 30.0 * f64::from(k)]], false)).collect::<Vec<_>>();
        let per_lane_km = |t: &TileTraffic| t.cars.len() as f64 / (t.texels.len() as f64 * LANE_STEP_M / 1000.0);
        let (mut w, mut e, mut plain) = (0.0, 0.0, 0.0);
        for seed in 0..12u32 {
            let shift = |t: TileIndex| TileIndex { y: t.y + 2 * seed, ..t };
            let (west, east) = (shift(west), shift(east));
            let runway = runway.map(|end| lat_lon(west, size, tile_metres(TILE, size, end)));
            let mut west_roads = tile_of(rows(0.0));
            west_roads.aprons.push(vec![[size - 200.0, 400.0], [size - 100.0, 400.0], [size - 100.0, 500.0], [size - 200.0, 500.0]]);
            w += per_lane_km(&place(west, size, &west_roads, false, false, &[runway]));
            e += per_lane_km(&place(east, size, &tile_of(rows(-size)), false, false, &[runway]));
            plain += per_lane_km(&place(west, size, &west_roads, false, false, &[]));
        }
        eprintln!("vehicles a lane-km: west {:.1}, east {:.1}, with no runway {:.1}", w / 12.0, e / 12.0, plain / 12.0);
        assert!((w / e - 1.0).abs() < 0.15, "{w} {e}");
        // (busier, as far as a motorway's density: the town's tertiary roads are near it already)
        let most = per_km(RoadClass::Motorway, false) / per_km(RoadClass::Tertiary, false);
        assert!(w > 1.15 * plain && w < 1.15 * most * plain, "{w} {plain}");
        assert_eq!(busy(RoadClass::Tertiary, false, 0.0, 0.0, 1.0), LANDSIDE * urban(RoadClass::Tertiary, 0.0));
        assert_eq!(busy(RoadClass::Tertiary, false, 0.0, 9.0, 1.0), most);
        // a motorway past the runway is not busier
        let motorway = tile_of(vec![road(RoadClass::Motorway, &[[0.0, 300.0], [size, 300.0]], true)]);
        assert_eq!(place(west, size, &motorway, false, false, &[runway]).cars.len(), place(west, size, &motorway, false, false, &[]).cars.len());
    }

    /// Service roads carry traffic where they are roads: not in a car park (its aisles), not where
    /// they end nowhere (a driveway), not when shorter than [`SERVICE_MIN_M`]; a service road from
    /// one street to another does.
    #[test]
    fn driveways_and_car_parks_stay_still() {
        let street = |x: f64| road(RoadClass::Minor, &[[x, 0.0], [x, SIZE]], false);
        let through = road(RoadClass::Service, &[[100.0, 300.0], [400.0, 300.0]], false);
        let blind = road(RoadClass::Service, &[[100.0, 200.0], [300.0, 200.0]], false);
        let short = road(RoadClass::Service, &[[100.0, 100.0], [140.0, 100.0]], false);
        let service = |roads: Vec<Road>, parking: Vec<Vec<[f64; 2]>>| {
            let t = TileRoads { roads, parking, ..Default::default() };
            strands(&t, SIZE, false).iter().filter(|s| s.class == RoadClass::Service).count()
        };
        assert_eq!(service(vec![street(100.0), street(400.0), through.clone()], vec![]), 1);
        assert_eq!(service(vec![street(100.0), street(400.0), blind], vec![]), 0);
        let car_park = vec![vec![[150.0, 250.0], [350.0, 250.0], [350.0, 350.0], [150.0, 350.0]]];
        assert_eq!(service(vec![street(100.0), street(400.0), through.clone()], car_park), 0);
        // (one running over the tile's edge meets what lies beyond)
        let out = road(RoadClass::Service, &[[100.0, 300.0], [SIZE + 20.0, 300.0]], false);
        assert_eq!(service(vec![street(100.0), out], vec![]), 1);
        let tile = TileRoads { roads: vec![street(100.0), street(140.0), short], ..Default::default() };
        let t = place(TILE, SIZE, &tile, false, false, &[]);
        assert!(t.texels.iter().all(|p| f64::from(p[0]) * SIZE < 120.0 || f64::from(p[0]) * SIZE > 130.0 || f64::from(p[1]) * SIZE > 120.0));
    }

    /// A two-way road's lanes keep to the right of their way (south of a road driven east), or to
    /// the left where traffic keeps left; a one-way road's lanes lie about its line, all its way;
    /// a one-way road tagged against its points is driven the other way.
    #[test]
    fn lanes_keep_to_their_side() {
        let s = Strand { class: RoadClass::Primary, link: false, oneway: false, lanes: (1, 1), thin: 1.0, points: vec![[0.0, 100.0, 0.0], [200.0, 100.0, 0.0]] };
        let right = lanes_of(&s, false);
        assert_eq!(right.len(), 2);
        let east = &right[0];
        let west = &right[1];
        assert!(east.points[1][0] > east.points[0][0] && east.points[0][1] > 100.0);
        assert!(west.points[1][0] < west.points[0][0] && west.points[0][1] < 100.0);
        let left = lanes_of(&s, true);
        assert!(left[0].points[0][1] < 100.0 && left[1].points[0][1] > 100.0);
        // a one-way road of three lanes: about its line, all east
        let one = Strand { oneway: true, lanes: (3, 0), ..s.clone() };
        let ys: Vec<f64> = lanes_of(&one, false).iter().map(|l| l.points[0][1]).collect();
        assert_eq!(ys.len(), 3);
        assert!((ys.iter().sum::<f64>() / 3.0 - 100.0).abs() < 1e-9);
        assert!(lanes_of(&one, false).iter().all(|l| l.points[1][0] > l.points[0][0]));
        // (the fast lane on the inside: the left where traffic keeps right)
        let fast = lanes_of(&one, false).into_iter().max_by(|a, b| a.fast.total_cmp(&b.fast)).expect("lanes");
        assert!(fast.points[0][1] < 100.0);
        let mut back = road(RoadClass::Primary, &[[0.0, 100.0], [SIZE, 100.0]], true);
        back.lanes.reversed = true;
        let strand = &strands(&tile_of(vec![back]), SIZE, false)[0];
        assert!(strand.points[1][0] < strand.points[0][0]);
    }

    /// The pieces of a road run on as one where they meet straight on, not round a corner;
    /// a one-way road's pieces only head to tail.
    #[test]
    fn pieces_chain_straight_on() {
        let s = |points: &[[f64; 2]], oneway: bool| Strand {
            class: RoadClass::Secondary,
            link: false,
            oneway,
            lanes: if oneway { (1, 0) } else { (1, 1) },
            thin: 1.0,
            points: points.iter().map(|p| [p[0], p[1], 0.0]).collect(),
        };
        // three pieces east, the middle one drawn backwards, and one turning off south
        let chained = chain(vec![
            s(&[[0.0, 0.0], [100.0, 0.0]], false),
            s(&[[200.0, 0.0], [100.0, 0.0]], false),
            s(&[[200.0, 0.0], [300.0, 2.0]], false),
            s(&[[200.0, 0.0], [200.0, 150.0]], false),
        ]);
        assert_eq!(chained.len(), 2);
        let long = chained.iter().max_by_key(|c| c.points.len()).expect("a chain");
        let xs: Vec<f64> = long.points.iter().map(|p| p[0]).collect();
        assert!(xs.windows(2).all(|w| w[1] > w[0]) || xs.windows(2).all(|w| w[1] < w[0]), "{xs:?}");
        assert!((xs[0] - xs[xs.len() - 1]).abs() == 300.0);
        // one-way pieces nose to nose do not join
        let apart = chain(vec![s(&[[0.0, 0.0], [100.0, 0.0]], true), s(&[[200.0, 0.0], [100.0, 0.0]], true)]);
        assert_eq!(apart.len(), 2);
        let joined = chain(vec![s(&[[0.0, 0.0], [100.0, 0.0]], true), s(&[[100.0, 0.0], [200.0, 0.0]], true)]);
        assert_eq!(joined.len(), 1);
    }

    /// A line is cut to the tile's square; a lane is resampled every step from its start.
    #[test]
    fn lines_are_cut_to_the_tile_and_resampled() {
        let runs = clip(&[[-50.0, 10.0, 0.0], [50.0, 10.0, 0.0], [50.0, 700.0, 0.0], [70.0, 800.0, 0.0], [70.0, 500.0, 0.0]], SIZE);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0][0], [0.0, 10.0, 0.0]);
        assert_eq!(runs[0][runs[0].len() - 1], [50.0, SIZE, 0.0]);
        assert_eq!(runs[1][0], [70.0, SIZE, 0.0]);
        let r = resample(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 9.0, 2.0]]);
        assert_eq!(r.len(), 5);
        // (a step along the line: its chord no longer, round the corner a little shorter)
        assert!(r.windows(2).all(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) <= LANE_STEP_M + 1e-9 && (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) > 0.7 * LANE_STEP_M));
        assert_eq!(r[4], [10.0, 6.0, 2.0 * 6.0 / 9.0]);
    }

    /// Vehicles of a lane are never closer than their lengths and a gap, nor round the lap; their
    /// laps a whole number an hour, near their class's speed.
    #[test]
    fn a_lane_s_vehicles_keep_their_distance() {
        let lane = Lane { class: RoadClass::Motorway, link: false, fast: 0.5, busy: 1.0, mps: speed_mps(RoadClass::Motorway, false), points: (0..200).map(|i| [f64::from(i) * LANE_STEP_M, 0.0, 0.0]).collect() };
        for seed in 0..50u64 {
            let cars = cars_of(&lane, |k| unit(&[seed, k]));
            let length = lane.length_m();
            for (a, b) in cars.iter().zip(cars.iter().skip(1).chain(cars.first())) {
                let gap = (b.0 - a.0).rem_euclid(1.0) * length;
                assert!(gap >= 0.5 * (a.3[0] + b.3[0]) + MIN_GAP_M - 1e-6, "{gap}");
            }
            let laps = cars[0].1;
            assert_eq!(laps, laps.round());
            let v = laps * length / WRAP_S;
            assert!(v > 0.8 * speed_mps(RoadClass::Motorway, false) && v < 1.15 * speed_mps(RoadClass::Motorway, false), "{v}");
            assert!(cars.iter().all(|c| c.1 == laps));
        }
    }

    /// The conveyor: a vehicle goes round its lane at its speed, the same at the clock's wrap as at
    /// its start; it shows whole between the fades, nothing at the ends.
    #[test]
    fn vehicles_go_round_their_lane() {
        let car = Car { lane: [0, 101], motion: [0.25, 90.0], colour: [0; 4], size: [45, 90, 72, 0] };
        let length = 400.0;
        assert!((twin::along(&car, 0.0) - 100.0).abs() < 1e-9);
        let v = 90.0 * length / WRAP_S;
        assert!((twin::along(&car, 1.0) - (100.0 + v)).abs() < 1e-6);
        assert!((twin::along(&car, WRAP_S) - twin::along(&car, 0.0)).abs() < 1e-6);
        assert_eq!(twin::fade(0.0, length), 0.0);
        assert_eq!(twin::fade(length, length), 0.0);
        assert_eq!(twin::fade(FADE_M, length), 1.0);
        assert!(twin::fade(0.5 * FADE_M, length) > 0.4 && twin::fade(0.5 * FADE_M, length) < 0.6);
        assert_eq!(car.size_m(), [4.5, 1.8, 1.44]);
        // along a lane bending from east to south, the way turns between
        let texels: Vec<[f32; 4]> = [[0.0, 0.0], [4.0, 0.0], [8.0, 0.0], [12.0, 4.0], [12.0, 8.0], [12.0, 12.0]].iter().map(|p| [p[0], p[1], 0.0, 1.0]).collect();
        let (at, way) = twin::place(&texels, 2.0);
        assert_eq!(at, [2.0, 0.0, 0.0]);
        assert!((way[0] - 1.0).abs() < 1e-9);
        let (_, bend) = twin::place(&texels, 10.0);
        assert!(bend[0] > 0.3 && bend[1] > 0.3);
        // the hour's share: ranks under it drive
        assert_eq!(twin::shown(0.1, 0.5), 1.0);
        assert_eq!(twin::shown(0.6, 0.5), 0.0);
        // a lane's spacing rides in its vehicles' kind byte, within a tenth
        for m in [4.0, 10.0, 62.5, 300.0, 800.0] {
            let c = Car { size: [45, 90, 72, VehicleKind::Van as u8 | spacing_code(m) << 3], ..car };
            assert_eq!(c.kind(), VehicleKind::Van);
            assert!((c.spacing_m() / m - 1.0).abs() < 0.1, "{m}: {}", c.spacing_m());
        }
    }

    /// Busy at the rush hours, quiet in the small hours, half the rush still at ten at night (the
    /// town's evening: this was 0.4, which left Stockholm's streets all but empty at 22:00); the
    /// local hour by the clock (`world::local_hour`; this was the sun's, an hour off at San
    /// Francisco in June's summer time).
    #[test]
    fn the_roads_empty_at_night() {
        assert_eq!(hour_share(8.0), 1.0);
        assert_eq!(hour_share(17.0), 1.0);
        assert!(hour_share(3.0) < 0.2 && hour_share(22.0) >= 0.5 && hour_share(13.0) > 0.7);
        assert!((hour_share(23.999) - hour_share(0.0)).abs() < 0.01);
        // 22:00 at Stockholm in December, 13:00 at San Francisco in June
        assert!((local_hour(1_797_800_400_000.0, 59.33, 18.07) - 22.2).abs() < 0.1);
        assert!((local_hour(1_782_072_000_000.0, 37.62, -122.39) - 12.84).abs() < 0.1);
    }

    /// The mix: trucks on the main roads, not on side streets; colours mostly white, black and
    /// greys.
    #[test]
    fn the_mix_of_vehicles_and_colours() {
        let n = 20_000;
        let count = |class: RoadClass, kind: VehicleKind| (0..n).filter(|&i| kind_of(class, unit(&[i, 7])) == kind).count() as f64 / n as f64;
        assert!((count(RoadClass::Motorway, VehicleKind::Truck) - 0.08).abs() < 0.01);
        assert_eq!(count(RoadClass::Minor, VehicleKind::Truck), 0.0);
        assert!(count(RoadClass::Minor, VehicleKind::Sedan) > 0.5);
        let neutral = (0..n).filter(|&i| {
            let c = colour_of(unit(&[i, 9]));
            let (lo, hi) = (c.iter().min().copied().unwrap_or(0), c.iter().max().copied().unwrap_or(0));
            hi - lo < 20
        });
        let share = neutral.count() as f64 / n as f64;
        assert!(share > 0.65 && share < 0.8, "{share}");
    }

    /// Each mesh fills its unit box, its normals point out of it, its lamps on its front and back,
    /// low-poly (a few dozen triangles); the far box too, of 20 triangles.
    #[test]
    fn meshes_fill_their_box() {
        let (v, i) = box_mesh();
        assert_eq!(i.len(), 60);
        for t in i.chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|k| v[usize::from(k)].position);
            let g = [(b[1] - a[1]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[1] - a[1]), (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2]), (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])];
            let n = v[usize::from(t[0])].normal.map(f32::from);
            assert!(g[0] * n[0] + g[1] * n[1] + g[2] * n[2] > 0.0);
        }
        assert!(v.iter().all(|p| p.position.iter().all(|c| c.abs() <= 1.0)) && v.iter().any(|p| p.position[2] == 1.0));
        for kind in VehicleKind::ALL {
            let (v, i) = mesh(kind);
            assert_eq!(i.len() % 3, 0);
            assert!(i.iter().all(|&k| usize::from(k) < v.len()));
            let tris = i.len() / 3;
            assert!(tris <= 80, "{kind:?}: {tris}");
            let lo = v.iter().fold([f32::MAX; 3], |a, p| [a[0].min(p.position[0]), a[1].min(p.position[1]), a[2].min(p.position[2])]);
            let hi = v.iter().fold([f32::MIN; 3], |a, p| [a[0].max(p.position[0]), a[1].max(p.position[1]), a[2].max(p.position[2])]);
            assert!(lo[0] > -0.51 && hi[0] < 0.51 && lo[0] < -0.49 && hi[0] > 0.49, "{kind:?} {lo:?} {hi:?}");
            assert!(lo[2] >= 0.0 && (hi[2] - 1.0).abs() < 1e-3, "{kind:?} {lo:?} {hi:?}");
            assert!(hi[1] > 0.49 && hi[1] < 0.52, "{kind:?} {hi:?}");
            // (each triangle wound anticlockwise about its normal, seen from outside; the roof up)
            for t in i.chunks(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|k| v[usize::from(k)].position);
                let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                let g = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                let n = v[usize::from(t[0])].normal.map(f32::from);
                assert!(g[0] * n[0] + g[1] * n[1] + g[2] * n[2] > 0.0, "{kind:?}: {:?}", v[usize::from(t[0])]);
                if [a, b, c].iter().all(|p| p[2] > 0.999) {
                    assert!(n[2] > 100.0, "{kind:?}");
                }
            }
            let parts: Vec<u8> = v.iter().map(|p| p.part[0]).collect();
            for part in [Part::Paint, Part::Glass, Part::Tyre, Part::HeadLamp, Part::TailLamp] {
                assert!(parts.contains(&(part as u8)), "{kind:?} lacks {part:?}");
            }
            let [head, tail] = lamps(kind);
            assert!((head[0] - 0.5).abs() < 1e-9 && (tail[0] + 0.5).abs() < 1e-9 && head[2] < 0.5);
        }
    }

    /// Stockholm's fixture tiles: traffic on Streets GL's streets and OpenFreeMap's main roads,
    /// none of it outside the tile.
    #[test]
    fn traffic_on_the_fixture_tiles() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/tests/data/tiles");
        let mut seen = 0;
        for (source, sgl) in [("streets-gl", true), ("openfreemap", false)] {
            let mut files = Vec::new();
            let mut todo = vec![dir.join(source)];
            while let Some(d) = todo.pop() {
                let Ok(entries) = std::fs::read_dir(&d) else { continue };
                for e in entries.flatten() {
                    let path = e.path();
                    if path.is_dir() { todo.push(path) } else { files.push(path) }
                }
            }
            files.sort();
            let mut cars = 0;
            for path in files.iter().take(400) {
                let Some((z, x, y)) = tile_of_path(path) else { continue };
                if (sgl && z != 16) || (!sgl && z != 14) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(path) else { continue };
                let t = decode(TileIndex { x, y, z }, &bytes, sgl, &[], &RoadWidths::default());
                // (a lane beside a road cut at the tile's edge a few metres over it at most)
                let over = 12.0 / bridges::metres_per_unit(TileIndex { x, y, z });
                let within = |a: f32| (-over..=1.0 + over).contains(&f64::from(a));
                assert!(t.texels.iter().all(|p| within(p[0]) && within(p[1])));
                assert!(t.cars.iter().all(|c| (c.lane[0] + c.lane[1]) as usize <= t.texels.len() && c.lane[1] >= 2));
                cars += t.cars.len();
                seen += 1;
            }
            eprintln!("{source}: {cars} vehicles");
            assert!(cars > 50, "{source}: {cars}");
        }
        assert!(seen > 0);
    }

    /// `z/x/y.ext` (or `z/x/y`) of a fixture's path.
    fn tile_of_path(path: &std::path::Path) -> Option<(u32, u32, u32)> {
        let y = path.file_stem()?.to_str()?.split('.').next()?.parse().ok()?;
        let x = path.parent()?.file_name()?.to_str()?.parse().ok()?;
        let z = path.parent()?.parent()?.file_name()?.to_str()?.parse().ok()?;
        Some((z, x, y))
    }
}
