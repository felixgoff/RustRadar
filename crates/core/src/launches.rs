//! A rocket launch as the launch list has it (`backend::launches`), and what may be shown of it.

use serde::{Deserialize, Serialize};

const MINUTE_MS: f64 = 60_000.0;
/// The rocket stands on its pad from so long before.
pub const STANDS_MS: f64 = 24.0 * 60.0 * MINUTE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Go,
    /// Its time is not settled.
    Waiting,
    Hold,
    /// In flight, or it got there.
    Flown,
    Failed,
}

/// How well its time is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Precision {
    /// To the minute or better.
    Minute,
    /// To the day or better.
    Day,
    Vague,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Launch {
    /// "Falcon 9 Block 5 | Starlink Group 15-21".
    pub name: String,
    /// The rocket's full name ("Falcon 9 Block 5").
    pub rocket: String,
    pub net_ms: f64,
    pub precision: Precision,
    pub status: Status,
    /// `[lon, lat]`.
    pub pad: [f64; 2],
    pub length_m: f64,
    pub diameter_m: f64,
    /// The orbit's short name ("LEO", "SSO"; empty: not told).
    pub orbit: String,
}

/// What a launch shows at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shown {
    Nothing,
    OnPad,
    /// Lifted off so many seconds ago (just before: the engines light).
    Flying(f64),
}

impl Launch {
    /// `ignition_s` before the time the engines light; `over_s` after it nothing is left to see.
    pub fn shown(&self, now_ms: f64, ignition_s: f64, over_s: f64) -> Shown {
        let t = (now_ms - self.net_ms) / 1000.0;
        let exact = self.precision == Precision::Minute;
        if exact && matches!(self.status, Status::Go | Status::Flown) && t >= -ignition_s {
            return if t < over_s { Shown::Flying(t) } else { Shown::Nothing };
        }
        // (a launch that went, its time not known to the minute, is gone; one that did not go waits)
        let gone = matches!(self.status, Status::Flown | Status::Failed);
        let near = (now_ms - self.net_ms).abs() <= STANDS_MS;
        if near && !gone && self.precision != Precision::Vague { Shown::OnPad } else { Shown::Nothing }
    }

    /// Whether its result is still to come.
    pub fn open(&self) -> bool {
        !matches!(self.status, Status::Flown | Status::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_flies_only_when_it_is_sure_to() {
        let net = 1_798_319_667_000.0;
        let go = Launch {
            name: "A | B".into(),
            rocket: "A".into(),
            net_ms: net,
            precision: Precision::Minute,
            status: Status::Go,
            pad: [0.0, 0.0],
            length_m: 70.0,
            diameter_m: 3.7,
            orbit: String::new(),
        };
        let at = |l: &Launch, s: f64| l.shown(net + s * 1000.0, 3.0, 900.0);
        assert_eq!((at(&go, -90_000.0), at(&go, -86_000.0), at(&go, 60.0), at(&go, 901.0)), (Shown::Nothing, Shown::OnPad, Shown::Flying(60.0), Shown::Nothing));
        // delayed in its flight's first minute: back on the pad
        assert_eq!(at(&Launch { net_ms: net + 3_600_000.0, ..go.clone() }, 30.0), Shown::OnPad);
        for (status, precision, before, after) in [
            (Status::Hold, Precision::Minute, Shown::OnPad, Shown::OnPad),
            (Status::Waiting, Precision::Minute, Shown::OnPad, Shown::OnPad),
            (Status::Go, Precision::Day, Shown::OnPad, Shown::OnPad),
            (Status::Go, Precision::Vague, Shown::Nothing, Shown::Nothing),
            (Status::Failed, Precision::Minute, Shown::Nothing, Shown::Nothing),
            (Status::Flown, Precision::Day, Shown::Nothing, Shown::Nothing),
        ] {
            let l = Launch { status, precision, ..go.clone() };
            assert_eq!((at(&l, -600.0), at(&l, 60.0)), (before, after), "{status:?} {precision:?}");
        }
    }
}
