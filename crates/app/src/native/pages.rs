//! The bridge's pages: what the interface opens over itself (the filters, the API keys, the
//! keyboard shortcuts), as groups of the same few controls the settings are made of, and the
//! notices (an update, a map that stopped).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use egui::Color32;
use rustradar_core::filters::{CATEGORIES, Filters, MAX_ALTITUDE, active_count};
use rustradar_core::settings::Mode;
use rustradar_core::ship_list::{ShipFilters, ship_filter_count};
use rustradar_core::train_list::{TrainFilters, train_filter_count};
use serde_json::{Value, json};

use super::{choice, id_of, toggle};
use crate::state::ships::sizes_known;
use crate::state::shortcuts::Open;
use crate::state::theme::File;
use crate::state::{Action, AppState};
use crate::ui::filters::aircraft::{self as planes, Tallies};
use crate::ui::filters::{ships, trains};
use crate::ui::keys_dialog::{self as keys, Dialog};
use crate::ui::toast::{self, Toast};
use crate::ui::widgets::token_input::{three_letters, type_code};
use crate::ui::{map_error, shortcuts};

/// What the pages keep beside the app's state.
#[derive(Default)]
pub struct Pages {
    keys: Dialog,
    keys_open: bool,
    /// The text fields as the document last gave them or the platform last sent them, and how often
    /// the app itself has changed each: a field takes the document's text only when that grows, so
    /// an answer to an earlier key never undoes a later one.
    fields: HashMap<&'static str, (String, u32)>,
    /// What is typed in the airlines', types' and airports' fields.
    queries: HashMap<String, String>,
    tallies: Option<(u64, Tallies)>,
    toast: Arc<Mutex<Toast>>,
}

pub fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

pub fn button(id: &str, title: &str, enabled: bool) -> Value {
    json!({ "kind": "button", "id": id, "title": title, "hint": "", "enabled": enabled })
}

fn group(title: &str, items: Vec<Value>) -> Value {
    json!({ "title": title, "items": items })
}

fn checks(id: &str, title: &str, hint: &str, enabled: bool, options: Vec<Value>) -> Value {
    json!({ "kind": "checks", "id": id, "title": title, "hint": hint, "enabled": enabled, "options": options })
}

fn check(id: impl Into<String>, title: &str, on: bool, count: usize, color: Option<Color32>) -> Value {
    let count = (count > 0).then(|| rustradar_core::text::group_thousands(count as f64));
    json!({ "id": id.into(), "title": title, "on": on, "count": count, "color": color.map(hex) })
}

/// `value` in `list` or not.
fn put<T: PartialEq>(list: &mut Vec<T>, value: T, there: bool) {
    list.retain(|v| *v != value);
    if there {
        list.push(value);
    }
}

impl Pages {
    pub fn new(toast: Arc<Mutex<Toast>>) -> Pages {
        Pages { toast, ..Pages::default() }
    }

    /// The page's own asks, once a frame: the keys' (what they answer goes to `actions`) and the
    /// update's.
    pub fn poll(&mut self, state: &AppState, actions: &mut Vec<Action>) -> bool {
        let open = state.shortcuts.keys_open();
        if open && !self.keys_open {
            self.keys.feeds_from(state);
            self.keys.open();
        }
        self.keys_open = open;
        self.toast.lock().unwrap_or_else(PoisonError::into_inner).poll();
        self.keys.poll(actions)
    }

    fn text(&mut self, id: &'static str, title: &str, placeholder: &str, secure: bool, value: &str) -> Value {
        let field = self.fields.entry(id).or_default();
        if field.0 != value {
            *field = (value.to_owned(), field.1 + 1);
        }
        json!({ "kind": "text", "id": id, "title": title, "hint": "", "placeholder": placeholder, "secure": secure, "value": value, "revision": field.1 })
    }

    fn typed(&mut self, id: &'static str, text: &str) {
        self.fields.entry(id).or_default().0 = text.to_owned();
    }

