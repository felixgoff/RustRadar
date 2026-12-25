// Packs the Flightradar24 3D models as published, every triangle of them, for the aircraft right
// in front of the camera: `assets/aircraft/full.bin`. Run with `node scripts/aircraft/full.mjs`,
// after build.mjs (each airframe is laid over that one's near level of detail, so the gear and the
// lights placed on it fit).
//
// The file: its index's length (u32, little endian), the index (JSON: per model where its bytes
// are, its counts, the box its positions are fractions of, its livery parts, where its cabin and fin
// are), then per model one zlib stream of u16 positions, i8 normals, u32 indices, u16 places on the
// paint and u8 colours, each written a byte plane at a time and as differences from the element
// before (which halves it). `layers::aircraft::full` (crates/map) reads it.
//
// Two take real paint: `b738`, whose own places on the paint are those of FlightGear's 737-800, and
// `a320 paint`, FlightGear's A320 family (its own paints fit no other shape), which stands in for
// `a320` once an airline's paint is there.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";
import { bounds, normalBytes, orient, partsOf, source, waistline } from "./airframe.mjs";
import { readAc3d } from "./ac3d.mjs";
import { readTriangles } from "./gltf1.mjs";

const ASSETS = new URL("../../assets/aircraft/", import.meta.url);
const near = JSON.parse(readFileSync(new URL("index.json", ASSETS)));
const nearMeshes = readFileSync(new URL("meshes.bin", ASSETS));

/**
 * Winds every triangle anticlockwise seen from the side it faces (the app draws these models with
 * their back faces culled, as they were made to be: their cowlings and flap wells have an inside
 * and an outside in one place), and shades it flat if one of its normals, smoothed
 * over a hard edge, is far from its own face's.
 */
function solid({ positions, normals, skins }) {
  const faces = new Float32Array(positions.length / 3);
  let along = 0;
  for (let t = 0; t < positions.length; t += 9) {
    const p = positions.subarray(t, t + 9);
    const [u, w] = [3, 6].map((o) => [0, 1, 2].map((k) => p[o + k] - p[k]));
    const f = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
    const len = Math.hypot(...f) || 1;
    for (let k = 0; k < 3; k++) faces[t / 3 + k] = f[k] / len;
    along += Math.sign(f[0] * normals[t] + f[1] * normals[t + 1] + f[2] * normals[t + 2]);
  }
  // (all of a model is wound one way, most of them clockwise)
  const way = Math.sign(along) || 1;
  const out = { positions: new Float32Array(positions.length), normals: new Float32Array(positions.length), skins: new Float32Array(skins.length) };
  for (let t = 0; t < positions.length; t += 9) {
    const face = [0, 1, 2].map((k) => way * faces[t / 3 + k]);
    const flat = Math.hypot(...face) > 0.5 && [0, 3, 6].some((o) => face[0] * normals[t + o] + face[1] * normals[t + o + 1] + face[2] * normals[t + o + 2] < 0.6);
    [0, 3, 6].forEach((o, corner) => {
      const from = t + (way < 0 ? 6 - o : o);
      const to = t + 3 * corner;
      for (let k = 0; k < 3; k++) {
        out.positions[to + k] = positions[from + k];
        out.normals[to + k] = flat ? face[k] : normals[from + k];
      }
      out.skins.set(skins.subarray((from / 3) * 5, (from / 3) * 5 + 5), (to / 3) * 5);
    });
  }
  return out;
}

/** Cuts the triangles that cross `at` along `axis`, so a livery's edge there is a straight line. */
function cutAt({ positions, normals, skins }, axis, at) {
  const out = { positions: [], normals: [], skins: [] };
  const corner = (i) => [...positions.subarray(i, i + 3), ...normals.subarray(i, i + 3), ...skins.subarray((i / 3) * 5, (i / 3) * 5 + 5)];
  const put = (...corners) => {
    for (const c of corners) {
      out.positions.push(c[0], c[1], c[2]);
      out.normals.push(c[3], c[4], c[5]);
      out.skins.push(...c.slice(6));
    }
  };
  for (let t = 0; t < positions.length; t += 9) {
    const v = [corner(t), corner(t + 3), corner(t + 6)];
    const above = v.map((c) => c[axis] > at);
    const lone = above.findIndex((a, k) => a !== above[(k + 1) % 3] && a !== above[(k + 2) % 3]);
    if (lone < 0) {
      put(...v);
      continue;
    }
    const [a, b, c] = [v[lone], v[(lone + 1) % 3], v[(lone + 2) % 3]];
    const between = (p, q) => p.map((x, k) => x + ((q[k] - x) * (at - p[axis])) / (q[axis] - p[axis]));
    const [ab, ac] = [between(a, b), between(a, c)];
    put(a, ab, ac, ab, b, c, ab, c, ac);
  }
  return { positions: Float32Array.from(out.positions), normals: Float32Array.from(out.normals), skins: Float32Array.from(out.skins) };
}

