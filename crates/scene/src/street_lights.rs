//! Street lamps for the realistic map at night: where they stand along a tile's roads, how high,
//! in what light, and which roads are lit at all. The map's `street_lights` layer decodes each
//! tile with [`decode`] on the worker pool and draws the lamps as glows with their light on the
//! ground round them.
//!
//! - **Roads.** OpenMapTiles' `transportation` lines (OpenFreeMap, zooms up to 14) or Streets GL's
//!   `highways` (zoom 16, close in), read into a [`RoadClass`]: motorways to residential streets,
//!   pedestrian streets and plain service roads (no driveways or parking aisles, no tracks, paths
//!   or tunnels). A bridge's lamps stand on its deck (`bridges::omt_deck`, `bridges::rise`).
//! - **Spacing** by class ([`RoadClass::spacing_m`]): about 30 m on the main roads, 40 m on
//!   residential streets, closer on pedestrian streets; staggered from side to side on two-way main
//!   roads, along one side of a minor street, on the outer edge of a one-way carriageway. Each road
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
//! - **Light.** High-pressure sodium orange, warm white or neutral white LEDs ([`LampKind`]), chosen
//!   by neighbourhood (towns change their lamps a district at a time) and road (the main roads and
//!   the side streets of a district apart), a little brighter or dimmer each; a few are out.
//!
//! Everything is a pure function of the tile's bytes and its index: the same lamps every time.

use rustradar_core::mvt::{self, GeomType};

use crate::bridges::{self, Properties, omt_deck, rise};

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
            RoadClass::Tertiary => 0.8,
            RoadClass::Minor | RoadClass::Service => 0.7,
            RoadClass::Pedestrian => 0.6,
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
}

impl TileRoads {
    /// Whether `p` is airside: on an apron or within [`AIRSIDE_M`] of a runway's or taxiway's
    /// line.
    pub fn airside(&self, p: [f64; 2]) -> bool {
        let inside = self.aprons.iter().filter(|r| within_box(r, p)).filter(|r| contains(r, p)).count() % 2 == 1;
        inside || self.taxiways.iter().any(|l| distance_to(l, p).is_some_and(|d| d < AIRSIDE_M))
    }
}

/// No street lamp stands within this many metres of a runway's or taxiway's line.
pub const AIRSIDE_M: f64 = 45.0;

/// Whether `p` is within the box round `ring`.
fn within_box(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for q in ring {
        lo = [lo[0].min(q[0]), lo[1].min(q[1])];
        hi = [hi[0].max(q[0]), hi[1].max(q[1])];
    }
    p[0] >= lo[0] && p[0] <= hi[0] && p[1] >= lo[1] && p[1] <= hi[1]
}

/// Whether `p` is inside `ring` (even-odd).
fn contains(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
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
    let roads = if sgl { read_sgl(bytes, size_m) } else { read_omt(bytes, size_m) };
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
                    out.buildings.extend(f.rings().iter().filter(|r| ring_area(r).abs() > 0.0).filter_map(|r| r.first().copied().map(metres)));
                }
                continue;
            }
            if f.kind != GeomType::LineString || f.text("brunnel") == Some("tunnel") {
                continue;
            }
            let Some(class) = f.text("class").and_then(|c| RoadClass::omt(c, f.text("subclass"), f.text("service"))) else { continue };
            let deck_m = if f.text("brunnel") == Some("bridge") {
                let p: Properties = f.json_properties();
                omt_deck(&p, &|key| f.num(key))
            } else {
                0.0
            };
            let oneway = f.num("oneway").is_some_and(|o| o != 0.0);
            for line in f.lines() {
                out.roads.push(Road { class, points: line.into_iter().map(metres).collect(), oneway, deck_m });
            }
        }
    }
    out
}

