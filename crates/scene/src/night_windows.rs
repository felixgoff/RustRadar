//! Lit windows at night on the realistic map: which rooms of a building are lit, in what light,
//! and how that is told apart far off. The GPU side is `building.wgsl`'s `night_windows` (the map
//! crate); this module is its CPU twin, bit for bit where it hashes, so the tests can hold the
//! picture to it. Keep the two in step (the map crate's tests compare their constants).
//!
//! The model, for a building of a [`WindowKind`] at a place's hour:
//! - **What it is:** what the map says it is, else what its shape says; a big block or a tower of
//!   no mapped kind is told apart by whether it stands at an aerodrome (within [`AIRSIDE_M`] of a
//!   runway: [`WindowKind::at`]), where a big block is a terminal or a hangar and a tower a hotel.
//! - **How many rooms:** the kind's share of rooms lit at the hour ([`rooms_lit`], from the place's
//!   mean solar time: offices empty out after six, homes light up through the evening and go dark
//!   after midnight, shops close, terminals and stations stay lit, some of their sections dark),
//!   each building its own share round it ([`building_share`]).
//! - **Which:** rooms come in suites of a few bays on a storey ([`suite_bays`]), each suite lit or
//!   not as a whole (most of its windows lit, a few of the dark ones'; a hall's sections of glazing
//!   all or none), each storey a little more or less lit than its building, and the suites' joints
//!   shifted storey by storey, so lit windows cluster in runs and floors as an occupied building's
//!   do ([`Wall::window_on`]).
//! - **In what light:** each suite's own, warm (a share of it amber), warm white or cool white by
//!   kind ([`Wall::tint`]), each pane a little brighter or dimmer. A hall's or a glass tower's
//!   glazing is a ribbon along each storey between thin mullions (three panes a bay), a hall's in
//!   the rows of its façade's windows by day: the glass dim, the room behind it seen through it,
//!   and a bright strip of ceiling lights along its top ([`GLASS_FILL`], [`CEILING_STRIP`]); a
//!   hall's ground storey (an apron's service rooms) dimmer ([`HALL_GROUND`]).
//! - **Far off:** along each of a wall's two axes on its own, where a window (or a storey) is under
//!   [`BLOCK_PX`] pixels, the wall is cut into blocks of `2ⁿ` windows (and `2ᵐ` storeys), each
//!   block's light (the mean light of the suite of the window at its middle over the share of its
//!   area glazed: [`Wall::block_light`]) gathered into one dot at its middle window's place, at
//!   least a pixel big (a glazed block's into a line at its middle storey's ceiling): the clusters
//!   stay, far buildings read as a speckle of single lights, their mean light stays the windows',
//!   and nothing flickers as the camera moves (the blocks are fixed to the wall). Two levels are
//!   blended by the fraction of a level on each axis; past [`MAX_LEVEL`] the wall fades to its
//!   mean light ([`Wall::mean_light`]).

/// What a building's windows are lit like at night (`RealisticVertex::style`'s third byte for a
/// wall, low bits: [`KIND_BITS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WindowKind {
    /// Homes and hotels: lit through the evening, dark after midnight; warm light.
    Residential = 0,
    /// Offices, schools, public buildings, palaces: lit in working hours, a few late; cool light.
    Office = 1,
    /// Shops: lit until closing; mixed light.
    Commercial = 2,
    /// Glazed halls (airport terminals, stations, stadiums): ribbons of glass with their ceiling
    /// lights, lit all evening and much of the night, some sections dark.
    Hall = 3,
    /// No lit windows (sheds, warehouses, hangars, churches, castles, garages, low big boxes).
    Dark = 4,
    /// A big block of no mapped kind 15 to 45 m high: a [`Self::Hall`] at an aerodrome (a terminal,
    /// a pier), an [`Self::Office`] anywhere else (a museum, a hospital, a ministry, a palace).
    Block = 5,
    /// A tower of no mapped kind: a [`Self::Residential`] at an aerodrome (a hotel), an
    /// [`Self::Office`] anywhere else.
    Tower = 6,
}

/// The bits of a wall's third style byte that hold its [`WindowKind`]; the rest hold
/// [`SEED_SHIFT`]ed bits of the building's own seed.
pub const KIND_BITS: u8 = 7;
pub const SEED_SHIFT: u32 = 3;

/// A building stands at an aerodrome within this many metres of a runway's centreline (a
/// terminal, a pier, a hangar or an airport hotel; `building.wgsl` works it out per wall vertex
/// from the runways in view).
pub const AIRSIDE_M: f64 = 2500.0;

impl WindowKind {
    pub fn from_code(code: u8) -> WindowKind {
        match code & KIND_BITS {
            0 => WindowKind::Residential,
            1 => WindowKind::Office,
            2 => WindowKind::Commercial,
            3 => WindowKind::Hall,
            5 => WindowKind::Block,
            6 => WindowKind::Tower,
            _ => WindowKind::Dark,
        }
    }

    /// The kind lit at night: a [`Self::Block`] or a [`Self::Tower`] by whether it stands at an
    /// aerodrome (`airside`), the others as they are.
    pub fn at(self, airside: bool) -> WindowKind {
        match (self, airside) {
            (WindowKind::Block, true) => WindowKind::Hall,
            (WindowKind::Tower, true) => WindowKind::Residential,
            (WindowKind::Block | WindowKind::Tower, false) => WindowKind::Office,
            (kind, _) => kind,
        }
    }
}

