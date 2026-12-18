// Turns the Flightradar24 3D models into the two things RustRadar draws:
// low-poly meshes at two levels of detail, and top-down silhouettes for the
// flat map view. Run with `node scripts/aircraft/build.mjs`; the generated files go to
// `assets/aircraft/`.
//
// The published models are far too detailed to instance thousands of times
// (a 737 is 25k triangles), so each is reduced by vertex clustering: vertices
// are snapped to a grid, merged, and the surviving triangles re-normalled.
// Shape and silhouette survive that; surface detail does not, which is the
// right trade for aircraft a few dozen pixels tall.
//
// Close up, though, decimation shows. Where the Bluebell CSL package has the type, the near
// level of detail is its hand-built low-poly airframe instead, authored normals and all
// (geometry from github.com/oktal3700/bluebell, CC0; see bluebell.mjs).
//
// `OUT_DIR=/some/dir node scripts/aircraft/build.mjs` writes everything there instead, the
// silhouette PNGs included, leaving assets/ and textures/ alone.
import { mkdirSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { deflateSync } from "node:zlib";
import { pathToFileURL } from "node:url";
import { readTriangles } from "./gltf1.mjs";
import { readBluebell } from "./bluebell.mjs";

const SOURCE = "https://raw.githubusercontent.com/Flightradar24/fr24-3d-models/master/models";
const CACHE = new URL("../../.cache/fr24-models/", import.meta.url);
const SCRATCH = process.env.OUT_DIR && pathToFileURL(`${process.env.OUT_DIR.replace(/\/?$/, "/")}`);
const OUT = SCRATCH || new URL("../../assets/aircraft/", import.meta.url);
// the icon atlases, which scripts/compress-textures.mjs makes assets/aircraft/*.ktx2
const ATLASES = SCRATCH || new URL("../../textures/aircraft/", import.meta.url);

/** Triangle budget per level of detail. */
const LODS = [220, 2600];
/** Pixels per silhouette cell in the atlas. */
const ICON = 128;
/**
 * The silhouettes' border, drawn under them so they stand out on bright
 * weather and imagery: the shape grown by `OUTLINE_RADIUS` cell pixels (about
 * one screen pixel at a typical icon size), in a cell padded by `OUTLINE_PAD`
 * on every side because the silhouettes come within 4 px of their cell's edge.
 */
const OUTLINE_RADIUS = 9;
const OUTLINE_PAD = 12;
const PARTS = ["top", "belly", "wings", "tail", "engines"];

/**
 * Which published model stands in for each aircraft type. Keys are ICAO type
 * designators as Flightradar24 reports them, plus its icon classes as a
 * fallback for the long tail of types with no model of their own.
 */
const MODELS = {
  // Airbus
  A318: "a318", A319: "a319", A19N: "a319", A320: "a320", A20N: "a320",
  A321: "a321", A21N: "a321", A332: "a332", A333: "a333", A338: "a333",
  A339: "a333", A342: "a343", A343: "a343", A345: "a346", A346: "a346",
  A359: "a359", A35K: "a359", A388: "a380", A3ST: "beluga", A337: "beluga",
  // Boeing
  B736: "b736", B737: "b737", B38M: "b738", B738: "b738", B739: "b739",
  B39M: "b739", B37M: "b737", B744: "b744", B748: "b748", B741: "b744",
  B742: "b744", B743: "b744", B74S: "b744", B752: "b752", B753: "b753",
  B762: "b762", B763: "b763", B764: "b764", B772: "b772", B77L: "b772",
  B773: "b773", B788: "b788",
  B789: "b789", B78X: "b789",
  // regional and turboprop
  BA46: "bae146", B461: "bae146", B462: "bae146", B463: "bae146",
  RJ1H: "bae146", RJ85: "bae146", RJ70: "bae146",
  CRJ7: "crj700", CRJ9: "crj900", CRJX: "crj900",
  BCS1: "cs100", BCS3: "cs300", E170: "e170", E75L: "e170", E75S: "e170",
  E190: "e190", E195: "e190", E290: "e190", E295: "e190",
  DH8D: "q400", DH8A: "q400", DH8B: "q400", DH8C: "q400",
  AT43: "atr42", AT45: "atr42", AT46: "atr42",
  // light, business and other
  C25A: "citation", C25B: "citation", C25C: "citation", C500: "citation",
  C510: "citation", C525: "citation", C550: "citation", C560: "citation",
  C56X: "citation", C650: "citation", C680: "citation", C68A: "citation",
  C700: "citation", C750: "citation",
  P28A: "pa28", P28B: "pa28", PA28: "pa28", C206: "pa28", SR20: "pa28", SR22: "pa28", DA40: "pa28",
  A225: "an225", AN22: "an225",
  // four-engined types with no model of their own
  IL76: "a343", IL96: "a343", K35R: "a343", E3TF: "b744", E6: "a343", C135: "a343",
  GL5T: "citation", GL7T: "citation", GLEX: "citation", GLF4: "citation",
  GLF5: "citation", GLF6: "citation", CL60: "citation", CL35: "citation",
  FA7X: "citation", FA8X: "citation", F2TH: "citation",
  PC12: "pa28", TBM9: "pa28", C208: "pa28",
  // types with a Bluebell model of their own and none from Flightradar24
  B77W: "b77w", B778: "b77w", B779: "b77w", B712: "b712",
  MD81: "md83", MD82: "md83", MD83: "md83", MD87: "md83", MD88: "md83", MD90: "md90",
  E135: "e145", E145: "e145", E45X: "e145", CRJ1: "crj200", CRJ2: "crj200",
  MD11: "md11", DC10: "md11", F100: "f100", F70: "f100", F28: "f100",
  A306: "a306", A30B: "a306", A310: "a310", B733: "b733", B734: "b733", B735: "b733",
  AT72: "at72", AT75: "at72", AT76: "at72", BE20: "be20", B350: "be20", B190: "be20",
  C172: "c172", C152: "c172", C150: "c172", C182: "c172", C421: "c421", C414: "c421",
  LJ35: "lj45", LJ40: "lj45", LJ45: "lj45", LJ60: "lj45", LJ75: "lj45", H25B: "h25b", H25C: "h25b",
  C130: "c130", C30J: "c130", C17: "c17", SF34: "sf34", SB20: "sf34", D328: "d328", J328: "j328",
  F50: "f50", F27: "f50", JS41: "js41", JS31: "js41", JS32: "js41", L410: "l410",
};

/**
 * Bluebell CSL type directories (under its checkout) for the models it has. These give the
 * near level of detail; the names in `BLUEBELL_ONLY` have no Flightradar24 model, so Bluebell
 * gives them everything.
 */
const BLUEBELL = {
  a318: "BB_Airbus/A318", a319: "BB_Airbus/A319", a320: "BB_Airbus/A320", a321: "BB_Airbus/A321",
  a332: "BB_Airbus/A332", a333: "BB_Airbus/A333", a343: "BB_Airbus/A343", a346: "BB_Airbus/A346",
  a380: "BB_Airbus/A388", b737: "BB_Boeing/B737", b738: "BB_Boeing/B738", b739: "BB_Boeing/B739",
  b744: "BB_Boeing/B744", b752: "BB_Boeing/B752", b763: "BB_Boeing/B763", b772: "BB_Boeing/B772",
  b773: "BB_Boeing/B773", b788: "BB_Boeing/B788", bae146: "BB_Jets/B462", crj700: "BB_Jets/CRJ7",
  crj900: "BB_Jets/CRJ9", e170: "BB_Jets/E170", e190: "BB_Jets/E190", q400: "BB_Props/DH8D",
  atr42: "BB_Props/AT42",
  b77w: "BB_Boeing/B77W", b712: "BB_Boeing/B717", md83: "BB_Jets/MD83", md90: "BB_Jets/MD90",
  e145: "BB_Jets/E145", crj200: "BB_Jets/CRJ2", md11: "BB_Jets/MD11", f100: "BB_Jets/F100",
  a306: "BB_Airbus/A306", a310: "BB_Airbus/A310", b733: "BB_Boeing/B733", at72: "BB_Props/AT72",
  be20: "BB_GA/BE20", c172: "BB_GA/C172", c421: "BB_GA/C421", lj45: "BB_GA/LJ45", h25b: "BB_GA/H25B",
  c130: "BB_Mil/C130", c17: "BB_Mil/C17", sf34: "BB_Props/SF34", d328: "BB_Props/D328",
  j328: "BB_Jets/J328/J328_SUS.obj", f50: "BB_Props/F50", js41: "BB_Props/JS41", l410: "BB_Props/L410",
};
const BLUEBELL_ONLY = new Set([
  "b77w", "b712", "md83", "md90", "e145", "crj200", "md11", "f100", "a306", "a310", "b733", "at72",
  "be20", "c172", "c421", "lj45", "h25b", "c130", "c17", "sf34", "d328", "j328", "f50", "js41", "l410",
]);
/** Above this many triangles a Bluebell airframe is decimated to the near budget after all. */
const BLUEBELL_MAX = 5000;

/** Icon class (Flightradar24's own grouping) to model, used when the type is unknown. */
const ICON_MODELS = {
  A320: "a320", B738: "b738", B736: "b736", B757: "b752", B777: "b772",
  B747: "b744", A330: "a332", A340: "a343", A343: "a343", A380: "a380",
  A3ST: "beluga", A225: "an225", MD11: "md11", Q300: "q400", LJ60: "citation",
  C206: "pa28", C303: "pa28", EC: "heli",
  // the live feed spells a few of these out in full
  F100: "f100", FOKKER100: "f100", RJ85: "bae146",
  AS20: "ask21", ASW20: "ask21", GLID: "ask21",
};

const ALL = [...new Set([...Object.values(MODELS), ...Object.values(ICON_MODELS)])].sort();

async function source(name) {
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

const bounds = (p, stride = 3) => {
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
function orient(positions, sourceNormals) {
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
  return { positions: out, normals, place };
}

/**
 * Where the fuselage sits vertically, and how thick it is. The bounding box
 * is no guide: the fin makes an airliner look twice as tall as its body, which
 * would drop the whole cabin below centre. Measuring ahead of the wing root
 * and near the centreline sees the barrel alone.
 */
function waistline(triangles, span, length) {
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

/**
 * Vertex clustering down to roughly `target` triangles: snap to a grid, merge
 * each cell to one vertex, drop the triangles that collapse. The cell size is
 * searched for, because how many triangles survive depends on the shape.
 */
function decimate(triangles, normals, parts, target) {
  const { lo, size } = bounds(triangles);
  const diagonal = Math.hypot(...size);
  let best = null;
  let low = diagonal / 400;
  let high = diagonal / 3;
  for (let step = 0; step < 18; step++) {
    const cell = Math.sqrt(low * high);
    const result = cluster(triangles, normals, parts, lo, cell);
    if (!best || Math.abs(result.count - target) < Math.abs(best.count - target)) best = result;
    if (result.count > target) low = cell;
    else high = cell;
    if (Math.abs(result.count - target) <= target * 0.06) break;
  }
  return best;
}

function cluster(triangles, normals, parts, lo, cell) {
  const cells = new Map();
  const key = (x, y, z) =>
    `${Math.floor((x - lo[0]) / cell)},${Math.floor((y - lo[1]) / cell)},${Math.floor((z - lo[2]) / cell)}`;
  // average the vertices that land in each cell, so the hull keeps its shape,
  // and their authored normals with them
  for (let i = 0; i < triangles.length; i += 3) {
    const k = key(triangles[i], triangles[i + 1], triangles[i + 2]);
    const sum = cells.get(k) ?? [0, 0, 0, 0, 0, 0, 0];
    for (let c = 0; c < 3; c++) {
      sum[c] += triangles[i + c];
      sum[3 + c] += normals[i + c];
    }
    sum[6]++;
    cells.set(k, sum);
  }
  const index = new Map();
  const points = [];
  const merged = [];
  for (const [k, sum] of cells) {
    index.set(k, points.length / 3);
    points.push(sum[0] / sum[6], sum[1] / sum[6], sum[2] / sum[6]);
    const len = Math.hypot(sum[3], sum[4], sum[5]) || 1;
    merged.push(sum[3] / len, sum[4] / len, sum[5] / len);
  }
  const faces = [];
  const seen = new Set();
  for (let t = 0; t < triangles.length / 9; t++) {
    const v = [0, 1, 2].map((c) => index.get(key(triangles[t * 9 + c * 3], triangles[t * 9 + c * 3 + 1], triangles[t * 9 + c * 3 + 2])));
    if (v[0] === v[1] || v[1] === v[2] || v[0] === v[2]) continue;
    const id = [...v].sort((p, q) => p - q).join(",");
    if (seen.has(id)) continue;
    seen.add(id);
    faces.push({ v, part: parts[t] });
  }
  return { points: Float32Array.from(points), normals: Float32Array.from(merged), faces, count: faces.length };
}

/** Packs one level of detail: vertices shared, triangles grouped by livery part. */
function pack(points, vertexNormals, faces) {
  const order = PARTS.filter((p) => faces.some((f) => f.part === p));
  const indices = [];
  const ranges = {};
  for (const part of order) {
    const start = indices.length / 3;
    for (const face of faces) if (face.part === part) indices.push(...face.v);
    ranges[part] = [start, indices.length / 3 - start];
  }
  return { points, normals: normalBytes(vertexNormals), indices: Uint16Array.from(indices), ranges };
}

/** Unit normals as signed bytes, a quarter of the size of floats. */
function normalBytes(vertexNormals) {
  const bytes = new Int8Array(vertexNormals.length);
  for (let i = 0; i < vertexNormals.length; i += 3) {
    const len = Math.hypot(vertexNormals[i], vertexNormals[i + 1], vertexNormals[i + 2]) || 1;
    for (let c = 0; c < 3; c++) bytes[i + c] = Math.max(-127, Math.round((vertexNormals[i + c] / len) * 127));
  }
  return bytes;
}

// Landing gear.
//
// The published models are all built gear-up, so the gear is generated here:
// a few hundred triangles per model, in the airframe's own frame and units so
// it lines up with whichever level of detail is drawn. The app lowers and
// raises it by scaling it vertically about `attachZ`, so every leg is built
// hanging from that one plane, which sits inside the airframe.

/** Models that never show retractable gear: skids, and a glider's faired wheel. */
const NO_GEAR = new Set(["heli", "ask21"]);
/** Below this span the gear is a light aircraft's: single wheels on fixed legs. */
const LIGHT_SPAN = 20;
/** Above this span the main gear rides on four-wheel bogies. */
const WIDE_SPAN = 45;
/** Narrow-span types that nonetheless have bogies. */
const BOGIES = new Set(["b752", "b753", "a306"]);

/**
 * Named parts that say where a model's gear is. Most airliners retract their
 * main legs inwards, so the wells and doors on the belly mark where the wheels
 * stand lengthwise but not how far apart they are: `x: true` marks the models
 * whose matches sit over the legs themselves, so their spread can be trusted.
 * `perNode` makes each match a leg of its own rather than merging each side.
 * Matches are split left and right by which side of the centreline they sit.
 * Checked by hand against each model's node list; anything absent here, or
 * not found, falls back to proportions.
 */
const GEAR_NODES = {
  a321: { nose: /^GearNWell$/, main: /^Gear[LR]Door_001$/ },
  a332: { nose: /^NoseGearDoor_/, main: /^(Left|Right)GearDoor$/ },
  a343: { nose: /^GearNWell$/, main: /^Gear[LR]Door$/, body: /^GearC/ },
  a346: { main: /^[lr]geardoor$/ },
  a359: { nose: /^lgdoor_(left|right)_front/, main: /_main_door_3$/ },
  a380: { nose: /^nosegrdoor_/, main: /^gearbay[LR]$/, body: /^gear_cover_r_/ },
  // the An-225's model carries its stowed struts and tyres
  an225: { nose: /^[LR]-NG-Strut$/, main: /^[LR]-MG-\d-Strut$/, tyre: /-Tyre$/, x: true, perNode: true },
  atr42: { nose: /^NoseGearDr/, main: /^(MGear[12]Dr2|GearDr[1-4])$/, x: true },
  b738: { nose: /^ngww$/, main: /^[lr]hww$/ },
  b744: { nose: /^nlg_/, main: /^wlg_(inner|outer)_door_(left|right)$/ },
  b748: { body: /^FLG_/ },
  b752: { nose: /^NoseGear_(Left|Right)Dr1$/, main: /^MainGearDr[23]$/ },
  // tyre markers on the bogies themselves
  b763: { nose: /^(LdoorNoseGear|GDR)$/, main: /trimTire/, x: true },
  b772: { nose: /^Wheelwell$/, main: /^[LR]main_geardoor$/ },
  b773: { nose: /^Wheelwell(_001)?$/, main: /^[LR]main_geardoor(_001)?$/ },
  b788: { nose: /nosedoor$/, main: /^[lr]hgearibdoor$/ },
  citation: { nose: /^Frwhwell/, main: /^[LR]HWwell$/, x: true },
  crj700: { nose: /^NoseGearWell$/, main: /^Gear[LR]Door2$/ },
  crj900: { nose: /^NoseGearWell$/, main: /^Gear[LR]Door2$/ },
  e170: { nose: /^geardoor_[fb]_/ },
  e190: { nose: /^geardoor_[fb]_/ },
};

/**
 * Main-gear track (wheel centre to wheel centre across the aircraft) in
 * metres, from the manufacturers' airport planning figures, rounded. Types
 * missing here take `TRACK_SHARE` of their span.
 */
const TRACK = {
  a318: 7.6, a319: 7.6, a320: 7.6, a321: 7.6, a332: 10.7, a333: 10.7, a343: 10.7, a346: 10.7,
  a359: 10.6, a380: 12.5, b736: 5.7, b737: 5.7, b738: 5.7, b739: 5.7, b744: 11, b748: 11,
  b752: 7.3, b753: 7.3, b762: 9.3, b763: 9.3, b764: 9.3, b772: 11, b773: 11, b788: 9.8,
  b789: 9.8, bae146: 4.7, beluga: 9.6, q400: 7.9, pa28: 3.1,
  a306: 9.6, a310: 9.6, b712: 5, b733: 5.2, b77w: 11, md11: 10.6, md83: 5.1, md90: 5.1,
  f100: 5, e145: 4.1, crj200: 3.2, at72: 4.1, c130: 4.4, c17: 10.3,
};
const TRACK_SHARE = { light: 0.29, narrow: 0.17, wide: 0.18 };

/**
 * Gear under the fuselage beyond the nose and two mains: the A340's centre
 * leg, and the 747's and A380's body gear behind their wing gear. `aft` is how
 * far behind the mains it stands, as a share of length, when no part marks it.
 */
const BODY_GEAR = {
  a343: { track: 0, axles: 1, aft: 0.01 },
  a346: { track: 0, axles: 2, aft: 0.04 },
  md11: { track: 0, axles: 1, aft: 0.02 },
  a380: { track: 5.3, axles: 3, aft: 0.06 },
  b744: { track: 3.8, axles: 2, aft: 0.05 },
  b748: { track: 3.8, axles: 2, aft: 0.05 },
};

/** Wheel diameter as a share of length: [main, nose], and a floor for light types. */
const WHEEL = { light: [0.038, 0.03], narrow: [0.028, 0.019], wide: [0.019, 0.016] };
const LIGHT_WHEEL_MIN = [0.4, 0.35];
/** Belly height above the ground as a share of length, within sensible limits. */
const CLEARANCE = 0.045;
const CLEARANCE_RANGE = [0.5, 3.2];
/** The An-225 kneels low on its many short legs. */
const CLEARANCE_OVERRIDE = { an225: 1.8 };
/** Nacelles and flaps keep at least this share of length above the ground. */
const LOW_POINT_GAP = 0.012;
/** Where the nose leg stands behind the nose, as a share of length. */
const NOSE_GEAR_AT = 0.1;
/**
 * Where the mains stand ahead of the middle of the bounding box, as a share of
 * length. The models with marked wells put them within a percent or so either
 * side of it (the rear-engined CRJs a little further aft), which is closer
 * than the wing root can be measured on these sparse meshes.
 */
const MAIN_GEAR_AT = 0.005;
/** Sides of a wheel, fewer once a model carries more than `DENSE_WHEELS`. */
const WHEEL_SIDES = 8;
const DENSE_WHEEL_SIDES = 6;
const DENSE_WHEELS = 10;

/** The bounds, in the model frame, of every node matching `pattern`. */
function nodeBoxes(nodes, pattern, place) {
  const boxes = [];
  for (const [name, box] of Object.entries(nodes)) {
    if (!pattern?.test(name)) continue;
    const [a, b] = [place(box.lo), place(box.hi)];
    const lo = a.map((v, c) => Math.min(v, b[c]));
    const hi = a.map((v, c) => Math.max(v, b[c]));
    boxes.push({ lo, hi, centre: lo.map((v, c) => (v + hi[c]) / 2) });
  }
  return boxes;
}

const union = (boxes) => {
  const lo = [0, 1, 2].map((c) => Math.min(...boxes.map((b) => b.lo[c])));
  const hi = [0, 1, 2].map((c) => Math.max(...boxes.map((b) => b.hi[c])));
  return { lo, hi, centre: lo.map((v, c) => (v + hi[c]) / 2) };
};

/**
 * Where a pair of mirrored legs stands, from named parts: the mean lengthwise
 * position of both sides, and their mean spread. Parts straddling the
 * centreline (one well for both sides) still give the lengthwise position.
 */
function mirrored(boxes) {
  if (!boxes.length) return null;
  const sides = [boxes.filter((b) => b.centre[0] < 0), boxes.filter((b) => b.centre[0] >= 0)]
    .filter((s) => s.length)
    .map(union);
  return {
    y: sides.reduce((n, s) => n + s.centre[1], 0) / sides.length,
    x: sides.reduce((n, s) => n + Math.abs(s.centre[0]), 0) / sides.length,
  };
}

/** The lowest airframe surface near a point, seen from below, or `null` if none is there. */
function underside(triangles, x, y, radius) {
  // the lowest surface straight above (x, y): big triangles (Bluebell's wings)
  // have no vertex near the leg, so cast a ray down through each one
  let low = Infinity;
  for (let i = 0; i < triangles.length; i += 9) {
    const [ax, ay, az, bx, by, bz, cx, cy, cz] = triangles.slice(i, i + 9);
    const det = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy);
    if (Math.abs(det) < 1e-9) continue;
    const u = ((by - cy) * (x - cx) + (cx - bx) * (y - cy)) / det;
    const v = ((cy - ay) * (x - cx) + (ax - cx) * (y - cy)) / det;
    if (u < 0 || v < 0 || u + v > 1) continue;
    low = Math.min(low, u * az + v * bz + (1 - u - v) * cz);
  }
  if (Number.isFinite(low)) return low;
  // nothing straight above: the lowest vertex nearby
  for (let i = 0; i < triangles.length; i += 3) {
    if (Math.hypot(triangles[i] - x, triangles[i + 1] - y) < radius) low = Math.min(low, triangles[i + 2]);
  }
  return Number.isFinite(low) ? low : null;
}

/**
 * Where each leg stands and what it carries. Positions come from named parts
 * where a model has them and from proportions otherwise; the ground sits a
 * plausible clearance below the belly, and the attach plane at the highest
 * airframe underside over any leg, so no strut starts in thin air.
 */
function gearLayout(name, triangles, nodes, place, span, length, waist) {
  if (NO_GEAR.has(name)) return null;
  const hints = GEAR_NODES[name] ?? {};
  const kind = span < LIGHT_SPAN ? "light" : span > WIDE_SPAN ? "wide" : "narrow";
  const { lo, hi } = bounds(triangles);
  const wheel = WHEEL[kind].map((share, i) => Math.max(share * length, kind === "light" ? LIGHT_WHEEL_MIN[i] : 0));
  const tyres = nodeBoxes(nodes, hints.tyre, place);
  // tyres that are modelled say their own size
  if (tyres.length) wheel.fill(union(tyres).hi[2] - union(tyres).lo[2]);
  const [mainWheel, noseWheel] = wheel;
  const mainAxles = kind === "wide" || BOGIES.has(name) ? 2 : 1;
  const across = kind === "light" ? 1 : 2;
  const source = {};
  const legs = [];

  // nose leg(s)
  const noseBoxes = nodeBoxes(nodes, hints.nose, place);
  if (noseBoxes.length && hints.perNode) {
    for (const b of noseBoxes) legs.push({ x: b.centre[0], y: b.centre[1], d: noseWheel, across, axles: 1 });
  } else {
    const y = noseBoxes.length ? union(noseBoxes).centre[1] : hi[1] - NOSE_GEAR_AT * length;
    legs.push({ x: 0, y, d: noseWheel, across, axles: 1 });
  }
  source.nose = noseBoxes.length ? "nodes" : "proportion";

  // mains, and body gear behind them
  const body = BODY_GEAR[name];
  const mainBoxes = nodeBoxes(nodes, hints.main, place);
  const bodyAt = mirrored(nodeBoxes(nodes, hints.body, place));
  let mainY = mirrored(mainBoxes)?.y;
  source.main = mainY !== undefined ? "nodes" : bodyAt ? "nodes (body gear)" : "proportion";
  mainY ??= bodyAt ? bodyAt.y + body.aft * length : MAIN_GEAR_AT * length;
  const halfTrack = hints.x && mainBoxes.length ? mirrored(mainBoxes).x : (TRACK[name] ?? TRACK_SHARE[kind] * span) / 2;
  if (hints.perNode && mainBoxes.length) {
    for (const b of mainBoxes) legs.push({ x: b.centre[0], y: b.centre[1], d: mainWheel, across, axles: 1 });
  } else {
    for (const side of [-1, 1]) legs.push({ x: side * halfTrack, y: mainY, d: mainWheel, across, axles: mainAxles });
  }
  if (body) {
    const y = bodyAt?.y ?? mainY - body.aft * length;
    for (const side of body.track ? [-1, 1] : [0]) {
      legs.push({ x: (side * body.track) / 2, y, d: mainWheel, across: 2, axles: body.axles });
    }
  }

  const belly = waist.centre - waist.radius;
  const clearance =
    CLEARANCE_OVERRIDE[name] ?? Math.min(Math.max(CLEARANCE * length, CLEARANCE_RANGE[0]), CLEARANCE_RANGE[1]);
  const ground = Math.min(belly - clearance, lo[2] - LOW_POINT_GAP * length);
  // each strut must reach up into the airframe above it; one shared plane
  // means the higher ones (a wing's underside, say) set it for all
  // (the ray cast finds the surface itself, so the strut only tucks in a little)
  const reach = Math.max(0.6, 0.02 * length);
  const inset = Math.min(0.2 * waist.radius, 0.1);
  const attachZ = Math.min(
    waist.centre,
    Math.max(...legs.map((leg) => (underside(triangles, leg.x, leg.y, reach) ?? belly) + inset)),
  );
  return { legs, ground, attachZ, source, kind };
}

/**
 * Builds the gear mesh: per leg a square strut down from `attachZ`, wheels on
 * either side of it (or one wheel round it on light aircraft), and on bogies a
 * beam along the length carrying the axles. Faces are wound outward and carry
 * their own normals: flat on struts and caps, rounded on the treads.
 */
function gearMesh({ legs, ground, attachZ }) {
  const positions = [];
  const normals = [];
  const indices = [];
  const sides = legs.reduce((n, l) => n + l.across * l.axles, 0) > DENSE_WHEELS ? DENSE_WHEEL_SIDES : WHEEL_SIDES;
  const vertex = (p, n) => {
    positions.push(...p);
    normals.push(...n);
    return positions.length / 3 - 1;
  };
  // wind each triangle so its face points the way its normals do
  const triangle = (a, b, c) => {
    const p = (i) => positions.slice(i * 3, i * 3 + 3);
    const [pa, pb, pc] = [p(a), p(b), p(c)];
    const u = pb.map((v, k) => v - pa[k]);
    const w = pc.map((v, k) => v - pa[k]);
    const face = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
    const n = [0, 1, 2].map((k) => normals[a * 3 + k] + normals[b * 3 + k] + normals[c * 3 + k]);
    if (face[0] * n[0] + face[1] * n[1] + face[2] * n[2] < 0) indices.push(a, c, b);
    else indices.push(a, b, c);
  };
  const quad = (corners, n) => {
    const [a, b, c, d] = corners.map((p) => vertex(p, n));
    triangle(a, b, c);
    triangle(a, c, d);
  };
  /** An axis-aligned box, leaving out the faces named in `skip` (e.g. "+z"). */
  const box = (lo, hi, skip = []) => {
    for (let axis = 0; axis < 3; axis++) {
      for (const sign of [-1, 1]) {
        if (skip.includes(`${sign < 0 ? "-" : "+"}${"xyz"[axis]}`)) continue;
        const [u, v] = [0, 1, 2].filter((c) => c !== axis);
        const at = sign < 0 ? lo[axis] : hi[axis];
        const corner = (a, b) => {
          const p = [0, 0, 0];
          p[axis] = at;
          p[u] = a;
          p[v] = b;
          return p;
        };
        const n = [0, 0, 0];
        n[axis] = sign;
        quad([corner(lo[u], lo[v]), corner(hi[u], lo[v]), corner(hi[u], hi[v]), corner(lo[u], hi[v])], n);
      }
    }
  };
  /** A wheel turning about x, with a cap on each side listed in `caps` (-1, 1). */
  const wheel = (cx, cy, cz, radius, halfWidth, caps) => {
    // a flat at the bottom, so the tread rests on the ground plane
    const angle = (k) => (2 * Math.PI * (k + 0.5)) / sides - Math.PI / 2;
    // the tread is smooth, so neighbouring faces share their edge vertices
    const ring = (x) =>
      Array.from({ length: sides }, (_, k) => {
        const t = angle(k);
        return vertex([x, cy + radius * Math.cos(t), cz + radius * Math.sin(t)], [0, Math.cos(t), Math.sin(t)]);
      });
    const [inner, outer] = [ring(cx - halfWidth), ring(cx + halfWidth)];
    for (let k = 0; k < sides; k++) {
      const next = (k + 1) % sides;
      triangle(inner[k], inner[next], outer[next]);
      triangle(inner[k], outer[next], outer[k]);
    }
    for (const side of caps) {
      const x = cx + side * halfWidth;
      const rim = Array.from({ length: sides }, (_, k) =>
        vertex([x, cy + radius * Math.cos(angle(k)), cz + radius * Math.sin(angle(k))], [side, 0, 0]),
      );
      for (let k = 1; k < sides - 1; k++) triangle(rim[0], rim[k], rim[k + 1]);
    }
  };

  for (const leg of legs) {
    // the radius whose flat bottom sits on the ground
    const radius = leg.d / 2;
    const axleZ = ground + radius * Math.cos(Math.PI / sides);
    const halfWidth = 0.18 * leg.d;
    // the strut fills the gap between a pair of wheels
    const half = 0.15 * leg.d;
    if (leg.across === 1) {
      box([leg.x - half, leg.y - half, axleZ], [leg.x + half, leg.y + half, attachZ], ["+z", "-z"]);
      wheel(leg.x, leg.y, axleZ, radius, Math.max(halfWidth, half * 1.4), [-1, 1]);
      continue;
    }
    const pitch = 1.15 * leg.d;
    const run = (leg.axles - 1) * pitch;
    if (leg.axles > 1) {
      const beam = 0.12 * leg.d;
      box([leg.x - half, leg.y - run / 2 - 0.35 * leg.d, axleZ - beam], [leg.x + half, leg.y + run / 2 + 0.35 * leg.d, axleZ + beam], ["+z"]);
      box([leg.x - half * 0.8, leg.y - half * 0.8, axleZ + beam], [leg.x + half * 0.8, leg.y + half * 0.8, attachZ], ["+z", "-z"]);
    } else {
      box([leg.x - half, leg.y - half, axleZ - 0.3 * radius], [leg.x + half, leg.y + half, attachZ], ["+z"]);
    }
    for (let a = 0; a < leg.axles; a++) {
      const y = leg.y - run / 2 + a * pitch;
      for (const side of [-1, 1]) wheel(leg.x + side * (half + halfWidth), y, axleZ, radius, halfWidth, [side]);
    }
  }
  return {
    points: Float32Array.from(positions),
    normals: normalBytes(normals),
    indices: Uint16Array.from(indices),
  };
}

/** Fills the top-down outline of a model into an alpha mask. */
function silhouette(triangles, size, cellPx) {
  const scale = (cellPx * 0.94) / size;
  const supersample = 3;
  const n = cellPx * supersample;
  const mask = new Uint8Array(n * n);
  const toPixel = (x, y) => [n / 2 + x * scale * supersample, n / 2 - y * scale * supersample];
  for (let t = 0; t < triangles.length; t += 9) {
    const p = [0, 1, 2].map((c) => toPixel(triangles[t + c * 3], triangles[t + c * 3 + 1]));
    const minX = Math.max(0, Math.floor(Math.min(...p.map((v) => v[0]))));
    const maxX = Math.min(n - 1, Math.ceil(Math.max(...p.map((v) => v[0]))));
    const minY = Math.max(0, Math.floor(Math.min(...p.map((v) => v[1]))));
    const maxY = Math.min(n - 1, Math.ceil(Math.max(...p.map((v) => v[1]))));
    const area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
    if (Math.abs(area) < 1e-9) continue;
    for (let y = minY; y <= maxY; y++) {
      for (let x = minX; x <= maxX; x++) {
        const px = x + 0.5, py = y + 0.5;
        const w0 = ((p[1][0] - p[0][0]) * (py - p[0][1]) - (px - p[0][0]) * (p[1][1] - p[0][1])) / area;
        const w1 = ((px - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (py - p[0][1])) / area;
        if (w0 >= 0 && w1 >= 0 && w0 + w1 <= 1) mask[y * n + x] = 1;
      }
    }
  }
  const out = new Uint8Array(cellPx * cellPx);
  for (let y = 0; y < cellPx; y++) {
    for (let x = 0; x < cellPx; x++) {
      let hit = 0;
      for (let dy = 0; dy < supersample; dy++) {
        for (let dx = 0; dx < supersample; dx++) hit += mask[(y * supersample + dy) * n + x * supersample + dx];
      }
      out[y * cellPx + x] = Math.round((hit / (supersample * supersample)) * 255);
    }
  }
  return out;
}

/**
 * A silhouette grown by `radius` into a cell padded by `pad`: each pixel takes
 * the strongest source pixel within reach, faded over the last pixel of the
 * radius, so the border is even all round and its edge anti-aliased.
 */
function outline(mask, cellPx, pad, radius) {
  const size = cellPx + 2 * pad;
  const reach = [];
  for (let dy = -radius - 1; dy <= radius + 1; dy++) {
    for (let dx = -radius - 1; dx <= radius + 1; dx++) {
      const weight = Math.min(1, Math.max(0, radius + 0.5 - Math.hypot(dx, dy)));
      if (weight > 0) reach.push(dx, dy, weight);
    }
  }
  const out = new Uint8Array(size * size);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let best = 0;
      for (let k = 0; k < reach.length && best < 255; k += 3) {
        const sx = x - pad + reach[k];
        const sy = y - pad + reach[k + 1];
        if (sx < 0 || sy < 0 || sx >= cellPx || sy >= cellPx) continue;
        best = Math.max(best, mask[sy * cellPx + sx] * reach[k + 2]);
      }
      out[y * size + x] = Math.round(best);
    }
  }
  return out;
}

const crcTable = Array.from({ length: 256 }, (_, i) => {
  let c = i;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};

/** Minimal RGBA PNG writer: white pixels carrying the mask as alpha. */
function png(width, height, alpha) {
  const raw = Buffer.alloc(height * (width * 4 + 1));
  for (let y = 0; y < height; y++) {
    const row = y * (width * 4 + 1);
    for (let x = 0; x < width; x++) {
      const at = row + 1 + x * 4;
      raw[at] = raw[at + 1] = raw[at + 2] = 255;
      raw[at + 3] = alpha[y * width + x];
    }
  }
  const chunk = (type, data) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, crc]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 6; // RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const meshes = [];
const index = { models: {}, types: MODELS, icons: ICON_MODELS, lods: LODS, icon: { cell: ICON, names: [] } };
const icons = [];
const gearRows = [];

/**
 * Appends one mesh to `meshes.bin` and returns where its sections start.
 * Every section starts 4-byte aligned, so the frontend can map typed arrays
 * straight onto the file without copying.
 */
function append({ points, normals, indices }) {
  const pad = (n) => Buffer.alloc((4 - (n % 4)) % 4);
  const raw = (a) => Buffer.from(a.buffer, a.byteOffset, a.byteLength);
  const base = meshes.reduce((n, b) => n + b.length, 0);
  const normalsAt = base + points.byteLength;
  const indicesAt = normalsAt + normals.byteLength + pad(normals.byteLength).length;
  meshes.push(Buffer.concat([raw(points), raw(normals), pad(normals.byteLength), raw(indices), pad(indices.byteLength)]));
  return {
    positions: base,
    normals: normalsAt,
    indices: indicesAt,
    vertices: points.length / 3,
    triangles: indices.length / 3,
  };
}

const range = (lo, hi) => `${lo.toFixed(1)}..${hi.toFixed(1)}`.padEnd(12);

/** Per-triangle livery parts for a flat triangle list. */
function partsOf(triangles, span, length, waist) {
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

/**
 * A Bluebell airframe in the model frame, centred on its bounding box like `orient`. It is
 * already in metres, and truer to the type than a few of Flightradar24's (whose A340-300 is 5 %
 * too long and ATR 42 has the ATR 72's wings), so it keeps its own size.
 */
function bluebellAirframe(read) {
  const { lo, hi, size } = bounds(read.points);
  const points = Float32Array.from(read.points, (v, i) => v - (lo[i % 3] + hi[i % 3]) / 2);
  const normals = Float32Array.from(read.normals);
  const triangles = new Float32Array(read.triangles.length * 9);
  const cornerNormals = new Float32Array(read.triangles.length * 9);
  read.triangles.forEach((f, t) =>
    f.forEach((v, c) => {
      for (let k = 0; k < 3; k++) {
        triangles[t * 9 + c * 3 + k] = points[v * 3 + k];
        cornerNormals[t * 9 + c * 3 + k] = normals[v * 3 + k];
      }
    }),
  );
  return { points, normals, faces: read.triangles, triangles, cornerNormals, size };
}

const report = [];
for (const name of ALL) {
  let fr24 = null;
  let bb = null;
  try {
    if (!BLUEBELL_ONLY.has(name)) {
      const read = readTriangles(await source(name));
      fr24 = { ...orient(read.positions, read.normals), nodes: read.nodes };
    }
    const raw = BLUEBELL[name] && readBluebell(BLUEBELL[name]);
    if (raw) bb = { raw, ...bluebellAirframe(raw) };
  } catch (e) {
    console.warn(`skipped ${name}: ${e.message}`);
    continue;
  }
  if (!fr24 && !bb) {
    console.warn(`skipped ${name}: no source`);
    continue;
  }
  // the airframe drawn: Bluebell's where it has one
  const triangles = bb ? bb.triangles : fr24.positions;
  const normals = bb ? bb.cornerNormals : fr24.normals;
  const { size } = bounds(triangles);
  const [span, length] = size;
  // Flightradar24's named gear parts, moved onto a Bluebell airframe of another size
  const fr24Size = fr24 && bounds(fr24.positions).size;
  const place = fr24 && ((p) => fr24.place(p).map((v, c) => (v * size[c]) / fr24Size[c]));
  const waist = waistline(triangles, span, length);
  const parts = partsOf(triangles, span, length, waist);

  const tally = parts.reduce((n, p) => ({ ...n, [p]: (n[p] ?? 0) + 1 }), {});
  const model = { size: Number(Math.max(span, length).toFixed(2)), span: Number(span.toFixed(2)), length: Number(length.toFixed(2)), lods: [] };
  LODS.forEach((target, lod) => {
    let packed;
    if (bb && lod === LODS.length - 1 && bb.faces.length <= BLUEBELL_MAX) {
      // the near level is Bluebell's own mesh, as authored
      packed = pack(bb.points, bb.normals, bb.faces.map((v, t) => ({ v, part: parts[t] })));
    } else {
      const { points, normals: merged, faces } = decimate(triangles, normals, parts, target);
      packed = pack(points, merged, faces);
    }
    model.lods.push({ ...append(packed), parts: packed.ranges });
  });
  // the gear goes after the model's levels of detail, so adding it moves no
  // offsets but those of the models after it
  const layout = gearLayout(name, triangles, fr24?.nodes ?? {}, place, span, length, waist);
  if (layout) {
    const mesh = gearMesh(layout);
    model.gear = { ...append(mesh), attachZ: Number(layout.attachZ.toFixed(3)) };
    const air = bounds(triangles);
    const gear = bounds(mesh.points);
    // retracting scales about the attach plane, which only works from below it
    if (gear.hi[2] > layout.attachZ + 1e-3) throw new Error(`${name}: gear rises above its attach plane`);
    gearRows.push(
      `${name.padEnd(10)} ${layout.kind.padEnd(7)} ${String(layout.legs.length).padStart(2)} legs ` +
        `${String(model.gear.triangles).padStart(4)} tris  ` +
        `x ${range(gear.lo[0], gear.hi[0])} y ${range(gear.lo[1], gear.hi[1])} z ${range(gear.lo[2], gear.hi[2])}` +
        `| airframe x ${range(air.lo[0], air.hi[0])} y ${range(air.lo[1], air.hi[1])} z ${range(air.lo[2], air.hi[2])}` +
        `| belly ${(waist.centre - waist.radius).toFixed(1)}  ` +
        `nose:${layout.source.nose} main:${layout.source.main}`,
    );
  }
  index.models[name] = model;
  index.icon.names.push(name);
  icons.push(silhouette(triangles, Math.max(span, length), ICON));
  console.log(
    `${name.padEnd(10)} ${String(triangles.length / 9).padStart(6)} tris  ->  ` +
      model.lods.map((l) => String(l.triangles).padStart(5)).join(" / ") +
      `   ${span.toFixed(1)} x ${length.toFixed(1)} m   ` +
      PARTS.filter((p) => tally[p]).map((p) => `${p}:${Math.round((tally[p] / parts.length) * 100)}%`).join(" "),
  );
  report.push({
    name,
    source: bb ? (fr24 ? "bluebell+fr24" : "bluebell") : "fr24",
    file: bb?.raw.file,
    lods: model.lods.map((l) => l.triangles),
    span: model.span,
    length: model.length,
    fr24: fr24Size && [Number(fr24Size[0].toFixed(2)), Number(fr24Size[1].toFixed(2))],
    gearDropped: bb?.raw.gearTriangles,
    hiddenDropped: bb?.raw.hiddenTriangles,
  });
}
console.log(`\nlanding gear (model frame, metres):\n${gearRows.join("\n")}`);

const columns = Math.ceil(Math.sqrt(icons.length));
const rows = Math.ceil(icons.length / columns);
const atlas = new Uint8Array(columns * ICON * rows * ICON);
icons.forEach((mask, i) => {
  const [cx, cy] = [(i % columns) * ICON, Math.floor(i / columns) * ICON];
  for (let y = 0; y < ICON; y++) {
    atlas.set(mask.subarray(y * ICON, y * ICON + ICON), (cy + y) * columns * ICON + cx);
  }
});
index.icon.columns = columns;

const OUTLINE_CELL = ICON + 2 * OUTLINE_PAD;
const outlines = new Uint8Array(columns * OUTLINE_CELL * rows * OUTLINE_CELL);
icons.forEach((mask, i) => {
  const grown = outline(mask, ICON, OUTLINE_PAD, OUTLINE_RADIUS);
  const [cx, cy] = [(i % columns) * OUTLINE_CELL, Math.floor(i / columns) * OUTLINE_CELL];
  for (let y = 0; y < OUTLINE_CELL; y++) {
    outlines.set(grown.subarray(y * OUTLINE_CELL, (y + 1) * OUTLINE_CELL), (cy + y) * columns * OUTLINE_CELL + cx);
  }
});
index.icon.outline = { cell: OUTLINE_CELL, pad: OUTLINE_PAD };

/** Writes a file only if it changed, so an unchanged atlas leaves its .ktx2 current. */
const update = (url, bytes) => {
  if (existsSync(url) && Buffer.compare(readFileSync(url), bytes) === 0) return;
  if (url.href.startsWith(ATLASES.href) && !SCRATCH) {
    console.warn(`${url.pathname} changed: run scripts/compress-textures.mjs to remake its .ktx2`);
  }
  writeFileSync(url, bytes);
};
mkdirSync(OUT, { recursive: true });
mkdirSync(ATLASES, { recursive: true });
update(new URL("meshes.bin", OUT), Buffer.concat(meshes));
update(new URL("icons.png", ATLASES), png(columns * ICON, rows * ICON, atlas));
const outlinePng = png(columns * OUTLINE_CELL, rows * OUTLINE_CELL, outlines);
update(new URL("icons-outline.png", ATLASES), outlinePng);
update(new URL("index.json", OUT), Buffer.from(JSON.stringify(index)));
if (SCRATCH) writeFileSync(new URL("report.json", OUT), JSON.stringify(report, null, 1));
console.log(
  `\n${index.icon.names.length} models · meshes.bin ${(Buffer.concat(meshes).length / 1024).toFixed(0)} KB · ` +
    `icons.png ${(png(columns * ICON, rows * ICON, atlas).length / 1024).toFixed(0)} KB (${columns}x${rows}) · ` +
    `icons-outline.png ${(outlinePng.length / 1024).toFixed(0)} KB`,
);
