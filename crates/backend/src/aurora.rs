//! How strong the northern and southern lights are now, the world over: NOAA's OVATION forecast (Space
//! Weather Prediction Center, public domain), a new one every few minutes. [`crate::clouds::Feed`] gets it.

use std::sync::Arc;

use serde::Deserialize;

use crate::CmdResult;
use crate::clouds::Spec;

/// Who to credit.
pub const ATTRIBUTION: &str = "Northern lights: NOAA SWPC";

/// A value for each whole degree: longitudes 0 to 359 along a row, rows from 90° north to 90° south.
pub const SIZE: [usize; 2] = [360, 181];

pub const FEED: Spec<Oval> = Spec {
    urls: |_| vec!["https://services.swpc.noaa.gov/json/ovation_aurora_latest.json".to_owned()],
    fixture: "aurora/ovation_aurora_latest.json",
    refresh_ms: 15.0 * 60_000.0,
    read: oval,
};

/// How likely the lights are to be seen overhead, percent, at each place of [`SIZE`].
pub type Oval = Arc<[u8]>;

fn oval(json: Vec<u8>) -> CmdResult<Oval> {
    #[derive(Deserialize)]
    struct Answer {
        coordinates: Vec<[f64; 3]>,
    }
    let answer: Answer = serde_json::from_slice(&json).map_err(|e| format!("the northern lights: {e}"))?;
    let [w, h] = SIZE;
    let mut out = vec![0; w * h];
    for [lon, lat, percent] in answer.coordinates {
        let row = 90.0 - lat;
        if (0.0..h as f64).contains(&row) {
            out[row as usize * w + lon.rem_euclid(360.0) as usize % w] = percent.clamp(0.0, 100.0) as u8;
        }
    }
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_place_has_its_row_and_column() {
        let oval = oval(br#"{"Observation Time": "x", "coordinates": [[0, -90, 2], [20, 68, 41], [359, 90, 120], [5, 95, 9]]}"#.to_vec()).unwrap();
        assert_eq!(oval.len(), 360 * 181);
        assert_eq!((oval[180 * 360], oval[22 * 360 + 20], oval[359]), (2, 41, 100));
        assert_eq!(oval.iter().filter(|v| **v > 0).count(), 3);
        assert!(super::oval(b"<html>".to_vec()).is_err());
    }
}
