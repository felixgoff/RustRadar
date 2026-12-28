//! The bridge's details: the flight, train, ship or airport that is open, as sections of rows.

use rustradar_core::airac::airac_cycle;
use rustradar_core::export::{EXPORT_FORMATS, ExportFormat};
use rustradar_core::model::{ADSB_LOL_URL, BoardMode, airline_logo_url, ship_photo_url};
use rustradar_core::readings::{Reading, aircraft_readings, degrees, listing};
use rustradar_core::routes::RouteKind;
use rustradar_core::ship_details::{lat_lon, nav_tone};
use rustradar_core::signin::sign_in_note;
use rustradar_core::text::group_thousands;
use rustradar_core::theme::Kind;
use rustradar_core::trains::{heading_at, position_at, stop_view, train_credit, train_label, train_position_age, train_source_name};
use serde_json::{Value, json};

use super::pages::hex;
use crate::state::airport::LOCATE_ZOOM;
use crate::state::flight::FollowState;
use crate::state::theme::Shown;
use crate::state::{Action, AppState};
use crate::ui::export_menu::{self, Menu};
use crate::ui::flight_panel::{self, View, aircraft, footer, history, overview, route};
use crate::ui::lists::trains as train_list;
use crate::ui::{airport_panel, chart, ship_panel, theme, train_panel};

/// The chart is given at most this many points: more than it has pixels for.
const CHART_POINTS: usize = 240;
/// The width the chart's times are spaced for, px.
const CHART_WIDTH: f64 = 320.0;

/// What the details keep beside the app's state, as the panels' tabs and menus do.
#[derive(Default)]
pub struct Details {
    tab: &'static str,
    train: train_panel::Loads,
    history: history::Loads,
    pass: u64,
    export: Menu,
    /// Which of the aircraft's pictures, of which flight.
    photo: (u32, usize),
}

fn row(label: &str, value: impl Into<String>) -> Value {
    json!({ "label": label, "value": value.into() })
}

/// A row with what is said under it.
fn noted(label: &str, value: impl Into<String>, note: &str) -> Value {
    json!({ "label": label, "value": value.into(), "note": note })
}

/// A row that does something: the command `then`, with `id`.
fn button(label: &str, then: &str, id: &str) -> Value {
    json!({ "label": label, "value": "", "do": then, "id": id })
}

fn link(label: &str, url: &str) -> Value {
    json!({ "label": label, "value": "", "url": url })
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    json!({ "title": title, "rows": rows })
}

/// A section with a paragraph under it.
fn explained(title: &str, rows: Vec<Value>, note: &str) -> Value {
    json!({ "title": title, "rows": rows, "note": note })
}

fn badge(text: &str, tone: &str) -> Value {
    json!({ "text": text, "tone": tone })
}

fn reading(r: &Reading) -> Value {
    noted(r.label, r.value.as_deref().unwrap_or(flight_panel::DASH), r.title.unwrap_or_default())
}

impl Details {
    /// The saves that finished. Whether anything did.
    pub fn poll(&mut self, now_ms: f64) -> bool {
        self.export.poll(now_ms / 1000.0)
    }

    pub fn document(&mut self, state: &AppState, now_ms: f64) -> Value {
        if let Some(view) = View::of(state, now_ms) {
            self.flight(state, &view)
        } else if let Some(code) = state.airport.code() {
            board(state, code, now_ms)
        } else if state.ships.selected().is_some() {
            ship(state, now_ms)
        } else if state.trains.selected().is_some() {
            self.train(state, now_ms)
        } else {
            // opened again, the details start at their first tab
            self.tab = "";
            Value::Null
        }
    }

