#!/usr/bin/env node
// The map's images as GPU textures ready to use: Basis Universal in KTX2
// files (assets/realistic/*.ktx2, assets/aircraft/*.ktx2), each with its mip
// levels made, which the app turns into whatever compressed format the GPU
// takes (BC7 on desktops, ASTC on phones and Apple's) on its worker pool:
// crates/map/src/textures.rs. A quarter of the memory of the images' own pixels, and no
// mipmaps to make as they load.
//
//   node scripts/compress-textures.mjs path/to/@loaders.gl/textures/dist/libs [part of a file's name]
//
// From the images in textures/realistic/ (scripts/realistic-textures.py, pbr-textures.py,
// earth-texture.py, night-texture.py, sea-texture.py and water-texture.py make them) and the aircraft's icon
// atlases in textures/aircraft/ (scripts/aircraft/build.mjs). Each texture
// array is one file, its layers in the order the shaders index them
// (BUILDING_TEXTURES and TREE_TEXTURES in crates/map/src/textures.rs, GROUND_TEXTURES in
// crates/scene/src/ground.rs, read from there). Colours are
// UASTC (near lossless) in sRGB; normal maps, masks and the icons UASTC, as
// data; the two pictures of the whole Earth ETC1S (a fifth of the size, as
// good as their own detail). Uses the Basis Universal encoder loaders.gl
// ships (`npm pack @loaders.gl/textures@4.5.5`, unpacked anywhere), and Pillow
// (python3) to read the images.

import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { isMainThread, parentPort, Worker, workerData } from "node:worker_threads";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const LIBS = `${process.argv[2]}/`;
if (!process.argv[2]) throw new Error("usage: compress-textures.mjs path/to/@loaders.gl/textures/dist/libs [part of a file's name]");

/** An image's pixels, RGBA, through Pillow. */
function pixels(path) {
  const code = "import sys; from PIL import Image; im = Image.open(sys.argv[1]).convert('RGBA'); sys.stdout.write(f'{im.width} {im.height}\\n'); sys.stdout.flush(); sys.stdout.buffer.write(im.tobytes())";
  const out = spawnSync("python3", ["-I", "-c", code, path], { maxBuffer: 1 << 30 });
  if (out.status !== 0) throw new Error(`${path}: ${out.stderr}`);
  const nl = out.stdout.indexOf(10);
  const [width, height] = out.stdout.subarray(0, nl).toString().split(" ").map(Number);
  return { width, height, data: new Uint8Array(out.stdout.subarray(nl + 1)) };
}

/** The encoder's settings for each kind of image. */
const KINDS = {
  color: { uastc: true, srgb: true },
  normal: { uastc: true, normal: true },
  data: { uastc: true },
  earth: { uastc: false, srgb: true },
};

async function encoder() {
  // (a script, not a module: its package says its .js files are modules)
  const source = readFileSync(`${LIBS}basis_encoder.js`, "utf8");
  const BASIS = new Function("require", "__dirname", `${source}\nreturn BASIS;`)(createRequire(import.meta.url), LIBS);
  const module = await BASIS({ wasmBinary: readFileSync(`${LIBS}basis_encoder.wasm`) });
  module.initializeBasis();
  return module;
}

/** Equally sized images as one KTX2 file (an array when more than one), with all its mip levels. */
function encode(module, images, kind) {
  const o = KINDS[kind];
  const e = new module.BasisEncoder();
  try {
    e.setStatusOutput(false);
    e.setCreateKTX2File(true);
    if (images.length > 1) e.setTexType(module.basis_texture_type.cBASISTexType2DArray.value);
    images.forEach((image, i) => e.setSliceSourceImage(i, image.data, image.width, image.height, module.ldr_image_type.cRGBA32.value));
    e.setUASTC(o.uastc);
    if (o.normal) {
      e.setNormalMapPreset();
      e.setMipRenormalize(true);
    } else {
      e.setPerceptual(Boolean(o.srgb));
      e.setMipSRGB(Boolean(o.srgb));
    }
    e.setKTX2AndBasisSRGBTransferFunc(Boolean(o.srgb));
    e.setMipGen(true);
    e.setMipSmallestDimension(1);
    if (o.uastc) {
      e.setPackUASTCFlags(2);
      e.setKTX2UASTCSupercompression(true);
    } else {
      e.setQualityLevel(255);
      e.setETC1SCompressionLevel(2);
    }
    const { width, height } = images[0];
    const out = new Uint8Array(images.length * width * height * 4 * 2 + (1 << 20));
    const n = e.encode(out);
    if (!n) throw new Error("the encoder made nothing");
    return out.slice(0, n);
  } finally {
    e.delete();
  }
}

