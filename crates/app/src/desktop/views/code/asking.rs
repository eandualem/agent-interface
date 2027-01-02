//! Asking an agent about the code: the conversation about each worktree, and what of the
//! code its next message points at.
//!
//! None of them is there, and Core is asked for nothing, before somebody opens one. What
//! is chosen as they ask is what the message is about: it does not follow the selection.

use std::{mem, path::PathBuf, rc::Rc, sync::Arc};

use agent_interface_code::{
    changes::{ChangeStatus, ChangedFile, WorktreeChanges},
    known::KnownWorktree,
    repository::Repository,
};
use agent_interface_roster::{
    conversations::code::{Place, Side, Worktree},
    profiles::Connection,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Focusable as _, Keystroke, Modifiers, WeakEntity,
    Window, div, prelude::*,
};

use super::{
    Code,
    file::{Chosen, File},
    open::{FilesMode, Opened},
    surface::GoTo,
};
use crate::desktop::{
    agent_status::LiveAgents,
    components::AgentState,
    views::conversation::{
        self, Conversation, ConversationEvent, RETAINED_CONVERSATION_CAP, RetainedConversations,
    },
};

pub(super) struct Asking {
    /// The Core to ask through, and the agents there: [`Self::core`] says
    /// whether it keeps the conversations.
    core: Option<(Connection, LiveAgents)>,
    chats: RetainedConversations,
    /// The one about the open worktree.
    chat: Option<Entity<Conversation>>,
    /// The worktrees that they are about, but for the main one: Git cannot remove that,
    /// and does not always list it.
    removable: Vec<Removable>,
}

/// A worktree that Core is told of once it is gone.
struct Removable {
    chat: WeakEntity<Conversation>,
    common: PathBuf,
    top: PathBuf,
    /// What was read of its repository as Core was last told. Only the next read has it
    /// told once more, if it did not answer.
    told: Option<Arc<Repository>>,
}

impl Default for Asking {
    fn default() -> Self {
        Self {
            core: None,
            chats: RetainedConversations::new(RETAINED_CONVERSATION_CAP),
            chat: None,
            removable: Vec::new(),
        }
    }
}

impl Asking {
    /// The Core that keeps the conversations, and the agents there. `None` where
    /// nobody can be asked: without one, and while it says that it keeps no
    /// conversations about code, which one started since may answer otherwise.
    /// On a joined machine only asking its home tells.
    fn core(&self) -> Option<&(Connection, LiveAgents)> {
        let core = self.core.as_ref()?;
        (core.0.keeps_code_conversations() != Some(false)).then_some(core)
    }
}

/// How somebody asks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Key,
    Pill,
}

/// What the conversation about a worktree is found by.
fn key(open: &Opened) -> String {
    format!("{}\n{}", open.common.display(), open.top.display())
}

/// The file that was at `path` before the changes. It can have another name now, and a
/// new file can have the old one. Of several, as after a copy, the one still there.
fn changed_from<'a>(changes: &'a WorktreeChanges, path: &str) -> Option<&'a ChangedFile> {
    let is_new =
        |file: &ChangedFile| matches!(file.status, ChangeStatus::Added | ChangeStatus::Untracked);
    let files = changes.files.iter().filter(|file| !is_new(file));
    let of_it = files.filter(|file| file.from.as_ref().unwrap_or(&file.path) == path);
    of_it.max_by_key(|file| file.path == path)
}

impl Code {
    /// Have agents asked through this Core, while it keeps conversations about
    /// code.
    pub(in crate::desktop::views) fn asking_through(
        mut self,
        connection: Option<Connection>,
        agents: LiveAgents,
    ) -> Self {
        self.asking.core = connection.map(|connection| (connection, agents));
        self
    }

    /// The conversations that were opened here.
    pub(in crate::desktop::views) fn chats(&self) -> impl Iterator<Item = &Entity<Conversation>> {
        self.asking.chats.values()
    }

    /// The conversation about the open worktree, if one was opened.
    pub(super) fn chat(&self) -> Option<&Entity<Conversation>> {
        self.asking.chat.as_ref()
    }

    /// Whether the conversation has the keyboard.
    pub(super) fn is_in_chat(&self, window: &Window, cx: &App) -> bool {
        self.chat()
            .is_some_and(|chat| chat.read(cx).has_focus(window, cx))
    }

    // -------------------------------------------------------------- The worktree

