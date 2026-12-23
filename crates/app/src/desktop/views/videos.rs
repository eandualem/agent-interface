//! The Videos list: its column of search and authors, then every video as a
//! card of its still, length, title, author and time, grouped by day.
//!
//! It is made for a very large number. Agent Interface Core orders and
//! filters, and the list holds the pages scrolled to: the first at once, the
//! next ahead of the scroll, one read at a time. Only cards in or near sight
//! are built ([`listing::long`]) and read their stills ([`stills`]).

use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc, time::Duration};

use agent_interface_roster::{
    StreamCancel,
    videos::{self as api, Author, Page, Query, Record, Source},
};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, SharedString, Subscription, Task, Window, canvas,
    div, prelude::*, px,
};

use super::{
    listing::{self, Agent, Entry, Filter, Pick, Piece, Shelf},
    selection::{self, Selectable, Selection, Words},
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
};

mod stills;
pub(in crate::desktop) mod trial;

/// How far beyond sight cards are built and read their stills, in screens.
const REACH: f32 = 0.5;

/// The next page is read once a card this near the last held is built: half
/// a page, several screens.
const AHEAD: usize = api::PAGE_LIMIT / 2;

/// After a new search or author, how long the old cards stay for the answer
/// to take their place: most come sooner, and the list does not blink.
const STAY: Duration = Duration::from_millis(150);

/// The videos held, in the order Core gave them, and where they stand.
#[derive(Default)]
struct Held {
    records: Vec<Arc<Record>>,
    /// The videos among them, each held once.
    videos: HashSet<String>,
    /// Each day's heading and how many cards stand under it.
    days: Vec<(SharedString, usize)>,
    /// Each card's selectable words, title then author.
    words: Vec<Rc<Words>>,
    /// The day the headings were made on.
    today: Option<chrono::NaiveDate>,
}

impl Held {
    /// Add `records` after those held. A video held already moved here: it
    /// got a new version while the pages were read.
    fn add(&mut self, records: Vec<Record>, today: chrono::NaiveDate) {
        let moved: HashSet<&str> = records
            .iter()
            .map(|record| record.video_id.as_str())
            .filter(|&video| self.videos.contains(video))
            .collect();
        if !moved.is_empty() {
            self.records
                .retain(|record| !moved.contains(record.video_id.as_str()));
        }
        let anew = !moved.is_empty() || self.today != Some(today);
        for record in records {
            self.videos.insert(record.video_id.clone());
            self.records.push(Arc::new(record));
        }
        if anew {
            self.lay(today);
        } else {
            self.lay_from(self.words.len() / 2, today);
        }
    }

    /// Group every card again, as on `today`.
    fn lay(&mut self, today: chrono::NaiveDate) {
        self.days.clear();
        self.words.clear();
        self.today = Some(today);
        self.lay_from(0, today);
    }

    fn lay_from(&mut self, first: usize, today: chrono::NaiveDate) {
        for record in &self.records[first..] {
            let day = listing::day(published(record), today);
            match self.days.last_mut() {
                Some((last, cards)) if *last == day => *cards += 1,
                _ => self.days.push((day.into(), 1)),
            }
            self.words
                .extend([record.title.as_str(), record.author()].map(Words::plain));
        }
    }

    fn groups(&self) -> Rc<[usize]> {
        self.days.iter().map(|(_, cards)| *cards).collect()
    }
}

/// Which page is read next, or being read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// The first page of a new query: what is held is another query's.
    First,
    After(u64),
    /// The last page is held.
    End,
    /// The read failed: the person asks for it again.
    Failed(Option<u64>),
}

pub(in crate::desktop) struct Videos {
    selection: RefCell<Selection>,
    focus: FocusHandle,
    source: Arc<dyn Source>,
    held: Held,
    authors: Vec<Author>,
    query: Query,
    next: Next,
    /// The read of a page, one at a time. A new query stops it; no answer to
    /// an old one is ever taken.
    reading: Option<(StreamCancel, Task<()>)>,
    _authors: Task<()>,
    _stay: Task<()>,
    /// Videos not opened yet.
    new: HashSet<String>,
    /// Where the cards' words start among the selectable words.
    first_word: usize,
    /// One past the last card built in this frame.
    built: usize,
    stills: stills::Stills,
    list: Filter,
    search: Entity<NameField>,
    width: listing::Width,
    reveal: listing::Reveal,
    reach: f32,
    _searched: Subscription,
}

