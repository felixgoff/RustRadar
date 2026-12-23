//! US runway lights from the FAA's NASR (the National Airspace System Resources, public domain,
//! a new cycle every 28 days with the AIRAC's): each runway end's approach lighting system, visual
//! glide slope indicator, centreline, touchdown zone and end identifier lights, from
//! `APT_RWY_END.csv`. The realistic map's airfield lights take them over what it would guess from
//! a runway's length and width (`scene::airfield_lights`).
//!
//! - The cycle's archive of airport CSVs is 8.5 MB; only its runway ends' member is read: the
//!   archive's central directory from its last 64 KiB, then that member alone (1.8 MB
//!   compressed), both by HTTP ranges ([`zip`]). A server that answers a range with the whole
//!   archive works too.
//! - The cycle in effect is tried first, then the one before it (the FAA posts each a little
//!   ahead, and takes the old ones down after a while).
//! - The ends kept ([`NasrEnd`]): every runway end located with at least one of its lighting
//!   fields filled in, helipads left out (about 3,500), cached on disk ([`CACHE_FILE`]) for the
//!   cycle it was fetched in ([`fresh`]); a stale copy is used while a fetch fails. A blank flag is
//!   unknown, not "no" (`None`: the map keeps its guess), and an end with all five blank is not
//!   surveyed at all.
//! - [`attach`] gives a runway's ends their lights where an end of the same name (`1L` as
//!   `01L`) lies within [`MATCH_M`] of it: the NASR's own airport codes are FAA ones (`SFO`), not
//!   ICAO's, so ends are matched by place.
//! - The backend never waits for them: the first US airport asked for starts their load in the
//!   background, and the app asks again when they land.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rustradar_core::airac::{AIRAC_PERIOD_MS, airac_cycle};
use rustradar_core::model::{EndLights, Runway};
use serde::{Deserialize, Serialize};

/// Where the cycles' extra files are.
pub const BASE: &str = "https://nfdc.faa.gov/webContent/28DaySub/extra/";
/// The archive's member read.
pub const MEMBER: &str = "APT_RWY_END.csv";
/// The ends' copy on disk (its name changes with what its fields mean).
pub const CACHE_FILE: &str = "nasr_runway_ends_v2.json";
/// How much of the archive's end is read for its central directory.
const TAIL_BYTES: u64 = 65_536;
/// A runway end matches a NASR end of its name this close, metres (OurAirports places some ends
/// at a displaced threshold, the NASR at the pavement's end).
pub const MATCH_M: f64 = 600.0;

/// A runway end of the NASR, located, and its lights.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NasrEnd {
    pub ident: String,
    pub lat: f64,
    pub lon: f64,
    pub lights: EndLights,
}

/// The ends and when they were fetched.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NasrData {
    /// Unix seconds.
    pub fetched_at: i64,
    /// The archive they came from.
    pub archive: String,
    pub ends: Vec<NasrEnd>,
}

fn now_s() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

/// The archive of the cycle effective at `effective_ms` (Unix ms): `26_Nov_2026_APT_CSV.zip`.
pub fn archive_name(effective_ms: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (year, month, day) = civil(effective_ms.div_euclid(86_400_000));
    format!("{day:02}_{}_{year}_APT_CSV.zip", MONTHS[(month - 1) as usize])
}

/// The proleptic Gregorian date of a day counted from 1970-01-01 (Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// The copy on disk, however old.
pub fn read_cache(cache_file: &Path) -> Option<NasrData> {
    std::fs::read(cache_file).ok().and_then(|bytes| serde_json::from_slice::<NasrData>(&bytes).ok())
}

/// Whether ends were fetched in the AIRAC cycle in effect at `now_ms` (Unix ms): none newer is out.
pub fn fresh(data: &NasrData, now_ms: i64) -> bool {
    data.fetched_at.saturating_mul(1000) >= airac_cycle(now_ms).effective_ms
}

/// The cycle's ends from the FAA, written to `cache_file`.
pub async fn fetch_and_cache(http: &reqwest::Client, cache_file: &Path, now_ms: i64) -> Result<NasrData, String> {
    let data = fetch(http, now_ms).await?;
    if let Some(dir) = cache_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(&data) {
        let _ = std::fs::write(cache_file, bytes);
    }
    Ok(data)
}

