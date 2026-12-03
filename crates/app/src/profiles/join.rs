//! Joining a profile another machine is home to, from this machine: the
//! `backbone setup` requests in the operator context the client captured,
//! and this machine's service, where the join's number is confirmed.

use super::{Client, Error, setup::execute};
use agent_interface_roster::{
    joining::Machine,
    profiles::setup::join::{Action, Announced, Event, Outcome, Request},
};
use std::time::Duration;

/// How long looking for profiles may take; announcements arrive within
/// seconds.
const LOOKING: Duration = Duration::from_secs(60);
/// How long one join run may take. A join that waits on a person ends its
/// run with `action_required`; the next run asks again.
const JOINING: Duration = Duration::from_secs(300);

/// One join, by its original request: retries and the cancellation send the
/// same bytes and ID, which is the join's ID.
pub struct Join {
    client: Client,
    request: Request,
}

impl Join {
    /// Capture the client and request without running anything.
    pub fn new(client: &Client, request: Request) -> Self {
        Self {
            client: client.clone(),
            request,
        }
    }

    /// The join's ID.
    pub fn join_id(&self) -> &str {
        self.request.request_id()
    }

    /// Send the join, or its cancellation, once, emitting validated progress.
    /// Run off the UI thread.
    pub fn run(
        &self,
        action: Action,
        live: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(Event),
    ) -> Result<Event, Error> {
        let bytes = self.request.bytes(action).ok_or(Error::Invalid)?;
        execute(
            &self.client,
            bytes,
            self.request.stream(action),
            live,
            emit,
            JOINING,
        )
    }

    /// This machine's service, where the join's number is confirmed and its
    /// changes are followed: the one the client's environment names.
    pub fn machine(&self) -> Option<Machine> {
        self.client.machine()
    }
}

impl Client {
    /// This machine's own Backbone service, as its environment names it.
    pub fn machine(&self) -> Option<Machine> {
        Machine::from_env(&|name| {
            // The last value is the one a command gets.
            self.environment
                .iter()
                .rfind(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        })
    }

    /// The profiles open for joining on the local network, under the new
    /// request `request_id`. Run off the UI thread.
    pub fn discover(
        &self,
        request_id: &str,
        live: &dyn Fn() -> bool,
    ) -> Result<Vec<Announced>, Error> {
        match self.discover_result(request_id, live)?.outcome {
            Some(Outcome::Discovered(profiles)) => Ok(profiles),
            _ => Err(Error::CommandFailed),
        }
    }

    /// The full discovery result, including setup's reason if the login service
    /// could not start. First run uses that service step to resume a profile.
    pub fn discover_result(
        &self,
        request_id: &str,
        live: &dyn Fn() -> bool,
    ) -> Result<Event, Error> {
        let request = Request::discover(request_id).map_err(Error::Profile)?;
        let bytes = request.bytes(Action::Discover).ok_or(Error::Invalid)?;
        execute(
            self,
            bytes,
            request.stream(Action::Discover),
            live,
            &mut |_| {},
            LOOKING,
        )
    }
}

#[cfg(test)]
mod tests;
