//! Where in the world the road traffic is: which side of the road it keeps to ([`drives_left`])
//! and the clock's hour there ([`local_hour`]), both from coarse outlines of the world's own (no
//! airport or town of its own): simplified polygons where a border runs through land that drives
//! the other way or keeps another clock, boxes round islands.
//!
//! The outlines are a few dozen corners each, so a place within a few kilometres of a border may
//! fall on the wrong side; the tests hold the towns either side of the borders that matter.

/// A polygon's corners, `(lon, lat)` degrees, in order (closed by itself).
type Outline = &'static [(f64, f64)];

/// A box: `[south, west, north, east]` degrees.
type Box4 = [f64; 4];

/// Great Britain, the Isle of Man and the Isles of Scilly; its south-east corner along the Strait
/// of Dover's middle, so Boulogne and Calais are not in it.
const GREAT_BRITAIN: Outline = &[
    (-6.6, 49.85),
    (-5.0, 49.9),
    (-3.6, 50.15),
    (-2.4, 50.5),
    (-1.3, 50.5),
    (0.25, 50.68),
    (0.98, 50.88),
    (1.42, 51.1),
    (1.5, 51.4),
    (1.7, 52.0),
    (1.85, 52.55),
    (1.2, 53.2),
    (0.3, 53.8),
    (-1.2, 55.0),
    (-1.6, 55.8),
    (-1.6, 57.6),
    (-2.5, 59.5),
    (-0.6, 61.0),
    (-2.5, 61.0),
    (-9.0, 58.0),
    (-8.0, 56.3),
    (-6.1, 55.4),
    (-5.0, 53.9),
    (-4.9, 53.2),
    (-5.6, 51.8),
];

/// Pakistan, India, Nepal, Bhutan, Bangladesh, Sri Lanka and the Maldives: along the borders with
/// Iran, Afghanistan, China (the line of control) and Myanmar, round the sea.
const SOUTH_ASIA: Outline = &[
    (61.6, 25.0),
    (61.85, 26.25),
    (63.2, 26.6),
    (63.3, 27.15),
    (62.8, 27.25),
    (62.75, 28.25),
    (61.6, 28.95),
    (60.87, 29.86),
    (62.4, 29.4),
    (64.2, 29.5),
    (66.3, 29.9),
    (66.45, 30.95),
    (67.8, 31.5),
    (69.3, 31.9),
    (69.5, 33.0),
    (69.9, 33.9),
    (71.1, 34.1),
    (71.3, 34.9),
    (71.5, 35.6),
    (71.6, 36.4),
    (73.0, 36.9),
    (74.6, 37.05),
    (75.4, 36.9),
    (77.8, 35.5),
    (78.6, 34.3),
    (79.5, 32.6),
    (78.8, 31.5),
    (79.5, 30.9),
    (80.6, 30.4),
    (81.8, 30.4),
    (82.5, 30.0),
    (83.5, 29.3),
    (84.5, 28.9),
    (85.5, 28.4),
    (86.5, 28.1),
    (88.0, 27.9),
    (88.6, 28.1),
    (89.6, 28.2),
    (90.5, 28.1),
    (91.6, 27.9),
    (92.2, 27.85),
    (93.5, 28.5),
    (95.0, 29.2),
    (96.1, 29.4),
    (96.6, 28.8),
    (97.3, 28.2),
    (96.2, 27.3),
    (95.3, 26.65),
    (94.7, 25.6),
    (94.6, 25.0),
    (94.2, 23.9),
    (93.4, 23.0),
    (93.2, 22.2),
    (92.6, 21.95),
    (92.65, 21.3),
    (92.3, 20.7),
    (92.5, 19.0),
    (93.2, 14.0),
    (94.2, 13.5),
    (94.2, 6.5),
    (80.8, 5.4),
    (74.5, -1.2),
    (72.2, -1.2),
    (72.2, 7.6),
    (66.0, 22.0),
];

