//! Where snow lies and the sea is frozen in the northern half of the world, day by day: the U.S.
//! National Ice Center's IMS analysis (NSIDC G02156), 4 km a cell, drawn by hand from every
//! satellite there is, so it sees under cloud and through the polar night.
//!
//! [`FEED`] is how [`crate::clouds::Feed`] gets it: yesterday's file (a day's comes out in the night
//! after it), or the last one before it to be had. [`Map::read`] turns its polar grid into a picture in
//! longitude and latitude, which the realistic ground reads (`map::layers::ground`).

use std::f64::consts::{FRAC_PI_4, TAU};
use std::io::Read;
use std::sync::Arc;

use crate::CmdResult;
use crate::clouds::Spec;

/// Who to credit.
pub const ATTRIBUTION: &str = "Snow and sea ice: U.S. National Ice Center, NSIDC (IMS)";

/// The map's asks: again after six hours.
pub const FEED: Spec<Map> = Spec { urls, fixture: "snow/ims.asc.gz", refresh_ms: 6.0 * 3_600_000.0, read: Map::read };

/// The files for the four days before `now_ms`, the newest first.
fn urls(now_ms: f64) -> Vec<String> {
    let today = jiff::Timestamp::from_millisecond(now_ms as i64).unwrap_or_default().to_zoned(jiff::tz::TimeZone::UTC).date();
    (1..=4)
        .map(|days| {
            let date = today.saturating_sub(jiff::Span::new().days(days));
            let (year, day) = (date.year(), date.day_of_year());
            format!("https://noaadata.apps.nsidc.org/NOAA/G02156/4km/{year}/ims{year}{day:03}_00UTC_4km_v1.3.asc.gz")
        })
        .collect()
}

/// Cells along a side of the file's grid, and metres along a cell's.
const CELLS: usize = 6144;
const CELL_M: f64 = 4000.0;
/// The grid's ellipsoid, the latitude its scale is true at and the longitude that runs down from the
/// pole (the file's own projection).
const RADIUS_M: f64 = 6_378_137.0;
const POLAR_RADIUS_M: f64 = 6_356_257.0;
const TRUE_AT_DEG: f64 = 60.0;
const DOWN_DEG: f64 = -80.0;

/// Where snow lies and the sea is frozen: [`Map::WIDTH`] by [`Map::HEIGHT`] texels from 180° W and the
/// North Pole to 180° E and the equator, two bytes each: how much of the land there is under snow, and
/// how much of the water is ice.
#[derive(Clone, PartialEq, Eq)]
pub struct Map(pub Arc<[u8]>);

impl std::fmt::Debug for Map {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "snow::Map({} bytes)", self.0.len())
    }
}

impl Map {
    pub const WIDTH: usize = 4096;
    pub const HEIGHT: usize = 1024;

    /// The day's file (gzipped text: a few lines about it, then a line of digits for each row of the
    /// grid from its lower left corner: 0 outside, 1 water, 2 land, 3 ice, 4 snow).
    pub fn read(gz: Vec<u8>) -> CmdResult<Map> {
        let mut text = Vec::new();
        // (a whole one is 38 MB)
        flate2::read::GzDecoder::new(&gz[..]).take(64 << 20).read_to_end(&mut text).map_err(|e| format!("the snow map: {e}"))?;
        let rows: Vec<&[u8]> = text.split(|&b| b == b'\n').map(<[u8]>::trim_ascii).filter(|l| l.len() == CELLS && l.iter().all(|b| (b'0'..=b'4').contains(b))).collect();
        if rows.len() != CELLS {
            return Err(format!("the snow map has {} rows", rows.len()));
        }
        let mut out = Vec::with_capacity(2 * Self::WIDTH * Self::HEIGHT);
        for y in 0..Self::HEIGHT {
            let lat = 90.0 - (y as f64 + 0.5) * 90.0 / Self::HEIGHT as f64;
            for x in 0..Self::WIDTH {
                let (column, row) = cell(lat, (x as f64 + 0.5) * 360.0 / Self::WIDTH as f64 - 180.0);
                // the cells round it, and from further off for a coast's land out at sea and its water
                // inland (a map's own shores are finer than the cells)
                let mut share = [None; 2];
                for reach in [1i64, 4] {
                    let mut n = [0u32; 5];
                    for r in (row - reach).max(0)..=(row + reach).min(CELLS as i64 - 1) {
                        for c in (column - reach).max(0)..=(column + reach).min(CELLS as i64 - 1) {
                            n[usize::from(rows[r as usize][c as usize] - b'0')] += 1;
                        }
                    }
                    for (share, [white, other]) in share.iter_mut().zip([[n[4], n[2]], [n[3], n[1]]]) {
                        if share.is_none() && white + other > 0 {
                            *share = Some((255 * white / (white + other)) as u8);
                        }
                    }
                    if share.iter().all(Option::is_some) {
                        break;
                    }
                }
                // (a lake too small for the cells is frozen where snow lies round it, an islet white in the ice)
                out.extend([share[0].or(share[1]), share[1].or(share[0])].map(Option::unwrap_or_default));
            }
        }
        Ok(Map(out.into()))
    }
}