    /// The page that is open, or null.
    pub fn document(&mut self, state: &AppState, now_ms: f64) -> Value {
        let s = &state.shortcuts;
        if s.keys_open() {
            self.keys_page(state)
        } else if s.help_open() {
            let rows = shortcuts::rows(state.dev_mode()).iter().map(|(keys, title)| json!({ "kind": "keys", "id": title, "title": title, "hint": "", "keys": keys.join("  ") })).collect();
            json!({ "id": "help", "title": shortcuts::TITLE, "groups": [group("", rows)] })
        } else if s.filters_open() {
            let (shown, total) = count(state, now_ms);
            let groups = match state.persisted.settings.mode {
                Mode::Aircraft => self.aircraft_filters(state),
                Mode::Trains => train_filters(state),
                Mode::Ships => ship_filters(state),
            };
            json!({
                "id": "filters", "title": planes::TITLE, "subtitle": planes::shown_text(shown, total), "groups": groups,
                "secondary": button("resetFilters", "Reset", active(state) > 0),
            })
        } else {
            Value::Null
        }
    }

    /// The first few filters, for a theme that keeps them in sight: checks, and the highest altitude.
    pub fn quick(&mut self, state: &AppState) -> Vec<Value> {
        let groups = match state.persisted.settings.mode {
            Mode::Aircraft => self.aircraft_filters(state),
            Mode::Trains => train_filters(state),
            Mode::Ships => ship_filters(state),
        };
        let mut items: Vec<Value> = groups.into_iter().flat_map(|mut g| g["items"].as_array_mut().map(std::mem::take).unwrap_or_default()).filter(|i| i["kind"] == "checks" || i["kind"] == "range").collect();
        // the checks first, few enough for a sidebar
        items.sort_by_key(|i| i["kind"] == "range");
        items.truncate(2);
        for item in &mut items {
            if let Some(options) = item["options"].as_array_mut() {
                options.truncate(5);
            }
        }
        items
    }

    fn keys_page(&mut self, state: &AppState) -> Value {
        let form = self.keys.form.clone();
        let idle = !self.keys.busy;
        let signed_in = state.aircraft.session().is_some_and(|s| s.authenticated);
        let mut login = vec![
            self.text("fr24Email", keys::EMAIL, "", false, &form.fr24_email),
            self.text("fr24Password", keys::PASSWORD, "", true, &form.fr24_password),
        ];
        if signed_in {
            login.push(button("signOut", keys::SIGN_OUT, idle));
        }
        let trafikverket = vec![self.text("trafikverket", keys::API_KEY, "", false, &form.trafikverket)];
        let lantmateriet = vec![
            self.text("lantmaterietUser", keys::USER_NAME, "", false, &form.lantmateriet_user),
            self.text("lantmaterietPassword", keys::PASSWORD, "", true, &form.lantmateriet_password),
        ];
        let mut file = vec![toggle("withLogin", keys::WITH_LOGIN, "", self.keys.with_login)];
        if !crate::platform::PHONE {
            file.push(button("importKeys", keys::IMPORT, idle));
        }
        file.push(button("exportKeys", keys::EXPORT, idle));
        let with = |mut group: Value, note: String, link: Value, badge: Option<&str>| {
            group["note"] = note.into();
            group["link"] = link;
            group["badge"] = json!(badge.map(|b| json!({ "text": b, "tone": "good" })));
            group
        };
        json!({
            "id": "keys", "title": keys::TITLE,
            "groups": [
                with(group(keys::FR24, login), keys::FR24_NOTE.to_owned(), Value::Null, signed_in.then_some(keys::SIGNED_IN)),
                with(
                    group(keys::TRAFIKVERKET, trafikverket),
                    format!("{}{}{}", keys::TRAFIKVERKET_NOTE, keys::TRAFIKVERKET_LINK, keys::TRAFIKVERKET_NOTE_END),
                    json!({ "title": keys::TRAFIKVERKET_LINK, "url": keys::TRAFIKVERKET_URL }),
                    None,
                ),
                with(
                    group(keys::LANTMATERIET, lantmateriet),
                    format!("{}{}{}", keys::LANTMATERIET_NOTE, keys::LANTMATERIET_LINK, keys::LANTMATERIET_NOTE_END),
                    json!({ "title": keys::LANTMATERIET_LINK, "url": keys::LANTMATERIET_URL }),
                    None,
                ),
                with(group("File", file), keys::FINE_PRINT.to_owned(), Value::Null, None),
            ],
            "status": self.keys.status.as_ref().map(|s| json!({ "text": s.text, "tone": if s.error { "bad" } else { "good" } })),
            "primary": button("saveKeys", self.keys.primary_label(), self.keys.can_save()),
        })
    }

