//! The published models as their authors made them, every triangle (13,000 to 63,000 each), for the
//! aircraft right in front of the camera; the others draw their level of detail in `meshes.bin`,
//! which also stands in until a model is ready, and for the types that have no full one.
//! `assets/aircraft/full.bin`, whose form `scripts/aircraft/full.mjs` tells; a model is unpacked on
//! the worker pool the first time an aircraft of it is close.

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;

use glam::DVec3;
use rustradar_core::assets;
use rustradar_core::liveries::Part;
use rustradar_scene::aircraft::{AircraftScene, Group, GroupModel, MeshInstance};
use serde_json::Value;

use super::assets::AircraftShape;
use crate::frame::ViewFrame;
use crate::jobs::{Job, JobPoll};
use crate::layers::PrepareCx;
use super::paint;
use crate::pipelines::mesh::{Places, Shape, Vertex};

/// An aircraft nearer to the camera than this many of its own lengths is drawn in full: from there
/// on it is at least a quarter of the window's height, and only a few can be.
const CLOSE_LENGTHS: f64 = 6.0;

/// Whether `aircraft` is close enough to the camera of `view` to be drawn in full.
pub fn close(view: &ViewFrame, aircraft: &MeshInstance) -> bool {
    let [lon, lat, h] = aircraft.position;
    let eye = view.viewport.camera_position - view.common_centre;
    let units_per_metre = view.viewport.distance_scales.units_per_meter[2];
    let distance = (view.common_offset([lon, lat], h).as_dvec3() - eye).length() / units_per_metre;
    // (as large as it is drawn, but never zoomed out, where it is drawn many times its size)
    aircraft.scale[0] < 1.5 && distance < CLOSE_LENGTHS * aircraft.size_m
}

/// A model unpacked.
struct Unpacked {
    vertices: Vec<Vertex>,
    /// Each vertex's place on the paint ([`Places`]).
    places: Vec<[f32; 2]>,
    indices: Vec<u32>,
    parts: Vec<(Part, Range<u32>)>,
    facts: Facts,
}

/// What a model's index says beside its triangles.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// The windows its cabin has none of: how high, from where aft to where fore.
    pub windows: Option<[f32; 3]>,
    /// Where a logo fits on the fin: its middle, along and up, and its side.
    pub fin: Option<[f32; 3]>,
    /// The painted A320's triangles as a ceo and as a neo.
    pub builds: Option<[Range<u32>; 2]>,
}

/// A full model on the GPU.
pub struct FullShape {
    pub shape: AircraftShape,
    pub places: Places,
    pub facts: Facts,
}

enum State {
    Unpacking(Job<Option<Unpacked>>),
    Ready(FullShape),
    /// The file has no such model, or it could not be read.
    None,
}

#[derive(Default)]
pub struct Full {
    models: HashMap<String, State>,
}

impl Full {
    /// Once a frame: takes in what the workers unpacked, and has them unpack the models of the
    /// aircraft of `scene` that are close now.
    pub fn prepare(&mut self, cx: &PrepareCx<'_>, scene: &AircraftScene) {
        for (name, state) in &mut self.models {
            let State::Unpacking(job) = state else { continue };
            *state = match job.poll() {
                JobPoll::Pending => continue,
                JobPoll::Done(Some(m)) => {
                    let label = format!("aircraft {name} full");
                    let shape = Shape::new(&cx.gpu.device, &label, &m.vertices, Some(&m.indices));
                    let places = Places::new(&cx.gpu.device, &label, &m.places);
                    State::Ready(FullShape { shape: AircraftShape { shape, parts: m.parts }, places, facts: m.facts })
                }
                JobPoll::Done(None) | JobPoll::Cancelled | JobPoll::Lost => State::None,
            };
        }
        for group in &scene.groups {
            let GroupModel::Published { name, .. } = &group.model else { continue };
            for aircraft in group.instances.iter().filter(|a| close(cx.view, a)) {
                let painted = paint::of(name, &aircraft.airline).map(|_| paint::mesh(name));
                for wanted in [Some(name.as_str()), painted].into_iter().flatten() {
                    if !self.models.contains_key(wanted) {
                        let model = wanted.to_owned();
                        let job = cx.tiles.pool.spawn(0.0, move |_| unpack(assets::AIRCRAFT_FULL.bytes(), &model));
                        self.models.insert(wanted.to_owned(), State::Unpacking(job));
                    }
                }
            }
        }
    }

    /// The full model of `group`, once it is ready.
    pub fn of(&self, group: &Group) -> Option<&FullShape> {
        let GroupModel::Published { name, .. } = &group.model else { return None };
        self.get(name)
    }

    pub fn get(&self, name: &str) -> Option<&FullShape> {
        match self.models.get(name)? {
            State::Ready(shape) => Some(shape),
            _ => None,
        }
    }

    /// Whether one is still being unpacked.
    pub fn pending(&self) -> bool {
        self.models.values().any(|s| matches!(s, State::Unpacking(_)))
    }
}

