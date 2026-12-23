//! Any system but Linux: nothing is watched there yet.

use super::Touched;
use crate::place::Place;

/// A watch that is never complete, so whoever has it looks by itself.
pub struct Watch(());

impl Watch {
    /// Watch nothing. `_changed` is never called.
    pub fn start(_place: &Place, _changed: impl Fn(Touched) + Send + 'static) -> Self {
        Self(())
    }

    /// Whether every change is told: never.
    pub fn complete(&self) -> bool {
        false
    }

    /// There is nothing to pause.
    pub fn set_active(&self, _active: bool) {}
}
