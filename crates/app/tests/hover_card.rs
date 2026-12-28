//! Item U18's acceptance (plan stage 7; doc 06 §18.1, doc 03 §10.4): the hover card.
//!
//! - `the_cards`: through egui, four fixture cards: the card at the pointer + 16; the photo slot
//!   open while loading, the picture with its credit once in, shut without one; the rows, the
//!   type chip, the registration, the logo tile, the track, the numbers, a long callsign cut;
//! - `the_card_through_the_window`: through the window's engine with the shell on (the synthetic
//!   snapshot as the `--fixture` folder, its `flight_details/{id}.json` written for the aircraft
//!   hovered): the pointer over an aircraft shows the card at once, loading; after the 300 ms
//!   dwell the details' logo and progress are in; off the aircraft the card goes.
//!   `u18-window-{loading,ready}.png`.
//!
//! The window's test needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`);
//! without one it prints `skipped: …` and passes.

use crate::common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::NOW_MS;
use common::fixtures;
use common::shots::{gpu, save};
use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError};
use egui::{ColorImage, Pos2, RawInput, Rect, SizeHint, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::pick::{HoverCard, Progress};
use rustradar_app::state::{AppState, Startup};
use rustradar_app::ui::hover_card::{self, Painted};
use rustradar_app::ui::theme;
use rustradar_core::geo::Basemap;
use rustradar_core::hover::{HoverInfo, HoverStatus};
use rustradar_core::model::{AircraftImage, AircraftInfo, FlightDetails, FlightProgress, LiveFlight, ScheduleInfo, airline_logo_url};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::{ViewState, viewport_for};
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, WindowEvent};

/// The desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];
/// The photo's URI (a JetPhotos thumbnail's form) and the logo's airline.
const PHOTO: &str = "https://cdn.jetphotos.com/200/5/1_tb.jpg";
const LOGO_ID: u32 = 81;

/// The fixture photo, 200 × 133 (a JetPhotos thumbnail's size): red across, green down, blue 128.
fn photo() -> ColorImage {
    let (w, h) = (200usize, 133usize);
    let rgba: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| [(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, 128, 255])).collect();
    ColorImage::from_rgba_unmultiplied([w, h], &rgba)
}

/// The fixture logo, 140 × 50: a red block from (10, 10) to (130, 40) on transparency.
fn logo() -> ColorImage {
    let (w, h) = (140usize, 50usize);
    let mut rgba = vec![0u8; w * h * 4];
    for y in 10..40 {
        for x in 10..130 {
            rgba[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[200, 30, 40, 255]);
        }
    }
    ColorImage::from_rgba_unmultiplied([w, h], &rgba)
}

/// Serves the fixture's pictures to egui's image loading for their remote URIs, standing in for
/// `app::images` (whose own tests fetch through a local HTTP server).
struct Pictures(HashMap<String, Arc<ColorImage>>);

impl Pictures {
    fn new() -> Self {
        Pictures(HashMap::from([(PHOTO.to_owned(), Arc::new(photo())), (airline_logo_url(LOGO_ID), Arc::new(logo()))]))
    }
}

impl ImageLoader for Pictures {
    fn id(&self) -> &str {
        "rustradar::tests::hover_card::pictures"
    }

    fn load(&self, _ctx: &egui::Context, uri: &str, _size_hint: SizeHint) -> ImageLoadResult {
        self.0.get(uri).map(|image| ImagePoll::Ready { image: image.clone() }).ok_or(LoadError::NotSupported)
    }

    fn forget(&self, _uri: &str) {}

    fn forget_all(&self) {}

    fn byte_size(&self) -> usize {
        0
    }
}

/// Passes of `card` at egui times 0–2 s (the photo fades in over 160 ms) in a fresh context:
/// what the card drew.
fn settle(card: &HoverCard) -> Painted {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    ctx.add_image_loader(Arc::new(Pictures::new()));
    let mut painted = None;
    for time in [0.0, 1.0, 2.0] {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| painted = hover_card::ui(ui.ctx(), Some(card)));
        output.textures_delta.clear();
    }
    painted.expect("a card")
}

fn flight() -> LiveFlight {
    LiveFlight {
        id: 1,
        lat: 59.6,
        lon: 17.9,
        track: 200,
        alt: 34_000,
        speed: 451,
        callsign: "SAS1417".into(),
        flight: "SK1417".into(),
        reg: "SE-ROM".into(),
        typecode: "A20N".into(),
        origin: "ARN".into(),
        destination: "CPH".into(),
        ..Default::default()
    }
}

