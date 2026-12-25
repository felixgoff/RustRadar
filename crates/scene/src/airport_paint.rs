//! The painted airport surfaces of the realistic map: each paved runway as one quad in runway
//! metres, the taxiways' yellow centrelines and the hold-short bars where they meet a runway. The
//! map's `airport_paint` layer uploads [`build`]'s mesh and its shader (`airport_paint.wgsl`)
//! paints the markings in the quad's own metres, procedurally, after ICAO Annex 14 / FAA AC
//! 150/5340-1:
//!
//! - threshold stripes ("piano keys"), 30 m long, 6 m in from the threshold, as many as the width
//!   asks ([`threshold_stripes`]);
//! - the designator ([`Designator`]: one or two digits and L, C or R) 12 m past the stripes, the
//!   letter nearer the threshold, upright for the pilot on that end's approach; 18 m tall (FAA's
//!   60 ft, so they read from above; ICAO's are 9 m);
//! - the centreline, 30 m dashes with 20 m gaps, 0.9 m wide;
//! - touchdown zone bars every 150 m and the aiming point 400 m in, by the length left to land on;
//! - edge lines 0.9 m wide on runways 30 m wide or more;
//! - for a displaced threshold, arrows along the centreline before it and a bar across it.
//!
//! Where X-Plane's Scenery Gateway has the airport (`AirportFeatureKind::PaintLine`), its own lines
//! too ([`line_style`]): the taxiways' edges, the real holding positions (in place of the bars
//! guessed from the taxi lines), the stands' lead-ins, the service roads' white lines. A centreline
//! OpenStreetMap has as well is left to it: the aircraft follow OpenStreetMap's.
//!
//! Vertices are in one local Mercator frame round everything drawn ([`PaintMesh::local`]).

use glam::DVec2;
use rustradar_core::geo::EARTH_CIRCUMFERENCE_M;
use rustradar_core::model::{AirportFeature, AirportFeatureKind, Runway, TaxiKind, TaxiLine};

use crate::camera::lng_lat_to_world;
use crate::geom::path::LocalMercator;

/// A runway whose width is not known is drawn this wide, metres.
pub const DEFAULT_WIDTH_M: f64 = 45.0;
/// The taxiways' centrelines are this wide, metres (drawn at least about a pixel wide).
pub const TAXI_LINE_WIDTH_M: f64 = 0.3;
/// Shorter runways (or bad data) are not drawn, metres.
const MIN_LENGTH_M: f64 = 100.0;
const FEET: f64 = 0.3048;
/// A line's black border, metres each side (`airport_paint.wgsl`'s `LINE_BORDER_M`).
pub const LINE_BORDER_M: f64 = 0.15;

/// What a vertex belongs to (`code[0]`'s low four bits).
pub const KIND_RUNWAY: u32 = 0;
pub const KIND_TAXI: u32 = 1;
pub const KIND_HOLD: u32 = 2;
/// A line of X-Plane's: `code[0]` also has its pattern (`<< 4`), colour (`<< 8`) and whether it has
/// a black border (`<< 12`); `dims` its half width (its border's too), its dashes' period and
/// length.
pub const KIND_LINE: u32 = 3;

/// [`KIND_LINE`]'s patterns: one line; two; the holding positions, their dashed side to the left
/// (the runway's): two dashed and two solid, one of each; an ILS critical area's ladder; a
/// chequerboard; a line between two dashed ones.
pub const ONE: u32 = 0;
pub const TWO: u32 = 1;
pub const RUNWAY_HOLD: u32 = 2;
pub const OTHER_HOLD: u32 = 3;
pub const LADDER: u32 = 4;
pub const CHEQUERED: u32 = 5;
pub const DASHED_SIDES: u32 = 6;
/// ...and colours.
pub const YELLOW: u32 = 0;
pub const WHITE: u32 = 1;
pub const RED: u32 = 2;

/// Nearer than this to one of OpenStreetMap's taxi lines, X-Plane's centreline is the same, metres.
const SAME_LINE_M: f64 = 4.0;
/// The taxiways are drawn about this wide to each side ([`crate::streets_gl`]'s 20 m, and a little):
/// a line beside one further out than this, off the aprons, would be painted on the grass.
const PAVED_M: f64 = 12.0;
/// A hold-short bar guessed this near a real holding position is not painted, metres.
const REAL_HOLD_M: f64 = 60.0;

/// How a line of X-Plane's is painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineStyle {
    pub pattern: u32,
    pub colour: u32,
    /// Across, without the border, metres.
    pub half_m: f64,
    /// The dashes' period and length, metres (0: solid).
    pub dash: [f64; 2],
    pub border: bool,
    /// Whether it is a centreline ([`SAME_LINE_M`]).
    pub centre: bool,
}

