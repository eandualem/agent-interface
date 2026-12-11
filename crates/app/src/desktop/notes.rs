//! Notes: a pad of notes kept on this computer beside the settings, in
//! `agent-interface/notes.json`, opened from the status row. A note is kept
//! as it is typed. Dragged onto an agent in the Agents list, it is sent to
//! that agent through Agent Backbone, and stays here.

use std::{
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_interface_roster::feedback::Outcome;
use chrono::{Datelike, Local, TimeZone};
use gpui::{
    App, Context, Entity, EntityId, EventEmitter, SharedString, Subscription, Task, WeakEntity,
    Window, div, prelude::*, px,
};
use serde::{Deserialize, Serialize};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
    views,
};

const FILE: &str = "notes.json";

/// How long typing goes on before what was typed is written.
const SAVE_AFTER: Duration = Duration::from_millis(400);

/// How long a word about what just happened stays under the list.
const FLASH_FOR: Duration = Duration::from_secs(5);

/// One note.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Note {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// When it was last edited, in seconds since the epoch.
    #[serde(default)]
    pub edited: i64,
    /// The agent it was last sent to.
    #[serde(default)]
    pub sent: Option<String>,
}

impl Note {
    fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.body.trim().is_empty()
    }

    /// Its title, else its first line.
    pub(super) fn name(&self) -> String {
        match self.title.trim() {
            "" => self
                .body
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("New note")
                .to_owned(),
            title => title.to_owned(),
        }
    }

    /// What the list shows under its name: the text after what names it.
    fn preview(&self) -> String {
        let untitled = self.title.trim().is_empty();
        let rest = if untitled {
            self.body
                .trim()
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            self.body.clone()
        };
        let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
        match (rest.is_empty(), untitled) {
            (false, _) => rest,
            (true, true) => "no name yet".into(),
            (true, false) => "No text yet".into(),
        }
    }

    /// What an agent receives.
    pub(super) fn message(&self) -> String {
        match self.title.trim() {
            "" => self.body.trim().to_owned(),
            title => format!("Note: {title}\n\n{}", self.body.trim())
                .trim_end()
                .to_owned(),
        }
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || format!("{}\n{}", self.title, self.body)
                .to_lowercase()
                .contains(&query)
    }
}

/// Every note, the one edited last first.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
struct Book {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    notes: Vec<Note>,
}

impl Book {
    fn get(&self, id: u64) -> Option<&Note> {
        self.notes.iter().find(|note| note.id == id)
    }

    /// A new note, first; its ID.
    fn add(&mut self, title: &str, body: &str, now: i64) -> u64 {
        let id = self
            .notes
            .iter()
            .map(|note| note.id)
            .max()
            .unwrap_or(0)
            .max(self.next)
            + 1;
        self.next = id;
        self.notes.insert(
            0,
            Note {
                id,
                title: title.to_owned(),
                body: body.to_owned(),
                edited: now,
                sent: None,
            },
        );
        id
    }

    /// Change what is given of note `id`, moving it first; whether it changed.
    fn edit(&mut self, id: u64, title: Option<&str>, body: Option<&str>, now: i64) -> bool {
        let Some(at) = self.notes.iter().position(|note| note.id == id) else {
            return false;
        };
        let note = &self.notes[at];
        if title.is_none_or(|title| title == note.title)
            && body.is_none_or(|body| body == note.body)
        {
            return false;
        }
        let mut note = self.notes.remove(at);
        if let Some(title) = title {
            note.title = title.to_owned();
        }
        if let Some(body) = body {
            note.body = body.to_owned();
        }
        note.edited = now;
        self.notes.insert(0, note);
        true
    }

    /// Take note `id` out, with where it was.
    fn remove(&mut self, id: u64) -> Option<(usize, Note)> {
        let at = self.notes.iter().position(|note| note.id == id)?;
        Some((at, self.notes.remove(at)))
    }

