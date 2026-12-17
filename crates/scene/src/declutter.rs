//! Label decluttering, one greedy pass per collision group: highest priority first, a label is
//! kept when its claimed rectangle meets no rectangle kept before it, so kept labels never overlap.
//! Between equal priorities the label already shown wins, then the one given first, so labels hold
//! still as the camera moves. Place labels (`crate::labels_map`) and aircraft labels
//! (`crate::aircraft_labels`) each keep a [`Group`]: shown or hidden at once, no fade.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// Where the aircraft labels' "crisp" curve starts to show a label: alpha ×
/// `smoothstep(CRISP_FROM, CRISP_TO, fade)` (G:795).
pub const CRISP_FROM: f64 = 0.3;
/// Where the crisp curve reaches full alpha.
pub const CRISP_TO: f64 = 0.65;
/// Place labels claim 1.3 × their own size, whatever the label size setting
/// (`LABEL_COLLISION_PROPS`, G:727).
pub const LABELS_TEST_SCALE: f64 = 1.3;
/// Below this fade deck throws the label's vertices out of clip space: it is not drawn at all,
/// so not pickable either (`collision_fade < 0.0001`, `collision-filter/shader-module.js`).
pub const DRAWN_MIN_FADE: f64 = 0.0001;
/// No background padding.
pub const NO_PADDING: [f64; 4] = [0.0; 4];

/// A rectangle on the screen in pixels, y growing downwards: `x0 <= x1`, `y0 <= y1`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub const fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Rect { x0, y0, x1, y1 }
    }

    /// From deck's `[x, y, width, height]` (the text layer's `getBoundingRect`, relative to the
    /// point the text is anchored at).
    pub fn from_xywh([x, y, w, h]: [f64; 4]) -> Self {
        Rect::new(x, y, x + w, y + h)
    }

    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }

    /// Whether the two share some area. Rectangles that only touch along an edge do not.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    /// The smallest rectangle holding both: a label of two lines claims both.
    pub fn union(&self, other: &Rect) -> Rect {
        Rect::new(self.x0.min(other.x0), self.y0.min(other.y0), self.x1.max(other.x1), self.y1.max(other.y1))
    }

    /// Finite, and not turned inside out. Only such a rectangle can be kept.
    pub fn is_valid(&self) -> bool {
        [self.x0, self.y0, self.x1, self.y1].iter().all(|v| v.is_finite()) && self.x0 <= self.x1 && self.y0 <= self.y1
    }
}

/// The rectangle a label claims in its collision group, as deck draws its footprint in the
/// collision pass (`text-background-layer-vertex.glsl`, `icon-layer-vertex.glsl`).
///
/// - `anchor`: the label's projected position, screen pixels.
/// - `offset`: deck's `getPixelOffset`, pixels; the size scale does not touch it.
/// - `text`: the text's box at size scale 1 (its `getSize` in pixels), relative to the point the
///   text is anchored at (E10's layout, deck's `getBoundingRect`).
/// - `scale`: the collision test's size scale (`collisionTestProps.sizeScale`):
///   [`LABELS_TEST_SCALE`] for place labels, the label size setting for aircraft labels.
/// - `padding`: `[left, top, right, bottom]` pixels round the scaled box (deck's
///   `backgroundPadding`); the size scale does not touch it either. [`NO_PADDING`] for a label
///   without a background.
pub fn claim(anchor: [f64; 2], offset: [f64; 2], text: Rect, scale: f64, padding: [f64; 4]) -> Rect {
    let [left, top, right, bottom] = padding;
    let x = anchor[0] + offset[0];
    let y = anchor[1] + offset[1];
    Rect::new(
        x + text.x0 * scale - left,
        y + text.y0 * scale - top,
        x + text.x1 * scale + right,
        y + text.y1 * scale + bottom,
    )
}

/// One label offered to a placement.
#[derive(Clone, Debug, PartialEq)]
pub struct Label<K = u64> {
    /// Stays the same while the same thing is labelled, so a label shown in one placement keeps
    /// its place in the next (a flight id, a place's key). Unique within one placement.
    pub id: K,
    /// Higher wins (deck's `getCollisionPriority`, -1000 to 1000).
    pub priority: f64,
    /// See [`claim`].
    pub claim: Rect,
}