/// The paint of apt.dat's line type `code` (1 to 32; 51 to 82 the same with a black border), none
/// for one the app does not know. 1 to 9 and 20 to 22 are the specification's; the others are
/// newer than its text, told from what the airports use them for (10 and 11 along the taxiways, 12
/// to 14 across them as 4 to 6, 23 along roads, 24 and 25 the wide ones of 20 and 23, 30 to 32 red).
pub fn line_style(code: u32) -> Option<LineStyle> {
    let border = code > 50;
    let one = |colour, half_m: f64, dash| LineStyle { pattern: ONE, colour, half_m, dash, border, centre: false };
    let hold = |pattern, half_m| LineStyle { pattern, ..one(YELLOW, half_m, [1.8, 0.9]) };
    Some(match if border { code - 50 } else { code } {
        1 | 10 | 11 => LineStyle { centre: true, ..one(YELLOW, 0.5 * TAXI_LINE_WIDTH_M, [0.0; 2]) },
        2 => one(YELLOW, 0.075, [2.0, 1.0]),
        3 => LineStyle { pattern: TWO, ..one(YELLOW, 0.225, [0.0; 2]) },
        4 | 12 => hold(RUNWAY_HOLD, 1.05),
        5 | 13 => hold(OTHER_HOLD, 0.45),
        6 | 14 => LineStyle { pattern: LADDER, ..one(YELLOW, 0.6, [3.0, 0.3]) },
        7 => LineStyle { pattern: DASHED_SIDES, centre: true, ..one(YELLOW, 0.6, [6.0, 3.0]) },
        8 => one(YELLOW, 0.075, [6.0, 2.0]),
        9 => LineStyle { pattern: TWO, ..one(YELLOW, 0.225, [6.0, 2.0]) },
        20 => one(WHITE, 0.075, [0.0; 2]),
        // (as wide as the yellow 10: Heathrow's stand lines are the two in turns)
        24 => one(WHITE, 0.5 * TAXI_LINE_WIDTH_M, [0.0; 2]),
        25 => one(WHITE, 0.5 * TAXI_LINE_WIDTH_M, [2.0, 1.0]),
        21 => LineStyle { pattern: CHEQUERED, ..one(WHITE, 0.3, [1.2, 0.6]) },
        22 | 23 => one(WHITE, 0.075, [2.0, 1.0]),
        30 => one(RED, 0.1, [0.0; 2]),
        31 | 32 => one(RED, 0.1, [2.0, 1.0]),
        _ => return None,
    })
}

/// The segments of `lines`, metres north and east at `k`'s latitude, by the [`Near::CELL_M`]
/// squares they pass.
struct Near {
    squares: std::collections::HashMap<[i64; 2], Vec<[DVec2; 2]>>,
    k: DVec2,
}

impl Near {
    /// The furthest [`Self::holds`] can tell, metres.
    const CELL_M: f64 = 16.0;

    fn of(lines: &[&TaxiLine]) -> Near {
        let lat = lines.iter().find_map(|l| l.points.first()).map_or(0.0, |p| p[1]);
        let k = DVec2::new(111_320.0 * lat.to_radians().cos(), 111_320.0);
        let mut squares: std::collections::HashMap<[i64; 2], Vec<[DVec2; 2]>> = Default::default();
        for w in lines.iter().flat_map(|l| l.points.windows(2)) {
            let [a, b] = [w[0], w[1]].map(|p| DVec2::from(p) * k);
            let steps = (2.0 * a.distance(b) / Self::CELL_M).ceil().clamp(1.0, 10_000.0) as usize;
            for i in 0..=steps {
                let square = squares.entry((a.lerp(b, i as f64 / steps as f64) / Self::CELL_M).floor().as_i64vec2().to_array()).or_default();
                if square.last() != Some(&[a, b]) {
                    square.push([a, b]);
                }
            }
        }
        Near { squares, k }
    }

    /// Whether a line passes `p` within `reach` metres.
    fn holds(&self, p: [f64; 2], reach: f64) -> bool {
        let p = DVec2::from(p) * self.k;
        // (the square it is in and the eight round it)
        let [x, y] = (p / Self::CELL_M).floor().as_i64vec2().to_array();
        (0..9).filter_map(|i| self.squares.get(&[x + i % 3 - 1, y + i / 3 - 1])).flatten().any(|[a, b]| {
            let d = *b - *a;
            let t = ((p - *a).dot(d) / d.length_squared().max(1e-9)).clamp(0.0, 1.0);
            p.distance(*a + d * t) < reach
        })
    }
}

