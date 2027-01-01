//! Per-pane Code view: lifecycle, focus and key handling, and switching
//! between the repository list and an opened repository.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};

use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Subscription, Task, Window, div,
    prelude::*,
};

#[cfg(test)]
use super::test_core;
use super::{listing, seen};
use crate::desktop::{
    design::colors,
    held,
    name::{NameEvent, NameField},
};

mod asking;
mod bar;
mod file;
mod files;
mod find;
mod first_row;
mod list;
mod narrow;
mod next_file;
mod open;
mod reading;
mod repositories;
mod saving;
mod surface;
#[cfg(test)]
mod test_support;
mod watch;
mod workers;
mod worktrees;

use file::{File, Saved, Step};
use list::format_count;
use open::*;
use repositories::*;
pub(super) use repositories::{Repositories, shared};
#[cfg(test)]
pub(in crate::desktop) use saving::closing::leave_unsaved_for_test;
pub(in crate::desktop) use saving::closing::{edit_generation, finish_saves, store_unsaved};
use saving::shelf::NotSaved;
use workers::*;

// ---------------------------------------------------------------- Code pane

impl gpui::EventEmitter<super::Leave> for Code {}

/// Per-pane Code view over the shared per-profile [`Repositories`] store.
pub(super) struct Code {
    repos: Entity<Repositories>,
    text_selection: RefCell<super::selection::Selection>,
    focus: FocusHandle,
    visible: Rc<Cell<bool>>,
    shown: bool,
    clock: super::Clock,
    list: listing::Filter,
    not_saved: NotSaved,
    search: Entity<NameField>,
    /// How wide the pane is.
    pane: listing::Width,
    /// What the conversation beside it leaves of that to an open repository.
    width: listing::Width,
    reveal: listing::Reveal,
    open: Option<Opened>,
    /// The person put the files column away, in whatever is open here while the
    /// pane is wide.
    files_away: bool,
    /// The column lies over the code of a narrow pane.
    files_over: bool,
    menu: bar::Menu,
    file: Entity<File>,
    find: Option<find::Bar>,
    asking: asking::Asking,
    /// Last opened worktree per repository (common -> top) while the pane lives.
    last_worktree: HashMap<PathBuf, PathBuf>,
    /// Remembered per-worktree state ((common, top) -> mode, file, line, open dirs).
    worktree_memory: HashMap<(PathBuf, PathBuf), WorktreeMemory>,
    next_job_token: u64,
    open_tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)]
    read_gate: Option<ReadGate>,
    #[cfg(test)]
    tree_hook: Option<TreeHook>,
    /// Have what is opened watched, as outside of tests.
    #[cfg(test)]
    watches: bool,
    _open_pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Code {
    pub(super) fn new(
        repos: Entity<Repositories>,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let search = cx.new(|cx| NameField::bare_filter(window, cx));
        let searched = cx.subscribe_in(
            &search,
            window,
            |code: &mut Self, _, event: &NameEvent, window, cx| match event {
                NameEvent::Changed(query) => {
                    // It finds repositories.
                    code.not_saved = NotSaved::default();
                    code.list.query = query.clone();
                    code.list.cursor = None;
                    code.reveal.to_top();
                    cx.notify();
                }
                NameEvent::Cancel => {
                    window.focus(&code.focus, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        let observed = cx.observe(&repos, |code: &mut Self, _, cx| {
            code.sync_from_repos(cx);
            // Also of one that is not open, and while nobody looks.
            code.tell_of_removed(cx);
            if code.shown && code.visible.get() {
                cx.notify();
            }
        });
        let file = cx.new(File::new);
        let observed_file = cx.observe(&file, |code: &mut Self, _, cx| {
            // Also where only the list is open: each file hears of all that is unsaved.
            code.look_at_not_saved(cx);
            code.follow_place(cx);
            if code.shown && code.visible.get() {
                cx.notify();
            }
        });
        let stepped = cx.subscribe_in(
            &file,
            window,
            |code: &mut Self, _, step: &Step, window, cx| code.step(*step, window, cx),
        );
        let saved = cx.subscribe(&file, |code: &mut Self, _, Saved(at): &Saved, cx| {
            code.saved(*at, cx);
        });
        let (open_tx, mut open_rx) = mpsc::unbounded::<OpenEvent>();
        let open_pump = cx.spawn(async move |this, cx| {
            while let Some(event) = open_rx.next().await {
                let res = this.update(cx, |code, cx| match event {
                    OpenEvent::Read(answer) => code.apply_read_answer(answer, cx),
                    OpenEvent::Tree(answer) => code.apply_tree_answer(answer, cx),
                    OpenEvent::Watching { token, watch } => code.watch_started(token, watch),
                    OpenEvent::Touched { token, touched, at } => {
                        code.touched(token, touched, at, cx);
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        });
        Self {
            repos,
            text_selection: RefCell::new(super::selection::Selection::default()),
            focus,
            visible,
            shown: false,
            clock: super::Clock::default(),
            list: listing::Filter::default(),
            not_saved: NotSaved::default(),
            search,
            pane: listing::Width::default(),
            width: listing::Width::default(),
            reveal: listing::Reveal::default(),
            open: None,
            files_away: false,
            files_over: false,
            menu: bar::Menu::default(),
            file,
            find: None,
            asking: asking::Asking::default(),
            last_worktree: HashMap::new(),
            worktree_memory: HashMap::new(),
            next_job_token: 0,
            open_tx,
            #[cfg(test)]
            read_gate: None,
            #[cfg(test)]
            tree_hook: None,
            #[cfg(test)]
            watches: false,
            _open_pump: open_pump,
            _subscriptions: vec![searched, observed, observed_file, stepped, saved],
        }
    }

    /// Whether a repository is currently open in this pane.
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// `(repository, worktree)` names for the shared reader bar while a
    /// repository is open.
    pub(super) fn opened(&self, cx: &App) -> Option<(String, String)> {
        let open = self.open.as_ref()?;
        let repos = self.repos.read(cx);
        if let Some(state) = repos.repo_state(&open.common) {
            let repo_name = state.known.name.clone();
            let wt_name = state
                .known
                .worktrees
                .iter()
                .find(|wt| wt.top == open.top)
                .map(|wt| wt.name.clone())
                .unwrap_or_else(|| folder_fallback(&open.top));
            return Some((repo_name, wt_name));
        }
        Some((
            folder_fallback(open.common.parent().unwrap_or(&open.common)),
            folder_fallback(&open.top),
        ))
    }

    /// Restore keyboard focus to the Code view (for top-bar Back and tab clicks).
    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Close the open repository and return to the list, keeping the list's
    /// search, choice, order, and scroll position.
    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        self.save_open_memory(cx);
        self.files_over = false;
        self.close_menu(cx);
        if self.open.take().is_some() {
            self.follow_open(cx);
            self.file.update(cx, File::clear);
            self.text_selection.borrow_mut().forget();
            cx.notify();
        }
    }

    /// Up one level: close an open menu, the files column over the code, the bar
    /// that finds text or a question over the list, or close the open repository
    /// back to the list.
    /// Returns `false` on the plain list.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.close_top(false, cx) {
            return true;
        }
        let was_open = self.find.take().is_some() || self.list.menu.take().is_some();
        if was_open || self.close_question() {
            cx.notify();
            return true;
        }
        if self.open.is_some() {
            self.back(cx);
            return true;
        }
        false
    }

    /// Pane was shown or woken: retry a failed tree job, go on watching the
    /// open worktree, reread it if it has changed or, on a Mac and where not
    /// every change is told, if its last read is older than [`WORKTREE_FRESH`],
    /// and sync with the store while keeping file, scrolls, and open folders.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut()
            && open.failed_tree_of.is_some()
        {
            open.watched.tree_turn.changed(Instant::now());
        }
        self.go_on_watching(cx);
        self.start_read_if_stale(cx);
        self.sync_from_repos(cx);
        if let Some(chat) = self.chat().cloned() {
            chat.update(cx, |chat, cx| chat.read_now(cx));
        }
        cx.notify();
    }

    /// Whether the Code section is selected in its pane; leaving clears
    /// pane-local list filters, search, menus, and midnight clock while keeping
    /// the sort order and any open repository (like a workbook in Sheets).
    pub(super) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let was_shown = std::mem::replace(&mut self.shown, shown);
        if !shown {
            if was_shown {
                self.list.reset();
                self.not_saved = NotSaved::default();
                self.search.update(cx, |field, cx| field.clear(cx));
                self.clock = super::Clock::default();
                self.close_menu(cx);
                self.close_files_over(cx);
                self.follow_open(cx);
                cx.notify();
            }
        } else if !was_shown {
            self.wake(cx);
        }
    }

    /// Handle Cmd/Ctrl+C when a drag selected text while the outer pane holds focus.
    pub(super) fn notice_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let mut selection = self.text_selection.borrow_mut();
        key.key == "c" && selection.has_selection() && selection.key(key, cx)
    }

    /// Whether the open file has the focus, or the words in its place.
    fn is_in_file(&self, window: &Window, cx: &App) -> bool {
        self.file.focus_handle(cx).is_focused(window)
    }

    /// What the text of a file does not use itself comes here as well.
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.ask_by_key(key, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let command = if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        };
        let in_file = self.is_in_file(window, cx);
        if in_file && self.file.read(cx).has_caret(cx) {
            // The text had the key first. What it left is for the input method.
            return;
        }
        if !in_file && !self.focus.is_focused(window) {
            return;
        } else if key.key == "escape" && !key.modifiers.modified() {
            if held::is_held(event) {
                return;
            }
            if !self.escape(cx) {
                cx.emit(super::Leave);
            }
            if in_file && !self.is_open() {
                // The file is gone, and the list takes the keys.
                self.focus(window, cx);
            }
        } else if command && key.key == "c" && self.text_selection.borrow().has_selection() {
            self.text_selection.borrow().copy(cx);
        } else if !self.list_key(key, window, cx)
            && !(self.is_open() && self.file.update(cx, |file, cx| file.key(key, cx)))
            && !(in_file && self.enter_in_empty(event, window, cx))
        {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    /// Enter where words say that the file is empty: the same as a click on them.
    fn enter_in_empty(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        // One that is still held from opening the file asks for nothing.
        let is_enter = key.key == "enter" && !key.modifiers.modified() && !held::is_held(event);
        let file = self.file.clone();
        is_enter && file.update(cx, |file, cx| file.type_in_empty(window, cx))
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors();
        self.leave_find(window, cx);
        let body = if self.is_open() {
            let body = self.open_body(window, cx);
            self.beside_chat(body, window, cx)
        } else {
            self.catalog_body(window, cx)
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|code, _: &crate::desktop::Copy, window, cx| {
                let has_focus = code.focus.is_focused(window) || code.is_in_file(window, cx);
                if has_focus && code.text_selection.borrow().has_selection() {
                    code.text_selection.borrow().copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            // What lies over the code closes first, whatever the text does with
            // Escape. The conversation is not under it.
            .capture_key_down(cx.listener(|code, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let is_escape = key.key == "escape" && !key.modifiers.modified();
                if is_escape
                    && !code.is_in_chat(window, cx)
                    && code.close_top(held::is_held(event), cx)
                {
                    code.focus_file(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|code, event: &KeyDownEvent, window, cx| {
                code.key(event, window, cx);
            }))
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(listing::measure(&self.pane, &cx.entity()))
            .child(body)
            .child(super::selection::events(cx))
    }
}

fn folder_fallback(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

impl super::selection::Selectable for Code {
    fn selection(&self) -> &RefCell<super::selection::Selection> {
        &self.text_selection
    }
}

impl Render for Code {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = loop {
            self.text_selection.borrow_mut().begin();
            let content = self.draw(window, cx).into_any_element();
            if !self.text_selection.borrow_mut().finish() {
                break content;
            }
        };
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}