async fn fetch(http: &reqwest::Client, now_ms: i64) -> Result<NasrData, String> {
    let effective = airac_cycle(now_ms).effective_ms;
    let mut last = String::new();
    for start in [effective, effective - AIRAC_PERIOD_MS] {
        let archive = archive_name(start);
        match member(http, &format!("{BASE}{archive}")).await.and_then(|csv| parse(&csv)) {
            Ok(ends) => return Ok(NasrData { fetched_at: now_s(), archive, ends }),
            Err(e) => last = format!("{archive}: {e}"),
        }
    }
    Err(format!("couldn't read the FAA's runway lights: {last}"))
}

/// `bytes` of `url` (an inclusive range, or `-n` for its last n): the bytes, where they start in
/// the whole and its length (a server that sends the whole sends it from 0).
async fn range(http: &reqwest::Client, url: &str, bytes: &str) -> Result<(Vec<u8>, u64, u64), String> {
    let response = http
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={bytes}"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let content_range = response.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let body = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
    match content_range.as_deref().and_then(zip::content_range) {
        Some((start, total)) => Ok((body, start, total)),
        None => {
            let total = body.len() as u64;
            Ok((body, 0, total))
        }
    }
}

/// The archive member [`MEMBER`] of the zip at `url`, as text.
async fn member(http: &reqwest::Client, url: &str) -> Result<String, String> {
    let (tail, start, total) = range(http, url, &format!("-{TAIL_BYTES}")).await?;
    let (cd_offset, cd_size) = zip::end_of_directory(&tail)?;
    // (the directory is in the tail unless the archive holds an unusual many members)
    let directory = if cd_offset >= start && cd_offset + cd_size <= start + tail.len() as u64 {
        tail[(cd_offset - start) as usize..(cd_offset - start + cd_size) as usize].to_vec()
    } else {
        range(http, url, &format!("{cd_offset}-{}", cd_offset + cd_size - 1)).await?.0
    };
    let entry = zip::find(&directory, MEMBER)?;
    let end = (entry.local_offset + zip::LOCAL_HEADER + u64::from(entry.name_len) + u64::from(entry.extra_len) + entry.compressed + 1024).min(total) - 1;
    let (local, local_start, _) = if start == 0 && tail.len() as u64 == total {
        (tail.clone(), 0, total)
    } else {
        range(http, url, &format!("{}-{end}", entry.local_offset)).await?
    };
    let from = (entry.local_offset - local_start) as usize;
    let bytes = zip::extract(local.get(from..).ok_or("the archive's member is cut short")?, &entry)?;
    // (Latin-1 at worst: each byte its own character)
    Ok(String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| char::from(b)).collect()))
}

/// The bits of a zip archive read here (PKWARE's APPNOTE: no ZIP64, no encryption).
pub mod zip {
    use super::Read;

    /// A local file header's fixed part, bytes.
    pub const LOCAL_HEADER: u64 = 30;

    fn u16_at(b: &[u8], i: usize) -> Option<u16> {
        Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
    }

    fn u32_at(b: &[u8], i: usize) -> Option<u32> {
        Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
    }

    /// `bytes 100-199/1000`: the range's first byte and the whole's length.
    pub fn content_range(header: &str) -> Option<(u64, u64)> {
        let rest = header.trim().strip_prefix("bytes ")?;
        let (range, total) = rest.split_once('/')?;
        let (first, _) = range.split_once('-')?;
        Some((first.trim().parse().ok()?, total.trim().parse().ok()?))
    }

    /// The central directory's offset and size from the end of an archive (`tail`, its last
    /// bytes, holding the end of central directory record).
    pub fn end_of_directory(tail: &[u8]) -> Result<(u64, u64), String> {
        let at = (0..tail.len().saturating_sub(21)).rev().find(|&i| u32_at(tail, i) == Some(0x0605_4b50)).ok_or("no end of the archive's directory")?;
        let size = u32_at(tail, at + 12).ok_or("short directory record")?;
        let offset = u32_at(tail, at + 16).ok_or("short directory record")?;
        if size == u32::MAX || offset == u32::MAX {
            return Err("a ZIP64 archive".into());
        }
        Ok((u64::from(offset), u64::from(size)))
    }

