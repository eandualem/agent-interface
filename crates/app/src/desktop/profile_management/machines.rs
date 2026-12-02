//! A profile's machines, and adding one: open the profile for joining by
//! number on the local network, or issue a join code, usable once.

use super::ui;
use crate::desktop::design::{colors, tokens};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    profiles::{AddError, Connection, Error, Profile, sharing},
};
use std::collections::HashMap;

use gpui::{ClipboardItem, Context, SharedString, Window, div, prelude::*, px};

const NOT_ANSWERING: &str = "Agent Backbone isn\u{2019}t answering. Try again.";

enum List {
    Loading,
    Unavailable(String),
    Shown(Vec<ProfileMachine>),
}

/// How the profile was shared.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Way {
    Window,
    Code,
}

/// What sharing gave the person.
enum Shared {
    Window { until: String },
    Code { code: String, until: String },
}

pub(super) struct Section {
    connection: Option<Connection>,
    list: List,
    shared: Option<Shared>,
    /// Each share whose reply was lost, under the request ID a repeat reuses.
    lost: HashMap<Way, String>,
    busy: bool,
    copied: bool,
    note: Option<String>,
    /// Redraws once what was shared lapses.
    _expiry: Option<gpui::Task<()>>,
}

impl Shared {
    fn until(&self) -> &str {
        match self {
            Self::Window { until } | Self::Code { until, .. } => until,
        }
    }
}

impl Section {
    /// Connect to the profile and read its machines on an I/O worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        let work = cx.background_executor().spawn(async move {
            let connection = profile.connect()?;
            let machines = connection.machines();
            Ok::<_, Error>((connection, machines))
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |section, cx| {
                match read {
                    Ok((connection, machines)) => {
                        section.list = match machines {
                            Ok(machines) => List::Shown(machines),
                            Err(_) => List::Unavailable(
                                "Couldn\u{2019}t read the profile\u{2019}s machines.".into(),
                            ),
                        };
                        section.connection = Some(connection);
                    }
                    Err(error) => section.list = List::Unavailable(unconnected(error)),
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            connection: None,
            list: List::Loading,
            shared: None,
            lost: HashMap::new(),
            busy: false,
            copied: false,
            note: None,
            _expiry: None,
        }
    }