    fn aircraft_filters(&mut self, state: &AppState) -> Vec<Value> {
        let f = &state.persisted.filters;
        let generation = state.aircraft.generation();
        if self.tallies.as_ref().is_none_or(|(g, _)| *g != generation) {
            self.tallies = Some((generation, Tallies::new(state.aircraft.flights())));
        }
        let text = self.text("text", planes::TEXT_LABEL, planes::TEXT_PLACEHOLDER, false, &f.text);
        let categories = CATEGORIES.iter().map(|c| check(c.id.to_string(), c.label, f.categories.contains(&c.id), 0, None)).collect();
        let altitude = json!({
            "kind": "range", "id": "altitude", "title": "Altitude", "hint": planes::altitude_text(f.altitude),
            "low": f.altitude.0, "high": f.altitude.1, "min": 0, "max": MAX_ALTITUDE, "step": planes::STEP,
        });
        let reference = state.aircraft.reference().map(Arc::as_ref);
        let tokens = |id: &str, title: &str, placeholder: &str, hint: &str, picked: &[String], chip: &dyn Fn(&str) -> String| {
            let query = self.queries.get(id).map_or("", String::as_str);
            let suggestions: Vec<Value> = suggest(id, state, self.tallies.as_ref().map(|t| &t.1), query, picked)
                .into_iter()
                .map(|(value, title, detail)| json!({ "id": value, "title": title, "count": detail }))
                .collect();
            let picked: Vec<Value> = picked.iter().map(|v| json!({ "id": v, "title": chip(v) })).collect();
            json!({ "kind": "tokens", "id": id, "title": title, "hint": hint, "placeholder": placeholder, "picked": picked, "options": suggestions })
        };
        let airlines = tokens("airlines", "Airlines", planes::AIRLINES_PLACEHOLDER, "", &f.airlines, &|v| planes::airline_chip(reference, v));
        let types = tokens("types", "Aircraft types", planes::TYPES_PLACEHOLDER, planes::TYPES_HINT, &f.types, &str::to_owned);
        let airports = tokens("airports", "Airports", planes::AIRPORTS_PLACEHOLDER, planes::AIRPORTS_HINT, &f.airports, &|v| planes::airport_chip(reference, v));
        vec![
            group("", vec![text]),
            group("", vec![airlines]),
            group("", vec![types]),
            group("", vec![airports]),
            group("", vec![altitude, toggle("airborne", "In the air", "", f.airborne), toggle("onGround", "On the ground", "", f.on_ground)]),
            group("", vec![checks("categories", "Categories", "", true, categories)]),
        ]
    }

