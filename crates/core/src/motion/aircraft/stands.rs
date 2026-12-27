//! Parked aircraft on their stands.
//!
//! A parked aircraft's reported position is tens of metres off beside a terminal, and its track is
//! the last one it moved along. One within [`REACH_M`] of a stand is drawn on it instead: on its
//! centreline, its nose at the stop point. It takes the nearest stand no other aircraft stands on
//! or beside too closely, keeps it while it is parked there, and eases on and off it over
//! [`EASE_MS`] (at once when it, or its airport's stands, were not there a moment ago).

use super::consts::{CONTINUITY_GAP_MS, DEG};
use super::track::{Raw, Track};
use super::{Phase, World, clamp, smoothstep, wrap180, wrap360};

/// A stand: where an aircraft's nose stops, and the heading it points in, degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stand {
    pub lon: f64,
    pub lat: f64,
    pub heading: f64,
}

/// A stand taken: by whom, how long an aircraft, how near it was reported, and when it was last
/// drawn there.
#[derive(Debug, Clone, Copy)]
pub struct Taken {
    stand: Stand,
    by: u32,
    length_m: f64,
    off_m: f64,
    ms: f64,
}

/// A parked aircraft is on a stand when reported this near where its fuselage would be, and stays
/// on it up to [`KEEP_M`].
pub const REACH_M: f64 = 30.0;
pub const KEEP_M: f64 = 45.0;
/// Pointing the wrong way counts as this much further off: a parked track is often an old one.
const TURNED_M: f64 = 10.0;
/// Two aircraft on stands are at least this share of their lengths' sum apart, middle to middle.
const APART: f64 = 0.4;
/// Another reported this much nearer takes the stand over.
const NEARER_M: f64 = 5.0;
const EASE_MS: f64 = 5_000.0;
/// A stand is free again this long after its aircraft was last drawn on it.
const FREE_AFTER_MS: f64 = 5_000.0;
const M_PER_DEG: f64 = 111_320.0;

/// Metres east and north from `a` to `b` (each longitude, latitude).
fn metres(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (wrap180(b.0 - a.0) * M_PER_DEG * (a.1 * DEG).cos(), (b.1 - a.1) * M_PER_DEG)
}

impl Taken {
    pub fn stand(&self) -> Stand {
        self.stand
    }
}

impl Stand {
    /// Where the middle of an aircraft `length_m` long is on it.
    fn middle(&self, length_m: f64) -> (f64, f64) {
        let (s, c) = (self.heading * DEG).sin_cos();
        let back = 0.5 * length_m / M_PER_DEG;
        (self.lon - s * back / (self.lat * DEG).cos(), self.lat - c * back)
    }

    /// How far `raw` is from the fuselage of an aircraft `length_m` long on it, metres.
    fn off_m(&self, raw: &Raw, length_m: f64) -> f64 {
        let (e, n) = metres((self.lon, self.lat), (raw.lon, raw.lat));
        let (s, c) = (self.heading * DEG).sin_cos();
        let back = -(e * s + n * c);
        (e * c - n * s).hypot(back - clamp(back, 0.1 * length_m, 0.9 * length_m))
    }
}

impl World {
    /// The nearest stand for a parked aircraft that no other has, if one is in reach.
    fn free_stand(&self, id: u32, raw: &Raw, length_m: f64, now_ms: f64) -> Option<(Stand, f64)> {
        let mut best: Option<(Stand, f64)> = None;
        for s in &self.stands {
            // (a degree of latitude is never shorter: far ones left out cheaply)
            if (s.lat - raw.lat).abs() * M_PER_DEG > REACH_M + length_m {
                continue;
            }
            let off = s.off_m(raw, length_m);
            if off > REACH_M {
                continue;
            }
            let off = off + TURNED_M * 0.5 * (1.0 - (wrap180(raw.heading - s.heading) * DEG).cos());
            if best.is_some_and(|b| b.1 <= off) {
                continue;
            }
            let at = s.middle(length_m);
            let clash = self.taken.iter().any(|t| {
                let (e, n) = metres(at, t.stand.middle(t.length_m));
                t.by != id && now_ms - t.ms <= FREE_AFTER_MS && e.hypot(n) < APART * (length_m + t.length_m) && t.off_m <= off + NEARER_M
            });
            if !clash {
                best = Some((*s, off));
            }
        }
        best
    }