impl Videos {
    pub(super) fn new(
        source: Arc<dyn Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| NameField::bare_filter(window, cx));
        let searched = cx.subscribe_in(
            &search,
            window,
            |view: &mut Self, _, event: &NameEvent, window, cx| match event {
                NameEvent::Changed(query) => {
                    view.list.query = query.clone();
                    view.ask(cx);
                }
                // Escape in the search gives the keys back to the list.
                NameEvent::Cancel => {
                    window.focus(&view.focus, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        cx.on_release(|view: &mut Self, cx| {
            if let Some((cancel, _)) = view.reading.take() {
                cancel.stop();
            }
            stills::release(&mut view.stills, cx);
        })
        .detach();
        let mut view = Self {
            selection: Default::default(),
            focus: cx.focus_handle(),
            source,
            held: Default::default(),
            authors: Vec::new(),
            query: Default::default(),
            next: Next::First,
            reading: None,
            _authors: Task::ready(()),
            _stay: Task::ready(()),
            new: Default::default(),
            first_word: 0,
            built: 0,
            stills: Default::default(),
            list: Default::default(),
            search,
            width: Default::default(),
            reveal: Default::default(),
            reach: REACH,
            _searched: searched,
        };
        view.read_page(cx);
        view.read_authors(cx);
        view
    }

    fn read_authors(&mut self, cx: &mut Context<Self>) {
        let source = self.source.clone();
        self._authors = cx.spawn(async move |view, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { source.authors(&StreamCancel::new()) })
                .await;
            // Without them the list itself still works.
            if let Ok(authors) = read {
                let _ = view.update(cx, |view, cx| {
                    view.authors = authors.items;
                    cx.notify();
                });
            }
        });
    }

    /// The search or the author changed: read the first page of what is
    /// asked for now. The cards held stay a moment for it to replace.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let query = Query {
            author_id: self.list.agent.as_ref().map(|agent| agent.id.clone()),
            search: self
                .list
                .query
                .trim()
                .chars()
                .take(api::SEARCH_LIMIT)
                .collect(),
            ..Query::default()
        };
        cx.notify();
        if query == self.query {
            return;
        }
        self.query = query;
        self.next = Next::First;
        if let Some((cancel, _)) = self.reading.take() {
            cancel.stop();
        }
        self.read_page(cx);
        self._stay = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(STAY).await;
            let _ = view.update(cx, |view, cx| {
                if view.next == Next::First {
                    view.clear();
                    cx.notify();
                }
            });
        });
    }

    fn clear(&mut self) {
        self.held = Held::default();
        self.list.cursor = None;
        self.reveal.to_top();
    }

    /// Read the next page, unless one is being read.
    fn read_page(&mut self, cx: &mut Context<Self>) {
        let before = match self.next {
            Next::First => None,
            Next::After(before) => Some(before),
            Next::End | Next::Failed(_) => return,
        };
        if self.reading.is_some() {
            return;
        }
        let cancel = StreamCancel::new();
        // Dropped with `reading`, so the answer to an old query goes nowhere.
        let task = cx.spawn({
            let (source, query, cancel) = (self.source.clone(), self.query.clone(), cancel.clone());
            async move |view, cx| {
                let read = cx
                    .background_executor()
                    .spawn(async move { source.list(&query, before, api::PAGE_LIMIT, &cancel) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.reading = None;
                    view.take(before, read);
                    cx.notify();
                });
            }
        });
        self.reading = Some((cancel, task));
    }

    /// Take the answer for the page after `before`.
    fn take(&mut self, before: Option<u64>, read: Result<Page, api::Error>) {
        if self.next == Next::First {
            self.clear();
        }
        self.next = match read {
            Ok(page) => {
                let next = page.next();
                self.held.add(page.items, listing::today());
                next.map_or(Next::End, Next::After)
            }
            Err(_) => Next::Failed(before),
        };
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let today = listing::today();
        if self.held.today.is_some_and(|made| made != today) {
            self.held.lay(today);
        }
        let slim = self.width.slim();
        self.built = 0;
        self.first_word = self.selection.borrow_mut().reserve(&self.held.words);
        let mut page = listing::page("videos-cards", &self.reveal, slim);
        if !self.held.records.is_empty() {
            page = page
                .child(listing::long(
                    self.held.groups(),
                    self.width.columns(4),
                    card_height,
                    self.reach,
                    self.cursor_place(),
                    cx.processor(|view: &mut Self, (piece, width), window, cx| {
                        view.piece(piece, width, window, cx)
                    }),
                ))
                .child(self.settled(cx));
        } else if !matches!(self.next, Next::Failed(_)) {
            page = page.child(listing::nothing(match self.next {
                Next::End if self.query == Query::default() => "No videos yet",
                Next::End => "Nothing matches",
                _ => "Reading…",
            }));
        }
        if let Next::Failed(before) = self.next {
            page = page.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(listing::nothing("The videos could not be read"))
                    .child(
                        ui::text_action("videos-again", "Try again").on_click(cx.listener(
                            move |view, _, _, cx| {
                                view.next = before.map_or(Next::First, Next::After);
                                view.read_page(cx);
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        let find = listing::find(
            &self.search,
            "Find a video",
            self.search.read(cx).focus.is_focused(window),
            cx,
        );
        let choices = self.choices(today, cx);
        // A slim list's search and choices are in the bar.
        let mut controls = ui::toolbar_end();
        let side = if slim {
            controls = controls
                .child(listing::slim_find(find))
                .child(listing::choices_button(
                    "videos-choices",
                    self.list
                        .agent
                        .as_ref()
                        .map_or("All videos".into(), |agent| agent.name.clone()),
                    &self.list,
                    choices,
                    list,
                    cx,
                ));
            None
        } else {
            Some(listing::side(find, choices))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(super::reports::bar_frame(
                div().child(controls),
                super::reports::Reach::Column,
                None,
            ))
            .child(listing::body(&self.width, &cx.entity(), list, side, page))
    }

    /// Laid after the cards, so it runs once they are built: reads the stills
    /// they asked for, and the next page when they near the last one held.
    fn settled(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        canvas(
            move |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let source = view.source.clone();
                    stills::settle(view, &source, window, cx);
                    if view.built + AHEAD >= view.held.records.len() {
                        view.read_page(cx);
                    }
                });
            },
            |_, _, _, _| {},
        )
        .flex_shrink_0()
        .size(px(0.))
    }

    fn piece(
        &mut self,
        piece: Piece,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match piece {
            Piece::Head(day) => listing::head(self.held.days[day].0.clone()).into_any_element(),
            Piece::Card(place) => self.card(place, width, window, cx).into_any_element(),
        }
    }

    /// A video's card: its still with its length, its title with a dot while
    /// it is new, then who made it and when. A title too long for it is
    /// whole in its tip.
    fn card(
        &mut self,
        place: usize,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        self.built = self.built.max(place + 1);
        let record = self.held.records[place].clone();
        let entry = &entry(&record, self.new.contains(&record.video_id));
        let focused = self.list.cursor.as_deref() == Some(entry.key.as_str());
        let side = (width * window.scale_factor()).ceil() as u32;
        let still = self.stills.want(&record, side);
        // The still's corners are rounded as the card's inside its border.
        let corner = px(t.radius.card - t.size.hairline);
        let picture = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(listing::page_ground())
            .rounded_t(corner)
            .map(|el| match still {
                stills::Still::Shown(image) => el.child(
                    gpui::img(image)
                        .size_full()
                        .rounded_t(corner)
                        .object_fit(gpui::ObjectFit::Contain),
                ),
                stills::Still::Awaited => el,
                stills::Still::Unreadable => el.child(ui::icon("film", t.size.icon_large, c.muted)),
            })
            .child(
                ui::text(
                    div()
                        .absolute()
                        .right(px(t.space.s8))
                        .bottom(px(t.space.s8))
                        .flex()
                        .items_center()
                        .h(px(t.size.chip - t.space.s4))
                        .px(px(t.space.s6))
                        .rounded(px(t.radius.key))
                        .bg(ui::over_picture())
                        .text_color(c.text),
                    &t.text.meta,
                )
                .child(length(record.duration_ms)),
            );
        self.selection
            .borrow_mut()
            .resume(self.first_word + 2 * place);
        let title = ui::text(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.text),
            &t.text.row_selected,
        )
        .child(selection::row_text(self, &entry.title, cx));
        let dot = entry.tag.map_or(0.0, |_| t.size.dot + t.space.s8);
        let room = width - 2.0 * (t.size.hairline + t.space.s14) - dot;
        let whole = (title_width(&entry.title, window) > room)
            .then(|| SharedString::from(entry.title.clone()));
        let words = div()
            .flex_shrink_0()
            .h(px(t.size.list_video_words))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(t.space.s4))
            .px(px(t.space.s14))
            .border_t(px(t.size.hairline))
            .border_color(ui::rule())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .children(entry.tag.map(|_| ui::dot(c.accent)))
                    .child(title.id("title").when_some(whole, |el, whole| {
                        el.tooltip(move |_, cx| {
                            cx.new(|_| {
                                ui::Tip::new(whole.clone()).max_width(tokens().size.list_tip)
                            })
                            .into()
                        })
                    })),
            )
            .child(listing::footer(self, entry, listing::today(), false, cx));
        listing::card(
            SharedString::from(format!("video-card-{}", entry.key)),
            focused,
        )
        .children(focused.then(|| self.reveal.mark()))
        .child(picture)
        .child(words)
    }

    /// All videos, then who made them, the latest first.
    fn choices(&self, today: chrono::NaiveDate, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let filter = &self.list;
        let all = listing::choice(
            "videos-all",
            Some("film"),
            "All videos",
            filter.agent.is_none(),
        )
        .on_click(cx.listener(|view, _, _, cx| view.pick(Pick::Shelf(Shelf::All), cx)));
        let mut choices = vec![all.into_any_element()];
        if !self.authors.is_empty() {
            choices.push(listing::side_label("Made by").into_any_element());
        }
        choices.extend(self.authors.iter().map(|author| {
            let agent = Agent {
                name: author
                    .agent_name
                    .as_ref()
                    .unwrap_or(&author.author_name)
                    .clone(),
                id: author.author_id.clone(),
            };
            listing::writer(
                SharedString::from(format!("videos-author-{}", agent.id)),
                &agent,
                seconds(&author.latest_at),
                today,
                filter.chose(&agent),
            )
            .on_click(cx.listener(move |view, _, _, cx| view.pick(Pick::Writer(agent.clone()), cx)))
            .into_any_element()
        }));
        choices
    }

    fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.list.pick(pick);
        self.ask(cx);
    }

    /// Where the keyboard's card stands among those held.
    fn cursor_place(&self) -> Option<usize> {
        let cursor = self.list.cursor.as_deref()?;
        self.held
            .records
            .iter()
            .position(|record| record.video_id == cursor)
    }

    /// The list's keys: the arrows move over the cards, and / goes to the
    /// search; an open menu has them first. Whether the key was used.
    fn key(&mut self, key: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.list.menu_key(key) {
            cx.notify();
            return true;
        }
        if key.modifiers.modified() {
            return false;
        }
        if key.key == "/" {
            let focus = self.search.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
            return true;
        }
        let Some(last) = self.held.records.len().checked_sub(1) else {
            return false;
        };
        let (groups, columns) = (self.held.groups(), self.width.columns(4));
        let to = match (key.key.as_str(), self.cursor_place()) {
            ("down" | "right", None) => 0,
            ("up" | "left", None) => last,
            ("left", Some(at)) => at.saturating_sub(1),
            ("right", Some(at)) => (at + 1).min(last),
            ("up", Some(at)) => listing::step_line(&groups, columns, at, true),
            ("down", Some(at)) => listing::step_line(&groups, columns, at, false),
            _ => return false,
        };
        self.list.cursor = Some(self.held.records[to].video_id.clone());
        self.reveal.request();
        cx.notify();
        true
    }
}

