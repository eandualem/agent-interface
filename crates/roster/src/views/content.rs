//! Content read through one verified connection. It only reads.

use super::{Api, DocumentRevision, ReportPage, Request, decisions, documents, reports};
use crate::profiles::{Connection, Identity};

/// Retained content, each from the connection that read it.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    /// Team observation from the originating connection.
    Team(super::Team),
    /// Policy library from the originating connection.
    Policies(Box<super::PolicyLibrary>),
    /// Skill catalog from the originating connection.
    Skills(Box<super::SkillLibrary>),
    /// Deliveries, events and state history from the originating connection.
    Activity(super::Activity),
    /// A feed page or a single answer.
    Reports(ReportPage),
    /// Size- and digest-checked HTML from the originating connection, held in
    /// memory on the legacy/share route or staged in an unnamed private
    /// temporary file on the streamed route.
    Document(Box<DocumentRevision>),
    /// Decisions from the originating connection.
    Decisions(decisions::DecisionPage),
}

/// A bounded failure with no credentials or provider-supplied error prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The captured connection failed, including a binding refusal.
    Connection(crate::profiles::Error),
    /// Existing fixed content diagnostics, including unavailable or not found.
    Content(&'static str),
    /// The caller no longer wants this read chain.
    Cancelled,
}

/// One observation, always labelled with its original identity and request.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    /// The profile and machine that accepted the record.
    pub identity: Identity,
    /// Feed filters, cursor or detail ID answered by this observation.
    pub request: Request,
    /// Content or a failure from this origin only.
    pub result: Result<Data, Error>,
}

impl Error {
    /// As [`crate::profiles::Error::home_is_away`].
    pub fn home_is_away(self) -> bool {
        matches!(self, Self::Connection(error) if error.home_is_away())
    }
}

impl Read {
    /// Whether the requested read succeeded in full, including later response pages.
    pub fn complete(&self) -> bool {
        match (&self.request, &self.result) {
            (Request::Reports(super::ReportQuery::Responses(_), _), Ok(Data::Reports(page))) => {
                page.responses_complete()
            }
            (_, result) => result.is_ok(),
        }
    }

    /// Whether it was refused because the profile's home is away.
    pub fn home_is_away(&self) -> bool {
        matches!(self.result, Err(error) if error.home_is_away())
    }
}

/// Read on an I/O worker, retaining the same connection for every chained GET.
/// Pagination and later detail requests must use this same connection.
pub fn read(connection: &Connection, request: &Request, live: &dyn Fn() -> bool) -> Read {
    read_knowing(connection, request, None, None, live)
}

/// [`read`], given what the last read of a [`Request::reusable`] request
/// brought (which comes back when nothing in it changed) and the app's private
/// staging directory (`0700`, beside settings) for unnamed temporary files
/// when `connection` lists `document_streams_v1`. Never falls back to the
/// system temporary directory when `staging_dir` is `None`.
pub fn read_knowing(
    connection: &Connection,
    request: &Request,
    known: Option<&Data>,
    staging_dir: Option<&std::path::Path>,
    live: &dyn Fn() -> bool,
) -> Read {
    let observation = match request {
        Request::Members => Some(super::bound::Request::Members),
        Request::Team => Some(super::bound::Request::Team),
        Request::Policies => Some(super::bound::Request::Policies),
        Request::Skills => Some(super::bound::Request::Skills),
        Request::Activity(span) => Some(super::bound::Request::Activity(*span)),
        _ => None,
    };
    if let Some(observation) = observation {
        let known = match known {
            Some(Data::Activity(activity)) => Some(activity),
            _ => None,
        };
        let read = super::bound::read_knowing(connection, &observation, known, live);
        return Read {
            identity: read.identity,
            request: request.clone(),
            result: read.result.and_then(|data| match data {
                super::Data::Team(team) => Ok(Data::Team(team)),
                super::Data::Policies(policies) => Ok(Data::Policies(policies)),
                super::Data::Skills(skills) => Ok(Data::Skills(skills)),
                super::Data::Activity(activity) => Ok(Data::Activity(activity)),
                _ => Err(Error::Content(super::UNREADABLE)),
            }),
        };
    }
    let api = Api::new(connection, live);
    let result = match request {
        Request::Members
        | Request::Team
        | Request::Policies
        | Request::Skills
        | Request::Activity(_) => {
            unreachable!("observation handled above")
        }
        Request::Reports(query, agent) => {
            let known = match known {
                Some(Data::Reports(page)) => Some(page),
                _ => None,
            };
            reports::read_knowing(&api, query, agent.as_deref(), known).map(Data::Reports)
        }
        Request::Response(id) => reports::read_response(&api, *id).map(Data::Reports),
        Request::Document(id) => documents::read(&api, *id, staging_dir)
            .map(|revision| Data::Document(Box::new(revision))),
        Request::Decisions(query) => decisions::read(&api, query).map(Data::Decisions),
    };
    let error = &api.error;
    // Enrichment is optional for ordinary HTTP refusals or unreadable metadata,
    // but a failed bound transport invalidates the whole chain, even if the
    // content decoder otherwise succeeded. Cancellation also discards results.
    // A generation nobody wants any more is cancelled, whatever failed in it.
    let result = if !live() {
        Err(Error::Cancelled)
    } else if let Some(error) = error.get() {
        Err(Error::Connection(error))
    } else {
        result.map_err(Error::Content)
    };
    Read {
        identity: connection.identity().clone(),
        request: request.clone(),
        result,
    }
}

