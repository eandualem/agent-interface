//! Getting this machine's own service going: the `agent-interface setup`
//! requests for it, in the operator context the client captured.

use super::{
    Client, Error,
    setup::{Lines, execute},
};
use agent_interface_roster::profiles::{
    self,
    setup::service::{Action, Event, Request, Stream},
};
use std::time::Duration;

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
