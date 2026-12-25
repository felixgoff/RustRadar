//! What the aircraft drawn in full ([`super::full`]) wear. The 737-800 and the A320 take their
//! airline's real paint where FlightGear's painters made one ([`TABLE`]); every other wears its
//! livery's colours, with its cabin's windows and, on the fin, its airline's logo.
//!
//! The pictures are fetched through the map's tile fetcher, as tiles of [`PAINTS`] and [`LOGOS`],
//! while an aircraft that wears them is close; the app keeps them on disk. Until one is there, or
//! without a network, the aircraft wears its colours.

use std::collections::HashMap;
use std::sync::Arc;

use image::imageops::FilterType;
use rustradar_core::liveries::Part;
use rustradar_scene::aircraft::{AircraftScene, Airline, GroupModel, MeshInstance};
use rustradar_scene::tiles::TileIndex;

use super::full::{Facts, Full, close};
use crate::gpu::Gpu;
use crate::io::Fetch;
use crate::jobs::{Job, JobPoll};
use crate::layers::{Init, PrepareCx};
use crate::pipelines::bitmap::upload_rgba8;
use crate::pipelines::mesh::{MeshPipeline, Skin, SkinUniform};
use crate::state::DrawState;

/// The paints' source for the tile fetcher: `x` is the row of [`TABLE`].
pub const PAINTS: &str = "aircraft-paint";
/// The logos': `x` and `y` are the two letters of the airline's IATA code.
pub const LOGOS: &str = "airline-logos";

/// FlightGear's 737-800 and its paints (GPL-2.0).
const B738: &str = "https://raw.githubusercontent.com/FGMEMBERS/737-800/9126249dd0236479ad723f3e7c4c7139455c7d81/Models/Liveries-800/";
/// The paints of FlightGear's A320 family (GPL-2.0).
const A320: &str = "https://raw.githubusercontent.com/legoboyvdlp/A320-family-liveries/55a6695b87c00bd90e5d59ae1893dc7cb66e189e/Liveries/";