/// A building's [`WindowKind`] from what the map says it is (OpenStreetMap's `building` as
/// Streets GL serves it, `buildingType`; none from OpenFreeMap), else from its shape: its
/// footprint (`area_m2`, the outline less its holes), its `height`, the height its part starts at
/// (`min_height`: a part on a roof) and its own hash `pick` (0 to 1).
///
/// A small or low part standing on a roof (a plant room, a skylight) is dark: its walls are drawn
/// from the ground and only their top shows. A big footprint 15 to 45 m high is a [`WindowKind::Block`]
/// (a hall at an aerodrome, else an office), a big low one a shed or a warehouse, dark; towers
/// mostly [`WindowKind::Tower`]s, the rest mostly homes.
pub fn window_kind(building_type: Option<&str>, area_m2: f64, height: f64, min_height: f64, pick: f64) -> WindowKind {
    use WindowKind::*;
    if min_height > 0.0 && (area_m2 < 400.0 || height - min_height < 2.0 * 3.3) {
        return Dark;
    }
    let typed = match building_type.unwrap_or("yes") {
        "residential" | "apartments" | "house" | "detached" | "semidetached_house" | "terrace" | "dormitory" | "hotel" | "hospital"
        | "bungalow" | "cabin" | "farm" | "houseboat" | "static_caravan" | "nursing_home" => Some(Residential),
        "office" | "government" | "civic" | "public" | "university" | "school" | "college" | "kindergarten" | "bank" | "embassy"
        | "courthouse" | "townhall" | "fire_station" | "police" | "museum" | "library" | "palace" | "parliament" | "cultural"
        | "military" => Some(Office),
        "retail" | "commercial" | "supermarket" | "kiosk" | "mall" | "shop" | "restaurant" | "cinema" | "theatre" => Some(Commercial),
        "train_station" | "transportation" | "terminal" | "stadium" | "sports_hall" | "sports_centre" | "conference_centre"
        | "concert_hall" | "exhibition_centre" => Some(Hall),
        "shed" | "garage" | "garages" | "carport" | "warehouse" | "roof" | "barn" | "silo" | "storage_tank" | "hut" | "service"
        | "parking" | "bridge" | "ruins" | "greenhouse" | "bunker" | "tank" | "cowshed" | "stable" | "farm_auxiliary" | "church"
        | "cathedral" | "basilica" | "chapel" | "monastery" | "mosque" | "temple" | "synagogue" | "shrine" | "religious" | "castle"
        | "fort" | "historic" | "gazebo" | "boathouse" | "allotment_house" | "kiosk_booth" | "toilets" | "transformer_tower"
        | "water_tower" | "ship" | "boat" | "construction" | "digester" | "gate" | "hangar" | "grandstand" | "depot" | "container"
        | "observatory" => Some(Dark),
        "industrial" | "manufacture" | "factory" => Some(if height < 15.0 { Dark } else { Office }),
        // a tower is a mast or a lookout, sometimes a high-rise: by its shape from 25 m
        "tower" if height < 25.0 => Some(Dark),
        _ => None,
    };
    if let Some(kind) = typed {
        return kind;
    }
    if area_m2 > 6000.0 && (15.0..45.0).contains(&height) {
        Block
    } else if (area_m2 > 2000.0 && height < 10.0) || (area_m2 > 6000.0 && height < 15.0) {
        Dark
    } else if height > 30.0 {
        if pick < 0.6 { Tower } else { Residential }
    } else if height > 12.0 {
        if pick < 0.65 {
            Residential
        } else if pick < 0.9 {
            Office
        } else {
            Commercial
        }
    } else if pick < 0.85 {
        Residential
    } else {
        Commercial
    }
}

/// The share of rooms lit by hour of the local mean solar time (index 0 for midnight; between
/// hours, linear), by kind: homes, offices, shops, halls (a terminal's sections of glazing: some
/// dark even by day, more after the last departures).
pub const ROOMS_BY_HOUR: [[f64; 24]; 4] = [
    [0.2, 0.12, 0.08, 0.06, 0.06, 0.08, 0.2, 0.32, 0.25, 0.14, 0.12, 0.12, 0.13, 0.13, 0.13, 0.15, 0.24, 0.38, 0.5, 0.56, 0.58, 0.56, 0.48, 0.34],
    [0.06, 0.05, 0.05, 0.05, 0.05, 0.06, 0.12, 0.4, 0.7, 0.8, 0.8, 0.8, 0.75, 0.8, 0.8, 0.78, 0.72, 0.6, 0.42, 0.28, 0.19, 0.14, 0.1, 0.08],
    [0.1, 0.08, 0.08, 0.08, 0.08, 0.08, 0.12, 0.3, 0.6, 0.8, 0.85, 0.85, 0.85, 0.85, 0.85, 0.85, 0.85, 0.85, 0.8, 0.7, 0.55, 0.4, 0.25, 0.15],
    [0.48, 0.42, 0.4, 0.4, 0.44, 0.55, 0.66, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.72, 0.7, 0.66, 0.57],
];

/// The share of rooms lit at evening (21:00), for a light worked out without a clock.
pub const EVENING_HOUR: f64 = 21.0;

/// The local mean solar time at `now_ms` (Unix milliseconds) and `longitude`, hours 0 to 24: the
/// clock the place's day keeps, within an hour or so of its own (no time zones needed).
pub fn solar_hour(now_ms: f64, longitude: f64) -> f64 {
    let h = now_ms / 3_600_000.0 + longitude / 15.0;
    let h = h.rem_euclid(24.0);
    if h.is_finite() { h } else { EVENING_HOUR }
}

/// Each kind's share of rooms lit at `hour` (0 to 24, solar): homes, offices, shops, halls.
pub fn rooms_lit(hour: f64) -> [f64; 4] {
    let h = if hour.is_finite() { hour.rem_euclid(24.0) } else { EVENING_HOUR };
    let (i, t) = (h.floor() as usize % 24, h - h.floor());
    ROOMS_BY_HOUR.map(|row| row[i] + (row[(i + 1) % 24] - row[i]) * t)
}