/// Streets GL's roads, buildings and mapped lamps in a tile `size_m` metres across.
pub fn read_sgl(bytes: &[u8], size_m: f64) -> TileRoads {
    let mut out = TileRoads::default();
    for layer in mvt::layers_named(bytes, &[SGL_ROADS, SGL_BUILDINGS, SGL_POINTS, SGL_AREAS]) {
        let k = size_m / layer.extent;
        let metres = |(x, y): (f64, f64)| [x * k, y * k];
        for f in layer.features() {
            match layer.name {
                SGL_BUILDINGS if f.kind == GeomType::Polygon => {
                    out.buildings.extend(f.rings().iter().filter(|r| ring_area(r).abs() > 0.0).filter_map(|r| r.first().copied().map(metres)));
                }
                SGL_POINTS if f.text("type") == Some("streetLamp") => out.mapped.extend(f.points().map(metres)),
                SGL_AREAS if f.kind == GeomType::Polygon && f.text("type") == Some("apron") => {
                    out.aprons.extend(f.rings().into_iter().map(|r| r.into_iter().map(metres).collect()));
                }
                SGL_ROADS if f.kind == GeomType::LineString && matches!(f.text("pathType"), Some("runway" | "taxiway")) => {
                    out.taxiways.extend(f.lines().into_iter().map(|l| l.into_iter().map(metres).collect()));
                }
                SGL_ROADS if f.kind == GeomType::LineString && f.text("type") == Some("path") => {
                    let Some(class) = f.text("pathType").and_then(RoadClass::sgl) else { continue };
                    let oneway = f.flag("oneway");
                    for line in f.lines() {
                        out.roads.push(Road { class, points: line.into_iter().map(metres).collect(), oneway, deck_m: 0.0 });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// A ring's area by the shoelace in tile units, y down (positive for an outer ring by MVT's rule,
/// but Streets GL winds its rings either way: each ring with an area counts as a building).
fn ring_area(ring: &[(f64, f64)]) -> f64 {
    ring.windows(2).map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1).sum::<f64>() / 2.0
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
        for &b in roads.buildings.iter().chain(&roads.mapped) {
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

/// Where in the world a tile's place is, in whole cells of `cell_m` metres (the tile's own metres
/// a unit: near enough the same at every zoom for districts).
fn world_cell(tile: TileIndex, size_m: f64, [x, y]: [f64; 2], cell_m: f64) -> [u64; 2] {
    let wx = f64::from(tile.x) * size_m + x;
    let wy = f64::from(tile.y) * size_m + y;
    [(wx / cell_m).floor() as i64 as u64, (wy / cell_m).floor() as i64 as u64]
}

/// The kind of lamps in the district round `p` on a main road or a side street: sodium in some
/// districts, LEDs, warm or neutral, in others.
pub fn kind_at(tile: TileIndex, size_m: f64, p: [f64; 2], major: bool) -> LampKind {
    let [cx, cy] = world_cell(tile, size_m, p, 2500.0);
    let sodium_share = 0.15 + 0.7 * unit(&[cx, cy, 1]);
    let [dx, dy] = world_cell(tile, size_m, p, 700.0);
    let r = unit(&[dx, dy, u64::from(major)]);
    if r < sodium_share {
        LampKind::Sodium
    } else if unit(&[dx, dy, 7 + u64::from(major)]) < 0.65 {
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

/// The lamps of a tile `size_m` across from what it holds.
pub fn place(tile: TileIndex, size_m: f64, roads: &TileRoads) -> Vec<Lamp> {
    let density = Density::new(roads, size_m);
    let thin = thinning(tile.z);
    let tile_seed = [u64::from(tile.x), u64::from(tile.y), u64::from(tile.z)];
    let inside = |[x, y]: [f64; 2]| x >= 0.0 && y >= 0.0 && x < size_m && y < size_m;
    let share = |[x, y]: [f64; 2]| [x / size_m, y / size_m];
    let mut lamps = Vec::new();
    let mut placed = Placed::new(16.0);
    let mut mapped = Placed::new(16.0);

    // the mapped lamps, as the nearest road's (a park's path lamps where there is none)
    for (n, &p) in roads.mapped.iter().enumerate() {
        if !inside(p) {
            continue;
        }
        let near = roads.roads.iter().filter(|r| r.deck_m == 0.0).filter_map(|r| distance_to(&r.points, p).map(|d| (d, r.class))).filter(|(d, _)| *d < 30.0);
        let class = near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, c)| c);
        let (kind, head_m, intensity, spacing_m) = match class {
            Some(c) => (kind_at(tile, size_m, p, c.major()), c.head_m(), c.intensity(), c.spacing_m()),
            None => (LampKind::WarmLed, RoadClass::Pedestrian.head_m(), 0.6, RoadClass::Pedestrian.spacing_m()),
        };
        let jitter = 0.85 + 0.3 * unit(&[tile_seed[0], tile_seed[1], tile_seed[2], n as u64, 3]);
        lamps.push(Lamp { at: share(p), pool_at: share(p), base_m: 0.0, head_m, kind, intensity: intensity * jitter, spacing_m, mapped: true });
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
        let total: f64 = road.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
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
                let s = next - along;
                let side = side_of(k);
                let off = class.offset_m() * side;
                let p = [a[0] + t[0] * s + right[0] * off, a[1] + t[1] * s + right[1] * off];
                let pool = [p[0] - right[0] * off * POOL_IN, p[1] - right[1] * off * POOL_IN];
                let n = k as u64;
                k += 1;
                next += spacing;
                if !inside(p) || density.at(p) < class.needs() || roads.airside(p) {
                    continue;
                }
                let r = unit(&[tile_seed[0], tile_seed[1], tile_seed[2], i as u64, n]);
                if r < OUT || mapped.near(p, (0.6 * spacing).max(14.0)) || placed.near(p, (0.45 * spacing).max(8.0)) {
                    continue;
                }
                let base_m = if road.deck_m > 0.0 { rise(next - spacing, total, road.deck_m, [false, false]) } else { 0.0 };
                let jitter = 0.85 + 0.3 * unit(&[r.to_bits(), 5]);
                lamps.push(Lamp {
                    at: share(p),
                    pool_at: share(pool),
                    base_m,
                    head_m: class.head_m(),
                    kind: kind_at(tile, size_m, p, class.major()),
                    intensity: intensity * jitter,
                    spacing_m: spacing,
                    mapped: false,
                });
                placed.add(p);
            }
            along += len;
        }
    }
    lamps
}

/// How far `p` is from the line `points`, metres; none for a line of no segment.
fn distance_to(points: &[[f64; 2]], p: [f64; 2]) -> Option<f64> {
    points
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let l2 = d[0] * d[0] + d[1] * d[1];
            let t = if l2 > 0.0 { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
            (a[0] + d[0] * t - p[0]).hypot(a[1] + d[1] * t - p[1])
        })
        .reduce(f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE: TileIndex = TileIndex { x: 9006, y: 4816, z: 14 };
    const SIZE: f64 = 1250.0;

    fn road(class: RoadClass, points: &[[f64; 2]]) -> Road {
        Road { class, points: points.to_vec(), oneway: false, deck_m: 0.0 }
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

    /// A bridge's lamps stand on its deck.
    #[test]
    fn lamps_on_a_bridge_stand_on_its_deck() {
        let bridge = Road { class: RoadClass::Primary, points: vec![[100.0, 600.0], [1100.0, 600.0]], oneway: false, deck_m: 6.0 };
        let lamps = lamps_on(TileRoads { roads: vec![bridge], buildings: houses(25.0), mapped: vec![], ..Default::default() });
        let middle = lamps.iter().filter(|l| (l.at[0] * SIZE - 600.0).abs() < 200.0);
        assert!(middle.clone().count() > 3 && middle.clone().all(|l| (l.base_m - 6.0).abs() < 1e-9));
        assert!(lamps.iter().all(|l| l.base_m <= 6.0 + 1e-9 && l.base_m >= 0.0));
    }

    /// No lamp stands on an apron or by a taxiway, but the service road outside them is lit.
    #[test]
    fn no_lamps_airside() {
        let service = road(RoadClass::Service, &[[100.0, 600.0], [1100.0, 600.0]]);
        let apron = vec![[300.0, 500.0], [500.0, 500.0], [500.0, 700.0], [300.0, 700.0]];
        let taxiway = vec![[800.0, 0.0], [800.0, 1249.0]];
        let roads = TileRoads { roads: vec![service], buildings: houses(20.0), aprons: vec![apron], taxiways: vec![taxiway], ..Default::default() };
        let lamps = lamps_on(roads.clone());
        assert!(lamps.len() > 10, "{}", lamps.len());
        for l in &lamps {
            let x = l.at[0] * SIZE;
            assert!(!(300.0..=500.0).contains(&x) && (x - 800.0).abs() >= AIRSIDE_M - 5.0, "{x}");
        }
        assert!(roads.airside([400.0, 600.0]) && roads.airside([820.0, 100.0]) && !roads.airside([200.0, 600.0]));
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
        let roads = read_sgl(&bytes, bridges::metres_per_unit(tile));
        let lamps = decode(tile, &bytes, true);
        let mapped = lamps.iter().filter(|l| l.mapped).count();
        eprintln!("{} roads, {} buildings, {} mapped, {} lamps", roads.roads.len(), roads.buildings.len(), roads.mapped.len(), lamps.len());
        assert!(!roads.mapped.is_empty() && mapped > 0 && mapped <= roads.mapped.len());
        assert!(lamps.len() > mapped);
    }
}
