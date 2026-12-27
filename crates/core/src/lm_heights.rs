//! Lantmäteriet's measured heights round a map tile, as `backend::lm_heights` answers them and
//! `scene::measured_roofs` reads them: dots of one lattice over the whole map (so two tiles meet the
//! same dots), little-endian `u16`s ([`code`]), row by row from the north-west: the surface (roofs,
//! trees), [`ACROSS`] a side, then the bare ground, every [`GROUND_STEP`]th dot.

/// The source's name, as the map asks the app's tile fetcher for it.
pub const SOURCE: &str = "lm-heights";
/// The tiles' zoom (Streets GL's).
pub const ZOOM: u32 = 16;
/// Dots across a tile (about 0.6 m apart in Sweden).
pub const DOTS: usize = 512;
/// Dots across an answer: the tile and half a tile round it, for the buildings over its edge.
pub const ACROSS: usize = 2 * DOTS;
pub const GROUND_STEP: usize = 4;
/// Ground dots across an answer.
pub const GROUND_ACROSS: usize = ACROSS / GROUND_STEP;
/// An answer's bytes.
pub const BYTES: usize = 2 * (ACROSS * ACROSS + GROUND_ACROSS * GROUND_ACROSS);
/// The code of a dot with no height.
pub const NONE: u16 = u16::MAX;

/// A height over the sea, metres, as decimetres over -100 m; [`NONE`] for one that is no height.
pub fn code(metres: f32) -> u16 {
    if (-99.0..5000.0).contains(&metres) { ((metres + 100.0) * 10.0).round() as u16 } else { NONE }
}

/// [`code`]'s height.
pub fn metres(code: u16) -> Option<f64> {
    (code != NONE).then(|| f64::from(code) / 10.0 - 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_come_back_to_the_decimetre() {
        for m in [-2.4f32, 0.0, 28.13, 2096.8] {
            assert!((metres(code(m)).unwrap() - f64::from(m)).abs() < 0.051);
        }
        assert_eq!([-9999.0, f32::NAN, 1e30].map(|m| metres(code(m))), [None; 3]);
    }
}