    /// A member, as the central directory lists it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Entry {
        pub method: u16,
        pub compressed: u64,
        pub size: u64,
        pub local_offset: u64,
        pub name_len: u16,
        pub extra_len: u16,
    }

    /// The member `name` of a central `directory`.
    pub fn find(directory: &[u8], name: &str) -> Result<Entry, String> {
        let mut i = 0;
        while u32_at(directory, i) == Some(0x0201_4b50) {
            let field = |k: usize| u16_at(directory, i + k).ok_or("a short directory entry");
            let (name_len, extra_len, comment_len) = (field(28)?, field(30)?, field(32)?);
            let entry_name = directory.get(i + 46..i + 46 + usize::from(name_len)).ok_or("a short directory entry")?;
            if entry_name == name.as_bytes() {
                let word = |k: usize| u32_at(directory, i + k).map(u64::from).ok_or("a short directory entry");
                return Ok(Entry { method: field(10)?, compressed: word(20)?, size: word(24)?, local_offset: word(42)?, name_len, extra_len });
            }
            i += 46 + usize::from(name_len) + usize::from(extra_len) + usize::from(comment_len);
        }
        Err(format!("no {name} in the archive"))
    }

    /// A member's bytes from its local header on (`bytes` starting at its local header).
    pub fn extract(bytes: &[u8], entry: &Entry) -> Result<Vec<u8>, String> {
        if u32_at(bytes, 0) != Some(0x0403_4b50) {
            return Err("no local header where the directory says".into());
        }
        let skip = LOCAL_HEADER as usize + usize::from(u16_at(bytes, 26).unwrap_or(0)) + usize::from(u16_at(bytes, 28).unwrap_or(0));
        let data = bytes.get(skip..skip + entry.compressed as usize).ok_or("the member is cut short")?;
        match entry.method {
            0 => Ok(data.to_vec()),
            8 => {
                let mut out = Vec::with_capacity(entry.size as usize);
                flate2::read::DeflateDecoder::new(data).read_to_end(&mut out).map_err(|e| e.to_string())?;
                Ok(out)
            }
            m => Err(format!("compression method {m}")),
        }
    }
}

/// One CSV record's fields (quoted, commas inside the quotes).
fn fields(line: &str) -> Vec<String> {
    crate::runways::fields(line)
}

/// The located runway ends of `APT_RWY_END.csv` with their lights (helipads, ends without a place
/// and ends whose five lighting fields are all blank, unsurveyed, left out). A blank flag is `None`.
pub fn parse(csv: &str) -> Result<Vec<NasrEnd>, String> {
    let mut lines = csv.lines();
    let header = fields(lines.next().ok_or("the runway ends' list is empty")?);
    let column = |name: &str| header.iter().position(|h| h == name).ok_or_else(|| format!("the runway ends' list has no {name} column"));
    let [ident, lat, lon, approach, glide, reil, centreline, touchdown] =
        ["RWY_END_ID", "LAT_DECIMAL", "LONG_DECIMAL", "APCH_LGT_SYSTEM_CODE", "VGSI_CODE", "RWY_END_LGTS_FLAG", "CNTRLN_LGTS_AVBL_FLAG", "TDZ_LGT_AVBL_FLAG"].map(column);
    let (ident, lat, lon, approach, glide, reil, centreline, touchdown) = (ident?, lat?, lon?, approach?, glide?, reil?, centreline?, touchdown?);
    let mut out = Vec::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let row = fields(line);
        let text = |i: usize| row.get(i).map(|s| s.trim()).unwrap_or("");
        let number = |i: usize| text(i).parse::<f64>().ok();
        let name = text(ident);
        if name.is_empty() || name.starts_with(['H', 'h']) {
            continue;
        }
        let (Some(lat), Some(lon)) = (number(lat).filter(|v| v.abs() <= 90.0), number(lon).filter(|v| v.abs() <= 180.0)) else { continue };
        let flag = |i: usize| match text(i) {
            "Y" | "y" => Some(true),
            "N" | "n" => Some(false),
            _ => None,
        };
        let lights = EndLights { approach: text(approach).to_string(), glide: text(glide).to_string(), centreline: flag(centreline), touchdown: flag(touchdown), reil: flag(reil) };
        if lights.approach.is_empty() && lights.glide.is_empty() && lights.centreline.is_none() && lights.touchdown.is_none() && lights.reil.is_none() {
            continue;
        }
        out.push(NasrEnd { ident: name.to_string(), lat, lon, lights });
    }
    if out.is_empty() {
        return Err("the runway ends' list has no located ends".into());
    }
    Ok(out)
}

