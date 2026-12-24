//! Measures the watch on a Mac, on 10,000 tracked files and as many ignored ones.
//!
//! One process changes the files, and another one that does nothing else has the
//! watch. So what the watch uses can be told from what the changes use, and the
//! process that watches can be another build. Both read the same clock.

mod block;
mod driver;
mod fixture;
mod listener;
mod load;
mod probes;
mod report;
mod system;
mod worker;

use std::{
    env,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    os::unix::ffi::OsStrExt as _,
    process::{self, ExitCode},
    thread,
    time::Duration,
};

/// Longer than all of it takes.
const END: Duration = Duration::from_secs(180);

pub fn run() -> ExitCode {
    // In each process, as one that hangs does not see that the other has ended.
    thread::spawn(|| {
        thread::sleep(END);
        eprintln!("not done after {} seconds", END.as_secs());
        process::exit(1);
    });
    let given: Vec<OsString> = env::args_os().skip(1).collect();
    match given.as_slice() {
        [what, top] if what == "--worker" => worker::run(top.as_ref()),
        [what] if what == "--mac-run" => driver::run(None),
        [what, other] if what == "--mac-run" => driver::run(Some(other.as_ref())),
        _ => {
            eprintln!("watch_bench --mac-run [OTHER_PROGRAM]");
            ExitCode::FAILURE
        }
    }
}

/// The bytes of a name. Two that look the same can differ in them.
fn hex(name: &OsStr) -> String {
    let mut text = String::new();
    for byte in name.as_bytes() {
        let _ = write!(text, "{byte:02x}");
    }
    text
}