/// Read one agent card section on the same verified connection, into an agent
/// already inspected under its saved registration.
pub fn agent_part(
    connection: &Connection,
    part: &super::Part,
    agent: &mut super::Agent,
    live: &dyn Fn() -> bool,
) -> Result<(), Error> {
    if !crate::valid_agent(&agent.name) {
        return Err(Error::Content(super::UNREADABLE));
    }
    let api = Api::new(connection, live);
    let name = agent.name.clone();
    super::read_part(&api, &name, part, agent);
    let error = &api.error;
    if !live() {
        Err(Error::Cancelled)
    } else if let Some(error) = error.get() {
        Err(Error::Connection(error))
    } else {
        Ok(())
    }
}

/// The head entry of document `document_id`'s metadata-only history, carrying
/// its newest revision ID and current author names; `None` when Core has
/// no such document.
pub fn newest_document_head(
    connection: &Connection,
    document_id: &str,
) -> Result<Option<super::DocumentHead>, Error> {
    let api = Api::new(connection, &|| true);
    let result = documents::newest(&api, document_id)
        .map(|newest| newest.and_then(documents::Newest::into_head));
    finish(&api, result)
}

/// `known` brought up to its document's newest revision from the
/// metadata-only history; `None` when Core has no such document. Its
/// title, size and digest stay as last read.
pub fn newest_document(
    connection: &Connection,
    known: &super::DocumentMetadata,
) -> Result<Option<super::DocumentMetadata>, Error> {
    let api = Api::new(connection, &|| true);
    let streamed = connection.document_streams_listed();
    let result = documents::newest(&api, &known.document_id)
        .map(|newest| newest.map(|newest| documents::advance(known, &newest, streamed)));
    finish(&api, result)
}

/// A page of document `document_id`'s metadata-only history, newest first,
/// from before revision `before` when given; `None` when Core has no such
/// document.
pub fn document_versions(
    connection: &Connection,
    document_id: &str,
    before: Option<u64>,
) -> Result<Option<super::DocumentVersions>, Error> {
    let api = Api::new(connection, &|| true);
    let result = documents::versions(&api, document_id, before);
    finish(&api, result)
}

/// Document `document_id`'s newest revision, to open by a link titled
/// `title`, read from its metadata-only history; `None` when Core has no
/// such document. The reader reads and checks the revision itself.
pub fn linked_document(
    connection: &Connection,
    document_id: &str,
    title: &str,
) -> Result<Option<super::DocumentMetadata>, Error> {
    let api = Api::new(connection, &|| true);
    let result = documents::newest(&api, document_id)
        .map(|newest| newest.and_then(|newest| newest.into_metadata(document_id, title)));
    finish(&api, result)
}

