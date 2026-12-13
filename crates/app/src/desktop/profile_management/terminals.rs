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
    workspace::{Mode, Root},
};
use gpui::{Context, Entity, SharedString, Subscription, Window, div, prelude::*, px};

const AUTOMATIC: &str =
    "Automatic: the common agent folder in your home folder, else your home folder";

enum Read {
    Loading,
    Unavailable(String),
    /// The root, and the starting folder as set (empty: Core picks), unless
    /// the service has no such setting.
    Shown(Root, Option<String>),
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
                let root = connection.workspace_root()?;
                let directory = match connection.terminal_directory() {
                    Ok(directory) => Some(directory),
                    Err(Error::Unsupported) => None,
                    Err(error) => return Err(error),
                };
                Ok((root, directory))
            },
            |section, read, _| match read {
                Ok((connection, Ok((root, directory)))) => {
                    section.read = Read::Shown(root, directory);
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
        // The field takes the keyboard as it opens.
        let field = cx.new(|cx| NameField::bare(current, window, cx).without_cancel_on_blur());
        let events = cx.subscribe_in(&field, window, |section, field, event, _, cx| match event {
            NameEvent::Save => {
                let typed = field.read(cx).value().to_owned();
                section.save(typed, cx);
            }
            NameEvent::Cancel => section.close(cx),
            NameEvent::Changed(_) => {}
        });
        self.editing = Some((field, events));
        self.note = None;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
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
        let work = cx
            .background_executor()
            .spawn(async move { connection.set_terminal_directory(&directory) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                match result {
                    Ok(held) => {
                        if let Read::Shown(_, directory) = &mut section.read {
                            *directory = Some(held);
                        }
                        section.editing = None;
                    }
                    Err(failure) => section.note = Some(super::github::failed(failure)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Why the root couldn't be read.
fn unread(error: Error) -> String {
    match error {
        Error::Unsupported => {
            "This Agent Interface Core is older and doesn\u{2019}t say where terminals start."
                .into()
        }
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
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::group_title(
                "Terminals",
                "Where the profile\u{2019}s work lives, and where a new terminal starts.",
            ));
        let (root, directory) = match &self.read {
            Read::Loading => return body.child(ui::group_note("Reading where terminals start…")),
            Read::Unavailable(why) => return body.child(ui::group_note(why.clone())),
            Read::Shown(root, directory) => (root, directory),
        };
        let mut card = ui::group_card();
        let (kind, said): (&str, SharedString) = match (root.mode, root.root.as_deref()) {
            (Mode::Dedicated, Some(folder)) => ("Dedicated", folder.to_owned().into()),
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
                .child(if root.mode == Mode::Dedicated {
                    ui::mono(said)
                } else {
                    meta(said)
                }),
        );
        let starts = match (root.mode, directory) {
            (Mode::Dedicated, _) => Some(
                row()
                    .child(meta("New terminals start in the workspace root.".into()))
                    .into_any_element(),
            ),
            (Mode::Flexible, Some(directory)) => {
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
                        .child(
                            ui::button("terminal-folder-save", "Save", ui::Button::Primary)
                                .on_click(cx.listener(|section, _, _, cx| {
                                    if let Some((field, _)) = &section.editing {
                                        let typed = field.read(cx).value().to_owned();
                                        section.save(typed, cx);
                                    }
                                })),
                        )
                        .child(
                            ui::button("terminal-folder-cancel", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                        )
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
            _ => None,
        };
        if let Some(starts) = starts {
            card = card.child(
                div()
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(starts),
            );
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
