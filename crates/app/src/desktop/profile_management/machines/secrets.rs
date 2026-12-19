//! The secrets one machine keeps for its agents' programs, opened from its
//! row: their names, whether each is set, and a masked field to add, replace
//! or remove one there. Nothing can be changed until Core has answered for
//! this very machine: one that doesn't read which machine is asked for would
//! change its own instead.

use super::super::secrets::{
    CHANGED,
    field::{Event, Masked, wipe},
};
use super::ui;
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    program_secrets::{Change, Failure, Secrets},
    secrets::is_name,
};
use gpui::{
    Context, Entity, EventEmitter, SharedString, Subscription, Window, div, prelude::*, px,
};

/// How wide a new secret's name field is.
const NAME_WIDTH: f32 = 200.;

/// Close was chosen.
pub(super) struct Closed;

enum Read {
    Loading,
    Unavailable(String),
    Shown(Secrets),
}

/// A value being typed, for the secret `name`, or for a new one whose name
/// is typed in `naming`.
struct Edit {
    name: Option<String>,
    naming: Option<Entity<NameField>>,
    /// Whether the secret had a value when Replace was chosen; otherwise one
    /// set since is not written over.
    replace: bool,
    value: Entity<Masked>,
    _events: Vec<Subscription>,
}

/// What to do with a secret.
enum Write {
    Set { value: String, replace: bool },
    Remove,
}

pub(super) struct Card {
    connection: Connection,
    pub(super) machine_id: String,
    machine: String,
    read: Read,
    edit: Option<Edit>,
    /// A secret whose removal waits to be confirmed.
    removing: Option<String>,
    busy: bool,
    /// What the last change came to, or what to do first.
    pub(super) note: Option<String>,
}
impl EventEmitter<Closed> for Card {}

impl Card {
    /// The secrets of the machine `machine_id`, shown as `machine`.
    pub(super) fn new(
        connection: Connection,
        machine_id: String,
        machine: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut card = Self {
            connection,
            machine_id,
            machine,
            read: Read::Loading,
            edit: None,
            removing: None,
            busy: false,
            note: None,
        };
        card.load(cx);
        card
    }

    /// Whether a change is sent and not answered.
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    /// Whether a value is being typed, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Whether putting the card away would drop a typed value or the answer
    /// to a change.
    pub(super) fn held(&self) -> bool {
        self.busy || self.editing()
    }

    /// Whether this is the machine the app's own service runs on.
    fn own(&self) -> bool {
        self.connection.identity().installation_id == self.machine_id
    }

