//! Street lamps for the realistic map at night: where they stand along a tile's roads, how high,
//! in what light, and which roads are lit at all. The map's `street_lights` layer decodes each
//! tile with [`decode`] on the worker pool and draws the lamps as glows with their light on the
//! ground round them.
//!
//! - **Roads.** OpenMapTiles' `transportation` lines (OpenFreeMap, zooms up to 14) or Streets GL's
//!   `highways` (zoom 16, close in), read into a [`RoadClass`]: motorways to residential streets,
//!   pedestrian streets and plain service roads (no driveways or parking aisles, no tracks, paths
//!   or tunnels). A bridge's lamps stand on its deck as the ground raises it
//!   (`bridges::omt_deck`, `bridges::reaches`: pieces that share an end are one bridge, an end the
//!   tile's edge cuts stays up, an end where a line on the ground goes on meets the ground).
//! - **Spacing** by class ([`RoadClass::spacing_m`]): about 30 m on the main roads, 40 m on
//!   residential streets, closer on pedestrian streets; staggered from side to side on two-way main
//!   roads, along one side of a minor street, on the outer edge of a one-way carriageway; the
//!   carriageways and links of a motorway or trunk road share one row of lamps where they run
//!   close together, as the twin-armed lamps of a median do. Each road
//!   starts at its own phase, so lamps on parallel streets do not line up. A coarser tile, seen from
//!   further off, keeps fewer of them ([`thinning`]), so a far town is a carpet of points with dark
//!   between them, not a glare.
//! - **Which roads are lit** ([`Density`]): a road is lit where the place round it is built up
//!   enough for its class ([`RoadClass::needs`]). How built up is read from the tile itself, over
//!   a window of about [`WINDOW_M`]: its buildings a hectare and its streets (not counting the road
//!   that crosses the window) a square kilometre, against a lit suburb's. A country road through
//!   fields stays dark, the same road through a village is lit; motorways are lit only in towns.
//! - **Mapped lamps.** Streets GL's `streetLamp` points (OpenStreetMap's `highway=street_lamp`)
//!   stand where they are mapped, whatever the density, and no lamp is made up near one.
//! - **Airside** ([`Airside`]): no lamp stands on an apron or by a runway or taxiway; a service
//!   road (the apron's edge roads, the field's perimeter roads) stays dark further off them still.
//! - **Light.** High-pressure sodium orange, warm white or neutral white LEDs ([`LampKind`]), chosen
//!   by neighbourhood (towns change their lamps a district at a time, [`kind_at`]: districts on a
//!   grid of the world's own, the same from every tile) and road (the main roads and the side
//!   streets of a district apart), a little brighter or dimmer each; a few are out.
//! - **Spread** ([`Lamp::spread_m`]): how far apart the lamps round each one stand over the
//!   ground, for the far field to be drawn as a carpet of light rather than glows piled on glows.
//!
//! Everything is a pure function of the tile's bytes and its index: the same lamps every time.

use rustradar_core::mvt::{self, GeomType};

use rustradar_core::geo::EARTH_CIRCUMFERENCE_M;

use crate::bridges::{self, Properties, Reach, omt_deck, reaches_grounded};
use crate::sgl_bridges::Decks;

/// OpenMapTiles' roads' layer.
pub const OMT_ROADS: &str = "transportation";
/// OpenMapTiles' buildings' layer.
pub const OMT_BUILDINGS: &str = "building";
/// OpenMapTiles' aerodromes' layer (aprons, runways, taxiways).
pub const OMT_AEROWAY: &str = "aeroway";
/// Streets GL's areas' layer (`type` `apron`).
pub const SGL_AREAS: &str = "common";
/// Streets GL's roads' layer.
pub const SGL_ROADS: &str = "highways";
/// Streets GL's buildings' layer.
pub const SGL_BUILDINGS: &str = "buildings";
/// Streets GL's points' layer (`type` `streetLamp`: a mapped lamp).
pub const SGL_POINTS: &str = "point";

/// The least zoom of a tile whose roads get lamps (its main roads at least: further off, the
/// tiles hold too few streets to tell a town from the country).
pub const MIN_TILE_ZOOM: u32 = 12;
/// The zoom whose tiles keep every lamp; coarser ones thin them ([`thinning`]).
pub const FULL_TILE_ZOOM: u32 = 14;

/// How far round a lamp the place is looked at to tell how built up it is: a square about this
/// wide (within its tile).
pub const WINDOW_M: f64 = 500.0;
/// A lit suburb's buildings a hectare and streets (km a km²), each worth 1 of [`Density::at`].
pub const SUBURB_BUILDINGS_HA: f64 = 5.0;
pub const SUBURB_STREETS_KM2: f64 = 12.0;

/// How far a lamp's light on the ground is moved out over the road, as a share of the way from
/// the lamp to the road's middle (the lamp's arm and its optics throw the light over the road).
pub const POOL_IN: f64 = 0.6;

/// The share of lamps that are out.
pub const OUT: f64 = 0.02;

/// A road as far as its lamps go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RoadClass {
    Motorway,
    Trunk,
    Primary,
    Secondary,
    Tertiary,
    /// Residential, unclassified and living streets.
    Minor,
    /// Pedestrian streets and squares.
    Pedestrian,
    /// Service roads but driveways, parking aisles and the like.
    Service,
}

impl RoadClass {
    /// OpenMapTiles' `class` (and `subclass`, `service`).
    pub fn omt(class: &str, subclass: Option<&str>, service: Option<&str>) -> Option<RoadClass> {
        Some(match class {
            "motorway" => RoadClass::Motorway,
            "trunk" => RoadClass::Trunk,
            "primary" => RoadClass::Primary,
            "secondary" => RoadClass::Secondary,
            "tertiary" | "busway" => RoadClass::Tertiary,
            "minor" => RoadClass::Minor,
            "path" if subclass == Some("pedestrian") => RoadClass::Pedestrian,
            "service" if service.is_none_or(|s| matches!(s, "alley" | "yard" | "bus")) => RoadClass::Service,
            _ => return None,
        })
    }

    /// Streets GL's `pathType`.
    pub fn sgl(path_type: &str) -> Option<RoadClass> {
        Some(match path_type {
            "motorway" | "motorway_link" => RoadClass::Motorway,
            "trunk" | "trunk_link" => RoadClass::Trunk,
            "primary" | "primary_link" => RoadClass::Primary,
            "secondary" | "secondary_link" => RoadClass::Secondary,
            "tertiary" | "tertiary_link" | "busway" => RoadClass::Tertiary,
            "residential" | "unclassified" | "living_street" => RoadClass::Minor,
            "pedestrian" => RoadClass::Pedestrian,
            "service" => RoadClass::Service,
            _ => return None,
        })
    }

    /// Metres from one lamp to the next along the road.
    pub fn spacing_m(self) -> f64 {
        match self {
            RoadClass::Motorway => 48.0,
            RoadClass::Trunk => 38.0,
            RoadClass::Primary | RoadClass::Secondary => 30.0,
            RoadClass::Tertiary => 33.0,
            RoadClass::Minor => 42.0,
            RoadClass::Pedestrian => 24.0,
            RoadClass::Service => 40.0,
        }
    }

    /// The lamp head's height over the road, metres.
    pub fn head_m(self) -> f64 {
        match self {
            RoadClass::Motorway => 12.0,
            RoadClass::Trunk => 11.0,
            RoadClass::Primary => 10.0,
            RoadClass::Secondary => 9.0,
            RoadClass::Tertiary => 8.0,
            RoadClass::Minor => 6.5,
            RoadClass::Pedestrian => 4.5,
            RoadClass::Service => 6.0,
        }
    }

    /// How far from the road's middle a lamp stands, metres (half its usual width and a little).
    pub fn offset_m(self) -> f64 {
        match self {
            RoadClass::Motorway => 7.5,
            RoadClass::Trunk => 7.0,
            RoadClass::Primary => 6.5,
            RoadClass::Secondary => 5.5,
            RoadClass::Tertiary => 5.0,
            RoadClass::Minor => 4.0,
            RoadClass::Pedestrian => 2.5,
            RoadClass::Service => 3.0,
        }
    }

