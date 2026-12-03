//! Images the person adds to a message: read from the clipboard or a file,
//! kept as Backbone takes them, and drawn as thumbnails.
//!
//! Every image is decoded here, within limits, to one still frame of a
//! bounded size, so a hostile or huge file never reaches GPUI's decoder.
//! A thread keeps only small thumbnails; the full view is decoded when
//! opened and released when closed.

use std::{
    io::{Cursor, Read},
    path::PathBuf,
    sync::Arc,
};

use agent_interface_roster::conversations::IMAGE_LIMIT;
use gpui::{ClipboardEntry, ClipboardItem, RenderImage};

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

/// Where an image comes from.
pub(super) enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// The images in a clipboard: image data, or the files copied.
pub(super) fn sources(item: &ClipboardItem) -> Vec<Source> {
    if let Some(paths) = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return paths.paths().iter().cloned().map(Source::File).collect();
    }
    item.entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(Source::Bytes(image.bytes.clone())),
            _ => None,
        })
        .take(1)
        .collect()
}

/// Read `source` as an image Backbone takes, or say why it can't be sent.
/// Reads files, decodes and converts, so it runs on an I/O worker.
pub(super) fn load(source: Source) -> Result<Picked, String> {
    let bytes = match source {
        Source::Bytes(bytes) => bytes,
        Source::File(path) => read(&path)?,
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
/// it grows while being read.
fn read(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into(),
    );
    let unreadable = || format!("Could not read {name}.");
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    if !file.metadata().map_err(|_| unreadable())?.is_file() {
        return Err(unreadable());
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
            let decoded = decode(&bytes).ok_or_else(|| UNSUPPORTED.to_owned())?;
            let mut png = Vec::new();
            decoded
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|_| UNSUPPORTED.to_owned())?;
            ("image/png", png)
        }
    };
    if bytes.len() > IMAGE_LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok((media_type, bytes))
}

/// The first frame of `bytes`, within the decoding limits.
fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(DIMENSION_LIMIT);
    limits.max_image_height = Some(DIMENSION_LIMIT);
    limits.max_alloc = Some(DECODE_LIMIT);
    reader.limits(limits);
    reader.decode().ok()
}

/// `bytes` as one still frame no longer than `side` on either side, in the
/// pixels GPUI draws, or `None` when they are not an image this app reads.
pub(super) fn still(bytes: &[u8], side: u32) -> Option<Arc<RenderImage>> {
    let decoded = decode(bytes)?;
    let decoded = if decoded.width() > side || decoded.height() > side {
        decoded.resize(side, side, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let mut pixels = decoded.into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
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
            &sources(&files)[..],
            [Source::File(_), Source::File(_)]
        ));
        let image = ClipboardItem {
            entries: vec![ClipboardEntry::Image(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                encoded(image::ImageFormat::Png),
            ))],
        };
        assert!(matches!(&sources(&image)[..], [Source::Bytes(_)]));
        assert!(load(Source::File(PathBuf::from("/nonexistent/shot.png"))).is_err());
        // A folder is not a file to read.
        assert!(read(&std::env::temp_dir()).is_err());
    }
}
