//! Where a profile's work and new terminals live: its workspace root on each
//! of its machines, which the owner may set for any of them from here once
//! Core has said what the folder would leave outside it, and the way back to a Flexible profile with no root.
//! Where a Flexible profile's new terminals start is each machine's own
//! setting, changed from its row under Machines.

use super::machines::Listed;
use super::ui;
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Connection, Error, Profile,
    access::Failure,
    operations,
    workspace::{
        Conflict, ConflictKind, Mode, PREFLIGHT_STALE, Preflight, Required, Resolution, Roots,
    },
};
use gpui::{
    Context, Entity, EventEmitter, SharedString, Subscription, Window, div, prelude::*, px,
};
use std::collections::BTreeMap;

enum Read {
    Loading,
    Unavailable(String),
    Shown(Roots),
}

/// A root being chosen for a machine of the profile.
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
                && said.conflicts.iter().all(|conflict| {
                    self.goes_with_agent(conflict) || self.answers.contains_key(&conflict.id)
                }))
    }

    /// Whether `conflict` is a grant of an agent to be forgotten, which
    /// takes its grants with it: Core needs no answer, and refuses some.
    fn goes_with_agent(&self, conflict: &Conflict) -> bool {
        conflict.kind == ConflictKind::Grant
            && self.preflight.conflicts.iter().any(|agent| {
                agent.kind == ConflictKind::Agent
                    && agent.name == conflict.name
                    && self.answers.get(&agent.id) == Some(&Resolution::Forget)
            })
    }

    /// The answers to set the root with.
    fn settled(&self) -> BTreeMap<String, Resolution> {
        let mut answers = self.answers.clone();
        for conflict in &self.preflight.conflicts {
            if self.goes_with_agent(conflict) {
                answers.remove(&conflict.id);
            }
        }
        answers
    }
}

pub(super) struct Section {
    connection: Option<Connection>,
    read: Read,
    /// What the profile's machines go by, by ID.
    names: BTreeMap<String, String>,
    rooting: Option<Rooting>,
    /// Going back to Flexible is being confirmed.
    loosening: bool,
    busy: bool,
    note: Option<String>,
    /// How many times the roots were asked for after the first, and which of
    /// these answers is shown: they can end out of order.
    asked: u64,
    taken: u64,
}

/// The profile's folders, once they were read again or changed from here.
pub(super) struct Folders(pub Roots);

impl EventEmitter<Folders> for Section {}

