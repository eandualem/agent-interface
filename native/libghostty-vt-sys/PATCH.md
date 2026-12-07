# libghostty-vt-sys 0.2.2 build cache patch

This is the crates.io libghostty-vt-sys 0.2.2 source (upstream
uzaaft/libghostty-rs at c9876b2902d5bb3e1f3d61b6395059f1e5e7b721) under the
MIT licence, which `LICENSE` reproduces from that commit. The patch:

- `build.rs` reads `LIBGHOSTTY_VT_SYS_CACHE_DIR` and, when it is set, gives
  Zig that directory as its local build cache instead of a folder inside
  Cargo's `OUT_DIR`.

Upstream keeps Zig's cache inside `OUT_DIR`, so every clean build, and every
new target directory, compiles Ghostty's core from nothing: about a minute on
Linux and longer on macOS. With the cache kept outside, the same Zig build
takes about a second. `.cargo/config.toml` points the variable at
`.native/zig-cache`, and `scripts/sweep_target.py` removes that folder once it
passes 2 GB.