/// Every agent's plan, without steps and closed directions.
/// The read ends, as unavailable, once `live` is false.
pub fn agent_plans(
    connection: &Connection,
    live: &dyn Fn() -> bool,
) -> Result<super::agent_plans::Fleet, Error> {
    let api = Api::new(connection, live);
    let result = super::agent_plans::read_fleet(&api);
    finish(&api, result)
}

/// One agent's plan at full depth, with a page of its closed directions
/// from `before` when given; none when it has no plan. The read ends, as
/// unavailable, once `live` is false.
pub fn agent_plan(
    connection: &Connection,
    author_id: &str,
    before: Option<&str>,
    live: &dyn Fn() -> bool,
) -> Result<Option<super::agent_plans::Plan>, Error> {
    let api = Api::new(connection, live);
    let result = super::agent_plans::read_plan(&api, author_id, before);
    finish(&api, result)
}

/// What an agent is on, for a glance beside its name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentPeek {
    /// What the agent is for; empty when its profile does not say.
    pub purpose: String,
    /// The newest command it started since it entered its state.
    pub running: Option<String>,
    /// Its plan; none when it has published none.
    pub plan: Option<super::agent_plans::Plan>,
}

/// The plan of agent `name`, registered as `registration`, and what it runs
/// now. An agent whose record cannot be read keeps its plan. Its plan is read
/// only when `planned`: a swarm's agent has none. The read ends once `live`
/// is false.
pub fn agent_peek(
    connection: &Connection,
    name: &str,
    registration: &str,
    planned: bool,
    live: &dyn Fn() -> bool,
) -> Result<AgentPeek, Error> {
    let api = Api::new(connection, live);
    let agent = crate::valid_agent(name)
        .then(|| {
            api.get(&format!(
                "/api/agents/{name}/inspect?expected_registration_id={}",
                super::encode(registration)
            ))
            .and_then(|body| super::Agent::decode(&body))
            .ok()
        })
        .flatten()
        .unwrap_or_default();
    // An unreadable or slow /inspect leaves the plan readable, while a binding
    // refusal still stops the read (matching reports.rs).
    if matches!(
        api.error.get(),
        Some(crate::profiles::Error::Invalid | crate::profiles::Error::Unavailable)
    ) {
        api.error.set(None);
    }
    let result = if planned {
        super::agent_plans::read_plan(&api, registration, None)
    } else {
        Ok(None)
    };
    let plan = finish(&api, result)?;
    Ok(AgentPeek {
        running: agent.newest_command(),
        purpose: agent.description,
        plan,
    })
}

/// One node of an agent's plan with everything below it; none when the
/// plan or the node does not exist. The read ends, as unavailable, once
/// `live` is false.
pub fn plan_node(
    connection: &Connection,
    author_id: &str,
    node_id: &str,
    live: &dyn Fn() -> bool,
) -> Result<Option<super::agent_plans::NodeDetail>, Error> {
    let api = Api::new(connection, live);
    let result = super::agent_plans::read_node(&api, author_id, node_id);
    finish(&api, result)
}

/// A read chain's result, failed by the first transport failure in it.
fn finish<T>(api: &Api<'_>, result: Result<T, &'static str>) -> Result<T, Error> {
    match api.error.get() {
        Some(error) => Err(Error::Connection(error)),
        None => result.map_err(Error::Content),
    }
}