    fn restore(&mut self, at: usize, note: Note) {
        if self.get(note.id).is_none() {
            self.notes.insert(at.min(self.notes.len()), note);
        }
    }

    fn sent(&mut self, id: u64, agent: &str) {
        if let Some(note) = self.notes.iter_mut().find(|note| note.id == id) {
            note.sent = Some(agent.to_owned());
        }
    }
}

static BOOK: LazyLock<Mutex<Book>> =
    LazyLock::new(|| Mutex::new(views::seen::load_beside_settings(FILE)));
/// Changed since it was last written.
static DIRTY: AtomicBool = AtomicBool::new(false);
/// A write is waiting for typing to pause.
static SAVING: AtomicBool = AtomicBool::new(false);
static WRITE: Mutex<()> = Mutex::new(());

fn book() -> std::sync::MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Note `id` as it is now.
pub(super) fn note(id: u64) -> Option<Note> {
    book().get(id).cloned()
}

/// Write the notes once typing pauses, on a thread of its own.
fn save_soon() {
    DIRTY.store(true, Ordering::SeqCst);
    if !SAVING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            std::thread::sleep(SAVE_AFTER);
            SAVING.store(false, Ordering::SeqCst);
            flush();
        });
    }
}

/// Write what changed now, as when the app quits.
pub(super) fn flush() {
    let _write = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
    if !DIRTY.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(path) = super::settings::path().map(|path| path.with_file_name(FILE)) else {
        return;
    };
    let Ok(json) = serde_json::to_vec_pretty(&*book()) else {
        return;
    };
    views::seen::write_to(&path, FILE, &json);
}

/// Told when a note changes, so every window's pad shows it.
#[derive(Default)]
struct Changed;
impl gpui::Global for Changed {}

