//! Item U17's acceptance (plan stage 7; doc 06 §20–21): the keys dialog and the shortcuts' help.
//!
//! - `the_keys_dialog`: through egui, a login typed in turns Save into `Save and sign in`;
//! - `the_dialogs_through_the_window`: through the window's engine (`u17-help-window.png`): `?`
//!   opens the help, whose backdrop takes the pointer over the map, the map's keys off; the keys
//!   dialog takes the page's keys while a field has the keyboard; Escape closes either.
//!
//! The window's test needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`);
//! without one it prints `skipped: …` and passes.

mod common;

use std::path::{Path, PathBuf};

use common::shots::{gpu, pixel, save};
use egui::{Event, Key, Pos2, RawInput, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::input::{KeyName, MapEvent};
use rustradar_app::state::aircraft::Answer;
use rustradar_app::state::shortcuts::Open;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::keys_dialog::{self, KeysFeeds, Picked};
use rustradar_app::ui::{shortcuts, theme};
use rustradar_core::geo::Basemap;
use rustradar_core::model::{Keys, SessionInfo};
use rustradar_map::Gpu;
use rustradar_map::io;
use rustradar_map::headless::{FORMAT, Offscreen};
use rustradar_scene::camera::ViewState;

/// The desktop canvas, CSS px, at scale 1.
const DESKTOP: [u32; 2] = [1440, 900];

/// Both dialogs in an egui context of their own.
struct Canvas {
    ctx: egui::Context,
    /// Where the last pass put the keys dialog's parts.
    placed: Option<keys_dialog::Placed>,
}

impl Canvas {
    fn new() -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        Canvas { ctx, placed: None }
    }

    /// A pass of both dialogs for `state` at egui time `time`: the actions they asked for.
    fn frame(&mut self, time: f64, state: &AppState) -> Vec<Action> {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(DESKTOP[0] as f32, DESKTOP[1] as f32))),
            time: Some(time),
            ..Default::default()
        };
        let (mut actions, mut placed) = (Vec::new(), None);
        let mut output = self.ctx.run_ui(raw, |ui| {
            shortcuts::ui(ui.ctx(), state, &mut actions);
            placed = keys_dialog::ui(ui.ctx(), state, &mut actions);
        });
        output.textures_delta.clear();
        self.placed = placed;
        actions
    }

    /// Passes at egui times 0–3 s (the card is laid out unseen on its first, enters over 180 ms).
    fn settle(&mut self, state: &AppState) {
        for time in [0.0, 1.0, 2.0, 3.0] {
            self.frame(time, state);
        }
    }
}

fn state() -> AppState {
    AppState::new(Startup::default(), None, None, None, ViewState::INITIAL, [1440.0, 900.0])
}

/// Keys from memory, answered at once.
#[derive(Default)]
struct Stored(Keys);

impl KeysFeeds for Stored {
    fn load(&mut self) -> Answer<Keys> {
        Answer::ready(self.0.clone())
    }

    fn save(&mut self, keys: Keys) -> Answer<Result<Keys, String>> {
        Answer::ready(Ok(keys))
    }

    fn sign_in(&mut self, _email: String, _password: String) -> Answer<Result<SessionInfo, String>> {
        Answer::ready(Ok(SessionInfo { authenticated: true, expires: None }))
    }

    fn sign_out(&mut self) -> Answer<Result<SessionInfo, String>> {
        Answer::ready(Ok(SessionInfo::default()))
    }

    fn export(&mut self, file_name: &str, _contents: String) -> Answer<Result<PathBuf, String>> {
        Answer::ready(Ok(PathBuf::from("/tmp").join(file_name)))
    }

    fn reveal(&mut self, _path: &Path) {}

    fn pick(&mut self) -> Option<Answer<Picked>> {
        None
    }
}

fn keys_canvas(stored: Keys) -> Canvas {
    let canvas = Canvas::new();
    keys_dialog::install_feeds(&canvas.ctx, Box::new(Stored(stored)));
    canvas
}

/// A login typed into the dialog: Save becomes `Save and sign in`.
#[test]
fn the_keys_dialog() {
    let mut s = state();
    s.set_open(Open::Keys, true);
    let mut canvas = keys_canvas(Keys::default());
    canvas.settle(&s);
    {
        let dialog = keys_dialog::dialog(&canvas.ctx);
        let mut d = dialog.lock().unwrap();
        assert_ne!(d.primary_label(), keys_dialog::SAVE_AND_SIGN_IN, "nothing to sign in with");
        d.form.fr24_email = "pilot@example.com".into();
        d.form.fr24_password = "hunter22".into();
        d.with_login = true;
        assert_eq!(d.primary_label(), keys_dialog::SAVE_AND_SIGN_IN);
    }
    canvas.settle(&s);
    assert!(s.shortcuts.keys_open());
}

