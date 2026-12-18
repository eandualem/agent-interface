//! Where a profile's work and new terminals live: its workspace root on this
//! machine, which the owner may set once Core has said what the folder would
//! leave outside it, the way back to a Flexible profile with no root, and for
//! a Flexible profile the folder a new terminal starts in, which the owner
//! may set or leave to Core.

use super::ui;
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Connection, Error, Profile,
    access::Failure,
    workspace::{
        Conflict, ConflictKind, Mode, PREFLIGHT_STALE, Preflight, Required, Resolution, Roots,
    },
};
use gpui::{Context, Entity, SharedString, Subscription, Window, div, prelude::*, px};
use std::collections::BTreeMap;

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

/// A root being chosen for this machine.
struct Rooting {
    machine_id: String,
    field: Entity<NameField>,
    _events: Subscription,
    /// What Core said of the folder last checked, until the field moves on
    /// from it.
    checked: Option<Checked>,
}

/// A folder Core has checked as a root, and the answers picked so far.
struct Checked {
    root: String,
    preflight: Preflight,
    answers: BTreeMap<String, Resolution>,
}

impl Checked {
    /// An answer picked `before` stays while Core still offers it for the
    /// same conflict of the same folder. None is picked for the person: most
    /// of them remove something.
    fn new(root: String, preflight: Preflight, before: Option<Self>) -> Self {
        let mut answers = before
            .filter(|before| before.root == root)
            .map(|before| before.answers)
            .unwrap_or_default();
        answers.retain(|id, answer| {
            preflight
                .conflicts
                .iter()
                .any(|conflict| conflict.id == *id && conflict.resolutions.contains(answer))
        });
        Self {
            root,
            preflight,
            answers,
        }
    }

    /// Whether the root can be set: Core said so, or what stands in its way
    /// is conflicts alone and each has an answer, the folder being there or
    /// makeable and no other profile's root overlapping it. A refusal that
    /// names nothing to answer is not answered.
    fn ready(&self) -> bool {
        let said = &self.preflight;
        said.ok
            || (said
                .directory
                .is_none_or(|folder| folder.exists || folder.creatable)
                && said.overlaps.is_empty()
                && !said.conflicts.is_empty()
                && said
                    .conflicts
                    .iter()
                    .all(|conflict| self.answers.contains_key(&conflict.id)))
    }
}