/** An array's elements as differences from the one `stride` before, a byte plane at a time. */
function planes(values, stride, bytes) {
  const out = Buffer.alloc(values.length * bytes);
  for (let i = 0; i < values.length; i++) {
    const d = values[i] - (i < stride ? 0 : values[i - stride]);
    for (let b = 0; b < bytes; b++) out[b * values.length + i] = (d >> (8 * b)) & 0xff;
  }
  return out;
}

/** Where on the fin a badge fits: its middle, along and up, and its side. */
function finOf(positions, parts) {
  const tail = [];
  parts.forEach((part, t) => part === "tail" && tail.push(positions.subarray(t * 9, t * 9 + 9)));
  if (!tail.length) return null;
  const heights = tail.flatMap((p) => [p[2], p[5], p[8]]);
  const lo = heights.reduce((a, b) => Math.min(a, b));
  const hi = heights.reduce((a, b) => Math.max(a, b));
  const z = lo + 0.55 * (hi - lo);
  let [aft, fore] = [Infinity, -Infinity];
  for (const p of tail) {
    for (const [a, b] of [[0, 3], [3, 6], [6, 0]]) {
      if (p[a + 2] > z === p[b + 2] > z) continue;
      const y = p[a + 1] + ((p[b + 1] - p[a + 1]) * (z - p[a + 2])) / (p[b + 2] - p[a + 2]);
      [aft, fore] = [Math.min(aft, y), Math.max(fore, y)];
    }
  }
  return fore > aft ? [(aft + fore) / 2, z, 0.8 * Math.min(fore - aft, 0.6 * (hi - lo))] : null;
}

/**
 * Darkens the glass, which most models have as pale panes with something dark behind them, and tells
 * where a cabin without windows of its own wants them drawn: how high, from where aft to where fore.
 */
function glaze(name, { positions, normals, skins }, [span, length], waist) {
  const panes = [];
  const cockpit = [];
  for (let t = 0; t < positions.length; t += 9) {
    const at = (t / 3) * 5;
    const p = positions.subarray(t, t + 9);
    const middle = [0, 1, 2].map((k) => (p[k] + p[k + 3] + p[k + 6]) / 3);
    const up = (middle[2] - waist.centre) / waist.radius;
    if (skins[at] >= 0 || Math.abs(middle[0]) > 0.1 * span) continue;
    const across = Math.max(...[1, 2].map((k) => Math.max(p[k], p[k + 3], p[k + 6]) - Math.min(p[k], p[k + 3], p[k + 6])));
    if (Math.abs(normals[t]) > 0.4 && up > -0.3 && up < 0.8 && Math.abs(middle[1]) < 0.4 * length && across < 0.6) panes.push(at);
    if (middle[1] > 0.4 * length && up > 0.1 && skins[at + 2] < 165) cockpit.push(at);
  }
  // (the 737s' panes are holes with a dark strip behind)
  const own = panes.length > 500 || name.startsWith("b73");
  for (const at of [...(panes.length > 500 ? panes : []), ...cockpit]) for (let c = 0; c < 3; c++) skins.set([26, 30, 36], at + 5 * c + 2);
  // (not on the small ones, whose windows are where they like, nor on the freighters)
  const none = own || length < 20 || ["an225", "beluga"].includes(name);
  return none ? null : [waist.centre + 0.25 * waist.radius, -0.25 * length, 0.33 * length];
}

/** On the paint, `u` for a corner in its own colour and for one in the colour of the airline's engines. */
const [OWN, ENGINES] = [65535, 65534];

