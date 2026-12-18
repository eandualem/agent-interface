//! One machine's own settings, opened from its row: the folders its launches
//! look for commands in, the folders its agents may write outside their
//! workspaces, and where its new terminals start. Each change replaces all
//! of them at the revision they were read at.

use super::{Section, ui};
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Error,
    machine_settings::{Change, Checked, Failure, Reason, Settings, Unread, Validation},
};
use gpui::{Context, Div, Entity, SharedString, Subscription, Window, div, prelude::*, px};

/// The longest path a field takes; a longer paste empties it rather than
/// being cut to another folder.
const PATH_LIMIT: usize = 1024;

/// The machine whose settings are open.
pub(super) struct Open {
    machine_id: String,
    name: String,
    read: Read,
    editing: Option<Editing>,
    busy: bool,
    note: Option<String>,
}

enum Read {
    Loading,
    Unavailable(String),
    Shown(Settings),
}

/// Which of a machine's settings a field or a row is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Toolchain,
    Writable,
    Shell,
}

impl What {
    fn key(self) -> &'static str {
        match self {
            Self::Toolchain => "toolchain",
            Self::Writable => "writable",
            Self::Shell => "shell",
        }
    }
}

/// A folder being typed.
struct Editing {
    what: What,
    field: Entity<NameField>,
    _events: Subscription,
}