/** The names a Rust `pub const NAME: [&str; N] = [...]` lists, in order. */
function listIn(source, name) {
  const m = source.match(new RegExp(`pub const ${name}: \\[&str; \\d+\\] = \\[([^\\]]*)\\]`));
  if (!m) throw new Error(`no ${name}`);
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
}

/** Every file to make: its path, its images and their kind. */
function jobs() {
  const lists = ["map/src/textures.rs", "scene/src/ground.rs"].map((f) => readFileSync(`${ROOT}crates/${f}`, "utf8")).join("\n");
  const src = (name) => `${ROOT}textures/realistic/${name}`;
  const out = (name) => `${ROOT}assets/realistic/${name}.ktx2`;
  const set = (list, kind, as) => ({ out: out(`${list.toLowerCase().replace("_textures", "")}.${kind}`), images: listIn(lists, list).map((n) => src(`${n}.${kind}.webp`)), kind: as });
  return [
    set("BUILDING_TEXTURES", "color", "color"),
    set("BUILDING_TEXTURES", "normal", "normal"),
    set("BUILDING_TEXTURES", "mask", "data"),
    set("BUILDING_TEXTURES", "glow", "data"),
    set("GROUND_TEXTURES", "color", "color"),
    // (its blue is the roughness, not the third axis)
    set("GROUND_TEXTURES", "normal", "data"),
    set("TREE_TEXTURES", "color", "color"),
    set("TREE_TEXTURES", "normal", "normal"),
    set("TREE_TEXTURES", "mask", "data"),
    { out: out("water.normal"), images: [src("water.normal.webp")], kind: "normal" },
    { out: out("tree-volume.normal"), images: [src("tree-volume.normal.webp")], kind: "normal" },
    { out: out("earth.color"), images: [src("earth.color.webp")], kind: "earth" },
    { out: out("earth.night"), images: [src("earth.night.webp")], kind: "earth" },
    { out: `${ROOT}assets/aircraft/icons.ktx2`, images: [`${ROOT}textures/aircraft/icons.png`], kind: "data" },
    { out: `${ROOT}assets/aircraft/icons-outline.ktx2`, images: [`${ROOT}textures/aircraft/icons-outline.png`], kind: "data" },
  ];
}

if (isMainThread) {
  const todo = jobs().filter((job) => job.out.includes(process.argv[3] ?? ""));
  const threads = Math.max(1, Math.min(todo.length, cpus().length));
  let next = 0;
  let failed = false;
  await Promise.all(
    Array.from({ length: threads }, async () => {
      while (next < todo.length) {
        const job = todo[next++];
        const started = performance.now();
        const result = await new Promise((resolve, reject) => {
          const worker = new Worker(fileURLToPath(import.meta.url), { workerData: job, argv: process.argv.slice(2) });
          worker.once("message", resolve);
          worker.once("error", reject);
        }).catch((error) => ({ error: String(error) }));
        if (result.error) {
          failed = true;
          console.error(`${job.out}: ${result.error}`);
          continue;
        }
        console.log(`${job.out.slice(ROOT.length)}: ${job.images.length} image(s), ${(result.bytes / 1024).toFixed(0)} KiB, ${((performance.now() - started) / 1000).toFixed(1)} s`);
      }
    }),
  );
  if (failed) process.exit(1);
} else {
  const module = await encoder();
  const images = workerData.images.map(pixels);
  const sizes = new Set(images.map((i) => `${i.width}x${i.height}`));
  if (sizes.size > 1) throw new Error(`images of different sizes: ${[...sizes].join(", ")}`);
  const bytes = encode(module, images, workerData.kind);
  writeFileSync(workerData.out, bytes);
  parentPort.postMessage({ bytes: bytes.length });
}
