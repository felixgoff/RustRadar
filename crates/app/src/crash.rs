//! The desktop's crash watcher: when the app dies, its error and the end of its log are shown, with
//! an offer to report them on GitHub.
//!
//! [`start`] runs this same program again with [`FLAG`], asleep on a pipe the app's log is copied
//! to ([`Tee`]). A process of its own, so it outlives what ends the app at once: a panic (release
//! builds abort), a graphics driver's fault, the system out of memory. [`finished`] is the app's
//! goodbye; the pipe closing without it is a crash. The dialog is the system's own (no GPU: that
//! may be what failed).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// The one argument the watcher is started with.
pub const FLAG: &str = "--watch-crash";
/// What the app writes last when it closes as it should.
const GOODBYE: &str = "\u{4}goodbye";
/// Starts the error that ended the app.
const FATAL: &str = "fatal: ";
/// How much of the log is kept, and how much of its end the GitHub form gets.
const KEPT_LINES: usize = 500;
const SENT_LINES: usize = 12;
/// How much of the error and of the log's end the dialog shows, and of each line: the system doesn't
/// scroll it, and a taller one has its buttons below the screen.
const SHOWN_LINES: usize = 4;
const SHOWN_CHARS: usize = 60;
/// Windows opens no longer address than 2083 characters.
const MAX_URL: usize = 2000;
const NEW_ISSUE: &str = "https://github.com/felixgoff/RustRadar/issues/new";

static PIPE: Mutex<Option<ChildStdin>> = Mutex::new(None);

/// Writes to the watcher, if there is one; one that has gone is forgotten.
fn send(bytes: &[u8]) {
    // (`try_lock`: a panic while this thread writes must not wait for itself)
    if let Ok(mut pipe) = PIPE.try_lock()
        && pipe.as_mut().is_some_and(|p| p.write_all(bytes).is_err())
    {
        *pipe = None;
    }
}

/// The log's target: stderr, as ever, and the watcher.
pub struct Tee;

impl Write for Tee {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        // (a Windows release has no stderr)
        let _ = std::io::stderr().write_all(bytes);
        send(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Starts the watcher, and has a panic told to it. The app runs without one if it can't start.
pub fn start() {
    let watcher = std::env::current_exe()
        .and_then(|exe| Command::new(exe).arg(FLAG).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn());
    match watcher {
        Ok(mut child) => *PIPE.lock().unwrap_or_else(|e| e.into_inner()) = child.stdin.take(),
        Err(e) => return log::warn!("no crash watcher: {e}"),
    }
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        failed(info);
        print(info);
    }));
}

/// Tells the watcher what is ending the app.
pub fn failed(why: &dyn std::fmt::Display) {
    send(format!("{FATAL}{why}\n").as_bytes());
}

/// The app closes as it should: the watcher goes too.
pub fn finished() {
    send(format!("{GOODBYE}\n").as_bytes());
}

/// The watcher itself: waits for the app to end, and shows why if it crashed.
pub fn watch() {
    let Some(log) = crashed(std::io::stdin().lock()) else { return };
    // the system shutting down ends the app a moment before this: nothing to report
    std::thread::sleep(Duration::from_secs(2));
    let report = Report::new(&log);
    let file = report.save();
    let place = file.as_ref().map(|f| format!("\n\nThe full log is in {}", f.display())).unwrap_or_default();
    let answer = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("RustRadar crashed")
        .set_description(format!(
            "RustRadar stopped working.\n\n{}\n\nThe end of its log:\n{}{place}\n\nReport it on GitHub? You can read the report before you send it.",
            short(&report.error),
            short(&report.tail(SHOWN_LINES))
        ))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    match answer {
        rfd::MessageDialogResult::Yes => {
            // the log beside the form, to drop into it
            if let Some(file) = &file {
                let _ = crate::platform::desktop::reveal(file);
            }
            let _ = crate::platform::desktop::open_url(&report.url());
        }
        // Linux without zenity has no dialog: the log in the text editor instead
        rfd::MessageDialogResult::Cancel if cfg!(target_os = "linux") => {
            if let Some(file) = &file {
                let _ = Command::new("xdg-open").arg(file).status();
            }
        }
        _ => {}
    }
}

/// The start of `text`, as much as the dialog has room for.
fn short(text: &str) -> String {
    let line = |l: &str| match l.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &l[..end]),
        None => l.to_owned(),
    };
    text.lines().filter(|l| !l.trim().is_empty()).take(SHOWN_LINES).map(line).collect::<Vec<_>>().join("\n")
}

