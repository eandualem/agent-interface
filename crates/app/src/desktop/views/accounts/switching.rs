//! Usage shows Core's choice of next account. Quota readings here serve
//! only to warn about a manual choice that may be short-lived.
use super::{Change, Pane, Popup, Snapshot, words};
use agent_interface_roster::profiles::runtime_accounts::{
    AutoSwitch, DefaultSwitching, Pool, Quota, SwitchBy,
};
use chrono::{DateTime, Local, Utc};
use gpui::Context;

#[cfg(test)]
mod tests;

pub(super) fn available(pool: &Pool) -> Option<&DefaultSwitching> {
    pool.switching
        .as_ref()
        .filter(|_| pool.capabilities.quota && pool.items.len() >= 2)
}

impl Pane {
    fn switch_setting(&self, runtime: &str) -> Option<&DefaultSwitching> {
        self.snapshot()?
            .runtimes
            .iter()
            .find(|pool| pool.runtime == runtime)
            .and_then(available)
    }

    /// A read can remove the rule while its percentage menu is open.
    pub(super) fn close_missing_switch_menu(&mut self) {
        if let Some(Popup::SwitchAt(runtime)) = &self.popup
            && (!self.writable(&self.chosen)
                || self
                    .switch_setting(runtime)
                    .is_none_or(|s| s.auto_switch.is_none()))
        {
            self.popup = None;
        }
    }

    /// Recheck the machine and pool when the click lands. A snapshot may
    /// have arrived since the control was drawn.
    pub(super) fn set_switch(
        &mut self,
        machine: &str,
        runtime: &str,
        used_pct: Option<u8>,
        cx: &mut Context<Self>,
    ) {
        self.popup = None;
        cx.notify();
        if self.chosen != machine || !self.writable(machine) {
            return;
        }
        let Some(setting) = self.switch_setting(runtime) else {
            return;
        };
        if setting.auto_switch.as_ref().map(|rule| rule.used_pct) == used_pct {
            return;
        }
        self.send(
            machine.to_owned(),
            Change::AutoSwitch {
                runtime: runtime.to_owned(),
                used_pct,
            },
            cx,
        );
    }
}

pub(super) fn next(snapshot: &Snapshot, rule: &AutoSwitch) -> String {
    match &rule.next_account_id {
        Some(id) => format!("Next · {}", words::label(snapshot, id)),
        None => "No other account has room".into(),
    }
}

pub(super) fn last(snapshot: &Snapshot, setting: &DefaultSwitching) -> Option<String> {
    let change = setting.last_default_switch.as_ref()?;
    if change.by == SwitchBy::Owner && setting.auto_switch.is_none() {
        return None;
    }
    let label = words::label(snapshot, &change.to_account_id);
    let mut line = format!("Default switched to {label}");
    match change.by {
        SwitchBy::Automatic => {
            if let Some(pct) = change.used_pct {
                line.push_str(&format!(" at {pct}% used"));
            }
        }
        SwitchBy::Agent => {
            if let Some(name) = &change.agent {
                line.push_str(&format!(" by {name}"));
            }
        }
        SwitchBy::Owner => line.push_str(" by you"),
        SwitchBy::Unknown => {}
    }
    if let Some(at) = words::parse(&change.at) {
        let local = at.with_timezone(&Local);
        let format = if local.date_naive() == Local::now().date_naive() {
            "%H:%M"
        } else {
            "%d %b, %H:%M"
        };
        line.push_str(&format!(", {}", local.format(format)));
    }
    Some(line)
}

pub(super) fn offline_body(snapshot: Option<&Snapshot>) -> String {
    let mut body = words::OFFLINE_BODY.to_owned();
    if let Some(snapshot) = snapshot {
        for pool in &snapshot.runtimes {
            if let Some(setting) = available(pool) {
                let cli = words::runtime_label(&pool.runtime);
                match &setting.auto_switch {
                    Some(rule) => body.push_str(&format!(
                        " {cli} was set to switch at {}% used.",
                        rule.used_pct
                    )),
                    None => body.push_str(&format!(" Automatic switching was off for {cli}.")),
                }
            }
        }
    }
    body
}

/// An account-wide group takes precedence over any model limits. When
/// there is none, a provider like Antigravity counts its fullest window.
pub(super) fn at_limit(quota: &Quota, pct: u8, now: DateTime<Utc>) -> bool {
    if !quota.fresh {
        return false;
    }
    let reached = |used: Option<f64>, reset: Option<&str>| {
        used.is_some_and(|value| value >= f64::from(pct))
            && reset.and_then(words::parse).is_none_or(|at| at > now)
    };
    let Some(groups) = &quota.groups else {
        return reached(quota.session_used_pct, quota.session_resets_at.as_deref())
            || reached(quota.week_used_pct, quota.week_resets_at.as_deref());
    };
    let account_wide = groups.iter().any(|group| group.id == words::OWN_GROUP);
    groups
        .iter()
        .filter(|group| !account_wide || group.id == words::OWN_GROUP)
        .flat_map(|group| &group.windows)
        .any(|window| !window.disabled && reached(window.used_pct, window.resets_at.as_deref()))
}