const index = {};
const streams = [];
let at = 0;

/** Adds `mesh`, its triangles in the order of `runs` (`[name, whether it has triangle t]`). */
function pack(name, mesh, runs, facts) {
  const box = bounds(mesh.positions);
  const quantized = mesh.positions.map((v, i) => Math.min(65535, Math.max(0, Math.round(((v - box.lo[i % 3]) / box.size[i % 3]) * 65535))));
  const bytes = normalBytes(mesh.normals);
  const seen = new Map();
  const [points, normals, indices, places, colors, ranges] = [[], [], [], [], [], {}];
  for (const [run, has] of runs) {
    const start = indices.length / 3;
    for (let t = 0; t < quantized.length / 9; t++) {
      if (!has(t)) continue;
      const face = [0, 3, 6].map((c) => {
        const i = t * 9 + c;
        const [u, v, ...color] = mesh.skins.subarray((i / 3) * 5, (i / 3) * 5 + 5);
        const place = u < 0 ? [u < -1 ? ENGINES : OWN, 0] : [u, v].map((x) => Math.min(65533, Math.max(0, Math.round(x * 65533))));
        const vertex = [...quantized.subarray(i, i + 3), ...bytes.subarray(i, i + 3), ...place, ...color];
        const key = vertex.join();
        if (!seen.has(key)) {
          seen.set(key, points.length / 3);
          points.push(...vertex.slice(0, 3));
          normals.push(...vertex.slice(3, 6));
          places.push(...vertex.slice(6, 8));
          colors.push(...vertex.slice(8));
        }
        return seen.get(key);
      });
      // (one that closes up at the positions' precision, a millimetre or so)
      if (new Set(face).size === 3) indices.push(...face);
    }
    if (indices.length / 3 > start) ranges[run] = [start, indices.length / 3 - start];
  }
  const stream = deflateSync(Buffer.concat([planes(points, 3, 2), planes(normals, 3, 1), planes(indices, 1, 4), planes(places, 2, 2), planes(colors, 3, 1)]), { level: 9 });
  index[name] = { at, bytes: stream.length, vertices: points.length / 3, triangles: indices.length / 3, lo: box.lo, size: box.size, parts: ranges, ...facts };
  streams.push(stream);
  at += stream.length;
  console.log(`${name.padEnd(10)} ${String(indices.length / 3).padStart(6)} triangles ${(stream.length / 1024).toFixed(0).padStart(5)} KB`);
}

/** The box of `name`'s near level of detail. */
function nearBox(name) {
  const lod = near.models[name].lods.at(-1);
  return bounds(new Float32Array(nearMeshes.buffer.slice(nearMeshes.byteOffset + lod.positions, nearMeshes.byteOffset + lod.positions + lod.vertices * 12)));
}

for (const [name] of Object.entries(near.models)) {
  let read;
  try {
    read = readTriangles(await source(name));
  } catch (e) {
    console.warn(`${name}: none (${e.message})`);
    continue;
  }
  // onto the near level's box
  const box = nearBox(name);
  let mesh = { ...orient(read.positions, read.normals), skins: read.skins };
  if (mesh.mirrored) for (const v of [mesh.positions, mesh.normals]) for (let i = 0; i < v.length; i += 3) v[i] = -v[i];
  const own = bounds(mesh.positions);
  mesh.positions = mesh.positions.map((v, i) => box.lo[i % 3] + ((v - own.lo[i % 3]) / own.size[i % 3]) * box.size[i % 3]);
  mesh = solid(mesh);
  // (only the 737-800's places on its paint are of use)
  if (name !== "b738") mesh.skins = mesh.skins.map((v, i) => (i % 5 < 2 ? Math.min(v, 0) : v));
  const [span, length] = box.size;
  const waist = waistline(mesh.positions, span, length);
  const windows = glaze(name, mesh, [span, length], waist);
  // where `partOf` turns from belly to top, from top to tail, and to the wings on either side
  for (const z of [waist.centre, waist.centre + 1.05 * waist.radius]) mesh = cutAt(mesh, 2, z);
  for (const x of [-0.1 * span, 0.1 * span]) mesh = cutAt(mesh, 0, x);
  const parts = partsOf(mesh.positions, span, length, waist);
  const runs = ["top", "belly", "wings", "tail"].map((part) => [part, (t) => parts[t] === part]);
  pack(name, mesh, runs, { windows, fin: finOf(mesh.positions, parts) });
}

