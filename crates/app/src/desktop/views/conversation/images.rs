//! Images the person adds to a message: read from the clipboard or a file,
//! kept as Backbone takes them, and drawn as thumbnails.
//!
//! Every image is decoded here, within limits, to one still frame of a
//! bounded size, so a hostile or huge file never reaches GPUI's decoder.
//! A thread keeps only small thumbnails; the full view is decoded when
//! opened and released when closed.

use std::{
    io::{Cursor, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::Arc,
};

use agent_interface_roster::conversations::IMAGE_LIMIT;
use gpui::{ClipboardEntry, ClipboardItem, RenderImage};
use image::ImageDecoder;

/// The most a file may be before it is read: enough for an image in another
/// format whose PNG fits [`IMAGE_LIMIT`].
const FILE_LIMIT: u64 = 64 * 1024 * 1024;

/// The longest side of a thumbnail and of the full view, in pixels.
pub(super) const THUMBNAIL: u32 = 256;
pub(super) const FULL: u32 = 3840;

/// What decoding may take: the widest image and the most memory.
const DIMENSION_LIMIT: u32 = 16_384;
const DECODE_LIMIT: u64 = 512 * 1024 * 1024;

const UNSUPPORTED: &str = "Only PNG, JPEG, GIF and WebP images can be sent.";
const TOO_LARGE: &str = "An image can be at most 10 MB.";

/// An image in the composer or in a message not yet stored.
#[derive(Clone)]
pub(super) struct Picked {
    pub bytes: Arc<Vec<u8>>,
    pub media_type: &'static str,
    pub thumbnail: Arc<RenderImage>,
    /// Its ID once Backbone keeps it, so sending again names it instead of
    /// uploading it again.
    pub uploaded: Option<String>,
}

/// A stored image's thumbnail, read back from Backbone.
pub(super) enum Shown {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

/// Where the full image comes from when a thumbnail is opened.
#[derive(Clone)]
pub(super) enum Original {
    /// Still here, in the draft or a message not yet stored.
    Bytes(Arc<Vec<u8>>),
    /// Kept by Backbone, by ID.
    Stored(String),
}

/// The full view of an image.
pub(super) enum Viewing {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

/// Where an image comes from, or why it can't be read.
pub(super) enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
    Refused(&'static str),
}

/// At most `most` images in a clipboard: image data, or the files copied.
/// Image data is copied only when there is room and it is not too large.
pub(super) fn sources(item: &ClipboardItem, most: usize) -> Vec<Source> {
    if let Some(paths) = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return paths
            .paths()
            .iter()
            .take(most)
            .cloned()
            .map(Source::File)
            .collect();
    }
    item.entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) if image.bytes.len() as u64 > FILE_LIMIT => {
                Some(Source::Refused(TOO_LARGE))
            }
            ClipboardEntry::Image(image) => Some(Source::Bytes(image.bytes.clone())),
            _ => None,
        })
        .take(most.min(1))
        .collect()
}

/// Read `source` as an image Backbone takes, or say why it can't be sent.
/// Reads files, decodes and converts, so it runs on an I/O worker.
pub(super) fn load(source: Source) -> Result<Picked, String> {
    let bytes = match source {
        Source::Bytes(bytes) => bytes,
        Source::File(path) => read(&path)?,
        Source::Refused(why) => return Err(why.into()),
    };
    let (media_type, bytes) = prepare(bytes)?;
    let thumbnail = still(&bytes, THUMBNAIL).ok_or_else(|| UNSUPPORTED.to_owned())?;
    Ok(Picked {
        bytes: Arc::new(bytes),
        media_type,
        thumbnail,
        uploaded: None,
    })
}

/// A regular file's bytes, refusing one larger than [`FILE_LIMIT`] however
/// it grows while being read. It opens without waiting, so a named pipe is
/// refused rather than read forever.
fn read(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into(),
    );
    let unreadable = || format!("Could not read {name}.");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| unreadable())?;
    let metadata = file.metadata().map_err(|_| unreadable())?;
    if !metadata.is_file() {
        return Err(unreadable());
    }
    if metadata.len() > FILE_LIMIT {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

/// `bytes` as Backbone takes them: PNG, JPEG, GIF and WebP as they are,
/// any other image the app reads, such as a TIFF from the clipboard, as PNG.
fn prepare(bytes: Vec<u8>) -> Result<(&'static str, Vec<u8>), String> {
    let kept = match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png) => Some("image/png"),
        Ok(image::ImageFormat::Jpeg) => Some("image/jpeg"),
        Ok(image::ImageFormat::Gif) => Some("image/gif"),
        Ok(image::ImageFormat::WebP) => Some("image/webp"),
        _ => None,
    };
    let (media_type, bytes) = match kept {
        Some(media_type) => (media_type, bytes),
        None => {
            let (mut decoded, orientation) =
                decode(&bytes).ok_or_else(|| UNSUPPORTED.to_owned())?;
            decoded.apply_orientation(orientation);
            let mut png = Bounded(Vec::new());
            let written = encode(&decoded, &mut png);
            if png.0.len() > IMAGE_LIMIT {
                return Err(TOO_LARGE.into());
            }
            written.map_err(|_| UNSUPPORTED.to_owned())?;
            ("image/png", png.0)
        }
    };
    if bytes.len() > IMAGE_LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok((media_type, bytes))
}

