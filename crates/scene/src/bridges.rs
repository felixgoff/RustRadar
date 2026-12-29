//! Bridges and tunnels: how high a line on a bridge stands, and the bridges as 3D structures.
//!
//! - **One height function** ([`rise`]): a bridge's deck (OpenMapTiles' `brunnel` a `layer` up,
//!   [`omt_deck`]; OpenRailwayMap's railway bridges, [`orm_deck`]; the backend's [`Structure`]s
//!   under the trains, [`level_at`]) rises from each end that meets the ground at no more than
//!   [`GRADE`] (smoothstep), so a ramp is part of the bridge and its ends sit on the ground with no
//!   step. A short bridge does not reach its full deck: it only climbs as far as its ramps allow.
//!   An end where the bridge goes on (another bridge piece there, or the tile's edge) stays up.
//!   A deck whose height cannot be read (NaN) is on the ground.
//! - **The tiles' bridges** ([`bridge_parts`]): a vector tile's lines split into those on the
//!   ground and the bridges, cut into pieces of at most [`PIECE_M`] and raised along [`rise`], in
//!   metres. The ground's painted line passes draw the raised pieces as the deck's surface;
//!   [`Structures`] adds what holds them up: a slab with thickness and side faces under the deck,
//!   parapets along a road bridge, piers under long spans, in the mesh pipeline's local vertices.
//! - **On the 3D terrain** ([`Spans`]): a bridge is one straight line from where it starts to where
//!   it ends, whatever the ground does under it, with as much of its rise as the ground there does
//!   not already give it; the last metres of the road lead up to it. One that a tile's edge cuts has
//!   its rest from the tiles beside ([`Spans::whole`]). Everything on it takes its height from how far
//!   along it is ([`Span::height`]): its structure and its painted lines ([`Bridges::on`]) too.
//! - **On the track** ([`level_at`], [`on_structures`]): the trains and signal blocks on the
//!   backend's structures, the same [`rise`] with [`RAIL_DECK_M`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

use bytemuck::{Pod, Zeroable};
use indexmap::IndexMap;
use rustradar_core::geo::EARTH_CIRCUMFERENCE_M;
use rustradar_core::num::clamp01;
use serde_json::Value;

use crate::geom::path::{LocalMercator, Paint, PathBuilder, PathSegment, PathType};
use crate::geom::{js_hypot2, js_max, js_min};
pub use crate::tess::vector::Cancelled;

pub use rustradar_core::model::train::Structure;

/// A raised line is cut into pieces no longer than this, so it can rise along them, metres.
pub const PIECE_M: f64 = 6.0;
/// The steepest a bridge's ramp climbs on average (the smoothstep's middle is 1.5 times this).
pub const GRADE: f64 = 0.08;
/// A bridge with both ends on the ground spends at most this share of its length on each ramp.
const RAMP_SHARE: f64 = 0.4;

/// A railway bridge's deck, metres (the map's data doesn't say how high).
pub const RAIL_DECK_M: f64 = 6.0;
/// A bridge's deck, metres: a level more for each `layer` above the first (a bridge over a bridge).
const DECK_M: f64 = 6.0;

/// A feature's properties, as a tile carries them.
pub type Properties = serde_json::Map<String, Value>;

/// How high a line's deck is, metres; 0 on the ground. The second argument reads a numeric
/// property at one of its vertices (`None` when there is none).
pub type DeckHeight = dyn Fn(&Properties, &dyn Fn(&str) -> Option<f64>) -> f64;

/// OpenMapTiles' bridges (`brunnel`): railways at a railway's deck, the rest a deck a `layer`.
pub fn omt_deck(p: &Properties, numeric: &dyn Fn(&str) -> Option<f64>) -> f64 {
    if p.get("brunnel").and_then(Value::as_str) != Some("bridge") {
        return 0.0;
    }
    let class = p.get("class").and_then(Value::as_str);
    if class == Some("rail") || class == Some("transit") {
        return RAIL_DECK_M;
    }
    // `numeric("layer") ?? Number(p.layer ?? 1)`
    let layer = numeric("layer").unwrap_or_else(|| match p.get("layer") {
        None | Some(Value::Null) => 1.0,
        Some(v) => js_number(v),
    });
    DECK_M * js_max(1.0, js_min(4.0, layer))
}

/// OpenRailwayMap's bridges (`bridge`).
pub fn orm_deck(p: &Properties, _numeric: &dyn Fn(&str) -> Option<f64>) -> f64 {
    if p.get("bridge") == Some(&Value::Bool(true)) { RAIL_DECK_M } else { 0.0 }
}

