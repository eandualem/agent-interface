//! Quick views: Decisions, Responses, Notes, Plans, Activity, Interactions,
//! Reviews, Usage, Team, Access, Skills and Policies, opened from the status
//! row and lifted over the panes, closed as easily. Each other than Notes is kept while
//! the workspace's profile stays, so it opens again where it was left (Access
//! is read afresh on each open so its browser stream stays closed while hidden).
//! Notes is the window's notes pad, kept on this computer, so it opens with
//! or without a profile. Reviews is offered only where the profile's service
//! keeps reviews.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use agent_interface_model::{View, ViewKind};
use agent_interface_roster::{
    profiles::{
        Connection, ConnectionKey, Error, Identity,
        runtime_accounts::{AccountEvent, Snapshot},
    },
    views::{
        Data, ReportPage, ReportQuery, Request,
        decisions::{DecisionQuery, DecisionState},
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Entity, EntityId, FocusHandle, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Size, Subscription, Task, Window, div, point,
    prelude::*, px, size,
};

use super::{
    Beside, Browser, components as ui,
    design::{self, colors, tokens},
    new_pane::NewPaneEvent,
    notes, peer_inbox,
    views::{self, source::Source},
    workspace_profiles::Route,
};

/// How often the status row reads what it counts.
const COUNTS_EVERY: Duration = Duration::from_secs(30);

/// A view the status row opens over the panes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Quick {
    Decisions,
    Responses,
    Notes,
    Plans,
    Activity,
    Interactions,
    Reviews,
    Usage,
    Team,
    Access,
    Skills,
    Policies,
}

/// A group of quick views in the status row, folded at its divider.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Group {
    ForYou,
    Fleet,
    Setup,
}

impl Group {
    pub(super) const ALL: [Self; 3] = [Self::ForYou, Self::Fleet, Self::Setup];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::ForYou => "For you",
            Self::Fleet => "Fleet",
            Self::Setup => "Setup",
        }
    }

    /// Its name in the settings file.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::ForYou => "for_you",
            Self::Fleet => "fleet",
            Self::Setup => "setup",
        }
    }
}

impl Quick {
    /// In the status row's first order.
    pub(super) const ALL: [Self; 12] = [
        Self::Decisions,
        Self::Responses,
        Self::Notes,
        Self::Plans,
        Self::Activity,
        Self::Interactions,
        Self::Usage,
        Self::Team,
        Self::Reviews,
        Self::Access,
        Self::Skills,
        Self::Policies,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Decisions => "Decisions",
            Self::Responses => "Responses",
            Self::Notes => "Notes",
            Self::Plans => "Plans",
            Self::Activity => "Activity",
            Self::Interactions => "Interactions",
            Self::Reviews => "Reviews",
            Self::Usage => "Usage",
            Self::Team => "Team",
            Self::Access => "Access",
            Self::Skills => "Skills",
            Self::Policies => "Policies",
        }
    }

    /// Its name in the settings file.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Decisions => "decisions",
            Self::Responses => "responses",
            Self::Notes => "notes",
            Self::Plans => "plans",
            Self::Activity => "activity",
            Self::Interactions => "interactions",
            Self::Reviews => "reviews",
            Self::Usage => "usage",
            Self::Team => "team",
            Self::Access => "access",
            Self::Skills => "skills",
            Self::Policies => "policies",
        }
    }

    /// The panel it is lifted in: which place it keeps, and the most it
    /// takes until it is sized. Notes is a pad, and Activity and Interactions
    /// are wide timelines sharing one; the rest share one.
    fn panel(self) -> (usize, Size<Pixels>) {
        let t = tokens();
        let (place, width, height) = match self {
            Self::Notes => (1, t.size.notes_width, t.size.notes_height),
            Self::Activity | Self::Interactions => {
                (2, t.size.activity_width, t.size.activity_height)
            }
            _ => (0, t.size.quick_width, t.size.quick_height),
        };
        (place, size(px(width), px(height)))
    }

    /// What it shows, as Settings says.
    pub(super) fn about(self) -> &'static str {
        match self {
            Self::Decisions => "What agents are waiting on you for",
            Self::Responses => "Answers to what you asked, and follow-ups",
            Self::Notes => "Notes kept on this computer, to drop on an agent",
            Self::Plans => "Each agent's direction, what it is on now and what follows",
            Self::Activity => "When each agent worked, and what it ran",
            Self::Interactions => "Messages with each agent and how they were delivered",
            Self::Reviews => "Independent reviews, with each one's verdict and findings",
            Self::Usage => "Each CLI's accounts, and which agents run on them",
            Self::Team => "Start and stop agents",
            Self::Access => "What each agent and browser may reach",
            Self::Skills => "Every skill an agent can load, by where it lives",
            Self::Policies => "Which policies reach whom, and what each says",
        }
    }

    /// The row's group it sits in.
    pub(super) fn group(self) -> Group {
        match self {
            Self::Decisions | Self::Responses | Self::Notes => Group::ForYou,
            Self::Plans
            | Self::Activity
            | Self::Interactions
            | Self::Reviews
            | Self::Usage
            | Self::Team => Group::Fleet,
            Self::Access | Self::Skills | Self::Policies => Group::Setup,
        }
    }

    /// The Workspace section it shows, for those that show one.
    fn section(self) -> Option<views::Section> {
        match self {
            Self::Decisions => Some(views::Section::Waiting),
            Self::Responses => Some(views::Section::Responses),
            Self::Plans => Some(views::Section::Plans),
            Self::Interactions => Some(views::Section::Interactions),
            Self::Reviews => Some(views::Section::Reviews),
            _ => None,
        }
    }

    /// The view backing this quick view; Notes is its own scratchpad.
    fn view(self) -> Option<View> {
        Some(View::of(match self {
            Self::Decisions
            | Self::Responses
            | Self::Plans
            | Self::Interactions
            | Self::Reviews => ViewKind::Reports,
            Self::Notes => return None,
            Self::Access => ViewKind::Access,
            Self::Usage => ViewKind::Usage,
            Self::Activity => ViewKind::Activity,
            Self::Team => ViewKind::Team,
            Self::Skills => ViewKind::Skills,
            Self::Policies => ViewKind::Policies,
        }))
    }

    /// Whether it can be shown for a workspace read through `connection`:
    /// Notes are this computer's, the others read the profile, and Reviews
    /// needs a service that keeps them.
    pub(super) fn offered(self, connection: Option<&Connection>) -> bool {
        match self {
            Self::Notes => true,
            Self::Reviews => connection.is_some_and(Connection::reviews_listed),
            _ => connection.is_some(),
        }
    }
}

/// The quick views of one window.
#[derive(Default)]
pub(super) struct QuickViews {
    /// The profile connection the kept views read through.
    owner: Option<ConnectionKey>,
    /// Each view opened since, kept while hidden, with its events.
    kept: HashMap<Quick, (Entity<views::ViewPane>, Subscription)>,
    /// Quick views from another still-bound profile connection parked while
    /// hidden because they hold unfinished user work (unsent decision answers
    /// or unconfirmed submissions, unsent conversation drafts, unconfirmed
    /// sends, or pane-local messages). Keyed by their original connection so
    /// returning to that workspace restores them cleanly without crossing
    /// profile boundaries.
    parked: HashMap<(ConnectionKey, Quick), (Entity<views::ViewPane>, Subscription)>,
    /// The newest accounts revision Core announced that no read has reached,
    /// by profile connection: kept across a switch to another profile and
    /// back, so the read made on return is still tried again soon.
    wanted: HashMap<ConnectionKey, Rc<Cell<u64>>>,
    /// The one shown now.
    open: Option<Quick>,
    /// Whether the shown one has the keys: it takes them when it opens or
    /// is pressed, and lets them go to a press beside it, staying open.
    keyed: bool,
    /// Whether the shown one was in the status row when it opened, so
    /// switching it off there closes it; one a link opened while switched
    /// off stays open.
    listed: bool,
    /// What the status row counts, for the shown workspace's profile.
    counts: Option<Counts>,
    /// The lifted panel's, so a field typed into in it is told apart from
    /// one under or beside it.
    focus: Option<FocusHandle>,
    /// The notes pad, once opened, with its events.
    notes: Option<(Entity<notes::NotesPad>, Subscription)>,
    /// A note is being dragged, and what it is over.
    note_drag: Option<Option<NoteUnder>>,
    /// The pane a note is being let go on, over an input in it.
    note_drop_pane: Option<String>,
    /// Where the lifted panel was moved or sized to, in the window, by the
    /// place each view keeps ([`Quick::panel`]). None keeps it centred.
    placed: [Option<Bounds<Pixels>>; 3],
    /// A press moving or sizing the panel.
    gesture: Option<Gesture>,
    /// The panel's and its layer's bounds, as last drawn.
    drawn: Rc<Cell<[Option<Bounds<Pixels>>; 2]>>,
}

