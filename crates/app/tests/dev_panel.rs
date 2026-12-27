//! Item U20's acceptance for the dev panel (plan stage 7; doc 06 §25), driven through egui:
//!
//! - `the_calls`: no calls yet, then four; a click on a row opens it (Copy puts its request on the
//!   clipboard), the select narrows the list to one source, Pause, Clear and the close button
//!   answer;
//! - `the_selected_train`: the train tab, Copy copies its dump; with a demo train its id and dump;
//! - `the_controls_and_the_live_data`: the controls' presses are handed on;
//! - `on_a_phone`: the panel as wide as the window.

use std::sync::{Arc, Mutex};

use egui::{Event, Pos2, RawInput, Rect, Vec2};
use rustradar_app::ui::dev_panel::{self, DevLog, Shown, Tab};
use rustradar_app::state::dev::Ask;
use rustradar_app::state::shortcuts::Open;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::theme;
use rustradar_backend::devlog::Entry;
use rustradar_scene::camera::ViewState;

const DESKTOP: [u32; 2] = [1440, 900];
const PHONE: [u32; 2] = [390, 844];
/// 2026-06-21 10:00:00 UTC.
const NOW_MS: i64 = 1_782_036_000_000;

/// Four calls, oldest first.
fn calls() -> Vec<Entry> {
    let e = |id: u64, dt: i64, source: &str, method: &str, url: &str, status: Option<u16>, ms: u64, size: usize, body: &str, error: Option<&str>| Entry {
        id,
        at_ms: NOW_MS + dt,
        source: source.into(),
        method: method.into(),
        url: url.into(),
        request: None,
        status,
        ms,
        size,
        body: body.into(),
        error: error.map(Into::into),
    };
    let mut met = e(
        1,
        -2000,
        "MET Norway",
        "GET",
        "https://api.met.no/weatherapi/locationforecast/2.0/compact?lat=59.33&lon=18.07",
        Some(200),
        1204,
        1_363_149,
        r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[18.07,59.33,28]},"properties":{"meta":{"updated_at":"2026-06-21T09:30:12Z"}}}"#,
        None,
    );
    met.request = Some(
        r#"<REQUEST><LOGIN authenticationkey="•••"/><QUERY objecttype="TrainAnnouncement" schemaversion="1.9"><FILTER><EQ name="Advertised" value="true"/></FILTER></QUERY></REQUEST>"#.into(),
    );
    vec![
        met,
        e(2, 1000, "OpenRailwayMap", "GET", "https://tiles.openrailwaymap.org/standard/13/4410/2408.png", Some(404), 87, 9, "Not Found", None),
        e(
            3,
            5000,
            "VesselFinder",
            "GET",
            "https://www.vesselfinder.com/api/pub/vesselsonmap?bbox=11.6,57.5,12.3,57.9&zoom=13&mmsi=0&show_names=1",
            None,
            10_012,
            0,
            "",
            Some("error sending request: operation timed out"),
        ),
        e(4, 7000, "Trafikverket", "POST", "https://api.trafikinfo.trafikverket.se/v2/data.json", Some(200), 312, 49_357, "{}", None),
    ]
}

/// A log handing out its calls, counting the clears.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<(Vec<Entry>, usize)>>);

impl DevLog for Fake {
    fn since(&mut self, since: u64) -> Vec<Entry> {
        self.0.lock().unwrap().0.iter().filter(|e| e.id > since).cloned().collect()
    }

    fn clear(&mut self) {
        let mut s = self.0.lock().unwrap();
        s.0.clear();
        s.1 += 1;
    }
}

/// The panel's egui context, a pass every 0.25 s.
struct Canvas {
    ctx: egui::Context,
    size: [u32; 2],
    time: f64,
}

impl Canvas {
    fn new(size: [u32; 2]) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        Canvas { ctx, size, time: 0.0 }
    }

    /// A pass 0.25 s after the last: what the panel answered and the clipboard's new text.
    fn frame(&mut self, events: Vec<Event>, shown: Shown<'_>) -> (dev_panel::Answer, Option<String>) {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(self.size[0] as f32, self.size[1] as f32))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.time += 0.25;
        let mut answer = dev_panel::Answer::default();
        let mut output = self.ctx.run_ui(raw, |ui| answer = dev_panel::show(ui.ctx(), shown));
        output.textures_delta.clear();
        let copied = output.platform_output.commands.iter().find_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None });
        (answer, copied)
    }

    fn settle(&mut self, shown: Shown<'_>) -> dev_panel::Answer {
        let mut answer = dev_panel::Answer::default();
        for _ in 0..3 {
            answer = self.frame(Vec::new(), shown).0;
        }
        answer
    }

    /// A click at `at`: what the panel answered and the clipboard's new text.
    fn click(&mut self, at: Pos2, shown: Shown<'_>) -> (dev_panel::Answer, Option<String>) {
        let press = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        self.frame(vec![Event::PointerMoved(at), press(true)], shown);
        let out = self.frame(vec![press(false)], shown);
        self.frame(vec![Event::PointerGone], shown);
        out
    }

    /// `f` of the panel's state.
    fn with<R>(&self, f: impl FnOnce(&mut dev_panel::Panel) -> R) -> R {
        let p = dev_panel::panel(&self.ctx);
        let mut p = p.lock().unwrap();
        f(&mut p)
    }
}

fn open(now_ms: f64) -> Shown<'static> {
    Shown { state: None, open: true, dialog_open: false, now_ms, train: None, stops: None, route: None }
}

