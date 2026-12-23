//! Agents asking the owner for a site in their machine's signed-in browser:
//! one list per verified profile connection, read again whenever the push
//! stream says the requests or a browser changed, with Sign in, Decline,
//! and Done or Cancel on the owner's sign-in for each. Waiting on You draws
//! them with [`card`]; Access › Browsers answers them too. The same reads
//! keep which of this machine's signed-in browsers an agent holds, so each is
//! listed under its agent.
use super::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    access::Failure,
    browsers::{
        Change, Complete, Detail, Request, RequestState, SignIn, SignInState, SignInTo, State,
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Div, Entity, SharedString, Task, Window, div, prelude::*, px};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

/// Quarter seconds between attempts to open the stream, and the most they
/// grow to while the service refuses it.
const RETRY: u32 = 12;
const RETRY_REFUSED_MAX: u32 = 240;
/// How long a failed read waits before it is tried again.
const READ_AGAIN: Duration = Duration::from_secs(5);

/// What one read returns: the open requests, the owner's sign-ins for
/// those being signed in, by request ID, whether every one of those
/// sign-ins could be read, the names of other machines asking, and this
/// machine's browsers that agents hold, none when they could not be read.
type Read = Result<(Vec<Request>, HashMap<String, SignIn>, bool, Machines), Error>;

/// A signed-in browser on this machine that an agent holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Held {
    /// The browser, by ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The agent holding it.
    pub agent: String,
    /// Since when, as the service gives it: what tells one hold from the
    /// next.
    pub since: String,
}

/// Machine names by ID.
type Machines = HashMap<String, String>;

/// When `request` was made, for ordering: Core's times vary in their
/// fractional digits, so they don't sort as text.
pub(crate) fn asked_at(request: &Request) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(&request.created_at).ok()
}

/// When `request` was made, as its card says it on the clock of `now`.
pub(crate) fn asked(
    request: &Request,
    now: &chrono::DateTime<chrono::FixedOffset>,
) -> Option<String> {
    asked_at(request).map(|at| moment(&at.with_timezone(&now.timezone()), now))
}

/// A time that may lie days back: "10:12" today, "yesterday 10:12", or with
/// its date, "16 Dec 10:12".
pub(crate) fn moment(
    at: &chrono::DateTime<chrono::FixedOffset>,
    now: &chrono::DateTime<chrono::FixedOffset>,
) -> String {
    let time = at.format("%H:%M");
    match (now.date_naive() - at.date_naive()).num_days() {
        0 => time.to_string(),
        1 => format!("yesterday {time}"),
        _ => format!("{} {time}", at.format("%-d %b")),
    }
}

/// What an answer is.
#[derive(Clone, Copy)]
enum Answer {
    SignIn,
    Decline,
    Done,
    Cancel,
}

pub(super) struct SiteRequests {
    /// The requests waiting for the owner or being signed in for, oldest
    /// first.
    pub open: Vec<Request>,
    /// The owner's sign-in for each request being signed in for, by
    /// request ID.
    pub sign_ins: HashMap<String, SignIn>,
    /// Why the last answer to a request failed, by request ID.
    pub notes: HashMap<String, String>,
    /// Whether the last read worked; none before the first.
    pub current: Option<bool>,
    /// This machine's signed-in browsers that agents hold, by name.
    pub held: Vec<Held>,
    /// Whether `held` was ever read.
    pub held_read: bool,
    /// Reads begun so far, and the one of them `held` is from: a read begun
    /// after a hold was seen elsewhere says whether that hold is still there.
    pub asked: u64,
    pub held_as_of: u64,
    /// The requests with an answer on its way.
    sending: HashSet<String>,
    /// The names of other machines asking, by ID.
    machines: Machines,
    /// Answers made; a read begun before the latest is read again.
    answered: u64,
    service: Connection,
    alive: agent_interface_roster::StreamCancel,
    reading: bool,
    dirty: bool,
    _events: Task<()>,
    _read_again: Option<Task<()>>,
}