pub(super) struct Section {
    connection: Option<Connection>,
    read: Read,
    editing: Option<(Entity<NameField>, Subscription)>,
    rooting: Option<Rooting>,
    /// Going back to Flexible is being confirmed.
    loosening: bool,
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
            rooting: None,
            loosening: false,
            busy: false,
            note: None,
        }
    }

    /// Open a field for the root of this machine, `machine_id`, holding
    /// `current`.
    fn choose_root(
        &mut self,
        machine_id: String,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| {
            NameField::bare(current, window, cx)
                .without_cancel_on_blur()
                .with_limit(PATH_LIMIT)
        });
        window.focus(&field.read(cx).focus.clone(), cx);
        let events = cx.subscribe_in(&field, window, |section, _, event, _, cx| match event {
            NameEvent::Save => section.check(cx),
            NameEvent::Cancel => section.close(cx),
            // Another folder is another question: what Core said of the last
            // one checked no longer stands.
            NameEvent::Changed(typed) => {
                if let Some(rooting) = &mut section.rooting
                    && rooting
                        .checked
                        .as_ref()
                        .is_some_and(|checked| checked.root != typed.trim())
                {
                    rooting.checked = None;
                    cx.notify();
                }
            }
        });
        self.editing = None;
        self.loosening = false;
        self.rooting = Some(Rooting {
            machine_id,
            field,
            _events: events,
            checked: None,
        });
        self.note = None;
        cx.notify();
    }

    /// Ask Core what the folder in the field would leave outside it as this
    /// machine's root. Nothing is changed.
    fn check(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), Some(rooting)) = (
            self.connection.clone().filter(|_| !self.busy),
            &self.rooting,
        ) else {
            return;
        };
        // An input method's unfinished text is not yet the folder.
        if rooting.field.read(cx).composing() {
            return;
        }
        let root = rooting.field.read(cx).value().trim().to_owned();
        if root.is_empty() {
            self.note = Some("Type a full folder path.".into());
            cx.notify();
            return;
        }
        let machine_id = rooting.machine_id.clone();
        self.busy = true;
        self.note = None;
        cx.notify();
        let work = cx.background_executor().spawn({
            let root = root.clone();
            async move { connection.check_workspace_root(&machine_id, &root) }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                if let Err(why) = section.checked(root, result, cx) {
                    section.note = Some(why);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Take what Core said of `root`, unless the field has since moved on
    /// from it. Gives whether its answers are now shown, which they are not
    /// for a folder the field has left, or why it couldn't be checked.
    fn checked(
        &mut self,
        root: String,
        result: Result<Preflight, Failure>,
        cx: &Context<Self>,
    ) -> Result<bool, String> {
        let Some(rooting) = self
            .rooting
            .as_mut()
            .filter(|rooting| rooting.field.read(cx).value().trim() == root)
        else {
            return Ok(false);
        };
        match result {
            Ok(preflight) => {
                rooting.checked = Some(Checked::new(root, preflight, rooting.checked.take()));
                Ok(true)
            }
            Err(failure) => {
                rooting.checked = None;
                Err(unsaved(failure))
            }
        }
    }

    /// Pick `answer` for the conflict `id` of the folder last checked.
    fn answer(&mut self, id: String, answer: Resolution, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(checked) = self
            .rooting
            .as_mut()
            .and_then(|rooting| rooting.checked.as_mut())
        {
            checked.answers.insert(id, answer);
            cx.notify();
        }
    }

    /// Set this machine's root to the folder last checked, with the answers
    /// picked, and show the roots Core holds after.
    fn set_root(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), Some(rooting)) = (
            self.connection.clone().filter(|_| !self.busy),
            &self.rooting,
        ) else {
            return;
        };
        let Some(checked) = rooting.checked.as_ref().filter(|checked| checked.ready()) else {
            return;
        };
        let (machine_id, root, revision, answers) = (
            rooting.machine_id.clone(),
            checked.root.clone(),
            checked.preflight.revision,
            checked.answers.clone(),
        );
        self.busy = true;
        self.note = None;
        cx.notify();
        let work = cx.background_executor().spawn({
            let root = root.clone();
            async move {
                let result = connection.set_workspace_root(&machine_id, &root, revision, &answers);
                // Core applies the answers one by one, so after a failure
                // some may be done: it is asked again what is left, and what
                // the roots are now.
                let after = result.is_err().then(|| {
                    (
                        connection.check_workspace_root(&machine_id, &root),
                        connection.workspace_roots().ok(),
                    )
                });
                (result, after)
            }
        });
        cx.spawn(async move |this, cx| {
            let (result, after) = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                match result {
                    Ok(roots) => {
                        if let Read::Shown(held, _) = &mut section.read {
                            *held = roots;
                        }
                        // A folder typed while it was sent stays to be checked.
                        if section
                            .rooting
                            .as_ref()
                            .is_none_or(|rooting| rooting.field.read(cx).value().trim() == root)
                        {
                            section.rooting = None;
                        }
                    }
                    Err(failure) => {
                        let mut shown = Ok(false);
                        if let Some((again, now)) = after {
                            if let (Some(now), Read::Shown(held, _)) = (now, &mut section.read) {
                                *held = now;
                            }
                            shown = section.checked(root, again, cx);
                        }
                        section.note = Some(unset(failure, shown));
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
        self.rooting = None;
        self.note = None;
        cx.notify();
    }

    /// A folder field is open, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.editing.is_some() || self.rooting.is_some() || self.loosening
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

    /// Close the open field, unless something sent from it is under way.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.editing = None;
        self.rooting = None;
        self.loosening = false;
        self.note = None;
        cx.notify();
    }

    /// Take the profile back to Flexible, and show the roots Core holds after.
    fn loosen(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone().filter(|_| !self.busy) else {
            return;
        };
        self.busy = true;
        self.note = None;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let result = connection.use_flexible_workspaces();
            // Core may have made a change whose answer was lost.
            let now = match &result {
                Ok(_) => None,
                Err(_) => connection.workspace_roots().ok(),
            };
            (result, now)
        });
        cx.spawn(async move |this, cx| {
            let (result, now) = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                section.loosening = false;
                let (roots, note) = match result {
                    Ok(roots) => (Some(roots), None),
                    Err(failure) => (now, Some(unsaved(failure))),
                };
                if let (Some(roots), Read::Shown(held, _)) = (roots, &mut section.read) {
                    *held = roots;
                }
                section.note = note;
                cx.notify();
            });
        })
        .detach();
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

/// Why the root may not have been set. The folder is checked again after,
/// so the person looks its answers over before setting it. `shown` is
/// whether those answers are shown: not for a folder the field has since
/// left, which there is nothing to set again of, and its error is why that
/// check failed too, which leaves only checking it again.
fn unset(failure: Failure, shown: Result<bool, String>) -> String {
    let stale = matches!(&failure, Failure::Refused(refused) if refused.code == PREFLIGHT_STALE);
    let why = if stale {
        "The profile changed after this folder was checked.".to_owned()
    } else {
        unsaved(failure)
    };
    match shown {
        Err(unchecked) => {
            format!("{why} Checking the folder again failed too: {unchecked} Check it again.")
        }
        Ok(true) if stale => format!("{why} Look over what it leaves outside, then set it again."),
        Ok(_) => why,
    }
}

/// What a root would leave outside it, in words.
fn conflict_words(conflict: &Conflict) -> String {
    let Conflict { name, path, .. } = conflict;
    match conflict.kind {
        ConflictKind::Agent => format!("Agent {name} works in {path}, outside this root."),
        ConflictKind::Grant => format!("Agent {name} is granted {path}, outside this root."),
        ConflictKind::Setting => format!("The setting {name} lists {path}, outside this root."),
        ConflictKind::Unknown => format!("{name}: {path} is outside this root."),
    }
}

/// An answer Core takes, as a choice; none for one made by editing the
/// folder or one this version does not know.
fn answer_words(answer: Resolution) -> Option<&'static str> {
    match answer {
        Resolution::Forget => Some("Forget"),
        Resolution::UpgradeExternalReadOnly => Some("Keep read-only"),
        Resolution::OmitSetting => Some("Leave out"),
        Resolution::AdjustRoot | Resolution::Unknown => None,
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
        let line = |text: SharedString| {
            div()
                .px(px(t.space.s14))
                .py(px(t.space.s8))
                .child(meta(text))
        };
        let note = |text: &'static str| line(text.into());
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
        let entry = self
            .connection
            .as_ref()
            .and_then(|connection| root.on(&connection.identity().installation_id));
        let (mode, here) = (
            root.workspace_mode,
            entry.and_then(|here| here.root.as_deref()),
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
                .child({
                    let shown = div().flex().items_center().gap(px(t.space.s8)).min_w_0();
                    let shown = if mode == Mode::Dedicated && here.is_some() {
                        // A long root is cut short: Copy gives all of it.
                        let path = said.clone();
                        shown.child(ui::mono(said)).child(
                            ui::text_action("terminal-root-copy", "Copy").on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        path.to_string(),
                                    ))
                                },
                            ),
                        )
                    } else {
                        shown.child(meta(said))
                    };
                    // Core proposes a folder for a machine that has no root.
                    let idle = !self.busy && self.rooting.is_none() && !self.loosening;
                    let offered = entry.filter(|_| mode != Mode::Unknown && idle);
                    // Flexible is open only while no machine must have a root.
                    let loose = idle
                        && mode == Mode::Dedicated
                        && self.connection.is_some()
                        && root.roots.iter().all(|root| !root.root_required);
                    shown
                        .when_some(offered, |shown, entry| {
                            let machine_id = entry.machine_id.clone();
                            let current = here
                                .or(entry.suggested_root.as_deref())
                                .unwrap_or_default()
                                .to_owned();
                            shown.child(
                                ui::text_action(
                                    "terminal-root-change",
                                    if here.is_some() {
                                        "Change"
                                    } else {
                                        "Set a root"
                                    },
                                )
                                .on_click(cx.listener(
                                    move |section, _, window, cx| {
                                        section.choose_root(
                                            machine_id.clone(),
                                            &current,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                        })
                        .when(loose, |shown| {
                            shown.child(
                                ui::text_action("terminal-root-flexible", "Use Flexible").on_click(
                                    cx.listener(|section, _, _, cx| {
                                        section.loosening = true;
                                        section.note = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                }),
        );
        if self.loosening {
            card = card.child(
                row()
                    .justify_between()
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(div().flex_1().min_w(px(200.)).child(meta(
                        "A Flexible profile has no workspace root: agents work wherever you grant them.".into(),
                    )))
                    .when(!self.busy, |el| {
                        el.child(
                            ui::button("terminal-root-loosen", "Use Flexible", ui::Button::Primary)
                                .on_click(cx.listener(|section, _, _, cx| section.loosen(cx))),
                        )
                        .child(
                            ui::button("terminal-root-keep", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                        )
                    }),
            );
        }
        if let Some(entry) = entry.filter(|entry| entry.root_required && here.is_none()) {
            card = card.child(note(match entry.reason {
                Some(Required::SecondProfile) => {
                    "This machine serves another profile too, so this profile needs a workspace root here."
                }
                Some(Required::SecondMachine) => {
                    "The profile runs on more than one machine, so it needs a workspace root on this one."
                }
                _ => "This machine needs a workspace root.",
            }));
        }
        if let Some(rooting) = &self.rooting {
            let mut choosing = div()
                .flex()
                .flex_col()
                .border_t(px(t.size.hairline))
                .border_color(c.line)
                .child(
                    row()
                        .child(div().text_color(c.text).child("Root on this machine"))
                        .child(
                            div().flex_1().min_w(px(200.)).child(
                                ui::setup_field(rooting.field.read(cx).focus.is_focused(window))
                                    .child(rooting.field.clone()),
                            ),
                        )
                        .when(!self.busy, |el| {
                            el.when(rooting.checked.is_none(), |el| {
                                el.child(
                                    ui::button("terminal-root-check", "Check", ui::Button::Primary)
                                        .on_click(
                                            cx.listener(|section, _, _, cx| section.check(cx)),
                                        ),
                                )
                            })
                            .child(
                                ui::button("terminal-root-cancel", "Cancel", ui::Button::Secondary)
                                    .on_click(cx.listener(|section, _, _, cx| section.close(cx))),
                            )
                        }),
                );
            if let Some(checked) = &rooting.checked {
                let said = &checked.preflight;
                choosing = choosing.child(note(match said.directory {
                    Some(folder) if folder.exists => "The folder exists.",
                    Some(folder) if folder.creatable => {
                        "The folder isn\u{2019}t there yet: Agent Interface Core makes it."
                    }
                    Some(_) => {
                        "The folder isn\u{2019}t there and can\u{2019}t be made. Type another."
                    }
                    None => "Agent Interface Core can\u{2019}t look at this folder from here.",
                }));
                for overlap in &said.overlaps {
                    choosing = choosing.child(line(
                        match &overlap.root {
                            Some(root) => format!(
                                "It overlaps {root}, the root of another profile ({}). Type a folder apart from it.",
                                overlap.profile_id
                            ),
                            None => format!(
                                "It overlaps the root of another profile ({}). Type a folder apart from it.",
                                overlap.profile_id
                            ),
                        }
                        .into(),
                    ));
                }
                for (index, conflict) in said.conflicts.iter().enumerate() {
                    let picked = checked.answers.get(&conflict.id).copied();
                    let mut choices = ui::pill_group();
                    let mut offered = false;
                    for (nth, answer) in conflict.resolutions.iter().copied().enumerate() {
                        let Some(words) = answer_words(answer) else {
                            continue;
                        };
                        offered = true;
                        let id = conflict.id.clone();
                        choices = choices.child(
                            ui::choice_pill(
                                format!("terminal-root-answer-{index}-{nth}"),
                                words,
                                picked == Some(answer),
                            )
                            .on_click(cx.listener(
                                move |section, _, _, cx| section.answer(id.clone(), answer, cx),
                            )),
                        );
                    }
                    choosing = choosing.child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(200.))
                                    .child(meta(conflict_words(conflict).into())),
                            )
                            .child(if offered {
                                choices
                            } else {
                                meta("Type a root that holds it.".into())
                            }),
                    );
                }
                if !said.conflicts.is_empty() {
                    choosing = choosing.child(note(
                        "Choose what happens to each, or type a folder that holds them and check again. Forget removes the agent or the grant from the profile.",
                    ));
                }
                if checked.ready() && !self.busy {
                    choosing = choosing.child(
                        row().child(
                            ui::button("terminal-root-set", "Set root", ui::Button::Primary)
                                .on_click(cx.listener(|section, _, _, cx| section.set_root(cx))),
                        ),
                    );
                }
            }
            card = card.child(choosing);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(preflight: serde_json::Value, before: Option<Checked>) -> Checked {
        Checked::new(
            "/ws".into(),
            serde_json::from_value(preflight).unwrap(),
            before,
        )
    }

    #[test]
    fn a_root_is_set_only_once_every_conflict_has_an_answer_core_still_takes() {
        let conflict = |resolutions: &[&str]| {
            serde_json::json!({
                "id": "grant:1", "kind": "grant", "name": "worker", "path": "/out",
                "reason": "outside_root", "resolutions": resolutions,
            })
        };
        let said = |conflicts: Vec<serde_json::Value>, overlaps: serde_json::Value| {
            serde_json::json!({
                "ok": false, "revision": 2,
                "directory": {"exists": false, "creatable": true},
                "conflicts": conflicts, "overlaps": overlaps,
            })
        };
        let both = conflict(&["upgrade_external_read_only", "forget", "adjust_root"]);
        let mut first = checked(said(vec![both.clone()], serde_json::json!([])), None);
        assert!(!first.ready());
        first
            .answers
            .insert("grant:1".into(), Resolution::UpgradeExternalReadOnly);
        first
            .answers
            .insert("agent:gone".into(), Resolution::Forget);
        assert!(first.ready());

        // Checked again, the answer stays while Core still offers it, and an
        // answer to a conflict that is gone is dropped.
        let again = checked(said(vec![both], serde_json::json!([])), Some(first));
        assert_eq!(
            again.answers,
            BTreeMap::from([("grant:1".to_owned(), Resolution::UpgradeExternalReadOnly)])
        );
        let narrowed = checked(
            said(vec![conflict(&["forget"])], serde_json::json!([])),
            Some(again),
        );
        assert!(narrowed.answers.is_empty() && !narrowed.ready());

        // A refusal that names nothing to answer is not ready to be set.
        let mut bare = said(vec![], serde_json::json!([]));
        bare["directory"] = serde_json::Value::Null;
        assert!(!checked(bare, None).ready());

        // Both the refusal and the check that failed after it are said.
        let stale = Failure::Refused(
            serde_json::from_value(serde_json::json!({
                "code": PREFLIGHT_STALE, "message": "stale",
            }))
            .unwrap(),
        );
        let both = unset(
            stale.clone(),
            Err("Couldn't reach the profile's service.".into()),
        );
        assert!(both.contains("changed after") && both.contains("Couldn't reach"));
        assert!(!both.contains("set it again") && both.ends_with("Check it again."));
        assert!(unset(stale.clone(), Ok(true)).ends_with("then set it again."));
        // A folder the field has left is not said to be set again.
        assert!(unset(stale, Ok(false)).ends_with("after this folder was checked."));

        // Another profile's root in the way has no answer but another folder.
        let overlapping = checked(
            said(
                vec![],
                serde_json::json!([{"profile_id": "p", "root": "/ws/other"}]),
            ),
            None,
        );
        assert!(!overlapping.ready());
    }
}
