// Reads the airframes of the Bluebell CSL package (github.com/oktal3700/bluebell, CC0 text
// files; its textures are licensed separately and are not used): hand-built low-poly X-Plane
// OBJ8 models of a couple of thousand triangles with authored smooth normals.
//
// Only the static airframe at rest is kept. The landing gear (everything animated by the gear,
// tyre or nose-wheel datarefs) is dropped, because RustRadar draws its own retracting gear;
// lights and smoke carry no triangles; parts shown only in some state (spinning-propeller discs,
// touchdown smoke) are kept or dropped as they stand with every dataref at 0.
import { readdirSync, readFileSync, existsSync } from "node:fs";

export const BLUEBELL_DIR = process.env.BLUEBELL ?? new URL("../../../oktal3700/bluebell/", import.meta.url).pathname;

/** Datarefs that move the landing gear (not its doors, which sit closed at rest). */
const GEAR = /controls\/(gear|nws)_ratio$|\/gear\//;

/**
 * The type directory's most common geometry (liveries share it, but a type can come in a few
 * variants, winglets or not, and the variant most liveries use is the one to take).
 */
function pickFile(dir) {
  const files = readdirSync(dir).filter((f) => f.endsWith(".obj")).sort();
  const groups = new Map();
  for (const f of files) {
    const text = readFileSync(`${dir}/${f}`, "latin1");
    const counts = /^POINT_COUNTS .*$/m.exec(text)?.[0] ?? "";
    if (!groups.has(counts)) groups.set(counts, []);
    groups.get(counts).push(f);
  }
  const best = [...groups.values()].sort((a, b) => b.length - a.length)[0];
  return `${dir}/${best[0]}`;
}

/**
 * One type's airframe (a type directory, or one .obj in it where the variants differ in kind), in X-Plane's axes turned into RustRadar's (x right, y nose, z up; X-Plane
 * has +y up and -z forward, a rotation, so winding is unchanged), uncentred and unscaled.
 * Returns shared vertices (`points`, `normals`) and the kept triangles as index triples, plus
 * how many triangles were dropped as gear.
 */
export function readBluebell(type) {
  const path = `${BLUEBELL_DIR}/${type}`;
  if (!existsSync(path)) return null;
  const file = type.endsWith(".obj") ? path : pickFile(path);
  const lines = readFileSync(file, "latin1").split(/\r?\n/);
  const vt = [];
  const idx = [];
  // per open ANIM block: does it move the gear, is it hidden at rest
  const stack = [{ gear: false, hidden: false }];
  const draws = [];
  let lods = 0;
  for (const line of lines) {
    const w = line.trim().split(/\s+/);
    switch (w[0]) {
      case "VT":
        vt.push(w.slice(1, 7).map(Number));
        break;
      case "IDX10":
      case "IDX":
        for (const v of w.slice(1)) idx.push(Number(v));
        break;
      case "ATTR_LOD":
        lods++;
        break;
      case "ANIM_begin":
        stack.push({ ...stack[stack.length - 1] });
        break;
      case "ANIM_end":
        stack.pop();
        break;
      case "ANIM_hide":
      case "ANIM_show": {
        // the last matching command wins; at rest every dataref reads 0
        const [lo, hi] = [Number(w[1]), Number(w[2])];
        if (lo <= 0 && 0 <= hi) stack[stack.length - 1].hidden = w[0] === "ANIM_hide";
        break;
      }
      case "TRIS": {
        // only the first (closest) level of detail
        if (lods > 1) break;
        const top = stack[stack.length - 1];
        draws.push({ offset: Number(w[1]), count: Number(w[2]), gear: top.gear, hidden: top.hidden });
        break;
      }
      default:
        if (w[0].startsWith("ANIM_") && GEAR.test(w[w.length - 1])) stack[stack.length - 1].gear = true;
    }
  }
  const faces = [];
  let gearTriangles = 0;
  let hiddenTriangles = 0;
  for (const d of draws) {
    if (d.gear) gearTriangles += d.count / 3;
    else if (d.hidden) hiddenTriangles += d.count / 3;
    else for (let i = d.offset; i < d.offset + d.count; i += 3) faces.push([idx[i], idx[i + 1], idx[i + 2]]);
  }
  // keep only the vertices the kept triangles use, welding those that differ only in texture
  // coordinates (their normals as finely as they ship, signed bytes)
  const remap = new Map();
  const points = [];
  const normals = [];
  const triangles = faces.map((f) =>
    f.map((v) => {
      const [x, y, z, nx, ny, nz] = vt[v];
      const len = Math.hypot(nx, ny, nz) || 1;
      const key = [x, y, z, ...[nx, ny, nz].map((n) => Math.round((n / len) * 127))].join(",");
      if (!remap.has(key)) {
        remap.set(key, points.length / 3);
        points.push(x, -z, y);
        normals.push(nx, -nz, ny);
      }
      return remap.get(key);
    }),
  );
  return { file: file.slice(BLUEBELL_DIR.length + 1), points, normals, triangles, gearTriangles, hiddenTriangles };
}