    /// The commands of the details' own. `None`: not one of them.
    pub fn action(&mut self, state: &AppState, command: &Value, now_ms: f64) -> Option<Vec<Action>> {
        let id = command["id"].as_str().unwrap_or_default();
        let view = View::of(state, now_ms);
        match command["do"].as_str()? {
            "tab" => {
                self.tab = ["", "route", "aircraft", "history"].into_iter().find(|t| *t == id)?;
                return Some(vec![Action::Show(Shown::Details, true)]);
            }
            "photo" => self.photo.1 = self.photo.1.saturating_add_signed(command["value"].as_i64()?.signum() as isize),
            "flight" => return Some(vec![Action::PickFlight(id.parse().ok()?)]),
            "historyRetry" => self.history.load(view?.registration()),
            "retryCard" => return Some(vec![Action::RetryShipCard]),
            "showAirport" => {
                let airport = state.aircraft.reference()?.airport(state.airport.code())?;
                return Some(vec![Action::FlyTo { longitude: airport.lon, latitude: airport.lat, zoom: Some(LOCATE_ZOOM) }]);
            }
            "export" => {
                let format: ExportFormat = EXPORT_FORMATS.iter().find(|f| f.format.as_str() == id)?.format;
                let view = view?;
                self.export.feeds_of(state);
                self.export.save(view.details.map_or(&[], |d| &d.trail), &chart::export_meta(&view), format);
            }
            _ => return None,
        }
        Some(vec![])
    }

    fn flight(&mut self, state: &AppState, view: &View<'_>) -> Value {
        // the first tab again once the whole details are closed
        let whole = state.themes.shows(Shown::Details);
        if !whole {
            self.tab = "";
        }
        let title = [view.flight.callsign.as_str(), view.flight.flight.as_str()].into_iter().find(|t| !t.is_empty()).unwrap_or(flight_panel::NO_CALLSIGN);
        let live = match view.status {
            FollowState::Live => "good",
            FollowState::Ended => "warn",
            _ => "",
        };
        let mut badges = vec![badge(&footer::status(view).0.text, live)];
        if view.diverted() {
            badges.push(badge("Diverted", "bad"));
        }
        // each end of the route: its code, its city, and when in its own time
        let end = |destination: bool| {
            let (airport, when) = if destination { (view.destination(), view.arrival()) } else { (view.origin(), view.departure()) };
            let zone = airport.map(|a| a.timezone.as_str()).filter(|z| !z.is_empty());
            let time = if when.time == 0 { String::new() } else { view.clocks.clock_at(f64::from(when.time), zone) };
            json!({
                "code": view.code(destination), "city": airport.map_or("", |a| a.city.as_str()), "label": when.label, "time": time,
                "note": when.delay.as_ref().map(|d| &d.label), "tone": when.delay.as_ref().map(|d| d.tone.as_str()),
            })
        };
        let sections = match self.tab {
            "route" => route_tab(view),
            "aircraft" => vec![section("Aircraft", aircraft::facts(view).into_iter().map(|f| row(f.label, f.value)).collect())],
            "history" => vec![self.history(state, view)],
            _ if whole => overview_tab(view),
            _ => vec![],
        };
        let kind = view.aircraft().map(|a| a.full_description.as_str()).filter(|d| !d.is_empty()).unwrap_or(view.typecode());
        let airline = view.airline.map_or("", |a| a.name.as_str());
        let joined = |parts: &[&str]| parts.iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(" · ");
        let layout = state.layout();
        let overview = self.tab.is_empty();
        let images = view.aircraft().map_or(&[][..], |a| &a.images);
        if self.photo.0 != view.flight.id {
            self.photo = (view.flight.id, 0);
        }
        let at = if images.is_empty() { 0 } else { self.photo.1 % images.len() };
        // the button back from the first picture goes to the last
        self.photo.1 = at + images.len();
        let image = images.get(at);
        let logo = view.logo_id();
        json!({
            "kind": "flight", "id": view.flight.id.to_string(), "title": title, "subtitle": joined(&[airline, kind]),
            // the type without its maker, where there is little room
            "short": joined(&[airline, kind.split_once(' ').map_or(kind, |(_, model)| model)]), "registration": view.registration(),
            "letters": super::letters(&view.flight.flight, &view.flight.callsign),
            "left": view.progress().filter(|p| p.remaining_time > 0 && !view.ended()).map(|p| hours(p.remaining_time)),
            "numbers": if overview { numbers(view) } else { vec![] },
            "facts": aircraft::facts(view).into_iter().filter(|i| ["Registration", "Mode S", "Owner"].contains(&i.label) && i.value != "—").map(|i| number(i.label, i.value, "", "", 0.0, None)).collect::<Vec<_>>(),
            "timeline": if overview { timeline(view) } else { vec![] },
            "earlier": if overview && layout.has(&[Kind::Earlier]) { self.earlier(state, view) } else { Value::Null },
            "badges": badges, "following": view.following, "loading": view.loading(), "back": view.back,
            "logo": (logo != 0).then(|| airline_logo_url(logo)),
            "photo": image.map(|i| if i.medium.is_empty() { &i.thumbnail } else { &i.medium }),
            "photoCredit": image.filter(|i| !i.copyright.is_empty()).map(|i| format!("© {}", i.copyright)),
            "photoLink": image.map(|i| &i.url).filter(|u| !u.is_empty()), "photoAt": at + 1, "photos": images.len(),
            "origin": end(false), "destination": end(true),
            "progress": view.progress().map(|p| json!({ "value": view.pct() / 100.0, "text": flight_panel::distances(p) })),
            "link": { "title": "Flightradar24", "url": view.fr24_url() },
            "tab": self.tab,
            "tabs": if whole { flight_panel::TABS.iter().zip(["", "route", "aircraft", "history"]).map(|(t, id)| json!({ "id": id, "title": t.label })).collect::<Vec<_>>() } else { vec![] },
            // (the whole details have its table and its export)
            "chart": if overview && (layout.has(&[Kind::Chart]) || whole && layout.has(&[Kind::Sections])) { self.chart(view) } else { Value::Null },
            "sections": sections,
        })
    }

