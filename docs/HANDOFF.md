# Handover (2026-12-24)

## Where things stand

- v1.0.5 shipped the Bluebell aircraft, painted runways and taxiways, and a natural day palette.
- After it, the realistic map's night was rebuilt (commits `e8dfcf7..dfc79c0`), released since.
- City lights seen from any distance and the new app icon (`bbc552b`) went to `main` after v1.0.7.
  `dev` then fixes what glitched while the camera moves (pale squares, squares that did not match,
  names and cards popping) and shrinks aircraft with the globe; the
  [releases page](https://github.com/felixgoff/RustRadar/releases) shows what is out.
- At `dfc79c0`, on Linux with SwiftShader: clippy clean, 3226 tests passed, 0 failed, 29 ignored
  (the ignored ones include the live network tests).
- The dark and satellite maps were not meant to change, and their screenshots stayed identical.

## Never verified

- **The crash dialog** on Linux with a real `zenity` (a stand-in was used).
- **What the scanned materials cost on a phone** (up to three more texture reads on airport models).
- **What the corner shading costs on a phone**: it keeps the multisampled depth buffer after the map
  pass, which phone GPUs would rather throw away.

- **The OpenStreetMap airport download** (Overpass). The machine that built it could not reach
  Overpass. The parser is tested on saved data. Try the ignored live test in
  `crates/backend/src/airport_osm.rs`, then open the app at SFO or Arlanda and wait for the
  terminals and apron lights.
- **Real GPUs and phones.** All pictures and timings come from a software renderer. Frame rate,
  battery use and the OpenGL ES backend (some Android devices) are untested.
- **FAA runway lights end to end.** No app test fetches NASR; the parts are tested separately.

## The native interfaces: how they work

iPhone and Mac use SwiftUI, Windows uses WinUI 3. Linux, Android, iOS 15, macOS 11 and 12, and any
system where the native one cannot start use the interface egui draws (`crates/app/src/ui`), which
`RUSTRADAR_UI=egui` also forces on the desktop.

- `crates/app/src/native.rs` is the bridge; `native/detail.rs` has the details of what is picked,
  `native/pages.rs` the filters, API keys, shortcuts and notices. `Model::document` describes everything on screen as
  JSON; `Model::action` turns a command (`{"do": "pick", "id": "…"}`) into one of the app's actions.
  A platform's side only lays the document out, so a new row, setting or filter usually needs
  Rust alone. What is under the pointer is handed over apart (`hover_of`), on every frame it moves.
- What stands where is the theme's (`docs/THEMES.md`). `crates/core/src/theme.rs` reads and checks a
  theme and works out its `layout` and `look` for the moment; `crates/app/src/state/theme.rs` keeps
  the user's own and what is open. Every platform draws the same finished layout, egui too.
- `platform/apple/{Theme,Pieces}.swift` place the panels and draw their pieces, `{Model,Views,Pages}.swift`
  the rest, for iPhone and Mac. `platform/{ios/Sources,macos}/Host.swift` put them over the map.
  Xcode builds the first, `crates/app/build.rs` the second.
- `platform/windows/native/Host.cpp` is WinUI, one XAML island for each panel, the title bar, the hover card and the speed key. Each is a layered window (`Island::fill`), or Windows paints white where XAML draws nothing. `build.ps1` builds it into a
  `winui` folder with the Windows App SDK parts it needs; `cargo xtask package nsis` runs it.
- Where egui draws the interface, `crates/app/src/ui/themed.rs` is its side. Under a native one egui
  draws only the developers' panel, in dev mode (a setting; always there in debug builds).
- `RUSTRADAR_POSE=1` (debug builds) fills any of them with one made-up flight, to hold beside a drawing.
- None of it can be built on Linux. `.github/workflows/native-ui.yml` builds all three on each push to
  `dev` that touches them and uploads pictures. `RUSTRADAR_SHOW` (debug builds) picks what they show.

## The realistic map at night: where it lives

Pure geometry and rules are in `crates/scene/src`, drawing in `crates/map/src` (layers in
`layers/`, shaders in `shaders/`). Start with each file's header comment.

| Feature | scene | map |
|---|---|---|
| Night exposure, colours, sky, stars | `look.rs` | `look.rs`, `layers/sky.rs`, `lib/rlight.wgsl` |
| Glowing lights and bloom | | `pipelines/glow.rs`, `bloom.rs` |
| Runway, taxiway and approach lights | `airfield_lights.rs` | `layers/airfield_lights.rs` |
| Lit windows | `night_windows.rs` | `building.wgsl` |
| Street lamps and their pools of light | `street_lights.rs` | `layers/street_lights.rs` |
| Road traffic | `traffic.rs` | `layers/traffic.rs` |
| Aircraft lights | `aircraft_lights.rs` | `layers/aircraft/lights.rs` |
| Apron floodlights | `apron_lights.rs` | `layers/apron_lights.rs` |
| Terminals, jet bridges, towers, car parks | `airport_models/` | `layers/airport_models.rs` |

Data that feeds it:

- Airport features: `crates/backend/src/airport_osm.rs` (fetch and cache),
  `crates/core/src/airport_osm.rs` (parse), `crates/app/src/state/airport_osm.rs` (what is loaded).
- US runway lights: `crates/backend/src/nasr.rs`.
- Wiring into the scene: `crates/app/src/scene_builder/airfields.rs` and `realistic.rs`.

## The realistic map by day: where it lives

- `crates/scene/src/look.rs` decides the light. What belongs to the day alone is scaled by `up` (the
  sun a few degrees up), which is 0 at night: clearer air, softer highlights (`shoulder`), a clear
  sky that stays blue while the scene is taken brighter, a low sun that is gold rather than orange.
- `lib/rlight.wgsl` and its CPU copy in `crates/map/src/look.rs` must change together.
- `crates/map/src/occlusion.rs` darkens corners and the feet of walls (screen-space ambient
  occlusion, from the map pass's depth). Off at night, on the globe, through OpenGL and, on the Mac,
  while the map moves.

## Materials

- `scripts/pbr-textures.py` lays Poly Haven's CC0 scans into `textures/realistic/`, keeping each
  layer's mean colour and roughness (the light is tuned to them); `scripts/compress-textures.mjs`
  packs them. The ground's normal maps carry roughness in blue.
- Airport models sample the building arrays (`scan_of` in `airport_model.wgsl`).
- A roof's texture runs along its own building's walls (`geom::walls_axis`), a pictured flat roof in
  whole repeats. Pitched roofs take their own roofing; the web app drew them all as plaster.

## The crash watcher (desktop)

`crates/app/src/crash.rs`: the app starts a second copy of itself that sleeps on a pipe. When the
pipe closes without a goodbye it shows the error and the log in the system's own dialog and offers a
filled-in GitHub issue. A new way of ending the app on purpose must call `crash::finished()`.

## Things to keep true

- Several shaders have a CPU twin that tests compare against (`scene/night_windows.rs`,
  `scene/traffic.rs`, the `twin` in `pipelines/glow.rs`, `layers/sky.rs`). Change both together.
  The same goes for the trees' two lights in `tree.wgsl`: the far one is fitted to the near one.
- A shader reads its tables where they are (`CROPS[i]`, a `const`). Copied into a `var` or a
  `var<private>`, a table costs a Mac's GPU time at every dot the shader draws, even where nothing reads it.
- The device asks only for WebGL2-level limits (`map/src/gpu.rs`): no storage buffers, at most four
  bind groups, few values passed between shader stages. On OpenGL a texture array needs at least
  two layers.
- With the 3D terrain on, the flat ground is drawn into a picture per terrain square
  (`layers/terrain/cover.rs`) that outlasts the camera's move. Nothing in it may depend on where the
  camera is, or neighbouring squares stop matching; that goes in `lib/seen_ground.wgsl`, which the
  terrain's surface adds each frame. Squares still loading show the flat ground (`Layer::gaps`), and
  from 150 km up the terrain is off (`terrain::rise`). A far square that comes in while the camera
  moves is painted half as fine, and whole once it rests.
- A picture is drawn only when something on it has moved half a pixel (`scene_builder::Pacer`). What
  moves by itself in a layer says when it next does (`Layer::next_frame_ms`), or it stands still.
- The map's workers never wait for the network: a tile is shown with what is there, and loaded again
  once the rest has come (`layers/roofs.rs`, the crop fields in `layers/ground/city.rs`). And the
  drawing never waits for a worker: what a worker reads for as long as it decodes is behind no lock
  that the drawing takes every frame (`road_widths::Squares`).
- A debug build reads the large assets from the folder it was built in; only a release build can be
  moved to another computer or outlive that folder.
- Lights must not change the day picture or the other two basemaps. Comparing screenshots byte for
  byte is how that was checked.
- The app icon is drawn in `platform/icons/icon.svg`; every other icon file is made from it. Desktop:
  the rounded tile (macOS: at 824/1024 of the canvas). iOS: square, no alpha. Android: the globe and
  plane at 72/108 of the canvas, over the gradient in `drawable/ic_launcher_background.xml`.

## What still looks worse than the target, most visible first

1. No clouds or hill silhouettes on the night horizon.
2. Terminal roofs are nearly black at night but for their rooflights, and every facade is the same
   curtain wall.
3. Aprons look too bright at night, with blotchy or hard edges; unlit ground is nearly black.
4. No ground vehicles or equipment at the gates; see
   [airport-models.md](airport-models.md) for where better airports could come from.
5. Reflections on water come only from point lights, not from lit windows.
6. No moon.

## Smaller known issues

- The densest night view at San Francisco costs about 20 to 25% more GPU time with the airport
  models (software renderer). A distance level of detail would cut it.
- Map labels and icons bloom faintly at night.
- Traffic does not turn at junctions or queue at signals.
- The airport night is only as good as OpenStreetMap's mapping of that airport. Outside the US,
  which approach lights a runway has is guessed.
- Tail liveries are hard to see on some aircraft; the OSM runway
  outline shows beside the narrower painted runway; Arlanda's grass may look too dry.
- `docs/port/` describes the original port and is out of date in places, as are the aircraft
  model counts in `README.md`.

## Rebuilding the aircraft

`node scripts/aircraft/build.mjs` needs a clone of <https://github.com/oktal3700/bluebell> (point
`BLUEBELL` at it). Only its geometry is used (CC0); **do not redistribute its textures**. The rest
comes from Flightradar24's GPL-2.0 models. If the assets change size, the guards in
`crates/core/src/assets.rs` and `crates/xtask/src/android_assets.rs` need updating.