/// The paints: the model each fits, the ICAO designators of who flies in it, its file. The airlines
/// that still fly and look like it. A row's place is its number in the cache: add at the end.
const TABLE: &[(&str, &str, &str)] = &[
    ("b738", "AAL", "AAL"),
    ("b738", "AMX SLI", "AMO"),
    ("b738", "ARG", "ARG-800"),
    ("b738", "ASA", "N563AS"),
    ("b738", "CAL", "CAL"),
    ("b738", "CMP", "CMP"),
    ("b738", "DAL", "DAL"),
    ("b738", "GIA", "GIA"),
    ("b738", "EXS", "Jet2"),
    ("b738", "KAL", "KAL"),
    ("b738", "KLM", "KLM"),
    ("b738", "MSR", "MSR%20new"),
    ("b738", "NOK", "nok"),
    ("b738", "NOS", "NOS"),
    ("b738", "QFA", "QFA-800"),
    ("b738", "RYR RUK MAY", "RYR-800"),
    ("b738", "SKY", "SKY-800"),
    ("b738", "THY", "THY-800"),
    ("b738", "TRA TVF", "TRA-800"),
    ("b738", "UAL", "UAL"),
    ("a320", "AAL", "CFM/4k/AAL"),
    ("a320", "ACA", "CFM/4k/ACA"),
    ("a320", "AFR", "CFM/4k/AFR"),
    ("a320", "ANA", "PW-NEO/4k/ANA"),
    ("a320", "ART", "IAE/4k/ART"),
    ("a320", "ASL", "IAE/4k/ASL"),
    ("a320", "AVA", "CFM/4k/AVA"),
    ("a320", "AWG", "IAE/4k/AWG"),
    ("a320", "AXB", "CFM-NEO/4k/AXB"),
    ("a320", "BAW SHT EFW", "CFM-NEO/4k/BAW"),
    ("a320", "CCA", "IAE/4k/CCA"),
    ("a320", "CES", "CFM-NEO/4k/CES"),
    ("a320", "CFG", "CFM/4k/CFG"),
    ("a320", "CSA", "CFM/4k/CSA"),
    ("a320", "CTN", "CFM/4k/CTN"),
    ("a320", "DAL", "CFM/4k/DAL"),
    ("a320", "DLH", "PW-NEO/4k/DLH"),
    ("a320", "DRK", "CFM-NEO/4k/DRK"),
    ("a320", "EDW", "CFM/4k/EDW"),
    ("a320", "EIN", "CFM/4k/EIN"),
    ("a320", "ENT", "CFM/4k/ENT"),
    ("a320", "EWG EWE", "CFM/4k/EWE"),
    ("a320", "EZY EJU EZS", "CFM/4k/EZY"),
    ("a320", "FIN", "CFM/4k/FIN"),
    ("a320", "HKE", "PW-NEO/4k/HKE"),
    ("a320", "IBE", "CFM-NEO/4k/IBE"),
    ("a320", "IBS", "CFM/4k/IBS"),
    ("a320", "IGO", "PW-NEO/4k/IGO"),
    ("a320", "IRA", "CFM/4k/IRA"),
    ("a320", "JBU", "IAE/4k/JBU"),
    ("a320", "JST", "IAE/4k/JST"),
    ("a320", "KZR", "PW-NEO/4k/KZR"),
    ("a320", "LAN TAM LPE", "CFM/4k/TAM"),
    ("a320", "LAO", "CFM/4k/LAO"),
    ("a320", "LDA LDM", "IAE/4k/LDA"),
    ("a320", "MMA", "CFM/4k/MMA"),
    ("a320", "NKS", "PW-NEO/4k/NKS"),
    ("a320", "PAL GAP", "CFM/4k/GAP"),
    ("a320", "PGT", "CFM-NEO/4k/PGT"),
    ("a320", "SAA", "IAE/4k/SAA"),
    ("a320", "SAS", "CFM-NEO/4k/SAS"),
    ("a320", "SBI", "CFM/4k/SBI"),
    ("a320", "SEY", "CFM-NEO/4k/SEY"),
    ("a320", "SKU", "CFM-NEO/4k/SKU"),
    ("a320", "SWR", "PW-NEO/4k/SWR"),
    ("a320", "TAP", "CFM-NEO/4k/TAP"),
    ("a320", "THY", "IAE/4k/THY"),
    ("a320", "VIV", "IAE/4k/VIV"),
    ("a320", "VOI", "PW-NEO/4k/VOI"),
    ("a320", "WZZ WMT WUK WAZ", "IAE/4k/WZZ"),
];

/// A picture's longest side: a painted A320 takes 85 MB of graphics memory at 4096, 21 at 2048.
const LARGEST: u32 = if cfg!(any(target_os = "android", target_os = "ios")) { 2048 } else { 4096 };
/// This many pictures no aircraft close by wears are kept, for the camera coming back.
const SPARE: usize = 2;

/// The row of the paint `airline` flies `model` in, if there is one.
pub fn of(model: &str, airline: &Airline) -> Option<u32> {
    let icao = airline.icao?;
    let row = TABLE.iter().position(|(of, codes, _)| *of == model && codes.split(' ').any(|c| c.as_bytes() == icao))?;
    Some(row as u32)
}

/// The full model `model`'s paints lie on: FlightGear's own A320, the 737-800 itself.
pub fn mesh(model: &str) -> &str {
    if model == "a320" { "a320 paint" } else { model }
}

/// Where a tile of [`PAINTS`] is.
pub fn paint_url(tile: TileIndex) -> Option<String> {
    let (model, _, file) = TABLE.get(tile.x as usize)?;
    Some(if *model == "a320" { format!("{A320}{file}-fuselage.png") } else { format!("{B738}{file}.png") })
}

/// Where a tile of [`LOGOS`] is.
pub fn logo_url(tile: TileIndex) -> Option<String> {
    let letter = |code: u32| char::from_u32(code).filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    Some(format!("https://pics.avs.io/al_square/200/200/{}{}.png", letter(tile.x)?, letter(tile.y)?))
}

/// A picture an aircraft wears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Picture {
    /// A row of [`TABLE`].
    Paint(u32),
    /// An airline's logo, laid on a fin of this colour.
    Logo([u8; 2], [u8; 3]),
}