/// Thailand (with the north of the Malay peninsula): along the borders with Myanmar, Laos (the
/// Mekong) and Cambodia.
const THAILAND: Outline = &[
    (98.55, 9.9),
    (99.2, 10.9),
    (99.65, 11.8),
    (99.1, 13.2),
    (98.9, 14.2),
    (98.4, 15.3),
    (98.6, 16.3),
    (98.5, 16.75),
    (97.8, 17.7),
    (97.35, 18.5),
    (97.6, 19.6),
    (98.2, 19.8),
    (99.0, 19.85),
    (99.5, 20.1),
    (99.9, 20.45),
    (100.1, 20.35),
    (100.4, 20.25),
    (100.6, 19.5),
    (101.2, 19.5),
    (101.3, 18.7),
    (101.1, 17.5),
    (101.7, 17.9),
    (102.1, 18.17),
    (102.65, 17.85),
    (103.4, 18.4),
    (103.7, 18.4),
    (104.0, 18.0),
    (104.8, 17.4),
    (104.73, 16.0),
    (105.6, 15.3),
    (105.2, 14.35),
    (104.5, 14.4),
    (103.5, 14.35),
    (102.9, 14.2),
    (102.5, 13.6),
    (102.4, 12.8),
    (102.8, 12.1),
    (102.9, 11.65),
    (102.9, 11.0),
    (101.5, 6.5),
    (100.0, 5.6),
    (98.0, 6.5),
    (97.5, 8.0),
    (98.3, 9.7),
];

/// Kenya, Uganda, Tanzania, Zambia, Malawi, Mozambique, Zimbabwe, Botswana, Namibia, South
/// Africa, Lesotho and Eswatini, one block: along the borders with Angola, the Congo (Katanga's
/// pedicle, the lakes), South Sudan, Ethiopia and Somalia, round the sea west of the Comoros and
/// Madagascar. (Rwanda and Burundi, inside it, are cut out by [`RIGHT`].)
const EAST_AND_SOUTHERN_AFRICA: Outline = &[
    (11.7, -17.25),
    (13.4, -16.97),
    (16.0, -17.4),
    (18.45, -17.39),
    (20.8, -17.95),
    (23.4, -17.6),
    (22.0, -16.2),
    (22.0, -13.0),
    (24.0, -13.0),
    (24.0, -11.3),
    (25.3, -11.2),
    (26.9, -11.95),
    (27.6, -12.25),
    (28.45, -12.6),
    (28.65, -12.85),
    (29.05, -13.38),
    (29.8, -13.4),
    (29.6, -12.2),
    (28.6, -11.0),
    (28.5, -9.4),
    (28.9, -8.5),
    (30.6, -8.2),
    (30.3, -7.5),
    (29.6, -6.0),
    (29.4, -4.5),
    (29.2, -3.35),
    (29.0, -2.8),
    (29.4, -1.5),
    (29.6, -1.35),
    (29.6, -0.4),
    (29.9, 0.4),
    (30.4, 1.2),
    (31.3, 2.2),
    (30.7, 2.4),
    (30.85, 3.5),
    (30.9, 3.6),
    (31.8, 3.75),
    (32.4, 3.75),
    (33.0, 3.9),
    (33.6, 3.9),
    (34.0, 4.2),
    (34.4, 4.6),
    (35.9, 4.6),
    (36.0, 4.45),
    (37.0, 4.35),
    (38.1, 3.6),
    (39.0, 3.45),
    (40.0, 4.0),
    (40.8, 4.25),
    (41.9, 3.98),
    (41.0, 2.8),
    (41.0, -0.9),
    (41.55, -1.65),
    (42.0, -2.5),
    (41.2, -11.0),
    (41.3, -15.0),
    (38.0, -20.0),
    (36.0, -25.0),
    (33.0, -35.0),
    (17.0, -35.5),
    (11.3, -17.0),
];

/// Guyana and Suriname: along the borders with Venezuela, Brazil and French Guiana.
const GUIANAS: Outline = &[
    (-59.8, 8.6),
    (-60.3, 8.0),
    (-61.1, 6.9),
    (-61.4, 5.9),
    (-60.73, 5.2),
    (-59.95, 4.6),
    (-59.9, 3.95),
    (-59.75, 2.3),
    (-59.0, 1.3),
    (-58.0, 1.6),
    (-56.5, 1.9),
    (-55.0, 2.3),
    (-54.6, 2.35),
    (-54.2, 3.0),
    (-54.0, 4.0),
    (-54.4, 4.8),
    (-54.0, 5.75),
    (-53.8, 6.5),
    (-56.0, 7.5),
    (-59.0, 9.0),
];

