//! The trial's parts that touch macOS: writing clips, reading a drawn
//! buffer, and the system's own video layer under a window.

use std::{
    path::Path,
    ptr,
    ptr::NonNull,
    rc::Rc,
    sync::{Arc, mpsc},
    thread::sleep,
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::Retained, rc::autoreleasepool};
use objc2_app_kit::{NSView, NSWindowOrderingMode};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus,
    AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo, AVPlayerLayer, AVVideoAverageBitRateKey,
    AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC, AVVideoColorPrimaries_ITU_R_709_2,
    AVVideoColorPrimariesKey, AVVideoColorPropertiesKey, AVVideoCompressionPropertiesKey,
    AVVideoHeightKey, AVVideoMaxKeyFrameIntervalKey, AVVideoTransferFunction_ITU_R_709_2,
    AVVideoTransferFunctionKey, AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2,
    AVVideoYCbCrMatrixKey,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger,
    kAudioFormatLinearPCM, kAudioFormatMPEG4AAC,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_media::{
    CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateReadyWithPacketDescriptions,
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVAttachmentMode, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
    kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferColorPrimariesKey,
    kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferTransferFunctionKey,
    kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVImageBufferYCbCrMatrixKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVReturnSuccess,
};
use objc2_foundation::{NSNumber, NSString, NSURL};
use raw_window_handle::RawWindowHandle;

mod runs;
mod shot;

pub use runs::{every, one};

use super::{Colour, PANE, Picture, RATE, RED, SlowFile, Stage, sound};
use crate::mac::{Drawn, Frame, dictionary};
pub use crate::mac::{Player, State, clock};

/// A picture as the window draws it.
pub type Buffer = CFRetained<CVPixelBuffer>;

/// The way of drawing for whatever does not compare them.
pub(super) const USUAL: &str = "matched";

/// A player of `file` that draws the way `drawn` names, and the view it needs
/// for that, if any.
pub(super) fn player(
    stage: &Stage<Buffer>,
    drawn: &str,
    file: Arc<SlowFile>,
) -> Result<(Rc<Player>, Option<Under>), String> {
    let drawn = match drawn {
        "matched" => Drawn::Matched,
        "plain" => Drawn::Plain,
        "layer" => Drawn::Layer,
        _ => return Err(format!("no such way to draw: {drawn}")),
    };
    let player = Rc::new(Player::new(file, drawn, stage.wake.clone()));
    let under = if drawn == Drawn::Layer {
        let window = stage.window.get().ok_or("the window is not open")?;
        let under = Under::new(window, &player, PANE);
        Some(under.ok_or("the layer found no place in the window")?)
    } else {
        None
    };
    Ok((player, under))
}

pub(super) fn buffer(frame: Frame) -> Buffer {
    frame.buffer
}

/// What the picture in the window holds: its number, and the rest in words.
pub(super) fn seen(stage: &Stage<Buffer>) -> Result<super::Told, String> {
    let held = held(stage)?;
    Ok(super::Told {
        number: held.number,
        told: format!(
            "{}x{} {}, matrix {}, red patch {:?} (written as {RED:?} in BT.709, limited range)",
            held.size.0, held.size.1, held.format, held.matrix, held.red
        ),
    })
}

/// What the system decodes with, which it does not say.
pub(super) fn parts(_: &Player) -> &'static str {
    "decoded by the system's own choice, which it does not name"
}

/// Save a picture of the window.
pub(super) fn save(stage: &Stage<Buffer>, path: &Path) -> Result<(), String> {
    shot::save(stage.window.get().ok_or("the window is not open")?, path)
}

/// What the picture in the window really holds.
fn held(stage: &Stage<Buffer>) -> Result<Seen, String> {
    let buffer = stage.picture.borrow().clone();
    let buffer = buffer.ok_or("no picture in the window")?;
    let size = (
        CVPixelBufferGetWidth(&buffer),
        CVPixelBufferGetHeight(&buffer),
    );
    seen_in(&buffer, &Picture::new(size.0, size.1))
}

/// Which clip to write.
#[derive(Clone, Copy, Debug)]
pub struct Clip {
    /// Points across and down.
    pub size: (usize, usize),
    /// Pictures a second.
    pub rate: u32,
    /// Its length.
    pub seconds: u32,
    /// Bits a second.
    pub bits: u32,
    /// HEVC instead of H.264.
    pub hevc: bool,
    /// The index before the pictures instead of behind them.
    pub index_first: bool,
}

