//! What moves of the home left on the profile's machines: listed on the page of
//! every machine, and deleted on the page of the home, one at a time, once the
//! person has read what goes.
//!
//! Each press sends one deletion under an ID of its own. It names one very copy,
//! so another press after an unknown outcome deletes nothing else. Every page of
//! the profile waits for its answer, and for a list read after that.

use agent_interface_roster::profiles::{
    home_move::{CopyKind, HomeCopy, HomeMoves, Undeleted},
    machines::MachineEntry,
};
use gpui::{App, Context, Div, div, prelude::*, px};

use super::{Section, UnansweredMoves, button, copy, request, says_home_moves, ui};
use crate::desktop::{
    design::{colors, tokens},
    views::byte_size,
};

/// The deletions of a profile's copies, whichever page sent them. Only one is on its
/// way at a time, and none is sent again under its ID.
#[derive(Default)]
pub(super) struct Deletions {
    /// The machine whose copy is being deleted.
    on: Option<String>,
    /// How many were answered while the app runs.
    answered: u64,
}

#[derive(Default)]
pub(super) struct CopiesFlow {
    /// The copy in question, and the machine that holds it.
    pub(super) asked: Option<(String, HomeCopy)>,
    /// This page sent the deletion on its way, and says how it ended.
    deleting: bool,
    /// The deletions answered as far as this page knows.
    answered: u64,
    /// A deletion was answered, and the machines shown were read before that.
    outdated: bool,
    pub(super) note: Option<Note>,
}

/// What is said of a deletion.
pub(super) struct Note {
    said: String,
    /// The copy meant, where its machine held another of its kind: once one of them
    /// is gone, the other could be taken for it.
    meant: Option<Meant>,
}

struct Meant {
    machine: String,
    copy: HomeCopy,
    /// What told it from the other.
    ending: String,
}

impl Section {
    /// Whether this page still has to say how a deletion ended.
    pub(in super::super) fn deleting_copy(&self) -> bool {
        self.home_move.copies.deleting
    }

