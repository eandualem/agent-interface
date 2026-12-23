//! The stills of the cards in or near sight: read and decoded away from the
//! interface thread at the size their cards show, kept up to a number of
//! bytes, and let go of on the graphics card too.

use std::{collections::HashMap, sync::Arc};

use agent_interface_roster::{
    StreamCancel,
    videos::{Record, Source},
};
use gpui::{Context, RenderImage, Task, Window};

use super::Videos;

/// The bytes of pixels the stills are trimmed to: about three screens of
/// cards on a large display. It is no ceiling: what is in or near sight
/// always stays, however much it is. Those drawn have as large a payload on
/// the graphics card again, in the pages of GPUI's atlas.
pub(super) const LIMIT: usize = 64 * 1024 * 1024;

/// How many are read and decoded at once, each on a thread of its own:
/// enough to fill a screen quickly, few enough to leave the processor to the
/// rest of the app.
const AT_ONCE: usize = 4;

/// Stills are decoded in steps of so many pixels, so a pane being resized
/// does not read them again at every width.
const STEP: u32 = 128;

/// A still kept, or found unreadable.
struct Held {
    /// None when it could not be read: it is asked for again only once its
    /// card left and came back.
    image: Option<Arc<RenderImage>>,
    bytes: usize,
    /// The longest side it was decoded for.
    side: u32,
    /// The frame that last wanted it.
    wanted: u64,
}

struct Reading {
    cancel: StreamCancel,
    /// Which read this is: a later one of the same still is another.
    turn: u64,
    _task: Task<()>,
}

/// What a card shows in its still's place.
pub(super) enum Still {
    Shown(Arc<RenderImage>),
    /// Being read, or about to be.
    Awaited,
    Unreadable,
}

#[derive(Default)]
pub(super) struct Stills {
    /// By the version they stand for.
    held: HashMap<u64, Held>,
    reading: HashMap<u64, Reading>,
    /// What this frame's cards want, those in sight first, with the side they
    /// want.
    wants: Vec<(Arc<Record>, u32)>,
    frame: u64,
    turn: u64,
    bytes: usize,
    loaded: usize,
    cancelled: usize,
}

/// What the cache holds and did, for the benchmark.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Count {
    pub held: usize,
    pub bytes: usize,
    /// Those of `bytes` in or near sight.
    pub near: usize,
    pub reading: usize,
    pub loaded: usize,
    pub cancelled: usize,
}

impl Stills {
    /// The still of `record` for a card in or near sight that shows it
    /// `side` pixels at its longest.
    pub(super) fn want(&mut self, record: &Arc<Record>, side: u32) -> Still {
        if record.still.is_none() {
            return Still::Unreadable;
        }
        let side = side.max(1).next_multiple_of(STEP);
        self.wants.push((record.clone(), side));
        match self.held.get_mut(&record.id) {
            Some(held) => {
                held.wanted = self.frame;
                match &held.image {
                    Some(image) => Still::Shown(image.clone()),
                    None => Still::Unreadable,
                }
            }
            None => Still::Awaited,
        }
    }

    pub(super) fn count(&self) -> Count {
        Count {
            held: self.held.len(),
            bytes: self.bytes,
            near: self
                .held
                .values()
                .filter(|held| held.wanted + 1 >= self.frame)
                .map(|held| held.bytes)
                .sum(),
            reading: self.reading.len(),
            loaded: self.loaded,
            cancelled: self.cancelled,
        }
    }

    /// Keep `held` as `id`. Returns the image it replaces.
    fn keep(&mut self, id: u64, held: Held) -> Option<Arc<RenderImage>> {
        self.bytes += held.bytes;
        let old = self.held.insert(id, held)?;
        self.bytes -= old.bytes;
        old.image
    }

    /// Let go of those wanted longest ago until the rest are within `limit`,
    /// none of them wanted by this frame.
    fn trim(&mut self, limit: usize) -> Vec<Arc<RenderImage>> {
        if self.bytes <= limit {
            return Vec::new();
        }
        let mut old: Vec<(u64, u64)> = self
            .held
            .iter()
            .filter(|(_, held)| held.wanted < self.frame && held.image.is_some())
            .map(|(&id, held)| (held.wanted, id))
            .collect();
        old.sort_unstable();
        let mut gone = Vec::new();
        for (_, id) in old {
            if self.bytes <= limit {
                break;
            }
            if let Some(held) = self.held.remove(&id) {
                self.bytes -= held.bytes;
                gone.extend(held.image);
            }
        }
        gone
    }
}

