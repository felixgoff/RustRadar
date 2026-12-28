//! The theme on show and what of it is open: the whole details, the search's panel, the list put
//! away, the map alone. The interfaces draw [`AppState::layout`] in [`AppState::look`]'s colours.
//!
//! The user's own themes are files in the config folder's `themes`, read at the start; one that no
//! longer reads well is left out, and the default stands in for it.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::{fs, io};

use rustradar_core::theme::{Case, DEFAULT, Free, Look, Layout, MAX_BYTES, THEMES, Theme, built_in};

use super::{AppState, Setting};
use crate::requests::{Pending, Requests};

/// The folder of the user's themes in the config folder.
const FOLDER: &str = "themes";
/// Narrower than this, or lower than [`PHONE_HEIGHT`], a window has a theme's phone layout.
pub const PHONE_WIDTH: f64 = 744.0;
pub const PHONE_HEIGHT: f64 = 500.0;
/// The developers' panel's width, and the narrowest window that has the interface beside it.
pub const DEV_WIDTH: f64 = 562.0;
pub const DEV_BESIDE: f64 = 952.0;
/// The phone layout's width on a phone on its side; the map has the rest.
pub const COLUMN: f64 = 390.0;

/// What a theme's changes answer to and the user opens and closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Details,
    Browsing,
    Folded,
    MapOnly,
}

/// What the settings do with the user's own themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// A file is chosen, and its theme put on.
    Add,
    /// The theme in use is written to a file, to change.
    Copy,
    /// The theme in use, one of the user's, is removed.
    Remove,
    /// What was said about it is read.
    Heard,
}

/// A file dialog's end: nothing when it was cancelled, else the theme's text to add, or what to say.
type Chosen = Option<Result<Added, String>>;

#[derive(Debug)]
pub enum Added {
    Text(String),
    Saved(String),
}

#[derive(Debug, Default)]
pub struct Themes {
    own: Vec<Theme>,
    folder: Option<PathBuf>,
    details: bool,
    browsing: bool,
    folded: bool,
    map_only: bool,
    /// What the details were last about.
    picked: Option<String>,
    /// Windows's own interface draws them, with the theme's changes for it.
    pub windows: bool,
    /// What became of the last theme added or saved: the words, and whether they are bad news.
    pub said: Option<(String, bool)>,
    /// The file dialog that is open.
    file: Option<Pending<Chosen>>,
    drawn: RefCell<Option<Drawn>>,
}

/// The look and the layout last worked out, and for what: every frame asks for them, and each time
/// the whole theme would be read.
#[derive(Debug)]
struct Drawn {
    theme: String,
    case: Case,
    dev: [f64; 2],
    look: Look,
    layout: Arc<Layout>,
}