/// JavaScript's `Number(v)` for what a tile's property can be (an array or an object reads as
/// NaN; tiles carry neither).
fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => string_to_number(s),
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// `Number(s)`: blank is 0; a decimal literal, `Infinity` (signed), or `0x`/`0o`/`0b` digits; else
/// NaN.
fn string_to_number(s: &str) -> f64 {
    let s = s.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if s.is_empty() {
        return 0.0;
    }
    match s {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let radix = match s.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    if radix != 10 {
        let digits = &s[2..];
        if digits.is_empty() {
            return f64::NAN;
        }
        return digits.chars().try_fold(0.0_f64, |n, c| c.to_digit(radix).map(|d| n * f64::from(radix) + f64::from(d))).unwrap_or(f64::NAN);
    }
    let decimal = s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if decimal && s.bytes().any(|b| b.is_ascii_digit()) { s.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}

/// How high a bridge's deck is `dist` metres (along the bridge) from the nearest end where it
/// meets the ground, on a bridge whose farthest point is `span` metres from such an end, its deck
/// `deck` metres up: up from the ground over a smoothstep ramp averaging [`GRADE`], each ramp at
/// most [`RAMP_SHARE`] of a bridge with both ends on the ground (`2 · span` long), so a short
/// bridge climbs only as high as its ramps allow. With no end on the ground (`dist` infinite) the
/// deck all along; 0 for a deck that is not a number.
pub fn deck_height(dist: f64, span: f64, deck: f64) -> f64 {
    if deck.is_nan() || deck <= 0.0 {
        return 0.0;
    }
    if dist.is_infinite() || span.is_infinite() {
        return deck;
    }
    let full = deck / GRADE;
    let ramp = js_min(full, 2.0 * RAMP_SHARE * span);
    if ramp.is_nan() || ramp <= 0.0 {
        return 0.0;
    }
    let k = clamp01(dist / ramp);
    deck * ramp / full * k * k * (3.0 - 2.0 * k)
}

/// One bridge piece among others ([`reaches`]): how far its start and end are from the nearest
/// end on the ground along the bridge (infinite where none is), and the farthest any point of the
/// bridge it is part of is from one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reach {
    pub ends: [f64; 2],
    pub span: f64,
}

impl Reach {
    /// The deck's height `d` metres along a piece `length` long ([`deck_height`]).
    pub fn height(&self, d: f64, length: f64, deck: f64) -> f64 {
        deck_height(js_min(self.ends[0] + d, self.ends[1] + (length - d)), self.span, deck)
    }
}

/// The pieces of the bridges in a place (each `lengths[i]` metres, its ends at the nodes
/// `ends[i]`), joined where they share a node: how far each piece's ends are from where the
/// bridge meets the ground. A node is on the ground where one piece alone ends and `free` says
/// so (not where the bridge goes on out of the data: a tile's edge, or a structure joined to one
/// not given).
pub fn reaches<K: std::hash::Hash + Eq + Copy>(lengths: &[f64], ends: &[[K; 2]], free: impl Fn(usize, usize) -> bool) -> Vec<Reach> {
    reaches_grounded(lengths, ends, free, |_, _| false)
}

/// [`reaches`] with ends that meet the ground whatever else ends there (`grounded`: a line on the
/// ground goes on from there).
pub fn reaches_grounded<K: std::hash::Hash + Eq + Copy>(
    lengths: &[f64],
    ends: &[[K; 2]],
    free: impl Fn(usize, usize) -> bool,
    grounded: impl Fn(usize, usize) -> bool,
) -> Vec<Reach> {
    let mut index: HashMap<K, usize> = HashMap::new();
    let nodes: Vec<[usize; 2]> = ends
        .iter()
        .map(|e| {
            e.map(|k| {
                let n = index.len();
                *index.entry(k).or_insert(n)
            })
        })
        .collect();
    let count = index.len();
    let mut degree = vec![0u32; count];
    for n in nodes.iter().flatten() {
        degree[*n] += 1;
    }
    let mut dist = vec![f64::INFINITY; count];
    for (i, n) in nodes.iter().enumerate() {
        for k in 0..2 {
            if (degree[n[k]] == 1 && free(i, k)) || grounded(i, k) {
                dist[n[k]] = 0.0;
            }
        }
    }
    // the shortest way to the ground through the pieces (few pieces: relax until settled)
    for _ in 0..=nodes.len() {
        let mut changed = false;
        for (i, &[a, b]) in nodes.iter().enumerate() {
            let len = lengths[i];
            if dist[a] + len < dist[b] {
                dist[b] = dist[a] + len;
                changed = true;
            }
            if dist[b] + len < dist[a] {
                dist[a] = dist[b] + len;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // each joined bridge's farthest point from the ground
    let parent = joined(count, &nodes);
    let mut span = vec![0.0_f64; count];
    for (i, &[a, b]) in nodes.iter().enumerate() {
        let (da, db, len) = (dist[a], dist[b], lengths[i]);
        let far = if da.is_infinite() && db.is_infinite() {
            f64::INFINITY
        } else if (da - db).abs() <= len {
            (da + db + len) / 2.0
        } else {
            js_min(da, db) + len
        };
        let r = parent[a];
        span[r] = js_max(span[r], far);
    }
    nodes
        .iter()
        .map(|&[a, b]| {
            Reach { ends: [dist[a], dist[b]], span: span[parent[a]] }
        })
        .collect()
}

/// For each of `count` nodes, one node that stands for all those joined to it by `pieces`.
fn joined(count: usize, pieces: &[[usize; 2]]) -> Vec<usize> {
    fn root(parent: &mut [usize], mut n: usize) -> usize {
        while parent[n] != n {
            parent[n] = parent[parent[n]];
            n = parent[n];
        }
        n
    }
    let mut parent: Vec<usize> = (0..count).collect();
    for &[a, b] in pieces {
        let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
        parent[ra] = rb;
    }
    (0..count).map(|n| root(&mut parent, n)).collect()
}

/// How high a lone bridge is `d` metres along it, of `total`, its deck `deck` metres up, its ends
/// on the ground but where it goes on (`on`) ([`deck_height`]).
pub fn rise(d: f64, total: f64, deck: f64, on: [bool; 2]) -> f64 {
    let reach = reaches(&[total], &[[0u8, 1u8]], |_, k| !on[k])[0];
    reach.height(d, total, deck)
}

// --- on the 3D terrain -------------------------------------------------------

/// Two ways run straight on through a place where they turn less than this, its cosine (30°)...
const STRAIGHT_COS: f64 = 0.866;
/// ...each way there that to its first point this far off, metres (a tile's points are a third of a
/// metre apart).
const WAY_M: f64 = 5.0;
/// How far out from a bridge's end the line that goes on from it leads up to it, metres: the mapped end
/// often lies where the ground already falls away.
const APPROACH_M: f64 = 20.0;
/// Where the ground is read along that line, shares of those metres: up to them, and as far again for how it
/// slopes.
const OUT: [f64; 5] = [0.25, 0.5, 0.75, 1.0, 2.0];

/// A zoom 16 road's point this near a bridge's end is at it, metres: the tiles' rounding puts the end of the same
/// road that far off.
const END_M: f64 = 0.5;

/// A line's places, each with how far along it is, metres.
type MeasuredLine = Vec<([f64; 2], f64)>;
/// A place on the bridges: which of the pieces of their [`Spans`], and how far along it, metres.
pub type OnPiece = (usize, f64);

/// Bridge pieces joined where they share a node, before the ground is known: on a ground ([`Self::on`])
/// each joined bridge is one straight line, and the last [`APPROACH_M`] of the lines that go on from it
/// on the ground lead up to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spans {
    nodes: Vec<Node>,
    /// The bridges' as they were given, then the lines' up to them (of deck 0), one for each of
    /// `approaches` (until they are joined with other tiles').
    pieces: Vec<Piece>,
    approaches: Vec<Approach>,
}

/// Where a piece ends: as high as the nodes round it have it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Node {
    place: [f64; 2],
    /// A bridge meets the ground here ([`Reach`]'s 0): it is never under it.
    meets: bool,
    /// It is as high as the ground has it ([`Self::under`]).
    stands: bool,
    /// The tile's edge cuts the bridge here, or what leads up to it ([`Spans::whole`]).
    cut: bool,
    /// Where a line leads up to a bridge: the places [`OUT`] along it, and how far out the last is, metres.
    out: Option<([[f64; 2]; OUT.len()], f64)>,
}

impl Node {
    fn new(place: [f64; 2], stands: bool) -> Self {
        Node { place, meets: false, stands, cut: false, out: None }
    }

    /// How high the `ground` has it. A bridge's mapped end often lies where the ground already falls away
    /// under it: that is at least as high as the line up to it is anywhere a little way out, less what that
    /// falls on its way down to the bridge.
    fn under(&self, ground: &impl Fn([f64; 2]) -> f64) -> f64 {
        let here = ground(self.place);
        let Some((places, _)) = self.out else { return here };
        let heights @ [.., near, far] = places.map(ground);
        let fall = (near - far).min(0.0);
        heights.iter().zip(OUT).filter(|h| h.1 <= 1.0).map(|(h, share)| h + fall * share).fold(here, f64::max)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Piece {
    nodes: [usize; 2],
    metres: f64,
    deck: f64,
    reach: Reach,
    /// The joined bridge it is part of, by one of its nodes.
    bridge: usize,
    /// Its places, each with how far along it is, metres.
    line: MeasuredLine,
}

impl Piece {
    fn new(nodes: [usize; 2], deck: f64, line: MeasuredLine) -> Self {
        Piece { nodes, metres: line[line.len() - 1].1, deck, reach: Reach { ends: [0.0; 2], span: 0.0 }, bridge: nodes[0], line }
    }
}

/// The last metres of a line on the ground before a bridge: on a piece of their own, from the bridge out.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Approach {
    /// Which of the lines on the ground ([`Spans::new`]'s `grounds`), and whether that runs up to the
    /// bridge.
    line: usize,
    back: bool,
}

/// One piece's deck on a ground ([`Spans::on`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    /// The straight line's height at the piece's start and end, metres.
    ends: [f64; 2],
    metres: f64,
    deck: f64,
    reach: Reach,
    /// How much of the rise ([`Reach::height`]) it has over the line: 1 on level ground, 0 where the
    /// ground falls away by the deck's height. (Of a line up to a bridge: 1 where it is raised.)
    lift: f64,
}

impl Span {
    /// The deck's height `along_m` metres along the piece (a little past its ends too).
    pub fn height(&self, along_m: f64) -> f64 {
        let [a, b] = self.ends;
        a + (b - a) * along_m / self.metres.max(1e-9) + self.lift * self.reach.height(along_m, self.metres, self.deck)
    }
}

impl Spans {
    /// The bridges' `pieces`, each a line of two points or more and its deck in metres, `m` metres a
    /// unit of their places, joined where they share an end. A bridge meets the ground where it goes no
    /// further, unless the tile's edge `cut`s it there, and where one of the `grounds` (the lines on the
    /// ground, but those in tunnels) ends, unless two pieces run straight on there: a stair up to a
    /// bridge does not pull it down.
    pub fn new(pieces: &[(&[[f64; 2]], f64)], grounds: &[&[[f64; 2]]], m: f64, cut: impl Fn([f64; 2]) -> bool) -> Spans {
        let key = |p: [f64; 2]| p.map(f64::to_bits);
        let mut index: HashMap<[u64; 2], usize> = HashMap::new();
        let mut out = Spans::default();
        // the ways the pieces leave each of the bridges' nodes
        let mut ways: Vec<Vec<[f64; 2]>> = Vec::new();
        for &(line, deck) in pieces {
            let line = measured(line, m);
            let ends = [line[0].0, line[line.len() - 1].0].map(|p| {
                *index.entry(key(p)).or_insert_with(|| {
                    ways.push(Vec::new());
                    out.node(Node::new(p, false))
                })
            });
            ways[ends[0]].push(way(line.iter(), m));
            ways[ends[1]].push(way(line.iter().rev(), m));
            out.pieces.push(Piece::new(ends, deck, line));
        }
        // which lines on the ground end at a place, and whether that is their last point
        let mut ends: HashMap<[u64; 2], Vec<(usize, bool)>> = HashMap::new();
        for (g, line) in grounds.iter().enumerate().filter(|(_, l)| l.len() >= 2) {
            ends.entry(key(line[0])).or_default().push((g, false));
            ends.entry(key(line[line.len() - 1])).or_default().push((g, true));
        }
        // (1 straight on, −1 straight back)
        let turn = |a: [f64; 2], b: [f64; 2]| -(a[0] * b[0] + a[1] * b[1]);
        for (node, ways) in out.nodes.iter_mut().zip(&ways) {
            let runs_on = (1..ways.len()).any(|i| ways[..i].iter().any(|&w| turn(w, ways[i]) > STRAIGHT_COS));
            node.cut = ways.len() == 1 && cut(node.place);
            node.meets = (ways.len() == 1 && !node.cut) || (ends.contains_key(&key(node.place)) && !runs_on);
            node.stands = node.meets;
            // (the tile beside knows what leads up to an end past this one's edge)
            node.cut |= node.meets && node.place.iter().any(|c| !(0.0..=1.0).contains(c));
        }
        // the lines that go on straight from a place where these ways come in, the straightest first: which,
        // whether it runs up to there, and it from there out
        let onward = |place: [f64; 2], back: &[[f64; 2]]| {
            let mut on: Vec<(f64, usize, bool, MeasuredLine)> = Vec::new();
            for &(g, end) in ends.get(&key(place)).into_iter().flatten() {
                let line = if end { turned(measured(grounds[g], m)) } else { measured(grounds[g], m) };
                let straight = back.iter().map(|&w| turn(w, way(line.iter(), m))).fold(-1.0, f64::max);
                if straight > STRAIGHT_COS {
                    on.push((straight, g, end, line));
                }
            }
            on.sort_by(|a, b| b.0.total_cmp(&a.0));
            on.into_iter().map(|(_, g, end, line)| (g, end, line))
        };
        for (n, ways) in ways.iter().enumerate() {
            if !out.nodes[n].stands {
                continue;
            }
            for (i, first) in onward(out.nodes[n].place, ways).enumerate() {
                // out along it, and along the next from its end, as far as the ground is read; or up to where
                // another bridge starts
                let mut line = first.2.clone();
                let mut lines = vec![first];
                let mut other = None;
                loop {
                    let (place, long) = line[line.len() - 1];
                    other = other.or(index.get(&key(place)).copied().filter(|&k| k != n && out.nodes[k].meets));
                    if other.is_some() || long >= 2.0 * APPROACH_M {
                        break;
                    }
                    let Some(next) = onward(place, &[way(line.iter().rev(), m)]).next() else { break };
                    line.extend(next.2.iter().skip(1).map(|&(p, d)| (p, long + d)));
                    lines.push(next);
                }
                let (last, long) = line[line.len() - 1];
                let short = long <= 2.0 * APPROACH_M;
                let edge = short && other.is_none() && cut(last);
                let link = other.filter(|_| short && i == 0);
                if i == 0 {
                    let far = long.min(2.0 * APPROACH_M);
                    let read = |line: &MeasuredLine| Some((OUT.map(|k| place_at(line, k * far / 2.0)), far));
                    out.nodes[n].out = read(&line);
                    out.nodes[n].cut |= edge;
                    if let Some(k) = link {
                        // (a few metres of road between two bridges are part of them, over the land there)
                        (out.nodes[n].stands, out.nodes[k].stands) = (false, false);
                        out.nodes[k].out = out.nodes[k].out.or_else(|| read(&turned(line.clone())));
                    }
                }
                let mut left = if link.is_some() { long } else { long.min(APPROACH_M) };
                if edge && left < APPROACH_M {
                    // (the rest is the next tile's, and so are these)
                    continue;
                }
                let mut from = n;
                for (g, end, mut line) in lines {
                    shorten(&mut line, left);
                    let (place, along) = line[line.len() - 1];
                    left -= along;
                    let done = left < 0.01;
                    let to = link.filter(|_| done).unwrap_or_else(|| out.node(Node::new(place, done)));
                    out.approaches.push(Approach { line: g, back: end });
                    out.pieces.push(Piece::new([from, to], 0.0, line));
                    from = to;
                    if done {
                        break;
                    }
                }
            }
        }
        out.settled()
    }

    fn node(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// How far each piece's bridge is from where it meets the ground ([`reaches`]), worked out again.
    fn settled(mut self) -> Spans {
        let bridges: Vec<usize> = (0..self.pieces.len()).filter(|&p| self.pieces[p].deck > 0.0).collect();
        let ends: Vec<[usize; 2]> = bridges.iter().map(|&p| self.pieces[p].nodes).collect();
        let lengths: Vec<f64> = bridges.iter().map(|&p| self.pieces[p].metres).collect();
        let reach = reaches_grounded(&lengths, &ends, |_, _| false, |b, k| self.nodes[ends[b][k]].meets);
        let whole = joined(self.nodes.len(), &ends);
        for (b, &p) in bridges.iter().enumerate() {
            (self.pieces[p].reach, self.pieces[p].bridge) = (reach[b], whole[ends[b][0]]);
        }
        self
    }

    /// Whether a piece is of a bridge, not of a line up to one.
    fn on_bridge(&self, piece: usize) -> bool {
        self.pieces[piece].deck > 0.0
    }

    /// Whether the bridge meets the ground this far along its piece: at an end of it.
    fn meets_at(&self, piece: usize, along_m: f64) -> bool {
        let p = &self.pieces[piece];
        [along_m, p.metres - along_m].iter().zip(p.nodes).any(|(off, n)| off.abs() < 0.01 && self.nodes[n].meets)
    }

    /// A place on a piece, or the piece's end within [`END_M`] of it.
    fn at_end(&self, (piece, along): OnPiece) -> OnPiece {
        let long = self.pieces[piece].metres;
        (piece, if along < END_M { 0.0 } else if long - along < END_M { long } else { along })
    }

    /// Where bridges start and end between two points of a road `metres` apart, each on a piece or (`None`) on
    /// the ground: as shares of the way from the first to the second, and as places on the bridges' pieces.
    /// (The shortest way along the pieces from one to the other: a short one may lie whole between them.)
    pub(crate) fn ends_between(&self, a: Option<OnPiece>, b: Option<OnPiece>, metres: f64) -> Vec<(f64, OnPiece)> {
        // how far a place on a piece is from the piece's ends, and these
        let off = |(p, along): OnPiece| [along.abs(), (self.pieces[p].metres - along).abs()];
        let end = |p: usize, k: usize| (p, [0.0, self.pieces[p].metres][k]);
        let (a, b) = match (a, b) {
            (Some(a), Some(b)) if a.0 != b.0 => (a, b),
            // (a road that turns away where a bridge ends is on the ground from there)
            (Some(on), None) | (None, Some(on)) if self.on_bridge(on.0) => {
                let [from, to] = off(on);
                let t = from.min(to) / metres;
                return if t < 1.0 { vec![(if a.is_some() { t } else { 1.0 - t }, end(on.0, usize::from(to < from)))] } else { Vec::new() };
            }
            _ => return Vec::new(),
        };
        // the nodes to go on from: how far they are, out of which piece, and the ends up to there
        let mut next: Vec<_> = [0, 1].map(|k| (off(a)[k], self.pieces[a.0].nodes[k], a.0, Vec::new())).into();
        let (mut been, mut best) = (HashSet::new(), (2.0 * PIECE_M, Vec::new()));
        while let Some(i) = (0..next.len()).min_by(|&i, &j| next[i].0.total_cmp(&next[j].0)) {
            let (far, node, from, ends) = next.swap_remove(i);
            if far > best.0 || !been.insert(node) {
                continue;
            }
            for (p, piece) in self.pieces.iter().enumerate().filter(|(p, piece)| *p != from && piece.nodes.contains(&node)) {
                let k = usize::from(piece.nodes[1] == node);
                let mut ends = ends.clone();
                if self.on_bridge(from) != self.on_bridge(p) {
                    ends.push((far, if self.on_bridge(p) { end(p, k) } else { end(from, usize::from(self.pieces[from].nodes[1] == node)) }));
                }
                if p != b.0 {
                    next.push((far + piece.metres, piece.nodes[1 - k], p, ends));
                } else if far + off(b)[k] < best.0 {
                    best = (far + off(b)[k], ends);
                }
            }
        }
        best.1.into_iter().map(|(far, on)| (far / best.0.max(1e-9), on)).collect()
    }

    /// These, `tile`'s, with the rest of each bridge its edge cuts, out of the spans of the tiles `beside`
    /// (one may be there more than once, each time with some of its bridges): so a bridge has the same
    /// deck in every tile it crosses. These pieces stay the first. Then which of `beside` were needed, and
    /// where a bridge goes on that is in none of them.
    pub fn whole(&self, tile: TileIndex, beside: &[(TileIndex, &Spans)]) -> (Spans, BTreeSet<usize>, Vec<[f64; 2]>) {
        let tiles: Vec<(TileIndex, &Spans)> = std::iter::once((tile, self)).chain(beside.iter().copied()).collect();
        let (spans, used, lost) = Spans::gathered(0..self.pieces.len(), &tiles);
        (spans, used.into_iter().filter_map(|t| t.checked_sub(1)).collect(), lost)
    }

    /// The pieces `of` the first of the `tiles`, in that order, then all that hangs together with them
    /// there and, past the tiles' edges, in the others ([`Self::whole`]). In the first one's units.
    pub(crate) fn gathered(of: impl ExactSizeIterator<Item = usize>, tiles: &[(TileIndex, &Spans)]) -> (Spans, BTreeSet<usize>, Vec<[f64; 2]>) {
        let own = tiles[0].0;
        let shift = |t: usize| [f64::from(tiles[t].0.x) - f64::from(own.x), f64::from(tiles[t].0.y) - f64::from(own.y)];
        let here = |t: usize, p: [f64; 2]| [p[0] + shift(t)[0], p[1] + shift(t)[1]];
        let holds = |t: usize, p: [f64; 2]| (0..2).all(|i| (0.0..=1.0).contains(&(p[i] - shift(t)[i])));
        let m = tile_metres(own);
        // (the tiles' points are rounded to a 4096th of a tile)
        let near = (2.0 * m / 4096.0).max(1.0);
        let mut out = Spans::default();
        let mut index: HashMap<(usize, usize), usize> = HashMap::new();
        // of which tile's piece each piece there is, and the metres of it
        let mut parts: Vec<(usize, usize, [f64; 2])> = Vec::new();
        let mut taken: HashSet<(usize, usize)> = HashSet::new();
        let (mut reached, mut cuts, mut lost, mut used) = (Vec::new(), Vec::new(), Vec::new(), BTreeSet::new());
        // a node of a tile's, and its pieces to take next
        let mut node = |out: &mut Spans, reached: &mut Vec<(usize, usize)>, t: usize, k: usize| {
            *index.entry((t, k)).or_insert_with(|| {
                reached.push((t, k));
                let node = tiles[t].1.nodes[k];
                out.node(Node { place: here(t, node.place), out: node.out.map(|(o, far)| (o.map(|p| here(t, p)), far)), ..node })
            })
        };
        let line = |t: usize, p: usize| tiles[t].1.pieces[p].line.iter().map(move |&(q, along)| (here(t, q), along));
        let all = of.len() == tiles[0].1.pieces.len();
        for p in of {
            let piece = &tiles[0].1.pieces[p];
            taken.insert((0, p));
            parts.push((0, p, [0.0, piece.metres]));
            let nodes = piece.nodes.map(|k| node(&mut out, &mut reached, 0, k));
            out.pieces.push(Piece { nodes, ..piece.clone() });
        }
        loop {
            while let Some((t, k)) = reached.pop() {
                let spans = tiles[t].1;
                if spans.nodes[k].cut {
                    cuts.push((t, k));
                }
                for (p, piece) in spans.pieces.iter().enumerate().filter(|_| t > 0 || !all) {
                    if piece.nodes.contains(&k) && taken.insert((t, p)) {
                        parts.push((t, p, [0.0, piece.metres]));
                        let nodes = piece.nodes.map(|k| node(&mut out, &mut reached, t, k));
                        out.pieces.push(Piece { nodes, line: line(t, p).collect(), ..piece.clone() });
                    }
                }
            }
            if cuts.is_empty() {
                break;
            }
            // (all of them before what comes after any: a joint near a tile's edge may be cut on all sides)
            for (t, k) in std::mem::take(&mut cuts) {
                let n = node(&mut out, &mut reached, t, k);
                let place = out.nodes[n].place;
                let others = || (0..tiles.len()).filter(|&o| o != t);
                if out.nodes[n].meets {
                    // a tile beside may hold more of the line up to the bridge
                    let far = |n: &Node| n.out.map_or(0.0, |o| o.1);
                    let mut there = false;
                    for o in others() {
                        let at = |q: &&Node| q.meets && js_hypot2(here(o, q.place)[0] - place[0], here(o, q.place)[1] - place[1]) * m <= near;
                        let Some(q) = tiles[o].1.nodes.iter().find(at) else { continue };
                        there = true;
                        if far(q) > far(&out.nodes[n]) {
                            out.nodes[n].out = q.out.map(|(p, far)| (p.map(|p| here(o, p)), far));
                            used.insert(o);
                        }
                    }
                    if !there {
                        lost.push(out.nodes[n].out.filter(|_| holds(t, place)).map_or(place, |o| o.0[OUT.len() - 1]));
                    }
                    continue;
                }
                // a cut bridge goes on along another tile's piece that has this place and the last metres to it
                let Some(piece) = out.pieces.iter().find(|p| p.nodes.contains(&n)) else { continue };
                let before = place_at(&if piece.nodes[0] == n { piece.line.clone() } else { turned(piece.line.clone()) }, WAY_M);
                let mut best: Option<(f64, usize, usize, f64, bool)> = None;
                for o in others().filter(|&o| holds(o, place)) {
                    for (p, _) in tiles[o].1.pieces.iter().enumerate().filter(|(_, piece)| piece.deck > 0.0) {
                        let ((off, along), (off_before, from)) = (nearest(line(o, p), place, m), nearest(line(o, p), before, m));
                        if off.max(off_before) <= near && along != from && best.is_none_or(|b| off + off_before < b.0) {
                            best = Some((off + off_before, o, p, along, from < along));
                        }
                    }
                }
                let Some((_, o, p, along, forth)) = best else {
                    lost.push(place);
                    continue;
                };
                used.insert(o);
                let rest = &tiles[o].1.pieces[p];
                let part = if forth { [along, rest.metres] } else { [0.0, along] };
                // (some of it may be there already: from its other end up to where its own tile's edge cuts it)
                let there = parts.iter().position(|q| (q.0, q.1) == (o, p) && q.2[0] < part[1] - near && q.2[1] > part[0] + near);
                if there.is_some_and(|i| o == 0 || parts[i].2 != [0.0, rest.metres] || !tiles[o].1.nodes[rest.nodes[usize::from(!forth)]].cut) {
                    continue;
                }
                taken.insert((o, p));
                let mut line: Vec<_> = if forth { line(o, p).map(|(q, d)| (q, d - along)).collect() } else { line(o, p).map(|(q, d)| (q, along - d)).rev().collect() };
                line.retain(|q| q.1 > 1e-6);
                line.insert(0, (place, 0.0));
                let end = node(&mut out, &mut reached, o, rest.nodes[usize::from(forth)]);
                out.nodes[n].cut = false;
                let rest = Piece::new([n, end], rest.deck, line);
                if let Some(i) = there {
                    (out.pieces[i], parts[i]) = (rest, (o, p, part));
                } else {
                    out.pieces.push(rest);
                    parts.push((o, p, part));
                }
            }
        }
        (out.settled(), used, lost)
    }

    /// Each piece's deck on `ground` (metres at a place, in the pieces' own units; NaN where it is not
    /// known).
    pub fn on(&self, ground: impl Fn([f64; 2]) -> f64) -> Vec<Span> {
        // the ground under each piece, and how high it goes under each joined bridge
        let under: Vec<Vec<(f64, f64)>> = self.pieces.iter().map(|p| dense(&p.line).map(|(place, along)| (along, ground(place))).filter(|u| !u.1.is_nan()).collect()).collect();
        let together = joined(self.nodes.len(), &self.pieces.iter().map(|p| p.nodes).collect::<Vec<_>>());
        let mut highest = vec![f64::NEG_INFINITY; self.nodes.len()];
        for (p, under) in self.pieces.iter().zip(&under) {
            let high = &mut highest[together[p.nodes[0]]];
            *high = under.iter().map(|u| u.1).fold(*high, f64::max);
        }
        let level = |n: usize| Some(highest[together[n]]).filter(|h| h.is_finite()).unwrap_or(0.0);
        let (heights, standing) = self.heights(&ground, &together, level);
        let mut spans: Vec<Span> =
            self.pieces.iter().map(|p| Span { ends: p.nodes.map(|n| heights[n]), metres: p.metres, deck: p.deck, reach: p.reach, lift: 0.0 }).collect();
        // how far the ground falls away under each joined bridge's line, and its (highest) deck
        let mut deepest = vec![(0.0_f64, 0.0_f64); self.nodes.len()];
        for ((p, s), under) in self.pieces.iter().zip(&spans).zip(&under).filter(|((p, _), _)| p.deck > 0.0) {
            let (depth, deck) = &mut deepest[p.bridge];
            *deck = deck.max(p.deck);
            // (one that stands nowhere is on the highest ground under it, not on its banks)
            if standing.contains(&together[p.nodes[0]]) {
                *depth = under.iter().map(|&(along, h)| s.height(along) - h).fold(*depth, f64::max);
            }
        }
        // the lines up to a bridge are raised where that ends over the ground
        let mut up: Vec<bool> = self.nodes.iter().zip(&heights).map(|(n, h)| n.meets && *h > ground(n.place) + CLEAR_M).collect();
        let lines = || (0..self.pieces.len()).filter(|&p| self.pieces[p].deck == 0.0);
        for p in lines().chain(lines().rev()) {
            let [from, to] = self.pieces[p].nodes;
            (up[from], up[to]) = (up[from] || up[to], up[from] || up[to]);
        }
        for (p, s) in self.pieces.iter().zip(&mut spans) {
            s.lift = if p.deck > 0.0 { 1.0 - clamp01(deepest[p.bridge].0 / deepest[p.bridge].1) } else { f64::from(u8::from(up[p.nodes[0]])) };
        }
        spans
    }

    /// Each node's height: the ground's where it stands on it, else the average of the nodes its pieces
    /// lead to, each weighing 1/length (pieces in a row are one straight line), an end held up by the
    /// ground where that is higher. What stands nowhere (a ring; all its ends in other tiles) is `level`.
    /// And those of the nodes `together` that stand somewhere, by the one that stands for them.
    fn heights(&self, ground: &impl Fn([f64; 2]) -> f64, together: &[usize], level: impl Fn(usize) -> f64) -> (Vec<f64>, HashSet<usize>) {
        let mut under: Vec<f64> = self.nodes.iter().map(|n| n.under(ground)).collect();
        let mut stands: Vec<bool> = self.nodes.iter().zip(&under).map(|(n, h)| n.stands && !h.is_nan()).collect();
        let standing: HashSet<usize> = (0..stands.len()).filter(|&n| stands[n]).map(|n| together[n]).collect();
        for n in (0..stands.len()).filter(|&n| !standing.contains(&together[n])) {
            (under[n], stands[n]) = (level(n), true);
        }
        let mut links: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); self.nodes.len()];
        for &Piece { nodes: [a, b], metres, .. } in self.pieces.iter().filter(|p| p.nodes[0] != p.nodes[1]) {
            *links[a].entry(b).or_default() += 1.0 / metres.max(0.01);
            *links[b].entry(a).or_default() += 1.0 / metres.max(0.01);
        }
        let mut held = stands.clone();
        let mut heights = balanced(&links, &under, &held);
        // the ground holds an end up while it is over the line there: a few rounds settle which
        for _ in 0..50 {
            let mean = |n: usize| links[n].iter().map(|(&a, w)| heights[a] * w).sum::<f64>() / links[n].values().sum::<f64>();
            let holds = |n: usize| if held[n] { mean(n) < under[n] + 1e-6 } else { heights[n] < under[n] - 1e-6 };
            let now: Vec<bool> = self.nodes.iter().enumerate().map(|(n, node)| stands[n] || ((node.meets || node.cut) && holds(n))).collect();
            if now == held {
                break;
            }
            held = now;
            heights = balanced(&links, &under, &held);
        }
        (heights, standing)
    }
}

/// The nodes' heights, those `held` at the ground `under` them, the rest the average of those they link
/// to by the links' weights.
fn balanced(links: &[BTreeMap<usize, f64>], under: &[f64], held: &[bool]) -> Vec<f64> {
    let (mut links, mut heights) = (links.to_vec(), under.to_vec());
    // the joints taken out one after the other, their neighbours linked past each, then worked out from
    // the last (exact however long the row; few pieces meet at a joint)
    let joints: Vec<usize> = (0..held.len()).filter(|&n| !held[n]).collect();
    for &n in &joints {
        let near: Vec<(usize, f64)> = links[n].iter().map(|(&a, &w)| (a, w)).collect();
        let all: f64 = near.iter().map(|l| l.1).sum();
        for &(a, wa) in &near {
            links[a].remove(&n);
            for &(b, wb) in near.iter().filter(|l| l.0 != a) {
                *links[a].entry(b).or_default() += wa * wb / all;
            }
        }
    }
    for &n in joints.iter().rev() {
        heights[n] = links[n].iter().map(|(&a, w)| heights[a] * w).sum::<f64>() / links[n].values().sum::<f64>();
    }
    heights
}

/// `line`'s places, each with how far along it is, metres (`m` a unit).
fn measured(line: &[[f64; 2]], m: f64) -> MeasuredLine {
    let mut along = 0.0;
    let mut last = line[0];
    line.iter()
        .map(|&p| {
            along += js_hypot2(p[0] - last[0], p[1] - last[1]) * m;
            last = p;
            (p, along)
        })
        .collect()
}

/// A measured line from its end to its start.
fn turned(mut line: MeasuredLine) -> MeasuredLine {
    let total = line[line.len() - 1].1;
    line.reverse();
    line.iter_mut().for_each(|p| p.1 = total - p.1);
    line
}

/// The first `long` metres of a measured line.
fn shorten(line: &mut MeasuredLine, long: f64) {
    if let Some(i) = line.iter().position(|p| p.1 > long) {
        let ((a, from), (b, to)) = (line[i - 1], line[i]);
        let t = (long - from) / (to - from);
        line.truncate(i);
        line.push(([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], long));
    }
}

/// How far a measured line is from a place, metres, and how far along it is there (`m` a unit).
fn nearest(line: impl Iterator<Item = ([f64; 2], f64)>, at: [f64; 2], m: f64) -> (f64, f64) {
    let (mut last, mut best) = (None, (f64::INFINITY, 0.0));
    for (b, to) in line {
        if let Some((a, from)) = last.replace((b, to)) {
            let d = [b[0] - a[0], b[1] - a[1]];
            let s = clamp01(((at[0] - a[0]) * d[0] + (at[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-30));
            let off = js_hypot2(a[0] + d[0] * s - at[0], a[1] + d[1] * s - at[1]) * m;
            if off < best.0 {
                best = (off, from + (to - from) * s);
            }
        }
    }
    best
}

/// The place `d` metres along a measured line.
fn place_at(line: &[([f64; 2], f64)], d: f64) -> [f64; 2] {
    let mut line = line.to_vec();
    shorten(&mut line, d);
    line[line.len() - 1].0
}

/// The unit way from the first point of a measured line to the first [`WAY_M`] off (`m` metres a unit),
/// else to its last.
fn way<'a>(line: impl Iterator<Item = &'a ([f64; 2], f64)>, m: f64) -> [f64; 2] {
    let mut line = line.peekable();
    let from = line.peek().map_or([0.0; 2], |p| p.0);
    let mut d = [0.0; 2];
    for (p, _) in line {
        d = [p[0] - from[0], p[1] - from[1]];
        if js_hypot2(d[0], d[1]) * m >= WAY_M {
            break;
        }
    }
    let l = js_hypot2(d[0], d[1]).max(1e-12);
    [d[0] / l, d[1] / l]
}

/// The places of a measured line and those between them, at most [`PIECE_M`] apart.
fn dense(line: &[([f64; 2], f64)]) -> impl Iterator<Item = ([f64; 2], f64)> + '_ {
    let between = line.windows(2).flat_map(|w| {
        let ((a, from), (b, to)) = (w[0], w[1]);
        let n = below(((to - from) / PIECE_M).ceil());
        (0..n).map(move |k| {
            let t = k as f64 / n as f64;
            ([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], from + (to - from) * t)
        })
    });
    between.chain(line.last().copied())
}

/// A tile's lines in the layout of loaders.gl's binary GeoJSON, as far as they are read here:
/// flat positions (`size` numbers a vertex), the vertex each path starts at (ending with the
/// vertex count), per vertex its feature's index into `properties` and its global id, and per
/// vertex the numeric properties.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lines {
    /// loaders.gl's `type` (`"LineString"`), carried through.
    pub kind: String,
    pub positions: Vec<f64>,
    pub size: usize,
    pub path_indices: Vec<u32>,
    pub feature_ids: Vec<u32>,
    pub global_feature_ids: Vec<u32>,
    pub numeric_props: IndexMap<String, Vec<f64>>,
    pub properties: Vec<Properties>,
    /// loaders.gl's `fields`, carried through.
    pub fields: Option<Vec<Value>>,
}