/// The polygons that keep left.
const LEFT_OUTLINES: [Outline; 5] = [GREAT_BRITAIN, SOUTH_ASIA, THAILAND, EAST_AND_SOUTHERN_AFRICA, GUIANAS];

const CHANNEL_ISLANDS: Box4 = [49.15, -2.75, 49.75, -2.0];
const IRELAND: Box4 = [51.3, -10.7, 55.5, -5.4];

/// The boxes that keep left (islands, and lands whose borders are all sea or right-hand land far
/// off).
const LEFT: [Box4; 38] = [
    CHANNEL_ISLANDS,
    IRELAND,
    [24.0, 122.9, 34.0, 132.0],     // Kyushu, Okinawa
    [33.0, 130.8, 41.6, 142.2],     // Honshu, Shikoku
    [41.3, 139.3, 45.6, 146.0],     // Hokkaido
    [-44.0, 112.0, -9.5, 154.0],    // Australia
    [-47.5, 166.0, -34.0, 179.0],   // New Zealand
    [-11.0, 95.0, 7.0, 141.1],      // Indonesia, Malaysia, Singapore, Brunei, Timor
    [-12.0, 141.0, -1.0, 156.5],    // Papua New Guinea
    [-12.5, 155.5, -5.0, 162.9],    // the Solomon Islands
    [22.1, 113.8, 22.6, 114.5],     // Hong Kong
    [22.11, 113.53, 22.22, 113.6],  // Macau
    [34.5, 32.2, 35.8, 34.6],       // Cyprus
    [35.78, 14.15, 36.1, 14.6],     // Malta
    [-20.6, 57.25, -19.95, 57.85],  // Mauritius
    [-4.85, 55.2, -4.25, 55.9],     // the Seychelles
    [17.6, -78.5, 18.6, -76.1],     // Jamaica
    [19.2, -81.5, 19.8, -79.7],     // the Cayman Islands
    [23.4, -79.4, 27.3, -74.0],     // the Bahamas
    [21.25, -76.0, 23.4, -72.6],    // the Bahamas' south
    [20.8, -74.0, 21.25, -72.6],    // Inagua
    [21.1, -72.6, 22.0, -71.0],     // the Turks and Caicos
    [32.2, -65.0, 32.5, -64.6],     // Bermuda
    [17.6, -65.1, 18.8, -62.95],    // the Virgin Islands, Anguilla
    [16.6, -62.95, 17.8, -61.6],    // St Kitts and Nevis, Antigua, Montserrat
    [15.15, -61.5, 15.65, -61.2],   // Dominica
    [11.95, -61.9, 14.15, -60.85],  // St Lucia, St Vincent, Grenada
    [13.0, -59.7, 13.4, -59.4],     // Barbados
    [10.04, -61.8, 11.4, -60.45],   // Trinidad and Tobago
    [-52.5, -61.5, -51.0, -57.6],   // the Falklands
    [-19.3, 176.8, -15.7, 180.0],   // Fiji
    [-19.3, -180.0, -15.7, -178.3], // Fiji's Lau islands
    [-14.1, -172.9, -13.4, -171.3], // Samoa
    [-22.5, -176.3, -15.5, -173.7], // Tonga
    [-21.3, -159.9, -21.1, -159.7], // Rarotonga
    [-0.6, 166.85, -0.45, 167.0],   // Nauru
    [1.3, 172.9, 1.5, 173.2],       // Tarawa
    [-8.7, 176.0, -5.6, 179.95],    // Tuvalu
];

/// The right-hand places within them.
const RIGHT: [Box4; 9] = [
    [33.0, 126.0, 33.7, 127.1],    // Jeju
    [37.4, 130.75, 37.6, 131.0],   // Ulleungdo
    [43.6, 145.45, 45.6, 146.6],   // Kunashir
    [7.4, 116.9, 21.0, 127.0],     // the Philippines
    [4.5, 119.5, 7.4, 127.0],      // Mindanao's south-west, Sulu
    [22.53, 113.8, 22.6, 114.6],   // Shenzhen
    [-4.5, 28.8, -1.4, 30.9],      // Rwanda, Burundi, Lake Kivu's Congolese shore
    [-1.4, 30.0, -1.04, 30.9],     // Rwanda's north-east
    [17.85, -63.2, 18.13, -62.95], // Saint Martin
];