impl Picture {
    fn fetch(self, cx: &PrepareCx<'_>) -> Fetch {
        let (source, tile) = match self {
            Picture::Paint(row) => (PAINTS, TileIndex::new(row, 0, 0)),
            Picture::Logo([a, b], _) => (LOGOS, TileIndex::new(a.into(), b.into(), 0)),
        };
        Fetch::start(&*cx.tiles.fetcher(), source.into(), tile)
    }
}

enum State {
    Fetching(Fetch),
    /// Decoded and handed to the GPU on a worker.
    Decoding(Job<Option<wgpu::Texture>>),
    Ready(wgpu::Texture),
    /// There is none, or it did not come; asked for again the next time one is close.
    None,
}

/// How one aircraft drawn in full is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// The full model.
    pub name: String,
    /// Its paint; without one it is drawn part by part in its livery's colours.
    paint: Option<Picture>,
    logo: Option<Picture>,
    /// An A320neo.
    pub neo: bool,
}

impl Look {
    pub fn painted(&self) -> bool {
        self.paint.is_some()
    }
}

pub struct Paint {
    pub pipeline: MeshPipeline,
    /// One white pixel, for the draws without a picture.
    white: wgpu::Texture,
    pictures: HashMap<Picture, State>,
    skins: HashMap<(String, Option<Picture>), Skin>,
    /// The gpu the workers upload with.
    gpu: Option<Arc<Gpu>>,
}

impl Paint {
    pub fn new(init: &Init<'_>) -> Self {
        // (back faces culled, as the full models were made to be drawn: their cowlings and flap
        // wells have an inside and an outside in one place)
        Paint {
            pipeline: MeshPipeline::skinned(init, "aircraft meshes in full", DrawState::DEFAULT),
            white: upload_rgba8(init.gpu, "no paint", [1, 1], &[255; 4], false),
            pictures: HashMap::new(),
            skins: HashMap::new(),
            gpu: None,
        }
    }

    /// Once a frame: takes in the pictures that came, asks for those the aircraft of `scene` that
    /// are close wear, and lets go of the others but a few.
    pub fn prepare(&mut self, cx: &PrepareCx<'_>, full: &Full, scene: &AircraftScene) {
        let gpu = self.gpu.get_or_insert_with(|| Arc::new(cx.gpu.clone()));
        for (&picture, state) in &mut self.pictures {
            match state {
                State::Fetching(fetch) => match fetch.poll() {
                    None => {}
                    Some(Ok(Some(bytes))) => {
                        let gpu = Arc::clone(gpu);
                        let largest = LARGEST.min(gpu.device.limits().max_texture_dimension_2d);
                        *state = State::Decoding(cx.tiles.pool.spawn(0.0, move |_| decode(&gpu, picture, &bytes, largest)));
                    }
                    Some(_) => *state = State::None,
                },
                State::Decoding(job) => match job.poll() {
                    JobPoll::Pending => {}
                    JobPoll::Done(Some(texture)) => *state = State::Ready(texture),
                    JobPoll::Done(None) | JobPoll::Cancelled | JobPoll::Lost => *state = State::None,
                },
                State::Ready(_) | State::None => {}
            }
        }
        let mut worn = Vec::new();
        for group in &scene.groups {
            let GroupModel::Published { name, .. } = &group.model else { continue };
            for aircraft in group.instances.iter().filter(|a| close(cx.view, a)) {
                let wanted = match of(name, &aircraft.airline) {
                    // (its logo is on the paint; one whose paint did not come takes the logo)
                    Some(row) if !matches!(self.pictures.get(&Picture::Paint(row)), Some(State::None)) => Some(Picture::Paint(row)),
                    Some(row) => {
                        worn.push(Picture::Paint(row));
                        logo(aircraft)
                    }
                    None => logo(aircraft),
                };
                let Some(picture) = wanted else { continue };
                self.pictures.entry(picture).or_insert_with(|| State::Fetching(picture.fetch(cx)));
                worn.push(picture);
            }
        }
        let mut spare = SPARE;
        self.pictures.retain(|picture, state| {
            worn.contains(picture)
                || match state {
                    State::Ready(_) if spare > 0 => {
                        spare -= 1;
                        true
                    }
                    _ => false,
                }
        });
        self.skins.retain(|(_, picture), _| picture.is_none_or(|p| self.pictures.contains_key(&p)));
        // each model's skin in each picture on it, and in its colours alone
        for group in &scene.groups {
            let GroupModel::Published { name, .. } = &group.model else { continue };
            for aircraft in group.instances.iter().filter(|a| close(cx.view, a)) {
                let Some(look) = self.look(full, name, aircraft) else { continue };
                let Some(facts) = full.get(&look.name).map(|f| &f.facts) else { continue };
                let pictures = [Some(None), look.paint.map(Some), look.logo.map(Some)];
                for picture in pictures.into_iter().flatten() {
                    let texture = match picture.and_then(|p| self.pictures.get(&p)) {
                        Some(State::Ready(texture)) => texture,
                        _ => &self.white,
                    };
                    let key = (look.name.clone(), picture);
                    self.skins.entry(key).or_insert_with(|| self.pipeline.skin(&cx.gpu.device, &uniform(facts, picture), texture));
                }
            }
        }
    }

