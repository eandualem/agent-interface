# Run benchmarks

Use the benchmark harness to measure terminal processing, output presentation,
typing latency, frame pacing and tmux state recovery. It creates disposable tmux
servers and never attaches to existing sessions. These measurements are for
contributors investigating performance; a result from one machine is not a
product-wide performance guarantee.

Complete the [build setup](CONTRIBUTING.md#set-up) first. Keep other builds
stopped while measuring, use the same build configuration for every target,
and record the revision, OS, hardware, tmux version and display refresh rate.

## Build the harness

```sh
python3 scripts/prepare-native.py
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo build --release --locked -p agent-interface-bench
```

The native engine uses `ReleaseFast` for measurements. Keep the default
`baseline` CPU target when comparing portable builds. The two benchmark
executables must come from the same revision.

## Headless measurements

```sh
./target/release/agent-interface-bench gate1 --out results/headless
./target/release/agent-interface-bench gate5 --out results/recovery
```

The command names identify these measurements:

| Command | What it measures |
| --- | --- |
| `gate1` | tmux output delivery and terminal processing of deterministic ASCII, Unicode, color and scrolling payloads, with final-screen comparisons |
| `gate5` | State capture and recovery compared with an ordinary tmux client, including attach, pause, resize and exit scenarios |

Run recovery measurements separately for each tmux version you want to check,
putting that version first on `PATH` and using a different output directory.
Partial scenario or fixture selections do not establish full recovery coverage.

## Measurements with a display

The display measurements run on macOS. They need Ghostty installed at
`/Applications/Ghostty.app`, Screen Recording and Accessibility permission for
the harness's launcher, and an awake, unlocked display. The harness opens its
own measured windows and stops if they are covered or lose the required focus.
Do not type or click while a run is active.

Build the benchmark window with the same configuration as the harness:

```sh
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo build --release --locked -p agent-interface-app --example bench-window
```

The bulk-output measurement also uses a pinned vtebench checkout. Prepare it
outside this repository:

```sh
git clone https://github.com/alacritty/vtebench
git -C vtebench checkout ead80032e57dee2e75f0b51f2ea67528647d9944
cargo build --release --locked --manifest-path vtebench/Cargo.toml
```

The harness copies vtebench into each run's work directory and changes the
TTY-discovery line in seven scripts to handle the spaces macOS adds to `ps`
output. The original checkout remains untouched. It checks the pinned commit,
a clean checkout and the expected seven matching lines; if this check fails,
restore that exact clean revision and rebuild vtebench before retrying. The pane's
size is supplied in `LINES` and `COLUMNS` so the workload uses the measured grid.

Then run:

```sh
./target/release/agent-interface-bench gate2 --vtebench /path/to/vtebench --out results/output
./target/release/agent-interface-bench gate3 --out results/typing
./target/release/agent-interface-bench gate4 --out results/frames
```

`gate2` measures bulk output and vtebench write throughput. `gate3` measures the
time from a posted key to the first changed frame, with idle and busy panes.
`gate4` measures changed frames and their intervals during animation and
scrolling. The harness launches a separate Ghostty instance with isolated
configuration for comparison.

## Stress-test load

The stress test loads the app with agent-style terminal output and large
Documents. The harness generates both.

`agent-output` runs inside a pane and writes what a full-screen agent
interface writes. It draws on the alternate screen, redrawing the whole screen
each frame inside a synchronized update (DEC mode 2026). Each frame has a
spinner and a transcript of coloured Markdown and code streamed in a word at a
time. The transcript includes wide, combining and emoji characters, and tool
output that arrives in bursts. Every so often the generator leaves the alternate
screen briefly and returns. For a given seed, rate and pane size the output is
the same bytes in the same order; only its timing varies.

```sh
./target/release/agent-interface-bench agent-output --rate realistic
./target/release/agent-interface-bench agent-output --rate accelerated --fps 0 --bytes-per-second 4000000
```

| Option | Meaning |
| --- | --- |
| `--rate realistic` | 30 frames a second, text at a few hundred characters a second, bursts of 5 to 80 lines (the default) |
| `--rate accelerated` | 120 frames a second, text a screenful at a time, bursts of 200 to 2,000 lines |
| `--fps HZ` | Frames per second. The content still moves at the rate's own pace. `0` draws as fast as the pane accepts output |
| `--bytes-per-second B` | The most bytes it writes per second (`0`, the default, sets no limit) |
| `--seconds S` | How long it runs (`0`, the default, runs until stopped) |
| `--seed N` | The content seed (`1`) |
| `--cols N`, `--rows N` | A fixed screen size instead of the terminal's, which it otherwise follows through resizes |

To detect a fresh paint, send a unique token as a line of input, for example
`tmux send-keys -t PANE probe-42 Enter`. The generator draws the next frame at
once. From then until the next token, its bottom row shows `mark seen-HASH`,
where HASH is the token's 64-bit FNV-1a hash in 16 hexadecimal digits. The
marker never contains the token, so echoed input cannot pass for a fresh
paint; the generator also turns terminal echo off. Blank lines are ignored.
While the generator is off the alternate screen, a new marker is printed as a
line instead.

`document` writes a self-contained HTML Document with long tables,
highlighted code blocks, multilingual text and inline PNG images as `data:`
URIs:

```sh
./target/release/agent-interface-bench document --out large.html --seed 1
```

The file is exactly `--bytes` long. The default, 4,193,280 bytes, is just under
the 4 MiB (4,194,304-byte) limit on a Document's UTF-8 HTML, inline images
included. Use a different `--seed` for each Document that must differ.

## Interpret and share results

Each run writes a summary and raw samples to the selected directory. Retain
both, along with the full command and environment. Repeat measurements under
comparable load rather than relying on one run. Investigate screen differences
before treating a faster result as an improvement.

Write throughput, terminal processing and displayed-frame timing measure
different parts of the system. tmux's behavior differs between ordinary and
control-mode clients, so write throughput alone does not establish what reached
the screen. With an ordinary client such as Ghostty running tmux, tmux keeps
reading output and can discard intermediate drawing when that client falls
behind. A control-mode client with pending output can instead hold tmux back.
The vtebench write-time comparison therefore largely measures tmux for the
ordinary client and the slower of tmux and the app for the control client;
it is a stricter comparison for the app. The final-frame marker measurement
checks when output reaches the screen.

Display capture timestamps also exclude the panel's scan-out and
pixel response. Close latency comparisons need an independent display-level
measurement, such as a camera.

Run `agent-interface-bench` without arguments for the available options. Keep
raw run output outside tracked documentation; include the relevant measurements
and their limitations with a performance-related pull request.
