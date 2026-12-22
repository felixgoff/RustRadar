use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use super::bridges::{CAB_Z_M, DOOR_BACK_M, FUSELAGE_HALF_M, ROOT_Z_M};
use super::*;

/// `[lon, lat]` of a point `x` metres east and `y` north of a place in Stockholm's latitude.
fn at(x: f64, y: f64) -> [f64; 2] {
    Local::new([18.0, 59.65]).from(DVec2::new(x, y))
}

fn feature(kind: Kind, pts: &[(f64, f64)], area: bool) -> AirportFeature {
    AirportFeature { kind, r#ref: None, height_m: None, levels: None, points: pts.iter().map(|&(x, y)| at(x, y)).collect(), area, holes: Vec::new() }
}

fn rect(kind: Kind, x0: f64, y0: f64, x1: f64, y1: f64) -> AirportFeature {
    feature(kind, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], true)
}

/// A pier along y = 0..40 with six stands south of it, 60 m apart, drawn from the lead-in (70 m
/// out) to the stop (15 m off the wall), a gate on the wall at each, an apron in front.
fn pier() -> Vec<AirportFeature> {
    let mut f = vec![rect(Kind::Terminal, 0.0, 0.0, 400.0, 40.0), rect(Kind::Apron, -50.0, -150.0, 450.0, 0.0)];
    for i in 0..6 {
        let x = 40.0 + 60.0 * f64::from(i);
        f.push(feature(Kind::Stand, &[(x, -70.0), (x, -15.0)], false));
        f.push(feature(Kind::Gate, &[(x, 0.0)], false));
    }
    f
}

fn bundle(code: &str) -> Vec<AirportFeature> {
    let path = format!("{}/tests/data/airport_osm/{code}.json", env!("CARGO_MANIFEST_DIR"));
    rustradar_core::airport_osm::parse(&std::fs::read_to_string(path).expect("fixture")).expect("parsed")
}

/// The models' vertices in the test's local metres (east, north of `at(0, 0)`).
fn places(m: &AirportModels) -> Vec<DVec2> {
    let local = Local::new([18.0, 59.65]);
    m.vertices.iter().map(|v| local.to(m.lon_lat([v.position[0], v.position[1]]))).collect()
}

fn of_kind(m: &AirportModels, kind: u8) -> Vec<(usize, &ModelVertex)> {
    m.vertices.iter().enumerate().filter(|(_, v)| v.material[0] == kind).collect()
}

#[test]
fn heights_come_from_the_map_else_from_the_shape() {
    // mapped height; levels; a pier (40 m wide) and a hall (120 m wide) with neither
    assert_eq!(terminal_height(Some(25.0), Some(4.0), 10_000.0, 1000.0), (25.0, (25.0 - PARAPET_M) / 4.0));
    let (h, storey) = terminal_height(None, Some(3.0), 10_000.0, 1000.0);
    assert_eq!(h, 3.0 * TERMINAL_STOREY_M + PARAPET_M);
    assert!((storey - TERMINAL_STOREY_M).abs() < 1e-9);
    assert_eq!(terminal_height(None, None, 400.0 * 40.0, 880.0).0, PIER_HEIGHT_M);
    assert_eq!(terminal_height(None, None, 400.0 * 120.0, 1040.0).0, HALL_HEIGHT_M);
    // a mapped height out of reason is not taken; nor a storey out of its range
    assert_eq!(terminal_height(Some(400.0), None, 400.0 * 120.0, 1040.0).0, HALL_HEIGHT_M);
    assert_eq!(terminal_height(Some(40.0), Some(2.0), 1e4, 1e3).1, STOREY_RANGE_M[1]);
    // hangars by their area, car parks by their levels, towers by their footprint
    assert_eq!(hangar_height(None, 100.0 * 100.0), 18.0);
    assert_eq!(hangar_height(None, 30.0 * 30.0), HANGAR_HEIGHT_M[0]);
    assert_eq!(hangar_height(Some(40.0), 1.0), 40.0);
    assert_eq!(deck_levels(Some(20.0), Some(6.0)), 6.0);
    assert_eq!(deck_levels(Some(13.0), None), 4.0);
    assert_eq!(deck_levels(None, None), DECK_LEVELS);
    assert_eq!(tower_height(Some(67.36), Some(8.0)), 67.36);
    assert_eq!(tower_height(None, Some(11.4)), 6.0 * 11.4);
    assert_eq!(tower_height(None, None), TOWER_POINT_HEIGHT_M);
}