    /// Sets the control `id` of a page. `None`: there is no such control or value.
    pub fn set(&mut self, state: &AppState, id: &str, command: &Value) -> Option<Vec<Action>> {
        let on = command["on"].as_bool();
        let value = command["value"].as_str();
        let p = &state.persisted;
        // the keys
        match id {
            "fr24Email" => {
                self.typed("fr24Email", value?);
                self.keys.form.fr24_email = value?.to_owned();
                return Some(vec![]);
            }
            "fr24Password" => {
                self.typed("fr24Password", value?);
                self.keys.form.fr24_password = value?.to_owned();
                return Some(vec![]);
            }
            "trafikverket" => {
                self.typed("trafikverket", value?);
                self.keys.form.trafikverket = value?.to_owned();
                return Some(vec![]);
            }
            "lantmaterietUser" => {
                self.typed("lantmaterietUser", value?);
                self.keys.form.lantmateriet_user = value?.to_owned();
                return Some(vec![]);
            }
            "lantmaterietPassword" => {
                self.typed("lantmaterietPassword", value?);
                self.keys.form.lantmateriet_password = value?.to_owned();
                return Some(vec![]);
            }
            "withLogin" => {
                self.keys.with_login = on?;
                return Some(vec![]);
            }
            _ => {}
        }
        if let Some(train) = set_trains(state, id, on, value) {
            state.train_filters_handed.set(Some(train));
            return Some(vec![Action::SetTrainFilters]);
        }
        if let Some(ship) = set_ships(state, id, on, value) {
            state.ship_filters_handed.set(Some(ship));
            return Some(vec![Action::SetShipFilters]);
        }
        let mut f = p.filters.clone();
        match id {
            "text" => {
                self.typed("text", value?);
                f.text = value?.to_owned();
            }
            "categories" => match value {
                Some(value) => {
                    put(&mut f.categories, CATEGORIES.iter().find(|c| c.id.to_string() == value)?.id, on?);
                    f.categories.sort_unstable();
                }
                None => f.categories = CATEGORIES.iter().filter(|_| on == Some(true)).map(|c| c.id).collect(),
            },
            "altitude" => {
                // the two ends a step apart at least
                let step = |key: &str| Some((command[key].as_f64()? / f64::from(planes::STEP)).round() as i32 * planes::STEP);
                let low = step("low")?.clamp(0, MAX_ALTITUDE - planes::STEP);
                f.altitude = (low, step("high")?.clamp(low + planes::STEP, MAX_ALTITUDE));
            }
            "airborne" => f.airborne = on?,
            "onGround" => f.on_ground = on?,
            "airlines" | "types" | "airports" => {
                if let Some(query) = command["query"].as_str() {
                    self.queries.insert(id.to_owned(), query.to_owned());
                    return Some(vec![]);
                }
                let list = match id {
                    "airlines" => &mut f.airlines,
                    "types" => &mut f.types,
                    _ => &mut f.airports,
                };
                // Return: the first suggestion, else the code as typed
                let entered = command["entry"].as_str().map(|entry| {
                    let first = suggest(id, state, self.tallies.as_ref().map(|t| &t.1), entry, list).into_iter().next().map(|s| s.0);
                    first.filter(|_| !entry.trim().is_empty()).or_else(|| if id == "types" { type_code(entry.trim()) } else { three_letters(entry.trim()) })
                });
                match entered {
                    // not a code: left in the field
                    Some(None) => return Some(vec![]),
                    Some(Some(code)) => put(list, code, true),
                    None => put(list, value?.to_owned(), on?),
                }
                self.queries.remove(id);
            }
            _ => return None,
        }
        state.filters_handed.set(Some(f));
        Some(vec![Action::SetFilters])
    }

    /// Presses the button `id` of a page or a notice.
    pub fn press(&mut self, state: &AppState, id: &str) -> Option<Vec<Action>> {
        match id {
            "saveKeys" => self.keys.submit(),
            "signOut" => self.keys.sign_out(),
            "importKeys" => self.keys.import(),
            "exportKeys" => self.keys.export(),
            "restart" => self.toast.lock().unwrap_or_else(PoisonError::into_inner).restart(toast::ANDROID),
            "later" => {
                if let Some(version) = &state.update_ready {
                    self.toast.lock().unwrap_or_else(PoisonError::into_inner).dismiss(version);
                }
            }
            "addTheme" => return Some(vec![Action::ThemeFile(File::Add)]),
            "copyTheme" => return Some(vec![Action::ThemeFile(File::Copy)]),
            "removeTheme" => return Some(vec![Action::ThemeFile(File::Remove)]),
            "heard" => return Some(vec![Action::ThemeFile(File::Heard)]),
            "openDev" => return Some(vec![Action::Open(Open::Dev, true)]),
            "resetFilters" => return Some(vec![reset(state)]),
            _ => return None,
        }
        Some(vec![])
    }

