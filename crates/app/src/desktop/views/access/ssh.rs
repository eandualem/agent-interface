//! SSH sign-in for one agent and one remote account.
use crate::desktop::command_requests::core_text;
use agent_interface_roster::profiles::ssh::Server;

pub(super) fn address(server: &Server) -> String {
    let mut address = format!("{}@{}", core_text(&server.user), core_text(&server.host));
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
