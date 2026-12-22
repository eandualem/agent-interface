//! General read-only views on one verified connection. Agent cards and
//! records are read by `content` instead.

pub use super::content::Error;
use super::{Api, Data};
use crate::profiles::{Connection, Identity};

/// GET-only view families of the profile's own API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The configured agents and running swarms.
    Team,
    /// Agent chooser rows from the roster independently of swarm discovery.
    Members,
    /// The agents, their state history and what they ran over a span.
    Activity(super::Span),
    /// The provider's skill catalog and bounded agent previews.
    Skills,
    /// The provider's policy library and bounded agent previews.
    Policies,
}

/// One observation labelled with the full origin and original request.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    /// The authenticated profile and machine.
    pub identity: Identity,
    /// The view answered by this observation.
    pub request: Request,
    /// Data or a bounded failure from the captured connection only.
    pub result: Result<Data, Error>,
}

/// Read a bounded GET chain using the original connection.
/// Optional enrichment can fail ordinarily, but any connection refusal or
/// cancellation discards the complete observation. Call on an I/O worker.
/// It only reads: nothing here navigates or acts.
pub fn read(connection: &Connection, request: &Request, live: &dyn Fn() -> bool) -> Read {
    read_knowing(connection, request, None, live)
}

/// [`read`], given the Activity the last read of the same request brought,
/// whose state history is then added to instead of read whole.
pub fn read_knowing(
    connection: &Connection,
    request: &Request,
    known: Option<&super::Activity>,
    live: &dyn Fn() -> bool,
) -> Read {
    let api = Api::new(connection, live);
    // Every request in this closed set is a read of the profile's own API.
    let result = super::read_using(&api, request, known);
    let error = &api.error;
    // A generation nobody wants any more is cancelled, whatever failed in it.
    let result = if !live() {
        Err(Error::Cancelled)
    } else if let Some(error) = error.get() {
        Err(Error::Connection(error))
    } else {
        result.map_err(Error::Content)
    };
    let result = result.and_then(|mut data| {
        if let Data::Policies(library) = &mut data {
            let bound = library.bind_shared(connection, live);
            // Nor once it is cancelled while its catalog is read, whatever
            // that read found.
            if !live() {
                return Err(Error::Cancelled);
            }
            bound?;
            // The amendments after the catalog, on a read of their own: only
            // a refused binding or a cancellation there discards the policies.
            let amended = library.bind_amendments(connection, live);
            if !live() {
                return Err(Error::Cancelled);
            }
            amended?;
        }
        Ok(data)
    });
    Read {
        identity: connection.identity().clone(),
        request: request.clone(),
        result,
    }
}