/// The four cards, the pointer at (400, 300).
fn cards() -> Vec<(&'static str, HoverCard)> {
    let base = HoverCard {
        flight: flight(),
        from: "Stockholm".into(),
        to: "Copenhagen".into(),
        progress: Some(Progress { value: 0.42, measured: false }),
        info: None,
        status: HoverStatus::Loading,
        pointer: [400.0, 300.0],
    };
    let image = AircraftImage { copyright: "Jonas Lindqvist".into(), thumbnail: PHOTO.into(), ..Default::default() };
    let ready = HoverCard {
        progress: Some(Progress { value: 0.42, measured: true }),
        info: Some(HoverInfo { images: vec![image], logo_id: LOGO_ID, progress_pct: Some(42) }),
        status: HoverStatus::Ready,
        ..base.clone()
    };
    let plain = HoverCard {
        flight: LiveFlight { callsign: "AVERYLONGCALLSIGN12345".into(), flight: String::new(), alt: 0, speed: 12, on_ground: true, origin: String::new(), ..flight() },
        from: String::new(),
        progress: None,
        info: Some(HoverInfo { images: Vec::new(), logo_id: LOGO_ID, progress_pct: None }),
        status: HoverStatus::Ready,
        ..base.clone()
    };
    let bare = HoverCard {
        flight: LiveFlight { callsign: String::new(), flight: String::new(), reg: String::new(), typecode: String::new(), alt: 975, speed: 140, origin: String::new(), destination: String::new(), ..flight() },
        from: String::new(),
        to: String::new(),
        progress: None,
        info: None,
        status: HoverStatus::Unavailable,
        ..base.clone()
    };
    vec![("loading", base), ("ready", ready), ("plain", plain), ("bare", bare)]
}

#[test]
fn the_cards() {
    for (name, card) in cards() {
        let p = settle(&card);
        // the corner at the pointer + 16
        assert_eq!(p.rect.min, Pos2::new(416.0, 316.0), "{name}");
        match name {
            "loading" | "ready" => {
                assert!(p.slot.height() > 0.0, "{name}: the slot open");
                assert!(p.body.top() >= p.slot.bottom(), "{name}: the body under the photo");
                assert!(p.chip.is_some() && p.reg.is_some() && p.route.is_some() && p.track.is_some() && p.fill.is_some(), "{name}");
            }
            _ => {
                assert_eq!(p.slot.height(), 0.0, "{name}: the slot shut");
                assert_eq!(p.body.top(), p.rect.top(), "{name}");
            }
        }
        match name {
            "loading" => {
                assert_eq!(p.picture, None);
                assert_eq!(p.logo, None);
            }
            "ready" => {
                assert_eq!(p.picture, Some(1.0));
                assert_eq!(p.credit.as_deref(), Some("© Jonas Lindqvist"));
                assert!(p.logo.is_some() && p.logo_picture.is_some(), "the logo");
            }
            "plain" => {
                // the callsign gives way to the others, cut with …
                assert!(p.callsign_text.ends_with('…'), "{}", p.callsign_text);
                assert!(p.chip.is_some() && p.reg.is_some() && p.logo.is_some());
                assert_eq!(p.route_text, "To Copenhagen");
                assert_eq!(p.track, None);
                assert_eq!(p.numbers_text, "On ground · 12 kt");
            }
            "bare" => {
                assert_eq!(p.callsign_text, "No callsign");
                assert_eq!((p.chip, p.reg, p.logo, p.route), (None, None, None, None));
                assert_eq!(p.numbers_text, "975 ft · 140 kt");
            }
            _ => unreachable!(),
        }
        // the parts in the card, one under another
        assert!(p.rect.contains_rect(p.body), "{name}: {:?} in {:?}", p.body, p.rect);
        assert!(p.numbers.top() >= p.callsign.bottom(), "{name}: the numbers under the callsign");
    }
}

// ------------------------------------------------------------------------------------------------
// through the window

/// The window's canvas, CSS px.
const WINDOW: [u32; 2] = [1100, 720];
/// Stockholm at zoom 9 (plan section 8's V3).
const V3: ViewState = ViewState { latitude: 59.33, longitude: 18.07, zoom: 9.0, pitch: 0.0, bearing: 0.0, position: None };

/// The window's frames, drawn offscreen, with the shell.
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
}

impl Window {
    fn new(gpu: &Gpu, state: AppState) -> Window {
        let mut engine = Engine::new(gpu, FORMAT, state);
        engine.shell = true;
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.egui.add_image_loader(Arc::new(Pictures::new()));
        Window { engine, target: Offscreen::new(gpu, WINDOW), egui_s: 0.0 }
    }

