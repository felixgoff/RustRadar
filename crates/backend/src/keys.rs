//! API keys and logins the user enters on the keys page, kept in
//! `keys.json` in the app's config folder so they survive a restart. Plain
//! text, like the file the page exports: the folder is the user's own.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use crate::Dirs;

const FILE: &str = "keys.json";

// The keys, as `keys.json` holds them (camelCase, every field optional): `rustradar_core::model`.
pub use rustradar_core::model::Keys;

fn trimmed(keys: Keys) -> Keys {
    Keys {
        fr24_email: keys.fr24_email.trim().to_owned(),
        // a password may well start or end with a space
        fr24_password: keys.fr24_password,
        trafiklab_gtfs: keys.trafiklab_gtfs.trim().to_owned(),
        trafiklab_gtfs_static: keys.trafiklab_gtfs_static.trim().to_owned(),
        trafiklab_oxyfi: keys.trafiklab_oxyfi.trim().to_owned(),
        trafikverket: keys.trafikverket.trim().to_owned(),
    }
}

pub(crate) fn cell() -> &'static RwLock<Keys> {
    static KEYS: OnceLock<RwLock<Keys>> = OnceLock::new();
    KEYS.get_or_init(Default::default)
}

/// There is a file but [`load`] got no keys out of it: not to be written over.
static UNUSABLE: AtomicBool = AtomicBool::new(false);

/// The keys in use now.
pub fn current() -> Keys {
    cell().read().unwrap().clone()
}

fn path(dirs: &Dirs) -> PathBuf {
    dirs.config_file(FILE)
}

/// Reads the saved keys at launch. None saved leaves them empty; so does a file that cannot be read
/// or understood, which the next [`save`] keeps beside the new one.
pub fn load(dirs: &Dirs) -> Keys {
    let keys = read(&path(dirs), &UNUSABLE);
    *cell().write().unwrap() = keys.clone();
    keys
}

fn read(path: &Path, unusable: &AtomicBool) -> Keys {
    let found = std::fs::read_to_string(path).and_then(|text| Ok(serde_json::from_str::<Keys>(&text)?));
    let failed = found.as_ref().err().map(|e| e.kind()).filter(|kind| *kind != ErrorKind::NotFound);
    if let Some(kind) = failed {
        // (not the whole error: it may quote a key)
        log::warn!("couldn't read {}, going on without keys: {kind}", path.display());
    }
    unusable.store(failed.is_some(), Ordering::Relaxed);
    found.unwrap_or_default()
}

/// Saves the keys and puts them in use. Signing in to Flightradar24 with a
/// changed login is the page's next call, so a wrong password is reported there.
pub fn save(dirs: &Dirs, keys: Keys) -> Result<Keys, String> {
    let keys = trimmed(keys);
    write(&path(dirs), &keys, &UNUSABLE)?;
    *cell().write().unwrap() = keys.clone();
    Ok(keys)
}

fn write(path: &Path, keys: &Keys, unusable: &AtomicBool) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't open {}: {e}", dir.display()))?;
    }
    if unusable.load(Ordering::Relaxed) {
        keep(path).map_err(|e| format!("Couldn't save {}: the old file can't be read, nor moved: {e}", path.display()))?;
        unusable.store(false, Ordering::Relaxed);
    }
    let json = serde_json::to_string_pretty(keys).map_err(|e| e.to_string())?;
    // a crash mid-write must not leave the old keys half-overwritten
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, json.as_bytes())
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

/// Moves a file that could not be read or used out of the way of the next write, beside it as
/// `keys.unreadable-1.json` (or the first number that is free): it may hold what the user entered
/// still. Nothing there any more is fine. (The app keeps its settings file the same way.)
pub fn keep(path: &Path) -> std::io::Result<()> {
    let kept = (1..).map(|n| path.with_extension(format!("unreadable-{n}.json"))).find(|p| !p.exists()).expect("a free number");
    match std::fs::rename(path, &kept) {
        Ok(()) => log::warn!("kept {}, which could not be used, as {}", path.display(), kept.display()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Readable by the user alone: the file holds a password.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // a leftover file would keep its old permissions
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_read_as_empty() {
        let keys: Keys = serde_json::from_str(r#"{"trafiklabGtfs":"abc"}"#).unwrap();
        assert_eq!(keys.trafiklab_gtfs, "abc");
        assert_eq!(keys.fr24_email, "");
    }

    #[test]
    fn keys_are_trimmed_but_passwords_kept() {
        let keys = trimmed(Keys {
            fr24_email: " me@example.com ".into(),
            fr24_password: " secret ".into(),
            trafikverket: "key\n".into(),
            ..Default::default()
        });
        assert_eq!(keys.fr24_email, "me@example.com");
        assert_eq!(keys.fr24_password, " secret ");
        assert_eq!(keys.trafikverket, "key");
    }

    /// A new folder for a test, and the flag [`load`] and [`save`] share.
    fn folder(name: &str) -> (PathBuf, AtomicBool) {
        let dir = std::env::temp_dir().join(format!("rustradar-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (dir, AtomicBool::new(false))
    }

    #[test]
    fn a_file_that_cannot_be_read_or_understood_is_kept_beside_the_new_one() {
        let (dir, unusable) = folder("kept");
        let file = dir.join(FILE);
        let keys = |key: &str| Keys { trafikverket: key.into(), ..Default::default() };
        let files = || std::fs::read_dir(&dir).unwrap().count();
        // no file: no keys, and nothing to keep
        assert_eq!(read(&file, &unusable), Keys::default());
        write(&file, &keys("a"), &unusable).unwrap();
        assert_eq!(files(), 1);
        // a file cut off half-way, one of another shape, and bytes that are no text
        for (n, old) in [&b"{\"fr24Password\": \"sec"[..], b"{\"trafikverket\": 7}", &[0xc3, 0x28]].iter().enumerate() {
            write_private(&file, old).unwrap();
            assert_eq!(read(&file, &unusable), Keys::default());
            assert_eq!(std::fs::read(&file).unwrap(), *old, "untouched until the first save");
            // the first save keeps it, the next one replaces the first's
            for key in ["b", "c"] {
                write(&file, &keys(key), &unusable).unwrap();
                assert_eq!(files(), n + 2);
                assert_eq!(read(&file, &AtomicBool::new(false)), keys(key));
            }
            let kept = dir.join(format!("keys.unreadable-{}.json", n + 1));
            assert_eq!(std::fs::read(&kept).unwrap(), *old);
            #[cfg(unix)]
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&kept.metadata().unwrap().permissions()) & 0o777, 0o600, "still the user's alone");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_moved_is_not_written_over() {
        let (dir, unusable) = folder("stuck");
        // (a name so long that no longer one can be given: that stops root too)
        let file = dir.join(format!("{}.json", "k".repeat(245)));
        std::fs::write(&file, "{").unwrap();
        assert_eq!(read(&file, &unusable), Keys::default());
        for _ in 0..2 {
            let said = write(&file, &Keys::default(), &unusable).unwrap_err();
            assert!(said.contains("can't be read, nor moved"), "{said}");
            assert_eq!(std::fs::read(&file).unwrap(), b"{");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
