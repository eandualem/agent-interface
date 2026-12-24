//! One video in a web view, with GTK turned as the app turns it.
//!
//! `video-trial READY WAY LOOP CLIP`. READY is what `video-stand-in.py --serve-only`
//! printed. WAY is `can`, which only asks the page what it decodes, `blob`, which fetches
//! the file in pieces and plays the blob of them, or `stream`, which plays the file's own
//! address. LOOP is the milliseconds between two turns of GTK, or `own` for GTK's own loop.
//! With TRIAL_BRIEF set it plays for 5 s and does nothing more.
//! Each step is a line of JSON with the wall clock in milliseconds.

#[cfg(target_os = "linux")]
mod linux;

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
    #[cfg(not(target_os = "linux"))]
    eprintln!("This trial is for WebKitGTK.");
}