#[test]
fn a_pier_is_glazed_roofed_and_bridged_at_its_contact_stands() {
    let m = build(&pier());
    assert_eq!((m.counts.terminals, m.counts.bridges_mapped, m.counts.bridges_made), (1, 0, 6), "{:?}", m.counts);
    assert!(m.vertices.iter().all(|v| v.position.iter().chain(&v.normal).all(|x| x.is_finite())));
    assert!(m.vertices.iter().all(|v| (glam::Vec3::from_array(v.normal).length() - 1.0).abs() < 1e-3), "unit normals");
    assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()) && m.indices.len().is_multiple_of(3));
    let p = places(&m);
    // the glass walls on the outline, PIER_HEIGHT_M high; the roof under their top
    let glass = of_kind(&m, GLASS);
    assert!(!glass.is_empty());
    assert!(glass.iter().all(|&(i, v)| {
        let q = p[i];
        let on_outline = q.x.abs() < 0.05 || (q.x - 400.0).abs() < 0.05 || q.y.abs() < 0.05 || (q.y - 40.0).abs() < 0.05;
        on_outline && v.extent[0] == PIER_HEIGHT_M as f32
    }));
    assert!(of_kind(&m, ROOF).iter().all(|(_, v)| v.position[2] == (PIER_HEIGHT_M - PARAPET_M) as f32 && v.normal == [0.0, 0.0, 1.0]));
    // its plant on the roof, inside the outline, clear of its edge
    let plant = of_kind(&m, PLANT);
    assert!(!plant.is_empty());
    assert!(plant.iter().all(|&(i, v)| {
        let q = p[i];
        q.x > 2.0 && q.x < 398.0 && q.y > 2.0 && q.y < 38.0 && v.position[2] >= (PIER_HEIGHT_M - PARAPET_M) as f32
    }));
    // each stand's bridge: its cab at the forward left door, the rotunda out from the wall
    let cabs: Vec<DVec2> = (0..6).map(|i| DVec2::new(40.0 + 60.0 * f64::from(i), -15.0 - DOOR_BACK_M) + DVec2::new(-1.0, 0.0) * 0.0).collect();
    let bridge = of_kind(&m, BRIDGE);
    for (k, stop) in cabs.iter().enumerate() {
        // (the nose points north: its left is west)
        let door = *stop;
        let cab = door + DVec2::new(-(FUSELAGE_HALF_M + 1.5), 0.0);
        let near: Vec<&(usize, &ModelVertex)> = bridge.iter().filter(|(i, _)| p[*i].distance(cab) < 2.5).collect();
        assert!(!near.is_empty(), "a cab by stand {k}'s door");
        assert!(near.iter().all(|(_, v)| v.position[2] >= (CAB_Z_M - 0.4) as f32), "on its sill");
        // nothing of the bridges inside the terminal but the fixed link's end at the wall
        assert!(bridge.iter().all(|(i, _)| p[*i].y < 0.05));
    }
    // the tunnel floors slope down from the terminal to the cab
    let floor_at = |y: f64| bridge.iter().filter(|(i, v)| (p[*i].y - y).abs() < 1.0 && v.normal[2] < -0.5).map(|(_, v)| v.position[2]).fold(f32::NAN, f32::max);
    assert!(floor_at(-6.0) > floor_at(-14.0), "{} {}", floor_at(-6.0), floor_at(-14.0));
    assert!(floor_at(-6.0) <= ROOT_Z_M as f32 + 0.1);
    // masts' poles where the floodlights stand
    assert_eq!(m.counts.masts, crate::apron_lights::masts(&pier()).len());
    assert!(m.counts.masts > 0);
}

#[test]
fn no_bridge_is_made_where_one_is_mapped_or_the_stand_is_remote() {
    let mut f = pier();
    // a mapped bridge at the first stand: the others are still made
    f.push(feature(Kind::JetBridge, &[(30.0, 0.0), (35.0, -18.0)], false));
    let m = build(&f);
    assert_eq!((m.counts.bridges_mapped, m.counts.bridges_made), (1, 5));
    // a remote stand far out on the apron, nose to the terminal: none
    let mut f = vec![rect(Kind::Terminal, 0.0, 0.0, 400.0, 40.0), rect(Kind::Apron, -50.0, -300.0, 450.0, 0.0)];
    f.push(feature(Kind::Stand, &[(100.0, -250.0), (100.0, -120.0)], false));
    // a stand by a hangar, no terminal near: none either
    f.push(rect(Kind::Hangar, 1000.0, 0.0, 1100.0, 60.0));
    f.push(feature(Kind::Stand, &[(1050.0, -70.0), (1050.0, -20.0)], false));
    let m = build(&f);
    assert_eq!(m.counts.bridges_made, 0);
}