    fn frame(&mut self, gpu: &Gpu, now: f64) -> Image {
        let mut input = egui::RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WINDOW[0] as f32, WINDOW[1] as f32))),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), WINDOW, 1.0, input, now);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the frame");
        self.target.read(gpu).expect("read back")
    }

    fn settle(&mut self, gpu: &Gpu, now: f64) -> Image {
        let started = std::time::Instant::now();
        loop {
            self.frame(gpu, now);
            if !self.engine.map.pending() || started.elapsed() > rustradar_map::headless::MAX_WAIT {
                return self.frame(gpu, now);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn move_to(&mut self, [x, y]: [f64; 2], now: f64) {
        let event = WindowEvent::CursorMoved { device_id: DeviceId::dummy(), position: PhysicalPosition::new(x, y) };
        self.engine.window_event(&event, 1.0, now);
    }
}

/// A `--fixture` folder holding the synthetic snapshot as `live_flights.json`.
fn snapshot_folder() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("u18-synthetic");
    fixtures::write_fixture(&dir, &fixtures::synthetic_snapshot(NOW_MS)).expect("the fixture folder");
    dir
}

/// Writes `flight_details/{id}.json` into `folder`: a photo, an airline and a measured progress.
fn write_details(folder: &Path, id: u32) {
    let details = FlightDetails {
        aircraft: Some(AircraftInfo { images: vec![AircraftImage { copyright: "Jonas Lindqvist".into(), thumbnail: PHOTO.into(), ..Default::default() }], ..Default::default() }),
        schedule: Some(ScheduleInfo { painted_as_id: LOGO_ID, ..Default::default() }),
        progress: Some(FlightProgress { traversed_distance: 300_000, remaining_distance: 400_000, progress_pct: 43, ..Default::default() }),
        ..Default::default()
    };
    let dir = folder.join("flight_details");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(&details).unwrap()).unwrap();
}

/// The icon farthest from every other aircraft in the part of the map the shell leaves free, with
/// room for the card right of and below it.
fn lone_icon(engine: &Engine) -> (u32, [f64; 2]) {
    let state = &engine.state;
    let viewport = viewport_for(&state.controller.view(), state.controller.size());
    let aircraft = &engine.map.scene().aircraft.scene;
    let spots: Vec<(u32, [f64; 2])> = aircraft
        .icons
        .iter()
        .map(|i| (i.id, i.position))
        .chain(aircraft.groups.iter().flat_map(|g| g.instances.iter().map(|m| (m.id, m.position))))
        .map(|(id, p)| {
            let [x, y, _] = viewport.project(p);
            (id, [x, y])
        })
        .collect();
    let free = |[x, y]: [f64; 2]| (360.0..700.0).contains(&x) && (90.0..380.0).contains(&y);
    let (id, at, clear) = spots
        .iter()
        .filter(|(_, at)| free(*at))
        .map(|&(id, at)| {
            let clear = spots.iter().filter(|(other, _)| *other != id).map(|(_, p)| (p[0] - at[0]).hypot(p[1] - at[1])).fold(f64::INFINITY, f64::min);
            (id, at, clear)
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .expect("an aircraft in the free part of the map");
    assert!(clear > 40.0, "no aircraft within 40 px of {id}: {clear}");
    (id, at.map(f64::round))
}

#[test]
fn the_card_through_the_window() {
    let Some(shared) = gpu() else { return };
    let gpu = &*shared;
    let folder = snapshot_folder();
    let startup = Startup { basemap: Some(Basemap::Dark), fixture: Some(folder.clone()), demo: false };
    let mut state = AppState::new(startup, None, None, None, V3, WINDOW.map(f64::from));
    state.poll(NOW_MS);
    let mut window = Window::new(gpu, state);
    window.settle(gpu, NOW_MS);
    let (id, at) = lone_icon(&window.engine);
    write_details(&folder, id);

    // over the aircraft: the card at once, loading (the slot open, flat), at the pointer + 16
    window.move_to(at, NOW_MS);
    window.frame(gpu, NOW_MS);
    let loading = window.frame(gpu, NOW_MS + 10.0);
    save(&loading, "u18-window-loading.png");
    let card = window.engine.state.hover_card(NOW_MS + 10.0).expect("a card for the hovered aircraft");
    assert_eq!(card.flight.id, id);
    assert_eq!(card.status, HoverStatus::Loading);

    // the dwell is up: the details are asked for and answered from the fixture folder
    for step in 1..=8 {
        window.frame(gpu, NOW_MS + 100.0 * f64::from(step));
    }
    let card = window.engine.state.hover_card(NOW_MS + 800.0).expect("still a card");
    assert_eq!(card.status, HoverStatus::Ready);
    assert_eq!(card.progress, Some(Progress { value: 0.43, measured: true }));
    assert_eq!(card.info.as_ref().map(|i| i.logo_id), Some(LOGO_ID));
    let ready = window.frame(gpu, NOW_MS + 900.0);
    save(&ready, "u18-window-ready.png");

    // off the aircraft onto empty map, twice: the card goes
    window.move_to([at[0], at[1] + 300.0], NOW_MS + 1000.0);
    window.frame(gpu, NOW_MS + 1000.0);
    window.move_to([at[0] + 1.0, at[1] + 300.0], NOW_MS + 1000.0);
    window.frame(gpu, NOW_MS + 1000.0);
    assert!(window.engine.state.hover_card(NOW_MS + 1000.0).is_none());
}
