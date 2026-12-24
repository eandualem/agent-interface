//! Choosing the plan in a sign-in: Antigravity asks an account with several
//! which one to use, after the code. Core asks the owner only in a sign-in
//! that said at its start that it can answer.
use super::{Connection, Failure, NextAction, SignIn, SignInState, accounts_path, segment};
use serde::Deserialize;

/// The most plans Core asks about; with more it ends the sign-in.
const MOST_PLANS: usize = 50;

/// A plan the account can be used with.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Plan {
    /// Its number in the CLI's list, which the choice names.
    pub number: u32,
    /// The CLI's own text for it: one line, only ever shown as plain text.
    pub label: String,
}

/// A list written as null is none, as the sign-in's other fields are when
/// there is nothing to say. Not `crate::lenient`: an agent's sign-in is read
/// flattened, where that can't read.
pub(super) fn or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Plan>, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// A sign-in that asks for a plan without a list to choose one from is not
/// read: nothing could answer it.
impl<'de> Deserialize<'de> for SignIn {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The derived read, which `remote` leaves as the type's own.
        let sign_in = SignIn::deserialize(deserializer)?;
        let asks =
            sign_in.state == SignInState::Waiting && sign_in.next_action == NextAction::ChoosePlan;
        if asks && !can_choose(&sign_in.plans) {
            return Err(serde::de::Error::custom("no plans to choose from"));
        }
        Ok(sign_in)
    }
}

/// Whether each plan can be told from the others and named in the choice.
fn can_choose(plans: &[Plan]) -> bool {
    (1..=MOST_PLANS).contains(&plans.len())
        && plans.iter().enumerate().all(|(at, plan)| {
            !plan.label.trim().is_empty()
                && plans[..at].iter().all(|other| other.number != plan.number)
        })
}

impl Connection {
    /// Choose the plan `number` of those the sign-in `id` asks about. Core
    /// takes one choice: with none asked for any more it refuses with 409,
    /// and a number that is not in its list with 422, still asking. Never
    /// repeated: after a lost answer or a 409 the sign-in is read again.
    /// Runs on an I/O worker.
    pub fn choose_sign_in_plan(
        &self,
        machine: &str,
        id: &str,
        number: u32,
    ) -> Result<SignIn, Failure> {
        let path = accounts_path(machine, &format!("/sign-ins/{}/plan", segment(id)?))?;
        let body = serde_json::json!({ "number": number });
        self.account_write("POST", &path, Some(body), None)
    }
}

#[cfg(test)]
mod tests;