/// The grid's cell at a place, column and row from the lower left.
fn cell(lat: f64, lon: f64) -> (i64, i64) {
    let e = (1.0 - (POLAR_RADIUS_M / RADIUS_M).powi(2)).sqrt();
    let t = |lat: f64| (FRAC_PI_4 - lat / 2.0).tan() / ((1.0 - e * lat.sin()) / (1.0 + e * lat.sin())).powf(e / 2.0);
    let true_at = TRUE_AT_DEG.to_radians();
    let from_pole = RADIUS_M * true_at.cos() / (1.0 - (e * true_at.sin()).powi(2)).sqrt() * t(lat.to_radians()) / t(true_at);
    let (sin, cos) = ((lon - DOWN_DEG) / 360.0 * TAU).sin_cos();
    let at = |m: f64| (m / CELL_M + CELLS as f64 / 2.0).floor() as i64;
    (at(from_pole * sin), at(-from_pole * cos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn yesterday_s_file_then_the_ones_before_it() {
        // 2026-01-01 12:00 UTC
        let urls = urls(1_767_268_800_000.0);
        assert!(urls[0].ends_with("/4km/2025/ims2025365_00UTC_4km_v1.3.asc.gz"), "{urls:?}");
        assert!(urls[1].ends_with("/2025/ims2025364_00UTC_4km_v1.3.asc.gz"));
    }

    /// Snow round Kiruna and ice round the pole land there in the picture (cells found in a real
    /// day's file, 2026-12-23, by the projection's own formulas).
    #[test]
    fn a_place_s_snow_lies_at_the_place() {
        let mut grid = vec![vec![b'2'; CELLS]; CELLS];
        let mut put = |lat: f64, lon: f64, reach: i64, what: u8| {
            let (c, r) = cell(lat, lon);
            for r in r - reach..=r + reach {
                grid[r as usize][(c - reach) as usize..=(c + reach) as usize].fill(what);
            }
        };
        put(67.86, 20.22, 12, b'4');
        put(89.9, 0.0, 30, b'3');
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"Julian day of IMS data log: 2026357\n").unwrap();
        for row in &grid {
            gz.write_all(row).unwrap();
            gz.write_all(b"\n").unwrap();
        }
        let map = Map::read(gz.finish().unwrap()).unwrap();
        let at = |lat: f64, lon: f64| {
            let (x, y) = ((lon + 180.0) / 360.0 * Map::WIDTH as f64, (90.0 - lat) / 90.0 * Map::HEIGHT as f64);
            let i = 2 * (y as usize * Map::WIDTH + x as usize);
            [map.0[i], map.0[i + 1]]
        };
        assert_eq!(at(67.86, 20.22), [255, 255]);
        assert_eq!((at(55.6, 13.0), at(67.86, -20.22)), ([0, 0], [0, 0]));
        assert_eq!(at(89.9, 100.0), [255, 255]);
        // the projection: the pole in the middle, 80° W straight down
        assert_eq!(cell(90.0, 0.0), (3072, 3072));
        let (c, r) = cell(60.0, -80.0);
        assert_eq!((c, r), (3072, 2272), "3197 km from the pole, where the scale is true");
        assert!(Map::read(b"no gzip".to_vec()).is_err());
    }
}
