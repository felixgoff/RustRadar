//! Themes: how the interface looks and where its parts stand, as data. A theme is one JSON file
//! (`themes/`, `docs/THEMES.md`); the platforms and the egui interface draw what [`Theme::layout`]
//! answers and know nothing of any one theme.
//!
//! Any object in a theme may hold changes to itself for a [`Case`] (`"windows"`, `"none"`, …):
//! they are merged in, in [`CASES`]' order, when that case holds. A theme is taken only if it
//! reads well in every case ([`Theme::parse`]), so what is drawn needs no checks of its own.

use std::fmt;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The built-in themes' ids and files, in the menu's order.
pub const BUILT_IN: [(&str, &str); 5] = [
    ("callout", include_str!("../../../themes/callout.json")),
    ("side-cards", include_str!("../../../themes/side-cards.json")),
    ("flight-deck", include_str!("../../../themes/flight-deck.json")),
    ("workspace", include_str!("../../../themes/workspace.json")),
    ("journey", include_str!("../../../themes/journey.json")),
];
pub const DEFAULT: &str = "callout";
/// The largest file taken, bytes.
pub const MAX_BYTES: usize = 64 * 1024;
/// Deeper than any theme needs; keeps a made-up file from exhausting the stack.
const MAX_DEPTH: usize = 12;
const MAX_NODES: usize = 200;

/// The built-in themes, read once.
pub static THEMES: LazyLock<Vec<Theme>> = LazyLock::new(|| BUILT_IN.iter().map(|(_, text)| Theme::parse(text).expect("a built-in theme reads well (tested)")).collect());

/// The built-in theme `id`, or the default.
pub fn built_in(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

/// What is on show, which a theme may answer to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Case {
    pub windows: bool,
    pub phone: bool,
    /// Nothing is picked.
    pub none: bool,
    /// The whole details were asked for.
    pub details: bool,
    /// The search is in use.
    pub browsing: bool,
    /// The list was put away.
    pub folded: bool,
    /// The map was asked to fill the window.
    pub map_only: bool,
    /// The window's size, px.
    pub size: [f32; 2],
}

type Holds = fn(&Case) -> bool;
/// The keys that hold changes, a later one winning.
const CASES: [(&str, Holds); 7] = [
    ("windows", |c| c.windows),
    ("none", |c| c.none),
    ("selected", |c| !c.none),
    ("details", |c| c.details && !c.none),
    ("folded", |c| c.folded),
    ("mapOnly", |c| c.map_only),
    ("browsing", |c| c.browsing),
];

/// `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub [u8; 4]);

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Color, D::Error> {
        let text = String::deserialize(d)?;
        let hex = text.strip_prefix('#').filter(|h| matches!(h.len(), 6 | 8) && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let hex = hex.ok_or_else(|| serde::de::Error::custom(format!("{text:?} is not a colour (write #rrggbb or #rrggbbaa)")))?;
        let byte = |i: usize| hex.get(i..i + 2).map_or(255, |b| u8::from_str_radix(b, 16).unwrap_or(255));
        Ok(Color([byte(0), byte(2), byte(4), byte(6)]))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b, a] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

impl Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// The colours, corners and text sizes of every panel.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Look {
    pub accent: Color,
    pub on_accent: Color,
    pub panel: Color,
    pub border: Color,
    /// Fields, buttons and tiles in a panel.
    pub fill: Color,
    pub text: Color,
    pub muted: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    /// Behind a map that does not fill the window.
    pub page: Color,
    /// Around the globe (the realistic map has a sky of its own).
    pub space: Color,
    /// The corners of panels, of the buttons and fields in them, and of tiles, px.
    pub radius: f32,
    pub control: f32,
    pub tile: f32,
    /// Text, and the small text, px.
    pub text_size: f32,
    pub small: f32,
    /// The height of buttons and fields, px.
    pub button: f32,
    pub field: f32,
    pub blur: bool,
    /// A chip that is not chosen.
    pub chip: Color,
    /// The chosen row is filled with the accent; otherwise marked with a bar of it.
    pub filled: bool,
}