/// One vertex of the paint (48 bytes; `airport_paint.wgsl`'s vertex input).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PaintVertex {
    /// Local Mercator units of [`PaintMesh::local`] (`v` south).
    pub pos: [f32; 2],
    /// A taxi line's: local units per metre to its right (the shader widens it to a pixel); else 0.
    pub across: [f32; 2],
    /// Metres in the piece's own frame: a runway's along from its first end and across (right of
    /// the first end's direction positive); a taxi line's along and side (−1, 1); a hold-short
    /// bar's along the runway and away from it.
    pub st: [f32; 2],
    /// A runway's length, width and its ends' displacements, metres; a taxi line's half width; a
    /// hold-short bar's half length.
    pub dims: [f32; 4],
    /// `[kind | concrete << 4 | stripes << 8, designator 0 | designator 1 << 12]`
    /// ([`Designator::packed`]).
    pub code: [u32; 2],
}

/// The paint's triangles in their frame.
#[derive(Debug, Clone, PartialEq)]
pub struct PaintMesh {
    pub local: LocalMercator,
    pub vertices: Vec<PaintVertex>,
    pub indices: Vec<u32>,
    /// `[lon, lat]` corners of the box round it all (for the terrain's covers), none when empty.
    pub bounds: Option<[[f64; 2]; 2]>,
}

/// Whether a runway's surface (OurAirports' free text: `ASP`, `CON`, `asphalt`, `PEM`, …) is
/// paved.
pub fn paved(surface: &str) -> bool {
    let s = surface.trim().to_ascii_uppercase();
    ["ASP", "CON", "BIT", "PEM", "TAR", "PAV", "MAC", "COP", "TRM", "SEALED"].iter().any(|k| s.contains(k))
}

/// Whether it is concrete (lighter) rather than asphalt.
pub fn concrete(surface: &str) -> bool {
    let s = surface.trim().to_ascii_uppercase();
    s.starts_with("CON") || s.starts_with("PEM")
}

/// How many threshold stripes a runway `width_m` wide has (ICAO Annex 14 5.2.4.4: 18 m 4, 23 m
/// 6, 30 m 8, 45 m 12, 60 m 16).
pub fn threshold_stripes(width_m: f64) -> u32 {
    match width_m {
        w if w >= 59.0 => 16,
        w if w >= 44.0 => 12,
        w if w >= 29.0 => 8,
        w if w >= 22.0 => 6,
        _ => 4,
    }
}

/// How far from the centreline taxiing aircraft hold short, metres (ICAO's 90 m for the largest
/// runways is FAA's 250 ft, 76 m; closer for narrower ones).
pub fn hold_distance(width_m: f64) -> f64 {
    match width_m {
        w if w >= 40.0 => 75.0,
        w if w >= 29.0 => 60.0,
        w if w >= 22.0 => 45.0,
        _ => 30.0,
    }
}

/// A runway end's designator: its one or two digits and its letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Designator {
    /// The digits as painted (`"1L"` one digit, `"01L"` two).
    pub digits: [Option<u8>; 2],
    /// 1 L, 2 C, 3 R, 0 none.
    pub letter: u8,
}

impl Designator {
    /// From an ident such as `22L`, `09`, `1R`; none for what is not a runway number (`H1`,
    /// `N`, `NE`).
    pub fn parse(ident: &str) -> Option<Designator> {
        let ident = ident.trim().to_ascii_uppercase();
        let digits: Vec<u8> = ident.bytes().take_while(u8::is_ascii_digit).map(|b| b - b'0').collect();
        let number = digits.iter().fold(0u32, |n, d| n * 10 + u32::from(*d));
        if digits.is_empty() || digits.len() > 2 || number == 0 || number > 36 {
            return None;
        }
        let letter = match &ident[digits.len()..] {
            "L" => 1,
            "C" => 2,
            "R" => 3,
            _ => 0,
        };
        let pair = if digits.len() == 2 { [Some(digits[0]), Some(digits[1])] } else { [Some(digits[0]), None] };
        Some(Designator { digits: pair, letter })
    }

    /// 12 bits: the first digit, the second (15 none), the letter.
    pub fn packed(designator: Option<Designator>) -> u32 {
        let Some(d) = designator else { return 0xfff };
        let digit = |x: Option<u8>| x.map_or(15, u32::from);
        digit(d.digits[0]) | digit(d.digits[1]) << 4 | u32::from(d.letter) << 8
    }
}