impl Themes {
    /// The user's themes in `config`.
    pub fn open(config: Option<PathBuf>) -> Themes {
        let folder = config.map(|c| c.join(FOLDER));
        let mut own: Vec<Theme> = Vec::new();
        for file in folder.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().flatten() {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "json") || file.metadata().map_or(true, |m| m.len() > MAX_BYTES as u64) {
                continue;
            }
            match fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| Theme::parse(&text)) {
                Ok(theme) if !own.iter().any(|t| t.id == theme.id) && !is_built_in(&theme.id) => own.push(theme),
                Ok(_) => {}
                Err(e) => log::warn!("the theme {} is left out: {e}", path.display()),
            }
        }
        own.sort_by(|a, b| a.name.cmp(&b.name));
        Themes { own, folder, ..Themes::default() }
    }

    /// Every theme, in the menu's order: the built-in ones, then the user's.
    pub fn all(&self) -> impl Iterator<Item = &Theme> {
        THEMES.iter().chain(&self.own)
    }

    pub fn find(&self, id: &str) -> &Theme {
        self.own.iter().find(|t| t.id == id).unwrap_or_else(|| built_in(id))
    }

    /// Whether `id` is one of the user's, which can be removed.
    pub fn is_own(&self, id: &str) -> bool {
        self.own.iter().any(|t| t.id == id)
    }

    /// Takes a theme's file among the user's, in the place of the one of its id. Answers its id.
    pub fn add(&mut self, text: &str) -> Result<String, String> {
        let theme = Theme::parse(text)?;
        if is_built_in(&theme.id) {
            return Err(format!("\"{}\" is a built-in theme: give yours another id.", theme.id));
        }
        let folder = self.folder.as_ref().ok_or("There is no folder to keep themes in.")?;
        crate::persist::write(&folder.join(format!("{}.json", theme.id)), text).map_err(|e| format!("The theme could not be saved: {e}."))?;
        let id = theme.id.clone();
        self.own.retain(|t| t.id != id);
        self.own.push(theme);
        self.own.sort_by(|a, b| a.name.cmp(&b.name));
        // the same id may look different now
        *self.drawn.get_mut() = None;
        Ok(id)
    }

    /// Removes one of the user's themes with its file.
    pub fn remove(&mut self, id: &str) -> io::Result<()> {
        if let Some(folder) = self.folder.as_ref().filter(|_| self.is_own(id)) {
            match fs::remove_file(folder.join(format!("{id}.json"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            self.own.retain(|t| t.id != id);
        }
        Ok(())
    }

    pub fn shows(&self, what: Shown) -> bool {
        match what {
            Shown::Details => self.details,
            Shown::Browsing => self.browsing,
            Shown::Folded => self.folded,
            Shown::MapOnly => self.map_only,
        }
    }

    /// Opens or closes `what`; returns whether it changed.
    pub fn show(&mut self, what: Shown, on: bool) -> bool {
        let field = match what {
            Shown::Details => &mut self.details,
            Shown::Browsing => &mut self.browsing,
            Shown::Folded => &mut self.folded,
            Shown::MapOnly => &mut self.map_only,
        };
        std::mem::replace(field, on) != on
    }

    /// Something else is picked, or nothing: its whole details and the search's panel close.
    pub fn follow(&mut self, picked: Option<String>) {
        if picked != self.picked {
            self.details = false;
            self.browsing &= picked.is_none();
            self.picked = picked;
        }
    }
}

/// The desktop's file dialog: a theme's file to read, or where to write the `copy` (its name and
/// its text).
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn dialog(requests: &Requests, copy: Option<(String, String)>) -> Option<Pending<Chosen>> {
    let ask = rfd::AsyncFileDialog::new().add_filter("RustRadar theme", &["json"]);
    Some(match copy {
        Some((name, text)) => {
            let chosen = ask.set_file_name(name).save_file();
            requests.request(async move {
                let file = chosen.await?;
                let said = file.write(text.as_bytes()).await.map_err(|e| format!("The theme could not be saved: {e}."));
                Some(said.map(|()| Added::Saved(file.file_name())))
            })
        }
        None => {
            let chosen = ask.pick_file();
            requests.request(async move {
                let file = chosen.await?;
                // (not read into memory only to be refused)
                if fs::metadata(file.path()).is_ok_and(|m| m.len() > MAX_BYTES as u64) {
                    return Some(Err("The file is too large for a theme.".into()));
                }
                Some(Ok(Added::Text(String::from_utf8_lossy(&file.read().await).into_owned())))
            })
        }
    })
}

/// Phones choose among the built-in themes.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn dialog(_requests: &Requests, _copy: Option<(String, String)>) -> Option<Pending<Chosen>> {
    None
}

fn is_built_in(id: &str) -> bool {
    THEMES.iter().any(|t| t.id == id)
}

impl AppState {
    pub fn theme(&self) -> &Theme {
        self.themes.find(&self.persisted.settings.theme)
    }

    /// Carries out a button of the settings; returns whether anything changed.
    pub fn theme_file(&mut self, what: File) -> bool {
        self.themes.said = None;
        match what {
            File::Add | File::Copy => {
                let (theme, own) = (self.theme(), self.themes.is_own(&self.theme().id));
                let (id, name) = if own { (theme.id.clone(), theme.name.clone()) } else { (format!("my-{}", theme.id), format!("My {}", theme.name)) };
                let copy = (what == File::Copy).then(|| (format!("{id}.json"), theme.copy(&id, &name)));
                self.themes.file = self.requests.as_ref().and_then(|r| dialog(r, copy));
            }
            File::Remove => {
                let id = self.theme().id.clone();
                match self.themes.remove(&id) {
                    Ok(()) => _ = self.put_on(DEFAULT),
                    Err(e) => self.themes.said = Some((format!("The theme could not be removed: {e}."), true)),
                }
            }
            File::Heard => {}
        }
        true
    }

    /// Takes the file dialog's answer.
    pub fn poll_theme_file(&mut self) {
        let Some(chosen) = self.themes.file.as_ref().and_then(Pending::poll) else { return };
        self.themes.file = None;
        let done = match chosen {
            None => return,
            Some(Ok(Added::Text(text))) => self.themes.add(&text).map(|id| {
                self.put_on(&id);
                format!("{} is added and in use.", self.theme().name)
            }),
            Some(Ok(Added::Saved(name))) => Ok(format!("Saved as {name}. Change it in any text editor, then choose Add theme.")),
            Some(Err(e)) => Err(e),
        };
        self.themes.said = Some(match done {
            Ok(said) => (said, false),
            Err(said) => (said, true),
        });
    }

    fn put_on(&mut self, id: &str) -> bool {
        let at = self.themes.all().position(|t| t.id == id);
        at.is_some_and(|n| self.set_setting(Setting::Theme(n)))
    }

    /// What the details are about, by its id: a flight once there is something to say of it.
    pub fn picked(&self) -> Option<String> {
        let flight = self.flight.selected().map(|f| f.id.to_string());
        flight
            .or_else(|| self.airport.code().map(str::to_owned))
            .or_else(|| self.ships.selected().map(|s| s.id.to_string()))
            .or_else(|| self.trains.selected_id().map(str::to_owned))
    }

    /// Whether the whole details are open: asked for, or an airport's, whose board needs the room.
    pub fn details_open(&self) -> bool {
        self.themes.shows(Shown::Details) || (self.airport.code().is_some() && self.flight.selected().is_none())
    }

    pub fn case(&self) -> Case {
        let [w, h] = self.controller.size();
        let w = w - self.dev_inset()[0];
        let phone = w < PHONE_WIDTH || h <= PHONE_HEIGHT;
        Case {
            windows: self.themes.windows,
            phone,
            none: self.picked().is_none(),
            details: self.details_open(),
            browsing: self.themes.shows(Shown::Browsing) || !self.search.query(self.persisted.settings.mode).is_empty(),
            folded: self.themes.shows(Shown::Folded),
            map_only: self.themes.shows(Shown::MapOnly),
            size: [w as f32, h as f32],
        }
    }

    pub fn look(&self) -> Look {
        self.drawn().0
    }

    pub fn layout(&self) -> Arc<Layout> {
        self.drawn().1
    }

    fn drawn(&self) -> (Look, Arc<Layout>) {
        let (theme, case, dev) = (self.theme(), self.case(), self.dev_inset());
        let mut last = self.themes.drawn.borrow_mut();
        if let Some(d) = last.as_ref().filter(|d| d.theme == theme.id && d.case == case && d.dev == dev) {
            return (d.look.clone(), Arc::clone(&d.layout));
        }
        let mut layout = theme.layout(&case);
        let [right, bottom] = dev;
        if right + bottom > 0.0 {
            // the panel is under the interface: nothing of it may stand there
            layout.window = None;
            layout.map.right += right as f32;
        }
        if bottom > 0.0 {
            layout.panels.clear();
            layout.map = Free { bottom: bottom as f32, ..Free::default() };
        }
        let (look, layout) = (theme.look(&case), Arc::new(layout));
        *last = Some(Drawn { theme: theme.id.clone(), case, dev, look: look.clone(), layout: Arc::clone(&layout) });
        (look, layout)
    }

    /// Where the map's centre goes: the middle of what the panels leave open, CSS pixels from the
    /// window's middle ([`rustradar_core::geo::middle`]).
    pub fn map_middle(&self) -> [f64; 2] {
        if let Some(column) = self.column() {
            return [column / 2.0, 0.0];
        }
        let free = self.layout().map;
        [f64::from(free.left - free.right) / 2.0, f64::from(free.top - free.bottom) / 2.0]
    }

    /// The phone layout's width when the window is a phone on its side.
    pub fn column(&self) -> Option<f64> {
        let [w, h] = self.controller.size();
        (h <= PHONE_HEIGHT && w > h).then_some(COLUMN.min(w * 0.6))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::tests::TempDir;

    #[test]
    fn a_theme_is_added_kept_and_removed() {
        let dir = TempDir::new("themes");
        let mut themes = Themes::open(Some(dir.0.clone()));
        assert_eq!(themes.all().count(), 5);
        assert!(themes.add("{}").is_err());
        assert!(themes.add(&built_in("journey").copy("callout", "Mine")).is_err(), "a built-in one's id");
        assert_eq!(themes.add(&built_in("journey").copy("mine", "Mine")), Ok("mine".into()));
        // read again at the next start, a broken one beside it left out
        fs::write(dir.0.join(FOLDER).join("broken.json"), "{").expect("written");
        let mut themes = Themes::open(Some(dir.0.clone()));
        assert_eq!(themes.all().count(), 6);
        assert_eq!(themes.find("mine").name, "Mine");
        assert_eq!(themes.find("broken").id, DEFAULT);
        themes.remove("mine").expect("removed");
        assert_eq!((themes.find("mine").id.as_str(), Themes::open(Some(dir.0.clone())).all().count()), (DEFAULT, 5));
        // never a built-in one
        themes.remove(DEFAULT).expect("nothing done");
        assert_eq!(themes.all().count(), 5);
    }

    #[test]
    fn a_file_chosen_is_put_on_and_a_bad_one_said() {
        let dir = TempDir::new("theme-file");
        let mut s = AppState::new(crate::state::Startup::default(), None, None, None, rustradar_scene::camera::ViewState::INITIAL, [1200.0, 750.0]);
        s.themes = Themes::open(Some(dir.0.clone()));
        let choose = |s: &mut AppState, text: &str| {
            s.themes.file = Some(Pending::ready(Some(Ok(Added::Text(text.into())))));
            s.poll_theme_file();
            (s.theme().id.clone(), s.themes.said.clone().expect("said").1)
        };
        let mine = built_in("journey").copy("mine", "Mine");
        assert_eq!(choose(&mut s, &mine), ("mine".into(), false));
        assert_eq!(choose(&mut s, "{ \"schema\": 1 }"), ("mine".into(), true), "the theme in use stays");
        // worked out once, and anew for another window or as its file is edited and chosen again
        let (look, layout) = (s.look(), s.layout());
        assert!(Arc::ptr_eq(&layout, &s.layout()));
        s.controller.set_size([390.0, 844.0]);
        assert_eq!((s.look(), &*s.layout()), (s.theme().look(&s.case()), &s.theme().layout(&s.case())));
        s.controller.set_size([1200.0, 750.0]);
        assert_eq!((&s.look(), &s.layout()), (&look, &layout));
        assert_eq!(choose(&mut s, &mine.replace("#1f6fd6", "#ff0000").replace("\"width\": 404", "\"width\": 300")), ("mine".into(), false));
        assert!(s.look() != look && s.layout() != layout);
        assert!(s.theme_file(File::Remove));
        assert_eq!((s.theme().id.as_str(), s.themes.all().count(), &s.themes.said), (DEFAULT, 5, &None));
    }
}