/// Read plan-view runtime metadata on the same verified profile as its plans.
/// A binding refusal invalidates the complete metadata read.
pub fn members(
    connection: &Connection,
) -> Result<std::collections::BTreeMap<String, super::Member>, Error> {
    let api = Api::new(connection, &|| true);
    let result = super::library::agents(&api).map(|agents| {
        agents
            .into_iter()
            .map(|agent| (agent.name.clone(), agent))
            .collect()
    });
    let error = &api.error;
    match error.get() {
        Some(error) => Err(Error::Connection(error)),
        None => result.map_err(Error::Content),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::Error as ProfileError;
    use serde_json::json;

    #[test]
    fn content_read_reports_cancellation_transport_refusal_and_invalid_agent_part() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let mismatch = json!({"detail": {"code": "binding_mismatch"}}).to_string();
        let server = crate::transport::tests::serve_on(
            listener,
            None,
            format!(
                "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mismatch}",
                mismatch.len()
            ),
            std::time::Duration::ZERO,
        );

        // Cancelled read returns Error::Cancelled without issuing a request.
        let cancelled = read(&conn, &Request::Response(1), &|| false);
        assert_eq!(cancelled.result, Err(Error::Cancelled));

        // Binding refusal propagates as Error::Connection(BindingMismatch).
        let refused = read(&conn, &Request::Response(1), &|| true);
        assert_eq!(
            refused.result,
            Err(Error::Connection(ProfileError::BindingMismatch))
        );

        // agent_part rejects invalid agent name before touching the connection.
        let mut bad_agent = super::super::Agent {
            name: "../escape".into(),
            ..super::super::Agent::default()
        };
        assert_eq!(
            agent_part(
                &conn,
                &super::super::Part::Policies,
                &mut bad_agent,
                &|| true
            ),
            Err(Error::Content(super::super::UNREADABLE))
        );

        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/responses/1 HTTP/1.1\r\n"));
    }

    #[test]
    fn a_card_closed_during_its_first_request_asks_for_no_plan() {
        use agent_interface_test_support::unix_http;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let open = AtomicBool::new(true);
        std::thread::scope(|scope| {
            let server = scope.spawn(|| {
                let until = Instant::now() + Duration::from_secs(5);
                let mut inspect = unix_http::accept_until(&listener, until, "inspect").unwrap();
                unix_http::read_headers(&mut inspect).unwrap();
                open.store(false, Ordering::SeqCst);
                unix_http::write_response(&mut inspect, 200, r#"{"name": "builder"}"#).unwrap();
                let until = Instant::now() + Duration::from_millis(500);
                unix_http::accept_until(&listener, until, "agent-plan").is_ok()
            });
            let live = || open.load(Ordering::SeqCst);
            assert!(agent_peek(&conn, "builder", "r1", true, &live).is_err());
            assert!(!server.join().unwrap(), "the plan was asked for");
        });
    }

    #[test]
    fn agent_peek_keeps_plan_when_inspect_transport_fails() {
        use agent_interface_test_support::unix_http;
        use std::time::{Duration, Instant};

        let reg = "019a7b201f007a528b136c4d2e9f0a17";
        let plan_body = include_str!("fixtures/agent-plan.json").to_owned();
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            // Request 1: inspect — close immediately to simulate transport failure.
            let mut first = unix_http::accept_until(
                &listener,
                Instant::now() + Duration::from_secs(5),
                "inspect",
            )
            .unwrap();
            let headers = unix_http::read_headers(&mut first).unwrap();
            paths.push(headers.lines().next().unwrap_or_default().to_owned());
            drop(first);

            // Request 2: agent-plans — serve valid plan JSON if requested.
            if let Ok(mut second) = unix_http::accept_until(
                &listener,
                Instant::now() + Duration::from_millis(500),
                "agent-plan",
            ) {
                let headers = unix_http::read_headers(&mut second).unwrap();
                paths.push(headers.lines().next().unwrap_or_default().to_owned());
                unix_http::write_response(&mut second, 200, &plan_body).unwrap();
            }
            paths
        });

        let peek = agent_peek(&conn, "builder", reg, true, &|| true);
        let paths = server.join().unwrap();
        let peek = peek.unwrap_or_else(|err| {
            panic!("agent_peek should still return plan when inspect fails: err={err:?}, requests={paths:?}")
        });
        assert!(
            peek.plan.is_some(),
            "expected agent_peek to return the agent's plan, requests={paths:?}"
        );

        // Binding refusal on /inspect still stops the peek and never reads /api/agent-plans.
        let (_dir2, conn2, listener2) = crate::transport::tests::served_connection();
        let mismatch = json!({"detail": {"code": "binding_mismatch"}}).to_string();
        let server2 = crate::transport::tests::serve_on(
            listener2,
            None,
            format!(
                "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mismatch}",
                mismatch.len()
            ),
            Duration::ZERO,
        );
        assert_eq!(
            agent_peek(&conn2, "builder", reg, true, &|| true),
            Err(Error::Connection(ProfileError::BindingMismatch))
        );
        server2.join().unwrap();
    }
}
