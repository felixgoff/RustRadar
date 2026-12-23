//! The realistic map's airfield lights, made procedurally from the runways (OurAirports') and the
//! OSM taxi lines the painted airports are made from (`airport_paint`): where each light stands,
//! its colour (and its other colour, seen from the other way), its beam and its flash. The map's
//! `airfield_lights` layer draws them as glows (`pipelines::glow`). After FAA AC 150/5340-30 and
//! ICAO Annex 14 Vol. I §5.3, simplified to what reads from above:
//!
//! - **Runway edge** lights every [`EDGE_SPACING_M`] (at most) just outside both edges, white, and
//!   yellow over the last 600 m (a third of a short runway) towards the end a pilot rolls to (seen
//!   from above white: the yellow only looking along the runway from its far end); red towards the
//!   approach before a displaced threshold.
//! - **Threshold and end** bars across the runway at each end, a light every
//!   [`BAR_SPACING_M`]: green towards the approach, red towards the runway (a displaced threshold:
//!   green wing bars at the threshold, a red bar at the runway's end), a glow every few lights.
//! - **Centreline** lights (on Cat II/III runways: 44 m wide or more and 2400 m long) every 15 m:
//!   white, alternating red and white from 900 m to
//!   300 m before the end a pilot rolls towards, red over the last 300 m.
//! - **Touchdown zone** barrettes, three white lights each side every 30 m over the first 900 m,
//!   seen from the approach (a glow a barrette).
//! - **Approach lights** ([`Approach`]) from the threshold out: in the Americas (FAA practice)
//!   ALSF-2 on long precision runways (barrettes every 100 ft to 2400 ft, crossbars at 500 and
//!   1000 ft, red side rows, sequenced flashers over the outer 1400 ft: "the rabbit"), MALSR on
//!   medium ones (barrettes every 200 ft to 1400 ft, a crossbar at 1000 ft, five sequenced
//!   flashers out to 2400 ft); elsewhere (ICAO) Calvert: centreline lights every 30 m to 900 m,
//!   distance-coded by how many lights each has, five crossbars, and on Cat II runways barrettes
//!   and red side barrettes over the inner 300 m. Short runways get the simple system (420 m, one
//!   crossbar) or none, with runway end identifier strobes (REIL) instead. A precision system (Cat
//!   I or II) stands at one end of a runway only, the one landed on into the prevailing wind
//!   ([`prevailing_wind_from`]); the other end gets the simple system (ICAO) or strobes (FAA). An
//!   approach system that would run over another runway stops short of it, or is left out when
//!   most of it would. A barrette, or a piece of a crossbar, is one glow ([`Light::count`]).
//! - **PAPI**: four boxes left of the runway at the aiming point, white seen from above their
//!   angle and red below (3.5°, 3.17°, 2.83°, 2.5° from the runway outwards: two white and two red
//!   on a 3° path).
//! - **Taxiways**, lit by one or the other: at airports with a Cat II/III runway green centreline
//!   lights every 30 m (15 m on curves), alternating green and yellow where they cross a runway's
//!   strip (lead-off and lead-on lights), none on the runway itself, and blue edge lights round
//!   bends only; elsewhere blue edge lights every 60 m (20 m on curves) either side of taxiways
//!   (not apron taxilanes) alone; edge lights left out where they would stand on another taxiway's
//!   or a runway's pavement; runway guard lights, a pair of yellow lights flashing in turn across
//!   the taxiway, where it holds short of a runway.
//!
//! No light of a runway's edges, ends or touchdown zone stands on another runway's pavement (where
//! runways cross); centrelines run on. Rows of lights close together on the ground (centrelines,
//! touchdown zones, taxiways, approach side rows) carry their spacing ([`Light::spacing_m`]) so
//! the map fades them where they would run together on the screen.
//!
//! Which systems a runway has is not in the data the app has worldwide, so [`plan`] chooses them by
//! its length and width, and [`build`] its precision end by the wind; runways OurAirports marks
//! unlit get none, nor do helipads and runways under [`MIN_LIT_RUNWAY_M`]. Where a survey tells
//! (the FAA's NASR for runways in the US: [`RunwayEnd::lights`]), a runway has what it says
//! instead ([`Plan::surveyed`]): each end's approach system ([`surveyed_approach`]: ALSF-1 and -2,
//! MALSR, MALSF, MALS, ODALS and their simplified kin), PAPI or VASI of two or four boxes on its
//! side ([`surveyed_glide`]), touchdown zone, end strobes and centreline.

use std::collections::HashMap;

use glam::DVec2;
use rustradar_core::model::{EndLights, Runway, TaxiKind, TaxiLine};

use crate::airport_paint::{RunwayQuad, hold_distance, hold_points};
use crate::camera::{lng_lat_to_world, world_to_lng_lat};

/// Runway edge lights at most this far apart, metres (FAA 200 ft).
pub const EDGE_SPACING_M: f64 = 60.0;
/// ...and this far outside the runway's edge, metres.
pub const EDGE_OUTSIDE_M: f64 = 1.5;
/// Threshold and end bar lights at most this far apart, metres.
pub const BAR_SPACING_M: f64 = 3.0;
/// The touchdown zone's barrettes: their inner light this far from the centreline, metres (FAA
/// 36 ft), its lights this far apart, a row every [`TDZ_ROW_M`], over the first [`TDZ_LENGTH_M`].
pub const TDZ_INNER_M: f64 = 11.0;
pub const TDZ_LIGHT_SPACING_M: f64 = 1.5;
pub const TDZ_ROW_M: f64 = 30.0;
pub const TDZ_LENGTH_M: f64 = 900.0;
/// The centreline's colour code: red within this many metres of the end rolled towards...
pub const CENTRE_RED_M: f64 = 300.0;
/// ...and alternating red and white within this many.
pub const CENTRE_ALTERNATE_M: f64 = 900.0;
/// Edge lights are yellow over this many metres before the end (or a third of the runway).
pub const EDGE_CAUTION_M: f64 = 600.0;
/// An edge light white one way and yellow the other shows white from above: yellow only seen
/// along the runway from its far end, where the cosine of the angle from the runway is under minus
/// this ([`Beam::Split`]'s boundary).
pub const EDGE_WHITE_ABOVE: f64 = 0.75;
/// A crossbar's lights are drawn as glows of at most this many lights each.
pub const CROSSBAR_PIECE: usize = 5;
/// PAPI: the inner box this far outside the runway's edge, the boxes this far apart, metres;
/// their angles from the inner box out, degrees.
pub const PAPI_EDGE_M: f64 = 15.0;
pub const PAPI_SPACING_M: f64 = 9.0;
pub const PAPI_ANGLES_DEG: [f64; 4] = [3.5, 3.0 + 10.0 / 60.0, 3.0 - 10.0 / 60.0, 2.5];
/// A two-box PAPI's (or a two-bar VASI's, drawn as one) angles, degrees, from the inner box out.
pub const PAPI2_ANGLES_DEG: [f64; 2] = [3.25, 2.75];
/// Taxiway centreline lights this far apart on straights and on curves, metres.
pub const TAXI_CENTRE_M: [f64; 2] = [30.0, 15.0];
/// Taxiway edge lights this far apart on straights and on curves, metres, and this far outside
/// the pavement.
pub const TAXI_EDGE_M: [f64; 2] = [60.0, 20.0];
pub const TAXI_EDGE_OUTSIDE_M: f64 = 1.5;
/// A taxiway belongs to the airport of a runway whose middle is within this many metres.
pub const AIRPORT_REACH_M: f64 = 5000.0;
/// A taxi line bends this sharply (a radius under this many metres) where its lights close up.
pub const CURVE_RADIUS_M: f64 = 400.0;
/// The sequenced flashers run from the outermost in twice a second.
pub const RABBIT_PERIOD_S: f64 = 0.5;
/// ...their flashes on a clock of this many steps a period (so a frame is drawn 32 times a second
/// while they run and are seen, not at every flasher's edge), at least as many steps in the run as
/// ALSF-2's 15 flashers (one at a time)...
pub const RABBIT_STEPS: u32 = 16;
/// ...and the run over this share of the period (the rest dark before the next).
pub const RABBIT_SWEEP: f64 = 15.0 / 16.0;
/// Runways shorter than this (metres), and helipads (idents starting with `H`), have no lights.
pub const MIN_LIT_RUNWAY_M: f64 = 300.0;

const FT: f64 = 0.3048;

/// Colours as the screen shows them (sRGB bytes).
pub const WHITE: [u8; 3] = [255, 238, 208];
pub const YELLOW: [u8; 3] = [255, 190, 60];
pub const RED: [u8; 3] = [255, 42, 28];
pub const GREEN: [u8; 3] = [50, 255, 140];
pub const BLUE: [u8; 3] = [40, 75, 255];
pub const APPROACH_WHITE: [u8; 3] = [255, 228, 180];
pub const FLASH_WHITE: [u8; 3] = [225, 236, 255];
pub const TAXI_GREEN: [u8; 3] = [20, 225, 105];
pub const BLACK: [u8; 3] = [0, 0, 0];

/// What a light is (its look on the map: [`Kind::glow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Edge,
    Threshold,
    Centre,
    Touchdown,
    Approach,
    /// A sequenced flasher or a runway end identifier strobe.
    Strobe,
    Papi,
    TaxiCentre,
    /// An apron taxilane's centreline light (dimmer).
    ApronCentre,
    TaxiEdge,
    Guard,
}

impl Kind {
    /// Its glow: radius in metres, intensity, and its least and most radius on the screen in CSS
    /// pixels.
    pub fn glow(self) -> (f64, f64, [f64; 2]) {
        match self {
            Kind::Edge => (4.0, 0.95, [2.6, 12.0]),
            Kind::Threshold => (3.0, 1.25, [2.8, 10.0]),
            Kind::Centre => (2.4, 0.6, [1.8, 7.0]),
            Kind::Touchdown => (1.8, 0.6, [1.8, 6.0]),
            Kind::Approach => (3.0, 1.0, [2.6, 10.0]),
            Kind::Strobe => (14.0, 1.6, [5.0, 30.0]),
            Kind::Papi => (4.0, 1.1, [3.0, 12.0]),
            Kind::TaxiCentre => (2.4, 0.38, [1.5, 6.0]),
            Kind::ApronCentre => (2.0, 0.24, [1.3, 5.0]),
            Kind::TaxiEdge => (2.4, 0.42, [1.5, 6.0]),
            Kind::Guard => (3.0, 1.0, [2.6, 9.0]),
        }
    }
}

/// How a light's colour depends on the way it is seen from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Beam {
    /// The same all round.
    AllRound,
    /// Its colour towards `toward` (east, north), `alt` away from it, changing where the cosine of
    /// the angle between `toward` and the way to the viewer crosses `boundary` (seen from straight
    /// above the cosine is 0: a negative boundary shows the colour from above).
    Split { alt: [u8; 3], toward: [f64; 2], boundary: f64 },
    /// A PAPI box aimed out along `toward`: its colour (white) seen from higher over it than the
    /// angle whose tangent is `tan`, `red` from lower; nothing from behind.
    Papi { red: [u8; 3], toward: [f64; 2], tan: f64 },
}

/// A light's flash: on for `duty` of every `period_s` seconds from `phase` of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flash {
    pub period_s: f64,
    pub phase: f64,
    pub duty: f64,
}