impl Section {
    /// Connect to the profile and read its roots on an I/O worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        super::connect_and_load(
            profile,
            |connection| {
                let roots = connection.workspace_roots()?;
                // Without the names, machines go by their IDs.
                let machines = connection.machines_with_membership().unwrap_or_default();
                Ok((roots, machines))
            },
            |section, read, cx| match read {
                Ok((connection, roots)) => {
                    let roots = roots.map(|(roots, machines)| {
                        // Machines read again meanwhile know better.
                        if section.connection.is_none() {
                            section.names = super::machine_names(&machines);
                            section.connection = Some(connection);
                        }
                        roots
                    });
                    section.take(0, roots, cx);
                }
                Err(_) if section.connection.is_some() => {}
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
            names: BTreeMap::new(),
            rooting: None,
            loosening: false,
            busy: false,
            note: None,
            asked: 0,
            taken: 0,
        }
    }

    /// The machines were read again: go by their names, and read their
    /// folders again too. An open field stays.
    pub(super) fn reload(&mut self, listed: &Listed, cx: &mut Context<Self>) {
        self.names = listed.names.clone();
        self.connection = Some(listed.connection.clone());
        self.asked += 1;
        let read = self.asked;
        let connection = listed.connection.clone();
        let work = cx
            .background_executor()
            .spawn(async move { connection.workspace_roots() });
        cx.spawn(async move |this, cx| {
            let roots = work.await;
            let _ = this.update(cx, |section, cx| {
                section.take(read, roots, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Take the answer of the read numbered `read`, unless what is shown is
    /// newer: of two answers by the revision, and a failure only of the last
    /// read asked for.
    fn take(&mut self, read: u64, roots: Result<Roots, Error>, cx: &mut Context<Self>) {
        let older = match (&roots, &self.read) {
            (Ok(roots), Read::Shown(held)) => roots.revision < held.revision,
            _ => read < self.taken,
        };
        if older {
            return;
        }
        self.taken = self.taken.max(read);
        match roots {
            Ok(roots) => {
                self.hold(roots.clone());
                cx.emit(Folders(roots));
            }
            Err(error) => self.read = Read::Unavailable(unread(error)),
        }
    }

    /// Show the folders as Core holds them after a change made here, unless a
    /// refresh meanwhile found a later one.
    fn show(&mut self, roots: Roots, cx: &mut Context<Self>) {
        if matches!(&self.read, Read::Shown(held) if held.revision > roots.revision) {
            return;
        }
        self.asked += 1;
        self.taken = self.asked;
        self.hold(roots.clone());
        cx.emit(Folders(roots));
    }

    /// Show `roots`. The open field of a machine that has left the profile
    /// closes: there is no row for it. So does the question about Flexible once
    /// Core would refuse it.
    fn hold(&mut self, roots: Roots) {
        let left = |rooting: &Rooting| roots.on(&rooting.machine_id).is_none();
        if self.rooting.as_ref().is_some_and(left) {
            self.rooting = None;
            self.note =
                Some("The machine you were setting a folder for has left the profile.".into());
        }
        self.loosening &= may_loosen(&roots);
        self.read = Read::Shown(roots);
    }

    /// Open a field for the root of the machine `machine_id`, holding
    /// `current`.
    fn choose_root(
        &mut self,
        machine_id: String,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| NameField::bare(current, window, cx).without_cancel_on_blur());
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

    /// Ask Core what the folder in the field would leave outside it as its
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
        if rooting.machine_id == connection.identity().installation_id
            && let Err(limit) = operations::check_local_path_length(&root)
        {
            self.note = Some(crate::desktop::profile_join::path_too_long_note(limit).to_string());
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

    /// Set the machine's root to the folder last checked, with the answers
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
            checked.settled(),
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
                        section.show(roots, cx);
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
                            if let Some(now) = now {
                                section.show(now, cx);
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

    /// A folder field is open, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.rooting.is_some() || self.loosening
    }

    /// Whether something sent from here is not answered.
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    /// Close the open field, unless something sent from it is under way.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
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
                if let Some(roots) = roots {
                    section.show(roots, cx);
                }
                section.note = note;
                cx.notify();
            });
        })
        .detach();
    }
}

/// Whether the profile can go back to Flexible: no machine must have a root.
fn may_loosen(roots: &Roots) -> bool {
    roots.workspace_mode == Mode::Dedicated && roots.roots.iter().all(|root| !root.root_required)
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
                "Folder for this profile\u{2019}s work",
                "Agents of this profile work inside this folder, one on each machine, and new terminals start there.",
            ));
        let root = match &self.read {
            Read::Loading => return body.child(ui::group_note("Reading where terminals start…")),
            Read::Unavailable(why) => return body.child(ui::group_note(why.clone())),
            Read::Shown(roots) => roots,
        };
        let this = self
            .connection
            .as_ref()
            .map(|connection| connection.identity().installation_id.as_str());
        let mode = root.workspace_mode;
        let mut card = ui::group_card();
        let (kind, said) = match mode {
            Mode::Dedicated => ("Dedicated", "Each machine has a folder of its own."),
            Mode::Flexible => ("Flexible", "Agents work wherever you grant them."),
            Mode::Unknown => ("Unknown", "Not known to this app"),
        };
        let idle = !self.busy && self.rooting.is_none() && !self.loosening;
        let loose = idle && self.connection.is_some() && may_loosen(root);
        card = card.child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_color(c.text)
                        .child(format!("Workspace root: {kind}")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .min_w_0()
                        .child(meta(said.into()))
                        .when(loose, |el| {
                            el.child(
                                ui::text_action("terminal-root-flexible", "Use Flexible").on_click(
                                    cx.listener(|section, _, _, cx| {
                                        section.loosening = true;
                                        section.note = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                ),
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
        // The field and what Core says of its folder, under its machine.
        let mut choosing = None;
        if let Some(rooting) = &self.rooting {
            let mut asked = div().flex().flex_col().child(
                row()
                    .child(div().text_color(c.text).child("Folder"))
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
                                    .debug_selector(|| "terminal-root-check".into())
                                    .on_click(cx.listener(|section, _, _, cx| section.check(cx))),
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
                asked = asked.child(note(match said.directory {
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
                    asked = asked.child(line(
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
                    if checked.goes_with_agent(conflict) {
                        continue;
                    }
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
                    asked = asked.child(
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
                    asked = asked.child(note(
                        "Choose what happens to each, or type a folder that holds them and check again. Forget removes the agent or the grant from the profile. For an agent, it also deletes its private folder on every machine: conversations, attachments, plugins and changes made there. A machine that is offline does it when it is back. That can't be undone. Your project files stay.",
                    ));
                }
                if checked.ready() && !self.busy {
                    asked = asked.child(
                        row().child(
                            ui::button("terminal-root-set", "Set folder", ui::Button::Primary)
                                .debug_selector(|| "terminal-root-set".into())
                                .on_click(cx.listener(|section, _, _, cx| section.set_root(cx))),
                        ),
                    );
                }
            }
            choosing = Some(asked);
        }
        // This machine first, then the others as Core lists them: a machine
        // with nobody at its screen is set up from here.
        let (mine, others): (Vec<_>, Vec<_>) = root
            .roots
            .iter()
            .partition(|entry| Some(entry.machine_id.as_str()) == this);
        for (index, entry) in mine.into_iter().chain(others).enumerate() {
            let here = Some(entry.machine_id.as_str()) == this;
            // Without its name, a machine goes by its ID.
            let name = self
                .names
                .get(&entry.machine_id)
                .cloned()
                .unwrap_or_else(|| {
                    crate::desktop::agent_groups::machine_display_name("", &entry.machine_id)
                });
            let folder = entry.root.clone().map(SharedString::from);
            let missing = folder.is_none() && entry.root_required;
            let id = |part: &str| SharedString::from(format!("terminal-root-{part}-{index}"));
            let mut shown = div().flex().items_center().gap(px(t.space.s8)).min_w_0();
            shown = match folder.clone() {
                // A long root is cut short: Copy gives all of it.
                Some(path) => shown.child(ui::mono(path.clone())).child(
                    ui::text_action(id("copy"), "Copy").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_string()))
                    }),
                ),
                None => shown.child(meta("No folder yet.".into())),
            };
            if idle && mode != Mode::Unknown && self.connection.is_some() {
                let machine_id = entry.machine_id.clone();
                // Core proposes a folder for a machine that has no root.
                let current = entry
                    .root
                    .as_deref()
                    .or(entry.suggested_root.as_deref())
                    .unwrap_or_default()
                    .to_owned();
                // A folder the profile can't do without is asked for.
                let control = match (missing, folder.is_some()) {
                    (true, _) => ui::button(id("change"), "Set the folder", ui::Button::Primary),
                    (_, true) => ui::text_action(id("change"), "Change"),
                    _ => ui::text_action(id("change"), "Set a folder"),
                };
                let named = id("change");
                shown = shown.child(control.debug_selector(move || named.to_string()).on_click(
                    cx.listener(move |section, _, window, cx| {
                        section.choose_root(machine_id.clone(), &current, window, cx)
                    }),
                ));
            }
            card = card.child(
                row()
                    .justify_between()
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(div().text_color(c.text).child(if here {
                        format!("{name} (this computer)")
                    } else {
                        name
                    }))
                    .child(shown),
            );
            if missing {
                card = card.child(note(match entry.reason {
                    Some(Required::SecondProfile) => {
                        "This machine serves another profile too, so this profile needs a folder of its own on it."
                    }
                    Some(Required::SecondMachine) => {
                        "The profile runs on more than one machine, so it needs a folder of its own on each."
                    }
                    _ => "This profile needs a folder of its own on this machine.",
                }));
            }
            if self
                .rooting
                .as_ref()
                .is_some_and(|rooting| rooting.machine_id == entry.machine_id)
            {
                card = card.children(choosing.take());
            }
        }
        // Core starts a Dedicated profile's terminals in each machine's own
        // root, and a Flexible one's in the folder set for the machine.
        let starts = match mode {
            Mode::Dedicated => Some(
                "New terminals start in this machine\u{2019}s workspace root, and in your home folder while it has none or its folder is missing.",
            ),
            Mode::Flexible => Some(
                "New terminals start in the folder chosen for each machine: open Settings on its row under Machines. With none chosen, they start in the folder that machine\u{2019}s agents share. Where the folder is missing, or its agents share none in your home folder, they start in your home folder.",
            ),
            Mode::Unknown => None,
        };
        if let Some(starts) = starts {
            card = card.child(
                div()
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(note(starts)),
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

    /// A server with nobody at its screen gets its folder from here.
    #[gpui::test]
    fn the_folder_of_another_machine_of_the_profile_is_shown_and_set(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::tests::{FakeCore, FakeReply};
        use serde_json::json;
        let server = FakeCore::start("roots");
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": [
                {"id": "far", "name": "server", "home": true, "state": "online"},
                {"id": "machine-roots", "name": "laptop", "home": false, "state": "online"},
            ]})),
        );
        let roots = |revision: u64, far: Option<&str>| {
            json!({"revision": revision, "workspace_mode": "dedicated", "roots": [
                {"machine_id": "far", "root": far, "root_required": true,
                 "reason": "second_machine", "suggested_root": "/home/u/team"},
                {"machine_id": "machine-roots", "root": "/Users/u/team", "root_required": true,
                 "reason": "second_machine", "suggested_root": null},
            ]})
        };
        server.route(
            "GET",
            "/api/profile/workspace-roots",
            FakeReply::ok(roots(4, None)),
        );
        server.route(
            "POST",
            "/api/profile/workspace-roots/preflight",
            FakeReply::ok(json!({
                "ok": true, "revision": 4, "directory": {"exists": false, "creatable": true},
                "conflicts": [], "overlaps": [],
            })),
        );
        server.route(
            "POST",
            "/api/profile/workspace-roots",
            FakeReply::ok(roots(5, Some("/home/u/team"))),
        );
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.refresh().unwrap();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{id} is drawn"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.refresh().unwrap();
        };
        // This machine first; the other one, without a folder, below it.
        click("terminal-root-change-1", cx);
        section.read_with(cx, |section, cx| {
            let rooting = section.rooting.as_ref().unwrap();
            assert_eq!(rooting.machine_id, "far");
            assert_eq!(rooting.field.read(cx).value(), "/home/u/team");
        });
        click("terminal-root-check", cx);
        click("terminal-root-set", cx);
        section.read_with(cx, |section, _| {
            assert!(section.rooting.is_none() && section.note.is_none());
            let Read::Shown(roots) = &section.read else {
                panic!("the roots stay shown");
            };
            assert_eq!(
                roots.on("far").unwrap().root.as_deref(),
                Some("/home/u/team")
            );
        });
        let sent: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|request| request.method == "POST")
            .map(|request| request.json())
            .collect();
        assert_eq!(
            sent,
            [
                json!({"machine_id": "far", "root": "/home/u/team"}),
                json!({"machine_id": "far", "root": "/home/u/team", "revision": 4,
                       "resolutions": {}}),
            ]
        );
    }

    #[gpui::test]
    fn the_field_of_a_machine_that_left_the_profile_closes(cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::{FakeCore, FakeReply};
        use serde_json::json;
        let server = FakeCore::start("left");
        let on = |revision: u64, machines: &[&str]| {
            let roots: Vec<_> = machines
                .iter()
                .map(|id| json!({"machine_id": id, "root": null, "root_required": true}))
                .collect();
            FakeReply::ok(
                json!({"revision": revision, "workspace_mode": "dedicated", "roots": roots}),
            )
        };
        let path = "/api/profile/workspace-roots";
        server.route("GET", path, on(1, &["machine-left", "far"]));
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let listed = Listed {
            connection: server.connection(),
            names: BTreeMap::new(),
        };
        section.update_in(cx, |section, window, cx| {
            section.choose_root("far".into(), "/ws", window, cx)
        });
        // A refresh that finds the machine still there leaves the field open.
        section.update(cx, |section, cx| section.reload(&listed, cx));
        cx.run_until_parked();
        assert!(section.read_with(cx, |section, _| section.rooting.is_some()));
        server.route("GET", path, on(2, &["machine-left"]));
        section.update(cx, |section, cx| section.reload(&listed, cx));
        cx.run_until_parked();
        section.read_with(cx, |section, _| {
            assert!(section.rooting.is_none());
            assert!(section.note.is_some(), "it is said why");
        });
    }

    /// Core refuses Flexible while a machine must have a root, as once another
    /// one joined.
    #[gpui::test]
    fn going_flexible_is_no_longer_asked_once_a_machine_must_have_a_root(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = crate::desktop::tests::FakeCore::start("loosening");
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.run_until_parked();
        let roots = |revision: u64, required: bool| -> Result<Roots, Error> {
            let roots = serde_json::json!({
                "revision": revision, "workspace_mode": "dedicated",
                "roots": [{"machine_id": "far", "root": null, "root_required": required}],
            });
            Ok(serde_json::from_value(roots).unwrap())
        };
        section.update(cx, |section, cx| {
            section.take(1, roots(1, false), cx);
            section.loosening = true;
            section.take(2, roots(2, false), cx);
            assert!(section.loosening, "still possible");
            section.take(3, roots(3, true), cx);
            assert!(!section.loosening, "Core would refuse it now");
        });
    }

    #[gpui::test]
    fn an_earlier_read_that_ends_later_changes_nothing(cx: &mut gpui::TestAppContext) {
        let server = crate::desktop::tests::FakeCore::start("order");
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.run_until_parked();
        let roots = |revision: u64| -> Result<Roots, Error> {
            let roots = serde_json::json!({
                "revision": revision, "workspace_mode": "dedicated", "roots": [],
            });
            Ok(serde_json::from_value(roots).unwrap())
        };
        section.update(cx, |section, cx| {
            let mut shown = |read, roots| {
                section.take(read, roots, cx);
                match &section.read {
                    Read::Shown(roots) => Some(roots.revision),
                    _ => None,
                }
            };
            assert_eq!(shown(2, roots(5)), Some(5));
            assert_eq!(shown(1, Err(Error::Unavailable)), Some(5));
            assert_eq!(shown(1, roots(4)), Some(5));
            // It saw a change the other one did not.
            assert_eq!(shown(1, roots(6)), Some(6));
            // Asked later, but answered from before that change.
            assert_eq!(shown(3, roots(5)), Some(6));
            assert_eq!(shown(3, Err(Error::Unavailable)), None);
            // The answer to a change made here, which a refresh overtook.
            section.take(4, roots(8), cx);
            section.show(roots(7).unwrap(), cx);
            assert!(matches!(&section.read, Read::Shown(held) if held.revision == 8));
        });
    }

    #[gpui::test]
    fn machines_of_one_name_are_told_apart_by_their_ids(cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::{FakeCore, FakeReply};
        use serde_json::json;
        let server = FakeCore::start("same");
        let (one, two) = ("1f".repeat(32), "07".repeat(32));
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": [
                {"id": "machine-same", "name": "laptop", "home": true, "state": "online"},
                {"id": one, "name": "server", "home": false, "state": "online"},
                {"id": two, "name": "server", "home": false, "state": "online"},
            ]})),
        );
        server.route(
            "GET",
            "/api/profile/workspace-roots",
            FakeReply::ok(
                json!({"revision": 1, "workspace_mode": "dedicated", "roots": [
                    {"machine_id": "machine-same", "root": "/ws"},
                    {"machine_id": one, "root": null, "root_required": true},
                    {"machine_id": two, "root": null, "root_required": true},
                ]}),
            ),
        );
        let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        section.read_with(cx, |section, _| {
            assert_eq!(section.names["machine-same"], "laptop");
            assert_eq!(section.names[&one], "server \u{b7} 1f1f1f1f");
            assert_eq!(section.names[&two], "server \u{b7} 07070707");
        });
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

        // A forgotten agent takes its grants with it: no answer of theirs is
        // needed, and one picked before is not sent.
        let agent = serde_json::json!({
            "id": "agent:1", "kind": "agent", "name": "worker", "path": "/out",
            "reason": "outside_root", "resolutions": ["forget", "adjust_root"],
        });
        let grant = conflict(&["upgrade_external_read_only", "forget"]);
        let mut together = checked(said(vec![agent, grant], serde_json::json!([])), None);
        together
            .answers
            .insert("grant:1".into(), Resolution::UpgradeExternalReadOnly);
        assert!(!together.ready());
        together
            .answers
            .insert("agent:1".into(), Resolution::Forget);
        assert!(together.ready());
        assert_eq!(
            together.settled(),
            BTreeMap::from([("agent:1".to_owned(), Resolution::Forget)])
        );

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
