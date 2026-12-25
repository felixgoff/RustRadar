//! Where lightning struck a few minutes ago, over Europe, Africa and the Atlantic: EUMETSAT's Lightning
//! Imager on Meteosat (EUMETView), a new picture every five minutes, about twenty minutes behind. It has
//! the areas the flashes lit, 7 km a pixel at best, not where a bolt came down. [`crate::clouds::Feed`]
//! gets it.

use std::io::Cursor;
use std::sync::Arc;

use crate::CmdResult;
use crate::clouds::Spec;

/// Who to credit.
pub const ATTRIBUTION: &str = "Lightning: © EUMETSAT";

/// The picture's edges east, west, north and south, degrees: all the imager sees.
const EDGE: f32 = 70.0;

pub const FEED: Spec<Places> = Spec {
    urls: |_| {
        vec![
            "https://view.eumetsat.int/geoserver/wms?service=WMS&version=1.3.0&request=GetMap&layers=mtg_fd:li_afa&styles=&crs=EPSG:4326&bbox=-70,-70,70,70&width=2048&height=2048&format=image/png&transparent=true"
                .to_owned(),
        ]
    },
    fixture: "lightning/li_afa.png",
    refresh_ms: 5.0 * 60_000.0,
    read: places,
};

/// The places with lightning, `[lon, lat]`.
pub type Places = Arc<[[f32; 2]]>;

/// The middle of each pixel of the picture that is not clear.
fn places(png: Vec<u8>) -> CmdResult<Places> {
    let mut reader = image::ImageReader::new(Cursor::new(&png)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| format!("the lightning picture: {e}"))?.into_rgba8();
    let [w, h] = [picture.width() as f32, picture.height() as f32];
    let lit = picture.enumerate_pixels().filter(|(_, _, p)| p[3] > 0);
    Ok(lit.map(|(x, y, _)| [((x as f32 + 0.5) / w * 2.0 - 1.0) * EDGE, (1.0 - (y as f32 + 0.5) / h * 2.0) * EDGE]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lit_pixel_is_a_place_and_a_clear_picture_has_none() {
        let png = |lit: Option<(u32, u32)>| {
            let mut picture = image::RgbaImage::new(140, 140);
            if let Some((x, y)) = lit {
                picture.put_pixel(x, y, image::Rgba([255, 200, 0, 255]));
            }
            let mut out = Vec::new();
            picture.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
            out
        };
        assert!(places(png(None)).unwrap().is_empty());
        // the degree from 13° E and 55° N
        assert_eq!(&*places(png(Some((83, 14)))).unwrap(), &[[13.5, 55.5]]);
        assert!(places(b"<ServiceExceptionReport/>".to_vec()).is_err());
    }
}
