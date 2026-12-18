//! Where a profile's work and new terminals live: its workspace root, and
//! for a Flexible profile the folder a new terminal starts in, which the
//! owner may set or leave to Core.

use super::ui;
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Connection, Error, Profile,
    access::Failure,
    workspace::{Mode, Roots},
};
use gpui::{Context, Entity, SharedString, Subscription, Window, div, prelude::*, px};

const AUTOMATIC: &str =
    "Automatic: the common agent folder in your home folder, else your home folder";
/// The longest path the field takes; a longer paste empties it rather than
/// being cut to another folder.
const PATH_LIMIT: usize = 1024;

enum Read {
    Loading,
    Unavailable(String),
    Shown(Roots, Folder),
}

/// The starting folder setting.
enum Folder {
    /// The service is older: it has no such setting, and starts new
    /// terminals in the home folder whatever the root.
    Unsupported,
    Unreadable,
    /// As set; empty when Core picks.
    Set(String),
}

pub(super) struct Section {
    connection: Option<Connection>,
    read: Read,
    editing: Option<(Entity<NameField>, Subscription)>,
    busy: bool,
    note: Option<String>,
}

impl Section {
    /// Connect to the profile and read its root and starting folder on an I/O
    /// worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        super::connect_and_load(
            profile,
            |connection| {
                let root = connection.workspace_roots()?;
                let folder = match connection.terminal_directory() {
                    Ok(directory) => Folder::Set(directory),
                    Err(Error::Unsupported) => Folder::Unsupported,
                    Err(_) => Folder::Unreadable,
                };
                Ok((root, folder))
            },
            |section, read, _| match read {
                Ok((connection, Ok((root, folder)))) => {
                    section.read = Read::Shown(root, folder);
                    section.connection = Some(connection);
                }
                Ok((_, Err(error))) => section.read = Read::Unavailable(unread(error)),
                Err(error) => {
                    section.read = Read::Unavailable(super::unconnected(
                        error,
                        "The profile can\u{2019}t be reached, so where its terminals start can\u{2019}t be shown.",
                    ))
                }
            },
            cx,
        );
        Self {
            connection: None,
            read: Read::Loading,
            editing: None,
            busy: false,
            note: None,
        }
    }

    fn edit(&mut self, current: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            NameField::bare(current, window, cx)
                .without_cancel_on_blur()
                .with_limit(PATH_LIMIT)
        });
        window.focus(&field.read(cx).focus.clone(), cx);
        let events = cx.subscribe_in(&field, window, |section, _, event, _, cx| match event {
            NameEvent::Save => section.submit(cx),
            NameEvent::Cancel => section.close(cx),
            NameEvent::Changed(_) => {}
        });
        self.editing = Some((field, events));
        self.note = None;
        cx.notify();
    }

    /// The folder field is open, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Send what the field holds. An empty field, which an oversized paste
    /// also leaves, sends nothing: Use automatic is how to clear the folder.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some((field, _)) = &self.editing else {
            return;
        };
        // An input method's unfinished text is not yet the folder.
        if field.read(cx).composing() {
            return;
        }
        let typed = field.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            self.note = Some("Type a full folder path, or choose Use automatic.".into());
            cx.notify();
            return;
        }
        self.save(typed, cx);
    }

    /// Close the field, unless a save from it is under way.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.editing = None;
        self.note = None;
        cx.notify();
    }

    /// Set the starting folder to `directory`, or with an empty one let Core
    /// pick, and show what Core holds after.
    fn save(&mut self, directory: String, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone().filter(|_| !self.busy) else {
            return;
        };
        self.busy = true;
        self.note = None;
        cx.notify();
        let work = cx.background_executor().spawn({
            let directory = directory.clone();
            async move {
                let result = connection.set_terminal_directory(&directory);
                // Core may have made a change whose answer was lost: what it
                // holds now is read again rather than the old value shown.
                let now = match &result {
                    Err(Failure::Connection(_)) => connection.terminal_directory().ok(),
                    _ => None,
                };
                (result, now)
            }
        });
        cx.spawn(async move |this, cx| {
            let (result, now) = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                if let (Some(now), Read::Shown(_, folder)) = (now, &mut section.read) {
                    *folder = Folder::Set(now);
                }
                match result {
                    Ok(held) => {
                        if let Read::Shown(_, folder) = &mut section.read {
                            *folder = Folder::Set(held);
                        }
                        // Text typed while it was sent stays to be saved.
                        if section.editing.as_ref().is_none_or(|(field, _)| {
                            field.read(cx).value().trim() == directory.trim()
                        }) {
                            section.editing = None;
                        }
                    }
                    Err(failure) => section.note = Some(unsaved(failure)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Why the folder may not have changed: Core's words when it gave them.
fn unsaved(failure: Failure) -> String {
    match failure {
        Failure::Connection(Error::Invalid) => {
            "Agent Interface Core\u{2019}s answer couldn\u{2019}t be read, so the folder may not have changed.".into()
        }
        Failure::Refused(refused) => refused.message,
        Failure::Stale(_) | Failure::StalePolicies(_) | Failure::StaleSites => {
            "The record changed before this change was made.".into()
        }
        Failure::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::secrets::CHANGED.into()
        }
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core did not make the change (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Interface Core did not answer, so the change may not have been made.".into()
        }
        Failure::Connection(_) => "Couldn't reach the profile's service.".into(),
    }
}

/// Why the root couldn't be read.
fn unread(error: Error) -> String {
    match error {
        Error::BindingRequired | Error::BindingMismatch => super::secrets::CHANGED.into(),
        _ => "Agent Interface Core didn\u{2019}t say where terminals start. Try again.".into(),
    }
}

impl Render for Section {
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
        // A sentence on its own line: a block, so it wraps at the card's edge
        // where a flex row would let it run past.
        let note = |text: &'static str| {
            div()
                .px(px(t.space.s14))
                .py(px(t.space.s8))
                .child(meta(text.into()))
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::group_title(
                "Terminals",
                "Where the profile\u{2019}s work lives, and where a new terminal starts. A split usually keeps the folder of the pane it splits.",
            ));
        let (root, folder) = match &self.read {
            Read::Loading => return body.child(ui::group_note("Reading where terminals start…")),
            Read::Unavailable(why) => return body.child(ui::group_note(why.clone())),
            Read::Shown(roots, folder) => (roots, folder),
        };
        // The root shown is this machine's: each machine has its own.
        let (mode, here) = (
            root.workspace_mode,
            self.connection
                .as_ref()
                .and_then(|connection| root.on(&connection.identity().installation_id))
                .and_then(|here| here.root.as_deref()),
        );
        let mut card = ui::group_card();
        let (kind, said): (&str, SharedString) = match (mode, here) {
            (Mode::Dedicated, Some(folder)) => ("Dedicated", folder.to_owned().into()),
            (Mode::Dedicated, None) => ("Dedicated", "No root on this machine yet.".into()),
            (Mode::Flexible, _) => ("Flexible", "Agents work wherever you grant them.".into()),
            (_, folder) => (
                "Unknown",
                folder.unwrap_or("Not known to this app").to_owned().into(),
            ),
        };
        card = card.child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_color(c.text)
                        .child(format!("Workspace root: {kind}")),
                )
                .child(if mode == Mode::Dedicated && here.is_some() {
                    // A long root is cut short: Copy gives all of it.
                    let path = said.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .min_w_0()
                        .child(ui::mono(said))
                        .child(ui::text_action("terminal-root-copy", "Copy").on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    path.to_string(),
                                ))
                            },
                        ))
                } else {
                    meta(said)
                }),
        );
        // Core starts terminals in a machine's own Dedicated root, and an
        // older Core in the home folder everywhere.
        let starts = match (mode, folder) {
            (_, Folder::Unsupported) | (Mode::Unknown, _) => None,
            (Mode::Dedicated, Folder::Set(_)) => Some(
                note(
                    "New terminals start in this machine\u{2019}s workspace root, and in your home folder while it has none or its folder is missing.",
                )
                .into_any_element(),
            ),
            (_, Folder::Unreadable) => Some(
                note("Agent Interface Core didn\u{2019}t say where new terminals start.")
                    .into_any_element(),
            ),
            (Mode::Flexible, Folder::Set(directory)) => {
                let starting = row()
                    .justify_between()
                    .child(div().text_color(c.text).child("New terminals start in"));
                Some(match &self.editing {
                    Some((field, _)) => starting
                        .child(
                            div().flex_1().min_w(px(200.)).child(
                                ui::setup_field(field.read(cx).focus.is_focused(window))
                                    .child(field.clone()),
                            ),
                        )
                        .when(!self.busy, |el| {
                            el.child(
                                ui::button("terminal-folder-save", "Save", ui::Button::Primary)
                                    .on_click(
                                        cx.listener(|section, _, _, cx| section.submit(cx)),
                                    ),
                            )
                            .child(
                                ui::button(
                                    "terminal-folder-cancel",
                                    "Cancel",
                                    ui::Button::Secondary,
                                )
                                .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                            )
                        })
                        .into_any_element(),
                    None => {
                        let current = directory.clone();
                        starting
                            .child(if directory.is_empty() {
                                meta(AUTOMATIC.into())
                            } else {
                                ui::mono(directory.clone())
                            })
                            .when(!self.busy && self.connection.is_some(), |el| {
                                el.child(
                                    ui::text_action("terminal-folder-change", "Change").on_click(
                                        cx.listener(move |section, _, window, cx| {
                                            section.edit(&current, window, cx)
                                        }),
                                    ),
                                )
                                .when(
                                    !directory.is_empty(),
                                    |el| {
                                        el.child(
                                            ui::text_action(
                                                "terminal-folder-automatic",
                                                "Use automatic",
                                            )
                                            .on_click(
                                                cx.listener(|section, _, _, cx| {
                                                    section.save(String::new(), cx)
                                                }),
                                            ),
                                        )
                                    },
                                )
                            })
                            .into_any_element()
                    }
                })
            }
        };
        if let Some(starts) = starts {
            card = card.child(
                div()
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(starts),
            );
        }
        // Core checks only the form of the path when it is saved.
        if let (Mode::Flexible, Folder::Set(directory)) = (mode, folder)
            && !directory.is_empty()
        {
            card = card.child(note(
                "Where this folder is missing, a new terminal starts in your home folder.",
            ));
        }
        body = body.child(card);
        if self.busy {
            body = body.child(ui::group_note("Sending…"));
        }
        if let Some(note) = &self.note {
            body = body.child(ui::group_note(note.clone()));
        }
        body
    }
}
