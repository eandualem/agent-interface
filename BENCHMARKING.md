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

### Headless microbenchmarks

Component-level microbenchmarks for terminal screen extraction and key encoding
(`perf_r2_load4_read_screen`, `perf_r2_load4_encode_input`), carrying a remote
terminal's history into a new engine (`perf_r2_carried_history`), bounded tmux
command capture and cold attach (`perf_r2_load4_capture_limited`), Document
decoding (`perf_r2_load2_doc_decode`), local UDS transport and SSE
cancellation (`perf_r2_load1_uds_transport`), grid painting
(`perf_r2_grid_paint`), accessibility tree generation
(`perf_r2_a11y_terminal`) and redrawing an open chat of 50 to 2,000 messages
(`perf_r2_chat_redraw`) are kept as ignored `perf_r2_*`
unit tests so they run in release mode without opening a display window:

```sh
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo test --release --locked -p agent-interface-term --lib -- perf_r2_ --ignored --nocapture --test-threads=1
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo test --release --locked -p agent-interface-tmux --lib -- perf_r2_ --ignored --nocapture --test-threads=1
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo test --release --locked -p agent-interface-roster --lib -- perf_r2_ --ignored --nocapture --test-threads=1
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo test --release --locked -p agent-interface-app --lib -- perf_r2_ --ignored --nocapture --test-threads=1
```

Run with `--test-threads=1` on a quiet machine and compare paired baseline and
candidate runs (alternating order such as AB/BA against built baseline and
candidate test binaries) so background load does not skew medians or tails.
The grid and accessibility tests time individual components without checking
output parity. Use `gate2`, `gate3` and `gate4` below to measure presentation,
typing latency and frame pacing on a display.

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
Documents. The harness generates both. Like every command in this guide that
touches tmux, the stress test runs only on the fixture's own private server:
each tmux command names its socket with `-S` or `-L`, under a private
`TMUX_TMPDIR` that already exists, with `TMUX` unset.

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
| `--activity NAME` | What it writes: `agent` (the default, described above), or one of the activities below |
| `--rate realistic` | 30 frames a second, text at a few hundred characters a second, bursts of 5 to 80 lines (the default) |
| `--rate accelerated` | 120 frames a second, text a screenful at a time, bursts of 200 to 2,000 lines |
| `--fps HZ` | Frames per second. The content still moves at the rate's own pace. `0` draws as fast as the pane accepts output |
| `--bytes-per-second B` | The most bytes it writes per second (`0`, the default, sets no limit) |
| `--seconds S` | How long it runs (`0`, the default, runs until stopped) |
| `--seed N` | The content seed (`1`) |
| `--cols N`, `--rows N` | A fixed screen size instead of the terminal's, which it otherwise follows through resizes |

The agent activity draws for at least 30 columns by 6 rows. In a smaller pane
its rows wrap and the marker may be cut off, so check a marker against the
pane's actual size and contents (for example with `capture-pane` on the
private server) before counting it as painted or missed.

Other activities cover other common terminal loads. Each writes under a
status row that it rewrites in place, as build tools do, and draws the marker
there:

| Activity | Output |
| --- | --- |
| `build` | Compiler lines with occasional warnings and a progress row, then test results and a summary, over and over: 30 lines a second, or 3,000 accelerated |
| `log` | A growing log as `tail -f` shows it, with a second of twenty times the rate now and then: 20 lines a second, or 3,000 accelerated |
| `top` | A process monitor's meters and sorted process table, redrawn in full on the alternate screen: 2 frames a second, or 60 accelerated |
| `scrollback` | 100,000 log lines into the pane's history, 2,000 a second or 100,000 accelerated, then only the status row |

Paste and key bursts, and resizing panes, come from the harness driving the
panes rather than from the generator.

To detect a fresh paint, send a unique token as a line of input, on the
pane's private server, for example:

```sh
env -u TMUX -u TMUX_PANE TMUX_TMPDIR=PRIVATE_DIR tmux -S SOCKET send-keys -t PANE probe-42 Enter
```