    /// What must be said whatever is on show: the map stopped (`error`: what went wrong, and
    /// everything about it to copy), an update is ready.
    pub fn notices(&self, state: &AppState, error: Option<&(String, String)>) -> Vec<Value> {
        let mut notices = Vec::new();
        if let Some((message, details)) = error {
            notices.push(json!({
                "id": "map", "tone": "bad", "title": map_error::TITLE, "text": message, "button": button("retryMap", map_error::RETRY, true),
                "copy": details, "copyTitle": map_error::COPY_DETAILS, "close": null,
            }));
        }
        if let Some((said, bad)) = &state.themes.said {
            notices.push(json!({
                "id": "theme", "tone": if *bad { "bad" } else { "good" }, "title": "Themes", "text": said,
                "button": button("heard", "OK", true), "copy": null, "copyTitle": "", "close": null,
            }));
        }
        let toast = self.toast.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(version) = state.update_ready.as_deref().filter(|v| toast.shows(Some(v))) {
            notices.push(json!({
                "id": "update", "tone": if toast.error.is_some() { "bad" } else { "good" }, "title": toast::title(version), "text": toast.sub(toast::ANDROID),
                "button": button("restart", toast.button_label(toast::ANDROID), !toast.restarting), "copy": null, "copyTitle": "", "close": "later",
            }));
        }
        notices
    }
}

/// The suggestions for `query` in the field `id`: each one's code, title and how many fly now.
fn suggest(id: &str, state: &AppState, tallies: Option<&Tallies>, query: &str, picked: &[String]) -> Vec<(String, String, Option<String>)> {
    let Some(tallies) = tallies else { return Vec::new() };
    let reference = state.aircraft.reference().map(Arc::as_ref);
    match id {
        "airlines" => planes::suggest_airlines(reference, tallies, query, picked),
        "types" => planes::suggest_types(tallies, query, picked),
        _ => planes::suggest_airports(reference, tallies, query, picked),
    }
    .into_iter()
    .map(|s| (s.value, s.label, s.detail))
    .collect()
}

/// How many filters of the mode are on.
pub fn active(state: &AppState) -> usize {
    match state.persisted.settings.mode {
        Mode::Aircraft => active_count(&state.persisted.filters),
        Mode::Trains => train_filter_count(&state.persisted.train_filters),
        Mode::Ships => ship_filter_count(&state.persisted.ship_filters),
    }
}

/// How many of the mode's traffic the filters keep, of how many.
fn count(state: &AppState, now_ms: f64) -> (usize, usize) {
    let p = &state.persisted;
    match p.settings.mode {
        Mode::Aircraft => (state.aircraft.filtered_len(), state.aircraft.flights().len()),
        Mode::Trains => (state.trains.matching(&p.train_filters, "", now_ms).count(), state.trains.trains().len()),
        Mode::Ships => (ships::shown(state.ships.ships(), &p.ship_filters), state.ships.ships().len()),
    }
}

/// The mode's filters as they are by default, the sort kept.
pub fn reset(state: &AppState) -> Action {
    let p = &state.persisted;
    match p.settings.mode {
        Mode::Aircraft => {
            state.filters_handed.set(Some(Filters::default()));
            Action::SetFilters
        }
        Mode::Trains => {
            state.train_filters_handed.set(Some(trains::reset(&p.train_filters)));
            Action::SetTrainFilters
        }
        Mode::Ships => {
            state.ship_filters_handed.set(Some(ships::reset(&p.ship_filters)));
            Action::SetShipFilters
        }
    }
}