/// Which edges of the lifted panel a press holds; none moves it whole.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Grip {
    left: bool,
    top: bool,
    right: bool,
    bottom: bool,
}

/// A press on the lifted panel that moves or sizes it.
struct Gesture {
    grip: Grip,
    /// Where the press began, and the panel then.
    from: Point<Pixels>,
    start: Bounds<Pixels>,
    /// Whether the pointer has gone far enough to be a move, not a click.
    moved: bool,
}

/// How far the lifted panel keeps from the edges of the space it lifts in.
const PANEL_MARGIN: f32 = 8.0;
/// The smallest the lifted panel is sized to.
const PANEL_MIN: (f32, f32) = (420.0, 260.0);
/// How far the pointer travels before a press in the header moves the panel.
const MOVE_AFTER: f32 = 3.0;
/// How wide the edges that size the panel are.
const GRIP_EDGE: f32 = 5.0;

impl Grip {
    const fn edges(left: bool, top: bool, right: bool, bottom: bool) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// The edges and corners that size the lifted panel, with their pointers.
const GRIPS: [(&str, Grip, CursorStyle); 8] = [
    (
        "quick-grip-left",
        Grip::edges(true, false, false, false),
        CursorStyle::ResizeLeftRight,
    ),
    (
        "quick-grip-right",
        Grip::edges(false, false, true, false),
        CursorStyle::ResizeLeftRight,
    ),
    (
        "quick-grip-top",
        Grip::edges(false, true, false, false),
        CursorStyle::ResizeUpDown,
    ),
    (
        "quick-grip-bottom",
        Grip::edges(false, false, false, true),
        CursorStyle::ResizeUpDown,
    ),
    (
        "quick-grip-top-left",
        Grip::edges(true, true, false, false),
        CursorStyle::ResizeUpLeftDownRight,
    ),
    (
        "quick-grip-bottom-right",
        Grip::edges(false, false, true, true),
        CursorStyle::ResizeUpLeftDownRight,
    ),
    (
        "quick-grip-top-right",
        Grip::edges(false, true, true, false),
        CursorStyle::ResizeUpRightDownLeft,
    ),
    (
        "quick-grip-bottom-left",
        Grip::edges(true, false, false, true),
        CursorStyle::ResizeUpRightDownLeft,
    ),
];

/// What the status row counts beside Decisions, Responses and Usage for one
/// profile: its open decisions, its newest responses and what the accounts
/// on every online machine need of you, read every half minute while the
/// window shows, and the accounts at once when Core says they changed. The
/// accounts' read also names each agent pane's account.
struct Counts {
    owner: ConnectionKey,
    connection: Connection,
    identity: Identity,
    /// The decisions' read and the responses', let go off the UI thread.
    sources: Option<(Source, Source)>,
    /// The open decisions, as last read.
    open: usize,
    /// The newest responses, as last read. Which are unread is asked as the
    /// row is drawn: opening one in the inbox reads it at once.
    responses_page: Option<ReportPage>,
    /// This machine's accounts, as last read, and whether the latest read
    /// failed: panes name no account from one that did.
    accounts: Rc<RefCell<Option<Rc<Snapshot>>>>,
    accounts_failed: Rc<Cell<bool>>,
    /// How many accounts need the owner on the profile's machines that are
    /// connected, as Core last counted them: the status row's count. A
    /// read that fails keeps it.
    attention: Rc<Cell<usize>>,
    /// The other machines hosting a visible pane, read for the pane's
    /// account: never counted, never used for actions.
    remote: HashMap<String, RemoteAccounts>,
    /// Whether the accounts are read, and a nudge to read them at once.
    accounts_active: Rc<Cell<bool>>,
    accounts_wake: mpsc::UnboundedSender<()>,
    _accounts: Task<()>,
    /// Core's `account.changed` stream, which wakes the accounts' read.
    accounts_live: agent_interface_roster::StreamCancel,
    _accounts_changed: Task<()>,
    _updates: Task<()>,
    /// A response opened or archived anywhere changes what is unread.
    _unread: [Subscription; 2],
}

/// What the accounts' read keeps for the window: the snapshot shown,
/// whether the latest read of it failed, and Core's attention count.
type AccountsRead = (
    Rc<RefCell<Option<Rc<Snapshot>>>>,
    Rc<Cell<bool>>,
    Rc<Cell<usize>>,
);

struct RemoteAccounts {
    shown: Option<Rc<Snapshot>>,
    revision: u64,
    behind: u8,
    wake: mpsc::UnboundedSender<()>,
    _reader: Task<()>,
}

impl RemoteAccounts {
    fn start(connection: Connection, machine: String, cx: &mut Context<Browser>) -> Self {
        let (wake, mut woken) = mpsc::unbounded();
        let reader = cx.spawn(async move |browser, cx| {
            loop {
                let (source, id) = (connection.clone(), machine.clone());
                let read =
                    super::profile_reads::read(cx.background_executor(), &connection, move || {
                        source.runtime_accounts(&id, None)
                    })
                    .await
                    .unwrap_or_else(|_| Err(Error::Unavailable.into()));
                let updated = browser.update(cx, |browser, cx| {
                    let counts = browser.quick.counts.as_mut()?;
                    let remote = counts.remote.get_mut(&machine)?;
                    let read = match read {
                        Ok(snapshot) if snapshot.revision < remote.revision => {
                            // A late read cannot erase a newer badge. If a
                            // change invalidated it, catch up promptly.
                            if remote.shown.is_none() && remote.behind < views::BEHIND_TRIES {
                                remote.behind += 1;
                                return Some(views::BEHIND_EVERY);
                            }
                            return Some(COUNTS_EVERY);
                        }
                        Ok(snapshot) => {
                            remote.revision = snapshot.revision;
                            remote.behind = 0;
                            Some(snapshot)
                        }
                        Err(failure) if failure.home_is_away() => return Some(COUNTS_EVERY),
                        Err(_) => None,
                    };
                    if remote.shown.as_deref() != read.as_ref() {
                        remote.shown = read.map(Rc::new);
                        cx.notify();
                    }
                    Some(COUNTS_EVERY)
                });
                let Ok(Some(every)) = updated else {
                    break;
                };
                let timer = cx.background_executor().timer(every);
                let _ = futures::future::select(timer, woken.next()).await;
                while woken.try_recv().is_ok() {}
            }
        });
        Self {
            shown: None,
            revision: 0,
            behind: 0,
            wake,
            _reader: reader,
        }
    }
}

impl Drop for Counts {
    // Stopping a read waits for its current request; never on the UI thread.
    fn drop(&mut self) {
        self.accounts_live.stop();
        let sources = self.sources.take();
        std::thread::spawn(move || drop(sources));
    }
}

impl Counts {
    fn start(
        connection: &Connection,
        wanted: Rc<Cell<u64>>,
        cx: &mut Context<Browser>,
    ) -> Option<Self> {
        let (wake, mut woken) = mpsc::unbounded();
        let source = |request| {
            let wake = wake.clone();
            Source::start_paused(connection, request, COUNTS_EVERY, move || {
                let _ = wake.unbounded_send(());
            })
            .ok()
        };
        let decisions = source(Request::Decisions(DecisionQuery::Open))?;
        let responses = source(Request::Reports(ReportQuery::Responses(None), None))?;
        let updates = cx.spawn(async move |browser, cx| {
            while woken.next().await.is_some() {
                if browser
                    .update(cx, |browser, cx| browser.take_counts(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let unread = views::observe_unread(cx, |browser, cx| {
            if !browser.window_hidden && browser.quick.counts.is_some() {
                cx.notify();
            }
        });
        let accounts = Rc::new(RefCell::new(None));
        let accounts_failed = Rc::new(Cell::new(false));
        let attention = Rc::new(Cell::new(0));
        let accounts_active = Rc::new(Cell::new(false));
        let (accounts_wake, accounts_woken) = mpsc::unbounded();
        let read_accounts = Self::read_accounts(
            connection.clone(),
            (accounts.clone(), accounts_failed.clone(), attention.clone()),
            accounts_active.clone(),
            wanted.clone(),
            accounts_woken,
            cx,
        );
        let (accounts_live, accounts_changed) = Self::follow_accounts(
            connection,
            accounts.clone(),
            wanted,
            accounts_wake.clone(),
            cx,
        );
        Some(Self {
            owner: connection.connection_key(),
            connection: connection.clone(),
            identity: connection.identity().clone(),
            sources: Some((decisions, responses)),
            open: 0,
            responses_page: None,
            accounts,
            accounts_failed,
            attention,
            remote: HashMap::new(),
            accounts_active,
            accounts_wake,
            _accounts: read_accounts,
            accounts_live,
            _accounts_changed: accounts_changed,
            _updates: updates,
            _unread: unread,
        })
    }

    /// Read the local machine's accounts every half minute while active,
    /// and at once when woken; with them, how many accounts need the owner
    /// on the machines that are connected, which Core counts.
    fn read_accounts(
        connection: Connection,
        (shown, failed, attention): AccountsRead,
        active: Rc<Cell<bool>>,
        wanted: Rc<Cell<u64>>,
        mut woken: mpsc::UnboundedReceiver<()>,
        cx: &mut Context<Browser>,
    ) -> Task<()> {
        cx.spawn(async move |browser, cx| {
            // Reads made again since one came back behind the announced
            // revision, and whether to try once more soon. A newer goal
            // earns its own tries.
            let (mut behind, mut again, mut target) = (0u8, false, 0);
            loop {
                let every = if again {
                    views::BEHIND_EVERY
                } else {
                    COUNTS_EVERY
                };
                let timer = cx.background_executor().timer(every);
                if let futures::future::Either::Right((None, _)) =
                    futures::future::select(timer, woken.next()).await
                {
                    return;
                }
                // Wakes that came together make one read.
                while woken.try_recv().is_ok() {}
                // Hidden, it reads again only once shown.
                if !active.get() {
                    again = false;
                    continue;
                }
                let machine = connection.identity().installation_id.clone();
                let source = connection.clone();
                let (read, needing) =
                    super::profile_reads::read(cx.background_executor(), &connection, move || {
                        (
                            source.runtime_accounts(&machine, None),
                            source.account_attention(),
                        )
                    })
                    .await
                    .unwrap_or_else(|_| {
                        (
                            Err(Error::Unavailable.into()),
                            Err(Error::Unavailable.into()),
                        )
                    });
                // A count that could not be read stands as it was.
                let counted = needing.is_ok_and(|needing| {
                    let online = needing.online() as usize;
                    attention.replace(online) != online
                });
                // After a failed read an agent may have moved, so panes
                // stop naming its account. None moves while the home is away.
                let changed = match read {
                    Ok(snapshot) => {
                        // An older snapshot than the one shown is ignored.
                        let older = shown
                            .borrow()
                            .as_ref()
                            .is_some_and(|shown| shown.revision > snapshot.revision);
                        let was_failed = !older && failed.replace(false);
                        let same = older || shown.borrow().as_deref() == Some(&snapshot);
                        if !same {
                            *shown.borrow_mut() = Some(Rc::new(snapshot));
                        }
                        was_failed || !same
                    }
                    Err(failure) if failure.home_is_away() => false,
                    Err(_) => !failed.replace(true),
                };
                // A few quick tries for what Core said it has; after them the
                // half-minute read catches up.
                let read = shown.borrow().as_ref().map_or(0, |shown| shown.revision);
                let goal = wanted.get();
                if goal != target {
                    (target, behind) = (goal, 0);
                }
                if read < goal {
                    behind = behind.saturating_add(1);
                } else {
                    behind = 0;
                    wanted.set(0);
                }
                again = behind > 0 && behind <= views::BEHIND_TRIES;
                if (changed || counted)
                    && browser
                        .update(cx, |browser, cx| {
                            if !browser.window_hidden {
                                cx.notify();
                            }
                        })
                        .is_err()
                {
                    return;
                }
            }
        })
    }

    /// Wake the accounts' read when Core says this machine's accounts moved
    /// past the shown revision, that an alert began, was dismissed or ended
    /// on any machine, or that some of either may have been missed.
    fn follow_accounts(
        connection: &Connection,
        shown: Rc<RefCell<Option<Rc<Snapshot>>>>,
        wanted: Rc<Cell<u64>>,
        wake: mpsc::UnboundedSender<()>,
        cx: &mut Context<Browser>,
    ) -> (agent_interface_roster::StreamCancel, Task<()>) {
        let machine = connection.identity().installation_id.clone();
        let (live, mut changes) = views::follow_accounts(connection.clone());
        let task = cx.spawn(async move |browser, cx| {
            while let Some(event) = changes.next().await {
                let change = match event {
                    // The count may have moved with it.
                    Some(AccountEvent::Alert(_)) => {
                        if wake.unbounded_send(()).is_err() {
                            return;
                        }
                        continue;
                    }
                    // The count is of accounts, not of strategies.
                    Some(AccountEvent::Strategy(_) | AccountEvent::CliStrategy(_)) => continue,
                    Some(AccountEvent::Changed(change)) => Some(change),
                    None => None,
                };
                if change
                    .as_ref()
                    .is_none_or(|change| change.machine != machine)
                {
                    let _ = browser.update(cx, |browser, cx| {
                        let Some(counts) = &mut browser.quick.counts else {
                            return;
                        };
                        for (id, remote) in &mut counts.remote {
                            if let Some(change) = &change {
                                if change.machine != *id || change.revision <= remote.revision {
                                    continue;
                                }
                                remote.revision = change.revision;
                                remote.behind = 0;
                                remote.shown = None;
                                cx.notify();
                            }
                            let _ = remote.wake.unbounded_send(());
                        }
                    });
                }
                let newer = change.is_none_or(|change| {
                    let revision = shown.borrow().as_ref().map_or(0, |shown| shown.revision);
                    let newer = change.machine == machine && change.revision > revision;
                    if newer {
                        wanted.set(wanted.get().max(change.revision));
                    }
                    newer
                });
                if !newer {
                    continue;
                }
                let shown = browser.update(cx, |browser, cx| {
                    if !browser.window_hidden {
                        cx.notify();
                    }
                });
                if shown.is_err() || wake.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
        (live, task)
    }

    /// Read while `active`, each count only while the status row shows it;
    /// the accounts always, since agent panes name theirs.
    fn set_active(&self, active: bool) {
        let chosen = super::settings::status_row();
        let shows = |kind| active && chosen.shown().any(|shown| shown == kind);
        if let Some((decisions, responses)) = &self.sources {
            decisions.set_active(shows(Quick::Decisions));
            responses.set_active(shows(Quick::Responses));
        }
        if !self.accounts_active.replace(active) && active {
            let _ = self.accounts_wake.unbounded_send(());
        }
    }

    fn unread(&self) -> usize {
        self.responses_page
            .as_ref()
            .map_or(0, |page| views::unread_responses(&self.identity, page))
    }
}

/// Whether the status row shows `kind`.
fn in_row(kind: Quick) -> bool {
    super::settings::status_row()
        .shown()
        .any(|shown| shown == kind)
}

impl QuickViews {
    pub(super) fn open(&self) -> Option<Quick> {
        self.open
    }

    /// Whether a view is open and has the keys, so it stands before the
    /// panes for them; one worked beside leaves the panes theirs.
    pub(super) fn keyed(&self) -> bool {
        self.open.is_some() && self.keyed
    }

    /// The view shown now.
    pub(super) fn shown(&self) -> Option<Entity<views::ViewPane>> {
        self.kept.get(&self.open?).map(|(pane, _)| pane.clone())
    }

    /// Whether a field in the view shown has the keys.
    pub(super) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.keyed()
            && (self.focus.as_ref().is_some_and(|focus| {
                focus.contains_focused(window, cx) && !focus.is_focused(window)
            }) || self.open == Some(Quick::Notes)
                && self
                    .notes
                    .as_ref()
                    .is_some_and(|(pad, _)| pad.read(cx).has_keys(window, cx)))
    }

    /// The open notes pad's text, when Notes is the open view.
    pub(super) fn notes_focus(&self, cx: &App) -> Option<FocusHandle> {
        let (pad, _) = self
            .notes
            .as_ref()
            .filter(|_| self.keyed && self.open == Some(Quick::Notes))?;
        Some(pad.read(cx).body_focus(cx))
    }

    /// Whether `focus` is the panel's own handle, which only marks what is
    /// in the view and never takes the keys itself.
    pub(super) fn is_panel(&self, focus: &FocusHandle) -> bool {
        self.focus.as_ref() == Some(focus)
    }

    #[cfg(test)]
    pub(super) fn panel_for_test(&self) -> Option<FocusHandle> {
        self.focus.clone()
    }

    #[cfg(test)]
    pub(super) fn keeps(&self, kind: Quick) -> bool {
        self.kept.contains_key(&kind)
    }

    #[cfg(test)]
    pub(super) fn parked_count(&self) -> usize {
        self.parked.len()
    }
}

impl Browser {
    /// The connection quick views read through: the shown workspace's
    /// profile, once it is bound.
    pub(super) fn quick_connection(&self) -> Option<Connection> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(connection) => Some(connection.clone()),
            _ => None,
        }
    }

    /// Open `kind` over the panes, or close it when it is the one open.
    pub(super) fn toggle_quick(
        &mut self,
        kind: Quick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quick.open == Some(kind) {
            self.close_quick(cx);
        } else {
            self.open_quick(kind, window, cx);
        }
    }

    pub(super) fn open_usage_tab(
        &mut self,
        tab: views::UsageTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_quick(Quick::Usage, window, cx);
        if self.quick.open == Some(Quick::Usage)
            && let Some(pane) = self.quick.shown()
        {
            pane.update(cx, |pane, cx| pane.show_usage_tab(tab, cx));
        }
    }

    /// Sign `agent` in from its pane: in Usage's own sign-in dialog, over
    /// the accounts of the machine it runs on.
    pub(super) fn sign_in_agent(
        &mut self,
        agent: &str,
        machine: &str,
        runtime: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_usage_tab(views::UsageTab::Accounts, window, cx);
        if self.quick.open == Some(Quick::Usage)
            && let Some(pane) = self.quick.shown()
        {
            pane.update(cx, |pane, cx| {
                pane.sign_in_agent(agent, machine, runtime, window, cx)
            });
        }
    }

    /// Show in Usage the account an agent's pane names, where the pane can't
    /// offer its sign-in.
    pub(super) fn show_account(
        &mut self,
        machine: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_usage_tab(views::UsageTab::Accounts, window, cx);
        if self.quick.open == Some(Quick::Usage)
            && let Some(pane) = self.quick.shown()
        {
            pane.update(cx, |pane, cx| pane.show_account(machine, id, cx));
        }
    }

    /// Show Usage for `profile`, as Settings › Profiles asks: over the
    /// workspace shown when it is that profile's, else its first one, else
    /// in a workspace made for it.
    pub(super) fn open_profile_usage(
        &mut self,
        profile: &str,
        name: &str,
        tab: views::UsageTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        // A newer Settings request supersedes a deferred tab, even for the same workspace.
        self.usage_to_open = None;
        if self.saving {
            self.profile_usage = Some((profile.to_owned(), name.to_owned(), tab));
            return;
        }
        self.profile_usage = None;
        if self.save_failed {
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let model = layout.model();
        let of = |space: &&agent_interface_model::Workspace| {
            space.profile_id.as_deref() == Some(profile)
        };
        let Some(space) = model
            .workspace()
            .filter(of)
            .or_else(|| model.workspaces.iter().find(of))
            .map(|space| space.id.clone())
        else {
            // None yet: make the profile's workspace, as Open connections
            // does, with no tab. Usage opens over it once it is saved and
            // the profile is reached (see `usage_to_open`). Later opens find it.
            self.draft = None;
            self.usage_to_open = self
                .create_profile_workspace(profile, name, None, cx)
                .map(|id| (id, tab));
            if self.usage_to_open.is_some() {
                window.activate_window();
                self.reset_focus = true;
            }
            cx.notify();
            return;
        };
        layout.model_mut().choose_workspace(&space);
        self.sync_quick(cx);
        self.open_usage_tab(tab, window, cx);
        if self.quick.open != Some(Quick::Usage) {
            self.save_notice = Some(format!(
                "{name} can't be reached yet, so Usage can't open. Try again in a moment."
            ));
        }
        cx.notify();
    }

    pub(super) fn open_quick(&mut self, kind: Quick, window: &mut Window, cx: &mut Context<Self>) {
        let connection = self.quick_connection();
        let view = kind.view();
        if !kind.offered(connection.as_ref()) {
            return;
        }
        self.save_keys_for_quick(window, cx);
        self.close_menus();
        let (Some(view), Some(connection)) = (view, connection) else {
            return self.open_notes(window, cx);
        };
        self.forget_quick_views_of_other_profiles(Some(connection.connection_key()), cx);
        self.hide_quick(cx);
        let pane = match self.quick.kept.get(&kind) {
            Some((pane, _)) => {
                if kind == Quick::Responses {
                    pane.update(cx, |pane, cx| {
                        pane.enter_responses(cx);
                        cx.notify();
                    });
                }
                pane.clone()
            }
            None => {
                let pane = self.new_quick_view(kind, view, connection, window, cx);
                let events =
                    cx.subscribe_in(&pane, window, move |browser, pane, event, window, cx| {
                        browser.quick_event(kind, pane, event, window, cx)
                    });
                self.quick.kept.insert(kind, (pane.clone(), events));
                pane
            }
        };
        self.quick.open = Some(kind);
        self.quick.listed = in_row(kind);
        self.quick.keyed = true;
        let (appeared, _) = pane.read(cx).set_visible(!self.window_hidden, false, cx);
        if appeared {
            let pane = pane.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = pane.update(cx, |pane, cx| pane.wake(cx));
            });
        }
        // Keys reach the view through the window, not a terminal under it.
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Open the notes pad, its open note's text taking the keys.
    fn open_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_quick(cx);
        let pad = match &self.quick.notes {
            Some((pad, _)) => pad.clone(),
            None => {
                let browser = cx.entity().downgrade();
                let pad = cx.new(|cx| notes::NotesPad::new(browser, window, cx));
                let events = cx.subscribe(&pad, |browser, _, event, cx| match event {
                    notes::PadEvent::Close => browser.close_quick(cx),
                });
                self.quick.notes = Some((pad.clone(), events));
                pad
            }
        };
        self.quick.open = Some(Quick::Notes);
        self.quick.listed = in_row(Quick::Notes);
        self.quick.keyed = true;
        let focus = pad.read(cx).body_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn new_quick_view(
        &self,
        kind: Quick,
        view: View,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<views::ViewPane> {
        let agents = self.active_agents().cloned().unwrap_or_default();
        let browser = cx.entity().downgrade();
        let folders: views::Folders = Rc::new(move |cx: &gpui::App| {
            browser
                .upgrade()
                .map(|browser| browser.read(cx).workspace_folders())
                .unwrap_or_default()
        });
        cx.new(|cx| {
            let mut pane =
                views::ViewPane::new_bound(view, connection, agents, folders, window, cx);
            pane.make_quick(cx);
            if let Some(section) = kind.section() {
                pane.open_on(views::Opening::Section(section), window, cx);
            }
            pane
        })
    }

    /// Where the quick view shown is drawn in the window, as last drawn.
    pub(super) fn quick_panel_bounds(&self) -> Option<Bounds<Pixels>> {
        let [panel, _] = self.quick.drawn.get();
        panel.filter(|_| self.quick.open.is_some())
    }

    /// Where the quick view shown lies in the window as last measured, read
    /// when asked, so a read decided after this frame sees where it is now.
    pub(super) fn quick_panel_lies(&self) -> Option<views::Lies> {
        self.quick.open?;
        let drawn = self.quick.drawn.clone();
        Some(Rc::new(move || drawn.get()[0].into_iter().collect()))
    }

    /// Whether the quick view shown is being moved or sized: a press not
    /// yet moved is still a click.
    pub(super) fn quick_gesture_active(&self) -> bool {
        self.quick.open.is_some() && self.quick.gesture.as_ref().is_some_and(|g| g.moved)
    }

    /// Keep what has the keys, for the quick view to give them back to,
    /// unless the view or Settings already holds them.
    fn save_keys_for_quick(&mut self, window: &Window, cx: &App) {
        if !self.quick.keyed() && self.settings.is_none() {
            self.focus_before_overlay = window
                .focused(cx)
                .or_else(|| self.navigation.clone())
                .map(|focus| (focus.downgrade(), self.selected_pane_id()));
        }
    }

    /// Hide the quick view shown, keeping it for next time; Access is read
    /// afresh, as a hidden one would keep its browser stream open.
    fn hide_quick(&mut self, cx: &mut Context<Self>) -> Option<Quick> {
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, true, cx);
            shown.update(cx, |pane, cx| pane.release_pictures(cx));
        }
        let hidden = self.quick.open.take();
        // A press on its header, as on its close, ends with it: no release
        // reaches a view no longer drawn.
        self.quick.gesture = None;
        if hidden == Some(Quick::Access) {
            self.quick.kept.remove(&Quick::Access);
        }
        hidden
    }

    /// Close the quick view shown.
    pub(super) fn close_quick(&mut self, cx: &mut Context<Self>) {
        let keyed = self.quick.keyed();
        if self.hide_quick(cx).is_some() {
            // What was answered or read there shows in the counts at once.
            if let Some(counts) = &self.quick.counts {
                counts.set_active(false);
                counts.set_active(!self.window_hidden);
            }
            // The keyboard goes back to what had it before, unless it is
            // already with what the view was worked beside.
            self.reset_focus = keyed;
            cx.notify();
        }
    }

    /// The quick view lets go of the keys and stays open, as when a press
    /// lands beside it: what the press focuses takes them, else no field
    /// in the view keeps them.
    pub(super) fn quick_lets_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.keyed() {
            if self.quick.has_keys(window, cx)
                && let Some(focus) = &self.navigation
            {
                window.focus(focus, cx);
            }
            self.quick.keyed = false;
            self.focus_before_overlay = None;
            self.quick_gave_keys(cx);
            cx.notify();
        }
    }

    /// Tell the view shown that what is beside it has the keys now.
    fn quick_gave_keys(&self, cx: &mut Context<Self>) {
        if let Some(view) = self.quick.shown() {
            view.update(cx, |view, cx| view.gave_keys(cx));
        }
    }

    /// Before a command acts on the panes under the quick view, it gives the
    /// keys back at once, staying open, so what the command focuses keeps
    /// them.
    pub(super) fn quick_keys_for_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.keyed() {
            self.quick.keyed = false;
            self.give_keys_back(window, cx);
            self.quick_gave_keys(cx);
            cx.notify();
        }
    }

    /// Let go of the kept views unless they read through `owner`, as when
    /// the shown workspace's profile changes. Views holding unfinished user
    /// work (unsent decision answers/retries or conversation drafts/sends) for
    /// a connection that is still bound to another workspace are parked hidden
    /// until that workspace is revisited.
    fn forget_quick_views_of_other_profiles(
        &mut self,
        owner: Option<ConnectionKey>,
        cx: &mut Context<Self>,
    ) {
        if self.quick.owner != owner {
            // The notes are this computer's, not a profile's.
            if self.quick.open != Some(Quick::Notes) {
                self.close_quick(cx);
            }
            let previous = self.quick.owner.take();
            for (kind, (pane, subscription)) in self.quick.kept.drain() {
                pane.read(cx).set_visible(false, true, cx);
                pane.update(cx, |pane, cx| pane.release_images(cx));
                if kind != Quick::Access
                    && let Some(prev) = &previous
                    && self.workspace_profiles.has_connection(prev)
                    && pane.read(cx).has_unfinished_work(cx)
                {
                    self.quick
                        .parked
                        .insert((prev.clone(), kind), (pane, subscription));
                }
            }
            self.quick.owner = owner;
        }
        self.quick.parked.retain(|(key, _), (pane, _)| {
            self.workspace_profiles.has_connection(key) && pane.read(cx).has_unfinished_work(cx)
        });
        self.quick
            .wanted
            .retain(|key, _| self.workspace_profiles.has_connection(key));
        if let Some(current) = &self.quick.owner {
            let restore: Vec<Quick> = self
                .quick
                .parked
                .keys()
                .filter_map(|(key, kind)| (key == current).then_some(*kind))
                .collect();
            for kind in restore {
                if let Some(entry) = self.quick.parked.remove(&(current.clone(), kind)) {
                    self.quick.kept.insert(kind, entry);
                }
            }
        }
    }

    /// This machine's accounts, as last read for the profile the counts
    /// follow; none while the latest read failed.
    pub(super) fn accounts_read(&self) -> Option<Rc<Snapshot>> {
        let counts = self.quick.counts.as_ref()?;
        if counts.accounts_failed.get() {
            return None;
        }
        counts.accounts.borrow().clone()
    }

    pub(super) fn remote_accounts(&self, machine: &str) -> Option<Rc<Snapshot>> {
        self.quick
            .counts
            .as_ref()?
            .remote
            .get(machine)?
            .shown
            .clone()
    }

    /// Keep one independent reader per visible remote host. Dropping its
    /// task also discards its snapshot.
    pub(super) fn follow_remote_accounts(
        &mut self,
        drawn: &[agent_interface_model::Leaf],
        focused: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut hosts = HashSet::new();
        if !self.window_hidden
            && let Some(agents) = self.active_agents()
        {
            let states = agents.active();
            for leaf in drawn {
                if focused.is_some_and(|id| leaf.id != id) {
                    continue;
                }
                if let Some(attachment) = &leaf.attachment
                    && self
                        .attachment_state(attachment, states.as_deref())
                        .is_some()
                    && !agents.runs_here(&attachment.session)
                    && let Some(machine) = agents.machine(&attachment.session)
                {
                    hosts.insert(machine.id);
                }
            }
        }
        if let Some(counts) = &mut self.quick.counts {
            counts.remote.retain(|machine, _| hosts.contains(machine));
            for machine in hosts {
                counts.remote.entry(machine.clone()).or_insert_with(|| {
                    RemoteAccounts::start(counts.connection.clone(), machine, cx)
                });
            }
        }
    }

    /// Read the counts for `connection`'s profile while the window shows,
    /// and none for another's.
    fn follow_counts(&mut self, connection: Option<&Connection>, cx: &mut Context<Self>) {
        let owner = connection.map(Connection::connection_key);
        if self.quick.counts.as_ref().map(|counts| &counts.owner) != owner.as_ref() {
            self.quick.counts = connection.and_then(|connection| {
                let wanted = self
                    .quick
                    .wanted
                    .entry(connection.connection_key())
                    .or_default()
                    .clone();
                Counts::start(connection, wanted, cx)
            });
        }
        if let Some(counts) = &self.quick.counts {
            counts.set_active(!self.window_hidden);
        }
    }

    /// Take the counts' new reads; a read that failed keeps the last count.
    fn take_counts(&mut self, cx: &mut Context<Self>) {
        let Some(counts) = &mut self.quick.counts else {
            return;
        };
        let Some((decisions, responses)) = &counts.sources else {
            return;
        };
        let (decisions, responses) = (decisions.take_update(), responses.take_update());
        let more = |counts: &Counts| {
            counts
                .responses_page
                .as_ref()
                .is_some_and(|page| page.next.is_some())
        };
        let before = (counts.open, counts.unread(), more(counts));
        if let Some((_, Ok(Data::Decisions(page)))) = decisions {
            counts.open = page
                .items
                .iter()
                .filter(|decision| decision.state == DecisionState::Open)
                .count();
        }
        if let Some((_, Ok(Data::Reports(page)))) = responses {
            counts.responses_page = Some(page);
        }
        if (counts.open, counts.unread(), more(counts)) != before && !self.window_hidden {
            cx.notify();
        }
    }

    /// What the status row counts beside `kind`: the decisions, the
    /// machines asking to join and the agents asking for a site, a command or
    /// your help in a browser that wait on you, the unread responses, what the
    /// accounts need of you, or the browsers of which Access has something to
    /// say that you haven't seen.
    pub(super) fn quick_count(&self, kind: Quick, cx: &gpui::App) -> usize {
        let Some(counts) = &self.quick.counts else {
            return 0;
        };
        let space = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace());
        let sites = space
            .and_then(|space| self.site_requests.get(&space.id))
            .filter(|(key, _, _)| *key == counts.owner)
            .map(|(_, requests, _)| requests.read(cx));
        match kind {
            Quick::Decisions => {
                let joining = space
                    .and_then(|space| self.join_requests.get(&space.id))
                    .filter(|(key, _, _)| *key == counts.owner)
                    .map_or(0, |(_, requests, _)| requests.read(cx).waiting.len());
                let asking = sites.map_or(0, |requests| requests.count());
                let commands = space
                    .and_then(|space| self.command_requests.get(&space.id))
                    .filter(|(key, _, _)| *key == counts.owner)
                    .map_or(0, |(_, requests, _)| requests.read(cx).count());
                counts.open + joining + asking + commands
            }
            Quick::Access => sites.map_or(0, |requests| requests.orders.read(cx).unseen()),
            Quick::Responses => counts.unread(),
            Quick::Usage => counts.attention.get(),
            _ => 0,
        }
    }

    /// Whether any of `kinds` may count more than [`Self::quick_count`]
    /// says: only the newest responses are read.
    pub(super) fn quick_more(&self, kinds: &[Quick]) -> bool {
        kinds.contains(&Quick::Responses)
            && self
                .quick
                .counts
                .as_ref()
                .and_then(|counts| counts.responses_page.as_ref())
                .is_some_and(|page| page.next.is_some())
    }

    /// Pause what the quick views read while the window is not visible;
    /// the next frame after it shows again resumes them.
    pub(super) fn pause_quick(&mut self, cx: &gpui::App) {
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, false, cx);
        }
        if let Some(counts) = &mut self.quick.counts {
            counts.remote.clear();
            counts.set_active(false);
        }
    }

