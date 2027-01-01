//! One machine's own settings, opened from its row: the folders its launches
//! look for commands in, the folders its agents may write outside their
//! workspaces, and where its new terminals start. Each change replaces all
//! of them at the revision they were read at, so folders are marked to be
//! removed and taken off together: one Core refuses would otherwise keep
//! every other change from being made.

use super::{Section, ui};
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Error,
    machine_settings::{Change, Checked, Failure, Reason, Settings, Unread, Validation},
    operations,
};
use gpui::{Context, Div, Entity, SharedString, Subscription, Window, div, prelude::*, px};

/// The machine whose settings are open.
pub(super) struct Open {
    machine_id: String,
    name: String,
    /// Which opening this is: an answer to an earlier one is dropped.
    opening: u64,
    read: Read,
    editing: Option<Editing>,
    /// The folders marked to be taken off their lists by Remove marked.
    removing: Vec<(What, String)>,
    busy: bool,
    note: Option<String>,
}

impl Open {
    /// Whether a folder field is open.
    pub(super) fn editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Whether a change is sent and not answered.
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    /// The change that leaves what is shown as it is, to alter before it is
    /// sent; none while nothing is shown, a change is under way, or this
    /// caller may not change them. The folders marked stay on it: only
    /// Remove marked takes them off.
    fn change(&self) -> Option<Change> {
        let Read::Shown(settings) = &self.read else {
            return None;
        };
        (!self.busy && settings.editable).then(|| settings.change())
    }

    /// Show `held`, what Core holds now. A marked folder no longer listed
    /// has nothing to remove.
    fn show(&mut self, held: Settings) {
        self.removing.retain(|(what, path)| match what {
            What::Toolchain => held.toolchains.custom.contains(path),
            What::Writable => held.writable_dirs.iter().any(|folder| folder.path == *path),
            What::Shell => false,
        });
        self.read = Read::Shown(held);
    }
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
    /// read them on an I/O worker. A folder typed or marked in the settings
    /// already open is not dropped for it.
    pub(super) fn open_settings(
        &mut self,
        machine_id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.connection.is_none() {
            return;
        }
        if let Some(open) = &mut self.settings {
            if open.busy {
                return;
            }
            if open.editing.is_some() || !open.removing.is_empty() {
                if open.machine_id != machine_id {
                    open.note = Some(
                        "Save or cancel what is open here before opening another machine\u{2019}s settings."
                            .into(),
                    );
                    cx.notify();
                }
                return;
            }
        }
        self.settings = Some(Open {
            machine_id,
            name,
            opening: self.settings_opened,
            read: Read::Loading,
            editing: None,
            removing: Vec::new(),
            busy: false,
            note: None,
        });
        self.read_settings(cx);
    }

