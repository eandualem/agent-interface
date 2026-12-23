//! What the trial does on macOS: one measurement a process, one after
//! another.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use super::{Buffer, Clip, USUAL, held, shot, write};
use crate::{
    mac::{allow_vp9, clock, playable},
    trial::{
        Speed, Stage,
        alone::{LIMIT, alone},
        runs::{RATE, SECONDS, Show, each, measure, media_type, megabytes, opened, own, play},
    },
};

/// Write the clips into `out`, then measure each case in a process of its
/// own. `vp9` is the folder with the clips made on Linux.
pub fn every(out: &Path, vp9: Option<&Path>) -> Result<(), String> {
    println!(
        "Measures the empty window, writes its clips, then measures for about 4 minutes; a measurement that hangs is \
         ended after {} s. It opens one window after another, which must stay in sight. {} \
         Everything it writes is in the folder given, and the clips are deleted at the end.",
        LIMIT.as_secs(),
        if std::env::var_os("VIDEO_TRIAL_SOUND").is_some() {
            "It plays SOUND."
        } else {
            "It is silent."
        },
    );
    println!(
        "Times end when the window has painted; the display shows it one turn later or more. \
         The machine is shared, so the processor's numbers hold only beside the empty window's."
    );
    // The others are compared with this one, so without it none is worth its
    // time.
    println!("\n== empty");
    if let Err(error) = alone(&["empty".to_owned()]) {
        return Err(format!(
            "{error}\nThe whole run ends here: nothing can be measured."
        ));
    }
    let mut failed = 0;
    let clip = Clip {
        size: (1920, 1080),
        rate: RATE,
        seconds: SECONDS,
        bits: 12_000_000,
        hevc: false,
        index_first: true,
    };
    let large = Clip {
        size: (3840, 2160),
        bits: 45_000_000,
        ..clip
    };
    let clips = [
        ("1080p60.mp4", clip),
        (
            "1080p60-index-last.mp4",
            Clip {
                index_first: false,
                ..clip
            },
        ),
        (
            "1080p60-long.mp4",
            Clip {
                seconds: 120,
                bits: 20_000_000,
                ..clip
            },
        ),
        ("2160p60.mp4", large),
        (
            "2160p60-hevc.mp4",
            Clip {
                hevc: true,
                bits: 30_000_000,
                ..large
            },
        ),
    ];
    for (name, clip) in clips {
        let path = out.join(name);
        // The writer takes no place where a file already is.
        let _ = std::fs::remove_file(&path);
        match write(&path, clip) {
            Ok(()) => println!("wrote {name}, {}", megabytes(&path)),
            Err(error) => {
                println!("FAILED to write {name}: {error}");
                failed += 1;
            }
        }
    }
    let at = |name: &str| out.join(name).to_string_lossy().into_owned();
    let (plain, last) = (at("1080p60.mp4"), at("1080p60-index-last.mp4"));
    let mut runs: Vec<Vec<String>> = vec![
        own(&["play", "matched", &plain]),
        own(&["play", "plain", &plain]),
        own(&["play", "matched", &at("2160p60.mp4")]),
        own(&["play", "matched", &at("2160p60-hevc.mp4")]),
        own(&["play", "layer", &plain]),
        own(&["still", &plain]),
        own(&["colours", &plain]),
        own(&["long", &at("1080p60-long.mp4")]),
    ];
    runs.extend(opened(&plain, &last));
    runs.push(own(&["menu", "matched", &plain, &at("menu-matched.png")]));
    runs.push(own(&["menu", "plain", &plain, &at("menu-plain.png")]));
    runs.push(own(&["menu", "layer", &plain, &at("menu-layer.png")]));
    let mut files: Vec<PathBuf> = vp9
        .and_then(|folder| std::fs::read_dir(folder).ok())
        .into_iter()
        .flatten()
        .filter_map(|file| Some(file.ok()?.path()))
        .filter(|path| media_type(path).is_some())
        .collect();
    files.sort();
    if files.is_empty() {
        println!("NOT RUN: VP9, no clips were given");
    }
    for file in files {
        runs.push(own(&["vp9", &file.to_string_lossy()]));
    }
    failed += each(&runs);
    for (name, _) in clips {
        let _ = std::fs::remove_file(out.join(name));
    }
    match failed {
        0 => Ok(()),
        _ => Err(format!("{failed} of its parts, named above")),
    }
}

/// Do the one measurement `words` name, on `stage`, and say whether its
/// window could be seen: without that no number of it holds.
pub async fn one(stage: Rc<Stage<Buffer>>, words: Vec<String>) -> Result<(), String> {
    const INVALID: &str = "INVALID: window not visible";
    let window = stage.window.get().ok_or("the window is not open")?;
    let opened = clock();
    while !shot::visible(window)? {
        if clock() - opened > 5.0 {
            return Err(format!("{INVALID} within 5 s of its start"));
        }
        stage.sleep(0.05).await;
    }
    println!("  window visible at the start: true");
    let known: Vec<&str> = words.iter().map(String::as_str).collect();
    let result = match known[..] {
        ["colours", file] => colours(&stage, file).await,
        ["vp9", file] => {
            allow_vp9();
            for kind in [
                "video/mp4; codecs=\"vp09.00.41.08\"",
                "video/mp4; codecs=\"vp09.00.41.08, opus\"",
                "video/webm; codecs=\"vp9\"",
                "video/webm; codecs=\"vp9, opus\"",
            ] {
                println!("  the system says it plays {kind}: {}", playable(kind));
            }
            play(&stage, USUAL, file).await
        }
        _ => measure(&stage, &words).await,
    };
    let visible = shot::visible(window)?;
    println!("  window visible at the end: {visible}");
    if !visible {
        println!("  {INVALID} at the end");
    }
    result
}

/// Whether the player really converts a picture's colours for GPUI.
async fn colours(stage: &Rc<Stage<Buffer>>, file: &str) -> Result<(), String> {
    let mut reds = Vec::new();
    for drawn in ["matched", "plain"] {
        let show = Show::new(stage, drawn, file, Speed::default())?;
        let asked = clock();
        show.player.play();
        show.player.show();
        show.picture(asked).await?;
        let seen = held(stage)?;
        println!(
            "  {drawn}: red patch {:?}, matrix {}, {}",
            seen.red, seen.matrix, seen.format
        );
        reds.push(seen.red);
        show.player.hide();
    }
    println!("  by hand: matched about [76, 85, 255], plain about [55, 98, 255]");
    if reds[0].iter().zip(reds[1]).all(|(a, b)| a.abs_diff(b) < 4) {
        println!("  A and B are the same: the conversion did not happen");
    }
    Ok(())
}