impl Drop for SiteRequests {
    fn drop(&mut self) {
        self.alive.stop();
    }
}

impl SiteRequests {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        super::connections::shared_entity(
            connection.connection_key(),
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = agent_interface_roster::StreamCancel::new();
        let running = alive.clone();
        let c = service.clone();
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let _ = std::thread::Builder::new()
            .name("site-requests".into())
            .spawn(move || {
                let mut wait = RETRY;
                while running.is_live() {
                    let mut opened = false;
                    let watched = c.watch_access_with_cancel(&running, &mut |change| {
                        opened = true;
                        // A browser that changed may be held, or let go, or
                        // be the one a request is signed in for.
                        if !matches!(change, Change::Access { .. }) {
                            let _ = tx.unbounded_send(());
                        }
                    });
                    if !running.is_live() || watched == Err(Error::Unsupported) {
                        // A service without the stream is read once.
                        let _ = tx.unbounded_send(());
                        break;
                    }
                    let refused = watched.is_err_and(|e| e != Error::Unavailable);
                    if !refused || opened {
                        wait = RETRY;
                    }
                    // Read meanwhile; the stream reads again once it opens.
                    let _ = tx.unbounded_send(());
                    if !super::connections::sleep_backoff(
                        &running,
                        &mut wait,
                        refused,
                        RETRY_REFUSED_MAX,
                    ) {
                        return;
                    }
                }
            });
        let events = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                let applied = this.update(cx, |requests, cx| requests.refresh(cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            open: Vec::new(),
            sign_ins: HashMap::new(),
            notes: HashMap::new(),
            current: None,
            held: Vec::new(),
            held_read: false,
            asked: 0,
            held_as_of: 0,
            sending: HashSet::new(),
            machines: HashMap::new(),
            answered: 0,
            service,
            alive,
            reading: false,
            dirty: false,
            _events: events,
            _read_again: None,
        }
    }

    /// Read the requests again. A read that fails keeps them shown and is
    /// tried again shortly.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.dirty = true;
            return;
        }
        self.reading = true;
        self._read_again = None;
        self.asked += 1;
        let (c, answered, asked) = (self.service.clone(), self.answered, self.asked);
        // The held browsers are read on their own: only their list says
        // whether a hold ended.
        let read = cx
            .background_executor()
            .spawn(async move { (read(&c), held(&c)) });
        cx.spawn(async move |this, cx| {
            let (result, held) = read.await;
            let _ = this.update(cx, |requests, cx| {
                requests.reading = false;
                // Begun before an answer, it may show the request unanswered.
                if requests.answered == answered {
                    requests.read_held(held, asked, cx);
                    requests.read(result, cx);
                } else {
                    requests.dirty = true;
                }
                if std::mem::take(&mut requests.dirty) {
                    requests.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Keep the held browsers read by the read begun as `asked`. Those that
    /// could not be read stay as last known, and are read again shortly: no
    /// event follows a hold that already changed. A list that is the same
    /// is told of too: it may be the one a watch waits for.
    fn read_held(&mut self, held: Option<Vec<Held>>, asked: u64, cx: &mut Context<Self>) {
        let Some(held) = held else {
            return self.read_again(cx);
        };
        self.held_as_of = asked;
        self.held_read = true;
        self.held = held;
        cx.notify();
    }

    fn read(&mut self, result: Read, cx: &mut Context<Self>) {
        let current = matches!(
            result,
            Ok((_, _, true, _)) | Err(Error::Unsupported | Error::Refused(403 | 404))
        );
        if self.current.replace(current) != Some(current) {
            cx.notify();
        }
        let (open, mut sign_ins, whole, machines) = match result {
            Ok(read) => read,
            // A service without requests, or one that doesn't show them to
            // this app, has none to answer here.
            Err(Error::Unsupported | Error::Refused(403 | 404)) => {
                (Vec::new(), HashMap::new(), true, HashMap::new())
            }
            Err(_) => return self.read_again(cx),
        };
        if !whole {
            // A sign-in that couldn't be read keeps the one known, and is
            // read again shortly.
            for request in open.iter().filter(|r| r.state == RequestState::SigningIn) {
                if let Some(known) = self.sign_ins.get(&request.id) {
                    sign_ins
                        .entry(request.id.clone())
                        .or_insert_with(|| known.clone());
                }
            }
            self.read_again(cx);
        }
        self.notes.retain(|id, _| open.iter().any(|r| &r.id == id));
        if self.open != open || self.sign_ins != sign_ins || self.machines != machines {
            self.open = open;
            self.sign_ins = sign_ins;
            self.machines = machines;
            cx.notify();
        }
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        self._read_again = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READ_AGAIN).await;
            let _ = this.update(cx, |requests, cx| requests.refresh(cx));
        }));
    }

    /// Whether an answer to `id` is on its way.
    pub fn sending(&self, id: &str) -> bool {
        self.sending.contains(id)
    }

    fn answer(&mut self, id: &str, answer: Answer, cx: &mut Context<Self>) {
        let sign_in = self.sign_ins.get(id).map(|s| s.id.clone());
        if self.sending.contains(id)
            || (matches!(answer, Answer::Done | Answer::Cancel) && sign_in.is_none())
        {
            return;
        }
        self.sending.insert(id.to_owned());
        self.notes.remove(id);
        cx.notify();
        let (c, request) = (self.service.clone(), id.to_owned());
        let sign_in = sign_in.unwrap_or_default();
        let sent = cx.background_executor().spawn(async move {
            match answer {
                Answer::SignIn => c
                    .sign_in_browser(&SignInTo::Request {
                        request_id: request,
                    })
                    .map(Some),
                Answer::Decline => c.decline_browser_request(&request).map(|()| None),
                // Only the agent that asked gets the site from here; the
                // owner gives it to others in Access › Browsers.
                Answer::Done => c.complete_sign_in(&sign_in, &Complete::default()).map(Some),
                Answer::Cancel => c.cancel_sign_in(&sign_in).map(|()| None),
            }
        });
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |requests, cx| requests.sent(id, answer, result, cx));
        })
        .detach();
    }

    fn sent(
        &mut self,
        id: String,
        answer: Answer,
        result: Result<Option<Detail>, Failure>,
        cx: &mut Context<Self>,
    ) {
        self.sending.remove(&id);
        self.answered += 1;
        match result {
            // The sign-in begun shows its Done and Cancel before the read.
            Ok(Some(detail)) if matches!(answer, Answer::SignIn) => {
                if let Some(sign_in) = detail.sign_in
                    && sign_in.request_id.as_deref() == Some(id.as_str())
                {
                    if let Some(request) = self.open.iter_mut().find(|r| r.id == id) {
                        request.state = RequestState::SigningIn;
                    }
                    self.sign_ins.insert(id, sign_in);
                }
            }
            // Done, Cancel and Decline end the request.
            Ok(_) => {
                self.open.retain(|r| r.id != id);
                self.sign_ins.remove(&id);
            }
            // A refused Done keeps its card, saying why.
            Err(failure) => {
                self.notes.insert(id, super::views::access_refusal(failure));
            }
        }
        cx.notify();
        self.refresh(cx);
    }
}