impl Section {
    /// Open the settings of the machine `machine_id`, shown as `name`, and
    /// read them on an I/O worker.
    pub(super) fn open_settings(
        &mut self,
        machine_id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.settings.as_ref().is_some_and(|open| open.busy) {
            return;
        }
        self.settings = Some(Open {
            machine_id: machine_id.clone(),
            name,
            read: Read::Loading,
            editing: None,
            busy: false,
            note: None,
        });
        cx.notify();
        let work = cx.background_executor().spawn({
            let machine_id = machine_id.clone();
            async move { connection.machine_settings(&machine_id) }
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |section, cx| {
                // Another machine's settings may have been opened since.
                if let Some(open) = &mut section.settings
                    && open.machine_id == machine_id
                {
                    open.read = match read {
                        Ok(settings) => Read::Shown(settings),
                        Err(error) => Read::Unavailable(unread(error)),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether a folder field is open, so Escape is its own.
    pub(in crate::desktop::profile_management) fn editing(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|open| open.editing.is_some())
    }

    /// Close the open folder field, unless what it sent is under way.
    pub(in crate::desktop::profile_management) fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.settings
            && !open.busy
        {
            open.editing = None;
            open.note = None;
            cx.notify();
        }
    }

    /// Put the machine's settings away, unless a change is under way.
    fn shut_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.as_ref().is_some_and(|open| !open.busy) {
            self.settings = None;
            cx.notify();
        }
    }

    /// Open a field for a folder of `what`, holding `current`.
    fn edit_setting(
        &mut self,
        what: What,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.settings else {
            return;
        };
        if open.busy {
            return;
        }
        let field = cx.new(|cx| {
            NameField::bare(current, window, cx)
                .without_cancel_on_blur()
                .with_limit(PATH_LIMIT)
        });
        window.focus(&field.read(cx).focus.clone(), cx);
        let events = cx.subscribe_in(&field, window, |section, _, event, _, cx| match event {
            NameEvent::Save => section.submit_setting(cx),
            NameEvent::Cancel => section.close(cx),
            NameEvent::Changed(_) => {}
        });
        open.editing = Some(Editing {
            what,
            field,
            _events: events,
        });
        open.note = None;
        cx.notify();
    }

    /// Send the folder the field holds. An empty field, which an oversized
    /// paste also leaves, sends nothing.
    fn submit_setting(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.settings else {
            return;
        };
        let (Some(editing), Read::Shown(settings)) = (&open.editing, &open.read) else {
            return;
        };
        // An input method's unfinished text is not yet the folder.
        if editing.field.read(cx).composing() {
            return;
        }
        let typed = editing.field.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            open.note = Some("Type a full folder path.".into());
            cx.notify();
            return;
        }
        let mut change = settings.change();
        let listed = match editing.what {
            What::Toolchain => &mut change.toolchains.custom,
            What::Writable => &mut change.writable_dirs,
            What::Shell => {
                change.shell_directory = Some(typed.clone());
                return self.send_settings(change, Some(typed), cx);
            }
        };
        if listed.contains(&typed) {
            open.note = Some("That folder is already listed.".into());
            cx.notify();
            return;
        }
        listed.push(typed.clone());
        self.send_settings(change, Some(typed), cx);
    }

    /// Take the folder at `index` of `what` off its list; for where new
    /// terminals start, let Core pick again.
    fn remove_setting(&mut self, what: What, index: usize, cx: &mut Context<Self>) {
        let Some(Open {
            read: Read::Shown(settings),
            ..
        }) = &self.settings
        else {
            return;
        };
        let mut change = settings.change();
        let listed = match what {
            What::Toolchain => &mut change.toolchains.custom,
            What::Writable => &mut change.writable_dirs,
            What::Shell => {
                change.shell_directory = None;
                return self.send_settings(change, None, cx);
            }
        };
        if index >= listed.len() {
            return;
        }
        listed.remove(index);
        self.send_settings(change, None, cx);
    }

    /// Replace the open machine's settings with `change`, and show what Core
    /// holds after. `typed` is the field's text the change was made from.
    fn send_settings(&mut self, change: Change, typed: Option<String>, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let Some(open) = self.settings.as_mut().filter(|open| !open.busy) else {
            return;
        };
        open.busy = true;
        open.note = None;
        let machine_id = open.machine_id.clone();
        cx.notify();
        let work = cx.background_executor().spawn({
            let machine_id = machine_id.clone();
            async move {
                let result = connection.set_machine_settings(&machine_id, &change);
                // Core may hold other settings than the ones shown: after a
                // change made elsewhere it didn't send along, or one of ours
                // whose answer was lost.
                let now = match &result {
                    Err(Failure::Stale(None) | Failure::Connection(_)) => {
                        connection.machine_settings(&machine_id).ok()
                    }
                    _ => None,
                };
                (result, now)
            }
        });
        cx.spawn(async move |this, cx| {
            let (result, now) = work.await;
            let _ = this.update(cx, |section, cx| {
                let Some(open) = section
                    .settings
                    .as_mut()
                    .filter(|open| open.machine_id == machine_id)
                else {
                    return;
                };
                open.busy = false;
                if let Some(now) = now {
                    open.read = Read::Shown(now);
                }
                match result {
                    Ok(held) => {
                        open.read = Read::Shown(held);
                        // Text typed while it was sent stays to be saved.
                        if open.editing.as_ref().is_some_and(|editing| {
                            Some(editing.field.read(cx).value().trim()) == typed.as_deref()
                        }) {
                            open.editing = None;
                        }
                    }
                    Err(Failure::Stale(current)) => {
                        if let Some(current) = current {
                            open.read = Read::Shown(*current);
                        }
                        open.note = Some(
                            "These settings were changed elsewhere, so nothing was changed from here. They are shown as they are now."
                                .into(),
                        );
                    }
                    Err(failure) => open.note = Some(unsaved(failure)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The open machine's settings, below the list of machines.
    pub(super) fn settings_card(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let open = self.settings.as_ref()?;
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
        let card = ui::group_card().child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_color(c.text)
                        .child(format!("Settings on {}", open.name)),
                )
                .child(
                    ui::text_action("machine-settings-close", "Close")
                        .on_click(cx.listener(|section, _, _, cx| section.shut_settings(cx))),
                ),
        );
        let settings = match &open.read {
            Read::Loading => {
                return Some(card.child(ruled().child(meta("Reading its settings…".into()))));
            }
            Read::Unavailable(why) => {
                return Some(card.child(ruled().child(meta(why.clone().into()))));
            }
            Read::Shown(settings) => settings,
        };
        let can = settings.editable && !open.busy;
        // The field of `what`, with its Save and Cancel.
        let field = |what: What| {
            let editing = open
                .editing
                .as_ref()
                .filter(|editing| editing.what == what)?;
            Some(
                row()
                    .child(
                        div().flex_1().min_w(px(200.)).child(
                            ui::setup_field(editing.field.read(cx).focus.is_focused(window))
                                .child(editing.field.clone()),
                        ),
                    )
                    .when(!open.busy, |el| {
                        el.child(
                            ui::button(
                                format!("machine-{}-save", what.key()),
                                "Save",
                                ui::Button::Primary,
                            )
                            .on_click(cx.listener(|section, _, _, cx| section.submit_setting(cx))),
                        )
                        .child(
                            ui::button(
                                format!("machine-{}-cancel", what.key()),
                                "Cancel",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                        )
                    }),
            )
        };
        // A list of folders: each with what its machine said of it, and the
        // way to take it off or add another.
        let folders = |card: Div,
                       what: What,
                       title: &'static str,
                       about: &'static str,
                       listed: Vec<(String, &'static str)>| {
            let mut card = card.child(
                ruled()
                    .justify_between()
                    .child(div().text_color(c.text).child(title))
                    .child(div().flex_1().min_w(px(200.)).child(meta(about.into()))),
            );
            if listed.is_empty() {
                card = card.child(row().child(meta("None.".into())));
            }
            for (index, (path, said)) in listed.into_iter().enumerate() {
                card = card.child(
                    row()
                        .child(div().flex_1().min_w_0().child(ui::mono(path)))
                        .when(!said.is_empty(), |el| el.child(meta(said.into())))
                        .when(can, |el| {
                            el.child(
                                ui::text_action(
                                    format!("machine-{}-remove-{index}", what.key()),
                                    "Remove",
                                )
                                .on_click(cx.listener(
                                    move |section, _, _, cx| {
                                        section.remove_setting(what, index, cx)
                                    },
                                )),
                            )
                        }),
                );
            }
            match field(what) {
                Some(field) => card.child(field),
                None if can => card.child(
                    row().child(
                        ui::text_action(format!("machine-{}-add", what.key()), "Add a folder")
                            .on_click(cx.listener(move |section, _, window, cx| {
                                section.edit_setting(what, "", window, cx)
                            })),
                    ),
                ),
                None => card,
            }
        };
        let card = folders(
            card,
            What::Toolchain,
            "Command folders",
            "Where this machine\u{2019}s agents and terminals also look for commands.",
            settings
                .toolchains
                .custom
                .iter()
                .map(|path| (path.clone(), ""))
                .collect(),
        );
        let card = folders(
            card,
            What::Writable,
            "Writable folders",
            "Folders outside their workspaces that this machine\u{2019}s agents may write.",
            settings
                .writable_dirs
                .iter()
                .map(|folder| (folder.path.clone(), said(&folder.validation)))
                .collect(),
        );
        let starting = ruled()
            .justify_between()
            .child(div().text_color(c.text).child("New terminals start in"));
        let mut card = card.child(match (field(What::Shell), &settings.shell_directory) {
            (Some(field), _) => div().child(starting).child(field),
            (None, directory) => {
                let current = directory.clone().unwrap_or_default();
                div().child(
                    starting
                        .child(match directory {
                            Some(directory) => ui::mono(directory.clone()),
                            None => meta("Automatic".into()),
                        })
                        .when(can, |el| {
                            el.child(ui::text_action("machine-shell-change", "Change").on_click(
                                cx.listener(move |section, _, window, cx| {
                                    section.edit_setting(What::Shell, &current, window, cx)
                                }),
                            ))
                            .when(directory.is_some(), |el| {
                                el.child(
                                    ui::text_action("machine-shell-automatic", "Use automatic")
                                        .on_click(cx.listener(|section, _, _, cx| {
                                            section.remove_setting(What::Shell, 0, cx)
                                        })),
                                )
                            })
                        }),
                )
            }
        });
        // A Dedicated profile's terminals start in its root whatever is here.
        card = card.child(row().child(meta(
            "Used while the profile is Flexible. With none set, they start in the folder this machine\u{2019}s agents share.".into(),
        )));
        if !settings.editable {
            card = card.child(
                ruled().child(meta(
                    "Shown only: the profile\u{2019}s owner changes a machine\u{2019}s settings."
                        .into(),
                )),
            );
        }
        if open.busy {
            card = card.child(ruled().child(meta("Sending…".into())));
        }
        if let Some(note) = &open.note {
            card =
                card.child(ruled().child(meta(note.clone().into()).text_color(c.attention_text)));
        }
        Some(card)
    }
}

/// What a machine said of a folder, for its row; nothing for one it takes.
fn said(validation: &Validation) -> &'static str {
    match (validation.state, validation.reason) {
        (Checked::Ok | Checked::Unknown, _) => "",
        (Checked::Refused, Some(Reason::OutsideRoot)) => {
            "Refused: outside the profile\u{2019}s workspace root"
        }
        (Checked::Refused, Some(Reason::InsideCoreStorage)) => {
            "Refused: inside Agent Interface Core\u{2019}s own storage"
        }
        (Checked::Refused, Some(Reason::InsideOtherProfileRoot)) => {
            "Refused: inside another profile\u{2019}s workspace root"
        }
        (Checked::Refused, Some(Reason::InvalidPath)) => "Refused: not a path it can use",
        (Checked::Refused, _) => "Refused",
        (Checked::Unverified, Some(Reason::MachineOffline)) => {
            "Not checked: the machine is offline"
        }
        (Checked::Unverified, Some(Reason::PeerTooOld)) => {
            "Not checked: its Agent Interface Core is older"
        }
        (Checked::Unverified, _) => "Not checked",
    }
}

/// Why a machine's settings couldn't be read.
fn unread(error: Unread) -> String {
    match error {
        Unread::NotMember => "This machine is no longer one of the profile\u{2019}s.".into(),
        Unread::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::super::secrets::CHANGED.into()
        }
        Unread::Connection(Error::Unsupported) => {
            "This version of Agent Interface Core keeps no settings for a machine.".into()
        }
        _ => "Agent Interface Core didn\u{2019}t give this machine\u{2019}s settings. Try again."
            .into(),
    }
}

/// Why the settings may not have changed: Core's words when it gave them.
fn unsaved(failure: Failure) -> String {
    match failure {
        Failure::Refused(refused) => refused.message,
        Failure::Stale(_) => "These settings were changed elsewhere.".into(),
        Failure::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::super::secrets::CHANGED.into()
        }
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core did not make the change (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Interface Core did not answer, so the change may not have been made.".into()
        }
        Failure::Connection(_) => {
            "Agent Interface Core\u{2019}s answer couldn\u{2019}t be read, so the settings may not have changed.".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeCore, FakeReply};
    use serde_json::{Value, json};

    const HELD: &str = include_str!(
        "../../../../../roster/src/profiles/machine_settings/fixtures/machine-settings.json"
    );
    const STALE: &str = include_str!(
        "../../../../../roster/src/profiles/machine_settings/fixtures/error-machine-settings-stale.json"
    );
    const REFUSED: &str = include_str!(
        "../../../../../roster/src/profiles/machine_settings/fixtures/error-machine-settings-folder-refused.json"
    );
    const AWAY: &str = include_str!(
        "../../../../../roster/src/profiles/machine_settings/fixtures/machine-settings-unverified.json"
    );

    fn shown(section: &Section) -> &Settings {
        match &section.settings.as_ref().expect("settings are open").read {
            Read::Shown(settings) => settings,
            _ => panic!("the settings are not shown"),
        }
    }

    #[gpui::test]
    fn a_machines_settings_change_at_the_revision_read_and_follow_core(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = FakeCore::start("machine-settings");
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": [
                {"id": "machine-1", "name": "laptop", "home": true, "state": "online"},
                {"id": "machine-2", "name": "tower", "home": false, "state": "offline"}
            ]})),
        );
        let one = "/api/config/machines/machine-1";
        server.route("GET", one, FakeReply::raw(200, HELD));
        server.route(
            "GET",
            "/api/config/machines/machine-2",
            FakeReply::raw(200, AWAY),
        );
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.run_until_parked();
        section.update(cx, |section, cx| {
            section.open_settings("machine-1".into(), "laptop".into(), cx)
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        let puts = || -> Vec<Value> {
            server
                .requests()
                .iter()
                .filter(|request| request.method == "PUT" && request.path == one)
                .map(|request| request.json())
                .collect()
        };

        // Removing a folder sends every setting, at the revision read.
        let mut after: Value = serde_json::from_str(HELD).unwrap();
        after["revision"] = json!(4);
        after["writable_dirs"].as_array_mut().unwrap().truncate(1);
        server.enqueue("PUT", one, FakeReply::ok(&after));
        section.update(cx, |section, cx| {
            assert_eq!(shown(section).writable_dirs.len(), 2);
            section.remove_setting(What::Writable, 1, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            puts()[0],
            json!({
                "expected_revision": 3,
                "toolchains": {"custom": ["/opt/homebrew/bin", "~/.cargo/bin"]},
                "writable_dirs": ["/Users/owner/ws/shared-cache"],
                "shell_directory": null,
            })
        );
        section.read_with(cx, |section, _| {
            assert_eq!(shown(section).revision, 4);
            assert_eq!(shown(section).writable_dirs.len(), 1);
        });

        // A folder Core refuses stays in its field, under Core's words.
        server.enqueue("PUT", one, FakeReply::raw(422, REFUSED));
        section.update_in(cx, |section, window, cx| {
            section.edit_setting(What::Writable, "~/.cache/uv", window, cx);
            section.submit_setting(cx);
        });
        cx.run_until_parked();
        assert_eq!(puts()[1]["expected_revision"], json!(4));
        assert_eq!(
            puts()[1]["writable_dirs"],
            json!(["/Users/owner/ws/shared-cache", "~/.cache/uv"])
        );
        section.read_with(cx, |section, _| {
            let open = section.settings.as_ref().unwrap();
            assert!(open.editing.is_some() && !open.busy);
            assert!(open.note.as_deref().unwrap().contains("lies outside"));
        });

        // Changed elsewhere since: nothing is changed, and what Core holds
        // now is shown.
        server.enqueue("PUT", one, FakeReply::raw(409, STALE));
        section.update_in(cx, |section, window, cx| {
            section.close(cx);
            section.edit_setting(What::Shell, "", window, cx);
            let field = section.settings.as_ref().unwrap().editing.as_ref().unwrap();
            let field = field.field.clone();
            field.update(cx, |field, cx| field.set_value("~/projects", cx));
            section.submit_setting(cx);
        });
        cx.run_until_parked();
        assert_eq!(puts()[2]["shell_directory"], json!("~/projects"));
        section.read_with(cx, |section, _| {
            assert_eq!(shown(section).toolchains.custom, ["/opt/homebrew/bin"]);
            let note = section.settings.as_ref().unwrap().note.as_deref().unwrap();
            assert!(note.contains("changed elsewhere"), "{note}");
        });

        // A machine this caller may not change is shown, and nothing of it
        // is sent.
        section.update(cx, |section, cx| {
            section.close(cx);
            section.open_settings("machine-2".into(), "tower".into(), cx)
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        section.read_with(cx, |section, _| {
            let away = shown(section);
            assert!(!away.editable);
            assert_eq!(
                said(&away.writable_dirs[0].validation),
                "Not checked: the machine is offline"
            );
        });
        assert_eq!(puts().len(), 3);
    }
}
