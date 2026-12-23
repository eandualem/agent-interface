//! Makes the VP9 clips the trial on the Mac plays, since macOS has no VP9
//! encoder: one stream in MP4 and in WebM, each with and without Opus sound.
//! They go into the folder `BENCH_OUT` names. Runs on Linux only.

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("The clips are made on Linux.");
}

#[cfg(target_os = "linux")]
fn main() {
    let out = std::env::var("BENCH_OUT").expect("BENCH_OUT names the folder for the clips");
    linux::make(&out);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    use agent_interface_video::trial::linux::{Clip, write};

    pub fn make(out: &str) {
        // Each file by itself, so a container that refuses the stream does
        // not take the others with it.
        let failed = AtomicBool::new(false);
        let missed = &failed;
        std::thread::scope(|scope| {
            for container in ["mp4", "webm"] {
                for with_sound in [false, true] {
                    scope.spawn(move || {
                        let kind = if with_sound { "opus" } else { "silent" };
                        let file = format!("{out}/vp9-{kind}.{container}");
                        let began = Instant::now();
                        let clip = Clip {
                            size: (1920, 1080),
                            seconds: 8,
                            bits: 8_000_000,
                            h264: false,
                            sound: with_sound,
                            index_first: true,
                        };
                        match write(&file, clip) {
                            Ok(()) => println!(
                                "{file}: {} bytes in {:.1} s",
                                std::fs::metadata(&file).map_or(0, |file| file.len()),
                                began.elapsed().as_secs_f64()
                            ),
                            Err(error) => {
                                println!("{file}: FAILED, {error}");
                                missed.store(true, Ordering::Relaxed);
                            }
                        }
                    });
                }
            }
        });
        if failed.into_inner() {
            std::process::exit(1);
        }
    }
}