impl Default for Look {
    fn default() -> Look {
        Look {
            accent: Color([0x1f, 0x6f, 0xd6, 255]),
            on_accent: Color([255; 4]),
            panel: Color([44, 51, 66, 189]),
            border: Color([255, 255, 255, 41]),
            fill: Color([255, 255, 255, 26]),
            text: Color([0xf3, 0xf5, 0xf9, 255]),
            muted: Color([0xb9, 0xc1, 0xce, 255]),
            good: Color([0x8f, 0xdc, 0x9a, 255]),
            warn: Color([0xff, 0xc4, 0x6b, 255]),
            bad: Color([0xff, 0x8a, 0x80, 255]),
            page: Color([0x0c, 0x12, 0x24, 255]),
            space: Color([0x0c, 0x12, 0x24, 255]),
            radius: 20.0,
            control: 99.0,
            tile: 14.0,
            text_size: 13.0,
            small: 12.0,
            button: 32.0,
            field: 34.0,
            blur: true,
            chip: Color([0x2b, 0x30, 0x3b, 255]),
            filled: true,
        }
    }
}

/// How far from the window's edges, px; without a `height` or both of `top` and `bottom` a panel
/// is as tall as what is in it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct At {
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub top: Option<f32>,
    pub bottom: Option<f32>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// In the middle, from side to side.
    pub centre: bool,
    /// Held to what is picked on the map, with a tail to it.
    pub beside: Option<Side>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Right,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// What of the map is left free; it is centred there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Free {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    // what holds others
    Row,
    Column,
    // room, or a line, between others
    Space,
    Line,
    // finding things
    Search,
    Modes,
    Filters,
    QuickFilters,
    Heading,
    List,
    Settings,
    Fold,
    Back,
    // what is picked
    Photo,
    Hero,
    Title,
    Route,
    Numbers,
    Chart,
    Timeline,
    Earlier,
    Sections,
    Actions,
    Follow,
    Details,
    Close,
    // the map
    MapButtons,
    OpenMap,
    Credits,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Style {
    #[default]
    Plain,
    // lists
    Chips,
    Table,
    // numbers
    Tiles,
    Text,
    Dials,
    Rows,
    // modes
    Links,
    Tabs,
    // map buttons
    Tall,
    // a search that names all it finds
    Everything,
}

/// One thing in a panel.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Node {
    pub piece: Kind,
    #[serde(default)]
    pub style: Style,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// The size of its largest text, px.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    /// How many of its things are shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<usize>,
    /// Takes the room that is left.
    #[serde(default)]
    pub grow: bool,
    /// On the panel itself, without a field's or button's own fill.
    #[serde(default)]
    pub bare: bool,
    /// To the panel's edges, past its padding.
    #[serde(default)]
    pub bleed: bool,
    #[serde(default)]
    pub hide: bool,
    /// Left out of a window smaller than this, px.
    #[serde(default, skip_serializing)]
    pub min_width: f32,
    #[serde(default, skip_serializing)]
    pub min_height: f32,
}

/// A panel over the map.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    /// Names the panel from one moment to the next.
    pub id: String,
    #[serde(default)]
    pub at: At,
    pub pieces: Vec<Node>,
    /// Top and bottom, left and right, px.
    #[serde(default = "Panel::padding")]
    pub padding: [f32; 2],
    #[serde(default = "Panel::gap")]
    pub gap: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    /// Nothing drawn behind the pieces.
    #[serde(default)]
    pub bare: bool,
    /// A line along this edge alone, and no shadow: the panel is part of the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<Edge>,
    /// A sheet that is dragged down to this height and back up, px.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peek: Option<f32>,
    #[serde(default)]
    pub hide: bool,
    #[serde(default, skip_serializing)]
    pub min_width: f32,
    #[serde(default, skip_serializing)]
    pub min_height: f32,
}

impl Panel {
    fn padding() -> [f32; 2] {
        [4.0, 4.0]
    }
    fn gap() -> f32 {
        10.0
    }
}