/// `image` as a PNG, compressed a few kilobytes at a time into `png`, so
/// one too large to send stops being encoded as soon as it is.
fn encode(image: &image::DynamicImage, png: &mut Bounded) -> Result<(), png::EncodingError> {
    use image::DynamicImage as Image;
    use png::{BitDepth::*, ColorType::*};
    /// Samples as stored: bytes, or 16-bit values PNG wants big-endian.
    enum Samples<'a> {
        Bytes(&'a [u8]),
        Wide(&'a [u16]),
    }
    let converted;
    let (color, depth, samples) = match image {
        Image::ImageLuma8(image) => (Grayscale, Eight, Samples::Bytes(image.as_raw())),
        Image::ImageLumaA8(image) => (GrayscaleAlpha, Eight, Samples::Bytes(image.as_raw())),
        Image::ImageRgb8(image) => (Rgb, Eight, Samples::Bytes(image.as_raw())),
        Image::ImageRgba8(image) => (Rgba, Eight, Samples::Bytes(image.as_raw())),
        Image::ImageLuma16(image) => (Grayscale, Sixteen, Samples::Wide(image.as_raw())),
        Image::ImageLumaA16(image) => (GrayscaleAlpha, Sixteen, Samples::Wide(image.as_raw())),
        Image::ImageRgb16(image) => (Rgb, Sixteen, Samples::Wide(image.as_raw())),
        Image::ImageRgba16(image) => (Rgba, Sixteen, Samples::Wide(image.as_raw())),
        // Floating-point samples, which PNG cannot hold.
        _ => {
            converted = image.to_rgba8();
            (Rgba, Eight, Samples::Bytes(converted.as_raw()))
        }
    };
    let mut encoder = png::Encoder::new(png, image.width(), image.height());
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    match samples {
        Samples::Bytes(bytes) => stream.write_all(bytes)?,
        Samples::Wide(samples) => {
            for chunk in samples.chunks(4096) {
                let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_be_bytes()).collect();
                stream.write_all(&bytes)?;
            }
        }
    }
    stream.finish()?;
    writer.finish()
}

/// Bytes written up to one past [`IMAGE_LIMIT`]; writing more fails, so an
/// image too large to send stops being encoded as soon as it is.
struct Bounded(Vec<u8>);

impl std::io::Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let room = (IMAGE_LIMIT + 1).saturating_sub(self.0.len());
        if room == 0 {
            return Err(std::io::Error::other(TOO_LARGE));
        }
        let taken = bytes.len().min(room);
        self.0.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The first frame of `bytes`, within the decoding limits, and how to turn
/// it upright.
fn decode(bytes: &[u8]) -> Option<(image::DynamicImage, image::metadata::Orientation)> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(DIMENSION_LIMIT);
    limits.max_image_height = Some(DIMENSION_LIMIT);
    limits.max_alloc = Some(DECODE_LIMIT);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    if decoder.total_bytes() > DECODE_LIMIT {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    Some((decoded, orientation))
}

