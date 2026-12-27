//! The world's launch pads as models: a deck on two blocks either side of the flame trench, and by the
//! rockets that fly there an erector, a tower with its arms, Soyuz's petals, Starship's ring and catching
//! tower, a bare stand or a ship; round it lightning masts and floodlights. Where they stand, how high their
//! towers are and which way they lie is real as far as [`PADS`] says; the rest is a usual one's.
//!
//! They come with the landmarks' tiles ([`crate::objects::landmarks`]).
//! shortcut: a launch from a place not in [`PADS`] stands on the bare ground; add it there.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3};
use rustradar_core::geo::sphere::distance_m;

use crate::airport_models::mesh::Mesh;
use crate::airport_models::{DARK, FLOODLIT, Material, PAINTED, STEEL};
use crate::camera::lng_lat_to_world;
use crate::objects::{Builder, Shows};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// The rocket is brought lying down and raised by an arm beside it.
    Erector,
    /// A tower with arms to the rocket.
    Tower,
    Soyuz,
    Starship,
    /// A plain stand with a mast beside it.
    Stand,
    /// On a ship's deck.
    Ship,
}
use Layout::{Erector, Ship, Soyuz, Stand, Starship, Tower};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    pub name: &'static str,
    /// Where the rocket stands, `[lon, lat]`.
    pub at: [f64; 2],
    layout: Layout,
    /// How long its rockets are and how far across with their boosters, metres.
    rocket: [f64; 2],
    /// How high its tower is (0: none), metres.
    tower: f64,
    /// How many lightning masts stand round it, and how high, metres.
    masts: (usize, f64),
    /// Which way the tower or the erector is from the rocket, degrees from north; the trench runs across.
    way: f64,
    /// Whether a water tower stands by it.
    water: bool,
}