/// The open requests, oldest first, and the owner's sign-in for each one
/// being signed in for, from its machine's browsers signing in. Runs on an I/O
/// worker.
fn read(c: &Connection) -> Read {
    let mut open: Vec<Request> = c
        .browser_requests(None)?
        .into_iter()
        .filter(|r| matches!(r.state, RequestState::Pending | RequestState::SigningIn))
        .collect();
    open.sort_by_cached_key(asked_at);
    let (mut sign_ins, mut whole) = (HashMap::new(), true);
    let machines: HashSet<&str> = open
        .iter()
        .filter(|r| r.state == RequestState::SigningIn)
        .map(|r| r.machine.as_str())
        .collect();
    for machine in machines {
        let Ok(browsers) = c.browsers(Some(machine)) else {
            whole = false;
            continue;
        };
        // A browser it could not read may be the one signing in.
        whole &= !browsers.incomplete;
        for browser in browsers
            .items
            .iter()
            .filter(|b| b.state == State::SigningIn)
        {
            match c.browser(&browser.id) {
                Ok(Detail {
                    sign_in: Some(sign_in),
                    ..
                }) => {
                    if let Some(request) = sign_in.request_id.clone() {
                        sign_ins.insert(request, sign_in);
                    }
                }
                Ok(_) => {}
                Err(_) => whole = false,
            }
        }
    }
    // Another machine's request names it, so the owner knows where its
    // Chrome window opens.
    let local = &c.identity().installation_id;
    let mut machines = HashMap::new();
    if open.iter().any(|r| &r.machine != local)
        && let Ok(listed) = c.machines()
    {
        machines = listed.into_iter().map(|m| (m.id, m.name)).collect();
    }
    Ok((open, sign_ins, whole, machines))
}