/// A tile's index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileIndex {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

/// Metres across the tile, at its middle's latitude.
fn tile_metres(tile: TileIndex) -> f64 {
    let n = 2f64.powi(tile.z as i32);
    let lat = (PI * (1.0 - (2.0 * (f64::from(tile.y) + 0.5)) / n)).sinh().atan();
    (EARTH_CIRCUMFERENCE_M * lat.cos()) / n
}

/// Lines being gathered: their columns.
struct Builder<'a> {
    from: &'a Lines,
    size: usize,
    positions: Vec<f64>,
    path_indices: Vec<u32>,
    feature_ids: Vec<u32>,
    global_feature_ids: Vec<u32>,
    numeric: IndexMap<String, Vec<f64>>,
}

impl<'a> Builder<'a> {
    fn new(from: &'a Lines, size: usize) -> Self {
        Self {
            from,
            size,
            positions: Vec::new(),
            path_indices: vec![0],
            feature_ids: Vec::new(),
            global_feature_ids: Vec::new(),
            numeric: from.numeric_props.keys().map(|k| (k.clone(), Vec::new())).collect(),
        }
    }

    /// One vertex, its attributes those of vertex `i` of the source.
    fn push(&mut self, i: usize, x: f64, y: f64, z: Option<f64>) {
        self.positions.extend([x, y]);
        if self.size == 3 {
            self.positions.push(z.unwrap_or(0.0));
        }
        self.feature_ids.push(self.from.feature_ids.get(i).copied().unwrap_or(0));
        self.global_feature_ids.push(self.from.global_feature_ids.get(i).copied().unwrap_or(0));
        for (k, column) in &mut self.numeric {
            column.push(self.from.numeric_props[k].get(i).copied().unwrap_or(f64::NAN));
        }
    }

    fn end(&mut self) {
        let count = (self.positions.len() / self.size) as u32;
        if count > *self.path_indices.last().unwrap_or(&0) {
            self.path_indices.push(count);
        }
    }

    fn build(self) -> Lines {
        Lines {
            kind: self.from.kind.clone(),
            positions: self.positions,
            size: self.size,
            path_indices: self.path_indices,
            feature_ids: self.feature_ids,
            global_feature_ids: self.global_feature_ids,
            numeric_props: self.numeric,
            properties: self.from.properties.clone(),
            fields: self.from.fields.clone(),
        }
    }
}


/// How far past a tile's edge its lines go on before they are cut, in tiles (OpenMapTiles' and
/// OpenRailwayMap's 64 of 4096 units, less one for its rounding).
const MARGIN: f64 = 63.0 / 4096.0;

/// A tile's lines split by their deck height ([`bridge_parts`]).
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeParts {
    /// The lines on the ground, as they were.
    pub ground: Lines,
    /// The bridges, three numbers a vertex, the third the height in metres ([`rise`]), cut into
    /// pieces no longer than [`PIECE_M`] so they can rise along them.
    pub raised: Lines,
    /// The same bridges for the 3D terrain: which of its pieces each of the `raised` paths is on, and
    /// how far along that piece each of their vertices is, metres ([`Span::height`]).
    pub spans: Spans,
    pub pieces: Vec<usize>,
    pub along: Vec<f64>,
    /// What stands there: the bridges, and the last metres of the lines up to them (which are in
    /// `ground` too); and where each of its vertices does, a piece and how far along it (`None`: on the
    /// ground).
    pub standing: Lines,
    pub on: Vec<Option<OnPiece>>,
}

/// `lines` split by `height`: those on the ground, the bridges raised (or `None` when there are
/// none, for the passes to be left as they were). Paths of fewer than two vertices are dropped.
/// Bridge pieces that share an end are one bridge ([`reaches`]); an end within 0.001 of the
/// tile's edge stays up: the bridge goes on there.
pub fn bridge_parts(lines: &Lines, tile: TileIndex, height: &DeckHeight) -> Option<BridgeParts> {
    let size = lines.size;
    if size < 2 {
        return None;
    }
    let at = |k: usize| lines.positions.get(k).copied().unwrap_or(f64::NAN);
    let paths = &lines.path_indices;
    let tile_metres = tile_metres(tile);
    let empty = Properties::new();
    // each path's deck (0 on the ground)
    let decks: Vec<f64> = (0..paths.len().saturating_sub(1))
        .map(|p| {
            let (start, end) = (paths[p] as usize, paths[p + 1] as usize);
            if end < start + 2 {
                return 0.0;
            }
            let props = lines.feature_ids.get(start).and_then(|&f| lines.properties.get(f as usize)).unwrap_or(&empty);
            let numeric = |name: &str| lines.numeric_props.get(name).and_then(|c| c.get(start).copied());
            let deck = height(props, &numeric);
            if deck > 0.0 { deck } else { 0.0 }
        })
        .collect();
    if decks.iter().all(|&d| d == 0.0) {
        return None;
    }
    // the bridges' pieces joined where they meet, each end on the ground unless the tile's edge
    // cuts it there
    let key = |i: usize| (at(i * size).to_bits(), at(i * size + 1).to_bits());
    let cut = |i: usize| {
        let (x, y) = (at(i * size), at(i * size + 1));
        x <= 0.001 || x >= 0.999 || y <= 0.001 || y >= 0.999
    };
    let bridges: Vec<usize> = (0..decks.len()).filter(|&p| decks[p] > 0.0).collect();
    let along_of = |p: usize| {
        let (start, end) = (paths[p] as usize, paths[p + 1] as usize);
        let mut along = vec![0.0];
        for i in start + 1..end {
            let (dx, dy) = (at(i * size) - at((i - 1) * size), at(i * size + 1) - at((i - 1) * size + 1));
            along.push(along[along.len() - 1] + js_hypot2(dx, dy) * tile_metres);
        }
        along
    };
    let alongs: Vec<Vec<f64>> = bridges.iter().map(|&p| along_of(p)).collect();
    let lengths: Vec<f64> = alongs.iter().map(|a| a[a.len() - 1]).collect();
    let ends: Vec<[(u64, u64); 2]> = bridges.iter().map(|&p| [key(paths[p] as usize), key(paths[p + 1] as usize - 1)]).collect();
    // where a line on the ground ends the bridge meets the ground, however many pieces end there
    let grounded: HashSet<(u64, u64)> = (0..decks.len())
        .filter(|&p| decks[p] == 0.0 && paths[p + 1] > paths[p])
        .flat_map(|p| [key(paths[p] as usize), key(paths[p + 1] as usize - 1)])
        .collect();
    let end_vertex = |b: usize, k: usize| if k == 0 { paths[bridges[b]] as usize } else { paths[bridges[b] + 1] as usize - 1 };
    let mut reach = reaches(&lengths, &ends, |b, k| !cut(end_vertex(b, k)));
    if !grounded.is_empty() {
        let on_ground: Vec<[bool; 2]> = (0..bridges.len()).map(|b| [0, 1].map(|k| grounded.contains(&key(end_vertex(b, k))))).collect();
        if on_ground.iter().flatten().any(|&g| g) {
            reach = reaches_grounded(&lengths, &ends, |b, k| !cut(end_vertex(b, k)), |b, k| on_ground[b][k]);
        }
    }
    // (on the 3D terrain an end is cut where the tile's lines are, not all along its edge, and no line leads
    // up to a bridge out of a tunnel)
    let places: Vec<[f64; 2]> = (0..lines.positions.len() / size).map(|i| [at(i * size), at(i * size + 1)]).collect();
    let path = |&p: &usize| &places[paths[p] as usize..paths[p + 1] as usize];
    let in_tunnel = |p: &Properties| p.get("brunnel").and_then(Value::as_str) == Some("tunnel") || p.get("tunnel") == Some(&Value::Bool(true));
    let tunnels: Vec<bool> = lines.properties.iter().map(in_tunnel).collect();
    let tunnel = |p: usize| lines.feature_ids.get(paths[p] as usize).is_some_and(|&f| tunnels.get(f as usize) == Some(&true));
    let grounds: Vec<usize> = (0..decks.len()).filter(|&p| decks[p] == 0.0 && !tunnel(p)).collect();
    let spans = Spans::new(
        &bridges.iter().map(|p| (path(p), decks[*p])).collect::<Vec<_>>(),
        &grounds.iter().map(path).collect::<Vec<_>>(),
        tile_metres,
        |p| p.iter().any(|&c| !(-MARGIN..=1.0 + MARGIN).contains(&c)),
    );
    let (mut standing, mut on) = (Builder::new(lines, 2), Vec::new());
    let sources = bridges.iter().map(|&p| (p, false)).chain(spans.approaches.iter().map(|a| (grounds[a.line], a.back)));
    for (k, (piece, (p, back))) in spans.pieces.iter().zip(sources).enumerate() {
        let mut points: Vec<_> = dense(&piece.line).collect();
        if back {
            points.reverse();
        }
        for ([x, y], along) in points {
            standing.push(paths[p] as usize, x, y, None);
            on.push(Some((k, along)));
        }
        standing.end();
    }
    let mut along_raised = Vec::new();
    let mut ground = Builder::new(lines, size);
    let mut raised = Builder::new(lines, 3);
    let third = |i: usize| (size == 3).then(|| at(i * size + 2));
    for (p, &deck) in decks.iter().enumerate() {
        let (start, end) = (paths[p] as usize, paths[p + 1] as usize);
        if end < start + 2 {
            continue;
        }
        if deck == 0.0 {
            for i in start..end {
                ground.push(i, at(i * size), at(i * size + 1), third(i));
            }
            ground.end();
            continue;
        }
        let b = bridges.binary_search(&p).unwrap_or(0);
        let (along, total, reach) = (&alongs[b], lengths[b], reach[b]);
        let up = |d: f64| reach.height(d, total, deck);
        for i in start..end {
            let (x, y) = (at(i * size), at(i * size + 1));
            if i > start {
                // the way there in pieces, rising as it goes
                let (px, py) = (at((i - 1) * size), at((i - 1) * size + 1));
                let (d0, d1) = (along[i - 1 - start], along[i - start]);
                let pieces = ((d1 - d0) / PIECE_M).ceil();
                for k in 1..below(pieces) {
                    let t = k as f64 / pieces;
                    raised.push(i - 1, px + (x - px) * t, py + (y - py) * t, Some(up(d0 + (d1 - d0) * t)));
                    along_raised.push(d0 + (d1 - d0) * t);
                }
            }
            raised.push(i, x, y, Some(up(along[i - start])));
            along_raised.push(along[i - start]);
        }
        raised.end();
    }
    Some(BridgeParts { ground: ground.build(), raised: raised.build(), spans, pieces: (0..bridges.len()).collect(), along: along_raised, standing: standing.build(), on })
}

/// [`bridge_parts`] for Streets GL's lines (`tile`'s, two numbers a vertex), its roads up on `decks`:
/// `None` when none is. Its spans are `decks`', in the units of the tile those are of; one road may be on
/// several of their pieces, so `pieces` and `along` are empty.
pub fn sgl_bridge_parts(lines: &Lines, tile: TileIndex, decks: &crate::sgl_bridges::Decks) -> Option<BridgeParts> {
    if decks.is_empty() || lines.size != 2 {
        return None;
    }
    let m = tile_metres(tile);
    let (mut ground, mut raised) = (Builder::new(lines, 2), Builder::new(lines, 3));
    let (mut standing, mut on) = (Builder::new(lines, 2), Vec::new());
    for w in lines.path_indices.windows(2) {
        let (start, end) = (w[0] as usize, w[1] as usize);
        let p = lines.feature_ids.get(start).and_then(|&f| lines.properties.get(f as usize)).filter(|p| p.get("type").and_then(Value::as_str) == Some("path"));
        let foot = p.map(|p| p.get("pathType").and_then(Value::as_str).is_some_and(crate::sgl_bridges::on_foot));
        let path: Vec<[f64; 2]> = lines.positions[2 * start..2 * end].chunks_exact(2).map(|p| [p[0] * m, p[1] * m]).collect();
        let points = foot.map_or_else(Vec::new, |foot| decks.points(&path, foot));
        // (the parent's lines may end before the road does, past the tile's edge: the next tile's are there)
        let near = |k: usize| points[k].on.is_some();
        let known = |k: usize| near(k) || !points[k].outside;
        let at_end = |k: usize| points[k].on.map(|on| decks.spans.at_end(on));
        for (from, to, _) in stretches(points.len(), |k| (near(k) || near(k + 1)) && known(k) && known(k + 1)).filter(|s| s.2) {
            let mut here = at_end(from);
            for k in from..=to {
                let p = &points[k];
                standing.push(start + p.vertex, p.at[0] / m, p.at[1] / m, None);
                on.push(here);
                let Some(q) = points.get(k + 1).filter(|_| k < to) else { continue };
                let mut next = at_end(k + 1);
                let d = [q.at[0] - p.at[0], q.at[1] - p.at[1]];
                let long = js_hypot2(d[0], d[1]);
                for (t, end) in decks.spans.ends_between(here, next, long) {
                    if t * long < END_M {
                        on.pop();
                    } else if (1.0 - t) * long < END_M {
                        next = Some(end);
                        continue;
                    } else {
                        standing.push(start + p.vertex, (p.at[0] + d[0] * t) / m, (p.at[1] + d[1] * t) / m, None);
                    }
                    on.push(Some(end));
                }
                here = next;
            }
            standing.end();
        }
        if !points.iter().any(|p| p.height > 0.0) {
            for i in start..end {
                ground.push(i, lines.positions[2 * i], lines.positions[2 * i + 1], None);
            }
            ground.end();
            continue;
        }
        // stretches up on a bridge and stretches on the ground
        for (from, to, up) in stretches(points.len(), |k| points[k].height > 0.0 || points[k + 1].height > 0.0) {
            let out = if up { &mut raised } else { &mut ground };
            for p in &points[from..=to] {
                out.push(start + p.vertex, p.at[0] / m, p.at[1] / m, Some(p.height));
            }
            out.end();
        }
    }
    let used: Vec<usize> = on.iter().flatten().map(|o: &OnPiece| o.0).collect::<BTreeSet<_>>().into_iter().collect();
    let (spans, ..) = Spans::gathered(used.iter().copied(), &[(crate::sgl_bridges::parent(tile), &decks.spans)]);
    for (piece, _) in on.iter_mut().flatten() {
        *piece = used.binary_search(piece).unwrap_or(0);
    }
    (!raised.positions.is_empty()).then(|| BridgeParts { ground: ground.build(), raised: raised.build(), spans, pieces: Vec::new(), along: Vec::new(), standing: standing.build(), on })
}