// ------------------------------------------------------------------------------------------------
// through the window's engine

/// The window's frames, drawn offscreen, with egui's events (U6's harness).
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
}

impl Window {
    fn new(gpu: &Gpu, state: AppState) -> Window {
        let mut engine = Engine::new(gpu, FORMAT, state);
        engine.map.set_tiles(io::offline(), None);
        engine.shell = true;
        Window { engine, target: Offscreen::new(gpu, DESKTOP), egui_s: 0.0 }
    }

    fn frame(&mut self, gpu: &Gpu, events: Vec<Event>, now: f64) {
        let mut input = RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(DESKTOP[0] as f32, DESKTOP[1] as f32))),
            events,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), DESKTOP, 1.0, input, now);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn key(&mut self, gpu: &Gpu, key: Key, text: Option<&str>, shift: bool, now: f64) {
        let modifiers = egui::Modifiers { shift, ..Default::default() };
        let mut events = vec![Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }];
        events.extend(text.map(|t| Event::Text(t.into())));
        self.frame(gpu, events, now);
    }
}

/// The dialogs in the window: `?` opens the help over the map (the backdrop takes the pointer, the
/// map's keys are off), Escape closes it; the keys dialog takes the page's keys (`p` types, it
/// does not change the focus), Escape while typing closes it, and the map's keys come back.
#[test]
fn the_dialogs_through_the_window() {
    let Some(gpu) = gpu() else { return };
    let now = common::NOW_MS;
    let mut w = Window::new(&gpu, AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, DESKTOP.map(f64::from)));
    w.frame(&gpu, Vec::new(), now);
    let tilt = MapEvent::Key { key: KeyName::Char('t'), pressed: true };

    w.key(&gpu, Key::Questionmark, Some("?"), true, now + 100.0);
    assert!(w.engine.state.shortcuts.help_open());
    for t in 0..4 {
        w.frame(&gpu, vec![Event::PointerMoved(Pos2::new(1200.0, 450.0))], now + 200.0 + f64::from(t) * 100.0);
    }
    assert!(w.engine.egui.is_pointer_over_egui(), "the backdrop over the map takes the pointer");
    let e = &mut w.engine;
    assert!(!e.input.handle(tilt, false, &mut e.state.controller, now + 700.0), "t does nothing under the help");
    let image = w.target.read(&gpu).expect("read back");
    save(&image, "u17-help-window.png");
    // the backdrop over the map
    let [r, g, b, _] = pixel(&image, 1300, 450);
    assert!([r, g, b].iter().all(|&c| c < 40), "the map darkened by the backdrop: {:?}", [r, g, b]);
    w.key(&gpu, Key::Escape, None, false, now + 800.0);
    assert!(!w.engine.state.shortcuts.help_open());

    // the keys dialog from the map controls' button
    w.engine.state.apply(Action::Open(Open::Keys, true), now + 900.0);
    for t in 0..3 {
        w.frame(&gpu, Vec::new(), now + 1000.0 + f64::from(t) * 100.0);
    }
    // a click in the email field, then p: typed, not the aircraft's focus
    let image = w.target.read(&gpu).expect("read back");
    save(&image, "u17-keys-window.png");
    let mut open = state();
    open.set_open(Open::Keys, true);
    let mut canvas = keys_canvas(Keys::default());
    canvas.settle(&open);
    let email = canvas.placed.expect("the keys dialog").fields[0].center();
    let press = |pressed| Event::PointerButton { pos: email, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
    w.frame(&gpu, vec![Event::PointerMoved(email), press(true)], now + 1400.0);
    w.frame(&gpu, vec![press(false)], now + 1500.0);
    w.engine.state.apply(Action::SetMode(rustradar_core::settings::Mode::Ships), now + 1550.0);
    w.key(&gpu, Key::P, Some("p"), false, now + 1600.0);
    assert_eq!(keys_dialog::dialog(&w.engine.egui).lock().unwrap().form.fr24_email, "p");
    assert_eq!(w.engine.state.persisted.settings.mode, rustradar_core::settings::Mode::Ships, "p stayed in the field");
    let e = &mut w.engine;
    assert!(!e.input.handle(tilt, false, &mut e.state.controller, now + 1700.0), "t does nothing under the keys dialog");
    w.key(&gpu, Key::Escape, None, false, now + 1800.0);
    assert!(!w.engine.state.shortcuts.keys_open(), "Escape in a field closes the dialog");
    w.frame(&gpu, Vec::new(), now + 1900.0);
    let e = &mut w.engine;
    assert!(e.input.handle(tilt, false, &mut e.state.controller, now + 2000.0), "t tilts again");
}
