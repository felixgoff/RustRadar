//! Taxiway signs from X-Plane's apt.dat ([`Kind::Sign`]): a low box on two feet, its text letter by
//! letter on its front and its back in panels of their kind's colours, each letter's drawn by
//! `airport_model.wgsl` ([`super::SIGN`]).
//!
//! The text (apt.dat 12.00, "Sign Text Definition") is letters and, in braces, instructions with
//! commas between: `@L`, `@Y`, `@R`, `@B` the colours from there on, `@@` the back from there on,
//! `^l`, `^ru`, … an arrow, a word (`no-entry`) a symbol.

use glam::{DVec2, DVec3};
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use super::mesh::Mesh;
use super::{DARK, Material, SIGN};
use crate::apron_lights::Local;

/// The letters, as `airport_model.wgsl`'s `SIGN_GLYPHS` has them (the first an empty panel).
pub const GLYPHS: &str = " 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-/.|←→↑↓↖↗↙↘⊖";

/// The panels' colours ([`super::ModelVertex::material`]'s third byte): where you are (yellow on
/// black), the ways on (black on yellow), a runway's (white on red), the runway left (white on
/// black).
pub const LOCATION: u8 = 0;
pub const DIRECTION: u8 = 1;
pub const MANDATORY: u8 = 2;
pub const DISTANCE: u8 = 3;

/// A letter's panel is this share of its height wide; a stroke's (`|`, `-`, `.`) this.
const PANEL_WIDE: f64 = 0.62;
const PANEL_NARROW: f64 = 0.4;
/// The box's half depth, and its foot's height as a share of its face's, metres.
const HALF_DEPTH_M: f64 = 0.12;
const FOOT: f64 = 0.4;
/// Signs are drawn this much larger than they are: a real one is hardly a pixel high from where an
/// airport is looked at.
const LARGER: f64 = 1.6;
/// The most letters a side has.
const MAX_LETTERS: usize = 40;

/// A panel: its glyph's place in [`GLYPHS`] and its colours.
pub type Panel = (u8, u8);

/// A sign's text as its front's and its back's panels, from the left.
pub fn read(text: &str) -> [Vec<Panel>; 2] {
    let mut sides = [Vec::new(), Vec::new()];
    let (mut side, mut colours) = (0, LOCATION);
    let glyph = |c: char| GLYPHS.chars().position(|g| g == c).map(|i| i as u8);
    let mut put = |side: usize, c: char, colours: u8| {
        if let Some(g) = glyph(c)
            && sides[side].len() < MAX_LETTERS
        {
            sides[side].push((g, colours));
        }
    };
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let Some(inside) = rest.strip_prefix('{') else {
            // (`_` and `*` stand for a space and a dot)
            put(side, match c { '_' => ' ', '*' => '.', c => c.to_ascii_uppercase() }, colours);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        let (words, after) = inside.split_once('}').unwrap_or((inside, ""));
        rest = after;
        for word in words.split(',') {
            match word {
                "@L" => colours = LOCATION,
                "@Y" => colours = DIRECTION,
                "@R" => colours = MANDATORY,
                "@B" => colours = DISTANCE,
                "@@" => side = 1,
                "^l" => put(side, '←', colours),
                "^r" => put(side, '→', colours),
                "^u" => put(side, '↑', colours),
                "^d" => put(side, '↓', colours),
                "^lu" => put(side, '↖', colours),
                "^ru" => put(side, '↗', colours),
                "^ld" => put(side, '↙', colours),
                "^rd" => put(side, '↘', colours),
                "no-entry" => put(side, '⊖', colours),
                // (the runway's own, by its number: `r1` to `r3` are the categories of its ILS)
                "r1" | "r2" | "r3" => word.chars().skip(1).chain("CAT".chars()).for_each(|c| put(side, c, colours)),
                // (a letter by itself in braces is that letter; the rest are not drawn)
                w if w.chars().count() == 1 => w.chars().for_each(|c| put(side, c, colours)),
                _ => {}
            }
        }
    }
    sides
}