// FlightGear's A320 with both its generations' engines and wing tips: first what only the older has,
// then what both have, then what only the newer has, so either is one run of triangles
{
  const A320 = "https://raw.githubusercontent.com/legoboyvdlp/A320-family/5f03ec47266e223f613dc52fca0d6731f8266948/Models/Fuselage/res/";
  const cache = new URL("../../.cache/a320-family/", import.meta.url);
  mkdirSync(cache, { recursive: true });
  const mesh = { positions: [], normals: [], skins: [] };
  const kinds = [];
  for (const file of ["A320-216.ac", "CFM56.ac", "CFMLEAP1A.ac"]) {
    const kept = new URL(file, cache);
    if (!existsSync(kept)) {
      const response = await fetch(A320 + file);
      if (!response.ok) throw new Error(`${file}: ${response.status}`);
      writeFileSync(kept, new Uint8Array(await response.arrayBuffer()));
    }
    for (const object of readAc3d(readFileSync(kept, "utf8"))) {
      // (the cockpit's glass is clear there, over a cockpit this has not got)
      const glass = object.name === "Windsheild";
      const painted = object.texture === "Fuse-Main.png" && !glass;
      // (the app has its own gear; the rest is bays, cables and warnings nobody sees)
      if (!painted && !glass && !object.texture.startsWith("engine")) continue;
      const older = file === "CFM56.ac" || /^(WingtipFence|navglass)$/.test(object.name);
      const newer = file === "CFMLEAP1A.ac" || /[Ss]harklet/.test(object.name);
      const cowl = /^(Engine|Pylon|Reverser)/.test(object.name) && !object.name.includes("Inner");
      const grey = glass ? 28 : /^Intake/.test(object.name) ? 190 : /^Fan/.test(object.name) ? 60 : 110;
      mesh.positions.push(...object.positions);
      mesh.normals.push(...object.normals);
      for (let c = 0; c < object.positions.length / 3; c++) {
        const uv = painted ? [object.uvs[2 * c], object.uvs[2 * c + 1]] : cowl ? [-2, -2] : [-1, -1];
        mesh.skins.push(...uv, ...(painted || cowl ? [255, 255, 255] : [grey, grey, grey]));
      }
      for (let t = 0; t < object.positions.length / 9; t++) kinds.push(older ? "older" : newer ? "newer" : "both");
    }
  }
  // from x aft, y up, z left into the app's frame, its nose and its cabin where the near level's are
  // (.ac models are drawn at their real size; both are 37.6 m long)
  const turn = (v) => Float32Array.from(v, (_, i) => (i % 3 === 0 ? -v[i + 2] : i % 3 === 1 ? -v[i - 1] : v[i - 1]));
  let turned = { positions: turn(mesh.positions), normals: turn(mesh.normals), skins: Float32Array.from(mesh.skins) };
  const box = nearBox("a320");
  const own = bounds(turned.positions);
  const waistOf = (p) => waistline(p, box.size[0], box.size[1]);
  const lod = near.models.a320.lods.at(-1);
  const nearWaist = waistOf(new Float32Array(nearMeshes.buffer.slice(nearMeshes.byteOffset + lod.positions, nearMeshes.byteOffset + lod.positions + lod.vertices * 12)));
  const move = [0, box.hi[1] - own.hi[1], nearWaist.centre - waistOf(turned.positions).centre];
  console.log("a320 paint moved", move, "own", own.lo, own.hi, "near", box.lo, box.hi);
  turned.positions = turned.positions.map((v, i) => v + move[i % 3]);
  turned = solid(turned);
  pack("a320 paint", turned, ["older", "both", "newer"].map((kind) => [kind, (t) => kinds[t] === kind]), {});
}

const json = Buffer.from(JSON.stringify(index));
const head = Buffer.alloc(4);
head.writeUInt32LE(json.length);
writeFileSync(new URL("full.bin", ASSETS), Buffer.concat([head, json, ...streams]));
console.log(`${streams.length} models, ${(at / 1048576).toFixed(1)} MB`);