    fn quick_event(
        &mut self,
        kind: Quick,
        sender: &Entity<views::ViewPane>,
        event: &views::ViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the view shown speaks: not one kept closed, nor one let go
        // with another profile.
        if self.quick.open != Some(kind) || self.quick.shown().as_ref() != Some(sender) {
            return;
        }
        let beside =
            |browser: &mut Self, content: Beside, window: &mut Window, cx: &mut Context<Self>| {
                browser.close_quick(cx);
                browser.open_from_quick(content, window, cx);
            };
        match event {
            views::ViewEvent::Leave => self.close_quick(cx),
            views::ViewEvent::OpenBeside(view) => {
                beside(self, Beside::View(view.clone()), window, cx)
            }
            views::ViewEvent::OpenLinkBeside(link) => self.open_link_from_quick(link, window, cx),
            views::ViewEvent::WatchBrowser(watch) => {
                let Some(connection) = self.quick_connection() else {
                    return;
                };
                let profile = connection.identity().profile_id.clone();
                self.close_quick(cx);
                self.focus_before_overlay = None;
                self.watch_browser(&profile, watch, window, cx)
            }
            // Emitted only by pane views (Agent card, Documents/Sheets).
            views::ViewEvent::RunView(_) | views::ViewEvent::Connect => {}
            // A field let go of the keys: they go back to the view.
            views::ViewEvent::Focus => {
                if let Some(focus) = &self.navigation {
                    window.focus(focus, cx);
                }
            }
            // Kept by the quick view itself, never saved.
            views::ViewEvent::Feed => {}
            views::ViewEvent::Decide(decision) => {
                self.open_quick(Quick::Decisions, window, cx);
                if self.quick.open == Some(Quick::Decisions)
                    && let Some(pane) = self.quick.shown()
                {
                    pane.update(cx, |pane, cx| {
                        pane.show_waiting(decision.as_deref(), window, cx)
                    });
                }
            }
        }
    }