fn list(view: &mut Videos) -> &mut Filter {
    &mut view.list
}

/// A card's height at its width: a still of 16 to 9 inside its border, over
/// its words.
fn card_height(width: f32) -> f32 {
    let t = tokens();
    let border = 2.0 * t.size.hairline;
    ((width - border) * 9.0 / 16.0).round() + t.size.list_video_words + border
}

/// How wide `title` is on a card, whole.
fn title_width(title: &str, window: &Window) -> f32 {
    let style = &tokens().text.row_selected;
    let mut run = window.text_style().to_run(title.len());
    run.font.weight = style.weight();
    window
        .text_system()
        .shape_line(title.to_owned().into(), style.size(), &[run], None)
        .width
        .into()
}

/// A length as a clock shows it: `0:09`, `12:30`, `1:02:03`.
fn length(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn seconds(at: &str) -> f64 {
    agent_interface_roster::views::epoch_seconds(at)
        .filter(|at| at.is_finite())
        .unwrap_or(0.0)
}

fn published(record: &Record) -> f64 {
    seconds(&record.created_at)
}

/// `record` as the list's shared parts show it.
fn entry(record: &Record, new: bool) -> Entry {
    Entry {
        key: record.video_id.clone(),
        title: record.title.clone(),
        who: record.author().to_owned(),
        author: record.author_id.clone(),
        at: published(record),
        tag: new.then_some("new"),
        pinned: false,
        archived: false,
        rows: None,
        about: String::new(),
        line: None,
        detail: String::new(),
    }
}

impl Selectable for Videos {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Render for Videos {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drawn = loop {
            self.selection.borrow_mut().begin();
            let content = self.draw(window, cx);
            if !self.selection.borrow_mut().finish() {
                break content;
            }
        };
        drawn
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let searching = view.search.read(cx).focus.is_focused(window);
                if !searching && view.key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(selection::events(cx))
    }
}

#[cfg(test)]
mod tests;
