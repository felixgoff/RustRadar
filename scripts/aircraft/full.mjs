// Packs the Flightradar24 3D models as published, every triangle of them, for the aircraft right
// in front of the camera: `assets/aircraft/full.bin`. Run with `node scripts/aircraft/full.mjs`,
// after build.mjs (each airframe is laid over that one's near level of detail, so the gear and the
// lights placed on it fit).
//
// The file: its index's length (u32, little endian), the index (JSON: per model where its bytes
// are, its counts, the box its positions are fractions of, its livery parts), then per model one
// zlib stream of u16 positions, i8 normals and u32 indices, each written a byte plane at a time and
// as differences from the element before (which halves it). `layers::aircraft::full`
// (crates/map) reads it.
import { readFileSync, writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";
import { bounds, normalBytes, orient, partsOf, source, waistline } from "./airframe.mjs";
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
function solid({ positions, normals }) {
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
  const out = { positions: new Float32Array(positions.length), normals: new Float32Array(positions.length) };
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
    });
  }
  return out;
}

/** Cuts the triangles that cross `at` along `axis`, so a livery's edge there is a straight line. */
function cutAt({ positions, normals }, axis, at) {
  const out = { positions: [], normals: [] };
  const corner = (i) => [...positions.subarray(i, i + 3), ...normals.subarray(i, i + 3)];
  const put = (...corners) => {
    for (const c of corners) {
      out.positions.push(c[0], c[1], c[2]);
      out.normals.push(c[3], c[4], c[5]);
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
  return { positions: Float32Array.from(out.positions), normals: Float32Array.from(out.normals) };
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

const index = {};
const streams = [];
let at = 0;
const only = process.argv.slice(2);
for (const [name, model] of Object.entries(near.models)) {
  if (only.length && !only.includes(name)) continue;
  let read;
  try {
    read = readTriangles(await source(name));
  } catch (e) {
    console.warn(`${name}: none (${e.message})`);
    continue;
  }
  // onto the near level's box
  const lod = model.lods.at(-1);
  const box = bounds(new Float32Array(nearMeshes.buffer.slice(nearMeshes.byteOffset + lod.positions, nearMeshes.byteOffset + lod.positions + lod.vertices * 12)));
  let mesh = orient(read.positions, read.normals);
  const own = bounds(mesh.positions);
  mesh.positions = mesh.positions.map((v, i) => box.lo[i % 3] + ((v - own.lo[i % 3]) / own.size[i % 3]) * box.size[i % 3]);
  mesh = solid(mesh);
  const [span, length] = box.size;
  const waist = waistline(mesh.positions, span, length);
  // where `partOf` turns from belly to top, from top to tail, and to the wings on either side
  for (const z of [waist.centre, waist.centre + 1.05 * waist.radius]) mesh = cutAt(mesh, 2, z);
  for (const x of [-0.1 * span, 0.1 * span]) mesh = cutAt(mesh, 0, x);
  const parts = partsOf(mesh.positions, span, length, waist);

  const quantized = mesh.positions.map((v, i) => Math.min(65535, Math.max(0, Math.round(((v - box.lo[i % 3]) / box.size[i % 3]) * 65535))));
  const bytes = normalBytes(mesh.normals);
  const seen = new Map();
  const [points, normals, indices, ranges] = [[], [], [], {}];
  for (const part of ["top", "belly", "wings", "tail"]) {
    const start = indices.length / 3;
    for (let t = 0; t < parts.length; t++) {
      if (parts[t] !== part) continue;
      const face = [0, 3, 6].map((c) => {
        const i = t * 9 + c;
        const vertex = [...quantized.subarray(i, i + 3), ...bytes.subarray(i, i + 3)];
        const key = vertex.join();
        if (!seen.has(key)) {
          seen.set(key, points.length / 3);
          points.push(...vertex.slice(0, 3));
          normals.push(...vertex.slice(3));
        }
        return seen.get(key);
      });
      // (one that closes up at the positions' precision, a millimetre or so)
      if (new Set(face).size === 3) indices.push(...face);
    }
    if (indices.length / 3 > start) ranges[part] = [start, indices.length / 3 - start];
  }
  const stream = deflateSync(Buffer.concat([planes(points, 3, 2), planes(normals, 3, 1), planes(indices, 1, 4)]), { level: 9 });
  index[name] = { at, bytes: stream.length, vertices: points.length / 3, triangles: indices.length / 3, lo: box.lo, size: box.size, parts: ranges };
  streams.push(stream);
  at += stream.length;
  console.log(`${name.padEnd(8)} ${String(indices.length / 3).padStart(6)} triangles ${(stream.length / 1024).toFixed(0).padStart(5)} KB`);
}
const json = Buffer.from(JSON.stringify(index));
const head = Buffer.alloc(4);
head.writeUInt32LE(json.length);
writeFileSync(new URL("full.bin", ASSETS), Buffer.concat([head, json, ...streams]));
console.log(`${streams.length} models, ${(at / 1048576).toFixed(1)} MB`);