/// `bytes` as one still frame no longer than `side` on either side, in the
/// pixels GPUI draws, or `None` when they are not an image this app reads.
pub(super) fn still(bytes: &[u8], side: u32) -> Option<Arc<RenderImage>> {
    let (decoded, orientation) = decode(bytes)?;
    let mut pixels = upright(decoded, orientation, side).into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

/// `image` no longer than `side` on either side, then turned upright. It
/// shrinks first, by averaging areas, so neither step needs room beyond a
/// copy of the result; the square bound fits either way it ends up turned.
fn upright(
    image: image::DynamicImage,
    orientation: image::metadata::Orientation,
    side: u32,
) -> image::DynamicImage {
    let mut image = if image.width() > side || image.height() > side {
        image.thumbnail(side, side)
    } else {
        image
    };
    image.apply_orientation(orientation);
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgba8(3, 2)
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    #[test]
    fn images_go_as_they_are_or_as_png() {
        let png = encoded(image::ImageFormat::Png);
        assert_eq!(prepare(png.clone()).unwrap(), ("image/png", png.clone()));
        // A screenshot copied from some apps comes as TIFF.
        let (media_type, converted) = prepare(encoded(image::ImageFormat::Tiff)).unwrap();
        assert_eq!(media_type, "image/png");
        assert_eq!(
            image::guess_format(&converted).unwrap(),
            image::ImageFormat::Png
        );
        assert_eq!(prepare(b"not an image".to_vec()).unwrap_err(), UNSUPPORTED);
        let mut large = png;
        large.resize(IMAGE_LIMIT + 1, 0);
        assert_eq!(prepare(large).unwrap_err(), TOO_LARGE);
    }

    #[test]
    fn jpeg_gif_and_webp_go_as_they_are() {
        for (format, media_type) in [
            (image::ImageFormat::Jpeg, "image/jpeg"),
            (image::ImageFormat::Gif, "image/gif"),
            (image::ImageFormat::WebP, "image/webp"),
        ] {
            let mut bytes = Vec::new();
            image::DynamicImage::new_rgb8(3, 2)
                .write_to(&mut Cursor::new(&mut bytes), format)
                .unwrap();
            let picked = load(Source::Bytes(bytes.clone())).unwrap();
            assert_eq!((picked.media_type, &*picked.bytes), (media_type, &bytes));
        }
    }

    #[test]
    fn an_image_wider_than_the_limit_is_not_decoded() {
        let mut bytes = Vec::new();
        image::DynamicImage::new_luma8(DIMENSION_LIMIT + 1, 1)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        assert!(still(&bytes, THUMBNAIL).is_none());
    }

    #[test]
    fn a_conversion_stops_once_it_is_too_large_to_send() {
        // Noise does not compress, so its PNG is larger than a message takes.
        let mut seed = 1u32;
        let noise = image::RgbaImage::from_fn(2048, 2048, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba(seed.to_le_bytes())
        });
        let mut png = Bounded(Vec::new());
        assert!(encode(&image::DynamicImage::ImageRgba8(noise), &mut png).is_err());
        assert_eq!(png.0.len(), IMAGE_LIMIT + 1);
    }

    #[test]
    fn a_wide_image_converts_without_losing_depth() {
        let wide = image::DynamicImage::ImageLuma16(
            image::ImageBuffer::from_raw(2, 1, vec![1, 0xfffe]).unwrap(),
        );
        let mut png = Bounded(Vec::new());
        encode(&wide, &mut png).unwrap();
        assert_eq!(image::load_from_memory(&png.0).unwrap(), wide);
    }

    #[test]
    fn stills_are_bounded_and_refuse_what_does_not_decode() {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgba8(1000, 500)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let thumbnail = still(&bytes, THUMBNAIL).unwrap();
        let size = thumbnail.size(0);
        assert_eq!((size.width.0, size.height.0), (256, 128));
        // A PNG header with nothing after it passes a format check, not a decode.
        assert!(still(&bytes[..64], THUMBNAIL).is_none());
        assert!(load(Source::Bytes(bytes[..64].to_vec())).is_err());
    }

    #[test]
    fn a_clipboard_gives_its_files_or_its_image() {
        let files = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                    vec![PathBuf::from("a.png"), PathBuf::from("b.jpg")].into(),
                )),
                ClipboardEntry::String(gpui::ClipboardString::new("a.png b.jpg".into())),
            ],
        };
        assert!(matches!(
            &sources(&files, 4)[..],
            [Source::File(_), Source::File(_)]
        ));
        assert!(matches!(&sources(&files, 1)[..], [Source::File(_)]));
        let image = ClipboardItem {
            entries: vec![ClipboardEntry::Image(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                encoded(image::ImageFormat::Png),
            ))],
        };
        assert!(matches!(&sources(&image, 4)[..], [Source::Bytes(_)]));
        // With no room, nothing is copied.
        assert!(sources(&image, 0).is_empty());
        assert!(load(Source::File(PathBuf::from("/nonexistent/shot.png"))).is_err());
        // A folder is not a file to read.
        assert!(read(&std::env::temp_dir()).is_err());
    }

    #[test]
    fn a_still_is_shrunk_then_turned_upright() {
        let wide = image::DynamicImage::new_rgba8(1000, 500);
        let turned = upright(wide, image::metadata::Orientation::Rotate90, THUMBNAIL);
        assert_eq!((turned.width(), turned.height()), (128, 256));
    }

    #[test]
    fn files_are_read_up_to_their_limit() {
        let directory = tempfile::tempdir().unwrap();
        let shot = directory.path().join("shot.png");
        let png = encoded(image::ImageFormat::Png);
        std::fs::write(&shot, &png).unwrap();
        assert_eq!(read(&shot).unwrap(), png);
        let large = directory.path().join("large.png");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(FILE_LIMIT + 1)
            .unwrap();
        assert_eq!(read(&large).unwrap_err(), TOO_LARGE);
    }

    #[test]
    fn a_named_pipe_is_refused_without_waiting_for_a_writer() {
        let directory = tempfile::tempdir().unwrap();
        let pipe = directory.path().join("shot.png");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(read(&pipe).is_err());
    }
}