    /// The altitude over the flight's track, read in the departure airport's time.
    pub(super) fn chart(&self, view: &View<'_>) -> Value {
        let trail = view.details.map_or(&[][..], |d| &d.trail);
        let profile = chart::Profile::new(trail);
        let zone = view.origin().map(|a| a.timezone.as_str()).filter(|z| !z.is_empty());
        let place = zone.map(|_| view.code(false)).filter(|p| !p.is_empty());
        let clock = |t: f64| view.clocks.clock_at(t, zone);
        let export = (!crate::platform::PHONE && trail.len() >= 2).then(|| {
            json!({
                "title": self.export.label(), "hint": self.export.title(trail.len()), "enabled": !self.export.busy, "note": export_menu::note(trail.len()),
                "formats": EXPORT_FORMATS.iter().map(|f| json!({ "id": f.format.as_str(), "title": f.label, "hint": f.hint })).collect::<Vec<_>>(),
            })
        });
        if !profile.enough() {
            return json!({ "empty": chart::EMPTY, "points": [], "xTicks": [], "yTicks": [], "rows": [], "columns": chart::COLUMNS, "top": 1000, "zone": "", "summary": "", "export": export });
        }
        let plot = profile.plot(CHART_WIDTH);
        let points = &profile.points;
        let highest = profile.highest().map_or(0, |h| h.timestamp);
        let every = points.len().div_ceil(CHART_POINTS);
        let line: Vec<Value> = points
            .iter()
            .enumerate()
            .filter(|(i, p)| i % every == 0 || i + 1 == points.len() || p.timestamp == highest)
            .map(|(_, p)| json!({ "t": p.timestamp, "altitude": p.altitude.max(0), "text": format!("{} · {} · {} kt", clock(p.timestamp as f64), chart::feet(p.altitude), p.ground_speed) }))
            .collect();
        let rows: Vec<[String; 3]> = chart::table_rows(points.len()).into_iter().map(|i| &points[i]).map(|p| [clock(p.timestamp as f64), chart::feet(p.altitude), format!("{} kt", p.ground_speed)]).collect();
        json!({
            "empty": null, "points": line, "rows": rows, "columns": chart::COLUMNS, "top": profile.scale().top,
            "yTicks": plot.y_ticks().into_iter().map(|t| json!({ "at": t, "text": rustradar_core::text::group_thousands(t) })).collect::<Vec<_>>(),
            "xTicks": chart::x_ticks(&plot, &view.clocks, zone).into_iter().map(|t| json!({ "at": t, "text": clock(t) })).collect::<Vec<_>>(),
            "zone": chart::zone_note(place, &view.clocks.zone_name(profile.t0(), zone)).0,
            "summary": chart::summary(&profile, &view.clocks, zone, view.ended()), "export": export,
        })
    }