/// One light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub kind: Kind,
    /// `[lon, lat]`.
    pub at: [f64; 2],
    /// Metres over the ground.
    pub height_m: f64,
    pub colour: [u8; 3],
    pub beam: Beam,
    pub flash: Option<Flash>,
    /// How many lights it stands for: a barrette or a piece of a crossbar, its lights a metre or
    /// two apart, is one glow (as it reads from more than a few metres off), as bright as
    /// [`Light::count`]'s square root of them; 1 for one light.
    pub count: u32,
    /// How far its lights spread either side of `at`, metres (0 for one light).
    pub spread_m: f64,
    /// How far apart lights of its row stand, metres: the map fades it out where they would run
    /// together on the screen (centreline, touchdown zone and taxiway lights seen from afar); 0 for
    /// a light that always shows (edges, ends, approach centrelines).
    pub spacing_m: f64,
}

impl Light {
    /// One light, always shown.
    pub fn one(kind: Kind, at: [f64; 2], height_m: f64, colour: [u8; 3], beam: Beam, flash: Option<Flash>) -> Self {
        Light { kind, at, height_m, colour, beam, flash, count: 1, spread_m: 0.0, spacing_m: 0.0 }
    }

    /// Standing for `count` lights spread `spread_m` either side.
    pub fn group(self, count: usize, spread_m: f64) -> Self {
        Light { count: count.max(1) as u32, spread_m, ..self }
    }

    /// In a row of lights `spacing_m` apart ([`Light::spacing_m`]).
    pub fn spaced(self, spacing_m: f64) -> Self {
        Light { spacing_m, ..self }
    }
}

/// An approach lighting system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approach {
    None,
    /// ICAO's simple approach lighting: 420 m, a crossbar at 300 m.
    Simple,
    /// ICAO Calvert, Cat I: 900 m, distance-coded centreline, five crossbars.
    CalvertI,
    /// ICAO Calvert, Cat II/III: as Cat I, with barrettes and red side barrettes over the inner
    /// 300 m.
    CalvertII,
    /// FAA MALSR: barrettes to 1400 ft, a crossbar at 1000 ft, five sequenced flashers to 2400 ft.
    Malsr,
    /// FAA ALSF-2: barrettes to 2400 ft, crossbars at 500 and 1000 ft, red side rows to 900 ft,
    /// sequenced flashers from 1000 ft out.
    Alsf2,
    /// FAA ALSF-1: ALSF-2's barrettes, crossbar at 1000 ft and flashers, with red terminating
    /// bars at 200 ft instead of the side rows and the 500 ft crossbar (surveyed only).
    Alsf1,
    /// FAA MALS: MALSR's barrettes and crossbar, no flashers (surveyed only)...
    Mals,
    /// ...and MALSF: with flashers at its outer three barrettes.
    Malsf,
    /// FAA ODALS: five sequenced omnidirectional flashers on the centreline from 300 to 1500 ft
    /// out, and strobes either side of the threshold (surveyed only).
    Odals,
}

impl Approach {
    /// How far out it reaches from the threshold, metres.
    pub fn length_m(self) -> f64 {
        match self {
            Approach::None => 0.0,
            Approach::Simple => 420.0,
            Approach::CalvertI | Approach::CalvertII => 900.0,
            Approach::Malsr | Approach::Alsf2 | Approach::Alsf1 => 2400.0 * FT,
            Approach::Mals | Approach::Malsf => 1400.0 * FT,
            Approach::Odals => 1500.0 * FT,
        }
    }

    /// Whether it goes with touchdown zone lights (Cat II/III).
    pub fn precision_cat2(self) -> bool {
        matches!(self, Approach::CalvertII | Approach::Alsf2)
    }
}

/// The lights a runway has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub centreline: bool,
    /// Centreline lights this far apart, metres.
    pub centre_spacing_m: f64,
    /// Per end (the runway's first end, then its second): its approach lights, touchdown zone
    /// lights, PAPI and runway end identifier strobes.
    pub approach: [Approach; 2],
    pub touchdown: [bool; 2],
    pub papi: [bool; 2],
    /// Each end's PAPI: how many boxes (2 or 4), and whether right of the runway (else left).
    pub papi_boxes: [usize; 2],
    pub papi_right: [bool; 2],
    pub reil: [bool; 2],
}

/// Whether a place follows FAA practice (North America north of 10° N: the US with Alaska's
/// Aleutians, Canada, Mexico and the Caribbean) rather than ICAO's (Greenland, Chukotka).
pub fn faa_region([lon, lat]: [f64; 2]) -> bool {
    let americas = (-170.0..=-50.0).contains(&lon) && lat > 10.0;
    let greenland = lat > 59.0 && lon > -60.0;
    let chukotka = lat > 60.0 && lon < -168.0;
    let aleutians = (50.0..=56.0).contains(&lat) && !(-170.0..=170.0).contains(&lon);
    (americas && !greenland && !chukotka) || aleutians
}

/// Where the wind mostly blows from at a place, degrees from north: the trade winds' north-east
/// (south-east south of the equator) within 30° of it, the westerlies' west-south-west
/// (west-north-west) to 66°, the polar east-north-east (east-south-east) beyond. A runway's
/// precision approach is mostly the one into it (see [`build`]).
pub fn prevailing_wind_from([_, lat]: [f64; 2]) -> f64 {
    let north = lat >= 0.0;
    match lat.abs() {
        a if a < 30.0 => if north { 45.0 } else { 135.0 },
        a if a < 66.0 => if north { 240.0 } else { 300.0 },
        _ => if north { 60.0 } else { 120.0 },
    }
}

/// The lights a runway `length_m` long and `width_m` wide has, by FAA or ICAO practice.
pub fn plan(length_m: f64, width_m: f64, faa: bool) -> Plan {
    let cat2 = length_m >= 2400.0 && width_m >= 44.0;
    let cat1 = length_m >= 1500.0 && width_m >= 29.0;
    let approach = match (cat2, cat1, length_m >= 900.0) {
        (true, ..) if faa => Approach::Alsf2,
        (true, ..) => Approach::CalvertII,
        (_, true, _) if faa => Approach::Malsr,
        (_, true, _) => Approach::CalvertI,
        (_, _, true) => Approach::Simple,
        _ => Approach::None,
    };
    Plan {
        centreline: cat2,
        centre_spacing_m: if cat2 { 15.0 } else { 30.0 },
        approach: [approach; 2],
        touchdown: [approach.precision_cat2(); 2],
        papi: [length_m >= 800.0; 2],
        papi_boxes: [4; 2],
        papi_right: [false; 2],
        reil: [matches!(approach, Approach::None | Approach::Simple) && length_m >= 600.0; 2],
    }
}

impl Plan {
    /// With its precision approach (Cat I or II) only at the `primary` end (0 or 1): the other gets
    /// the simple system (ICAO) or runway end strobes (FAA), and no touchdown zone. A runway mostly
    /// has its precision approach one way only, the one most used (into the prevailing wind) and
    /// over open ground; the data has neither which nor the ground, so [`build`] takes the wind.
    pub fn one_precision_end(mut self, primary: usize, faa: bool) -> Self {
        let other = 1 - primary.min(1);
        if !matches!(self.approach[other], Approach::None | Approach::Simple) {
            self.approach[other] = if faa { Approach::None } else { Approach::Simple };
            self.touchdown[other] = false;
            self.reil[other] = faa;
        }
        self
    }
}

/// The approach system a survey's code names (the FAA NASR's `APCH_LGT_SYSTEM_CODE`): `Some` of
/// it (`Approach::None` for none), or `None` for a code not known here, whose end keeps the system
/// [`build`] guessed for it (with the precision approach at one end only). The simplified short
/// systems are drawn as the MALS they resemble; a runway lead-in system (`RLLS`: sequenced
/// flashers far out over the ground, no approach bars) as none, and a non-standard one (`NSTD`)
/// as the simple system.
pub fn surveyed_approach(code: &str) -> Option<Approach> {
    Some(match code.trim().to_ascii_uppercase().as_str() {
        "" | "NONE" | "RLLS" => Approach::None,
        "NSTD" => Approach::Simple,
        "ALSF2" | "ALSAF" => Approach::Alsf2,
        "ALSF1" => Approach::Alsf1,
        "MALSR" | "SSALR" => Approach::Malsr,
        "MALSF" | "SSALF" | "SALSF" => Approach::Malsf,
        "MALS" | "SSALS" | "SALS" => Approach::Mals,
        "ODALS" => Approach::Odals,
        _ => return None,
    })
}

/// A survey's glide slope indicator (the NASR's `VGSI_CODE`: `P4L` a four-box PAPI left of the
/// runway, `V2R` a two-bar VASI right of it, ...): how many boxes it is drawn with and whether on
/// the right; `None` for none. A VASI is drawn as the PAPI of as many boxes; the single-unit
/// pulsating (`PSIL`, `PNIL`), tri-colour (`TRIL`) and non-standard (`NSTD`) ones, about a hundred
/// ends, are drawn as none.
pub fn surveyed_glide(code: &str) -> Option<(usize, bool)> {
    let code = code.trim().to_ascii_uppercase();
    let mut chars = code.chars();
    let (kind, boxes, side) = (chars.next()?, chars.next()?, chars.next()?);
    if !matches!(kind, 'P' | 'V') || chars.next().is_some() {
        return None;
    }
    let boxes = match boxes {
        '2' => 2,
        '4' | '6' => 4,
        _ => return None,
    };
    match side {
        'L' => Some((boxes, false)),
        'R' => Some((boxes, true)),
        _ => None,
    }
}

impl Plan {
    /// The lights a survey gives its ends ([`surveyed_approach`], [`surveyed_glide`]) over the
    /// guessed plan (`self`, with its precision end chosen): touchdown zone, strobes (and an
    /// ODALS's) as it says, centreline lights (every 15 m) where it says either end has them. What
    /// it leaves unknown (an end not surveyed, a blank flag, a code not known here) stays as
    /// guessed, made to fit the surveyed approach system: a touchdown zone with a Cat II system,
    /// strobes with no system.
    pub fn surveyed(mut self, lights: [Option<&EndLights>; 2]) -> Self {
        for (e, l) in lights.iter().enumerate() {
            let Some(l) = l else { continue };
            if let Some(system) = surveyed_approach(&l.approach) {
                self.approach[e] = system;
            }
            let system = self.approach[e];
            self.touchdown[e] = l.touchdown.unwrap_or(system.precision_cat2());
            let guessed_reil = self.reil[e] && matches!(system, Approach::None | Approach::Simple);
            self.reil[e] = l.reil.unwrap_or(guessed_reil) || system == Approach::Odals;
            let glide = surveyed_glide(&l.glide);
            self.papi[e] = glide.is_some();
            (self.papi_boxes[e], self.papi_right[e]) = glide.unwrap_or((4, false));
        }
        let known = || lights.iter().flatten();
        if known().any(|l| l.centreline == Some(true)) {
            self.centreline = true;
        } else if known().next().is_some() && known().all(|l| l.centreline == Some(false)) {
            self.centreline = false;
        }
        self.centre_spacing_m = if self.centreline { 15.0 } else { 30.0 };
        self
    }
}

/// The end (0 or 1) of a runway running `dir` (east, north) from its first end whose landings head
/// most into the wind blowing from `wind_from` (degrees): end 0's land towards `dir`.
pub fn into_wind_end(dir: [f64; 2], wind_from: f64) -> usize {
    let (s, c) = wind_from.to_radians().sin_cos();
    // landing at end 0 heads along `dir`: into the wind when `dir` points where it comes from
    if dir[0] * s + dir[1] * c >= 0.0 { 0 } else { 1 }
}

/// A runway's frame in metres: its quad, world units per metre and the unit vector along it (a
/// world Mercator direction: east, north).
#[derive(Debug, Clone, Copy)]
struct Frame {
    quad: RunwayQuad,
    k: f64,
    dir: DVec2,
}

