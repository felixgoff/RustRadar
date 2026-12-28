//! Item U7's acceptance (plan stage 7; doc 06 §2.6, §2.7, §6.2): the mode bar.
//!
//! - through egui at 1100 × 720: all three kinds offered with counts, the pointer on the bar (the
//!   eyes unfold, the bar grows): the bar centred between x 352 and width − 352;
//! - `u7-modebar-v1.png`: through the window's engine over the V1 globe, a click on Ships makes
//!   them the focus; beside the bar the pointer is the map's.
//!
//! The window's test needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`);
//! without one it prints `skipped: …` and passes.

use crate::common;

use std::sync::Arc;

use common::NOW_MS;
use common::shots::{gpu, save};
use egui::{Event, Pos2, RawInput, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::attribution::{self, Attribution, Conditions, Place};
use rustradar_app::ui::modebar::{self, Bar};
use rustradar_app::ui::theme;
use rustradar_core::geo::Basemap;
use rustradar_core::settings::{Mode, ShownKinds};
use rustradar_core::trains::{Credit, MODEL_CREDIT};
use rustradar_map::headless::{FORMAT, Offscreen};
use rustradar_map::io::{self, DirTiles};
use rustradar_scene::camera::ViewState;

/// The desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];

/// A pass of `draw` in `ctx` on a `size` window at egui time `time` with `events`.
fn frame(ctx: &egui::Context, size: [u32; 2], time: f64, events: Vec<Event>, draw: &dyn Fn(&egui::Context, &mut Vec<Action>)) {
    let raw = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(size[0] as f32, size[1] as f32))),
        time: Some(time),
        events,
        ..Default::default()
    };
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(raw, |ui| draw(ui.ctx(), &mut actions));
    output.textures_delta.clear();
}

#[test]
fn the_bar_with_counts_and_eyes_centred_between_352_and_w_minus_352() {
    let size = [1100, 720];
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let bar = Bar {
        mode: Mode::Aircraft,
        shown: ShownKinds { aircraft: true, trains: true, ships: false },
        offered: ShownKinds { aircraft: true, trains: true, ships: true },
        counts: [Some(1443), Some(12_345), None],
    };
    let trafikverket = Credit { text: "Trains in Sweden: Trafikverket, CC0", url: "https://data.trafikverket.se/" };
    let line = Attribution {
        trains: vec![trafikverket, MODEL_CREDIT],
        credits: attribution::credits(&Conditions { aircraft_on: true, ..Default::default() }),
    };
    let placed = std::cell::Cell::new(egui::Rect::NOTHING);
    let draw = |ctx: &egui::Context, actions: &mut Vec<Action>| {
        placed.set(modebar::show(ctx, &bar, actions));
        attribution::show(ctx, &line, Place::Desktop);
    };
    for time in [0.0, 0.5] {
        frame(&ctx, size, time, Vec::new(), &draw);
    }
    let folded = placed.get();
    assert!((folded.center().x - 550.0).abs() < 0.01, "{folded:?}");
    // the pointer on the bar: the ships' eye unfolds over 150 ms (the trains' is on, so open
    // already), the bar wider and still centred
    let on_bar = Pos2::new(folded.left() + 10.0, folded.center().y);
    frame(&ctx, size, 1.0, vec![Event::PointerMoved(on_bar)], &draw);
    for time in [1.5, 2.0] {
        frame(&ctx, size, time, Vec::new(), &draw);
    }
    let rect = placed.get();
    assert!((rect.center().x - 550.0).abs() < 0.01, "{rect:?}");
    assert!(rect.width() > folded.width(), "{folded:?} → {rect:?}");
}

/// The modes in the list's card, drawn by the window's engine over the V1 globe: a click on Ships
/// makes them the focus.
#[test]
fn through_the_window() {
    let Some(gpu) = gpu() else { return };
    let mut state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, SIZE.map(f64::from));
    state.persisted.settings.theme = "side-cards".into();
    let mut engine = Engine::new(&gpu, FORMAT, state);
    engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
    engine.shell = true;
    engine.draw = false;
    let target = Offscreen::new(&gpu, SIZE);
    let mut egui_s = 0.0;
    let mut frame = |engine: &mut Engine, events: Vec<Event>, now: f64| {
        let mut input = RawInput {
            time: Some(egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            events,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        egui_s += 0.25;
        engine.frame(&gpu, target.view(), SIZE, 1.0, input, now);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    };
    let started = std::time::Instant::now();
    loop {
        frame(&mut engine, Vec::new(), NOW_MS);
        if !engine.map.pending() || started.elapsed() > rustradar_map::headless::MAX_WAIT {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    frame(&mut engine, Vec::new(), NOW_MS);
    engine.draw = true;
    frame(&mut engine, Vec::new(), NOW_MS);
    engine.draw = false;
    save(&target.read(&gpu).expect("read back"), "u7-modebar-v1.png");

    // a click on Ships: the focus moves
    let ships = common::placed(&engine.egui, common::piece("list", &[2]).with(1_usize)).expect("the modes").center();
    let button = |pressed| Event::PointerButton { pos: ships, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
    engine.map.set_tiles(io::offline(), None);
    frame(&mut engine, vec![Event::PointerMoved(ships)], NOW_MS + 16.0);
    frame(&mut engine, vec![Event::PointerMoved(ships)], NOW_MS + 32.0);
    assert!(engine.egui.is_pointer_over_egui(), "over the card");
    frame(&mut engine, vec![button(true)], NOW_MS + 48.0);
    frame(&mut engine, vec![button(false)], NOW_MS + 64.0);
    assert_eq!(engine.state.persisted.settings.mode, Mode::Ships);
    // beside the bar the pointer is the map's
    frame(&mut engine, vec![Event::PointerMoved(Pos2::new(900.0, 35.0))], NOW_MS + 80.0);
    frame(&mut engine, Vec::new(), NOW_MS + 96.0);
    assert!(!engine.egui.is_pointer_over_egui(), "over the map");
}