    /// How built up the place must be for the road to be lit ([`Density::at`]: 1 a lit suburb).
    pub fn needs(self) -> f64 {
        match self {
            RoadClass::Motorway => 1.5,
            RoadClass::Trunk => 1.0,
            RoadClass::Primary | RoadClass::Secondary => 0.3,
            RoadClass::Tertiary => 0.35,
            RoadClass::Minor => 0.45,
            RoadClass::Pedestrian => 0.3,
            RoadClass::Service => 0.9,
        }
    }

    /// How bright its lamps are (1 a plain lamp).
    pub fn intensity(self) -> f64 {
        match self {
            RoadClass::Motorway | RoadClass::Trunk => 0.95,
            RoadClass::Primary | RoadClass::Secondary => 0.9,
            RoadClass::Tertiary | RoadClass::Minor => 0.85,
            RoadClass::Service => 0.8,
            RoadClass::Pedestrian => 0.7,
        }
    }

    /// A main road (staggered lamps on both sides; its own lamp kind in a district).
    pub fn major(self) -> bool {
        self <= RoadClass::Secondary
    }

    /// Whether its streets count towards how built up a place is (not the through roads).
    fn counts(self) -> bool {
        self >= RoadClass::Primary
    }

    /// A through road whose carriageways and links share their lamps where they run close.
    fn fast(self) -> bool {
        self <= RoadClass::Trunk
    }
}

/// A lamp's light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LampKind {
    /// High-pressure sodium.
    Sodium,
    /// A warm white LED (about 3000 K).
    WarmLed,
    /// A neutral white LED (about 4000 K).
    NeutralLed,
}

impl LampKind {
    /// Its colour as the screen shows it.
    pub fn colour(self) -> [u8; 3] {
        match self {
            LampKind::Sodium => [255, 156, 66],
            LampKind::WarmLed => [255, 216, 168],
            LampKind::NeutralLed => [236, 238, 230],
        }
    }
}

/// One lamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    /// Where it stands, as a share of its tile (east, south).
    pub at: [f64; 2],
    /// The middle of its light on the ground (out over the road from the lamp), the same way.
    pub pool_at: [f64; 2],
    /// The road's height under it (a bridge's deck), metres.
    pub base_m: f64,
    /// Its head's height over the road, metres.
    pub head_m: f64,
    pub kind: LampKind,
    /// How bright (1 a plain lamp).
    pub intensity: f64,
    /// How far apart its road's lamps stand, metres.
    pub spacing_m: f64,
    /// Its road's way at it (a unit vector, east and south; none for a mapped lamp): its light
    /// on the ground runs along the road.
    pub along: [f64; 2],
    /// How far apart the lamps round it stand over the ground, metres: the side of the square
    /// each has to itself (the tile's lamps over a few hundred metres round it).
    pub spread_m: f64,
    /// Mapped in OpenStreetMap.
    pub mapped: bool,
}

/// A road in a tile's metres (x east, y south from its north-west corner).
#[derive(Debug, Clone, PartialEq)]
pub struct Road {
    pub class: RoadClass,
    pub points: Vec<[f64; 2]>,
    /// A one-way carriageway.
    pub oneway: bool,
    /// A bridge's deck height, metres (0 on the ground).
    pub deck_m: f64,
    /// Its lanes and way, as tagged (the lamps do not read them; `traffic` does).
    pub lanes: Lanes,
    /// Streets GL's road on a bridge (`sgl_bridges`): how far along it, metres, how high it is.
    pub heights: Vec<[f64; 2]>,
}

impl Road {
    /// How high the road is `d` metres along it, of `total`: its bridge's deck (`reach`,
    /// [`deck_reaches`]' for it), 0 on the ground.
    pub fn height(&self, reach: Option<Reach>, d: f64, total: f64) -> f64 {
        let Some(last) = self.heights.last() else { return reach.map_or(0.0, |r| r.height(d, total, self.deck_m)) };
        let i = self.heights.partition_point(|h| h[0] <= d);
        match (i.checked_sub(1).map(|k| self.heights[k]), self.heights.get(i)) {
            (Some(a), Some(b)) => a[1] + (b[1] - a[1]) * (d - a[0]) / (b[0] - a[0]),
            (None, Some(b)) => b[1],
            _ => last[1],
        }
    }
}

/// What a road's tags say of its lanes and way (`traffic`'s, not the lamps').
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lanes {
    /// Lanes in all, along its points and against them; 0 where not tagged.
    pub total: u8,
    pub forward: u8,
    pub backward: u8,
    /// A link (a slip road, a ramp).
    pub link: bool,
    /// A one-way road whose traffic runs against its points (OpenMapTiles' `oneway` −1).
    pub reversed: bool,
}

impl Lanes {
    /// Streets GL's `lanes`, `lanesForward` and `lanesBackward` (and a `_link` path type).
    pub fn sgl(f: &mvt::Feature<'_>) -> Lanes {
        let count = |key: &str| f.num(key).filter(|n| n.is_finite() && *n >= 1.0).map_or(0, |n| n.min(16.0) as u8);
        Lanes {
            total: count("lanes"),
            forward: count("lanesForward"),
            backward: count("lanesBackward"),
            link: f.text("pathType").is_some_and(|t| t.ends_with("_link")),
            reversed: false,
        }
    }
}

/// What a tile holds for its lamps, in its metres.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileRoads {
    pub roads: Vec<Road>,
    /// A point of each building (its first corner).
    pub buildings: Vec<[f64; 2]>,
    /// Mapped lamps.
    pub mapped: Vec<[f64; 2]>,
    /// The airside: aprons' rings (each ring on its own: a place inside an odd number of them is
    /// on an apron) and runways' and taxiways' lines. No street lamp stands there (aprons are lit
    /// by masts, taxiways by their own lights).
    pub aprons: Vec<Vec<[f64; 2]>>,
    pub taxiways: Vec<Vec<[f64; 2]>>,
    /// Car parks' rings (Streets GL's `parking` areas): their aisles carry no traffic
    /// (`traffic`'s; the lamps do not read them).
    pub parking: Vec<Vec<[f64; 2]>>,
    /// The bridge pieces of the tile's other lines (no lamps on them, but a lit road's bridge may
    /// go on over them) and the ends of all its lines on the ground: where its bridges are joined
    /// and where they meet the ground, as the ground has it (`bridges::bridge_parts`).
    pub other_bridges: Vec<Vec<[f64; 2]>>,
    pub ground_ends: Vec<[f64; 2]>,
}

impl TileRoads {
    /// Whether a lamp of `class` at `p` would stand airside ([`Airside::at`]).
    pub fn airside(&self, p: [f64; 2], class: RoadClass) -> bool {
        Airside::new(self).at(p, class)
    }
}

/// No street lamp stands within this many metres of a runway's or taxiway's line...
pub const AIRSIDE_M: f64 = 45.0;
/// ...nor a service road's within these of one, or of an apron's edge: the airfield's own roads
/// (round the aprons, along the taxiways, round the field) are lit by the aprons' masts or not at
/// all.
pub const AIRSIDE_SERVICE_M: f64 = 120.0;
pub const APRON_SERVICE_M: f64 = 80.0;

/// A box: the least and the most x and y.
type Bounds = [[f64; 2]; 2];

/// The box round `points`, grown by `grow` each way.
fn bounds(points: &[[f64; 2]], grow: f64) -> Bounds {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for q in points {
        lo = [lo[0].min(q[0]), lo[1].min(q[1])];
        hi = [hi[0].max(q[0]), hi[1].max(q[1])];
    }
    [[lo[0] - grow, lo[1] - grow], [hi[0] + grow, hi[1] + grow]]
}

fn within([lo, hi]: &Bounds, p: [f64; 2]) -> bool {
    p[0] >= lo[0] && p[0] <= hi[0] && p[1] >= lo[1] && p[1] <= hi[1]
}