impl Frame {
    fn new(quad: RunwayQuad) -> Self {
        let k = quad.along.length();
        Frame { quad, k, dir: quad.along / k }
    }

    /// The world point `s` metres along from the first end and `r` right of the centreline.
    fn world(&self, s: f64, r: f64) -> DVec2 {
        self.quad.ends[0] + self.quad.along * s + self.quad.right * r
    }

    fn at(&self, s: f64, r: f64) -> [f64; 2] {
        world_to_lng_lat(self.world(s, r).to_array())
    }

    /// Metres along and right of a world point.
    fn metres(&self, p: DVec2) -> DVec2 {
        self.quad.runway_metres(p)
    }

    /// Whether a world point stands on the runway's pavement grown by `margin` metres.
    fn covers(&self, p: DVec2, margin: f64) -> bool {
        let m = self.metres(p);
        (-margin..=self.quad.length_m + margin).contains(&m.x) && m.y.abs() <= 0.5 * self.quad.width_m + margin
    }
}

fn east_north(v: DVec2) -> [f64; 2] {
    [v.x, v.y]
}

/// The colour code of an edge light seen by a pilot rolling towards an end `remaining` metres on,
/// before a displaced threshold (red) or not.
fn edge_colour(remaining: f64, caution: f64, before_threshold: bool) -> [u8; 3] {
    if before_threshold {
        RED
    } else if remaining < caution {
        YELLOW
    } else {
        WHITE
    }
}

/// The colour code of the `index`th centreline light seen by a pilot rolling towards an end
/// `remaining` metres on.
pub fn centre_colour(remaining: f64, index: usize) -> [u8; 3] {
    let red = remaining < CENTRE_RED_M || (remaining < CENTRE_ALTERNATE_M && index % 2 == 1);
    if red { RED } else { WHITE }
}

/// A row of lights at `run` (metres, in order) cut into pieces of at most [`CROSSBAR_PIECE`] as
/// even as they go: `piece(first, last, count)` for each.
fn pieces(run: &[f64], piece: &mut dyn FnMut(f64, f64, usize)) {
    let count = run.len();
    let n = count.div_ceil(CROSSBAR_PIECE);
    let mut first = 0;
    for p in 0..n {
        let next = count * (p + 1) / n;
        piece(run[first], run[next - 1], next - first);
        first = next;
    }
}

/// How many lights, evenly apart at most `spacing` metres, span `length` metres (both ends lit).
fn span_count(length: f64, spacing: f64) -> usize {
    (length / spacing).ceil().max(1.0) as usize + 1
}

/// A runway's lights (`plan` for it, `displaced` its ends' displaced thresholds in metres, its
/// approach lights at most `reach` metres out from each threshold). Its edge, threshold and
/// touchdown zone lights stand nowhere on the pavement of the `others` (a crossing runway); its
/// centreline runs on across them.
fn runway_lights(f: &Frame, plan: &Plan, displaced: [f64; 2], reach: [f64; 2], others: &[Frame], out: &mut Vec<Light>) {
    let l = f.quad.length_m;
    let half = 0.5 * f.quad.width_m;
    let to_b = east_north(f.dir);
    let to_a = east_north(-f.dir);
    let clear = |s: f64, r: f64| {
        let w = f.world(s, r);
        !others.iter().any(|o| o.covers(w, 0.5))
    };
    let steady = |kind, s: f64, r: f64, colour, beam| Light::one(kind, f.at(s, r), 0.4, colour, beam, None);
    // Which colour a split light shows from straight above (the cosine 0; [`Beam::Split`]): of
    // white and yellow, white (a runway reads white from above, its caution zone only looking
    // along it from the far end); else the nearer end's code (a centreline's red ends).
    let above = |colour: [u8; 3], alt: [u8; 3], s: f64| match (colour, alt) {
        (WHITE, YELLOW) => -EDGE_WHITE_ABOVE,
        (YELLOW, WHITE) => EDGE_WHITE_ABOVE,
        _ if s < 0.5 * l => -0.3,
        _ => 0.3,
    };

    // edge lights: the colour towards B is what a pilot rolling towards A sees (A `s` metres on)
    let caution = EDGE_CAUTION_M.min(l / 3.0);
    let n = span_count(l, EDGE_SPACING_M);
    for i in 0..n {
        let s = l * i as f64 / (n - 1) as f64;
        let towards_a = edge_colour(s, caution, l - s < displaced[1]);
        let towards_b = edge_colour(l - s, caution, s < displaced[0]);
        for side in [-1.0, 1.0] {
            let r = side * (half + EDGE_OUTSIDE_M);
            if clear(s, r) {
                let beam = Beam::Split { alt: towards_b, toward: to_b, boundary: above(towards_a, towards_b, s) };
                out.push(steady(Kind::Edge, s, r, towards_a, beam));
            }
        }
    }

    // the ends: threshold (green, to the approach) and end (red, to the runway) bars, in pieces of
    // at most `CROSSBAR_PIECE` lights a glow, none on another runway
    let bar = |out: &mut Vec<Light>, s: f64, rs: &mut dyn Iterator<Item = f64>, colour: [u8; 3], beam: Beam| {
        let mut run: Vec<f64> = Vec::new();
        let flush = |run: &mut Vec<f64>, out: &mut Vec<Light>| {
            pieces(run, &mut |first, last, n| out.push(steady(Kind::Threshold, s, 0.5 * (first + last), colour, beam).group(n, 0.5 * (last - first).abs())));
            run.clear();
        };
        for r in rs {
            if clear(s, r) {
                run.push(r);
            } else {
                flush(&mut run, out);
            }
        }
        flush(&mut run, out);
    };
    let across = span_count(2.0 * half, BAR_SPACING_M);
    for (e, &d) in displaced.iter().enumerate() {
        let (s_end, inward, outward) = if e == 0 { (0.0, to_b, to_a) } else { (l, to_a, to_b) };
        let sign = if e == 0 { 1.0 } else { -1.0 };
        let rs = &mut (0..across).map(|j| -half + 2.0 * half * j as f64 / (across - 1) as f64);
        if d > 0.0 {
            bar(out, s_end, rs, RED, Beam::Split { alt: BLACK, toward: inward, boundary: -0.3 });
            // green wing bars outside the edges at the displaced threshold
            for side in [-1.0, 1.0] {
                let wing = &mut (0..5).map(|j| side * (half + EDGE_OUTSIDE_M + BAR_SPACING_M * f64::from(j)));
                bar(out, s_end + sign * d, wing, GREEN, Beam::Split { alt: BLACK, toward: outward, boundary: -0.3 });
            }
        } else {
            bar(out, s_end, rs, GREEN, Beam::Split { alt: RED, toward: outward, boundary: -0.3 });
        }
    }

    // the centreline
    if plan.centreline {
        let c = plan.centre_spacing_m;
        // (a runway's length is its ends' distance: a few centimetres off a whole number of steps)
        let n = (l / c + 0.01).floor() as usize;
        let start = 0.5 * (l - (n - 1) as f64 * c);
        for k in 0..n {
            let s = start + c * k as f64;
            let (colour, alt) = (centre_colour(s, k), centre_colour(l - s, k));
            let beam = Beam::Split { alt, toward: to_b, boundary: above(colour, alt, s) };
            out.push(steady(Kind::Centre, s, 0.0, colour, beam).spaced(c));
        }
    }

    // each end's touchdown zone, approach lights, PAPI and strobes
    for e in 0..2 {
        let outward = if e == 0 { -f.dir } else { f.dir };
        let threshold = if e == 0 { displaced[0] } else { l - displaced[1] };
        // (metres in from the threshold and right of the inbound pilot: as `f.at`'s)
        let sign = if e == 0 { 1.0 } else { -1.0 };
        let inside = |x: f64, y: f64| f.at(threshold + sign * x, sign * y);
        let landing = l - displaced[e];
        if plan.touchdown[e] {
            // a barrette of three each side every row, one glow each (its middle light's place)
            let y = TDZ_INNER_M + TDZ_LIGHT_SPACING_M;
            let mut x = TDZ_ROW_M;
            while x <= TDZ_LENGTH_M.min(0.5 * landing) + 1e-6 {
                for side in [-1.0, 1.0] {
                    if !clear(threshold + sign * x, sign * side * y) {
                        continue;
                    }
                    let beam = Beam::Split { alt: BLACK, toward: east_north(outward), boundary: -0.4 };
                    let light = Light::one(Kind::Touchdown, inside(x, side * y), 0.4, WHITE, beam, None);
                    // (faded where it runs into the centreline on the screen)
                    out.push(light.group(3, TDZ_LIGHT_SPACING_M).spaced(y));
                }
                x += TDZ_ROW_M;
            }
        }
        if plan.papi[e] {
            let aim = if landing >= 2400.0 {
                400.0
            } else if landing >= 1500.0 {
                300.0
            } else {
                (landing / 4.0).min(250.0)
            };
            // left of the inbound pilot (y negative), or right where the survey says
            let angles: &[f64] = if plan.papi_boxes[e] == 2 { &PAPI2_ANGLES_DEG } else { &PAPI_ANGLES_DEG };
            let side = if plan.papi_right[e] { -1.0 } else { 1.0 };
            for (i, angle) in angles.iter().enumerate() {
                let y = -side * (half + PAPI_EDGE_M + PAPI_SPACING_M * i as f64);
                let beam = Beam::Papi { red: RED, toward: east_north(outward), tan: angle.to_radians().tan() };
                out.push(Light::one(Kind::Papi, inside(aim, y), 0.8, WHITE, beam, None));
            }
        }
        if plan.reil[e] {
            for side in [-1.0, 1.0] {
                let flash = Flash { period_s: 0.5, phase: 0.0, duty: 0.08 };
                out.push(Light::one(Kind::Strobe, inside(0.0, side * (half + 12.0)), 0.8, FLASH_WHITE, Beam::AllRound, Some(flash)));
            }
        }
        // the approach lights, out from the threshold (x metres out, y right of the inbound pilot)
        let outside = |x: f64, y: f64| f.at(threshold - sign * x, sign * y);
        approach_lights(plan.approach[e], &outside, reach[e], out);
    }
}

/// A group of an approach system's lights drawn as one glow: `n` lights `spacing` metres apart
/// across, centred `x` metres out and `y` right, in `colour`; `detail` as [`Light::spacing_m`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Barrette {
    pub x: f64,
    pub y: f64,
    pub n: usize,
    pub spacing: f64,
    pub colour: [u8; 3],
    pub detail: f64,
}

/// An approach system's lights, placed by `at(metres out from the threshold, metres right)`, those
/// at most `reach` metres out: a glow a barrette or a piece of a crossbar ([`Barrette`]), and its
/// sequenced flashers.
pub fn approach_lights(system: Approach, at: &dyn Fn(f64, f64) -> [f64; 2], reach: f64, out: &mut Vec<Light>) {
    approach_barrettes(system, &mut |b| {
        if b.x <= reach + 1.0 {
            let light = Light::one(Kind::Approach, at(b.x, b.y), 1.0, b.colour, Beam::AllRound, None);
            out.push(light.group(b.n, 0.5 * (b.n - 1) as f64 * b.spacing).spaced(b.detail));
        }
    });
    // the sequenced flashers left, outermost first
    let mut xs: Vec<f64> = flasher_stations(system).into_iter().filter(|x| *x <= reach + 1.0).collect();
    xs.sort_by(|a, b| b.total_cmp(a));
    let n = xs.len();
    for (i, x) in xs.iter().enumerate() {
        out.push(Light::one(Kind::Strobe, at(*x, 0.0), 2.0, FLASH_WHITE, Beam::AllRound, Some(rabbit_flash(i, n))));
    }
}