/// The ends by a grid of tenths of a degree, to find those near a place (made once per load).
#[derive(Debug, Default)]
pub struct Ends {
    cells: HashMap<(i32, i32), Vec<NasrEnd>>,
}

/// A runway end's name without the leading zero of its number: `01L` and `1L` are one.
fn plain_ident(ident: &str) -> &str {
    let t = ident.trim();
    match t.strip_prefix('0') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
        _ => t,
    }
}

fn cell(lat: f64, lon: f64) -> (i32, i32) {
    ((lat * 10.0).floor() as i32, (lon * 10.0).floor() as i32)
}

impl Ends {
    pub fn new(ends: Vec<NasrEnd>) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<NasrEnd>> = HashMap::new();
        for e in ends {
            cells.entry(cell(e.lat, e.lon)).or_default().push(e);
        }
        Ends { cells }
    }

    /// The end named `ident` nearest `[lat, lon]` within [`MATCH_M`].
    pub fn near(&self, ident: &str, lat: f64, lon: f64) -> Option<&NasrEnd> {
        let ident = plain_ident(ident);
        let (y, x) = cell(lat, lon);
        let metres = |e: &NasrEnd| {
            let dy = (e.lat - lat) * 111_320.0;
            let dx = (e.lon - lon) * 111_320.0 * lat.to_radians().cos();
            dx.hypot(dy)
        };
        (y - 1..=y + 1)
            .flat_map(|j| (x - 1..=x + 1).map(move |i| (j, i)))
            .filter_map(|k| self.cells.get(&k))
            .flatten()
            .filter(|e| plain_ident(&e.ident).eq_ignore_ascii_case(ident))
            .map(|e| (metres(e), e))
            .filter(|(m, _)| *m <= MATCH_M)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, e)| e)
    }
}

