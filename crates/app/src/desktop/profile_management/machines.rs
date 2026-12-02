//! A profile's machines, and adding one: open the profile for joining by
//! number on the local network, or issue a join code, usable once.

use super::ui;
use crate::desktop::design::{colors, tokens};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    profiles::{AddError, Connection, Error, Profile},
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

/// The request IDs of shares whose outcome is unknown, by profile and way.
/// Kept while the app runs, so a page opened again repeats them rather than
/// sharing twice.
#[derive(Default)]
struct Unanswered(HashMap<(String, Way), String>);
impl gpui::Global for Unanswered {}

pub(super) struct Section {
    connection: Option<Connection>,
    list: List,
    /// Until when the profile is open for joining, as far as this page knows.
    window: Option<String>,
    /// The last code issued here and its deadline.
    code: Option<(String, String)>,
    busy: bool,
    reading: bool,
    copied: bool,
    note: Option<String>,
    /// The share whose answer is held until it is drawn.
    unshown: Option<((String, Way), String)>,
    /// Redraw once the window, and the code, lapse.
    _window_expiry: Option<gpui::Task<()>>,
    _code_expiry: Option<gpui::Task<()>>,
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
                        section.list = listed(machines);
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
            window: None,
            code: None,
            busy: false,
            reading: false,
            copied: false,
            note: None,
            unshown: None,
            _window_expiry: None,
            _code_expiry: None,
        }
    }

    /// Read the machines again, keeping what was shared.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone().filter(|_| !self.reading) else {
            return;
        };
        self.reading = true;
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { connection.machines() });
        cx.spawn(async move |this, cx| {
            let machines = work.await;
            let _ = this.update(cx, |section, cx| {
                section.reading = false;
                section.list = listed(machines);
                cx.notify();
            });
        })
        .detach();
    }

    /// Redraw when `until` passes, so a lapsed share stops showing as usable.
    fn expire(&mut self, until: &str, cx: &mut Context<Self>) -> Option<gpui::Task<()>> {
        let left = epoch_seconds(until)? - now();
        let wait = std::time::Duration::from_secs_f64(left.max(0.) + 1.);
        Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }))
    }

    /// The window now open until `until`: a repeated answer never moves it
    /// earlier than what is known.
    fn open_until(&mut self, until: String, cx: &mut Context<Self>) {
        if self
            .window
            .as_deref()
            .is_none_or(|known| later(&until, known))
        {
            self._window_expiry = self.expire(&until, cx);
            self.window = Some(until);
        }
    }

    /// Open the profile for joining, or issue a code. A share whose outcome
    /// is unknown is repeated under the same request ID, recorded before it
    /// is sent, even from a page opened again.
    fn share(&mut self, way: Way, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let slot = (connection.identity().profile_id.clone(), way);
        let key = cx
            .default_global::<Unanswered>()
            .0
            .entry(slot.clone())
            .or_insert_with(|| uuid::Uuid::now_v7().simple().to_string())
            .clone();
        self.busy = true;
        self.note = None;
        cx.notify();
        let sent = key.clone();
        let work = cx.background_executor().spawn(async move {
            let key = sent;
            match way {
                Way::Window => connection
                    .open_for_joining(&key)
                    .map(|w| (w.open_until, None)),
                Way::Code => connection
                    .issue_join_code(&key)
                    .map(|c| (c.expires_at, Some(c.code))),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // A refusal settles the share whether or not the page is still
            // open; an answer only once the page draws it, so a page that is
            // closed or hidden meanwhile repeats it and shows it then.
            if result.as_ref().is_err_and(|e| !lost(e)) {
                cx.update(|cx| settle(cx, &slot, &key));
            }
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                if result.is_ok() {
                    section.unshown = Some((slot, key));
                }
                match result {
                    Ok((until, code)) => {
                        // A code also opens the profile for joining as long.
                        section.open_until(until.clone(), cx);
                        if let Some(code) = code {
                            section._code_expiry = section.expire(&until, cx);
                            section.code = Some((code, until));
                            section.copied = false;
                        }
                    }
                    Err(error) => section.note = Some(failure(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Clear a share's request ID once its outcome is known, only while it is
/// still this share's and not a newer one's.
fn settle(cx: &mut gpui::App, slot: &(String, Way), key: &str) {
    let ids = &mut cx.default_global::<Unanswered>().0;
    if ids.get(slot).is_some_and(|stored| stored == key) {
        ids.remove(slot);
    }
}

fn listed(machines: Result<Vec<ProfileMachine>, Error>) -> List {
    match machines {
        Ok(machines) => List::Shown(machines),
        Err(Error::BindingRequired | Error::BindingMismatch) => {
            List::Unavailable(super::secrets::CHANGED.into())
        }
        Err(_) => List::Unavailable("Couldn\u{2019}t read the profile\u{2019}s machines.".into()),
    }
}

/// Whether deadline `a` is later than `b`; one that can't be read is not.
fn later(a: &str, b: &str) -> bool {
    match (epoch_seconds(a), epoch_seconds(b)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

/// The service's deadlines, read as the roster validated them.
fn epoch_seconds(at: &str) -> Option<f64> {
    agent_interface_roster::views::epoch_seconds(at)
}

fn now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.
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
/// One that can't be read counts as lapsed.
fn lapsed(at: &str) -> bool {
    epoch_seconds(at).is_none_or(|at| at <= now())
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
        // Drawing the answer is what settles it.
        if let Some((slot, key)) = self.unshown.take() {
            settle(cx, &slot, &key);
        }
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
                            .child(crate::desktop::agent_groups::machine_display_name(
                                &machine.name,
                                &machine.id,
                            )),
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
                .child(button("machines-code", "Get a join code", Way::Code))
                .child(
                    ui::button("machines-refresh", "Refresh", ui::Button::Secondary)
                        .when(self.reading, |el| el.opacity(0.5))
                        .on_click(cx.listener(|section, _, _, cx| section.reload(cx))),
                ),
        );
        let live_code = self.code.as_ref().filter(|(_, until)| !lapsed(until));
        match (&self.code, live_code) {
            (_, Some((code, until))) => {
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
                            "Usable once, until {}. On the new machine, choose Settings › Profiles › Join a profile › Join with a code.",
                            clock(until)
                        )),
                )
            }
            (Some(_), None) => {
                body = body.child(
                    ui::info_card().child("That join code lapsed. Get a new one if you need it."),
                )
            }
            (None, None) => {}
        }
        match &self.window {
            Some(until) if lapsed(until) => {
                body = body.child(ui::info_card().child(
                    "The profile is no longer open for joining. Open it again if you need to.",
                ))
            }
            Some(until) => {
                body = body.child(ui::info_card().child(format!(
                    "Open for joining on this network until {}. On the new machine, choose Settings › Profiles › Join a profile, then approve its request in the sidebar once the numbers match.",
                    clock(until)
                )))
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
    fn a_repeated_answer_never_moves_the_window_earlier() {
        assert!(later("2026-11-10T12:15:00Z", "2026-11-10T12:00:00Z"));
        assert!(!later("2026-11-10T12:00:00Z", "2026-11-10T12:15:00Z"));
        assert!(!later("soon", "2026-11-10T12:00:00Z"));
        assert!(later("2026-11-10T12:00:00Z", "soon"));
    }

    #[test]
    fn a_code_past_its_deadline_has_lapsed() {
        assert!(lapsed("2020-01-01T00:00:00Z"));
        assert!(!lapsed("2999-01-01T00:00:00Z"));
        assert!(lapsed("soon"));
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
