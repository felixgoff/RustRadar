//! Item U19's acceptance (plan stage 7; doc 06 §2.2, §2.4–2.5, §3.12, §17, §19.1): the phone
//! layout as the window's engine draws it over the map at 390 × 844.
//!
//! - with a 47 px top and 34 px bottom safe area injected, the list's sheet at `peek`, `half` and
//!   `full` (`u19-sheet-{peek,half,full}.png`): the bar under the notch, the sheet's heights, the
//!   home bar's padding under the content, the rail riding on the sheet;
//! - a flight's details in the sheet (`u19-flight-{peek,full}.png`): the bar gone, the strip, the
//!   route and the footer at `peek`, the rest under the route when raised;
//! - the Settings menu as a sheet of its own (`u19-menu.png`).
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::shots::{Rect, bounds, gpu, pixel, save};
use common::{NOW_MS, fixtures};
use egui::{Color32, Pos2, SafeAreaInsets, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::flight::SelectOptions;
use rustradar_app::state::shortcuts::{Menu, Open};
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::sheet::Detent;
use rustradar_app::ui::theme;
use rustradar_core::geo::Basemap;
use rustradar_core::settings::Mode;
use rustradar_core::model::{FlightDetails, FlightProgress};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::ViewState;

/// A phone's canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [390, 844];

fn insets(top: f32, bottom: f32) -> SafeAreaInsets {
    SafeAreaInsets(egui::epaint::MarginF32 { left: 0.0, right: 0.0, top, bottom })
}

/// The window: the engine with the shell on, drawing onto an offscreen target.
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
    insets: SafeAreaInsets,
    size: [u32; 2],
}

impl Window {
    fn new(gpu: &Gpu, state: AppState, insets: SafeAreaInsets) -> Self {
        Window::sized(gpu, state, insets, SIZE)
    }

    fn sized(gpu: &Gpu, state: AppState, insets: SafeAreaInsets, size: [u32; 2]) -> Self {
        let mut engine = Engine::new(gpu, FORMAT, state);
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.shell = true;
        engine.draw = false;
        Window { engine, target: Offscreen::new(gpu, size), egui_s: 0.0, insets, size }
    }

