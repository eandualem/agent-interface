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

    use agent_interface_video::trial::{Picture, RATE, sound};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app::AppSrc;

    const SIZE: (usize, usize) = (1920, 1080);
    const FRAMES_A_SECOND: u64 = 60;
    const SECONDS: u64 = 8;

    pub fn make(out: &str) {
        gst::init().expect("GStreamer");
        println!("{}", gst::version_string());
        // Each file by itself, so a container that refuses the stream does
        // not take the others with it.
        let failed = AtomicBool::new(false);
        let missed = &failed;
        std::thread::scope(|scope| {
            for (container, muxer) in [("mp4", "mp4mux faststart=true"), ("webm", "webmmux")] {
                for with_sound in [false, true] {
                    scope.spawn(move || {
                        let kind = if with_sound { "opus" } else { "silent" };
                        let file = format!("{out}/vp9-{kind}.{container}");
                        let began = Instant::now();
                        match write(&file, muxer, with_sound) {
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

    fn write(file: &str, muxer: &str, with_sound: bool) -> Result<(), String> {
        let (width, height) = SIZE;
        let mut line = format!(
            "{muxer} name=mux ! filesink location={file} \
             appsrc name=picture format=time block=true max-bytes=20000000 \
             caps=video/x-raw,format=NV12,width={width},height={height},\
             framerate={FRAMES_A_SECOND}/1,colorimetry=bt709 \
             ! videoconvert ! vp9enc deadline=1 cpu-used=8 threads=4 row-mt=true \
             target-bitrate=8000000 keyframe-max-dist=120 ! vp9parse ! queue ! mux. "
        );
        if with_sound {
            line.push_str(&format!(
                "appsrc name=sound format=time block=true \
                 caps=audio/x-raw,format=S16LE,layout=interleaved,rate={RATE},channels=1 \
                 ! audioconvert ! opusenc ! opusparse ! queue ! mux. "
            ));
        }
        let pipeline = gst::parse_launch(&line)
            .map_err(|error| error.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline")?;
        let source = |name: &str| {
            pipeline
                .by_name(name)
                .and_then(|element| element.downcast::<AppSrc>().ok())
        };
        let picture = source("picture").ok_or("no picture source")?;
        let audio = source("sound");
        let failed = |error: gst::StateChangeError| error.to_string();
        pipeline.set_state(gst::State::Playing).map_err(failed)?;

        std::thread::scope(|scope| {
            scope.spawn(move || {
                let drawn = Picture::new(width, height);
                for number in 0..SECONDS * FRAMES_A_SECOND {
                    let mut bytes = vec![0; width * height * 3 / 2];
                    let (luma, chroma) = bytes.split_at_mut(width * height);
                    let at = number as f64 / FRAMES_A_SECOND as f64;
                    drawn.draw(number as u32, at, (luma, width), (chroma, width));
                    let time = |frame: u64| {
                        gst::ClockTime::from_nseconds(frame * 1_000_000_000 / FRAMES_A_SECOND)
                    };
                    let mut buffer = gst::Buffer::from_mut_slice(bytes);
                    let stamped = buffer.get_mut().expect("a new buffer");
                    stamped.set_pts(time(number));
                    stamped.set_duration(time(number + 1) - time(number));
                    if picture.push_buffer(buffer).is_err() {
                        return;
                    }
                }
                let _ = picture.end_of_stream();
            });
            if let Some(audio) = audio {
                scope.spawn(move || {
                    // A tenth of a second at a time.
                    let count = u64::from(RATE) / 10;
                    for part in 0..SECONDS * 10 {
                        let samples = sound(part * count, count as usize);
                        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                        let mut buffer = gst::Buffer::from_mut_slice(bytes);
                        let stamped = buffer.get_mut().expect("a new buffer");
                        stamped.set_pts(gst::ClockTime::from_mseconds(part * 100));
                        stamped.set_duration(gst::ClockTime::from_mseconds(100));
                        if audio.push_buffer(buffer).is_err() {
                            return;
                        }
                    }
                    let _ = audio.end_of_stream();
                });
            }
            let bus = pipeline.bus().ok_or("no bus")?;
            let ended = bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(240),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
            let answer = match ended.as_ref().map(|message| message.view()) {
                Some(gst::MessageView::Eos(_)) => Ok(()),
                Some(gst::MessageView::Error(error)) => Err(format!(
                    "{} ({})",
                    error.error(),
                    error.debug().unwrap_or_default()
                )),
                _ => Err("no end after 240 s".to_owned()),
            };
            // Also lets go of a source that still waits to hand on a picture.
            pipeline.set_state(gst::State::Null).map_err(failed)?;
            answer
        })
    }
}
