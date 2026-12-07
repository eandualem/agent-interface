//! The milestone-0 benchmark harness
//! (`BENCHMARKING.md`).
//!
//! A development tool, never shipped. Every tmux process it starts runs on a
//! private server through `agent-interface-test-support`. See
//! `BENCHMARKING.md` for how to run it.

#![deny(unsafe_code)]

mod activities;
mod agent_output;
mod child;
mod compare;
mod document;
mod dump;
mod engine;
mod environment;
mod gate1;
mod gate5;
#[cfg(target_os = "macos")]
mod macos;
mod memory;
mod options;
mod payload;
mod producers;
mod record;
mod replay;
mod stats;
mod stress;

/// The owned display data the engine fills, from the `term` crate.
mod display {
    pub use agent_interface_term::{Attributes, Color, Screen, Underline, Width};
}

use std::process::ExitCode;

use options::Options;

const USAGE: &str = "usage: agent-interface-bench gate1 --out DIR [options]
  --size BYTES        bytes of each payload (20000000)
  --seed N            payload seed (1)
  --payloads LIST     comma-separated: ascii,unicode,color,scroll (all)
  --tmux-warmup N     tmux runs before timing (1)
  --tmux-runs N       timed tmux runs per payload (10)
  --engine-warmup N   replays before timing (2)
  --engine-runs N     timed replays per engine and payload (10)
  --chunk BYTES       control-wire bytes per decode call (65536)
  --frame-rate HZ     display refresh the read-out schedule models (120)
  --keep DIR          keep the payloads, recordings and final screens in DIR

usage: agent-interface-bench gate2|gate3|gate4 --out DIR [options]   (macOS)
  display measurements; each measured window must stay fully
  visible, and the program running this needs Screen Recording and
  Accessibility (posting events) access
  --targets LIST      app,ghostty,ghostty-tmux (gate2: app,ghostty-tmux;
                      gate3: all three; gate4: app,ghostty)
  --runs N            timed runs per target (gate2: 5; gate3, gate4: 1)
  --window PATH       the bench-window example (examples/bench-window next to
                      this program)
  --ghostty PATH      Ghostty's app bundle (/Applications/Ghostty.app); each run
                      starts a separate instance with its own configuration
  --origin X,Y        top left of every measured window, in points (40,60);
                      the window must lie on the main display
  --refresh HZ        the display's refresh rate, when it reports none
  gate2: --payloads LIST (all four), --size BYTES (20000000), --seed N (1),
         --warmup N (1); --vtebench DIR, a vtebench checkout at the pinned
         commit with its release build (without it, vtebench is not run and
         the gate cannot pass), --vtebench-runs N (2), --vtebench-bytes BYTES
         (8388608), --vtebench-secs S (10)
  gate3: --keys N (40), --warmup-keys N (5), --conditions idle,busy, --seed N (1)
  gate4: --seconds S (30), --scenarios fire,scroll
  a run with fewer payloads, conditions, scenarios, keys, bytes, seconds or
  vtebench runs or cases than the gate needs is an exploratory subset: it can
  fail the gate but not pass it

usage: agent-interface-bench gate5 --out DIR [options]
  control-mode state recovery, on the tmux first on PATH
  --scenarios LIST    attach,pause,split-attach,split-pause,resize,flow,
                      own-pause,exit,hooks (all)
  --fixtures LIST     the fixtures to run (all; see crates/bench/src/gate5/fixtures.rs)
  --flow-seconds S    how long the flow scenario's pane counts (6)
  --pauses N          stalls in the own-pause scenario (20)

usage: agent-interface-bench count [--seconds S]
  prints consecutive numbers in colour for gate 5's flow scenarios (5)