    /// Redraw when `until` passes, so a lapsed share stops showing as usable.
    fn expire(&mut self, until: &str, cx: &mut Context<Self>) {
        let wait = chrono::DateTime::parse_from_rfc3339(until)
            .ok()
            .and_then(|at| {
                (at.with_timezone(&chrono::Utc) - chrono::Utc::now())
                    .to_std()
                    .ok()
            });
        self._expiry = wait.map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(wait + std::time::Duration::from_secs(1))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// Open the profile for joining, or issue a code. A share whose reply
    /// was lost is repeated under the same request ID.
    fn share(&mut self, way: Way, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let key = self
            .lost
            .get(&way)
            .cloned()
            .unwrap_or_else(|| uuid::Uuid::now_v7().simple().to_string());
        self.busy = true;
        self.note = None;
        cx.notify();
        let sent = key.clone();
        let work = cx.background_executor().spawn(async move {
            match way {
                Way::Window => connection.open_for_joining(&sent).map(|w| Shared::Window {
                    until: w.open_until,
                }),
                Way::Code => {
                    connection
                        .issue_join_code(&sent)
                        .map(|c: sharing::Code| Shared::Code {
                            code: c.code,
                            until: c.expires_at,
                        })
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                // Only this share's outcome is now known.
                section.lost.remove(&way);
                match result {
                    Ok(shared) => {
                        section.expire(shared.until(), cx);
                        section.shared = Some(shared);
                        section.copied = false;
                    }
                    Err(error) => {
                        if lost(&error) {
                            section.lost.insert(way, key);
                        }
                        section.note = Some(failure(error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Whether the reply was lost, so the outcome is unknown.
fn lost(error: &AddError) -> bool {
    matches!(
        error,
        AddError::Connection(Error::Unavailable | Error::Refused(500..=599))
    )
}

/// What the person reads when sharing failed.
fn failure(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        error if lost(&error) => NOT_ANSWERING.into(),
        AddError::Connection(Error::Refused(404)) => {
            "This Agent Backbone version can\u{2019}t add machines.".into()
        }
        AddError::Connection(Error::Refused(status)) => {
            format!("Agent Backbone refused it (status {status}).")
        }
        AddError::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::secrets::CHANGED.into()
        }
        AddError::Connection(_) => "The reply wasn\u{2019}t valid.".into(),
    }
}

/// Why the profile's machines can't be shown.
fn unconnected(error: Error) -> String {
    match error {
        Error::BindingRequired | Error::BindingMismatch | Error::Unsupported => {
            super::secrets::CHANGED.into()
        }
        Error::Outdated(_) | Error::VersionUnknown => {
            crate::desktop::profile_picker::message(&crate::profiles::Error::Profile(error))
                .to_string()
        }
        _ => "The profile can\u{2019}t be reached, so its machines can\u{2019}t be shown.".into(),
    }
}

/// Whether a deadline the service gave has passed.
fn lapsed(at: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|at| at <= chrono::Utc::now())
}

/// A time the service gave, on this machine's clock.
fn clock(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|_| at.to_owned())
}

/// How a machine stands, for its row.
fn standing(machine: &ProfileMachine) -> String {
    let state = match machine.state {
        MachineState::Online => "Online".to_owned(),
        MachineState::Offline => match &machine.last_seen {
            Some(at) => match agent_interface_roster::views::epoch_seconds(at) {
                Some(at) => format!(
                    "Offline · last seen {}",
                    crate::desktop::agent_groups::relative_seen(
                        chrono::Utc::now().timestamp() as f64 - at
                    )
                ),
                None => "Offline".to_owned(),
            },
            None => "Offline".to_owned(),
        },
        MachineState::Unknown => String::new(),
    };
    match (machine.home, state.is_empty()) {
        (true, true) => "Home".into(),
        (true, false) => format!("Home · {state}"),
        (false, _) => state,
    }
}

impl Render for Section {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::group_title(
                "Machines",
                "Where the profile's agents can run.",
            ));
        let machines = match &self.list {
            List::Loading => return body.child(ui::group_note("Reading machines…")),
            List::Unavailable(why) => {
                body = body.child(ui::group_note(why.clone()));
                &[][..]
            }
            List::Shown(machines) => machines.as_slice(),
        };
        // Sharing needs only the connection, not the list.
        if self.connection.is_none() {
            return body;
        }
        let mut card = ui::group_card();
        for (index, machine) in machines.iter().enumerate() {
            // The status keeps its room; a long name gives way.
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .min_h(px(t.size.group_row))
                    .px(px(t.space.s14))
                    .when(index > 0, |row| {
                        row.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(c.text)
                            .child(machine.name.clone()),
                    )
                    .child(meta(standing(machine).into()).flex_shrink_0()),
            );
        }
        if !machines.is_empty() {
            body = body.child(card);
        }
        let button = |id: &'static str, label: &'static str, way: Way| {
            ui::button(id, label, ui::Button::Secondary)
                .when(self.busy, |el| el.opacity(0.5))
                .when(!self.busy, |el| {
                    el.on_click(cx.listener(move |section, _, _, cx| section.share(way, cx)))
                })
        };
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(t.space.s8))
                .child(button("machines-open", "Open for joining", Way::Window))
                .child(button("machines-code", "Get a join code", Way::Code)),
        );
        match &self.shared {
            Some(Shared::Window { until }) if lapsed(until) => {
                body = body.child(
                    ui::info_card()
                        .child("The profile is no longer open for joining. Open it again if you need to."),
                )
            }
            Some(Shared::Window { until }) => {
                body = body.child(ui::info_card().child(format!(
                    "Open for joining until {}. On the new machine, choose Settings › Profiles › Join a profile, then approve its request in the sidebar once the numbers match.",
                    clock(until)
                )))
            }
            Some(Shared::Code { until, .. }) if lapsed(until) => {
                body = body.child(
                    ui::info_card().child("That join code lapsed. Get a new one if you need it."),
                )
            }
            Some(Shared::Code { code, until }) => {
                let (copy, expiry) = (code.clone(), until.clone());
                body = body.child(
                    ui::info_card()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s8))
                                .child(div().flex_1().min_w_0().child(ui::mono(code.clone())))
                                .child(
                                    ui::button(
                                        "machines-copy-code",
                                        if self.copied { "Copied" } else { "Copy" },
                                        ui::Button::Secondary,
                                    )
                                    .on_click(cx.listener(move |section, _, _, cx| {
                                        // A code that lapsed since it was drawn is not copied.
                                        if !lapsed(&expiry) {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ));
                                            section.copied = true;
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(format!(
                            "Usable once, until {}. On the new machine, choose Settings › Profiles › Join a profile › Join with a code. Until then the profile is also open for joining on this network.",
                            clock(until)
                        )),
                )
            }
            None => {}
        }
        if let Some(note) = &self.note {
            body = body.child(meta(note.clone().into()).text_color(c.attention_text));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(home: bool, state: MachineState, last_seen: Option<&str>) -> ProfileMachine {
        ProfileMachine {
            id: "a".into(),
            name: "laptop".into(),
            home,
            state,
            joined_at: None,
            last_seen: last_seen.map(Into::into),
        }
    }

    #[test]
    fn a_code_past_its_deadline_has_lapsed() {
        assert!(lapsed("2020-01-01T00:00:00Z"));
        assert!(!lapsed("2999-01-01T00:00:00Z"));
        assert!(!lapsed("soon"));
    }

    #[test]
    fn a_row_says_home_and_whether_it_is_online() {
        assert_eq!(
            standing(&machine(true, MachineState::Online, None)),
            "Home · Online"
        );
        assert_eq!(
            standing(&machine(true, MachineState::Unknown, None)),
            "Home"
        );
        assert_eq!(
            standing(&machine(false, MachineState::Offline, None)),
            "Offline"
        );
        assert!(
            standing(&machine(
                false,
                MachineState::Offline,
                Some("2026-11-10T13:40:12Z")
            ))
            .starts_with("Offline · last seen ")
        );
    }

    #[test]
    fn a_lost_reply_is_repeated_and_a_refusal_keeps_its_reason() {
        assert!(lost(&AddError::Connection(Error::Unavailable)));
        assert!(!lost(&AddError::Refused("no".into())));
        assert_eq!(
            failure(AddError::Refused("Needs Pro.".into())),
            "Needs Pro."
        );
        assert_eq!(
            failure(AddError::Connection(Error::Refused(502))),
            NOT_ANSWERING
        );
    }
}