    /// A frame at local time `now`, egui's clock a quarter of a second on (every transition of
    /// 220 ms is over by the next).
    fn frame(&mut self, gpu: &Gpu, now: f64) {
        let mut input = egui::RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(self.size[0] as f32, self.size[1] as f32))),
            safe_area_insets: Some(self.insets),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), self.size, 1.0, input, now);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the frame");
    }

    /// Frames until the map's tiles are in.
    fn settle(&mut self, gpu: &Gpu, now: f64) {
        let started = std::time::Instant::now();
        loop {
            self.frame(gpu, now);
            if !self.engine.map.pending() || started.elapsed() > rustradar_map::headless::MAX_WAIT {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Frames for the UI to settle (the sheet measures its summary in one, eases in the next, the
    /// rail follows it in the one after), the last one drawn and read back.
    fn shot(&mut self, gpu: &Gpu, now: f64) -> Image {
        for _ in 0..4 {
            self.frame(gpu, now);
        }
        self.engine.draw = true;
        self.frame(gpu, now);
        self.engine.draw = false;
        self.target.read(gpu).expect("read back")
    }
}

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

fn lum(p: [u8; 4]) -> f64 {
    (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
}

fn near(p: [u8; 4], c: Color32, tolerance: u8) -> bool {
    (0..3).all(|i| p[i].abs_diff(rgb(c)[i]) <= tolerance)
}

/// The first row from `y0` down at column `x` whose pixel is `c` (within 3 levels).
fn row_of(image: &Image, x: u32, y0: u32, y1: u32, c: Color32) -> Option<u32> {
    (y0..y1).find(|&y| near(pixel(image, x, y), c, 3))
}

/// The first column from `x0` right on row `y` whose pixel is `c` (within 3 levels).
fn column_of(image: &Image, y: u32, x0: u32, x1: u32, c: Color32) -> Option<u32> {
    (x0..x1).find(|&x| near(pixel(image, x, y), c, 3))
}

/// The sheet's top border, from its handle's pill (36 × 4 of `--line-control` in the middle of the
/// 22 px under the border): the dark map's land is `--surface`'s colour, so the border alone does
/// not say where the sheet begins. Checks the border's row and the handle's fill.
fn sheet_top(image: &Image) -> u32 {
    let pill = |y: u32| (180..210).all(|x| (y..y + 4).all(|y| near(pixel(image, x, y), theme::LINE_CONTROL, 16)));
    let pill_y = (20..SIZE[1] - 10).rev().find(|&y| pill(y)).expect("the handle's pill");
    let top = pill_y - 10;
    // (left of the dev readout, right of the 12 px corner)
    assert!(near(pixel(image, 20, top), theme::LINE, 3), "the sheet's border at {top}: {:?}", pixel(image, 20, top));
    for y in [top + 1, top + 8, top + 16] {
        assert!(near(pixel(image, 100, y), theme::SURFACE, 3), "the handle's fill at {y}: {:?}", pixel(image, 100, y));
    }
    top
}

fn dark_state(startup: Startup) -> AppState {
    AppState::new(Startup { basemap: Some(Basemap::Dark), ..startup }, None, None, None, ViewState::INITIAL, SIZE.map(f64::from))
}

/// The list's sheet at each detent with a 47 px notch and a 34 px home bar.
#[test]
fn peek_half_and_full_with_the_safe_areas() {
    let Some(gpu) = gpu() else { return };
    let mut window = Window::new(&gpu, dark_state(Startup::default()), insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    // (content heights: 90; round(844 / 2); 844 − 64, held to 844 − 64 − 47 − 34)
    for (detent, content, name) in [(Detent::Peek, 90, "peek"), (Detent::Half, 422, "half"), (Detent::Full, 699, "full")] {
        window.engine.state.apply(Action::Sheet(detent), NOW_MS);
        let image = window.shot(&gpu, NOW_MS);
        save(&image, &format!("u19-sheet-{name}.png"));
        let top = 844 - 34 - content - 1;
        assert_eq!(sheet_top(&image), top, "the sheet's top at {name}");
        // the home bar's padding is the sheet's own fill, to the window's bottom
        assert_eq!(pixel(&image, 200, 843), rgb(theme::SURFACE), "under the content at {name}");
        // the bar under the notch: its border at 47
        assert_eq!(row_of(&image, 100, 0, 80, theme::LINE), Some(47), "the top bar at {name}");
        // the rail rides 24 above the sheet, 8 from the right (at full it is under the sheet)
        if detent != Detent::Full {
            let bottom = top - 24 - 1;
            assert_eq!(column_of(&image, bottom - 10, 340, 390, theme::LINE).map(|x| x + 38), Some(390 - 8), "the rail's left at {name}");
            assert_eq!(pixel(&image, 360, bottom), rgb(theme::LINE), "the rail's bottom border at {name}");
            assert_eq!(pixel(&image, 360, bottom - 1), rgb(theme::SURFACE), "inside the rail at {name}");
            assert!(!near(pixel(&image, 360, bottom + 1), theme::LINE, 3), "the rail's bottom at {name}");
        }
    }
    // the filter panel open in the full sheet: its own card 8 px in, the list under it
    window.engine.state.apply(Action::ToggleOpen(Open::Filters), NOW_MS);
    let image = window.shot(&gpu, NOW_MS);
    save(&image, "u19-sheet-filters.png");
    let top = 844 - 34 - 699 - 1;
    // under the head (22 + 36): the card's top border from x 8 to 381
    let card = (top + 58..top + 80).find(|&y| near(pixel(&image, 100, y), theme::LINE, 3)).expect("the filter card's top");
    assert_eq!(column_of(&image, card + 20, 0, 40, theme::LINE), Some(8), "the card's left");
    assert_eq!(pixel(&image, 381, card + 20), rgb(theme::LINE), "the card's right");
    assert_eq!(pixel(&image, 4, card + 20), rgb(theme::SURFACE), "the sheet's fill beside it");
}

/// A `--fixture` folder holding the synthetic snapshot, with details for flight `id`.
fn flight_folder(id: u32) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("u19-synthetic");
    fixtures::write_fixture(&dir, &fixtures::synthetic_snapshot(NOW_MS)).expect("the fixture folder");
    let details = FlightDetails { progress: Some(FlightProgress { traversed_distance: 300_000, remaining_distance: 400_000, progress_pct: 43, ..Default::default() }), ..Default::default() };
    let folder = dir.join("flight_details");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{id}.json")), serde_json::to_vec(&details).unwrap()).unwrap();
    dir
}

/// A flight's details in the sheet: lowered to the strip, the route and the footer, the bar gone;
/// raised, the tabs under the route.
#[test]
fn a_flight_in_the_sheet() {
    let Some(gpu) = gpu() else { return };
    let id = fixtures::FIRST_ID;
    let startup = Startup { fixture: Some(flight_folder(id)), ..Default::default() };
    let mut state = dark_state(startup);
    state.poll(NOW_MS);
    state.poll(NOW_MS + 16.0);
    assert!(state.aircraft.snapshot().is_some(), "the fixture's snapshot");
    let mut window = Window::new(&gpu, state, insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    window.engine.state.apply(Action::Sheet(Detent::Half), NOW_MS);
    window.frame(&gpu, NOW_MS);
    window.engine.state.select_flight(Some(id), SelectOptions::default(), NOW_MS);
    let image = window.shot(&gpu, NOW_MS + 100.0);
    save(&image, "u19-flight-peek.png");
    assert_eq!(window.engine.state.sheet.detent(), Detent::Peek, "a detail opens lowered");
    // the bar has slid away: nothing of its border under the notch
    assert_eq!(row_of(&image, 100, 40, 120, theme::LINE_CONTROL), None, "the search field");
    // the sheet holds the handle, the strip, the route and the footer: the strip's close button
    // near its top, the footer's top rule a footer above the home bar
    let top = sheet_top(&image);
    assert!(top > 400 && top < 700, "a peek, not half: {top}");
    let close = bounds(&image, Rect::new(340, top + 22, 50, 60), |p| lum(p) > 150.0).expect("the close button's X");
    assert!(close.y0 < top + 22 + 40, "the strip right under the handle: {close:?} under {top}");
    let rules: Vec<u32> = (top + 23..844 - 34).filter(|&y| near(pixel(&image, 200, y), theme::LINE, 2)).collect();
    assert!(rules.len() >= 3, "the strip's, the route's and the footer's rules: {rules:?}");
    let footer_rule = *rules.last().expect("the footer's rule");
    assert!((844 - 34 - footer_rule) > 40 && (844 - 34 - footer_rule) < 70, "the footer at the bottom: {rules:?}");

    // raised: the tabs follow the route (doc 06 §7.6), the photo after them
    window.engine.state.apply(Action::Sheet(Detent::Full), NOW_MS);
    let full = window.shot(&gpu, NOW_MS + 200.0);
    save(&full, "u19-flight-full.png");
    // full, held clear of the notch: 844 − 12 − 47 − 34 of content (its handle under the readout)
    let raised = 844 - 34 - (844 - 12 - 47 - 34) - 1;
    assert_eq!(pixel(&full, 20, raised), rgb(theme::LINE), "the sheet's border");
    assert_eq!(pixel(&full, 20, raised + 2), rgb(theme::SURFACE), "the handle");
    assert!(!near(pixel(&full, 20, raised - 1), theme::SURFACE, 3), "above the sheet");
    let rules_full: Vec<u32> = (raised + 23..844 - 34).filter(|&y| near(pixel(&full, 200, y), theme::LINE, 2)).collect();
    // the strip's and the route's rules where they were at peek, relative to the sheet's top
    for (a, b) in rules.iter().zip(&rules_full).take(2) {
        assert_eq!(a - top, b - raised, "the summary first: {rules:?} at peek, {rules_full:?} raised");
    }
}

/// The Settings menu as a sheet of its own along the bottom, over the list's sheet, with its keys
/// entry.
#[test]
fn a_menu_as_a_sheet() {
    let Some(gpu) = gpu() else { return };
    let mut window = Window::new(&gpu, dark_state(Startup::default()), insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    window.engine.state.apply(Action::SetMenu(Some(Menu::Settings)), NOW_MS);
    let image = window.shot(&gpu, NOW_MS);
    save(&image, "u19-menu.png");
    // full width, its top border above where its left border runs up the window's edge (a
    // rounded corner between them), its fill to the window's bottom
    let side = (0..843).rev().take_while(|&y| near(pixel(&image, 0, y), theme::LINE, 3)).last().expect("its left border");
    let top = (side.saturating_sub(40)..side).find(|&y| near(pixel(&image, 200, y), theme::LINE, 3)).expect("its top border");
    assert!(top < 844 - 200, "a menu's height: {top}");
    assert_eq!(pixel(&image, 389, top + 40), rgb(theme::LINE), "its right border");
    assert_eq!(pixel(&image, 200, 843), rgb(theme::LINE), "its bottom border at the window's bottom");
    // the keys entry: a button with --line-control's border in the lower part
    let keys = bounds(&image, Rect::new(16, top, 360, 844 - 34 - top), |p| near(p, theme::LINE_CONTROL, 3));
    assert!(keys.is_some(), "the controls of the menu");
}

/// A train's details in the sheet: the strip, the journey and the footer at `peek`, the footer
/// with Follow alone (the source is credited in the facts and along the bottom of the map).
#[test]
fn a_train_in_the_sheet() {
    let Some(gpu) = gpu() else { return };
    let mut state = dark_state(Startup { demo: true, ..Default::default() });
    state.persisted.settings.mode = Mode::Trains;
    for t in [NOW_MS, NOW_MS + 16.0, NOW_MS + 32.0] {
        state.poll(t);
    }
    assert!(state.trains.loaded() && !state.trains.trains().is_empty(), "the demo trains");
    let mut window = Window::new(&gpu, state, insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    assert!(window.engine.state.apply(Action::PickTrain(0), NOW_MS));
    let image = window.shot(&gpu, NOW_MS + 100.0);
    save(&image, "u19-train-peek.png");
    let top = sheet_top(&image);
    assert!(top > 400 && top < 750, "a peek: {top}");
    // the footer's buttons: the compact Reload, then Follow at the right (the source is credited
    // in the facts and along the bottom of the map on a phone)
    // (a button's side: a column of --line-control down most of its height)
    let sides: Vec<u32> = (0..390).filter(|&x| (844 - 34 - 56..844 - 34).filter(|&y| near(pixel(&image, x, y), theme::LINE_CONTROL, 3)).count() >= 20).collect();
    assert_eq!(sides.len(), 4, "two buttons' sides: {sides:?}");
    assert!(sides[1] - sides[0] < sides[3] - sides[2], "the compact Reload, then the wider Follow: {sides:?}");
    assert!(sides[0] > 200 && sides[3] > 390 - 40, "both at the right: {sides:?}");
}

/// A phone on its side: the bar and the sheet down the left, 320 wide, clear of the side notch;
/// the rail 24 from the bottom at the right.
#[test]
fn on_its_side() {
    let Some(gpu) = gpu() else { return };
    let size = [844, 390];
    let side = SafeAreaInsets(egui::epaint::MarginF32 { left: 47.0, right: 47.0, top: 0.0, bottom: 21.0 });
    let state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, size.map(f64::from));
    let mut window = Window::sized(&gpu, state, side, size);
    window.settle(&gpu, NOW_MS);
    let image = window.shot(&gpu, NOW_MS);
    save(&image, "u19-landscape.png");
    // the bar's card: left 47, top 8, 320 wide
    assert_eq!(column_of(&image, 30, 0, 100, theme::LINE), Some(47), "the bar's left");
    assert_eq!(row_of(&image, 100, 0, 30, theme::LINE), Some(8), "the bar's top");
    assert_eq!(pixel(&image, 47 + 319, 30), rgb(theme::LINE), "the bar's right");
    // the sheet's handle in the middle of its 320 px, the home bar's 21 under its content
    // (90 of content, the home bar's 21 and the border: its top at 390 − 112, the pill 10 under)
    let top = 390 - 112;
    assert_eq!(pixel(&image, 100, top), rgb(theme::LINE), "the sheet's border");
    let pill = bounds(&image, Rect::new(47, top + 1, 320, 21), |p| near(p, theme::LINE_CONTROL, 16)).expect("the handle's pill");
    assert!((pill.x0 + pill.x1).abs_diff(2 * (47 + 160)) <= 2, "the pill in the middle: {pill:?}");
    assert_eq!(pixel(&image, 200, 389), rgb(theme::SURFACE), "under the content");
    assert!(!near(pixel(&image, 47 + 330, 389), theme::SURFACE, 3), "the map right of the sheet");
    // the rail at the right, 24 from the bottom
    let bottom = 390 - 24 - 1;
    assert_eq!(pixel(&image, 844 - 47 - 20, bottom), rgb(theme::LINE), "the rail's bottom border");
    assert_eq!(pixel(&image, 844 - 47 - 1, bottom - 10), rgb(theme::LINE), "the rail's right border");
    // the credits at the window's bottom right, clear of 360 px, under the home bar
    let credits = bounds(&image, Rect::new(360, 375, 484, 15), |p| lum(p) > 70.0).expect("the credits' text");
    assert!(credits.y1 >= 386 && credits.x1 > 830, "{credits:?}");
}