/// The stretches of a line of `n` points in which `of` says the same of each segment (by its first
/// point): their first and last points, each starting where the last ended.
fn stretches(n: usize, of: impl Fn(usize) -> bool) -> impl Iterator<Item = (usize, usize, bool)> {
    let mut out: Vec<(usize, usize, bool)> = Vec::new();
    for k in 0..n.saturating_sub(1) {
        let is = of(k);
        match out.last_mut() {
            Some(last) if last.2 == is => last.1 = k + 1,
            _ => out.push((k, k + 1, is)),
        }
    }
    out.into_iter()
}

/// `for (k = 1; k < pieces; k++)` as a range end: 1 for NaN and for an infinite count.
fn below(pieces: f64) -> usize {
    if pieces.is_finite() && pieces > 1.0 { pieces as usize } else { 1 }
}

/// Metres per tile unit of `tile` (at its middle's latitude), for [`Structures::push`].
pub fn metres_per_unit(tile: TileIndex) -> f64 {
    tile_metres(tile)
}

// --- the structures ----------------------------------------------------------

/// One vertex of a bridge's structure, in the mesh pipeline's local layout (`rustradar_map`'s
/// `pipelines::mesh::Vertex`): `u` east and `v` south in tile units and metres up; a normal east,
/// north, up; an RGB colour 0–1.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct StructureVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 3],
}

/// The deck's slab under its surface, metres thick.
const SLAB_M: f64 = 1.1;
/// The slab's top sits this far under the deck's surface (the ground's painted lines, drawn over
/// it), metres.
pub const UNDER_PAINT_M: f64 = 0.06;
/// A road bridge's parapets: how tall above the deck and how thick, metres.
const PARAPET_M: f64 = 0.9;
const PARAPET_THICK_M: f64 = 0.3;
/// A railway bridge's edge beams, as its parapets (low: tracks side by side share a structure).
const RAIL_EDGE_M: f64 = 0.35;
const RAIL_EDGE_THICK_M: f64 = 0.25;
/// Piers stand at most this far apart, metres, under a deck at least [`PIER_MIN_M`] up.
const PIER_SPACING_M: f64 = 32.0;
const PIER_MIN_M: f64 = 2.5;
/// A pier's length along the bridge, metres, and its width as a share of the deck's.
const PIER_LONG_M: f64 = 1.6;
const PIER_ACROSS: f64 = 0.7;
/// What stands on the 3D terrain goes this deep into it, metres.
const FOOT_M: f64 = 0.5;
/// A line up to a bridge is drawn again, raised, from where it is this far over the 3D terrain, and a deck is clear of
/// the ground from there, metres.
const CLEAR_M: f64 = 0.1;
/// Lines that end at one place are equally high there if they are within this of each other, metres.
const STEP_M: f64 = 0.5;
/// The road on the ground under a deck goes by steps of this, metres.
const FEET_M: f64 = 0.5;

/// Concrete: the slab's sides, its underside, the parapets and the piers (sRGB 0–1, lit by the
/// mesh pipeline).
const SIDE: [f32; 3] = [0.74, 0.73, 0.70];
const UNDERSIDE: [f32; 3] = [0.52, 0.52, 0.51];
const PARAPET: [f32; 3] = [0.84, 0.83, 0.80];
const PIER: [f32; 3] = [0.66, 0.65, 0.62];
const TOP: [f32; 3] = [0.42, 0.42, 0.42];

/// A tile's bridges as 3D structures: what holds each deck up (see the module notes), one mesh,
/// indexed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Structures {
    pub vertices: Vec<StructureVertex>,
    pub indices: Vec<u32>,
    /// Each bridge's deck outline for its shadow: per vertex of its line its left and right edges
    /// at the deck's height (tile units, metres up).
    pub decks: Vec<Vec<[[f32; 3]; 2]>>,
    /// Metres per tile unit ([`metres_per_unit`]), to cast the shadows in.
    pub metres_per_unit: f64,
    /// The same bridges for the 3D terrain.
    pub standing: Bridges,
}

/// A tile's bridges for the 3D terrain, before the ground is known: their spans, and the lines on them and
/// up to them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bridges {
    pub spans: Spans,
    pub lines: Vec<BridgeLine>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeLine {
    /// Its points (tile units), each with the piece it is on and how far along that, metres; `None` on
    /// the ground.
    pub points: Vec<([f64; 2], Option<OnPiece>)>,
    /// Its edging's and its own paint (`tess::ground::explicit`) and width, metres.
    pub paints: [([u8; 4], f64); 2],
    /// Its structure's width, metres (0 for none), and whether that is a railway's.
    pub width: f64,
    pub rail: bool,
}

impl BridgeLine {
    /// Paints its edging and itself on `tile` through the places of `row`, but for its first and its last: those
    /// it only turns to at its ends (which would be round).
    fn paint(&self, tile: crate::tiles::TileIndex, row: impl Iterator<Item = [f64; 3]>, painted: &mut [Vec<PathSegment>; 2]) {
        let mut row: Vec<[f64; 3]> = row.collect();
        row.dedup_by(|b, a| b[..2] == a[..2]);
        for (out, &(color, width)) in painted.iter_mut().zip(&self.paints).filter(|(_, (color, _))| color[3] != u8::MAX) {
            let mut segments = PathBuilder::new(LocalMercator::tile(tile));
            segments.push(&row, &Paint { path_type: PathType::Open, ..Paint::solid(color, width) });
            let drawn = segments.segments();
            out.extend(drawn.get(1..drawn.len().saturating_sub(1)).unwrap_or_default());
        }
    }
}

/// A stretch of a line over the 3D terrain, as its structure is built: on a bridge, or the road up to one.
struct Built<'a> {
    strip: Strip,
    line: &'a BridgeLine,
    bridge: bool,
    /// The places of its ends, and whether the bridge meets the ground there.
    ends: [[f64; 2]; 2],
    meets: [bool; 2],
}

impl Bridges {
    /// The bridges of `tile` on the `ground` (metres at a place in its units; NaN where it is not known),
    /// their pieces' `decks` on it ([`Spans::on`]): their structures, and their edging and their lines.
    /// Everything on a deck takes its height from how far along it is, so it is level across and nothing
    /// sinks into anything else.
    pub fn on(&self, tile: crate::tiles::TileIndex, decks: &[Span], ground: &dyn Fn([f64; 2]) -> f64) -> (Structures, [Vec<PathSegment>; 2]) {
        let m = tile_metres(TileIndex { x: tile.x, y: tile.y, z: tile.z });
        let mut structures = Structures { metres_per_unit: m, ..Structures::default() };
        let mut painted = [Vec::new(), Vec::new()];
        let around = self.around(m);
        // how high the lines that end at a place are there: they are equally high (a zoom 16 road's points are a
        // little off the lines its deck is of)
        let mut met: HashMap<[u64; 2], f64> = HashMap::new();
        for (place, on) in self.lines.iter().flat_map(|l| [l.points.first(), l.points.last()]).flatten() {
            if let Some((piece, along)) = *on {
                let high = met.entry(place.map(f64::to_bits)).or_insert(f64::NEG_INFINITY);
                *high = high.max(decks[piece].height(along));
            }
        }
        let mut built: Vec<Built> = Vec::new();
        for (line, around) in self.lines.iter().zip(&around) {
            let on_bridge = |k: usize| line.points[k].1.is_some_and(|(piece, _)| self.spans.on_bridge(piece));
            let meets = |k: usize| line.points[k].1.is_some_and(|(piece, along)| self.spans.meets_at(piece, along));
            let mut path: Vec<[f64; 3]> = Vec::with_capacity(line.points.len());
            let mut up = Vec::with_capacity(line.points.len());
            for (k, &([u, v], on)) in line.points.iter().enumerate() {
                let under = ground([u, v]);
                let deck = on.map(|(piece, along)| (decks[piece].height(along), decks[piece].lift > 0.0));
                let (h, raised) = deck.unwrap_or((under, false));
                let end = (k == 0 || k + 1 == line.points.len()).then(|| met.get(&[u, v].map(f64::to_bits)).copied()).flatten();
                let h = end.filter(|high| high - h < STEP_M).unwrap_or(h);
                // (two points in one place, as where the road goes over into the bridge)
                let same = path.last().filter(|p| js_hypot2(p[0] - u, p[1] - v) * m <= SAME_M);
                let [u, v] = same.map_or([u, v], |p| [p[0], p[1]]);
                path.push([u, v, h]);
                up.push((raised || on_bridge(k)) && h > under + CLEAR_M);
            }
            // (the rest of a line up to a bridge lies on the ground already)
            let known = |k: usize| path[k][2].is_finite();
            let stands = |k: usize| known(k) && known(k + 1) && (up[k] || up[k + 1] || (on_bridge(k) && on_bridge(k + 1)));
            // the places the line comes from and goes on to at a stretch's ends
            let place = |k: usize| [path[k][0], path[k][1]];
            let beside = |a: usize, b: usize| [away(place(a), (0..a).rev().map(place), m).unwrap_or(around[0]), away(place(b), (b + 1..path.len()).map(place), m).unwrap_or(around[1])];
            for (from, to, _) in stretches(path.len(), stands).filter(|s| s.2) {
                let [before, after] = beside(from, to);
                let row = std::iter::once([before[0], before[1], path[from][2]]).chain(path[from..=to].iter().copied()).chain([[after[0], after[1], path[to][2]]]);
                line.paint(tile, row, &mut painted);
                for (a, b, bridge) in stretches(to - from + 1, |k| on_bridge(from + k) && on_bridge(from + k + 1)) {
                    let (a, b) = (from + a, from + b);
                    let strip = Strip::new(path[a..=b].iter().copied(), Some(beside(a, b)), line.width, m);
                    built.extend(strip.map(|strip| Built { strip, line, bridge, ends: [a, b].map(place), meets: [a, b].map(meets) }));
                }
            }
        }
        // what ends at each place: which of them, and which of its ends
        let mut ending: HashMap<[u64; 2], Vec<(usize, usize)>> = HashMap::new();
        for (i, b) in built.iter().enumerate() {
            b.ends.iter().enumerate().for_each(|(k, place)| ending.entry(place.map(f64::to_bits)).or_default().push((i, k)));
        }
        for (i, b) in built.iter().enumerate() {
            // whether a bridge or the road goes on from an end, as wide (past the tile's edge that is in the tile
            // beside): there it is not closed, or a thin line of that shows across the deck
            let on = [0, 1].map(|k| {
                let (place, [x, y]) = (b.ends[k], b.strip.inward(k));
                if place.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    return Some(b.bridge);
                }
                let others = ending[&place.map(f64::to_bits)].iter().filter(|&&o| o != (i, k)).map(|&(o, k)| (&built[o], built[o].strip.inward(k)));
                others.filter(|(o, n)| o.line.width >= b.line.width && x * n[0] + y * n[1] < 0.0).map(|(o, _)| o.bridge).max()
            });
            if b.bridge {
                structures.stand(&b.strip, b.line.width, b.line.rail, b.meets, on, ground);
            } else {
                structures.bank(&b.strip, b.line.width, on, ground);
            }
        }
        (structures, painted)
    }

    /// The road on the ground of `tile` under each deck that is not clear of it, its edging and itself, for the 3D
    /// terrain's covers (as [`Self::on`]): a bridge seldom starts square to its bank, and where the ground stands over
    /// a deck, be it on one side only, the road shows and not the grass. But only where an abutment stands on it or
    /// the slab reaches the ground on both sides, or it would show on the bank under the bridge. And it comes from
    /// the last point before the bridge, where a zoom 16 road's own line on the ground ends.
    pub fn feet(&self, tile: crate::tiles::TileIndex, decks: &[Span], ground: &dyn Fn([f64; 2]) -> f64) -> [Vec<PathSegment>; 2] {
        let m = tile_metres(TileIndex { x: tile.x, y: tile.y, z: tile.z });
        let mut painted = [Vec::new(), Vec::new()];
        for line in self.lines.iter().filter(|l| !l.rail && !l.points.is_empty()) {
            let on = |k: usize| line.points[k].1.filter(|&(piece, _)| self.spans.on_bridge(piece));
            let road = measured(&line.points.iter().map(|p| p.0).collect::<Vec<_>>(), m);
            let deck: Vec<Option<f64>> = (0..road.len()).map(|k| on(k).map(|(piece, along)| decks[piece].height(along))).collect();
            let ends: Vec<f64> = (0..road.len()).filter(|&k| on(k).is_some_and(|(piece, along)| self.spans.meets_at(piece, along))).map(|k| road[k].1).collect();
            // whether it is needed `d` metres along, between its points `k` and `k + 1`: `None` where it would be in view
            let needed = |k: usize, d: f64| {
                let (Some(h), Some(g)) = (deck[k], deck[k + 1]) else { return Some(ends.contains(&d)) };
                if ends.iter().any(|e| (e - d).abs() < PIER_LONG_M) {
                    return Some(true);
                }
                let ((a, from), (b, to)) = (road[k], road[k + 1]);
                let (t, [x, y]) = ((d - from) / (to - from), [b[0] - a[0], b[1] - a[1]]);
                // (across it, its edges first: in view where the slab is off the ground at one of them)
                [-1.0_f64, 1.0, -0.5, 0.0, 0.5].iter().try_fold(false, |needed, side| {
                    let off = side * line.width / 2.0 / (to - from);
                    let over = ground([a[0] + x * t - y * off, a[1] + y * t + x * off]) - (h + (g - h) * t);
                    (over >= -SLAB_M || side.abs() < 1.0).then_some(needed || over > -CLEAR_M)
                })
            };
            let mut places: Vec<(f64, Option<bool>)> = Vec::new();
            for (k, w) in road.windows(2).enumerate() {
                let (from, to) = (w[0].1, w[1].1);
                let step = if deck[k].and(deck[k + 1]).is_some() { FEET_M } else { f64::INFINITY };
                let along = std::iter::successors(Some(from), |d| Some(d + step)).take_while(|&d| d < to).chain([to]);
                places.extend(along.map(|d| (d, needed(k, d))));
            }
            // (a step more both ways, where that is not in view)
            for (i, j, _) in stretches(places.len(), |i| places[i].1.zip(places[i + 1].1).is_some_and(|(a, b)| a || b)).filter(|s| s.2) {
                let (from, to) = (places[i].0, places[j].0);
                let mut row = vec![place_at(&road, from)];
                row.extend(road.iter().filter(|p| p.1 > from && p.1 < to).map(|p| p.0));
                row.push(place_at(&road, to));
                // (straight on at both ends)
                let (n, past) = (row.len(), |a: [f64; 2], b: [f64; 2]| [2.0 * a[0] - b[0], 2.0 * a[1] - b[1]]);
                row.insert(0, past(row[0], row[1]));
                row.push(past(row[n], row[n - 1]));
                line.paint(tile, row.iter().map(|&[u, v]| [u, v, 0.0]), &mut painted);
            }
        }
        painted
    }

    /// Where each line comes from and goes on to at its ends (`m` metres a unit): the next place of the line
    /// that turns the least there, less than a right angle, else straight on.
    fn around(&self, m: f64) -> Vec<[[f64; 2]; 2]> {
        let key = |p: [f64; 2]| p.map(f64::to_bits);
        // each line's ends, each with its first place away from there, and which come to each place
        let ends: Vec<[([f64; 2], [f64; 2]); 2]> = self.lines.iter().map(|l| {
            let places = || l.points.iter().map(|p| p.0);
            let (first, last) = (places().next().unwrap_or_default(), places().next_back().unwrap_or_default());
            [(first, away(first, places(), m).unwrap_or(first)), (last, away(last, places().rev(), m).unwrap_or(last))]
        }).collect();
        let mut meeting: HashMap<[u64; 2], Vec<(usize, [f64; 2])>> = HashMap::new();
        for (e, &(end, from)) in ends.iter().flatten().enumerate() {
            meeting.entry(key(end)).or_default().push((e, from));
        }
        let to = |a: [f64; 2], b: [f64; 2]| {
            let d = [b[0] - a[0], b[1] - a[1]];
            d.map(|c| c / js_hypot2(d[0], d[1]).max(1e-12))
        };
        let onward = |e: usize, (end, from): ([f64; 2], [f64; 2])| {
            let back = to(end, from);
            let others = meeting[&key(end)].iter().filter(|o| o.0 != e).map(|&(_, next)| {
                let on = to(end, next);
                (-(back[0] * on[0] + back[1] * on[1]), next)
            });
            others.filter(|o| o.0 > 0.0).max_by(|a, b| a.0.total_cmp(&b.0)).map_or([2.0 * end[0] - from[0], 2.0 * end[1] - from[1]], |o| o.1)
        };
        ends.iter().enumerate().map(|(i, &[first, last])| [onward(2 * i, first), onward(2 * i + 1, last)]).collect()
    }

    fn byte_size(&self) -> usize {
        self.lines.iter().map(|l| size_of_val(l.points.as_slice())).sum()
    }
}

/// The first of the `places` that is away from `p` (`m` metres a unit).
fn away(p: [f64; 2], mut places: impl Iterator<Item = [f64; 2]>, m: f64) -> Option<[f64; 2]> {
    places.find(|q| js_hypot2(q[0] - p[0], q[1] - p[1]) * m > SAME_M)
}

/// Points nearer each other than this are one, metres.
const SAME_M: f64 = 0.01;

/// A path in metres east, north and up, no two points in one place, with the left of each of its segments
/// (a unit normal) and of each of its points (mitred).
struct Strip {
    points: Vec<[f64; 3]>,
    seg: Vec<[f64; 2]>,
    left: Vec<[f64; 2]>,
    /// Metres per tile unit.
    m: f64,
}

