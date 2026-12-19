//! The secrets of a profile on the Rust service, such as `GITHUB_TOKEN`: their
//! names, whether each is set, and a masked field to add, replace or remove
//! one. A value is never shown, logged or saved. What was typed is
//! overwritten when the field closes, and the worker's copy right after its
//! request; the request body that carries it to the service is freed, not
//! overwritten.

use super::ui;
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::{
    StreamCancel,
    profiles::{
        AddError, Connection, Error, Profile,
        secrets::{self as service, Change, Secret},
    },
};
use field::{Event, Masked, wipe};
use futures::StreamExt;
use gpui::{Context, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use std::time::Duration;

pub(in crate::desktop) mod field;

/// What a refusal because the profile's service changed says: the service
/// answered, but no longer as the profile this page opened.
pub(super) const CHANGED: &str =
    "This profile's service changed. Go back and open the profile again.";
const UNREACHABLE: &str = "The profile can't be reached, so its secrets can't be shown.";

/// How wide a new secret's name field is.
const NAME_WIDTH: f32 = 200.;
/// The longest name a secret's name field takes. A longer paste empties the field: a name
/// cut short is another secret's.
pub(in crate::desktop) const NAME_LIMIT: usize = 1024;

#[derive(Debug, PartialEq)]
enum List {
    Loading,
    /// Why there is no list, to show.
    Unavailable(String),
    Shown(Vec<Secret>),
}

/// A value being typed, for the secret `name`, or for a new secret whose
/// name is typed in `naming`.
struct Edit {
    name: Option<String>,
    naming: Option<Entity<NameField>>,
    value: Entity<Masked>,
    _events: Vec<Subscription>,
}

pub(super) struct Section {
    connection: Option<Connection>,
    list: List,
    edit: Option<Edit>,
    /// A secret whose removal waits to be confirmed.
    removing: Option<String>,
    busy: bool,
    /// What the last change came to, or the service's reason for refusing it.
    note: Option<String>,
    /// The last change was made, and waits for the service to start again.
    applied: bool,
    /// Why the list couldn't be read again after the last change.
    refresh: Option<String>,
    /// How many reads of the list after opening have started, so that an
    /// older one never replaces a newer.
    reads: u64,
    /// A refresh was asked for while a change was being sent, whose own read
    /// may be older than what asked: refresh once it is answered.
    again: bool,
    /// Whether to follow GitHub's changes once connected, and the worker
    /// that does.
    follows: bool,
    following: Option<Following>,
}

/// The worker that follows `github.identity.changed` while the list lives.
/// Core's gate reports a missing credential on its secret, and who agents
/// act as is changed in Access, which this list would otherwise not see.
struct Following {
    live: StreamCancel,
    _changes: Task<()>,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.live.stop();
    }
}

impl Following {
    fn start(connection: Connection, cx: &mut Context<Section>) -> Self {
        let live = StreamCancel::new();
        let (sender, mut changes) = futures::channel::mpsc::unbounded();
        let following = live.clone();
        let started = std::thread::Builder::new()
            .name("github identity stream".into())
            .spawn(move || {
                while following.is_live() {
                    let ended =
                        connection.watch_github_identity_with_cancel(&following, &mut |_| {
                            let _ = sender.unbounded_send(());
                        });
                    if ended == Err(Error::Unsupported) {
                        break;
                    }
                    if following.is_live() {
                        std::thread::park_timeout(Duration::from_secs(2));
                    }
                }
            });
        if let Err(error) = started {
            tracing::debug!(event = "github_identity_stream", %error, "GitHub identity stream did not start");
        }
        let task = cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                if this.update(cx, |section, cx| section.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            live,
            _changes: task,
        }
    }
}

impl Section {
    /// Read the list again whenever who agents act as on GitHub changes.
    pub(super) fn following_github(mut self) -> Self {
        self.follows = true;
        self
    }