/// Gives the runways' ends the lights of the NASR's ends of their names at their places (left as
/// they are where none matches).
pub fn attach(runways: &mut [Runway], ends: &Ends) {
    for r in runways {
        for e in &mut r.ends {
            if let Some(n) = ends.near(&e.ident, e.lat, e.lon) {
                e.lights = Some(n.lights.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use rustradar_core::model::RunwayEnd;

    use super::*;

    /// San Francisco's eight runway ends as the cycle of 2026-11-26 lists them (a few columns), a
    /// helipad and an end with no place.
    const SAMPLE: &str = r#""EFF_DATE","SITE_NO","ARPT_ID","RWY_ID","RWY_END_ID","LAT_DECIMAL","LONG_DECIMAL","VGSI_CODE","APCH_LGT_SYSTEM_CODE","RWY_END_LGTS_FLAG","CNTRLN_LGTS_AVBL_FLAG","TDZ_LGT_AVBL_FLAG"
"2026/11/26","02187.*A","SFO","01L/19R","01L",37.60789786,-122.3829285,"","","Y","Y","N"
"2026/11/26","02187.*A","SFO","01L/19R","19R",37.62648136,-122.37060941,"P4L","","N","Y","N"
"2026/11/26","02187.*A","SFO","01R/19L","01R",37.60632988,-122.38104075,"","","Y","Y","N"
"2026/11/26","02187.*A","SFO","01R/19L","19L",37.62734219,-122.36711083,"P4L","MALSF","N","Y","Y"
"2026/11/26","02187.*A","SFO","10L/28R","10L",37.62873872,-122.39339186,"P4L","","Y","Y","N"
"2026/11/26","02187.*A","SFO","10L/28R","28R",37.61353361,-122.35714111,"P4L","ALSF2","N","Y","Y"
"2026/11/26","02187.*A","SFO","10R/28L","10R",37.62629111,-122.39310544,"P4L","","N","Y","N"
"2026/11/26","02187.*A","SFO","10R/28L","28L",37.61171194,-122.35834916,"P4L","MALSR","N","Y","N"
"2026/11/26","02187.*A","SFO","H1","H1",37.62,-122.38,"","","","",""
"2026/11/26","00103.","0J0","18/36","18",,,"P2L","","","",""
"2026/11/26","00104.","0J1","09/27","09",30.1,-85.2,"","","","",""
"2026/11/26","00104.","0J1","09/27","27",30.1,-85.19,"","","","Y",""
"#;

    #[test]
    fn reads_each_end_s_lights() {
        let ends = parse(SAMPLE).unwrap();
        assert_eq!(ends.len(), 9, "the helipad, the end with no place and the unsurveyed end left out");
        let by = |id: &str| ends.iter().find(|e| e.ident == id).unwrap();
        assert_eq!(by("28R").lights, EndLights { approach: "ALSF2".into(), glide: "P4L".into(), centreline: Some(true), touchdown: Some(true), reil: Some(false) });
        assert_eq!(by("28L").lights.approach, "MALSR");
        assert_eq!(by("19L").lights.approach, "MALSF");
        assert!(by("01L").lights.reil == Some(true) && by("01L").lights.approach.is_empty() && by("01L").lights.glide.is_empty());
        // a blank flag is unknown, not "no"; an end with all five blank is not surveyed
        assert!(ends.iter().all(|e| e.ident != "09"));
        assert_eq!(by("27").lights, EndLights { centreline: Some(true), ..EndLights::default() });
        assert!((by("10L").lon + 122.39339186).abs() < 1e-9);
        assert!(parse("\"RWY_END_ID\"\n").is_err());
    }

    /// OurAirports' ends take the lights of the NASR's ends of their names nearby: not those of an
    /// end of another name, nor of one too far.
    #[test]
    fn runways_take_the_lights_of_their_ends() {
        let index = Ends::new(parse(SAMPLE).unwrap());
        let end = |ident: &str, lat: f64, lon: f64| RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0, lights: None };
        let mut runways = vec![
            Runway { surface: "ASP".into(), ends: [end("10L", 37.6287, -122.3934), end("28R", 37.6135, -122.3571)], ..Runway::default() },
            // another airport's 10/28 in the next cell, and a 28L 2 km off
            Runway { surface: "ASP".into(), ends: [end("10", 37.70, -122.40), end("28L", 37.63, -122.36)], ..Runway::default() },
            // OurAirports' "1L" without its zero, 450 m in from the NASR's end (a displaced threshold)
            Runway { surface: "ASP".into(), ends: [end("1L", 37.6115, -122.3804), end("19R", 37.6264, -122.3706)], ..Runway::default() },
        ];
        attach(&mut runways, &index);
        assert_eq!(runways[0].ends[1].lights.as_ref().unwrap().approach, "ALSF2");
        assert_eq!(runways[0].ends[0].lights.as_ref().unwrap().reil, Some(true));
        assert_eq!(runways[1].ends[0].lights, None);
        assert_eq!(runways[1].ends[1].lights, None);
        assert_eq!(runways[2].ends[0].lights.as_ref().unwrap().reil, Some(true), "1L is 01L");
        assert_eq!(runways[2].ends[1].lights.as_ref().unwrap().glide, "P4L");
        assert_eq!((plain_ident("09"), plain_ident(" 01L"), plain_ident("10"), plain_ident("0")), ("9", "1L", "10", "0"));
    }

    /// Ends fetched in the cycle in effect are fresh; those of the cycle before are not.
    #[test]
    fn ends_are_fresh_for_the_cycle_they_were_fetched_in() {
        let effective = 1_795_651_200_000; // 2026-11-26
        let data = |fetched_ms: i64| NasrData { fetched_at: fetched_ms / 1000, archive: String::new(), ends: Vec::new() };
        assert!(fresh(&data(effective + 3_600_000), effective + 20 * 86_400_000));
        assert!(!fresh(&data(effective - 3_600_000), effective + 86_400_000), "fetched the day before the cycle");
        assert!(!fresh(&data(effective + 3_600_000), effective + 29 * 86_400_000), "the next cycle");
    }

    #[test]
    fn names_each_cycle_s_archive() {
        // 2026-11-26 and the cycle before, 2026-10-29
        assert_eq!(archive_name(1_795_651_200_000), "26_Nov_2026_APT_CSV.zip");
        assert_eq!(archive_name(1_795_651_200_000 - AIRAC_PERIOD_MS), "29_Oct_2026_APT_CSV.zip");
        // the cycle in effect a few days later
        let effective = airac_cycle(1_795_651_200_000 + 5 * 86_400_000).effective_ms;
        assert_eq!(archive_name(effective), "26_Nov_2026_APT_CSV.zip");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
    }

    /// An archive of a stored and a deflated member, made here: the directory found from its end,
    /// each member found by name and read from its local header; a range's header read.
    #[test]
    fn reads_a_member_of_a_zip() {
        let members: [(&str, &[u8], bool); 3] = [("README.txt", b"hello", false), (MEMBER, SAMPLE.as_bytes(), true), ("zz.csv", b"x,y\n1,2\n", true)];
        let mut archive = Vec::new();
        let mut directory = Vec::new();
        for (name, data, deflate) in members {
            let stored: Vec<u8> = if deflate {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = archive.len() as u32;
            // a local header with 4 bytes of extra field the directory does not list
            archive.extend(0x0403_4b50u32.to_le_bytes());
            archive.extend([20, 0, 0, 0]);
            archive.extend(method.to_le_bytes());
            archive.extend([0; 8]);
            archive.extend((stored.len() as u32).to_le_bytes());
            archive.extend((data.len() as u32).to_le_bytes());
            archive.extend((name.len() as u16).to_le_bytes());
            archive.extend(4u16.to_le_bytes());
            archive.extend(name.as_bytes());
            archive.extend([1, 2, 3, 4]);
            archive.extend(&stored);
            directory.extend(0x0201_4b50u32.to_le_bytes());
            directory.extend([20, 0, 20, 0, 0, 0]);
            directory.extend(method.to_le_bytes());
            directory.extend([0; 8]);
            directory.extend((stored.len() as u32).to_le_bytes());
            directory.extend((data.len() as u32).to_le_bytes());
            directory.extend((name.len() as u16).to_le_bytes());
            directory.extend([0; 12]);
            directory.extend(offset.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let cd_offset = archive.len() as u32;
        archive.extend(&directory);
        archive.extend(0x0605_4b50u32.to_le_bytes());
        archive.extend([0, 0, 0, 0, 3, 0, 3, 0]);
        archive.extend((directory.len() as u32).to_le_bytes());
        archive.extend(cd_offset.to_le_bytes());
        archive.extend([0, 0]);
        // its last 40 bytes hold the record; the directory starts before them
        let (offset, size) = zip::end_of_directory(&archive[archive.len() - 40..]).unwrap();
        assert_eq!((offset, size), (u64::from(cd_offset), directory.len() as u64));
        let dir = &archive[offset as usize..(offset + size) as usize];
        for (name, data, _) in members {
            let entry = zip::find(dir, name).unwrap();
            assert_eq!(zip::extract(&archive[entry.local_offset as usize..], &entry).unwrap(), data, "{name}");
        }
        assert!(zip::find(dir, "APT_BASE.csv").is_err());
        let entry = zip::find(dir, MEMBER).unwrap();
        assert_eq!(parse(&String::from_utf8(zip::extract(&archive[entry.local_offset as usize..], &entry).unwrap()).unwrap()).unwrap().len(), 9);
        assert!(zip::end_of_directory(b"not a zip at all, nothing here").is_err());
        assert_eq!(zip::content_range("bytes 8447983-8513518/8513519"), Some((8_447_983, 8_513_519)));
        assert_eq!(zip::content_range("bytes */100"), None);
    }

    /// Reads this cycle's ends from the FAA; run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn downloads_the_cycle() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
        let data = fetch(&reqwest::Client::new(), now).await.unwrap();
        assert!(data.ends.len() > 15_000, "{}", data.ends.len());
        let index = Ends::new(data.ends);
        assert_eq!(index.near("28R", 37.6135, -122.3571).unwrap().lights.approach, "ALSF2");
    }
}