fn changed(cx: &mut App) {
    cx.default_global::<Changed>();
    save_soon();
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// When a note was edited, as the list says it: "now", "12m", "2h",
/// "yesterday", "Mon" or "7 Dec".
fn when(edited: i64, now: i64) -> String {
    let age = (now - edited).max(0);
    if age < 60 {
        return "now".into();
    }
    if age < 3_600 {
        return format!("{}m", age / 60);
    }
    let (Some(then), Some(today)) = (
        Local.timestamp_opt(edited, 0).single(),
        Local.timestamp_opt(now, 0).single(),
    ) else {
        return String::new();
    };
    let days = today.date_naive().num_days_from_ce() - then.date_naive().num_days_from_ce();
    match days {
        0 => format!("{}h", age / 3_600),
        1 => "yesterday".into(),
        2..=6 => then.format("%a").to_string(),
        _ => then.format("%-d %b").to_string(),
    }
}

/// A note being dragged onto an agent.
#[derive(Clone)]
pub(super) struct NoteDrag {
    pub browser: EntityId,
    pub note: u64,
    name: String,
    from: WeakEntity<Browser>,
}

#[cfg(test)]
impl NoteDrag {
    /// Note `note` as `browser`'s pad drags it.
    pub(super) fn for_test(browser: &Entity<Browser>, note: u64) -> Self {
        Self {
            browser: browser.entity_id(),
            note,
            name: String::new(),
            from: browser.downgrade(),
        }
    }
}

/// Every note, the one edited last first.
#[cfg(test)]
pub(super) fn all_for_test() -> Vec<Note> {
    book().notes.clone()
}

impl Render for NoteDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let (hint, over) = self
            .from
            .upgrade()
            .map(|browser| browser.read(cx).note_drop_hint())
            .unwrap_or_default();
        div()
            .w(px(t.size.notes_list - t.space.s28))
            .px(px(t.space.s12))
            .py(px(t.space.s8))
            .rounded(px(t.radius.card))
            .border(px(t.size.hairline))
            .border_color(if over { c.accent } else { c.line_strong })
            .bg(c.surface)
            .shadow(vec![gpui::BoxShadow {
                color: c.shadow.into(),
                offset: gpui::point(px(0.0), px(t.size.popover_shadow_offset)),
                blur_radius: px(t.size.popover_shadow_blur),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                ui::text(
                    div().overflow_hidden().text_ellipsis().whitespace_nowrap(),
                    &t.text.row_selected,
                )
                .text_color(c.text)
                .child(self.name.clone()),
            )
            .child(
                ui::text(div(), &t.text.meta)
                    .text_color(if over { c.accent_text } else { c.muted })
                    .child(hint),
            )
    }
}

/// What the pad asks of the window.
pub(super) enum PadEvent {
    Close,
}

/// A word about what just happened, under the list.
struct Flash {
    text: SharedString,
    attention: bool,
    /// A deleted note, until the word goes.
    undo: Option<(usize, Note)>,
}

/// The pad of one window: the list, the open note and its fields.
pub(super) struct NotesPad {
    browser: WeakEntity<Browser>,
    search: Entity<NameField>,
    title: Entity<NameField>,
    body: Entity<NameField>,
    query: String,
    selected: Option<u64>,
    /// Whether the list shows beside the open note.
    list: bool,
    flash: Option<Flash>,
    _flash: Task<()>,
    list_scroll: gpui::ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PadEvent> for NotesPad {}

impl NotesPad {
    pub(super) fn new(
        browser: WeakEntity<Browser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| NameField::bare_filter(window, cx));
        let title = cx.new(|cx| NameField::bare("", window, cx).with_limit(200));
        let body = cx.new(|cx| NameField::feedback(window, cx).filling());
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |pad, _, event, window, cx| match event {
                NameEvent::Changed(query) => pad.find(query, window, cx),
                NameEvent::Save => pad.find_done(window, cx),
                NameEvent::Cancel if !pad.query.is_empty() => {
                    pad.search.update(cx, |field, cx| field.set_value("", cx))
                }
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            cx.subscribe_in(&title, window, |pad, _, event, window, cx| match event {
                NameEvent::Changed(title) => pad.write(Some(title), None, cx),
                NameEvent::Save => pad.focus_body(window, cx),
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            cx.subscribe_in(&body, window, |pad, _, event, _, cx| match event {
                NameEvent::Changed(body) => pad.write(None, Some(body), cx),
                NameEvent::Save => {}
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            // Another window's pad changed a note.
            cx.observe_global_in::<Changed>(window, |pad, window, cx| pad.follow(window, cx)),
        ];
        let mut pad = Self {
            browser,
            search,
            title,
            body,
            query: String::new(),
            selected: None,
            list: true,
            flash: None,
            _flash: Task::ready(()),
            list_scroll: gpui::ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        let first = book().notes.first().map(|note| note.id);
        pad.select(first, window, cx);
        pad
    }

    /// The open note's text takes the keys.
    pub(super) fn focus_body(&self, window: &mut Window, cx: &mut App) {
        let focus = self.body_focus(cx);
        window.focus(&focus, cx);
    }

    pub(super) fn body_focus(&self, cx: &App) -> gpui::FocusHandle {
        self.body.read(cx).focus.clone()
    }

    /// The notes the list shows.
    fn shown(&self) -> Vec<Note> {
        book()
            .notes
            .iter()
            .filter(|note| note.matches(&self.query))
            .cloned()
            .collect()
    }

    /// Open note `id`, or none; a note left empty goes.
    fn select(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(left) = self.selected.filter(|left| Some(*left) != id) {
            let mut book = book();
            if book.get(left).is_some_and(Note::is_empty) {
                book.remove(left);
                drop(book);
                changed(cx);
            }
        }
        self.selected = id;
        self.load(window, cx);
        cx.notify();
    }

    /// Put the open note's text in its fields.
    fn load(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let note = self.selected.and_then(note).unwrap_or_default();
        for (field, text) in [(&self.title, note.title), (&self.body, note.body)] {
            if field.read(cx).value() != text {
                field.update(cx, |field, cx| field.set_value(&text, cx));
            }
        }
    }

    /// Follow a change another window made: a field being typed in keeps
    /// its text.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.selected.and_then(note);
        if note.is_none() && self.selected.is_some() {
            self.selected = book().notes.first().map(|note| note.id);
        }
        let note = self.selected.and_then(self::note).unwrap_or_default();
        for (field, text) in [(&self.title, note.title), (&self.body, note.body)] {
            let typing = field.read(cx).focus.is_focused(window);
            if !typing && field.read(cx).value() != text {
                field.update(cx, |field, cx| field.set_value(&text, cx));
            }
        }
        cx.notify();
    }

    /// Keep what was typed in the open note, starting one when none is open.
    fn write(&mut self, title: Option<&str>, body: Option<&str>, cx: &mut Context<Self>) {
        let mut book = book();
        match self.selected.filter(|id| book.get(*id).is_some()) {
            Some(id) => {
                if !book.edit(id, title, body, now()) {
                    return;
                }
            }
            None => {
                let (title, body) = (title.unwrap_or_default(), body.unwrap_or_default());
                if title.is_empty() && body.is_empty() {
                    return;
                }
                self.selected = Some(book.add(title, body, now()));
            }
        }
        drop(book);
        changed(cx);
        cx.notify();
    }

    /// Show the notes that hold `query`, opening the first.
    fn find(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query = query.to_owned();
        if !query.trim().is_empty()
            && let Some(first) = self.shown().first()
            && Some(first.id) != self.selected
        {
            self.select(Some(first.id), window, cx);
        }
        cx.notify();
    }

    /// Enter in the search: a note named as typed when none holds it, else
    /// the open note's text.
    fn find_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown().is_empty() && !self.query.trim().is_empty() {
            let name = self.query.trim().to_owned();
            self.add(&name, window, cx);
        } else {
            self.focus_body(window, cx);
        }
    }

    /// A new note named `name`, open with its text taking the keys.
    fn add(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = book().add(name, "", now());
        changed(cx);
        self.search.update(cx, |field, cx| field.set_value("", cx));
        self.select(Some(id), window, cx);
        self.focus_body(window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        let Some((at, note)) = book().remove(id) else {
            return;
        };
        changed(cx);
        let next = {
            let shown = self.shown();
            shown
                .get(at.min(shown.len().saturating_sub(1)))
                .map(|note| note.id)
        };
        self.selected = None;
        self.select(next, window, cx);
        let undo = (!note.is_empty()).then_some((at, note));
        self.say("Note deleted".into(), false, undo, cx);
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((at, note)) = self.flash.take().and_then(|flash| flash.undo) else {
            return;
        };
        let id = note.id;
        book().restore(at, note);
        changed(cx);
        self.select(Some(id), window, cx);
    }

    fn say(
        &mut self,
        text: SharedString,
        attention: bool,
        undo: Option<(usize, Note)>,
        cx: &mut Context<Self>,
    ) {
        self.flash = Some(Flash {
            text,
            attention,
            undo,
        });
        self._flash = cx.spawn(async move |pad, cx| {
            cx.background_executor().timer(FLASH_FOR).await;
            let _ = pad.update(cx, |pad, cx| {
                pad.flash = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Say what became of note `id` sent to `agent`.
    pub(super) fn sent(&mut self, id: u64, agent: &str, outcome: Outcome, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Accepted(_) => {
                book().sent(id, agent);
                changed(cx);
                self.say(
                    format!("Sent to {agent} · the note stays here").into(),
                    false,
                    None,
                    cx,
                );
            }
            Outcome::Refused(why) | Outcome::Unknown(why) => self.say(why.into(), true, None, cx),
        }
    }

    pub(super) fn say_sending(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.say(format!("Sending to {agent}…").into(), false, None, cx);
    }

    pub(super) fn say_why(&mut self, why: &str, cx: &mut Context<Self>) {
        self.say(why.to_owned().into(), true, None, cx);
    }

    /// Note `id`, named `name`, dragged toward the agents.
    fn drag(&self, id: u64, name: String) -> NoteDrag {
        NoteDrag {
            browser: self.browser.entity_id(),
            note: id,
            name,
            from: self.browser.clone(),
        }
    }
}

/// The copy that follows the pointer, which also tells the window a note is
/// on its way to an agent.
fn ghost(
    browser: WeakEntity<Browser>,
) -> impl Fn(&NoteDrag, gpui::Point<gpui::Pixels>, &mut Window, &mut App) -> Entity<NoteDrag> + 'static
{
    move |dragged, _, _, cx| {
        let _ = browser.update(cx, |browser, cx| browser.note_drag_began(cx));
        cx.new(|_| dragged.clone())
    }
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| cx.new(|_| ui::Tip::new(text)).into()
}

impl Render for NotesPad {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let shown = self.shown();
        let open = self.selected.and_then(note);
        let now = now();
        let chip = open.as_ref().filter(|_| !self.list).map(|note| {
            let name = note.name();
            ui::text(
                div()
                    .id("notes-open-chip")
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .max_w(px(t.size.notes_list - t.space.s8))
                    .h(px(t.size.chip))
                    .ml(px(t.space.s8))
                    .px(px(t.space.s8))
                    .rounded(px(t.radius.menu_item))
                    .bg(c.selected)
                    .text_color(c.text)
                    .cursor_grab(),
                &t.text.status,
            )
            .child(ui::icon("grip-vertical", t.size.icon - 2.0, c.muted))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name.clone()),
            )
            .tooltip(tip("Drag onto an agent to send it"))
            .on_drag(self.drag(note.id, name), ghost(self.browser.clone()))
        });
        let header = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4))
                .h(px(t.size.quick_header))
                .px(px(t.space.s8))
                .border_b(px(t.size.hairline))
                .border_color(ui::rule()),
            &t.text.status,
        )
        .child(
            ui::icon_button(
                "notes-list",
                if self.list {
                    "panel-left-close"
                } else {
                    "panel-left-open"
                },
            )
            .tooltip(if self.list {
                tip("Hide the list of notes")
            } else {
                tip("Show the list of notes")
            })
            .on_click(cx.listener(|pad, _, _, cx| {
                pad.list = !pad.list;
                cx.notify();
            })),
        )
        .child(
            ui::text(
                div().ml(px(t.space.s4)).text_color(c.text),
                &t.text.row_selected,
            )
            .child("Notes"),
        )
        .children(chip)
        .child(div().flex_1())
        .when(!self.list, |header| {
            header.child(
                ui::icon_button("notes-find", "search")
                    .tooltip(tip("Search notes"))
                    .on_click(cx.listener(|pad, _, window, cx| {
                        pad.list = true;
                        let focus = pad.search.read(cx).focus.clone();
                        window.focus(&focus, cx);
                        cx.notify();
                    })),
            )
        })
        .child(
            ui::icon_button("notes-new", "plus")
                .tooltip(tip("New note"))
                .on_click(cx.listener(|pad, _, window, cx| pad.add("", window, cx))),
        )
        .child(
            ui::icon_button("notes-close", "chevron-down")
                .tooltip(tip("Close"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PadEvent::Close))),
        );
        // What just happened, else how a note is sent.
        let hint = {
            let (text, ink) = match &self.flash {
                Some(flash) => (
                    flash.text.clone(),
                    if flash.attention {
                        c.attention_text
                    } else {
                        c.accent_text
                    },
                ),
                None if self.list => ("Drag a note onto an agent to send it".into(), c.muted),
                None => (
                    "Drag its name above onto an agent to send it".into(),
                    c.muted,
                ),
            };
            let undo = self
                .flash
                .as_ref()
                .is_some_and(|flash| flash.undo.is_some());
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .min_h(px(t.size.chip))
                    .px(px(t.space.s12))
                    .py(px(t.space.s4))
                    .text_color(ink),
                &t.text.meta,
            )
            .child(div().flex_1().min_w_0().child(text))
            .when(undo, |hint| {
                hint.child(
                    ui::text(
                        div()
                            .id("notes-undo")
                            .px(px(t.space.s6))
                            .rounded(px(t.radius.menu_item))
                            .cursor_pointer()
                            .text_color(c.accent_text)
                            .hover(|el| el.bg(c.hover)),
                        &t.text.row_selected,
                    )
                    .child("Undo")
                    .on_click(cx.listener(|pad, _, window, cx| pad.undo(window, cx))),
                )
            })
        };
        let rows = shown.iter().map(|note| {
            let id = note.id;
            let selected = Some(id) == self.selected;
            let name = note.name();
            let (under, under_ink) = match &note.sent {
                Some(agent) => (format!("sent to {agent}"), c.accent_text),
                None => (note.preview(), c.muted),
            };
            div()
                .id(SharedString::from(format!("note-{id}")))
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(t.space.s2))
                .px(px(t.space.s10))
                .py(px(t.space.s8))
                .rounded(px(t.radius.row))
                .cursor_pointer()
                .when(selected, |row| row.bg(c.selected))
                .when(!selected, |row| row.hover(|row| row.bg(colors().hover)))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(t.space.s8))
                        .child(
                            ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(if note.title.trim().is_empty() {
                                        c.text_2
                                    } else {
                                        c.text
                                    }),
                                &t.text.row_selected,
                            )
                            .child(name.clone()),
                        )
                        .child(
                            ui::text(div().flex_shrink_0().text_color(c.faint), &t.text.meta)
                                .child(when(note.edited, now)),
                        ),
                )
                .child(
                    ui::text(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(under_ink),
                        &t.text.meta,
                    )
                    .child(under),
                )
                .tooltip(tip("Drag onto an agent to send it"))
                .on_click(cx.listener(move |pad, _, window, cx| {
                    pad.select(Some(id), window, cx);
                    pad.focus_body(window, cx);
                }))
                .on_drag(self.drag(id, name), ghost(self.browser.clone()))
                .into_any_element()
        });
        let unmatched = (shown.is_empty() && !self.query.trim().is_empty()).then(|| {
            let name = self.query.trim().to_owned();
            ui::text(
                div()
                    .id("notes-new-named")
                    .px(px(t.space.s8))
                    .py(px(t.space.s6))
                    .rounded(px(t.radius.row))
                    .cursor_pointer()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(c.accent_text)
                    .hover(|el| el.bg(colors().hover)),
                &t.text.row,
            )
            .child(format!("New note named \u{201c}{name}\u{201d}"))
            .on_click(cx.listener(move |pad, _, window, cx| pad.add(&name, window, cx)))
        });
        let searching = self.search.read(cx).focus.is_focused(window);
        let list = self.list.then(|| {
            div()
                .w(px(t.size.notes_list))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .border_r(px(t.size.hairline))
                .border_color(ui::rule())
                .child(
                    div().p(px(t.space.s8)).child(
                        ui::field_frame(searching)
                            .child(ui::icon("search", t.size.icon - 1.0, c.muted))
                            .child(views::peer_rows::hinted(&self.search, "Search notes", cx)),
                    ),
                )
                .child(
                    div()
                        .id("notes-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.list_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .px(px(t.space.s6))
                        .pb(px(t.space.s8))
                        .children(rows)
                        .children(unmatched),
                )
        });
        let body_empty = self.body.read(cx).value().is_empty() && !self.body.read(cx).composing();
        let editor = div()
            .flex_1()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .pt(px(t.space.s16))
                    .px(px(t.space.s24))
                    .pb(px(t.space.s8))
                    .child(
                        ui::text(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .pr(px(t.size.icon_button + t.space.s8)),
                            &t.text.page_title,
                        )
                        .child(views::peer_rows::hinted(
                            &self.title,
                            "Name this note",
                            cx,
                        )),
                    )
                    .child(
                        ui::text(
                            div()
                                .relative()
                                .mt(px(t.space.s10))
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.body.clone()),
                            &t.text.doc_body,
                        )
                        .when(body_empty, |body| {
                            body.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .text_color(c.muted)
                                    .child("Write it down. It is kept as you type."),
                            )
                        }),
                    ),
            )
            .when(open.is_some(), |editor| {
                editor.child(
                    div()
                        .absolute()
                        .top(px(t.space.s12))
                        .right(px(t.space.s10))
                        .child(
                            ui::icon_button("notes-delete", "trash-2")
                                .tooltip(tip("Delete this note"))
                                .on_click(cx.listener(|pad, _, window, cx| pad.delete(window, cx))),
                        ),
                )
            });
        let (list, editor) = match list {
            Some(list) => (Some(list.child(hint)), editor),
            None => (None, editor.child(hint)),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0().flex().children(list).child(editor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_edited_goes_first_and_an_unchanged_edit_changes_nothing() {
        let mut book = Book::default();
        let first = book.add("First", "", 10);
        let second = book.add("", "Second\nmore", 20);
        assert_eq!(book.notes[0].id, second);
        assert!(book.edit(first, None, Some("text"), 30));
        assert_eq!(book.notes[0].id, first);
        assert_eq!(book.notes[0].edited, 30);
        assert!(!book.edit(first, Some("First"), Some("text"), 40));
        assert_eq!(book.notes[0].edited, 30);
        // IDs keep growing past a note taken out.
        book.remove(first);
        assert_eq!(book.add("", "", 50), first + 2);
    }

    #[test]
    fn a_deleted_note_comes_back_where_it_was() {
        let mut book = Book::default();
        let ids: Vec<u64> = (0..3).map(|n| book.add(&n.to_string(), "", n)).collect();
        let (at, note) = book.remove(ids[1]).unwrap();
        book.restore(at, note);
        let order: Vec<u64> = book.notes.iter().map(|note| note.id).collect();
        assert_eq!(order, [ids[2], ids[1], ids[0]]);
    }

    #[test]
    fn a_note_is_named_shown_and_sent_by_its_title_else_its_first_line() {
        let titled = Note {
            title: " P3 follow-ups ".into(),
            body: "Ask leo.\n\nThe cheap ones together.\n".into(),
            ..Note::default()
        };
        assert_eq!(titled.name(), "P3 follow-ups");
        assert_eq!(titled.preview(), "Ask leo. The cheap ones together.");
        assert_eq!(
            titled.message(),
            "Note: P3 follow-ups\n\nAsk leo.\n\nThe cheap ones together."
        );
        let untitled = Note {
            body: "\nAsk alice about the release".into(),
            ..Note::default()
        };
        assert_eq!(untitled.name(), "Ask alice about the release");
        assert_eq!(untitled.preview(), "no name yet");
        assert_eq!(untitled.message(), "Ask alice about the release");
        assert!(untitled.matches("ALICE") && !untitled.matches("leo"));
    }

    #[test]
    fn the_list_says_when_a_note_was_edited_in_the_fewest_words() {
        let now = Local
            .with_ymd_and_hms(2026, 12, 11, 15, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        assert_eq!(when(now - 20, now), "now");
        assert_eq!(when(now - 12 * 60, now), "12m");
        assert_eq!(when(now - 2 * 3_600, now), "2h");
        assert_eq!(when(now - 24 * 3_600, now), "yesterday");
        assert_eq!(when(now - 3 * 86_400, now), "Tue");
        assert_eq!(when(now - 9 * 86_400, now), "2 Dec");
    }
}
