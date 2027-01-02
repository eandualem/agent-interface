//! A conversation about the code in a worktree. It takes text before Core knows of
//! the worktree and gets its ID once Core was told, which is when it is first open. A
//! message names the file, or the lines of it, that the person chose; the draft keeps
//! that with its text.

use std::{cell::Cell, rc::Rc, time::Instant};

use agent_interface_roster::{
    conversations::{
        self as stored, Kind,
        code::{self, Place, Side, Worktree},
    },
    profiles::Connection,
};
use gpui::{Context, Window, prelude::*};

use super::{Conversation, ConversationEvent, DraftBinding, Stored};
use crate::desktop::{
    agent_status::LiveAgents,
    components as ui,
    design::{colors, tokens},
    drafts::{self, DiscussionKey, DraftKey},
};

/// What only a conversation about code has.
pub(super) struct About {
    connection: Connection,
    worktree: Worktree,
    /// Core is being told of the worktree, or that it is gone. Never of both at once, as
    /// the last of them counts.
    asking: bool,
    /// When it was last told of the worktree.
    pub(super) asked_at: Option<Instant>,
    /// The profile's Core keeps no conversations about code.
    too_old: bool,
    /// The worktree's folder is gone.
    gone: bool,
    /// Core was told that the worktree is gone, and whether it has answered: it can have
    /// heard that all the same. It takes no message before it is told of the worktree again.
    removed: Option<bool>,
    /// The lines chosen in a file with changes that are not saved. The agent reads the
    /// file on the disk, where they can be others, so no message names them.
    unsaved: Option<(usize, usize)>,
    /// The person wants to ask another agent. Ask [`Conversation::is_choosing`], as the
    /// others can be gone since.
    choosing: bool,
}

const TOO_OLD: &str = "This profile's Core can't keep conversations about code yet.";
/// Why nothing is sent where the folder is gone.
pub(super) const GONE: &str = "This worktree's folder is gone, so nothing can be sent.";
const NOBODY: &str = "No agent works in this worktree.";

/// How many of the files that an agent changed stand under its answer.
const FILES: usize = 12;

impl Conversation {
    /// The conversation about the code in `worktree`, closed. Core is asked for
    /// nothing before it is open.
    pub fn about_code(
        agents: LiveAgents,
        connection: Connection,
        worktree: Worktree,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::unbound(visible, window, cx);
        conversation.agents = agents;
        let origin = connection.identity().clone();
        let (common, path) = worktree.folders();
        let binding = DraftBinding {
            store: drafts::code_store(&origin.profile_id),
            origin,
            key: DraftKey::Discussion(DiscussionKey::worktree(common, path)),
            // Code has none.
            revision_id: None,
            revision_label: None,
        };
        conversation.code = Some(About {
            connection,
            worktree,
            asking: false,
            asked_at: None,
            too_old: false,
            gone: false,
            removed: None,
            unsaved: None,
            choosing: false,
        });
        conversation.attach_draft_binding(binding, cx);
        conversation
    }

    /// Point the next message at `place`, whatever is written of it already.
    /// `unsaved` are the lines chosen in a file with changes that are not saved,
    /// which `place` leaves out until the person saves it.
    pub fn point_at(
        &mut self,
        place: Place,
        unsaved: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        self.put_place(Some(stored::Anchor {
            label: Some(label(&place)),
            code: Some(Box::new(place)),
            ..stored::Anchor::default()
        }));
        if let Some(about) = &mut self.code {
            about.unsaved = unsaved;
        }
        self.persist_draft_metadata(cx);
        cx.notify();
    }

    /// What the next message points at, and whether lines of it are offered once the
    /// file is saved.
    pub fn points_at(&self) -> Option<(&Place, bool)> {
        let place = self.place.as_ref()?.code.as_deref()?;
        Some((place, self.code.as_ref()?.unsaved.is_some()))
    }

    /// Say whether the worktree's folder is gone. What was said there can still be
    /// read, and nothing is written.
    pub fn set_gone(&mut self, gone: bool, cx: &mut Context<Self>) {
        let Some(about) = self.code.as_mut().filter(|about| about.gone != gone) else {
            return;
        };
        about.gone = gone;
        if !gone {
            self.read_now(cx);
        }
        self.redraw(cx);
    }