/// This machine's signed-in browsers that agents hold, by name; none when
/// they cannot be read. Only one on this machine can be watched: Core gives
/// the owner its Chrome's endpoint on that machine's loopback.
fn held(c: &Connection) -> Option<Vec<Held>> {
    let local = &c.identity().installation_id;
    let browsers = match c.browsers(Some(local)) {
        Ok(browsers) => browsers,
        // A service without browsers, or one that doesn't show them to this
        // app, has none held here.
        Err(Error::Unsupported | Error::Refused(403 | 404)) => return Some(Vec::new()),
        Err(_) => return None,
    };
    // An entry that could not be read may be a hold: without it the list
    // does not say that one ended.
    if browsers.incomplete {
        return None;
    }
    let mut held: Vec<Held> = browsers
        .items
        .into_iter()
        // Asked for this machine's only; one of another is never listed.
        .filter(|browser| &browser.machine == local)
        .filter_map(|browser| {
            let holder = browser.holder?;
            Some(Held {
                agent: holder.agent?,
                since: holder.since,
                id: browser.id,
                name: browser.name,
            })
        })
        .collect();
    held.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Some(held)
}

/// The card's heading: who asks for which site.
/// What the owner does in a sign-in's Chrome `window` before Done, by the
/// platform of that Chrome's machine: on macOS Done itself asks that Chrome
/// to quit so it keeps the sign-in; on Linux the owner closes its last
/// window first. Another machine's platform is not known here.
pub(crate) fn sign_in_step(window: &str, here: bool) -> String {
    match here {
        true if cfg!(target_os = "macos") => format!("Sign in in {window}, then press Done."),
        true => format!("Sign in in {window}, close that Chrome's last window, then press Done."),
        false => format!(
            "Sign in in {window}, then press Done. If that machine runs Linux, close that \
             Chrome's last window first."
        ),
    }
}

/// What a sign-in in a state this version does not know says instead of
/// offering Done.
pub(crate) const UNKNOWN_SIGN_IN: &str = "This sign-in is in a state this version of Agent \
                                          Interface doesn't know. Cancel it, or update Agent \
                                          Interface to finish it.";

pub(super) fn heading(request: &Request) -> String {
    if request.reauth {
        format!(
            "{} asks you to sign in to {} again",
            request.agent, request.host
        )
    } else {
        format!("{} asks to use {}", request.agent, request.host)
    }
}