    /// Connect to the profile and read its secrets on an I/O worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        super::connect_and_load(
            profile,
            |connection| connection.secrets(),
            |section, read, cx| match read {
                Ok((connection, list)) => {
                    section.list = listed(list);
                    if section.follows {
                        section.following = Some(Following::start(connection.clone(), cx));
                    }
                    section.connection = Some(connection);
                    // Asked for while opening: the first list may be older.
                    if std::mem::take(&mut section.again) {
                        section.refresh(cx);
                    }
                }
                Err(error) => {
                    section.list = List::Unavailable(super::unconnected(error, UNREACHABLE));
                }
            },
            cx,
        );
        Self {
            connection: None,
            list: List::Loading,
            edit: None,
            removing: None,
            busy: false,
            note: None,
            applied: false,
            refresh: None,
            reads: 0,
            again: false,
            follows: false,
            following: None,
        }
    }

    /// Read the list again, as after who agents act as on GitHub changed,
    /// unless a change is under way, which reads it again itself.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            // Still opening: refresh once it has.
            self.again = self.list == List::Loading;
            return;
        };
        if self.busy {
            self.again = true;
            return;
        }
        self.reads += 1;
        let read = self.reads;
        let work = cx
            .background_executor()
            .spawn(async move { connection.secrets() });
        cx.spawn(async move |this, cx| {
            let list = work.await;
            let _ = this.update(cx, |section, cx| {
                // A change sent meanwhile reads the list after itself.
                if section.busy || read != section.reads {
                    return;
                }
                match list {
                    Ok(secrets) => {
                        section.list = List::Shown(secrets);
                        section.refresh = None;
                    }
                    Err(error) => section.refresh = Some(unread(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Type a value for `name`, or for a new secret when there is none.
    pub(super) fn edit(
        &mut self,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let naming = name
            .is_none()
            .then(|| cx.new(|cx| NameField::bare("", window, cx).with_limit(NAME_LIMIT)));
        let value = cx.new(|cx| Masked::new(window, cx));
        let mut events =
            vec![cx.subscribe_in(
                &value,
                window,
                |section, _, event, window, cx| match event {
                    Event::Save => section.save(window, cx),
                    Event::Cancel => section.close(cx),
                },
            )];
        if let Some(naming) = &naming {
            window.focus(&naming.read(cx).focus.clone(), cx);
            events.push(cx.subscribe_in(
                naming,
                window,
                |section, _, event, window, cx| match event {
                    NameEvent::Save => section.save(window, cx),
                    NameEvent::Cancel => section.close(cx),
                    NameEvent::Changed(_) => {}
                },
            ));
        }
        self.edit = Some(Edit {
            name,
            naming,
            value,
            _events: events,
        });
        self.removing = None;
        self.note = None;
        self.applied = false;
        self.refresh = None;
        cx.notify();
    }

    /// A value field is open, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Whether something sent from here is not answered.
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    /// Close the field, wiping what was typed in it.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        cx.notify();
    }

    /// Send the typed value. The field closes as it goes, so nothing of the
    /// value stays here while the service answers.
    fn save(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit else {
            return;
        };
        let name = match (&edit.name, &edit.naming) {
            (Some(name), _) => name.clone(),
            (None, Some(naming)) => naming.read(cx).value().trim().to_owned(),
            (None, None) => return,
        };
        if !service::is_name(&name) {
            self.note = Some(
                "A name is capital letters, digits and _, starting with a letter, such as GITHUB_TOKEN."
                    .into(),
            );
            cx.notify();
            return;
        }
        if !edit.value.read(cx).takes() {
            self.note = Some("A value is one line of text.".into());
            cx.notify();
            return;
        }
        let value = edit.value.update(cx, |field, _| field.take());
        self.edit = None;
        self.send(name, Some(value), cx);
    }

    /// Set `name` to `value`, or remove it when there is no value, then read
    /// the list again.
    pub(super) fn send(&mut self, name: String, value: Option<String>, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            if let Some(value) = value {
                wipe(value);
            }
            return;
        };
        self.busy = true;
        self.reads += 1;
        self.removing = None;
        self.note = None;
        self.applied = false;
        self.refresh = None;
        let request = uuid::Uuid::now_v7().simple().to_string();
        let work = cx.background_executor().spawn(async move {
            let changed = match value {
                Some(value) => {
                    let changed = connection.set_secret(&name, &value, &request);
                    wipe(value);
                    changed
                }
                None => connection.remove_secret(&name, &request),
            };
            (changed, connection.secrets())
        });
        cx.spawn(async move |this, cx| {
            let (changed, list) = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                let shown = std::mem::replace(&mut section.list, List::Loading);
                (section.list, section.refresh) = completed(shown, &changed, list);
                section.applied = changed.is_ok();
                section.note = Some(outcome(changed));
                if std::mem::take(&mut section.again) {
                    section.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn listed(list: Result<Vec<Secret>, AddError>) -> List {
    match list {
        Ok(secrets) => List::Shown(secrets),
        Err(error) => List::Unavailable(unread(error)),
    }
}

/// Why the list wasn't read: the service's own reason for refusing it, or
/// a sentence of the app's when it couldn't be reached or understood.
fn unread(error: AddError) -> String {
    match error {
        AddError::Refused(message) => message,
        AddError::NeedsPro(feature) => feature.needs_pro().into(),
        AddError::Connection(Error::BindingRequired | Error::BindingMismatch) => CHANGED.into(),
        AddError::Connection(_) => "Couldn't read the profile's secrets.".into(),
    }
}

/// The list after a change, and why it couldn't be read again, if it
/// couldn't. The change's own reply says what became of its secret, so a
/// failed read keeps the rows shown, with that one updated from the reply.
fn completed(
    shown: List,
    changed: &Result<Change, AddError>,
    refreshed: Result<Vec<Secret>, AddError>,
) -> (List, Option<String>) {
    let error = match refreshed {
        Ok(secrets) => return (List::Shown(secrets), None),
        Err(error) => unread(error),
    };
    let List::Shown(mut rows) = shown else {
        return (shown, Some(error));
    };
    if let Ok(change) = changed {
        // The reply says nothing of a problem, and the change may have
        // ended it, so none is shown until a read says so.
        match rows.iter_mut().find(|row| row.name == change.name) {
            Some(row) => {
                row.set = change.set;
                row.problem = None;
            }
            None => rows.push(Secret {
                name: change.name.clone(),
                set: change.set,
                problem: None,
            }),
        }
    }
    (List::Shown(rows), Some(error))
}

/// What a change came to, or the service's own reason for refusing it.
fn outcome(changed: Result<Change, AddError>) -> String {
    match changed {
        Ok(Change { name, set, was_set }) => match (set, was_set) {
            (true, true) => format!("{name} was replaced."),
            (true, false) => format!("{name} was added."),
            (false, true) => format!("{name} was removed."),
            (false, false) => format!("{name} had no value."),
        },
        Err(AddError::Refused(message)) => message,
        Err(AddError::NeedsPro(feature)) => feature.needs_pro().into(),
        Err(AddError::Connection(Error::Refused(status))) => {
            format!("The service refused it ({status}).")
        }
        Err(AddError::Connection(Error::Invalid)) => {
            "That value is too long, or the service's answer couldn't be read.".into()
        }
        Err(AddError::Connection(Error::BindingRequired | Error::BindingMismatch)) => {
            CHANGED.into()
        }
        Err(AddError::Connection(_)) => "Couldn't reach the profile's service.".into(),
    }
}

/// What a change needs to take effect on macOS: the paragraph, and the
/// commands it names, each shown with Copy.
const MACOS_RESTART: (&str, &[&str]) = (
    "The change takes effect when the service next starts. If Agent Interface Core runs as an installed login service, run \"agent-interface service restart\": running agents keep running. If you started it with \"agent-interface up --detach\", run \"agent-interface down\", then \"agent-interface up --detach\": running agents keep running.",
    &[
        "agent-interface service restart",
        "agent-interface down",
        "agent-interface up --detach",
    ],
);
/// The same on every other system, where only a stop and a start apply.
const OTHER_RESTART: (&str, &[&str]) = (
    "The change takes effect when the service next starts. If you started Agent Interface Core with \"agent-interface up --detach\", run \"agent-interface down\", then \"agent-interface up --detach\": running agents keep running. If Agent Interface Core runs as an installed login service, those commands do not apply, and restarting it may stop the running agents on this machine.",
    &["agent-interface down", "agent-interface up --detach"],
);
/// The notice this build shows. Both are compiled in, so tests read both.
const RESTART: (&str, &[&str]) = if cfg!(target_os = "macos") {
    MACOS_RESTART
} else {
    OTHER_RESTART
};

/// A secret takes effect when the service next starts. The app runs nothing:
/// it shows the commands, each with Copy.
fn restart_notice() -> gpui::Div {
    let t = tokens();
    let (paragraph, commands) = RESTART;
    let mut notice = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .child(ui::group_note(paragraph));
    for (index, command) in commands.iter().copied().enumerate() {
        notice = notice.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::mono(command))
                .child(
                    ui::text_action(
                        SharedString::from(format!("secret-restart-{index}")),
                        "Copy",
                    )
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.into()))
                    }),
                ),
        );
    }
    notice
}

/// Why what reads a secret cannot use it, in Core's words, under its
/// row.
fn problem_line(message: &str) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .px(px(t.space.s14))
            .pb(px(t.space.s8))
            .text_color(c.attention_text),
        &t.text.meta,
    )
    .child(ui::icon("triangle-alert", t.size.icon - 1.0, c.attention_text).mt(px(t.space.s4)))
    .child(div().flex_1().min_w_0().child(message.to_owned()))
}

impl Render for Section {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            // One set for the profile, which its home machine keeps.
            .child(ui::group_title(
                "Secrets",
                "One set for the profile, kept on its home machine only. Values are never shown.",
            ));
        let rows = match &self.list {
            List::Loading => return body.child(ui::group_note("Reading secrets…")),
            List::Unavailable(why) => return body.child(ui::group_note(why.clone())),
            List::Shown(rows) => rows,
        };
        let editing = self.edit.as_ref().map(|edit| edit.name.clone());
        let value_row = |edit: &Edit, cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s14))
                .py(px(t.space.s8))
                .children(edit.naming.as_ref().map(|naming| {
                    div().w(px(NAME_WIDTH)).child(
                        ui::setup_field(naming.read(cx).focus.is_focused(window))
                            .child(naming.clone()),
                    )
                }))
                .child(div().flex_1().min_w_0().child(edit.value.clone()))
                .child(
                    ui::button("secret-save", "Save", ui::Button::Primary)
                        .on_click(cx.listener(|section, _, window, cx| section.save(window, cx))),
                )
                .child(
                    ui::button("secret-cancel", "Cancel", ui::Button::Secondary)
                        .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                )
        };
        let mut card = ui::group_card();
        for (index, secret) in rows.iter().enumerate() {
            let name = secret.name.clone();
            let confirming = self.removing.as_deref() == Some(name.as_str());
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row))
                .px(px(t.space.s14))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(t.font.mono.clone())
                        .text_color(c.text)
                        .child(name.clone()),
                );
            if confirming {
                let removed = name.clone();
                row =
                    row.child(meta(format!("Remove {name}?").into()))
                        .child(
                            ui::button("secret-remove-confirm", "Remove", ui::Button::Danger)
                                .on_click(cx.listener(move |section, _, _, cx| {
                                    section.send(removed.clone(), None, cx)
                                })),
                        )
                        .child(
                            ui::button("secret-remove-cancel", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|section, _, _, cx| {
                                    section.removing = None;
                                    cx.notify();
                                })),
                        );
            } else {
                let edited = name.clone();
                row = row
                    .child(meta(if secret.set { "Set" } else { "Not set" }.into()))
                    .when(!self.busy, |row| {
                        row.child(
                            ui::button(
                                SharedString::from(format!("secret-set-{name}")),
                                if secret.set { "Replace" } else { "Set" },
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(
                                move |section, _, window, cx| {
                                    section.edit(Some(edited.clone()), window, cx)
                                },
                            )),
                        )
                    })
                    .when(!self.busy && secret.set, |row| {
                        let removing = name.clone();
                        row.child(
                            ui::button(
                                SharedString::from(format!("secret-remove-{name}")),
                                "Remove",
                                ui::Button::Danger,
                            )
                            .on_click(cx.listener(
                                move |section, _, _, cx| {
                                    section.edit = None;
                                    section.removing = Some(removing.clone());
                                    cx.notify();
                                },
                            )),
                        )
                    });
            }
            card = card.child(
                div()
                    .when(index > 0, |el| {
                        el.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(row)
                    .children(
                        secret
                            .problem
                            .as_ref()
                            .map(|problem| problem_line(&problem.message)),
                    )
                    .when(editing.as_ref() == Some(&Some(name.clone())), |el| {
                        el.children(self.edit.as_ref().map(|edit| value_row(edit, cx)))
                    }),
            );
        }
        if editing == Some(None) {
            card = card.child(
                div()
                    .when(!rows.is_empty(), |el| {
                        el.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .children(self.edit.as_ref().map(|edit| value_row(edit, cx))),
            );
        }
        if !rows.is_empty() || editing == Some(None) {
            body = body.child(card);
        }
        if let Some(note) = &self.note {
            body = body.child(ui::group_note(note.clone()));
        }
        if self.applied {
            body = body.child(restart_notice());
        }
        if let Some(refresh) = &self.refresh {
            body = body.child(ui::group_note(refresh.clone()));
        }
        if self.busy {
            body = body.child(ui::group_note("Sending…"));
        } else if editing.is_none() {
            body =
                body.child(div().flex().child(
                    ui::button("secret-new", "Add secret", ui::Button::Secondary).on_click(
                        cx.listener(|section, _, window, cx| section.edit(None, window, cx)),
                    ),
                ));
        }
        body
    }
}

#[cfg(test)]
mod tests;