/// Where everything stands in one [`Case`].
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Layout {
    #[serde(default)]
    pub map: Free,
    /// The map shows only in this place, the look's `page` colour around it; its corners, px.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<At>,
    /// Where the Mac's window buttons stand, px from the left and the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lights: Option<[f32; 2]>,
    /// What stands in the title bar (Windows); panels are placed under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<Panel>,
    /// From the back to the front.
    pub panels: Vec<Panel>,
}

/// A theme, known to read well in every case.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    raw: Value,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    id: String,
    name: String,
    #[serde(default)]
    look: Value,
    wide: Value,
    phone: Value,
}

/// `object` with its changes for `case` merged in; a change may hold changes too.
fn merged(object: &Map<String, Value>, case: &Case, depth: usize) -> Map<String, Value> {
    let is_case = |k: &str, v: &Value| v.is_object() && CASES.iter().any(|(c, _)| *c == k);
    let mut now: Map<String, Value> = object.iter().filter(|(k, v)| !is_case(k, v)).map(|(k, v)| (k.clone(), v.clone())).collect();
    for (key, holds) in CASES {
        if let Some(Value::Object(changes)) = object.get(key).filter(|v| holds(case) && is_case(key, v) && depth < MAX_DEPTH) {
            now.extend(merged(changes, case, depth + 1));
        }
    }
    now
}