#[test]
fn a_mapped_bridge_has_its_rotunda_at_the_terminal_whichever_way_it_is_drawn() {
    for reversed in [false, true] {
        let mut pts = vec![(100.0, 0.0), (100.0, -25.0)];
        if reversed {
            pts.reverse();
        }
        let f = vec![rect(Kind::Terminal, 0.0, 0.0, 400.0, 40.0), feature(Kind::JetBridge, &pts, false)];
        let m = build(&f);
        let p = places(&m);
        // the rotunda's column (concrete) stands out from the wall, the cab at the far end
        let column: Vec<DVec2> = of_kind(&m, CONCRETE).iter().map(|(i, _)| p[*i]).collect();
        assert!(!column.is_empty() && column.iter().all(|q| q.y < -2.0 && q.y > -8.0), "{reversed}: {column:?}");
        let dark: Vec<DVec2> = of_kind(&m, DARK).iter().filter(|(_, v)| v.position[2] > 3.0).map(|(i, _)| p[*i]).collect();
        assert!(dark.iter().any(|q| q.y < -25.0), "the bellows past the cab");
    }
}

#[test]
fn a_rectangular_hangar_has_a_barrel_roof_and_its_door_faces_the_apron() {
    for (apron_south, door_normal) in [(true, -1.0f32), (false, 1.0)] {
        let apron = if apron_south { rect(Kind::Apron, -100.0, -200.0, 200.0, 0.0) } else { rect(Kind::Apron, -100.0, 60.0, 200.0, 260.0) };
        let m = build(&[rect(Kind::Hangar, 0.0, 0.0, 100.0, 60.0), apron]);
        assert_eq!(m.counts.hangars, 1);
        let h = hangar_height(None, 6000.0) as f32;
        let door = of_kind(&m, DOOR);
        assert!(!door.is_empty());
        assert!(door.iter().all(|(_, v)| v.normal[1] == door_normal), "{apron_south}");
        // the roof rises to the hangar's height along the middle of its span (y = 30)
        let roof = of_kind(&m, HANGAR_ROOF);
        let top = roof.iter().map(|(_, v)| v.position[2]).fold(0.0, f32::max);
        assert!((top - h).abs() < 1e-3, "{top} {h}");
        let p = places(&m);
        assert!(roof.iter().filter(|(_, v)| v.position[2] == top).all(|(i, _)| (p[*i].y - 30.0).abs() < 0.5));
        let eave = roof.iter().map(|(_, v)| v.position[2]).fold(f32::INFINITY, f32::min);
        assert!(eave < top - 1.0 && eave >= 6.0);
    }
}

#[test]
fn car_parks_have_their_decks_cars_and_lamps() {
    let mut f = rect(Kind::ParkingDeck, 0.0, 0.0, 120.0, 60.0);
    f.levels = Some(5.0);
    let m = build(&[f]);
    let top = (5.0 * DECK_STOREY_M) as f32;
    assert!(of_kind(&m, DECK_TOP).iter().all(|(_, v)| v.position[2] == top));
    assert!(of_kind(&m, DECK).iter().map(|(_, v)| v.position[2]).fold(0.0, f32::max) == top + PARAPET_M as f32);
    let cars = of_kind(&m, CAR);
    // about half the bays taken: two rows a side of each aisle, 16.5 m a module, 2.6 m a bay
    let bodies = cars.len() / 40;
    assert!((60..=180).contains(&bodies), "{bodies}");
    assert!(cars.iter().all(|(_, v)| v.position[2] >= top && v.position[2] <= top + 1.5));
    assert!(!m.lights.is_empty() && m.lights.iter().all(|l| !l.always && l.height_m > f64::from(top)));
}

#[test]
fn a_tower_point_by_a_tower_area_is_the_same_tower() {
    let ring: Vec<(f64, f64)> = (0..=12).map(|k| (12.0 * (f64::from(k) * std::f64::consts::FRAC_PI_6).cos(), 12.0 * (f64::from(k) * std::f64::consts::FRAC_PI_6).sin())).collect();
    let area = feature(Kind::Tower, &ring, true);
    let point = feature(Kind::Tower, &[(3.0, 2.0)], false);
    let m = build(&[area.clone(), point.clone()]);
    assert_eq!(m.counts.towers, 1);
    // its cab glass high up, its flashing red light on top
    let r = (std::f64::consts::PI * 144.0 * 0.989 / std::f64::consts::PI).sqrt();
    let h = tower_height(None, Some(r));
    assert!(of_kind(&m, CAB_GLASS).iter().all(|(_, v)| f64::from(v.position[2]) > h - 8.0));
    assert!(m.lights.iter().any(|l| l.flash[0] > 0.0 && l.always && l.height_m > h));
    // the tile buildings round it left out a little beyond its area (an older or offset copy of
    // the tower in the tiles), not far beyond
    assert!(m.masks[0].covers(at(12.0 + TOWER_CLEAR_M - 1.0, 0.0)));
    assert!(!m.masks[0].covers(at(12.0 + TOWER_CLEAR_M + 5.0, 0.0)));
    // a point alone is a tower of its own, its footprint left out
    let m = build(&[point]);
    assert_eq!(m.counts.towers, 1);
    assert!(m.masks[0].covers(at(3.0, 2.0)) && m.masks[0].covers(at(3.0 + TOWER_POINT_RADIUS_M, 2.0)));
    assert!(!m.masks[0].covers(at(3.0 + TOWER_POINT_RADIUS_M + 5.0, 2.0)));
}

