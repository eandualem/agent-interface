//! The Videos list: its column of search and authors, then every video as a
//! card of its still, length, title, author and time, grouped by day.
//!
//! It is made for a very large number. Agent Interface Core orders and
//! filters, and the list holds the pages scrolled to: the first at once, the
//! next ahead of the scroll, one read at a time. Only cards in or near sight
//! are built ([`listing::long`]) and read their stills ([`stills`]). A card
//! opens its video in the list's place ([`player`]).

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc, time::Duration};

use agent_interface_roster::{
    StreamCancel,
    profiles::Connection,
    videos::{self as api, Author, Order, Page, Query, Record, Source},
};
use futures::channel::oneshot;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, SharedString, Subscription, Task, Window, canvas,
    div, prelude::*, px,
};

use super::{
    listing::{self, Agent, Entry, Filter, Pick, Piece, Shelf, Sort, Spot},
    selection::{self, Selectable, Selection, Words},
    web_placing::Placing,
};
use crate::desktop::{
    components as ui, held,
    name::{NameEvent, NameField},
};

mod asking;
mod card;
pub(super) use card::length;
mod news;
mod player;
mod stills;
pub(super) use player::Pressed;
pub(in crate::desktop) mod trial;
mod versions;

/// How far beyond sight cards are built and read their stills, in screens.
const REACH: f32 = 0.5;

/// The next page is read once a card this near the last held is built: half
/// a page, several screens.
const AHEAD: usize = api::PAGE_LIMIT / 2;

/// After a new search or author, how long the old cards stay for the answer
/// to take their place: most come sooner, and the list does not blink.
const STAY: Duration = Duration::from_millis(150);

/// Run `read` on a thread of its own, as Documents reads: it blocks until
/// Core answers or it is cancelled, and a Core that hangs must not keep the
/// workers every view shares.
fn apart<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    let (tell, told) = oneshot::channel();
    // Not started, it drops `tell`, and the caller takes the read as failed.
    let started = std::thread::Builder::new()
        .name("videos-read".into())
        .spawn(move || {
            let _ = tell.send(read());
        });
    if let Err(error) = started {
        tracing::warn!(%error, "Could not start a read of videos");
    }
    told
}

/// The videos held, in the order Core gave them, and where they stand. What
/// a draw takes from it is ready: nothing here is gone through to draw.
#[derive(Default)]
struct Held {
    records: Vec<Arc<Record>>,
    /// Each video's place among them; each is held once.
    places: HashMap<String, usize>,
    /// Whether they stand under the days they were published on.
    by_day: bool,
    /// Each heading and how many cards stand under it.
    days: Vec<(SharedString, usize)>,
    groups: Rc<listing::Groups>,
    /// Each card's selectable words, title then author.
    words: Vec<Rc<Words>>,
    /// Another number whenever `words` change other than at their end.
    made: u64,
    /// The day the headings were made on.
    today: Option<chrono::NaiveDate>,
}

impl Held {
    /// Add `records` after those held. A video held already stays where and
    /// as it is: it got a new version while the pages were read, and taking
    /// it out would move every card after it. [`Videos::changed`] sees to it.
    fn add(&mut self, records: Vec<Record>, today: chrono::NaiveDate) {
        let first = self.records.len();
        for record in records {
            if !self.places.contains_key(&record.video_id) {
                self.places
                    .insert(record.video_id.clone(), self.records.len());
                self.records.push(Arc::new(record));
            }
        }
        self.words.extend(
            self.records[first..]
                .iter()
                .flat_map(|record| [record.title.as_str(), record.author()].map(Words::plain)),
        );
        if self.today == Some(today) {
            self.lay(first, today);
        } else {
            self.lay(0, today);
        }
    }

