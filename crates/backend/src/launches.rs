//! The coming rocket launches, the world over: Launch Library 2 (The Space Devs), free to use, 15 asks an
//! hour for a connection. They ask apps to ask sparingly: [`wait_ms`] says how often, and the last answer
//! is kept on disk, so starting again asks nothing new. [`crate::clouds::Feed`] gets it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustradar_core::launches::{Launch, Precision, STANDS_MS, Status};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use crate::clouds::{Feed, Spec};
use crate::{CmdResult, Wake};

/// Who to credit.
pub const ATTRIBUTION: &str = "Rocket launches: The Space Devs";

const MINUTE_MS: f64 = 60_000.0;

pub const FEED: Spec<Arc<[Launch]>> = Spec {
    urls: |_| vec!["https://ll.thespacedevs.com/2.3.0/launches/upcoming/?limit=15&mode=detailed".to_owned()],
    fixture: "launches/upcoming.json",
    refresh_ms: 360.0 * MINUTE_MS,
    read,
};

/// How long after the last ask the next is due: ten minutes round a launch whose result is not known yet,
/// an hour in the day before one, else six hours.
fn wait_ms(launches: &[Launch], now_ms: f64) -> f64 {
    let open = || launches.iter().filter(|l| l.open()).map(|l| l.net_ms - now_ms);
    if open().any(|to| (-60.0 * MINUTE_MS..=30.0 * MINUTE_MS).contains(&to)) {
        10.0 * MINUTE_MS
    } else if open().any(|to| (-60.0 * MINUTE_MS..=STANDS_MS).contains(&to)) {
        60.0 * MINUTE_MS
    } else {
        FEED.refresh_ms
    }
}

fn read(json: Vec<u8>) -> CmdResult<Arc<[Launch]>> {
    #[derive(Deserialize)]
    struct Answer {
        results: Vec<serde_json::Value>,
    }
    let answer: Answer = serde_json::from_slice(&json).map_err(|e| format!("the launches: {e}"))?;
    Ok(answer.results.iter().filter_map(launch).collect())
}

/// One launch of the answer; none without a time or a pad's place.
fn launch(v: &serde_json::Value) -> Option<Launch> {
    // (numbers come as such or as strings, by the version)
    let number = |v: &serde_json::Value| v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n: &f64| n.is_finite());
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
    let net: jiff::Timestamp = v["net"].as_str()?.parse().ok()?;
    let pad = [number(&v["pad"]["longitude"])?, number(&v["pad"]["latitude"])?];
    if pad[0].abs() > 180.0 || pad[1].abs() > 85.0 {
        return None;
    }
    let rocket = &v["rocket"]["configuration"];
    let size = |key: &str, usual: f64, most: f64| number(&rocket[key]).filter(|n| *n > 0.0).unwrap_or(usual).min(most);
    let length_m = size("length", 50.0, 150.0).max(5.0);
    Some(Launch {
        name: text(&v["name"]),
        rocket: text(&rocket["full_name"]),
        net_ms: net.as_millisecond() as f64,
        precision: match v["net_precision"]["id"].as_i64() {
            Some(0 | 1) => Precision::Minute,
            Some(2..=5) => Precision::Day,
            _ => Precision::Vague,
        },
        status: match v["status"]["id"].as_i64() {
            Some(1) => Status::Go,
            // (in flight, its payload deployed)
            Some(3 | 6 | 9) => Status::Flown,
            Some(4 | 7) => Status::Failed,
            Some(5) => Status::Hold,
            _ => Status::Waiting,
        },
        pad,
        length_m,
        diameter_m: size("diameter", length_m / 15.0, 0.5 * length_m),
        orbit: text(&v["mission"]["orbit"]["abbrev"]),
    })
}

/// The last answer, as kept on disk.
#[derive(Serialize, Deserialize)]
struct Kept {
    asked_ms: f64,
    launches: Vec<Launch>,
}

#[derive(Debug)]
pub struct Launches {
    feed: Feed<Arc<[Launch]>>,
    file: Option<PathBuf>,
}

impl Launches {
    /// From the `--fixture` folder when there is one, else the network's, its answers kept in `cache`.
    pub fn new(fixture: Option<&Path>, network: Option<(Handle, Wake)>, cache: Option<PathBuf>) -> Self {
        let file = cache.filter(|_| fixture.is_none()).map(|dir| dir.join("launches.json"));
        Launches { feed: Feed::new(FEED, fixture, network), file }
    }

