//! Immutable discovery authority for native pane and attachment choosers.

use std::{io, path::PathBuf, time::Duration};

use agent_interface_core::View;
use agent_interface_roster::{
    profiles::{self, Connection, runs},
    views::{Member, ReportQuery, Request},
};

use super::views::source::Source;
use crate::sessions::{Observation, SessionSource};

#[derive(Clone)]
pub(super) enum Origin {
    /// A workspace without a profile: the window's tmux server, no Backbone.
    Standalone {
        socket: Option<PathBuf>,
    },
    Bound(Connection),
}

impl Origin {
    pub fn connection(&self) -> Option<&Connection> {
        match self {
            Self::Bound(connection) => Some(connection),
            Self::Standalone { .. } => None,
        }
    }

    pub fn has_provider(&self) -> bool {
        matches!(self, Self::Bound(_))
    }

    /// A remote terminal is opened by agent name on this profile's socket.
    pub fn remote_profile(&self, member: &Member) -> Option<String> {
        let identity = self.connection()?.identity();
        member.machine.as_ref()?.remote_profile(identity)
    }

    /// Bind navigation to the registration in the displayed profile list.
    pub fn agent_view(&self, member: &Member) -> Option<View> {
        self.connection()?;
        let mut view = View::agent(member.name.clone(), None);
        view.registration_id = Some(member.registration_id.clone()?);
        view.is_valid().then_some(view)
    }

    pub fn team(&self, wake: impl Fn() + Send + 'static) -> io::Result<Option<Source>> {
        let Some(connection) = self.connection() else {
            return Ok(None);
        };
        Source::start(connection, Request::Members, Duration::from_secs(3), wake).map(Some)
    }

    /// The documents list, newest first, read again `every` while shown.
    pub fn documents(
        &self,
        every: Duration,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Option<Source>> {
        let Some(connection) = self.connection() else {
            return Ok(None);
        };
        let documents = Request::Reports(ReportQuery::Documents(None, None), None);
        Source::start(connection, documents, every, wake).map(Some)
    }

    pub fn sessions(&self, wake: impl Fn() + Send + 'static) -> io::Result<Option<Sessions>> {
        let source = match self {
            Self::Standalone {
                socket: Some(socket),
            } => SessionSource::start(socket.clone(), wake)?,
            Self::Standalone { socket: None } => return Ok(None),
            Self::Bound(connection) => SessionSource::start_bound(connection.clone(), wake)?,
        };
        Ok(Some(Sessions {
            origin: self.clone(),
            source,
        }))
    }
}

pub(super) struct Sessions {
    origin: Origin,
    source: SessionSource,
}

impl Sessions {
    pub fn set_active(&self, active: bool) {
        self.source.set_active(active);
    }

    /// The latest sessions, without a profile's run views, which open under
    /// their agent's runs, read-only, or its panes' shells, which belong to
    /// their panes.
    pub fn take_update(&self) -> Option<Observation> {
        let mut update = self.source.take_update()?;
        let expected = self.origin.connection().map(Connection::identity);
        if expected.is_some() {
            update
                .sessions
                .retain(|session| !runs::is_view(session) && !profiles::is_shell(session));
        }
        (update.identity.as_ref() == expected).then_some(update)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::content::tests::{Reply, provider, provider_with_tmux};
    use agent_interface_test_support::TmuxServer;
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn chooser_bound_session_discovery_uses_only_authenticated_socket() {
        let tmux = TmuxServer::start().unwrap();
        tmux.run(&["new-session", "-d", "-s", "bound-only"])
            .unwrap();
        // A run's view opens under its agent, and a pane's shell belongs to
        // its pane: neither is a loose session.
        for session in ["run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60", "shell-0123456789ab"] {
            tmux.run(&["new-session", "-d", "-s", session]).unwrap();
        }
        let socket = tmux.socket().unwrap();
        let identity = json!({"protocol_version":2,"profile_id":"profile-a","instance_id":"instance-a","machine":{"id":"machine-a"}});
        let (_dir, connection, server) = provider_with_tmux(
            "a",
            vec![
                Reply::ok("/api/profile", identity.clone()),
                Reply::ok("/api/profile", identity),
            ],
            Some(socket),
        );
        let origin = Origin::Bound(connection.clone());
        assert!(origin.has_provider());
        let (wake, ready) = mpsc::channel();
        let source = origin
            .sessions(move || {
                let _ = wake.send(());
            })
            .unwrap()
            .unwrap();
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        let observed = source.take_update().unwrap();
        assert_eq!(observed.identity.as_ref(), Some(connection.identity()));
        assert_eq!(observed.sessions, ["bound-only", "fixture"]);
        source.set_active(false);
        assert!(source.take_update().is_none());
        drop(source);
        server.join().unwrap();
    }

    #[test]
    fn chooser_team_read_keeps_binding_and_refuses_replacement() {
        let (_dir, connection, server) = provider(
            "a",
            vec![Reply {
                status: 409,
                ..Reply::ok("/api/agents", json!({"detail":{"code":"binding_mismatch"}}))
            }],
        );
        let origin = Origin::Bound(connection);
        let (wake, ready) = mpsc::channel();
        let source = origin
            .team(move || {
                let _ = wake.send(());
            })
            .unwrap()
            .unwrap();
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        let (request, result) = source.take_update().unwrap();
        assert_eq!(request, Request::Members);
        assert!(result.is_err());
        drop(source);
        server.join().unwrap();
        let standalone = Origin::Standalone { socket: None };
        assert!(standalone.sessions(|| {}).unwrap().is_none());
        assert!(standalone.team(|| {}).unwrap().is_none());
        assert!(
            standalone
                .documents(Duration::from_secs(1), || {})
                .unwrap()
                .is_none()
        );
        assert!(!standalone.has_provider());
    }
}