    /// The aircraft's other flights, asked for when their tab is first shown.
    fn history(&mut self, state: &AppState, view: &View<'_>) -> Value {
        let reg = view.registration();
        self.history.update(state, reg, u64::from(view.flight.id));
        if reg.is_empty() {
            return explained("Recent flights", vec![], history::NO_REGISTRATION);
        }
        let Some(h) = self.history.history().filter(|h| !h.failed) else {
            return explained("Recent flights", vec![button(history::TRY_AGAIN, "historyRetry", "")], &history::failed_text(reg));
        };
        let Some(rows) = &h.rows else { return explained("Recent flights", vec![], "Loading…") };
        if rows.is_empty() {
            return explained("Recent flights", vec![], &history::empty_text(reg));
        }
        let reference = state.aircraft.reference().map(|r| r.as_ref());
        let clock = |(t, zone): (i64, Option<&str>)| if t == 0 { flight_panel::DASH.to_owned() } else { view.clocks.clock_at(t, zone) };
        let lines = rows
            .iter()
            .map(|r| {
                let v = history::row_view(r, view.flight.id, reference, &view.clocks, view.now_ms);
                json!({
                    "label": format!("{}  {}", v.number, v.legs), "note": format!("{} · {} – {}", v.day, clock(v.dep), clock(v.arr)), "value": v.status, "tone": v.tone.map(|t| t.as_str()),
                    "do": v.enabled.then_some("flight"), "id": r.flight_id.map(|id| id.to_string()),
                })
            })
            .collect();
        explained("Recent flights", lines, history::LIVE_NOTE)
    }

    /// The flights the aircraft made before this one, newest first.
    fn earlier(&mut self, state: &AppState, view: &View<'_>) -> Value {
        let reg = view.registration();
        self.history.update(state, reg, u64::from(view.flight.id));
        let rows = self.history.history().and_then(|h| h.rows.as_deref()).unwrap_or_default();
        let reference = state.aircraft.reference().map(|r| r.as_ref());
        let now = (view.now_ms / 1000.0) as i64;
        rows.iter()
            .map(|r| history::row_view(r, view.flight.id, reference, &view.clocks, view.now_ms))
            .filter(|v| !v.current && v.dep.0 < now)
            .map(|v| json!({ "title": v.number, "note": v.legs.replace(" – ", " → "), "value": v.status, "tone": v.tone.map(|t| t.as_str()) }))
            .collect()
    }