// ------------------------------------------------------------------------------- the hash

/// `building.wgsl`'s `win_mix`: Chris Wellons' `lowbias32`.
pub fn win_mix(x: u32) -> u32 {
    let mut x = x;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// `building.wgsl`'s `win_hash`: 0 to 1 (24 bits), the same on the GPU.
pub fn win_hash(a: u32, b: u32, c: u32) -> f64 {
    f64::from(win_mix(a ^ win_mix(b ^ win_mix(c))) >> 8) / 16_777_216.0
}

/// What each hash is salted with (in the top byte of its second word).
const SALT_SHARE: u32 = 1;
const SALT_SUITE_BAYS: u32 = 2;
const SALT_FLOOR_SHIFT: u32 = 3;
const SALT_FLOOR: u32 = 4;
const SALT_SUITE: u32 = 5;
const SALT_PANE: u32 = 6;
const SALT_TINT: u32 = 7;
const SALT_BRIGHT: u32 = 8;

fn salted(salt: u32, storey: u32) -> u32 {
    (salt << 24) | (storey & 0x00ff_ffff)
}

// ------------------------------------------------------------------------------- the model

/// A building's own share of lit rooms is its kind's times `1 + BUILDING_SPREAD[kind] · (hash − ½)`
/// (a mean of 1: homes, offices and shops vary much, halls little), at most [`MAX_SHARE`].
pub const BUILDING_SPREAD: [f64; 4] = [1.2, 1.2, 1.2, 0.4];
pub const MAX_SHARE: f64 = 0.97;
/// By kind, the windows lit of a lit suite, and of a dark one (a share of the building's share):
/// a hall's suites, sections of its glazing, are lit or dark as a whole.
pub const SUITE_ON: [f64; 4] = [0.9, 0.9, 0.9, 1.0];
pub const SUITE_OFF: [f64; 4] = [0.15, 0.15, 0.15, 0.0];
/// A storey's share of lit suites is its building's ± half this.
pub const FLOOR_SPREAD: f64 = 0.5;
/// A suite is `SUITE_BAYS.0 + ⌊hash · SUITE_BAYS.1⌋` bays wide (each building its own), a
/// hall's `HALL_SUITE_BAYS`.
pub const SUITE_BAYS: [f64; 2] = [2.0, 4.0];
pub const HALL_SUITE_BAYS: [f64; 2] = [4.0, 6.0];
/// Each kind's share of warm suites (of them, [`AMBER_SHARE`] amber, by kind: a terminal's lights
/// are white; the rest cool white).
pub const WARM_SHARE: [f64; 4] = [0.85, 0.4, 0.6, 0.75];
pub const AMBER_SHARE: [f64; 4] = [0.4, 0.4, 0.4, 0.0];
/// The lights, linear: amber (incandescent and warm LED), warm white, cool white (LED, fluorescent).
pub const AMBER: [f64; 3] = [1.0, 0.5, 0.2];
pub const WARM_WHITE: [f64; 3] = [1.0, 0.72, 0.42];
pub const COOL_WHITE: [f64; 3] = [0.75, 0.85, 1.0];
/// A pane is `PANE_BRIGHT.0 + PANE_BRIGHT.1 · hash` as bright as its suite's light (a mean of 1).
pub const PANE_BRIGHT: [f64; 2] = [0.7, 0.6];
/// A window in a wall: a pane in its bay (`[x0, y0, x1, y1]` of the bay, as the façade's texture
/// has its window), [`PANE_AREA`] of it.
pub const WINDOW_PANE: [f64; 4] = [0.25, 0.3, 0.75, 0.8];
pub const PANE_AREA: f64 = 0.25;
/// Glazing: three panes a bay between thin mullions, each this much of its third across
/// ([`GLAZED_ACROSS`] of the bay), in a ribbon up each storey from `.0` to `.1`: a hall's in the
/// rows of its façade's windows by day (so night and day agree), a glass tower's most of it.
pub const GLAZED_PANE: [f64; 2] = [0.08, 0.92];
pub const GLAZED_ACROSS: f64 = 0.84;
pub const HALL_ROWS: [f64; 2] = [0.3, 0.8];
pub const GLASS_ROWS: [f64; 2] = [0.1, 0.9];
/// Lit glazing is mostly dim (the room behind seen through the glass: this much of a window's
/// light), with a strip of ceiling lights along the top of the ribbon, `CEILING_STRIP.0` of a
/// storey high, `CEILING_STRIP.1` times a window's light.
pub const GLASS_FILL: f64 = 0.2;
pub const CEILING_STRIP: [f64; 2] = [0.1, 2.5];
/// A glazed wall's light against a window's.
pub const GLAZED_LIGHT: f64 = 0.8;
/// A hall's ground storey (an apron's service rooms, baggage halls) is this much as bright.
pub const HALL_GROUND: f64 = 0.35;
/// Windows (and storeys) are told apart from this many pixels across; under it, blocks of `2ⁿ`
/// of them at least this big, at most `2^MAX_LEVEL`, then the wall's mean light a level on.
pub const BLOCK_PX: f64 = 1.2;
pub const MAX_LEVEL: f64 = 5.0;

/// A building's own share of rooms lit: its kind's `rooms` (as [`rooms_lit`] gives them) round
/// its own hash. Dark buildings none.
pub fn building_share(kind: WindowKind, seed: u32, rooms: [f64; 4]) -> f64 {
    if kind as usize > 3 {
        return 0.0;
    }
    let k = kind as usize;
    let spread = 1.0 + BUILDING_SPREAD[k] * (win_hash(seed, salted(SALT_SHARE, 0), 0) - 0.5);
    (rooms[k] * spread).clamp(0.0, MAX_SHARE)
}

/// How many bays a suite of rooms spans in the building of `seed`.
pub fn suite_bays(kind: WindowKind, seed: u32) -> f64 {
    let [base, range] = if kind == WindowKind::Hall { HALL_SUITE_BAYS } else { SUITE_BAYS };
    base + (win_hash(seed, salted(SALT_SUITE_BAYS, 0), 0) * range).floor()
}

/// The suite the window `bay` along storey `storey` is in (its joints shifted storey by storey).
pub fn suite_of(seed: u32, bays: f64, bay: u32, storey: u32) -> u32 {
    let shift = (win_hash(seed, salted(SALT_FLOOR_SHIFT, storey), 0) * bays).floor();
    ((f64::from(bay) + shift) / bays).floor() as u32
}

/// The share of suites lit that gives a building of `kind` `share` of its windows lit.
pub fn suites_lit(kind: WindowKind, share: f64) -> f64 {
    let k = (kind as usize).min(3);
    let off = SUITE_OFF[k] * share;
    ((share - off) / (SUITE_ON[k] - off)).clamp(0.0, 1.0)
}

/// A building's seed as `building.wgsl` has it from a wall's vertex: its colour (`tint`, sRGB)
/// and the seed bits of its third style byte ([`SEED_SHIFT`]).
pub fn building_seed(tint: [u8; 3], windows: u8) -> u32 {
    (u32::from(tint[0]) << 16) | (u32::from(tint[1]) << 8) | u32::from(tint[2]) | (u32::from(windows >> SEED_SHIFT) << 24)
}

/// A wall's own seed: its building's, turned by which way it faces (`wall`: [`wall_of`]).
pub fn wall_seed(seed: u32, wall: u32) -> u32 {
    seed ^ wall.wrapping_mul(0x632b_e5ab)
}

/// Which way a wall faces, in fifths of a radian (`building.wgsl`: `atan2` of its normal).
pub fn wall_of(normal: [f64; 2]) -> u32 {
    ((normal[1].atan2(normal[0]) * 5.0).floor() + 16.0) as u32
}

/// The mean of a kind's lights (its warm, amber and cool suites by their shares).
pub fn mean_tint(kind: WindowKind) -> [f64; 3] {
    let warm = WARM_SHARE[(kind as usize).min(3)];
    let share = AMBER_SHARE[(kind as usize).min(3)];
    let (amber, white) = (warm * share, warm * (1.0 - share));
    [0, 1, 2].map(|i| amber * AMBER[i] + white * WARM_WHITE[i] + (1.0 - warm) * COOL_WHITE[i])
}

/// The share of the distance between a point `d` from a segment's middle and a segment `half`
/// long each way that a pixel `reach` across at `d` covers, the segment drawn at least a pixel
/// long and as much dimmer (its light kept): `building.wgsl`'s `win_cover`.
pub fn cover(d: f64, half: f64, reach: f64) -> f64 {
    let drawn = half.max(0.5 * reach);
    ((drawn - d.abs()) / reach + 0.5).clamp(0.0, 1.0) * half / drawn
}

/// A wall's windows, as the shader has them: the building's seed, kind (as lit:
/// [`WindowKind::at`]) and share lit, the share of its suites lit and their width, and the wall's
/// own seed.
#[derive(Debug, Clone, Copy)]
pub struct Wall {
    pub kind: WindowKind,
    pub seed: u32,
    pub own: u32,
    pub share: f64,
    pub suites: f64,
    pub bays: f64,
    pub glazed: bool,
    /// The glazing's rows up each storey ([`HALL_ROWS`], [`GLASS_ROWS`]).
    pub rows: [f64; 2],
}

impl Wall {
    /// The wall facing `wall` ([`wall_of`]) of a building of `kind` (as lit: [`WindowKind::at`])
    /// and `seed`, its rooms lit as `rooms` has them by kind, its façade all glass where `glass`.
    pub fn new(kind: WindowKind, seed: u32, wall: u32, rooms: [f64; 4], glass: bool) -> Wall {
        let share = building_share(kind, seed, rooms);
        Wall {
            kind,
            seed,
            own: wall_seed(seed, wall),
            share,
            suites: suites_lit(kind, share),
            bays: suite_bays(kind, seed),
            glazed: glass || kind == WindowKind::Hall,
            rows: if glass { GLASS_ROWS } else { HALL_ROWS },
        }
    }

    fn k(&self) -> usize {
        (self.kind as usize).min(3)
    }

    /// The suite the window `bay` along `storey` is in, and whether it is lit.
    fn suite(&self, bay: u32, storey: u32) -> (u32, bool) {
        let floor = (win_hash(self.seed, salted(SALT_FLOOR, storey), 0) - 0.5) * FLOOR_SPREAD;
        let suite = suite_of(self.seed, self.bays, bay, storey);
        (suite, win_hash(self.own, salted(SALT_SUITE, storey), suite) < self.suites + floor)
    }

    /// Whether the window `bay` along `storey` is lit.
    pub fn window_on(&self, bay: u32, storey: u32) -> bool {
        let (_, on) = self.suite(bay, storey);
        win_hash(self.own, salted(SALT_PANE, storey), bay) < if on { SUITE_ON[self.k()] } else { SUITE_OFF[self.k()] * self.share }
    }

    /// The light of the suite the window `bay` along `storey` is in (linear, before its pane's
    /// brightness), times the wall's [`Self::strength`] (and a hall's ground storey's dimming).
    pub fn tint(&self, bay: u32, storey: u32) -> [f64; 3] {
        let (suite, _) = self.suite(bay, storey);
        let t = win_hash(self.own, salted(SALT_TINT, storey), suite);
        let warm = WARM_SHARE[self.k()];
        let light = if t < warm * AMBER_SHARE[self.k()] {
            AMBER
        } else if t < warm {
            WARM_WHITE
        } else {
            COOL_WHITE
        };
        let ground = if self.kind == WindowKind::Hall && storey == 0 { HALL_GROUND } else { 1.0 };
        light.map(|c| c * self.strength() * ground)
    }

    /// How much light the wall's lit windows give against a lamp's.
    pub fn strength(&self) -> f64 {
        if self.glazed { GLAZED_LIGHT } else { 1.0 }
    }

    /// The light of the window `bay` along `storey`: 0 when dark, else its suite's light
    /// ([`Self::tint`]) times its brightness (linear, before the night's strength).
    pub fn window(&self, bay: u32, storey: u32) -> [f64; 3] {
        if self.share <= 0.0 || !self.window_on(bay, storey) {
            return [0.0; 3];
        }
        let b = PANE_BRIGHT[0] + PANE_BRIGHT[1] * win_hash(self.own, salted(SALT_BRIGHT, storey), bay);
        self.tint(bay, storey).map(|c| c * b)
    }

    /// The mean light of the windows of the suite the window `bay` along `storey` is in: its lit
    /// share of them in its light (a pane's brightness is 1 on the mean).
    pub fn suite_light(&self, bay: u32, storey: u32) -> [f64; 3] {
        if self.share <= 0.0 {
            return [0.0; 3];
        }
        let (_, on) = self.suite(bay, storey);
        let lit = if on { SUITE_ON[self.k()] } else { SUITE_OFF[self.k()] * self.share };
        self.tint(bay, storey).map(|c| c * lit)
    }

    /// A lit window's light over its bay, on the mean, against its own: the share of a bay's area
    /// that is a window's pane, or the glazing's mean (its dim glass and its strip of ceiling
    /// lights between the mullions).
    pub fn area(&self) -> f64 {
        if self.glazed {
            GLAZED_ACROSS * (GLASS_FILL * (self.rows[1] - self.rows[0]) + CEILING_STRIP[0] * CEILING_STRIP[1])
        } else {
            PANE_AREA
        }
    }

    /// The light, on the screen, of the window `bay` along `storey` at its point `(x, y)` (0 to 1
    /// across its bay and up its storey), a pixel `reach` bays and storeys across there: its pane
    /// (a glazed bay's three, its glass dim and its ceiling strip bright), antialiased, drawn at
    /// least a pixel big and as much dimmer. `building.wgsl`'s `night_sample` at level 0 (less the
    /// façade's own window close in).
    pub fn window_light(&self, bay: u32, storey: u32, [x, y]: [f64; 2], reach: [f64; 2]) -> [f64; 3] {
        let light = self.window(bay, storey);
        light.map(|c| c * self.shape([x, y], reach, [1.0, 1.0]))
    }

    /// How much of a lit window's light (its own, or its block's `size` gathered into it) shows at
    /// its point `(x, y)` of its bay and storey, a pixel `reach` bays and storeys across.
    fn shape(&self, [x, y]: [f64; 2], [rx, ry]: [f64; 2], [sx, sy]: [f64; 2]) -> f64 {
        if self.glazed {
            let third = (x * 3.0).rem_euclid(1.0);
            let [a, b] = GLAZED_PANE;
            let px = 1.0 / (3.0 * rx);
            let pane = cover(third - 0.5 * (a + b), 0.5 * (b - a), 3.0 * rx);
            let across = GLAZED_ACROSS + (pane - GLAZED_ACROSS) * smoothstep(1.5, 3.0, px);
            let [r0, r1] = self.rows;
            let fill = GLASS_FILL * cover(y - 0.5 * (r0 + r1), 0.5 * (r1 - r0), ry);
            let [h, gain] = CEILING_STRIP;
            let strip = gain * cover(y - (r1 - 0.5 * h), 0.5 * h, ry);
            across * sy * (fill + strip)
        } else {
            let [x0, y0, x1, y1] = WINDOW_PANE;
            sx * cover(x - 0.5 * (x0 + x1), 0.5 * (x1 - x0), rx) * sy * cover(y - 0.5 * (y0 + y1), 0.5 * (y1 - y0), ry)
        }
    }

    /// The mean light of the block of `2^level` windows and storeys (each 1 or more) that the
    /// grid's point `(u, v)` is in: the suite of the window at its middle, its light over the share
    /// glazed. (On the screen the shader gathers it into one dot or line at that window's place.)
    pub fn block_light(&self, level: [u32; 2], u: f64, v: f64) -> [f64; 3] {
        let middle = |x: f64, level: u32| {
            let size = f64::from(1u32 << level);
            ((x / size).floor() * size + (size * 0.5).floor()).max(0.0) as u32
        };
        let area = self.area();
        self.suite_light(middle(u, level[0]), middle(v, level[1])).map(|c| c * area)
    }

    /// The wall's mean light (far off, past [`MAX_LEVEL`]): its share lit in its kind's mean light,
    /// over the share glazed.
    pub fn mean_light(&self) -> [f64; 3] {
        let k = self.share * self.strength() * self.area();
        mean_tint(self.kind).map(|c| c * k)
    }
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The levels of block (fractional, unclamped: [`MAX_LEVEL`] and over fade to the wall's mean)
/// along a wall's two axes, a pixel `reach` windows and storeys across: 0 (each window) where a
/// window is at least [`BLOCK_PX`] pixels across, one more each halving.
pub fn block_levels(reach: [f64; 2]) -> [f64; 2] {
    reach.map(|r| (BLOCK_PX * r.max(1e-6)).log2().max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENING: [f64; 4] = [0.5, 0.5, 0.5, 0.5];

    /// The share of windows lit over a wall `bays` × `storeys` of each of `n` buildings.
    fn lit_share(kind: WindowKind, rooms: [f64; 4], n: u32, bays: u32, storeys: u32) -> f64 {
        let (mut lit, mut all) = (0usize, 0usize);
        for b in 0..n {
            let seed = win_mix(b.wrapping_mul(7919) + 13);
            let wall = Wall::new(kind, seed, 17, rooms, false);
            for s in 0..storeys {
                for k in 0..bays {
                    all += 1;
                    lit += usize::from(wall.window(k, s) != [0.0; 3]);
                }
            }
        }
        lit as f64 / all as f64
    }

    #[test]
    fn the_hash_is_even_and_fixed() {
        let n = 100_000u32;
        let values: Vec<f64> = (0..n).map(|i| win_hash(12345, i, i / 7)).collect();
        assert!(values.iter().all(|v| (0.0..1.0).contains(v)));
        let mean = values.iter().sum::<f64>() / f64::from(n);
        assert!((mean - 0.5).abs() < 0.01, "{mean}");
        let low = values.iter().filter(|&&v| v < 0.1).count() as f64 / f64::from(n);
        assert!((low - 0.1).abs() < 0.01, "{low}");
        // the GPU's integers give the same (pinned: any change is a change of the picture)
        assert_eq!(win_mix(0), 0);
        assert_eq!(win_mix(1), 0x6889_90c0);
        assert_eq!(win_hash(1, 2, 3), win_hash(1, 2, 3));
    }

    /// Over many buildings a kind lights about its share of rooms, whatever the share; a hall
    /// nearly all of them when its share is high (its sections lit or dark as a whole).
    #[test]
    fn about_the_kind_s_share_of_windows_is_lit() {
        for share in [0.05, 0.15, 0.3, 0.5, 0.7] {
            let rooms = [share; 4];
            for kind in [WindowKind::Residential, WindowKind::Office, WindowKind::Commercial] {
                let got = lit_share(kind, rooms, 400, 12, 8);
                assert!((got - share).abs() < 0.05 + share * 0.1, "{kind:?} at {share}: {got}");
            }
        }
        let hall = lit_share(WindowKind::Hall, [0.9; 4], 200, 20, 4);
        assert!((0.8..=0.95).contains(&hall), "{hall}");
        // late in the evening some of a terminal's sections are dark
        let evening = lit_share(WindowKind::Hall, rooms_lit(22.0), 200, 20, 4);
        assert!((0.55..=0.8).contains(&evening), "{evening}");
        assert_eq!(lit_share(WindowKind::Dark, [0.9; 4], 20, 10, 5), 0.0);
    }

    /// Lit windows cluster: a lit window's neighbour along its storey is far more often lit than
    /// the share; each storey's share strays from its building's more than chance would have it
    /// (whole floors more or less lit); buildings differ.
    #[test]
    fn lit_windows_cluster_in_suites_and_floors() {
        let (mut pairs, mut both) = (0usize, 0usize);
        let mut floor_dev = Vec::new();
        let mut shares = Vec::new();
        for b in 0..300u32 {
            let wall = Wall::new(WindowKind::Residential, win_mix(b + 1), 3, [0.3; 4], false);
            shares.push(wall.share);
            let mut building = Vec::new();
            for s in 0..10 {
                let row: Vec<bool> = (0..24).map(|k| wall.window(k, s) != [0.0; 3]).collect();
                for w in row.windows(2) {
                    if w[0] {
                        pairs += 1;
                        both += usize::from(w[1]);
                    }
                }
                building.push(row.iter().filter(|&&l| l).count() as f64 / 24.0);
            }
            let mean = building.iter().sum::<f64>() / 10.0;
            if (0.15..0.6).contains(&mean) {
                let var = building.iter().map(|f| (f - mean).powi(2)).sum::<f64>() / 10.0;
                // the variance of a storey's share were its windows independent
                floor_dev.push(var / (mean * (1.0 - mean) / 24.0));
            }
        }
        let next = both as f64 / pairs as f64;
        let floors = floor_dev.iter().sum::<f64>() / floor_dev.len() as f64;
        let spread = shares.iter().copied().fold(f64::MIN, f64::max) - shares.iter().copied().fold(f64::MAX, f64::min);
        eprintln!("a lit window's neighbour lit {next:.2}; storeys' variance {floors:.1}× chance's; buildings' shares over {spread:.2}");
        assert!(next > 0.6, "{next}");
        assert!(floors > 2.0, "{floors}");
        assert!(spread > 0.3, "{spread}");
    }

    /// Far off each block's light is its middle window's suite's, gathered into a dot: over a wall
    /// the blocks of every level along each axis give about the windows' own mean light, so a
    /// building is as bright far off as close in; past the last level its mean light is the
    /// windows' too. Close in a window's light over its bay, drawn on the screen, is its own light
    /// over the share of its bay glazed, at any size of pixel (a dot under a pixel is drawn a
    /// pixel big and as much dimmer).
    #[test]
    fn blocks_keep_the_windows_mean_light() {
        for (kind, glass) in [(WindowKind::Residential, false), (WindowKind::Hall, false), (WindowKind::Office, true)] {
            let mut close = 0.0;
            let mut blocks = [[0.0f64; 6]; 6];
            let mut mean = 0.0;
            for b in 0..200u32 {
                let wall = Wall::new(kind, win_mix(b + 99), 5, [0.4; 4], glass);
                mean += wall.mean_light()[1] * 32.0 * 31.0;
                for s in 1..32u32 {
                    for k in 0..32u32 {
                        close += wall.window(k, s)[1] * wall.area();
                        for (lx, row) in blocks.iter_mut().enumerate() {
                            for (ly, sum) in row.iter_mut().enumerate() {
                                *sum += wall.block_light([lx as u32, ly as u32], f64::from(k) + 0.5, f64::from(s) + 0.5)[1];
                            }
                        }
                    }
                }
            }
            for (lx, row) in blocks.iter().enumerate() {
                for (ly, sum) in row.iter().enumerate() {
                    let ratio = sum / close;
                    assert!((ratio - 1.0).abs() < 0.15, "{kind:?}: level {lx}, {ly}: {ratio}");
                }
            }
            assert!((mean / close - 1.0).abs() < 0.1, "{kind:?}: the mean {}", mean / close);
            // a lit window drawn over its bay, at any size of pixel
            let wall = Wall::new(kind, 7, 5, [0.9; 4], glass);
            let (bay, storey) = (0..64u32).find(|&k| wall.window(k, 2) != [0.0; 3]).map(|k| (k, 2)).expect("a lit window");
            for reach in [0.01, 0.1, 0.5] {
                let n = 400;
                let step = 1.0 / f64::from(n);
                let mut sum = 0.0;
                for i in 0..n {
                    for j in 0..n {
                        let at = [(f64::from(i) + 0.5) * step, (f64::from(j) + 0.5) * step];
                        sum += wall.window_light(bay, storey, at, [reach, reach])[1] * step * step;
                    }
                }
                let own = wall.window(bay, storey)[1] * wall.area();
                // (a strip half a pixel high drawn a pixel high spills a little into the next storey)
                let kept = if reach < 0.3 { 0.97 } else { 0.75 };
                assert!(sum <= own * 1.02 && sum > own * kept, "{kind:?} at {reach}: {sum} against {own}");
            }
        }
        assert_eq!(block_levels([0.1, 1.0 / BLOCK_PX]), [0.0, 0.0]);
        assert!((block_levels([4.0 / BLOCK_PX, 1.0 / BLOCK_PX])[0] - 2.0).abs() < 1e-12);
        assert!(block_levels([1e9, 0.0])[0] > MAX_LEVEL);
        // a segment under a pixel is drawn a pixel long, its light kept
        assert!((cover(0.0, 0.1, 1.0) - 0.2).abs() < 1e-12);
        assert_eq!(cover(0.0, 2.0, 1.0), 1.0);
        assert_eq!(cover(3.0, 2.0, 1.0), 0.0);
    }

    /// A hall's glazing at night is dim glass with a bright strip of ceiling lights at its top and
    /// the wall between the storeys dark, in the rows of the façade's windows by day; its ground
    /// storey dimmer.
    #[test]
    fn a_hall_s_glazing_is_dim_glass_under_bright_ceiling_strips() {
        let wall = Wall::new(WindowKind::Hall, 11, 5, [0.9; 4], false);
        let lit = (0..64u32).find(|&k| wall.window(k, 3) != [0.0; 3]).expect("a lit bay");
        let at = |y: f64| wall.window_light(lit, 3, [0.5 / 3.0, y], [0.01, 0.01])[1] / wall.window(lit, 3)[1];
        let (slab, glass, strip) = (at(0.15), at(0.5), at(HALL_ROWS[1] - 0.02));
        assert_eq!(slab, 0.0);
        assert!((glass - GLASS_FILL).abs() < 1e-9, "{glass}");
        assert!(strip > 5.0 * glass, "{strip} against {glass}");
        assert_eq!(wall.rows, [WINDOW_PANE[1], WINDOW_PANE[3]]);
        // the strip a fraction of a pixel high still draws a line a pixel high
        let far = |y: f64| wall.window_light(lit, 3, [0.5 / 3.0, y], [0.01, 0.4])[1];
        assert!(far(HALL_ROWS[1] - 0.05) > 2.0 * far(0.45), "{} against {}", far(HALL_ROWS[1] - 0.05), far(0.45));
        // the ground storey dimmer
        let ground = (0..64u32).find(|&k| wall.window(k, 0) != [0.0; 3]).expect("a lit bay");
        assert!(wall.tint(ground, 0).iter().all(|&c| c <= HALL_GROUND * GLAZED_LIGHT + 1e-12), "{:?}", wall.tint(ground, 0));
        assert!(wall.tint(lit, 3).iter().any(|&c| c >= GLAZED_LIGHT - 1e-12));
    }

    /// The lights' colours: homes mostly warm, offices mostly cool, every kind some of each.
    #[test]
    fn homes_are_warm_and_offices_cool() {
        let warm_share = |kind: WindowKind| {
            let (mut warm, mut all) = (0, 0);
            for b in 0..400u32 {
                let wall = Wall::new(kind, win_mix(b + 7), 1, EVENING, false);
                for s in 0..6 {
                    for k in 0..12 {
                        let c = wall.tint(k, s);
                        all += 1;
                        warm += usize::from(c[0] > c[2]);
                    }
                }
            }
            warm as f64 / all as f64
        };
        let (homes, offices) = (warm_share(WindowKind::Residential), warm_share(WindowKind::Office));
        assert!(homes > 0.75 && homes < 0.95, "{homes}");
        assert!(offices > 0.3 && offices < 0.5, "{offices}");
        let warmth = |kind: WindowKind| mean_tint(kind)[0] - mean_tint(kind)[2];
        assert!(warmth(WindowKind::Residential) > 2.0 * warmth(WindowKind::Office), "{} against {}", warmth(WindowKind::Residential), warmth(WindowKind::Office));
    }

    /// Offices empty out in the evening, homes light up then and go dark late at night, halls stay
    /// lit, some of their sections dark; the hour wraps round midnight and runs from the place's
    /// longitude.
    #[test]
    fn rooms_follow_the_hour() {
        let at = rooms_lit;
        assert!(at(10.0)[1] > 0.7 && at(22.0)[1] < 0.15 && at(3.0)[1] < 0.1);
        assert!(at(20.5)[0] > 0.5 && at(3.0)[0] < 0.1 && at(20.5)[0] > 3.0 * at(3.0)[0]);
        assert!(at(14.0)[2] > 0.8 && at(23.0)[2] < 0.2);
        assert!((0..24).all(|h| (0.4..0.75).contains(&at(f64::from(h))[3])));
        assert_eq!(at(24.0), at(0.0));
        assert_eq!(at(-1.0), at(23.0));
        assert!((at(21.5)[0] - (ROOMS_BY_HOUR[0][21] + ROOMS_BY_HOUR[0][22]) / 2.0).abs() < 1e-12);
        // 2026-12-20 22:00 in Stockholm (21:00 UTC) and San Francisco (06:00 UTC on the 21st)
        assert!((solar_hour(1_797_800_400_000.0, 18.07) - 22.2).abs() < 0.01);
        assert!((solar_hour(1_797_832_800_000.0, -122.39) - 21.84).abs() < 0.01);
        assert_eq!(solar_hour(f64::NAN, 0.0), EVENING_HOUR);
    }

    #[test]
    fn kinds_come_from_the_map_else_from_the_shape() {
        use WindowKind::*;
        let kind = |t: Option<&str>, area: f64, height: f64, pick: f64| window_kind(t, area, height, 0.0, pick);
        assert_eq!(kind(Some("apartments"), 50_000.0, 20.0, 0.9), Residential);
        assert_eq!(kind(Some("office"), 500.0, 8.0, 0.9), Office);
        assert_eq!(kind(Some("retail"), 9000.0, 8.0, 0.1), Commercial);
        assert_eq!(kind(Some("train_station"), 900.0, 12.0, 0.1), Hall);
        assert_eq!(kind(Some("church"), 900.0, 25.0, 0.1), Dark);
        assert_eq!(kind(Some("industrial"), 9000.0, 8.0, 0.1), Dark);
        // a palace (Stockholm's) has punched windows, an office's hours; a castle, a hangar dark
        assert_eq!(kind(Some("palace"), 30_000.0, 25.0, 0.1), Office);
        assert_eq!(kind(Some("parliament"), 9000.0, 25.0, 0.1), Office);
        assert_eq!(kind(Some("castle"), 9000.0, 25.0, 0.1), Dark);
        assert_eq!(kind(Some("hangar"), 20_000.0, 30.0, 0.1), Dark);
        // a mast is dark, a high-rise mapped as a tower stands as its shape says
        assert_eq!(kind(Some("tower"), 100.0, 20.0, 0.1), Dark);
        assert_eq!(kind(Some("tower"), 1500.0, 80.0, 0.1), Tower);
        // untyped: SFO's terminals and piers (tens of thousands of m², 20–25 m) and Stockholm's
        // Riksdag, big blocks (a hall at an aerodrome, an office elsewhere); a warehouse, a shed,
        // a tower (a hotel at an aerodrome), flats, a house
        assert_eq!(kind(Some("yes"), 40_000.0, 20.0, 0.1), Block);
        assert_eq!(Block.at(true), Hall);
        assert_eq!(Block.at(false), Office);
        assert_eq!(kind(None, 12_000.0, 12.0, 0.1), Dark);
        assert_eq!(kind(None, 2500.0, 8.0, 0.1), Dark);
        assert_eq!(kind(None, 9000.0, 60.0, 0.1), Tower);
        assert_eq!(Tower.at(true), Residential);
        assert_eq!(Tower.at(false), Office);
        assert_eq!(kind(None, 9000.0, 60.0, 0.7), Residential);
        assert_eq!(kind(None, 1500.0, 22.0, 0.1), Residential);
        assert_eq!(kind(None, 150.0, 9.0, 0.5), Residential);
        for k in [Residential, Office, Commercial, Hall, Dark] {
            assert_eq!(k.at(true), k);
            assert_eq!(k.at(false), k);
        }
        // a big low box is dark (a shed, a warehouse), a town house, flats and towers lit
        for (area, height) in [(2500.0, 8.0), (12_000.0, 12.0)] {
            assert_eq!(kind(None, area, height, 0.0), Dark);
        }
        for (area, height) in [(150.0, 9.0), (1500.0, 22.0), (9000.0, 60.0), (40_000.0, 20.0)] {
            assert_ne!(kind(None, area, height, 0.0), Dark);
        }
        // a part on a roof: dark when small or low (a plant room, a skylight), else as its shape
        assert_eq!(window_kind(None, 150.0, 23.0, 20.0, 0.1), Dark);
        assert_eq!(window_kind(None, 5000.0, 23.0, 20.0, 0.1), Dark);
        assert_eq!(window_kind(Some("office"), 1500.0, 90.0, 20.0, 0.1), Office);
        for code in 0..8u8 {
            let kind = WindowKind::from_code(code);
            assert_eq!(kind as u8, if code == 7 { 4 } else { code });
        }
        assert_eq!(WindowKind::from_code(3 | (21 << SEED_SHIFT)), Hall);
        assert_eq!(building_share(Block, 1, [0.9; 4]), 0.0);
    }

    #[test]
    fn walls_face_their_own_way() {
        assert_eq!(wall_of([1.0, 0.0]), 16);
        assert_eq!(wall_of([0.0, 1.0]), 23);
        assert_eq!(wall_of([-1.0, -1e-9]), 0);
        assert_ne!(wall_seed(5, 16), wall_seed(5, 23));
    }
}
