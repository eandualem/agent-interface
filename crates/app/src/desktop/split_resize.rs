//! A native divider gesture previews a detached tree and saves only on release.

use crate::library::WindowLayout;
use agent_interface_model::{Direction, Layout, Node};
use agent_interface_store::Document;
use gpui::{Bounds, Pixels, Point};

/// The gap between panes, which is also the resize handle.
pub(super) fn divider() -> f32 {
    super::design::tokens().size.pane_gap
}

pub(super) struct Drag {
    pub origin: Option<super::navigation_origin::Origin>,
    profile: Option<String>,
    pub split: String,
    pub bounds: Bounds<Pixels>,
    pub dragging: bool,
    workspace: String,
    tab: String,
    original: Node,
    preview: Node,
    direction: Direction,
    start: f32,
    initial_ratio: f64,
}

fn split(node: &Node, id: &str) -> Option<(Direction, f64)> {
    match node {
        Node::Split {
            id: candidate,
            direction,
            ratio,
            ..
        } if candidate == id => Some((*direction, *ratio)),
        Node::Split { first, second, .. } => split(first, id).or_else(|| split(second, id)),
        Node::Leaf(_) => None,
    }
}

fn set_ratio(node: &mut Node, id: &str, value: f64) {
    match node {
        Node::Split {
            id: candidate,
            ratio,
            ..
        } if candidate == id => *ratio = value,
        Node::Split { first, second, .. } => {
            set_ratio(first, id, value);
            set_ratio(second, id, value);
        }
        Node::Leaf(_) => {}
    }
}

impl Drag {
    pub fn begin(
        model: &Layout,
        id: &str,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
    ) -> Option<Self> {
        if model.focus_mode() {
            return None;
        }
        let tab = model.tab()?;
        let (direction, initial_ratio) = split(&tab.tree, id)?;
        let mut drag = Self {
            origin: None,
            profile: model.workspace()?.profile_id.clone(),
            split: id.into(),
            bounds,
            dragging: true,
            workspace: model.selected.clone(),
            tab: tab.id.clone(),
            original: tab.tree.clone(),
            preview: tab.tree.clone(),
            direction,
            start: 0.0,
            initial_ratio,
        };
        drag.start = drag.coordinate(position);
        (drag.extent() > 0.0 && drag.start.is_finite()).then_some(drag)
    }

    fn coordinate(&self, point: Point<Pixels>) -> f32 {
        f32::from(match self.direction {
            Direction::Right => point.x,
            Direction::Below => point.y,
        })
    }

    fn extent(&self) -> f32 {
        f32::from(match self.direction {
            Direction::Right => self.bounds.size.width,
            Direction::Below => self.bounds.size.height,
        }) - divider()
    }

    pub fn motion(&mut self, position: Point<Pixels>) {
        let delta = self.coordinate(position) - self.start;
        if delta.is_finite() {
            let ratio = if delta == 0.0 {
                self.initial_ratio
            } else {
                (self.initial_ratio + f64::from(delta / self.extent())).clamp(0.15, 0.85)
            };
            set_ratio(&mut self.preview, &self.split, ratio);
        }
    }

    pub fn valid(&self, model: &Layout) -> bool {
        !model.focus_mode()
            && model.selected == self.workspace
            && model
                .workspace()
                .is_some_and(|space| space.profile_id == self.profile)
            && model
                .tab()
                .is_some_and(|tab| tab.id == self.tab && tab.tree == self.original)
    }

    pub fn tree(&self) -> &Node {
        &self.preview
    }

    pub fn proposal(&self, window: &WindowLayout) -> Option<(Document, Layout)> {
        if !self.valid(window.model()) || self.preview == self.original {
            return None;
        }
        let (base, mut proposed) = window.save_snapshot();
        proposed
            .workspaces
            .iter_mut()
            .find(|space| space.id == self.workspace)?
            .tabs
            .iter_mut()
            .find(|tab| tab.id == self.tab)?
            .tree = self.preview.clone();
        Some((base, proposed))
    }
}