    fn train(&mut self, state: &AppState, now_ms: f64) -> Value {
        let Some(train) = state.trains.selected() else { return Value::Null };
        self.pass += 1;
        self.train.update(state, train, now_ms, self.pass);
        let clocks = &state.viewer_clocks;
        let place = position_at(train, now_ms as i64);
        let mut badges = Vec::new();
        if let Some((text, tone)) = train_list::delay_badge(train) {
            badges.push(badge(&text, &format!("{tone:?}").to_lowercase()));
        }
        let mut now = vec![row("Speed", train_panel::speed_text(train))];
        if let Some(heading) = heading_at(train, now_ms as i64) {
            now.push(row("Direction", degrees(heading)));
        }
        if let Some(to) = train.destination.as_deref().filter(|d| !d.is_empty()) {
            now.push(row(train_panel::DESTINATION, to));
        }
        now.push(row("Reported", train_position_age(train.position_unix, now_ms as i64).label));
        let stops = state.trains.live_stops().or(self.train.stops());
        let stops: Vec<Value> = match stops {
            Some(stops) => stops
                .iter()
                .map(|stop| {
                    let v = stop_view(stop);
                    let mut note: Vec<String> = stop.notes.clone();
                    if let Some(track) = stop.track.as_deref().filter(|t| !t.is_empty()) {
                        note.insert(0, format!("Track {track}"));
                    }
                    if stop.canceled {
                        note.insert(0, train_panel::CANCELLED.to_owned());
                    }
                    let late = v.late.unwrap_or(0);
                    let tone = if stop.canceled { "bad" } else if late > 0 { "warn" } else { "" };
                    json!({ "label": stop.name, "value": clocks.clock_at(v.time, None), "note": note.join(" · "), "tone": tone, "dim": v.passed })
                })
                .collect(),
            None if !train_panel::timetabled(train) => vec![row(train_panel::NO_TIMETABLE, "")],
            None if self.train.stops_failed() => vec![row(train_panel::STOPS_FAILED, "")],
            None => vec![row(train_panel::STOPS_LOADING, "")],
        };
        let heading = heading_at(train, now_ms as i64);
        let numbers: Vec<Value> = [
            Some(spoken("Speed", train_panel::speed_text(train), 300.0)),
            heading.map(|h| spoken("Direction", degrees(h), 0.0)),
        ]
        .into_iter()
        .flatten()
        .collect();
        // where the train is: after the stops it has passed
        let passed = stops.iter().filter(|s| s["dim"] == true).count();
        let timeline: Vec<Value> = stops
            .iter()
            .enumerate()
            .filter(|(_, s)| s["dim"].is_boolean())
            .map(|(n, s)| {
                let state = if n < passed { "done" } else if n == passed { "now" } else { "ahead" };
                json!({ "title": s["label"], "value": s["value"], "note": s["note"], "tone": s["tone"], "rest": "", "state": state })
            })
            .collect();
        let credit = train_credit(train.source);
        let about = vec![
            row("Operator", train.operator.as_deref().unwrap_or(train_panel::NOT_GIVEN)),
            row("Source", train_source_name(train.source)),
            row("Position", lat_lon(place.lat, place.lon)),
            link(credit.text, credit.url),
        ];
        let media = self.train.media();
        let photo = media.and_then(|m| m.photo.as_ref());
        json!({
            "kind": "train", "id": train.id, "title": train.name, "subtitle": train_label(train.kind), "letters": "", "numbers": numbers, "timeline": timeline,
            "badges": badges, "following": state.trains.following(), "canReload": true, "reloading": state.trains.reloading(now_ms),
            "logo": media.and_then(|m| m.logo.as_ref()),
            "photo": photo.map(|p| &p.url), "photoCredit": photo.map(|p| format!("Photo: Wikipedia, {}", p.title)), "photoLink": photo.map(|p| &p.page_url),
            "sections": [section("Now", now), section(train_panel::STOPS, stops), section("About", about)],
        })
    }
}

/// One of the numbers in sight: `text` whole, `value` and `unit` apart for a dial, `share` of the
/// dial's way round, `turn` for one that points.
fn number(title: &str, text: String, value: &str, unit: &str, share: f64, turn: Option<f64>) -> Value {
    json!({ "title": title, "text": text, "value": value, "unit": unit, "share": share.clamp(0.0, 1.0), "turn": turn })
}

/// A number from its words, `60 km/h`; `full` is the dial's full round, 0 for none.
fn spoken(title: &str, text: String, full: f64) -> Value {
    let (value, unit) = text.split_once(' ').unwrap_or((&text, ""));
    let share = if full > 0.0 { value.parse::<f64>().unwrap_or(0.0) / full } else { 0.0 };
    number(title, text.clone(), value, unit, share, None)
}

/// Altitude, speed, heading and climb, each dial's full round what an airliner reaches.
fn numbers(view: &View<'_>) -> Vec<Value> {
    let altitude = f64::from(view.altitude().max(0));
    let speed = view.info().map_or(view.flight.speed, |i| i.ground_speed);
    let track = f64::from(view.info().map_or(view.flight.track, |i| i.track));
    let values = overview::Values::of(view);
    let feet = group_thousands(altitude);
    let heading = format!("{:03}°", track.round() as i64 % 360);
    let mut all = vec![
        number("Altitude", if view.on_ground() { "On the ground".into() } else { format!("{feet} ft") }, &feet, "ft", altitude / 45_000.0, None),
        number("Speed", view.speed(), &speed.to_string(), "kt", f64::from(speed) / 650.0, None),
        number("Heading", heading.clone(), &heading, "", 0.0, Some(track)),
    ];
    if let Some(climb) = values.fr24_vs.or(values.measured_vs) {
        let level = climb.abs() < 200;
        let value = if level { "0".to_owned() } else { format!("{}{}", if climb > 0 { "+" } else { "−" }, group_thousands(f64::from(climb.abs()))) };
        let text = if level { "Level".to_owned() } else { format!("{value} ft/min") };
        all.push(number("Climb", text, &value, "ft/min", 0.5 + f64::from(climb) / 12_000.0, None));
    }
    all
}

