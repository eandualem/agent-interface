//! One video in a web view, with GTK turned as the app turns it.
//!
//! `video-trial READY WAY LOOP CLIP`. READY is what `video-stand-in.py --serve-only`
//! printed. WAY is `data`, which fetches the file in pieces and plays a data: address made
//! of them, or `stream`, which plays the file's own address. `auto`,
//! `metadata` and `loop` play that through a pipe between the reader and GTK: with the page
//! as it is, with preload="metadata" and no play before the metadata is there, and looping
//! until it plays. `whole` is `metadata` without the seeks, from the start to the end of the
//! clip. LOOP is the milliseconds between two turns of GTK, or `own` for GTK's own
//! loop.
//! Each step is a line of JSON with the wall clock in milliseconds.

#[cfg(target_os = "linux")]
mod linux;

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
    #[cfg(not(target_os = "linux"))]
    eprintln!("This trial is for WebKitGTK.");
}
