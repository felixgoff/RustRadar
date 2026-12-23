# Screenshot harness for the realistic map

Takes repeatable pictures with no network: fixed clock, saved map data, made-up aircraft. Use it
to compare a change before and after.

```sh
cargo xtask fixtures --night --out target/night-data   # once, about 27 MB, needs the network
cargo build -p rustradar
scripts/shots/shots.sh target/shots/after                                  # all views, night + day
scripts/shots/shots.sh target/shots/after target/debug/rustradar "night dusk" "sfo-terminals"
python3 -I scripts/shots/lumastats.py target/shots/after/*.png             # needs numpy, Pillow
```

- Copy the binary elsewhere before a long run, so a rebuild does not collide with it.
- On a machine with no GPU, point `VK_ICD_FILENAMES` at SwiftShader or lavapipe. A debug build
  on a software renderer takes tens of seconds a shot.
- Screenshot mode never uses the network: whatever the `--fixture` folder lacks is not drawn.
  A log line "the tile folder lacks N tiles" means some ground or trees are missing.
- Night brightness target used so far: mean luma about 20 to 50, unlit ground about RGB
  (15, 19, 25).
- Airport buildings come from `crates/scene/tests/data/airport_osm/` (ESSA and KSFO only).
