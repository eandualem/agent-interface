# libghostty-vt-sys 0.2.2 build cache patch

This is the crates.io libghostty-vt-sys 0.2.2 source (upstream
uzaaft/libghostty-rs at c9876b2902d5bb3e1f3d61b6395059f1e5e7b721) under
`MIT OR Apache-2.0` (`LICENSE` reproduces the MIT licence from that commit). The patches:

- `build.rs` reads `LIBGHOSTTY_VT_SYS_CACHE_DIR` and, when it is set, gives
  Zig that directory as its local build cache instead of a folder inside
  Cargo's `OUT_DIR`.
- `build.rs` names its own path as `build.rs`. Upstream names
  `crates/libghostty-vt-sys/build.rs`, its path in the upstream repository,
  which the published package does not contain; Cargo reruns a build script
  that names a missing path on every build, so every build relinked Ghostty's
  core and recompiled every crate that depends on it.

Upstream keeps Zig's cache inside `OUT_DIR`, so every clean build, and every
new target directory, compiles Ghostty's core from nothing: about a minute on
Linux and longer on macOS. With the cache kept outside, the same Zig build
takes about a second. `.cargo/config.toml` points the variable at
`.native/zig-cache`, and `scripts/sweep_target.py` names that folder once it
passes 2 GiB, to be removed when no build runs.

`scripts/package.py` inherits `.cargo/config.toml`'s `.native/zig-cache`
(which `scripts/sweep_target.py` never deletes while a build runs and
`scripts/prepare-native.py` never touches), so release packaging reuses
Zig's content-addressed cache across builds. As for the other crates under
`native/`, `cargo deny` matches no advisory or yank against a path package:
check upstream for both when this source is updated.
