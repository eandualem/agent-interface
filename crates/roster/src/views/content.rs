//! Content read through one verified connection. It only reads.

use super::{Api, DocumentRevision, ReportPage, ReportQuery, decisions, documents, reports};
use crate::profiles::{Connection, Identity};

/// Retained content and explicitly supported read-only observation views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Configured agents and swarms from the captured profile.
    Team,
    /// Agent chooser rows from the roster independently of swarm discovery.
    Members,
    /// Tag membership and shared library associations.
    Tags,
    /// Policy layers with catalog identities and provider-owned base/swarm text.
    Policies,
    /// Skill catalog and provider previews.
    Skills,
    /// Token usage on the captured profile.
    Usage(super::Range),
    /// Deliveries, events and state history on the captured profile.
    Activity,
    /// A filtered feed page, including its original pagination cursor.
    Reports(ReportQuery, Option<String>),
    /// An explicitly opened answer or correction.
    Response(u64),
    /// An explicitly opened progress report.
    Report(u64),
    /// An explicitly opened HTML revision.
    Document(u64),
    /// The open decisions, or a page of the answered ones.
    Decisions(decisions::DecisionQuery),
}

impl Request {
    /// A Document's HTML is read only on an explicit request, never
    /// periodically. Its list is metadata and is read like other feeds.
    pub fn explicit(&self) -> bool {
        matches!(self, Self::Document(_))
    }

    /// Whether a poll can reuse its last read when nothing changed: the
    /// newest responses, read whole, answer by answer.
    pub fn reusable(&self) -> bool {
        matches!(self, Self::Reports(ReportQuery::Responses(None), _))
    }
}

/// Retained content, each from the connection that read it.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    /// Team observation from the originating connection.
    Team(super::Team),
    /// Tag library from the originating connection.
    Tags(Box<super::TagLibrary>),
    /// Policy library from the originating connection.
    Policies(Box<super::PolicyLibrary>),
    /// Skill catalog from the originating connection.
    Skills(Box<super::SkillLibrary>),
    /// Token usage from the originating connection.
    Usage(super::Usage),
    /// Deliveries, events and state history from the originating connection.
    Activity(super::Activity),
    /// A feed page or a single report/answer.
    Reports(ReportPage),
    /// Size- and digest-checked HTML from the originating connection.
    Document(DocumentRevision),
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

/// Read on an I/O worker, retaining the same connection for every chained GET.
/// Pagination and later detail requests must use this same connection.
pub fn read(connection: &Connection, request: &Request, live: &dyn Fn() -> bool) -> Read {
    read_knowing(connection, request, None, live)
}

/// [`read`], given what the last read of a [`Request::reusable`] request
/// brought, which comes back when nothing in it changed.
pub fn read_knowing(
    connection: &Connection,
    request: &Request,
    known: Option<&Data>,
    live: &dyn Fn() -> bool,
) -> Read {
    let observation = match request {
        Request::Members => Some(super::bound::Request::Members),
        Request::Team => Some(super::bound::Request::Team),
        Request::Tags => Some(super::bound::Request::Tags),
        Request::Policies => Some(super::bound::Request::Policies),
        Request::Skills => Some(super::bound::Request::Skills),
        Request::Usage(range) => Some(super::bound::Request::Usage(*range)),
        Request::Activity => Some(super::bound::Request::Activity),
        _ => None,
    };
    if let Some(observation) = observation {
        let read = super::bound::read(connection, &observation, live);
        return Read {
            identity: read.identity,
            request: request.clone(),
            result: read.result.and_then(|data| match data {
                super::Data::Team(team) => Ok(Data::Team(team)),
                super::Data::Tags(tags) => Ok(Data::Tags(tags)),
                super::Data::Policies(policies) => Ok(Data::Policies(policies)),
                super::Data::Skills(skills) => Ok(Data::Skills(skills)),
                super::Data::Usage(usage) => Ok(Data::Usage(usage)),
                super::Data::Activity(activity) => Ok(Data::Activity(activity)),
                _ => Err(Error::Content(super::UNREADABLE)),
            }),
        };
    }
    let api = Api::new(connection, live);
    let result = match request {
        Request::Members
        | Request::Team
        | Request::Tags
        | Request::Policies
        | Request::Skills
        | Request::Usage(_)
        | Request::Activity => {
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
        Request::Report(id) => reports::read_report(&api, *id).map(Data::Reports),
        Request::Document(id) => documents::read(&api, *id).map(Data::Document),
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
/// its newest revision ID and current author names; `None` when Backbone has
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

/// The ID of document `document_id`'s newest revision, read from its
/// metadata-only history; `None` when Backbone has no such document.
pub fn newest_document_revision(
    connection: &Connection,
    document_id: &str,
) -> Result<Option<u64>, Error> {
    newest_document_head(connection, document_id).map(|head| head.map(|head| head.id))
}

/// `known` brought up to its document's newest revision from the
/// metadata-only history; `None` when Backbone has no such document. Its
/// title, size and digest stay as last read.
pub fn newest_document(
    connection: &Connection,
    known: &super::DocumentMetadata,
) -> Result<Option<super::DocumentMetadata>, Error> {
    let api = Api::new(connection, &|| true);
    let result = documents::newest(&api, &known.document_id)
        .map(|newest| newest.map(|newest| documents::advance(known, &newest)));
    finish(&api, result)
}

/// Document `document_id`'s newest revision, to open by a link titled
/// `title`, read from its metadata-only history; `None` when Backbone has no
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
pub fn agent_plans(connection: &Connection) -> Result<super::agent_plans::Fleet, Error> {
    let api = Api::new(connection, &|| true);
    let result = super::agent_plans::read_fleet(&api);
    finish(&api, result)
}

/// One agent's plan at full depth, with a page of its closed directions
/// from `before` when given; none when it has no plan.
pub fn agent_plan(
    connection: &Connection,
    author_id: &str,
    before: Option<&str>,
) -> Result<Option<super::agent_plans::Plan>, Error> {
    let api = Api::new(connection, &|| true);
    let result = super::agent_plans::read_plan(&api, author_id, before);
    finish(&api, result)
}

/// One node of an agent's plan with everything below it; none when the
/// plan or the node does not exist.
pub fn plan_node(
    connection: &Connection,
    author_id: &str,
    node_id: &str,
) -> Result<Option<super::agent_plans::NodeDetail>, Error> {
    let api = Api::new(connection, &|| true);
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