/// Where an approach system's sequenced flashers stand, metres out from the threshold.
pub fn flasher_stations(system: Approach) -> Vec<f64> {
    let station = 100.0 * FT;
    match system {
        Approach::Malsr => (8..=12).map(|k| 2.0 * station * f64::from(k)).collect(),
        Approach::Alsf2 | Approach::Alsf1 => (10..=24).map(|k| station * f64::from(k)).collect(),
        Approach::Malsf => (5..=7).map(|k| 2.0 * station * f64::from(k)).collect(),
        Approach::Odals => (1..=5).map(|k| 3.0 * station * f64::from(k)).collect(),
        _ => Vec::new(),
    }
}

/// An approach system's steady lights, as barrettes and pieces of crossbars ([`Barrette`]).
pub fn approach_barrettes(system: Approach, light: &mut dyn FnMut(Barrette)) {
    // a barrette of `n` lights `spacing` apart across, centred on `y`
    let barrette = |light: &mut dyn FnMut(Barrette), x: f64, y: f64, n: usize, spacing: f64, colour: [u8; 3]| {
        light(Barrette { x, y, n, spacing, colour, detail: 0.0 });
    };
    // a crossbar from `inner` to `outer` metres either side, lights `spacing` apart, in pieces of
    // at most `CROSSBAR_PIECE`
    let crossbar = |light: &mut dyn FnMut(Barrette), x: f64, inner: f64, outer: f64, spacing: f64| {
        let count = ((outer - inner) / spacing + 1e-6).floor() as usize + 1;
        let run: Vec<f64> = (0..count).map(|j| inner + spacing * j as f64).collect();
        pieces(&run, &mut |first, last, n| {
            for side in [-1.0, 1.0] {
                light(Barrette { x, y: side * 0.5 * (first + last), n, spacing, colour: APPROACH_WHITE, detail: 0.0 });
            }
        });
    };
    // red side barrettes at the touchdown zone's lights' offset, faded where they would run into
    // the centre barrette on the screen
    let side_rows = |light: &mut dyn FnMut(Barrette), xs: &mut dyn Iterator<Item = f64>| {
        let y = TDZ_INNER_M + TDZ_LIGHT_SPACING_M;
        for x in xs {
            for side in [-1.0, 1.0] {
                light(Barrette { x, y: side * y, n: 3, spacing: TDZ_LIGHT_SPACING_M, colour: RED, detail: y });
            }
        }
    };
    let station = 100.0 * FT;
    match system {
        Approach::None => {}
        Approach::Simple => {
            for k in 1..=7 {
                barrette(light, 60.0 * f64::from(k), 0.0, 1, 1.0, APPROACH_WHITE);
            }
            crossbar(light, 300.0, 3.0, 9.0, 3.0);
        }
        Approach::CalvertI | Approach::CalvertII => {
            let cat2 = system == Approach::CalvertII;
            for k in 1..=30 {
                let x = 30.0 * f64::from(k);
                if cat2 && x <= 300.0 {
                    barrette(light, x, 0.0, 5, 1.0, APPROACH_WHITE);
                } else {
                    // distance coding: one light, two, three by the third of the system
                    let n = 1 + ((x - 1.0) / 300.0).floor() as usize;
                    barrette(light, x, 0.0, n, 1.5, APPROACH_WHITE);
                }
            }
            for (x, half) in [(150.0, 8.0), (300.0, 15.0), (450.0, 18.0), (600.0, 21.0), (750.0, 24.0)] {
                crossbar(light, x, 3.0, half, 2.7);
            }
            if cat2 {
                side_rows(light, &mut (1..=9).map(|k| 30.0 * f64::from(k)));
            }
        }
        Approach::Odals => {}
        Approach::Malsr | Approach::Mals | Approach::Malsf => {
            for k in 1..=7 {
                barrette(light, 2.0 * station * f64::from(k), 0.0, 5, 1.05, APPROACH_WHITE);
            }
            crossbar(light, 10.0 * station, 3.0, 10.5, 1.5);
        }
        Approach::Alsf2 => {
            for k in 1..=24 {
                barrette(light, station * f64::from(k), 0.0, 5, 1.05, APPROACH_WHITE);
            }
            crossbar(light, 5.0 * station, 3.0, 7.5, 1.5);
            crossbar(light, 10.0 * station, 3.0, 15.0, 1.5);
            side_rows(light, &mut (1..=9).map(|k| station * f64::from(k)));
        }
        Approach::Alsf1 => {
            for k in 1..=24 {
                barrette(light, station * f64::from(k), 0.0, 5, 1.05, APPROACH_WHITE);
            }
            crossbar(light, 10.0 * station, 3.0, 15.0, 1.5);
            // red terminating bars of three either side at 200 ft
            for side in [-1.0, 1.0] {
                light(Barrette { x: 2.0 * station, y: side * 4.6, n: 3, spacing: 1.05, colour: RED, detail: 0.0 });
            }
        }
    }
}

/// The `i`th of `n` sequenced flashers' flash (the outermost the 0th): on for a step of the
/// rabbit's clock as the run passes it ([`RABBIT_PERIOD_S`], [`RABBIT_STEPS`], [`RABBIT_SWEEP`]).
pub fn rabbit_flash(i: usize, n: usize) -> Flash {
    let steps = f64::from(RABBIT_STEPS);
    let step = (i as f64 * RABBIT_SWEEP * steps / n.max(1) as f64).floor();
    Flash { period_s: RABBIT_PERIOD_S, phase: (-step / steps).rem_euclid(1.0), duty: 1.0 / steps }
}

/// How far out `system` may reach from the threshold `at(0, 0)` before it runs over another
/// runway (within 30 m of its pavement) of `others`: its length, or where it meets one.
fn approach_reach(system: Approach, at: &dyn Fn(f64) -> DVec2, others: &[Frame]) -> f64 {
    let length = system.length_m();
    let mut x = 30.0;
    while x <= length + 1e-6 {
        let p = at(x);
        if others.iter().any(|o| o.covers(p, 30.0)) {
            return x - 30.0;
        }
        x += 30.0;
    }
    length
}

/// Whether a runway is lit: not marked unlit, at least [`MIN_LIT_RUNWAY_M`] long and not a
/// helipad (an `H` ident: OurAirports lists helipads as runways).
fn lit(r: &Runway, q: &RunwayQuad) -> bool {
    r.lighted != Some(false) && q.length_m >= MIN_LIT_RUNWAY_M && !r.ends.iter().any(|e| e.ident.trim_start().starts_with(['H', 'h']))
}

/// The lights of `runways` and of the taxi `lines` among them.
pub fn build(runways: &[Runway], lines: &[TaxiLine]) -> Vec<Light> {
    let frames: Vec<(Frame, &Runway)> = runways.iter().filter_map(|r| RunwayQuad::of(r).filter(|q| lit(r, q)).map(|q| (Frame::new(q), r))).collect();
    let mut out = Vec::new();
    let mut cat2 = Vec::with_capacity(frames.len());
    for (i, (f, r)) in frames.iter().enumerate() {
        let l = f.quad.length_m;
        let displaced = [0, 1].map(|e| (r.ends[e].displaced_ft.max(0.0) * FT).min(0.4 * l));
        let place = world_to_lng_lat(f.quad.ends[0].to_array());
        let faa = faa_region(place);
        // a guess with the precision end into the wind, and what a survey says of its ends over it
        let guessed = plan(l, f.quad.width_m, faa).one_precision_end(into_wind_end(east_north(f.dir), prevailing_wind_from(place)), faa);
        let mut plan = guessed.surveyed([r.ends[0].lights.as_ref(), r.ends[1].lights.as_ref()]);
        cat2.push(plan.centreline);
        // an approach system that would run over another runway stops short, or is left out (with
        // strobes instead) when it would lose more than half of itself
        let others: Vec<Frame> = frames.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| o.0).collect();
        let reach = [0, 1].map(|e| {
            let system = plan.approach[e];
            let (threshold, out_dir) = if e == 0 { (displaced[0], -f.dir) } else { (l - displaced[1], f.dir) };
            let origin = f.world(threshold, 0.0);
            let reach = approach_reach(system, &|x| origin + out_dir * (x * f.k), &others);
            if system != Approach::None && reach < 0.5 * system.length_m() {
                plan.approach[e] = Approach::None;
                plan.reil[e] = true;
            }
            reach
        });
        runway_lights(f, &plan, displaced, reach, &others, &mut out);
    }
    let quads: Vec<Frame> = frames.iter().map(|(f, _)| *f).collect();
    taxi_lights(&quads, &cat2, lines, &mut out);
    guard_lights(&frames, lines, &mut out);
    out
}

/// A taxi line in metres: its points (east, north from the frame's origin), and at each point
/// whether the line bends there tighter than [`CURVE_RADIUS_M`].
struct Path {
    points: Vec<DVec2>,
    curved: Vec<bool>,
    /// Arc length at each point.
    at: Vec<f64>,
}

impl Path {
    fn new(points: Vec<DVec2>) -> Self {
        let mut at = vec![0.0; points.len()];
        for i in 1..points.len() {
            at[i] = at[i - 1] + (points[i] - points[i - 1]).length();
        }
        let mut curved = vec![false; points.len()];
        for i in 1..points.len().saturating_sub(1) {
            let (a, b) = (points[i] - points[i - 1], points[i + 1] - points[i]);
            let (la, lb) = (a.length(), b.length());
            if la < 1e-6 || lb < 1e-6 {
                continue;
            }
            let turn = (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos();
            // the radius of a circle through the bend's neighbouring halves
            curved[i] = turn > 1e-3 && 0.5 * (la + lb) / turn < CURVE_RADIUS_M;
        }
        Path { points, curved, at }
    }

    fn length(&self) -> f64 {
        self.at.last().copied().unwrap_or(0.0)
    }

    /// The point `s` metres along, and the unit direction there.
    fn point(&self, s: f64) -> (DVec2, DVec2) {
        let i = self.at.partition_point(|a| *a <= s).clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let len = self.at[i] - self.at[i - 1];
        let t = if len > 1e-9 { ((s - self.at[i - 1]) / len).clamp(0.0, 1.0) } else { 0.0 };
        (a.lerp(b, t), (b - a).normalize_or(DVec2::X))
    }

    /// Whether the line bends within `near` metres of `s`.
    fn curved_near(&self, s: f64, near: f64) -> bool {
        self.at.iter().zip(&self.curved).any(|(a, c)| *c && (a - s).abs() <= near)
    }

    /// Places along it: from half a straight step in, `steps[0]` apart, `steps[1]` near bends.
    fn walk(&self, steps: [f64; 2]) -> Vec<f64> {
        let length = self.length();
        let mut out = Vec::new();
        let mut s = 0.5 * steps[1].min(length);
        while s <= length {
            out.push(s);
            s += if self.curved_near(s, steps[0]) { steps[1] } else { steps[0] };
        }
        out
    }
}

/// Points in a grid of cells, to find those near a place.
struct Near {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<DVec2>>,
}

impl Near {
    fn new(cell: f64) -> Self {
        Near { cell, cells: HashMap::new() }
    }

    fn key(&self, p: DVec2) -> (i64, i64) {
        ((p.x / self.cell).floor() as i64, (p.y / self.cell).floor() as i64)
    }

    /// Whether a point lies within `r` (at most the cell) of `p`.
    fn any_within(&self, p: DVec2, r: f64) -> bool {
        let (x, y) = self.key(p);
        (x - 1..=x + 1).any(|i| (y - 1..=y + 1).any(|j| self.cells.get(&(i, j)).is_some_and(|v| v.iter().any(|q| q.distance_squared(p) < r * r))))
    }