/// `3 h 19 min`.
fn hours(seconds: u32) -> String {
    let minutes = seconds / 60;
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h {} min", minutes / 60, minutes % 60) }
}

/// Where the flight left, where it is, where it lands.
fn timeline(view: &View<'_>) -> Vec<Value> {
    let place = |destination: bool| {
        let airport = if destination { view.destination() } else { view.origin() };
        airport.map(|a| a.city.as_str()).filter(|c| !c.is_empty()).unwrap_or(view.code(destination)).to_owned()
    };
    let end = |destination: bool, title: String, state: &str, rest: String| {
        let (airport, when) = if destination { (view.destination(), view.arrival()) } else { (view.origin(), view.departure()) };
        let zone = airport.map(|a| a.timezone.as_str()).filter(|z| !z.is_empty());
        let time = if when.time == 0 { String::new() } else { view.clocks.clock_at(f64::from(when.time), zone) };
        json!({ "title": title, "value": time, "note": when.delay.as_ref().map_or("", |d| d.label.as_str()), "tone": when.delay.as_ref().map(|d| d.tone.as_str()), "rest": rest, "state": state })
    };
    let (from, to) = (place(false), place(true));
    let mut steps = Vec::new();
    let landed = view.schedule().is_some_and(|s| s.actual_arrival != 0);
    if !from.is_empty() {
        steps.push(end(false, format!("Left {from}"), "done", String::new()));
    }
    let now = numbers(view);
    let text = |n: usize| now.get(n).and_then(|v| v["text"].as_str()).unwrap_or_default().to_owned();
    if !landed {
        let flown = view.progress().filter(|p| p.traversed_distance > 0).map_or("On its way".to_owned(), |p| format!("{} flown", flight_panel::km(p.traversed_distance)));
        let climb = Some(text(3).to_lowercase()).filter(|c| !c.is_empty()).map(|c| format!(", {c}")).unwrap_or_default();
        steps.push(json!({ "title": flown, "value": text(0), "note": "", "tone": null, "rest": format!("{}, heading {}{climb}", text(1), text(2)), "state": "now" }));
    }
    if !to.is_empty() {
        let rest = view.progress().filter(|p| p.remaining_distance > 0 && !landed).map_or(String::new(), |p| format!("{} to go", flight_panel::km(p.remaining_distance)));
        steps.push(end(true, format!("{} {to}", if landed { "Landed in" } else { "Lands in" }), if landed { "done" } else { "ahead" }, rest));
    }
    steps
}

/// The flight as it is now, what signing in would add, and what the aircraft itself reports.
fn overview_tab(view: &View<'_>) -> Vec<Value> {
    let values = overview::Values::of(view);
    let track = view.info().map_or(view.flight.track, |i| i.track);
    let mut now = vec![row("Altitude", view.level()), row("Speed", view.speed()), row("Track", degrees(f64::from(track)))];
    if let Some(vs) = values.fr24_vs {
        now.push(row("Vertical speed", overview::signed(Some(vs))));
    } else if let Some(vs) = values.measured_vs {
        now.push(noted("Vertical speed", overview::signed(Some(vs)), overview::VIA_TOOLTIP));
    }
    if values.fr24_squawk != 0 {
        now.push(row("Squawk", overview::squawk(values.fr24_squawk)));
    } else if let Some(m) = view.measured.filter(|m| !m.squawk.is_empty()) {
        now.push(noted("Squawk", m.squawk.as_str(), overview::VIA_TOOLTIP));
    }
    if !view.flight.flight.is_empty() {
        now.push(row("Flight number", view.flight.flight.as_str()));
    }
    if let Some(p) = view.progress() {
        now.push(row("Phase", overview::sentence(&p.flight_stage)));
    }
    if let Some(airspace) = view.info().map(|i| i.airspace.as_str()).filter(|a| !a.is_empty()) {
        now.push(row("Airspace", airspace));
    }
    let mut sections = Vec::new();
    if values.gated.is_empty() {
        sections.push(section("Now", now));
    } else {
        now.push(button(route::SIGN_IN, "keys", ""));
        sections.push(explained("Now", now, &sign_in_note(&values.gated)));
    }
    if let Some(measured) = view.measured {
        let readings = aircraft_readings(measured);
        let mut rows: Vec<Value> = readings.first.iter().chain(&readings.more).map(reading).collect();
        rows.push(link(overview::VIA, ADSB_LOL_URL));
        let mut notes = Vec::new();
        if !readings.unreported.is_empty() {
            notes.push(format!("Not reported by this aircraft: {}.", listing(&readings.unreported)));
        }
        if measured.mlat {
            notes.push(overview::MLAT_NOTE.to_owned());
        }
        sections.push(explained(overview::MEASURED, rows, &notes.join(" ")));
    }
    sections
}