#[test]
fn the_mask_covers_the_footprints_and_their_outlines_only() {
    let m = build(&pier());
    assert_eq!(m.masks.len(), 1);
    let mask = &m.masks[0];
    assert_eq!(mask.texels.len(), (MASK_TEXELS * MASK_TEXELS) as usize);
    // inside, on the outline (a tile building's wall), just outside it within the grown edge
    for (x, y) in [(200.0, 20.0), (0.0, 20.0), (400.0, 0.0), (150.0, 40.0), (-1.5, 20.0), (200.0, 41.5)] {
        assert!(mask.covers(at(x, y)), "({x}, {y})");
    }
    // the apron, a stand, a bridge's cab: not
    for (x, y) in [(200.0, -6.0), (200.0, 46.0), (-6.0, 20.0), (40.0, -30.0)] {
        assert!(!mask.covers(at(x, y)), "({x}, {y})");
    }
}

#[test]
fn far_apart_buildings_have_masks_of_their_own_and_at_most_four() {
    let f: Vec<AirportFeature> = (0..6).map(|k| rect(Kind::Hangar, 3000.0 * f64::from(k), 0.0, 3000.0 * f64::from(k) + 50.0, 40.0)).collect();
    let m = build(&f);
    assert_eq!(m.masks.len(), MAX_MASKS);
    for k in 0..6 {
        assert!(m.masks.iter().any(|mask| mask.covers(at(3000.0 * f64::from(k) + 25.0, 20.0))), "hangar {k}");
    }
    let near: Vec<AirportFeature> = (0..3).map(|k| rect(Kind::Hangar, 300.0 * f64::from(k), 0.0, 300.0 * f64::from(k) + 50.0, 40.0)).collect();
    assert_eq!(build(&near).masks.len(), 1);
}

#[test]
fn the_same_features_in_another_order_make_the_same_masks() {
    let mut f = pier();
    let a = build(&f);
    f.reverse();
    let b = build(&f);
    assert_eq!(a.masks, b.masks);
    assert_eq!(a.origin, b.origin);
    assert_eq!((a.vertices.len(), a.counts), (b.vertices.len(), b.counts));
}

#[test]
fn san_francisco_and_arlanda_are_modelled() {
    let sfo = build(&bundle("KSFO"));
    let c = sfo.counts;
    eprintln!("KSFO {c:?} {} vertices {} triangles", sfo.vertices.len(), sfo.indices.len() / 3);
    // (every terminal, hangar, car park and the tower mapped; the 133 mapped bridges, a few made)
    assert_eq!((c.terminals, c.hangars, c.decks, c.towers), (10, 4, 10, 1), "{c:?}");
    assert_eq!(c.bridges_mapped, 133);
    assert!(c.bridges_made <= 20, "{c:?}");
    assert!(c.masts >= 70);
    let essa = build(&bundle("ESSA"));
    let c = essa.counts;
    eprintln!("ESSA {c:?} {} vertices {} triangles", essa.vertices.len(), essa.indices.len() / 3);
    assert_eq!((c.terminals, c.hangars, c.towers), (11, 7, 1), "{c:?}");
    // Arlanda maps no bridges: they are made at its piers' contact stands
    assert_eq!(c.bridges_mapped, 0);
    assert!((25..=90).contains(&c.bridges_made), "{c:?}");
    for m in [&sfo, &essa] {
        assert!(!m.masks.is_empty() && m.masks.len() <= MAX_MASKS);
        assert!(m.vertices.len() < 600_000, "{}", m.vertices.len());
        assert!(m.vertices.iter().all(|v| v.position.iter().all(|x| x.is_finite())));
    }
    // SFO's tower (37.6158, -122.3838) stands in a mask, 67 m high
    assert!(sfo.masks.iter().any(|mask| mask.covers([-122.38376, 37.61584])));
    assert!(sfo.lights.iter().any(|l| l.flash[0] > 0.0 && l.height_m > 67.0));
}
