//! The theme on show and what of it is open: the whole details, the search's panel, the list put
//! away, the map alone. The interfaces draw [`AppState::layout`] in [`AppState::look`]'s colours.
//!
//! The user's own themes are files in the config folder's `themes`, read at the start; one that no
//! longer reads well is left out, and the default stands in for it.

use std::path::PathBuf;
use std::{fs, io};

use rustradar_core::theme::{Case, Look, Layout, MAX_BYTES, THEMES, Theme, built_in};

use super::AppState;

/// The folder of the user's themes in the config folder.
const FOLDER: &str = "themes";
/// Narrower than this, or lower than [`PHONE_HEIGHT`], a window has a theme's phone layout.
pub const PHONE_WIDTH: f64 = 744.0;
pub const PHONE_HEIGHT: f64 = 500.0;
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

fn is_built_in(id: &str) -> bool {
    THEMES.iter().any(|t| t.id == id)
}

impl AppState {
    pub fn theme(&self) -> &Theme {
        self.themes.find(&self.persisted.settings.theme)
    }

    /// What the details are about, by its id.
    pub fn picked(&self) -> Option<String> {
        let flight = self.flight.selected_id().map(|id| id.to_string());
        flight
            .or_else(|| self.airport.code().map(str::to_owned))
            .or_else(|| self.ships.selected().map(|s| s.id.to_string()))
            .or_else(|| self.trains.selected_id().map(str::to_owned))
    }

    /// Whether the whole details are open: asked for, or an airport's, whose board needs the room.
    pub fn details_open(&self) -> bool {
        self.themes.shows(Shown::Details) || (self.airport.code().is_some() && self.flight.selected_id().is_none())
    }

    pub fn case(&self) -> Case {
        let [w, h] = self.controller.size();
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
        self.theme().look(&self.case())
    }

    pub fn layout(&self) -> Layout {
        self.theme().layout(&self.case())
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
    use rustradar_core::theme::DEFAULT;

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
}