/// The filed route or the estimate, its distances, and what the lines on the map mean.
fn route_tab(view: &View<'_>) -> Vec<Value> {
    let airac = airac_cycle(view.now_ms as i64);
    let mut rows = vec![row("Route", route::badge(view.route).0), noted("AIRAC cycle", airac.ident.as_str(), &route::airac_tooltip(&airac))];
    let plan = view.details.and_then(|d| d.flight_plan.as_ref()).filter(|_| view.route.is_some_and(|r| r.kind == RouteKind::Filed));
    let note = if let Some(plan) = plan {
        rows.push(noted("Filed route", "", if plan.route.is_empty() { route::DIRECT } else { &plan.route }));
        rows.push(row("Waypoints", plan.waypoints.len().to_string()));
        if !plan.alternates.is_empty() {
            rows.push(row("Alternates", plan.alternates.join(", ")));
        }
        route::filed_note(&airac)
    } else {
        if !view.authenticated {
            rows.push(button(route::SIGN_IN, "keys", ""));
        }
        route::explanation(view.route, &airac.ident).into_iter().map(|r| r.text).collect()
    };
    let mut sections = vec![explained("Route", rows, &note)];
    if let Some(p) = view.progress().filter(|p| p.great_circle_distance != 0) {
        sections.push(section("Distance", route::distance_facts(p).into_iter().map(|(label, value)| row(label, value)).collect()));
    }
    let (legend, credit) = route::legend(view.route, view.opensky_added);
    let key = legend
        .into_iter()
        .map(|l| {
            let (colors, dashed) = match l.swatch {
                route::Swatch::Gradient => (route::stops().iter().map(|(_, [r, g, b])| format!("#{r:02x}{g:02x}{b:02x}")).collect(), false),
                route::Swatch::Filed => (vec![hex(theme::LEGEND_FILED)], false),
                route::Swatch::Ahead => (vec![hex(theme::AMBER)], true),
                route::Swatch::Before => (vec![hex(theme::LEGEND_ESTIMATE)], true),
            };
            let note = [l.scale.then_some(route::SCALE), l.source].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            json!({ "label": l.runs.into_iter().map(|r| r.text).collect::<String>(), "value": "", "note": note, "swatch": { "colors": colors, "dashed": dashed } })
        })
        .collect();
    sections.push(explained("On the map", key, if credit { route::RUNWAYS_CREDIT } else { "" }));
    sections
}