impl Strip {
    /// `path` in tile units and metres up, mitred at its ends too where it comes from and goes on to the
    /// places `beside` it; `None` for one of no length or `width`.
    fn new(path: impl Iterator<Item = [f64; 3]>, beside: Option<[[f64; 2]; 2]>, width: f64, m: f64) -> Option<Strip> {
        if width.is_nan() || width <= 0.0 || m.is_nan() || m <= 0.0 {
            return None;
        }
        // in metres east and north, without repeated points
        let mut p: Vec<[f64; 3]> = Vec::with_capacity(path.size_hint().0);
        for [u, v, h] in path {
            let q = [u * m, -v * m, h];
            if !(q[0].is_finite() && q[1].is_finite()) {
                return None;
            }
            if p.last().is_none_or(|l: &[f64; 3]| (l[0] - q[0]).hypot(l[1] - q[1]) > SAME_M) {
                p.push(q);
            }
        }
        if p.len() < 2 {
            return None;
        }
        // each vertex's left (a unit normal per segment, mitred at the joints)
        let normal = |a: [f64; 3], b: [f64; 3]| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l = dx.hypot(dy);
            [-dy / l, dx / l]
        };
        let seg: Vec<[f64; 2]> = p.windows(2).map(|w| normal(w[0], w[1])).collect();
        let last = seg.len();
        let [before, after] = beside.map_or([seg[0], seg[last - 1]], |b| {
            let [from, to] = b.map(|[u, v]| [u * m, -v * m, 0.0]);
            [normal(from, p[0]), normal(p[last], to)]
        });
        let left: Vec<[f64; 2]> = (0..=last)
            .map(|i| {
                let a = if i > 0 { seg[i - 1] } else { before };
                let b = if i < last { seg[i] } else { after };
                let (x, y) = (a[0] + b[0], a[1] + b[1]);
                let l = x.hypot(y);
                if l < 1e-6 {
                    return b;
                }
                // the miter: as long as it takes to keep the width, at most twice
                let cos = (x * b[0] + y * b[1]) / l;
                let k = 1.0 / cos.max(0.5);
                [x / l * k, y / l * k]
            })
            .collect();
        Some(Strip { points: p, seg, left, m })
    }

    /// The left of the way into it from its start (0) or its end (1).
    fn inward(&self, end: usize) -> [f64; 2] {
        if end == 0 { self.seg[0] } else { self.seg[self.seg.len() - 1].map(|c| -c) }
    }

    /// `off` metres to the left of its point `i` and `z` metres up, in tile units.
    fn at(&self, i: usize, off: f64, z: f64) -> [f64; 3] {
        let (p, left) = (self.points[i], self.left[i]);
        self.local([p[0] + left[0] * off, p[1] + left[1] * off, z])
    }

    fn local(&self, q: [f64; 3]) -> [f64; 3] {
        [q[0] / self.m, -q[1] / self.m, q[2]]
    }
}

impl Structures {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// The bytes it holds (for the tile cache's budget).
    pub fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice())
            + size_of_val(self.indices.as_slice())
            + self.decks.iter().map(|d| size_of_val(d.as_slice())).sum::<usize>()
            + self.standing.byte_size()
    }

    /// One quad `a b c d` (counter-clockwise seen from where `normal` points), its normal east,
    /// north, up.
    fn quad(&mut self, corners: [[f64; 3]; 4], normal: [f64; 3], color: [f32; 3]) {
        let base = self.vertices.len() as u32;
        let normal = normal.map(|n| n as f32);
        self.vertices.extend(corners.map(|p| StructureVertex { position: p.map(|c| c as f32), normal, color }));
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A raised path's structure on the flat map: `path` in tile units and metres up (a piece of
    /// [`BridgeParts::raised`]), `width` metres across, a railway's (edge beams) or a road's
    /// (parapets), `m` metres per tile unit ([`metres_per_unit`]).
    pub fn push(&mut self, path: &[[f64; 3]], width: f64, rail: bool, m: f64) {
        let path = path.iter().map(|&[u, v, h]| [u, v, if h.is_finite() { h.max(0.0) } else { 0.0 }]);
        let Some(s) = Strip::new(path, None, width, m).filter(|s| s.points.iter().any(|q| q[2] > 0.0)) else { return };
        let half = width / 2.0;
        self.metres_per_unit = m;
        self.decks.push(s.points.iter().enumerate().map(|(i, q)| [s.at(i, half, q[2]), s.at(i, -half, q[2])].map(|q| q.map(|c| c as f32))).collect());
        let (wall, _) = walls(rail);
        for i in 0..s.seg.len() {
            let h = [s.points[i][2], s.points[i + 1][2]];
            if h.iter().any(|&h| h > 0.0) {
                // (the walls along the edges grow out of the deck as it leaves the ground)
                self.deck(&s, i, [half; 2], rail, h.map(|h| (h - SLAB_M).max(0.0)), h.map(|h| h + wall.min(h)));
            }
        }
        self.piers(&s, half, 0.0, |_| 0.0);
    }

    /// A bridge's structure on the 3D terrain, its deck along `s`: a slab as thick and walls as high from end
    /// to end, on piers down to the `ground` (metres at a place in tile units) and on an abutment at an end
    /// that `meets` it, and closed at its ends but where it goes `on`: as a bridge, or (`false`) as the road.
    fn stand(&mut self, s: &Strip, width: f64, rail: bool, meets: [bool; 2], on: [Option<bool>; 2], ground: &dyn Fn([f64; 2]) -> f64) {
        // (a hair wider than the road and the slab's top, whose edges would show through the walls)
        let (half, (wall, thick), last) = (width / 2.0 + 0.02, walls(rail), s.seg.len());
        for i in 0..last {
            let h = [s.points[i][2], s.points[i + 1][2]];
            self.deck(s, i, [half, width / 2.0], rail, h.map(|h| h - SLAB_M), h.map(|h| h + wall));
        }
        // the ground under a block round a place, along a segment
        let foot = |c: [f64; 2], [nx, ny]: [f64; 2], a: f64, w: f64| {
            let corners = [(a, w), (a, -w), (-a, w), (-a, -w)].map(|(a, w)| s.local([c[0] + ny * a + nx * w, c[1] - nx * a + ny * w, 0.0]));
            corners.iter().map(|&[u, v, _]| ground([u, v])).fold(f64::INFINITY, f64::min)
        };
        for (i, seg, out, meets, on) in [(0, s.seg[0], -1.0, meets[0], on[0]), (last, s.seg[last - 1], 1.0, meets[1], on[1])] {
            let [x, y, h] = s.points[i];
            let ([nx, ny], inner) = (seg, half - thick);
            let faces = [(-half, half, h - SLAB_M, h - UNDER_PAINT_M), (inner, half, h - UNDER_PAINT_M, h + wall), (-half, -inner, h - UNDER_PAINT_M, h + wall)];
            // (the road has no walls)
            for &(right, left, low, high) in &faces[on.map_or(0, |bridge| if bridge { 3 } else { 1 })..] {
                let (a, b) = if out > 0.0 { (right, left) } else { (left, right) };
                self.quad([s.at(i, a, low), s.at(i, b, low), s.at(i, b, high), s.at(i, a, high)], [ny * out, -nx * out, 0.0], SIDE);
            }
            // (a hair inside the slab's faces, but right up to the road's end, and up into the slab)
            let (a, w, inside) = (PIER_LONG_M / 2.0, half - 0.05, if on.is_some() { 0.0 } else { 0.05 });
            let c = [x - ny * out * (a + inside), y + nx * out * (a + inside)];
            let low = foot(c, seg, a, w);
            if meets && low.is_finite() {
                self.block(s, c, seg, a, w, low - FOOT_M, h - SLAB_M / 2.0);
            }
        }
        self.piers(s, half, FOOT_M, |(c, seg)| foot(c, seg, PIER_LONG_M / 2.0, half * PIER_ACROSS));
    }

    /// A line `s` up to a bridge on the 3D terrain where it is over the `ground`: solid down to it, and closed at
    /// its ends but where it goes `on` ([`Self::stand`]): under the bridge's slab, and not at all.
    fn bank(&mut self, s: &Strip, width: f64, on: [Option<bool>; 2], ground: &dyn Fn([f64; 2]) -> f64) {
        let (half, last) = (width / 2.0, s.seg.len());
        // each point's top and foot, on its right and on its left
        let edges: Vec<[[f64; 3]; 4]> = (0..=last)
            .map(|i| {
                let [right, left] = [-half, half].map(|off| {
                    let [u, v, top] = s.at(i, off, s.points[i][2]);
                    [[u, v, top], [u, v, ground([u, v]).min(top) - FOOT_M]]
                });
                [right[0], right[1], left[0], left[1]]
            })
            .collect();
        for (w, &[nx, ny]) in edges.windows(2).zip(&s.seg) {
            let ([ra, rb, la, lb], [rc, rd, lc, ld]) = (w[0], w[1]);
            self.quad([ra, rc, lc, la].map(|[u, v, top]| [u, v, top - UNDER_PAINT_M]), [0.0, 0.0, 1.0], TOP);
            self.quad([lb, la, lc, ld], [nx, ny, 0.0], SIDE);
            self.quad([rd, rc, ra, rb], [-nx, -ny, 0.0], SIDE);
        }
        for ([rt, rf, lt, lf], [nx, ny], out, on) in [(edges[0], s.seg[0], -1.0, on[0]), (edges[last], s.seg[last - 1], 1.0, on[1])] {
            // (nor where it comes down to the ground)
            let down = [(rt, rf), (lt, lf)].iter().all(|(top, foot)| top[2] - foot[2] < FOOT_M + 2.0 * CLEAR_M);
            if on.map_or(down, |bridge| !bridge) {
                continue;
            }
            let under = if on.is_some() { SLAB_M } else { UNDER_PAINT_M };
            let [rt, lt] = [(rt, rf), (lt, lf)].map(|([u, v, top], foot)| [u, v, (top - under).max(foot[2])]);
            self.quad(if out > 0.0 { [rf, lf, lt, rt] } else { [lf, rf, rt, lt] }, [ny * out, -nx * out, 0.0], SIDE);
        }
    }

    /// The deck over segment `i` of `s`, `half` its width either side and its slab's top `top_half`: its slab
    /// from its surface down to `low` and its walls up to `high`, metres where the segment starts and ends.
    fn deck(&mut self, s: &Strip, i: usize, [half, top_half]: [f64; 2], rail: bool, low: [f64; 2], high: [f64; 2]) {
        let j = i + 1;
        let at = |i: usize, off: f64, z: f64| s.at(i, off, z);
        let [nx, ny] = s.seg[i];
        let (top_i, top_j) = (s.points[i][2] - UNDER_PAINT_M, s.points[j][2] - UNDER_PAINT_M);
        let ([bot_i, bot_j], [wall_i, wall_j]) = (low, high);
        // the deck's top (under the paint), for the depth of what passes under it
        self.quad([at(i, -top_half, top_i), at(j, -top_half, top_j), at(j, top_half, top_j), at(i, top_half, top_i)], [0.0, 0.0, 1.0], TOP);
        // the outer faces, from the slab's bottom to the wall's top
        self.quad([at(i, half, bot_i), at(i, half, wall_i), at(j, half, wall_j), at(j, half, bot_j)], [nx, ny, 0.0], SIDE);
        self.quad([at(j, -half, bot_j), at(j, -half, wall_j), at(i, -half, wall_i), at(i, -half, bot_i)], [-nx, -ny, 0.0], SIDE);
        // the underside
        self.quad([at(i, half, bot_i), at(j, half, bot_j), at(j, -half, bot_j), at(i, -half, bot_i)], [0.0, 0.0, -1.0], UNDERSIDE);
        // the walls' inner faces and tops
        let inner = half - walls(rail).1;
        self.quad([at(j, inner, top_j), at(j, inner, wall_j), at(i, inner, wall_i), at(i, inner, top_i)], [-nx, -ny, 0.0], PARAPET);
        self.quad([at(i, -inner, top_i), at(i, -inner, wall_i), at(j, -inner, wall_j), at(j, -inner, top_j)], [nx, ny, 0.0], PARAPET);
        self.quad([at(i, inner, wall_i), at(i, half, wall_i), at(j, half, wall_j), at(j, inner, wall_j)], [0.0, 0.0, 1.0], PARAPET);
        self.quad([at(i, -half, wall_i), at(i, -inner, wall_i), at(j, -inner, wall_j), at(j, -half, wall_j)], [0.0, 0.0, 1.0], PARAPET);
    }

    /// Piers under a long span: evenly along the stretches where the slab's bottom is well up over the
    /// `ground` (metres, at a place and along a segment there), `deep` into it.
    fn piers(&mut self, s: &Strip, half: f64, deep: f64, ground: impl Fn(([f64; 2], [f64; 2])) -> f64) {
        let (p, seg) = (&s.points, &s.seg);
        let mut along = vec![0.0];
        for w in p.windows(2) {
            along.push(along[along.len() - 1] + (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]));
        }
        let total = along[along.len() - 1];
        if total < PIER_SPACING_M * 1.5 {
            return;
        }
        let count = (total / PIER_SPACING_M).round().max(1.0) as usize;
        let step = total / count as f64;
        let mut i = 0;
        for k in 1..count {
            let d = step * k as f64;
            while i + 2 < along.len() && along[i + 1] < d {
                i += 1;
            }
            let t = ((d - along[i]) / (along[i + 1] - along[i]).max(1e-9)).clamp(0.0, 1.0);
            let h = p[i][2] + (p[i + 1][2] - p[i][2]) * t;
            let c = [p[i][0] + (p[i + 1][0] - p[i][0]) * t, p[i][1] + (p[i + 1][1] - p[i][1]) * t];
            let low = ground((c, seg[i]));
            if h - low >= PIER_MIN_M + SLAB_M {
                self.block(s, c, seg[i], PIER_LONG_M / 2.0, half * PIER_ACROSS, low - deep, h - SLAB_M);
            }
        }
    }

    /// A block round the place `c` along a segment whose left is `[nx, ny]`: `a` metres along it either way
    /// and `w` across, from `low` up to `top`.
    #[allow(clippy::too_many_arguments)]
    fn block(&mut self, s: &Strip, c: [f64; 2], [nx, ny]: [f64; 2], a: f64, w: f64, low: f64, top: f64) {
        let (ax, ay) = (ny, -nx);
        let corner = |da: f64, dw: f64, z: f64| s.local([c[0] + ax * da + nx * dw, c[1] + ay * da + ny * dw, z]);
        for (da, dw, n) in [(a, 0.0, [ax, ay]), (-a, 0.0, [-ax, -ay]), (0.0, w, [nx, ny]), (0.0, -w, [-nx, -ny])] {
            // the face at `da` along or `dw` across, its two corners either side
            let (e0, e1) = if da != 0.0 { ((da, -w * da.signum()), (da, w * da.signum())) } else { ((a * dw.signum(), dw), (-a * dw.signum(), dw)) };
            self.quad([corner(e0.0, e0.1, low), corner(e1.0, e1.1, low), corner(e1.0, e1.1, top), corner(e0.0, e0.1, top)], [n[0], n[1], 0.0], PIER);
        }
    }
}

/// How high and how thick the walls along a bridge's edges are, metres.
fn walls(rail: bool) -> (f64, f64) {
    if rail { (RAIL_EDGE_M, RAIL_EDGE_THICK_M) } else { (PARAPET_M, PARAPET_THICK_M) }
}


// --- on the track ------------------------------------------------------------

/// A place, `[lon, lat]`.
pub type LonLat = [f64; 2];

/// Where a place on the track is: in a tunnel, or this high (metres); on the ground, neither.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub tunnel: bool,
    pub height: f64,
}

/// On the ground.
pub const GROUND: Level = Level { tunnel: false, height: 0.0 };

const M_PER_DEGREE: f64 = 111_320.0;
/// Turned more than this from a structure's line, a way crosses it rather than runs along it,
/// degrees.
const ALONG_DEG: f64 = 30.0;
/// [`level_at`]'s reach from a structure's line, metres (`within = 4`).
pub const LEVEL_WITHIN_M: f64 = 4.0;

/// A structure as [`level_at`] reads it, good for as long as the structures it was measured with.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    tunnel: bool,
    /// `[west, south, east, north]`.
    bbox: [f64; 4],
    /// Its line, `[lon, lat, metres along it]`.
    line: Vec<[f64; 3]>,
    /// A bridge's reach among the other bridges it joins ([`reaches`]).
    reach: Reach,
}

/// `structures` measured, the bridges joined where they share an end.
pub fn measure_all(structures: &[Structure]) -> Vec<Measured> {
    let mut measured: Vec<Measured> = structures.iter().map(measure).collect();
    let bridges: Vec<usize> = (0..measured.len()).filter(|&i| !structures[i].tunnel && structures[i].line.len() >= 2).collect();
    let key = |p: &LonLat| (p[0].to_bits(), p[1].to_bits());
    let lengths: Vec<f64> = bridges.iter().map(|&i| measured[i].line[measured[i].line.len() - 1][2]).collect();
    let ends: Vec<[(u64, u64); 2]> = bridges.iter().map(|&i| [key(&structures[i].line[0]), key(&structures[i].line[structures[i].line.len() - 1])]).collect();
    let reach = reaches(&lengths, &ends, |b, k| !structures[bridges[b]].joined[k]);
    for (b, &i) in bridges.iter().enumerate() {
        measured[i].reach = reach[b];
    }
    measured
}

fn measure(s: &Structure) -> Measured {
    let mut bbox = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut line: Vec<[f64; 3]> = Vec::with_capacity(s.line.len());
    for &[lon, lat] in &s.line {
        bbox[0] = js_min(bbox[0], lon);
        bbox[1] = js_min(bbox[1], lat);
        bbox[2] = js_max(bbox[2], lon);
        bbox[3] = js_max(bbox[3], lat);
        let along = line.last().map_or(0.0, |&[plon, plat, along]| {
            along + js_hypot2((lon - plon) * ((lat * PI) / 180.0).cos(), lat - plat) * M_PER_DEGREE
        });
        line.push([lon, lat, along]);
    }
    Measured { tunnel: s.tunnel, bbox, line, reach: Reach { ends: [0.0; 2], span: 0.0 } }
}

/// The level at `p` going `heading` (degrees; `None`: either way): that of the bridge or tunnel
/// whose line is nearest, within 4 m and running the same way (not one it passes under or over);
/// else the ground.
pub fn level_at(p: LonLat, heading: Option<f64>, structures: &[Measured]) -> Level {
    if structures.is_empty() {
        return GROUND;
    }
    level_among(p, heading, structures, LEVEL_WITHIN_M)
}

