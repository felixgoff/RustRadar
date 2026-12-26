//! How green the land is now, the world over: NASA's 16-day vegetation index (NDVI, VIIRS on NOAA-20) as
//! GIBS draws it, some three weeks behind. [`crate::clouds::Feed`] gets it; the realistic ground colours
//! itself by it (`map::layers::ground`).
//!
//! The Earth's own picture there is of a July (NASA's Blue Marble, 2004), so what counts from far off is
//! how much greener or barer a place is than in July: [`JULY`], the same picture of 12 July 2026.

use std::collections::HashMap;
use std::sync::Arc;

use crate::CmdResult;
use crate::clouds::Spec;

/// Who to credit.
pub const ATTRIBUTION: &str = "Plant colour: NASA GIBS (VIIRS)";

/// Texels from 180° W and the North Pole to 180° E and the South Pole.
pub const SIZE: [u32; 2] = [2048, 1024];

/// The newest there is (no time asked for).
const URL: &str = "https://gibs.earthdata.nasa.gov/wms/epsg4326/best/wms.cgi?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&SRS=EPSG:4326&BBOX=-180,-90,180,90&WIDTH=2048&HEIGHT=1024&FORMAT=image/png&TRANSPARENT=true&STYLES=&LAYERS=VIIRS_NOAA20_L3_NDVI_16Day";

/// [`URL`] with `&TIME=2026-07-12`, as it came.
const JULY: &[u8] = include_bytes!("../../../assets/realistic/plants.july.png");

pub const FEED: Spec<Map> = Spec { urls: |_| vec![URL.to_owned()], fixture: "plants/ndvi.png", refresh_ms: 24.0 * 3_600_000.0, read };

/// Two bytes at each place of [`SIZE`]: how much greener than in July (128 as green, 255 all of the
/// index more, 1 all of it less), and how dry (0 green to 255 straw). Where nothing is known, `[128, 0]`.
pub type Map = Arc<[u8]>;

fn read(png: Vec<u8>) -> CmdResult<Map> {
    let (now, july) = (index(&png)?, index(JULY)?);
    if now.iter().all(Option::is_none) {
        return Err("the plant picture is empty".into());
    }
    Ok(now.iter().zip(&july).flat_map(|(now, july)| {
        let change = now.zip(*july).map_or(0.0, |(now, july)| f64::from(now) - f64::from(july));
        let green = now.map_or(1.0, |v| ((f64::from(v) / 255.0 - BARE) / (GREEN - BARE)).clamp(0.0, 1.0));
        [(128.0 + change / 2.0).round() as u8, (255.0 * (1.0 - green)).round() as u8]
    }).collect())
}

/// Grass is straw up to the first index and green from the second.
const BARE: f64 = 0.2;
const GREEN: f64 = 0.5;

/// A picture's index at each place, 0 to 255 for 0 to 1; none where it has none (sea, polar night) or a
/// colour that is not in [`COLOURS`].
fn index(png: &[u8]) -> CmdResult<Vec<Option<u8>>> {
    let picture = image::load_from_memory(png).map_err(|e| format!("the plant picture: {e}"))?.into_rgba8();
    if [picture.width(), picture.height()] != SIZE {
        return Err(format!("the plant picture is {} by {}", picture.width(), picture.height()));
    }
    let of: HashMap<[u8; 3], u8> = COLOURS.into_iter().collect();
    Ok(picture.pixels().map(|p| of.get(&[p[0], p[1], p[2]]).copied().filter(|_| p[3] == 255)).collect())
}