/// After a frame's cards were built: stop the reads of cards that left, start
/// those of cards that came, and let go of what is past the limit.
pub(super) fn settle(
    view: &mut Videos,
    source: &Arc<dyn Source>,
    window: &mut Window,
    cx: &mut Context<Videos>,
) {
    let stills = &mut view.stills;
    let wants = std::mem::take(&mut stills.wants);
    stills.reading.retain(|id, reading| {
        let wanted = wants.iter().any(|(want, _)| want.id == *id);
        if !wanted {
            reading.cancel.stop();
            stills.cancelled += 1;
        }
        wanted
    });
    let frame = stills.frame;
    stills
        .held
        .retain(|_, held| held.image.is_some() || held.wanted == frame);
    for image in stills.trim(LIMIT) {
        cx.drop_image(image, Some(window));
    }
    stills.frame += 1;
    for (record, side) in wants {
        let id = record.id;
        if stills.reading.len() >= AT_ONCE {
            break;
        }
        let known = stills
            .held
            .get(&id)
            .is_some_and(|held| held.image.is_none() || held.side >= side);
        if known || stills.reading.contains_key(&id) {
            continue;
        }
        stills.turn += 1;
        let turn = stills.turn;
        let cancel = StreamCancel::new();
        let task = cx.spawn({
            let (source, cancel) = (source.clone(), cancel.clone());
            async move |view, cx| {
                let image = super::apart(move || {
                    let bytes = source.still(&record, &cancel).ok()?;
                    cancel.is_live().then_some(())?;
                    super::super::image_still(&bytes, side)
                })
                .await
                .ok()
                .flatten();
                let _ = view.update(cx, |view, cx| {
                    let stills = &mut view.stills;
                    if stills.reading.get(&id).is_none_or(|read| read.turn != turn) {
                        return;
                    }
                    stills.reading.remove(&id);
                    stills.loaded += usize::from(image.is_some());
                    let held = Held {
                        bytes: image.as_deref().map_or(0, pixels),
                        image,
                        side,
                        wanted: stills.frame,
                    };
                    if let Some(old) = stills.keep(id, held) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
            }
        });
        stills.reading.insert(
            id,
            Reading {
                cancel,
                turn,
                _task: task,
            },
        );
    }
}

/// How many bytes of pixels `image` holds.
fn pixels(image: &RenderImage) -> usize {
    let size = image.size(0);
    i32::from(size.width).max(0) as usize * i32::from(size.height).max(0) as usize * 4
}

/// Stop every read and let go of every still, when the list goes or is
/// hidden.
pub(super) fn release(stills: &mut Stills, cx: &mut gpui::App) {
    for reading in stills.reading.values() {
        reading.cancel.stop();
    }
    for held in std::mem::take(stills).held.into_values() {
        if let Some(image) = held.image {
            cx.drop_image(image, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(bytes: usize, wanted: u64) -> Held {
        let pixel = image::RgbaImage::new(1, 1);
        Held {
            image: Some(Arc::new(RenderImage::new([image::Frame::new(pixel)]))),
            bytes,
            side: STEP,
            wanted,
        }
    }

    #[test]
    fn the_longest_unwanted_go_first_and_what_is_in_sight_stays() {
        let mut stills = Stills {
            frame: 5,
            ..Stills::default()
        };
        let (old, older, seen) = (1, 2, 3);
        stills.keep(old, held(40, 1));
        stills.keep(older, held(40, 0));
        stills.keep(seen, held(40, 5));
        assert_eq!(stills.trim(120).len(), 0);
        assert_eq!(stills.trim(100).len(), 1);
        assert!(!stills.held.contains_key(&older));
        assert_eq!(stills.count().bytes, 80);
        // Past the limit with only what is in sight, it stays.
        assert_eq!(stills.trim(10).len(), 1);
        assert_eq!(stills.held.keys().collect::<Vec<_>>(), [&seen]);
        // Kept again at another size, it counts once.
        assert!(stills.keep(seen, held(70, 5)).is_some());
        assert_eq!(stills.count().bytes, 70);
    }
}