The generator draws the next frame at once. From then until the next token,
its bottom row shows `mark seen-HASH`, where HASH is the token's 64-bit FNV-1a hash in 16 hexadecimal digits. The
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
4 MiB (4,194,304 bytes) of UTF-8 HTML, inline images included; the
app accepts up to 32 MiB (33,554,432 bytes) on the single-JSON route, the one
the stress fixture serves. Streamed Documents have no such limit. Optional
`--json-blocks N` and `--json-bytes B` embed deterministic `<pre data-agent-interface-json="1">`
blocks, and `--plain-images` wraps images in `<div>` instead of `<figure>` as a
tokenizer control. Use a different `--seed` for each Document that must differ.
Each Document tells an observation build when it has loaded and drawn (see
[Receipts from an observation build](#receipts-from-an-observation-build)).

## Run the stress test

The stress fixture builds a load like a heavy day of real use and holds it
while you drive and measure the app. It has three parts:

1. `stress launch` creates the fixture directory and supervises the run. It
   starts `stress guard`, which keeps the run within the host's limits, and
   once the load is ready it starts an app build against it.
2. `stress run` builds the load in that directory and keeps it running.
3. `stress stop` stops everything again. It acts only on a directory private
   to your account, as `stress launch` makes it; `stress guard` and
   `stress run` refuse any other.

On macOS, build the app and the harness from the same commit, then start the
supervisor (`stress launch`, which opens the app through Launch Services) and,
once `guard-status.json` exists, the load (on Linux, run `stress guard` and
`stress run` directly for fixture-only work):

```sh
LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseFast cargo build --release --locked -p agent-interface-app -p agent-interface-bench
./target/release/agent-interface-bench stress launch --root /tmp/stress-1 --app ./target/release/agent-interface-desktop --commit "$(git rev-parse HEAD)" &
launch=$!
# Give up after a minute, or at once if the supervisor has already exited.
for _ in $(seq 300); do
  [ -f /tmp/stress-1/guard-status.json ] && break
  kill -0 "$launch" 2>/dev/null || exit 1
  sleep 0.2
done
if [ ! -f /tmp/stress-1/guard-status.json ]; then
  # Five seconds to stop, then forced.
  kill "$launch"
  for _ in $(seq 25); do kill -0 "$launch" 2>/dev/null || break; sleep 0.2; done
  kill -KILL "$launch" 2>/dev/null; wait "$launch"; exit 1
fi
# A guard that refuses to start writes its reason with state "refused".
grep -q '"state":"ok"' /tmp/stress-1/guard-status.json || exit 1
./target/release/agent-interface-bench stress run --root /tmp/stress-1 &
# ... drive and measure ...
./target/release/agent-interface-bench stress stop --root /tmp/stress-1
```

### The load

`stress run` starts a private tmux server and creates one named session for
each terminal pane. It writes a library of 5 workspaces of 20 tabs. Each tab
holds 4 or 5 terminal panes in a balanced split and one Reports pane, and each
terminal pane is bound to its own session. The library is written through the
app's own store, so it passes the same checks as one the app saved. The panes
take turns running the `agent-output` activities and plain shells (`--mix`).
With `--opencode PATH`, shell panes become OpenCode sessions one at a time
while the guards allow. Each session has a private home, no model provider, no
account, and proxies that refuse every connection, so it never calls a model.

The fixture also serves a profile, a stand-in for Agent Interface Core, on a private
socket. It answers the app's reads with one large Document per tab (up to 32 MiB,
with optional `--document-json-blocks` and `--document-json-bytes`), generated
on request, and optional synthetic roster, swarm, run, SSE and conversation
workloads (`--agents`, `--swarms`, `--runs`, `--show-agents`,
`--conversation-messages`, `--conversation-images`), and Sheets (`--sheets`,
see [Served Sheets](#served-sheets)). Each swarm takes six
agents of its own, so `--swarms` is at most a sixth of `--agents`, and the
agents carry the swarm roles the Access view groups by. Every other
conversation message is the owner's, with up to four images, so
`--conversation-images` is at most four for each owner message. `--history-limit` sets the
private tmux server's scrollback lines (default `100000`). A `agent-interface` command
in the fixture lets the app find the profile.
The profile speaks Agent Interface Core protocol 2 by default; `--protocol 1` serves app
builds from before protocol 2. Such a build is older than the shell registry's
move under `TMUX_TMPDIR`, so the limits under [Isolation](#isolation) apply to it.

For a quiet baseline use `--freeze --mix shell --agents 10 --show-agents`.
`--freeze` holds the roster idle on one online machine, with no queued or
background work. Omit `--runs` and `--swarms` for an empty run list and no
swarms. Streams send a hello and then only a heartbeat comment every 15
seconds. The profile advertises conversation change events. Without
`--freeze` the generated workload still changes on each poll.

In this mode `requests.jsonl` records each stream request as it opens,
including the hello size. Later frames have a `stream` field and no
`method`. Count only rows with a `method` as requests. A `closed` row
records when the fixture detected a disconnect. Other responses include
the SHA-256 of the body. Count `bytes` for successful writes as payload
bytes sent by the fixture, excluding HTTP headers.

The directory's path must be short enough for the sockets inside it (about 60
characters). `stress run` writes these files there:

| File | Contents |
| --- | --- |
| `manifest.json` | The plan and any reduction of it, each pane's workspace, tab, leaf and session, each Document's size and digest, the tmux server, and the app environment |
| `resources.jsonl` | A sample every `--sample-ms` (1000): the host's free terminals, memory and swap, and the CPU time, memory, threads and open files of the tmux server, the app and the OpenCode sessions, with the tmux server's attached clients |
| `guard.jsonl` | Each change in what the guard allows |
| `requests.jsonl` | Every request the app made to the served profile, timed |
| `stop.json` | Why and when the run stopped |

Every sample has the run's name (`--run`, the directory's name by default),
the condition named in the directory's `condition` file (`run` without one),
and `monotonic_s`, seconds of the host's `CLOCK_MONOTONIC`. Host values come
from the guard's latest reading. Process values are read inside the fixture's
own process, without starting `ps`, `sysctl` or similar programs.

### Served Sheets

`--sheets N` adds N workbooks to the served profile, in Agent Interface Core's Sheets
shapes: a catalog paged by an opaque cursor, 50 to a page by default and 100
at most, revision history, and range pages in canonical or saved-view order.
The first workbook is the large one. Its first tab is a sparse 10,000 by 256
grid with `top-left` and `bottom-right` in opposite corners, a dense range of
2,000 numbers in rows 2 to 101 and columns A to T, formulas `=A{row}+B{row}`
with their results in column U, and a blank that carries only a number format
at row 3, column 30. Its two immutable revisions hold the same cells. Their
saved view pins row 1 as the header and sorts the other rows by column A as
Agent Interface Core does: blanks before numbers, ascending in the first revision
and the whole order reversed in the second, the current one, with ties in
canonical order. So the older revision opens on blank rows and the current
one on the largest numbers. Row and column identities depend only on the
canonical index, so they can be compared across sorting and revisions. Every
other workbook is a small one. A range reply over 4 MiB is refused as
`range_too_large` and a catalog page over 1 MiB as `response_too_large`, as
Agent Interface Core does, so the app shrinks its request.

`--sheet-case NAME` changes one bound to one unit below (`-below`), exactly at
(`-at`) or one unit above (`-above`) the app's limit, so a run checks which
replies the app accepts. Bounds counted in characters use three-byte
characters and bounds counted in bytes use two-byte characters, and byte
bounds on a whole reply count its serialized JSON, padded with characters JSON
escapes. The app reads the catalog to at most 20 pages: serve 950, 1,000 and
1,001 workbooks to check that bound.

| Case | Bound |
| --- | --- |
| `tabs` | 16 tabs in the large workbook |
| `rows`, `columns` | 10,000 rows and 256 columns in its first tab |
| `cursor` | 512 characters in each next-page cursor |
| `title`, `tab-name` | 240 characters of title, 31 of tab name |
| `text`, `formula` | 16 KiB of text input and 4 KiB of formula input, in row 1, column B |
| `result`, `display` | 64 KiB of text result and of display text, in the same cell |
| `metadata-bytes` | 1 MiB for the first catalog page; above it, the page is sent anyway |
| `range-bytes` | 4 MiB for every range page, filled by a field the app ignores; above it, the page is sent anyway |

The per-cell cases put their cell in the pinned header row, so it is in the
first viewport in either order. The formula's bound counts bytes, so its
literal uses two-byte characters too.

Three cases have no edge: `metadata-shrink` gives every workbook a long
description, so a full first page is refused and the app asks for fewer;
`range-shrink` refuses range pages over 64 KiB, so the first viewport shrinks
before it succeeds; `repeat-cursor` sends the second catalog page with the
cursor the app has already followed. `cursor`, `metadata-shrink` and
`repeat-cursor` act on a second catalog page, so they need more than 50
`--sheets`.

These replies come from a stand-in shaped on purpose. What Agent Interface Core
itself admits, such as its 50,000-cell and storage limits, is tested in its own
repository.

### The guard

`stress guard` keeps the host usable. `stress launch` starts it and passes on
its options; it can also run alone, for a run without an app. Run it where the
host's terminal and memory counts can be read. Some sandboxes allow the load
but not these reads. Every 250 ms (`--every-ms`) it reads them and replaces
`guard-status.json` in the fixture directory. The file records the time, the counts, the limits and
whether they allow load, with the reason when they do not. The limits are:

- At least `--pty-reserve` (100) pseudo-terminals stay free. Terminals in use
  are counted conservatively: the larger of the numbered device nodes and all
  of them, legacy ones included.
- Available memory stays above `--memory-floor-mib`: 3072 without an app, 1536
  by default for a run with the app, which needs memory of its own to start.
- Swap use grows by no more than `--swap-growth-mib` (0) from the start, and
  macOS memory pressure stays at or below `--memory-pressure-max` (1, normal).
- At least `--disk-floor-gib` (15) GiB of disk stay free.

The status also counts running builds: `cargo`, compilers and linkers.
Neither `stress run` nor the app starts while one runs, since a large build
would distort the measurements, and while the app runs, a build or test run
that starts on the machine ends the run at once: the stress test yields to
it. During a run with the app, a pressure or build count that cannot be read
also ends the run. So a run with the app needs a machine where no `cargo`
runs at all, editor checks included, and is started from the built
`agent-interface-bench`, not with `cargo run`. The harness's own process and
the processes it was started from are not counted. For a run with the app, the status records the app's own
memory footprint beside the host's available memory, which also moves with
file cache.

`stress run` starts only with a status under a second old that allows load. It
plans only as many panes as fit within the reserve, with 10 more left free so
that a finished seed never leaves the guard holding new load, spreading the
reduction evenly so that every tab keeps at least one pane, and records any
reduction in the manifest. Before each session it checks the status again and stops
creating sessions when the limits are reached. A run whose seeding stopped
early says so in its manifest (`complete` is false); it is held and sampled,
but `stress launch` starts no app against it. The app starts only on a status
under a second old that allows load, with no build running. It adds an OpenCode session
only while the status allows load. It adds nothing once the status is more
than a second old, and stops the run, with its tmux server, once the status
is more than two seconds old or reports a crossed limit or an ended guard.

The guard also acts on its own. If free pseudo-terminals or disk fall below
their floor, swap grows, memory pressure rises, or available memory keeps
falling below the floor, it stops every
private tmux server the run registered under `servers/`, each on its own
socket, and the app `stress launch` started. It records this in
`guard-teardown.json`. A missing guard never means no limits: if the guard
ends or stops updating its status for more than two seconds without a stop
being asked for, `stress launch` stops the same servers and the app itself.
Tools that start their own tmux servers for a run register each one first,
with its socket path and, once known, its process ID, under `servers/`. The
guard stops only a socket in a private directory inside the fixture directory,
or one `stress run` made under `/tmp` and recorded, and only when the server
answering on it has the registered process ID and start time. It runs
`kill-server` there with that directory as `TMUX_TMPDIR`, and kills a server
that does not answer within 5 seconds by its process ID, only if that process
started when the registration says. `stress launch`
records the app as pending before Launch Services starts it, so a teardown
also stops an app that started but was never fully recorded. A teardown
first marks the start abandoned and asks everything to stop, and the bundle's
launcher runs `stress gate` just before it starts the app, so the app never
starts on a limit crossed after Launch Services was asked to open it. A process is
identified by its process ID together with its start time, recorded when the
bundle's launcher starts, which the app keeps, so a later process given the
same ID is never stopped. `stress stop`, a `stop` file, the
run's `stop.json` or an interrupt of `stress launch` stop everything in the
same order. When the run stops, `stop.json` says why.

### Isolation

The app keeps its shell registry in `$TMUX_TMPDIR/agent-interface-UID`
(`/tmp/agent-interface-UID` when `TMUX_TMPDIR` is unset or empty). The
fixture starts the app with its own private `TMUX_TMPDIR`, so the app under
test keeps its registry and lock there, apart from the installed app's.
The fixture's library binds every terminal pane to the
fixture's own tmux server, so the app never needs to start a shell of its
own. A shell server the app starts anyway, from Open Terminal, has its socket
in that registry; a teardown, and the end of `stress run`, stop it with the
fixture's own servers.

`stress launch --app` supports only builds that keep the registry under
`TMUX_TMPDIR`. An earlier build, any build served with `--protocol 1`
included, keeps its registry at `/tmp/agent-interface-UID` whatever its
environment, and so shares the installed app's registry and lock. Do not
launch one on an account where that path exists.

`stress launch` refuses an installed app. It starts the build through Launch
Services from a disposable bundle with its own bundle identifier, asking for
it to open in the background. The app activates itself as it starts, so its
window may still come forward. Without `--app`, it supervises the
guard alone, for a run of tmux load with no app. The bundle
runs the build with only the fixture's environment variables: a private home
(`HOME` and `CFFIXED_USER_HOME`), private XDG directories, temporary folder
and `TMUX_TMPDIR`, the fixture's `agent-interface` command, settings with logging off
and setup done, and the fixture's library. `stress launch` records the
build's SHA-256 and the commit it was built from, given with `--commit`, in
`app.json`, with the checkout's own commit and state at launch for context.
A build's checkout may have moved on since it was built, so the commit is
never guessed. It also snapshots the account's own app locations.
`stress stop` stops only that process, after checking it still runs the same
executable, removes the bundle, and lists in `app-stop.json` any of those
locations that changed. Record `app.json` with every result.

### What the fixture measures, and what needs more

On its own, the fixture records resource use, attached clients and the app's
requests. Paint, readiness and input timing need either screen capture with
the display measurements' permissions, or an observation build of the app,
described next.

### Receipts from an observation build

An observation build is a test-only build of the app with hooks that report
from inside the app. It is not part of the product or of this repository:
`stress observe` and `--observe yes` are only clients for such a build made
outside the tree. `stress launch --observe
yes` turns its hooks on. The app then listens on `o/observe.sock` in the
fixture directory. A client writes commands, one per line as `SEQ VERB ARGS`,
and reads receipts as JSON lines, each with `mono`, nanoseconds of
`CLOCK_MONOTONIC`. Commands select tabs and workspaces, type or paste into a
terminal leaf through the view's input path, scroll, resize the window, open
a Document or Sheet, sample a pane's changed renders for a few seconds, and
report the selected tab's state. Receipts mark when each command was received
and applied, when a fresh-paint marker was first painted, and when a Document
or Sheet was ready. A Document reported as `cached` was still on screen from
before; one reported as `fresh` loaded again.

`stress observe --root DIR` is a client for that socket. It sends each line
of its standard input as a command and writes `commands.jsonl` and
`receipts.jsonl` in the fixture directory. Each line carries `observer_ns`,
the time it sent or received the line on the same clock, so a marker written
to a pane can be timed against the paint receipt that reports it.

Receipts time the app's own paint calls and page callbacks. They do not
include the compositor, the display or the operating system's key handling,
which only the display measurements cover. Label results from an observation
build as such, separately from the production build's.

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