    /// Follow a link a quick view chose: an answer in Responses and a plan
    /// in Plans, each a quick view; a document or sheet in a pane.
    fn open_link_from_quick(
        &mut self,
        link: &agent_interface_roster::views::decisions::Link,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use agent_interface_roster::views::decisions::Target;
        let home = match link.target {
            Target::Response { .. } => Quick::Responses,
            Target::PlanNode { .. } => Quick::Plans,
            _ => {
                self.close_quick(cx);
                return self.open_from_quick(Beside::Link(link.clone()), window, cx);
            }
        };
        self.open_quick(home, window, cx);
        if self.quick.open == Some(home)
            && let Some(pane) = self.quick.shown()
        {
            let opening = views::Opening::Link(link.clone());
            pane.update(cx, |pane, cx| pane.open_on(opening, window, cx));
        }
    }

    /// Open what a quick view asked for in the selected pane when it holds
    /// nothing, or in a new pane beside it.
    fn open_from_quick(&mut self, content: Beside, window: &mut Window, cx: &mut Context<Self>) {
        // What it opens takes the keys, not what had them before the view.
        self.focus_before_overlay = None;
        let Some(leaf) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .cloned()
        else {
            self.open_in_first_tab(content, window, cx);
            return;
        };
        let empty = leaf.empty
            && leaf.attachment.is_none()
            && leaf.view.is_none()
            && !self.browser_panes.contains_key(&leaf.id);
        match (content, empty) {
            (Beside::Link(link), true) => {
                self.open_workspace_on(&leaf.id, views::Opening::Link(link), window, cx)
            }
            (Beside::View(view), true) => {
                self.open_view(&leaf.id, view, window, cx);
            }
            (content, _) => self.open_beside(&leaf.id, content, window, cx),
        }
    }