/// The pads that rockets to orbit have flown from since 2022, or are ready to: from Launch Library's list
/// (thespacedevs.com) and OpenStreetMap (© its contributors, ODbL). Heights and ways the lists lack are usual ones.
#[rustfmt::skip]
pub(crate) const PADS: &[Pad] = &[
    Pad { name: "SLC-40, Cape Canaveral", at: [-80.577186, 28.561996], layout: Erector, rocket: [70.0, 3.7], tower: 81.0, masts: (4, 110.0), way: 190.0, water: false },
    Pad { name: "LC-39A, Kennedy", at: [-80.604158, 28.608267], layout: Erector, rocket: [70.0, 3.7], tower: 106.0, masts: (0, 0.0), way: 180.0, water: true },
    Pad { name: "LC-39A Starship, Kennedy", at: [-80.600821, 28.608285], layout: Starship, rocket: [124.4, 9.0], tower: 146.0, masts: (0, 0.0), way: 277.0, water: false },
    Pad { name: "LC-39B, Kennedy", at: [-80.620848, 28.627112], layout: Tower, rocket: [98.0, 15.5], tower: 119.0, masts: (3, 183.0), way: 0.0, water: true },
    Pad { name: "SLC-41, Cape Canaveral", at: [-80.582887, 28.583435], layout: Tower, rocket: [67.0, 7.5], tower: 83.0, masts: (4, 110.0), way: 315.0, water: false },
    Pad { name: "LC-36A, Cape Canaveral", at: [-80.538137, 28.471820], layout: Tower, rocket: [98.0, 7.0], tower: 116.0, masts: (1, 142.0), way: 290.0, water: true },
    Pad { name: "SLC-46, Cape Canaveral", at: [-80.528408, 28.458495], layout: Stand, rocket: [24.0, 2.4], tower: 0.0, masts: (2, 60.0), way: 170.0, water: false },
    Pad { name: "LC-16, Cape Canaveral", at: [-80.551800, 28.501626], layout: Erector, rocket: [86.6, 5.5], tower: 0.0, masts: (0, 0.0), way: 180.0, water: false },
    Pad { name: "SLC-14, Cape Canaveral", at: [-80.546870, 28.491030], layout: Tower, rocket: [40.0, 4.2], tower: 50.0, masts: (4, 100.0), way: 255.0, water: false },
    Pad { name: "Pad 0A, Wallops", at: [-75.487688, 37.833855], layout: Erector, rocket: [42.5, 3.9], tower: 0.0, masts: (0, 0.0), way: 343.0, water: true },
    Pad { name: "LC-2, Wallops", at: [-75.488213, 37.833246], layout: Erector, rocket: [18.0, 1.2], tower: 0.0, masts: (2, 26.0), way: 335.0, water: true },
    Pad { name: "LC-3, Wallops", at: [-75.489905, 37.832169], layout: Stand, rocket: [43.0, 7.0], tower: 0.0, masts: (0, 0.0), way: 90.0, water: true },
    Pad { name: "SLC-4E, Vandenberg", at: [-120.610635, 34.632034], layout: Erector, rocket: [70.0, 3.7], tower: 0.0, masts: (0, 0.0), way: 0.0, water: false },
    Pad { name: "SLC-3E, Vandenberg", at: [-120.589504, 34.640112], layout: Tower, rocket: [67.0, 7.5], tower: 83.0, masts: (0, 0.0), way: 255.0, water: false },
    Pad { name: "SLC-2W, Vandenberg", at: [-120.622375, 34.755625], layout: Erector, rocket: [29.5, 1.8], tower: 0.0, masts: (0, 0.0), way: 80.0, water: false },
    Pad { name: "SLC-8, Vandenberg", at: [-120.632450, 34.576350], layout: Tower, rocket: [23.9, 2.4], tower: 31.0, masts: (0, 0.0), way: 270.0, water: false },
    Pad { name: "Starbase Pad 1", at: [-97.154423, 25.996200], layout: Starship, rocket: [124.4, 9.0], tower: 146.0, masts: (0, 0.0), way: 255.0, water: false },
    Pad { name: "Starbase Pad 2", at: [-97.158086, 25.996733], layout: Starship, rocket: [124.4, 9.0], tower: 146.0, masts: (0, 0.0), way: 3.0, water: false },
    Pad { name: "Pad 3B, Kodiak", at: [-152.356183, 57.430384], layout: Stand, rocket: [13.0, 1.3], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Pad 3C, Kodiak", at: [-152.353350, 57.430822], layout: Erector, rocket: [27.0, 1.9], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "LC-1A, Mahia", at: [177.865159, -39.261574], layout: Erector, rocket: [18.0, 1.2], tower: 0.0, masts: (1, 20.0), way: 45.0, water: false },
    Pad { name: "LC-1B, Mahia", at: [177.865207, -39.260509], layout: Erector, rocket: [18.0, 1.2], tower: 0.0, masts: (1, 26.0), way: 130.0, water: false },
    Pad { name: "ELV, Kourou", at: [-52.774947, 5.236914], layout: Tower, rocket: [34.8, 3.4], tower: 44.0, masts: (4, 50.0), way: 90.0, water: true },
    Pad { name: "ELA-4, Kourou", at: [-52.791948, 5.264560], layout: Tower, rocket: [62.0, 12.5], tower: 79.0, masts: (4, 90.0), way: 90.0, water: true },
    Pad { name: "ELS, Kourou", at: [-52.834498, 5.304540], layout: Soyuz, rocket: [46.3, 10.3], tower: 43.0, masts: (4, 67.0), way: 90.0, water: false },
    Pad { name: "Andøya Pad A", at: [15.589500, 69.108400], layout: Erector, rocket: [28.0, 2.0], tower: 0.0, masts: (0, 0.0), way: 140.0, water: false },
    Pad { name: "SaxaVord Fredo", at: [-0.774215, 60.818910], layout: Stand, rocket: [30.0, 2.0], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Yoshinobu LP-1, Tanegashima", at: [130.977748, 30.400813], layout: Tower, rocket: [57.0, 9.5], tower: 73.0, masts: (2, 83.0), way: 90.0, water: false },
    Pad { name: "Yoshinobu LP-2, Tanegashima", at: [130.975640, 30.400938], layout: Tower, rocket: [63.0, 9.5], tower: 80.0, masts: (2, 91.0), way: 90.0, water: false },
    Pad { name: "Uchinoura Mu Center", at: [131.082337, 31.250966], layout: Tower, rocket: [26.0, 2.6], tower: 34.0, masts: (0, 0.0), way: 282.0, water: false },
    Pad { name: "Spaceport Kii", at: [135.889502, 33.544224], layout: Erector, rocket: [18.0, 1.4], tower: 0.0, masts: (0, 0.0), way: 310.0, water: false },
    Pad { name: "Hokkaido Spaceport LC-1", at: [143.456640, 42.503984], layout: Erector, rocket: [32.0, 2.3], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Naro LC-2", at: [127.534385, 34.431769], layout: Tower, rocket: [47.2, 3.5], tower: 58.0, masts: (3, 68.0), way: 100.0, water: false },
    Pad { name: "Xichang LC-3", at: [102.029008, 28.247059], layout: Tower, rocket: [56.5, 8.5], tower: 72.0, masts: (4, 82.0), way: 195.0, water: false },
    Pad { name: "Xichang LC-2", at: [102.026768, 28.245504], layout: Tower, rocket: [56.5, 8.5], tower: 72.0, masts: (3, 82.0), way: 90.0, water: false },
    Pad { name: "Xichang mobile pad", at: [102.032944, 28.242774], layout: Stand, rocket: [20.0, 1.6], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Taiyuan LC-9", at: [111.589567, 38.863128], layout: Tower, rocket: [45.8, 3.4], tower: 56.0, masts: (3, 66.0), way: 90.0, water: false },
    Pad { name: "Taiyuan LC-9A", at: [111.584936, 38.858538], layout: Tower, rocket: [50.0, 7.5], tower: 64.0, masts: (3, 72.0), way: 90.0, water: false },
    Pad { name: "Taiyuan LC-16", at: [111.580240, 38.868222], layout: Erector, rocket: [29.3, 3.4], tower: 0.0, masts: (3, 42.0), way: 0.0, water: false },
    Pad { name: "Taiyuan LC-16A", at: [111.579560, 38.869130], layout: Erector, rocket: [43.0, 3.4], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Hainan Commercial LC-1", at: [110.930753, 19.597275], layout: Tower, rocket: [50.5, 8.0], tower: 65.0, masts: (4, 73.0), way: 180.0, water: false },
    Pad { name: "Hainan Commercial LC-2", at: [110.936481, 19.597550], layout: Tower, rocket: [70.2, 3.8], tower: 83.0, masts: (4, 102.0), way: 180.0, water: false },
    Pad { name: "Wenchang LC-101", at: [110.951057, 19.614354], layout: Tower, rocket: [57.0, 12.0], tower: 74.0, masts: (4, 83.0), way: 180.0, water: false },
    Pad { name: "Wenchang LC-201", at: [110.955356, 19.618452], layout: Tower, rocket: [60.1, 8.5], tower: 76.0, masts: (4, 87.0), way: 180.0, water: false },
    Pad { name: "Jiuquan 921 (Area 91)", at: [100.291000, 40.958000], layout: Tower, rocket: [62.0, 8.0], tower: 78.0, masts: (3, 90.0), way: 140.0, water: false },
    Pad { name: "Jiuquan 603 (Area 94)", at: [100.298059, 40.960482], layout: Tower, rocket: [45.8, 3.4], tower: 56.0, masts: (0, 0.0), way: 120.0, water: false },
    Pad { name: "Jiuquan Area 95A", at: [100.343333, 40.969117], layout: Stand, rocket: [20.0, 1.6], tower: 0.0, masts: (2, 29.0), way: 90.0, water: false },
    Pad { name: "Jiuquan Area 95B", at: [100.363691, 40.972407], layout: Stand, rocket: [24.0, 1.6], tower: 0.0, masts: (2, 35.0), way: 90.0, water: false },
    Pad { name: "Jiuquan Area 96A", at: [100.245488, 40.914910], layout: Erector, rocket: [49.5, 3.4], tower: 0.0, masts: (2, 72.0), way: 5.0, water: false },
    Pad { name: "Jiuquan Area 96B", at: [100.251290, 40.920170], layout: Tower, rocket: [66.1, 4.5], tower: 79.0, masts: (2, 96.0), way: 235.0, water: false },
    Pad { name: "Jiuquan Area 130", at: [100.225140, 40.818200], layout: Stand, rocket: [30.0, 2.7], tower: 0.0, masts: (2, 44.0), way: 90.0, water: false },
    Pad { name: "Jiuquan Area 140", at: [100.219390, 40.817480], layout: Erector, rocket: [53.0, 10.0], tower: 0.0, masts: (0, 0.0), way: 0.0, water: false },
    Pad { name: "Jiuquan Area 120", at: [100.199634, 40.855242], layout: Stand, rocket: [32.8, 3.4], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Jiuquan Tianlong-3 pad", at: [100.136440, 40.807200], layout: Erector, rocket: [72.0, 3.8], tower: 0.0, masts: (2, 104.0), way: 300.0, water: false },
    Pad { name: "Jiuquan Pallas-1 pad", at: [100.107214, 40.775962], layout: Erector, rocket: [42.0, 3.4], tower: 0.0, masts: (0, 0.0), way: 230.0, water: false },
    Pad { name: "Haiyang offshore", at: [121.198361, 36.631333], layout: Ship, rocket: [31.0, 1.6], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Rizhao offshore", at: [119.598667, 35.391667], layout: Ship, rocket: [31.0, 1.6], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Yangjiang offshore 1", at: [112.000000, 21.283333], layout: Ship, rocket: [31.0, 2.7], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Yangjiang offshore 3", at: [112.116667, 21.366667], layout: Ship, rocket: [31.0, 2.7], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "East China Sea offshore", at: [123.700000, 31.200000], layout: Ship, rocket: [29.4, 8.0], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Sriharikota First Launch Pad", at: [80.234827, 13.733235], layout: Tower, rocket: [44.4, 5.0], tower: 56.0, masts: (3, 120.0), way: 135.0, water: false },
    Pad { name: "Sriharikota Second Launch Pad", at: [80.230450, 13.719855], layout: Tower, rocket: [51.7, 10.5], tower: 68.0, masts: (4, 120.0), way: 312.0, water: true },
    Pad { name: "Sohae coastal pad", at: [124.736639, 39.652861], layout: Erector, rocket: [30.0, 3.0], tower: 0.0, masts: (2, 44.0), way: 100.0, water: false },
    Pad { name: "Semnan Imam Khomeini", at: [53.950500, 35.237005], layout: Tower, rocket: [26.0, 2.4], tower: 34.0, masts: (4, 38.0), way: 75.0, water: false },
    Pad { name: "Shahrud", at: [55.333939, 36.200595], layout: Stand, rocket: [18.8, 1.4], tower: 0.0, masts: (2, 27.0), way: 247.0, water: false },
    Pad { name: "Palmachim", at: [34.680278, 31.884444], layout: Stand, rocket: [22.5, 1.4], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Baikonur 31/6", at: [63.564216, 45.996048], layout: Soyuz, rocket: [46.3, 10.3], tower: 43.0, masts: (2, 67.0), way: 50.0, water: false },
    Pad { name: "Baikonur 81/24", at: [62.984710, 46.070829], layout: Tower, rocket: [58.2, 7.4], tower: 73.0, masts: (2, 84.0), way: 90.0, water: false },
    Pad { name: "Baikonur 45/1", at: [63.653036, 45.943362], layout: Erector, rocket: [61.9, 4.1], tower: 0.0, masts: (4, 90.0), way: 245.0, water: false },
    Pad { name: "Plesetsk 43/3", at: [40.450000, 62.927300], layout: Soyuz, rocket: [46.3, 10.3], tower: 43.0, masts: (2, 67.0), way: 30.0, water: false },
    Pad { name: "Plesetsk 43/4", at: [40.457098, 62.928830], layout: Soyuz, rocket: [46.3, 10.3], tower: 43.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Plesetsk 35/1", at: [40.574897, 62.927319], layout: Tower, rocket: [64.0, 8.8], tower: 80.0, masts: (4, 93.0), way: 90.0, water: false },
    Pad { name: "Vostochny 1S", at: [128.333932, 51.884395], layout: Soyuz, rocket: [46.3, 10.3], tower: 43.0, masts: (4, 67.0), way: 130.0, water: false },
    Pad { name: "Alcântara HANBIT pad", at: [-44.368730, -2.316980], layout: Erector, rocket: [21.8, 1.4], tower: 0.0, masts: (0, 0.0), way: 90.0, water: false },
    Pad { name: "Bowen", at: [148.113621, -19.958336], layout: Erector, rocket: [25.0, 2.0], tower: 0.0, masts: (0, 0.0), way: 260.0, water: false },
];

/// The pad at `[lon, lat]`, or the nearest as far off as Launch Library has some of them (Kourou's ELA-4: 1.1 km).
pub fn at(place: [f64; 2]) -> Option<&'static Pad> {
    let far = |p: &Pad| distance_m(p.at, place);
    PADS.iter().filter(|p| (p.at[1] - place[1]).abs() < 0.02 && far(p) < 1200.0).min_by(|a, b| far(a).total_cmp(&far(b)))
}

/// Where nothing of the map's own (a building, a tree) stands in tile `z/x/y`: the pads' middles, in tiles
/// from its north-west corner, and how far round them.
pub(crate) fn kept_clear(z: u32, x: u32, y: u32) -> impl Iterator<Item = ([f64; 2], f64)> {
    let n = f64::from(1u32 << z.min(30));
    let tile_m = 40_075_016.7 / n;
    PADS.iter().filter(|p| !p.sails()).filter_map(move |p| {
        let [px, py] = lng_lat_to_world(p.at);
        let at = [px / 512.0 * n - f64::from(x), (512.0 - py) / 512.0 * n - f64::from(y)];
        let r = (p.apron_m() + 5.0) / (tile_m * p.at[1].to_radians().cos());
        at.iter().all(|c| (-r - 0.5..r + 1.5).contains(c)).then_some((at, r))
    })
}

const PAVED: [u8; 3] = [148, 146, 140];
const POURED: [u8; 3] = [172, 170, 163];
const GREY: [u8; 3] = [168, 172, 174];
const FRAME: [u8; 3] = [118, 124, 128];
const BLACK: [u8; 3] = [58, 60, 64];
const WHITE: [u8; 3] = [232, 234, 234];
const LAMP: [u8; 3] = [255, 236, 200];

fn lit(kind: u8, tint: [u8; 3]) -> Material {
    Material { flags: FLOODLIT, ..Material::new(kind, 0).tinted(tint) }
}

impl Pad {
    /// How high over the ground the rocket's foot is, metres.
    pub fn foot_m(&self) -> f64 {
        match self.layout {
            Starship => 21.0,
            Stand => 3.0,
            Ship => 7.5,
            _ => self.deck() + 1.0,
        }
    }

    /// Whether it is a ship, there only while a launch is due ([`Self::ship`]).
    pub fn sails(&self) -> bool {
        self.layout == Ship
    }

    /// Which way its flame trench runs, degrees from north (none: the flame goes all round).
    pub fn trench(&self) -> Option<f64> {
        matches!(self.layout, Erector | Tower | Soyuz).then_some(self.way + 90.0)
    }

    fn apron_m(&self) -> f64 {
        (28.0 + 5.0 * self.rocket[1]).min(70.0)
    }

    fn deck(&self) -> f64 {
        (3.0 + 0.8 * self.rocket[1]).min(11.0)
    }

    /// Its model, its middle at `at` in `b`.
    pub(crate) fn build(&self, b: &mut Builder, at: DVec2) {
        let (s, c) = self.way.to_radians().sin_cos();
        let mut p = Maker { at, x: DVec2::new(s, c), pad: self, b };
        p.apron();
        match self.layout {
            Starship => p.starship(),
            Stand => p.stand(),
            Soyuz => p.soyuz(),
            _ => p.deck(),
        }
        p.masts();
        b.stand_on(at);
    }
}

impl Pad {
    /// The ship it is: metres east, north and up from the rocket's place on the sea, its bow north.
    pub fn ship(&self) -> Mesh {
        let mut mesh = Mesh::default();
        let mut block = |x: [f64; 2], y: [f64; 2], z: [f64; 2], m: Material| {
            let centre = DVec2::new(0.5 * (x[0] + x[1]), 0.5 * (y[0] + y[1]));
            mesh.cuboid(centre, DVec2::X, [0.5 * (x[1] - x[0]), 0.5 * (y[1] - y[0])], z[0], z[1], true, m);
        };
        let (deck, foot, r) = (5.0, self.foot_m(), 0.5 * self.rocket[1] + 0.4);
        let hull = lit(PAINTED, [96, 104, 110]);
        block([-15.0, 15.0], [-48.0, 40.0], [-3.0, deck], hull);
        for (k, half) in [11.0, 10.0, 8.0].into_iter().enumerate() {
            let z = deck + 3.2 * k as f64;
            block([-half, half], [-46.0 + 1.5 * k as f64, -33.0], [z, z + 3.2], lit(PAINTED, WHITE));
            block([-half - 0.05, half + 0.05], [-40.0, -32.9], [z + 1.3, z + 2.3], Material::new(DARK, 0));
        }
        block([-0.3, 0.3], [-40.3, -39.7], [deck, deck + 20.0], lit(PAINTED, WHITE));
        block([-r - 2.0, r + 2.0], [-r - 2.0, r + 2.0], [deck, foot], lit(PAINTED, FRAME));
        block([r + 1.0, r + 2.2], [-0.6, 0.6], [deck, foot + 0.8 * self.rocket[0]], lit(PAINTED, GREY));
        block([0.4 * r, r + 1.0], [-0.3, 0.3], [foot + 0.6 * self.rocket[0], foot + 0.6 * self.rocket[0] + 0.6], lit(PAINTED, GREY));
        let bow = [[15.0, 40.0], [0.0, 58.0], [-15.0, 40.0]].map(DVec2::from_array);
        mesh.ring_walls(&bow, -3.0, deck, 0.0, [0.0; 2], hull);
        mesh.polygon(&bow, &[], deck, true, [0.0; 2], hull);
        mesh
    }
}

/// A pad being made; places on it are metres towards its tower (x), to the left of that (y) and up.
struct Maker<'a> {
    at: DVec2,
    x: DVec2,
    pad: &'a Pad,
    b: &'a mut Builder,
}

impl Maker<'_> {
    fn flat(&self, x: f64, y: f64) -> DVec2 {
        self.at + self.x * x + self.x.perp() * y
    }

    fn bar(&mut self, a: [f64; 3], b: [f64; 3], wide: f64, colour: [u8; 3]) {
        let [a, b] = [a, b].map(|p| self.flat(p[0], p[1]).extend(p[2]));
        self.b.lit_strut(a, b, wide, colour, self.at);
    }

    /// A box from `[x0, x1]`, `[y0, y1]`, `[z0, z1]`.
    fn block(&mut self, x: [f64; 2], y: [f64; 2], z: [f64; 2], m: Material) {
        let centre = self.flat(0.5 * (x[0] + x[1]), 0.5 * (y[0] + y[1]));
        self.b.mesh.cuboid(centre, self.x, [0.5 * (x[1] - x[0]).abs(), 0.5 * (y[1] - y[0]).abs()], z[0], z[1], true, m);
    }

    fn slope(&mut self, corners: [[f64; 3]; 4], m: Material) {
        let c = corners.map(|p| self.flat(p[0], p[1]).extend(p[2]));
        let n = (c[1] - c[0]).cross(c[3] - c[0]).normalize_or(DVec3::Z);
        let far = |k: usize| [c[k].distance(c[0]), c[k].z];
        self.b.mesh.quad(c, n, [far(0), far(1), far(2), far(3)], [0.0; 2], m);
    }

    fn lamp(&mut self, x: f64, y: f64, z: f64, size: f64) {
        let at = self.flat(x, y);
        self.b.lamp(at, z, LAMP, size, true, Shows::Night);
    }

    /// The concrete round it, and its floodlights.
    fn apron(&mut self) {
        let r = self.pad.apron_m();
        self.b.mesh.prism(self.at, r + 1.0, r, 0.0, 0.25, 40, true, [0.0; 2], lit(PAINTED, PAVED));
        for k in 0..4 {
            let way = DVec2::from_angle(TAU * (f64::from(k) + 0.5) / 4.0) * (r - 2.0);
            let h = 24.0;
            self.bar([way.x, way.y, 0.0], [way.x, way.y, h], 0.35, FRAME);
            let side = way.perp().normalize() * 1.6;
            self.bar([way.x - side.x, way.y - side.y, h], [way.x + side.x, way.y + side.y, h], 0.7, WHITE);
            self.lamp(way.x, way.y, h, 9.0);
        }
    }

    /// The two blocks of the deck, the trench `wide` between them with what turns the flame aside, and the
    /// way up to it.
    fn blocks(&mut self, wide: f64) {
        let (h, long) = (self.pad.deck(), (10.0 + 2.2 * self.pad.rocket[1]).min(30.0));
        let (inner, outer) = (0.5 * wide, 0.5 * wide + (8.0 + 2.5 * self.pad.rocket[1]).min(17.0));
        let concrete = lit(PAINTED, POURED);
        for s in [-1.0, 1.0] {
            self.block([s * inner, s * outer], [-long, long], [0.0, h], concrete);
            // (its rail)
            for y in [-long, long] {
                self.bar([s * inner, y, h + 1.1], [s * outer, y, h + 1.1], 0.08, FRAME);
            }
            // the flame's way out, black with soot
            self.slope([[-inner, 0.0, 0.72 * h], [inner, 0.0, 0.72 * h], [inner, s * long, 0.4], [-inner, s * long, 0.4]], Material::new(DARK, 0));
            self.slope([[-inner, s * long, 0.4], [inner, s * long, 0.4], [1.3 * inner, s * (long + 24.0), 0.4], [-1.3 * inner, s * (long + 24.0), 0.4]], Material::new(DARK, 0));
        }
        // (up from the side the rocket comes from)
        let foot = outer + 7.0 * h;
        self.slope([[outer, -6.0, h], [foot, -6.0, 0.3], [foot, 6.0, 0.3], [outer, 6.0, h]], concrete);
        for y in [-6.0, 6.0] {
            self.slope([[outer, y, 0.0], [foot, y, 0.0], [foot, y, 0.3], [outer, y, h]], concrete);
        }
    }

    /// What the rocket stands on over the trench: a table round its engines.
    fn table(&mut self, wide: f64) {
        let (h, r, out) = (self.pad.deck(), 0.5 * self.pad.rocket[1] + 0.4, 0.5 * wide + 1.5);
        let steel = lit(PAINTED, GREY);
        for s in [-1.0, 1.0] {
            self.block([-out, out], [s * r, s * (r + 1.8)], [h - 1.2, h + 0.8], steel);
            self.block([s * r, s * out], [-r, r], [h - 1.0, h + 0.6], steel);
            for t in [-1.0, 1.0] {
                self.block([s * (r - 0.2), s * (r + 0.9)], [t * (r - 0.2), t * (r + 0.9)], [h + 0.6, h + 2.6], lit(STEEL, WHITE));
            }
        }
    }

    fn deck(&mut self) {
        let [long, across] = self.pad.rocket;
        let wide = 1.3 * across + 5.0;
        self.blocks(wide);
        self.table(wide);
        let (h, foot) = (self.pad.deck(), self.pad.foot_m());
        let stands = (0.5 * wide + 6.5).max(0.5 * across + 8.0);
        if self.pad.layout == Erector {
            let x = 0.5 * across + 2.4;
            let top = foot + 0.8 * long;
            self.lattice([x, 0.0], 1.7, h, top, 0.32, WHITE);
            for s in [-1.2, 1.2] {
                self.bar([x + 9.0, 3.0 * s, h], [x + 1.0, s, h + 0.3 * long], 0.8, WHITE);
                // its clamps round the rocket
                for z in [0.3, 0.56, 0.78] {
                    let z = foot + z * long;
                    self.bar([x - 1.0, s, z], [0.1 * across, 0.52 * across * s.signum(), z], 0.5, FRAME);
                }
            }
            self.block([x + 7.0, x + 11.0], [-4.5, 4.5], [h, h + 2.4], lit(PAINTED, GREY));
            if self.pad.tower > 0.0 {
                self.tower(-stands, 4.0, self.pad.tower, &[0.88], BLACK);
            }
        } else {
            self.tower(stands, 4.8, self.pad.tower, &[0.3, 0.58, 0.86], FRAME);
        }
    }

    /// A square lattice round `[x, y]` from `z0` to `z1`, its corners `r` out along both ways.
    fn lattice(&mut self, [x, y]: [f64; 2], r: f64, z0: f64, z1: f64, wide: f64, colour: [u8; 3]) {
        let floors = ((z1 - z0) / (2.0 * r).clamp(3.0, 7.0)).round().max(1.0);
        let corner = |k: usize| [(-r, -r), (r, -r), (r, r), (-r, r)][k % 4];
        let place = |k: usize, f: f64| [x + corner(k).0, y + corner(k).1, z0 + (z1 - z0) * f / floors];
        for k in 0..4 {
            self.bar(place(k, 0.0), place(k, floors), wide, colour);
            for f in 0..floors as usize {
                let f = f as f64;
                self.bar(place(k, f + 1.0), place(k + 1, f + 1.0), 0.6 * wide, colour);
                let (a, b) = if (k + f as usize).is_multiple_of(2) { (k, k + 1) } else { (k + 1, k) };
                self.bar(place(a, f), place(b, f + 1.0), 0.5 * wide, colour);
            }
        }
    }

    /// A tower `top` high at `x`, `r` out to its sides, its arms at `arms` of the rocket's length.
    fn tower(&mut self, x: f64, r: f64, top: f64, arms: &[f64], colour: [u8; 3]) {
        self.lattice([x, 0.0], r, 0.0, top, 0.55, colour);
        // the lift's shaft, and its floors
        let away = x.signum();
        self.block([x + away * 0.1 * r, x + away * 0.85 * r], [-0.4 * r, 0.4 * r], [0.0, top + 2.5], lit(PAINTED, GREY));
        let floors = (top / 9.0) as usize;
        for f in 1..=floors {
            let z = top * f as f64 / floors as f64;
            self.block([x - r, x + r], [-r, r], [z - 0.35, z], lit(STEEL, WHITE));
            let side = if f % 2 == 0 { r } else { -r };
            self.lamp(x - away * r, side, z - 1.0, 3.5);
        }
        let [long, across] = self.pad.rocket;
        for a in arms {
            let z = (self.pad.foot_m() + a * long).min(top - 1.0);
            let (from, to) = (x - away * r, away * (0.5 * across + 0.3));
            self.block([from, to], [-1.1, 1.1], [z - 0.25, z], lit(STEEL, WHITE));
            for s in [-1.1, 1.1] {
                self.bar([from, s, z + 2.2], [to, s, z + 1.4], 0.22, colour);
                self.bar([from, s, z - 3.0], [0.5 * (from + to), s, z], 0.22, colour);
            }
            self.block([to + away * 1.8, to], [-1.4, 1.4], [z - 0.2, z + 2.6], lit(PAINTED, WHITE));
        }
        // the crane on its top
        self.block([x - away * 1.9 * r, x + away * 1.4 * r], [-0.7, 0.7], [top + 2.5, top + 4.0], lit(PAINTED, colour));
        self.bar([x, 0.0, top + 4.0], [x, 0.0, top + 13.0], 0.3, FRAME);
        let at = self.flat(x, 0.0);
        self.b.warn(at, top + 13.0);
    }

    fn soyuz(&mut self) {
        let [long, across] = self.pad.rocket;
        let (h, wide) = (self.pad.deck(), across + 10.0);
        self.blocks(wide);
        let deck = lit(PAINTED, GREY);
        for s in [-1.0, 1.0] {
            self.block([-0.5 * wide, 0.5 * wide], [s * (0.5 * across + 2.5), s * (0.5 * across + 7.0)], [h - 1.5, h], deck);
        }
        // the four petals that hold it
        for k in 0..4 {
            let out = DVec2::from_angle(TAU * (f64::from(k) + 0.5) / 4.0);
            let side = out.perp() * 1.3;
            let (low, high) = (out * (0.5 * across + 5.5), out * (0.2 * across + 0.9));
            let (z0, z1) = (h, h + 0.42 * long);
            for s in [side, -side] {
                self.bar([low.x + s.x, low.y + s.y, z0], [high.x + 0.4 * s.x, high.y + 0.4 * s.y, z1], 0.55, GREY);
            }
            for f in 0..6 {
                let [a, b] = [f, f + 1].map(|f| f64::from(f) / 6.0);
                let on = |t: f64, s: DVec2| {
                    let p = low.lerp(high, t) + s * (1.0 - 0.6 * t);
                    [p.x, p.y, z0 + (z1 - z0) * t]
                };
                self.bar(on(a, side), on(b, -side), 0.25, GREY);
            }
            let back = out * (0.5 * across + 7.5);
            let at = self.flat(back.x, back.y);
            self.b.mesh.cuboid(at, self.x, [1.6, 1.6], h, h + 3.5, false, lit(PAINTED, FRAME));
        }
        // the two halves of its service tower, laid back
        for s in [-1.0, 1.0] {
            let (from, lean) = (0.5 * wide + 4.0, 0.62_f64);
            let place = |along: f64, up: f64, y: f64| [s * (from + along * lean.cos() - up * lean.sin()), y, h + along * lean.sin() + up * lean.cos()];
            let reach = 0.62 * long;
            for y in [-3.2, 3.2] {
                self.bar(place(0.0, 0.0, y), place(reach, 0.0, y), 0.5, [122, 138, 120]);
                self.bar(place(0.0, 4.5, y), place(reach, 4.5, y), 0.4, [122, 138, 120]);
                for f in 0..8 {
                    let [a, b] = [f, f + 1].map(|f| reach * f64::from(f) / 8.0);
                    self.bar(place(a, 0.0, y), place(b, 4.5, y), 0.25, [122, 138, 120]);
                    self.bar(place(b, 4.5, y), place(b, 0.0, y), 0.25, [122, 138, 120]);
                }
            }
            for f in 1..=4 {
                let a = reach * f64::from(f) / 4.0;
                self.bar(place(a, 0.0, -3.2), place(a, 0.0, 3.2), 0.4, [122, 138, 120]);
                self.bar(place(a, 4.5, -3.2), place(a, 4.5, 3.2), 0.4, [122, 138, 120]);
            }
            let [x, y, z] = place(reach, 2.0, 0.0);
            self.lamp(x, y, z, 5.0);
        }
        if self.pad.tower > 0.0 {
            self.lattice([0.0, 0.5 * across + 5.5], 1.0, h, self.pad.tower, 0.25, GREY);
        }
    }

    fn starship(&mut self) {
        let [long, across] = self.pad.rocket;
        let foot = self.pad.foot_m();
        self.b.mesh.prism(self.at, 14.0, 13.0, 0.0, 0.9, 32, true, [0.0; 2], lit(STEEL, WHITE));
        for k in 0..6 {
            let way = DVec2::from_angle(TAU * f64::from(k) / 6.0) * 8.8;
            let at = self.flat(way.x, way.y);
            self.b.mesh.prism(at, 1.35, 1.35, 0.0, foot - 3.0, 14, false, [0.0; 2], lit(PAINTED, GREY));
        }
        let ring = |r: f64| -> Vec<DVec2> { (0..32).map(|k| self.at + DVec2::from_angle(TAU * f64::from(k) / 32.0) * r).collect() };
        let (outer, inner) = (ring(10.8), ring(0.5 * across - 0.2));
        let hole: Vec<DVec2> = inner.iter().rev().copied().collect();
        let m = lit(PAINTED, FRAME);
        self.b.mesh.ring_walls(&outer, foot - 3.6, foot, 0.0, [0.0; 2], m);
        self.b.mesh.ring_walls(&hole, foot - 3.6, foot, 0.0, [0.0; 2], m);
        for (z, up) in [(foot, true), (foot - 3.6, false)] {
            self.b.mesh.polygon(&outer, std::slice::from_ref(&hole), z, up, [0.0; 2], m);
        }
        // the tower, and the two arms that lift and catch it
        let (x, r, top) = (24.0, 6.0, self.pad.tower);
        self.lattice([x, 0.0], r, 0.0, top, 1.1, BLACK);
        self.block([x + 0.5, x + r], [-2.4, 2.4], [0.0, top], lit(PAINTED, BLACK));
        let z = foot + 0.5 * long;
        self.block([x - r - 2.5, x - r], [-r - 1.0, r + 1.0], [z - 6.0, z + 6.0], lit(PAINTED, BLACK));
        for s in [-1.0, 1.0] {
            let y = s * (0.5 * across + 2.2);
            self.block([x - r - 1.0, -9.0], [y - 0.8, y + 0.8], [z - 1.4, z + 1.4], lit(PAINTED, BLACK));
            self.bar([x - r - 1.0, y, z + 6.0], [2.0, y, z + 1.4], 0.6, BLACK);
        }
        // the one that fills the ship
        let z = foot + 0.6 * long;
        self.block([x - r, 0.5 * across + 0.4], [-1.6, 1.6], [z, z + 3.6], lit(PAINTED, GREY));
        for f in 1..=8 {
            self.lamp(x - r, if f % 2 == 0 { r } else { -r }, top * f64::from(f) / 8.0, 4.5);
        }
        self.bar([x, 0.0, top], [x, 0.0, top + 9.0], 0.5, FRAME);
        let at = self.flat(x, 0.0);
        self.b.warn(at, top + 9.0);
    }

    fn stand(&mut self) {
        let [long, across] = self.pad.rocket;
        let foot = self.pad.foot_m();
        let r = 0.5 * across + 0.3;
        self.block([-r - 3.0, r + 7.0], [-r - 3.0, r + 3.0], [0.0, 0.9], lit(PAINTED, PAVED));
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            self.bar([a * (r + 1.0), b * (r + 1.0), 0.9], [a * 0.8 * r, b * 0.8 * r, foot], 0.4, GREY);
        }
        self.b.mesh.prism(self.at, r, r, foot - 0.5, foot, 20, true, [0.0; 2], lit(PAINTED, GREY));
        // (black where the flame goes)
        self.slope([[-r, -r, 1.0], [r, -r, 1.0], [1.5 * r, -r - 16.0, 0.35], [-1.5 * r, -r - 16.0, 0.35]], Material::new(DARK, 0));
        let top = if self.pad.tower > 0.0 { self.pad.tower } else { foot + 0.9 * long };
        self.mast_beside(r + 2.0, 0.9, top);
    }

    /// A slim lattice beside the rocket with two short arms to it.
    fn mast_beside(&mut self, x: f64, from: f64, top: f64) {
        let [long, across] = self.pad.rocket;
        self.lattice([x, 0.0], 0.75, from, top, 0.22, GREY);
        for a in [0.4, 0.8] {
            let z = (self.pad.foot_m() + a * long).min(top);
            self.bar([x - 0.7, 0.0, z], [0.5 * across, 0.0, z], 0.4, FRAME);
        }
        self.lamp(x, 0.0, top + 0.5, 4.0);
    }

    /// The lightning masts with the wires between their tops, and the water tower.
    fn masts(&mut self) {
        let (n, h) = self.pad.masts;
        let out = (26.0 + 3.0 * self.pad.rocket[1]).min(48.0);
        let place = |k: usize| DVec2::from_angle(TAU * (k as f64 + 0.5) / n as f64) * out;
        for k in 0..n {
            let at = place(k);
            self.lattice([at.x, at.y], (0.014 * h).clamp(0.5, 2.2), 0.0, 0.86 * h, 0.24, GREY);
            self.bar([at.x, at.y, 0.86 * h], [at.x, at.y, h], 0.35, WHITE);
            let next = place(k + 1);
            // (one mast has no other; between two, one wire)
            for f in 0..if n > 2 || (n == 2 && k == 0) { 6 } else { 0 } {
                let [a, b] = [f, f + 1].map(|f| {
                    let t = f64::from(f) / 6.0;
                    let p = at.lerp(next, t);
                    [p.x, p.y, h - 0.12 * h * 4.0 * t * (1.0 - t)]
                });
                self.bar(a, b, 0.08, FRAME);
            }
            let up = self.flat(at.x, at.y);
            self.b.warn(up, h);
        }
        if self.pad.water {
            let (x, y, h, r) = (-out - 34.0, 26.0, 58.0, 7.5);
            let at = self.flat(x, y);
            let paint = lit(PAINTED, WHITE);
            self.b.mesh.prism(at, 3.4, 1.5, 0.0, 6.0, 20, false, [0.0; 2], paint);
            self.b.mesh.prism(at, 1.5, 1.5, 6.0, h - 1.8 * r, 20, false, [0.0; 2], paint);
            for k in 0..8 {
                let [a, b] = [k, k + 1].map(|k| 0.5 * TAU * f64::from(k) / 8.0);
                self.b.mesh.prism(at, (r * a.sin()).max(0.01), (r * b.sin()).max(0.01), h - r - r * a.cos(), h - r - r * b.cos(), 24, k == 7, [0.0; 2], paint);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{TileIndex, landmarks};

    /// Every pad is made whole on the ground, tower and masts as high as listed and clear of its rocket;
    /// the ships only sail in for a launch.
    #[test]
    fn every_pad_stands_clear_of_its_rocket() {
        for pad in PADS {
            assert_eq!(at(pad.at).map(|p| p.name), Some(pad.name));
            let [x, y] = crate::camera::lng_lat_to_world(pad.at);
            let n = 8192.0;
            let tile = TileIndex { x: (x / 512.0 * n) as u32, y: ((512.0 - y) / 512.0 * n) as u32, z: 13 };
            let made = landmarks(tile, &[]);
            if pad.sails() {
                assert!(made.is_empty() && !pad.ship().indices.is_empty());
                continue;
            }
            assert!(made.feet.len() == made.vertices.len() && made.vertices.len() < 20_000 && made.struts.len() < 8_000, "{}", pad.name);
            let k = crate::bridges::metres_per_unit(tile);
            let own = made.feet.iter().map(|f| f.map(f64::from)).min_by(|a, b| {
                let far = |f: &[f64; 2]| (f[0] - (x / 512.0 * n).fract()).hypot(f[1] - ((512.0 - y) / 512.0 * n).fract());
                far(a).total_cmp(&far(b))
            }).unwrap();
            let far = |p: [f32; 3]| (f64::from(p[0]) - own[0]).hypot(f64::from(p[1]) - own[1]) * k;
            // (beside the rocket's lower half nothing stands within its skin; clamps and arms may touch)
            let [long, _] = pad.rocket;
            let inside = made.vertices.iter().filter(|v| far(v.position) < 0.8 && (pad.foot_m() + 0.1..pad.foot_m() + 0.9 * long).contains(&f64::from(v.position[2])));
            assert_eq!(inside.count(), 0, "{}", pad.name);
            let top = made.struts.iter().flat_map(|s| [s.a, s.b]).map(|p| p[2]).fold(0.0, f32::max);
            assert!(f64::from(top) >= pad.tower.max(pad.masts.1) - 0.1, "{}: {top}", pad.name);
        }
    }
}