    /// Draws a parked aircraft `length_m` long (0: one that never takes a stand) on its stand:
    /// moves `raw`'s position, heading and track. Called every frame.
    pub fn stand(&mut self, id: u32, tr: &mut Track, raw: &mut Raw, length_m: f64, now_ms: f64) {
        let gap = now_ms - tr.stand_ms;
        tr.stand_ms = now_ms;
        let parked = raw.ground && raw.phase == Phase::Parked && length_m > 0.0;
        // (taken over by another reported nearer: let go of)
        let mine = self.taken.iter().position(|t| t.by == id);
        let kept = parked && mine.is_some() && tr.stand.is_some_and(|s| s.off_m(raw, length_m) <= KEEP_M);
        if kept {
            if let Some(t) = mine.map(|i| &mut self.taken[i]) {
                (t.ms, t.length_m) = (now_ms, length_m);
            }
        } else {
            if let Some(i) = mine {
                self.taken.swap_remove(i);
            }
            if parked
                && tr.stand_gate <= 0.0
                && let Some((stand, off_m)) = self.free_stand(id, raw, length_m, now_ms)
            {
                let at = stand.middle(length_m);
                self.taken.retain(|t| {
                    let (e, n) = metres(at, t.stand.middle(t.length_m));
                    e.hypot(n) >= APART * (length_m + t.length_m)
                });
                self.taken.push(Taken { stand, by: id, length_m, off_m, ms: now_ms });
                tr.stand = Some(stand);
            }
        }
        let on = parked && self.taken.iter().any(|t| t.by == id);
        let target = if on { 1.0 } else { 0.0 };
        tr.stand_gate = if (0.0..=CONTINUITY_GAP_MS).contains(&gap) {
            clamp(target, tr.stand_gate - gap / EASE_MS, tr.stand_gate + gap / EASE_MS)
        } else {
            target
        };
        if tr.stand_gate <= 0.0 && !on {
            tr.stand = None;
        }
        let Some(stand) = tr.stand else { return };
        let k = smoothstep(tr.stand_gate);
        let (lon, lat) = stand.middle(length_m);
        let turn = wrap180(stand.heading - raw.heading) * k;
        raw.lon += wrap180(lon - raw.lon) * k;
        raw.lat += (lat - raw.lat) * k;
        raw.heading = wrap360(raw.heading + turn);
        raw.track = raw.heading;
    }
}

#[cfg(test)]
mod tests {
    use super::super::Motion;
    use super::*;
    use crate::model::LiveFlight;

    const T0: f64 = 1_700_000_000_000.0;

    /// `x` metres east, `y` north of a place at Stockholm's latitude.
    fn at(x: f64, y: f64) -> (f64, f64) {
        (18.0 + x / (M_PER_DEG * (59.65 * DEG).cos()), 59.65 + y / M_PER_DEG)
    }

    fn stand(x: f64) -> Stand {
        let (lon, lat) = at(x, 0.0);
        Stand { lon, lat, heading: 0.0 }
    }

    fn flight(id: u32, x: f64, y: f64, speed: i32) -> LiveFlight {
        let (lon, lat) = at(x, y);
        LiveFlight { id, lon: lon as f32, lat: lat as f32, track: 110, speed, on_ground: true, timestamp_ms: T0 as u64, ..Default::default() }
    }

    fn motion() -> Motion {
        let mut m = Motion::new();
        m.set_stands(vec![stand(0.0), stand(40.0), stand(44.0)], |_| 40.0);
        m
    }

    /// Where `f` is drawn, metres from the place, and its heading.
    fn drawn(m: &mut Motion, f: &LiveFlight, now: f64) -> (f64, f64, f64) {
        let p = m.pose(f, now);
        let (x, y) = metres(at(0.0, 0.0), (p.lon, p.lat));
        (x, y, p.heading)
    }

    #[test]
    fn a_parked_aircraft_stands_on_its_stand_and_each_on_its_own() {
        let mut m = motion();
        // 14 m beside its place, pointing anywhere: its nose at the stop, 20 m ahead of its middle
        let (x, y, heading) = drawn(&mut m, &flight(1, 12.0, -28.0, 0), T0);
        assert!(x.abs() < 0.1 && (y + 20.0).abs() < 0.1 && wrap180(heading).abs() < 1e-6, "{x} {y} {heading}");
        // the next nearest that one is free: not on the first's, though nearer it
        let (x, ..) = drawn(&mut m, &flight(2, 15.0, -20.0, 0), T0);
        assert!((x - 40.0).abs() < 0.1, "{x}");
        // a stand mapped 4 m beside a taken one is no place of its own: left where it is reported
        let mut m = motion();
        drawn(&mut m, &flight(1, 34.0, -20.0, 0), T0);
        let (x, ..) = drawn(&mut m, &flight(3, 50.0, -20.0, 0), T0);
        assert!((x - 50.0).abs() < 1.0, "{x}");
        // nor is one far from any, or taxiing past
        let (x, ..) = drawn(&mut m, &flight(4, -60.0, -20.0, 0), T0);
        assert!((x + 60.0).abs() < 1.0, "{x}");
        let mut m = motion();
        let (.., heading) = drawn(&mut m, &flight(5, 12.0, -20.0, 12), T0);
        assert!((heading - 110.0).abs() < 1.0, "{heading}");
    }

    #[test]
    fn it_eases_on_and_a_nearer_one_takes_the_stand_over() {
        let mut m = motion();
        m.set_stands(vec![stand(500.0)], |_| 40.0);
        let f = flight(1, 12.0, -28.0, 0);
        let mut last = drawn(&mut m, &f, T0);
        assert!((last.0 - 12.0).abs() < 1.0);
        m.set_stands(vec![stand(0.0)], |_| 40.0);
        for i in 1..=400 {
            let now = drawn(&mut m, &f, T0 + f64::from(i) * 16.0);
            assert!((now.0 - last.0).hypot(now.1 - last.1) < 0.2 && wrap180(now.2 - last.2).abs() < 1.0, "a jump at {i}: {last:?} {now:?}");
            last = now;
        }
        assert!(last.0.abs() < 0.1 && (last.1 + 20.0).abs() < 0.1, "{last:?}");
        let (x, ..) = drawn(&mut m, &flight(2, 1.0, -20.0, 0), T0 + 6500.0);
        assert!(x.abs() < 0.1, "{x}");
        let (x, ..) = drawn(&mut m, &f, T0 + 30_000.0);
        assert!((x - 12.0).abs() < 1.0, "the first back where it is reported: {x}");
    }
}
