# Contributing to Agent Interface

This guide covers setting up a machine, building and testing, the rules for
tests that use tmux, and how changes are proposed. Read
[ARCHITECTURE.md](ARCHITECTURE.md) first for how the system fits
together.

## Set up

You need:

- **Rust**, installed with [rustup](https://rustup.rs). The repository's
  `rust-toolchain.toml` pins Rust 1.100.1 with rustfmt and clippy. Recent
  rustup versions install it the first time you run `cargo` here; otherwise
  run `rustup toolchain install` in the repository.
- **Zig 0.15.2**, exactly. The terminal engine builds Ghostty's terminal core
  from source with it; Zig 0.16 does not build this version.
  - macOS: `brew install zig@0.15`. The formula is not linked into your
    `PATH`, so add `$(brew --prefix zig@0.15)/bin` to it.
  - Linux: download the 0.15.2 archive for your architecture from
    [ziglang.org/download](https://ziglang.org/download/), unpack it and add
    its directory to your `PATH`.
- **A C toolchain**: the Xcode Command Line Tools on macOS
  (`xcode-select --install`), or your distribution's compiler package, such as
  `build-essential` on Debian and Ubuntu.
- **Python 3.9 or newer** for preparing the native source, sweeping `target/`
  and packaging (3.11 or newer for `scripts/test-linux-desktop.py`, which uses
  `tomllib`). It uses only the standard library; the app itself does not need
  Python.
- **git and network access** for the first build. The preparation script
  fetches Ghostty at a pinned commit, and Zig then fetches Ghostty's own
  dependencies. To build without a network, see
  [Building offline](#building-offline).
- **tmux 3.4 or newer** in `PATH` to use the app's terminal sessions and run
  tests that start tmux. An empty workspace can open without starting tmux.
- **On Linux, the libraries the UI framework builds against**, for its
  Wayland and X11 backends. On Debian and Ubuntu:
  `sudo apt install pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libwebkit2gtk-4.1-dev`.
  On macOS the Command Line Tools are enough; Xcode is not needed.

Check the versions with `zig version` and `tmux -V`.

## Build and test

```sh
python3 scripts/prepare-native.py
export LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe
cargo build --workspace
cargo nextest run --workspace
cargo run -p agent-interface-app
```

Tests run with [cargo-nextest](https://nexte.st), which runs each test in a
process of its own and all of them in parallel; install it with `cargo install
cargo-nextest --locked`. `.config/nextest.toml` names a test still running
after 30 seconds and stops it after 2 minutes. The workspace has no doc tests,
which nextest does not run.

Scenario tests in `crates/app/src/desktop/scenarios/` follow a person through
the real main window across several parts at once: the library on disk, tmux
on private test servers, the terminal screen, and Agent Interface Core's protocol
through the shared fake Agent Interface Core in `desktop/tests.rs`. Run only them with
`cargo nextest run -E 'test(/scenarios::/)'`. A new scenario crosses at least
two of those parts and checks what a person sees or what tmux and Agent Interface Core
receive.

The first build compiles Ghostty's core with Zig. Zig keeps its build cache in
`.native/zig-cache`, outside `target/`, so a later build, even after `cargo
clean`, reuses it in about a second; the sweep below names it once it passes
2 GiB, to be removed while no build runs. The development profile keeps line tables
only, which is enough for backtraces and keeps `target/` small.

`python3 scripts/sweep_target.py` defaults `LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe`,
runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test --no-run` and `cargo build`, removes unused build artifacts from
`target/debug` (deleting `target/debug/incremental` once it passes 1 GiB), and
then runs `cargo nextest run` (forwarding any arguments after `--`). If a
pre-sweep step fails, it exits without pruning or running nextest; it skips
pruning (and still runs nextest) when the target directory is outside the
checkout, or another build holds its locks or writes to it before the sweep.

### Look at a view

On macOS, `scenarios::pictures` draws the main window's views to PNG files with
Metal, without opening a window. Each view is an ignored test of its own:

```sh
PICTURES=/tmp/pictures cargo nextest run -p agent-interface-app scenarios::pictures --run-ignored only
```

Add the view's name (`scenarios::pictures::usage`) to draw only that one, and
set `THEME` for a theme other than dark. The data is a fixture. Documents'
pages and this machine's terminals are not drawn, since they need a web view
and tmux; `scenarios::pictures::remote` draws the panes of an agent elsewhere.

On Linux, `scripts/pictures/draw.sh` draws the running app instead, pages and
terminals included, against a stand-in Agent Interface Core. It needs `xvfb`, `xfwm4`,
`dbus`, `xdotool`, `imagemagick`, `tesseract-ocr` and tmux, and a debug build:

```sh
cargo build -p agent-interface-app
scripts/pictures/draw.sh /tmp/pictures views:usage writing:sheets
```

Without a part it draws them all, in Dark and Light; `THEMES="nord one-light"`
draws those bundled themes instead, by their ids. `browser:2x` and `browser:1x`
draw a Browser view of a stand-in browser at that scale; add `ZOOM=200` to see
them as on a 2x screen. From another computer, run either in a copy of your
checkout on a Linux host with `scripts/on-linux.sh HOST FOLDER COMMAND`.

`change:library`, `change:document`, `change:terminal`, `change:code` and
`change:panel`, drawn only when named, ask whether an open view keeps a colour
of the theme before. Each is drawn from a start in every one of `THEMES`, then
changed in Settings to the next, the last to the first, and each theme is
compared with itself. The places that differ are framed in `change-VIEW-SIZE/`,
and the script exits 1. `THEMES="dark nord light catppuccin-latte"` changes
within dark and within light too.

### Before you submit

Run focused tests while a change grows. Before submitting it, run the local
checks once in full:

```sh
export LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
  cargo deny --locked --target "$target" check
done
```

When running the tests in Docker, start the container with `--init` so exited
tmux processes are reaped.

`cargo deny` audits licences, security advisories, crate sources and the
dependency direction between the project's crates. Audit each supported target
separately: combining platforms can include impossible paths through dependencies
enabled only on macOS to their own Linux- or Android-only dependencies. Keep
all features enabled within each graph, as configured in `deny.toml`.
Install the version CI
uses with `cargo install cargo-deny --version 0.20.2 --locked`.

The CI workflow (`.github/workflows/ci.yml`) runs `cargo clippy --workspace --all-targets --locked -- -D warnings`,
the tests, `cargo build --workspace --locked` and
`cargo doc --workspace --no-deps --locked` on macOS (`macos-15`, arm64) and
Linux (`ubuntu-24.04`, x86-64 and `ubuntu-24.04-arm`, arm64), plus formatting
and `cargo deny` across the four release targets in a separate `checks` job on
`ubuntu-24.04`. CI targets five minutes per job. Tests and builds run in
parallel in `.github/workflows/ci-test.yml`. A pull request for `develop` and a
push to it run no tests on macOS: GitHub has few Macs, and the tests take seven.
Clippy and the build compile the code for macOS
there, so a green `Build and test (macos-15)` does not say that the tests pass
on a Mac: run `cargo nextest run --workspace --locked` on one before the change
lands. CI runs them on macOS for `main`, for pull requests to it, and in a run
started by hand. One job compiles the tests
(`cargo nextest archive --workspace --locked --timings`) and more
run a part of them each, two on Linux (`--partition slice:1/2` and `slice:2/2`)
and four on macOS, where three jobs compile a share of them each. Once both Linux targets finish, the graphical checks run in
parallel using the debug apps from those builds.
Each test job compiles without debug information and keeps Cargo's timings as the
`cargo-timings-test-<runner>-<share>` artifact. A new entry of its cache keeps only
the dependencies' artifacts (`scripts/prune_ci_cache.py`), since every run
rebuilds the workspace's own crates, and holds Zig's package cache,
`.zig-cache`, too. On macOS a push saves an entry like it from the build,
since the tests rarely run there, and the test jobs save none. Linux jobs install
their Ubuntu packages through `.github/actions/linux-packages`: it keeps apt's
package lists and downloaded archives in the Actions cache, so a job usually
installs offline. Once a week it renews them from the network; when a slow
mirror makes that fail, it installs offline from the older entry. Its time
limits end a slow update or download within about three minutes instead of
holding the job for its whole limit, a package the mirror has replaced is
fetched in the same run from renewed lists, and a new entry that a slow mirror cannot
fill in one job is filled over the next runs. On Linux it also runs the release-mode GLib regression test
(`cargo test -p agent-interface-webview-host --release variant_string_iterator --locked`)
and graphical checks under software Mesa and Xvfb: terminal ASCII font metrics
(`linux_terminal_font_has_uniform_ascii_cells`), a real window smoke check with
a private terminal fixture (`scripts/test-linux-desktop.py`), and Documents
(`scripts/test-linux-documents.py`) across four interface zoom and display DPI
settings (`100%/96`, `150%/96`, `100%/144`, `100%/192`), checking WebRTC and
network isolation, the WebKit process sandbox, and (at `100%/96`) file-chooser,
navigation and popup denial, fail-closed sandbox override refusal, and that an
Escape that ends a word of an input method leaves the Document open, which needs
`ibus`, `ibus-gtk3` and `ibus-hangul`. Record local verification in the pull
request alongside hosted CI.

On macOS the unit tests of the app's library together take longer than five
minutes to compile. One job compiles those under `desktop::views`, another its
other ones, and a third every other test. Each leaves the large test modules it
does not run out, by two features of the app's crate. Give a new test module of
about 600 lines or more in the library the attribute of its place, or it is
compiled in all three (it still runs once):

- in `crates/app/src/desktop/views.rs` and the folder `views` beside it:
  `#[cfg(all(test, not(feature = "skip-views-tests")))]`
- elsewhere in that crate:
  `#[cfg(all(test, not(feature = "skip-shell-tests")))]`

Code outside such a module can't use what is in it, unless it is left out by the
same feature, so put helpers that both need in a module without the attribute.
Only a macOS test run compiles the library so.
`scripts/tests/test_halves.py` checks that no test is left out of the job that
runs it.

## The terminal engine's native build

The `term` crate uses `libghostty-vt`, whose build script compiles Ghostty's
core with Zig. Three settings matter:

- **Build mode.** Without `LIBGHOSTTY_VT_SYS_OPTIMIZE`, the build script
  builds Ghostty's core in Zig's Debug mode when Cargo gives the crate debug
  information, and in ReleaseFast otherwise. The development profile gives
  dependencies no debug information, so plain `cargo build` and `cargo test`
  get ReleaseFast. Zig's Debug mode adds full-page integrity scans that can
  overwhelm the deadlines of bulk-output tests. Development checks,
  `scripts/sweep_target.py` and CI use `LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe`:
  optimized native code with runtime safety checks, without those extra
  scans. Rust remains in its normal debug profile. For release builds and
  every measurement, set `LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast`.
- **CPU target.** The default, `baseline`, runs on any CPU of the
  architecture and is what distributed builds use.
  `LIBGHOSTTY_VT_SYS_CPU=native` is for local experiments only, and any result
  measured with it says so.
- **Source.** The build fetches Ghostty commit
  `a887df42c56f6de86c0fe6da9c4eeca37931e083`, the commit that
  `libghostty-vt-sys` 0.2.2 pins, and applies `native/ghostty.patch`. Run
  `python3 scripts/prepare-native.py` after cloning or changing native inputs.
  It verifies and reuses a prepared directory under `.native/`, named by the
  source commit and patch digest. It never edits a caller's source checkout.
  Cargo selects that directory through `.cargo/config.toml`; the `term` build
  checks the patched files against `native/ghostty.json`. An explicit
  `GHOSTTY_SOURCE_DIR` must be an absolute UTF-8 path ending in the same
  `ghostty-<commit>-<patch-sha256>` directory name and contain the same patched
  files. Treat it as immutable: prepare a new directory for each patch, never
  patch an existing override in place. The binding does not watch source files,
  so reusing a mutable path can link an old native library. An unpatched checkout
  is rejected because DEL handling now belongs to the native stream.

### Building offline

Prepare once, while online. In the prepared source directory, fetch
every Zig package that Ghostty's build can ask for. That is about 600 MB,
because it includes packages that only the full Ghostty app uses:

```sh
native_source="$(python3 scripts/prepare-native.py)"
(cd "$native_source" && zig build --fetch=all -Demit-lib-vt=true -Demit-xcframework=false -Dapp-runtime=none)
cargo fetch
```

Zig keeps the packages in its global cache, where later builds find them, as
long as `ZIG_GLOBAL_CACHE_DIR`, if you set it, has the same value. Build
without a network with:

```sh
cargo build --workspace --offline
```

## Tests that use tmux

People and tools on the same machine work in tmux sessions on its default
server, and any attached client, control mode included, takes part in window
sizing. Tests, benchmarks and scripts must never touch those sessions:

- In Rust tests and benchmarks, start tmux only through `TmuxServer` in the `agent-interface-test-support`
  crate. It gives every server a private `TMUX_TMPDIR` and its own `-L`
  socket name, removes `TMUX` and `TMUX_PANE` from every command (an unset
  `TMUX` alone still falls back to the default server), starts tmux with no
  user configuration, and stops only its own server when dropped. On the first start in a test process,
  it also checks private fixture sockets left by earlier processes. It
  stops a stale server only after its creator has exited, and keeps its
  directory for a later run if shutdown cannot be confirmed within the
  startup time budget.
- Scripts need the same isolation. For example, `scripts/test-linux-desktop.py`
  creates a private `TMUX_TMPDIR`, removes `TMUX`, uses `-L desktop-smoke`
  on every tmux command and stops only the server it started.
- Never run `kill-server` on, or change options of, a server you did not
  create, and never attach to a session you did not create.
- A check against a live session is read-only (`-f read-only,ignore-size`)
  and is agreed with the maintainer before it runs.

## Making a change

- **Branches.** `develop` is the default and integration branch. Create a
  topic branch from `develop` and open the pull request into `develop`.
  `main` is the released state and receives `develop` as a merge commit when
  a release is made.
- **Commits.** Use [Conventional Commits](https://www.conventionalcommits.org)
  (`feat:`, `fix:`, `docs:`, `chore:`), with a body that says why the change
  is needed.
- **Review.** Every pull request is reviewed independently of its author. Include
  the checks you ran and any platform you could not verify. The required CI
  checks must pass before merging.
- **Architecture.** Keep [the architecture guide](ARCHITECTURE.md) accurate
  when behavior or crate boundaries change. Explain the technical reason for a
  change in its pull request.
- **Documentation.** `docs/` holds only documentation for people using the
  app. Architecture, design and benchmark guides for contributors live at the
  repository root.
- **Dependencies.** Record each new dependency's purpose and licence in its pull
  request and keep the architecture guide's dependency summary current. Pin
  fast-moving dependencies, such as the terminal engine and UI framework, to an
  exact version. The project is MIT-licensed; do not copy GPL code into it.
- **Measurements.** Follow the [benchmark guide](BENCHMARKING.md). Include
  the revision, environment, method and raw results with any performance claim.

## Build installable packages

Install the build prerequisites above and the notice generator:

```sh
cargo install cargo-about --version 0.9.2 --locked --features cli
rustup component add rust-docs
python3 scripts/package.py
```

The script builds for the host architecture, explicitly using Cargo's release
profile and Ghostty `ReleaseFast` with the portable `baseline` CPU target. It
produces an archive and adjacent SHA-256 file under `dist/`. macOS archives
contain an ad-hoc-signed `.app` with a tmux built from pinned sources; Linux
archives contain the binary and notices.
No compiler or Python runtime is included or required by the installed app.
The script needs network access for hash-pinned native notices, upstream
Rust licence texts and, on macOS, the sources of tmux and its libraries. Linux
packaging also needs `strip` and `readelf` from `binutils`. `cargo-about` is a
build-only MIT/Apache-2.0 tool. On a Mac, `python3 scripts/check_package.py
dist/ARCHIVE` checks the finished archive.

The manual **Native packages** workflow runs this script for Apple silicon,
Intel macOS, and ARM64/x86-64 Ubuntu 24.04. It builds without uploading by default.
Enable **Upload the built archives and checksums** only when the packages are
cleared for distribution: workflow artifacts in a public repository can be
downloaded by signed-in readers, even before a release is published. A build is
not a desktop compatibility test: check launch, keyboard input, terminal output, Settings and
the library chooser on the intended desktop before publishing that target.
A package's `BUILD.json` records its version, exact source revision, dirty
state, target, compiler and native optimization settings; it must identify
clean, reviewed source. Audit the
unpacked binary and notices, and retain the archive checksum with the release.
Publish the exact archives and checksums downloaded from that workflow run,
once its **attest** job has finished. Do not publish a separately built
archive, such as a local `dist/` build: it has no provenance attestation, and
its digest differs, so `gh attestation verify` rejects it.

The installer downloads the app from the repository's latest release, the one
`releases/latest` points to. Mark each app release as the latest, and never
an Agent Interface Core release (`core-vX.Y.Z` or `core-latest`): the
installer would then look for the app's archives in it and fail.

Installer regression checks use inert payloads and temporary home directories:

```sh
python3 -B -m unittest discover -s scripts/tests -v
```

Test the actual archive with `sh install.sh --archive dist/<archive>.tar.gz`.
Use a separate test account for installation and upgrade checks. On macOS,
verify the real download's first-launch behavior as well as its ad-hoc signature;
a local package does not establish Gatekeeper acceptance on another Mac.
