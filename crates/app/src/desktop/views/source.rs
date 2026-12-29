//! A pane's worker and origin stay together through navigation and visibility.

use crate::roster::{BoundContentSource, ViewUpdate};
use agent_interface_roster::{
    profiles::{Connection, Identity},
    views::{self, content},
};
use std::{cell::Cell, io, time::Duration};

pub(in crate::desktop) struct Source {
    worker: BoundContentSource,
    identity: Identity,
    generation: Cell<u64>,
}

impl Source {
    pub fn start(
        connection: &Connection,
        wanted: views::Request,
        every: Duration,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::begin(connection, wanted, every, true, wake)
    }

    /// [`Self::start`], making no read until [`Self::set_active`].
    pub fn start_paused(
        connection: &Connection,
        wanted: views::Request,
        every: Duration,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::begin(connection, wanted, every, false, wake)
    }

    fn begin(
        connection: &Connection,
        wanted: views::Request,
        every: Duration,
        active: bool,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let staging_dir =
            crate::desktop::settings::path().map(|path| path.with_file_name("document-staging"));
        Ok(Self {
            worker: BoundContentSource::start(
                connection.clone(),
                wanted,
                every,
                active,
                staging_dir,
                wake,
            )?,
            identity: connection.identity().clone(),
            generation: Cell::new(0),
        })
    }

    #[cfg(test)]
    pub(super) fn advance_poll(&self, by: Duration) -> bool {
        self.worker.advance_poll(by)
    }

    pub fn set_active(&self, active: bool) {
        self.generation.set(self.worker.set_active(active));
    }

    pub(super) fn streamed(&self, connected: bool) {
        self.worker.streamed(connected);
    }

    pub(super) fn invalidate(&self) {
        self.worker.invalidate();
    }

    pub fn set_request(&self, wanted: views::Request) {
        self.generation.set(self.worker.set_request(wanted));
    }

    pub fn is_explicit_satisfied(&self) -> bool {
        self.worker.is_explicit_satisfied()
    }

    /// The latest read. One refused because the profile's home is away changes
    /// nothing: the profile's line says it.
    pub fn take_update(&self) -> Option<ViewUpdate> {
        self.take_read().and_then(Self::display)
    }

    pub(super) fn take_read(&self) -> Option<content::Read> {
        let update = self.worker.take_update()?;
        accepts(&self.identity, self.generation.get(), &update).then_some(update.read)
    }

    pub(super) fn display(read: content::Read) -> Option<ViewUpdate> {
        if read.home_is_away() {
            return None;
        }
        let wanted = read.request;
        let result = read
            .result
            .map(|data| match data {
                content::Data::Team(team) => views::Data::Team(team),
                content::Data::Policies(policies) => views::Data::Policies(policies),
                content::Data::Skills(skills) => views::Data::Skills(skills),
                content::Data::Activity(activity) => views::Data::Activity(activity),
                content::Data::Reports(page) => views::Data::Reports(page),
                content::Data::Document(document) => views::Data::Document(document),
                content::Data::Decisions(page) => views::Data::Decisions(page),
            })
            .map_err(message);
        Some((wanted, result))
    }
}

/// What a pane says for a read that failed with `error`.
pub(super) fn message(error: content::Error) -> &'static str {
    match error {
        content::Error::Content(message) => message,
        content::Error::Connection(
            agent_interface_roster::profiles::Error::BindingRequired
            | agent_interface_roster::profiles::Error::BindingMismatch,
        ) => "The original profile binding was refused. Reconnect to that profile.",
        content::Error::Connection(agent_interface_roster::profiles::Error::Unavailable) => {
            super::NOT_ANSWERING
        }
        _ => views::UNAVAILABLE,
    }
}

fn accepts(
    identity: &Identity,
    generation: u64,
    update: &crate::roster::BoundContentUpdate,
) -> bool {
    &update.read.identity == identity && update.generation == generation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_updates_require_original_identity_and_generation() {
        let origin = Identity {
            profile_id: "a".into(),
            installation_id: "install".into(),
            lifecycle_id: "life".into(),
        };
        let mut update = crate::roster::BoundContentUpdate {
            generation: 3,
            read: content::Read {
                identity: origin.clone(),
                request: views::Request::Response(7),
                result: Err(content::Error::Cancelled),
            },
        };
        assert!(accepts(&origin, 3, &update));
        assert!(!accepts(&origin, 4, &update));
        for changed in [
            Identity {
                profile_id: "b".into(),
                ..origin.clone()
            },
            Identity {
                installation_id: "replacement".into(),
                ..origin.clone()
            },
            Identity {
                lifecycle_id: "restored".into(),
                ..origin.clone()
            },
        ] {
            update.read.identity = changed;
            assert!(!accepts(&origin, 3, &update));
        }
    }
}