    fn deletions<'a>(&self, cx: &'a App) -> Option<&'a Deletions> {
        let kept = cx.try_global::<UnansweredMoves>()?;
        kept.deletions.get(&self.profile_id)
    }

    /// The machine whose copy is being deleted, from whichever page.
    fn deleting_on<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.deletions(cx)?.on.as_deref()
    }

    /// Know the deletions answered until now. Whether there are more than before.
    pub(in super::super) fn know_deletions(&mut self, cx: &App) -> bool {
        let answered = self.deletions(cx).map_or(0, |all| all.answered);
        std::mem::replace(&mut self.home_move.copies.answered, answered) != answered
    }

    /// A deletion was sent or answered. After an answer the machines are read again.
    pub(super) fn deletions_changed(&mut self, cx: &mut Context<Self>) {
        if self.know_deletions(cx) {
            self.home_move.copies.outdated = true;
            self.reload_machines_only(cx);
        }
    }

    /// The first list is shown. A deletion answered while it was read found no
    /// connection to read another with.
    pub(in super::super) fn first_copies_listed(&mut self, cx: &mut Context<Self>) {
        if self.home_move.copies.outdated {
            self.reload_machines_only(cx);
        }
    }

    /// The person reads the machines again, so what was said of a deletion is over.
    pub(in super::super) fn copies_refreshed(&mut self) {
        self.home_move.copies.note = None;
    }

    fn deletes_copies(&self, cx: &App) -> bool {
        self.home_at_rest(cx) && self.deleting_on(cx).is_none() && !self.home_move.copies.outdated
    }

    /// The machines were read, and nothing was deleted since that read began.
    pub(in super::super) fn copies_listed(&mut self) {
        self.home_move.copies.outdated = false;
    }

    /// What is said of a deletion, with what the list says now of the copy meant.
    fn copy_note(&self) -> Option<String> {
        let flow = &self.home_move.copies;
        let Note { said, meant } = flow.note.as_ref()?;
        let Some(Meant {
            machine,
            copy,
            ending,
        }) = meant
        else {
            return Some(said.clone());
        };
        let held = self.machine_entry(machine).filter(|_| !flow.outdated);
        let held = held.and_then(|entry| entry.home_copies.as_deref());
        let same = |other: &HomeCopy| other.kind == copy.kind && other.move_id == copy.move_id;
        let which = match held.map(|held| held.iter().any(same)) {
            None => format!("It was the one of move {ending}."),
            Some(true) => format!("The copy of move {ending} is still listed."),
            Some(false) => {
                format!("The copy of move {ending} isn\u{2019}t listed any more: it is gone.")
            }
        };
        Some(format!("{said} {which}"))
    }

    fn ask_to_delete(&mut self, machine: String, copy: HomeCopy) {
        self.home_move.close_check();
        self.home_move.copies.note = None;
        self.home_move.copies.asked = Some((machine, copy));
    }

    fn confirm_copy_deletion(&mut self, cx: &mut Context<Self>) {
        if !self.deletes_copies(cx) {
            return;
        }
        let Some((machine, copy)) = self.home_move.copies.asked.take() else {
            return;
        };
        let (Some(connection), Some(deletion)) = (self.connection.clone(), copy.deletion(&machine))
        else {
            return;
        };
        let held = self.machine_entry(&machine);
        let held = held.and_then(|entry| entry.home_copies.as_deref());
        let held = held.unwrap_or_default();
        if !held.contains(&copy) {
            self.home_move.copies.note = Some(Note {
                said: "That copy isn\u{2019}t listed as it was, so nothing was deleted.".into(),
                meant: None,
            });
            return;
        }
        let meant = copy::move_ending(&copy, held).map(|ending| Meant {
            machine: machine.clone(),
            ending: ending.to_owned(),
            copy: copy.clone(),
        });
        let request_id = uuid::Uuid::now_v7().simple().to_string();
        let profile = self.profile_id.clone();
        self.home_move.copies.deleting = true;
        deletion_sent(cx, &profile, &machine);
        let work = request(cx.background_executor(), move || {
            connection.delete_home_copy(&deletion, &request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Whether or not the page is still open.
            cx.update(|cx| deletion_answered(cx, &profile));
            let _ = this.update(cx, |section, cx| {
                section.home_move.copies.deleting = false;
                section.home_move.copies.note = match &outcome {
                    Ok(()) => None,
                    Err(Undeleted::Unknown(said)) => {
                        let said = if said.trim().is_empty() {
                            format!(
                                "Whether the copy on {} was deleted isn\u{2019}t known. If it is \
                                 still listed, you can delete it again.",
                                section.machine_called(&machine)
                            )
                        } else {
                            said.clone()
                        };
                        Some(Note { said, meant })
                    }
                    Err(Undeleted::Refused(error)) => Some(Note {
                        said: copy::action_error(error, "deleting the copy"),
                        meant: None,
                    }),
                };
                if matches!(&outcome, Err(Undeleted::Refused(error)) if says_home_moves(error)) {
                    section.home_moves(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What moves left on the machine in row `index`, as far as Core says. It
    /// stands below the row's actions, which leave too little room beside them.
    pub(in super::super) fn copy_lines(
        &self,
        index: usize,
        entry: &MachineEntry,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let line = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let machine = &entry.machine.id;
        let copies = entry.home_copies.as_deref().unwrap_or_default();
        let offered = self.deletes_copies(cx);
        let mut lines: Vec<Div> = Vec::new();
        for (nth, copy) in copies.iter().enumerate() {
            let delete = (offered && copy.deletion(machine).is_some()).then(|| {
                let id = format!("machine-copy-delete-{index}-{nth}");
                let (machine, copy) = (machine.clone(), copy.clone());
                ui::text_action(id.clone(), "Delete")
                    .debug_selector(move || id)
                    .on_click(cx.listener(move |section, _, _, cx| {
                        section.ask_to_delete(machine.clone(), copy.clone());
                        cx.notify();
                    }))
            });
            lines.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s4))
                    .child(line(listed_as(copy, copies)))
                    .children(delete),
            );
        }
        let elsewhere = self
            .connection
            .as_ref()
            .is_some_and(|connection| !connection.home() && !self.home_move.following);
        if elsewhere && copies.iter().any(|copy| copy.deletion(machine).is_some()) {
            let mut entries = self.machine_entries().iter();
            if let Some(home) = entries.find(|entry| entry.machine.home == Some(true)) {
                let home = self.machine_called(&home.machine.id);
                lines.push(
                    line(format!(
                        "To delete a copy, open this page on {home}, the home."
                    ))
                    .debug_selector(move || format!("machine-copies-elsewhere-{index}")),
                );
            }
        }
        let below = div().w_full().flex().flex_col().gap(px(t.space.s2));
        (!lines.is_empty()).then(|| below.children(lines))
    }

    /// The question before a copy is deleted, and what became of the deletion.
    pub(in super::super) fn copy_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let title =
            |text: String| ui::text(div().text_color(c.text), &t.text.group_title).child(text);
        let line =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let row = || div().flex().flex_wrap().items_center().gap(px(t.space.s8));
        let flow = &self.home_move.copies;
        if let Some(machine) = self.deleting_on(cx) {
            let on = self.machine_called(machine);
            return Some(
                ui::info_card().child(title(format!("Deleting the copy on {on}\u{2026}"))),
            );
        }
        if let Some((machine, copy)) = &flow.asked
            && self.home_at_rest(cx)
        {
            let on = self.machine_called(machine);
            let held = self.machine_entry(machine);
            let held = held.and_then(|entry| entry.home_copies.as_deref());
            let called = copy::copy_called(copy, &on, held.unwrap_or_default());
            return Some(
                ui::info_card()
                    .child(title(format!("Delete {called}?")))
                    .child(line(consequence(copy, &on), c.muted))
                    .child(
                        row()
                            .child(button(
                                "copy-delete-confirm",
                                "Delete the copy",
                                ui::Button::Danger,
                                Self::confirm_copy_deletion,
                                cx,
                            ))
                            .child(button(
                                "copy-delete-cancel",
                                "Cancel",
                                ui::Button::Quiet,
                                |section, _| section.home_move.copies.asked = None,
                                cx,
                            )),
                    ),
            );
        }
        let note = self.copy_note()?;
        Some(
            ui::info_card()
                .child(line(note, c.attention_text))
                .child(row().child(button(
                    "copy-note-dismiss",
                    "Dismiss",
                    ui::Button::Quiet,
                    |section, _| section.home_move.copies.note = None,
                    cx,
                ))),
        )
    }

    /// What to know of the copies on `machine` before it is disconnected. That
    /// deletes nothing there, and the home reaches no machine that isn't a member.
    pub(in super::super) fn copies_before_disconnect(
        &self,
        machine: &str,
        cx: &App,
    ) -> Vec<String> {
        let Some(entry) = self.machine_entry(machine) else {
            return Vec::new();
        };
        let name = self.machine_called(machine);
        let Some(copies) = &entry.home_copies else {
            let connection = self.connection.as_ref();
            let untold = connection.is_some_and(|connection| connection.home_moves_listed())
                && !matches!(
                    self.home_move.latest,
                    Some(HomeMoves::NoneYet | HomeMoves::Unsupported)
                );
            let text = format!(
                "{name} may keep copies from a move of the home that can\u{2019}t be seen now."
            );
            return untold.then_some(text).into_iter().collect();
        };
        let offered = self.deletes_copies(cx);
        let mut lines = Vec::new();
        for copy in copies {
            let what = copy::copy_called(copy, "it", copies);
            let mut line = format!("{name} still holds {what}, {}.", byte_size(copy.bytes));
            if copy.kind == CopyKind::SetAside {
                line = format!("{line} {}", copy::ONLY_COPY);
            }
            if offered && copy.deletion(machine).is_some() {
                line.push_str(" Delete it first if you don\u{2019}t need it.");
            }
            lines.push(line);
        }
        let stay = match copies.len() {
            0 => return lines,
            1 => "It stays",
            _ => "They stay",
        };
        lines.push(format!(
            "{stay} on {name} after the disconnect and can be deleted only once {name} has joined \
             this profile again."
        ));
        lines
    }
}

/// A copy on `machine` is being deleted, for every page of `profile`.
fn deletion_sent(cx: &mut App, profile: &str, machine: &str) {
    let kept = cx.default_global::<UnansweredMoves>();
    let deletions = kept.deletions.entry(profile.to_owned()).or_default();
    deletions.on = Some(machine.to_owned());
}

/// The deletion was answered, whatever the answer.
fn deletion_answered(cx: &mut App, profile: &str) {
    let kept = cx.default_global::<UnansweredMoves>();
    let deletions = kept.deletions.entry(profile.to_owned()).or_default();
    deletions.on = None;
    deletions.answered += 1;
}

/// What the row of a machine that holds `copies` says of `copy`.
fn listed_as(copy: &HomeCopy, copies: &[HomeCopy]) -> String {
    let what = match copy.kind {
        CopyKind::BeforeMove => "Kept when the home moved",
        CopyKind::SetAside => "Finished copy of a move that failed",
        CopyKind::Other(_) => "Left by a move of the home",
    };
    let apart = copy::told_apart(copy, copies);
    format!("{what}{apart}: {}", byte_size(copy.bytes))
}

/// What deleting `copy` from the machine `on` means.
fn consequence(copy: &HomeCopy, on: &str) -> String {
    let rest = match copy.kind {
        CopyKind::SetAside => copy::ONLY_COPY,
        _ => "The profile as it is now stays.",
    };
    let size = byte_size(copy.bytes);
    format!("This frees {size} on {on} and can\u{2019}t be undone. {rest}")
}

#[cfg(test)]
mod tests;
