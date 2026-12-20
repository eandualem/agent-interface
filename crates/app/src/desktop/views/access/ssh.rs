//! SSH sign-in for one agent and one remote account.

use super::{Change, Grant, GrantStatus, Mode, Pane, Shown, agents, fold_card, github, model};
use crate::desktop::{
    command_requests::{core_text, line, token},
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::profiles::{
    access::Agent,
    ssh::{LastRefusal, Server},
};
use gpui::{Context, Div, SharedString, div, prelude::*, px};
use std::collections::HashMap;

mod form;

pub(super) fn address(server: &Server) -> String {
    let mut address = format!("{}@{}", token(&server.user), token(&server.host));
    if server.port != 22 {
        address.push_str(&format!(":{}", server.port));
    }
    address
}

pub(super) fn pending_message(agent: &str) -> String {
    format!(
        "New sign-ins are blocked. A connection that is already open may last until {} stops.",
        core_text(agent)
    )
}

#[derive(Default)]
pub(super) struct State {
    platforms: HashMap<String, String>,
    supported: Option<bool>,
    form: Option<form::Form>,
}

fn key_help(machine: &str, platform: Option<&str>) -> Option<String> {
    let machine = token(machine);
    let steps = match platform {
        Some("macos") => {
            "Run ssh-add --apple-load-keychain in Terminal there, then check again. If its passphrase is not in your Keychain yet, run ssh-add --apple-use-keychain with the path of your key once."
        }
        Some("linux") => "Run ssh-add with the path of your key there, then check again.",
        _ => return None,
    };
    Some(format!("Your key is not loaded on {machine}. {steps}"))
}

fn refusal_line(refusal: &LastRefusal) -> String {
    let mut text = format!(
        "{} · {}",
        github::clock(Some(&refusal.at)).unwrap_or_else(|| core_text(&refusal.at)),
        core_text(&refusal.message)
    );
    if let Some(key) = &refusal.host_key_fingerprint {
        text.push_str(&format!(" · Server key {}", core_text(key)));
    }
    text
}

impl Pane {
    pub(super) fn ssh_section_open(&self) -> bool {
        self.shown == Shown::Agents
            && self.bulk.is_none()
            && self.fold == Some(agents::Fold::Docker)
    }

    /// Only ask about the owner's SSH agent on expansion if a missing key
    /// needs platform-specific instructions. Keep no identities from this read.
    pub(super) fn read_ssh_platforms(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self
            .selected
            .as_deref()
            .and_then(|name| self.model.as_ref()?.agent(name))
        else {
            return;
        };
        let mut machines = std::collections::HashSet::new();
        for entry in model::grants(agent) {
            if entry.status == GrantStatus::KeyNotLoaded
                && let Grant::SshDestination(destination) = &entry.grant
                && !destination.server.machine.is_empty()
                && !self.ssh.platforms.contains_key(&destination.server.machine)
            {
                machines.insert(destination.server.machine.clone());
            }
        }
        for machine in machines {
            let connection = self.connection.clone();
            let read = cx.background_executor().spawn(async move {
                connection
                    .ssh_identities(&machine, None)
                    .ok()
                    .and_then(|keys| keys.platform.map(|platform| (machine, platform)))
            });
            cx.spawn(async move |this, cx| {
                if let Some((machine, platform)) = read.await {
                    let _ = this.update(cx, |pane, cx| {
                        pane.ssh.platforms.insert(machine, platform);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    pub(super) fn ssh_section(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let mut section = fold_card()
            .p(px(tokens().space.s8))
            .gap(px(tokens().space.s8));
        let mut refusal = agent.access.ssh_last_refusal.as_deref();
        for entry in model::grants(agent) {
            let Grant::SshDestination(destination) = &entry.grant else {
                continue;
            };
            let server = &destination.server;
            let identity = &destination.identity;
            let label = if identity.label.is_empty() {
                &identity.key.fingerprint
            } else {
                &identity.label
            };
            let key = format!("ssh-revoke-{}", entry.id);
            let pending = entry.status == GrantStatus::RevocationPending;
            let switch = ui::switch(SharedString::from(key.clone()), !pending);
            let switch = if model::changeable(agent, entry) {
                let change = Change::Revoke(agent.name.clone(), entry.id.clone());
                self.busy(switch.on_click(cx.listener(move |pane, _, _, cx| {
                    pane.send(key.clone(), change.clone(), cx);
                })))
            } else {
                switch.opacity(colors().pane_dim).cursor_default()
            };
            let status = if !entry.grant.readable() {
                ui::tag("Incomplete grant", ui::Tone::Attention)
            } else if entry.status == GrantStatus::Active {
                if agent.access.confinement().now() == Some(Mode::Unsandboxed) {
                    ui::tag("Recorded only (unsandboxed)", ui::Tone::Quiet)
                } else {
                    ui::tag("Ready", ui::Tone::Done)
                }
            } else {
                agents::status_tag(entry)
            };
            let mut row = fold_card().gap(px(tokens().space.s4)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens().space.s8))
                    .child(div().flex_1().min_w_0().child(line(format!(
                        "{} · {}",
                        address(server),
                        token(label)
                    ))))
                    .child(status)
                    .child(switch),
            );
            if entry.status == GrantStatus::KeyNotLoaded
                && let Some(help) = key_help(
                    server.machine_name.as_deref().unwrap_or(&server.machine),
                    self.ssh.platforms.get(&server.machine).map(String::as_str),
                )
            {
                row = row.child(line(help));
            } else if let Some(detail) = &entry.status_detail {
                row = row.child(line(core_text(detail)));
            } else if pending {
                row = row.child(line(pending_message(&agent.name)));
            }
            if let Some(last) = refusal.take_if(|last| last.grant_id.as_ref() == Some(&entry.id)) {
                row = row.child(line(refusal_line(last)));
            }
            section = section.child(row);
        }
        if let Some(last) = refusal {
            section = section.child(line(refusal_line(last)));
        }
        section.child(self.ssh_form(agent, cx))
    }
}

#[test]
fn ssh_refusal_keeps_untrusted_user_and_time_on_one_visible_line() {
    let refusal = LastRefusal {
        grant_id: None,
        at: "09:05\r".into(),
        message: "Sign-in refused for ro\u{202e}ot\nReady\u{200b}".into(),
        host_key_fingerprint: Some("SHA256:k\u{202e}ey".into()),
    };
    assert_eq!(
        refusal_line(&refusal),
        r"09:05\u{d} · Sign-in refused for ro\u{202e}ot\u{a}Ready\u{200b} · Server key SHA256:k\u{202e}ey"
    );
}
