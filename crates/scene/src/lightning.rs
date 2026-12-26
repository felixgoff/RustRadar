//! Lightning: when a storm flashes, how each flash flickers and what shape its channel has. All of it
//! follows from the storm's place and the clock alone, so a moment always looks the same and nothing is
//! kept between frames.
//!
//! The numbers are measured: SMHI's lightning archive, 129,739 records of 30 summer days in 2025 and
//! 2026, those that reached the ground put together into flashes (10 km, half a second).

/// The faint path growing down before the first stroke, ms.
pub const LEADER_MS: f64 = 20.0;
/// No flash is longer than this, its last glow included, ms.
pub const LONGEST_MS: f64 = 1200.0;
/// The channel's last glow after its last stroke, ms.
const TAIL_MS: f64 = 150.0;
/// How long a flash's light over the sky and the land takes to go, ms.
const LIGHT_GONE_MS: f64 = 500.0;
/// At least this long between two flashes that light the sky and the land up, ms: no more than three
/// in any second, the limit for people whom flashing light makes ill.
pub const APART_MS: f64 = 350.0;
/// A flash is known of until so long after its start: as long as one it keeps from lighting the sky lasts.
const KEPT_MS: f64 = LONGEST_MS + APART_MS;
/// The share of flashes that reach the ground, and of those the share that is positive.
const TO_GROUND: f64 = 0.21;
const POSITIVE: f64 = 0.15;
/// The share of the flashes in the cloud whose channel shows, crawling under it.
const CRAWLS: f64 = 1.0 / 6.0;
/// The pieces of the channel above this share of its height fade into the cloud.
const FADES_FROM: f64 = 0.85;

/// Random numbers from a seed (SplitMix64).
#[derive(Debug, Clone, Copy)]
struct Random(u64);

impl Random {
    fn of(a: u64, b: u64) -> Self {
        let mut r = Random(a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        r.next();
        r
    }

    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next()
    }

    /// Normally distributed, sigma 1 (Box and Muller).
    fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.next()).ln()).sqrt() * (std::f64::consts::TAU * self.next()).cos()
    }

    /// Round `middle`, its logarithm normally distributed: `below` and `above` its sigmas either side.
    fn spread(&mut self, middle: f64, below: f64, above: f64) -> f64 {
        let n = self.normal();
        middle * (n * if n < 0.0 { below } else { above }).exp()
    }
}

/// A place where it thunders: one flash somewhere within `reach_deg` of it in every `period_s`, at a
/// time of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Storm {
    pub lon_lat: [f64; 2],
    pub reach_deg: f64,
    pub period_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Down to the ground.
    Negative,
    /// Down to the ground: a single strong stroke, few branches, a long glow.
    Positive,
    /// In the cloud, lighting it from inside.
    Cloud,
    /// In the cloud, its channel seen crawling under it.
    Crawler,
}

