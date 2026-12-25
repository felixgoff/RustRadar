// Reads an AC3D model (`.ac`, FlightGear's form): its objects' triangles with texture coordinates,
// their normals smoothed across edges flatter than the object's crease.

/**
 * Per object: its name, its texture's file name ("" for none) and flat triangle arrays: positions
 * (x, y up, z), normals and uvs (v from the top, as a picture's rows run), and a colour (0-255).
 */
export function readAc3d(text) {
  const lines = text.split(/\r?\n/);
  const materials = [];
  const objects = [];
  let object = null;
  for (let i = 0; i < lines.length; i++) {
    const [key, ...words] = lines[i].trim().split(/\s+/);
    if (key === "MATERIAL") {
      const at = words.indexOf("rgb");
      materials.push(words.slice(at + 1, at + 4).map((c) => Math.round(255 * Number(c))));
    } else if (key === "OBJECT") object = { name: "", texture: "", crease: 45, points: [], faces: [] };
    else if (key === "name" || key === "texture") object[key] = words.join(" ").replaceAll('"', "");
    else if (key === "crease") object.crease = Number(words[0]);
    // (the text of `data` may look like anything)
    else if (key === "data") i++;
    else if (key === "loc" || key === "rot") throw new Error(`${object.name}: a placed object`);
    else if (key === "numvert") {
      for (let left = Number(words[0]); left > 0; left--) object.points.push(lines[++i].trim().split(/\s+/).map(Number));
    } else if (key === "SURF") {
      // (surfaces of type 1 and 2 are lines)
      const polygon = (Number(words[0]) & 0xf) === 0;
      let material = 0;
      while (!lines[++i].startsWith("refs")) if (lines[i].startsWith("mat")) material = Number(lines[i].split(/\s+/)[1]);
      const refs = [];
      for (let left = Number(lines[i].split(/\s+/)[1]); left > 0; left--) refs.push(lines[++i].trim().split(/\s+/).map(Number));
      if (polygon) for (let k = 1; k + 1 < refs.length; k++) object.faces.push({ corners: [refs[0], refs[k], refs[k + 1]], material });
    } else if (key === "kids") {
      if (object.faces.length) objects.push(triangles(object, materials));
    }
  }
  return objects;
}

function triangles({ name, texture, crease, points, faces }, materials) {
  const around = new Map();
  for (const face of faces) {
    const [a, b, c] = face.corners.map(([i]) => points[i]);
    const [u, w] = [b, c].map((p) => p.map((x, k) => x - a[k]));
    // twice the area long: a large face weighs more in its corners' normals
    face.normal = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
    face.length = Math.hypot(...face.normal) || 1;
    for (const [i] of face.corners) around.set(i, [...(around.get(i) ?? []), face]);
  }
  const smooth = Math.cos((crease * Math.PI) / 180);
  const out = { name, texture, positions: [], normals: [], uvs: [], colors: [] };
  for (const face of faces) {
    for (const [i, u, v] of face.corners) {
      const normal = [0, 0, 0];
      for (const other of around.get(i)) {
        const dot = face.normal.reduce((sum, x, k) => sum + x * other.normal[k], 0) / (face.length * other.length);
        if (other === face || dot > smooth) for (let k = 0; k < 3; k++) normal[k] += other.normal[k];
      }
      const length = Math.hypot(...normal) || 1;
      out.positions.push(...points[i]);
      out.normals.push(...normal.map((x) => x / length));
      out.uvs.push(u, 1 - v);
    }
    out.colors.push(...materials[face.material]);
  }
  return out;
}