/// The calls: empty, listed, opened; the controls answer.
#[test]
fn the_calls() {
    let mut c = Canvas::new(DESKTOP);
    let fake = Fake::default();
    dev_panel::install_log(&c.ctx, Box::new(fake.clone()));
    c.with(|p| p.tab = Tab::Calls);
    c.settle(open(0.0));
    assert!(c.with(|p| p.entries.is_empty()));

    // four calls: the next poll a second later brings them
    fake.0.lock().unwrap().0 = calls();
    c.settle(open(1500.0));
    assert_eq!(c.with(|p| p.entries.len()), 4);

    // the oldest (MET Norway, fourth) opened by a click on its row
    c.click(Pos2::new(1200.0, 230.0), open(1600.0));
    assert_eq!(c.with(|p| p.expanded), Some(1));
    c.settle(open(1700.0));
    // Copy puts the raw request on the clipboard
    let (_, copied) = c.click(Pos2::new(968.0, 268.0), open(1800.0));
    assert_eq!(copied.as_deref(), calls()[0].request.as_deref());

    // the failed call opened instead
    c.click(Pos2::new(1200.0, 140.0), open(1900.0));
    assert_eq!(c.with(|p| p.expanded), Some(3));
    c.settle(open(2000.0));
    c.click(Pos2::new(1200.0, 140.0), open(2100.0));
    c.settle(open(2300.0));

    // the select's list: Trafikverket only
    c.click(Pos2::new(950.0, 55.0), open(2400.0));
    let list_top = 55.0 + 12.0 + 2.0;
    let row = 16.8 + 4.0;
    // All sources, MET Norway, OpenRailwayMap, Trafikverket, VesselFinder
    c.click(Pos2::new(950.0, list_top + row * 3.5), open(2500.0));
    assert_eq!(c.with(|p| p.source.clone()).as_deref(), Some("Trafikverket"));
    assert_eq!(c.with(|p| p.shown().len()), 1);
    // Pause, then Clear
    c.click(Pos2::new(1340.0, 55.0), open(2600.0));
    assert!(c.with(|p| p.paused));
    c.click(Pos2::new(1400.0, 55.0), open(2700.0));
    assert!(c.with(|p| p.entries.is_empty()));
    assert_eq!(fake.0.lock().unwrap().1, 1, "the backend's record cleared");
    // × closes
    let (answer, _) = c.click(Pos2::new(1417.0, 18.0), open(2800.0));
    assert!(answer.close);
}

/// The selected train's tab.
#[test]
fn the_selected_train() {
    let mut c = Canvas::new(DESKTOP);
    dev_panel::install_log(&c.ctx, Box::new(Fake::default()));
    c.settle(open(0.0));
    // the last tab
    c.click(Pos2::new(1190.0, 18.0), open(100.0));
    assert_eq!(c.with(|p| p.tab), Tab::Train);
    c.settle(open(200.0));
    // Copy copies the dump
    let (_, copied) = c.click(Pos2::new(910.0, 59.0), open(300.0));
    assert_eq!(copied.as_deref(), Some("{\n  \"train\": null,\n  \"stops\": null,\n  \"route\": null\n}"));
    // a demo train: its id in the hint, its dump
    let train = rustradar_app::dev::demo_trains(59.33, 18.07, NOW_MS).remove(0);
    let shown = Shown { train: Some(&train), ..open(400.0) };
    let (_, copied) = c.click(Pos2::new(910.0, 59.0), shown);
    let copied = copied.expect("copied");
    assert!(copied.contains(&format!("\"id\": \"{}\"", train.id)), "{copied}");
    assert!(copied.contains(&format!("\"frames\": \"{} frames\"", train.frames.len())));
}

/// On a phone the panel is as wide as the window.
#[test]
fn on_a_phone() {
    let mut c = Canvas::new(PHONE);
    let fake = Fake::default();
    fake.0.lock().unwrap().0 = calls();
    dev_panel::install_log(&c.ctx, Box::new(fake));
    let rect = c.settle(open(0.0)).rect.expect("the panel");
    assert!(rect.left() <= 0.0 && rect.right() >= PHONE[0] as f32, "{rect:?}");
}

/// The controls hand their press on; the live data has every part.
#[test]
fn the_controls_and_the_live_data() {
    let mut state = AppState::new(Startup::default(), None, None, None, ViewState::INITIAL, [1440.0, 900.0]);
    assert!(state.set_open(Open::Dev, true));
    let mut c = Canvas::new(DESKTOP);
    dev_panel::install_log(&c.ctx, Box::new(Fake::default()));
    c.settle(Shown { state: Some(&state), ..open(0.0) });
    assert_eq!(c.with(|p| p.tab), Tab::Control);
    // down the left edge, every button there: the first rocket, then a launch of it among the others
    let mut asked = Vec::new();
    for y in (40..860).step_by(12) {
        let (answer, _) = c.click(Pos2::new(900.0, y as f32), Shown { state: Some(&state), ..open(100.0) });
        asked.extend(answer.action);
    }
    assert!(asked.iter().any(|a| matches!(a, Action::Dev(Ask::Launch { .. }))), "{asked:?}");
    assert!(asked.contains(&Action::Dev(Ask::Reset)), "{asked:?}");
    let live = dev_panel::live_text(&state, NOW_MS as f64);
    for part in ["Frames", "Camera", "Traffic", "Sky", "Next rocket launches", "App"] {
        assert!(live.contains(part), "{live}");
    }
}
