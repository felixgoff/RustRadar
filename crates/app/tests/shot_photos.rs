//! Item F2 (the stages 5-7 review's gap 7): a shot's remote pictures. `--screenshot` installs the
//! app's picture loader (`rustradar_app::images::connect_offline`), which serves the `--fixture`
//! folder's `images/<host>/<path>` files and nothing else, so a shot shows the photos and logos
//! its fixture has and never asks the network for the others.
//!
//! - `f2-flight-photo.png`: `--screenshot --ui --fixture DIR --select ID` at 1440 × 900 on the
//!   dark map, the photo of the flight's card (`cdn.jetphotos.com`) read from the folder;
//! - `f2-flight-no-photo.png`: the same folder without `images/`: a flat block in its place.
//!
//! The GPU tests need a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without
//! one they print `skipped: …` and pass.

use crate::common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::NOW_MS;
use common::shots::{gpu, pixel, save};
use egui::Color32;
use rustradar_app::images::FIXTURE_IMAGES;
use rustradar_app::state::aircraft::{FIXTURE_LIVE, FIXTURE_REFERENCE, FIXTURE_TOP};
use rustradar_app::state::flight::FIXTURE_DETAILS;
use rustradar_app::Options;
use rustradar_core::geo::Basemap;
use rustradar_core::model::{
    AircraftImage, AircraftInfo, Airline, Airport, FlightDetails, FlightInfo, FlightProgress, LiveFlight, LiveSnapshot, ReferenceData,
    ScheduleInfo, TrailPoint,
};
use rustradar_map::Gpu;
use rustradar_map::headless::Image;
use rustradar_scene::camera::ViewState;

/// The desktop reference pictures' canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];
/// The flight (SAS1417, Stockholm to Copenhagen).
const ID: u32 = 0x3a8f_21c4;
const LOGO_ID: u32 = 9;
/// The pictures' URLs, as Flightradar24's details name them.
fn photo_url(n: usize) -> String {
    format!("https://cdn.jetphotos.com/400/6/f2-photo-{n}.png")
}

// ------------------------------------------------------------------------------------------------
// the fixture folder

/// An airport from `[name, IATA, ICAO, city, country, time zone]` at `[lat, lon]`.
fn airport(id: u32, [name, iata, icao, city, country, timezone]: [&str; 6], [lat, lon]: [f64; 2]) -> Airport {
    Airport { id, name: name.into(), iata: iata.into(), icao: icao.into(), city: city.into(), country: country.into(), timezone: timezone.into(), size: 100, lat, lon, ..Default::default() }
}

fn reference() -> ReferenceData {
    ReferenceData {
        airlines: vec![Airline { name: "SAS".into(), iata: "SK".into(), icao: "SAS".into() }],
        airports: vec![
            airport(1, ["Stockholm Arlanda Airport", "ARN", "ESSA", "Stockholm", "Sweden", "Europe/Stockholm"], [59.6519, 17.9186]),
            airport(2, ["Copenhagen Kastrup Airport", "CPH", "EKCH", "Copenhagen", "Denmark", "Europe/Copenhagen"], [55.6179, 12.656]),
        ],
        ..Default::default()
    }
}

/// The feed's row, last reported 2 s before the shot.
fn row() -> LiveFlight {
    LiveFlight {
        id: ID,
        lat: 57.62,
        lon: 15.41,
        track: 214,
        alt: 36_000,
        speed: 448,
        timestamp_ms: (NOW_MS - 2_000.0) as u64,
        callsign: "SAS1417".into(),
        flight: "SK1417".into(),
        reg: "SE-ROR".into(),
        typecode: "A20N".into(),
        origin: "ARN".into(),
        destination: "CPH".into(),
        icon: "A320".into(),
        ..Default::default()
    }
}

/// The stream's details: three photos, the schedule with its operator's logo, the progress.
fn details() -> FlightDetails {
    let image = |n: usize| AircraftImage { url: format!("https://www.jetphotos.com/photo/{n}"), copyright: "Jonas Lindqvist".into(), medium: photo_url(n), ..Default::default() };
    let trail = (0..60)
        .map(|i| TrailPoint { timestamp: 1_782_034_980 + i * 52, latitude: 59.65 - i as f32 * 0.034, longitude: 17.92 - i as f32 * 0.042, altitude: (i as i32 * 1400).min(36_000), ground_speed: 448, track: 214, ..Default::default() })
        .collect();
    FlightDetails {
        aircraft: Some(AircraftInfo {
            icao_address: 0x4a_ca8f,
            reg: "SE-ROR".into(),
            typecode: "A20N".into(),
            full_description: "Airbus A320-251N".into(),
            registered_owners: "SAS Scandinavian Airlines".into(),
            images: (1..=3).map(image).collect(),
            ..Default::default()
        }),
        schedule: Some(ScheduleInfo {
            flight_number: "SK1417".into(),
            operated_by_id: LOGO_ID,
            origin_id: 1,
            destination_id: 2,
            scheduled_departure: 1_782_033_900,
            scheduled_arrival: 1_782_038_100,
            actual_departure: 1_782_034_980,
            ..Default::default()
        }),
        progress: Some(FlightProgress {
            traversed_distance: 312_400,
            remaining_distance: 210_600,
            elapsed_time: 1_020,
            remaining_time: 3_120,
            eta: 1_782_039_120,
            great_circle_distance: 523_000,
            mean_flight_time: 4_200,
            flight_stage: "AIRBORNE".into(),
            progress_pct: 60,
            ..Default::default()
        }),
        flight: Some(FlightInfo {
            timestamp_ms: (NOW_MS - 2_000.0) as u64,
            flightid: ID,
            latitude: 57.62,
            longitude: 15.41,
            track: 214,
            altitude: 36_000,
            ground_speed: 448,
            callsign: "SAS1417".into(),
            source: "ADSB".into(),
            ..Default::default()
        }),
        trail,
        ..Default::default()
    }
}