    /// Put the cards from `first` on under their headings, as on `today`.
    fn lay(&mut self, first: usize, today: chrono::NaiveDate) {
        self.today = Some(today);
        if first == 0 {
            self.days.clear();
        }
        for record in &self.records[first..] {
            let day = if self.by_day {
                listing::day(published(record), today)
            } else {
                String::new()
            };
            match self.days.last_mut() {
                Some((last, cards)) if *last == day => *cards += 1,
                _ => self.days.push((day.into(), 1)),
            }
        }
        let cards = self.days.iter().map(|(_, cards)| *cards);
        self.groups = Rc::new(listing::Groups::new(cards));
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
    /// This Core has no videos: it is older, or the home of a joined machine
    /// is. Read again after a change, as an update may bring them.
    Absent,
    /// The read failed: the person asks for it again.
    Failed(Option<u64>),
    /// The profile's home was away, which the profile's line says. Read again
    /// after a change, as once the home is back.
    Away(Option<u64>),
}

impl Next {
    /// The page after `before`, once more.
    fn again(before: Option<u64>) -> Self {
        before.map_or(Self::First, Self::After)
    }
}

pub(in crate::desktop) struct Videos {
    selection: RefCell<Selection>,
    focus: FocusHandle,
    source: Arc<dyn Source>,
    held: Held,
    /// None until they were read once.
    authors: Option<Vec<Author>>,
    query: Query,
    next: Next,
    /// The read of a page, one at a time. A new query stops it; no answer to
    /// an old one is ever taken.
    reading: Option<(StreamCancel, Task<()>)>,
    /// Whether videos changed since the first page was read.
    stale: bool,
    /// Core's word that they did, heard while the list is on screen.
    news: RefCell<Option<(Entity<news::News>, Subscription)>>,
    /// The read of the authors, stopped by a later one.
    reading_authors: Option<(StreamCancel, Task<()>)>,
    _stay: Task<()>,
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
    /// The video opened in the list's place.
    open: Option<player::Open>,
    asking: asking::Asking,
    versions: versions::Versions,
    /// Its page and where that stands, also for the pane, which hides and
    /// cuts it.
    pub(super) placing: Rc<RefCell<Placing>>,
    /// What this system lacks to play them, if anything.
    lacks: Option<SharedString>,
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
            view.release_list(cx);
            view.placing.borrow_mut().clear();
        })
        .detach();
        Self {
            selection: Default::default(),
            focus: cx.focus_handle(),
            source,
            held: Held::default(),
            authors: None,
            query: Default::default(),
            next: Next::First,
            reading: None,
            stale: false,
            news: Default::default(),
            reading_authors: None,
            _stay: Task::ready(()),
            first_word: 0,
            built: 0,
            stills: Default::default(),
            list: Default::default(),
            search,
            width: Default::default(),
            reveal: Default::default(),
            reach: REACH,
            open: None,
            asking: Default::default(),
            versions: Default::default(),
            placing: Default::default(),
            lacks: player::lacks().map(Into::into),
            _searched: searched,
        }
    }

    fn read_authors(&mut self, cx: &mut Context<Self>) {
        if let Some((cancel, _)) = self.reading_authors.take() {
            cancel.stop();
        }
        let cancel = StreamCancel::new();
        let task = cx.spawn({
            let (source, cancel) = (self.source.clone(), cancel.clone());
            async move |view, cx| {
                let read = apart(move || source.authors(&cancel)).await;
                let _ = view.update(cx, |view, cx| {
                    view.reading_authors = None;
                    // Without them the list itself still works.
                    if let Ok(Ok(authors)) = read {
                        view.authors = Some(authors.items);
                        cx.notify();
                    }
                });
            }
        });
        self.reading_authors = Some((cancel, task));
    }

    /// The search, the author or the order changed: read the first page of what is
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
            order: match self.list.sort {
                (Sort::Title, _) => Order::Title,
                (_, true) => Order::Oldest,
                (_, false) => Order::Newest,
            },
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
        self.held = Held {
            by_day: self.query.order != Order::Title,
            made: self.held.made + 1,
            ..Held::default()
        };
        self.list.cursor = None;
        self.reveal.to_top();
    }

    /// The list is on screen, until it is hidden or left: it takes in what
    /// it missed and hears of each change over `connection`.
    pub(super) fn shown(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        if self.news.get_mut().is_none() {
            let news = news::News::shared(connection, cx);
            let heard = cx.observe(&news, |view, _, cx| view.changed(cx));
            *self.news.get_mut() = Some((news, heard));
        }
        self.changed(cx);
    }

    /// Videos were published or corrected, or the connection or the profile's
    /// home came back. The list takes that in once it is at its top: nothing
    /// moves under a person who is further down. A first page that failed, or
    /// that Core did not have, is read again too, and any page that the home
    /// was away for.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        self.stills.home_is_back();
        if let Next::Away(before) = self.next {
            self.next = Next::again(before);
        }
        self.read_authors(cx);
        cx.notify();
    }

    fn at_top(&self) -> bool {
        // As `f32`: the wheel turned down over a list that fits leaves -0.0,
        // which `Pixels` orders below 0.
        f32::from(self.reveal.handle().offset().y) >= 0.0
    }

    /// Read what the list needs next, one page at a time: the first as it is
    /// first drawn, since a video opened from a Document needs no list; at its
    /// top that one again after a change; else the next once the cards near
    /// the last one held were built.
    fn read_on(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            return;
        }
        if self.next == Next::First {
            self.stale = false;
            self.read_page(cx);
            if self.reading_authors.is_none() {
                self.read_authors(cx);
            }
        } else if self.stale && self.at_top() {
            self.stale = false;
            self.read(None, true, cx);
        } else if !self.held.records.is_empty() && self.built + AHEAD >= self.held.records.len() {
            self.read_page(cx);
        }
    }

    /// Read the page that failed once more, and who made the videos while
    /// that is not known: an earlier read of it may hang.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        if let Next::Failed(before) = self.next {
            self.next = Next::again(before);
            self.read_page(cx);
            if self.authors.is_none() {
                self.read_authors(cx);
            }
            cx.notify();
        }
    }

    /// Read the next page, unless one is being read.
    fn read_page(&mut self, cx: &mut Context<Self>) {
        let before = match self.next {
            Next::First => None,
            Next::After(before) => Some(before),
            Next::End | Next::Absent | Next::Failed(_) | Next::Away(_) => return,
        };
        if self.reading.is_none() {
            self.read(before, false, cx);
        }
    }

    /// Read the page after `before`; `again` when it is the first once more.
    fn read(&mut self, before: Option<u64>, again: bool, cx: &mut Context<Self>) {
        let cancel = StreamCancel::new();
        // Dropped with `reading`, so the answer to an old query goes nowhere.
        let task = cx.spawn({
            let (source, query, cancel) = (self.source.clone(), self.query.clone(), cancel.clone());
            async move |view, cx| {
                let read = apart(move || source.list(&query, before, api::PAGE_LIMIT, &cancel))
                    .await
                    .unwrap_or(Err(api::Error::Unavailable));
                let _ = view.update(cx, |view, cx| {
                    view.reading = None;
                    // Core is back: they failed with the list.
                    let back = read.is_ok() && view.authors.is_none();
                    if back && view.reading_authors.is_none() {
                        view.read_authors(cx);
                    }
                    if again {
                        view.take_again(read);
                    } else {
                        view.take(before, read);
                    }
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
            Err(api::Error::Missing) if before.is_none() => Next::Absent,
            Err(api::Error::HomeAway(_)) => Next::Away(before),
            Err(_) => Next::Failed(before),
        };
    }

    /// Take the first page read again after a change: the list starts anew
    /// from it, in any order. Meanwhile scrolled down, it is for the next
    /// time at the top; not read, what is held stays until the next change.
    fn take_again(&mut self, read: Result<Page, api::Error>) {
        if matches!(
            self.next,
            Next::First | Next::Absent | Next::Failed(None) | Next::Away(None)
        ) {
            // None is held, so this is its answer, whatever it says. `First`
            // is the person who asked for it again meanwhile.
            self.next = Next::First;
            self.take(None, read);
        } else if !self.at_top() {
            self.stale = true;
        } else if let Ok(page) = read {
            let cursor = self.list.cursor.take();
            self.next = Next::First;
            self.take(None, Ok(page));
            self.list.cursor = cursor.filter(|cursor| self.held.places.contains_key(cursor));
        }
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        self.play_sought(window, cx);
        if let Some(open) = self.draw_open(cx) {
            return open;
        }
        let today = listing::today();
        if self.held.today.is_some_and(|made| made != today) {
            self.held.lay(0, today);
        }
        let slim = self.width.slim();
        self.built = 0;
        self.first_word = self
            .selection
            .borrow_mut()
            .hold(&self.held.words, self.held.made);
        let mut page = listing::page("videos-cards", &self.reveal, slim);
        if !self.held.records.is_empty() {
            page = page.child(listing::long(
                &self.reveal,
                self.held.groups.clone(),
                self.width.columns(4),
                card::height,
                self.reach,
                self.cursor_place(),
                cx.processor(|view: &mut Self, (piece, spot), window, cx| {
                    view.piece(piece, spot, window, cx)
                }),
            ));
        } else if !matches!(self.next, Next::Failed(_)) {
            let line = match self.next {
                Next::End if self.query.author_id.is_none() && self.query.search.is_empty() => {
                    "No videos yet"
                }
                Next::End => "Nothing matches",
                Next::Absent => "Videos need a newer Agent Interface Core",
                _ => "Reading…",
            };
            page = page.child(listing::nothing(selection::text(self, line, cx)));
        }
        if let Next::Failed(_) = self.next {
            // Not selectable: it comes below the cards, and text that is new on a
            // page ends the selection, which may be a card's title.
            page = page.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(listing::nothing("The videos could not be read"))
                    .child(
                        ui::text_action("videos-again", "Try again")
                            .on_click(cx.listener(|view, _, _, cx| view.try_again(cx))),
                    ),
            );
        }
        page = page.child(self.settled(cx));
        let side = (!slim).then(|| {
            let choices = self.choices(today, cx);
            listing::side(self.find(window, cx), choices)
        });
        div().size_full().flex().flex_col().child(listing::body(
            &self.width,
            &cx.entity(),
            list,
            side,
            page,
        ))
    }

    fn find(&self, window: &Window, cx: &gpui::App) -> gpui::Div {
        let focused = self.search.read(cx).focus.is_focused(window);
        listing::find(&self.search, "Find a video", focused, cx)
    }

    /// The list's controls for the bar over it: how it is ordered, and in a
    /// slim pane also its search and choices.
    pub(super) fn header_controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut controls = ui::toolbar_end();
        if self.width.slim() {
            let choices = self.choices(listing::today(), cx);
            let chosen = self.list.agent.as_ref();
            controls = controls
                .child(listing::slim_find(self.find(window, cx)))
                .child(listing::choices_button(
                    "videos-choices",
                    chosen.map_or("All videos".into(), |agent| agent.name.clone()),
                    &self.list,
                    choices,
                    list,
                    cx,
                ));
        }
        let orders = vec![
            (Sort::Newest, false),
            (Sort::Newest, true),
            (Sort::Title, false),
        ];
        controls.child(listing::order_button(
            "videos-sort",
            &self.list,
            orders,
            list,
            cx,
            |view, order, cx| {
                view.list.sort = order;
                view.list.menu = None;
                view.ask(cx);
            },
        ))
    }

    fn release_list(&mut self, cx: &mut gpui::App) {
        self.news.take();
        self._stay = Task::ready(());
        for (cancel, _) in self
            .reading
            .take()
            .into_iter()
            .chain(self.reading_authors.take())
        {
            cancel.stop();
        }
        stills::release(&mut self.stills, cx);
    }

    /// Another section takes the pane. Keep the place in an unfiltered
    /// list and leave the next read to the first draw on return.
    pub(super) fn leave(&mut self, cx: &mut Context<Self>) {
        self.release_list(cx);
        self.end(None, cx);
        self.list.reset();
        self.search.update(cx, |field, cx| field.clear(cx));
        let all = Query {
            order: self.query.order,
            ..Query::default()
        };
        if self.query != all {
            self.query = all;
            self.next = Next::First;
        }
        // Even a search just cleared can still show its old cards for STAY.
        if self.next == Next::First && !self.held.records.is_empty() {
            self.clear();
        }
    }

    /// Copy what was selected here while the pane around it has the keys.
    pub(super) fn notice_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let mut selection = self.selection.borrow_mut();
        key.key == "c" && selection.has_selection() && selection.key(key, cx)
    }

    /// The list's keys while the pane around it has them, unless they go to
    /// its search.
    pub(super) fn list_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        !self.search.read(cx).focus.is_focused(window) && self.key(key, window, cx)
    }

    /// Laid after the cards, so it runs once they are built: reads the stills
    /// they asked for, and the page the list needs next.
    fn settled(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        canvas(
            move |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let source = view.source.clone();
                    stills::settle(view, &source, window, cx);
                    view.read_on(cx);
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
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match piece {
            Piece::Head(day) => listing::head(self.held.days[day].0.clone()).into_any_element(),
            Piece::Card(place) => self.card(place, spot, window, cx).into_any_element(),
        }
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
        let authors = self.authors.as_deref().unwrap_or_default();
        if !authors.is_empty() {
            choices.push(listing::side_label("Made by").into_any_element());
        }
        choices.extend(authors.iter().map(|author| {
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
        self.held.places.get(cursor).copied()
    }

    /// A key pressed while the keyboard is here, where the pane does not hear
    /// it. The search has its own.
    fn pressed(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // What is typed in the chat is the chat's.
        if self.search.read(cx).focus.is_focused(window) || self.is_in_chat(window, cx) {
            return;
        }
        let key = &event.keystroke;
        if key.key == "escape" && !key.modifiers.modified() {
            // Held down, it goes back one level all the same.
            if held::is_held(event) {
                return;
            }
            if !self.key(key, window, cx) {
                if self.open.is_some() {
                    self.back(window, cx);
                } else {
                    cx.emit(super::Leave);
                }
            }
        } else if !self.key(key, window, cx) && !self.notice_key(key, cx) {
            return;
        }
        cx.stop_propagation();
    }

    /// The list's keys: the arrows move over the cards, Enter opens one, and
    /// / goes to the search; an open menu has them first. Whether the key
    /// was used.
    fn key(&mut self, key: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.open.is_some() {
            return !key.modifiers.modified() && self.open_key(key, window, cx);
        }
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
        let (groups, columns) = (self.held.groups.clone(), self.width.columns(4));
        let to = match (key.key.as_str(), self.cursor_place()) {
            ("down" | "right", None) => 0,
            ("up" | "left", None) => last,
            ("left", Some(at)) => at.saturating_sub(1),
            ("right", Some(at)) => (at + 1).min(last),
            ("up", Some(at)) => listing::step_line(&groups, columns, at, true),
            ("down", Some(at)) => listing::step_line(&groups, columns, at, false),
            ("enter", Some(at)) => {
                self.open(self.held.records[at].clone(), true, window, cx);
                return true;
            }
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

fn seconds(at: &str) -> f64 {
    agent_interface_roster::views::epoch_seconds(at)
        .filter(|at| at.is_finite())
        .unwrap_or(0.0)
}

fn published(record: &Record) -> f64 {
    seconds(&record.created_at)
}

/// `record` as the list's shared parts show it.
fn entry(record: &Record) -> Entry {
    Entry {
        key: record.video_id.clone(),
        title: record.title.clone(),
        who: record.author().to_owned(),
        author: record.author_id.clone(),
        others: Vec::new(),
        at: published(record),
        tag: None,
        active: false,
        pinned: false,
        archived: false,
        rows: None,
        about: String::new(),
        line: None,
        detail: String::new(),
    }
}

impl gpui::EventEmitter<super::Leave> for Videos {}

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
            .on_key_down(cx.listener(Self::pressed))
            .child(selection::events(cx))
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
