// What build.mjs and full.mjs share: fetching the Flightradar24 3D models, turning them into
// RustRadar's frame and telling their livery parts apart.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const SOURCE = "https://raw.githubusercontent.com/Flightradar24/fr24-3d-models/master/models";
const CACHE = new URL("../../.cache/fr24-models/", import.meta.url);

export async function source(name) {
  mkdirSync(CACHE, { recursive: true });
  const ext = name === "an225" ? "gltf" : "glb";
  const file = new URL(`${name}.${ext}`, CACHE);
  if (!existsSync(file)) {
    const response = await fetch(`${SOURCE}/${name}.${ext}`);
    if (!response.ok) throw new Error(`${name}: ${response.status}`);
    writeFileSync(file, new Uint8Array(await response.arrayBuffer()));
  }
  return new Uint8Array(readFileSync(file));
}

export const bounds = (p, stride = 3) => {
  const lo = [Infinity, Infinity, Infinity];
  const hi = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < p.length; i += stride) {
    for (let c = 0; c < 3; c++) {
      if (p[i + c] < lo[c]) lo[c] = p[i + c];
      if (p[i + c] > hi[c]) hi[c] = p[i + c];
    }
  }
  return { lo, hi, size: hi.map((v, c) => v - lo[c]) };
};

/**
 * Rotates a model into RustRadar's frame: nose along +y, right wing +x, up +z,
 * centred on its bounding box. The published models share a convention but do
 * not promise it, so the axes are found from the shape: aircraft are flat, so
 * "up" is the shallowest axis, and the tallest point sits on the centreline at
 * the tail, which names the other two and which way the nose points.
 */
export function orient(positions, sourceNormals) {
  const { lo, hi, size } = bounds(positions);
  const up = size.indexOf(Math.min(...size));
  const [a, b] = [0, 1, 2].filter((c) => c !== up);
  let peak = -Infinity;
  let at = null;
  for (let i = 0; i < positions.length; i += 3) {
    if (positions[i + up] > peak) {
      peak = positions[i + up];
      at = [positions[i], positions[i + 1], positions[i + 2]];
    }
  }
  // the fin is central across the span and far along the length
  const offset = (c) => Math.abs((at[c] - (lo[c] + hi[c]) / 2) / (size[c] || 1));
  const [length, span] = offset(a) >= offset(b) ? [a, b] : [b, a];
  // the tall point is the tail, so the nose is the other way
  const nose = at[length] > (lo[length] + hi[length]) / 2 ? -1 : 1;
  // keep the frame right-handed: flipping the nose flips the span with it
  const centre = (c) => (lo[c] + hi[c]) / 2;
  /** Maps one scene-space point into the frame, for parts located by name. */
  const place = (p) => [(p[span] - centre(span)) * nose, (p[length] - centre(length)) * nose, p[up] - centre(up)];
  const out = new Float32Array(positions.length);
  const normals = new Float32Array(positions.length);
  for (let i = 0; i < positions.length; i += 3) {
    out[i] = (positions[i + span] - centre(span)) * nose;
    out[i + 1] = (positions[i + length] - centre(length)) * nose;
    out[i + 2] = positions[i + up] - centre(up);
    // directions take the same permutation, without the centring
    normals[i] = sourceNormals[i + span] * nose;
    normals[i + 1] = sourceNormals[i + length] * nose;
    normals[i + 2] = sourceNormals[i + up];
  }
  // (whether this mirrored the model, as an odd swap of axes does: only lettering shows it)
  const mirrored = (length - span + 3) % 3 !== 1;
  return { positions: out, normals, place, mirrored };
}

/**
 * Where the fuselage sits vertically, and how thick it is. The bounding box
 * is no guide: the fin makes an airliner look twice as tall as its body, which
 * would drop the whole cabin below centre. Measuring ahead of the wing root
 * and near the centreline sees the barrel alone.
 */
export function waistline(triangles, span, length) {
  let lo = Infinity;
  let hi = -Infinity;
  for (let i = 0; i < triangles.length; i += 3) {
    if (Math.abs(triangles[i]) < 0.08 * span && triangles[i + 1] > 0.15 * length) {
      lo = Math.min(lo, triangles[i + 2]);
      hi = Math.max(hi, triangles[i + 2]);
    }
  }
  return Number.isFinite(lo) ? { centre: (lo + hi) / 2, radius: Math.max((hi - lo) / 2, 1e-3) } : { centre: 0, radius: 1 };
}

/** Which livery part a triangle belongs to, from where it sits on the airframe. */
function partOf(cx, cy, cz, span, length, waist) {
  const above = cz - waist.centre;
  // anything well off the centreline is wing, stabiliser or engine
  if (Math.abs(cx) > 0.1 * span) return "wings";
  // the fin: on the centreline, aft, and clear of the top of the fuselage (whose crown, in
  // long strips on the Bluebell models, sits at about one radius)
  if (cy < -0.1 * length && above > 1.05 * waist.radius) return "tail";
  return above < 0 ? "belly" : "top";
}

/** Unit normals as signed bytes, a quarter of the size of floats. */
export function normalBytes(vertexNormals) {
  const bytes = new Int8Array(vertexNormals.length);
  for (let i = 0; i < vertexNormals.length; i += 3) {
    const len = Math.hypot(vertexNormals[i], vertexNormals[i + 1], vertexNormals[i + 2]) || 1;
    for (let c = 0; c < 3; c++) bytes[i + c] = Math.max(-127, Math.round((vertexNormals[i + c] / len) * 127));
  }
  return bytes;
}

/** Per-triangle livery parts for a flat triangle list. */
export function partsOf(triangles, span, length, waist) {
  const parts = [];
  for (let t = 0; t < triangles.length; t += 9) {
    let cx = 0, cy = 0, cz = 0;
    for (let c = 0; c < 3; c++) {
      cx += triangles[t + c * 3] / 3;
      cy += triangles[t + c * 3 + 1] / 3;
      cz += triangles[t + c * 3 + 2] / 3;
    }
    parts.push(partOf(cx, cy, cz, span, length, waist));
  }
  return parts;
}