/// Write `clip` with AAC sound to `path`, where nothing is yet.
pub fn write(path: &Path, clip: Clip) -> Result<(), String> {
    // SAFETY: the writer, its inputs and its buffers stay on this thread, and
    // every setting is of the type its documentation gives.
    unsafe {
        let missing = "a constant of AVFoundation is missing";
        let url = NSURL::from_file_path(path).ok_or("the path is not absolute")?;
        let writer =
            AVAssetWriter::assetWriterWithURL_fileType_error(&url, AVFileTypeMPEG4.ok_or(missing)?)
                .map_err(|error| format!("{error:?}"))?;
        writer.setShouldOptimizeForNetworkUse(clip.index_first);

        let (width, height) = clip.size;
        let number = |value: usize| NSNumber::new_usize(value);
        let colours = dictionary(&[
            (
                AVVideoColorPrimariesKey.ok_or(missing)?,
                AVVideoColorPrimaries_ITU_R_709_2.ok_or(missing)?,
            ),
            (
                AVVideoTransferFunctionKey.ok_or(missing)?,
                AVVideoTransferFunction_ITU_R_709_2.ok_or(missing)?,
            ),
            (
                AVVideoYCbCrMatrixKey.ok_or(missing)?,
                AVVideoYCbCrMatrix_ITU_R_709_2.ok_or(missing)?,
            ),
        ]);
        let pressed = dictionary(&[
            (
                AVVideoAverageBitRateKey.ok_or(missing)?,
                &number(clip.bits as usize),
            ),
            // A whole picture every two seconds, as exporters do.
            (
                AVVideoMaxKeyFrameIntervalKey.ok_or(missing)?,
                &number(clip.rate as usize * 2),
            ),
        ]);
        let codec = if clip.hevc {
            AVVideoCodecTypeHEVC
        } else {
            AVVideoCodecTypeH264
        };
        let pictures = AVAssetWriterInput::initWithMediaType_outputSettings(
            AVAssetWriterInput::alloc(),
            AVMediaTypeVideo.ok_or(missing)?,
            Some(&dictionary(&[
                (AVVideoCodecKey.ok_or(missing)?, codec.ok_or(missing)?),
                (AVVideoWidthKey.ok_or(missing)?, &number(width)),
                (AVVideoHeightKey.ok_or(missing)?, &number(height)),
                (AVVideoColorPropertiesKey.ok_or(missing)?, &colours),
                (AVVideoCompressionPropertiesKey.ok_or(missing)?, &pressed),
            ])),
        );
        let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        let (wide, high) = (number(width), number(height));
        let buffers = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
            &pictures,
            Some(&dictionary(&[
                (kCVPixelBufferPixelFormatTypeKey.as_ref(), &format),
                (objc2_core_video::kCVPixelBufferWidthKey.as_ref(), &wide),
                (objc2_core_video::kCVPixelBufferHeightKey.as_ref(), &high),
            ])),
        );
        // The keys of AVAudioSettings.h, which the bindings leave out; their
        // values are their names.
        let key = NSString::from_str;
        let tones = AVAssetWriterInput::initWithMediaType_outputSettings(
            AVAssetWriterInput::alloc(),
            AVMediaTypeAudio.ok_or(missing)?,
            Some(&dictionary(&[
                (
                    &key("AVFormatIDKey"),
                    &NSNumber::new_u32(kAudioFormatMPEG4AAC),
                ),
                (&key("AVSampleRateKey"), &NSNumber::new_f64(f64::from(RATE))),
                (&key("AVNumberOfChannelsKey"), &number(1)),
                (&key("AVEncoderBitRateKey"), &number(96_000)),
            ])),
        );
        let failed = |what: &str| format!("{what}: {:?}", writer.error());
        writer.addInput(&pictures);
        writer.addInput(&tones);
        if !writer.startWriting() {
            return Err(failed("the writer did not start"));
        }
        writer.startSessionAtSourceTime(CMTime::new(0, 600));

        let picture = Picture::new(width, height);
        let described = sound_format()?;
        let frames = clip.rate * clip.seconds;
        // A tenth of a second of sound at a time, in step with the pictures.
        let part = RATE / 10;
        let (mut frame, mut parts) = (0, 0);
        let mut moved = Instant::now();
        while frame < frames || parts < clip.seconds * 10 {
            if writer.status() != AVAssetWriterStatus::Writing {
                return Err(failed("writing stopped"));
            }
            // Without a pool of its own every picture would stay until the end.
            autoreleasepool(|_| -> Result<(), String> {
                let sound_first = parts * clip.rate <= frame * 10;
                if parts < clip.seconds * 10 && sound_first && tones.isReadyForMoreMediaData() {
                    let samples = sound(u64::from(parts * part), part as usize);
                    let buffer = sound_buffer(&samples, &described, parts * part)?;
                    if !tones.appendSampleBuffer(&buffer) {
                        return Err(failed("sound was refused"));
                    }
                    parts += 1;
                    if parts == clip.seconds * 10 {
                        tones.markAsFinished();
                    }
                } else if frame < frames && pictures.isReadyForMoreMediaData() {
                    let pool = buffers.pixelBufferPool().ok_or("no buffers to draw in")?;
                    let mut buffer = ptr::null_mut();
                    CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut buffer));
                    let buffer = NonNull::new(buffer).ok_or("no buffer to draw in")?;
                    let buffer = CFRetained::from_raw(buffer);
                    let at = f64::from(frame) / f64::from(clip.rate);
                    planes(&buffer, false, |luma, chroma| {
                        picture.draw(frame, at, luma, chroma)
                    })?;
                    for (key, value) in [
                        (
                            kCVImageBufferColorPrimariesKey,
                            kCVImageBufferColorPrimaries_ITU_R_709_2,
                        ),
                        (
                            kCVImageBufferTransferFunctionKey,
                            kCVImageBufferTransferFunction_ITU_R_709_2,
                        ),
                        (
                            kCVImageBufferYCbCrMatrixKey,
                            kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                        ),
                    ] {
                        buffer.set_attachment(key, value, CVAttachmentMode::ShouldPropagate);
                    }
                    let time = CMTime::new(i64::from(frame), clip.rate as i32);
                    if !buffers.appendPixelBuffer_withPresentationTime(&buffer, time) {
                        return Err(failed("a picture was refused"));
                    }
                    frame += 1;
                    if frame == frames {
                        pictures.markAsFinished();
                    }
                } else {
                    if moved.elapsed() > Duration::from_secs(20) {
                        return Err(failed("the writer took nothing for 20 s"));
                    }
                    sleep(Duration::from_millis(1));
                    return Ok(());
                }
                moved = Instant::now();
                Ok(())
            })?;
        }
        let (done, ended) = mpsc::channel();
        writer.finishWritingWithCompletionHandler(&RcBlock::new(move || {
            let _ = done.send(());
        }));
        let _ = ended.recv_timeout(Duration::from_secs(60));
        if writer.status() == AVAssetWriterStatus::Completed {
            Ok(())
        } else {
            Err(failed("the clip was not finished"))
        }
    }
}

