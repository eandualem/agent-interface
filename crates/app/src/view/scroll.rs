//! Keep one wheel gesture's ownership independent of hit testing.

use agent_interface_tmux::control::PaneId;
use gpui::TouchPhase;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct WheelGesture {
    id: u64,
    last: Option<Instant>,
    phased: bool,
    local: bool,
    pane: Option<PaneId>,
}

impl WheelGesture {
    pub fn update(&mut self, phase: TouchPhase, now: Instant) -> u64 {
        // Wayland currently supplies only Moved. Without phase boundaries,
        // an idle gap separates gestures. After Ended, retain brief momentum.
        if phase == TouchPhase::Started
            || self.last.is_none()
            || (!self.phased
                && self
                    .last
                    .is_some_and(|last| now.duration_since(last) > Duration::from_millis(500)))
        {
            self.id = self.id.wrapping_add(1);
            self.local = false;
            self.pane = None;
        }
        match phase {
            TouchPhase::Started => self.phased = true,
            TouchPhase::Ended | TouchPhase::Cancelled => self.phased = false,
            TouchPhase::Moved => {}
        }
        self.last = Some(now);
        self.id
    }

    pub fn keep_local(&mut self, local: bool) -> bool {
        self.local |= local;
        self.local
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    // Keep the authoritative worker's ownership on one pane. Crossing a
    // separator cannot dispatch a continuation to a different terminal worker.
    pub fn accepts(&mut self, pane: PaneId) -> bool {
        *self.pane.get_or_insert(pane) == pane
    }
}