fn level_among(p: LonLat, heading: Option<f64>, structures: &[Measured], within: f64) -> Level {
    let k = ((p[1] * PI) / 180.0).cos();
    let pad = within / M_PER_DEGREE;
    let mut best = f64::INFINITY;
    let mut level = GROUND;
    for Measured { tunnel, bbox, line, reach } in structures {
        if p[0] < bbox[0] - pad / k || p[0] > bbox[2] + pad / k || p[1] < bbox[1] - pad || p[1] > bbox[3] + pad {
            continue;
        }
        for i in 1..line.len() {
            let (ax, ay) = ((line[i - 1][0] - p[0]) * k * M_PER_DEGREE, (line[i - 1][1] - p[1]) * M_PER_DEGREE);
            let (dx, dy) = ((line[i][0] - line[i - 1][0]) * k * M_PER_DEGREE, (line[i][1] - line[i - 1][1]) * M_PER_DEGREE);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { clamp01(-(ax * dx + ay * dy) / len2) } else { 0.0 };
            let d = js_hypot2(ax + dx * t, ay + dy * t);
            if d > within || d >= best {
                continue;
            }
            if let Some(heading) = heading
                && len2 > 1.0
            {
                let turn = ((((heading - (dx.atan2(dy) * 180.0) / PI) % 180.0) + 180.0).abs()) % 180.0;
                if js_min(turn, 180.0 - turn) > ALONG_DEG {
                    continue;
                }
            }
            best = d;
            level = if *tunnel {
                Level { tunnel: true, height: 0.0 }
            } else {
                Level { tunnel: false, height: reach.height(line[i - 1][2] + len2.sqrt() * t, line[line.len() - 1][2], RAIL_DECK_M) }
            };
        }
    }
    level
}

/// The course from one place to another, degrees from north (flat: fine over a few km).
fn course_of(a: LonLat, b: LonLat) -> f64 {
    ((b[0] - a[0]) * ((a[1] * PI) / 180.0).cos()).atan2(b[1] - a[1]) * 180.0 / PI
}

/// How high vertex `i` of `line` stands on the track, metres, exactly as [`on_structures`] lays it:
/// up on a bridge's deck, else (on the ground or in a tunnel) 0.
pub fn height_on(line: &[LonLat], i: usize, structures: &[Structure]) -> f64 {
    if structures.is_empty() || line.len() < 2 || i >= line.len() {
        return 0.0;
    }
    // on_structures reaches a vertex along the segment before it (the first along its own)
    let course = if i == 0 { course_of(line[0], line[1]) } else { course_of(line[i - 1], line[i]) };
    let level = level_among(line[i], Some(course), &measure_all(structures), LEVEL_WITHIN_M);
    if level.tunnel { 0.0 } else { level.height }
}

/// A stretch of a line on the track, in a tunnel or not ([`on_structures`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub tunnel: bool,
    /// `[lon, lat, metres up]`.
    pub path: Vec<[f64; 3]>,
}

