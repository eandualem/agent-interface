//! The Videos list: its column of search and authors, then every video as a
//! card of its still, length, title, author and time, grouped by day.
//!
//! It is made for a very large number. Agent Interface Core orders and
//! filters, and the list holds the pages scrolled to: the first at once, the
//! next ahead of the scroll, one read at a time. Only cards in or near sight
//! are built ([`listing::long`]) and read their stills ([`stills`]). A card
//! opens its video in the list's place ([`player`]).

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use agent_interface_roster::{
    StreamCancel,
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
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
};

mod player;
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
    /// The read of the authors, stopped by a later one.
    reading_authors: Option<(StreamCancel, Task<()>)>,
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
    /// The video opened in the list's place.
    open: Option<player::Open>,
    /// Its page and where that stands, also for the pane, which hides and
    /// cuts it.
    placing: Rc<RefCell<Placing>>,
    /// Whether videos can be played on this system.
    plays: bool,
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
            for (cancel, _) in view
                .reading
                .take()
                .into_iter()
                .chain(view.reading_authors.take())
            {
                cancel.stop();
            }
            stills::release(&mut view.stills, cx);
            view.placing.borrow_mut().clear();
        })
        .detach();
        let mut view = Self {
            selection: Default::default(),
            focus: cx.focus_handle(),
            source,
            held: Held::default(),
            authors: None,
            query: Default::default(),
            next: Next::First,
            reading: None,
            stale: false,
            reading_authors: None,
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
            open: None,
            placing: Default::default(),
            plays: cfg!(target_os = "macos"),
            _searched: searched,
        };
        view.read_page(cx);
        view.read_authors(cx);
        view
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

    /// Videos were published or corrected, or the connection came back. The
    /// list takes that in once it is at its top: nothing moves under a person
    /// who is further down. A first page that failed, or that Core did not
    /// have, is read again too.
    pub(super) fn changed(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        self.read_authors(cx);
        cx.notify();
    }

    fn at_top(&self) -> bool {
        // As `f32`: the wheel turned down over a list that fits leaves -0.0,
        // which `Pixels` orders below 0.
        f32::from(self.reveal.handle().offset().y) >= 0.0
    }

    /// Read what the list needs next, one page at a time: at its top the
    /// first again after a change, else the next once the cards near the last
    /// one held were built.
    fn read_on(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            return;
        }
        if self.stale && self.at_top() && self.next != Next::First {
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
            self.next = before.map_or(Next::First, Next::After);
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
            Next::End | Next::Absent | Next::Failed(_) => return,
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
            Err(_) => Next::Failed(before),
        };
    }

    /// Take the first page read again after a change: the list starts anew
    /// from it, in any order. Meanwhile scrolled down, it is for the next
    /// time at the top; not read, what is held stays until the next change.
    fn take_again(&mut self, read: Result<Page, api::Error>) {
        if matches!(self.next, Next::First | Next::Absent | Next::Failed(None)) {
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
        if let Some(open) = self.draw_open() {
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
                card_height,
                self.reach,
                self.cursor_place(),
                cx.processor(|view: &mut Self, (piece, spot), window, cx| {
                    view.piece(piece, spot, window, cx)
                }),
            ));
        } else if !matches!(self.next, Next::Failed(_)) {
            page = page.child(listing::nothing(match self.next {
                Next::End if self.query.author_id.is_none() && self.query.search.is_empty() => {
                    "No videos yet"
                }
                Next::End => "Nothing matches",
                Next::Absent => "Videos need a newer Agent Interface Core",
                _ => "Reading…",
            }));
        }
        if let Next::Failed(_) = self.next {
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
        let orders = vec![
            (Sort::Newest, false),
            (Sort::Newest, true),
            (Sort::Title, false),
        ];
        controls = controls.child(listing::order_button(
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
        ));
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

    /// A video's card: its still with its length, its title with a dot while
    /// it is new, then who made it and when. A title too long for it is
    /// whole in its tip. Only the still has a shape: the pointer strengthens
    /// its edge, and the keyboard's card has the ring of a selected one round
    /// it, on the page's ground: the ring is half see-through, and over a
    /// bright still it would be gone.
    fn card(
        &mut self,
        place: usize,
        Spot { width, near }: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        if near {
            self.built = self.built.max(place + 1);
        }
        let record = self.held.records[place].clone();
        let opened = record.clone();
        let entry = &entry(&record, self.new.contains(&record.video_id));
        let focused = self.list.cursor.as_deref() == Some(entry.key.as_str());
        let side = (width * window.scale_factor()).ceil() as u32;
        let still = if near {
            self.stills.want(&record, side)
        } else {
            stills::Still::Awaited
        };
        let card = SharedString::from(format!("video-card-{}", entry.key));
        let corner = px(t.radius.card);
        // Laid over the still, so it takes no room from the picture.
        let edge = div()
            .absolute()
            .inset_0()
            .rounded(corner)
            .border(px(t.size.hairline))
            .border_color(ui::rule())
            .group_hover(card.clone(), |el| el.border_color(ui::rule_strong()));
        let picture = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(listing::page_ground())
            .rounded(corner)
            .map(|el| match still {
                stills::Still::Shown(image) => el.child(
                    gpui::img(image)
                        .size_full()
                        .rounded(corner)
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
            )
            .child(edge)
            .children(focused.then(|| ui::selection_ring(t.radius.card + t.space.s4, t.space.s4)));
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
        let whole = (title_width(&entry.title, window) > width - dot)
            .then(|| SharedString::from(entry.title.clone()));
        let words = div()
            .flex_shrink_0()
            .h(px(t.size.list_video_words))
            .flex()
            .flex_col()
            .pt(px(t.space.s6))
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
            .child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .whitespace_nowrap()
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(selection::row_text(self, &entry.who, cx)),
                )
                .child(
                    ui::text(listing::time(entry, listing::today()), &t.text.status)
                        .font_family(t.font.ui.clone())
                        .ml_auto(),
                ),
            );
        div()
            .id(card.clone())
            .group(card)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .cursor_pointer()
            .children(focused.then(|| self.reveal.mark()))
            .child(picture)
            .child(words)
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    if !view.selection.borrow().dragged(event) {
                        view.open(opened.clone(), window, cx);
                    }
                }),
            )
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

    /// The list's keys: the arrows move over the cards, Enter opens one, and
    /// / goes to the search; an open menu has them first. Whether the key
    /// was used.
    fn key(&mut self, key: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.open.is_some() {
            return false;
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
                self.open(self.held.records[at].clone(), window, cx);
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

/// A card's height at its width: a still of 16 to 9 over its words.
fn card_height(width: f32) -> f32 {
    (width * 9.0 / 16.0).round() + tokens().size.list_video_words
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
        others: Vec::new(),
        at: published(record),
        tag: new.then_some("new"),
        active: false,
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