usage: agent-interface-bench fire|scroll-test [--seconds S] [--seed N] [--ready FILE]
  output the display gates run in the measured pane; --ready creates FILE
  once the first output is written; fire also takes --cols N --rows N (the
  terminal's size)

usage: agent-interface-bench agent-output [options]
  agent-style output for the stress test, run inside a pane: full-screen
  redraws in synchronized updates on the alternate screen, streamed
  Markdown and code, tool-output bursts; deterministic from the seed. Each
  line TOKEN on standard input draws a frame at once with the marker
  seen-HASH on its bottom row, HASH being TOKEN's 64-bit FNV-1a hash in hex
  --activity NAME     agent, or build, log (a growing log), top (a process
                      monitor's full redraws) or scrollback (a long history
                      fill), each under a status row with the marker (agent)
  --rate NAME         realistic (30 fps; top 2) or accelerated (120 fps; top
                      60) (realistic)
  --fps HZ            frames per second; 0 draws as fast as the pane takes them
  --bytes-per-second B  most bytes written per second (0, no limit)
  --seconds S         how long to run (0, until stopped)
  --seed N            content seed (1)
  --cols N --rows N   the screen size (the terminal's, following resizes)

usage: agent-interface-bench document --out FILE [--bytes N] [--seed N] [options]
  a self-contained HTML Document of exactly N bytes (default 4193280; up to
  33554432 for served Documents) with tables, code and inline PNG images
  --json-blocks N     embed N tagged <pre data-backbone-json=\"1\"> blocks (0)
  --json-bytes N      target bytes per tagged JSON block (65536)
  --plain-images      wrap inline images in <div> instead of <figure>

usage: agent-interface-bench stress run --root DIR [options]
  builds the stress load in DIR and holds it until DIR/stop
  exists or it is interrupted: a private tmux server with a session per
  pane, a library bound to them, a served profile with large Documents; it
  samples to DIR/resources.jsonl and keeps the guards
  --workspaces N --tabs N   (5, 20)    --panes N or LOW-HIGH (4-5)
  --mix LIST          what panes run, in turn: agent, build, log, top,
                      scrollback, shell (agent,agent,build,log,top,scrollback,
                      shell,shell)
  --rate NAME         the generators' rate (realistic)
  --documents N       Documents served (one per tab); --document-bytes N (up to 32 MiB)
  --document-json-blocks N (0)  --document-json-bytes N (65536)
  --history-limit N   private tmux server scrollback lines (100000)
  --show-agents       start the seeded library with the agents panel shown
  --agents N (0)      --swarms N (0)  --runs N (0)  synthetic roster workload
  --conversation-messages N (0)  --conversation-images N (0)  conversation workload
  --sheets N (0)      Sheets served, a 10,000 x 256 workbook with two revisions
                      first; --sheet-case NAME moves one bound below, at or
                      above the app's limit (BENCHMARKING.md)
  --protocol 1|2      the Agent Backbone protocol the served profile speaks (2)
  --opencode PATH     turn shell panes into offline OpenCode sessions one at a
                      time, every --opencode-every S (10), while the guards
                      allow, at most --opencode-max N
  --sample-ms N (1000)   --run NAME (DIR's name)   --seed N (1)
  DIR must hold a current status from stress guard, which sets the limits

usage: agent-interface-bench stress launch --root DIR [--app PATH] [options]   (macOS)
  creates DIR and supervises the run: starts stress guard on it, waits for
  the run's manifest, starts the app build PATH through a disposable bundle
  with its own identifier (recording its SHA-256 and commit in DIR/app.json),
  and stops every registered tmux server and the app if the guard ends,
  falls silent or reports a crossed limit; without --app it supervises
  the guard alone. The app is asked to open in the background, but its
  window may come forward. It starts only while no build runs (cargo,
  compilers and linkers count), and a build that starts during the run
  ends it, so run this from a built binary, not with cargo run
  --commit SHA        the commit PATH was built from (required with --app)
  --observe yes       enable an observation build's receipts socket
  --wait-s S          how long to wait for the manifest and then for the
                      app to be allowed to start (900)
  --bench-commit SHA  the commit this program was built from, for the record
  and stress guard's options, which it passes on

usage: agent-interface-bench stress guard --root DIR [options]
  keeps DIR/guard-status.json current and tears the run down at a limit
  --pty-reserve N (100)  --memory-floor-mib N (3072; 1536 under stress launch
  with --app)  --swap-growth-mib N (0)  --disk-floor-gib N (15)
  --memory-pressure-max N (1, normal; 2 is warning, 4 critical)
  --every-ms N (250)     --run NAME (DIR's name)
  it tears the run down on too few terminals or too little disk, on memory
  pressure above normal, on any swap growth beyond the allowance, or on
  available memory still falling below the floor

usage: agent-interface-bench stress gate --root DIR
  succeeds only while the app may start: a guard status under a second old
  that allows load, no build, no stop asked for; the bundle runs it just
  before it starts the app

usage: agent-interface-bench stress stop --root DIR
  a clean stop: every registered tmux server, then the app by its process
  ID; the run and its guard end; reports changes outside DIR

usage: agent-interface-bench stress observe --root DIR [options]
  sends each line of standard input to an observation build's receipts
  socket and keeps its receipts: DIR/commands.jsonl and DIR/receipts.jsonl,
  each line with observer_ns, this side's CLOCK_MONOTONIC time
  --socket PATH       the socket (DIR/o/observe.sock)
  --wait-s S          how long to wait for it (60)
  --linger-s S        how long to keep receipts after the last command (2)

usage: agent-interface-bench stress host
  one reading of the host's terminals, memory and swap, as JSON

usage: agent-interface-bench probe-display --pid PID [options]   (macOS)
  lists the windows of process PID and captures one, printing frame intervals
  --seconds N         how long to capture (5)
  --window ID         the window of PID to capture (its first one on screen)";

/// Stops the programs the display gates started that are not children of
/// this process, and tears down a stress run, its app and that app's shell
/// servers included, before an interrupt stops the tmux servers.
fn stop_started_programs() {
    stress::tear_down_run("interrupted");
    #[cfg(target_os = "macos")]
    macos::targets::stop_all_opened();
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The gates start private tmux servers, which an interrupt must stop too.
    if args.first().is_some_and(|command| {
        // `stress launch` supervises its guard and stops the run itself.
        command.starts_with("gate")
            || (command == "stress" && args.get(1).is_none_or(|sub| sub != "launch"))
    }) && let Err(error) =
        agent_interface_test_support::stop_servers_when_interrupted(stop_started_programs)
    {
        eprintln!("cannot handle interrupts: {error}");
        return ExitCode::FAILURE;
    }
    let result = match args.first().map(String::as_str) {
        Some("gate1") => Options::parse(&args[1..]).and_then(|options| gate1::run(&options)),
        Some("replay") => {
            Options::parse(&args[1..]).and_then(|options| gate1::replay_child(&options))
        }
        Some("gate5") => Options::parse(&args[1..]).and_then(|options| gate5::run(&options)),
        Some("count") => Options::parse(&args[1..]).and_then(|options| producers::count(&options)),
        Some("fire") => Options::parse(&args[1..]).and_then(|options| producers::fire(&options)),
        Some("agent-output") => {
            Options::parse(&args[1..]).and_then(|options| agent_output::run(&options))
        }
        Some("document") => Options::parse(&args[1..]).and_then(|options| document::run(&options)),
        Some("stress") => stress::main(&args[1..]),
        Some("scroll-test") => {
            Options::parse(&args[1..]).and_then(|options| producers::scroll_test(&options))
        }
        #[cfg(target_os = "macos")]
        Some("gate2") => Options::parse(&args[1..]).and_then(|options| macos::gate2::run(&options)),
        #[cfg(target_os = "macos")]
        Some("gate3") => Options::parse(&args[1..]).and_then(|options| macos::gate3::run(&options)),
        #[cfg(target_os = "macos")]
        Some("gate4") => Options::parse(&args[1..]).and_then(|options| macos::gate4::run(&options)),
        #[cfg(target_os = "macos")]
        Some("probe-display") => {
            Options::parse(&args[1..]).and_then(|options| macos::probe::run(&options))
        }
        _ => Err(String::new()),
    };
    // An interrupt may still be stopping what a gate started.
    agent_interface_test_support::wait_if_interrupted();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}
