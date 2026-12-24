//! macOS under the watch: a stream of FSEvents.

use std::{
    io,
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};

use agent_interface_native_fs::fsevents::{EXCLUDED_MOST, Stream, What};

use super::{
    Touched,
    whole::{Event, MOST_EXCLUDED, System, Told, Watch},
};
use crate::place::Place;

const _: () = assert!(MOST_EXCLUDED <= EXCLUDED_MOST);

static SYSTEM: LazyLock<Arc<System>> =
    LazyLock::new(|| System::new(Duration::from_secs(60), start));

impl Watch {
    /// Watch the worktree at `place`. This returns at once. `changed` runs on a
    /// thread of this `Watch` and holds back its next call; one call may still be
    /// under way when that is dropped.
    pub fn start(place: &Place, changed: impl Fn(Touched) + Send + 'static) -> Self {
        Self::start_in(&SYSTEM, place, changed)
    }
}

fn start(roots: &[&Path], excluded: &[&Path], told: Told) -> io::Result<Box<dyn Send>> {
    // The watch lets changes gather, so the system need not.
    let stream = Stream::start(roots, excluded, Duration::ZERO, move |event| {
        told(match event.what {
            What::Changed => Event::Changed {
                path: event.path,
                folder: event.folder,
            },
            What::Lost => Event::Lost,
            What::Root => Event::Root,
        });
    })?;
    Ok(Box::new(stream))
}
