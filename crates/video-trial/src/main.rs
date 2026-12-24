//! A trial, not product code: the same MP4s in a web view and in
//! AVFoundation, on macOS. `run.sh` beside this crate runs all of it and
//! prints one table; the crate goes once the app's player is decided.
//!
//! Each case runs in a process of its own, one after another, since all
//! players share the machine's video decoder.

// Only macOS runs a case; the rest is built elsewhere too, to check it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::{path::Path, process::ExitCode};

#[cfg(target_os = "macos")]
mod macos;
mod plan;
mod report;
mod source;

const USAGE: &str = "usage: video-trial CLIPS_FOLDER
       video-trial case KIND PLAYER CLIP PIECE_MIB CLIPS_FOLDER";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["case", kind, player, clip, piece, folder] => {
            match plan::Case::read([kind, player, clip, piece]) {
                Some(case) => run(case, Path::new(folder)),
                None => Err(USAGE.to_owned()),
            }
        }
        [folder] => plan::run(Path::new(folder)),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("video-trial: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
fn run(case: plan::Case, folder: &Path) -> Result<(), String> {
    macos::run(case, folder)
}

#[cfg(not(target_os = "macos"))]
fn run(_: plan::Case, _: &Path) -> Result<(), String> {
    Err("a case runs on macOS only".to_owned())
}