    /// Read the secrets on an I/O worker. Asked for only while none are
    /// shown, so one read is under way at a time.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.read = Read::Loading;
        cx.notify();
        let (connection, machine_id) = (self.connection.clone(), self.machine_id.clone());
        let work = cx
            .background_executor()
            .spawn(async move { connection.program_secrets(&machine_id) });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |card, cx| {
                card.read = card.shown(read);
                cx.notify();
            });
        })
        .detach();
    }

    fn shown(&self, read: Result<Secrets, Failure>) -> Read {
        match read {
            Ok(secrets) => Read::Shown(secrets),
            Err(failure) => Read::Unavailable(unread(failure, self.own())),
        }
    }

    /// Type a value for `name`, or for a new secret when there is none.
    fn edit(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Read::Shown(secrets) = &self.read else {
            return;
        };
        if self.busy {
            return;
        }
        let replace = secrets
            .names
            .iter()
            .any(|held| name.as_ref() == Some(&held.name) && held.set);
        let naming = name
            .is_none()
            .then(|| cx.new(|cx| NameField::bare("", window, cx)));
        let value = cx.new(|cx| Masked::new(window, cx));
        let mut events = vec![cx.subscribe(&value, |card, _, event, cx| match event {
            Event::Save => card.save(cx),
            Event::Cancel => card.close(cx),
        })];
        if let Some(naming) = &naming {
            window.focus(&naming.read(cx).focus.clone(), cx);
            events.push(cx.subscribe(naming, |card, _, event, cx| match event {
                NameEvent::Save => card.save(cx),
                NameEvent::Cancel => card.close(cx),
                NameEvent::Changed(_) => {}
            }));
        }
        self.edit = Some(Edit {
            name,
            naming,
            replace,
            value,
            _events: events,
        });
        self.removing = None;
        self.note = None;
        cx.notify();
    }

    /// Close the field, wiping what was typed in it.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        self.note = None;
        cx.notify();
    }

    /// Send the typed value. The field closes as it goes, so nothing of the
    /// value stays here while Core answers.
    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(edit), Read::Shown(secrets)) = (&self.edit, &self.read) else {
            return;
        };
        let name = match (&edit.name, &edit.naming) {
            (Some(name), _) => name.clone(),
            (None, Some(naming)) => naming.read(cx).value().trim().to_owned(),
            (None, None) => return,
        };
        let wrong = if !is_name(&name) {
            Some(
                "A name is capital letters, digits and _, starting with a letter, such as API_KEY."
                    .into(),
            )
        } else if edit.name.is_none()
            && secrets
                .names
                .iter()
                .any(|held| held.name == name && held.set)
        {
            // Adding does not overwrite what is set: Replace does.
            Some(format!(
                "{name} is already set on this machine. Choose Replace on its row to change it."
            ))
        } else if !edit.value.read(cx).takes() {
            Some("A value is one line of text.".into())
        } else {
            None
        };
        if wrong.is_some() {
            self.note = wrong;
            cx.notify();
            return;
        }
        let replace = edit.replace;
        let value = edit.value.update(cx, |field, _| field.take());
        self.edit = None;
        self.send(name, Write::Set { value, replace }, cx);
    }

    /// Set or remove `name`, then read the secrets again: what they are now
    /// is never guessed.
    fn send(&mut self, name: String, what: Write, cx: &mut Context<Self>) {
        self.busy = true;
        self.removing = None;
        self.note = None;
        cx.notify();
        let (connection, machine_id) = (self.connection.clone(), self.machine_id.clone());
        let request = uuid::Uuid::now_v7().simple().to_string();
        let sent = name.clone();
        let work = cx.background_executor().spawn(async move {
            let changed = match what {
                Write::Set { value, replace } => {
                    let changed = connection.set_program_secret(
                        &machine_id,
                        &sent,
                        &value,
                        replace,
                        &request,
                    );
                    wipe(value);
                    changed
                }
                Write::Remove => connection.remove_program_secret(&machine_id, &sent, &request),
            };
            (changed, connection.program_secrets(&machine_id))
        });
        cx.spawn(async move |this, cx| {
            let (changed, read) = work.await;
            let _ = this.update(cx, |card, cx| {
                card.busy = false;
                card.note = Some(match changed {
                    Ok(change) => done(&change),
                    Err(failure) => undone(failure, &name, card.own()),
                });
                card.read = card.shown(read);
                cx.notify();
            });
        })
        .detach();
    }
}

/// What a change came to. A program gets its secrets as its agent starts.
fn done(change: &Change) -> String {
    let name = &change.name;
    let what = match (change.set, change.was_set) {
        (true, true) => format!("{name} was replaced."),
        (true, false) => format!("{name} was added."),
        (false, true) => format!("{name} was removed."),
        (false, false) => return format!("{name} had no value."),
    };
    format!("{what} Agents it is granted to follow when they next start.")
}

/// Why a machine's secrets can't be shown; `own` when it is the one the
/// app's service runs on.
fn unread(failure: Failure, own: bool) -> String {
    match failure {
        Failure::Forbidden => {
            "Only the profile\u{2019}s owner can see and change a machine\u{2019}s secrets.".into()
        }
        Failure::NotMember => "This machine is no longer one of the profile\u{2019}s.".into(),
        Failure::Offline => {
            "This machine is offline, so its secrets can\u{2019}t be shown or changed.".into()
        }
        Failure::PeerTooOld => {
            "This machine\u{2019}s Agent Interface Core is too old to share its secrets. Update it there."
                .into()
        }
        Failure::Unreachable => {
            "This machine can\u{2019}t be reached, so its secrets can\u{2019}t be shown or changed."
                .into()
        }
        Failure::Unsupported if !own => {
            "Update Agent Interface Core on the profile\u{2019}s home machine to see this machine\u{2019}s secrets from here."
                .into()
        }
        Failure::Unsupported | Failure::OtherMachine => {
            "This computer\u{2019}s Agent Interface Core is too old to show one machine\u{2019}s secrets. Update it here."
                .into()
        }
        Failure::Refused(message) => message,
        Failure::NotSent(failure) => unread(*failure, own),
        Failure::Connection(Error::BindingRequired | Error::BindingMismatch) => CHANGED.into(),
        Failure::Unconfirmed | Failure::AlreadySet | Failure::Connection(_) => {
            "Couldn\u{2019}t read this machine\u{2019}s secrets.".into()
        }
    }
}

