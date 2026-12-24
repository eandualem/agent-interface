//! Measures what watching a worktree costs, and how soon a change is told.
//!
//! On Linux it takes no arguments, on a Mac `--mac-run`, and after that the path
//! of the same program built from another commit, if the two are to be compared.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "linux")]
fn main() {
    linux::measure();
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    mac::run()
}
