//! Writes the trial's clips with GStreamer's encoders.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;

use crate::trial::{Picture, RATE, sound};

/// Pictures a second in every clip.
const FRAMES_A_SECOND: u64 = 60;
/// The longest one may take to write, in seconds.
const LIMIT: u64 = 300;

/// Which clip to write.
#[derive(Clone, Copy, Debug)]
pub struct Clip {
    /// Points across and down.
    pub size: (usize, usize),
    /// Its length.
    pub seconds: u64,
    /// Bits a second.
    pub bits: u32,
    /// H.264 instead of VP9.
    pub h264: bool,
    /// Whether it has sound, as Opus: the runner has no encoder for AAC.
    pub sound: bool,
    /// Whether an MP4's index stands before its pictures.
    pub index_first: bool,
}

/// Write `clip` to `file`.
pub fn write(file: &str, clip: Clip) -> Result<(), String> {
    gst::init().map_err(|error| error.to_string())?;
    let (width, height) = clip.size;
    let Clip { seconds, bits, .. } = clip;
    let muxer = match (file.ends_with(".webm"), clip.index_first) {
        (true, _) => "webmmux",
        (_, true) => "mp4mux faststart=true",
        _ => "mp4mux",
    };
    let encoder = if clip.h264 {
        format!("openh264enc bitrate={bits} gop-size=120 complexity=low ! h264parse")
    } else {
        format!(
            "vp9enc deadline=1 cpu-used=8 threads=4 row-mt=true target-bitrate={bits} \
             keyframe-max-dist=120 ! vp9parse"
        )
    };
    let mut line = format!(
        "{muxer} name=mux ! filesink location={file} \
         appsrc name=picture format=time block=true max-bytes=20000000 \
         caps=video/x-raw,format=NV12,width={width},height={height},\
         framerate={FRAMES_A_SECOND}/1,colorimetry=bt709 \
         ! videoconvert ! {encoder} ! queue ! mux. "
    );
    if clip.sound {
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
            for number in 0..seconds * FRAMES_A_SECOND {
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
                for part in 0..seconds * 10 {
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
            gst::ClockTime::from_seconds(LIMIT),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        let answer = match ended.as_ref().map(|message| message.view()) {
            Some(gst::MessageView::Eos(_)) => Ok(()),
            Some(gst::MessageView::Error(error)) => Err(format!(
                "{} ({})",
                error.error(),
                error.debug().unwrap_or_default()
            )),
            _ => Err(format!("no end after {LIMIT} s")),
        };
        // Also lets go of a source that still waits to hand on a picture.
        pipeline.set_state(gst::State::Null).map_err(failed)?;
        answer
    })
}