    /// Tell Core that the worktree is gone for good, on an I/O worker, unless it knows
    /// that or was never told of the worktree. Whether it is told now.
    pub fn tell_removed(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(stored), Some(about)) = (&self.stored, &mut self.code) else {
            return false;
        };
        if about.asking || about.removed == Some(true) {
            return false;
        }
        (about.asking, about.removed) = (true, Some(false));
        let (connection, (_, _, id)) = (about.connection.clone(), stored.bound.thread());
        self.set_gone(true, cx);
        let worker = cx
            .background_executor()
            .spawn(async move { code::remove(&connection, &id) });
        cx.spawn(async move |this, cx| {
            let is_told = worker.await.is_ok();
            let _ = this.update(cx, |conversation, cx| {
                if let Some(about) = &mut conversation.code {
                    (about.asking, about.removed) = (false, Some(is_told));
                }
                // It can be there again by now.
                conversation.register(cx);
            });
        })
        .detach();
        true
    }
}

impl Conversation {
    /// Point at `place`, or at nothing, as the text in the message box does, was sent
    /// or came back. Only for code and the moment of a video: other conversations go by
    /// what is on the screen.
    pub(super) fn put_place(&mut self, place: Option<stored::Anchor>) {
        let Some(about) = &mut self.code else {
            return self.put_moment(place);
        };
        about.unsaved = None;
        self.draft_revision = None;
        self.anchor = place.as_ref().and_then(|place| place.label.clone());
        self.place = place;
    }

    /// What message `index` points at.
    pub(super) fn place_of(&self, index: usize) -> Option<stored::Anchor> {
        self.messages[index].stored_anchor.clone()
    }

    /// `place` as the draft keeps it: only for code and the moment of a video, as the
    /// others keep a revision.
    pub(super) fn place_to_keep(
        &self,
        place: Option<&stored::Anchor>,
    ) -> Option<Box<stored::Anchor>> {
        let place = place.filter(|place| self.code.is_some() || place.video.is_some());
        place.cloned().map(Box::new)
    }

    /// Whether Core is still to be told of the worktree, for the first time or as it is
    /// back, while the person looks.
    pub(super) fn is_to_register(&self) -> bool {
        self.open
            && self.shown()
            && self.code.as_ref().is_some_and(|about| {
                let is_unknown = self.stored.is_none() || about.removed.is_some();
                is_unknown && !about.too_old && !about.gone
            })
    }

    /// Tell Core of the worktree, on an I/O worker, for the ID of the conversation. A
    /// failure is said like one to read, and the timer that reads asks again. One that is
    /// back has the same ID, and what was read of it stays.
    pub(super) fn register(&mut self, cx: &mut Context<Self>) {
        if !self.is_to_register() {
            return;
        }
        let Some(about) = self.code.as_mut().filter(|about| !about.asking) else {
            return;
        };
        about.asking = true;
        about.asked_at = Some(Instant::now());
        let (connection, worktree) = (about.connection.clone(), about.worktree.clone());
        let worker = crate::desktop::profile_reads::read(
            cx.background_executor(),
            &about.connection,
            move || {
                let Some(id) = worktree.register(&connection)? else {
                    return Ok(None);
                };
                let origin = connection.identity().clone();
                stored::Client::new(connection, &origin, Kind::Code, id).map(Some)
            },
        );
        cx.spawn(async move |this, cx| {
            let registered = worker.await.unwrap_or(Err(stored::Error::Connection(
                agent_interface_roster::profiles::Error::Unavailable,
            )));
            let _ = this.update(cx, |conversation, cx| {
                let Some(about) = &mut conversation.code else {
                    return;
                };
                about.asking = false;
                conversation.read_error = registered.as_ref().err().copied();
                match registered {
                    Ok(Some(client)) => {
                        about.removed = None;
                        if conversation.stored.is_none() {
                            conversation.stored = Some(Stored::new(client, Kind::Code));
                        }
                        conversation.start_polling(cx);
                    }
                    Ok(None) => about.too_old = true,
                    Err(_) => {}
                }
                conversation.redraw(cx);
            });
        })
        .detach();
    }