/// A tile's airside, each apron's ring and each runway's and taxiway's line with its box (grown by
/// the most a lamp is kept off it), so that most lamps are told apart by the boxes alone.
pub struct Airside<'a> {
    aprons: Vec<(Bounds, &'a [[f64; 2]])>,
    lines: Vec<(Bounds, &'a [[f64; 2]])>,
}

impl<'a> Airside<'a> {
    pub fn new(roads: &'a TileRoads) -> Self {
        Airside {
            aprons: roads.aprons.iter().filter(|r| r.len() >= 3).map(|r| (bounds(r, APRON_SERVICE_M), r.as_slice())).collect(),
            lines: roads.taxiways.iter().filter(|l| l.len() >= 2).map(|l| (bounds(l, AIRSIDE_SERVICE_M), l.as_slice())).collect(),
        }
    }

    /// Whether a lamp of `class` at `p` would stand airside: on an apron (inside an odd number of
    /// the aprons' rings) or within [`AIRSIDE_M`] of a runway's or taxiway's line; a service
    /// road's lamp within [`AIRSIDE_SERVICE_M`] of one or [`APRON_SERVICE_M`] of an apron too.
    pub fn at(&self, p: [f64; 2], class: RoadClass) -> bool {
        let service = class == RoadClass::Service;
        let mut inside = false;
        for (_, ring) in self.aprons.iter().filter(|(b, _)| within(b, p)) {
            if contains(ring, p) {
                inside = !inside;
            } else if service && distance_to_ring(ring, p) < APRON_SERVICE_M {
                return true;
            }
        }
        let clear = if service { AIRSIDE_SERVICE_M } else { AIRSIDE_M };
        inside || self.lines.iter().any(|(b, l)| within(b, p) && distance_to(l, p).is_some_and(|d| d < clear))
    }
}

/// How far `p` is from the edge of `ring` (closed or not), metres.
fn distance_to_ring(ring: &[[f64; 2]], p: [f64; 2]) -> f64 {
    let closing = [ring[ring.len() - 1], ring[0]];
    distance_to(ring, p).unwrap_or(f64::INFINITY).min(distance_to(&closing, p).unwrap_or(f64::INFINITY))
}


/// Whether `p` is inside `ring` (even-odd).
pub(crate) fn contains(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
    }
    inside
}

/// A tile's index (as `bridges::TileIndex`).
pub type TileIndex = bridges::TileIndex;

/// How many of a full tile's lamps a tile of zoom `z` keeps, as the factor its spacing grows by
/// (1 from [`FULL_TILE_ZOOM`], √2 a zoom coarser).
pub fn thinning(z: u32) -> f64 {
    2f64.powf(0.5 * f64::from(FULL_TILE_ZOOM.saturating_sub(z)))
}

/// A tile's lamps from its bytes: Streets GL's (`sgl`) or OpenMapTiles'. None below
/// [`MIN_TILE_ZOOM`].
pub fn decode(tile: TileIndex, bytes: &[u8], sgl: bool) -> Vec<Lamp> {
    if tile.z < MIN_TILE_ZOOM {
        return Vec::new();
    }
    let size_m = bridges::metres_per_unit(tile);
    let roads = if sgl { read_sgl(tile, bytes, size_m) } else { read_omt(bytes, size_m) };
    place(tile, size_m, &roads)
}

/// OpenMapTiles' roads and buildings in a tile `size_m` metres across.
pub fn read_omt(bytes: &[u8], size_m: f64) -> TileRoads {
    let mut out = TileRoads::default();
    for layer in mvt::layers_named(bytes, &[OMT_ROADS, OMT_BUILDINGS, OMT_AEROWAY]) {
        let k = size_m / layer.extent;
        let metres = |(x, y): (f64, f64)| [x * k, y * k];
        for f in layer.features() {
            if layer.name == OMT_AEROWAY {
                match (f.kind, f.text("class")) {
                    (GeomType::Polygon, Some("apron")) => out.aprons.extend(f.rings().into_iter().map(|r| r.into_iter().map(metres).collect())),
                    (GeomType::LineString, Some("runway" | "taxiway")) => out.taxiways.extend(f.lines().into_iter().map(|l| l.into_iter().map(metres).collect())),
                    _ => {}
                }
                continue;
            }
            if layer.name == OMT_BUILDINGS {
                if f.kind == GeomType::Polygon {
                    out.buildings.extend(outer_rings(&f.rings()).filter_map(|r| r.first().copied().map(metres)));
                }
                continue;
            }
            if f.kind != GeomType::LineString {
                continue;
            }
            // (every line's deck, as the ground raises it: lamps or not, a tunnel's 0)
            let deck_m = if f.text("brunnel") == Some("bridge") {
                let p: Properties = f.json_properties();
                omt_deck(&p, &|key| f.num(key)).max(0.0)
            } else {
                0.0
            };
            let class = f.text("class").and_then(|c| RoadClass::omt(c, f.text("subclass"), f.text("service")));
            let lit = class.filter(|_| f.text("brunnel") != Some("tunnel"));
            let oneway = f.num("oneway").is_some_and(|o| o != 0.0);
            let lanes = Lanes { link: f.num("ramp").is_some_and(|r| r != 0.0), reversed: f.num("oneway").is_some_and(|o| o < 0.0), ..Lanes::default() };
            for line in f.lines() {
                let points: Vec<[f64; 2]> = line.into_iter().map(metres).collect();
                if points.len() < 2 {
                    continue;
                }
                if deck_m == 0.0 {
                    out.ground_ends.extend([points[0], points[points.len() - 1]]);
                }
                match lit {
                    Some(class) => out.roads.push(Road { class, points, oneway, deck_m, lanes, heights: Vec::new() }),
                    None if deck_m > 0.0 => out.other_bridges.push(points),
                    None => {}
                }
            }
        }
    }
    out
}