/// World Mercator units per metre at `lat`.
fn world_per_metre(lat: f64) -> f64 {
    512.0 / (EARTH_CIRCUMFERENCE_M * lat.to_radians().cos())
}

/// A runway as drawn: its ends in world Mercator, its length and width in metres, its direction
/// (from the first end) and its right in world units per metre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunwayQuad {
    pub ends: [DVec2; 2],
    pub length_m: f64,
    pub width_m: f64,
    pub along: DVec2,
    pub right: DVec2,
}

impl RunwayQuad {
    /// A paved runway's quad; none for an unpaved, closed-up or tiny one.
    pub fn of(runway: &Runway) -> Option<RunwayQuad> {
        if !paved(&runway.surface) {
            return None;
        }
        let [a, b] = &runway.ends;
        if ![a.lat, a.lon, b.lat, b.lon].iter().all(|x| x.is_finite()) {
            return None;
        }
        let p0 = DVec2::from(lng_lat_to_world([a.lon, a.lat]));
        let mut p1 = DVec2::from(lng_lat_to_world([b.lon, b.lat]));
        // (an end across the antimeridian: the copy next to the other)
        p1.x -= 512.0 * ((p1.x - p0.x) / 512.0).round();
        let k = world_per_metre(0.5 * (a.lat + b.lat));
        let length_m = (p1 - p0).length() / k;
        if !(MIN_LENGTH_M..=8000.0).contains(&length_m) {
            return None;
        }
        let width_m = runway.width_ft.filter(|w| *w > 0.0).map_or(DEFAULT_WIDTH_M, |w| w * FEET).clamp(10.0, 100.0);
        let dir = (p1 - p0).normalize();
        Some(RunwayQuad { ends: [p0, p1], length_m, width_m, along: dir * k, right: DVec2::new(dir.y, -dir.x) * k })
    }

    /// The four corners in world Mercator: first end left, first end right, second end right,
    /// second end left.
    pub fn corners(&self) -> [DVec2; 4] {
        let h = self.right * (0.5 * self.width_m);
        [self.ends[0] - h, self.ends[0] + h, self.ends[1] + h, self.ends[1] - h]
    }

    /// Metres along from the first end and right of the centreline of a world point.
    pub fn runway_metres(&self, p: DVec2) -> DVec2 {
        let d = p - self.ends[0];
        DVec2::new(d.dot(self.along) / self.along.length_squared(), d.dot(self.right) / self.right.length_squared())
    }
}

/// The hold-short bars' places on `quad`'s strip: where a taxi line that reaches the runway
/// crosses the line [`hold_distance`] off its centreline, as `(world point, side ±1)`, one per
/// place within 15 m.
pub fn hold_points(quad: &RunwayQuad, lines: &[TaxiLine]) -> Vec<(DVec2, f64)> {
    let d = hold_distance(quad.width_m);
    let mut out: Vec<(DVec2, f64)> = Vec::new();
    for line in lines.iter().filter(|l| l.kind != TaxiKind::Runway) {
        let pts: Vec<DVec2> = line.points.iter().map(|p| DVec2::from(lng_lat_to_world(*p))).collect();
        let m: Vec<DVec2> = pts.iter().map(|p| quad.runway_metres(*p)).collect();
        let on_runway = m.iter().any(|q| q.y.abs() < 0.5 * quad.width_m && (0.0..=quad.length_m).contains(&q.x));
        if !on_runway {
            continue;
        }
        for (i, w) in m.windows(2).enumerate() {
            for side in [-1.0, 1.0] {
                let (a, b) = (w[0].y * side - d, w[1].y * side - d);
                if a * b >= 0.0 || a == b {
                    continue;
                }
                let f = a / (a - b);
                let at = w[0].lerp(w[1], f);
                if !(0.0..=quad.length_m).contains(&at.x) {
                    continue;
                }
                let world = pts[i].lerp(pts[i + 1], f);
                let k = quad.along.length();
                if !out.iter().any(|(p, _)| (*p - world).length() / k < 15.0) {
                    out.push((world, side));
                }
            }
        }
    }
    out
}