fn ship(state: &AppState, now_ms: f64) -> Value {
    let Some(ship) = state.ships.selected() else { return Value::Null };
    let view = ship_panel::View {
        ship,
        details: state.ships.card_details(),
        error: state.ships.card_error(),
        now: now_ms,
        following: state.ships.following(),
        clocks: state.viewer_clocks.clone(),
    };
    let mut badges = Vec::new();
    if let Some(status) = view.status() {
        badges.push(badge(&status.label, &format!("{:?}", nav_tone(status)).to_lowercase()));
    }
    if view.sar() {
        badges.push(badge(ship_panel::SAR, ""));
    }
    let mut voyage = vec![row(ship_panel::DESTINATION, view.destination().unwrap_or(ship_panel::NOT_GIVEN))];
    if let Some(eta) = view.eta() {
        let (label, note) = if view.eta_passed() { (ship_panel::ETA_PASSED, ship_panel::ETA_PASSED_TOOLTIP) } else { (ship_panel::ETA, "") };
        voyage.push(noted(label, view.clocks.clock_with_zone(eta, Some("UTC")), note));
    }
    if view.moving() {
        voyage.push(row("Speed", view.speed()));
        voyage.push(row("Course", view.course()));
    }
    if let Some(age) = view.age() {
        voyage.push(noted("Reported", age.label, if view.details.is_some_and(|d| d.satellite) { ship_panel::VIA_SATELLITE } else { "" }));
    } else if ship.old {
        voyage.push(row("Reported", ship_panel::OLD_POSITION));
    }
    let facts = view.facts().into_iter().map(|f| row(f.label, f.value)).collect();
    let mut sections = Vec::new();
    if view.error.is_some() {
        sections.push(explained("VesselFinder", vec![button(ship_panel::RETRY, "retryCard", "")], ship_panel::FAILED));
    }
    sections.push(explained("Voyage", voyage, &view.crew_note().unwrap_or_default()));
    sections.push(explained("Ship", facts, if view.details.is_some() { ship_panel::DATA_CREDIT } else { "" }));
    json!({
        "kind": "ship", "id": ship.id.to_string(), "title": view.name(), "subtitle": view.subtitle(), "letters": "",
        "numbers": if view.moving() { vec![spoken("Speed", view.speed(), 30.0), spoken("Course", view.course(), 0.0)] } else { vec![] }, "badges": badges,
        "following": view.following, "loading": view.loading(),
        "photo": view.photo_id().map(|id| ship_photo_url(id, false)), "photoCredit": view.photo_id().map(|_| ship_panel::PHOTO_CREDIT), "photoLink": view.page_url(),
        "link": view.page_url().map(|url| json!({ "title": ship_panel::VESSELFINDER, "url": url })),
        "sections": sections,
    })
}

fn board(state: &AppState, code: &str, now_ms: f64) -> Value {
    let airport = state.aircraft.reference_airports().iter().find(|a| a.iata.eq_ignore_ascii_case(code)).map(|a| &**a);
    let zone = airport_panel::zone(airport);
    let clocks = &state.viewer_clocks;
    let mode = state.airport.mode();
    let rows = state.airport.rows().unwrap_or_default();
    let days = airport_panel::day_headings(clocks, rows, zone, now_ms);
    let rows: Vec<Value> = rows
        .iter()
        .zip(days)
        .map(|(r, day)| {
            let (place, iata) = airport_panel::place_text(mode, r);
            json!({
                "id": r.flight_id.unwrap_or(0).to_string(), "day": day, "enabled": airport_panel::enabled(r),
                "time": clocks.clock_at(r.scheduled, zone), "title": airport_panel::number_text(r),
                "subtitle": iata.map_or_else(|| place.clone(), |c| format!("{place} ({c})")), "note": airport_panel::extra_text(r),
                "status": r.status, "tone": rustradar_core::time::tone_of(r.status_color.as_deref()).map(|t| t.as_str()),
            })
        })
        .collect();
    let place = airport_panel::place_of(airport);
    let now = state.airport.now_ms() / 1000.0;
    let time = format!("{} {}", clocks.clock_at(now, zone), clocks.zone_name(now, zone));
    let subtitle = [code, &place, &time].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
    let phase = match airport_panel::body(state) {
        airport_panel::Body::Failed => "failed",
        airport_panel::Body::Loading => "loading",
        airport_panel::Body::Empty => "empty",
        airport_panel::Body::Rows => "rows",
    };
    json!({
        "kind": "airport", "id": code, "letters": code.chars().take(3).collect::<String>(), "title": airport.map_or(airport_panel::NO_NAME, |a| a.name.as_str()),
        "subtitle": subtitle,
        "sections": [], "badges": [], "canShow": airport.is_some(),
        "board": {
            "mode": if mode == BoardMode::Arrivals { "arrivals" } else { "departures" }, "phase": phase, "rows": rows,
            "more": state.airport.more(), "busy": state.airport.busy(), "note": airport_panel::updated_text(clocks, state.airport.updated_at(), code, zone),
        },
    })
}
