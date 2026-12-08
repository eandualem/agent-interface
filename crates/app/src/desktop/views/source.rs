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

fn request(request: &views::Request) -> content::Request {
    match request {
        views::Request::Members => content::Request::Members,
        views::Request::Team => content::Request::Team,
        views::Request::Tags => content::Request::Tags,
        views::Request::Policies => content::Request::Policies,
        views::Request::Skills => content::Request::Skills,
        views::Request::Usage(range) => content::Request::Usage(*range),
        views::Request::Activity => content::Request::Activity,
        views::Request::Reports(query, agent) => {
            content::Request::Reports(query.clone(), agent.clone())
        }
        views::Request::Response(id) => content::Request::Response(*id),
        views::Request::Document(id) => content::Request::Document(*id),
        views::Request::Decisions(query) => content::Request::Decisions(query.clone()),
    }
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
        Ok(Self {
            worker: BoundContentSource::start(
                connection.clone(),
                request(&wanted),
                every,
                active,
                wake,
            )?,
            identity: connection.identity().clone(),
            generation: Cell::new(0),
        })
    }

    pub fn set_active(&self, active: bool) {
        self.generation.set(self.worker.set_active(active));
    }

    pub fn set_request(&self, wanted: views::Request) {
        self.generation
            .set(self.worker.set_request(request(&wanted)));
    }

    pub fn is_explicit_satisfied(&self) -> bool {
        self.worker.is_explicit_satisfied()
    }

    pub fn take_update(&self) -> Option<ViewUpdate> {
        let update = self.worker.take_update()?;
        if !accepts(&self.identity, self.generation.get(), &update) {
            return None;
        }
        let wanted = match update.read.request {
            content::Request::Members => views::Request::Members,
            content::Request::Team => views::Request::Team,
            content::Request::Tags => views::Request::Tags,
            content::Request::Policies => views::Request::Policies,
            content::Request::Skills => views::Request::Skills,
            content::Request::Usage(range) => views::Request::Usage(range),
            content::Request::Activity => views::Request::Activity,
            content::Request::Reports(query, agent) => views::Request::Reports(query, agent),
            content::Request::Response(id) => views::Request::Response(id),
            content::Request::Document(id) => views::Request::Document(id),
            content::Request::Decisions(query) => views::Request::Decisions(query),
        };
        let result = update
            .read
            .result
            .map(|data| match data {
                content::Data::Team(team) => views::Data::Team(team),
                content::Data::Tags(tags) => views::Data::Tags(tags),
                content::Data::Policies(policies) => views::Data::Policies(policies),
                content::Data::Skills(skills) => views::Data::Skills(skills),
                content::Data::Usage(usage) => views::Data::Usage(usage),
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
                request: content::Request::Response(7),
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