    /// In a workspace awaiting its first tab, open what a quick view asked
    /// for as that tab, as if chosen in its finder.
    fn open_in_first_tab(&mut self, content: Beside, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self
            .draft
            .as_ref()
            .filter(|_| self.first_tab())
            .map(|draft| draft.leaf.id.clone())
        else {
            return;
        };
        let Some(owner) = self.pane_owner(&pane) else {
            return;
        };
        let event = match content {
            Beside::View(view) => NewPaneEvent::OpenView(view),
            Beside::Session(attachment) => NewPaneEvent::Attach(attachment.session),
            Beside::Link(link) => NewPaneEvent::OpenLink(link),
        };
        self.choose_in_draft(&event, None, owner, window, cx);
    }

    /// Follow the shown workspace: its profile's counts, and its quick views
    /// alone, closed while its content cannot show.
    pub(super) fn sync_quick(&mut self, cx: &mut Context<Self>) {
        let connection = self.quick_connection();
        self.follow_counts(connection.as_ref(), cx);
        let offered = self
            .quick
            .open
            .is_none_or(|open| open.offered(connection.as_ref()));
        let owner = connection.map(|c| c.connection_key());
        // A view switched off in Settings leaves the row, so it closes; one
        // a link or decision opened while switched off stays.
        let switched_off = self.quick.listed && self.quick.open.is_some_and(|open| !in_row(open));
        let notes = self.quick.open == Some(Quick::Notes);
        if !offered || (!notes && self.profile_content_unavailable()) || switched_off {
            self.close_quick(cx);
        }
        self.forget_quick_views_of_other_profiles(owner, cx);
    }