/// Reads the app's log until it ends: its last lines if the app crashed, `None` if it said goodbye.
fn crashed(log: impl Read) -> Option<String> {
    let mut kept = VecDeque::new();
    for line in BufReader::new(log).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).into_owned();
        if line == GOODBYE {
            return None;
        }
        if kept.len() == KEPT_LINES {
            kept.pop_front();
        }
        kept.push_back(line);
    }
    Some(Vec::from(kept).join("\n"))
}

/// What the user sees and may send: no API keys, and not their name in their home folder's.
struct Report {
    error: String,
    log: String,
}

impl Report {
    fn new(log: &str) -> Report {
        // (line by line: a key at a line's end would take the next line with it)
        let mut log = log.lines().map(rustradar_backend::devlog::redact).collect::<Vec<_>>().join("\n");
        if let Some(home) = std::env::home_dir().filter(|h| h.parent().is_some()) {
            log = log.replace(&*home.to_string_lossy(), "~");
        }
        let error = match log.rfind(FATAL) {
            Some(at) => log[at + FATAL.len()..].chars().take(500).collect(),
            None => "It closed without giving a reason (often the graphics driver, or too little memory).".to_owned(),
        };
        Report { error, log }
    }

    fn system() -> String {
        format!("RustRadar {} on {} ({})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
    }

    /// The last `lines` before the error, which is shown on its own.
    fn tail(&self, lines: usize) -> String {
        let before = self.log.rsplit_once(FATAL).map_or(&*self.log, |(before, _)| before);
        let all: Vec<&str> = before.lines().collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }

    /// Writes the report, over the last crash's.
    fn save(&self) -> Option<PathBuf> {
        let dir = crate::platform::dirs()?.cache;
        let file = dir.join("crash.log");
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&file, format!("{}\n\n{}\n\nLog:\n{}\n", Self::system(), self.error, self.log)).ok()?;
        Some(file)
    }

    /// GitHub's new issue form, filled in with as much of the log's end as an address takes.
    fn url(&self) -> String {
        let title = format!("Crash: {}", self.error.lines().find(|l| !l.is_empty()).unwrap_or_default());
        let url = |lines: usize| {
            let body = format!(
                "{}\n\n```\n{}\n```\n\nEnd of the log (please drop crash.log here for the rest):\n```\n{}\n```\n\nWhat I was doing:\n",
                Self::system(),
                self.error,
                self.tail(lines)
            );
            reqwest::Url::parse_with_params(NEW_ISSUE, [("title", &title), ("body", &body)]).map_or(NEW_ISSUE.to_owned(), String::from)
        };
        (0..=SENT_LINES).rev().map(url).find(|u| u.len() <= MAX_URL).unwrap_or_else(|| NEW_ISSUE.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_app_that_ends_without_a_goodbye_crashed() {
        assert_eq!(crashed(format!("a\n{GOODBYE}\n").as_bytes()), None);
        assert_eq!(crashed("a\nb".as_bytes()).as_deref(), Some("a\nb"), "cut off in the middle of a line");
        assert_eq!(crashed("".as_bytes()).as_deref(), Some(""), "died before it logged anything");
        let long: String = (0..KEPT_LINES + 10).map(|i| format!("{i}\n")).collect();
        assert!(crashed(long.as_bytes()).unwrap().starts_with("10\n"));
    }

    #[test]
    fn the_dialog_stays_small_enough_for_its_buttons() {
        let long = short(&format!("{}\n\n", "é".repeat(400)).repeat(40));
        assert_eq!(long.lines().count(), SHOWN_LINES);
        assert!(long.lines().all(|l| l.chars().count() == SHOWN_CHARS + 1 && l.ends_with('…')), "{long}");
        assert_eq!(short("panicked at src/x.rs:1:2:\nboom"), "panicked at src/x.rs:1:2:\nboom");
    }

    #[test]
    fn a_report_says_why_without_keys_or_the_home_folder_and_fits_an_address() {
        let home = std::env::home_dir().unwrap();
        let log = format!("read {}/x\nGET https://a/b?key=SECRET\n{FATAL}panicked at src/x.rs:1:2:\nboom", home.display());
        let report = Report::new(&log);
        assert_eq!(report.error, "panicked at src/x.rs:1:2:\nboom");
        assert!(report.tail(5).ends_with("key=•••"), "the error is not repeated: {}", report.tail(5));
        assert!(!report.log.contains("SECRET") && !report.log.contains(&*home.to_string_lossy()), "{}", report.log);
        assert!(report.url().contains("title=Crash%3A+panicked+at"), "{}", report.url());
        assert!(Report::new("x").error.starts_with("It closed without"));
        let long = Report::new(&"é & ".repeat(200).lines().cycle().take(40).collect::<Vec<_>>().join("\n"));
        assert!(long.url().len() <= MAX_URL && long.url().contains("body="));
    }
}