    fn ready(&self, picture: Option<Picture>) -> Option<Picture> {
        picture.filter(|p| matches!(self.pictures.get(p), Some(State::Ready(_))))
    }

    /// How `aircraft`, of the published model `name`, is drawn in full now; `None` until its full
    /// model is ready.
    pub fn look(&self, full: &Full, name: &str, aircraft: &MeshInstance) -> Option<Look> {
        let paint = self.ready(of(name, &aircraft.airline).map(Picture::Paint)).filter(|_| full.get(mesh(name)).is_some());
        let name = if paint.is_some() { mesh(name) } else { name };
        full.get(name)?;
        let logo = if paint.is_some() { None } else { self.ready(logo(aircraft)) };
        Some(Look { name: name.to_owned(), paint, logo, neo: aircraft.airline.neo })
    }

    /// What `part` of an aircraft that looks like `look` wears (`None`: all of it).
    pub fn skin(&self, look: &Look, part: Option<Part>) -> Option<&Skin> {
        let picture = if part == Some(Part::Tail) { look.logo } else { look.paint };
        self.skins.get(&(look.name.clone(), picture))
    }

    /// Whether a picture is still on its way.
    pub fn pending(&self) -> bool {
        self.pictures.values().any(|s| matches!(s, State::Fetching(_) | State::Decoding(_)))
    }
}

/// `aircraft`'s airline's logo on its fin.
fn logo(aircraft: &MeshInstance) -> Option<Picture> {
    let [r, g, b, _] = aircraft.part_color(Part::Tail);
    aircraft.airline.iata.map(|iata| Picture::Logo(iata, [r, g, b]))
}

/// How `picture` lies on the model of `facts`.
fn uniform(facts: &Facts, picture: Option<Picture>) -> SkinUniform {
    let kind = match (picture, facts.fin) {
        (Some(Picture::Paint(_)), _) => SkinUniform::PAINT,
        (Some(Picture::Logo(..)), Some(_)) => SkinUniform::LOGO,
        _ => SkinUniform::COLORS,
    };
    let [along, up, side] = facts.fin.unwrap_or([0.0, 0.0, 1.0]);
    SkinUniform { fin: [along, up, 1.0 / side], kind, windows: facts.windows.unwrap_or_default(), pad: 0 }
}

/// `bytes` as a texture with its smaller levels, no side over `largest`.
fn decode(gpu: &Gpu, picture: Picture, bytes: &[u8], largest: u32) -> Option<wgpu::Texture> {
    let mut image = image::load_from_memory(bytes).inspect_err(|e| log::warn!("{picture:?}: {e}")).ok()?;
    if image.width().max(image.height()) > largest {
        image = image.resize(largest, largest, FilterType::Triangle);
    }
    let mut rgba = image.into_rgba8();
    if let Picture::Logo(_, fin) = picture {
        on_fin(&mut rgba, fin);
    }
    let size = [rgba.width(), rgba.height()];
    Some(upload_rgba8(gpu, "aircraft paint", size, &rgba, true))
}