    fn known_worktree<'a>(&self, cx: &'a App) -> Option<&'a KnownWorktree> {
        let open = self.open.as_ref()?;
        let state = self.repos.read(cx).repo_state(&open.common)?;
        let mut worktrees = state.known.worktrees.iter();
        worktrees.find(|known| known.top == open.top)
    }

    /// Whether the folder of the open worktree is gone, also while its repository, read
    /// before that, still lists it.
    fn is_folder_gone(&self, cx: &App) -> bool {
        self.open.as_ref().is_some_and(|open| {
            let repos = self.repos.read(cx);
            open.worktree_gone || repos.is_worktree_gone(&open.common, &open.top)
        })
    }

    /// The open worktree as Core is told of it. `None` where nobody can be asked about
    /// it: without such a Core, once its folder is gone, or if the folder's name is no
    /// text.
    fn askable(&self, cx: &App) -> Option<Worktree> {
        self.asking.core()?;
        let open = self.open.as_ref().filter(|_| !self.is_folder_gone(cx))?;
        let branch = self.known_worktree(cx)?.branch.as_deref();
        let (repository, worktree) = self.opened(cx)?;
        let name = format!("{repository} · {worktree}");
        Worktree::new(&open.common, &open.top, branch, &name)
    }

    /// Have the conversation about the open worktree at hand, if there is one. No other
    /// one reads Core, and it does only while Code is shown.
    pub(super) fn follow_open(&mut self, cx: &mut Context<Self>) {
        let key = self.open.as_ref().map(key).unwrap_or_default();
        let is_gone = self.is_folder_gone(cx);
        let chat = self.asking.chats.get(&key, |_| false, cx);
        let before = mem::replace(&mut self.asking.chat, chat.clone());
        if let Some(before) = before.filter(|before| Some(before) != chat.as_ref()) {
            before.update(cx, |chat, cx| chat.set_active(false, cx));
        }
        if let Some(chat) = chat {
            let is_shown = self.shown;
            chat.update(cx, |chat, cx| {
                chat.set_gone(is_gone, cx);
                chat.set_active(is_shown, cx);
            });
        }
    }

    /// Tell Core of each worktree that somebody asked about here and that Git does not
    /// have any more.
    pub(super) fn tell_of_removed(&mut self, cx: &mut Context<Self>) {
        self.asking.removable.retain_mut(|worktree| {
            let Some(chat) = worktree.chat.upgrade() else {
                return false;
            };
            let repos = self.repos.read(cx);
            let read = repos.read_without(&worktree.common, &worktree.top);
            let is_new = |read: &&Arc<Repository>| {
                let told = worktree.told.as_ref();
                told.is_none_or(|told| !Arc::ptr_eq(told, read))
            };
            if let Some(read) = read.filter(is_new).cloned()
                && chat.update(cx, |chat, cx| chat.tell_removed(cx))
            {
                worktree.told = Some(read);
            }
            true
        });
    }

    // ---------------------------------------------------------------- To ask

    /// Whether the key was the one that asks, Cmd+L or Ctrl+L. It does so from
    /// wherever the keyboard is in this view, but takes nothing from an input method.
    pub(super) fn ask_by_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.key != "l" || key.modifiers != Modifiers::secondary_key() {
            return false;
        }
        let surface = self.file.read(cx).surface();
        let is_composing = surface.is_some_and(|surface| surface.read(cx).marked().is_some());
        !is_composing && self.ask_agent(By::Key, window, cx)
    }

    /// Open the conversation about the worktree, point its next message at what is
    /// chosen and go to its message box. Whether there is one to open.
    ///
    /// What was written before keeps its own place where the pill opens it, and where
    /// the key does with no line selected: after a restart the lines that it is about
    /// are known only by that.
    fn ask_agent(&mut self, by: By, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(chat) = self.chat_or_new(window, cx) else {
            return false;
        };
        let chosen = self.chosen(cx);
        chat.update(cx, |chat, cx| {
            let is_meant = chat.panel_is_open() || chosen.as_ref().is_some_and(Chosen::has_lines);
            let is_taken = chat.draft(cx).is_empty() || by == By::Key && is_meant;
            if let Some(chosen) = chosen.filter(|_| is_taken) {
                chat.point_at(chosen.place, chosen.unsaved, cx);
            }
            chat.open_panel(window, cx);
            chat.take_keys(window, cx);
        });
        self.follow_place(cx);
        cx.notify();
        true
    }

    fn chat_or_new(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Conversation>> {
        if let Some(chat) = self.chat() {
            return Some(chat.clone());
        }
        let worktree = self.askable(cx)?;
        let is_main = self.known_worktree(cx)?.is_main;
        let (connection, agents) = self.asking.core().cloned()?;
        let open = self.open.as_ref()?;
        let (key, common, top) = (key(open), open.common.clone(), open.top.clone());
        let (visible, pane) = (self.visible.clone(), self.pane.clone());
        let file = self.file.focus_handle(cx);
        let chat = cx.new(|cx| {
            Conversation::about_code(agents, connection, worktree, visible, window, cx)
                .with_return_focus(file)
                .with_document_cover(Rc::default())
                .in_pane(pane)
        });
        let heard = cx.subscribe_in(
            &chat,
            window,
            |code, _, event: &ConversationEvent, window, cx| match event {
                ConversationEvent::Save => code.file.update(cx, File::save),
                ConversationEvent::Show(anchor) => {
                    if let Some(place) = &anchor.code {
                        code.go_to_place(place, window, cx);
                    }
                }
                ConversationEvent::Retry(_) | ConversationEvent::ClearUncertain(_) => {}
            },
        );
        if !is_main {
            self.asking.removable.push(Removable {
                chat: chat.downgrade(),
                common,
                top,
                told: None,
            });
        }
        let new = chat.clone();
        self.asking
            .chats
            .insert(key, chat.clone(), Some(heard), |chat| *chat == new, cx);
        self.follow_open(cx);
        Some(chat)
    }

    /// The Chat pill at the end of the bar, where somebody can be asked.
    pub(super) fn chat_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let press = cx.listener(|code, _: &ClickEvent, window, cx| code.press_pill(window, cx));
        if let Some(chat) = self.chat() {
            return Some(chat.read(cx).pill(press));
        }
        self.askable(cx)?;
        let label = "Open the conversation";
        let state = AgentState::Unknown;
        Some(conversation::toggle_pill(label, false, 0, state, press))
    }

    fn press_pill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = |chat: &&Entity<Conversation>| chat.read(cx).panel_is_open();
        match self.chat().filter(is_open).cloned() {
            Some(chat) => chat.update(cx, |chat, cx| chat.toggle(window, cx)),
            None => {
                self.ask_agent(By::Pill, window, cx);
            }
        }
        cx.notify();
    }

    // -------------------------------------------------- What a message points at

    /// What is chosen in the open worktree: the file on screen, also while another one
    /// loads, and the lines selected in it. Where words say why there is no text, the
    /// file they are about.
    fn chosen(&self, cx: &App) -> Option<Chosen> {
        let open = self.open.as_ref()?;
        let head = self.known_worktree(cx);
        let head = head.and_then(|known| known.head.as_deref());
        let on_screen = self.file.read(cx).chosen(&open.top, head, cx);
        on_screen.or_else(|| Some(Chosen::file(open.file.as_ref()?, head)))
    }

    /// Keep true what the next message points at. The agent reads the disk: once the
    /// file has changes that are not saved no lines of it are named, and once it is
    /// saved those are that are selected then, if they were offered. The offer goes with
    /// the file.
    pub(super) fn follow_place(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat().cloned() else {
            return;
        };
        let Some((place, is_offered)) = chat.read(cx).points_at() else {
            return;
        };
        let has_lines = place.side == Side::Current && place.first_line.is_some();
        if !has_lines && !is_offered {
            return;
        }
        let chosen = self.chosen(cx);
        let anew = match chosen.filter(|chosen| chosen.place.path == place.path) {
            Some(chosen) => {
                let is_over = if chosen.is_unsaved {
                    has_lines
                } else {
                    is_offered
                };
                is_over.then_some((chosen.place, chosen.unsaved))
            }
            None => is_offered.then(|| (place.clone(), None)),
        };
        if let Some((place, unsaved)) = anew {
            chat.update(cx, |chat, cx| chat.point_at(place, unsaved, cx));
        }
    }

    /// Show what a message points at, or a file that the agent changed. The keys stay in
    /// the conversation, unless it lies over the code and closes for that.
    fn go_to_place(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        let read = self.open.as_ref().and_then(|open| open.read.as_ref());
        let changes = read.map(|read| &read.changes);
        let (mut place, mut path) = (place.clone(), place.path.clone());
        if let Some(changes) = changes.filter(|_| place.side == Side::Base) {
            let is_same_base = place.commit.is_some() && place.commit == changes.base;
            match changed_from(changes, &path) {
                Some(file) => {
                    path.clone_from(&file.path);
                    // The whole file has no line that was taken out.
                    if is_same_base {
                        self.set_files_mode(FilesMode::Changed, cx);
                    }
                }
                // It is as it was in that commit again, and so are the numbers.
                None if is_same_base => place.side = Side::Current,
                None => {}
            }
        }
        let open = self.open.as_ref().and_then(|open| open.file.as_ref());
        let is_open = open == Some(&path);
        self.select_file(path, cx);
        self.close_files_over(cx);
        if self.chat_over(cx).is_some() {
            self.focus_file(window, cx);
        }
        self.file.update(cx, |file, cx| {
            if place.first_line.is_some() {
                file.point_at(&place, cx);
            } else if !is_open {
                file.begin_at(GoTo::First);
            }
        });
    }

    // --------------------------------------------------------- Where it stands

    /// The conversation, while it lies over the code.
    pub(super) fn chat_over(&self, cx: &App) -> Option<Entity<Conversation>> {
        let is_over = |chat: &Conversation| chat.panel_is_open() && chat.covers();
        self.chat().filter(|chat| is_over(chat.read(cx))).cloned()
    }

    /// The open repository with the conversation beside it, or over it in a pane too
    /// narrow for both. The files column goes by the room that is left.
    pub(super) fn beside_chat(
        &self,
        body: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(panel) = self.chat().cloned() else {
            return body;
        };
        let over = self.chat_over(cx);
        let is_in_code = self.is_in_file(window, cx) || self.focus.is_focused(window);
        let is_under = is_in_code || self.finds(window, cx);
        if let Some(chat) = over.as_ref().filter(|_| is_under) {
            // The pane has become too narrow for both. What is typed goes where it is seen.
            chat.update(cx, |chat, cx| chat.take_keys(window, cx));
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .child(body)
            .map(|row| match over.is_some() {
                true => row.child(div().absolute().inset_0().flex().child(panel)),
                false => row.child(panel),
            })
            .into_any_element()
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, not(feature = "skip-views-tests"), debug_assertions))]
mod tests;