/// An agent's request for a site: who asks for what and why, when, and
/// Sign in and Decline; while the owner signs in, Done and Cancel.
pub(super) fn card(entity: &Entity<SiteRequests>, request: &Request, cx: &App) -> Div {
    let (t, c) = (tokens(), colors());
    let requests = entity.read(cx);
    let sending = requests.sending(&request.id);
    let answer = |answer: Answer| {
        let (entity, id) = (entity.clone(), request.id.clone());
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            entity.update(cx, |requests, cx| requests.answer(&id, answer, cx));
        }
    };
    let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
    let button = |key: &str, label: &'static str, kind: ui::Button, then: Answer| {
        ui::button_if(
            !sending,
            SharedString::from(format!("site-request-{key}-{}", request.id)),
            label,
            kind,
        )
        .when(!sending, |el| el.on_click(answer(then)))
    };
    let at = asked(request, &chrono::Local::now().fixed_offset()).unwrap_or_default();
    // Its Chrome window opens on the agent's machine.
    let remote = (request.machine != requests.service.identity().installation_id).then(|| {
        requests
            .machines
            .get(&request.machine)
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| request.machine.clone())
    });
    let asked = match &remote {
        Some(machine) => format!("on {machine} · {at}"),
        None => at,
    };
    let window = match &remote {
        Some(machine) => format!("the Chrome window that opened on {machine}"),
        None => "the Chrome window that opened".to_owned(),
    };
    let sign_in = requests.sign_ins.get(&request.id);
    let (status, answers) = match (request.state, sign_in) {
        // A state from a newer Core is never offered as one to finish.
        (RequestState::SigningIn, Some(sign_in)) if sign_in.state == SignInState::Unknown => (
            Some(UNKNOWN_SIGN_IN.to_owned()),
            Some(div().flex().child(button(
                "cancel",
                "Cancel",
                ui::Button::Secondary,
                Answer::Cancel,
            ))),
        ),
        (RequestState::SigningIn, Some(sign_in)) => (
            Some(match sign_in.state {
                SignInState::WindowClosed => "The sign-in window closed. If you signed in before \
                                              closing it, press Done. Otherwise press Cancel."
                    .to_owned(),
                _ => sign_in_step(&window, remote.is_none()),
            }),
            Some(
                div()
                    .flex()
                    .gap(px(t.space.s8))
                    .child(button(
                        "cancel",
                        "Cancel",
                        ui::Button::Secondary,
                        Answer::Cancel,
                    ))
                    .child(button("done", "Done", ui::Button::Primary, Answer::Done)),
            ),
        ),
        // Begun elsewhere, or not read yet.
        (RequestState::SigningIn, None) => (
            Some("You are signing in. Finish it in Access › Browsers.".to_owned()),
            None,
        ),
        _ => (
            None,
            Some(
                div()
                    .flex()
                    .gap(px(t.space.s8))
                    .child(button(
                        "decline",
                        "Decline",
                        ui::Button::Secondary,
                        Answer::Decline,
                    ))
                    .child(button(
                        "sign-in",
                        "Sign in",
                        ui::Button::Primary,
                        Answer::SignIn,
                    )),
            ),
        ),
    };
    let grants = if request.reauth {
        format!(
            "This renews the sign-in {} uses; nobody new may use it.",
            request.agent
        )
    } else {
        format!(
            "Done lets {} use {}. Give it to more agents in Access › Browsers.",
            request.agent, request.host
        )
    };
    ui::info_card()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(t.space.s8))
                .child(
                    // Whole, so two requests for long hosts that differ
                    // at their ends tell apart.
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_color(c.text)
                        .child(heading(request)),
                )
                .child(
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(asked),
                ),
        )
        .children(
            (!request.reason.trim().is_empty())
                .then(|| meta(format!("\u{201c}{}\u{201d}", request.reason.trim()))),
        )
        .children(
            status.map(|status| ui::text(div().text_color(c.text), &t.text.meta).child(status)),
        )
        .child(meta(grants))
        .children(requests.notes.get(&request.id).map(|note| {
            ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone())
        }))
        .children(answers.map(|el| el.when(sending, |el| el.opacity(0.5))))
}