    /// Whether nothing can be sent about code: Core has given no ID yet, or the folder is
    /// gone, or is back and Core does not know that yet. All that sends asks this.
    pub(in crate::desktop::views) fn is_held_back(&self) -> bool {
        self.code
            .as_ref()
            .is_some_and(|about| about.gone || about.removed.is_some() || self.stored.is_none())
    }

    /// Why nothing can be sent about code, where waiting does not help.
    pub(in crate::desktop::views) fn code_note(&self) -> Option<&'static str> {
        let about = self.code.as_ref()?;
        if about.too_old {
            Some(TOO_OLD)
        } else if about.gone {
            Some(GONE)
        } else {
            (self.needs_recipient() && self.has_nobody()).then_some(NOBODY)
        }
    }

    /// Whether there is no agent to name or to choose for a message about code: there
    /// is none, or Core has not said yet.
    pub(super) fn has_nobody(&self) -> bool {
        if self.code.is_none() {
            return false;
        }
        if self.recipient.is_none() && self.needs_recipient() {
            return self.askable().is_empty();
        }
        self.agent().is_empty()
    }

    fn participants(&self) -> impl Iterator<Item = &stored::Participant> {
        self.stored
            .iter()
            .filter_map(|stored| stored.page.as_ref())
            .flat_map(|page| &page.participants)
    }

    /// The agent that the person chose for a message about code, by its name of now,
    /// which is empty until Core has said who takes part.
    pub(super) fn chosen_for_code(&self) -> Option<String> {
        self.code.as_ref()?;
        let id = self.recipient.as_ref()?;
        let chosen = self.participants().find(|agent| agent.agent_id == *id);
        Some(chosen.map_or_else(String::new, |agent| agent.name.clone()))
    }

    /// What is kept of the choice of the agent `name`: for code its ID, as it can get
    /// another name, and one who takes part no more can have had the same.
    pub(super) fn choice(&self, name: &str) -> String {
        self.participants()
            .filter(|agent| self.code.is_some() && agent.status == "active")
            .find(|agent| agent.name == name)
            .map_or_else(|| name.to_owned(), |agent| agent.agent_id.clone())
    }

    /// Whether the agent chosen for a message about code takes part no more. The
    /// person chooses again then: nobody else gets what was written to it.
    pub(super) fn is_choice_gone(&self) -> bool {
        self.code.is_some() && self.missing_recipient.is_some()
    }

    /// Hold the choice for a message about code to who takes part now.
    pub(super) fn settle_recipient(&mut self) {
        let is_read = (self.stored.as_ref()).is_some_and(|stored| stored.page.is_some());
        if self.code.is_none() || !is_read {
            return;
        }
        let Some(id) = self.recipient.take().or(self.missing_recipient.take()) else {
            return;
        };
        let is_there = self
            .participants()
            .any(|agent| agent.agent_id == id && agent.status == "active");
        if is_there {
            self.recipient = Some(id);
        } else {
            self.missing_recipient = Some(id);
        }
    }

    /// Whether somebody is asked about code and the person can ask another one.
    pub(super) fn can_choose_another(&self) -> bool {
        self.code.is_some() && !self.needs_recipient() && self.askable().len() > 1
    }

    /// Whether the agents to choose from are shown though somebody is asked already.
    pub(super) fn is_choosing(&self) -> bool {
        self.code.as_ref().is_some_and(|about| about.choosing) && self.can_choose_another()
    }

    /// Whether the agent `name` is marked among those to choose from: about code the one
    /// who gets the next message, also before anybody chose, else the one chosen.
    pub(super) fn is_marked(&self, name: &str) -> bool {
        if self.code.is_some() {
            self.agent() == name
        } else {
            self.recipient.as_deref() == Some(name)
        }
    }

    /// Put the agents to choose from away. Whether they were shown.
    pub(super) fn stop_choosing(&mut self, cx: &mut Context<Self>) -> bool {
        let was_choosing = self.is_choosing();
        if let Some(about) = &mut self.code {
            about.choosing = false;
        }
        if was_choosing {
            cx.notify();
        }
        was_choosing
    }

    /// For Escape, wherever the keys are in the conversation: put the agents to choose
    /// from away, else the conversation.
    pub(super) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stop_choosing(cx) {
            self.close(window, cx);
        }
    }

    /// The name of the agent that is asked, where another one can be: a press shows them
    /// all, and a second one puts them away.
    pub(super) fn agent_button(&self, name: &str, cx: &mut Context<Self>) -> gpui::Div {
        let button = ui::agent_button("conversation-agent", name)
            .role(gpui::accesskit::Role::Button)
            .aria_label("Ask another agent")
            .aria_expanded(self.is_choosing())
            .focusable()
            .focus_visible(|el| {
                el.border(gpui::px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .on_click(cx.listener(|conversation, _, _, cx| {
                if let Some(about) = &mut conversation.code {
                    about.choosing = !about.choosing;
                    cx.notify();
                }
            }));
        // As wide as the name, not as the header.
        gpui::div().flex().child(button)
    }

    /// Under an answer about code: the files that the agent says it changed. A press on
    /// one shows it.
    pub(super) fn changed_files(
        &self,
        id: &str,
        files: &[String],
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        self.code.as_ref().filter(|_| !files.is_empty())?;
        let (named, others) = named(files);
        let chips = named.into_iter().enumerate().map(|(index, (name, path))| {
            let place = Place {
                path: path.to_owned(),
                first_line: None,
                last_line: None,
                side: Side::Current,
                commit: None,
            };
            let anchor = stored::Anchor {
                code: Some(Box::new(place)),
                ..stored::Anchor::default()
            };
            ui::changed_chip(format!("{id}-{index}"), name.to_owned(), path).on_click(
                cx.listener(move |_, _, _, cx| cx.emit(ConversationEvent::Show(anchor.clone()))),
            )
        });
        Some(ui::message_changes(chips).children(others))
    }

    /// Above the message box: the lines of a file with unsaved changes, which a
    /// message can point at once it is saved.
    pub(super) fn save_offer(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let (first, last) = self.code.as_ref()?.unsaved?;
        let save = gpui::div()
            .id("conversation-save")
            .debug_selector(|| "conversation-save".into())
            .role(gpui::accesskit::Role::Button)
            .underline()
            .child("Save")
            .on_click(cx.listener(|conversation, _, window, cx| {
                // The press took them from whoever is about to write on.
                conversation.take_keys(window, cx);
                cx.emit(ConversationEvent::Save);
            }));
        Some(
            ui::message_meta()
                .px(gpui::px(tokens().space.s4))
                .child(ui::link(save))
                .child(format!("to point at {}", lines(first, last))),
        )
    }
}

/// The first of the files that an agent changed, each with the name it is shown by and
/// its path, and words for the others.
fn named(files: &[String]) -> (Vec<(&str, &str)>, Option<String>) {
    let shown = &files[..files.len().min(FILES)];
    let named = shown.iter().map(|path| (name_among(path, shown), &**path));
    let others = files.len() - shown.len();
    let words = (others > 0).then(|| format!("and {others} more"));
    (named.collect(), words)
}

/// The shortest end of `path`, from its file's name on, that no other one of `paths` has.
fn name_among<'a>(path: &'a str, paths: &[String]) -> &'a str {
    let is_of_another = |end: &str| {
        let mut others = paths.iter().filter(|other| *other != path);
        others.any(|other| {
            let before = other.strip_suffix(end);
            before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
        })
    };
    let mut ends = path.rmatch_indices('/').map(|(at, _)| &path[at + 1..]);
    ends.find(|end| !is_of_another(end)).unwrap_or(path)
}

/// "line 40" or "lines 40–52".
fn lines(first: usize, last: usize) -> String {
    if first == last {
        format!("line {first}")
    } else {
        format!("lines {first}–{last}")
    }
}

/// `place` in words: "render.rs", "render.rs, lines 40–52" or, for lines of the text
/// before the changes, "render.rs, old lines 40–52".
fn label(place: &Place) -> String {
    let name = place.path.rsplit('/').next().unwrap_or_default();
    let (Some(first), Some(last)) = (place.first_line, place.last_line) else {
        return name.to_owned();
    };
    let old = if place.side == Side::Base { "old " } else { "" };
    format!("{name}, {old}{}", lines(first, last))
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