/// Lays a square logo, an emblem on a plain ground, on a fin of colour `fin`: the ground takes the
/// fin's colour, and what of the emblem would be lost on the fin takes the ground's.
fn on_fin(logo: &mut image::RgbaImage, fin: [u8; 3]) {
    let rgb = |p: image::Rgba<u8>| {
        let a = f32::from(p.0[3]) / 255.0;
        [0, 1, 2].map(|k| f32::from(p.0[k]) * a + 255.0 * (1.0 - a))
    };
    let apart = |a: [f32; 3], b: [f32; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt();
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
    if logo.width() == 0 || logo.height() == 0 {
        return;
    }
    let ground = rgb(*logo.get_pixel(0, 0));
    // its margins are wide: closer round the emblem
    let mut seen: Option<[u32; 4]> = None;
    for (x, y, p) in logo.enumerate_pixels() {
        if apart(rgb(*p), ground) > 60.0 {
            let [x0, y0, x1, y1] = seen.unwrap_or([x, y, x, y]);
            seen = Some([x0.min(x), y0.min(y), x1.max(x), y1.max(y)]);
        }
    }
    if let Some([x0, y0, x1, y1]) = seen {
        let whole = logo.width().min(logo.height());
        let side = ((x1 - x0).max(y1 - y0) * 11 / 10 + 2).min(whole);
        let from = |lo: u32, hi: u32, of: u32| ((lo + hi) / 2).saturating_sub(side / 2).min(of - side);
        *logo = image::imageops::crop_imm(logo, from(x0, x1, logo.width()), from(y0, y1, logo.height()), side, side).to_image();
    }
    let fin = fin.map(f32::from);
    for pixel in logo.pixels_mut() {
        let own = rgb(*pixel);
        let shown = mix(ground, own, ((apart(own, fin) - 60.0) / 60.0).clamp(0.0, 1.0));
        let [r, g, b] = mix(fin, shown, (apart(own, ground) / 150.0).min(1.0)).map(|c| c.round() as u8);
        *pixel = image::Rgba([r, g, b, 255]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn airline(icao: &[u8; 3]) -> Airline {
        Airline { icao: Some(*icao), ..Airline::default() }
    }

    #[test]
    fn an_airline_and_its_type_find_their_paint() {
        let url = |model: &str, icao: &[u8; 3]| paint_url(TileIndex::new(of(model, &airline(icao))?, 0, 0));
        assert!(url("b738", b"RUK").unwrap().ends_with("/Liveries-800/RYR-800.png"));
        assert!(url("a320", b"EJU").unwrap().ends_with("/CFM/4k/EZY-fuselage.png"));
        assert_ne!(of("b738", &airline(b"AAL")), of("a320", &airline(b"AAL")));
        assert_eq!(of("a321", &airline(b"AAL")), None, "no paint fits it");
        assert_eq!(of("b738", &Airline::default()), None);
        assert_eq!(paint_url(TileIndex::new(TABLE.len() as u32, 0, 0)), None);
        assert_eq!(logo_url(TileIndex::new(b'U'.into(), b'2'.into(), 0)).unwrap(), "https://pics.avs.io/al_square/200/200/U2.png");
        assert_eq!(logo_url(TileIndex::new(b'/'.into(), b'.'.into(), 0)), None);
    }

    /// A white emblem on blue: as it is on a blue fin, blue on a white one; a red one stays red.
    #[test]
    fn a_logo_shows_on_a_fin_of_any_colour() {
        let [blue, white, red] = [[20, 40, 160], [255, 255, 255], [220, 20, 30]];
        let on = |emblem: [u8; 3], fin: [u8; 3]| {
            let px = |[r, g, b]: [u8; 3]| image::Rgba([r, g, b, 255]);
            let mut logo = image::RgbaImage::from_fn(100, 100, |x, y| px(if (30..70).contains(&x) && (40..60).contains(&y) { emblem } else { blue }));
            on_fin(&mut logo, fin);
            assert_eq!(logo.dimensions(), (44, 44), "closer round the emblem");
            [(0, 0), (22, 22)].map(|(x, y)| [0, 1, 2].map(|k| logo.get_pixel(x, y).0[k]))
        };
        assert_eq!(on(white, blue), [blue, white]);
        assert_eq!(on(white, white), [white, blue]);
        assert_eq!(on(red, white), [white, red]);
    }
}