#[cfg(test)]
mod tests {
    use super::{Answer, READ_AGAIN, SiteRequests, asked, asked_at};
    use crate::desktop::tests::{FakeCore, FakeReply};
    use gpui::{Entity, TestAppContext};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    const REQUESTS: &str =
        include_str!("../../../roster/src/profiles/browsers/fixtures/browser-requests.json");
    const HELD: &str =
        include_str!("../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");
    const SIGNING_IN: &str =
        include_str!("../../../roster/src/profiles/browsers/fixtures/browser-signing-in.json");
    const PENDING: &str = "019a7c105c407a108b203c40d5e60001";
    const SIGNING: &str = "019a7c105c407a108b203c40d5e60002";
    const SIGN_IN: &str = "019a7c105c407a108b203c40d5e60006";

    fn wait(
        cx: &mut TestAppContext,
        entity: &Entity<SiteRequests>,
        ready: impl Fn(&SiteRequests) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if entity.read_with(cx, |requests, _| ready(requests)) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting");
            std::thread::yield_now();
        }
    }

    #[test]
    fn requests_order_by_time_not_by_text() {
        let mut requests: Vec<agent_interface_roster::profiles::browsers::Request> =
            serde_json::from_str::<Value>(REQUESTS).unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .take(2)
                .map(|r| serde_json::from_value(r.clone()).unwrap())
                .collect();
        requests[0].created_at = "2026-12-14T10:32:00.1Z".into();
        requests[1].created_at = "2026-12-14T10:32:00Z".into();
        let first = requests[1].id.clone();
        requests.sort_by_cached_key(asked_at);
        assert_eq!(requests[0].id, first);
    }

    /// A request of another day must not read like one of today.
    #[test]
    fn an_old_request_says_its_day() {
        let mut request: agent_interface_roster::profiles::browsers::Request =
            serde_json::from_value(
                serde_json::from_str::<Value>(REQUESTS).unwrap()["items"][0].clone(),
            )
            .unwrap();
        request.created_at = "2026-12-22T10:32:00Z".into();
        let said = |now: &str| {
            asked(
                &request,
                &chrono::DateTime::parse_from_rfc3339(now).unwrap(),
            )
            .unwrap()
        };
        assert_eq!(said("2026-12-22T23:59:00Z"), "10:32");
        assert_eq!(said("2026-12-23T00:01:00Z"), "yesterday 10:32");
        assert_eq!(said("2026-12-24T09:00:00Z"), "22 Dec 10:32");
    }

    #[gpui::test]
    fn open_requests_come_oldest_first_with_the_owners_sign_in_in_any_browser_and_answer_alone(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let core = FakeCore::start("site-requests");
        // The sign-in is in a named browser renewing a site it gave, not
        // in the machine's default browser, which is held.
        let mut held: Value = serde_json::from_str(HELD).unwrap();
        held["browser"]["machine"] = json!(core.connection().identity().installation_id);
        let mut studio: Value = serde_json::from_str(SIGNING_IN).unwrap();
        studio["browser"]["id"] = json!("studio");
        studio["browser"]["is_default"] = json!(false);
        studio["sign_in"]["browser"] = json!("studio");
        core.route(
            "GET",
            "/api/browser-requests?state=open",
            FakeReply::raw(200, REQUESTS),
        );
        core.route_prefix(
            "GET",
            "/api/browsers?machine=",
            FakeReply::ok(json!({ "items": [held["browser"], studio["browser"]] })),
        );
        core.route(
            "GET",
            "/api/browsers/signed-in-browser",
            FakeReply::raw(200, HELD),
        );
        core.route("GET", "/api/browsers/studio", FakeReply::ok(&studio));
        let connection = core.connection();
        let entity = cx.update(|cx| SiteRequests::shared(&connection, cx));
        wait(cx, &entity, |r| {
            !r.reading && r.sign_ins.contains_key(SIGNING)
        });
        entity.read_with(cx, |requests, _| {
            let ids: Vec<&str> = requests.open.iter().map(|r| r.id.as_str()).collect();
            assert_eq!(ids, [SIGNING, PENDING]);
            assert_eq!(requests.sign_ins[SIGNING].id, SIGN_IN);
            assert_eq!(requests.current, Some(true));
            // The machine's default browser, which an agent holds.
            assert_eq!(
                requests.held,
                [super::Held {
                    id: "signed-in-browser".into(),
                    name: "Signed-in browser".into(),
                    agent: "writer".into(),
                    since: held["browser"]["holder"]["since"].as_str().unwrap().into(),
                }]
            );
        });

        // A failed browser detail read marks the list stale while keeping the
        // earlier sign-in detail, then recovers on the next complete read.
        core.route("GET", "/api/browsers/studio", FakeReply::raw(500, ""));
        entity.update(cx, |requests, cx| requests.refresh(cx));
        wait(cx, &entity, |r| !r.reading && r.current == Some(false));
        entity.read_with(cx, |requests, _| {
            assert_eq!(requests.sign_ins[SIGNING].id, SIGN_IN);
        });
        core.route("GET", "/api/browsers/studio", FakeReply::ok(&studio));
        cx.executor().advance_clock(READ_AGAIN);
        wait(cx, &entity, |r| !r.reading && r.current == Some(true));
        entity.read_with(cx, |requests, _| {
            assert_eq!(requests.sign_ins[SIGNING].id, SIGN_IN);
        });

        // A list with an entry that cannot be read does not say a hold
        // ended: what was held stays.
        let browsers = |items: Value| {
            core.route_prefix(
                "GET",
                "/api/browsers?machine=",
                FakeReply::ok(json!({ "items": items })),
            );
        };
        browsers(json!([{ "id": 7 }, studio["browser"]]));
        let asked = entity.read_with(cx, |requests, _| requests.asked);
        entity.update(cx, |requests, cx| requests.refresh(cx));
        wait(cx, &entity, |r| !r.reading && r.asked > asked);
        entity.read_with(cx, |requests, _| {
            assert_eq!(requests.held.len(), 1);
            assert!(requests.held_as_of <= asked);
        });
        browsers(json!([held["browser"], studio["browser"]]));

        // Done from here gives the site to the agent that asked alone; a
        // refused one keeps its card with Core's reason.
        let complete = format!("/api/browser-sign-ins/{SIGN_IN}/complete");
        core.enqueue(
            "POST",
            &complete,
            FakeReply::refused(409, "sign_in_unconfirmed", "Finish signing in first."),
        );
        let cursor = core.request_cursor();
        entity.update(cx, |requests, cx| {
            requests.answer(SIGNING, Answer::Done, cx)
        });
        wait(cx, &entity, |r| r.notes.contains_key(SIGNING));
        assert_eq!(
            core.wait_for_request(cursor, "POST", &complete).json(),
            json!({})
        );
        entity.read_with(cx, |requests, _| {
            assert_eq!(requests.notes[SIGNING], "Finish signing in first.");
            assert!(!requests.sending(SIGNING));
        });

        let decline = format!("/api/browser-requests/{PENDING}");
        core.enqueue("DELETE", &decline, FakeReply::raw(204, ""));
        let cursor = core.request_cursor();
        entity.update(cx, |requests, cx| {
            requests.answer(PENDING, Answer::Decline, cx)
        });
        wait(cx, &entity, |r| !r.sending(PENDING));
        core.wait_for_request(cursor, "DELETE", &decline);
        entity.read_with(cx, |requests, _| {
            assert!(!requests.notes.contains_key(PENDING));
        });

        // A service that shows this app no requests still says what is held:
        // only the list of browsers does.
        core.route(
            "GET",
            "/api/browser-requests?state=open",
            FakeReply::raw(404, ""),
        );
        let asked = entity.read_with(cx, |requests, _| requests.asked);
        entity.update(cx, |requests, cx| requests.refresh(cx));
        wait(cx, &entity, |r| !r.reading && r.asked > asked);
        entity.read_with(cx, |requests, _| {
            assert!(requests.open.is_empty());
            assert_eq!(requests.held.len(), 1);
            assert!(requests.held_as_of > asked);
        });
        drop(entity);
        cx.run_until_parked();
    }
}
