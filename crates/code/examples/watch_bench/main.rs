//! Measures what watching a worktree costs, and how soon a change is told.

#[cfg(target_os = "linux")]
mod linux;

fn main() {
    #[cfg(target_os = "linux")]
    linux::measure();
    #[cfg(not(target_os = "linux"))]
    println!("this measures the watch on Linux");
}