    /// Read the open machine's settings on an I/O worker, as a new opening.
    /// What is typed or marked in them stays.
    fn read_settings(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), Some(open)) = (
            self.connection.clone(),
            self.settings.as_mut().filter(|open| !open.busy),
        ) else {
            return;
        };
        self.settings_opened += 1;
        let opening = self.settings_opened;
        open.opening = opening;
        open.read = Read::Loading;
        open.note = None;
        let machine_id = open.machine_id.clone();
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { connection.machine_settings(&machine_id) });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |section, cx| {
                // The settings may have been opened again since.
                if let Some(open) = &mut section.settings
                    && open.opening == opening
                {
                    match read {
                        Ok(settings) => open.show(settings),
                        Err(error) => open.read = Read::Unavailable(unread(error)),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Close the open folder field, unless what it sent is under way.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.settings
            && !open.busy
        {
            open.editing = None;
            open.note = None;
            cx.notify();
        }
    }

    /// Put the machine's settings away, with what was typed or marked in
    /// them, unless a change is under way.
    fn shut_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.as_ref().is_some_and(|open| !open.busy) {
            self.settings = None;
            cx.notify();
        }
    }

    /// Open a field for a folder of `what`, holding `current`, unless one is
    /// open already: what it holds is not dropped for another.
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
        if open.editing.is_some() || open.change().is_none() {
            return;
        }
        let field = cx.new(|cx| NameField::bare(current, window, cx).without_cancel_on_blur());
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

    /// Send the folder the field holds, and nothing else changed. An empty
    /// field sends nothing.
    fn submit_setting(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.settings else {
            return;
        };
        let (Some(editing), Some(mut change)) = (&open.editing, open.change()) else {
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
        if self
            .connection
            .as_ref()
            .is_some_and(|connection| open.machine_id == connection.identity().installation_id)
            && let Err(limit) = operations::check_local_path_length(&typed)
        {
            open.note = Some(crate::desktop::profile_join::path_too_long_note(limit).to_string());
            cx.notify();
            return;
        }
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

    /// Mark the folder `path` of `what` to be taken off its list, or take
    /// the mark off it. Nothing is sent: the marked folders go together.
    fn mark_setting(&mut self, what: What, path: String, cx: &mut Context<Self>) {
        let Some(open) = self.settings.as_mut().filter(|open| !open.busy) else {
            return;
        };
        let mark = (what, path);
        match open.removing.iter().position(|held| *held == mark) {
            Some(at) => {
                open.removing.remove(at);
            }
            None => open.removing.push(mark),
        }
        open.note = None;
        cx.notify();
    }

    /// Keep every folder marked to be removed.
    fn keep_marked(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.settings.as_mut().filter(|open| !open.busy) {
            open.removing.clear();
            open.note = None;
            cx.notify();
        }
    }

    /// Take the marked folders off their lists in one change. No other
    /// change carries them: each sends only its own. With `automatic`, Core
    /// also picks again where new terminals start, in the same change: Core
    /// refuses a whole change for one setting it doesn't take, so a folder
    /// and a starting folder it both refuses can only go together.
    fn remove_marked(&mut self, automatic: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.settings else {
            return;
        };
        if let Some(mut change) = open.change() {
            if automatic {
                change.shell_directory = None;
            }
            for (what, path) in &open.removing {
                match what {
                    What::Toolchain => change.toolchains.custom.retain(|held| held != path),
                    What::Writable => change.writable_dirs.retain(|held| held != path),
                    What::Shell => {}
                }
            }
            self.send_settings(change, None, cx);
        }
    }

    /// Turn the found command folder `path` off, or on again.
    fn toggle_found(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(mut change) = self.settings.as_ref().and_then(Open::change) {
            let off = &mut change.toolchains.disabled;
            match off.iter().position(|held| *held == path) {
                Some(at) => {
                    off.remove(at);
                }
                None => off.push(path),
            }
            self.send_settings(change, None, cx);
        }
    }

    /// Let Core pick again where new terminals start.
    fn automatic_shell(&mut self, cx: &mut Context<Self>) {
        if let Some(mut change) = self.settings.as_ref().and_then(Open::change) {
            change.shell_directory = None;
            self.send_settings(change, None, cx);
        }
    }

    /// Let OpenCode run on the machine without a sandbox, or no longer.
    /// Nothing else is changed with it.
    fn set_opencode_unconfined(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(mut change) = self.settings.as_ref().and_then(Open::change) {
            change.opencode_unconfined = Some(on);
            self.send_settings(change, None, cx);
        }
    }

    /// Replace the open machine's settings with `change`, and show what Core
    /// holds after. `typed` is the field's text the change was made from.
    fn send_settings(&mut self, change: Change, typed: Option<String>, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        // Only settings this caller may change, as they are shown.
        let Some(open) = self
            .settings
            .as_mut()
            .filter(|open| open.change().is_some())
        else {
            return;
        };
        open.busy = true;
        open.note = None;
        let (machine_id, opening) = (open.machine_id.clone(), open.opening);
        cx.notify();
        let work = cx.background_executor().spawn(async move {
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
        });
        cx.spawn(async move |this, cx| {
            let (result, now) = work.await;
            let _ = this.update(cx, |section, cx| {
                let Some(open) = section
                    .settings
                    .as_mut()
                    .filter(|open| open.opening == opening)
                else {
                    return;
                };
                open.busy = false;
                let stale = matches!(&result, Err(Failure::Stale(_)));
                let mut held = now;
                match result {
                    Ok(saved) => {
                        held = Some(saved);
                        // Text typed while it was sent stays to be saved.
                        if open.editing.as_ref().is_some_and(|editing| {
                            Some(editing.field.read(cx).value().trim()) == typed.as_deref()
                        }) {
                            open.editing = None;
                        }
                    }
                    Err(Failure::Stale(current)) => {
                        if let Some(current) = current {
                            held = Some(*current);
                        }
                        open.note = Some(
                            "These settings were changed elsewhere, so nothing was changed from here. They are shown as they are now: look them over before saving again."
                                .into(),
                        );
                    }
                    Err(failure) => open.note = Some(unsaved(failure)),
                }
                match held {
                    Some(held) => open.show(held),
                    // What is shown is known to be old, and so is nothing
                    // to change again. What was typed or marked stays for
                    // when they are read.
                    None if stale => {
                        open.read = Read::Unavailable(
                            "These settings were changed elsewhere, and couldn\u{2019}t be read again, so nothing was changed from here."
                                .into(),
                        );
                        open.note = None;
                    }
                    None => {}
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
                    ui::text_action_if(!open.busy, "machine-settings-close", "Close")
                        .when(open.busy, |el| el.opacity(c.off_dim))
                        .on_click(cx.listener(|section, _, _, cx| section.shut_settings(cx))),
                ),
        );
        let settings = match &open.read {
            Read::Loading => {
                return Some(card.child(ruled().child(meta("Reading its settings…".into()))));
            }
            Read::Unavailable(why) => {
                // Nothing is sent until they are read; a folder typed stays
                // in its field for then.
                let again = ruled()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.))
                            .child(meta(why.clone().into())),
                    )
                    .child(
                        ui::text_action("machine-settings-read-again", "Read again")
                            .on_click(cx.listener(|section, _, _, cx| section.read_settings(cx))),
                    );
                let card = card.child(again);
                return Some(match &open.editing {
                    Some(editing) => card.child(
                        row().child(meta("Typed here, not saved:".into())).child(
                            div().flex_1().min_w(px(200.)).child(
                                ui::setup_field(editing.field.read(cx).focus.is_focused(window))
                                    .child(editing.field.clone()),
                            ),
                        ),
                    ),
                    None => card,
                });
            }
            Read::Shown(settings) => settings,
        };
        let can = settings.editable && !open.busy;
        // One field at a time: what it holds is not dropped for another.
        let free = can && open.editing.is_none();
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
                    .when(can, |el| {
                        el.child(
                            ui::button(
                                format!("machine-{}-save", what.key()),
                                "Save",
                                ui::Button::Primary,
                            )
                            .on_click(cx.listener(|section, _, _, cx| section.submit_setting(cx))),
                        )
                    })
                    .when(!open.busy, |el| {
                        el.child(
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
                let marked = open
                    .removing
                    .iter()
                    .any(|(of, held)| *of == what && *held == path);
                let mark = path.clone();
                card = card.child(
                    row()
                        .child(div().flex_1().min_w_0().child(ui::mono(path)))
                        .when(!said.is_empty(), |el| el.child(meta(said.into())))
                        .when(marked, |el| el.child(meta("To be removed".into())))
                        .when(can, |el| {
                            el.child(
                                ui::text_action(
                                    format!("machine-{}-remove-{index}", what.key()),
                                    if marked { "Keep" } else { "Remove" },
                                )
                                .on_click(cx.listener(
                                    move |section, _, _, cx| {
                                        section.mark_setting(what, mark.clone(), cx)
                                    },
                                )),
                            )
                        }),
                );
            }
            match field(what) {
                Some(field) => card.child(field),
                None if free => card.child(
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
            "Folders of tools this machine\u{2019}s sandboxed agents may read and run.",
            settings
                .toolchains
                .custom
                .iter()
                .map(|path| (path.clone(), ""))
                .collect(),
        );
        // The folders the machine found itself, each on or off, and the ones
        // turned off that it no longer finds.
        let found = &settings.toolchains;
        let mut card = card.child(
            ruled()
                .justify_between()
                .child(div().text_color(c.text).child("Found command folders"))
                .child(div().flex_1().min_w(px(200.)).child(meta(
                    "Folders of tools this machine found, added to what its sandboxed agents may read and run from their next start. One turned off is no longer added; a folder also listed under Command folders stays in use.".into(),
                ))),
        );
        let mut rows: Vec<(String, SharedString, bool)> = found
            .detected
            .iter()
            .map(|folder| {
                (
                    folder.path.clone(),
                    folder.label.clone().into(),
                    folder.enabled,
                )
            })
            .collect();
        // Only a machine that answered can say a folder is gone.
        let absent = match found.unverified {
            Some(_) => "Not checked",
            None => "Not found now",
        };
        for path in &found.disabled {
            if !found.detected.iter().any(|folder| folder.path == *path) {
                rows.push((path.clone(), absent.into(), false));
            }
        }
        if let Some(why) = found.unverified {
            card = card.child(
                row().child(meta(
                    match why {
                        Reason::MachineOffline => "Not checked: the machine is offline",
                        Reason::PeerTooOld => "Not checked: its Agent Interface Core is older",
                        _ => "Not checked",
                    }
                    .into(),
                )),
            );
        } else if rows.is_empty() {
            card = card.child(row().child(meta("None.".into())));
        }
        for (index, (path, label, on)) in rows.into_iter().enumerate() {
            let toggled = path.clone();
            card = card.child(
                row()
                    .child(div().flex_1().min_w_0().child(ui::mono(path)))
                    .when(!label.is_empty(), |el| el.child(meta(label)))
                    .child(meta(if on { "On" } else { "Off" }.into()))
                    .when(can, |el| {
                        el.child(
                            ui::text_action(
                                format!("machine-found-{index}"),
                                if on { "Turn off" } else { "Turn on" },
                            )
                            .on_click(cx.listener(
                                move |section, _, _, cx| section.toggle_found(toggled.clone(), cx),
                            )),
                        )
                    }),
            );
        }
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
        // What is set stays in sight beside a folder being typed: after a
        // change made elsewhere it is not the one the field was opened on.
        let starting = starting.child(match &settings.shell_directory {
            Some(directory) => ui::mono(directory.clone()),
            None => meta("Automatic".into()),
        });
        let mut card = card.child(match field(What::Shell) {
            Some(field) => div().child(starting).child(field),
            None => {
                let current = settings.shell_directory.clone().unwrap_or_default();
                div().child(starting.when(free, |el| {
                    el.child(ui::text_action("machine-shell-change", "Change").on_click(
                        cx.listener(move |section, _, window, cx| {
                            section.edit_setting(What::Shell, &current, window, cx)
                        }),
                    ))
                    .when(settings.shell_directory.is_some(), |el| {
                        el.child(
                            ui::text_action("machine-shell-automatic", "Use automatic").on_click(
                                cx.listener(|section, _, _, cx| section.automatic_shell(cx)),
                            ),
                        )
                    })
                }))
            }
        });
        // A Dedicated profile's terminals start in its root whatever is here.
        card = card.child(row().child(meta(
            "Used while the profile is Flexible. With none set, they start in the folder this machine\u{2019}s agents share. Where the folder is missing, or its agents share none in your home folder, new terminals start in your home folder.".into(),
        )));
        // The machine reports in Usage whether the listener it opens could
        // be checked.
        {
            let on = settings.opencode_unconfined;
            card = card
                .child(
                    ruled()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.text)
                                .child("Run OpenCode without a sandbox"),
                        )
                        .child(ui::switch_if(can, "machine-opencode-unconfined", on).when(
                            can,
                            |el| {
                                el.on_click(cx.listener(move |section, _, _, cx| {
                                    section.set_opencode_unconfined(!on, cx)
                                }))
                            },
                        )),
                )
                .child(row().child(meta(OPENCODE_UNCONFINED.into())));
        }
        if !open.removing.is_empty() {
            card = card.child(
                ruled()
                    .child(
                        div().flex_1().min_w(px(200.)).child(meta(
                            "The folders marked are removed together, with nothing else changed."
                                .into(),
                        )),
                    )
                    .when(can, |el| {
                        el.child(
                            ui::button(
                                "machine-settings-remove-marked",
                                "Remove marked",
                                ui::Button::Primary,
                            )
                            .on_click(
                                cx.listener(|section, _, _, cx| section.remove_marked(false, cx)),
                            ),
                        )
                    })
                    // One change for both, for when Core refuses a marked
                    // folder and the starting folder alike.
                    .when(can && settings.shell_directory.is_some(), |el| {
                        el.child(
                            ui::text_action(
                                "machine-settings-remove-marked-automatic",
                                "Remove marked and use automatic",
                            )
                            .on_click(
                                cx.listener(|section, _, _, cx| section.remove_marked(true, cx)),
                            ),
                        )
                    })
                    .when(!open.busy, |el| {
                        el.child(
                            ui::text_action("machine-settings-keep-marked", "Keep all")
                                .on_click(cx.listener(|section, _, _, cx| section.keep_marked(cx))),
                        )
                    }),
            );
        }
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

/// What turning OpenCode on without a sandbox means, under its switch.
const OPENCODE_UNCONFINED: &str = "On Linux machines that can\u{2019}t sandbox agents, OpenCode runs without a sandbox. Other programs on this machine can reach its listener. Check Usage to see whether Core verified that it listens only on loopback.";

/// What a machine said of a folder, for its row; nothing for one it takes.
/// One it said nothing of that this version reads is not taken for that.
fn said(validation: &Validation) -> &'static str {
    match (validation.state, validation.reason) {
        (Checked::Ok, _) => "",
        (Checked::Unknown, _) => "Not known whether its machine takes it",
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

        // Folders marked are removed together, in one change that sends
        // every setting at the revision read: marking sends nothing.
        let mut after: Value = serde_json::from_str(HELD).unwrap();
        after["revision"] = json!(4);
        after["writable_dirs"].as_array_mut().unwrap().truncate(1);
        after["toolchains"]["custom"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        server.enqueue("PUT", one, FakeReply::ok(&after));
        section.update(cx, |section, cx| {
            assert_eq!(shown(section).writable_dirs.len(), 2);
            section.mark_setting(What::Writable, "~/.cache/uv".into(), cx);
            section.mark_setting(What::Toolchain, "~/.cargo/bin".into(), cx);
            // Another machine's settings don't take the marks' place.
            section.open_settings("machine-2".into(), "tower".into(), cx);
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        assert!(puts().is_empty());
        section.update(cx, |section, cx| {
            assert_eq!(section.settings.as_ref().unwrap().machine_id, "machine-1");
            section.remove_marked(false, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            puts()[0],
            json!({
                "expected_revision": 3,
                "toolchains": {"custom": ["/opt/homebrew/bin"], "disabled": ["/opt/tools/bin"]},
                "writable_dirs": ["/Users/owner/ws/shared-cache"],
                "shell_directory": null,
            })
        );
        section.read_with(cx, |section, _| {
            assert_eq!(shown(section).revision, 4);
            assert_eq!(shown(section).writable_dirs.len(), 1);
            assert!(section.settings.as_ref().unwrap().removing.is_empty());
        });

        // A folder Core refuses stays in its field, under Core's words.
        server.enqueue("PUT", one, FakeReply::raw(422, REFUSED));
        section.update_in(cx, |section, window, cx| {
            section.edit_setting(What::Writable, "~/.cache/uv", window, cx);
            assert!(!section.saving());
            section.submit_setting(cx);
            // The page stays until this is answered.
            assert!(section.saving());
        });
        cx.run_until_parked();
        assert!(!section.read_with(cx, |section, _| section.saving()));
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
        // now is shown beside the folder still in its field.
        let mut stale: Value = serde_json::from_str(STALE).unwrap();
        stale["detail"]["current_settings"]["shell_directory"] = json!("/elsewhere");
        server.enqueue("PUT", one, FakeReply::json(409, &stale));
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
        cx.refresh().unwrap();
        section.read_with(cx, |section, cx| {
            assert_eq!(
                shown(section).shell_directory.as_deref(),
                Some("/elsewhere")
            );
            let open = section.settings.as_ref().unwrap();
            assert!(open.note.as_deref().unwrap().contains("changed elsewhere"));
            let field = &open.editing.as_ref().unwrap().field;
            assert_eq!(field.read(cx).value(), "~/projects");
        });

        // A found folder is turned off by naming it among the ones off; the
        // found ones themselves are never sent.
        // A folder marked is not removed by it: only Remove marked does.
        after["revision"] = json!(5);
        server.enqueue("PUT", one, FakeReply::ok(&after));
        section.update(cx, |section, cx| {
            section.close(cx);
            section.mark_setting(What::Toolchain, "/opt/homebrew/bin".into(), cx);
            section.toggle_found("/opt/homebrew/Cellar/gh/2.102.0".into(), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            puts()[3]["toolchains"],
            json!({
                "custom": ["/opt/homebrew/bin"],
                "disabled": ["/opt/homebrew/Cellar/gh/2.102.0"],
            })
        );
        section.read_with(cx, |section, _| {
            assert_eq!(section.settings.as_ref().unwrap().removing.len(), 1);
        });

        // Changed elsewhere and not readable again: nothing is sent until
        // they are read, and what was typed and marked is still there then.
        server.enqueue(
            "PUT",
            one,
            FakeReply::json(409, json!({"detail": {"code": "stale_revision"}})),
        );
        server.enqueue("GET", one, FakeReply::raw(500, "{}"));
        section.update_in(cx, |section, window, cx| {
            section.edit_setting(What::Shell, "~/kept", window, cx);
            section.remove_marked(false, cx);
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        section.update(cx, |section, cx| {
            let open = section.settings.as_ref().unwrap();
            assert!(matches!(open.read, Read::Unavailable(_)));
            section.submit_setting(cx);
            section.read_settings(cx);
        });
        cx.run_until_parked();
        assert_eq!(puts().len(), 5);
        section.read_with(cx, |section, cx| {
            assert_eq!(shown(section).revision, 3);
            let open = section.settings.as_ref().unwrap();
            assert_eq!(open.removing.len(), 1);
            let field = &open.editing.as_ref().unwrap().field;
            assert_eq!(field.read(cx).value(), "~/kept");
        });

        // Core refuses a whole change for one setting it doesn't take. With
        // a listed folder and the starting folder both refused, removing
        // the one keeps the other and the reverse, so neither is taken;
        // one change of both is.
        let mut both: Value = serde_json::from_str(HELD).unwrap();
        both["revision"] = json!(6);
        both["shell_directory"] = json!("~/kept");
        server.enqueue("PUT", one, FakeReply::ok(&both));
        server.enqueue("PUT", one, FakeReply::raw(422, REFUSED));
        server.enqueue("PUT", one, FakeReply::raw(422, REFUSED));
        both["revision"] = json!(7);
        both["shell_directory"] = json!(null);
        both["toolchains"]["custom"] = json!(["~/.cargo/bin"]);
        server.enqueue("PUT", one, FakeReply::ok(&both));
        section.update(cx, |section, cx| section.submit_setting(cx));
        cx.run_until_parked();
        section.update(cx, |section, cx| section.remove_marked(false, cx));
        cx.run_until_parked();
        section.update(cx, |section, cx| section.automatic_shell(cx));
        cx.run_until_parked();
        let sent = puts();
        assert_eq!(sent[6]["shell_directory"], json!("~/kept"));
        assert_eq!(sent[6]["toolchains"]["custom"], json!(["~/.cargo/bin"]));
        assert_eq!(sent[7]["shell_directory"], json!(null));
        assert_eq!(
            sent[7]["toolchains"]["custom"],
            json!(["/opt/homebrew/bin", "~/.cargo/bin"])
        );
        section.update(cx, |section, cx| {
            assert_eq!(shown(section).revision, 6);
            section.remove_marked(true, cx);
        });
        cx.run_until_parked();
        assert_eq!(puts()[8]["expected_revision"], json!(6));
        assert_eq!(puts()[8]["shell_directory"], json!(null));
        assert_eq!(puts()[8]["toolchains"]["custom"], json!(["~/.cargo/bin"]));
        section.read_with(cx, |section, _| {
            assert_eq!(shown(section).shell_directory, None);
            assert!(section.settings.as_ref().unwrap().removing.is_empty());
        });

        // A machine this caller may not change is shown, and nothing of it
        // is sent.
        section.update(cx, |section, cx| {
            section.close(cx);
            section.keep_marked(cx);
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
        assert_eq!(puts().len(), 9);

        // Local machine settings enforce this OS's UTF-8 byte path limit without sending PUT;
        // a remote machine (machine-1 != installation_id) defers to Core and preserves its refusal.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let limit = if cfg!(target_os = "macos") {
                1023
            } else {
                4095
            };
            let over = format!("/{}a", "é".repeat((limit - 1) / 2));
            let local_id = server.connection().identity().installation_id.clone();
            let local_route = format!("/api/config/machines/{local_id}");
            let mut local_held: Value = serde_json::from_str(HELD).unwrap();
            local_held["machine_id"] = json!(local_id);
            server.route("GET", &local_route, FakeReply::ok(&local_held));
            section.update(cx, |section, cx| {
                section.open_settings(local_id, "local".into(), cx)
            });
            cx.run_until_parked();
            section.update_in(cx, |section, window, cx| {
                section.edit_setting(What::Shell, &over, window, cx);
                section.submit_setting(cx);
            });
            cx.run_until_parked();
            assert!(
                !server
                    .requests()
                    .iter()
                    .any(|r| r.method == "PUT" && r.path == local_route)
            );
            section.read_with(cx, |section, cx| {
                let open = section.settings.as_ref().unwrap();
                assert!(open.note.as_deref().unwrap().contains("too long"));
                assert_eq!(open.editing.as_ref().unwrap().field.read(cx).value(), over);
            });

            server.enqueue("PUT", one, FakeReply::raw(422, REFUSED));
            section.update(cx, |section, cx| {
                section.close(cx);
                section.open_settings("machine-1".into(), "laptop".into(), cx);
            });
            cx.run_until_parked();
            section.update_in(cx, |section, window, cx| {
                section.edit_setting(What::Shell, &over, window, cx);
                section.submit_setting(cx);
            });
            cx.run_until_parked();
            assert_eq!(puts().len(), 10);
            assert_eq!(puts()[9]["shell_directory"], json!(over));
            section.read_with(cx, |section, cx| {
                let open = section.settings.as_ref().unwrap();
                assert!(open.note.as_deref().unwrap().contains("lies outside"));
                assert_eq!(open.editing.as_ref().unwrap().field.read(cx).value(), over);
            });
        }
    }

    #[gpui::test]
    fn opencode_without_a_sandbox_is_the_owners_switch_and_changes_nothing_else(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = FakeCore::start("machine-settings-opencode");
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": [
                {"id": "machine-1", "name": "laptop", "home": true, "state": "online"}
            ]})),
        );
        let one = "/api/config/machines/machine-1";
        let held: Value = serde_json::from_str(HELD).unwrap();
        server.route("GET", one, FakeReply::ok(&held));
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.run_until_parked();
        section.update(cx, |section, cx| {
            section.open_settings("machine-1".into(), "laptop".into(), cx)
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        let mut after = held.clone();
        (after["revision"], after["opencode_unconfined"]) = (json!(4), json!(true));
        server.enqueue("PUT", one, FakeReply::ok(&after));
        section.update(cx, |section, cx| {
            assert!(!shown(section).opencode_unconfined);
            section.set_opencode_unconfined(true, cx);
        });
        cx.run_until_parked();
        let sent: Vec<Value> = server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.path == one)
            .map(|request| request.json())
            .collect();
        // Every other setting goes as read, at the revision read.
        assert_eq!(
            sent,
            [json!({
                "expected_revision": 3,
                "toolchains": {
                    "custom": ["/opt/homebrew/bin", "~/.cargo/bin"],
                    "disabled": ["/opt/tools/bin"]
                },
                "writable_dirs": held["writable_dirs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|folder| folder["path"].clone())
                    .collect::<Vec<_>>(),
                "shell_directory": held["shell_directory"],
                "opencode_unconfined": true,
            })]
        );
        section.read_with(cx, |section, _| {
            assert!(shown(section).opencode_unconfined);
            assert_eq!(shown(section).revision, 4);
        });
    }
}