/// The paint of `runways`, `lines` and X-Plane's lines among `features`: X-Plane's first, then the
/// taxi lines, the runways over them, and the hold-short bars.
pub fn build(runways: &[Runway], lines: &[TaxiLine], features: &[AirportFeature]) -> PaintMesh {
    let quads: Vec<(RunwayQuad, &Runway)> = runways.iter().filter_map(|r| RunwayQuad::of(r).map(|q| (q, r))).collect();
    let taxi: Vec<&TaxiLine> = lines.iter().filter(|l| l.kind != TaxiKind::Runway && l.points.len() >= 2).collect();
    let own: Vec<(&AirportFeature, LineStyle)> = features
        .iter()
        .filter(|f| f.kind == AirportFeatureKind::PaintLine && f.points.len() >= 2)
        .filter_map(|f| Some((f, line_style(f.r#ref.as_deref()?.parse().ok()?)?)))
        .collect();
    // the frame: round everything
    let mut world: Vec<DVec2> = quads.iter().flat_map(|(q, _)| q.corners()).collect();
    world.extend(taxi.iter().flat_map(|l| l.points.iter().map(|p| DVec2::from(lng_lat_to_world(*p)))));
    world.extend(own.iter().flat_map(|(f, _)| f.points.iter().map(|p| DVec2::from(lng_lat_to_world(*p)))));
    let Some(first) = world.first().copied() else {
        return PaintMesh { local: LocalMercator::new(DVec2::ZERO, 1.0), vertices: Vec::new(), indices: Vec::new(), bounds: None };
    };
    // (the copies nearest the first point)
    let near = |p: DVec2| DVec2::new(p.x - 512.0 * ((p.x - first.x) / 512.0).round(), p.y);
    let (mut lo, mut hi) = (first, first);
    for p in &world {
        let p = near(*p);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let extent = (hi - lo).max_element().max(1e-6);
    let local = LocalMercator::new(DVec2::new(lo.x, hi.y), 2f64.powi(extent.log2().ceil() as i32));
    let to_local = |p: DVec2| {
        let [u, v] = local.from_world(near(p));
        [u as f32, v as f32]
    };
    let mut mesh = PaintMesh { local, vertices: Vec::new(), indices: Vec::new(), bounds: Some([crate::camera::world_to_lng_lat([lo.x, lo.y]), crate::camera::world_to_lng_lat([hi.x, hi.y])]) };
    let quad = |mesh: &mut PaintMesh, v: [PaintVertex; 4]| {
        let base = mesh.vertices.len() as u32;
        mesh.vertices.extend(v);
        mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    };

    // the lines: a quad a segment, widened in the shader (`skip`: a segment not painted, by its
    // middle)
    let stroke = |mesh: &mut PaintMesh, points: &[[f64; 2]], dims: [f32; 4], code: u32, skip: &dyn Fn([f64; 2]) -> bool| {
        let pts: Vec<DVec2> = points.iter().map(|p| near(DVec2::from(lng_lat_to_world(*p)))).collect();
        let k = world_per_metre(points[0][1]);
        let mut along = 0.0;
        for (i, w) in pts.windows(2).enumerate() {
            let d = w[1] - w[0];
            let len = d.length() / k;
            if len < 1e-3 {
                continue;
            }
            // right of the segment, local units per metre (local v runs south)
            let r = DVec2::new(d.y, -d.x).normalize() * k / local.scale;
            let across = [r.x as f32, -r.y as f32];
            let v = |p: DVec2, s: f64, side: f32| PaintVertex { pos: to_local(p), across, st: [s as f32, side], dims, code: [code, 0] };
            if !skip([0, 1].map(|c| 0.5 * (points[i][c] + points[i + 1][c]))) {
                quad(mesh, [v(w[0], along, -1.0), v(w[0], along, 1.0), v(w[1], along + len, 1.0), v(w[1], along + len, -1.0)]);
            }
            along += len;
        }
    };
    let mapped = Near::of(&taxi);
    let aprons: Vec<&AirportFeature> = features.iter().filter(|f| f.kind == AirportFeatureKind::Apron).collect();
    let paved_at = |p: [f64; 2]| {
        mapped.holds(p, PAVED_M)
            || aprons.iter().any(|a| rustradar_core::airport_osm::contains(&a.points, p))
            || quads.iter().any(|(q, _)| {
                let m = q.runway_metres(near(DVec2::from(lng_lat_to_world(p))));
                m.y.abs() < 0.5 * q.width_m && (0.0..=q.length_m).contains(&m.x)
            })
    };
    for (f, style) in &own {
        let code = KIND_LINE | style.pattern << 4 | style.colour << 8 | u32::from(style.border) << 12;
        let half = style.half_m + if style.border { LINE_BORDER_M } else { 0.0 };
        let dims = [half as f32, style.dash[0] as f32, style.dash[1] as f32, 0.0];
        stroke(&mut mesh, &f.points, dims, code, &|p| (style.centre && mapped.holds(p, SAME_LINE_M)) || !paved_at(p));
    }
    // the taxiways' centrelines
    for line in &taxi {
        stroke(&mut mesh, &line.points, [(0.5 * TAXI_LINE_WIDTH_M) as f32, 0.0, 0.0, 0.0], KIND_TAXI, &|_| false);
    }

    // the runways
    for (q, r) in &quads {
        let disp = |i: usize| (r.ends[i].displaced_ft.max(0.0) * FEET).min(0.4 * q.length_m) as f32;
        let dims = [q.length_m as f32, q.width_m as f32, disp(0), disp(1)];
        let kind = KIND_RUNWAY | u32::from(concrete(&r.surface)) << 4 | threshold_stripes(q.width_m) << 8;
        let idents = Designator::packed(Designator::parse(&r.ends[0].ident)) | Designator::packed(Designator::parse(&r.ends[1].ident)) << 12;
        let c = q.corners();
        let (l, h) = (q.length_m as f32, (0.5 * q.width_m) as f32);
        let st = [[0.0, -h], [0.0, h], [l, h], [l, -h]];
        quad(&mut mesh, std::array::from_fn(|i| PaintVertex { pos: to_local(c[i]), across: [0.0; 2], st: st[i], dims, code: [kind, idents] }));
    }

    let real_holds: Vec<DVec2> = own.iter().filter(|(_, s)| s.pattern == RUNWAY_HOLD).flat_map(|(f, _)| f.points.iter().map(|p| near(DVec2::from(lng_lat_to_world(*p))))).collect();
    // the hold-short bars: four lines along the runway across the taxiway, the dashed two on the
    // runway's side
    for (q, _) in &quads {
        let half = (0.25 * q.width_m).clamp(5.0, 12.0);
        let depth = 1.2;
        for (p, side) in hold_points(q, lines) {
            if real_holds.iter().any(|h| h.distance(near(p)) < REAL_HOLD_M * world_per_metre(crate::camera::world_to_lng_lat(p.to_array())[1])) {
                continue;
            }
            let out = q.right * side;
            let corner = |a: f64, b: f64| near(p + q.along * a + out * b);
            let dims = [half as f32, depth as f32, 0.0, 0.0];
            let code = [KIND_HOLD, 0];
            let v = |a: f64, b: f64| PaintVertex { pos: to_local(corner(a, b)), across: [0.0; 2], st: [a as f32, b as f32], dims, code };
            quad(&mut mesh, [v(-half, -depth), v(half, -depth), v(half, depth), v(-half, depth)]);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::RunwayEnd;

    use super::*;

    fn end(ident: &str, lat: f64, lon: f64, displaced_ft: f64) -> RunwayEnd {
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft, lights: None }
    }

    /// Arlanda's 01L/19R as OurAirports has it.
    fn essa_01l() -> Runway {
        Runway {
            length_ft: Some(10830.0),
            width_ft: Some(148.0),
            surface: "ASP".into(),
            ends: [end("01L", 59.637298583984375, 17.91320037841797, 0.0), end("19R", 59.66640090942383, 17.923799514770508, 0.0)],
            lighted: None,
        }
    }

    #[test]
    fn stripes_follow_the_width() {
        for (w, n) in [(18.0, 4), (23.0, 6), (30.0, 8), (45.0, 12), (45.1, 12), (60.0, 16), (10.0, 4)] {
            assert_eq!(threshold_stripes(w), n, "{w} m");
        }
    }

    #[test]
    fn designators_parse() {
        let d = |s| Designator::parse(s);
        assert_eq!(d("22L"), Some(Designator { digits: [Some(2), Some(2)], letter: 1 }));
        assert_eq!(d("09"), Some(Designator { digits: [Some(0), Some(9)], letter: 0 }));
        assert_eq!(d("1R"), Some(Designator { digits: [Some(1), None], letter: 3 }));
        assert_eq!(d(" 36c "), Some(Designator { digits: [Some(3), Some(6)], letter: 2 }));
        for bad in ["H1", "N", "NE", "", "00", "40", "123"] {
            assert_eq!(d(bad), None, "{bad}");
        }
        assert_eq!(Designator::packed(d("22L")), 2 | 2 << 4 | 1 << 8);
        assert_eq!(Designator::packed(d("1R")), 1 | 15 << 4 | 3 << 8);
        assert_eq!(Designator::packed(None), 0xfff);
    }

    #[test]
    fn surfaces() {
        for s in ["ASP", "CON", "asphalt", "Concrete", "PEM", "BIT", "ASPH-G"] {
            assert!(paved(s), "{s}");
        }
        for s in ["GRS", "TURF", "DIRT", "GRAVEL", "WATER", ""] {
            assert!(!paved(s), "{s}");
        }
        assert!(concrete("CON") && concrete("concrete") && !concrete("ASP"));
    }

    #[test]
    fn a_runway_s_quad_spans_its_ends_at_its_width() {
        let r = essa_01l();
        let q = RunwayQuad::of(&r).expect("paved");
        // 10830 ft is 3301 m; the ends as given are within a few metres of it
        assert!((q.length_m - 3301.0).abs() < 30.0, "{}", q.length_m);
        assert!((q.width_m - 148.0 * FEET).abs() < 1e-9);
        let c = q.corners();
        let k = world_per_metre(59.65);
        // the corners are half the width either side of each end, square to the runway
        for (i, e) in [(0, 0), (1, 0), (2, 1), (3, 1)] {
            assert!(((c[i] - q.ends[e]).length() / k - 0.5 * q.width_m).abs() < 0.01, "corner {i}");
            assert!((c[i] - q.ends[e]).dot(q.along).abs() < 1e-12);
        }
        // the right of 01L (heading about 10°) is east of it
        assert!(c[1].x > c[0].x);
        // a point's runway metres: the second end is (length, 0), the first's right corner (0, w/2)
        let m = q.runway_metres(q.ends[1]);
        assert!((m.x - q.length_m).abs() < 1e-6 && m.y.abs() < 1e-6);
        let m = q.runway_metres(c[1]);
        assert!(m.x.abs() < 1e-6 && (m.y - 0.5 * q.width_m).abs() < 1e-6);
        // no width: 45 m; grass: none; a runway a few metres long: none
        assert_eq!(RunwayQuad::of(&Runway { width_ft: None, ..r.clone() }).expect("paved").width_m, DEFAULT_WIDTH_M);
        assert!(RunwayQuad::of(&Runway { surface: "GRS".into(), ..r.clone() }).is_none());
        let mut tiny = r.clone();
        tiny.ends[1] = end("19R", 59.6373, 17.9133, 0.0);
        assert!(RunwayQuad::of(&tiny).is_none());
    }

    #[test]
    fn an_east_west_runway_s_quad() {
        let r = Runway {
            length_ft: None,
            width_ft: Some(100.0),
            surface: "CON".into(),
            ends: [end("09", 0.0, 0.0, 0.0), end("27", 0.0, 0.02, 500.0)],
            lighted: None,
        };
        let q = RunwayQuad::of(&r).expect("paved");
        assert!((q.length_m - EARTH_CIRCUMFERENCE_M * 0.02 / 360.0).abs() < 0.01);
        // heading east, its right is south: the right corners lie below the ends
        let c = q.corners();
        assert!(c[1].y < q.ends[0].y && c[0].y > q.ends[0].y);
        let mesh = build(&[r], &[], &[]);
        assert_eq!((mesh.vertices.len(), mesh.indices.len()), (4, 6));
        let v = mesh.vertices[0];
        assert_eq!(v.code[0], KIND_RUNWAY | 1 << 4 | 8 << 8);
        assert_eq!(v.code[1], Designator::packed(Designator::parse("09")) | Designator::packed(Designator::parse("27")) << 12);
        assert!((v.dims[3] - (500.0 * FEET) as f32).abs() < 1e-3);
        // the local frame holds it: every vertex within [0, 1]
        for v in &mesh.vertices {
            assert!(v.pos.iter().all(|x| (-1e-6..=1.0 + 1e-6).contains(x)), "{:?}", v.pos);
        }
    }

    #[test]
    fn taxi_lines_and_hold_short_bars() {
        let r = essa_01l();
        let q = RunwayQuad::of(&r).expect("paved");
        // a taxiway from 200 m east of the runway's middle to its centreline, and one that stays
        // away from it
        let to_lnglat = |m: DVec2| {
            let w = q.ends[0] + q.along * m.x + q.right * m.y;
            crate::camera::world_to_lng_lat([w.x, w.y])
        };
        let into = TaxiLine { kind: TaxiKind::Taxiway, r#ref: Some("Y".into()), points: vec![to_lnglat(DVec2::new(1600.0, 200.0)), to_lnglat(DVec2::new(1650.0, 0.0))] };
        let apart = TaxiLine { kind: TaxiKind::Taxilane, r#ref: None, points: vec![to_lnglat(DVec2::new(1000.0, 300.0)), to_lnglat(DVec2::new(1200.0, 300.0))] };
        let centre = TaxiLine { kind: TaxiKind::Runway, r#ref: None, points: vec![to_lnglat(DVec2::new(0.0, 0.0)), to_lnglat(DVec2::new(3000.0, 0.0))] };
        let lines = [into.clone(), apart, centre];
        let holds = hold_points(&q, &lines);
        assert_eq!(holds.len(), 1, "{holds:?}");
        let m = q.runway_metres(holds[0].0);
        assert!((m.y - 75.0).abs() < 0.01 && (m.x - 1631.25).abs() < 0.01, "{m:?}");
        assert_eq!(holds[0].1, 1.0);
        let mesh = build(&[r], &lines, &[]);
        // two taxi segments, the runway, one hold-short bar; the runway's centreline from OSM is not
        // painted yellow
        assert_eq!(mesh.vertices.len(), 4 * 4);
        let kinds: Vec<u32> = mesh.vertices.chunks(4).map(|v| v[0].code[0] & 15).collect();
        assert_eq!(kinds, [KIND_TAXI, KIND_TAXI, KIND_RUNWAY, KIND_HOLD]);
        // a taxi segment's sides: across is a local unit vector per metre, square to the segment
        let t = &mesh.vertices[0..4];
        let along = DVec2::new(f64::from(t[3].pos[0] - t[0].pos[0]), f64::from(t[3].pos[1] - t[0].pos[1]));
        let across = DVec2::new(f64::from(t[0].across[0]), f64::from(t[0].across[1]));
        assert!(along.normalize().dot(across.normalize()).abs() < 1e-3);
        let metres = along.length() / across.length();
        assert!((metres - f64::from(t[3].st[0] - t[0].st[0])).abs() < 0.05, "{metres}");
    }

    #[test]
    fn nothing_builds_nothing() {
        let mesh = build(&[], &[], &[]);
        assert!(mesh.vertices.is_empty() && mesh.indices.is_empty() && mesh.bounds.is_none());
    }

    /// X-Plane's lines: a centreline OpenStreetMap has too is left out, an edge and a real holding
    /// position painted, the guessed bar by it not.
    #[test]
    fn x_plane_s_lines_join_openstreetmap_s() {
        let end = |ident: &str, lon: f64| RunwayEnd { ident: ident.into(), lat: 55.0, lon, elevation_ft: None, displaced_ft: 0.0, lights: None };
        let runway = Runway { length_ft: Some(6000.0), width_ft: Some(148.0), surface: "ASP".into(), ends: [end("09", 13.0), end("27", 13.03)], lighted: None };
        let taxi = [TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: vec![[13.01, 55.0], [13.01, 55.002]] }];
        let line = |code: &str, points: Vec<[f64; 2]>| AirportFeature {
            kind: AirportFeatureKind::PaintLine,
            r#ref: Some(code.into()),
            height_m: None,
            levels: None,
            min_height_m: None,
            roof: None,
            roof_height_m: None,
            points,
            area: false,
            holes: Vec::new(),
        };
        let kinds = |features: &[AirportFeature], kind: u32| build(std::slice::from_ref(&runway), &taxi, features).vertices.iter().filter(|v| v.code[0] & 15 == kind).count() / 4;
        assert_eq!((kinds(&[], KIND_HOLD), kinds(&[], KIND_LINE)), (1, 0));
        // (3 m beside OpenStreetMap's; then 6 m off it; then 60 m, on the grass, and with an apron there)
        let same = line("1", vec![[13.01005, 55.001], [13.01005, 55.0015]]);
        let lead_in = line("51", vec![[13.0101, 55.001], [13.0101, 55.0015]]);
        let on_grass = line("3", vec![[13.011, 55.001], [13.011, 55.0015]]);
        assert_eq!(kinds(std::slice::from_ref(&same), KIND_LINE), 0);
        assert_eq!(kinds(&[same, lead_in], KIND_LINE), 1);
        let apron = AirportFeature { kind: AirportFeatureKind::Apron, points: vec![[13.0105, 55.0005], [13.012, 55.0005], [13.012, 55.002], [13.0105, 55.002]], ..on_grass.clone() };
        assert_eq!(kinds(std::slice::from_ref(&on_grass), KIND_LINE), 0);
        assert_eq!(kinds(&[on_grass, apron], KIND_LINE), 1);
        assert_eq!(kinds(&[line("77", vec![[13.0, 55.0], [13.1, 55.0]])], KIND_LINE), 0, "a type not known");
        let hold = line("4", vec![[13.0098, 55.0009], [13.0102, 55.0009]]);
        assert_eq!((kinds(std::slice::from_ref(&hold), KIND_HOLD), kinds(&[hold], KIND_LINE)), (0, 1));
    }
}