/// A line on the track as it lies: cut where it goes into or out of a tunnel, and up on the
/// bridges along it.
pub fn on_structures(line: &[LonLat], structures: &[Structure]) -> Vec<Run> {
    if structures.is_empty() || line.len() < 2 {
        return vec![Run { tunnel: false, path: line.iter().map(|&[lon, lat]| [lon, lat, 0.0]).collect() }];
    }
    let measured = measure_all(structures);
    let mut out: Vec<Run> = Vec::new();
    let bridges: Vec<[f64; 4]> = measured.iter().filter(|m| !m.tunnel).map(|m| m.bbox).collect();
    let pad = 10.0 / M_PER_DEGREE;
    for i in 1..line.len() {
        let (a, b) = (line[i - 1], line[i]);
        let course = course_of(a, b);
        // in pieces where it may be on a bridge, so it can rise along it
        let near_bridge = bridges.iter().any(|bbox| {
            js_max(a[0], b[0]) >= bbox[0] - pad * 2.0
                && js_min(a[0], b[0]) <= bbox[2] + pad * 2.0
                && js_max(a[1], b[1]) >= bbox[1] - pad
                && js_min(a[1], b[1]) <= bbox[3] + pad
        });
        let metres = js_hypot2((b[0] - a[0]) * ((a[1] * PI) / 180.0).cos(), b[1] - a[1]) * M_PER_DEGREE;
        let pieces = if near_bridge { js_max(1.0, (metres / PIECE_M).ceil()) } else { 1.0 };
        // `for (k = 0; k < pieces; k++)`
        let count = if pieces.is_finite() { pieces as usize } else { 0 };
        let at = |t: f64| -> LonLat { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] };
        for k in 0..count {
            let k = k as f64;
            let (from, to) = (at(k / pieces), at((k + 1.0) / pieces));
            let tunnel = level_among(at((k + 0.5) / pieces), Some(course), &measured, LEVEL_WITHIN_M).tunnel;
            let point = |q: LonLat| [q[0], q[1], level_among(q, Some(course), &measured, LEVEL_WITHIN_M).height];
            match out.last_mut() {
                Some(last) if last.tunnel == tunnel => last.path.push(point(to)),
                _ => out.push(Run { tunnel, path: vec![point(from), point(to)] }),
            }
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;
    use rustradar_core::assert_close;
    use serde_json::json;

    /// East along 60°N: a degree of longitude is about 55.66 km.
    const DEG_PER_M: f64 = 1.0 / 55_660.0;

    fn at(m: f64) -> LonLat {
        at_north(m, 0.0)
    }

    fn at_north(m: f64, north: f64) -> LonLat {
        [18.0 + m * DEG_PER_M, 60.0 + north / 111_320.0]
    }

    fn structure(tunnel: bool, from: f64, to: f64, joined: [bool; 2]) -> Structure {
        Structure { tunnel, line: vec![at(from), at(to)], joined }
    }

    fn level_at(p: LonLat, heading: Option<f64>, structures: &[Structure]) -> Level {
        super::level_at(p, heading, &measure_all(structures))
    }

    /// A 300 m bridge from 1000 m east, and a tunnel from 2000 m to 2500 m.
    fn level_structures() -> [Structure; 2] {
        [structure(false, 1000.0, 1300.0, [false, false]), structure(true, 2000.0, 2500.0, [false, false])]
    }

    #[test]
    fn a_ramp_climbs_at_the_grade_and_meets_the_ground() {
        let full = RAIL_DECK_M / GRADE;
        // a long bridge: on the ground at its ends, up to its deck past its ramps
        assert_eq!(rise(0.0, 400.0, RAIL_DECK_M, [false, false]), 0.0);
        assert_eq!(rise(400.0, 400.0, RAIL_DECK_M, [false, false]), 0.0);
        assert_eq!(rise(full, 400.0, RAIL_DECK_M, [false, false]), RAIL_DECK_M);
        assert_eq!(rise(200.0, 400.0, RAIL_DECK_M, [false, false]), RAIL_DECK_M);
        assert_close!(rise(full / 2.0, 400.0, RAIL_DECK_M, [false, false]), RAIL_DECK_M / 2.0, 9);
        // never steeper than the smoothstep's 1.5 times the grade
        for total in [20.0, 60.0, 150.0, 400.0] {
            let mut last = 0.0;
            for k in 1..=200 {
                let d = total * f64::from(k) / 200.0;
                let h = rise(d, total, RAIL_DECK_M, [false, false]);
                assert!((h - last).abs() <= GRADE * 1.5 * total / 200.0 + 1e-9, "{total} m at {d}");
                last = h;
            }
        }
        // a short bridge climbs only as far as its ramps allow
        assert_close!(rise(10.0, 20.0, RAIL_DECK_M, [false, false]), 20.0 * RAMP_SHARE * GRADE, 9);
        // an end where it goes on is up at its deck; both: the deck all along
        assert_eq!(rise(0.0, 200.0, RAIL_DECK_M, [true, false]), RAIL_DECK_M);
        assert_eq!(rise(200.0, 200.0, RAIL_DECK_M, [true, false]), 0.0);
        assert_eq!(rise(7.0, 20.0, RAIL_DECK_M, [true, true]), RAIL_DECK_M);
        // a deck that cannot be read is on the ground
        assert_eq!(rise(100.0, 400.0, f64::NAN, [false, false]), 0.0);
        assert_eq!(rise(100.0, 400.0, 0.0, [true, true]), 0.0);
    }

    /// Pieces that share an end are one bridge: no step where they meet, however short each is.
    #[test]
    fn pieces_that_meet_rise_as_one_bridge() {
        // 20 m, 160 m and 20 m in a row: as one 200 m bridge
        let lengths = [20.0, 160.0, 20.0];
        let r = reaches(&lengths, &[[0, 1], [1, 2], [2, 3]], |_, _| true);
        let whole = |d: f64| rise(d, 200.0, RAIL_DECK_M, [false, false]);
        for (piece, start) in [(0, 0.0), (1, 20.0), (2, 180.0)] {
            for d in [0.0, 5.0, lengths[piece]] {
                assert_close!(r[piece].height(d, lengths[piece], RAIL_DECK_M), whole(start + d), 9);
            }
        }
        // a fork on the deck: the branch is as high as the deck where it leaves it
        let r = reaches(&[100.0, 100.0, 30.0], &[[0, 1], [1, 2], [1, 3]], |_, _| true);
        assert_close!(r[2].height(0.0, 30.0, RAIL_DECK_M), r[0].height(100.0, 100.0, RAIL_DECK_M), 9);
        // no end on the ground: the deck all along
        let r = reaches(&[10.0], &[[0, 1]], |_, _| false);
        assert_eq!(r[0].height(5.0, 10.0, RAIL_DECK_M), RAIL_DECK_M);
    }

    #[test]
    fn on_the_ground_off_them() {
        assert_eq!(level_at(at(500.0), Some(90.0), &level_structures()), Level { tunnel: false, height: 0.0 });
    }

    #[test]
    fn up_on_a_bridge_as_its_deck_rises() {
        let structures = level_structures();
        for m in [1000.0, 1010.0, 1040.0, 1100.0, 1150.0, 1290.0, 1300.0] {
            let want = rise(m - 1000.0, 300.0, RAIL_DECK_M, [false, false]);
            assert_close!(level_at(at(m), Some(90.0), &structures).height, want, 6);
        }
        assert_close!(level_at(at(1150.0), Some(270.0), &structures).height, RAIL_DECK_M, 6);
        assert_close!(level_at(at(1000.0), Some(90.0), &structures).height, 0.0, 6);
    }

    #[test]
    fn an_end_where_the_bridge_goes_on_stays_up() {
        let cut = Structure { joined: [true, false], ..level_structures()[0].clone() };
        assert_close!(level_at(at(1000.0), Some(90.0), &[cut]).height, RAIL_DECK_M, 5);
    }

    #[test]
    fn in_a_tunnel() {
        assert!(level_at(at(2200.0), Some(90.0), &level_structures()).tunnel);
    }

    #[test]
    fn not_a_bridge_it_passes_under_nor_a_track_beside_it() {
        let structures = level_structures();
        assert_eq!(level_at(at(1100.0), Some(0.0), &structures).height, 0.0);
        assert_eq!(level_at(at_north(1100.0, 4.5), Some(90.0), &structures).height, 0.0);
    }

    fn track_structures() -> [Structure; 2] {
        [structure(false, 100.0, 300.0, [false, false]), structure(true, 400.0, 500.0, [false, false])]
    }

    #[test]
    fn cut_where_it_goes_into_and_out_of_a_tunnel() {
        let runs = on_structures(&[at(0.0), at(600.0)], &track_structures());
        assert_eq!(runs.iter().map(|r| r.tunnel).collect::<Vec<_>>(), [false, true, false]);
        let metres = |lon: f64| (lon - 18.0) / DEG_PER_M;
        assert_close!(metres(runs[1].path[0][0]), 400.0, -1);
        assert_close!(metres(runs[1].path[runs[1].path.len() - 1][0]), 500.0, -1);
    }

    #[test]
    fn a_line_along_a_bridge_follows_the_same_deck() {
        let runs = on_structures(&[at(0.0), at(600.0)], &track_structures());
        let metres = |p: &[f64; 3]| (p[0] - 18.0) / DEG_PER_M;
        for p in &runs[0].path {
            let m = metres(p);
            let want = if (100.0..=300.0).contains(&m) { rise(m - 100.0, 200.0, RAIL_DECK_M, [false, false]) } else { 0.0 };
            assert_close!(p[2], want, 6);
        }
        let top = runs[0].path.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, js_max);
        assert!(top > RAIL_DECK_M * 0.9 && top <= RAIL_DECK_M, "{top}");
    }

    #[test]
    fn nothing_to_cut_without_structures() {
        let [a, b] = [at(0.0), at(500.0)];
        assert_eq!(on_structures(&[a, b], &[]), [Run { tunnel: false, path: vec![[a[0], a[1], 0.0], [b[0], b[1], 0.0]] }]);
    }

    const TILE: TileIndex = TileIndex { x: 2251, y: 1185, z: 12 };

    fn lines(paths: &[(&[f64], Value)]) -> Lines {
        let mut l = Lines { kind: "LineString".into(), size: 2, path_indices: vec![0], ..Lines::default() };
        for (i, (points, props)) in paths.iter().enumerate() {
            l.positions.extend_from_slice(points);
            let n = points.len() / 2;
            l.feature_ids.extend(std::iter::repeat_n(i as u32, n));
            l.global_feature_ids.extend(std::iter::repeat_n(i as u32, n));
            l.path_indices.push((l.positions.len() / 2) as u32);
            l.properties.push(props.as_object().unwrap().clone());
        }
        l
    }

    fn heights(l: &Lines) -> Vec<Vec<f64>> {
        l.path_indices.windows(2).map(|w| (w[0] as usize..w[1] as usize).map(|i| l.positions[i * 3 + 2]).collect()).collect()
    }

    #[test]
    fn a_tiles_bridges_rise_and_the_rest_stays_on_the_ground() {
        let m = tile_metres(TILE);
        let x = |metres: f64| 0.3 + metres / m;
        let l = lines(&[
            (&[0.1, 0.1, 0.2, 0.15], json!({ "class": "minor" })),
            // a 400 m road bridge a level up
            (&[x(0.0), 0.5, x(400.0), 0.5], json!({ "brunnel": "bridge", "class": "minor", "layer": 2 })),
            // a rail bridge in two pieces that meet: up where they meet
            (&[x(0.0), 0.6, x(150.0), 0.6], json!({ "brunnel": "bridge", "class": "rail" })),
            (&[x(150.0), 0.6, x(300.0), 0.6], json!({ "brunnel": "bridge", "class": "rail" })),
            // one the tile's edge cuts, and one whose deck cannot be read
            (&[0.9995, 0.7, 0.98, 0.7], json!({ "brunnel": "bridge", "class": "rail" })),
            (&[0.1, 0.9, 0.2, 0.9], json!({ "brunnel": "bridge", "layer": "x" })),
        ]);
        let parts = bridge_parts(&l, TILE, &omt_deck).unwrap();
        assert_eq!(parts.ground.positions, [0.1, 0.1, 0.2, 0.15, 0.1, 0.9, 0.2, 0.9]);
        let h = heights(&parts.raised);
        assert_eq!(h.len(), 4);
        // pieces of at most 6 m, on the ground at the ends, 12 m up in the middle
        assert_eq!(h[0].len(), (400.0 / PIECE_M).ceil() as usize + 1);
        assert_eq!((h[0][0], *h[0].last().unwrap()), (0.0, 0.0));
        assert_close!(h[0][h[0].len() / 2], 12.0, 6);
        // the two halves meet up at the deck, no step
        assert_eq!((h[1][0], *h[1].last().unwrap()), (0.0, RAIL_DECK_M));
        assert_eq!((h[2][0], *h[2].last().unwrap()), (RAIL_DECK_M, 0.0));
        // up at the tile's edge
        assert_eq!(h[3][0], RAIL_DECK_M);
        // nothing to raise: none
        assert_eq!(bridge_parts(&lines(&[(&[0.1, 0.1, 0.2, 0.15], json!({ "class": "minor" }))]), TILE, &omt_deck), None);
    }

    /// A tile's bridges from one line of it to the next, metres east of 0.3 across it: each its start,
    /// its end and its tags; and how high each raised path stands on `ground` (metres at metres east),
    /// where it starts, half way, and where it ends.
    fn standing(paths: &[([f64; 2], Value)], ground: impl Fn(f64) -> f64) -> Vec<[f64; 3]> {
        let m = tile_metres(TILE);
        let paths: Vec<([f64; 4], Value)> = paths.iter().map(|([a, b], p)| ([0.3 + a / m, 0.5, 0.3 + b / m, 0.5], p.clone())).collect();
        let l = lines(&paths.iter().map(|(p, v)| (p.as_slice(), v.clone())).collect::<Vec<_>>());
        let parts = bridge_parts(&l, TILE, &omt_deck).unwrap();
        let decks = parts.spans.on(|[u, _]| ground((u - 0.3) * m));
        parts.raised.path_indices.windows(2).zip(&parts.pieces).map(|(w, &p)| {
            let along = &parts.along[w[0] as usize..w[1] as usize];
            [0.0, along[along.len() - 1] / 2.0, along[along.len() - 1]].map(|d| decks[p].height(d))
        }).collect()
    }

    fn close(got: &[[f64; 3]], want: &[[f64; 3]]) {
        assert_eq!(got.len(), want.len());
        assert!(got.iter().flatten().zip(want.iter().flatten()).all(|(g, w)| (g - w).abs() < 0.01), "{got:?} for {want:?}");
    }

    /// A 40 m bridge over a cutting 6 m deep: level all along. With its rise put on the ground right
    /// under it, it was down in the cutting.
    #[test]
    fn a_bridge_over_a_cutting_is_level() {
        let bridge = json!({ "brunnel": "bridge", "class": "minor" });
        let cutting = |d: f64| if (2.0..38.0).contains(&d) { 20.0 - 6.0 } else { 20.0 };
        let folded = [0.0, 10.0, 20.0, 30.0, 40.0].map(|d| ((cutting(d) + rise(d, 40.0, DECK_M, [false; 2]) - 20.0) * 10.0).round() / 10.0);
        assert_eq!(folded, [0.0, -5.1, -4.7, -5.1, 0.0]);
        close(&standing(&[([0.0, 40.0], bridge.clone())], cutting), &[[20.0; 3]]);
        // half as deep it has half its rise on the line; from a bank to a lower one it slopes
        let top = rise(20.0, 40.0, DECK_M, [false; 2]);
        close(&standing(&[([0.0, 40.0], bridge.clone())], |d| if (2.0..38.0).contains(&d) { -3.0 } else { 0.0 }), &[[0.0, top / 2.0, 0.0]]);
        close(&standing(&[([0.0, 40.0], bridge)], |d| if d < 1.0 { 10.0 } else if d > 39.0 { 8.0 } else { 0.0 }), &[[10.0, 9.0, 8.0]]);
    }

    /// Two pieces of a bridge meet in mid-air on the line from its start to its end, and a stair that
    /// ends there does not pull them down; a road that goes on from there on the ground does.
    #[test]
    fn pieces_joined_over_a_valley_are_one_straight_line() {
        let (bridge, path) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "path" }));
        let valley = |d: f64| if d < 1.0 { 30.0 } else if d > 99.0 { 20.0 } else { 0.0 };
        let two = [([0.0, 40.0], bridge.clone()), ([40.0, 100.0], bridge.clone())];
        let want = [[30.0, 28.0, 26.0], [26.0, 23.0, 20.0]];
        close(&standing(&two, valley), &want);
        close(&standing(&[&two[..], &[([40.0, 35.0], path.clone())]].concat(), valley), &want);
        // (one piece alone ends there, as the road on the ground goes on)
        close(&standing(&[([0.0, 40.0], bridge.clone()), ([40.0, 100.0], path)], |d| if d < 1.0 { 30.0 } else { 0.0 }), &[[30.0, 15.0, 0.0]]);
    }

    /// On level ground every deck is as high over it as off the 3D terrain.
    #[test]
    fn on_level_ground_the_decks_are_as_on_the_flat_map() {
        let m = tile_metres(TILE);
        let x = |metres: f64| 0.3 + metres / m;
        let bridge = |layer: u32| json!({ "brunnel": "bridge", "class": "minor", "layer": layer });
        let l = lines(&[
            (&[x(0.0), 0.5, x(400.0), 0.5], bridge(2)),
            (&[x(0.0), 0.6, x(150.0), 0.6], bridge(1)),
            (&[x(150.0), 0.6, x(300.0), 0.6], bridge(1)),
            (&[x(150.0), 0.6, x(190.0), 0.65], bridge(1)),
            // cut by the tile's edge, where its lines are: up there
            (&[1.0 + 64.0 / 4096.0, 0.7, 0.98, 0.7], bridge(1)),
        ]);
        let parts = bridge_parts(&l, TILE, &omt_deck).unwrap();
        let decks = parts.spans.on(|_| 0.0);
        let high = parts.spans.on(|_| 45.0);
        for (w, &p) in parts.raised.path_indices.windows(2).zip(&parts.pieces) {
            for i in w[0] as usize..w[1] as usize {
                let flat = parts.raised.positions[3 * i + 2];
                assert_eq!(decks[p].height(parts.along[i]), flat);
                assert_close!(high[p].height(parts.along[i]), 45.0 + flat, 6);
            }
        }
        // one that ends between the tile's edge and where its lines are cut is on the ground there
        let l = lines(&[(&[1.0 + MARGIN / 2.0, 0.7, 0.98, 0.7], bridge(1))]);
        let parts = bridge_parts(&l, TILE, &omt_deck).unwrap();
        assert_eq!((parts.raised.positions[2], parts.spans.on(|_| 0.0)[0].height(0.0)), (DECK_M, 0.0));
    }

    /// However many pieces a bridge is in, it is straight, and a branch off it starts where it is.
    #[test]
    fn a_long_row_of_pieces_is_straight() {
        let place = |k: usize| [10.0 * k as f64, 0.0];
        let row: Vec<[[f64; 2]; 2]> = (0..500).map(|k| [place(k), place(k + 1)]).collect();
        let pieces: Vec<(&[[f64; 2]], f64)> = row.iter().map(|l| (l.as_slice(), DECK_M)).collect();
        let decks = Spans::new(&pieces, &[], 1.0, |_| false).on(|[x, _]| if x == 0.0 { 100.0 } else if x == 5000.0 { 50.0 } else { 0.0 });
        assert!(decks.iter().enumerate().all(|(k, s)| (s.height(5.0) - (100.0 - 0.1 * k as f64 - 0.05)).abs() < 1e-6));
        // three arms of 10, 20 and 40 m: where they meet, (0/10 + 0/20 + 35/40) / (1/10 + 1/20 + 1/40) = 5 m
        let arms = [[[0.0, 0.0], [10.0, 0.0]], [[0.0, 0.0], [0.0, 20.0]], [[0.0, 0.0], [-40.0, 0.0]]];
        let arms: Vec<(&[[f64; 2]], f64)> = arms.iter().map(|l| (l.as_slice(), DECK_M)).collect();
        let ground = |p: [f64; 2]| if p == [-40.0, 0.0] { 35.0 } else if p == [10.0, 0.0] || p == [0.0, 20.0] { 0.0 } else { -50.0 };
        let decks = Spans::new(&arms, &[], 1.0, |_| false).on(ground);
        for (s, end) in decks.iter().zip([[5.0, 0.0], [5.0, 0.0], [5.0, 35.0]]) {
            assert_close!(s.height(0.0), end[0], 6);
            assert_close!(s.height(s.metres), end[1], 6);
        }
    }

    /// The road's last 20 m lead up to a bridge whose mapped ends lie where the ground already falls away:
    /// it is as high as the road is there, and there is no step. A road that comes down to it does not
    /// lift it, a few metres of road between two bridges are part of them, and none leads up out of a tunnel.
    #[test]
    fn the_last_metres_of_the_road_lead_up_to_the_bridge() {
        let m = tile_metres(TILE);
        let parts = |paths: &[([f64; 2], Value)]| {
            let paths: Vec<([f64; 4], Value)> = paths.iter().map(|([a, b], p)| ([0.3 + a / m, 0.5, 0.3 + b / m, 0.5], p.clone())).collect();
            bridge_parts(&lines(&paths.iter().map(|(p, v)| (p.as_slice(), v.clone())).collect::<Vec<_>>()), TILE, &omt_deck).unwrap()
        };
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let on = |parts: &BridgeParts, ground: &dyn Fn(f64) -> f64| parts.spans.on(|[u, _]| ground(((u - 0.3) * m * 100.0).round() / 100.0));
        let ends = |s: &Span| [0.0, s.metres / 2.0, s.metres].map(|d| s.height(d));
        // (metres out from the nearer end of a 40 m bridge)
        let out = |d: f64| f64::max(-d, d - 40.0);
        let whole = parts(&[([-90.0, 0.0], road.clone()), ([0.0, 40.0], bridge.clone()), ([40.0, 130.0], road.clone())]);
        assert_eq!(whole.spans.approaches, [Approach { line: 0, back: true }, Approach { line: 1, back: false }]);
        assert!(whole.spans.pieces[1..].iter().all(|p| (p.metres - APPROACH_M).abs() < 1e-6));
        let bank = |d: f64| if out(d) < 0.0 { 10.0 } else { 25.0 + out(d).min(10.0) / 2.0 };
        close(&on(&whole, &bank).iter().map(ends).collect::<Vec<_>>(), &[[30.0; 3]; 3]);
        close(&on(&whole, &|d| if out(d) < 0.0 { 10.0 } else { 25.0 + out(d) / 4.0 }).iter().map(ends).collect::<Vec<_>>(), &[[25.0; 3], [25.0, 27.5, 30.0], [25.0, 27.5, 30.0]]);
        let two = parts(&[([0.0, 40.0], bridge.clone()), ([40.0, 60.0], road.clone()), ([60.0, 100.0], bridge.clone())]);
        close(&on(&two, &|d| if (1.0..99.0).contains(&d) { 0.0 } else { 30.0 }).iter().map(ends).collect::<Vec<_>>(), &[[30.0; 3]; 3]);
        let tunnel = json!({ "class": "minor", "brunnel": "tunnel" });
        assert!(parts(&[([-90.0, 0.0], tunnel), ([0.0, 40.0], bridge)]).spans.approaches.is_empty());
    }

    /// The E6 over the railway at Burlöv, as measured there: 40 m of land between two bridges hold the ends of
    /// both up, higher than the line over them, and so does the road before the first one, highest 5.6 m out.
    #[test]
    fn the_land_between_two_bridges_and_just_before_one_holds_them_up() {
        let m = tile_metres(TILE);
        // metres along and up; the bridges are from −16 m to 0 and from 40 m to 140 m
        let measured = [
            (-56.0, 13.16), (-36.0, 12.87), (-33.0, 12.91), (-27.0, 13.17), (-21.6, 13.19), (-16.0, 12.15), (-15.0, 5.0), (-1.0, 5.0),
            (0.0, 8.98), (6.0, 13.26), (12.0, 13.17), (18.0, 13.23), (24.0, 13.24), (30.0, 13.3), (35.0, 13.3), (40.0, 12.3), (41.0, 5.0), (139.0, 5.0), (140.0, 13.98), (240.0, 13.98),
        ];
        let ground = |d: f64| {
            let k = measured.partition_point(|p| p.0 < d - 1e-6).clamp(1, measured.len() - 1);
            let ((a, from), (b, to)) = (measured[k - 1], measured[k]);
            from + (to - from) * ((d - a) / (b - a)).clamp(0.0, 1.0)
        };
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let paths = [(-106.0, -16.0, &road), (-16.0, 0.0, &bridge), (0.0, 40.0, &road), (40.0, 140.0, &bridge), (140.0, 240.0, &road)].map(|(a, b, p)| ([0.3 + a / m, 0.5, 0.3 + b / m, 0.5], p.clone()));
        let parts = bridge_parts(&lines(&paths.iter().map(|(p, v)| (p.as_slice(), v.clone())).collect::<Vec<_>>()), TILE, &omt_deck).unwrap();
        let decks = parts.spans.on(|[u, _]| ground((u - 0.3) * m));
        let ends = [decks[0].height(0.0), decks[0].height(16.0), decks[1].height(0.0), decks[1].height(100.0)];
        // (they were at 12.58, 12.72 and 13.08 m; the third is on the line from the second, over the land)
        assert!((12.95..13.2).contains(&ends[0]) && (13.2..13.3).contains(&ends[1]) && (13.3..13.5).contains(&ends[2]) && (ends[3] - 13.98).abs() < 0.01, "{ends:?}");
        for d in 5..36 {
            let road = ends[1] + (ends[2] - ends[1]) * f64::from(d) / 40.0;
            assert!(road > ground(f64::from(d)) - 0.05, "{d} m along at {road} under {}", ground(f64::from(d)));
        }
    }

    /// A bridge over three tiles is on one straight line from each of them, the rest of it out of the tiles
    /// beside; and so are two carriageways that join past a tile's edge.
    #[test]
    fn a_bridge_the_tiles_cut_is_the_same_in_each() {
        let (m, bridge) = (tile_metres(TILE), json!({ "brunnel": "bridge", "class": "minor" }));
        // metres past the first tile's east edge: from a bank 20 m up to one 50 m up
        let (from, to, margin) = (-300.0, m + 200.0, m / 64.0);
        let ground = |d: f64| if d < from + 1.0 { 20.0 } else if d > to - 1.0 { 50.0 } else { -10.0 };
        let starts = [-m, 0.0, m];
        let tile = |k: usize| TileIndex { x: TILE.x + k as u32, ..TILE };
        let ends = |start: f64| [from.max(start - margin), to.min(start + m + margin)];
        let spans: Vec<Spans> = (0..3).map(|k| {
            let [a, b] = ends(starts[k]).map(|d| (d - starts[k]) / m);
            bridge_parts(&lines(&[(&[a, 0.5, b, 0.5], bridge.clone())]), tile(k), &omt_deck).unwrap().spans
        }).collect();
        let beside = |k: usize, of: &[usize]| of.iter().filter(|&&o| o != k).map(|&o| (tile(o), &spans[o])).collect::<Vec<_>>();
        for k in 0..3 {
            let (whole, used, lost) = spans[k].whole(tile(k), &beside(k, &[0, 1, 2]));
            assert_eq!((used.len(), lost.len(), whole.pieces.len()), (2, 0, 3));
            let deck = whole.on(|[u, _]| ground(u * m + starts[k]))[0];
            let [a, b] = ends(starts[k]);
            for d in [a, (a + b) / 2.0, b] {
                assert_close!(deck.height(d - a), 20.0 + 30.0 * (d - from) / (to - from), 2);
            }
        }
        // while the last tile is not there, the others know so; level from the end they have
        let (whole, _, lost) = spans[1].whole(tile(1), &beside(1, &[0]));
        assert_eq!(lost, [[1.0 + 1.0 / 64.0, 0.5]]);
        assert_close!(whole.on(|[u, _]| ground(u * m))[0].height(m / 2.0), 20.0, 6);
        // (and alone, with no end, as high over the ground as off the 3D terrain)
        assert_close!(spans[1].on(|[u, _]| ground(u * m))[0].height(m / 2.0), DECK_M - 10.0, 6);

        // two carriageways, 10 m apart, that join past the edge: where the first tile still has it, and further
        let line = |start: f64, points: &[[f64; 2]]| points.iter().flat_map(|[d, y]| [(d - start) / m, 0.5 + y / m]).collect::<Vec<f64>>();
        let spans = |k: usize, of: Vec<Vec<f64>>| bridge_parts(&lines(&of.iter().map(|l| (l.as_slice(), bridge.clone())).collect::<Vec<_>>()), tile(k), &omt_deck).unwrap().spans;
        for join in [30.0, 100.0] {
            let end = margin.min(join);
            let mut west: Vec<_> = [0.0, 10.0].map(|y| line(-m, &[[-200.0, y], [0.0, y], [end, y + (5.0 - y) * end / join]])).into();
            if join < margin {
                west.push(line(-m, &[[join, 5.0], [margin, 5.0]]));
            }
            let mut east: Vec<_> = [0.0, 10.0].map(|y| line(0.0, &[[-margin, y], [0.0, y], [join, 5.0]])).into();
            east.push(line(0.0, &[[join, 5.0], [300.0, 5.0]]));
            let (west, east) = (spans(0, west), spans(1, east));
            let ground = |d: f64| if d < -199.0 { 40.0 } else if d > 299.0 { 0.0 } else { -20.0 };
            let decks = [(0, &west, 1, &east), (1, &east, 0, &west)].map(|(k, own, o, other)| own.whole(tile(k), &[(tile(o), other)]).0.on(|[u, _]| ground(u * m + starts[k])));
            // where they join, 40 / (200 + join) twice and nothing from the end over the sum of their weights
            let joined = 80.0 / (200.0 + join) / (2.0 / (200.0 + join) + 1.0 / (300.0 - join));
            let want = 40.0 + (joined - 40.0) * 200.0 / (200.0 + join);
            for h in [decks[0][0].height(200.0), decks[0][1].height(200.0), decks[1][0].height(margin), decks[1][1].height(margin)] {
                assert!((h - want).abs() < 0.1, "{h} for {want}, joined {join} m past the edge");
            }
        }
    }

    /// Where the ground's height is not known (NaN: no terrain drawn there) nothing stands on it: a bridge
    /// is level from the end that is known.
    #[test]
    fn unknown_ground_holds_nothing_up() {
        let piece: [[f64; 2]; 2] = [[0.0, 0.0], [100.0, 0.0]];
        let spans = Spans::new(&[(&piece, DECK_M)], &[], 1.0, |_| false);
        let deck = spans.on(|[x, _]| if x < 1.0 { 30.0 } else if x < 50.0 { 0.0 } else { f64::NAN })[0];
        assert_eq!([0.0, 50.0, 100.0].map(|d| deck.height(d)), [30.0; 3]);
        assert_eq!(spans.on(|_| f64::NAN), spans.on(|_| 0.0));
    }

    /// A zoom 16 road's points are up to 6 m apart: what lies whole between two of them, a short piece of road or a
    /// short bridge, is not missed, nor is where a bridge ends from which the road turns away.
    #[test]
    fn a_road_misses_no_end_of_a_bridge_between_its_points() {
        // metres along: road up to 32 m, a bridge up to 73 m in two pieces, a metre of road, and one of 3 m
        let [bridges, roads] = [vec![[32.0, 33.0], [33.0, 73.0], [74.0, 77.0]], vec![[0.0, 30.0], [30.0, 32.0], [73.0, 74.0], [77.0, 120.0]]]
            .map(|l| l.into_iter().map(|l| l.map(|d| [d, 0.0])).collect::<Vec<[[f64; 2]; 2]>>());
        let pieces: Vec<(&[[f64; 2]], f64)> = bridges.iter().map(|l| (l.as_slice(), DECK_M)).collect();
        let spans = Spans::new(&pieces, &roads.iter().map(|l| l.as_slice()).collect::<Vec<_>>(), 1.0, |_| false);
        let on = |d: f64| spans.pieces.iter().enumerate().map(|(p, piece)| (p, nearest(piece.line.iter().copied(), [d, 0.0], 1.0))).find(|(_, n)| n.0 < 1e-9).map(|(p, n)| (p, n.1));
        let found = |a: f64, b: f64| spans.ends_between(on(a), on(b), b - a).iter().map(|&(t, (piece, along))| {
            assert!((along - spans.pieces[piece].metres * f64::from(u8::from(along > 0.0))).abs() < 1e-9 && spans.on_bridge(piece));
            assert_close!(a + (b - a) * t, spans.pieces[piece].line[0].0[0] + along, 6);
            a + (b - a) * t
        }).map(|d| d.round()).collect::<Vec<_>>();
        assert_eq!((found(29.0, 34.5), found(34.5, 29.0)), (vec![32.0], vec![32.0]));
        assert_eq!((found(31.0, 32.5), found(72.0, 78.0), found(32.5, 38.0)), (vec![32.0], vec![73.0, 74.0, 77.0], vec![]));
        let turned = |a: Option<f64>, b: Option<f64>| spans.ends_between(a.and_then(on), b.and_then(on), 5.0);
        assert_eq!(turned(None, on(75.0).map(|_| 75.0)), [(0.8, (2, 0.0))]);
        assert_eq!(turned(Some(72.0), None), [(0.2, (1, 40.0))]);
        assert_eq!((turned(None, Some(50.0)), turned(None, Some(79.0)), turned(None, None)), (vec![], vec![], vec![]));
    }

    /// The bridges of some lines for the 3D terrain, each road painted 8 m wide, 9 m with its edging, on a
    /// structure of 10 m.
    fn roads(l: &Lines) -> Bridges {
        let parts = bridge_parts(l, TILE, &omt_deck).unwrap();
        let points: Vec<_> = parts.standing.positions.chunks(2).map(|p| [p[0], p[1]]).zip(parts.on).collect();
        let paints = [([1, 2, 3, 4], 9.0), ([1, 2, 3, 4], 8.0)];
        let lines = parts.standing.path_indices.windows(2).map(|w| BridgeLine { points: points[w[0] as usize..w[1] as usize].to_vec(), paints, width: 10.0, rail: false });
        Bridges { lines: lines.collect(), spans: parts.spans }
    }

    /// Where the road turns as it comes to a bridge, 25° here, the two are one: their structures have the same
    /// corners there, and their paint runs on, as high; no line ends round, on the bridge or before it.
    #[test]
    fn the_road_up_to_a_bridge_meets_it_at_a_bend() {
        let m = tile_metres(TILE);
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let at = |d: f64, left: f64| [0.3 + d / m, 0.5 - left / m];
        let [[a, b], [c, d], [e, f]] = [at(0.0, 0.0), at(100.0, 0.0), at(190.0, 90.0 * 25_f64.to_radians().tan())];
        let mut bridges = roads(&lines(&[(&[a, b, c, d], bridge), (&[c, d, e, f], road)]));
        // (a zoom 16 road's points are a little off the lines its deck is of)
        bridges.lines[1].points[0].1 = Some((1, 0.3));
        // (the road comes down to 100 m, 1 m in 10, and the ground falls 5 m lower from 10 m before the bridge)
        let ground = |[u, _]: [f64; 2]| if (u - 0.3) * m < 110.0 { 95.0 } else { 100.0 + ((u - 0.3) * m - 110.0) / 10.0 };
        let (s, painted) = bridges.on(crate::tiles::TileIndex { x: TILE.x, y: TILE.y, z: TILE.z }, &bridges.spans.on(ground), &ground);
        let mut corners: Vec<[i64; 2]> = s.vertices.iter().filter(|v| v.color == TOP)
            .map(|v| [(f64::from(v.position[0]) - 0.3) * m, (0.5 - f64::from(v.position[1])) * m].map(|c| (c * 20.0).round() as i64))
            .filter(|[d, left]| (d - 2000).abs() < 60 && left.abs() < 120).collect();
        corners.sort_unstable();
        corners.dedup();
        assert_eq!(corners.len(), 2, "one on the left, one on the right: {corners:?}");
        for segments in &painted {
            assert!(segments.iter().all(|s| s.types == 0));
            let [on, off] = [segments.iter().find(|s| f64::from(s.end[0]) == f64::from(c as f32)).unwrap(), segments.iter().find(|s| f64::from(s.start[0]) == f64::from(c as f32)).unwrap()];
            assert_eq!((on.end, on.right[0], off.left[0]), (off.start, off.end[0], on.start[0]));
        }
    }

    /// On the 3D terrain a deck is level across on a side slope, its slab as thick and its walls as high from
    /// end to end and closed there, on abutments and piers that go into the ground; the road is painted over
    /// it, and up to it where the ground falls away before it.
    #[test]
    fn a_bridge_on_the_terrain_is_solid_from_end_to_end() {
        let m = tile_metres(TILE);
        let x = |d: f64| 0.3 + d / m;
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let l = lines(&[(&[x(-90.0), 0.5, x(0.0), 0.5], road.clone()), (&[x(0.0), 0.5, x(100.0), 0.5], bridge), (&[x(100.0), 0.5, x(190.0), 0.5], road)]);
        let bridges = roads(&l);
        // metres along the bridge, to its left (north) and up
        let place = |[u, v, h]: [f32; 3]| [(f64::from(u) - 0.3) * m, (0.5 - f64::from(v)) * m, f64::from(h)];
        let on = |ground: &dyn Fn(f64, f64) -> f64| {
            let ground = |[u, v]: [f64; 2]| ground((u - 0.3) * m, (0.5 - v) * m);
            bridges.on(crate::tiles::TileIndex { x: TILE.x, y: TILE.y, z: TILE.z }, &bridges.spans.on(ground), &ground)
        };
        // the banks, at 100 m, fall away from 10 m before the bridge to 5 m under it at its ends; a valley
        // 20 m deep; all of it 1 m in 4 down to the south
        let ground = |d: f64, left: f64| left / 4.0 + if (0.5..99.5).contains(&d) { 80.0 } else { 95.0 + f64::max(-d, d - 100.0).clamp(0.0, 10.0) / 2.0 };
        let (s, [edges, lines]) = on(&ground);
        let of = |color: [f32; 3]| s.vertices.iter().filter(move |v| v.color == color).map(|v| (place(v.position), v.normal));
        let near = |a: f64, b: f64| (a - b).abs() < 0.03;
        assert!(of(TOP).all(|([_, left, h], _)| near(left.abs(), 5.0) && near(h, 100.0 - UNDER_PAINT_M)));
        assert!(of(UNDERSIDE).all(|([.., h], _)| near(h, 100.0 - SLAB_M)));
        // (its walls closed at both ends; its slab too on level ground, where nothing leads up to it: as many pieces
        // of road as the bridge has)
        let (level, [_, road]) = on(&|_, _| 100.0);
        assert_eq!(road.len(), (100.0 / PIECE_M).ceil() as usize);
        let closed = |s: &Structures, end: f64, h: f64| [-5.0, 5.0].iter().all(|&left| s.vertices.iter().any(|v| {
            let p = place(v.position);
            v.color == SIDE && f64::from(v.normal[0]) == (end - 50.0).signum() && near(p[0], end) && near(p[1], left) && near(p[2], 100.0 + h)
        }));
        for end in [0.0, 100.0] {
            assert!(of(PARAPET).any(|([d, _, h], _)| near(d, end) && near(h, 100.0 + PARAPET_M)));
            assert_eq!([&s, &level].map(|s| [PARAPET_M, -SLAB_M].map(|h| closed(s, end, h))), [[true, false], [true, true]]);
        }
        // (two abutments and two piers, each one's foot in the ground under all its corners, its top in the slab)
        let blocks: Vec<[f64; 3]> = of(PIER).map(|b| b.0).collect();
        assert_eq!(blocks.len(), 4 * 4 * 4);
        for block in blocks.chunks(16) {
            let (feet, tops): (Vec<[f64; 3]>, Vec<[f64; 3]>) = block.iter().partition(|p| p[2] < 98.0);
            assert!(feet.len() == 8 && feet.iter().all(|&[d, left, h]| h < ground(d, left) - 0.1), "{feet:?}");
            assert!(tops.iter().all(|t| t[2] > 100.0 - SLAB_M - 0.01), "{tops:?}");
        }
        // the road's last metres: from the ground to the deck with no step, solid down to the ground
        for segments in [&edges, &lines] {
            let ends: Vec<[f64; 3]> = segments.iter().flat_map(|s| [place(s.start), place(s.end)]).collect();
            assert!(ends.iter().all(|p| near(p[2], 100.0)), "{ends:?}");
            let [from, to] = [f64::min, f64::max].map(|f| ends.iter().map(|p| p[0]).reduce(f).unwrap());
            assert!((-20.0..-9.0).contains(&from) && (109.0..120.0).contains(&to), "{from} {to}");
        }
        assert!(of(SIDE).filter(|([d, ..], n)| *d < -0.5 && n[1] != 0.0).any(|([d, left, h], _)| h < ground(d, left)));
    }

    /// Nothing is drawn across a deck that goes on, where a thin line of it would show at the joint: not between a
    /// bridge's pieces nor the road's, nor past the tile's edge. Where the bridge starts, its walls' ends show
    /// over the road and the road's end under the deck.
    #[test]
    fn a_deck_that_goes_on_has_nothing_across_it() {
        let m = tile_metres(TILE);
        let x = |d: f64| 0.3 + d / m;
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let edge = 1.0 + 64.0 / 4096.0;
        let bridges = roads(&lines(&[
            (&[x(-90.0), 0.5, x(-8.0), 0.5], road.clone()),
            (&[x(-8.0), 0.5, x(0.0), 0.5], road),
            (&[x(0.0), 0.5, x(40.0), 0.5], bridge.clone()),
            (&[x(40.0), 0.5, x(100.0), 0.5], bridge.clone()),
            (&[0.98, 0.5, edge, 0.5], bridge.clone()),
            // two that part where they start, and one of no length
            (&[x(0.0), 0.7, x(100.0), 0.7], bridge.clone()),
            (&[x(0.0), 0.7, x(100.0), 0.7 + 25.0 / m], bridge.clone()),
            (&[0.5, 0.9, 0.5, 0.9], bridge),
        ]));
        // at 100 m at both ends, but the bank falls away from 15 m before the bridge to 7.5 m under it
        let ground = |[u, _]: [f64; 2]| 100.0 - if u > x(99.0) { 0.0 } else { f64::clamp((u - 0.3) * m + 15.0, 0.0, 15.0) / 2.0 };
        let (s, _) = bridges.on(crate::tiles::TileIndex { x: TILE.x, y: TILE.y, z: TILE.z }, &bridges.spans.on(ground), &ground);
        // what faces along the road at a place: metres to its left and over 100 m
        let across = |u: f64, v: f64| -> Vec<[f64; 2]> {
            let faces = s.vertices.iter().filter(|c| c.color == SIDE && c.normal[0].abs() > 0.9).map(|c| c.position.map(f64::from));
            faces.filter(|c| (c[0] - u).abs() * m < 1.5 && (c[1] - v).abs() * m < 6.0).map(|c| [(v - c[1]) * m, c[2] - 100.0]).collect()
        };
        assert_eq!([x(-8.0), x(40.0), edge].map(|u| across(u, 0.5).len()), [0; 3]);
        let (walls, under): (Vec<[f64; 2]>, Vec<[f64; 2]>) = across(x(0.0), 0.5).iter().partition(|p| p[1] > -UNDER_PAINT_M - 0.01);
        assert!(walls.len() == 8 && walls.iter().all(|p| p[0].abs() > 5.0 - PARAPET_THICK_M - 0.01 && p[1] < PARAPET_M + 0.01), "{walls:?}");
        assert!(under.len() == 4 && under.iter().all(|p| p[1] < 0.01 - SLAB_M), "{under:?}");
        // the raised road's outer end lies on the ground: nothing shows there either
        assert!(s.vertices.iter().any(|c| (f64::from(c.position[0]) - x(-16.0)).abs() * m < 0.1) && across(x(-16.0), 0.5).is_empty());
        // where nothing goes on they are closed, the slab and both walls
        assert_eq!([(x(100.0), 0.5), (x(0.0), 0.7)].map(|(u, v)| across(u, v).len()), [12, 24]);
    }

    /// On the ground the road goes up to where its deck starts and runs on under it for a few metres, with square
    /// ends: no further than a quarter of a short bridge or, past the abutment, than the ground is within the slab,
    /// and not at a joint nor where the tile's edge cuts it.
    #[test]
    fn the_road_runs_on_a_little_under_its_deck() {
        let m = tile_metres(TILE);
        let x = |d: f64| 0.3 + d / m;
        let (bridge, road) = (json!({ "brunnel": "bridge", "class": "minor" }), json!({ "class": "minor" }));
        let bridges = roads(&lines(&[
            (&[x(-90.0), 0.5, x(0.0), 0.5], road),
            (&[x(0.0), 0.5, x(2.0), 0.5, x(40.0), 0.5], bridge.clone()),
            (&[x(40.0), 0.5, x(100.0), 0.5], bridge.clone()),
            (&[x(0.0), 0.7, x(12.0), 0.7], bridge.clone()),
            (&[x(300.0), 0.9, 1.0 + 64.0 / 4096.0, 0.9], bridge.clone()),
            (&[x(0.0), 0.2, x(0.0), 0.2], bridge),
        ]));
        let on = |b: &Bridges, ground: &dyn Fn([f64; 2]) -> f64| b.feet(crate::tiles::TileIndex { x: TILE.x, y: TILE.y, z: TILE.z }, &b.spans.on(ground), ground).map(|painted| {
            assert!(painted.iter().all(|s| s.types == 0 && s.start[2] == 0.0 && s.end[2] == 0.0));
            painted.iter().map(|s| [s.start, s.end].map(|p| ((f64::from(p[0]) - 0.3) * m * 100.0).round() / 100.0)).collect::<Vec<_>>()
        });
        let feet = |b: &Bridges| on(b, &|_| 0.0);
        assert_eq!(feet(&bridges), [(); 2].map(|_| [[0.0, 2.0], [2.0, 4.0], [96.55, 100.0], [0.0, 2.0], [10.0, 12.0], [300.0, 305.99]]));
        // where the bank falls away under the deck (0.4 m a metre), or on one side of it, the road would show there
        let bank = |[u, v]: [f64; 2]| {
            let (d, side) = ((u - 0.3) * m, (v - 0.5) * m);
            if d < 50.0 { -0.4 * d.max(0.0) } else if side > 2.0 { -3.0 } else { 0.0 }
        };
        assert_eq!(on(&bridges, &bank)[1][..2], [[0.0, 2.0], [98.55, 100.0]]);
        // (what a zoom 16 road has on the ground ends at its last point before the bridge, also where it ends there)
        let BridgeLine { paints, width, .. } = bridges.lines[0];
        let line = |points: &[(f64, Option<OnPiece>)]| BridgeLine { points: points.iter().map(|&(d, on)| ([x(d), 0.5], on)).collect(), paints, width, rail: false };
        let lines = vec![line(&[(-9.0, None), (-4.0, None), (0.0, Some((0, 0.0)))]), line(&[(-3.0, None), (0.0, Some((0, 0.0))), (6.0, Some((0, 6.0)))])];
        assert_eq!(feet(&Bridges { lines, ..bridges }), [(); 2].map(|_| [[-4.0, 0.0], [-3.0, 0.0], [0.0, 3.5]]));
    }

    /// Where the ground stands over a deck the road lies on it, or grass lies across the road, however far that is from
    /// the bridge's ends and if it is on one side only; but not where the slab is off the ground on the other side.
    #[test]
    fn the_road_lies_on_the_ground_that_stands_over_its_deck() {
        let m = tile_metres(TILE);
        // of the metre round a place on a bridge, how many centimetres are bare: the ground there is `over` the deck
        // from one edge of the road to the other, and half a metre under it elsewhere
        let bare = |long: f64, at: f64, over: [f64; 5]| {
            let bridges = roads(&lines(&[(&[0.3, 0.5, 0.3 + long / m, 0.5], json!({ "brunnel": "bridge", "class": "minor" }))]));
            let decks = bridges.spans.on(|_| 0.0);
            let ground = |[u, v]: [f64; 2]| {
                let (d, across) = ((u - 0.3) * m, (v - 0.5) * m / 2.5 + 2.0);
                let k = across.clamp(0.0, 3.0) as usize;
                decks[0].height(d) + if (d - at).abs() > 0.5 { -0.5 } else { over[k] + (over[k + 1] - over[k]) * (across - k as f64) }
            };
            let [_, road] = bridges.feet(crate::tiles::TileIndex { x: TILE.x, y: TILE.y, z: TILE.z }, &decks, &ground);
            let painted: Vec<[f64; 2]> = road.iter().map(|s| [s.start, s.end].map(|p| (f64::from(p[0]) - 0.3) * m)).collect();
            (-50..=50).map(|cm| at + f64::from(cm) / 100.0).filter(|d| !painted.iter().any(|[a, b]| (a..=b).contains(&d))).count()
        };
        // on Djurgården (59.324891,18.105464), in Göteborg (57.713940,11.993280), at Tegelbacken (59.330532,18.056561)
        // and on Riddarholmen (59.322546,18.066833)
        assert_eq!(bare(15.26, 4.2, [-1.04, 0.25, 0.06, -0.14, -0.24]), 0);
        assert_eq!(bare(4.9, 1.95, [0.42, 0.23, -0.01, -0.24, -0.44]), 0);
        assert_eq!(bare(104.3, 7.5, [1.0; 5]), 0);
        assert_eq!(bare(103.9, 86.0, [2.0; 5]), 0);
        assert_eq!(bare(15.26, 4.2, [-1.2, 0.25, 0.06, -0.14, -0.24]), 101);
    }

    #[test]
    fn a_bridge_stands_on_its_structure() {
        let m = tile_metres(TILE);
        let l = lines(&[(&[0.3, 0.5, 0.3 + 400.0 / m, 0.5], json!({ "brunnel": "bridge", "class": "minor" }))]);
        let parts = bridge_parts(&l, TILE, &omt_deck).unwrap();
        let path: Vec<[f64; 3]> = parts.raised.positions.chunks(3).map(|p| [p[0], p[1], p[2]]).collect();
        let mut s = Structures::default();
        s.push(&path, 10.0, false, m);
        assert!(!s.is_empty());
        assert_eq!(s.indices.len() % 6, 0);
        let zs: Vec<f32> = s.vertices.iter().map(|v| v.position[2]).collect();
        // nothing under the ground; the parapets at most their height over the deck
        assert!(zs.iter().all(|&z| z >= -(UNDER_PAINT_M as f32)), "{zs:?}");
        let top = zs.iter().copied().fold(f32::MIN, f32::max);
        assert_close!(f64::from(top), DECK_M + PARAPET_M, 4);
        // as wide as the deck: 5 m either side of its line
        let v = |p: [f32; 3]| (f64::from(p[1]) - 0.5) * m;
        assert!(s.vertices.iter().all(|x| v(x.position).abs() <= 5.0 + 1e-3));
        // piers on the ground under the middle (none near the ends)
        let feet: Vec<f64> = s.vertices.iter().filter(|x| x.position[2] == 0.0 && x.color == PIER).map(|x| (f64::from(x.position[0]) - 0.3) * m).collect();
        assert!(!feet.is_empty());
        assert!(feet.iter().all(|&d| d > 60.0 && d < 340.0), "{feet:?}");
        // a bridge on the ground has no structure
        let mut none = Structures::default();
        none.push(&[[0.1, 0.1, 0.0], [0.2, 0.1, 0.0]], 10.0, false, m);
        assert!(none.is_empty());
    }

    #[test]
    fn the_decks_of_openmaptiles_and_openrailwaymap() {
        let deck = |p: Value| omt_deck(p.as_object().unwrap(), &|_| None);
        assert_eq!(deck(json!({})), 0.0);
        assert_eq!(deck(json!({ "brunnel": "bridge" })), 6.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": 3 })), 18.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": "7" })), 24.0);
        assert!(deck(json!({ "brunnel": "bridge", "layer": "x" })).is_nan());
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": null })), 6.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": true })), 6.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": " 0x2 " })), 12.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "layer": "" })), 6.0);
        assert_eq!(deck(json!({ "brunnel": "bridge", "class": "transit" })), 6.0);
        assert_eq!(deck(json!({ "brunnel": "tunnel", "class": "rail" })), 0.0);
        // a numeric column wins over the property
        assert_eq!(omt_deck(json!({ "brunnel": "bridge", "layer": 9 }).as_object().unwrap(), &|_| Some(2.5)), 15.0);
        let orm = |p: Value| orm_deck(p.as_object().unwrap(), &|_| None);
        assert_eq!(orm(json!({ "bridge": true })), RAIL_DECK_M);
        assert_eq!(orm(json!({ "bridge": "yes" })), 0.0);
        assert_eq!(orm(json!({})), 0.0);
    }

    #[test]
    fn strings_read_as_javascripts_number_reads_them() {
        for (s, n) in [("", 0.0), ("  ", 0.0), ("2", 2.0), (" 2.5 ", 2.5), ("-3", -3.0), ("+4", 4.0), (".5", 0.5), ("5.", 5.0), ("1e2", 100.0), ("0x1f", 31.0), ("0b101", 5.0), ("0o17", 15.0), ("Infinity", f64::INFINITY), ("-Infinity", f64::NEG_INFINITY)] {
            assert_eq!(string_to_number(s), n, "{s:?}");
        }
        for s in ["x", "1e", "inf", "NaN", "nan", "infinity", "0x", "-0x1", "1_000", "1 2", "--1", "."] {
            assert!(string_to_number(s).is_nan(), "{s:?}");
        }
    }
}