    /// [`Feed::poll`], the kept answer taken at the first.
    pub fn poll(&mut self, now_ms: f64, wanted: bool) -> bool {
        let mut came = false;
        if wanted && self.feed.asked_at_ms().is_none()
            && let Some(kept) = self.file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Kept>(&b).ok())
            // (a clock set back would have it wait for ever)
            && kept.asked_ms <= now_ms
        {
            self.feed.resume(kept.launches.into(), kept.asked_ms);
            came = true;
        }
        if let Some(launches) = self.feed.picture() {
            let wait = wait_ms(launches, now_ms);
            self.feed.set_refresh_ms(wait);
        }
        if self.feed.poll(now_ms, wanted) {
            came = true;
            if let (Some(file), Some(launches), Some(asked_ms)) = (&self.file, self.feed.picture(), self.feed.asked_at_ms()) {
                let kept = serde_json::to_vec(&Kept { asked_ms, launches: launches.to_vec() }).unwrap_or_default();
                if let Err(e) = std::fs::write(file, kept) {
                    log::warn!("{}: {e}", file.display());
                }
            }
        }
        came
    }

    pub fn list(&self) -> Option<&Arc<[Launch]>> {
        self.feed.picture()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: f64 = 1_798_319_667_000.0;

    const ANSWER: &str = r#"{"results": [
        {"name": "Falcon 9 Block 5 | Starlink Group 15-21", "net": "2026-12-26T21:14:27Z", "status": {"id": 1}, "net_precision": {"id": 0},
         "pad": {"latitude": 34.632, "longitude": -120.611}, "mission": {"orbit": {"abbrev": "LEO"}},
         "rocket": {"configuration": {"full_name": "Falcon 9 Block 5", "length": 70.0, "diameter": 3.65}}},
        {"name": "New", "net": "2026-12-27T00:00:00Z", "status": {"id": 5}, "net_precision": null, "pad": {"latitude": "-39.26", "longitude": "177.87"},
         "mission": null, "rocket": {"configuration": {"full_name": "New", "length": null}}},
        {"name": "No pad", "net": "2026-12-27T00:00:00Z", "status": {"id": 1}, "pad": {"latitude": null, "longitude": null}},
        {"name": "No time", "net": null, "status": {"id": 1}, "pad": {"latitude": 1, "longitude": 1}}]}"#;

    #[test]
    fn a_launch_is_read_with_what_it_lacks_made_up() {
        let all = read(ANSWER.into()).unwrap();
        assert_eq!(all.len(), 2, "one without a pad or a time is left out");
        let first = &all[0];
        assert_eq!((first.net_ms, first.pad, first.status, first.precision), (NET, [-120.611, 34.632], Status::Go, Precision::Minute));
        assert_eq!((first.length_m, first.diameter_m, first.orbit.as_str()), (70.0, 3.65, "LEO"));
        let second = &all[1];
        assert_eq!((second.pad, second.status, second.precision, second.length_m), ([177.87, -39.26], Status::Hold, Precision::Vague, 50.0));
        assert!(second.diameter_m > 1.0 && second.orbit.is_empty());
        assert!(read(b"<html>".to_vec()).is_err());
    }

    /// Two days round a launch, a poll a second: never more than 15 asks in any hour; the kept answer is
    /// taken up, and asks nothing new.
    #[test]
    fn it_asks_seldom_and_keeps_the_answer() {
        let dir = std::env::temp_dir().join(format!("rustradar-launches-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("launches")).unwrap();
        std::fs::write(dir.join(FEED.fixture), ANSWER).unwrap();
        let mut feed = Launches::new(Some(&dir), None, None);
        feed.file = Some(dir.join("launches.json"));
        let mut asks: Vec<f64> = Vec::new();
        for s in -86_400..86_400 {
            let now = NET + f64::from(s) * 1000.0;
            feed.poll(now, true);
            if feed.feed.asked_at_ms() != asks.last().copied() {
                asks.extend(feed.feed.asked_at_ms());
            }
        }
        let busiest = asks.iter().map(|a| asks.iter().filter(|b| (*a..a + 3_600_000.0).contains(*b)).count()).max();
        assert_eq!(busiest, Some(6), "{}", asks.len());
        assert!(asks.len() < 60, "{}", asks.len());
        let last = *asks.last().unwrap();
        let mut again = Launches::new(Some(&dir), None, None);
        again.file = Some(dir.join("launches.json"));
        assert!(again.poll(last + 1000.0, true));
        assert_eq!((again.feed.asked_at_ms(), again.list().map(|l| l.len())), (Some(last), Some(2)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