/// GIBS's colours for the index (`colormaps/v1.3/MODIS_L3_NDVI.xml`), each with the middle of its values.
#[rustfmt::skip]
const COLOURS: [([u8; 3], u8); 140] = [
    ([241, 236, 236], 1), ([241, 236, 237], 2), ([239, 231, 231], 3), ([239, 231, 232], 4), ([236, 226, 226], 6), ([236, 226, 227], 7),
    ([226, 216, 216], 8), ([226, 216, 217], 10), ([225, 217, 212], 11), ([225, 217, 213], 12), ([224, 218, 210], 13), ([224, 218, 211], 15),
    ([221, 213, 203], 16), ([221, 213, 204], 17), ([229, 219, 205], 19), ([229, 219, 206], 20), ([225, 210, 197], 21), ([225, 210, 198], 22),
    ([223, 206, 193], 24), ([223, 206, 194], 25), ([221, 201, 188], 26), ([221, 201, 189], 27), ([215, 196, 179], 29), ([215, 196, 180], 30),
    ([209, 192, 171], 31), ([209, 192, 172], 33), ([205, 186, 158], 34), ([205, 186, 159], 35), ([200, 181, 165], 36), ([200, 181, 166], 38),
    ([192, 176, 150], 39), ([192, 176, 151], 40), ([185, 171, 155], 41), ([185, 171, 156], 43), ([180, 165, 149], 44), ([180, 165, 150], 45),
    ([176, 159, 142], 47), ([176, 159, 143], 48), ([176, 155, 137], 49), ([176, 155, 138], 50), ([177, 152, 131], 52), ([177, 152, 132], 53),
    ([176, 149, 125], 54), ([176, 149, 126], 55), ([176, 146, 120], 57), ([176, 146, 121], 58), ([172, 141, 115], 59), ([172, 141, 116], 61),
    ([169, 137, 110], 62), ([169, 137, 111], 63), ([165, 132, 104], 64), ([165, 132, 105], 66), ([161, 128, 99], 67), ([161, 128, 100], 68),
    ([157, 124, 94], 70), ([157, 124, 95], 71), ([154, 110, 89], 72), ([154, 110, 90], 73), ([150, 90, 70], 75), ([150, 90, 71], 76),
    ([191, 222, 119], 77), ([191, 222, 120], 79), ([176, 207, 104], 81), ([176, 207, 105], 83), ([167, 204, 75], 85), ([167, 204, 76], 87),
    ([164, 198, 61], 89), ([164, 198, 62], 91), ([160, 192, 48], 93), ([160, 192, 49], 95), ([150, 186, 32], 97), ([150, 186, 33], 99),
    ([143, 183, 21], 100), ([143, 183, 22], 102), ([135, 179, 10], 104), ([135, 179, 11], 106), ([128, 176, 5], 108), ([128, 176, 6], 110),
    ([120, 173, 0], 112), ([120, 173, 1], 114), ([110, 170, 0], 116), ([110, 170, 1], 118), ([100, 166, 0], 120), ([100, 166, 1], 121),
    ([93, 163, 0], 123), ([93, 163, 1], 125), ([86, 161, 0], 127), ([86, 161, 1], 129), ([82, 152, 0], 131), ([82, 152, 1], 133),
    ([83, 151, 0], 135), ([83, 151, 1], 137), ([78, 148, 0], 139), ([78, 148, 1], 141), ([72, 144, 0], 143), ([72, 144, 1], 144),
    ([67, 141, 0], 146), ([67, 141, 1], 148), ([62, 138, 0], 150), ([62, 138, 1], 152), ([57, 135, 0], 154), ([57, 135, 1], 157),
    ([51, 131, 0], 159), ([51, 131, 1], 162), ([46, 128, 0], 165), ([46, 128, 1], 167), ([41, 125, 0], 170), ([41, 125, 1], 172),
    ([33, 120, 0], 175), ([33, 120, 1], 177), ([29, 117, 0], 180), ([29, 117, 1], 182), ([25, 115, 0], 185), ([25, 115, 1], 187),
    ([18, 110, 0], 190), ([18, 110, 1], 193), ([10, 105, 0], 195), ([10, 105, 1], 198), ([8, 103, 0], 200), ([8, 103, 1], 203),
    ([5, 100, 0], 205), ([5, 100, 1], 208), ([0, 100, 0], 210), ([0, 100, 1], 213), ([0, 96, 0], 216), ([0, 96, 1], 218),
    ([0, 90, 0], 221), ([0, 90, 1], 223), ([0, 84, 0], 226), ([0, 84, 1], 228), ([0, 72, 0], 231), ([0, 72, 1], 233),
    ([0, 60, 0], 236), ([0, 60, 1], 238), ([0, 54, 0], 241), ([0, 54, 1], 244), ([0, 36, 0], 246), ([0, 36, 1], 249),
    ([0, 24, 0], 251), ([0, 24, 1], 254),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn at(map: &[u8], lat: f64, lon: f64) -> [u8; 2] {
        let (x, y) = ((lon + 180.0) / 360.0 * f64::from(SIZE[0]), (90.0 - lat) / 180.0 * f64::from(SIZE[1]));
        let i = 2 * (y as usize * SIZE[0] as usize + x as usize);
        [map[i], map[i + 1]]
    }

    #[test]
    fn july_is_as_green_as_july_and_a_bare_world_is_browner() {
        let map = read(JULY.to_vec()).unwrap();
        assert_eq!(map.len(), (2 * SIZE[0] * SIZE[1]) as usize);
        assert!(map.iter().step_by(2).all(|&c| c == 128));
        // the Sahara, Uppland's woods and the Atlantic
        assert_eq!((at(&map, 24.0, 10.0)[1], at(&map, 60.0, 17.6)[1], at(&map, 40.0, -30.0)), (255, 0, [128, 0]));

        // the same bare ground (0.09) everywhere, but half of the world unknown and a strip of no colour of NASA's
        let bare = COLOURS.iter().min_by_key(|(_, v)| v.abs_diff(24)).unwrap().0;
        let picture = image::RgbaImage::from_fn(SIZE[0], SIZE[1], |x, y| match (x < SIZE[0] / 2, y < 200) {
            (true, _) => image::Rgba([0; 4]),
            (_, true) => image::Rgba([1, 2, 3, 255]),
            _ => image::Rgba([bare[0], bare[1], bare[2], 255]),
        });
        let mut png = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let map = read(png.into_inner()).unwrap();
        let [change, dry] = at(&map, 50.0, 20.0);
        assert!(change < 90 && dry == 255, "{change} {dry}");
        assert_eq!((at(&map, 24.0, 10.0)[0].abs_diff(128) < 6, at(&map, 40.0, -100.0), at(&map, 70.0, 25.0)), (true, [128, 0], [128, 0]));
    }

    #[test]
    fn what_is_no_plant_picture_is_refused() {
        assert!(read(b"<ServiceException/>".to_vec()).is_err());
        for (w, h) in [(8, 4), (SIZE[0], SIZE[1])] {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(w, h).write_to(&mut png, image::ImageFormat::Png).unwrap();
            assert!(read(png.into_inner()).is_err(), "{w} by {h}, empty");
        }
    }
}