    /// The quick view shown, lifted over the panes above the status row; it
    /// stays open while the panes beside it are worked in.
    pub(super) fn quick_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let focus = self
            .quick
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let t = tokens();
        let open = self.quick.open?;
        if open == Quick::Notes {
            let (pad, _) = self.quick.notes.as_ref()?;
            let panel =
                self.lifted_panel(&focus, open, pad.clone().into_any_element(), Vec::new(), cx);
            return Some(self.lifted_layer(panel, cx));
        }
        let pane = self.quick.shown()?;
        let shown = !self.window_hidden;
        let (appeared, _) = pane.read(cx).set_visible(shown, false, cx);
        if appeared {
            let pane = pane.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = pane.update(cx, |pane, cx| pane.wake(cx));
            });
        }
        // A button takes its colours when it is made, so it is made in the view's.
        let close = design::with_quick(|| ui::icon_button("quick-close", "chevron-down"));
        let actions = div()
            .absolute()
            .top_0()
            .right(px(t.space.s12))
            .h(px(t.size.quick_header))
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .child(
                close
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Close")).into())
                    .on_click(cx.listener(|browser, _, _, cx| browser.close_quick(cx))),
            );
        // GPUI's cached prepaint does not reconstruct AccessKit nodes; bypass
        // caching when accessibility is active or the view paints a native webview.
        let content = if window.is_a11y_active() || pane.read(cx).paints_webview() {
            pane.into_any_element()
        } else {
            pane.cached(gpui::StyleRefinement::default().size_full())
                .into_any_element()
        };
        let panel = self.lifted_panel(&focus, open, content, vec![actions.into_any_element()], cx);
        Some(self.lifted_layer(panel, cx))
    }

    /// The layer a quick view is lifted in, above the status row. It takes
    /// no presses itself: those beside the view reach the panes and the
    /// sidebar, and the view lets go of the keys to them.
    fn lifted_layer(&self, panel: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let drawn = self.quick.drawn.clone();
        let pressed = self.quick.drawn.clone();
        let beside = cx.entity().downgrade();
        let watch = gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let (pressed, beside) = (pressed.clone(), beside.clone());
                window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture {
                        return;
                    }
                    let [Some(panel), Some(layer)] = pressed.get() else {
                        return;
                    };
                    let at = event.position;
                    // The status row under the layer opens and closes views.
                    let status_row =
                        at.y >= layer.bottom() && at.x >= layer.left() && at.x < layer.right();
                    if !panel.contains(&at) && !status_row {
                        let _ = beside.update(cx, |browser, cx| {
                            // Settings or the profile picker over it takes
                            // its own presses; the view's keys wait for it.
                            // A press on or beside its open menu, which can
                            // reach past the panel, is the view's own.
                            // So is one on a full-window image it shows.
                            let menu = browser.quick.shown().is_some_and(|quick| {
                                let quick = quick.read(cx);
                                quick.menu_open(cx) || quick.covers_window(cx)
                            });
                            if browser.settings.is_none()
                                && browser.profile_picker.is_none()
                                && !menu
                            {
                                browser.quick_lets_go(window, cx);
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_full();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let [panel, layer] = drawn.get();
                drawn.set([panel, Some(bounds)]);
                // The panel was placed in the layer as it was: draw again,
                // after this frame, so a smaller window fits it again.
                if layer.is_some_and(|layer| layer != bounds) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let browser = cx.entity().downgrade();
        // Always followed, so a press and release within one frame, before
        // a gesture's frame is drawn, still ends it.
        let follow = gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let moving = browser.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ =
                            moving.update(cx, |browser, cx| browser.quick_gesture_moved(event, cx));
                    }
                });
                let ending = browser.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    // Only the button that began it ends it.
                    if phase == gpui::DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && let Ok(true) = ending.update(cx, |browser, cx| {
                            browser.quick_gesture_ended(event.position, cx)
                        })
                    {
                        // A panel moved by its header is not also a
                        // click on what is under the pointer there.
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_full();
        div()
            .id("quick-layer")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom(px(t.size.status_row + t.size.window_inset))
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .pt(px(t.space.s24))
            .px(px(t.space.s24))
            .pb(px(t.space.s12))
            .child(measure)
            .child(watch)
            .child(panel)
            .child(follow)
            .into_any_element()
    }

    /// The lifted panel `quick` is drawn in, in a quick view's colours: at most
    /// its own size and centred until it is moved by its header or sized by
    /// its edges. `over` is drawn on top of `content`.
    fn lifted_panel(
        &self,
        focus: &FocusHandle,
        quick: Quick,
        content: AnyElement,
        over: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), design::with_quick(colors));
        let hairline = px(t.size.hairline);
        let (place, largest) = quick.panel();
        let drawn = self.quick.drawn.clone();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let [panel, layer] = drawn.get();
                drawn.set([Some(bounds), layer]);
                // The pages it is over were cut where it was: draw again,
                // after this frame (a refresh while drawing is dropped), so a
                // page under it now leaves room for it rather than cover it.
                if panel != Some(bounds) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, (), _, _| {},
        )
        // Over its border too: the card is moved, sized and cut out whole.
        .absolute()
        .top(-hairline)
        .left(-hairline)
        .right(-hairline)
        .bottom(-hairline);
        let [_, layer] = self.quick.drawn.get();
        let placed = self.quick.placed[place]
            .zip(layer)
            .map(|(placed, layer)| (fitted(placed, inset(layer)), layer));
        let header = px(t.size.quick_header);
        let grips = GRIPS.map(|(name, grip, cursor)| {
            let (edge, corner) = (px(GRIP_EDGE), px(GRIP_EDGE * 2.0));
            let (across, along) = (grip.left || grip.right, grip.top || grip.bottom);
            div()
                .id(name)
                .absolute()
                .map(|el| match (grip.left, grip.right) {
                    (true, _) => el.left_0(),
                    (_, true) => el.right_0(),
                    _ => el.left(corner).right(corner),
                })
                .map(|el| match (grip.top, grip.bottom) {
                    (true, _) => el.top_0(),
                    (_, true) => el.bottom_0(),
                    _ => el.top(corner).bottom(corner),
                })
                .map(|el| match (across, along) {
                    (true, true) => el.size(corner),
                    (true, false) => el.w(edge),
                    _ => el.h(edge),
                })
                .cursor(cursor)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |browser, event: &gpui::MouseDownEvent, _, cx| {
                        browser.begin_quick_gesture(grip, event.position, true, cx);
                        cx.stop_propagation();
                    }),
                )
        });
        div()
            .id("quick-view")
            .track_focus(focus)
            .relative()
            .w_full()
            .max_w(largest.width)
            .h_full()
            .max_h(largest.height)
            .when_some(placed, |el, (placed, layer)| {
                el.absolute()
                    .left(placed.origin.x - layer.origin.x)
                    .top(placed.origin.y - layer.origin.y)
                    .w(placed.size.width)
                    .max_w(placed.size.width)
                    .h(placed.size.height)
                    .max_h(placed.size.height)
            })
            .rounded(px(t.radius.pane))
            .overflow_hidden()
            .border(hairline)
            .border_color(c.line)
            .bg(c.surface)
            .shadow(ui::popover_shadow())
            // Presses and the wheel over it are its own, never the panes'.
            .occlude()
            // A click in the view gives it the keys, unless a field in it
            // takes them; a press in its header may move it.
            .capture_any_mouse_down(cx.listener(
                move |browser, event: &gpui::MouseDownEvent, window, cx| {
                    if event.button != MouseButton::Left {
                        return;
                    }
                    browser.save_keys_for_quick(window, cx);
                    browser.quick.keyed = true;
                    if let Some(focus) = &browser.navigation {
                        window.focus(focus, cx);
                    }
                    let [panel, _] = browser.quick.drawn.get();
                    if panel.is_some_and(|panel| event.position.y < panel.origin.y + header) {
                        browser.begin_quick_gesture(Grip::default(), event.position, false, cx);
                    }
                },
            ))
            // A press stays in the view, and never focuses the panel itself.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(measure)
            .child(design::QuickPage(content))
            .children(over.into_iter().map(design::QuickPage))
            .children(grips)
    }

    /// A press in the panel's header that drags something of its own, as
    /// the open note's name does, does not also move the panel.
    pub(super) fn keep_quick_panel_still(&mut self, cx: &mut Context<Self>) {
        if self.quick.gesture.take().is_some() {
            cx.notify();
        }
    }

    /// A press on the lifted panel's `grip`, at `at`; a move waits for the
    /// pointer to travel, a size begins at once.
    fn begin_quick_gesture(
        &mut self,
        grip: Grip,
        at: Point<Pixels>,
        sizing: bool,
        cx: &mut Context<Self>,
    ) {
        let [Some(start), Some(_)] = self.quick.drawn.get() else {
            return;
        };
        self.quick.gesture = Some(Gesture {
            grip,
            from: at,
            start,
            moved: sizing,
        });
        cx.notify();
    }

    fn quick_gesture_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button == Some(MouseButton::Left) {
            self.quick_gesture_to(event.position, cx);
        } else if self.quick.gesture.take().is_some() {
            cx.notify();
        }
    }

    /// The panel moved or sized as the pointer, now at `at`, says.
    fn quick_gesture_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let ([_, Some(layer)], Some(gesture), Some(open)) = (
            self.quick.drawn.get(),
            &mut self.quick.gesture,
            self.quick.open,
        ) else {
            return;
        };
        let by = at - gesture.from;
        if !gesture.moved {
            if by.x.abs() < px(MOVE_AFTER) && by.y.abs() < px(MOVE_AFTER) {
                return;
            }
            gesture.moved = true;
        }
        let (place, _) = open.panel();
        self.quick.placed[place] = Some(reshaped(gesture.start, gesture.grip, by, inset(layer)));
        cx.notify();
    }

    /// The press on the panel is let go at `at`; whether it moved or sized it.
    fn quick_gesture_ended(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        if self.quick.gesture.is_none() {
            return false;
        }
        self.quick_gesture_to(at, cx);
        let moved = self
            .quick
            .gesture
            .take()
            .is_some_and(|gesture| gesture.moved);
        cx.notify();
        moved
    }

    /// As the panel's Connect a profile: Connections opens on its connect
    /// popover.
    pub(super) fn connect_from_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connect = self.connections_workspace().and_then(|space| {
            let (key, _, _) = self.peer_inboxes.get(&space.id)?;
            Some((space.id.clone(), key.clone(), peer_inbox::Opening::Connect))
        });
        let target = self.creation_target();
        if self.open_connections(target.as_ref(), None, false, window, cx) && connect.is_some() {
            self.peer_to_open = connect;
        }
    }
}