/// `width` × `height` RGBA pixels as a PNG.
fn png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(rgba).unwrap();
    writer.finish().unwrap();
    out
}

/// A 3:2 photo of an aircraft against the sky (item U10's test picture): a gradient, the ground,
/// a pale fuselage.
fn photo(n: usize) -> Vec<u8> {
    let (w, h) = (640usize, 427usize);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let ground = y >= 330;
            let body = (250..270).contains(&y) && (120..520 + n * 10).contains(&x) && y as f32 >= 250.0 - (x as f32 - 120.0) * 0.05;
            let c = if body {
                [235, 235, 240]
            } else if ground {
                [70, 80, 70]
            } else {
                [(90 + y / 6) as u8, (130 + y / 8) as u8, (200 - y / 10) as u8]
            };
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    png(w, h, &rgba)
}

/// The fixture's picture for `url` at the path the loader reads it from (`images/<host>/<path>`).
fn put_picture(dir: &Path, url: &str, bytes: &[u8]) {
    let file = rustradar_app::images::fixture_file(dir, url).expect("a fixture path");
    assert!(file.starts_with(dir.join(FIXTURE_IMAGES)));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

/// A `--fixture` folder named `name` with the flight, its details and, if `pictures`, its photos.
fn folder(name: &str, pictures: bool) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(FIXTURE_DETAILS)).unwrap();
    let snapshot = LiveSnapshot { flights: vec![row()], server_time_ms: NOW_MS as u64, requests: 1, ..Default::default() };
    std::fs::write(dir.join(FIXTURE_LIVE), serde_json::to_vec(&snapshot).unwrap()).unwrap();
    std::fs::write(dir.join(FIXTURE_TOP), b"[]").unwrap();
    std::fs::write(dir.join(FIXTURE_REFERENCE), serde_json::to_vec(&reference()).unwrap()).unwrap();
    std::fs::write(dir.join(FIXTURE_DETAILS).join(format!("{ID}.json")), serde_json::to_vec(&details()).unwrap()).unwrap();
    if pictures {
        for n in 1..=3 {
            put_picture(&dir, &photo_url(n), &photo(n - 1));
        }
    }
    dir
}

/// `--screenshot --ui --fixture dir --select ID` at 1440 × 900 on the dark map at V1.
fn shot(gpu: &Gpu, dir: PathBuf) -> Image {
    let options = Options {
        view: Some(ViewState::INITIAL),
        basemap: Some(Basemap::Dark),
        size: Some(SIZE),
        scale: Some(1.0),
        now_ms: Some(NOW_MS),
        fixture: Some(dir),
        ui: true,
        select: Some(ID),
        wait: Some(Duration::from_secs(30)),
        ..Default::default()
    };
    common::app_shot_with(gpu, &options, |s| s.persisted.settings.theme = "side-cards".into())
}

// ------------------------------------------------------------------------------------------------
// checks

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

/// The photo in the flight's card: 318 × 190 from the card's top (`side-cards`), read at x 1200.
const SKY: [u32; 2] = [1200, 40];
const GROUND: [u32; 2] = [1200, 180];

#[test]
fn the_flight_s_photo_comes_from_the_fixture_folder() {
    let Some(gpu) = gpu() else { return };
    let image = shot(&gpu, folder("f2-photos", true));
    save(&image, "f2-flight-photo.png");
    let sky = pixel(&image, SKY[0], SKY[1]);
    assert!(sky[2] > sky[0] + 60, "the sky of the fixture's picture: {sky:?}");
    let ground = pixel(&image, GROUND[0], GROUND[1]);
    assert!(ground[1] >= ground[2] && ground[2] < 90, "its ground: {ground:?}");
}

#[test]
fn without_the_pictures_the_photo_is_its_block() {
    let Some(gpu) = gpu() else { return };
    let image = shot(&gpu, folder("f2-no-photos", false));
    save(&image, "f2-flight-no-photo.png");
    let [sky, ground] = [SKY, GROUND].map(|[x, y]| pixel(&image, x, y));
    assert!(sky.iter().zip(ground).all(|(a, b)| a.abs_diff(b) <= 1), "a flat block: {sky:?}, {ground:?}");
    assert_ne!(sky, rgb(common::PANEL), "lighter than the card");
}