/// Why the secret `name` may not have changed.
fn undone(failure: Failure, name: &str, own: bool) -> String {
    match failure {
        // No answer, or none that could be read, says nothing of the change.
        Failure::Unconfirmed
        | Failure::Connection(Error::Unavailable | Error::Invalid | Error::Refused(500..=599)) => {
            format!(
                "The change to {name} wasn\u{2019}t confirmed and may have been made. Check it here before trying again."
            )
        }
        Failure::AlreadySet => format!(
            "{name} was set on this machine in the meantime, so it wasn\u{2019}t changed. Choose Replace on its row to change it."
        ),
        Failure::NotSent(failure) => {
            format!("{name} wasn\u{2019}t changed. {}", unread(*failure, own))
        }
        Failure::OtherMachine => format!(
            "Agent Interface Core answered for another machine, so {name} may have changed there instead."
        ),
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core did not make the change (HTTP {status}).")
        }
        failure => unread(failure, own),
    }
}

impl Render for Card {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let row = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s14))
                .py(px(t.space.s8))
        };
        let ruled = || row().border_t(px(t.size.hairline)).border_color(c.line);
        let mut card = ui::group_card().child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_color(c.text)
                        .child(format!("Secrets on {}", self.machine)),
                )
                .when(!self.busy, |el| {
                    el.child(
                        ui::text_action("machine-secrets-close", "Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                }),
        );
        card = card.child(row().child(meta(
            "Kept on this machine only, for the agents there that Access grants them to. Values are never shown.".into(),
        )));
        let field = |edit: &Edit, cx: &mut Context<Self>| {
            row()
                .children(edit.naming.as_ref().map(|naming| {
                    div().w(px(NAME_WIDTH)).child(
                        ui::setup_field(naming.read(cx).focus.is_focused(window))
                            .child(naming.clone()),
                    )
                }))
                .child(div().flex_1().min_w(px(200.)).child(edit.value.clone()))
                .child(
                    ui::button("machine-secret-save", "Save", ui::Button::Primary)
                        .on_click(cx.listener(|card, _, _, cx| card.save(cx))),
                )
                .child(
                    ui::button("machine-secret-cancel", "Cancel", ui::Button::Secondary)
                        .on_click(cx.listener(|card, _, _, cx| card.close(cx))),
                )
        };
        match &self.read {
            Read::Loading => card = card.child(ruled().child(meta("Reading its secrets…".into()))),
            Read::Unavailable(why) => {
                card = card.child(
                    ruled()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(200.))
                                .child(meta(why.clone().into())),
                        )
                        .child(
                            ui::text_action("machine-secrets-read-again", "Read again")
                                .on_click(cx.listener(|card, _, _, cx| card.load(cx))),
                        ),
                );
            }
            Read::Shown(secrets) => {
                if secrets.names.is_empty() {
                    card = card.child(ruled().child(meta("None.".into())));
                }
                for (index, secret) in secrets.names.iter().enumerate() {
                    let name = secret.name.clone();
                    let line = ruled().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(ui::mono(secret.name.clone())),
                    );
                    card = card.child(if self.removing.as_ref() == Some(&name) {
                        line.child(meta(format!("Remove {name}?").into()))
                            .child(
                                ui::button(
                                    "machine-secret-remove-confirm",
                                    "Remove",
                                    ui::Button::Danger,
                                )
                                .on_click(cx.listener(
                                    move |card, _, _, cx| {
                                        card.send(name.clone(), Write::Remove, cx)
                                    },
                                )),
                            )
                            .child(
                                ui::button(
                                    "machine-secret-remove-cancel",
                                    "Cancel",
                                    ui::Button::Secondary,
                                )
                                .on_click(cx.listener(
                                    |card, _, _, cx| {
                                        card.removing = None;
                                        cx.notify();
                                    },
                                )),
                            )
                    } else {
                        let removed = name.clone();
                        line.child(meta(if secret.set { "Set" } else { "Not set" }.into()))
                            .when(!self.held(), |el| {
                                el.child(
                                    ui::text_action(
                                        format!("machine-secret-set-{index}"),
                                        if secret.set { "Replace" } else { "Set" },
                                    )
                                    .on_click(cx.listener(
                                        move |card, _, window, cx| {
                                            card.edit(Some(name.clone()), window, cx)
                                        },
                                    )),
                                )
                                .when(secret.set, |el| {
                                    el.child(
                                        ui::text_action(
                                            format!("machine-secret-remove-{index}"),
                                            "Remove",
                                        )
                                        .on_click(
                                            cx.listener(move |card, _, _, cx| {
                                                card.removing = Some(removed.clone());
                                                card.note = None;
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                            })
                    });
                    if let Some(edit) = self
                        .edit
                        .as_ref()
                        .filter(|edit| edit.name.as_ref() == Some(&secret.name))
                    {
                        card = card.child(field(edit, cx));
                    }
                }
                if !secrets.grants_read {
                    card = card.child(row().child(meta(
                        "Couldn\u{2019}t read all that agents are granted, so a secret they need that was never set here may be missing from this list.".into(),
                    )));
                }
                match &self.edit {
                    Some(edit) if edit.name.is_none() => card = card.child(field(edit, cx)),
                    None if !self.busy => {
                        card = card.child(row().child(
                            ui::text_action("machine-secret-add", "Add a secret").on_click(
                                cx.listener(|card, _, window, cx| card.edit(None, window, cx)),
                            ),
                        ))
                    }
                    _ => {}
                }
            }
        }
        if self.busy {
            card = card.child(ruled().child(meta("Sending…".into())));
        }
        if let Some(note) = &self.note {
            card =
                card.child(ruled().child(meta(note.clone().into()).text_color(c.attention_text)));
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeCore, FakeReply};
    use serde_json::json;

    const HELD: &str = include_str!(
        "../../../../../roster/src/profiles/program_secrets/fixtures/program-secrets.json"
    );
    const ADDED: &str = include_str!(
        "../../../../../roster/src/profiles/program_secrets/fixtures/program-secret-changed.json"
    );
    const UNKNOWN: &str = include_str!(
        "../../../../../roster/src/profiles/program_secrets/fixtures/error-program-secrets-outcome-unknown.json"
    );
    const LIST: &str = "/api/program-secrets?machine=machine-2";
    const KEY: &str = "/api/program-secrets/API_KEY?machine=machine-2";

    fn open<'a>(
        server: &FakeCore,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Card>, &'a mut gpui::VisualTestContext) {
        let connection = server.connection();
        let (card, cx) = cx
            .add_window_view(|_, cx| Card::new(connection, "machine-2".into(), "tower".into(), cx));
        cx.run_until_parked();
        cx.refresh().unwrap();
        (card, cx)
    }

    #[gpui::test]
    fn a_secret_is_added_on_the_machine_shown_and_never_over_one_that_is_set(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = FakeCore::start("machine-secrets");
        // On opening, and again before it is sent.
        for _ in 0..2 {
            server.enqueue(
                "GET",
                LIST,
                FakeReply::ok(json!({"machine_id": "machine-2", "secrets": []})),
            );
        }
        server.route("GET", LIST, FakeReply::raw(200, HELD));
        server.route("PUT", KEY, FakeReply::raw(200, ADDED));
        let (card, cx) = open(&server, cx);
        let puts = || {
            let mut sent = server.requests();
            sent.retain(|request| request.method == "PUT");
            sent
        };
        let add = |cx: &mut gpui::VisualTestContext| {
            card.update_in(cx, |card, window, cx| {
                card.edit(None, window, cx);
                let edit = card.edit.as_ref().unwrap();
                let naming = edit.naming.clone().unwrap();
                naming.update(cx, |field, cx| field.set_value("API_KEY", cx));
                window.focus(&edit.value.read(cx).focus.clone(), cx);
            });
            cx.run_until_parked();
            cx.refresh().unwrap();
            cx.simulate_input("key-123");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            cx.refresh().unwrap();
        };

        add(cx);
        assert_eq!(puts().len(), 1);
        assert_eq!(puts()[0].path, KEY);
        assert_eq!(puts()[0].json(), json!({"value": "key-123"}));
        card.read_with(cx, |card, _| {
            assert!(!card.held());
            assert!(matches!(&card.read, Read::Shown(secrets) if secrets.names.len() == 2));
            assert!(card.note.as_deref().unwrap().contains("was added"));
        });

        // Set now: adding it again sends nothing and keeps what was typed.
        add(cx);
        assert_eq!(puts().len(), 1);
        card.read_with(cx, |card, _| {
            assert!(card.editing());
            assert!(card.note.as_deref().unwrap().contains("already set"));
        });
    }

    #[gpui::test]
    fn a_secret_set_elsewhere_since_is_not_written_over(cx: &mut gpui::TestAppContext) {
        let server = FakeCore::start("machine-secrets-since");
        server.enqueue(
            "GET",
            LIST,
            FakeReply::ok(json!({"machine_id": "machine-2", "secrets": []})),
        );
        server.route("GET", LIST, FakeReply::raw(200, HELD));
        let (card, cx) = open(&server, cx);
        let add = Write::Set {
            value: "key-123".into(),
            replace: false,
        };
        card.update(cx, |card, cx| card.send("API_KEY".into(), add, cx));
        cx.run_until_parked();
        assert!(server.requests().iter().all(|sent| sent.method != "PUT"));
        card.read_with(cx, |card, _| {
            assert!(card.note.as_deref().unwrap().contains("in the meantime"));
        });
    }

    #[gpui::test]
    fn a_long_name_pasted_is_sent_whole_or_not_at_all(cx: &mut gpui::TestAppContext) {
        let server = FakeCore::start("machine-secrets-long");
        let (prefix, long) = ("A".repeat(80), "A".repeat(1200));
        let invalid = format!("{long}!");
        server.route(
            "GET",
            LIST,
            FakeReply::ok(json!({"machine_id": "machine-2", "secrets": [
                {"name": prefix, "set": false, "machine_id": "machine-2"}
            ]})),
        );
        let path = format!("/api/program-secrets/{long}?machine=machine-2");
        server.route(
            "PUT",
            &path,
            FakeReply::ok(json!({
                "machine_id": "machine-2", "name": long, "set": true, "was_set": false
            })),
        );
        let (card, cx) = open(&server, cx);
        for name in [long, invalid.clone()] {
            card.update_in(cx, |card, window, cx| card.edit(None, window, cx));
            cx.run_until_parked();
            cx.refresh().unwrap();
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(name));
            cx.simulate_keystrokes("secondary-v");
            card.update_in(cx, |card, window, cx| {
                let value = &card.edit.as_ref().unwrap().value;
                window.focus(&value.read(cx).focus.clone(), cx);
            });
            cx.run_until_parked();
            cx.refresh().unwrap();
            cx.simulate_input("key-123");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        }
        let mut puts = server.requests();
        puts.retain(|sent| sent.method == "PUT");
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0].path, path);
        card.read_with(cx, |card, cx| {
            assert!(card.editing());
            assert!(card.note.as_deref().unwrap().contains("A name is"));
            assert_eq!(
                card.edit
                    .as_ref()
                    .unwrap()
                    .naming
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .value(),
                invalid.as_str()
            );
        });
    }

    #[gpui::test]
    fn nothing_can_be_changed_until_core_answers_for_this_machine(cx: &mut gpui::TestAppContext) {
        // An older Core ignores the machine asked for and answers for its own.
        let server = FakeCore::start("machine-secrets-old");
        server.route(
            "GET",
            LIST,
            FakeReply::ok(json!({"secrets": [{"name": "API_KEY", "set": true}]})),
        );
        let (card, cx) = open(&server, cx);
        card.update_in(cx, |card, window, cx| {
            assert!(matches!(&card.read, Read::Unavailable(why) if why.contains("too old")));
            card.edit(None, window, cx);
            assert!(!card.editing());
        });
    }

    #[gpui::test]
    fn a_change_not_confirmed_says_so_and_the_secrets_are_read_again(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = FakeCore::start("machine-secrets-unknown");
        server.route("GET", LIST, FakeReply::raw(200, HELD));
        server.route("DELETE", KEY, FakeReply::raw(504, UNKNOWN));
        let (card, cx) = open(&server, cx);
        let before = server.request_cursor();
        card.update(cx, |card, cx| {
            card.send("API_KEY".into(), Write::Remove, cx)
        });
        cx.run_until_parked();
        let mut sent = server.requests().split_off(before);
        sent.retain(|request| request.path.starts_with("/api/program-secrets"));
        let sent: Vec<_> = sent
            .iter()
            .map(|request| (request.method.as_str(), request.path.as_str()))
            .collect();
        // Read before the change is sent, and again after it.
        assert_eq!(sent, [("GET", LIST), ("DELETE", KEY), ("GET", LIST)]);
        card.read_with(cx, |card, _| {
            assert!(card.note.as_deref().unwrap().contains("may have been made"));
            assert!(matches!(card.read, Read::Shown(_)));
        });
    }
}
