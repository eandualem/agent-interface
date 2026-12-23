//! Whether the reader has seen what changed in the file.
//!
//! They have once the last screen line of the last change was in the view, all
//! of it, for a moment without a break. Only where the changes are shown: the
//! whole file does not show the lines taken out. It is said once, and again
//! after a program has written something else into the file.

use std::time::{Duration, Instant};

use agent_interface_code_text::rows::{Hunk, Mode};
use gpui::{Context, Task};

use super::{Surface, SurfaceEvent};

/// How long the last change has to be in the view.
const LONG_ENOUGH: Duration = Duration::from_millis(700);

/// A view that is shown draws the frame it asks for long before this.
const STILL_SHOWN: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) enum Seen {
    #[default]
    No,
    /// The last change is in the view, and the timer runs.
    Looking {
        last: Hunk,
        _timer: Task<()>,
    },
    /// It was there for long enough at that time, if the view was shown. The
    /// next frame says so: a view that is not shown draws none.
    Looked {
        last: Hunk,
        at: Instant,
    },
    Told,
}

impl Surface {
    /// Look after each frame whether the last change is in the view, and say
    /// so once it was for long enough.
    pub(super) fn tell_seen(&mut self, cx: &mut Context<Self>) {
        if matches!(self.seen, Seen::Told) {
            return;
        }
        let Some(change) = self.last_change_in_view() else {
            // This also stops the timer.
            self.seen = Seen::No;
            return;
        };
        match &self.seen {
            Seen::Looking { last, .. } if *last == change => {}
            Seen::Looked { last, at } if *last == change && at.elapsed() < STILL_SHOWN => {
                self.seen = Seen::Told;
                cx.emit(SurfaceEvent::Seen);
            }
            _ => {
                let last = change.clone();
                let timer = cx.spawn(async move |surface, cx| {
                    cx.background_executor().timer(LONG_ENOUGH).await;
                    let _ = surface.update(cx, |surface, cx| {
                        let at = Instant::now();
                        surface.seen = Seen::Looked { last, at };
                        cx.notify();
                    });
                });
                self.seen = Seen::Looking {
                    last: change,
                    _timer: timer,
                };
            }
        }
    }

    /// The last change, if the end of it is in the view: all of the last
    /// screen line of its last row.
    fn last_change_in_view(&self) -> Option<Hunk> {
        let rows = self.open.rows();
        // Before the first comparison every line is shown, too.
        if rows.mode() != Mode::Changed {
            return None;
        }
        let last = rows.changes().last()?;
        let first_row = rows.row_of_change(rows.changes().len() - 1)?;
        let below = first_row + last.base.len() + last.current.len();
        let (sight, heights) = (self.sight(), self.heights());
        let mut lines = sight.lines.iter();
        let end = lines.rfind(|line| line.part.row + 1 == below && line.ends_line())?;
        heights
            .shows_all(end.top, end.part.height)
            .then(|| last.clone())
    }
}
