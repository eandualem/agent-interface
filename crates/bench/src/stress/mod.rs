//! `stress`: the stress test's fixture (`BENCHMARKING.md`).
//!
//! - `stress run` builds the load in a new fixture directory and holds it:
//!   a private tmux server with a named session per terminal pane, a
//!   library of workspaces and tabs bound to them, and a served profile with
//!   large Documents. It samples the host and the processes it knows of to
//!   JSON lines, and keeps the guards until it is stopped.
//! - `stress launch` starts an app build against that fixture, isolated
//!   from the account's own settings, library and tmux servers.
//! - `stress stop` stops that app by its exact process ID.
//! - `stress guard` reads the host's terminal and memory counts where the
//!   load's own process may not, and keeps the run within its limits.
//! - `stress gate` succeeds only if the app may start now; the bundle's
//!   launcher runs it just before it starts the app.
//! - `stress observe` sends commands to an observation build of the app and
//!   keeps its receipts.

mod guard;
pub mod host;
mod launch;
mod observe;
mod run;
pub use run::tear_down_run;
mod seed;
mod serve;
mod sheets;
mod status;

use crate::options::Options;

pub fn main(args: &[String]) -> Result<(), String> {
    let options = || Options::parse(&args[1..]);
    match args.first().map(String::as_str) {
        Some("run") => run::run(&options()?),
        Some("launch") => launch::launch(&options()?),
        Some("stop") => launch::stop(&options()?),
        Some("guard") => status::guard(&options()?),
        Some("gate") => launch::gate(&options()?),
        Some("observe") => observe::observe(&options()?),
        _ => Err("stress needs run, guard, gate, launch, stop or observe".into()),
    }
}