/// Whether `[lat, lon]` is inside `b`.
fn in_box(b: &Box4, lat: f64, lon: f64) -> bool {
    lat >= b[0] && lon >= b[1] && lat <= b[2] && lon <= b[3]
}

/// Whether `(lon, lat)` is inside `outline` (even-odd).
fn in_outline(outline: Outline, lat: f64, lon: f64) -> bool {
    let n = outline.len();
    let mut inside = false;
    for i in 0..n {
        let (a, b) = (outline[i], outline[(i + n - 1) % n]);
        if (a.1 > lat) != (b.1 > lat) && lon < (b.0 - a.0) * (lat - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}

/// Whether traffic keeps to the left at `[lat, lon]` (degrees): the British Isles, Japan, South
/// Asia, Thailand, Malaysia, Indonesia, Australia and New Zealand, East and southern Africa, the
/// Guianas, Hong Kong and Macau, and the islands of the Commonwealth (the Caribbean's, Malta,
/// Cyprus, Mauritius, Fiji...).
pub fn drives_left(lat: f64, lon: f64) -> bool {
    let left = LEFT_OUTLINES.iter().any(|o| in_outline(o, lat, lon)) || LEFT.iter().any(|b| in_box(b, lat, lon));
    left && !RIGHT.iter().any(|b| in_box(b, lat, lon))
}

// ---------------------------------------------------------------- the clock

/// Where the clock is not near the sun's: (box, the standard time's offset from UTC, hours).
/// Elsewhere the sun's (the longitude over 15) is within about an hour of the clock's.
const ZONES: [(Box4, f64); 6] = [
    // Spain, France, the Low Countries, Germany, Italy, Scandinavia's west: Central European Time
    // as far west as Galicia
    ([35.9, -9.5, 62.0, 15.0], 1.0),
    // Iceland
    ([63.2, -25.0, 66.7, -13.0], 0.0),
    // China's west keeps Beijing's clock: Kashgar, Xinjiang, Tibet (South Asia's line of control
    // is taken out below)
    ([37.0, 75.0, 40.2, 80.3], 8.0),
    ([35.5, 80.3, 44.8, 96.0], 8.0),
    ([27.5, 78.5, 36.5, 99.0], 8.0),
    // Argentina, Uruguay
    ([-55.1, -69.5, -21.8, -53.6], -3.0),
];

/// Portugal (Western European Time within the Central European box).
const PORTUGAL: Box4 = [36.9, -9.6, 42.2, -6.18];

/// The standard time's offset from UTC at `[lat, lon]`, hours.
fn standard_offset_h(lat: f64, lon: f64) -> f64 {
    let europe_west = in_outline(GREAT_BRITAIN, lat, lon) || in_box(&IRELAND, lat, lon) || in_box(&CHANNEL_ISLANDS, lat, lon) || in_box(&PORTUGAL, lat, lon);
    for (b, offset) in ZONES {
        if in_box(&b, lat, lon) && !(offset == 1.0 && europe_west) && !(offset == 8.0 && in_outline(SOUTH_ASIA, lat, lon)) {
            return offset;
        }
    }
    lon / 15.0
}

/// Days from 1970-01-01 of the civil date `y-m-d` (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year of the day `days` from 1970-01-01.
fn year_of(days: i64) -> i64 {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(m <= 2)
}

/// The day of the `n`th Sunday (1: the first; −1: the last) of month `m` of year `y`.
fn sunday(y: i64, m: i64, n: i64) -> i64 {
    // (1970-01-01 a Thursday: `(days + 4) mod 7` is 0 on Sundays)
    let weekday = |d: i64| (d + 4).rem_euclid(7);
    if n > 0 {
        let first = days_from_civil(y, m, 1);
        first + (7 - weekday(first)) % 7 + 7 * (n - 1)
    } else {
        let last = days_from_civil(y + i64::from(m == 12), m % 12 + 1, 1) - 1;
        last - weekday(last)
    }
}

/// Whether summer time is kept at `[lat, lon]` at Unix ms `now_ms` (standard offset `standard`):
/// Europe's (the last Sunday of March to the last of October, at 01:00 UTC; not east of Belarus
/// and Ukraine, nor in North Africa) and the United States' and Canada's (the second Sunday of
/// March to the first of November, at 02:00 local; not in Mexico). The southern hemisphere's few
/// are left out.
fn summer_time(lat: f64, lon: f64, now_ms: f64, standard: f64) -> bool {
    let day_ms = 86_400_000.0;
    let days = (now_ms / day_ms).floor() as i64;
    let y = year_of(days);
    let at = |day: i64, hour_utc: f64| day as f64 * day_ms + hour_utc * 3_600_000.0;
    let europe = lat >= 35.9 && (-25.0..=31.5).contains(&lon) && !(lat < 37.4 && lon > -2.3 && lon < 11.5);
    if europe {
        return now_ms >= at(sunday(y, 3, -1), 1.0) && now_ms < at(sunday(y, 10, -1), 1.0);
    }
    // the United States and Canada: north of Mexico (its border along 32.5° and 31.3° to the Rio
    // Grande, the river from El Paso to the Gulf), Arizona aside
    let rio_grande = 31.8 - (lon + 106.5) * (5.9 / 9.3);
    let north_america = (-170.0..=-52.0).contains(&lon)
        && lat <= 72.0
        && (lat > 32.7 || (lon > -114.8 && lon <= -106.5 && lat > 31.33) || (lon > -106.5 && lat > rio_grande))
        && !(lat < 37.0 && (-114.8..=-109.05).contains(&lon) && lat > 31.3);
    if north_america {
        return now_ms >= at(sunday(y, 3, 2), 2.0 - standard) && now_ms < at(sunday(y, 11, 1), 2.0 - (standard + 1.0));
    }
    false
}

/// The clock's hour (0 to 24) at `[lat, lon]` (degrees) at Unix ms `now_ms`: the standard time of
/// the few places whose clock is far from the sun's ([`ZONES`]), else the sun's, and summer time
/// where it is kept; near enough the clock's for how busy the roads are.
pub fn local_hour(now_ms: f64, lat: f64, lon: f64) -> f64 {
    let standard = standard_offset_h(lat, lon);
    let summer = if summer_time(lat, lon, now_ms, standard) { 1.0 } else { 0.0 };
    (now_ms / 3_600_000.0 + standard + summer).rem_euclid(24.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which side of the road the world keeps to, towns either side of the borders that matter.
    #[test]
    fn the_side_by_country() {
        let left = [
            (51.5, -0.12, "London"),
            (51.13, 1.31, "Dover"),
            (54.15, -4.48, "Douglas"),
            (49.19, -2.11, "St Helier"),
            (53.35, -6.26, "Dublin"),
            (35.68, 139.69, "Tokyo"),
            (43.06, 141.35, "Sapporo"),
            (33.59, 130.4, "Fukuoka"),
            (-33.87, 151.21, "Sydney"),
            (-36.85, 174.76, "Auckland"),
            (-9.44, 147.18, "Port Moresby"),
            (-9.43, 159.95, "Honiara"),
            (19.08, 72.88, "Mumbai"),
            (28.61, 77.21, "Delhi"),
            (34.15, 77.58, "Leh"),
            (23.81, 90.41, "Dhaka"),
            (22.35, 91.8, "Chittagong"),
            (6.93, 79.86, "Colombo"),
            (4.17, 73.51, "Malé"),
            (11.62, 92.73, "Port Blair"),
            (27.7, 85.32, "Kathmandu"),
            (27.47, 89.64, "Thimphu"),
            (24.86, 67.0, "Karachi"),
            (34.0, 71.57, "Peshawar"),
            (33.69, 73.06, "Islamabad"),
            (30.18, 66.98, "Quetta"),
            (1.35, 103.82, "Singapore"),
            (3.139, 101.687, "Kuala Lumpur"),
            (-6.2, 106.85, "Jakarta"),
            (13.76, 100.5, "Bangkok"),
            (18.79, 98.98, "Chiang Mai"),
            (18.78, 100.78, "Nan"),
            (17.88, 102.74, "Nong Khai"),
            (16.71, 98.57, "Mae Sot"),
            (7.0, 100.47, "Hat Yai"),
            (22.32, 114.17, "Hong Kong"),
            (22.19, 113.54, "Macau"),
            (-26.2, 28.05, "Johannesburg"),
            (-22.56, 17.08, "Windhoek"),
            (-15.4, 28.3, "Lusaka"),
            (-12.96, 28.64, "Ndola"),
            (-11.2, 28.88, "Mansa"),
            (-13.96, 33.79, "Lilongwe"),
            (-25.97, 32.57, "Maputo"),
            (-17.83, 31.05, "Harare"),
            (-6.79, 39.21, "Dar es Salaam"),
            (-1.29, 36.82, "Nairobi"),
            (-4.04, 39.67, "Mombasa"),
            (0.35, 32.58, "Kampala"),
            (3.02, 30.91, "Arua"),
            (-1.25, 29.99, "Kabale"),
            (6.8, -58.16, "Georgetown"),
            (5.85, -55.2, "Paramaribo"),
            (17.97, -76.79, "Kingston"),
            (10.65, -61.5, "Port of Spain"),
            (25.05, -77.35, "Nassau"),
            (13.1, -59.6, "Bridgetown"),
            (18.34, -64.93, "Charlotte Amalie"),
            (32.29, -64.78, "Hamilton"),
            (35.9, 14.51, "Valletta"),
            (35.17, 33.36, "Nicosia"),
            (-20.16, 57.5, "Port Louis"),
            (-18.14, 178.44, "Suva"),
            (-13.83, -171.76, "Apia"),
            (-21.14, -175.2, "Nuku'alofa"),
        ];
        let right = [
            (59.33, 18.07, "Stockholm"),
            (37.62, -122.38, "San Francisco"),
            (25.77, -80.19, "Miami"),
            (50.73, 1.61, "Boulogne"),
            (50.95, 1.86, "Calais"),
            (51.03, 2.37, "Dunkirk"),
            (49.64, -1.62, "Cherbourg"),
            (48.86, 2.35, "Paris"),
            (35.1, 129.04, "Busan"),
            (37.57, 126.98, "Seoul"),
            (14.6, 120.98, "Manila"),
            (16.8, 96.15, "Yangon"),
            (21.98, 96.08, "Mandalay"),
            (20.15, 92.9, "Sittwe"),
            (21.03, 105.85, "Hanoi"),
            (17.97, 102.61, "Vientiane"),
            (11.56, 104.92, "Phnom Penh"),
            (13.36, 103.86, "Siem Reap"),
            (39.9, 116.4, "Beijing"),
            (22.54, 114.06, "Shenzhen"),
            (22.27, 113.57, "Zhuhai"),
            (29.65, 91.1, "Lhasa"),
            (29.27, 88.88, "Shigatse"),
            (34.53, 69.17, "Kabul"),
            (31.6, 65.7, "Kandahar"),
            (29.5, 60.86, "Zahedan"),
            (25.29, 60.64, "Chabahar"),
            (23.59, 58.41, "Muscat"),
            (-8.84, 13.23, "Luanda"),
            (-11.66, 27.48, "Lubumbashi"),
            (-1.95, 30.06, "Kigali"),
            (-3.38, 29.36, "Bujumbura"),
            (-1.68, 29.22, "Goma"),
            (1.56, 30.25, "Bunia"),
            (4.85, 31.58, "Juba"),
            (4.88, 38.08, "Yabelo"),
            (9.0, 38.75, "Addis Ababa"),
            (2.05, 45.32, "Mogadishu"),
            (-18.88, 47.5, "Antananarivo"),
            (-11.7, 43.26, "Moroni"),
            (2.82, -60.67, "Boa Vista"),
            (4.6, -61.13, "Santa Elena de Uairén"),
            (4.92, -52.31, "Cayenne"),
            (10.5, -66.9, "Caracas"),
            (23.11, -82.37, "Havana"),
            (22.5, -78.4, "Cayo Coco"),
            (18.49, -69.9, "Santo Domingo"),
            (18.47, -66.1, "San Juan"),
            (16.24, -61.53, "Pointe-à-Pitre"),
            (14.6, -61.07, "Fort-de-France"),
            (18.07, -63.08, "Marigot"),
            (12.11, -68.93, "Willemstad"),
            (-23.55, -46.63, "São Paulo"),
            (40.71, -74.0, "New York"),
            (43.11, 131.89, "Vladivostok"),
            (-22.27, 166.45, "Nouméa"),
            (-17.73, 168.32, "Port Vila"),
            (-14.28, -170.7, "Pago Pago"),
            (37.5, 15.09, "Catania"),
        ];
        for (lat, lon, name) in left {
            assert!(drives_left(lat, lon), "{name} keeps left");
        }
        for (lat, lon, name) in right {
            assert!(!drives_left(lat, lon), "{name} keeps right");
        }
    }

    /// The clock's hour: Madrid at 22:00 summer time is 22, not the sun's 19:45; Stockholm, San
    /// Francisco and New York by their clocks summer and winter; Kashgar and Lhasa on Beijing's;
    /// Buenos Aires on its own; Kabul, Delhi by the sun (within an hour).
    #[test]
    fn the_clock_s_hour() {
        let utc = |y: i64, m: i64, d: i64, h: f64| (days_from_civil(y, m, d) as f64 * 24.0 + h) * 3_600_000.0;
        let near = |got: f64, want: f64, slack: f64, name: &str| {
            let d = (got - want + 12.0).rem_euclid(24.0) - 12.0;
            assert!(d.abs() <= slack, "{name}: {got:.2} for {want}");
        };
        near(local_hour(utc(2026, 7, 1, 20.0), 40.42, -3.70), 22.0, 0.01, "Madrid in July");
        near(local_hour(utc(2026, 12, 1, 21.0), 40.42, -3.70), 22.0, 0.01, "Madrid in December");
        near(local_hour(utc(2026, 7, 1, 20.0), 48.86, 2.35), 22.0, 0.01, "Paris in July");
        near(local_hour(utc(2026, 7, 1, 21.0), 51.5, -0.12), 22.0, 0.05, "London in July");
        near(local_hour(utc(2026, 12, 20, 21.0), 59.33, 18.07), 22.0, 0.25, "Stockholm in December");
        near(local_hour(utc(2026, 6, 21, 20.0), 59.33, 18.07), 22.0, 0.25, "Stockholm in June");
        near(local_hour(utc(2026, 6, 21, 20.0), 37.62, -122.38), 13.0, 0.2, "San Francisco in June");
        near(local_hour(utc(2026, 12, 21, 6.0), 37.62, -122.38), 22.0, 0.2, "San Francisco in December");
        near(local_hour(utc(2026, 7, 1, 2.0), 40.71, -74.0), 22.0, 0.1, "New York in July");
        near(local_hour(utc(2026, 7, 1, 14.0), 39.47, 75.99), 22.0, 0.01, "Kashgar");
        near(local_hour(utc(2026, 7, 1, 14.0), 29.65, 91.1), 22.0, 0.01, "Lhasa");
        near(local_hour(utc(2026, 7, 1, 1.0), -34.6, -58.38), 22.0, 0.01, "Buenos Aires");
        near(local_hour(utc(2026, 7, 1, 16.5), 28.61, 77.21), 22.0, 0.4, "Delhi");
        near(local_hour(utc(2026, 7, 1, 17.5), 34.53, 69.17), 22.0, 0.4, "Kabul");
        near(local_hour(utc(2026, 7, 1, 21.0), 36.75, 3.06), 22.0, 0.01, "Algiers, no summer time");
        // (the changes: Europe's on the last Sundays of March and October, the United States' on
        // the second Sunday of March and the first of November)
        assert_eq!(sunday(2026, 3, -1), days_from_civil(2026, 3, 29));
        assert_eq!(sunday(2026, 10, -1), days_from_civil(2026, 10, 25));
        assert_eq!(sunday(2026, 3, 2), days_from_civil(2026, 3, 8));
        assert_eq!(sunday(2026, 11, 1), days_from_civil(2026, 11, 1));
        assert_eq!(year_of(days_from_civil(2026, 12, 31)), 2026);
        assert_eq!(year_of(days_from_civil(2027, 1, 1)), 2027);
        assert_eq!(year_of(days_from_civil(2028, 2, 29)), 2028);
    }
}
