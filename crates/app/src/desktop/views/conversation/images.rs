//! Images the person adds to a message: read from the clipboard or a file,
//! kept as Backbone takes them, and drawn as thumbnails.

use std::{io::Cursor, path::PathBuf, sync::Arc};

use agent_interface_roster::conversations::IMAGE_LIMIT;
use gpui::{ClipboardEntry, ClipboardItem};

/// The most a file may be before it is read: enough for an image in another
/// format whose PNG fits [`IMAGE_LIMIT`].
const FILE_LIMIT: u64 = 64 * 1024 * 1024;

const UNSUPPORTED: &str = "Only PNG, JPEG, GIF and WebP images can be sent.";
const TOO_LARGE: &str = "An image can be at most 10 MB.";

/// An image in the composer or in a message not yet stored.
#[derive(Clone)]
pub(super) struct Picked {
    pub image: Arc<gpui::Image>,
    pub media_type: &'static str,
    /// Its ID once Backbone keeps it, so sending again names it instead of
    /// uploading it again.
    pub uploaded: Option<String>,
}

/// An image read back from Backbone.
pub(super) enum Shown {
    Loading,
    Ready(Arc<gpui::Image>),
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
/// Reads files and converts, so it runs on an I/O worker.
pub(super) fn load(source: Source) -> Result<Picked, String> {
    let bytes = match source {
        Source::Bytes(bytes) => bytes,
        Source::File(path) => {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into(),
            );
            let size = std::fs::metadata(&path)
                .map_err(|_| format!("Could not read {name}."))?
                .len();
            if size > FILE_LIMIT {
                return Err(TOO_LARGE.into());
            }
            std::fs::read(&path).map_err(|_| format!("Could not read {name}."))?
        }
    };
    let (media_type, bytes) = prepare(bytes)?;
    let format = match media_type {
        "image/jpeg" => gpui::ImageFormat::Jpeg,
        "image/gif" => gpui::ImageFormat::Gif,
        "image/webp" => gpui::ImageFormat::Webp,
        _ => gpui::ImageFormat::Png,
    };
    Ok(Picked {
        image: Arc::new(gpui::Image::from_bytes(format, bytes)),
        media_type,
        uploaded: None,
    })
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
            let decoded = image::load_from_memory(&bytes).map_err(|_| UNSUPPORTED.to_owned())?;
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

/// The image format Backbone names `media_type`.
pub(super) fn format(media_type: &str) -> Option<gpui::ImageFormat> {
    match media_type {
        "image/png" => Some(gpui::ImageFormat::Png),
        "image/jpeg" => Some(gpui::ImageFormat::Jpeg),
        "image/gif" => Some(gpui::ImageFormat::Gif),
        "image/webp" => Some(gpui::ImageFormat::Webp),
        _ => None,
    }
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
    }
}