    fn add(&mut self, p: DVec2) {
        let k = self.key(p);
        self.cells.entry(k).or_default().push(p);
    }
}

/// Segments in a grid of cells, to find those near a place.
struct Segments {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<(DVec2, DVec2)>>,
}

impl Segments {
    fn new(cell: f64) -> Self {
        Segments { cell, cells: HashMap::new() }
    }

    fn add(&mut self, a: DVec2, b: DVec2) {
        let (lo, hi) = (a.min(b), a.max(b));
        let c = self.cell;
        for i in (lo.x / c).floor() as i64..=(hi.x / c).floor() as i64 {
            for j in (lo.y / c).floor() as i64..=(hi.y / c).floor() as i64 {
                self.cells.entry((i, j)).or_default().push((a, b));
            }
        }
    }

    /// Whether a segment passes within `r` (at most the cell) of `p`.
    fn any_within(&self, p: DVec2, r: f64) -> bool {
        let (x, y) = ((p.x / self.cell).floor() as i64, (p.y / self.cell).floor() as i64);
        (x - 1..=x + 1).any(|i| {
            (y - 1..=y + 1).any(|j| {
                self.cells.get(&(i, j)).is_some_and(|v| {
                    v.iter().any(|(a, b)| {
                        let d = *b - *a;
                        let t = if d.length_squared() > 1e-12 { ((p - *a).dot(d) / d.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                        (*a + d * t).distance_squared(p) < r * r
                    })
                })
            })
        })
    }
}

/// The half width of a taxiway near a runway `width_m` wide (ICAO code E's 23 m by the widest
/// runways, 18 m by medium ones, 15 m else), metres.
pub fn taxiway_half_width(width_m: f64) -> f64 {
    match width_m {
        w if w >= 44.0 => 11.5,
        w if w >= 29.0 => 9.0,
        _ => 7.5,
    }
}

/// The taxi lines' centreline and edge lights. A taxiway is lit by one or the other, as most are:
/// near a runway with centreline lights (`cat2`, a Cat II/III runway: its airport has taxiway
/// centreline lights) by green centrelines, with blue edges only round its bends; elsewhere by
/// blue edges alone. Apron taxilanes get their dimmer centrelines only with the taxiways'.
fn taxi_lights(runways: &[Frame], cat2: &[bool], lines: &[TaxiLine], out: &mut Vec<Light>) {
    let lines: Vec<&TaxiLine> = lines.iter().filter(|l| l.kind != TaxiKind::Runway && l.points.len() >= 2).collect();
    let Some(first) = lines.first().map(|l| DVec2::from(lng_lat_to_world(l.points[0]))) else { return };
    // a frame in metres round the first point (east, north)
    let k = 512.0 / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * world_to_lng_lat(first.to_array())[1].to_radians().cos());
    let to_m = |p: [f64; 2]| {
        let mut w = DVec2::from(lng_lat_to_world(p)) - first;
        w.x -= 512.0 * (w.x / 512.0).round();
        w / k
    };
    let to_world = |m: DVec2| first + m * k;
    let at = |m: DVec2| world_to_lng_lat(to_world(m).to_array());
    let paths: Vec<(Path, &TaxiLine)> = lines.iter().map(|l| (Path::new(l.points.iter().map(|p| to_m(*p)).collect()), *l)).collect();
    let mut segments = Segments::new(40.0);
    for (p, _) in &paths {
        for w in p.points.windows(2) {
            segments.add(w[0], w[1]);
        }
    }
    // the nearest runway to a place: its frame
    let nearest = |p: DVec2| {
        runways.iter().min_by(|a, b| {
            let d = |f: &Frame| (to_m(world_to_lng_lat(f.world(0.5 * f.quad.length_m, 0.0).to_array())) - p).length();
            d(a).total_cmp(&d(b))
        })
    };
    let on_runway = |w: DVec2, margin: f64| runways.iter().any(|f| f.covers(w, margin));
    // whether a Cat II/III runway is within an airport's reach of a place
    let centrelined = |p: DVec2| {
        runways.iter().zip(cat2).any(|(f, c)| *c && (to_m(world_to_lng_lat(f.world(0.5 * f.quad.length_m, 0.0).to_array())) - p).length() < AIRPORT_REACH_M)
    };
    let mut centres = Near::new(20.0);
    let mut edges = Near::new(20.0);
    for (path, line) in &paths {
        if path.length() < 1.0 {
            continue;
        }
        let middle = path.points[path.points.len() / 2];
        let near = nearest(middle);
        let half = near.map_or(9.0, |f| taxiway_half_width(f.quad.width_m));
        let with_centre = centrelined(middle);
        let apron = line.kind == TaxiKind::Taxilane;
        if apron && !with_centre {
            continue;
        }
        // centreline: green, green and yellow by turns across a runway's strip, none on it
        let centre_walk = if with_centre { path.walk(TAXI_CENTRE_M) } else { Vec::new() };
        for (i, s) in centre_walk.into_iter().enumerate() {
            let (p, _) = path.point(s);
            let w = to_world(p);
            if on_runway(w, 1.0) || centres.any_within(p, 0.4 * TAXI_CENTRE_M[1]) {
                continue;
            }
            centres.add(p);
            let in_strip = runways.iter().any(|f| {
                let m = f.metres(w);
                (0.0..=f.quad.length_m).contains(&m.x) && m.y.abs() < hold_distance(f.quad.width_m)
            });
            let colour = if in_strip && i % 2 == 1 { YELLOW } else { TAXI_GREEN };
            let kind = if apron { Kind::ApronCentre } else { Kind::TaxiCentre };
            let spacing = if path.curved_near(s, TAXI_CENTRE_M[0]) { TAXI_CENTRE_M[1] } else { TAXI_CENTRE_M[0] };
            out.push(Light::one(kind, at(p), 0.2, colour, Beam::AllRound, None).spaced(spacing));
        }
        if apron {
            continue;
        }
        // edges: blue, either side, not on another taxiway's or a runway's pavement (with
        // centrelines, round bends only)
        for s in path.walk(TAXI_EDGE_M) {
            let curved = path.curved_near(s, TAXI_EDGE_M[0]);
            if with_centre && !path.curved_near(s, TAXI_EDGE_M[1]) {
                continue;
            }
            let (p, dir) = path.point(s);
            let normal = DVec2::new(dir.y, -dir.x);
            for side in [-1.0, 1.0] {
                let q = p + normal * (side * (half + TAXI_EDGE_OUTSIDE_M));
                if segments.any_within(q, half + 0.5) || on_runway(to_world(q), 8.0) || edges.any_within(q, 0.5 * TAXI_EDGE_M[1]) {
                    continue;
                }
                edges.add(q);
                let spacing = if curved { TAXI_EDGE_M[1] } else { TAXI_EDGE_M[0] };
                out.push(Light::one(Kind::TaxiEdge, at(q), 0.3, BLUE, Beam::AllRound, None).spaced(spacing));
            }
        }
    }
}

/// Runway guard lights: a pair of yellow lights flashing in turn either side of each taxiway where
/// it holds short of a runway, across the taxiway (along the normal of its line at the hold).
fn guard_lights(frames: &[(Frame, &Runway)], lines: &[TaxiLine], out: &mut Vec<Light>) {
    let world: Vec<Vec<DVec2>> =
        lines.iter().filter(|l| l.kind != TaxiKind::Runway).map(|l| l.points.iter().map(|p| DVec2::from(lng_lat_to_world(*p))).collect()).collect();
    // the unit direction (world) of the taxi line segment nearest `p`
    let direction = |p: DVec2| {
        let mut best = (f64::MAX, DVec2::X);
        for pts in &world {
            for w in pts.windows(2) {
                let d = w[1] - w[0];
                let len2 = d.length_squared();
                if len2 <= 1e-24 {
                    continue;
                }
                let t = ((p - w[0]).dot(d) / len2).clamp(0.0, 1.0);
                let dist = (w[0] + d * t).distance_squared(p);
                if dist < best.0 {
                    best = (dist, d / len2.sqrt());
                }
            }
        }
        best.1
    };
    for (f, _) in frames {
        let half = taxiway_half_width(f.quad.width_m) + TAXI_EDGE_OUTSIDE_M;
        for (p, _) in hold_points(&f.quad, lines) {
            let d = direction(p);
            let normal = DVec2::new(d.y, -d.x);
            for (side, phase) in [(-1.0, 0.0), (1.0, 0.5)] {
                let w = p + normal * (side * half * f.k);
                let flash = Flash { period_s: 1.2, phase, duty: 0.5 };
                out.push(Light::one(Kind::Guard, world_to_lng_lat(w.to_array()), 0.6, YELLOW, Beam::AllRound, Some(flash)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::RunwayEnd;

    use super::*;

    const M_PER_DEG: f64 = rustradar_core::geo::EARTH_CIRCUMFERENCE_M / 360.0;

    fn end(ident: &str, lat: f64, lon: f64, displaced_ft: f64) -> RunwayEnd {
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft, lights: None }
    }

    /// A runway `length` metres long east from `[lon, lat]`, `width` metres wide.
    fn runway(lon: f64, lat: f64, length: f64, width: f64) -> Runway {
        let dlon = length / (M_PER_DEG * lat.to_radians().cos());
        Runway {
            length_ft: Some(length / FT),
            width_ft: Some(width / FT),
            surface: "ASP".into(),
            ends: [end("09", lat, lon, 0.0), end("27", lat, lon + dlon, 0.0)],
            lighted: None,
        }
    }

    /// Metres east and north of `[lon, lat]` from `[lon0, lat0]`.
    fn metres([lon0, lat0]: [f64; 2], [lon, lat]: [f64; 2]) -> DVec2 {
        DVec2::new((lon - lon0) * M_PER_DEG * lat0.to_radians().cos(), (lat - lat0) * M_PER_DEG)
    }

    fn of(lights: &[Light], kind: Kind) -> Vec<Light> {
        lights.iter().filter(|l| l.kind == kind).copied().collect()
    }

    /// The colour seen by a pilot rolling west (towards the first end) and east.
    fn colours(light: &Light) -> ([u8; 3], [u8; 3]) {
        match light.beam {
            Beam::Split { alt, toward, .. } => {
                assert!(toward[0] > 0.99, "the colour is the one shown east: {toward:?}");
                (light.colour, alt)
            }
            _ => (light.colour, light.colour),
        }
    }

    /// The represented lights of `lights` ([`Light::count`]).
    fn lights_in(lights: &[Light]) -> u32 {
        lights.iter().map(|l| l.count).sum()
    }

    /// The colour a split light shows seen from straight above.
    fn from_above(light: &Light) -> [u8; 3] {
        match light.beam {
            Beam::Split { alt, boundary, .. } => if boundary < 0.0 { light.colour } else { alt },
            _ => light.colour,
        }
    }

    /// A 3000 m by 45 m runway (ICAO, at 60° N): edge lights every 60 m both sides, yellow over
    /// the last 600 m one way, white from above; the centreline every 15 m, red over the last
    /// 300 m and red and white by turns before that; touchdown zone barrettes; threshold bars
    /// green one way and red the other; Calvert Cat II approach lights from the east (into the
    /// westerlies), the simple system from the west; PAPI.
    #[test]
    fn a_long_wide_runway_has_every_runway_light() {
        let origin = [18.0, 60.0];
        let lights = build(&[runway(origin[0], origin[1], 3000.0, 45.0)], &[]);
        let m = |l: &Light| metres(origin, l.at);
        // edges: 51 a side, 60 m apart, 24 m off the centreline
        let edges = of(&lights, Kind::Edge);
        assert_eq!(edges.len(), 2 * 51);
        let north: Vec<DVec2> = edges.iter().map(m).filter(|p| p.y > 0.0).collect();
        assert_eq!(north.len(), 51);
        for w in north.windows(2) {
            assert!(((w[1].x - w[0].x) - 60.0).abs() < 0.5, "{w:?}");
        }
        assert!(north.iter().all(|p| (p.y - 24.0).abs() < 0.5), "{north:?}");
        for e in &edges {
            let x = m(e).x;
            let (west, east) = colours(e);
            assert_eq!(west, if x < 600.0 { YELLOW } else { WHITE }, "at {x}");
            assert_eq!(east, if x > 2400.0 { YELLOW } else { WHITE }, "at {x}");
            // (the caution zone is yellow only seen along the runway from its far end)
            assert_eq!(from_above(e), WHITE, "at {x}");
            assert_eq!(e.spacing_m, 0.0, "edge lights always show");
        }
        // the centreline: 200 lights 15 m apart
        let centre = of(&lights, Kind::Centre);
        assert_eq!(centre.len(), 200);
        let xs: Vec<f64> = centre.iter().map(|l| m(l).x).collect();
        assert!((xs[0] - 7.5).abs() < 0.5 && (xs[199] - 2992.5).abs() < 0.5, "{} {}", xs[0], xs[199]);
        assert!(centre.iter().all(|l| l.spacing_m == 15.0));
        // from above, the red ends show red
        assert!(centre.iter().zip(&xs).all(|(l, x)| (*x > 300.0 && *x < 2700.0) || from_above(l) == RED));
        for (l, x) in centre.iter().zip(&xs) {
            let (west, _) = colours(l);
            if *x < 300.0 {
                assert_eq!(west, RED, "{x}");
            } else if *x > 900.0 {
                assert_eq!(west, WHITE, "{x}");
            }
        }
        let alternating: Vec<[u8; 3]> = centre.iter().zip(&xs).filter(|(_, x)| (300.0..900.0).contains(*x)).map(|(l, _)| l.colour).collect();
        assert_eq!(alternating.len(), 40);
        assert!(alternating.windows(2).all(|w| w[0] != w[1]), "red and white by turns");
        // touchdown zone: 30 rows at the precision (east) end, a barrette of 3 lights a side,
        // each one glow 12.5 m off the centreline
        let tdz = of(&lights, Kind::Touchdown);
        assert_eq!((tdz.len(), lights_in(&tdz)), (30 * 2, 30 * 6));
        assert!(tdz.iter().all(|l| m(l).x > 2000.0 && (m(l).y.abs() - 12.5).abs() < 0.1 && l.count == 3 && l.spacing_m == 12.5));
        // threshold bars: 16 lights across each end in 4 glows, green outwards, red inwards
        let bars = of(&lights, Kind::Threshold);
        assert_eq!((bars.len(), lights_in(&bars)), (2 * 4, 2 * 16));
        assert!(bars.iter().all(|b| b.count == 4 && (b.spread_m - 4.5).abs() < 0.01), "{bars:?}");
        for b in &bars {
            let Beam::Split { alt, toward, .. } = b.beam else { panic!("split") };
            assert_eq!((b.colour, alt), (GREEN, RED));
            assert!((m(b).x < 1.0 && toward[0] < -0.99) || (m(b).x > 2999.0 && toward[0] > 0.99));
        }
        // Calvert II from the east: no flashers, 900 m out, red side barrettes (faded where they
        // run into the centre); the simple system from the west, 420 m
        assert!(of(&lights, Kind::Strobe).is_empty());
        let approach = of(&lights, Kind::Approach);
        let west = approach.iter().map(|l| m(l).x).fold(0.0, f64::min);
        let east = approach.iter().map(|l| m(l).x).fold(0.0, f64::max);
        assert!((west + 420.0).abs() < 1.0 && (east - 3900.0).abs() < 1.0, "{west} {east}");
        let red: Vec<Light> = approach.iter().filter(|l| l.colour == RED).copied().collect();
        assert_eq!((red.len(), lights_in(&red)), (9 * 2, 9 * 2 * 3));
        assert!(red.iter().all(|l| l.spacing_m == 12.5 && m(l).x > 3000.0));
        // PAPI: four boxes an end, left of the inbound pilot (south of the westbound... north of
        // the eastbound runway's first end), 15 m out from the edge and 9 m apart
        let papi = of(&lights, Kind::Papi);
        assert_eq!(papi.len(), 8);
        let west_papi: Vec<DVec2> = papi.iter().map(m).filter(|p| p.x < 1500.0).collect();
        assert!(west_papi.iter().all(|p| (p.x - 400.0).abs() < 0.5 && p.y > 0.0), "{west_papi:?}");
        let ys: Vec<f64> = west_papi.iter().map(|p| p.y).collect();
        assert!(ys.iter().zip([37.5, 46.5, 55.5, 64.5]).all(|(y, want)| (y - want).abs() < 0.5), "{ys:?}");
    }

    /// PAPI boxes: white from above their angle, red below, seen out along the approach; on a 3°
    /// path two of four are white.
    #[test]
    fn papi_boxes_show_two_white_on_the_glide_path() {
        let lights = build(&[runway(18.0, 60.0, 2500.0, 45.0)], &[]);
        let papi: Vec<Light> = of(&lights, Kind::Papi).into_iter().filter(|l| l.at[0] < 18.02).collect();
        assert_eq!(papi.len(), 4);
        let white = |deg: f64| {
            papi.iter()
                .filter(|l| {
                    let Beam::Papi { toward, tan, red } = l.beam else { panic!("papi") };
                    assert_eq!((l.colour, red), (WHITE, RED));
                    assert!(toward[0] < -0.99, "aimed west, out along the approach");
                    deg.to_radians().tan() > tan
                })
                .count()
        };
        assert_eq!(white(3.0), 2);
        assert_eq!(white(2.0), 0);
        assert_eq!(white(4.0), 4);
        assert_eq!(white(2.7), 1);
    }

    /// In the Americas, ALSF-2 with its rabbit: 15 sequenced flashers from 1000 ft to 2400 ft out
    /// from each threshold, each on for one step of its clock, the outermost first, the run over
    /// most of the half second; a medium runway MALSR with 5; a short one strobes at its ends.
    #[test]
    fn faa_runways_have_alsf2_and_malsr_with_a_rabbit() {
        let origin = [-122.4, 37.6];
        let lights = build(&[runway(origin[0], origin[1], 3000.0, 60.0)], &[]);
        // ALSF-2 from the east (landing west, into the westerlies), strobes at the west end
        let (rabbit, reil): (Vec<Light>, Vec<Light>) = of(&lights, Kind::Strobe).into_iter().partition(|l| l.flash.is_some_and(|f| f.period_s == RABBIT_PERIOD_S && f.duty < 0.08));
        assert_eq!((rabbit.len(), reil.len()), (15, 2));
        assert!(reil.iter().all(|l| metres(origin, l.at).x.abs() < 1.0));
        let mut east: Vec<(f64, Flash)> = rabbit.iter().map(|l| (metres(origin, l.at).x - 3000.0, l.flash.expect("flashes"))).collect();
        east.sort_by(|a, b| b.0.total_cmp(&a.0));
        assert!((east[0].0 - 2400.0 * FT).abs() < 1.0 && (east[14].0 - 1000.0 * FT).abs() < 1.0, "{east:?}");
        // the outermost lights first, one at a time: each comes on a step after the one outside it
        let on = |f: &Flash| ((1.0 - f.phase).rem_euclid(1.0) * f64::from(RABBIT_STEPS)).round();
        for w in east.windows(2) {
            assert_eq!(on(&w[1].1), on(&w[0].1) + 1.0, "{w:?}");
            assert_eq!(w[1].1.period_s, RABBIT_PERIOD_S);
            assert!((w[1].1.duty - 1.0 / f64::from(RABBIT_STEPS)).abs() < 1e-12);
        }
        assert_eq!(on(&east[0].1), 0.0);
        assert!(on(&east[14].1) < f64::from(RABBIT_STEPS), "{}", on(&east[14].1));
        // a crossbar at 1000 ft, red side rows; none west
        let approach = of(&lights, Kind::Approach);
        assert!(approach.iter().all(|l| metres(origin, l.at).x > 3000.0));
        assert!(approach.iter().any(|l| { let p = metres(origin, l.at); (p.x - 3000.0 - 1000.0 * FT).abs() < 1.0 && p.y.abs() > 9.0 }));
        assert_eq!(lights_in(&approach.iter().filter(|l| l.colour == RED).copied().collect::<Vec<_>>()), 9 * 2 * 3);
        // a barrette a glow: 24 centre barrettes of 5 (2.1 m either side), 2 + 4 crossbar pieces
        // and 18 side barrettes stand for ALSF-2's 200 steady lights
        assert_eq!((approach.len(), lights_in(&approach)), (48, 200));
        assert_eq!(approach.iter().filter(|l| l.count == 5 && metres(origin, l.at).y.abs() < 0.1 && (l.spread_m - 2.1).abs() < 1e-9).count(), 24);
        // medium: MALSR with 5 flashers from the east, strobes west
        let medium = build(&[runway(origin[0], origin[1], 2000.0, 45.0)], &[]);
        assert_eq!(of(&medium, Kind::Strobe).len(), 5 + 2);
        assert!(of(&medium, Kind::Touchdown).is_empty() && of(&medium, Kind::Centre).is_empty());
        // short: simple approach lights and strobes at the threshold, synchronised
        let short = build(&[runway(origin[0], origin[1], 1000.0, 30.0)], &[]);
        let strobes = of(&short, Kind::Strobe);
        assert_eq!(strobes.len(), 4);
        assert!(strobes.iter().all(|l| l.flash == Some(Flash { period_s: 0.5, phase: 0.0, duty: 0.08 })));
        // ICAO style is chosen by the place: FAA's in North America (Iqaluit, St John's, Thule,
        // the Aleutians either side of 180°), not in Greenland, Chukotka or South America
        for (place, faa) in [
            ([-122.4, 37.6], true),
            ([-79.6, 43.7], true),
            ([-68.5, 63.75], true),
            ([-52.75, 47.6], true),
            ([-68.7, 76.5], true),
            ([-176.6, 51.9], true),
            ([174.1, 52.7], true),
            ([18.0, 60.0], false),
            ([-58.5, -34.8], false),
            ([-51.7, 64.2], false),
            ([-50.7, 67.0], false),
            ([-169.8, 66.0], false),
            ([177.7, 64.7], false),
        ] {
            assert_eq!(faa_region(place), faa, "{place:?}");
        }
    }

    /// Where a survey tells (the FAA's NASR), a runway has its lights: San Francisco's 28R ALSF-2
    /// with its touchdown zone and centreline, 10L no approach lights but PAPI, and strobes at the
    /// ends it says; 28L-like MALSR, 19L-like MALSF with three flashers, ALSF-1's red terminating
    /// bars, ODALS's five flashers and two strobes; a PAPI on the right of two boxes where it says;
    /// a code not drawn (non-standard) keeps the guess; the guessed ends' rules are not applied.
    #[test]
    fn surveyed_runways_have_the_lights_the_survey_says() {
        let origin = [-122.4, 37.6];
        let lights = |approach: &str, glide: &str, centreline: bool, touchdown: bool, reil: bool| EndLights {
            approach: approach.into(),
            glide: glide.into(),
            centreline: Some(centreline),
            touchdown: Some(touchdown),
            reil: Some(reil),
        };
        let with = |a: EndLights, b: EndLights, length: f64| {
            let mut r = runway(origin[0], origin[1], length, 60.0);
            r.ends[0].lights = Some(a);
            r.ends[1].lights = Some(b);
            build(&[r], &[])
        };
        // 10L/28R: the approach lights from the east (28R) alone, a strobe pair at 10L
        let sfo = with(lights("", "P4L", true, false, true), lights("ALSF2", "P4L", true, true, false), 3600.0);
        let approach = of(&sfo, Kind::Approach);
        assert!(!approach.is_empty() && approach.iter().all(|l| metres(origin, l.at).x > 3600.0));
        let (rabbit, reil): (Vec<Light>, Vec<Light>) = of(&sfo, Kind::Strobe).into_iter().partition(|l| l.flash.is_some_and(|f| f.period_s == RABBIT_PERIOD_S && f.duty < 0.08));
        assert_eq!((rabbit.len(), reil.len()), (15, 2));
        assert!(reil.iter().all(|l| metres(origin, l.at).x.abs() < 1.0));
        let tdz = of(&sfo, Kind::Touchdown);
        assert!(!tdz.is_empty() && tdz.iter().all(|l| metres(origin, l.at).x > 1800.0), "the touchdown zone at 28R alone");
        assert_eq!(of(&sfo, Kind::Papi).len(), 8);
        assert!(!of(&sfo, Kind::Centre).is_empty());
        // MALSR one end, MALSF the other: 5 + 3 flashers
        let m = with(lights("MALSR", "", false, false, false), lights("MALSF", "", false, false, false), 2500.0);
        assert_eq!(of(&m, Kind::Strobe).len(), 8);
        assert!(of(&m, Kind::Papi).is_empty() && of(&m, Kind::Touchdown).is_empty() && of(&m, Kind::Centre).is_empty(), "no PAPI, touchdown zone or centreline said");
        assert_eq!(flasher_stations(Approach::Malsf).len(), 3);
        // ALSF-1's red bars at 200 ft; ODALS's five flashers and its two strobes; MALS none
        let a1 = with(lights("ALSF1", "", false, false, false), lights("ODALS", "", false, false, false), 3000.0);
        let red: Vec<Light> = of(&a1, Kind::Approach).into_iter().filter(|l| l.colour == RED).collect();
        assert_eq!(red.len(), 2);
        assert!(red.iter().all(|l| (metres(origin, l.at).x + 200.0 * FT).abs() < 1.0), "at 10's end, out west");
        let west: Vec<Light> = of(&a1, Kind::Strobe).into_iter().filter(|l| metres(origin, l.at).x < 0.0).collect();
        let east: Vec<Light> = of(&a1, Kind::Strobe).into_iter().filter(|l| metres(origin, l.at).x > 2999.0).collect();
        assert_eq!((west.len(), east.len()), (15, 5 + 2));
        assert!(flasher_stations(Approach::Mals).is_empty());
        // a two-box PAPI on the right of the inbound pilot (landing east at 09: south of it)
        let p2 = with(lights("", "P2R", false, false, false), lights("", "", false, false, false), 2000.0);
        let boxes = of(&p2, Kind::Papi);
        assert_eq!(boxes.len(), 2);
        assert!(boxes.iter().all(|l| metres(origin, l.at).y < -30.0), "{:?}", boxes.iter().map(|l| metres(origin, l.at)).collect::<Vec<_>>());
        // the codes
        assert_eq!(surveyed_approach("SSALR"), Some(Approach::Malsr));
        assert_eq!(surveyed_approach(""), Some(Approach::None));
        assert_eq!(surveyed_approach("NSTD"), Some(Approach::Simple));
        assert_eq!(surveyed_approach("RLLS"), Some(Approach::None));
        assert_eq!(surveyed_approach("XYZ"), None);
        assert_eq!(surveyed_glide("V4L"), Some((4, false)));
        assert_eq!(surveyed_glide("PSIL"), None);
        assert_eq!(surveyed_glide(""), None);
        // a code not known keeps the guess, its precision system at the end into the wind alone
        // (not the long runway's system at both ends)
        let unknown = with(lights("XYZ", "", false, false, false), lights("XYZ", "", false, false, false), 3000.0);
        let xs: Vec<f64> = of(&unknown, Kind::Approach).iter().map(|l| metres(origin, l.at).x).collect();
        assert!(!xs.is_empty() && (xs.iter().all(|&x| x < 0.0) || xs.iter().all(|&x| x > 3000.0)), "{xs:?}");
        // blank flags (unknown) keep the guess fitted to the survey's system: ALSF-2 with its
        // touchdown zone, the long runway's centreline; no strobes with it
        let blank = EndLights { approach: "ALSF2".into(), glide: "P4L".into(), ..EndLights::default() };
        let none = EndLights { glide: "P4L".into(), ..EndLights::default() };
        let b = with(none.clone(), blank, 3000.0);
        assert!(!of(&b, Kind::Touchdown).is_empty() && of(&b, Kind::Touchdown).iter().all(|l| metres(origin, l.at).x > 1500.0));
        assert!(!of(&b, Kind::Centre).is_empty());
        let reil = |v: &[Light]| of(v, Kind::Strobe).into_iter().filter(|l| !l.flash.is_some_and(|f| f.period_s == RABBIT_PERIOD_S && f.duty < 0.08)).collect::<Vec<_>>();
        assert!(reil(&b).iter().all(|l| metres(origin, l.at).x < 1.0), "strobes at the end without a system alone");
        // ... and a short runway's blank centreline stays without one, its blank strobes guessed
        let short = with(none.clone(), none, 1200.0);
        assert!(of(&short, Kind::Centre).is_empty());
        // only one end surveyed: its survey, the other end's guess (about 290 US runways have one
        // end with every field blank; this pinned the guess for both before)
        let mut half = runway(origin[0], origin[1], 3000.0, 60.0);
        half.ends[0].lights = Some(lights("MALSF", "P2R", false, false, false));
        let half = build(&[half], &[]);
        let guess = build(&[runway(origin[0], origin[1], 3000.0, 60.0)], &[]);
        let east = |v: &[Light], kind: Kind| of(v, kind).into_iter().filter(|l| metres(origin, l.at).x > 3000.0).collect::<Vec<_>>();
        assert_eq!(east(&half, Kind::Approach), east(&guess, Kind::Approach));
        assert!(!east(&half, Kind::Approach).is_empty(), "the guess's precision system at the end into the wind");
        assert_eq!(of(&half, Kind::Strobe).into_iter().filter(|l| metres(origin, l.at).x < 0.0).count(), flasher_stations(Approach::Malsf).len());
        assert_eq!((of(&guess, Kind::Papi).len(), of(&half, Kind::Papi).len()), (8, 2 + 4));
    }

    /// A runway's precision approach is the one into the prevailing wind: San Francisco's 28 not
    /// 10 and 19 not 01, Arlanda's 26 and 19, a runway in the trade winds' 09 not 27.
    #[test]
    fn the_precision_end_faces_the_prevailing_wind() {
        let heading = |deg: f64| [deg.to_radians().sin(), deg.to_radians().cos()];
        let sfo = prevailing_wind_from([-122.38, 37.62]);
        // (end 0 lands towards `dir`: a runway from 10's end lands heading 100°)
        assert_eq!(into_wind_end(heading(104.0), sfo), 1, "28, not 10");
        assert_eq!(into_wind_end(heading(28.0), sfo), 1, "19, not 01");
        let arlanda = prevailing_wind_from([17.92, 59.65]);
        assert_eq!(into_wind_end(heading(80.0), arlanda), 1, "26, not 08");
        assert_eq!(into_wind_end(heading(190.0), arlanda), 0, "19");
        assert_eq!(into_wind_end(heading(90.0), prevailing_wind_from([55.4, 25.25])), 0, "09 in the trades");
        assert_eq!(prevailing_wind_from([0.0, -40.0]), 300.0);
        assert_eq!(prevailing_wind_from([0.0, 70.0]), 60.0);
        // one precision end: the other gets the simple system (ICAO) or strobes (FAA)
        let p = plan(3000.0, 45.0, false).one_precision_end(1, false);
        assert_eq!((p.approach, p.touchdown, p.reil), ([Approach::Simple, Approach::CalvertII], [false, true], [false, false]));
        let p = plan(3000.0, 45.0, true).one_precision_end(0, true);
        assert_eq!((p.approach, p.touchdown, p.reil), ([Approach::Alsf2, Approach::None], [true, false], [false, true]));
        let short = plan(1000.0, 30.0, true);
        assert_eq!(short.one_precision_end(0, true), short, "a simple system stays at both ends");
    }

    /// Helipads and runways under 300 m have no lights.
    #[test]
    fn helipads_have_no_runway_lights() {
        let mut pad = runway(18.0, 60.0, 24.0, 24.0);
        assert!(build(std::slice::from_ref(&pad), &[]).is_empty());
        pad.ends[0].ident = "H1".into();
        pad.ends[1].ident = String::new();
        let long_pad = Runway { ends: [end("H1", 60.0, 18.0, 0.0), end("", 60.0, 18.01, 0.0)], ..runway(18.0, 60.0, 600.0, 30.0) };
        assert!(build(&[pad, long_pad], &[]).is_empty());
        assert!(build(&[runway(18.0, 60.0, 290.0, 20.0)], &[]).is_empty());
        assert!(!build(&[runway(18.0, 60.0, 320.0, 20.0)], &[]).is_empty());
    }

    /// Two runways crossing: neither's edge, threshold or touchdown zone lights stand on the
    /// other's pavement; the centreline runs on across it.
    #[test]
    fn crossing_runways_keep_their_lights_off_each_other() {
        // (in the trades, so the west end, 400 m from the crossing, has the touchdown zone)
        let (lon, lat) = (18.0, 20.0);
        let origin = [lon, lat];
        let main = runway(lon, lat, 3000.0, 45.0);
        let dx = 400.0 / (M_PER_DEG * lat.to_radians().cos());
        let cross = Runway { ends: [end("18", lat + 1500.0 / M_PER_DEG, lon + dx, 0.0), end("36", lat - 1500.0 / M_PER_DEG, lon + dx, 0.0)], ..runway(lon, lat, 3000.0, 45.0) };
        let lights = build(&[main, cross], &[]);
        let on_main = |p: DVec2| p.y.abs() <= 22.5 && (0.0..=3000.0).contains(&p.x);
        let on_cross = |p: DVec2| (p.x - 400.0).abs() <= 22.5 && p.y.abs() <= 1500.0;
        let m = |l: &Light| metres(origin, l.at);
        for kind in [Kind::Edge, Kind::Threshold, Kind::Touchdown] {
            let all = of(&lights, kind);
            assert!(!all.is_empty(), "{kind:?}");
            for l in &all {
                let p = m(l);
                // (edge lights stand outside every pavement; the others on their own only)
                let wrong = if kind == Kind::Edge { on_main(p) || on_cross(p) } else { on_main(p) && on_cross(p) };
                assert!(!wrong, "{kind:?} on the other runway at {p:?}");
            }
        }
        assert_eq!(of(&lights, Kind::Touchdown).iter().filter(|l| (m(l).x - 400.0).abs() < 30.0 && m(l).y.abs() < 30.0).count(), 0);
        assert!(of(&lights, Kind::Touchdown).iter().any(|l| (m(l).x - 450.0).abs() < 31.0 && m(l).y.abs() < 30.0), "the zone goes on past the crossing");
        let centre = of(&lights, Kind::Centre);
        assert!(centre.iter().any(|l| on_cross(m(l)) && m(l).y.abs() < 1.0), "the main centreline crosses");
        assert!(centre.iter().any(|l| on_main(m(l)) && (m(l).x - 400.0).abs() < 1.0), "and the cross one");
    }

    /// Unlit and unpaved runways have none; a runway lit or not known to be unlit has them.
    #[test]
    fn unlit_runways_have_no_lights() {
        let lit = runway(18.0, 60.0, 2000.0, 45.0);
        assert!(!build(std::slice::from_ref(&lit), &[]).is_empty());
        assert!(!build(&[Runway { lighted: Some(true), ..lit.clone() }], &[]).is_empty());
        assert!(build(&[Runway { lighted: Some(false), ..lit.clone() }], &[]).is_empty());
        assert!(build(&[Runway { surface: "GRS".into(), ..lit }], &[]).is_empty());
    }

    /// A displaced threshold: the edge lights before it red to the approach, green wing bars at
    /// it, a red end bar at the runway's end seen from the runway only.
    #[test]
    fn a_displaced_threshold_has_wing_bars_and_red_edges_before_it() {
        // (in the trades: the first end, displaced, is the precision one with a touchdown zone)
        let mut r = runway(18.0, 20.0, 2500.0, 45.0);
        r.ends[0].displaced_ft = 300.0 / FT;
        let origin = [18.0, 20.0];
        let lights = build(&[r], &[]);
        for e in of(&lights, Kind::Edge) {
            let x = metres(origin, e.at).x;
            let (_, east) = colours(&e);
            if x < 299.0 {
                assert_eq!(east, RED, "before the threshold at {x}");
            }
        }
        let bars = of(&lights, Kind::Threshold);
        let wings: Vec<&Light> = bars.iter().filter(|l| (metres(origin, l.at).x - 300.0).abs() < 1.0).collect();
        assert_eq!((wings.len(), lights_in(&wings.iter().map(|l| **l).collect::<Vec<_>>())), (2, 10));
        assert!(wings.iter().all(|l| l.colour == GREEN && metres(origin, l.at).y.abs() > 22.5));
        let end: Vec<&Light> = bars.iter().filter(|l| metres(origin, l.at).x.abs() < 1.0).collect();
        assert_eq!(lights_in(&end.iter().map(|l| **l).collect::<Vec<_>>()), 16);
        assert!(end.iter().all(|l| l.colour == RED && matches!(l.beam, Beam::Split { alt: BLACK, toward, .. } if toward[0] > 0.99)));
        // the touchdown zone starts at the displaced threshold
        let first_tdz = of(&lights, Kind::Touchdown).iter().map(|l| metres(origin, l.at).x).filter(|x| *x < 1250.0).fold(f64::MAX, f64::min);
        assert!((first_tdz - 330.0).abs() < 1.0, "{first_tdz}");
    }

    /// Approach lights that would run over a crossing runway stop short of it, or are left out
    /// (strobes instead) when they would lose most of their length.
    #[test]
    fn approach_lights_stop_short_of_another_runway() {
        // (in the trades: the first end has the Calvert system)
        let origin = [18.0, 20.0];
        let main = runway(origin[0], origin[1], 3000.0, 45.0);
        // a north-south runway 600 m west of the first end
        let x = -600.0 / (M_PER_DEG * 20f64.to_radians().cos());
        let cross = Runway {
            ends: [end("18", 20.0 + 1500.0 / M_PER_DEG, 18.0 + x, 0.0), end("36", 20.0 - 1500.0 / M_PER_DEG, 18.0 + x, 0.0)],
            ..runway(origin[0], origin[1], 3000.0, 45.0)
        };
        let lights = build(&[main.clone(), cross], &[]);
        let west = of(&lights, Kind::Approach).iter().map(|l| metres(origin, l.at)).filter(|p| p.y.abs() < 30.0 && p.x < 0.0).map(|p| p.x).fold(0.0, f64::min);
        assert!(west > -600.0 + 22.5 + 30.0 - 1.0 && west < -500.0, "{west}");
        // the cross runway 200 m out: none, strobes instead
        let x = -200.0 / (M_PER_DEG * 20f64.to_radians().cos());
        let near = Runway { ends: [end("18", 20.0 + 1500.0 / M_PER_DEG, 18.0 + x, 0.0), end("36", 20.0 - 1500.0 / M_PER_DEG, 18.0 + x, 0.0)], ..main.clone() };
        let lights = build(&[main, near], &[]);
        assert!(!of(&lights, Kind::Approach).iter().any(|l| { let p = metres(origin, l.at); p.x < -10.0 && p.x > -150.0 && p.y.abs() < 5.0 }));
        assert!(of(&lights, Kind::Strobe).iter().any(|l| metres(origin, l.at).x.abs() < 1.0));
    }

    /// A taxiway 1 km north of a runway, a link from it across the runway and a stub. By a Cat II
    /// runway (3000 m by 45 m): green centreline lights every 30 m, none on the runway, green and
    /// yellow by turns in its strip, and no edge lights along the straights. By a narrower one: blue
    /// edge lights alone, every 60 m 13 m either side, none in the mouth of a side taxiway. Guard
    /// lights where the link holds short either side, across it, by both.
    #[test]
    fn taxiways_have_green_centrelines_or_blue_edges() {
        let origin = [18.0, 60.0];
        let at = |x: f64, y: f64| [origin[0] + x / (M_PER_DEG * 60f64.to_radians().cos()), origin[1] + y / M_PER_DEG];
        let line = |pts: &[(f64, f64)]| TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: pts.iter().map(|&(x, y)| at(x, y)).collect() };
        // a parallel taxiway 1 km north, a link from it down across the runway, a stub north
        let lines = vec![line(&[(500.0, 1000.0), (1100.0, 1000.0)]), line(&[(800.0, 1000.0), (800.0, 0.0), (800.0, -200.0)]), line(&[(1000.0, 1000.0), (1000.0, 1300.0)])];
        let m = |l: &Light| metres(origin, l.at);
        let guards = |lights: &[Light]| {
            let guards = of(lights, Kind::Guard);
            assert_eq!(guards.len(), 4, "{guards:?}");
            assert!(guards.iter().all(|g| g.colour == YELLOW && g.flash.is_some_and(|f| f.duty == 0.5)));
            // either side of the link (x = 800), across it
            assert!(guards.iter().all(|g| ((m(g).x - 800.0).abs() - 13.0).abs() < 0.5), "{guards:?}");
        };

        let cat2 = build(&[runway(origin[0], origin[1], 3000.0, 45.0)], &lines);
        let centre: Vec<DVec2> = of(&cat2, Kind::TaxiCentre).iter().map(m).collect();
        let parallel: Vec<f64> = centre.iter().filter(|p| (p.y - 1000.0).abs() < 0.5).map(|p| p.x).collect();
        assert!((19..=21).contains(&parallel.len()), "{parallel:?}");
        assert!(of(&cat2, Kind::TaxiCentre).iter().all(|l| l.spacing_m == 30.0 || l.spacing_m == 15.0));
        // none on the runway, which is 22.5 m either side of y = 0
        assert!(!centre.iter().any(|p| p.y.abs() < 23.5 && (0.0..3000.0).contains(&p.x)), "{centre:?}");
        // the link's lights within the strip (75 m) alternate green and yellow
        let strip: Vec<Light> = of(&cat2, Kind::TaxiCentre).into_iter().filter(|l| m(l).y.abs() < 75.0).collect();
        assert!(strip.iter().any(|l| l.colour == YELLOW) && strip.iter().any(|l| l.colour == TAXI_GREEN), "{strip:?}");
        // straight taxiways with centrelines have no edge lights
        assert!(of(&cat2, Kind::TaxiEdge).is_empty(), "{:?}", of(&cat2, Kind::TaxiEdge));
        guards(&cat2);

        let plain = build(&[runway(origin[0], origin[1], 3000.0, 40.0)], &lines);
        assert!(of(&plain, Kind::TaxiCentre).is_empty());
        // edges: either side of the parallel taxiway, 10.5 m off it (a 40 m runway's 18 m
        // taxiways), 60 m apart
        let edges: Vec<DVec2> = of(&plain, Kind::TaxiEdge).iter().map(m).collect();
        assert!(of(&plain, Kind::TaxiEdge).iter().all(|l| l.spacing_m == 60.0 || l.spacing_m == 20.0));
        let north: Vec<f64> = edges.iter().filter(|p| (p.y - 1010.5).abs() < 0.5).map(|p| p.x).collect();
        let south: Vec<f64> = edges.iter().filter(|p| (p.y - 989.5).abs() < 0.5).map(|p| p.x).collect();
        assert!(north.len() >= 7 && south.len() >= 7, "{north:?} {south:?}");
        // no edge light in the mouths: the link (x = 800) south, the stub (x = 1000) north
        assert!(!south.iter().any(|x| (x - 800.0).abs() < 9.0), "{south:?}");
        assert!(!north.iter().any(|x| (x - 1000.0).abs() < 9.0), "{north:?}");
        // none on the runway's pavement or near it
        assert!(!edges.iter().any(|p| p.y.abs() < 28.0 && (0.0..3000.0).contains(&p.x)));
        let guards_plain: Vec<Light> = of(&plain, Kind::Guard).into_iter().map(|g| Light { at: g.at, ..g }).collect();
        assert_eq!(guards_plain.len(), 4);
        assert!(guards_plain.iter().all(|g| ((m(g).x - 800.0).abs() - 10.5).abs() < 0.5), "{guards_plain:?}");
    }

    /// A taxiway leaving a runway at 45°: its guard lights stand either side of it, across the
    /// taxiway, not along the runway.
    #[test]
    fn guard_lights_stand_across_an_angled_exit() {
        let origin = [18.0, 60.0];
        let at = |x: f64, y: f64| [origin[0] + x / (M_PER_DEG * 60f64.to_radians().cos()), origin[1] + y / M_PER_DEG];
        let exit = TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: vec![at(1000.0, 0.0), at(1300.0, 300.0)] };
        let lights = build(&[runway(origin[0], origin[1], 3000.0, 45.0)], &[exit]);
        let guards: Vec<DVec2> = of(&lights, Kind::Guard).iter().map(|l| metres(origin, l.at)).collect();
        assert_eq!(guards.len(), 2, "{guards:?}");
        // the pair's offset is across the exit (perpendicular to (1, 1)), centred on it
        let (a, b) = (guards[0], guards[1]);
        let d = (b - a).normalize();
        assert!(d.dot(DVec2::new(1.0, 1.0).normalize()).abs() < 0.01, "{a:?} {b:?}");
        let mid = 0.5 * (a + b);
        assert!((mid.x - 1000.0 - mid.y).abs() < 0.5, "on the exit: {mid:?}");
        assert!(((b - a).length() - 2.0 * 13.0).abs() < 0.5);
    }

    /// Taxi lines close up their lights on curves: a quarter circle of 100 m radius gets them every
    /// 15 m.
    #[test]
    fn curves_have_closer_lights() {
        let points: Vec<DVec2> = (0..=18).map(|i| {
            let a = f64::from(i) * 5f64.to_radians();
            DVec2::new(100.0 * a.sin(), 100.0 * (1.0 - a.cos()))
        }).collect();
        let path = Path::new(points);
        let walk = path.walk(TAXI_CENTRE_M);
        let length = path.length();
        assert!((length - 157.0).abs() < 1.0, "{length}");
        assert!((10..=11).contains(&walk.len()), "{walk:?}");
        let straight = Path::new(vec![DVec2::ZERO, DVec2::new(300.0, 0.0)]);
        assert_eq!(straight.walk(TAXI_CENTRE_M).len(), 10);
    }
}