impl Kind {
    pub fn to_ground(self) -> bool {
        matches!(self, Kind::Negative | Kind::Positive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    /// After the flash's start, ms.
    pub at_ms: f64,
    /// Against a middling first stroke's.
    pub strength: f64,
    /// Which lower part of the channel it takes: 0 the first's.
    pub path: u8,
    /// Whether the channel glows on after it.
    pub glows: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Flash {
    pub seed: u64,
    pub start_ms: f64,
    pub lon_lat: [f64; 2],
    pub kind: Kind,
    /// The strokes; in the cloud its pulses.
    pub strokes: Vec<Stroke>,
}

impl Storm {
    fn key(&self) -> u64 {
        // (its place to the metre or so)
        let [x, y] = self.lon_lat.map(|v| (v * 1e5).round() as i64 as u64);
        x.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ y
    }

    /// Its turn at `now_ms`, and when its flash in the turn `after` that one starts, ms.
    fn start(&self, now_ms: f64, after: f64) -> (u64, f64) {
        let key = self.key();
        let phase = Random::of(key, 0).next();
        let turn = (now_ms / 1000.0 / self.period_s + phase).floor() + after;
        let seed = Random::of(key, turn as i64 as u64).0;
        // (all of it within its turn)
        let at = Random(seed).next() * (1.0 - KEPT_MS / 1000.0 / self.period_s).max(0.0);
        (seed, (turn - phase + at) * self.period_s * 1000.0)
    }

    /// The flash there is at `now_ms`, or was until [`KEPT_MS`] after its start.
    pub fn flash(&self, now_ms: f64) -> Option<Flash> {
        let (seed, start_ms) = self.start(now_ms, 0.0);
        (0.0..KEPT_MS).contains(&(now_ms - start_ms)).then(|| Flash::new(seed, start_ms, self))
    }

    /// When its next flash starts after `now_ms`.
    pub fn next_ms(&self, now_ms: f64) -> f64 {
        [0.0, 1.0].map(|k| self.start(now_ms, k).1).into_iter().find(|&t| t > now_ms).unwrap_or(f64::INFINITY)
    }
}

impl Flash {
    fn new(seed: u64, start_ms: f64, storm: &Storm) -> Self {
        let mut r = Random::of(seed, 1);
        let [lon, lat] = storm.lon_lat;
        let wide = storm.reach_deg / lat.to_radians().cos().max(0.05);
        let lon_lat = [lon + r.between(-wide, wide), lat + r.between(-storm.reach_deg, storm.reach_deg)];
        let kind = if r.next() < TO_GROUND {
            if r.next() < POSITIVE { Kind::Positive } else { Kind::Negative }
        } else if r.next() < CRAWLS {
            Kind::Crawler
        } else {
            Kind::Cloud
        };
        let mut strokes = Vec::new();
        let mut at_ms = LEADER_MS;
        if kind.to_ground() {
            // (kiloamperes, against the middle of the records, 13)
            let first = r.spread(13.0, 0.6, 0.93) / 13.0 * if kind == Kind::Positive { 1.8 } else { 1.0 };
            let more = r.next() < if kind == Kind::Positive { 0.08 } else { 0.41 };
            let mut path = 0;
            loop {
                let strength = if strokes.is_empty() { first } else { first * r.spread(0.53, 0.4, 0.4) };
                // the light goes with about the root of the current
                strokes.push(Stroke { at_ms, strength: strength.sqrt().clamp(0.4, 3.0), path, glows: kind == Kind::Positive || r.next() < 0.3 });
                at_ms += r.spread(44.0, 0.84, 1.14).clamp(8.0, 400.0);
                if !more || at_ms > LONGEST_MS - LIGHT_GONE_MS || (strokes.len() > 1 && r.next() > 0.59) {
                    break;
                }
                if r.next() > 0.35 {
                    path += 1;
                }
            }
        } else {
            let strength = r.between(0.4, 1.1);
            for _ in 0..3 + (r.next() * 5.0) as usize {
                strokes.push(Stroke { at_ms, strength: strength * r.between(0.4, 1.0), path: 0, glows: true });
                at_ms += r.between(25.0, 110.0);
            }
        }
        Flash { seed, start_ms, lon_lat, kind, strokes }
    }

    fn last_ms(&self) -> f64 {
        self.strokes.last().map_or(0.0, |s| s.at_ms)
    }

    /// When nothing of it is left, ms on the clock.
    pub fn end_ms(&self) -> f64 {
        self.start_ms + self.last_ms() + LIGHT_GONE_MS
    }

    /// Its light over the sky and the land at `now_ms`: up at once, held and slowly less through its
    /// strokes, then gone. It never dips and comes back, so a flash is one flash however it flickers.
    pub fn light(&self, now_ms: f64) -> f64 {
        let t = now_ms - self.start_ms - LEADER_MS;
        let after = now_ms - self.start_ms - self.last_ms();
        if t < 0.0 || after > LIGHT_GONE_MS {
            return 0.0;
        }
        let most = self.strokes.iter().map(|s| s.strength).fold(0.0, f64::max);
        let fade = (1.0 - after.max(0.0) / LIGHT_GONE_MS).powi(2);
        // (a cloud's comes up softly)
        let up = if self.kind.to_ground() { 1.0 } else { (t / 40.0).min(1.0) };
        most * up * (-t / 600.0).exp() * fade * (-after.max(0.0) / 120.0).exp()
    }

    /// How the cloud round it glows seen from above at `now_ms`: soft pulses.
    pub fn glow(&self, now_ms: f64) -> f64 {
        let t = now_ms - self.start_ms;
        let pulse = |s: &Stroke| {
            let t = t - s.at_ms;
            if t < 0.0 { (1.0 + t / 15.0).max(0.0) } else { (-t / 90.0).exp() }
        };
        let last = (1.0 - (t - self.last_ms()) / LIGHT_GONE_MS).clamp(0.0, 1.0);
        self.strokes.iter().map(|s| s.strength * pulse(s)).fold(0.0, f64::max) * last.min(1.0)
    }

    /// How bright a piece of its channel is at `now_ms` (1: a middling first stroke's at its
    /// brightest), and how far it has cooled from white to violet, 0 to 1.
    pub fn bright(&self, piece: &Piece, now_ms: f64) -> [f64; 2] {
        let t = now_ms - self.start_ms;
        let top = if self.kind.to_ground() { 1.0 - ((piece.high - FADES_FROM) / (1.0 - FADES_FROM)).clamp(0.0, 1.0) } else { 1.0 };
        let own = if piece.order == 0 { 1.0 } else { 0.4 / f64::from(piece.order) };
        if self.kind == Kind::Crawler {
            // each pulse runs out along the channel
            let run = |s: &Stroke| {
                let t = t - s.at_ms - 60.0 * piece.along;
                if t < 0.0 { 0.0 } else { 0.7 * s.strength * (-t / 55.0).exp() }
            };
            return [own.max(0.5) * self.strokes.iter().map(run).fold(0.0, f64::max), 0.4];
        }
        let Some(k) = self.strokes.iter().rposition(|s| s.at_ms <= t) else {
            // the leader, on its way down
            return if piece.path == Piece::SHARED || piece.path == 0 { [if piece.along * LEADER_MS <= t { 0.12 * top } else { 0.0 }, 1.0] } else { [0.0; 2] };
        };
        let stroke = &self.strokes[k];
        if piece.path != Piece::SHARED && piece.path != stroke.path || (piece.order > 0 && k > 0) {
            return [0.0; 2];
        }
        let since = t - stroke.at_ms;
        let quick = (-since / if piece.order == 0 { 22.0 } else { 12.0 }).exp();
        let last = k + 1 == self.strokes.len();
        let held = if piece.order > 0 {
            0.0
        } else if last {
            // at last it breaks up into beads, which stay a little longer
            let length = if stroke.glows { TAIL_MS } else { 0.55 * TAIL_MS };
            let beads = ((since - 0.4 * length) / (0.6 * length)).clamp(0.0, 1.0);
            0.22 * (1.0 - since / length).max(0.0) * (1.0 - beads * (1.0 - piece.bead))
        } else if stroke.glows {
            0.15
        } else {
            0.03
        };
        [stroke.strength * own * top * (quick + held * (1.0 - quick)), (since / 60.0).min(1.0)]
    }
}

/// A straight piece of a channel: its ends, metres east, north and up of the place on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// 0 the main channel, 1 a branch, 2 a branch's.
    pub order: u8,
    /// Which strokes take it: those of this path, or all.
    pub path: u8,
    /// How far along the way from the cloud it is, and how high, 0 to 1.
    pub along: f64,
    pub high: f64,
    /// How bright a bead it leaves, 0 to 1.
    pub bead: f64,
}

impl Piece {
    pub const SHARED: u8 = u8::MAX;
}

type Point = [f64; 3];

fn mix(a: Point, b: Point, t: f64) -> Point {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn apart(a: Point, b: Point) -> f64 {
    (0..3).map(|i| (b[i] - a[i]).powi(2)).sum::<f64>().sqrt()
}

/// From `a` to `b` by kinks: each half's middle moved aside by a share of its length, down to `finest`.
fn wander(r: &mut Random, a: Point, b: Point, finest: f64, out: &mut Vec<Point>) {
    let length = apart(a, b);
    if length <= finest {
        out.push(b);
        return;
    }
    let mut m = mix(a, b, r.between(0.38, 0.62));
    // (sharper in its small kinks than in its large bends)
    let aside = if length < 300.0 { 0.14 } else { 0.12 } * length;
    for (i, share) in [1.0, 1.0, 0.35].into_iter().enumerate() {
        m[i] += r.normal().clamp(-2.0, 2.0) * aside * share;
    }
    wander(r, a, m, finest, out);
    wander(r, m, b, finest, out);
}

/// The channel of `flash` under a cloud whose base is `base_m` over the ground.
pub fn channel(flash: &Flash, base_m: f64) -> Vec<Piece> {
    let mut r = Random::of(flash.seed, 2);
    let mut pieces = Vec::new();
    let mut add = |r: &mut Random, line: &[Point], order: u8, path: u8, [from, to]: [f64; 2]| {
        let n = (line.len() - 1).max(1) as f64;
        for (i, w) in line.windows(2).enumerate() {
            pieces.push(Piece {
                a: w[0].map(|v| v as f32),
                b: w[1].map(|v| v as f32),
                order,
                path,
                along: from + (to - from) * i as f64 / n,
                high: 0.5 * (w[0][2] + w[1][2]) / base_m,
                bead: if r.next() < 0.3 { 1.0 } else { 0.0 },
            });
        }
    };
    // a branch and its own, from `at` towards `way`, never down to the ground
    fn branch(r: &mut Random, at: Point, way: Point, length: f64, finest: f64) -> Vec<Point> {
        let mut end: Point = std::array::from_fn(|i| at[i] + way[i] * length);
        let lowest = 0.12 * at[2];
        end[2] = end[2].max(lowest);
        let mut line = vec![at];
        wander(r, at, end, finest, &mut line);
        line.iter_mut().for_each(|p| p[2] = p[2].max(lowest));
        line
    }
    match flash.kind {
        Kind::Cloud => {}
        Kind::Crawler => {
            let start = [0.0, 0.0, base_m];
            let round = r.between(0.0, std::f64::consts::TAU);
            for arm in 0..3 {
                let way = round + f64::from(arm) * 2.1 + r.between(-0.5, 0.5);
                let length = r.between(900.0, 3200.0);
                let end = [way.sin() * length, way.cos() * length, base_m - r.between(-40.0, 160.0)];
                let mut line = vec![start];
                wander(&mut r, start, end, 90.0, &mut line);
                add(&mut r, &line, 0, Piece::SHARED, [0.0, 1.0]);
                for _ in 0..3 {
                    let k = (r.between(0.15, 0.85) * line.len() as f64) as usize;
                    let turned = way + r.between(0.4, 1.0) * if r.next() < 0.5 { -1.0 } else { 1.0 };
                    let length = length * r.between(0.15, 0.4);
                    let side = branch(&mut r, line[k], [turned.sin(), turned.cos(), -0.05], length, 90.0);
                    let from = k as f64 / line.len() as f64;
                    add(&mut r, &side, 1, Piece::SHARED, [from, (from + 0.4).min(1.0)]);
                }
            }
        }
        Kind::Negative | Kind::Positive => {
            let finest = 22.0;
            let round = r.between(0.0, std::f64::consts::TAU);
            let lean = base_m * r.between(0.03, 0.36);
            let top = [round.sin() * lean, round.cos() * lean, base_m];
            let mut main = vec![top];
            wander(&mut r, top, [0.0; 3], finest, &mut main);
            let paths = flash.strokes.iter().map(|s| s.path).max().unwrap_or(0);
            // where the later strokes leave the first's channel
            let parts = if paths == 0 { main.len() - 1 } else { ((main.len() - 1) as f64 * r.between(0.45, 0.7)) as usize };
            let share = parts as f64 / (main.len() - 1).max(1) as f64;
            add(&mut r, &main[..=parts], 0, Piece::SHARED, [0.0, share]);
            if paths > 0 {
                add(&mut r, &main[parts..], 0, 0, [share, 1.0]);
            }
            for path in 1..=paths {
                let from = main[parts];
                let way = r.between(0.0, std::f64::consts::TAU);
                let off = r.between(250.0, 1500.0);
                let mut other = vec![from];
                wander(&mut r, from, [way.sin() * off, way.cos() * off, 0.0], finest, &mut other);
                add(&mut r, &other, 0, path, [share, 1.0]);
            }
            let branches = if flash.kind == Kind::Positive { (r.next() * 3.0) as usize } else { 4 + (r.next() * 9.0) as usize };
            for _ in 0..branches {
                let at = r.between(0.12, 0.88);
                let k = ((at * main.len() as f64) as usize).min(main.len() - 2);
                let from = main[k];
                // away from the main channel, always down
                let way = |r: &mut Random| {
                    let (round, off) = (r.between(0.0, std::f64::consts::TAU), r.between(20.0, 50.0_f64).to_radians());
                    [round.sin() * off.sin(), round.cos() * off.sin(), -off.cos()]
                };
                let length = from[2] * r.between(0.15, 0.65);
                let towards = way(&mut r);
                let line = branch(&mut r, from, towards, length, finest);
                add(&mut r, &line, 1, 0, [at, 1.0]);
                for _ in 0..(r.next() * 3.0) as usize {
                    let k = (r.between(0.2, 0.8) * line.len() as f64) as usize;
                    let towards = way(&mut r);
                    let length = length * r.between(0.2, 0.45);
                    let twig = branch(&mut r, line[k.min(line.len() - 1)], towards, length, finest);
                    add(&mut r, &twig, 2, 0, [at, 1.0]);
                }
            }
        }
    }
    pieces
}

/// Of `flashes`, the one that lights the sky and the land the most at `now_ms`, and how much; those that
/// come within [`APART_MS`] of another light nothing.
pub fn lights(flashes: &[Flash], now_ms: f64) -> Option<(&Flash, f64)> {
    let follows = |f: &Flash| flashes.iter().any(|o| (0.0..APART_MS).contains(&(f.start_ms - o.start_ms)) && (o.start_ms, o.seed) != (f.start_ms, f.seed));
    let lit = flashes.iter().map(|f| (f, f.light(now_ms))).filter(|(f, l)| *l > 0.0 && !follows(f));
    lit.max_by(|a, b| a.1.total_cmp(&b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORM: Storm = Storm { lon_lat: [13.0, 55.6], reach_deg: 0.03, period_s: 20.0 };
    const NOW: f64 = 1_797_797_000_000.0;

    /// `n` flashes one after another.
    fn flashes(n: usize) -> Vec<Flash> {
        let mut now = NOW;
        (0..n)
            .map(|_| {
                now = STORM.next_ms(now) + 1.0;
                STORM.flash(now).expect("a flash as it starts")
            })
            .collect()
    }

    fn middle(mut v: Vec<f64>) -> f64 {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    }

    #[test]
    fn flashes_are_as_smhi_measured_them() {
        let all = flashes(10_000);
        let share = |n: usize, of: usize| n as f64 / of as f64;
        let ground: Vec<&Flash> = all.iter().filter(|f| f.kind.to_ground()).collect();
        assert!((share(ground.len(), all.len()) - 0.21).abs() < 0.02);
        let single = ground.iter().filter(|f| f.strokes.len() == 1).count();
        assert!((share(single, ground.len()) - 0.64).abs() < 0.04, "{}", share(single, ground.len()));
        let mean = share(ground.iter().map(|f| f.strokes.len()).sum(), ground.len());
        assert!((mean - 1.77).abs() < 0.15, "{mean}");
        let gaps = ground.iter().flat_map(|f| f.strokes.windows(2).map(|w| w[1].at_ms - w[0].at_ms)).collect();
        assert!((middle(gaps) - 44.0).abs() < 8.0);
        // no beat: the time between flashes goes from short to long
        let gaps: Vec<f64> = all.windows(2).map(|w| w[1].start_ms - w[0].start_ms).collect();
        assert!(gaps.iter().any(|g| *g < 4000.0) && gaps.iter().any(|g| *g > 34_000.0));
        assert!(all.iter().all(|f| f.end_ms() - f.start_ms <= LONGEST_MS));
    }

    #[test]
    fn a_moment_always_looks_the_same() {
        let flash = &flashes(1)[0];
        assert_eq!(STORM.flash(flash.start_ms + 300.0).as_ref(), Some(flash));
        assert_eq!(channel(flash, 1500.0), channel(flash, 1500.0));
        assert!(STORM.flash(flash.start_ms - 1.0).is_none_or(|f| f != *flash));
    }

    #[test]
    fn a_bolt_reaches_the_ground_and_its_branches_go_down_but_not_to_it() {
        for flash in flashes(400).iter().filter(|f| f.kind.to_ground()) {
            let pieces = channel(flash, 1500.0);
            assert!(pieces.len() < 1800, "{}", pieces.len());
            let main: Vec<&Piece> = pieces.iter().filter(|p| p.order == 0).collect();
            assert_eq!(main[0].a[2], 1500.0);
            assert!(main.iter().any(|p| p.b == [0.0; 3]));
            for p in pieces.iter().filter(|p| p.order > 0) {
                assert!(p.a[2] > 0.0 && p.b[2] > 0.0, "{p:?}");
            }
            // it kinks, neither straight nor back on itself
            let turns: Vec<f64> = main
                .windows(2)
                .filter(|w| w[0].b == w[1].a)
                .map(|w| {
                    let way = |p: &Piece| glam::Vec3::from(p.b) - glam::Vec3::from(p.a);
                    f64::from(way(w[0]).angle_between(way(w[1]))).to_degrees()
                })
                .collect();
            let turn = middle(turns);
            assert!((8.0..45.0).contains(&turn), "{turn}");
        }
    }

    #[test]
    fn the_channel_flares_and_goes_dark_between_strokes() {
        let all = flashes(4000);
        let flash = all.iter().find(|f| f.kind == Kind::Negative && f.strokes.len() > 1 && !f.strokes[0].glows && f.strokes[1].at_ms > 120.0).unwrap();
        let foot = *channel(flash, 1500.0).iter().find(|p| p.order == 0 && p.path == Piece::SHARED && p.high < FADES_FROM).unwrap();
        let at = |ms: f64| flash.bright(&foot, flash.start_ms + ms)[0];
        let first = flash.strokes[0].at_ms;
        assert!(at(first - 1.0) < 0.2 && at(first) >= 0.4 && at(first + 90.0) < 0.1 * at(first));
        assert!(at(flash.strokes[1].at_ms) > 3.0 * at(flash.strokes[1].at_ms - 1.0));
        assert!(at(LONGEST_MS) < 1e-6);
    }

    /// However hard it storms, the sky and the land never flash up more than three times in a second.
    #[test]
    fn the_sky_never_flickers() {
        let storms: Vec<Storm> = (0..60).map(|i| Storm { lon_lat: [13.0 + f64::from(i) * 0.07, 55.6], reach_deg: 0.03, period_s: 40.0 }).collect();
        let (mut ups, mut before, mut rising) = (Vec::new(), 0.0, false);
        for step in 0..12_000 {
            let now = NOW + f64::from(step) * 5.0;
            let running: Vec<Flash> = storms.iter().filter_map(|s| s.flash(now)).collect();
            let light = lights(&running, now).map_or(0.0, |(_, l)| l);
            if light > before + 0.02 && !rising {
                ups.push(now);
            }
            rising = light > before;
            before = light;
        }
        assert!(ups.len() > 30, "{}", ups.len());
        assert!(ups.windows(4).all(|w| w[3] - w[0] >= 1000.0), "{ups:?}");
    }
}