fn sound_format() -> Result<CFRetained<CMFormatDescription>, String> {
    let mut about = AudioStreamBasicDescription {
        mSampleRate: f64::from(RATE),
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
        mBytesPerPacket: 2,
        mFramesPerPacket: 1,
        mBytesPerFrame: 2,
        mChannelsPerFrame: 1,
        mBitsPerChannel: 16,
        mReserved: 0,
    };
    let mut made = ptr::null();
    // SAFETY: both pointers are to values that outlive the call, and the
    // result is handed over retained.
    unsafe {
        CMAudioFormatDescriptionCreate(
            None,
            NonNull::from(&mut about),
            0,
            ptr::null(),
            0,
            ptr::null(),
            None,
            NonNull::from(&mut made),
        );
        NonNull::new(made.cast_mut())
            .map(|made| CFRetained::from_raw(made))
            .ok_or_else(|| "no format for the sound".to_owned())
    }
}

fn sound_buffer(
    samples: &[i16],
    format: &CMFormatDescription,
    first: u32,
) -> Result<CFRetained<CMSampleBuffer>, String> {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_ne_bytes()).collect();
    let mut block = ptr::null_mut();
    let mut made = ptr::null_mut();
    // SAFETY: the block allocates its own memory of the length copied into
    // it, and both results are handed over retained.
    unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            bytes.len(),
            None,
            ptr::null(),
            0,
            bytes.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        );
        let block = NonNull::new(block).ok_or("no memory for the sound")?;
        let block = CFRetained::from_raw(block);
        CMBlockBuffer::replace_data_bytes(NonNull::from(&bytes[..]).cast(), &block, 0, bytes.len());
        CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            None,
            &block,
            format,
            samples.len() as isize,
            CMTime::new(i64::from(first), RATE as i32),
            ptr::null(),
            NonNull::from(&mut made),
        );
        NonNull::new(made)
            .map(|made| CFRetained::from_raw(made))
            .ok_or_else(|| "no buffer for the sound".to_owned())
    }
}