/// Streets GL's roads (up on the bridges that came with them), buildings and mapped lamps in `tile`,
/// `size_m` metres across.
pub fn read_sgl(tile: TileIndex, bytes: &[u8], size_m: f64) -> TileRoads {
    let decks = Decks::read(tile, bytes);
    let mut out = TileRoads::default();
    for layer in mvt::layers_named(bytes, &[SGL_ROADS, SGL_BUILDINGS, SGL_POINTS, SGL_AREAS]) {
        let k = size_m / layer.extent;
        let metres = |(x, y): (f64, f64)| [x * k, y * k];
        for f in layer.features() {
            match layer.name {
                SGL_BUILDINGS if f.kind == GeomType::Polygon => {
                    out.buildings.extend(outer_rings(&f.rings()).filter_map(|r| r.first().copied().map(metres)));
                }
                SGL_POINTS if f.text("type") == Some("streetLamp") => out.mapped.extend(f.points().map(metres)),
                SGL_AREAS if f.kind == GeomType::Polygon && f.text("type") == Some("apron") => {
                    out.aprons.extend(f.rings().into_iter().map(|r| r.into_iter().map(metres).collect()));
                }
                SGL_AREAS if f.kind == GeomType::Polygon && f.text("type") == Some("parking") => {
                    out.parking.extend(f.rings().into_iter().map(|r| r.into_iter().map(metres).collect()));
                }
                SGL_ROADS if f.kind == GeomType::LineString && matches!(f.text("pathType"), Some("runway" | "taxiway")) => {
                    out.taxiways.extend(f.lines().into_iter().map(|l| l.into_iter().map(metres).collect()));
                }
                SGL_ROADS if f.kind == GeomType::LineString && f.text("type") == Some("path") => {
                    let Some(class) = f.text("pathType").and_then(RoadClass::sgl) else { continue };
                    let oneway = f.flag("oneway");
                    let lanes = Lanes::sgl(&f);
                    for line in f.lines() {
                        let points: Vec<[f64; 2]> = line.into_iter().map(metres).collect();
                        let mut along = 0.0;
                        let mut at: Option<[f64; 3]> = None;
                        let heights = decks.heights(&points, class == RoadClass::Pedestrian).unwrap_or_default().into_iter().map(|(_, p)| {
                            along += at.map_or(0.0, |q| (p[0] - q[0]).hypot(p[1] - q[1]));
                            at = Some(p);
                            [along, p[2]]
                        });
                        let heights = heights.collect();
                        out.roads.push(Road { class, points, oneway, deck_m: 0.0, lanes, heights });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// A ring's area by the shoelace in tile units, y down (positive for an outer ring by MVT's rule).
fn ring_area(ring: &[(f64, f64)]) -> f64 {
    ring.windows(2).map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1).sum::<f64>() / 2.0
}

/// A polygon's outer rings, each a building (not its courtyards): those wound as its first ring
/// is (MVT's outer rings are wound one way, its holes the other; Streets GL winds a polygon's
/// rings either way, but each polygon's outer ones alike).
fn outer_rings(rings: &[Vec<(f64, f64)>]) -> impl Iterator<Item = &Vec<(f64, f64)>> {
    let first = rings.iter().map(|r| ring_area(r)).find(|a| *a != 0.0).unwrap_or(0.0);
    rings.iter().filter(move |r| ring_area(r) * first > 0.0)
}

/// How built up a tile is, place by place: its buildings and its streets' length on a grid, summed
/// over a window round each place (a summed-area table each).
#[derive(Debug, Clone)]
pub struct Density {
    cells: usize,
    cell_m: f64,
    /// The window's reach, in cells either side.
    reach: usize,
    buildings: Vec<f64>,
    streets: Vec<f64>,
}

impl Density {
    /// The density of `roads` over a tile `size_m` across.
    pub fn new(roads: &TileRoads, size_m: f64) -> Self {
        let cells = (size_m / 125.0).round().clamp(1.0, 64.0) as usize;
        let cell_m = size_m / cells as f64;
        let reach = ((0.5 * WINDOW_M / cell_m).round() as usize).max(1);
        let mut buildings = vec![0.0; cells * cells];
        let mut streets = vec![0.0; cells * cells];
        let index = |[x, y]: [f64; 2]| -> Option<usize> {
            let (i, j) = ((x / cell_m).floor(), (y / cell_m).floor());
            (i >= 0.0 && j >= 0.0 && i < cells as f64 && j < cells as f64).then(|| j as usize * cells + i as usize)
        };
        for &b in &roads.buildings {

            if let Some(i) = index(b) {
                buildings[i] += 1.0;
            }
        }
        for road in roads.roads.iter().filter(|r| r.class.counts()) {
            for w in road.points.windows(2) {
                let (a, b) = (w[0], w[1]);
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                let pieces = (len / (0.5 * cell_m)).ceil().max(1.0);
                for k in 0..pieces as usize {
                    let t = (k as f64 + 0.5) / pieces;
                    if let Some(i) = index([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]) {
                        streets[i] += len / pieces;
                    }
                }
            }
        }
        Density { cells, cell_m, reach, buildings: summed(&buildings, cells), streets: summed(&streets, cells) }
    }

    /// How built up the place `p` (metres) is: its window's buildings a hectare against
    /// [`SUBURB_BUILDINGS_HA`], or its streets a km² (less one street across the window) against
    /// [`SUBURB_STREETS_KM2`], whichever is more. 1 a lit suburb, 0 open country.
    pub fn at(&self, [x, y]: [f64; 2]) -> f64 {
        let n = self.cells;
        let i = ((x / self.cell_m).floor().max(0.0) as usize).min(n - 1);
        let j = ((y / self.cell_m).floor().max(0.0) as usize).min(n - 1);
        let (i0, i1) = (i.saturating_sub(self.reach), (i + self.reach + 1).min(n));
        let (j0, j1) = (j.saturating_sub(self.reach), (j + self.reach + 1).min(n));
        let sum = |t: &[f64]| t[j1 * (n + 1) + i1] - t[j0 * (n + 1) + i1] - t[j1 * (n + 1) + i0] + t[j0 * (n + 1) + i0];
        let (w, h) = ((i1 - i0) as f64 * self.cell_m, (j1 - j0) as f64 * self.cell_m);
        let area = w * h;
        let per_ha = sum(&self.buildings) / (area / 1e4);
        let streets = (sum(&self.streets) - w.max(h)).max(0.0) / 1000.0;
        let per_km2 = streets / (area / 1e6);
        (per_ha / SUBURB_BUILDINGS_HA).max(per_km2 / SUBURB_STREETS_KM2)
    }
}

/// The summed-area table of an `n`×`n` grid, `(n + 1)²` entries.
fn summed(grid: &[f64], n: usize) -> Vec<f64> {
    let mut t = vec![0.0; (n + 1) * (n + 1)];
    for j in 0..n {
        for i in 0..n {
            t[(j + 1) * (n + 1) + i + 1] = grid[j * n + i] + t[j * (n + 1) + i + 1] + t[(j + 1) * (n + 1) + i] - t[j * (n + 1) + i];
        }
    }
    t
}

/// A 64-bit mix of `v` (SplitMix64's finaliser).
pub fn mix(mut v: u64) -> u64 {
    v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ (v >> 31)
}

/// `mix` of several numbers, as a share 0 to 1.
fn unit(parts: &[u64]) -> f64 {
    let h = parts.iter().fold(0x9e37_79b9_7f4a_7c15u64, |h, &p| mix(h ^ p));
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// The place `[x, y]` metres into a tile `size_m` across on the Earth: its latitude and longitude,
/// radians.
fn lat_lon(tile: TileIndex, size_m: f64, [x, y]: [f64; 2]) -> [f64; 2] {
    use std::f64::consts::PI;
    let n = 2f64.powi(tile.z as i32);
    let (u, v) = ((f64::from(tile.x) + x / size_m) / n, (f64::from(tile.y) + y / size_m) / n);
    [(PI * (1.0 - 2.0 * v)).sinh().atan(), 2.0 * PI * u - PI]
}

/// Which cell of about `cell_m` metres a side the world's place `[lat, lon]` (radians) is in: rows
/// of `cell_m` from the equator, each cut into cells `cell_m` wide at its middle's latitude. The
/// same place falls in the same cell from every tile of every zoom, and the cells are about as
/// wide everywhere but by the poles.
fn world_cell([lat, lon]: [f64; 2], cell_m: f64) -> [u64; 2] {
    let radius = EARTH_CIRCUMFERENCE_M / std::f64::consts::TAU;
    let row = (lat * radius / cell_m).floor();
    let middle = (row + 0.5) * cell_m / radius;
    let width = cell_m / (radius * middle.cos().max(0.01));
    [(lon / width).floor() as i64 as u64, row as i64 as u64]
}

/// The kind of lamps in the district round `p` on a main road or a side street: sodium in some
/// districts, LEDs, warm or neutral, in others (more warm than cold, as a town's lamps are).
pub fn kind_at(tile: TileIndex, size_m: f64, p: [f64; 2], major: bool) -> LampKind {
    let place = lat_lon(tile, size_m, p);
    let [cx, cy] = world_cell(place, 2500.0);
    let sodium_share = 0.25 + 0.6 * unit(&[cx, cy, 1]);
    let [dx, dy] = world_cell(place, 700.0);
    let r = unit(&[dx, dy, u64::from(major)]);
    if r < sodium_share {
        LampKind::Sodium
    } else if unit(&[dx, dy, 7 + u64::from(major)]) < 0.75 {

        LampKind::WarmLed
    } else {
        LampKind::NeutralLed
    }
}

/// Lamps already placed, by place, to keep new ones from standing too close.
struct Placed {
    cell: f64,
    cells: std::collections::HashMap<(i64, i64), Vec<[f64; 2]>>,
}

impl Placed {
    fn new(cell: f64) -> Self {
        Placed { cell, cells: Default::default() }
    }

    fn key(&self, [x, y]: [f64; 2]) -> (i64, i64) {
        ((x / self.cell).floor() as i64, (y / self.cell).floor() as i64)
    }

    fn near(&self, p: [f64; 2], r: f64) -> bool {
        let (i, j) = self.key(p);
        let k = (r / self.cell).ceil() as i64;
        (i - k..=i + k).any(|a| {
            (j - k..=j + k).any(|b| self.cells.get(&(a, b)).is_some_and(|v| v.iter().any(|q| (q[0] - p[0]).hypot(q[1] - p[1]) < r)))
        })
    }

    fn add(&mut self, p: [f64; 2]) {
        let key = self.key(p);
        self.cells.entry(key).or_default().push(p);
    }
}

/// A lamp of a motorway or trunk road keeps off the lamps of the others (their other carriageway,
/// their links) by this share of its spacing: rows a carriageway apart are one row.
pub const FAST_APART: f64 = 0.85;

/// The neighbourhood over which a lamp's [`Lamp::spread_m`] is counted: a square of 3 × 3 cells of
/// this size round its own (within its tile).
pub const SPREAD_CELL_M: f64 = 100.0;

/// The length of the line `points`, metres.
fn length(points: &[[f64; 2]]) -> f64 {
    points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

/// Each road's reach on its bridge ([`bridges::reaches`], none for a road on the ground): the
/// tile's bridge pieces joined where they share an end, as the ground joins them
/// (`bridges::bridge_parts`): an end where the tile's edge cuts the bridge stays up, an end where
/// a line on the ground goes on meets the ground, and so does an end no other piece shares.
pub fn deck_reaches(roads: &TileRoads, size_m: f64) -> Vec<Option<Reach>> {
    let mut out = vec![None; roads.roads.len()];
    let lit: Vec<usize> = (0..roads.roads.len()).filter(|&i| roads.roads[i].deck_m > 0.0 && roads.roads[i].points.len() >= 2).collect();
    if lit.is_empty() {
        return out;
    }
    let pieces: Vec<&[[f64; 2]]> =
        lit.iter().map(|&i| roads.roads[i].points.as_slice()).chain(roads.other_bridges.iter().filter(|p| p.len() >= 2).map(Vec::as_slice)).collect();
    let key = |q: [f64; 2]| (q[0].to_bits(), q[1].to_bits());
    let end = |b: usize, k: usize| if k == 0 { pieces[b][0] } else { pieces[b][pieces[b].len() - 1] };
    let lengths: Vec<f64> = pieces.iter().map(|p| length(p)).collect();
    let ends: Vec<[(u64, u64); 2]> = (0..pieces.len()).map(|b| [key(end(b, 0)), key(end(b, 1))]).collect();
    let edge = 0.001 * size_m;
    let cut = |q: [f64; 2]| q[0] <= edge || q[0] >= size_m - edge || q[1] <= edge || q[1] >= size_m - edge;
    let on_ground = roads.roads.iter().filter(|r| r.deck_m == 0.0 && r.points.len() >= 2).flat_map(|r| [r.points[0], r.points[r.points.len() - 1]]);
    let ground: std::collections::HashSet<(u64, u64)> = roads.ground_ends.iter().copied().chain(on_ground).map(key).collect();
    let reach = reaches_grounded(&lengths, &ends, |b, k| !cut(end(b, k)), |b, k| ground.contains(&key(end(b, k))));
    for (b, &i) in lit.iter().enumerate() {
        out[i] = Some(reach[b]);
    }
    out
}

/// The lamps of a tile `size_m` across from what it holds.
pub fn place(tile: TileIndex, size_m: f64, roads: &TileRoads) -> Vec<Lamp> {
    let density = Density::new(roads, size_m);
    let airside = Airside::new(roads);
    let decks = deck_reaches(roads, size_m);
    let thin = thinning(tile.z);
    let tile_seed = [u64::from(tile.x), u64::from(tile.y), u64::from(tile.z)];
    let inside = |[x, y]: [f64; 2]| x >= 0.0 && y >= 0.0 && x < size_m && y < size_m;
    let share = |[x, y]: [f64; 2]| [x / size_m, y / size_m];
    let mut lamps = Vec::new();
    let mut placed = Placed::new(16.0);
    let mut mapped = Placed::new(16.0);
    // (the motorways' and trunk roads' own)
    let mut fast = Placed::new(32.0);

    // the mapped lamps, as the nearest road's (a park's path lamps where there is none)
    for (n, &p) in roads.mapped.iter().enumerate() {
        if !inside(p) {
            continue;
        }
        let near = roads.roads.iter().filter(|r| r.deck_m == 0.0).filter_map(|r| distance_to(&r.points, p).map(|d| (d, r))).filter(|(d, _)| *d < 30.0);
        let road = near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, r)| r);
        let class = road.map(|r| r.class);
        // (on a bridge, on its deck)
        let base_m = road.map_or(0.0, |r| r.height(None, along_to(&r.points, p), 0.0));
        let (kind, head_m, intensity, spacing_m) = match class {
            Some(c) => (kind_at(tile, size_m, p, c.major()), c.head_m(), c.intensity(), c.spacing_m()),
            None => (LampKind::WarmLed, RoadClass::Pedestrian.head_m(), RoadClass::Pedestrian.intensity(), RoadClass::Pedestrian.spacing_m()),
        };
        let jitter = 0.85 + 0.3 * unit(&[tile_seed[0], tile_seed[1], tile_seed[2], n as u64, 3]);
        let at = share(p);
        lamps.push(Lamp { at, pool_at: at, base_m, head_m, kind, intensity: intensity * jitter, spacing_m, along: [0.0; 2], spread_m: 0.0, mapped: true });
        mapped.add(p);
        placed.add(p);
    }

    let mut order: Vec<usize> = (0..roads.roads.len()).collect();
    order.sort_by_key(|&i| roads.roads[i].class);
    for i in order {
        let road = &roads.roads[i];
        let class = road.class;
        let spacing = class.spacing_m() * thin;
        let intensity = class.intensity();
        let seed = unit(&[tile_seed[0], tile_seed[1], tile_seed[2], i as u64, 11]);
        let total = length(&road.points);
        // one side of a minor street, staggered on a two-way main road, the outer edge of a
        // one-way carriageway
        let side_of = |k: usize| -> f64 {
            if road.oneway {
                1.0
            } else if class.major() {
                if k.is_multiple_of(2) { 1.0 } else { -1.0 }
            } else if seed < 0.5 {
                1.0
            } else {
                -1.0
            }
        };
        let mut next = seed * spacing;
        let mut along = 0.0;
        let mut k = 0usize;
        for w in road.points.windows(2) {
            let (a, b) = (w[0], w[1]);
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            if len <= 1e-9 {
                continue;
            }
            let t = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
            // (right of the way along, y south)
            let right = [-t[1], t[0]];
            while next <= along + len {
                let d = next;
                let s = d - along;
                let side = side_of(k);
                let off = class.offset_m() * side;
                let p = [a[0] + t[0] * s + right[0] * off, a[1] + t[1] * s + right[1] * off];
                let pool = [p[0] - right[0] * off * POOL_IN, p[1] - right[1] * off * POOL_IN];
                let n = k as u64;
                k += 1;
                next += spacing;
                if !inside(p) || density.at(p) < class.needs() || airside.at(p, class) {
                    continue;
                }
                let r = unit(&[tile_seed[0], tile_seed[1], tile_seed[2], i as u64, n]);
                if r < OUT || mapped.near(p, (0.6 * spacing).max(14.0)) || placed.near(p, (0.45 * spacing).max(8.0)) {
                    continue;
                }
                if class.fast() && fast.near(p, FAST_APART * spacing) {
                    continue;
                }
                let base_m = road.height(decks[i], d, total);
                let jitter = 0.85 + 0.3 * unit(&[r.to_bits(), 5]);
                lamps.push(Lamp {
                    at: share(p),
                    pool_at: share(pool),
                    base_m,
                    head_m: class.head_m(),
                    kind: kind_at(tile, size_m, p, class.major()),
                    intensity: intensity * jitter,
                    spacing_m: spacing,
                    along: t,
                    spread_m: 0.0,
                    mapped: false,
                });
                placed.add(p);
                if class.fast() {
                    fast.add(p);
                }
            }
            along += len;
        }
    }
    spread(&mut lamps, size_m);
    lamps
}

/// Each lamp's [`Lamp::spread_m`]: the side of the square each lamp has to itself over the 3 × 3
/// cells of [`SPREAD_CELL_M`] round its own (within the tile).
fn spread(lamps: &mut [Lamp], size_m: f64) {
    let cells = (size_m / SPREAD_CELL_M).round().clamp(1.0, 64.0) as usize;
    let cell_m = size_m / cells as f64;
    let index = |at: [f64; 2]| at.map(|a| ((a * cells as f64).floor().max(0.0) as usize).min(cells - 1));
    let mut count = vec![0u32; cells * cells];
    for l in lamps.iter() {
        let [i, j] = index(l.at);
        count[j * cells + i] += 1;
    }
    for l in lamps.iter_mut() {
        let [i, j] = index(l.at);
        let (i0, i1, j0, j1) = (i.saturating_sub(1), (i + 2).min(cells), j.saturating_sub(1), (j + 2).min(cells));
        let n: u32 = (j0..j1).flat_map(|b| (i0..i1).map(move |a| (a, b))).map(|(a, b)| count[b * cells + a]).sum();
        let area = (i1 - i0) as f64 * (j1 - j0) as f64 * cell_m * cell_m;
        l.spread_m = (area / f64::from(n.max(1))).sqrt();
    }
}

/// How far `p` is from the line `points`, metres; none for a line of no segment.
pub(crate) fn distance_to(points: &[[f64; 2]], p: [f64; 2]) -> Option<f64> {
    nearest_on(points, p).map(|(off, _)| off)
}

/// How far along the line `points` its nearest place to `p` is, metres.
fn along_to(points: &[[f64; 2]], p: [f64; 2]) -> f64 {
    nearest_on(points, p).map_or(0.0, |(_, along)| along)
}

/// The nearest place to `p` on the line `points`: how far off it is, and how far along.
fn nearest_on(points: &[[f64; 2]], p: [f64; 2]) -> Option<(f64, f64)> {
    let mut along = 0.0;
    points
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let l2 = d[0] * d[0] + d[1] * d[1];
            let t = if l2 > 0.0 { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let here = along + t * l2.sqrt();
            along += l2.sqrt();
            ((a[0] + d[0] * t - p[0]).hypot(a[1] + d[1] * t - p[1]), here)
        })
        .reduce(|a, b| if b.0 < a.0 { b } else { a })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE: TileIndex = TileIndex { x: 9006, y: 4816, z: 14 };
    const SIZE: f64 = 1250.0;

    fn road(class: RoadClass, points: &[[f64; 2]]) -> Road {
        Road { class, points: points.to_vec(), oneway: false, deck_m: 0.0, lanes: Lanes::default(), heights: Vec::new() }
    }

    /// A grid of houses every `step` metres over the tile.
    fn houses(step: f64) -> Vec<[f64; 2]> {
        let n = (SIZE / step) as usize;
        (0..n * n).map(|i| [(i % n) as f64 * step + 3.0, (i / n) as f64 * step + 3.0]).collect()
    }

    fn lamps_on(roads: TileRoads) -> Vec<Lamp> {
        place(TILE, SIZE, &roads)
    }

    #[test]
    fn classes_read_from_both_sources() {
        assert_eq!(RoadClass::omt("minor", None, None), Some(RoadClass::Minor));
        assert_eq!(RoadClass::omt("service", None, Some("driveway")), None);
        assert_eq!(RoadClass::omt("service", None, Some("parking_aisle")), None);
        assert_eq!(RoadClass::omt("service", None, None), Some(RoadClass::Service));
        assert_eq!(RoadClass::omt("path", Some("footway"), None), None);
        assert_eq!(RoadClass::omt("path", Some("pedestrian"), None), Some(RoadClass::Pedestrian));
        assert_eq!(RoadClass::omt("track", None, None), None);
        assert_eq!(RoadClass::sgl("residential"), Some(RoadClass::Minor));
        assert_eq!(RoadClass::sgl("motorway_link"), Some(RoadClass::Motorway));
        assert_eq!(RoadClass::sgl("footway"), None);
        assert!(RoadClass::Primary.major() && !RoadClass::Tertiary.major());
    }

    /// A residential street 1 km long in a built-up place has a lamp every 42 m or so (one or two
    /// out), on one side; a main road one every 30 m, staggered.
    #[test]
    fn lamps_stand_at_their_class_spacing() {
        let street = road(RoadClass::Minor, &[[100.0, 600.0], [1100.0, 600.0]]);
        let lamps = lamps_on(TileRoads { roads: vec![street], buildings: houses(25.0), mapped: vec![], ..Default::default() });
        let expected = 1000.0 / RoadClass::Minor.spacing_m();
        assert!((lamps.len() as f64) <= expected + 1.0 && lamps.len() as f64 >= expected - 3.0, "{}", lamps.len());
        let sides: Vec<bool> = lamps.iter().map(|l| l.at[1] * SIZE > 600.0).collect();
        assert!(sides.iter().all(|&s| s == sides[0]), "one side");
        assert!(lamps.iter().all(|l| ((l.at[1] * SIZE - 600.0).abs() - RoadClass::Minor.offset_m()).abs() < 1e-6));
        let main = road(RoadClass::Primary, &[[100.0, 600.0], [1100.0, 600.0]]);
        let lamps = lamps_on(TileRoads { roads: vec![main], buildings: houses(25.0), mapped: vec![], ..Default::default() });
        let expected = 1000.0 / RoadClass::Primary.spacing_m();
        assert!((lamps.len() as f64) <= expected + 1.0 && lamps.len() as f64 >= expected - 3.0, "{}", lamps.len());
        let north = lamps.iter().filter(|l| l.at[1] * SIZE < 600.0).count();
        assert!(north.abs_diff(lamps.len() - north) <= 2, "staggered: {north} of {}", lamps.len());
        let mut xs: Vec<f64> = lamps.iter().map(|l| l.at[0] * SIZE).collect();
        xs.sort_by(f64::total_cmp);
        let gaps: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.iter().all(|g| (*g - 30.0).abs() < 1e-6 || (*g - 60.0).abs() < 1e-6), "{gaps:?}");
    }

    /// A country road through fields is dark; through a village it is lit; a motorway is lit only
    /// in a town.
    #[test]
    fn only_built_up_places_are_lit() {
        let country = road(RoadClass::Secondary, &[[0.0, 600.0], [1249.0, 600.0]]);
        let farms: Vec<[f64; 2]> = vec![[300.0, 500.0], [900.0, 700.0]];
        assert!(lamps_on(TileRoads { roads: vec![country.clone()], buildings: farms, mapped: vec![], ..Default::default() }).is_empty());
        let village: Vec<[f64; 2]> = (0..60).map(|i| [500.0 + (i % 10) as f64 * 20.0, 520.0 + (i / 10) as f64 * 30.0]).collect();
        let lit = lamps_on(TileRoads { roads: vec![country], buildings: village, mapped: vec![], ..Default::default() });
        assert!(lit.len() > 4, "{}", lit.len());
        assert!(lit.iter().all(|l| (l.at[0] * SIZE - 600.0).abs() < 450.0), "lit only near the village");
        let motorway = road(RoadClass::Motorway, &[[0.0, 600.0], [1249.0, 600.0]]);
        let suburb = houses(40.0);
        let town = houses(25.0);
        assert!(lamps_on(TileRoads { roads: vec![motorway.clone()], buildings: suburb, mapped: vec![], ..Default::default() }).is_empty());
        assert!(!lamps_on(TileRoads { roads: vec![motorway], buildings: town, mapped: vec![], ..Default::default() }).is_empty());
    }

    /// A dense grid of streets reads as built up with no buildings mapped; one street alone does
    /// not.
    #[test]
    fn a_grid_of_streets_is_built_up() {
        let grid: Vec<Road> =
            (0..12).flat_map(|i| [road(RoadClass::Minor, &[[0.0, i as f64 * 100.0 + 50.0], [1249.0, i as f64 * 100.0 + 50.0]]), road(RoadClass::Minor, &[[i as f64 * 100.0 + 50.0, 0.0], [i as f64 * 100.0 + 50.0, 1249.0]])]).collect();
        let roads = TileRoads { roads: grid, buildings: vec![], mapped: vec![], ..Default::default() };
        let d = Density::new(&roads, SIZE);
        assert!(d.at([600.0, 600.0]) > 1.0, "{}", d.at([600.0, 600.0]));
        let one = TileRoads { roads: vec![road(RoadClass::Minor, &[[0.0, 600.0], [1249.0, 600.0]])], buildings: vec![], mapped: vec![], ..Default::default() };
        assert!(Density::new(&one, SIZE).at([600.0, 600.0]) < 0.1);
    }

    /// A mapped lamp stands where it is, lit even in the country, and no lamp is made up beside it.
    #[test]
    fn mapped_lamps_stand_and_keep_others_off() {
        let street = road(RoadClass::Minor, &[[100.0, 600.0], [1100.0, 600.0]]);
        let mapped = vec![[400.0, 604.0], [430.0, 604.0]];
        let lamps = lamps_on(TileRoads { roads: vec![street.clone()], buildings: houses(25.0), mapped: mapped.clone(), ..Default::default() });
        let m: Vec<&Lamp> = lamps.iter().filter(|l| l.mapped).collect();
        assert_eq!(m.len(), 2);
        for l in lamps.iter().filter(|l| !l.mapped) {
            let p = [l.at[0] * SIZE, l.at[1] * SIZE];
            assert!(mapped.iter().all(|q| (q[0] - p[0]).hypot(q[1] - p[1]) >= 0.6 * RoadClass::Minor.spacing_m()), "{p:?}");
        }
        let alone = lamps_on(TileRoads { roads: vec![street], buildings: vec![], mapped: vec![[400.0, 604.0]], ..Default::default() });
        assert_eq!(alone.len(), 1);
        assert!(alone[0].mapped && alone[0].head_m == RoadClass::Minor.head_m());
    }

    /// The same tile gives the same lamps; coarser tiles keep fewer ones; lamps are of
    /// every kind over a city.
    #[test]
    fn lamps_are_the_same_each_time_and_thin_out_further_off() {
        let grid: Vec<Road> = (0..12).map(|i| road(RoadClass::Minor, &[[0.0, i as f64 * 100.0 + 50.0], [1249.0, i as f64 * 100.0 + 50.0]])).collect();
        let roads = TileRoads { roads: grid, buildings: houses(25.0), mapped: vec![], ..Default::default() };
        let a = place(TILE, SIZE, &roads);
        assert_eq!(a, place(TILE, SIZE, &roads));
        let coarse = place(TileIndex { z: 12, ..TILE }, SIZE, &roads);
        assert!((coarse.len() as f64) < 0.6 * a.len() as f64, "{} {}", coarse.len(), a.len());
        assert_eq!(thinning(14), 1.0);
        assert!((thinning(12) - 2.0).abs() < 1e-12);
        let mut kinds = std::collections::HashSet::new();
        for x in 0..40 {
            for y in 0..40 {
                kinds.insert(kind_at(TILE, SIZE, [f64::from(x) * 700.0, f64::from(y) * 700.0], x % 2 == 0));
            }
        }
        assert_eq!(kinds.len(), 3);
        assert!(decode(TileIndex { z: 11, ..TILE }, &[], false).is_empty());
    }

    /// The same place has the same kind of lamps seen from any tile: from a tile of zoom 14 or of
    /// zoom 16, and either side of the seam between two rows of tiles.
    #[test]
    fn districts_are_the_world_s_not_the_tile_s() {
        let coarse = TileIndex { x: 9006, y: 4816, z: 14 };
        let size14 = bridges::metres_per_unit(coarse);
        let mut differ = 0;
        for a in 0..16u32 {
            for b in 0..16u32 {
                // a zoom 16 tile inside, and a place in it
                let fine = TileIndex { x: coarse.x * 4 + a % 4, y: coarse.y * 4 + b % 4, z: 16 };
                let size16 = bridges::metres_per_unit(fine);
                let p16 = [(f64::from(a) + 0.5) / 16.0 * size16, (f64::from(b) + 0.37) / 16.0 * size16];
                let share = [(f64::from(fine.x - coarse.x * 4) + p16[0] / size16) / 4.0, (f64::from(fine.y - coarse.y * 4) + p16[1] / size16) / 4.0];
                let p14 = [share[0] * size14, share[1] * size14];
                for major in [false, true] {
                    assert_eq!(kind_at(coarse, size14, p14, major), kind_at(fine, size16, p16, major), "{a} {b}");
                }
            }
        }
        // across the seam: the same places from the row above (past its foot) and the row below
        let below = TileIndex { y: coarse.y + 1, ..coarse };
        let size_below = bridges::metres_per_unit(below);
        for k in 0..400 {
            let x = f64::from(k) / 400.0;
            for dy in [-30.0, -5.0, 5.0, 30.0] {
                let above_p = [x * size14, size14 + dy * size14 / size_below];
                let below_p = [x * size_below, dy];
                if kind_at(coarse, size14, above_p, false) != kind_at(below, size_below, below_p, false) {
                    differ += 1;
                }
            }
        }
        assert_eq!(differ, 0);
        // (districts of about 700 m: a tile of 1.2 km holds a few)
        let kinds: std::collections::HashSet<[u64; 2]> =
            (0..50).flat_map(|i| (0..50).map(move |j| [f64::from(i) * 25.0, f64::from(j) * 25.0])).map(|p| world_cell(lat_lon(coarse, size14, p), 700.0)).collect();
        assert!((2..=12).contains(&kinds.len()), "{}", kinds.len());
    }

    /// A bridge's lamps stand on its deck.
    #[test]
    fn lamps_on_a_bridge_stand_on_its_deck() {

        let bridge = Road { class: RoadClass::Primary, points: vec![[100.0, 600.0], [1100.0, 600.0]], oneway: false, deck_m: 6.0, lanes: Lanes::default(), heights: Vec::new() };
        let lamps = lamps_on(TileRoads { roads: vec![bridge], buildings: houses(25.0), mapped: vec![], ..Default::default() });
        let middle = lamps.iter().filter(|l| (l.at[0] * SIZE - 600.0).abs() < 200.0);
        assert!(middle.clone().count() > 3 && middle.clone().all(|l| (l.base_m - 6.0).abs() < 1e-9));
        assert!(lamps.iter().all(|l| l.base_m <= 6.0 + 1e-9 && l.base_m >= 0.0));
    }

    /// A bridge of two ways joined end to end, going on past the tile's edge, rises from where a
    /// road on the ground meets it and stays up where its ways meet and at the edge, as the ground
    /// draws its deck (`bridges::bridge_parts`).
    #[test]
    fn a_bridge_of_several_ways_stays_up_where_they_meet() {
        let deck = |points: &[[f64; 2]]| Road { class: RoadClass::Primary, points: points.to_vec(), oneway: false, deck_m: 8.0, lanes: Lanes::default(), heights: Vec::new() };
        let ground = road(RoadClass::Primary, &[[0.0, 600.0], [100.0, 600.0]]);
        let first = deck(&[[100.0, 600.0], [600.0, 600.0]]);
        let second = deck(&[[600.0, 600.0], [SIZE, 600.0]]);
        let lamps = lamps_on(TileRoads { roads: vec![ground, first, second], buildings: houses(25.0), ..Default::default() });
        let x = |l: &Lamp| l.at[0] * SIZE;
        let on = |from: f64, to: f64| lamps.iter().filter(move |l| (from..to).contains(&x(l)));
        assert!(on(500.0, 700.0).count() >= 4 && on(500.0, 700.0).all(|l| (l.base_m - 8.0).abs() < 1e-9), "where the ways meet");
        assert!(on(1100.0, SIZE).count() >= 3 && on(1100.0, SIZE).all(|l| (l.base_m - 8.0).abs() < 1e-9), "by the tile's edge");
        assert!(on(100.0, 150.0).all(|l| l.base_m < 4.0), "rising from the ground");
        assert!(on(0.0, 100.0).all(|l| l.base_m == 0.0));
        // the heights the ground gives the deck there, piece by piece
        let reach = deck_reaches(&TileRoads { roads: vec![deck(&[[100.0, 600.0], [600.0, 600.0]]), deck(&[[600.0, 600.0], [SIZE, 600.0]])], ..Default::default() }, SIZE);
        let first = reach[0].expect("on a bridge");
        assert_eq!(first.ends[0], 0.0);
        assert!((first.ends[1] - 500.0).abs() < 1e-9 && reach[1].expect("on a bridge").ends[1].is_finite());
    }

    /// Two carriageways of a motorway 30 m apart and a link beside them share one row of lamps;
    /// two motorways far apart keep theirs.
    #[test]
    fn a_motorway_s_carriageways_share_their_lamps() {
        let way = |y: f64, east: bool| {
            let (a, b) = if east { ([0.0, y], [SIZE - 1.0, y]) } else { ([SIZE - 1.0, y], [0.0, y]) };
            Road { class: RoadClass::Motorway, points: vec![a, b], oneway: true, deck_m: 0.0, lanes: Lanes::default(), heights: Vec::new() }
        };
        let one = lamps_on(TileRoads { roads: vec![way(600.0, true)], buildings: houses(20.0), ..Default::default() }).len();
        let twin = lamps_on(TileRoads { roads: vec![way(600.0, true), way(630.0, false), way(615.0, true)], buildings: houses(20.0), ..Default::default() }).len();
        let apart = lamps_on(TileRoads { roads: vec![way(300.0, true), way(900.0, false)], buildings: houses(20.0), ..Default::default() }).len();
        assert!(one > 15 && twin <= one + 2, "{one} {twin}");
        assert!(apart + 4 >= 2 * one, "{one} {apart}");
    }

    /// A building's courtyard is not another building; the outer rings of a polygon of several
    /// are, whichever way they are wound.
    #[test]
    fn courtyards_are_not_buildings() {
        let square = |x: f64, s: f64, cw: bool| {
            let r = vec![(x, 0.0), (x + s, 0.0), (x + s, s), (x, s), (x, 0.0)];
            if cw { r } else { r.into_iter().rev().collect() }
        };
        for cw in [true, false] {
            let rings = vec![square(0.0, 10.0, cw), square(2.0, 4.0, !cw), square(20.0, 10.0, cw)];
            assert_eq!(outer_rings(&rings).count(), 2);
        }
    }

    /// A lamp's spread is about the side of the square each lamp of a grid of streets has to
    /// itself; a lone road's lamps have far more room.
    #[test]
    fn spread_is_the_room_each_lamp_has() {
        let grid: Vec<Road> = (0..12).flat_map(|i| [road(RoadClass::Minor, &[[0.0, i as f64 * 100.0 + 50.0], [1249.0, i as f64 * 100.0 + 50.0]]), road(RoadClass::Minor, &[[i as f64 * 100.0 + 50.0, 0.0], [i as f64 * 100.0 + 50.0, 1249.0]])]).collect();
        let lamps = lamps_on(TileRoads { roads: grid, buildings: houses(25.0), ..Default::default() });
        let middle: Vec<f64> = lamps.iter().filter(|l| (0.3..0.7).contains(&l.at[0]) && (0.3..0.7).contains(&l.at[1])).map(|l| l.spread_m).collect();
        let mean = middle.iter().sum::<f64>() / middle.len() as f64;
        // (two streets of lamps 42 m apart a 100 m block: 100² / (2 · 100 / 42) m² each)
        let expected = (100.0f64 * 100.0 / (200.0 / RoadClass::Minor.spacing_m())).sqrt();
        assert!((mean / expected - 1.0).abs() < 0.25, "{mean} {expected}");
        let lone = lamps_on(TileRoads { roads: vec![road(RoadClass::Minor, &[[0.0, 600.0], [1249.0, 600.0]])], buildings: houses(25.0), ..Default::default() });
        assert!(lone.iter().all(|l| l.spread_m > 2.0 * expected), "{}", lone[0].spread_m);
    }


    /// No lamp stands on an apron or by a taxiway, but the street outside them is lit; a service
    /// road stays dark further off them (the apron's edge road, the perimeter road), and is lit
    /// clear of them.
    #[test]
    fn no_lamps_airside() {
        let street = road(RoadClass::Minor, &[[100.0, 600.0], [1100.0, 600.0]]);
        let apron = vec![[300.0, 500.0], [500.0, 500.0], [500.0, 700.0], [300.0, 700.0]];
        let taxiway = vec![[800.0, 0.0], [800.0, 1249.0]];
        let roads = TileRoads { roads: vec![street], buildings: houses(20.0), aprons: vec![apron], taxiways: vec![taxiway], ..Default::default() };
        let lamps = lamps_on(roads.clone());
        assert!(lamps.len() > 10, "{}", lamps.len());
        for l in &lamps {
            let x = l.at[0] * SIZE;
            assert!(!(300.0..=500.0).contains(&x) && (x - 800.0).abs() >= AIRSIDE_M - 5.0, "{x}");
        }
        let minor = RoadClass::Minor;
        assert!(roads.airside([400.0, 600.0], minor) && roads.airside([820.0, 100.0], minor) && !roads.airside([200.0, 600.0], minor));
        // the service road along the apron's edge, 50 m off it, and the one 100 m off the
        // taxiway are airside; the one 200 m off both is not
        let service = RoadClass::Service;
        assert!(!roads.airside([250.0, 600.0], minor) && roads.airside([250.0, 600.0], service));
        assert!(!roads.airside([900.0, 100.0], minor) && roads.airside([900.0, 100.0], service));
        assert!(!roads.airside([1050.0, 1000.0], service));
        let edge = road(RoadClass::Service, &[[260.0, 750.0], [540.0, 750.0]]);
        let away = road(RoadClass::Service, &[[100.0, 1000.0], [600.0, 1000.0]]);
        let lamps = lamps_on(TileRoads { roads: vec![edge, away], ..roads });
        assert!(lamps.len() > 8 && lamps.iter().all(|l| l.at[1] * SIZE > 900.0), "{}", lamps.len());
    }

    /// The airside of SFO (an OpenFreeMap tile at zoom 14 of the night views', when they are
    /// fetched: `RUSTRADAR_NIGHT_TILES` the folder of their tiles): no lamp on its aprons or
    /// within reach of its taxiways, and the service roads round its piers are dark, while the
    /// streets of San Bruno beside it are lit.
    #[test]
    fn sfo_s_airside_is_dark() {
        let Some(dir) = std::env::var_os("RUSTRADAR_NIGHT_TILES") else { return };
        let tile = TileIndex { x: 2621, y: 6341, z: 14 };
        let Ok(bytes) = std::fs::read(std::path::Path::new(&dir).join("openfreemap/14/2621/6341.pbf")) else { return };
        let size = bridges::metres_per_unit(tile);
        let roads = read_omt(&bytes, size);
        let lamps = decode(tile, &bytes, false);
        assert!(!roads.aprons.is_empty() && !roads.taxiways.is_empty());
        let airside = Airside::new(&roads);
        let at = |l: &Lamp| [l.at[0] * size, l.at[1] * size];
        let near_apron = |p: [f64; 2]| roads.aprons.iter().any(|r| distance_to_ring(r, p) < APRON_SERVICE_M);
        let near_taxiway = |p: [f64; 2]| roads.taxiways.iter().any(|l| distance_to(l, p).is_some_and(|d| d < AIRSIDE_M));
        let service: Vec<&Lamp> = lamps.iter().filter(|l| !l.mapped && l.head_m == RoadClass::Service.head_m()).collect();
        eprintln!("{} lamps, {} on service roads", lamps.len(), service.len());
        assert!(lamps.len() > 500, "{}", lamps.len());
        assert!(lamps.iter().all(|l| !near_taxiway(at(l)) && !airside.at(at(l), RoadClass::Minor)));
        assert!(service.iter().all(|l| !near_apron(at(l))));
    }

    fn fixture(path: &str) -> Option<Vec<u8>> {
        std::fs::read(format!("{}/../map/tests/data/tiles/{path}", env!("CARGO_MANIFEST_DIR"))).ok()
    }

    /// Stockholm's middle (an OpenFreeMap fixture tile at zoom 14) is lit all over with a few
    /// thousand lamps, most of them made up along the streets at about their spacing.
    #[test]
    fn stockholm_s_streets_are_lit() {
        let tile = TileIndex { x: 9014, y: 4818, z: 14 };
        let Some(bytes) = fixture(&format!("openfreemap/{}/{}/{}.pbf", tile.z, tile.x, tile.y)) else { return };
        let size = bridges::metres_per_unit(tile);
        let roads = read_omt(&bytes, size);
        let lamps = decode(tile, &bytes, false);
        let lit_m: f64 = roads.roads.iter().map(|r| r.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum::<f64>()).sum();
        eprintln!("{} roads, {:.1} km, {} buildings, {} lamps", roads.roads.len(), lit_m / 1000.0, roads.buildings.len(), lamps.len());
        assert!(roads.buildings.len() > 500, "{}", roads.buildings.len());
        assert!(lamps.len() > 500, "{}", lamps.len());
        // (most of the roads are lit: lamps every 30 to 45 m of them, less the ones too close at
        // crossings)
        assert!((lamps.len() as f64) > 0.5 * lit_m / 45.0 && (lamps.len() as f64) < lit_m / 25.0, "{} lamps over {lit_m} m", lamps.len());
        assert!(lamps.iter().all(|l| (0.0..1.0).contains(&l.at[0]) && (0.0..1.0).contains(&l.at[1])));
    }

    /// Close in on Östermalm (a Streets GL fixture tile at zoom 16): the mapped lamps stand, the
    /// streets are lit.
    #[test]
    fn streets_gl_s_mapped_lamps_stand() {
        let tile = TileIndex { x: 36062, y: 19273, z: 16 };
        let Some(bytes) = fixture(&format!("streets-gl/{}/{}/{}.pbf", tile.z, tile.x, tile.y)) else { return };
        let roads = read_sgl(tile, &bytes, bridges::metres_per_unit(tile));
        let lamps = decode(tile, &bytes, true);
        let mapped = lamps.iter().filter(|l| l.mapped).count();
        eprintln!("{} roads, {} buildings, {} mapped, {} lamps", roads.roads.len(), roads.buildings.len(), roads.mapped.len(), lamps.len());
        assert!(!roads.mapped.is_empty() && mapped > 0 && mapped <= roads.mapped.len());
        assert!(lamps.len() > mapped);
    }
}
