//! Fingers on a phone through the app as the window runs it: winit's touches into
//! `app::Engine::window_event`, frames through `Engine::frame` onto an offscreen target.
//!
//! - a finger that comes down on the bottom sheet (or anything else of egui's) and drags is egui's:
//!   the map stays where it is. egui's own "wants the pointer" is from its last pass, where the last
//!   finger was (a touch has no hover to bring it up to date), so the touch is hit-tested itself;
//! - a finger that comes down on the map right after one on the sheet pans the map;
//! - two fingers twisted on the map turn it.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use common::NOW_MS;
use common::shots::gpu;
use rustradar_app::app::Engine;
use rustradar_app::state::{AppState, Startup};
use rustradar_core::geo::Basemap;
use rustradar_map::headless::{FORMAT, Offscreen};
use rustradar_map::Gpu;
use rustradar_scene::camera::ViewState;
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, Touch, TouchPhase, WindowEvent};

/// A phone's screen, at pixel ratio 1: the phone layout with its bottom sheet.
const SIZE: [u32; 2] = [390, 844];
const VIEW: ViewState = ViewState { latitude: 59.33, longitude: 18.07, zoom: 9.0, pitch: 0.0, bearing: 0.0, position: None };

struct Phone {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
}

impl Phone {
    fn new(gpu: &Gpu) -> Phone {
        let startup = Startup { basemap: Some(Basemap::Dark), fixture: None, demo: false };
        let state = AppState::new(startup, None, None, None, VIEW, SIZE.map(f64::from));
        let mut engine = Engine::new(gpu, FORMAT, state);
        // the app's own panels, as the window draws them
        engine.shell = true;
        Phone { engine, target: Offscreen::new(gpu, SIZE), egui_s: 0.0 }
    }

    fn frame(&mut self, gpu: &Gpu, now: f64) {
        let mut input = egui::RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SIZE[0] as f32, SIZE[1] as f32))),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), SIZE, 1.0, input, now);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the frame");
    }

    fn touch(&mut self, id: u64, phase: TouchPhase, [x, y]: [f64; 2], now: f64) {
        let touch = Touch { device_id: DeviceId::dummy(), phase, location: PhysicalPosition::new(x, y), force: None, id };
        self.engine.window_event(&WindowEvent::Touch(touch), 1.0, now);
    }

    /// One finger down at `from`, moved in steps to `to`, and up.
    fn drag(&mut self, id: u64, from: [f64; 2], to: [f64; 2], now: f64) {
        self.touch(id, TouchPhase::Started, from, now);
        for k in 1..=10 {
            let f = f64::from(k) / 10.0;
            self.touch(id, TouchPhase::Moved, [from[0] + (to[0] - from[0]) * f, from[1] + (to[1] - from[1]) * f], now + 16.0 * f64::from(k));
        }
        self.touch(id, TouchPhase::Ended, to, now + 200.0);
    }

    fn view(&self) -> ViewState {
        self.engine.state.controller.view()
    }
}

#[test]
fn a_finger_on_the_sheet_leaves_the_map_and_one_on_the_map_moves_it() {
    let Some(gpu) = gpu() else { return };
    let mut phone = Phone::new(&gpu);
    for k in 0..4 {
        phone.frame(&gpu, NOW_MS + 16.0 * f64::from(k));
    }
    let sheet = phone.engine.egui.memory(|m| m.layer_id_at(egui::pos2(195.0, SIZE[1] as f32 - 30.0)));
    assert!(sheet.is_some_and(|l| l.order != egui::Order::Background), "the phone layout's sheet is at the bottom: {sheet:?}");
    // up from near the bottom: on the sheet, the map stays
    let before = phone.view();
    phone.drag(1, [195.0, f64::from(SIZE[1]) - 30.0], [195.0, f64::from(SIZE[1]) - 330.0], NOW_MS + 100.0);
    phone.frame(&gpu, NOW_MS + 400.0);
    assert_eq!(phone.view(), before, "the sheet's drag is not the map's");
    // straight after, a finger on the map (where egui's last pass saw the finger on the sheet)
    let on_map = [195.0, 300.0];
    let over = phone.engine.egui.memory(|m| m.layer_id_at(egui::pos2(195.0, 300.0)));
    let rect = over.and_then(|l| phone.engine.egui.memory(|m| m.area_rect(l.id)));
    assert!(over.is_none_or(|l| l.order == egui::Order::Background), "nothing of egui's there but its background: {over:?} {rect:?}");
    phone.drag(2, on_map, [195.0, 420.0], NOW_MS + 500.0);
    phone.frame(&gpu, NOW_MS + 800.0);
    let panned = phone.view();
    assert!(panned.latitude > before.latitude + 0.01, "dragged down: the map moves north into view: {panned:?}");
    // two fingers on the map, turned a quarter clockwise about their middle: the map turns
    let (mid, r) = ([195.0, 350.0], 80.0);
    phone.touch(3, TouchPhase::Started, [mid[0] - r, mid[1]], NOW_MS + 1000.0);
    phone.touch(4, TouchPhase::Started, [mid[0] + r, mid[1]], NOW_MS + 1005.0);
    for k in 1..=12 {
        let angle = std::f64::consts::FRAC_PI_2 * f64::from(k) / 12.0;
        let (dx, dy) = (r * angle.cos(), r * angle.sin());
        let t = NOW_MS + 1005.0 + 16.0 * f64::from(k);
        phone.touch(3, TouchPhase::Moved, [mid[0] - dx, mid[1] - dy], t);
        phone.touch(4, TouchPhase::Moved, [mid[0] + dx, mid[1] + dy], t + 8.0);
    }
    phone.touch(3, TouchPhase::Ended, [mid[0], mid[1] - r], NOW_MS + 1300.0);
    phone.touch(4, TouchPhase::Ended, [mid[0], mid[1] + r], NOW_MS + 1310.0);
    let turned = phone.view();
    assert!(turned.bearing < -60.0 && turned.bearing > -85.0, "turned with the fingers: {turned:?}");
}
