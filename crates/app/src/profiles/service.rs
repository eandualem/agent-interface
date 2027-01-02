//! Getting this machine's own service going: the `agent-interface setup`
//! requests for it, in the operator context the client captured.

use super::{
    Client, Error, Limit,
    setup::{Lines, execute},
};
use agent_interface_roster::profiles::{
    self,
    setup::service::{Action, Event, Request, Stream},
};
use std::time::{Duration, Instant};

/// How long one run may take. Core waits up to 30 seconds for a service it
/// started.
const LIMIT: Duration = Duration::from_secs(60);

impl Lines for Stream {
    type Event = Event;
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, profiles::Error> {
        Stream::push(self, bytes)
    }
    fn finish(self) -> Result<Event, profiles::Error> {
        Stream::finish(self)
    }
    fn progress(event: &Event) -> bool {
        event.outcome.is_none()
    }
    fn verdict(event: &Event) -> (&str, Option<&str>) {
        (&event.status, event.code.as_deref())
    }
}

impl Client {
    /// Send the request `action` under `request_id` once, and return its
    /// result. Run off the UI thread.
    pub fn service(&self, action: Action, request_id: &str) -> Result<Event, Error> {
        let request = Request::new(action, request_id).map_err(Error::Profile)?;
        execute(
            self,
            request.bytes(),
            request.stream(),
            &|| true,
            &mut |_| {},
            LIMIT,
        )
    }
}

/// What a workspace can conclude about starting the local service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Availability {
    Listening,
    Stopped,
    /// Stopped, and older than this app works with: the version it says it is.
    TooOld(String),
    Updating,
    Unknown,
}

impl Client {
    /// Call after two observations of a stopped service, and again on press.
    /// Only a supported installation with a readable upgrade record can start.
    pub(crate) fn service_availability(&self, live: &dyn Fn() -> bool) -> Availability {
        use Availability::*;
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Status {
            // A missing field cannot vouch for the absence of an upgrade.
            #[serde(deserialize_with = "Option::deserialize")]
            upgrade: Option<profiles::machines::UpgradeState>,
        }

        let listening = || self.machine()?.listening();
        match listening() {
            Some(true) => return Listening,
            None => return Unknown,
            Some(false) => {}
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let probe = |args: &[&str]| {
            let (_, bytes) = self
                .run(args, None, live, Limit::Probe(deadline), false)
                .ok()?;
            (Instant::now() < deadline).then_some(bytes)
        };
        let version = probe(&["--version"]);
        let version = version
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.trim().strip_prefix("agent-interface "))
            .and_then(|number| number.parse().ok());
        let Some(version) = version else {
            return Unknown;
        };
        let too_old = profiles::MINIMUM_CORE > version;
        let args = ["upgrade", "--machine", "--status", "--json"];
        let status = probe(&args).and_then(|bytes| serde_json::from_slice::<Status>(&bytes).ok());
        let known = status.is_some();
        if status
            .and_then(|status| status.upgrade)
            .is_some_and(|upgrade| !upgrade.phase.is_final())
        {
            return Updating;
        }
        // Starting it would not help, whatever its record says.
        if too_old {
            return TooOld(version.to_string());
        }
        if !known {
            return Unknown;
        }
        // The listener may have appeared while the commands were running.
        match listening() {
            Some(true) => Listening,
            Some(false) => Stopped,
            None => Unknown,
        }
    }
}

#[cfg(test)]
mod tests;
