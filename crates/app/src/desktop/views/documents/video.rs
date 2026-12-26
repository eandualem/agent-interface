//! The card of a published video that a Document names: its still, its title
//! and length, and the button that opens it.

use std::{fmt::Write as _, sync::Arc};

use agent_interface_roster::videos::{Error, Source};
use base64::Engine as _;

use super::super::{image_jpeg, videos::length};
use crate::code_figures::{Rendered, Until, escape};

/// The longest side of a still in a page, in pixels.
const SIDE: u32 = 640;

/// The card of the newest version of `video_id`, over the author's `caption`,
/// or why it has no button. Without a `source`, as for a copy kept from a
/// peer's share, nothing is asked.
pub(super) fn card(
    video_id: &str,
    caption: Option<&str>,
    source: Option<&dyn Source>,
    until: &Until,
) -> Rendered {
    let read = source.map(|source| source.newest(video_id, &|| !until.passed()));
    if until.is_cancelled() {
        return Rendered::Unchanged;
    }
    let mut html = String::from(r#"<div class="ai-video">"#);
    let record = match read {
        Some(Ok((record, still))) => {
            // Decoded and made anew: nothing of the file itself, whose type
            // nobody checked, goes into the page.
            if let Some(jpeg) = still.and_then(|still| image_jpeg(&still, SIDE)) {
                let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
                let _ = write!(html, r#"<img alt="" src="data:image/jpeg;base64,{data}">"#);
            }
            html.push_str(r#"<div><span class="ai-video-title" dir="auto">"#);
            escape(&record.title, &mut html);
            let _ = write!(
                html,
                r#"</span><span>{}</span><button type="button">Open</button></div>"#,
                length(record.duration_ms)
            );
            Some(Arc::new(record))
        }
        unread => {
            let why = match unread {
                None => "This Document was kept from a peer. Its video stayed there",
                Some(Err(Error::Missing)) => {
                    "This video is no longer here, or belongs to another profile"
                }
                _ => "This video can't be reached right now",
            };
            let _ = write!(html, "<div><span>{why}</span></div>");
            None
        }
    };
    html.push_str("</div>");
    if let Some(caption) = caption {
        let _ = write!(html, "<figcaption>{caption}</figcaption>");
    }
    match record {
        Some(record) => Rendered::Video { html, record },
        None => Rendered::Html(html),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::{Duration, Instant};

    use agent_interface_roster::{
        StreamCancel,
        videos::{Authors, Page, Query, Record},
    };

    use super::*;

    pub(in crate::desktop::views::documents) fn record(video_id: &str) -> Record {
        Record {
            id: 1,
            video_id: video_id.into(),
            number: 1,
            author_id: "a".into(),
            author_name: "north".into(),
            agent_name: None,
            title: "Boats <b>&</b> kites".into(),
            created_at: "2026-01-03T08:00:00Z".into(),
            duration_ms: 94_000,
            width: 1920,
            height: 1080,
            media_type: "video/webm".into(),
            bytes: 1,
            sha256: String::new(),
            still: None,
            supersedes_id: None,
            superseded_by: None,
        }
    }

    /// Answers every ID with this.
    struct Shelf(Result<Option<Vec<u8>>, Error>);

    impl Source for Shelf {
        fn list(
            &self,
            _: &Query,
            _: Option<u64>,
            _: usize,
            _: &StreamCancel,
        ) -> Result<Page, Error> {
            Err(Error::Missing)
        }
        fn authors(&self, _: &StreamCancel) -> Result<Authors, Error> {
            Err(Error::Missing)
        }
        fn still(&self, _: &Record, _: &StreamCancel) -> Result<Vec<u8>, Error> {
            Err(Error::Missing)
        }
        fn newest(
            &self,
            id: &str,
            _: &dyn Fn() -> bool,
        ) -> Result<(Record, Option<Vec<u8>>), Error> {
            self.0.clone().map(|still| (record(id), still))
        }
    }

    #[test]
    fn a_card_opens_what_was_read_and_says_why_it_cannot() {
        let until = Until::new(Instant::now() + Duration::from_secs(30));
        let made = |shelf: Option<Shelf>| {
            let source = shelf.as_ref().map(|shelf| shelf as &dyn Source);
            card("boats", Some("A <b>boat</b>"), source, &until)
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(1280, 720)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        for (still, pictured) in [
            (Some(png.into_inner()), true),
            (Some(b"<script>".to_vec()), false),
            (None, false),
        ] {
            let Rendered::Video { html, record } = made(Some(Shelf(Ok(still)))) else {
                panic!("a card that opens");
            };
            assert_eq!(record.video_id, "boats");
            assert_eq!(html.contains("data:image/jpeg;base64,/9j/"), pictured);
            assert!(html.contains("Boats &lt;b&gt;&amp;&lt;/b&gt; kites</span><span>1:34</span>"));
            assert!(html.ends_with("<figcaption>A <b>boat</b></figcaption>"));
        }
        for (shelf, why) in [
            (Some(Shelf(Err(Error::Missing))), "no longer here"),
            (Some(Shelf(Err(Error::Refused(503)))), "right now"),
            (None, "kept from a peer"),
        ] {
            let Rendered::Html(html) = made(shelf) else {
                panic!("{why} opens nothing");
            };
            assert!(html.contains(why) && !html.contains("<button"), "{html}");
        }
    }
}
