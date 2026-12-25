# Working on RustRadar

A native live radar for flights, trains and ships on a 3D globe (Rust, winit, wgpu, egui).
`README.md` covers features, layout, building, testing and releases. `docs/HANDOFF.md` covers
where the work stands and what to do next. Read both before changing anything.

## The owner's rules

- Work on `dev`. **Pushing to `main` publishes a release to real users** (desktop self-update, APK,
  TestFlight). Do it only when the owner says so, each time.
- Merge; never rebase or force-push. No pull request unless asked.
- Never put API keys or signing keys in a file or a commit. Users enter their own on the app's
  API keys page (Flightradar24's can also come from environment variables).
- Do not run `cargo fmt` or `prettier --write`: the code is hand-formatted and they would rewrite
  thousands of places.
- Keep changes small and the app light (see `.claude/skills/ponytail`).
- <https://inboundair.com/?airport=KSFO> is the visual target for the realistic map. Learn from how
  it looks; do not copy its code, textures or models.
- Third-party data and assets keep their licences: record them in `THIRD-PARTY-NOTICES.md` or a
  `NOTICE` file beside them.

## Checking a change

```sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p rustradar-scene                      # or -core, -backend, fr24, xtask
cargo test -p rustradar-map --lib layers::sky::    # filter: the whole map suite is very slow
```

- GPU tests need a Vulkan driver. **Without one they print `skipped:` and pass**, so look for that
  line before trusting a green run. SwiftShader and lavapipe both work
  (`VK_ICD_FILENAMES=/path/to/vk_swiftshader_icd.json`).
- On SwiftShader with 4 CPUs the full map library suite takes over two hours.
- Test binaries are large. If disk is short, set `CARGO_INCREMENTAL=0`,
  `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`.
- For anything visible, take before and after pictures with `scripts/shots/` and look at them.
- CI ("Build", `.github/workflows/rust.yml`) does **not** run on pushes to `dev`. Run it by hand on
  `dev` for a dry run of the tests and every platform's packages before publishing.

## Publishing

With the owner's approval: `git push origin dev:main`. "Build" picks the next patch version. Watch
the run to the end. Each build is published the moment it is done, whatever the tests then say: run
the tests before pushing.