/// One collision group: the labels its last placement kept.
#[derive(Clone, Debug)]
pub struct Group<K = u64> {
    shown: HashSet<K>,
}

impl<K> Default for Group<K> {
    fn default() -> Self {
        Group { shown: HashSet::new() }
    }
}

impl<K: Eq + Hash + Clone> Group<K> {
    /// The `"labels"` group: place names and airport codes.
    pub fn labels() -> Self {
        Self::default()
    }

    /// The `"aircraft-labels"` group: callsigns and height lines.
    pub fn aircraft_labels() -> Self {
        Self::default()
    }

    /// Places `labels`: whether each is kept, indexed like `labels`.
    ///
    /// Highest priority first (between equals: the label already shown, then the one given
    /// first), a label is kept when its claim overlaps no claim kept before it. A claim that is
    /// not [`Rect::is_valid`] is never kept and hides nothing. Labels missing from `labels` are
    /// forgotten: if one comes back, it is new again.
    pub fn place(&mut self, labels: &[Label<K>]) -> Vec<bool> {
        let was_shown: Vec<bool> = labels.iter().map(|l| self.shown.contains(&l.id)).collect();
        let mut order: Vec<usize> = (0..labels.len()).collect();
        // `+ 0.0` turns -0 into +0, which total_cmp would otherwise rank below it; the sort is
        // stable, so input order settles what is left
        order.sort_by(|&a, &b| {
            (labels[b].priority + 0.0)
                .total_cmp(&(labels[a].priority + 0.0))
                .then(was_shown[b].cmp(&was_shown[a]))
        });
        let mut kept = vec![false; labels.len()];
        let mut grid = Grid::default();
        for i in order {
            let claim = labels[i].claim;
            if claim.is_valid() && !grid.hits(&claim) {
                grid.insert(claim);
                kept[i] = true;
            }
        }
        self.shown = labels.iter().zip(&kept).filter(|(_, k)| **k).map(|(l, _)| l.id.clone()).collect();
        kept
    }
}

/// Side of a grid cell, pixels.
const CELL_PX: f64 = 64.0;
/// A claim spanning more cells than this goes on a list that every test checks instead.
const MAX_CELLS: i64 = 64;

/// The claims kept so far, bucketed by grid cell, so each test only meets its neighbours.
#[derive(Default)]
struct Grid {
    rects: Vec<Rect>,
    cells: HashMap<(i32, i32), Vec<u32>>,
    wide: Vec<u32>,
}

impl Grid {
    /// The cells `[x0, y0, x1, y1]` (inclusive) a valid rectangle touches, or `None` when there
    /// are more than [`MAX_CELLS`].
    fn span(r: &Rect) -> Option<[i32; 4]> {
        // `as` saturates, and the rectangle is finite
        let cell = |v: f64| (v / CELL_PX).floor() as i32;
        let [x0, y0, x1, y1] = [cell(r.x0), cell(r.y0), cell(r.x1), cell(r.y1)];
        let count = (x1 as i64 - x0 as i64 + 1) * (y1 as i64 - y0 as i64 + 1);
        (count <= MAX_CELLS).then_some([x0, y0, x1, y1])
    }

    fn hits(&self, r: &Rect) -> bool {
        let overlaps = |i: &u32| self.rects[*i as usize].overlaps(r);
        if self.wide.iter().any(overlaps) {
            return true;
        }
        match Grid::span(r) {
            Some([x0, y0, x1, y1]) => (x0..=x1).any(|x| {
                (y0..=y1).any(|y| self.cells.get(&(x, y)).is_some_and(|ids| ids.iter().any(overlaps)))
            }),
            None => self.rects.iter().any(|k| k.overlaps(r)),
        }
    }

