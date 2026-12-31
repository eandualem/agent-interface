//! Default account changes belong to the profile's home. Usage reads the
//! home's choices and the next account it names, without choosing locally.
use super::{Connection, Failure, Snapshot, Written, accounts_path, segment};
use serde::Deserialize;

/// The two nullable fields of a pool in contract version 3. Requiring
/// the keys distinguishes a rule that is off from an older snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DefaultSwitching {
    /// The rule currently in force, if any.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub auto_switch: Option<AutoSwitch>,
    /// Most recent change of default, including a manual choice.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub last_default_switch: Option<LastDefaultSwitch>,
}

/// Automatic selection of the default for one CLI on one machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AutoSwitch {
    /// Used percentage at which Core chooses another account.
    pub used_pct: u8,
    /// The least used eligible alternative, or none when none has room.
    pub next_account_id: Option<String>,
}

/// The last change from one default to another.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LastDefaultSwitch {
    /// Time of the change in RFC 3339.
    pub at: String,
    /// Previous default.
    pub from_account_id: String,
    /// Account made the default.
    pub to_account_id: String,
    /// Threshold at the time of an automatic change.
    pub used_pct: Option<u8>,
    /// Who made the change.
    pub by: SwitchBy,
    /// The orchestrator's name for an agent choice.
    pub agent: Option<String>,
}

/// Who changed a CLI's default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchBy {
    /// Core acted on a quota reading.
    Automatic,
    /// The owner chose the default.
    Owner,
    /// A top-level orchestrator chose it.
    Agent,
    /// A source this version does not know.
    #[serde(other)]
    Unknown,
}

impl Connection {
    /// Read a snapshot for Usage on an I/O worker. A joined Core only
    /// advertises its own capabilities. Check the home once for all pools,
    /// leaving the accounts usable if this check fails. The next read tries
    /// again even if the accounts revision has not changed.
    pub fn usage_accounts(&self, machine: &str) -> Result<Snapshot, Failure> {
        let mut snapshot = self.runtime_accounts(machine, None)?;
        if snapshot
            .runtimes
            .iter()
            .any(|pool| pool.switching.is_some())
        {
            let local = self.answers.said();
            let supported = if local.home {
                local.default_account_switch_listed
            } else {
                self.home_lists("default_account_switch_v1")
                    .unwrap_or(false)
            };
            if !supported {
                for pool in &mut snapshot.runtimes {
                    pool.switching = None;
                }
            }
        }
        Ok(snapshot)
    }

    /// Set the percentage for one CLI, or turn automatic switching off.
    /// Both writes return the new revisions. Runs on an I/O worker.
    pub fn set_auto_switch(
        &self,
        machine: &str,
        runtime: &str,
        used_pct: Option<u8>,
        expected: u64,
        request_id: &str,
    ) -> Result<Written, Failure> {
        let path = accounts_path(machine, &format!("/auto-switch/{}", segment(runtime)?))?;
        match used_pct {
            Some(used_pct) => {
                let body = serde_json::json!({"used_pct": used_pct, "expected_revision": expected});
                self.account_write("PUT", &path, Some(body), Some(request_id))
            }
            None => {
                let path = format!("{path}&expected_revision={expected}");
                self.account_write("DELETE", &path, None, Some(request_id))
            }
        }
    }
}
