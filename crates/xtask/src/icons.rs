//! Checks of the Lucide icons in `assets/icons/lucide`: one SVG for each icon of doc 06 §26 and no
//! other, that each parses and draws with resvg, and that the root's `stroke-width="2"` is the only one
//! in the file (`ui::icons` puts the width of the use in its place), beside Lucide's licence.

use std::fs;
use std::path::{Path, PathBuf};

/// The icons of doc 06 §26, in its order: the component name the UI imports from
/// `@lucide/svelte` and the file stem of that component in `dist/icons` (also the vendored SVG's
/// stem). `PlaneLanding` appears twice in doc 06 §26 and once here.
pub const ICONS: [(&str, &str); 37] = [
    ("Radar", "radar"),
    ("Funnel", "funnel"),
    ("RefreshCw", "refresh-cw"),
    ("TriangleAlert", "triangle-alert"),
    ("Plane", "plane"),
    ("TrainFront", "train-front"),
    ("Ship", "ship"),
    ("Eye", "eye"),
    ("Search", "search"),
    ("LoaderCircle", "loader-circle"),
    ("X", "x"),
    ("MapPin", "map-pin"),
    ("House", "house"),
    ("Signpost", "signpost"),
    ("Landmark", "landmark"),
    ("PlaneLanding", "plane-landing"),
    ("Building", "building"),
    ("Mailbox", "mailbox"),
    ("Map", "map"),
    ("Flag", "flag"),
    ("ArrowLeft", "arrow-left"),
    ("ChevronLeft", "chevron-left"),
    ("ChevronRight", "chevron-right"),
    ("ExternalLink", "external-link"),
    ("LocateFixed", "locate-fixed"),
    ("LockKeyhole", "lock-keyhole"),
    ("PlaneTakeoff", "plane-takeoff"),
    ("ArrowRight", "arrow-right"),
    ("Check", "check"),
    ("Layers", "layers"),
    ("Settings", "settings"),
    ("KeyRound", "key-round"),
    ("Keyboard", "keyboard"),
    ("Plus", "plus"),
    ("Minus", "minus"),
    ("Rotate3d", "rotate-3d"),
    ("Navigation2", "navigation-2"),
];

/// The licence file written next to the icons.
pub const LICENSE: &str = "LICENSE";

/// The repository root: `crates/xtask` is two levels below it.
fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.ancestors().nth(2).unwrap_or(manifest).to_path_buf()
}

fn out_dir() -> PathBuf {
    repo_root().join("assets/icons/lucide")
}

/// The vendored file name of an icon, e.g. `refresh-cw.svg`.
pub fn svg_name(file: &str) -> String {
    format!("{file}.svg")
}

fn parse(svg: &str) -> Result<resvg::usvg::Tree, String> {
    resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The icon names of doc 06 §26: every backticked name in the first column of its table.
    fn doc_06_icons() -> BTreeSet<String> {
        let doc = fs::read_to_string(repo_root().join("docs/port/06-ui-spec.md")).unwrap();
        let start = doc.find("\n## 26. Icon inventory").expect("doc 06 has §26");
        let section = &doc[start + 1..];
        let section = &section[..section[1..].find("\n## ").map_or(section.len(), |end| end + 1)];
        let mut names = BTreeSet::new();
        for row in section.lines().filter(|l| l.starts_with("| `")) {
            let first = row.split('|').nth(1).unwrap();
            names.extend(first.split('`').skip(1).step_by(2).map(str::to_string));
        }
        names
    }

    fn vendored(name: &str) -> String {
        let path = out_dir().join(name);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    #[test]
    fn icons_are_the_icons_of_doc_06() {
        let doc: BTreeSet<String> = doc_06_icons();
        let ours: BTreeSet<String> = ICONS.iter().map(|(c, _)| c.to_string()).collect();
        assert_eq!(ours.len(), ICONS.len(), "an icon is listed twice");
        assert_eq!(doc.len(), 37);
        assert_eq!(ours, doc);
    }

    #[test]
    fn every_icon_of_doc_06_has_a_file() {
        for name in doc_06_icons() {
            let (_, file) = ICONS.iter().find(|(c, _)| *c == name).unwrap();
            let path = out_dir().join(svg_name(file));
            assert!(path.is_file(), "{name}: {} is missing", path.display());
        }
        assert!(vendored(LICENSE).starts_with("ISC License"));
    }

    #[test]
    fn every_vendored_icon_parses_with_resvg() {
        for (component, file) in ICONS {
            let svg = vendored(&svg_name(file));
            let tree = parse(&svg).unwrap_or_else(|e| panic!("{component}: {e}"));
            assert_eq!(tree.size(), resvg::usvg::Size::from_wh(24.0, 24.0).unwrap(), "{component}");
            assert!(tree.root().has_children(), "{component} is empty");
            // U2 swaps the stroke width with one replacement.
            assert_eq!(svg.matches("stroke-width=").count(), 1, "{component}");
            assert_eq!(svg.matches("stroke-width=\"2\"").count(), 1, "{component}");
            // And it draws: ink inside the 24×24 box at 1.75 px.
            let thin = svg.replace("stroke-width=\"2\"", "stroke-width=\"1.75\"");
            let tree = parse(&thin).unwrap();
            let mut pixmap = resvg::tiny_skia::Pixmap::new(24, 24).unwrap();
            resvg::render(&tree, resvg::tiny_skia::Transform::identity(), &mut pixmap.as_mut());
            let ink = pixmap.pixels().iter().filter(|p| p.alpha() > 0).count();
            assert!(ink > 10, "{component} draws {ink} pixels");
        }
    }

    #[test]
    fn the_folder_holds_only_the_icons() {
        let mut svgs: Vec<String> = fs::read_dir(out_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".svg"))
            .collect();
        svgs.sort();
        let mut expected: Vec<String> = ICONS.iter().map(|(_, f)| svg_name(f)).collect();
        expected.sort();
        assert_eq!(svgs, expected);
    }
}