type Plane<'a> = (&'a mut [u8], usize);

/// Give `with` both planes of an NV12 buffer.
fn planes<T>(
    buffer: &CVPixelBuffer,
    read_only: bool,
    with: impl FnOnce(Plane<'_>, Plane<'_>) -> T,
) -> Result<T, String> {
    let format = CVPixelBufferGetPixelFormatType(buffer);
    if ![
        kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    ]
    .contains(&format)
    {
        return Err(format!("a buffer of the format {}", letters(format)));
    }
    let flags = if read_only {
        CVPixelBufferLockFlags::ReadOnly
    } else {
        CVPixelBufferLockFlags::empty()
    };
    let plane = |index| {
        let row = CVPixelBufferGetBytesPerRowOfPlane(buffer, index);
        let bytes = row * CVPixelBufferGetHeightOfPlane(buffer, index);
        let start = CVPixelBufferGetBaseAddressOfPlane(buffer, index).cast::<u8>();
        // SAFETY: the buffer is locked while the slice is used, and its plane
        // holds that many rows.
        (unsafe { std::slice::from_raw_parts_mut(start, bytes) }, row)
    };
    // SAFETY: unlocked below with the same flags.
    let locked = unsafe { CVPixelBufferLockBaseAddress(buffer, flags) };
    if locked != kCVReturnSuccess {
        return Err(format!("a buffer that cannot be read: {locked}"));
    }
    let result = with(plane(0), plane(1));
    // SAFETY: locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, flags) };
    Ok(result)
}

/// The four letters of a format.
fn letters(format: u32) -> String {
    String::from_utf8_lossy(&format.to_be_bytes()).into_owned()
}

/// What a decoded buffer really holds.
#[derive(Clone, Debug)]
pub struct Seen {
    /// The frame's number.
    pub number: u32,
    /// The red patch.
    pub red: Colour,
    /// The four letters of its format.
    pub format: String,
    /// Points across and down.
    pub size: (usize, usize),
    /// The matrix it says it is in.
    pub matrix: String,
}

/// Read a decoded buffer of a clip `picture` drew.
fn seen_in(buffer: &CVPixelBuffer, picture: &Picture) -> Result<Seen, String> {
    let (number, red) = planes(buffer, true, |luma, chroma| {
        let number = picture.number(luma.0, luma.1);
        (
            number,
            picture.patch((luma.0, luma.1), (chroma.0, chroma.1)),
        )
    })?;
    // SAFETY: no mode is asked for.
    let matrix = unsafe { buffer.attachment(kCVImageBufferYCbCrMatrixKey, ptr::null_mut()) };
    Ok(Seen {
        number,
        red,
        format: letters(CVPixelBufferGetPixelFormatType(buffer)),
        size: (
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        ),
        matrix: matrix.map_or_else(|| "none".into(), |matrix| format!("{matrix:?}")),
    })
}

/// The system's own video layer, in a view under all that `window` draws.
pub struct Under(Retained<NSView>);

impl Under {
    /// Show `player` at `x`, `y` from the top left, `width` by `height`, in
    /// the window's points. The window must let it through.
    pub fn new(
        window: RawWindowHandle,
        player: &Player,
        (x, y, width, height): (f64, f64, f64, f64),
    ) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = window else {
            return None;
        };
        // SAFETY: the handle names a view that lives as long as the window,
        // and this is the main thread.
        unsafe {
            let view: &NSView = handle.ns_view.cast().as_ref();
            let parent = view.superview()?;
            let top = parent.bounds().size.height;
            let y = if parent.isFlipped() {
                y
            } else {
                top - y - height
            };
            let own = NSView::initWithFrame(
                NSView::alloc(main),
                CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)),
            );
            own.setWantsLayer(true);
            let layer = AVPlayerLayer::playerLayerWithPlayer(Some(player.native()));
            layer.setFrame(own.bounds());
            own.layer()?.addSublayer(&layer);
            parent.addSubview_positioned_relativeTo(&own, NSWindowOrderingMode::Below, Some(view));
            Some(Self(own))
        }
    }
}

impl Drop for Under {
    fn drop(&mut self) {
        self.0.removeFromSuperview();
    }
}