impl Browser {
    /// A note is on its way to an agent: none is under it yet.
    pub(super) fn note_drag_began(&mut self, cx: &mut Context<Self>) {
        self.quick.note_drag = Some(None);
        self.quick.note_drop_pane = None;
        cx.notify();
    }

    /// Whether the pointer holds a note.
    pub(super) fn note_dragging(&self, cx: &App) -> bool {
        self.quick.note_drag.is_some() && cx.has_active_drag()
    }

    /// A note let go of anywhere but an agent, or cancelled, is no longer
    /// held, so a later drag of something else is not taken for one.
    pub(super) fn forget_note_drag(&mut self, cx: &App) {
        if !cx.has_active_drag() {
            self.quick.note_drag = None;
        }
    }

    /// The held note is `over` agent `name`'s row at `at`, or has left it.
    /// The lifted panel hides what lies under it.
    pub(super) fn note_over(
        &mut self,
        name: &str,
        over: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let over = over && !self.hidden_by_panel(at);
        self.note_under(NoteUnder::Agent(name.to_owned()), over, cx);
    }

    /// The agent currently highlighted as the note-drop recipient, if any.
    pub(super) fn note_over_agent(&self) -> Option<&str> {
        match &self.quick.note_drag {
            Some(Some(NoteUnder::Agent(name))) => Some(name.as_str()),
            _ => None,
        }
    }