/// `v` with the changes for `case` merged in and the shorthands written out.
fn settled(v: &Value, case: &Case, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err("it is nested too deeply".into());
    }
    Ok(match v {
        Value::Object(object) => {
            let mut out = Map::new();
            for (k, v) in merged(object, case, 0) {
                let v = if matches!(k.as_str(), "pieces" | "items") { nodes(&v, case, depth + 1)? } else { settled(&v, case, depth + 1)? };
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(all) => Value::Array(all.iter().map(|v| settled(v, case, depth + 1)).collect::<Result<_, _>>()?),
        other => other.clone(),
    })
}

/// A list of pieces: `"list:chips"` is a piece and its style, a list in it is a row.
fn nodes(v: &Value, case: &Case, depth: usize) -> Result<Value, String> {
    let Value::Array(all) = v else { return Err("pieces must be a list".into()) };
    let node = |v: &Value| match v {
        Value::String(text) => {
            let (piece, style) = text.split_once(':').unwrap_or((text, "plain"));
            Ok(serde_json::json!({ "piece": piece, "style": style }))
        }
        Value::Array(_) => settled(&serde_json::json!({ "piece": "row", "items": v }), case, depth),
        other => settled(other, case, depth),
    };
    all.iter().map(node).collect::<Result<Vec<_>, String>>().map(Value::Array)
}

fn held(v: &mut Option<f32>, low: f32, high: f32) {
    if let Some(v) = v {
        *v = v.clamp(low, high);
    }
}

impl At {
    fn hold(&mut self) {
        for v in [&mut self.left, &mut self.right, &mut self.top, &mut self.bottom] {
            held(v, 0.0, 4000.0);
        }
        held(&mut self.width, 40.0, 4000.0);
        held(&mut self.height, 24.0, 4000.0);
    }
}

/// Drops what the window has no room for, and holds the numbers to what can be drawn.
fn trim(all: &mut Vec<Node>, size: [f32; 2], count: &mut usize) {
    all.retain(|n| !n.hide && size[0] >= n.min_width && size[1] >= n.min_height);
    for n in all {
        *count += 1;
        held(&mut n.width, 1.0, 2000.0);
        held(&mut n.height, 1.0, 2000.0);
        held(&mut n.size, 9.0, 160.0);
        held(&mut n.gap, 0.0, 100.0);
        n.most = n.most.map(|m| m.clamp(1, 200));
        trim(&mut n.items, size, count);
    }
}

impl Panel {
    fn hold(&mut self, size: [f32; 2], count: &mut usize) {
        self.at.hold();
        self.padding = self.padding.map(|p| p.clamp(0.0, 100.0));
        self.gap = self.gap.clamp(0.0, 100.0);
        held(&mut self.radius, 0.0, 99.0);
        held(&mut self.peek, 60.0, 400.0);
        trim(&mut self.pieces, size, count);
    }
}

fn any(all: &[Node], is: &impl Fn(&Node) -> bool) -> bool {
    all.iter().any(|n| is(n) || any(&n.items, is))
}

impl Layout {
    /// Whether a piece of it is one of `kinds`.
    pub fn has(&self, kinds: &[Kind]) -> bool {
        self.bar.iter().chain(&self.panels).any(|p| any(&p.pieces, &|n: &Node| kinds.contains(&n.piece)))
    }
}

impl Theme {
    /// The theme a file holds, or in a few words what is wrong with it.
    pub fn parse(text: &str) -> Result<Theme, String> {
        if text.len() > MAX_BYTES {
            return Err("The file is too large (at most 64 KB).".into());
        }
        let raw: Value = serde_json::from_str(text).map_err(|e| format!("The file does not read as JSON: {e}."))?;
        let file = File::deserialize(&raw).map_err(|e| format!("This is not a theme: {e}."))?;
        if file.schema != 1 {
            return Err("The theme was made for another version of RustRadar.".into());
        }
        let name = file.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Err("The theme needs a name of at most 40 letters.".into());
        }
        // the id names the file it is kept in
        if file.id.is_empty() || file.id.len() > 40 || !file.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err("The theme's id may hold only small letters, digits and dashes.".into());
        }
        if !file.wide.is_object() || !file.phone.is_object() || !(file.look.is_object() || file.look.is_null()) {
            return Err("look, wide and phone must each be written in { }.".into());
        }
        let theme = Theme { id: file.id, name, raw, text: text.to_owned() };
        theme.check()?;
        Ok(theme)
    }

    /// Reads the theme in every case; the parts nobody may lose are there. (A larger window only
    /// ever has more in it, so the smallest and the largest stand for all.)
    fn check(&self) -> Result<(), String> {
        for bits in 0..256u32 {
            let bit = |n: u32| bits >> n & 1 == 1;
            let case = Case { windows: bit(0), phone: bit(1), none: bit(2), details: bit(3), browsing: bit(4), folded: bit(5), map_only: bit(6), size: [if bit(7) { f32::MAX } else { 0.0 }; 2] };
            let form = if case.phone { "phone" } else { "wide" };
            self.try_look(&case).map_err(|e| format!("look: {e}."))?;
            let layout = self.try_layout(&case).map_err(|e| format!("{form}: {e}."))?;
            // the map data's licences ask for them in sight
            if !layout.has(&[Kind::Credits]) {
                return Err(format!("{form}: the credits must always be shown."));
            }
            if case.details && !case.none && !case.folded && !case.map_only && !case.browsing && !layout.has(&[Kind::Sections]) {
                return Err(format!("{form}: \"sections\" must be shown when the details are open."));
            }
            if !case.none && !case.folded && !case.map_only && !case.browsing
                && !layout.has(&[Kind::Close, Kind::Title, Kind::Back])
                && !self.try_layout(&Case { details: true, ..case }).is_ok_and(|l| l.has(&[Kind::Close]))
            {
                return Err(format!("{form}: something picked needs \"title\", \"close\" or \"back\", to close it."));
            }
            if case.browsing && !layout.has(&[Kind::List]) {
                return Err(format!("{form}: \"list\" must be shown while searching: what is found stands in it."));
            }
            if case.none && !case.folded && !case.map_only && !case.details && !case.browsing {
                // each at once, or where the search or the map's own page has it
                let open = [case, Case { browsing: true, ..case }, Case { map_only: true, ..case }].map(|c| self.try_layout(&c));
                if !open.iter().flatten().any(|l| l.has(&[Kind::Filters, Kind::QuickFilters])) {
                    return Err(format!("{form}: \"filters\" is missing."));
                }
                for (kind, name) in [(Kind::Search, "search"), (Kind::MapButtons, "mapButtons"), (Kind::Modes, "modes")] {
                    if !open.iter().flatten().any(|l| l.has(&[kind])) {
                        return Err(format!("{form}: \"{name}\" is missing."));
                    }
                }
            }
        }
        Ok(())
    }

    fn try_look(&self, case: &Case) -> Result<Look, String> {
        let look = self.raw.get("look").filter(|l| !l.is_null()).cloned().unwrap_or_else(|| Value::Object(Map::new()));
        let mut look = look;
        // a phone's changes to the look
        let phone = look.as_object_mut().and_then(|l| l.remove("phone"));
        if case.phone && let (Value::Object(look), Some(Value::Object(changes))) = (&mut look, phone) {
            look.extend(changes);
        }
        let mut look = Look::deserialize(settled(&look, case, 1)?).map_err(|e| e.to_string())?;
        for (v, low, high) in [(&mut look.radius, 0.0, 60.0), (&mut look.control, 0.0, 99.0), (&mut look.tile, 0.0, 60.0), (&mut look.text_size, 11.0, 24.0), (&mut look.small, 10.0, 20.0), (&mut look.button, 24.0, 64.0), (&mut look.field, 24.0, 64.0)] {
            *v = v.clamp(low, high);
        }
        Ok(look)
    }

    fn try_layout(&self, case: &Case) -> Result<Layout, String> {
        let v = settled(&self.raw[if case.phone { "phone" } else { "wide" }], case, 0)?;
        // read one by one, so that what is wrong is said with its panel
        for (n, panel) in v["panels"].as_array().into_iter().flatten().enumerate() {
            let named = panel["id"].as_str().map_or_else(|| format!("panel {}", n + 1), |id| format!("panel \"{id}\""));
            Panel::deserialize(panel).map_err(|e| format!("{named}: {e}"))?;
        }
        let mut layout = Layout::deserialize(v).map_err(|e| e.to_string())?;
        let mut count = 0;
        let size = case.size;
        layout.panels.retain(|p| !p.hide && size[0] >= p.min_width && size[1] >= p.min_height);
        layout.bar = layout.bar.filter(|b| case.windows && !b.hide);
        for p in layout.bar.iter_mut().chain(&mut layout.panels) {
            p.hold(size, &mut count);
        }
        if count > MAX_NODES {
            return Err("it has too many pieces".into());
        }
        for (n, p) in layout.panels.iter().enumerate() {
            if layout.panels[..n].iter().any(|q| q.id == p.id) {
                return Err(format!("two panels are called \"{}\"", p.id));
            }
        }
        if let Some(window) = &mut layout.window {
            window.hold();
        }
        layout.lights = layout.lights.map(|[x, y]| [x.clamp(8.0, 100.0), y.clamp(6.0, 60.0)]);
        let map = &mut layout.map;
        for v in [&mut map.left, &mut map.right, &mut map.top, &mut map.bottom] {
            *v = v.clamp(0.0, 4000.0);
        }
        Ok(layout)
    }

    pub fn look(&self, case: &Case) -> Look {
        self.try_look(case).unwrap_or_default()
    }

    pub fn layout(&self, case: &Case) -> Layout {
        // (checked in every case, so the default never has to stand in)
        self.try_layout(case).unwrap_or_else(|_| THEMES[0].layout(case))
    }

    /// The theme's file under another id and name, to change.
    pub fn copy(&self, id: &str, name: &str) -> String {
        let text = |v: &str| Value::from(v).to_string();
        let old = |key: &str| format!("\"{key}\": {}", self.raw[key]);
        // as it was written, when the two stand where they are looked for
        let copy = self.text.replacen(&old("id"), &format!("\"id\": {}", text(id)), 1).replacen(&old("name"), &format!("\"name\": {}", text(name)), 1);
        if Theme::parse(&copy).is_ok_and(|t| t.id == id && t.name == name) {
            return copy;
        }
        let mut raw = self.raw.clone();
        raw["id"] = id.into();
        raw["name"] = name.into();
        serde_json::to_string_pretty(&raw).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Case = Case { windows: false, phone: false, none: false, details: false, browsing: false, folded: false, map_only: false, size: [1200.0, 750.0] };

    #[test]
    fn the_guide_s_theme_reads_well() {
        let guide = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/THEMES.md")).unwrap();
        let example = guide.split("```json").nth(1).and_then(|t| t.split("```").next()).expect("an example");
        assert_eq!(Theme::parse(example).map(|t| t.id), Ok("my-theme".into()));
    }

    #[test]
    fn the_built_in_themes_read_well() {
        for (id, text) in BUILT_IN {
            let theme = Theme::parse(text).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(theme.id, id);
        }
        assert_eq!(built_in("no-such-theme").id, DEFAULT);
    }

    #[test]
    fn the_callout_stands_beside_what_is_picked() {
        let theme = built_in("callout");
        let find = |case: Case| theme.layout(&case).panels.into_iter().find(|p| p.id == "callout");
        assert_eq!(find(WIDE).map(|p| (p.at.beside, p.at.width)), Some((Some(Side::Right), Some(316.0))));
        assert!(find(Case { none: true, ..WIDE }).is_none());
        assert!(find(Case { details: true, ..WIDE }).is_none(), "the whole details take its place");
        let bar = |windows| theme.layout(&Case { windows, ..WIDE }).bar.is_some();
        assert!(bar(true) && !bar(false));
        assert_eq!((theme.look(&WIDE).accent.to_string(), theme.look(&Case { windows: true, ..WIDE }).accent.to_string()), ("#1f6fd6ff".into(), "#60cdffff".into()));
    }

    /// `text` in the callout theme's file replaced by `with`.
    fn changed(text: &str, with: &str) -> Result<Theme, String> {
        let file = BUILT_IN[0].1;
        assert!(file.contains(text), "{text}");
        Theme::parse(&file.replace(text, with))
    }

    #[test]
    fn a_bad_theme_is_refused_with_its_reason() {
        let said = |r: Result<Theme, String>| r.expect_err("refused");
        assert!(said(Theme::parse("{")).contains("JSON"));
        assert!(said(Theme::parse("[]")).contains("not a theme"));
        assert!(said(Theme::parse(&" ".repeat(MAX_BYTES + 1))).contains("too large"));
        assert!(said(changed("\"schema\": 1", "\"schema\": 2")).contains("another version"));
        assert!(said(changed("\"id\": \"callout\", \"name\"", "\"id\": \"../x\", \"name\"")).contains("small letters"));
        assert!(said(changed("\"credits\"", "\"space\"")).contains("credits"));
        assert!(said(changed("\"credits\"", "\"weather\"")).contains("weather"));
        assert!(said(changed("\"sections\"", "\"space\"")).contains("sections"));
        assert!(said(changed("\"mapButtons", "\"modes")).contains("mapButtons"));
        assert!(said(changed("#1f6fd6", "blue")).contains("not a colour"));
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        let deep = said(changed("[\"credits\"]", &format!("[\"credits\", {deep}]")));
        assert!(deep.contains("nested"), "{deep}");
        // said in every size of window, not only the one it is shown in
        assert!(said(changed("[\"credits\"]", "[{ \"piece\": \"credits\", \"minWidth\": 1000 }]")).contains("credits"));
    }

    #[test]
    fn numbers_are_held_and_small_windows_drop_pieces() {
        let theme = changed("\"radius\": 20", "\"radius\": 1e9").expect("held, not refused");
        assert_eq!(theme.look(&WIDE).radius, 60.0);
        let has_dials = |w| built_in("flight-deck").layout(&Case { size: [w, 750.0], ..WIDE }).has(&[Kind::Numbers]);
        assert!(has_dials(1200.0) && !has_dials(900.0));
    }

    #[test]
    fn a_copy_is_the_same_theme_under_its_own_name() {
        let copy = Theme::parse(&built_in("journey").copy("mine", "My \"own\"")).expect("reads well");
        assert_eq!((copy.id.as_str(), copy.name.as_str()), ("mine", "My \"own\""));
        assert_eq!(copy.layout(&WIDE), built_in("journey").layout(&WIDE));
        assert!(copy.text.starts_with("{\n  \"schema\": 1"), "kept as it was written");
    }
}
