//! Only the home can say which registration checks it makes. A joined
//! machine can serve a different version and advertise different capabilities.
use super::{Agent, Connection, Error, Failure, Refusal};
use crate::{RESPONSE_LIMIT, views::encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const ACCESS: &str = "agent_access_registration_v1";

/// An agent as shown when chosen. The name goes in the usual place in a
/// bulk edit. Its registration travels separately if the home checks it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Chosen {
    /// The name on the control.
    pub name: String,
    /// Absent when the roster did not give the registration.
    #[serde(skip)]
    pub registration_id: Option<String>,
}

impl From<&Agent> for Chosen {
    fn from(agent: &Agent) -> Self {
        Self {
            name: agent.name.clone(),
            registration_id: agent.registration_id.clone(),
        }
    }
}

// A refusal before sending cannot have changed anything, even on a lost
// connection or an internal error answering the read.
fn unsent(reason: String) -> Refusal {
    Refusal {
        code: "home_read_failed".into(),
        message: format!("{reason} Nothing was sent."),
        reason: None,
        capability: None,
        reasons: Vec::new(),
        agents: Box::default(),
    }
}

fn required<'a>(name: &str, id: Option<&'a str>) -> Result<&'a str, Refusal> {
    id.filter(|id| !id.trim().is_empty())
        .ok_or_else(|| Refusal {
            code: "registration_missing".into(),
            agents: vec![name.to_owned()].into(),
            message: format!(
                "The registration for {name} is missing. Nothing was sent. Choose again."
            ),
            reason: None,
            capability: None,
            reasons: Vec::new(),
        })
}

impl Connection {
    pub(in crate::profiles) fn home_lists(&self, capability: &str) -> Result<bool, Refusal> {
        #[derive(Deserialize)]
        struct Home {
            profile_id: String,
            capabilities: Vec<String>,
        }
        let reply = self
            .response("/api/profile/home", None, RESPONSE_LIMIT)
            .map_err(|error| match Failure::from(error) {
                Failure::Refused(why) => why,
                Failure::Connection(Error::BindingMismatch | Error::BindingRequired) => {
                    unsent("Core could not verify the profile.".into())
                }
                _ => unsent("Could not read the profile’s home capabilities.".into()),
            })?;
        if super::super::no_such_route(&reply) {
            return Ok(capability == "browser_grants_registration_v1"
                && self.answers.said().browser_grants_registration_listed);
        }
        if reply.status != 200 {
            let detail = super::super::response_detail(&reply).unwrap_or_default();
            let reason = serde_json::from_str::<Refusal>(detail)
                .ok()
                .filter(|why| !why.message.trim().is_empty())
                .map(|why| why.message)
                .unwrap_or_else(|| format!("Could not reach the home (HTTP {}).", reply.status));
            return Err(unsent(reason));
        }
        let home: Home = serde_json::from_slice(&reply.body)
            .map_err(|_| unsent("Could not read the profile’s home capabilities.".into()))?;
        if home.profile_id != self.identity().profile_id {
            return Err(unsent("The home answered for another profile.".into()));
        }
        Ok(home.capabilities.iter().any(|listed| listed == capability))
    }

    /// Name the path agent and, for scope or placement, the one other
    /// agent. Scope removal has no body, so both IDs go in the query.
    pub(in crate::profiles) fn access_path(
        &self,
        mut path: String,
        chosen: &Chosen,
        other: Option<&Chosen>,
        body: Option<&mut Value>,
    ) -> Result<String, Refusal> {
        if self.home_lists(ACCESS)? {
            let id = required(&chosen.name, chosen.registration_id.as_deref())?;
            path.push_str(&format!("?expected_registration_id={}", encode(id)));
            if let Some(target) = other {
                let id = required(&target.name, target.registration_id.as_deref())?;
                if let Some(body) = body {
                    body["expected_registration_ids"] = json!({ (target.name.clone()): id });
                } else {
                    path.push_str(&format!("&expected_target_registration_id={}", encode(id)));
                }
            }
        }
        Ok(path)
    }

    /// Save, Done and bulk edits carry exactly the names in the request, a
    /// change to a browser's site only the agent it adds.
    pub(in crate::profiles) fn for_registrations<'a>(
        &self,
        mut body: Value,
        capability: &str,
        agents: impl ExactSizeIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<Value, Failure> {
        if agents.len() != 0 && self.home_lists(capability).map_err(Failure::Refused)? {
            let mut ids = serde_json::Map::new();
            for (name, id) in agents {
                ids.insert(
                    name.into(),
                    required(name, id).map_err(Failure::Refused)?.into(),
                );
            }
            body["expected_registration_ids"] = Value::Object(ids);
        }
        Ok(body)
    }
}