fn wide((glyph, _): Panel) -> f64 {
    match GLYPHS.chars().nth(usize::from(glyph)) {
        Some(' ' | '|' | '-' | '.') => PANEL_NARROW,
        _ => PANEL_WIDE,
    }
}

/// The signs among `features`.
pub(super) fn build(mesh: &mut Mesh, local: &Local, features: &[AirportFeature]) {
    for f in features.iter().filter(|f| f.kind == Kind::Sign) {
        let (Some(text), [at, ahead, ..]) = (&f.r#ref, f.points.as_slice()) else { continue };
        let sides = read(text);
        let look = (local.to(*ahead) - local.to(*at)).normalize_or_zero();
        let face = LARGER * f.height_m.unwrap_or(0.76).clamp(0.3, 2.0);
        let width = sides.iter().map(|s| s.iter().map(|p| wide(*p)).sum::<f64>()).fold(0.0, f64::max) * face;
        if look == DVec2::ZERO || width <= 0.0 {
            continue;
        }
        let at = local.to(*at);
        let (z0, dark) = (FOOT * face, Material::new(DARK, 0));
        // (to the right of who reads the front)
        let right = -look.perp();
        mesh.cuboid(at, right, [0.5 * width + 0.05, HALF_DEPTH_M], z0 - 0.05, z0 + face + 0.05, true, dark);
        for foot in [-0.35, 0.35] {
            mesh.cuboid(at + right * (foot * width), right, [0.06, 0.06], 0.0, z0, false, dark);
        }
        for (panels, right) in sides.iter().zip([right, -right]) {
            let toward = -right.perp();
            let long = panels.iter().map(|p| wide(*p)).sum::<f64>() * face;
            let mut from = at + toward * (HALF_DEPTH_M + 0.02) - right * (0.5 * long);
            for &panel in panels {
                let w = wide(panel) * face;
                let to = from + right * w;
                let corners: [DVec3; 4] = [from.extend(z0), to.extend(z0), to.extend(z0 + face), from.extend(z0 + face)];
                let m = Material { flags: panel.1, ..Material::new(SIGN, panel.0) };
                mesh.quad(corners, toward.extend(0.0), [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], [w, face], m);
                from = to;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(side: &[Panel]) -> String {
        side.iter().map(|p| GLYPHS.chars().nth(p.0.into()).unwrap()).collect()
    }

    #[test]
    fn reads_both_sides_and_their_colours() {
        let [front, back] = read("{@Y,^l}Y{@R}30-12{^r,@@,@L}z{no-entry}{hazard}");
        assert_eq!((text(&front), text(&back)), ("←Y30-12→".into(), "Z⊖".into()));
        assert_eq!(front.iter().map(|p| p.1).collect::<Vec<_>>(), [1, 1, 2, 2, 2, 2, 2, 2]);
        assert_eq!(back[0].1, LOCATION);
        // (cut short, or nothing in it)
        assert_eq!(read("{@L}A{@Y").map(|s| text(&s)), ["A".to_owned(), String::new()]);
        assert_eq!(read("").map(|s| s.len()), [0, 0]);
    }

    /// The front faces who reads it, its letters from their left.
    #[test]
    fn the_front_faces_its_reader() {
        let sign = AirportFeature {
            kind: Kind::Sign,
            r#ref: Some("{@L}AB".into()),
            height_m: Some(0.76),
            levels: None,
            min_height_m: None,
            roof: None,
            roof_height_m: None,
            // (read looking north)
            points: vec![[13.0, 55.0], [13.0, 55.0001]],
            area: false,
            holes: Vec::new(),
        };
        let mut mesh = Mesh::default();
        build(&mut mesh, &Local::new([13.0, 55.0]), &[sign]);
        let letters: Vec<_> = mesh.vertices.iter().filter(|v| v.material[0] == SIGN).collect();
        assert_eq!(letters.len(), 8);
        assert!(letters.iter().all(|v| v.normal[1] < -0.99 && v.position[1] < 0.0));
        assert!(letters[0].position[0] < letters[4].position[0], "A is west of B");
    }
}