    fn insert(&mut self, r: Rect) {
        let i = self.rects.len() as u32;
        self.rects.push(r);
        match Grid::span(&r) {
            Some([x0, y0, x1, y1]) => {
                for x in x0..=x1 {
                    for y in y0..=y1 {
                        self.cells.entry((x, y)).or_default().push(i);
                    }
                }
            }
            None => self.wide.push(i),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A label whose claim is the `w` × `h` box centred on `[x, y]`.
    fn label(id: u64, priority: f64, [x, y]: [f64; 2], [w, h]: [f64; 2]) -> Label {
        Label { id, priority, claim: Rect::new(x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0) }
    }

    #[test]
    fn the_higher_priority_wins_an_overlap() {
        let low = label(1, 100.0, [100.0, 100.0], [60.0, 14.0]);
        let high = label(2, 800.0, [130.0, 105.0], [60.0, 14.0]);
        // whichever order they come in
        for labels in [vec![low.clone(), high.clone()], vec![high.clone(), low.clone()]] {
            let mut group = Group::labels();
            let p = group.place(&labels);
            for (i, l) in labels.iter().enumerate() {
                assert_eq!(p[i], l.id == 2, "label {}", l.id);
            }
        }
        // a negative priority loses to zero, and the lowest of a chain is placed against what was
        // kept: 3 hides 4, and 5, which only 4 covered, stays
        let mut group = Group::labels();
        let chain = [
            label(5, -10.0, [200.0, 0.0], [60.0, 14.0]),
            label(4, 0.0, [150.0, 0.0], [60.0, 14.0]),
            label(3, 450.0, [100.0, 0.0], [60.0, 14.0]),
        ];
        assert_eq!(group.place(&chain), [true, false, true]);
        // the selected aircraft's label outranks any other
        let mut group = Group::aircraft_labels();
        let p = group.place(
            &[
                label(7, 450.0, [0.0, 0.0], [80.0, 30.0]),
                label(8, rustradar_core::labels::SELECTED_LABEL_PRIORITY, [10.0, 10.0], [80.0, 30.0]),
            ],
        );
        assert_eq!(p, [false, true]);
    }

    #[test]
    fn claim_scales_the_text_box_and_adds_the_offset_and_padding() {
        // a centred 40 × 12 px text (deck's getBoundingRect for middle / center) tested at 1.3
        let text = Rect::from_xywh([-20.0, -6.0, 40.0, 12.0]);
        assert_eq!((text.width(), text.height()), (40.0, 12.0));
        let r = claim([100.0, 50.0], [0.0, 0.0], text, LABELS_TEST_SCALE, NO_PADDING);
        let want = Rect::new(74.0, 42.2, 126.0, 57.8);
        for (got, want) in [(r.x0, want.x0), (r.y0, want.y0), (r.x1, want.x1), (r.y1, want.y1)] {
            assert!((got - want).abs() < 1e-12, "{r:?}");
        }
        // anchored at its start, moved right and up by the pixel offset, padded on every side;
        // neither the offset nor the padding grows with the scale
        let text = Rect::from_xywh([0.0, -5.5, 50.0, 11.0]);
        let r = claim([200.0, 300.0], [12.0, -6.0], text, 2.0, [70.0, 20.0, 4.0, 21.0]);
        assert_eq!(r, Rect::new(212.0 - 70.0, 294.0 - 11.0 - 20.0, 212.0 + 100.0 + 4.0, 294.0 + 11.0 + 21.0));
        // two lines claim both
        let height_line = claim([200.0, 300.0], [12.0, 6.0], Rect::from_xywh([0.0, -5.0, 30.0, 10.0]), 1.0, NO_PADDING);
        let name_line = claim([200.0, 300.0], [12.0, -6.0], Rect::from_xywh([0.0, -5.5, 50.0, 11.0]), 1.0, NO_PADDING);
        assert_eq!(name_line.union(&height_line), Rect::new(212.0, 288.5, 262.0, 311.0));
    }

    #[test]
    fn touching_boxes_do_not_collide() {
        let mut group = Group::labels();
        let p = group.place(
            &[
                Label { id: 1, priority: 2.0, claim: Rect::new(0.0, 0.0, 10.0, 10.0) },
                Label { id: 2, priority: 1.0, claim: Rect::new(10.0, 0.0, 20.0, 10.0) },
                Label { id: 3, priority: 1.0, claim: Rect::new(0.0, 10.0, 10.0, 20.0) },
                Label { id: 4, priority: 0.0, claim: Rect::new(9.999, 9.999, 10.001, 10.001) },
            ],
        );
        assert_eq!(p, [true, true, true, false]);
    }

    #[test]
    fn between_equal_priorities_the_label_already_shown_stays() {
        let mut group = Group::labels();
        let a = label(1, 500.0, [0.0, 0.0], [60.0, 14.0]);
        let b = label(2, 500.0, [30.0, 0.0], [60.0, 14.0]);
        // first come, first kept
        assert_eq!(group.place(&[a.clone(), b.clone()]), [true, false]);
        // b first now, but a holds its place, so it does not flicker
        assert_eq!(group.place(&[b.clone(), a.clone()]), [false, true]);
        // -0 and +0 tie too
        let mut group = Group::labels();
        let p = group.place(&[Label { priority: -0.0, ..a.clone() }, Label { priority: 0.0, ..b.clone() }]);
        assert_eq!(p, [true, false]);
        // a higher priority still beats a label already shown
        let p = group.place(&[Label { priority: -0.0, ..a }, Label { priority: 1.0, ..b }]);
        assert_eq!(p, [false, true]);
    }

    #[test]
    fn a_claim_that_is_not_valid_is_never_kept_and_hides_nothing() {
        let mut group = Group::labels();
        let p = group.place(
            &[
                Label { id: 1, priority: 900.0, claim: Rect::new(f64::NAN, 0.0, 10.0, 10.0) },
                Label { id: 2, priority: 800.0, claim: Rect::new(20.0, 0.0, -20.0, 10.0) },
                Label { id: 3, priority: 700.0, claim: Rect::new(0.0, 0.0, f64::INFINITY, 10.0) },
                Label { id: 4, priority: 600.0, claim: Rect::new(0.0, 0.0, 10.0, 10.0) },
            ],
        );
        assert_eq!(p, [false, false, false, true]);
        assert!(Rect::new(5.0, 5.0, 5.0, 5.0).is_valid());
        assert!(!Rect::new(0.0, 1.0, 0.0, 0.0).is_valid());
    }

    #[test]
    fn the_grid_agrees_with_testing_every_kept_label() {
        // a small xorshift, so the labels are the same on every run
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut labels = Vec::new();
        for id in 0..3000 {
            let x = next() * 2400.0 - 600.0;
            let y = next() * 1600.0 - 400.0;
            // mostly label sized; a few wide enough for the wide list, a few on cell edges
            let (w, h) = if id % 97 == 0 {
                (next() * 2000.0, next() * 900.0)
            } else {
                (next() * 180.0, 8.0 + next() * 60.0)
            };
            let on_edge = |v: f64| if id % 31 == 0 { (v / CELL_PX).round() * CELL_PX } else { v };
            let (x, y) = (on_edge(x), on_edge(y));
            let priority = (next() * 20.0).floor() * 50.0 - 450.0;
            labels.push(Label { id, priority, claim: Rect::new(x, y, x + w, y + h) });
        }
        // the plain greedy pass this module stands for
        let mut order: Vec<usize> = (0..labels.len()).collect();
        order.sort_by(|&a, &b| labels[b].priority.total_cmp(&labels[a].priority));
        let mut want = vec![false; labels.len()];
        let mut placed: Vec<Rect> = Vec::new();
        for i in order {
            if !placed.iter().any(|r| r.overlaps(&labels[i].claim)) {
                placed.push(labels[i].claim);
                want[i] = true;
            }
        }
        let p = Group::labels().place(&labels);
        assert_eq!(p, want);
        let count = want.iter().filter(|&&k| k).count();
        assert!(count > 50 && count < 2000, "{count} kept");
        // and no two kept claims overlap
        for (i, a) in placed.iter().enumerate() {
            for b in &placed[i + 1..] {
                assert!(!a.overlaps(b));
            }
        }
    }
}
