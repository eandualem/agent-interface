# Repository scripts

These scripts automate work in this repository: preparing native sources,
packaging, keeping build output small, the Linux checks and the installer's
tests.

This folder holds the only Python in the repository. None of it ships in the app
or its packages, and neither the app nor `install.sh` runs Python.

| Script | What it does |
|---|---|
| `prepare-native.py` | Fetches the pinned Ghostty source, applies `native/ghostty.patch`, checks the result and prints its folder under `.native/`. Run it after cloning or changing native inputs. |
| `sweep_target.py` | Defaults `LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe`, runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --no-run` and `cargo build`, prunes unused `target/debug` artifacts (and `target/debug/incremental` once over 1 GiB), then runs `cargo nextest run` (forwarding arguments after `--`). It skips pruning if the target directory is outside the checkout or another build is using it. |
| `prune_ci_cache.py` | Prunes workspace and unused dependency artifacts from `target/debug` before CI saves its Cargo cache. |
| `package.py` | Builds the optimized app for this computer and packs it with its notices into an installable archive and checksum in `dist/`. |
| `test-linux-desktop.py` | Opens the real Linux window with a private terminal fixture in a disposable Xvfb desktop, checks Motif and theme hints, captures a screenshot and verifies clean close. CI runs it. |
| `test-linux-documents.py` | Renders a retained Document in a disposable Xvfb desktop for a given zoom and DPI setting, checking WebRTC and network isolation, WebKit's process sandbox, and (at 100%/96 DPI) file-chooser, navigation and popup denial, typing in the page and then in a native field, scrolling, closing and opening again, and fail-closed sandbox override refusal. CI runs it across four zoom/DPI pairs. |
| `accepted_terms.py` | Returns a `[terms]` table accepting the current `TERMS_VERSION` from `crates/core/src/lib.rs`, used by tests that open past the terms screen. |
| `linux_smoke.py` | Shared isolated environment, stand-in `agent-interface` profile server, library, OCR command and cleanup helpers for the Linux smoke checks and `video-stand-in.py`. |
| `video-stand-in.py` | Opens the app, on macOS or Linux, over a stand-in for Agent Interface Core that has three videos and a Document with a video in it. It makes the clips with ffmpeg, runs a copy of the app under an identifier of its own on macOS, writes what was asked for and the memory used into a text file, and removes everything else it made. |
| `mac_memory.py` | Reads for it what an app and WebKit's processes that work for it use on macOS. |
| `on-linux.sh` | Copies this checkout, uncommitted edits included, to a folder on a Linux host over SSH and runs a command there. The host and the folder are its arguments. Each folder keeps its own build. |
| `pictures/draw.sh` | On Linux, draws the app's views from the debug build under Xvfb in Dark and Light, or in the bundled themes `THEMES` names, several at once, each in a folder of its own. `shell.py`, `held.py`, `library.py`, `views.py` and `writing.py` hold the sample data and the steps; `window.py` drives the window and `chrome.py` stands in for a browser. |
| `tests/test_install.py` | Tests `install.sh` with inert archives in private home folders. Cargo builds the Core installer fixture once with a test release key. |
| `tests/test_sweep_target.py` | Tests which artifacts `sweep_target.py` keeps. |

Run the script tests with:

```sh
python3 -B -m unittest discover -s scripts/tests -v
```

The commands for building, testing and packaging are in
[Contributing](../CONTRIBUTING.md).