fn train_filters(state: &AppState) -> Vec<Value> {
    let f = &state.persisted.train_filters;
    let all = state.trains.trains();
    let kinds = trains::kind_options(all).into_iter().map(|k| check(id_of(&k.kind), k.label, !f.hidden_kinds.contains(&k.kind), k.count, Some(k.color))).collect();
    let operators = trains::operator_options(all, &f.hidden_operators).into_iter().map(|o| check(o.name.clone(), &o.label, !f.hidden_operators.contains(&o.name), o.count, o.color)).collect();
    vec![
        group("", vec![toggle("delayedOnly", trains::DELAYED_ONLY, trains::DELAYED_HINT, f.delayed_only)]),
        group("", vec![checks("trainKinds", "Kind", "", true, kinds)]),
        group("", vec![checks("operators", "Operator", trains::OPERATOR_HINT, true, operators)]),
    ]
}

fn set_trains(state: &AppState, id: &str, on: Option<bool>, value: Option<&str>) -> Option<TrainFilters> {
    let mut f = state.persisted.train_filters.clone();
    let all = state.trains.trains();
    match id {
        "delayedOnly" => f.delayed_only = on?,
        "trainKinds" => {
            let kinds = trains::kind_options(all).into_iter().map(|k| k.kind);
            for kind in kinds.filter(|k| value.is_none_or(|v| id_of(k) == v)) {
                put(&mut f.hidden_kinds, kind, !on?);
            }
        }
        "operators" => {
            for o in trains::operator_options(all, &state.persisted.train_filters.hidden_operators).into_iter().filter(|o| value.is_none_or(|v| o.name == v)) {
                put(&mut f.hidden_operators, o.name, !on?);
            }
        }
        _ => return None,
    }
    Some(f)
}

fn ship_filters(state: &AppState) -> Vec<Value> {
    let f = &state.persisted.ship_filters;
    let all = state.ships.ships();
    let known = sizes_known(state.controller.view().zoom);
    let kinds = ships::kind_options(all).into_iter().map(|k| check(k.key.to_string(), k.label, !f.hidden_kinds.contains(&k.key), k.count, Some(k.color))).collect();
    let sizes = ships::size_options(all, known).into_iter().map(|(size, label, count)| check(size.to_string(), label, !f.hidden_sizes.contains(&size), count.unwrap_or(0), None)).collect();
    vec![
        group(
            "",
            vec![
                choice("motion", ships::MOVEMENT, ships::MOVEMENT_HINT, &id_of(&f.motion), ships::MOTIONS.map(|(v, t)| (id_of(&v), t))),
                toggle("hideOld", ships::HIDE_OLD, ships::HIDE_OLD_HINT, f.hide_old),
            ],
        ),
        group("", vec![checks("shipKinds", ships::TYPE, "", true, kinds)]),
        group("", vec![checks("sizes", ships::SIZE, if known { "" } else { ships::SIZES_HINT }, known, sizes)]),
    ]
}

fn set_ships(state: &AppState, id: &str, on: Option<bool>, value: Option<&str>) -> Option<ShipFilters> {
    let mut f = state.persisted.ship_filters.clone();
    let all = state.ships.ships();
    match id {
        "motion" => f.motion = ships::MOTIONS.into_iter().find(|(v, _)| Some(id_of(v).as_str()) == value)?.0,
        "hideOld" => f.hide_old = on?,
        "shipKinds" => {
            for k in ships::kind_options(all).into_iter().filter(|k| value.is_none_or(|v| k.key.to_string() == v)) {
                put(&mut f.hidden_kinds, k.key, !on?);
            }
        }
        "sizes" => {
            for (size, ..) in ships::size_options(all, true).into_iter().filter(|(size, ..)| value.is_none_or(|v| size.to_string() == v)) {
                put(&mut f.hidden_sizes, size, !on?);
            }
        }
        _ => return None,
    }
    Some(f)
}

/// The page a command names.
pub fn page(id: &str) -> Option<Open> {
    match id {
        "filters" => Some(Open::Filters),
        "keys" => Some(Open::Keys),
        "help" => Some(Open::Help),
        _ => None,
    }
}