/// The model `name` of `file`; `None` if it has none, or its bytes are not as its index says.
fn unpack(file: &[u8], name: &str) -> Option<Unpacked> {
    let head = u32::from_le_bytes(file.get(..4)?.try_into().ok()?) as usize;
    let streams = file.get(4 + head..)?;
    let index: Value = serde_json::from_slice(&file[4..4 + head]).ok()?;
    let model = index.get(name)?;
    let number = |key: &str| Some(model.get(key)?.as_u64()? as usize);
    let triple = |key: &str| -> Option<DVec3> {
        let v = model.get(key)?;
        Some(DVec3::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?))
    };
    let (at, bytes, vertices, corners) = (number("at")?, number("bytes")?, number("vertices")?, 3 * number("triangles")?);
    let (lo, size) = (triple("lo")?.to_array(), triple("size")?.to_array());
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(streams.get(at..at + bytes)?).read_to_end(&mut raw).ok()?;
    if raw.len() != vertices * 16 + corners * 4 {
        return None;
    }
    let (points, rest) = raw.split_at(vertices * 6);
    let (normals, rest) = rest.split_at(vertices * 3);
    let (indices, rest) = rest.split_at(corners * 4);
    let (places, colors) = rest.split_at(vertices * 4);
    let positions: Vec<f32> =
        undo(points, 3, 2).enumerate().map(|(i, v)| (lo[i % 3] + f64::from(v as u16) / 65535.0 * size[i % 3]) as f32).collect();
    let normals: Vec<f32> = undo(normals, 3, 1).map(|v| f32::from(v as u8 as i8) / 127.0).collect();
    let indices: Vec<u32> = undo(indices, 1, 4).collect();
    let places: Vec<u32> = undo(places, 2, 2).map(|v| v & 0xffff).collect();
    let places = places
        .chunks_exact(2)
        .map(|p| match p[0] {
            65535 => [-1.0, 0.0],
            65534 => [-2.0, 0.0],
            _ => [p[0], p[1]].map(|v| v as f32 / 65533.0),
        })
        .collect();
    let colors: Vec<f32> = undo(colors, 3, 1).map(|v| f32::from(v as u8) / 255.0).collect();
    if indices.iter().any(|&i| i as usize >= vertices) {
        return None;
    }
    let runs = model.get("parts")?.as_object()?;
    let run = |name: &str| {
        let at = |k: usize| Some((3 * runs.get(name)?.get(k)?.as_u64()? as usize).min(corners) as u32);
        Some(at(0)?..(at(0)? + at(1)?).min(corners as u32))
    };
    let parts = runs.keys().filter_map(|name| Some((Part::from_name(name)?, run(name)?))).collect();
    let fact = |key: &str, k: usize| Some(model.get(key)?.get(k)?.as_f64()? as f32);
    let facts = Facts {
        windows: (|| Some([fact("windows", 0)?, fact("windows", 1)?, fact("windows", 2)?]))(),
        fin: (|| Some([fact("fin", 0)?, fact("fin", 1)?, fact("fin", 2)?]))(),
        // (what both have lies between what only the one and only the other has)
        builds: (|| Some([0..run("both")?.end, run("both")?.start..corners as u32]))(),
    };
    Some(Unpacked { vertices: Vertex::from_arrays(&positions, &normals, Some(&colors)), places, indices, parts, facts })
}

/// The elements written as `bytes` byte planes of differences from the element `stride` before (in
/// their low bytes).
fn undo(planes: &[u8], stride: usize, bytes: usize) -> impl Iterator<Item = u32> {
    let count = planes.len() / bytes;
    let mut before = [0u32; 3];
    (0..count).map(move |i| {
        let d = (0..bytes).fold(0, |v, b| v | u32::from(planes[b * count + i]) << (8 * b));
        before[i % stride] = before[i % stride].wrapping_add(d);
        before[i % stride]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::aircraft::assets::published;

    /// Every model of the file unpacks: far finer than its near level, in the same box (so the gear
    /// and the lights placed on that fit it), its parts one after another over all its triangles,
    /// its normals unit ones.
    #[test]
    fn every_full_model_lies_over_its_near_level() {
        let file = assets::AIRCRAFT_FULL.bytes();
        let mut found = 0;
        for model in published().unwrap().iter() {
            let Some(full) = unpack(file, &model.name) else { continue };
            found += 1;
            let near = &model.lods.last().unwrap().mesh;
            assert!(full.indices.len() > 2 * near.indices.len(), "{}", model.name);
            let mut parts = full.parts.clone();
            parts.sort_by_key(|(_, r)| r.start);
            let end = parts.iter().fold(0, |at, (part, r)| {
                assert_eq!(r.start, at, "{} {part:?}", model.name);
                r.end
            });
            assert_eq!(end as usize, full.indices.len(), "{}", model.name);
            for k in 0..3 {
                let of = |v: &mut dyn Iterator<Item = f32>| v.fold([f32::MAX, f32::MIN], |[lo, hi], x| [lo.min(x), hi.max(x)]);
                let [a, b] = of(&mut near.positions.iter().skip(k).step_by(3).copied());
                let [c, d] = of(&mut full.vertices.iter().map(|v| v.position[k]));
                assert!((a - c).abs() < 0.01 && (b - d).abs() < 0.01, "{}: {a}..{b} against {c}..{d}", model.name);
            }
        }
        assert_eq!(found, 40);
        // the two that take paint have their places on it; the painted A320 is one run of triangles
        // as a ceo and another as a neo, sharing the airframe
        for (name, builds) in [("b738", false), ("a320 paint", true)] {
            let model = unpack(file, name).unwrap();
            let on_paint = model.places.iter().filter(|p| p[0] > 0.0 && p[1] > 0.0).count();
            assert!(on_paint > 3000 && model.places.len() == model.vertices.len(), "{name}: {on_paint}");
            assert_eq!(model.facts.builds.is_some(), builds, "{name}");
        }
        let [ceo, neo] = unpack(file, "a320 paint").unwrap().facts.builds.unwrap();
        assert!(ceo.start == 0 && ceo.start < neo.start && neo.start < ceo.end && ceo.end < neo.end);
        assert!(unpack(file, "no such model").is_none());
        assert!(unpack(&file[..5000], "a320").is_none(), "a cut file");
        assert!(unpack(&[], "a320").is_none());
    }
}