    /// Clear any highlighted agent drop target (e.g., when a virtualized agent
    /// row scrolls out of the rendered viewport during a drag).
    pub(super) fn clear_note_agent(&mut self, cx: &mut Context<Self>) {
        if let Some(under) = &mut self.quick.note_drag
            && matches!(under, Some(NoteUnder::Agent(_)))
        {
            *under = None;
            cx.notify();
        }
    }

    /// Whether the quick view lies over `at`.
    fn hidden_by_panel(&self, at: Point<Pixels>) -> bool {
        self.quick_panel_bounds()
            .is_some_and(|panel| panel.contains(&at))
    }

    /// The held note is `over` input `input` at `at`, or has left it. The
    /// lifted panel hides what lies under it.
    pub(super) fn note_over_input(
        &mut self,
        input: EntityId,
        over: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let over = over && !self.hidden_by_panel(at);
        self.note_under(NoteUnder::Input(input), over, cx);
    }

    /// A note held is let go in pane `pane`: kept for an input there to
    /// say whether it took the note.
    pub(super) fn note_let_go_in(&mut self, pane: &str) {
        if self.quick.note_drag.is_some() {
            self.quick.note_drop_pane = Some(pane.to_owned());
        }
    }

    /// A note was pasted into an input in the pane it was let go in: that
    /// pane is chosen, and the quick view lets go of the keys to it.
    pub(super) fn note_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.quick.note_drop_pane.take() else {
            return;
        };
        self.leave_draft();
        if let Some(layout) = &mut self.layout {
            layout.navigate_mut(|m| m.choose_pane(&pane));
        }
        self.quick_lets_go(window, cx);
        cx.notify();
    }

    fn note_under(&mut self, target: NoteUnder, over: bool, cx: &mut Context<Self>) {
        let Some(under) = &mut self.quick.note_drag else {
            return;
        };
        let here = under.as_ref() == Some(&target);
        if over && !here {
            *under = Some(target);
            cx.notify();
        } else if !over && here {
            *under = None;
            cx.notify();
        }
    }

    /// What the held note says under its name, and whether it is over
    /// somewhere it can be let go.
    pub(super) fn note_drop_hint(&self) -> (String, bool) {
        match &self.quick.note_drag {
            Some(Some(NoteUnder::Agent(agent))) => {
                return (format!("Release to send to {agent}"), true);
            }
            Some(Some(NoteUnder::Input(_))) => return ("Release to paste it here".into(), true),
            _ => {}
        }
        let shown = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        let hint = if !shown || self.active_agents().is_none() || self.agents_collapsed {
            "Drop it in a terminal or chat"
        } else {
            "Drop it on an agent or an input"
        };
        (hint.into(), false)
    }

    fn accepts_note_images(&self, agent: &str, connection: &Connection) -> bool {
        use agent_interface_roster::profiles::access::Mode;
        self.quick_connection()
            .is_some_and(|current| current.connection_key() == connection.connection_key())
            && self.active_agents().is_some_and(|roster| {
                roster.freshly_registered(agent)
                    && roster.get(agent).confinement.for_files() == Some(Mode::Unsandboxed)
                    && roster
                        .machine(agent)
                        .is_some_and(|m| m.id == connection.identity().installation_id)
            })
    }

    /// Send the note dropped on `agent` through `through`, the connection
    /// its row was drawn with, so a workspace switched mid-drag can't carry
    /// it to a same-named agent of another profile; the pad says what
    /// became of it.
    pub(super) fn send_note(
        &mut self,
        drag: &notes::NoteDrag,
        agent: &str,
        through: Option<Connection>,
        cx: &mut Context<Self>,
    ) {
        self.quick.note_drag = None;
        if drag.browser != cx.entity_id() {
            return;
        }
        let (Some((pad, _)), Some(note)) = (&self.quick.notes, notes::note(drag.note)) else {
            return;
        };
        let pad = pad.clone();
        if notes::adding_to(note.id) {
            pad.update(cx, |pad, cx| {
                pad.say_why("Still adding images to this note", cx)
            });
            return;
        }
        let Some(connection) = through else {
            pad.update(cx, |pad, cx| {
                pad.say_why(
                    "This workspace has no profile to reach its agents through.",
                    cx,
                )
            });
            return;
        };
        // A queued message can outlive a launch-scoped file copy.
        if note.has_images() && !self.accepts_note_images(agent, &connection) {
            pad.update(cx, |pad, cx| {
                pad.say_why(
                    "Note not sent. Paste or drop images directly into the agent’s terminal.",
                    cx,
                )
            });
            return;
        }
        let (agent, text) = (agent.to_owned(), note.message());
        pad.update(cx, |pad, cx| pad.say_sending(&agent, cx));
        let pad = pad.downgrade();
        cx.spawn(async move |_, cx| {
            let outcome = {
                let agent = agent.clone();
                cx.background_executor()
                    .spawn(async move {
                        agent_interface_roster::feedback::tell(&connection, &agent, &text)
                    })
                    .await
            };
            if matches!(
                outcome,
                agent_interface_roster::feedback::Outcome::Accepted(_)
            ) {
                cx.update(|cx| notes::mark_sent(note.id, &agent, cx));
            }
            let _ = pad.update(cx, |pad, cx| pad.sent(&agent, outcome, cx));
        })
        .detach();
    }
}

/// What a held note is over: an agent's row, which it is sent to, or an
/// input, which it is pasted into.
#[derive(Clone, PartialEq)]
enum NoteUnder {
    Agent(String),
    Input(EntityId),
}

/// `area` less the margin the lifted panel keeps from its edges.
fn inset(area: Bounds<Pixels>) -> Bounds<Pixels> {
    let margin = px(PANEL_MARGIN);
    Bounds {
        origin: area.origin + point(margin, margin),
        size: size(
            (area.size.width - margin * 2.0).max(px(0.0)),
            (area.size.height - margin * 2.0).max(px(0.0)),
        ),
    }
}

/// `panel` made to fit in `area`: no larger, and moved inside it.
fn fitted(panel: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = size(
        panel.size.width.min(area.size.width),
        panel.size.height.min(area.size.height),
    );
    let origin = point(
        panel
            .origin
            .x
            .min(area.right() - size.width)
            .max(area.origin.x),
        panel
            .origin
            .y
            .min(area.bottom() - size.height)
            .max(area.origin.y),
    );
    Bounds { origin, size }
}

/// The panel `start` with `grip` pulled `by`, inside `area`: moved whole
/// when no edge is held, else those edges moved, no smaller than the least.
fn reshaped(
    start: Bounds<Pixels>,
    grip: Grip,
    by: Point<Pixels>,
    area: Bounds<Pixels>,
) -> Bounds<Pixels> {
    if grip == Grip::default() {
        return fitted(
            Bounds {
                origin: start.origin + by,
                size: start.size,
            },
            area,
        );
    }
    let least = size(px(PANEL_MIN.0), px(PANEL_MIN.1));
    let (mut left, mut top) = (start.origin.x, start.origin.y);
    let (mut right, mut bottom) = (start.right(), start.bottom());
    if grip.left {
        left = (left + by.x).max(area.origin.x).min(right - least.width);
    }
    if grip.right {
        right = (right + by.x).min(area.right()).max(left + least.width);
    }
    if grip.top {
        top = (top + by.y).max(area.origin.y).min(bottom - least.height);
    }
    if grip.bottom {
        bottom = (bottom + by.y).min(area.bottom()).max(top + least.height);
    }
    fitted(
        Bounds {
            origin: point(left, top),
            size: size(right - left, bottom - top),
        },
        area,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn a_panel_moved_past_an_edge_stops_at_it() {
        let area = bounds(0.0, 0.0, 1200.0, 800.0);
        let moved = reshaped(
            bounds(100.0, 100.0, 600.0, 400.0),
            Grip::default(),
            point(px(-500.0), px(900.0)),
            area,
        );
        assert_eq!(moved, bounds(0.0, 400.0, 600.0, 400.0));
    }

    #[test]
    fn a_panel_sized_by_an_edge_keeps_the_opposite_edge_and_its_least_size() {
        let area = bounds(0.0, 0.0, 1200.0, 800.0);
        let start = bounds(100.0, 100.0, 600.0, 400.0);
        let left = Grip::edges(true, false, false, false);
        let narrowed = reshaped(start, left, point(px(500.0), px(0.0)), area);
        assert_eq!(
            narrowed,
            bounds(700.0 - PANEL_MIN.0, 100.0, PANEL_MIN.0, 400.0)
        );
        let corner = Grip::edges(false, false, true, true);
        let grown = reshaped(start, corner, point(px(900.0), px(900.0)), area);
        assert_eq!(grown, bounds(100.0, 100.0, 1100.0, 700.0));
    }
}
