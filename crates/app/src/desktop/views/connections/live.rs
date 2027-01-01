//! Owner-scoped data for the native Connections pane. Stream frames only invalidate reads.
use super::card::{self, LOCAL_AGENT};
use super::rules;
use super::*;
use crate::desktop::drafts::{
    self, DraftData, DraftKey, Origin, Outgoing, OutgoingPayload, ReplayCheck,
};
use crate::desktop::peer_inbox::{Inbox, Selection, Summary, Updated, failure};
use crate::desktop::views::clock::{Local, epoch};
use agent_interface_roster::profiles::{AddError, Connection, Error, peers as api};
use agent_interface_roster::views::decisions::{Link, LinkState, Target};
use api::{Direction, EventKind, Policy};
use std::{cell::Cell, collections::HashSet, rc::Rc, sync::Arc};

mod gate;
mod page;
mod rename;
mod render;

pub(super) use gate::ProGate;
pub(super) use rename::{Rename, RenameState, Renaming};
pub(in crate::desktop) use render::peer_mark;
pub(super) use render::tip;
use render::{in_thread, oldest_shown};

#[derive(Clone)]
pub(super) enum Change {
    /// Ask a profile to connect, with the owner's own name for it.
    Invite(String, Option<String>),
    /// Accept or decline a request to this profile; an accept may name it.
    Answer(String, bool, Option<String>),
    /// Withdraw a request this profile sent, by its request ID.
    Withdraw(String),
    /// Remove a request or connection that ended from the list.
    Remove(Selection),
    Gates(String, Vec<(Direction, Policy, String)>),
    Review(Box<api::Message>, DecisionKind),
    Disconnect(String),
    Share(Box<api::Share>, ShareAction),
    /// Make a kept share the owner's own: a Document, or a Sheet owned by
    /// the agent named.
    KeepAs(Box<api::Share>, Option<String>),
}

/// What Agent Interface Core says when it was calculating another Sheet; the
/// next try goes under a new request key.
pub(super) const KEEP_BUSY: &str =
    "Agent Interface Core was calculating another sheet. Keep it again in a moment.";

/// What the owner does with a share from the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShareAction {
    Keep,
    Decline,
    Delete,
}

#[derive(Clone)]
pub(super) enum DecisionKind {
    Pass,
    Decline,
    Revise(String),
}

impl Change {
    fn belongs_to(&self, selected: Option<&Selection>) -> bool {
        match (self, selected) {
            // A request names its own target, so the list answers it too.
            (Self::Invite(..) | Self::Answer(..) | Self::Withdraw(_) | Self::Remove(_), _) => true,
            (Self::Disconnect(g) | Self::Gates(g, _), Some(Selection::Peer(current))) => {
                g == &current.generation
            }
            (Self::Review(m, _), Some(Selection::Peer(current))) => &m.connection == current,
            (Self::Share(share, _) | Self::KeepAs(share, _), Some(Selection::Peer(current))) => {
                &share.connection == current
            }
            _ => false,
        }
    }
    fn target(&self, overview: &api::Overview) -> Option<Selection> {
        match self {
            Self::Invite(..) => None,
            Self::Answer(request, ..) => overview
                .invitations
                .iter()
                .any(|r| &r.request_id == request && r.state != "accepted")
                .then(|| Selection::Request(request.clone())),
            Self::Withdraw(request) => overview
                .invitations
                .iter()
                .any(|r| &r.request_id == request && r.state == "pending")
                .then(|| Selection::Request(request.clone())),
            Self::Remove(selection) => removable(overview, selection).then(|| selection.clone()),
            Self::Disconnect(g) | Self::Gates(g, _) => overview
                .connections
                .iter()
                .find(|p| &p.connection.generation == g)
                .map(|p| Selection::Peer(p.connection.clone())),
            Self::Review(m, _) => overview
                .connections
                .iter()
                .any(|p| p.connection == m.connection)
                .then(|| Selection::Peer(m.connection.clone())),
            Self::Share(share, _) | Self::KeepAs(share, _) => overview
                .connections
                .iter()
                .any(|p| p.connection == share.connection)
                .then(|| Selection::Peer(share.connection.clone())),
        }
    }

    fn still_pending(&self, snapshot: &Snapshot) -> bool {
        let overview = &snapshot.summary.overview;
        match self {
            // Sent once the overview lists the request to that profile.
            Self::Invite(id, _) => !overview.invitations.iter().any(|r| {
                &r.peer_id == id && r.direction == Direction::Outgoing && r.state == "pending"
            }),
            Self::Answer(request, ..) => overview.invitations.iter().any(|r| {
                &r.request_id == request
                    && r.direction == Direction::Incoming
                    && r.state == "pending"
            }),
            Self::Withdraw(request) => sent_and_waiting(overview, request),
            Self::Remove(selection) => removable(overview, selection),
            Self::Disconnect(g) => overview
                .connections
                .iter()
                .any(|p| &p.connection.generation == g && p.state == "connected"),
            Self::Gates(g, changes) => overview
                .connections
                .iter()
                .find(|p| &p.connection.generation == g && p.state == "connected")
                .is_some_and(|p| {
                    changes.iter().any(|(d, policy, _)| match d {
                        Direction::Incoming => p.gates.incoming != *policy,
                        Direction::Outgoing => p.gates.outgoing != *policy,
                    })
                }),
            Self::Review(m, _) => {
                let connected = overview
                    .connections
                    .iter()
                    .any(|p| p.connection == m.connection && p.state == "connected");
                // The thread is newer than the count, and says which message.
                connected
                    && match snapshot.shown(m) {
                        Some(item) => item.state == "pending_review",
                        None => snapshot.summary.count(&m.connection.generation) != 0,
                    }
            }
            Self::Share(share, action) => {
                let shown = Self::listed(snapshot, share);
                match action {
                    // A decision is the owner's while the share waits and
                    // its connection is up: the service reviews none after.
                    ShareAction::Keep | ShareAction::Decline => {
                        if !snapshot.connected(&share.connection)
                            || snapshot.summary.count(&share.connection.generation) == 0
                        {
                            return false;
                        }
                        match shown {
                            Some(item) => {
                                item.is_some_and(|s| s.state == api::ShareState::PendingReview)
                            }
                            None => true,
                        }
                    }
                    // A deletion is done once the share is no longer listed.
                    ShareAction::Delete => shown.is_none_or(|item| item.is_some()),
                }
            }
            // A keep is done once the share names what it became; it needs
            // no connection, since the content is already here.
            Self::KeepAs(share, _) => Self::listed(snapshot, share)
                .is_none_or(|item| item.is_some_and(|s| s.kept_as.is_none())),
        }
    }

    /// What `snapshot` shows of `share`: `None` when it can't tell, because
    /// another connection is shown or older shares it did not read remain.
    fn listed<'a>(snapshot: &'a Snapshot, share: &api::Share) -> Option<Option<&'a api::Share>> {
        if snapshot.selection.as_ref() != Some(&Selection::Peer(share.connection.clone())) {
            return None;
        }
        let page = snapshot.shares.as_ref()?;
        let item = page.items.iter().find(|s| s.share_id == share.share_id);
        (item.is_some() || page.older.is_none()).then_some(item)
    }

    /// What this change was, by the connection's name, for a notice.
    fn description(&self, overview: Option<&api::Overview>) -> String {
        let connections = overview.map_or(&[][..], |o| o.connections.as_slice());
        let by_generation = |g: &str| {
            connections
                .iter()
                .find(|p| p.connection.generation == g)
                .map_or_else(
                    || "this connection".to_owned(),
                    |p| known_as(p.name(), &p.connection.peer_id),
                )
        };
        let by_request = |request: &str| {
            overview
                .and_then(|o| o.invitations.iter().find(|r| r.request_id == request))
                .map_or_else(
                    || "this profile".to_owned(),
                    |r| known_as(r.name(), &r.peer_id),
                )
        };
        match self {
            Self::Invite(id, name) => {
                format!("Connection request to {}", known_as(name.as_deref(), id))
            }
            Self::Answer(request, ..) => format!("Answer to {}", by_request(request)),
            Self::Withdraw(request) => {
                format!("Withdrawing the request to {}", by_request(request))
            }
            Self::Remove(Selection::Request(request)) => {
                format!("Removing {} from the list", by_request(request))
            }
            Self::Remove(Selection::Peer(g)) => {
                format!("Removing {} from the list", by_generation(&g.generation))
            }
            Self::Disconnect(g) => format!("Disconnect from {}", by_generation(g)),
            Self::Gates(g, _) => format!("Gate change for {}", by_generation(g)),
            Self::Share(share, _) | Self::KeepAs(share, _) => {
                let name = connections
                    .iter()
                    .find(|p| p.connection == share.connection)
                    .map_or_else(
                        || known_as(None, &share.connection.peer_id),
                        |p| known_as(p.name(), &p.connection.peer_id),
                    );
                let what = share_noun(share.kind);
                let at = rules::clock(&share.submitted_at);
                match self {
                    Self::Share(_, ShareAction::Delete) => {
                        format!("Deleting the {what} {name} shared ({at})")
                    }
                    Self::KeepAs(..) => {
                        format!("Keeping the {what} {name} shared ({at}) as your own")
                    }
                    _ => format!("Decision on the {what} {name} shared ({at})"),
                }
            }
            Self::Review(m, _) => {
                let name = connections
                    .iter()
                    .find(|p| p.connection == m.connection)
                    .map_or_else(
                        || known_as(None, &m.connection.peer_id),
                        |p| known_as(p.name(), &p.connection.peer_id),
                    );
                format!(
                    "Decision on the message {} {name} ({})",
                    match m.direction {
                        Direction::Incoming => "from",
                        Direction::Outgoing => "to",
                    },
                    rules::clock(&m.submitted_at)
                )
            }
        }
    }

    fn send(&self, connection: &Connection, key: &str) -> Result<(), api::ReviewError> {
        match self {
            Self::Invite(id, name) => {
                Ok(connection.invite_peer(id, name.as_deref(), key).map(drop)?)
            }
            Self::Answer(id, accept, name) => Ok(connection
                .answer_peer(id, *accept, name.as_deref(), key)
                .map(drop)?),
            Self::Withdraw(id) => Ok(connection.withdraw_peer_request(id, key).map(drop)?),
            Self::Remove(Selection::Request(id)) => Ok(connection.remove_peer_request(id, key)?),
            Self::Remove(Selection::Peer(g)) => Ok(connection.remove_peer(&g.generation, key)?),
            Self::Gates(generation, changes) => {
                for (direction, policy, key) in changes {
                    connection.set_peer_gate(generation, *direction, *policy, key)?;
                }
                Ok(())
            }
            Self::Disconnect(generation) => {
                Ok(connection.disconnect_peer(generation, key).map(drop)?)
            }
            Self::Review(message, decision) => {
                let action = match decision {
                    DecisionKind::Pass => api::Decision::Pass,
                    DecisionKind::Decline => api::Decision::Decline,
                    DecisionKind::Revise(note) => api::Decision::Revise(note),
                };
                connection
                    .review_peer_message(message, action, key)
                    .map(drop)
            }
            Self::Share(share, action) => {
                let (generation, id) = (&share.connection.generation, &share.share_id);
                match action {
                    ShareAction::Keep => connection
                        .review_peer_share(generation, id, api::Verdict::Keep, key)
                        .map(drop)?,
                    ShareAction::Decline => connection
                        .review_peer_share(generation, id, api::Verdict::Decline, key)
                        .map(drop)?,
                    ShareAction::Delete => connection.delete_peer_share(generation, id, key)?,
                }
                Ok(())
            }
            Self::KeepAs(share, owner) => {
                let (generation, id) = (&share.connection.generation, &share.share_id);
                match connection.keep_peer_share_as(generation, id, owner.as_deref(), key) {
                    Ok(_) => Ok(()),
                    Err(api::KeepError::Refused(reason)) => {
                        Err(api::ReviewError::Other(AddError::Refused(reason)))
                    }
                    Err(api::KeepError::Busy) => {
                        Err(api::ReviewError::Other(AddError::Refused(KEEP_BUSY.into())))
                    }
                    Err(api::KeepError::Connection(error)) => {
                        Err(api::ReviewError::Other(AddError::Connection(error)))
                    }
                }
            }
        }
    }
}

/// Whether `share` can become the owner's own: from the peer, kept, a
/// Document or Sheet, and not kept so yet.
pub(super) fn keepable(share: &api::Share) -> bool {
    share.direction == Direction::Incoming
        && share.state == api::ShareState::Kept
        && share.kept_as.is_none()
        && share.kind != api::ShareKind::Unknown
}

/// Where a share from the peer that the owner made their own now lives, as a
/// link the workspace pane opens; none while it is still only kept under its
/// connection, or kept as a kind this client does not know.
pub(super) fn kept_link(share: &api::Share) -> Option<Link> {
    if share.direction != Direction::Incoming || share.state != api::ShareState::Kept {
        return None;
    }
    let target = match share.kept_as.as_ref()? {
        api::KeptAs::Document { document_id } => Target::Document {
            document_id: document_id.clone(),
        },
        api::KeptAs::Sheet { sheet_id } => Target::Sheet {
            sheet_id: sheet_id.clone(),
        },
        api::KeptAs::Unknown => return None,
    };
    Some(Link {
        target,
        title: share.title.clone(),
        state: LinkState::default(),
    })
}

/// What a share holds, in a sentence.
pub(super) fn share_noun(kind: api::ShareKind) -> &'static str {
    match kind {
        api::ShareKind::Document => "document",
        api::ShareKind::Sheet => "sheet",
        api::ShareKind::Unknown => "share",
    }
}

pub(super) enum Form {
    Connect,
    Decline(api::Message),
    Revise(api::Message),
    Disconnect(String),
    /// Ask before withdrawing the request with this ID.
    Withdraw(String),
    /// Ask before removing an ended request or connection from the list.
    Remove(Selection),
    /// Confirm declining or deleting a share from the peer.
    Share(api::Share, ShareAction),
    /// Choose the agent that owns a kept Sheet.
    KeepSheet(api::Share),
}

struct Snapshot {
    summary: Arc<Summary>,
    selection: Option<Selection>,
    history: Option<api::History>,
    /// The newest shares of the selected connection; none from a service
    /// without shares.
    shares: Option<api::SharePage>,
}

impl Snapshot {
    /// Whether the shown shares still offer `asked` on `share`: a decline
    /// while it waits for review, a deletion once it ended.
    /// Whether `connection` is up, as the overview read says.
    fn connected(&self, connection: &api::Generation) -> bool {
        self.summary
            .overview
            .connections
            .iter()
            .any(|p| &p.connection == connection && p.state == "connected")
    }

    fn offers(&self, share: &api::Share, asked: ShareAction) -> bool {
        // Keep and Decline wait on a connection that is up; Delete does not.
        if asked != ShareAction::Delete && !self.connected(&share.connection) {
            return false;
        }
        self.shares.as_ref().is_some_and(|page| {
            page.items.iter().any(|item| {
                item.share_id == share.share_id
                    && item.connection == share.connection
                    && item.direction == Direction::Incoming
                    && match asked {
                        ShareAction::Delete => item.state.ended(),
                        _ => item.state == api::ShareState::PendingReview,
                    }
            })
        })
    }

    /// Whether the shown shares still offer keeping `share` as a Sheet,
    /// which the agent chooser is for: the same share of the same
    /// connection, from the peer, kept, not kept as anything yet.
    fn keeps(&self, share: &api::Share) -> bool {
        self.shares.as_ref().is_some_and(|page| {
            page.items.iter().any(|item| {
                item.share_id == share.share_id
                    && item.connection == share.connection
                    && item.kind == api::ShareKind::Sheet
                    && keepable(item)
            })
        })
    }

    /// `message` as the thread read here shows it, if it does.
    fn shown(&self, message: &api::Message) -> Option<&api::Message> {
        if self.selection.as_ref() != Some(&Selection::Peer(message.connection.clone())) {
            return None;
        }
        let items = &self.history.as_ref()?.items;
        items.iter().find(|m| m.message_id == message.message_id)
    }

    fn read(
        c: &Connection,
        summary: Arc<Summary>,
        selected: Option<Selection>,
        oldest: Option<String>,
    ) -> Result<Self, Error> {
        let selection = resolve(&summary.overview, selected);
        let history = match &selection {
            Some(Selection::Peer(id)) => {
                let mut page = c.peer_history(id, None)?;
                if let Some(anchor) = oldest {
                    let mut seen = HashSet::new();
                    while !page.items.iter().any(|m| m.message_id == anchor) {
                        let Some(cursor) = page.older.take() else {
                            break;
                        };
                        if !seen.insert(cursor.clone()) {
                            return Err(Error::Invalid);
                        }
                        let mut prior = c.peer_history(id, Some(&cursor))?;
                        prepend(&mut page, &mut prior);
                        page = prior;
                    }
                }
                Some(page)
            }
            _ => None,
        };
        let shares = match &selection {
            Some(Selection::Peer(id)) => match c.peer_shares(&id.generation, None) {
                Ok(page) => Some(page),
                // A service from before shares has no route for them.
                Err(Error::Refused(404)) => None,
                Err(error) => return Err(error),
            },
            _ => None,
        };
        Ok(Self {
            summary,
            selection,
            history,
            shares,
        })
    }
}

/// Put `newer`'s messages and events after `older`'s, keeping one of each.
fn prepend(newer: &mut api::History, older: &mut api::History) {
    let messages: HashSet<_> = newer.items.iter().map(|m| m.message_id.as_str()).collect();
    older
        .items
        .retain(|m| !messages.contains(m.message_id.as_str()));
    older.items.append(&mut newer.items);
    let events: HashSet<_> = newer.events.iter().map(|e| e.id).collect();
    older.events.retain(|e| !events.contains(&e.id));
    older.events.append(&mut newer.events);
}

/// What `selected` stands for in `overview` now: an accepted request is its
/// connection, and anything no longer listed is nothing.
fn resolve(overview: &api::Overview, selected: Option<Selection>) -> Option<Selection> {
    match selected {
        Some(Selection::Request(ref id)) => overview
            .invitations
            .iter()
            .find(|r| &r.request_id == id)
            .and_then(|r| {
                if r.state == "accepted" {
                    overview
                        .connections
                        .iter()
                        .find(|p| {
                            Some(&p.connection.generation) == r.generation.as_ref()
                                && p.connection.peer_id == r.peer_id
                        })
                        .map(|p| Selection::Peer(p.connection.clone()))
                } else {
                    Some(Selection::Request(id.clone()))
                }
            }),
        Some(Selection::Peer(ref id))
            if overview.connections.iter().any(|p| &p.connection == id) =>
        {
            selected
        }
        _ => None,
    }
}

/// One gate choice: a radio button whose accessible name carries its
/// direction, also when only an icon labels the gate.
fn gate_segment(
    direction: Direction,
    label: &str,
    choice: Policy,
    on: bool,
) -> gpui::Stateful<Div> {
    ui::segment(
        format!("gate-{direction:?}-{choice:?}"),
        format!("{choice:?}"),
        on,
    )
    .role(gpui::accesskit::Role::RadioButton)
    .aria_label(format!("{label}: {choice:?}"))
    .aria_toggled(if on {
        gpui::accesskit::Toggled::True
    } else {
        gpui::accesskit::Toggled::False
    })
    .focusable()
    .tab_stop(true)
    .focus_visible(|el| {
        el.border(px(tokens().size.focus_ring))
            .border_color(colors().focus)
    })
}

/// A gate's two segments: each choice, whether it is the service's current
/// policy, and the change choosing it sends. The segments show only what
/// the service reports, so a refused or failed change leaves them where they
/// were and its reason shows below the thread.
fn gate_choices(
    generation: &str,
    direction: Direction,
    current: Policy,
) -> [(Policy, bool, Option<Change>); 2] {
    [Policy::Review, Policy::Auto].map(|choice| {
        let change = (current != choice).then(|| {
            Change::Gates(
                generation.to_owned(),
                vec![(direction, choice, request_key())],
            )
        });
        (choice, current == choice, change)
    })
}

/// Whether a lost decision is offered again on its message's card: the
/// message is a waiting one in the thread shown.
fn on_card(action: &Change, shown: &Snapshot, selected: Option<&Selection>) -> bool {
    let on_thread = action.belongs_to(selected) && shown.selection.as_ref() == selected;
    match action {
        Change::Review(m, _) => {
            on_thread
                && shown.history.as_ref().is_some_and(|history| {
                    history.items.iter().any(|item| {
                        item.message_id == m.message_id && item.state == "pending_review"
                    })
                })
        }
        // Only a share the thread draws carries its own lost bar.
        Change::Share(share, _) | Change::KeepAs(share, _) => {
            let (Some(history), Some(page)) = (&shown.history, &shown.shares) else {
                return false;
            };
            let oldest = oldest_shown(history);
            on_thread
                && page
                    .items
                    .iter()
                    .any(|item| item.share_id == share.share_id && in_thread(item, oldest))
        }
        _ => false,
    }
}

/// An action's result atop the column.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Notice {
    pub text: String,
    /// What happened as asked, said quietly; otherwise a refusal or a
    /// failure, in the attention tint.
    pub calm: bool,
}

impl Notice {
    pub(super) fn refused(text: String) -> Self {
        Self { text, calm: false }
    }
}

fn revise_key(message: &api::Message) -> DraftKey {
    DraftKey::ConnectionRevise {
        generation: message.connection.generation.clone(),
        message_id: message.message_id.clone(),
    }
}

struct PendingRetry {
    action: Change,
    key: String,
    error: Option<String>,
    origin: Option<Origin>,
    was_uncertain: bool,
    replay_conflicted: bool,
    /// The saved note's `edit_gen` when the decision was made.
    captured_edit_gen: Option<u64>,
    /// The newest inbox read begun when its last attempt ended. Only a later
    /// one can say what that attempt came to.
    after_read: u64,
}

impl PendingRetry {
    /// The note a Pass or a Decline leaves without its message.
    fn dropped_note(&self) -> Option<(DraftKey, u64)> {
        match &self.action {
            Change::Review(message, DecisionKind::Pass | DecisionKind::Decline) => {
                Some((revise_key(message), self.captured_edit_gen?))
            }
            _ => None,
        }
    }

    fn new(
        action: Change,
        key: String,
        origin: Option<Origin>,
        captured_edit_gen: Option<u64>,
    ) -> Self {
        Self {
            action,
            key,
            error: None,
            origin,
            was_uncertain: false,
            replay_conflicted: false,
            captured_edit_gen,
            after_read: 0,
        }
    }
}

/// Reads asked for while the pane is hidden: none is made then, and the
/// pane reads once when it is shown again, unless a read was made since.
#[derive(Debug, Default)]
struct HiddenChange(bool);

impl HiddenChange {
    /// Whether a read is made now; while hidden it waits.
    fn read_now(&mut self, visible: bool) -> bool {
        self.0 = !visible;
        visible
    }

    /// Whether the pane, shown again, has a change to read: once.
    fn shown(&mut self) -> bool {
        std::mem::take(&mut self.0)
    }
}

pub(super) struct Live {
    connection: Connection,
    /// Whether the pane is visible; its peers' history is read only then.
    pub(super) visible: Rc<Cell<bool>>,
    hidden_change: HiddenChange,
    pub(super) selected: Option<Selection>,
    snapshot: Option<Snapshot>,
    stream_ok: bool,
    reading: bool,
    dirty: bool,
    pub(super) sending: bool,
    retry: Option<PendingRetry>,
    status: Option<String>,
    /// An action's result: shown atop the column until dismissed, without
    /// pausing the pane.
    notice: Option<Notice>,
    read_at: Option<String>,
    older_loading: bool,
    oldest: Option<String>,
    pub(super) form: Option<Form>,
    /// Latest persisted `edit_gen` for the open live `Form::Revise` draft.
    pub(super) revise_edit_gen: u64,
    /// Exact text pushed via `set_value` when opening `Form::Revise` so the
    /// deferred `NameEvent::Changed` does not count as a user edit.
    pub(super) restored_revise_text: Option<String>,
    /// True when the open `Form::Revise` draft had a prior uncertain submission
    /// dismissed while keeping the note text.
    pub(super) revise_prior_may_have_arrived: bool,
    inbox: Entity<Inbox>,
    _events: Subscription,
}

impl Live {
    /// An action still sending, or one whose answer was lost and waits for
    /// its exact retry: closing the pane would lose it.
    pub(super) fn holds_action(&self) -> bool {
        self.sending || self.retry.is_some()
    }

    pub(super) fn new(
        connection: Connection,
        visible: Rc<Cell<bool>>,
        cx: &mut Context<Pane>,
    ) -> Self {
        let inbox = Inbox::shared(&connection, cx);
        let subscription = cx.subscribe(&inbox, |pane, _, _: &Updated, cx| pane.inbox_updated(cx));
        let pane = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = pane.update(cx, |p, cx| p.inbox_updated(cx));
        });
        Self {
            connection,
            visible,
            hidden_change: HiddenChange::default(),
            selected: None,
            snapshot: None,
            stream_ok: false,
            reading: false,
            dirty: false,
            sending: false,
            retry: None,
            status: None,
            notice: None,
            read_at: None,
            older_loading: false,
            oldest: None,
            form: None,
            revise_edit_gen: 0,
            restored_revise_text: None,
            revise_prior_may_have_arrived: false,
            inbox,
            _events: subscription,
        }
    }
}

impl Pane {
    fn inbox_updated(&mut self, cx: &mut Context<Self>) {
        let inbox = self.live.inbox.read(cx);
        self.live.stream_ok = inbox.is_current();
        if self.live.stream_ok {
            self.refresh_live(cx);
        } else {
            self.live.status = inbox.error.clone();
            // A popover asked for before Core could be read draws only once
            // it can, maybe long after: it does not take the keys then.
            if self.live.status.is_some() {
                self.connect_keys.set(false);
            }
            if self.live.visible.get() {
                cx.notify();
            }
        }
    }

    /// Make the read asked for while the pane was hidden, now that it is
    /// drawn again; after this draw, as reading redraws it.
    pub(super) fn read_hidden_change(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.live.visible.get() && self.live.hidden_change.shown() {
            cx.defer_in(window, |pane, _, cx| pane.refresh_live(cx));
        }
    }

    /// The note at the right of the view's header: Preview over sample
    /// records, when the shown records were read while updates arrive, or
    /// when they were last read once updates stopped.
    pub(super) fn header_note(&self) -> Option<Div> {
        if self.preview.is_some() {
            return Some(ui::tag("Preview", ui::Tone::Quiet));
        }
        let at = rules::clock(self.live.read_at.as_deref()?);
        self.live.snapshot.as_ref()?;
        if self.live.stream_ok {
            return Some(ui::live_read_note(&at));
        }
        let (t, c) = (tokens(), colors());
        Some(
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(
                div()
                    .size(px(t.size.dot))
                    .rounded_full()
                    .border(px(t.size.hairline))
                    .border_color(c.muted),
            )
            .child(format!("Last read {at}")),
        )
    }

    /// The records shown with their counts: the preview's, or the
    /// service's last read.
    pub(super) fn summary(&self) -> Option<Arc<Summary>> {
        match &self.preview {
            Some(sample) => Some(Arc::new(Summary::with_counts(
                sample.overview.clone(),
                sample.counts(),
            ))),
            None => Some(self.live.snapshot.as_ref()?.summary.clone()),
        }
    }

    pub(in crate::desktop) fn pick_peer(&mut self, target: Selection, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.preview(false, cx);
        }
        self.pick(Some(target), cx);
    }

    /// The sidebar can open the question, never submit the change.
    pub(in crate::desktop) fn ask_disconnect(
        &mut self,
        peer: api::Generation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inbox = self.live.inbox.read(cx);
        // A new pane gets its first stream update after this draw. Check
        // the shared inbox directly without replacing a pending operation.
        // A previous history error can block submission, not this question.
        if self.live.sending
            || self.live.retry.is_some()
            || !inbox.is_current()
            || !inbox.summary.as_ref().is_some_and(|s| {
                s.overview
                    .connections
                    .iter()
                    .any(|p| p.connection == peer && p.state == "connected")
            })
        {
            return;
        }
        self.pick_peer(Selection::Peer(peer.clone()), cx);
        self.show_form(Form::Disconnect(peer.generation), window, cx);
    }

    /// Open the connect popover on the list, as the panel's "Connect a
    /// profile" asks.
    pub(in crate::desktop) fn open_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.preview(false, cx);
        }
        if self.live.selected.is_some() {
            self.cursor = self.live.selected.clone();
            self.pick(None, cx);
        }
        self.connect_failure = None;
        self.show_form(Form::Connect, window, cx);
    }

    /// Open the connect popover on the list with `peer_id` filled in, for a
    /// request or connection that ended and can only be asked again.
    pub(super) fn connect_again(
        &mut self,
        peer_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // As the pane's other Connect controls: a preview stays a preview.
        if self.live.selected.is_some() {
            self.cursor = self.live.selected.clone();
            self.pick(None, cx);
        }
        self.connect_failure = None;
        self.show_form(Form::Connect, window, cx);
        self.input
            .update(cx, |field, cx| field.set_value(peer_id, cx));
    }

    /// Close the connect popover, giving up a request whose reply was lost
    /// or that was refused; one still going stays.
    pub(super) fn close_connect(&mut self, cx: &mut Context<Self>) {
        if self.sending_request() {
            return;
        }
        if self
            .live
            .retry
            .as_ref()
            .is_some_and(|pending| matches!(pending.action, Change::Invite(..)))
        {
            self.live.retry = None;
        }
        self.connect_failure = None;
        self.close_gate();
        if self.connecting() {
            self.live.form = None;
        }
        cx.notify();
    }

    /// Whether a connection request is going now.
    pub(super) fn sending_request(&self) -> bool {
        self.live.sending
            && self
                .live
                .retry
                .as_ref()
                .is_some_and(|pending| matches!(pending.action, Change::Invite(..)))
    }

    pub(in crate::desktop) fn needs_review(&self, cx: &gpui::App) -> bool {
        self.live
            .inbox
            .read(cx)
            .summary
            .as_ref()
            .is_some_and(|s| s.attention())
    }

    fn refresh_live(&mut self, cx: &mut Context<Self>) {
        // The preview's selection is not the service's to resolve.
        if !self.live.stream_ok || self.preview.is_some() {
            return;
        }
        // Every history read starts here, a retry after one too.
        let visible = self.live.visible.get();
        if !self.live.hidden_change.read_now(visible) {
            return;
        }
        if self.live.reading {
            self.live.dirty = true;
            return;
        }
        let inbox = self.live.inbox.read(cx);
        let summary_read = inbox.summary_read;
        let Some(summary) = inbox.summary.clone() else {
            return;
        };
        let connection = self.live.connection.clone();
        let selected = self.live.selected.clone();
        self.live.reading = true;
        let expected = selected.clone();
        let oldest = self.live.oldest.clone();
        let read = crate::desktop::profile_reads::owned(cx, &self.live.connection, move || {
            Snapshot::read(&connection, summary, selected, oldest)
        });
        cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |pane, cx| {
                let live = &mut pane.live;
                live.reading = false;
                if live.selected == expected && live.stream_ok {
                    match result {
                        Ok(snapshot) => {
                            // A later edit can supersede our save before we ever read it.
                            // Judge the overview we actually used, not a newer one in the inbox.
                            if matches!(pane.renaming.as_ref().map(|r| &r.state),
                                Some(RenameState::Saved { after_read, .. }) if summary_read > *after_read)
                            {
                                pane.renaming = None;
                            }
                            let connected = |id: &str| {
                                snapshot.summary.overview.connections.iter().any(|p| {
                                    p.connection.generation == id && p.state == "connected"
                                })
                            };
                            let overview = &snapshot.summary.overview;
                            if matches!(&live.form, Some(Form::Disconnect(id)) if !connected(id))
                                || matches!(&live.form, Some(Form::Withdraw(id)) if !sent_and_waiting(overview, id))
                                || matches!(&live.form, Some(Form::Remove(selection)) if !removable(overview, selection))
                                || matches!(&live.form, Some(Form::Decline(m) | Form::Revise(m)) if !connected(&m.connection.generation))
                                // A share's confirmation goes once its share
                                // no longer offers that choice.
                                || matches!(&live.form, Some(Form::Share(share, asked)) if !snapshot.offers(share, *asked))
                                || matches!(&live.form, Some(Form::KeepSheet(share)) if !snapshot.keeps(share))
                            {
                                live.form = None;
                            }
                            // The Connect panel belongs to no selection.
                            if live.selected != snapshot.selection
                                && !matches!(live.form, Some(Form::Connect))
                            {
                                live.form = None;
                            }
                            if !live.sending && live.retry.as_ref().is_some_and(|pending| {
                                !matches!(pending.action, Change::Review(_, DecisionKind::Revise(_)))
                                    && summary_read > pending.after_read
                                    && !pending.action.still_pending(&snapshot)
                            }) {
                                // Its reply was lost. The note goes only once
                                // the thread shows the decision.
                                if let Some(pending) = live.retry.take()
                                    && let Change::Review(message, _) = &pending.action
                                    && snapshot
                                        .shown(message)
                                        .is_some_and(|m| m.state != "pending_review")
                                    && let Some((key, edit_gen)) = pending.dropped_note()
                                {
                                    let profile_id = &live.connection.identity().profile_id;
                                    drafts::clear_draft_if_gen(profile_id, &key, edit_gen, cx);
                                }
                            }
                            // Restore any uncertain persisted Revise for a message in the shown thread.
                            if live.retry.is_none()
                                && let Some(Selection::Peer(peer_gen)) = &snapshot.selection
                                && let Some(history) = &snapshot.history
                            {
                                let profile_id = &live.connection.identity().profile_id;
                                for item in &history.items {
                                    if &item.connection != peer_gen {
                                        continue;
                                    }
                                    let key = DraftKey::ConnectionRevise {
                                        generation: peer_gen.generation.clone(),
                                        message_id: item.message_id.clone(),
                                    };
                                    if let Some(record) = drafts::get(profile_id, &key)
                                        && let Some(outgoing) = record.outgoing
                                        && outgoing.was_uncertain
                                        && let OutgoingPayload::ConnectionRevise {
                                            peer_id,
                                            generation,
                                            message_id,
                                            note,
                                            note_edit_gen,
                                        } = outgoing.payload
                                        && peer_id == peer_gen.peer_id
                                        && generation == peer_gen.generation
                                        && message_id == item.message_id
                                    {
                                        live.retry = Some(PendingRetry {
                                            action: Change::Review(
                                                Box::new(item.clone()),
                                                DecisionKind::Revise(note),
                                            ),
                                            key: outgoing.request_id,
                                            error: Some(
                                                "May have been sent before the app closed.".into(),
                                            ),
                                            origin: Some(outgoing.origin),
                                            was_uncertain: true,
                                            replay_conflicted: outgoing.replay_conflicted,
                                            captured_edit_gen: note_edit_gen,
                                            after_read: 0,
                                        });
                                        break;
                                    }
                                }
                            }
                            // A request shown that is no longer listed.
                            if matches!(live.selected, Some(Selection::Request(_)))
                                && snapshot.selection.is_none()
                            {
                                live.notice = Some(Notice {
                                    text: "That request no longer exists.".into(),
                                    calm: true,
                                });
                            }
                            live.selected = snapshot.selection.clone();
                            let last = live.snapshot.as_ref();
                            rules::log_refusals(last.map(|last| &last.summary.overview), overview);
                            live.snapshot = Some(snapshot);
                            live.read_at = Some(chrono::Local::now().to_rfc3339());
                            live.status = None;
                        }
                        // The profile's line says it, and what was read stays.
                        Err(e) => live.status = (!e.home_is_away()).then(|| failure(e)),
                    }
                }
                if std::mem::take(&mut live.dirty) {
                    pane.refresh_live(cx);
                }
                // Hidden, the result is kept and drawn on show.
                if pane.live.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::desktop::views) fn share_ready_for_test(&self, share_id: &str) -> bool {
        self.live
            .snapshot
            .as_ref()
            .and_then(|s| s.shares.as_ref())
            .is_some_and(|page| page.items.iter().any(|item| item.share_id == share_id))
    }

    #[cfg(test)]
    pub(in crate::desktop::views) fn keep_share_as_document_for_test(
        &mut self,
        share_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(share) = self
            .live
            .snapshot
            .as_ref()
            .and_then(|s| s.shares.as_ref())
            .and_then(|page| page.items.iter().find(|item| item.share_id == share_id))
            .cloned()
        else {
            return false;
        };
        if !keepable(&share) {
            return false;
        }
        self.decide(Change::KeepAs(Box::new(share), None), window, cx);
        true
    }

    #[cfg(test)]
    pub(in crate::desktop::views) fn share_kept_document_id_for_test(
        &self,
        share_id: &str,
    ) -> Option<String> {
        if self.live.sending {
            return None;
        }
        let share = self
            .live
            .snapshot
            .as_ref()?
            .shares
            .as_ref()?
            .items
            .iter()
            .find(|item| item.share_id == share_id)?;
        match share.kept_as.as_ref()? {
            api::KeptAs::Document { document_id } => Some(document_id.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(in crate::desktop::views) fn open_kept_document_for_test(
        &mut self,
        share_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(link) = self
            .live
            .snapshot
            .as_ref()
            .and_then(|s| s.shares.as_ref())
            .and_then(|page| page.items.iter().find(|item| item.share_id == share_id))
            .and_then(kept_link)
        else {
            return false;
        };
        cx.emit(OpenKept(link));
        true
    }

    pub(super) fn pick(&mut self, target: Option<Selection>, cx: &mut Context<Self>) {
        // Leaving a name field saves it; one that was not saved closes.
        if matches!(
            self.renaming.as_ref().map(|r| &r.state),
            Some(RenameState::Failed(_))
        ) {
            self.renaming = None;
        }
        self.commit_rename(cx);
        // A request to accept starts with no name.
        if target.is_some() {
            self.name_input.update(cx, |field, cx| field.clear(cx));
        }
        self.live.oldest = None;
        self.live.selected = target;
        self.live.form = None;
        self.copied = None;
        self.menu = Menu::None;
        self.scroll_on_open.set(true);
        self.scroll_waits.set(0);
        self.refresh_live(cx);
        cx.notify();
    }

    pub(super) fn change(&mut self, action: Change, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.change_preview(action, cx);
            return;
        }
        if !action.belongs_to(self.live.selected.as_ref())
            || self.live.sending
            || self.live.retry.is_some()
            || self.live.status.is_some()
            || !self.live.stream_ok
        {
            return;
        }
        self.live.notice = None;
        self.connect_failure = None;
        let (origin, captured_edit_gen) = match &action {
            Change::Review(_, DecisionKind::Revise(_)) => (
                Some(Origin::from_identity(self.live.connection.identity())),
                Some(self.live.revise_edit_gen),
            ),
            Change::Review(message, _) => {
                let profile_id = &self.live.connection.identity().profile_id;
                let note = drafts::get(profile_id, &revise_key(message))
                    .filter(|record| record.outgoing.is_none());
                (None, note.map(|record| record.edit_gen))
            }
            _ => (None, None),
        };
        self.live.retry = Some(PendingRetry::new(
            action,
            request_key(),
            origin,
            captured_edit_gen,
        ));
        self.send_live(cx);
    }

    /// Persist edits ONLY while live `Form::Revise` is open; never persists
    /// `Form::Connect`, preview, `name_input`, or any other input.
    pub(super) fn persist_revise_draft(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            return;
        }
        let Some(Form::Revise(message)) = &self.live.form else {
            return;
        };
        if self.live.restored_revise_text.as_deref() == Some(value) {
            self.live.restored_revise_text = None;
            return;
        }
        self.live.restored_revise_text = None;
        let profile_id = self.live.connection.identity().profile_id.clone();
        let key = DraftKey::ConnectionRevise {
            generation: message.connection.generation.clone(),
            message_id: message.message_id.clone(),
        };
        if value.trim().is_empty() {
            if let Some(new_gen) =
                drafts::clear_draft_if_gen(&profile_id, &key, self.live.revise_edit_gen, cx)
            {
                self.live.revise_edit_gen = new_gen;
                self.live.revise_prior_may_have_arrived = false;
            }
            return;
        }
        let draft = DraftData::ConnectionRevise {
            peer_id: message.connection.peer_id.clone(),
            generation: message.connection.generation.clone(),
            message_id: message.message_id.clone(),
            note: value.to_owned(),
        };
        self.live.revise_edit_gen = drafts::save_draft(&profile_id, &key, Some(draft), cx);
    }

    /// Why an uncertain `Form::Revise` retry cannot be replayed verbatim.
    fn revise_replay_block(&self, pending: &PendingRetry) -> Option<String> {
        let Change::Review(message, DecisionKind::Revise(_)) = &pending.action else {
            return None;
        };
        if pending.replay_conflicted {
            return Some(
                "May have been sent; Agent Interface Core reported a conflict on this request ID. Check this connection's history and keep or edit your draft."
                    .into(),
            );
        }
        match drafts::check_replay_parts(
            &pending.key,
            pending.origin.as_ref(),
            Some(self.live.connection.identity()),
            drafts::now_ms(),
        ) {
            ReplayCheck::Allowed => {
                // Check latest snapshot connection & message state rather than
                // the stale cloned message captured before refresh/restart.
                let latest_eligible = self.live.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.connected(&message.connection)
                        && snapshot.history.as_ref().is_some_and(|history| {
                            history.items.iter().any(|item| {
                                item.connection == message.connection
                                    && item.message_id == message.message_id
                                    && item.direction == Direction::Outgoing
                                    && item.state == "pending_review"
                            })
                        })
                });
                if !latest_eligible {
                    Some(
                        "May have been sent. Check this connection's history; your draft is kept."
                            .into(),
                    )
                } else {
                    None
                }
            }
            ReplayCheck::Expired { sent_at } => {
                let around = sent_at.map(|at| format!(" around {at}")).unwrap_or_default();
                Some(format!(
                    "May have been sent{around}. More than 7 days have passed — check this connection's history; your draft is kept."
                ))
            }
            ReplayCheck::OriginMismatch => Some(
                "May have been sent on a different installation or profile lifecycle. Check this connection's history; your draft is kept."
                    .into(),
            ),
        }
    }

    /// Apply `action` to the preview's records, as the service would.
    fn change_preview(&mut self, action: Change, cx: &mut Context<Self>) {
        let Some(sample) = &mut self.preview else {
            return;
        };
        if !action.belongs_to(self.live.selected.as_ref()) {
            return;
        }
        match action {
            Change::Invite(id, name) => {
                sample.invite(&id, name);
                self.focus_new = Some(id);
                self.needs_you = false;
                self.filter.update(cx, |field, cx| field.clear(cx));
            }
            Change::Answer(request, accept, name) => {
                if !accept {
                    self.live.notice = Some(declined(&sample.overview, &request));
                }
                sample.answer(&request, accept, name);
                if !accept && self.live.selected == Some(Selection::Request(request)) {
                    self.live.selected = None;
                }
            }
            Change::Withdraw(request) => {
                self.live.notice = Some(withdrawn(&sample.overview, &request));
                sample.withdraw(&request);
                if self.live.selected == Some(Selection::Request(request)) {
                    self.live.selected = None;
                }
            }
            Change::Remove(selection) => {
                self.live.notice = Some(removed(&sample.overview, &selection));
                sample.remove(&selection);
                if self.live.selected.as_ref() == Some(&selection) {
                    self.live.selected = None;
                }
            }
            Change::Gates(generation, changes) => {
                for (direction, policy, _) in changes {
                    sample.set_gate(&generation, direction, policy);
                }
            }
            Change::Review(m, decision) => sample.review(
                &m.message_id,
                match decision {
                    DecisionKind::Pass => model::Decision::Pass,
                    DecisionKind::Decline => model::Decision::Decline,
                    DecisionKind::Revise(note) => model::Decision::Revise(note),
                },
            ),
            Change::Disconnect(generation) => sample.disconnect(&generation),
            // The preview holds no shares.
            Change::Share(..) | Change::KeepAs(..) => {}
        }
        self.live.form = None;
        self.live.selected = resolve(&sample.overview, self.live.selected.take());
        cx.notify();
    }

    /// Give up on a change whose reply was lost, freeing the pane's actions.
    /// For a `Revise` note, clears the unresolved send while marking the
    /// retained draft with `prior_may_have_arrived` across restart and edits.
    pub(super) fn dismiss_retry(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.live.retry.take()
            && let Change::Review(message, DecisionKind::Revise(_)) = &pending.action
        {
            let profile_id = self.live.connection.identity().profile_id.clone();
            let key = DraftKey::ConnectionRevise {
                generation: message.connection.generation.clone(),
                message_id: message.message_id.clone(),
            };
            drafts::clear_outgoing_keeping_warning(
                &profile_id,
                &key,
                Some(&pending.key),
                std::slice::from_ref(&key),
                cx,
            );
            if matches!(&self.live.form, Some(Form::Revise(open)) if open.message_id == message.message_id)
            {
                self.live.revise_prior_may_have_arrived = true;
            }
        }
        cx.notify();
    }

    /// Whether `message` has an uncertain `Revise` whose exact replay is
    /// blocked (expired >7d, origin mismatch, or conflicted) so `lost_bar`
    /// points the person to connection history while keeping the draft.
    pub(super) fn lost_revise_needs_history(&self, message: &str) -> bool {
        self.live.retry.as_ref().is_some_and(|pending| {
            matches!(&pending.action, Change::Review(m, DecisionKind::Revise(_)) if m.message_id == message)
                && self.revise_replay_block(pending).is_some()
        })
    }

    /// Refresh the selected connection's history so the person can check
    /// whether an expired or blocked `Revise` arrived.
    pub(super) fn check_revise_history(&mut self, cx: &mut Context<Self>) {
        self.refresh_live(cx);
    }

    /// A decision on `message` whose reply was lost: why, and whether it can
    /// be sent again now.
    /// `message` is a message's or a share's ID.
    pub(super) fn lost_decision(&self, message: &str) -> Option<(String, bool)> {
        let pending = self.live.retry.as_ref()?;
        let id = match &pending.action {
            Change::Review(m, _) => &m.message_id,
            Change::Share(share, _) | Change::KeepAs(share, _) => &share.share_id,
            _ => return None,
        };
        if id != message {
            return None;
        }
        if let Some(blocked) = self.revise_replay_block(pending) {
            return Some((blocked, false));
        }
        let error = pending.error.clone()?;
        Some((error, self.can_send_again()))
    }

    /// Whether a change whose reply was lost can go again now. It holds back
    /// every other change, but not itself.
    pub(super) fn can_send_again(&self) -> bool {
        self.live.stream_ok && !self.live.sending
    }

    pub(super) fn send_live(&mut self, cx: &mut Context<Self>) {
        if self.live.sending || !self.live.stream_ok {
            return;
        }
        if let Some(blocked) = self
            .live
            .retry
            .as_ref()
            .and_then(|pending| self.revise_replay_block(pending))
        {
            if let Some(pending) = &mut self.live.retry {
                pending.error = Some(blocked);
            }
            cx.notify();
            return;
        }
        let Some((change, key, origin, was_uncertain, captured_edit_gen)) =
            self.live.retry.as_ref().map(|pending| {
                (
                    pending.action.clone(),
                    pending.key.clone(),
                    pending.origin.clone(),
                    pending.was_uncertain,
                    pending.captured_edit_gen,
                )
            })
        else {
            return;
        };
        if self.preview.is_some() || !change.belongs_to(self.live.selected.as_ref()) {
            return;
        }
        let description = change.description(
            self.live
                .snapshot
                .as_ref()
                .map(|snapshot| &snapshot.summary.overview),
        );
        let invite = match &change {
            Change::Invite(id, _) => Some(id.clone()),
            _ => None,
        };
        // A decline, a withdraw or a removal, from the list or its page,
        // says so once it is done.
        let closed = match &change {
            Change::Answer(request, false, _) => self
                .overview()
                .map(|o| (Selection::Request(request.clone()), declined(o, request))),
            Change::Withdraw(request) => self
                .overview()
                .map(|o| (Selection::Request(request.clone()), withdrawn(o, request))),
            Change::Remove(selection) => self
                .overview()
                .map(|o| (selection.clone(), removed(o, selection))),
            _ => None,
        };
        let revise_ctx = match &change {
            Change::Review(message, DecisionKind::Revise(note)) => {
                let identity = self.live.connection.identity();
                let profile_id = identity.profile_id.clone();
                let draft_key = DraftKey::ConnectionRevise {
                    generation: message.connection.generation.clone(),
                    message_id: message.message_id.clone(),
                };
                let outgoing_payload = OutgoingPayload::ConnectionRevise {
                    peer_id: message.connection.peer_id.clone(),
                    generation: message.connection.generation.clone(),
                    message_id: message.message_id.clone(),
                    note: note.clone(),
                    note_edit_gen: captured_edit_gen,
                };
                let outgoing = Outgoing {
                    request_id: key.clone(),
                    origin: origin.unwrap_or_else(|| Origin::from_identity(identity)),
                    was_uncertain,
                    replay_conflicted: false,
                    refused_reason: None,
                    payload: outgoing_payload.clone(),
                };
                let restore_draft = DraftData::ConnectionRevise {
                    peer_id: message.connection.peer_id.clone(),
                    generation: message.connection.generation.clone(),
                    message_id: message.message_id.clone(),
                    note: note.clone(),
                };
                if let Err(why) = drafts::mark_outgoing(&profile_id, &draft_key, outgoing) {
                    if was_uncertain {
                        if let Some(pending) = &mut self.live.retry {
                            pending.error = Some(why.into());
                        }
                    } else {
                        self.live.retry = None;
                    }
                    self.live.notice = Some(Notice::refused(why.into()));
                    cx.notify();
                    return;
                }
                Some((
                    profile_id,
                    draft_key,
                    outgoing_payload,
                    restore_draft,
                    captured_edit_gen,
                ))
            }
            _ => None,
        };
        let is_revise = revise_ctx.is_some();
        // A note saved for the author goes once its message is decided
        // another way, unless it was edited since.
        let dropped_note = self
            .live
            .retry
            .as_ref()
            .and_then(PendingRetry::dropped_note);
        let note_profile = self.live.connection.identity().profile_id.clone();
        self.live.sending = true;
        // The connect popover stays open to show the request going.
        if invite.is_none() {
            self.live.form = None;
        }
        let service = self.live.connection.clone();
        let operation = cx.background_executor().spawn(async move {
            if let Some((profile_id, draft_key, outgoing_payload, restore_draft, _)) = &revise_ctx
                && drafts::persist_before_send(profile_id, draft_key, &key, outgoing_payload)
                    .is_err()
            {
                let _ = drafts::settle_refused_on_worker(
                    profile_id,
                    draft_key,
                    &key,
                    Some(restore_draft.clone()),
                    None,
                );
                return Err(api::ReviewError::Other(AddError::Refused(
                    drafts::not_saved(was_uncertain).into(),
                )));
            }
            let result = change.send(&service, &key);
            if let Some((profile_id, draft_key, _, restore_draft, edit_gen)) = &revise_ctx {
                match &result {
                    Ok(()) => {
                        let clear_gens: Vec<(DraftKey, u64)> = edit_gen
                            .map(|g| (draft_key.clone(), g))
                            .into_iter()
                            .collect();
                        drafts::settle_accepted_on_worker(profile_id, draft_key, &key, &clear_gens);
                    }
                    Err(api::ReviewError::RequestConflict(_)) if was_uncertain => {
                        drafts::settle_conflict_after_uncertain_on_worker(
                            profile_id, draft_key, &key,
                        );
                    }
                    Err(api::ReviewError::Other(AddError::Connection(
                        Error::Invalid | Error::Unavailable | Error::Refused(500..=599),
                    ))) => {
                        drafts::settle_uncertain_on_worker(profile_id, draft_key, &key);
                    }
                    Err(_) if was_uncertain => {
                        drafts::settle_uncertain_on_worker(profile_id, draft_key, &key);
                    }
                    Err(_) => {
                        let _ = drafts::settle_refused_on_worker(
                            profile_id,
                            draft_key,
                            &key,
                            Some(restore_draft.clone()),
                            None,
                        );
                    }
                }
            }
            result
        });
        cx.spawn(async move |this, cx| {
            let result = operation.await;
            if result.is_ok()
                && let Some((key, edit_gen)) = dropped_note
            {
                cx.update(|cx| drafts::clear_draft_if_gen(&note_profile, &key, edit_gen, cx));
            }
            let _ = this.update(cx, |pane, cx| {
                pane.live.sending = false;
                match result {
                    Ok(()) => {
                        pane.live.retry = None;
                        pane.live.status = None;
                        if let Some(id) = invite {
                            // Sent: the popover closes, and the new row
                            // takes the keyboard once it is listed. One
                            // held for a Pro sign-in says so in it instead.
                            if !pane.resumed(&id, Ok(()), cx) {
                                pane.live.form = None;
                            }
                            pane.focus_new = Some(id);
                            pane.needs_you = false;
                            pane.filter.update(cx, |field, cx| field.clear(cx));
                        }
                        if let Some((selection, notice)) = closed {
                            pane.live.notice = Some(notice);
                            if pane.live.selected == Some(selection) {
                                pane.pick(None, cx);
                            }
                        }
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    Err(api::ReviewError::RequestConflict(reason)) if is_revise && was_uncertain => {
                        if let Some(pending) = &mut pane.live.retry {
                            pending.was_uncertain = true;
                            pending.replay_conflicted = true;
                            pending.error = Some(if reason.is_empty() {
                                format!(
                                    "May have been sent ({description}: request ID conflict). Check history before retrying."
                                )
                            } else {
                                format!("May have been sent ({description}: {reason})")
                            });
                        }
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    Err(api::ReviewError::RequestConflict(reason)) => {
                        pane.live.retry = None;
                        let reason = if reason.is_empty() {
                            "Request ID conflict.".to_owned()
                        } else {
                            reason
                        };
                        pane.live.notice =
                            Some(Notice::refused(format!("{description}: {reason}")));
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    // The service said why it refused; nothing was changed.
                    // A request says so in its popover. A refused retry after
                    // prior uncertainty never clears the uncertain Revise record.
                    Err(api::ReviewError::Other(AddError::Refused(reason)))
                        if is_revise && was_uncertain =>
                    {
                        if let Some(pending) = &mut pane.live.retry {
                            pending.was_uncertain = true;
                            pending.error = Some(format!(
                                "May have been sent ({description}: {reason})"
                            ));
                        }
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    Err(api::ReviewError::Other(AddError::Refused(reason))) => {
                        pane.live.retry = None;
                        if let Some(id) = &invite {
                            pane.resumed(id, Err(None), cx);
                            pane.connect_failure = Some(reason);
                        } else {
                            pane.live.notice =
                                Some(Notice::refused(format!("{description}: {reason}")));
                        }
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    // A request is held, and the popover offers Pro.
                    Err(api::ReviewError::Other(AddError::NeedsPro(feature))) => {
                        pane.live.retry = None;
                        match &invite {
                            Some(id) => {
                                let still = feature.needs_pro().to_owned();
                                if !pane.resumed(id, Err(Some(still)), cx) {
                                    pane.refused_for_pro(id, cx);
                                }
                            }
                            None => {
                                pane.live.notice = Some(Notice::refused(format!(
                                    "{description}: {}",
                                    feature.needs_pro()
                                )))
                            }
                        }
                        pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                    }
                    Err(api::ReviewError::Other(AddError::Connection(error))) => {
                        if let Some(id) = &invite {
                            pane.resumed(id, Err(None), cx);
                        }
                        // A lost reply may already have committed. Retry the same bytes and key.
                        if matches!(
                            error,
                            Error::Invalid | Error::Unavailable | Error::Refused(500..=599)
                        ) || (was_uncertain && (is_revise || error.home_refusal().is_some()))
                        {
                            let after_read = pane.live.inbox.read(cx).read_started;
                            if let Some(pending) = &mut pane.live.retry {
                                pending.was_uncertain = true;
                                pending.after_read = after_read;
                                // Here the home's refusal is always of a repeat.
                                let said = error
                                    .home_repeated()
                                    .map_or_else(|| failure(error), str::to_owned);
                                pending.error = Some(if invite.is_some() {
                                    said
                                } else if is_revise {
                                    format!("May have been sent ({description}: {said})")
                                } else {
                                    format!("{description}: {said}")
                                });
                            }
                            pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                        } else {
                            pane.live.retry = None;
                            match (invite, error) {
                                // The service has no invitation route yet.
                                (Some(_), Error::Refused(404)) => {
                                    pane.connect_failure = Some(
                                        "This Agent Interface Core can\u{2019}t send connection requests yet.".into(),
                                    );
                                }
                                (Some(_), error) => pane.connect_failure = Some(failure(error)),
                                (None, error) => {
                                    pane.live.notice = Some(Notice::refused(format!(
                                        "{description}: {}",
                                        failure(error)
                                    )))
                                }
                            }
                            pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                        }
                    }
                }
                // Kept while hidden and drawn on show.
                if pane.live.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Once the connect popover has closed, put focus back on ＋, which
    /// opened it, so the keyboard does not lose its place.
    pub(super) fn connecting(&self) -> bool {
        matches!(self.live.form, Some(Form::Connect))
    }

    pub(super) fn focus_after_connect(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.live.form, Some(Form::Connect)) {
            self.keep_focus(&self.survivor(), window, cx);
        }
    }

    /// The name typed for a profile asked to connect, if any.
    pub(super) fn typed_name(&self, cx: &gpui::App) -> Option<String> {
        let name = self.name_input.read(cx).value().trim();
        (!name.is_empty()).then(|| name.to_owned())
    }

    /// The records shown: the preview's, or the service's last snapshot.
    pub(super) fn overview(&self) -> Option<&api::Overview> {
        match &self.preview {
            Some(sample) => Some(&sample.overview),
            None => Some(&self.live.snapshot.as_ref()?.summary.overview),
        }
    }

    /// This profile's connection ID, from the records shown.
    fn local_id(&self) -> Option<String> {
        Some(self.overview()?.local_id.clone())
    }

    /// Send a decision whose control goes away once it is made, first moving
    /// keyboard focus somewhere that stays: the thread for a message, else
    /// Connect a profile on the list or the pane on a page.
    pub(super) fn decide(&mut self, action: Change, window: &mut Window, cx: &mut Context<Self>) {
        let stays = match &action {
            Change::Review(..) | Change::Share(..) | Change::KeepAs(..) => {
                self.thread_focus.clone()
            }
            _ => self.survivor(),
        };
        self.keep_focus(&stays, window, cx);
        self.change(action, cx);
    }

    pub(super) fn submit_live_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().trim().to_owned();
        if value.is_empty() {
            return;
        }
        match &self.live.form {
            // Only an ID Agent Interface Core would take is sent.
            // A profile already asked or connected is shown, not asked again.
            Some(Form::Connect) => {
                if let Some(local) = self.local_id()
                    && let rules::IdCheck::Valid { id, .. } = rules::check_id(&value, &local)
                {
                    match self.overview().and_then(|o| existing(o, &id)) {
                        Some(found) => self.open_row(found, window, cx),
                        // On Free, Enter is the popover's one button.
                        None if self.held(cx).is_some() => {}
                        None if crate::desktop::pro::without(cx).is_some_and(|(phase, _)| {
                            phase == crate::desktop::pro::Phase::Free
                        }) =>
                        {
                            self.claim(id, cx)
                        }
                        None if crate::desktop::pro::without(cx).is_some() => {}
                        None => self.change(Change::Invite(id, self.typed_name(cx)), cx),
                    }
                }
            }
            Some(Form::Revise(m)) => {
                let m = m.clone();
                self.decide(
                    Change::Review(Box::new(m), DecisionKind::Revise(value)),
                    window,
                    cx,
                )
            }
            _ => {}
        }
    }
}

/// What already stands between this profile and `peer_id`: a request either
/// way that waits for its answer, or a connection. Agent Interface Core refuses a
/// new request to such a profile.
pub(super) fn existing(overview: &api::Overview, peer_id: &str) -> Option<Selection> {
    overview
        .connections
        .iter()
        .find(|p| p.connection.peer_id == peer_id && p.state == "connected")
        .map(|p| Selection::Peer(p.connection.clone()))
        .or_else(|| {
            overview
                .invitations
                .iter()
                .find(|r| r.peer_id == peer_id && r.state == "pending")
                .map(|r| Selection::Request(r.request_id.clone()))
        })
}

/// A change's repeat key: Agent Interface Core takes only a UUIDv7 in 32 hex digits
/// and refuses any other request ID before routing it.
fn request_key() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// The calm notice a declined request leaves, naming who asked.
fn declined(overview: &api::Overview, request: &str) -> Notice {
    let name = overview
        .invitations
        .iter()
        .find(|r| r.request_id == request)
        .map_or_else(
            || "that profile".to_owned(),
            |r| known_as(r.name(), &r.peer_id),
        );
    Notice {
        text: format!("You declined the request from {name}."),
        calm: true,
    }
}

/// The calm notice a withdrawn request leaves, naming who it was to.
fn withdrawn(overview: &api::Overview, request: &str) -> Notice {
    let name = overview
        .invitations
        .iter()
        .find(|r| r.request_id == request)
        .map_or_else(
            || "that profile".to_owned(),
            |r| known_as(r.name(), &r.peer_id),
        );
    Notice {
        text: format!("Request to {name} withdrawn."),
        calm: true,
    }
}

/// The calm notice a removal leaves, naming what went.
fn removed(overview: &api::Overview, selection: &Selection) -> Notice {
    let name = match selection {
        Selection::Request(id) => overview
            .invitations
            .iter()
            .find(|r| &r.request_id == id)
            .map(|r| known_as(r.name(), &r.peer_id)),
        Selection::Peer(g) => overview
            .connections
            .iter()
            .find(|p| &p.connection == g)
            .map(|p| known_as(p.name(), &p.connection.peer_id)),
    };
    Notice {
        text: format!(
            "{} removed from the list.",
            name.as_deref().unwrap_or("That profile")
        ),
        calm: true,
    }
}

/// Whether `selection` is listed in a state the owner can remove: a request
/// that ended unanswered or answered no, or a connection that ended.
pub(super) fn removable(overview: &api::Overview, selection: &Selection) -> bool {
    match selection {
        Selection::Request(id) => overview.invitations.iter().any(|r| {
            &r.request_id == id && matches!(r.state.as_str(), "declined" | "expired" | "withdrawn")
        }),
        Selection::Peer(g) => overview
            .connections
            .iter()
            .any(|p| &p.connection == g && p.state == "disconnected"),
    }
}

/// Whether the request with this ID is one this profile sent that still
/// waits for its answer, so it can be withdrawn.
fn sent_and_waiting(overview: &api::Overview, request: &str) -> bool {
    overview.invitations.iter().any(|r| {
        r.request_id == request && r.direction == Direction::Outgoing && r.state == "pending"
    })
}

/// A connection's state in a word: Stopped once this profile disconnected,
/// Ended when the service explains why, Disconnected otherwise.
fn link_status(peer: &api::Peer) -> String {
    match peer.state.as_str() {
        "revocation_pending" => "Stopped".into(),
        "disconnected" if peer.disconnect_reason.is_some() => "Ended".into(),
        "disconnected" => "Disconnected".into(),
        state => rules::sentence(&state.replace('_', " ")),
    }
}

/// Whether the connection ended because Agent Interface Core no longer knew it,
/// so only a new connection request connects again.
pub(super) fn relay_forgot(peer: &api::Peer) -> bool {
    peer.state == "disconnected"
        && peer
            .disconnect_reason
            .as_ref()
            .is_some_and(|reason| reason.code == api::DisconnectCode::RelayForgot)
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::*;

    #[test]
    fn retry_reconciliation_clears_committed_answer_and_disconnect() {
        let generation = api::Generation {
            peer_id: "peer_a".into(),
            generation: "gen_1".into(),
        };
        let accepted = Snapshot {
            summary: Arc::new(Summary::from_overview(api::Overview {
                local_id: "peer_local".into(),
                pending_reviews: 0,
                pending_share_reviews: 0,
                invitations: vec![api::Invitation {
                    request_id: "req_1".into(),
                    direction: Direction::Incoming,
                    peer_id: "peer_a".into(),
                    display_name: None,
                    expires_at: "2026-11-23T00:00:00Z".into(),
                    state: "accepted".into(),
                    ended: None,
                    generation: Some("gen_1".into()),
                    requested_at: None,
                    answered_at: None,
                    delivery: None,
                    local_name: None,
                }],
                connections: vec![api::Peer {
                    connection: generation.clone(),
                    display_name: None,
                    state: "disconnected".into(),
                    gates: api::Gates {
                        incoming: Policy::Review,
                        outgoing: Policy::Unknown,
                    },
                    revocation_failure: None,
                    disconnect_reason: None,
                    last_message_at: None,
                    ended_at: None,
                    ended_by: None,
                    local_name: None,
                }],
                relay: None,
            })),
            selection: Some(Selection::Peer(generation)),
            history: None,
            shares: None,
        };
        assert!(!Change::Answer("req_1".into(), true, None).still_pending(&accepted));
        assert!(!Change::Disconnect("gen_1".into()).still_pending(&accepted));
    }

    /// A share pushed off the newest page may still be there, so a change to
    /// it whose reply was lost keeps its retry.
    #[test]
    fn a_share_off_the_newest_page_keeps_its_retry() {
        let mut page: api::SharePage = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/peers/fixtures/peer-shares.json"
        ))
        .unwrap();
        let mut share = page.items.pop().unwrap();
        share.kept_as = None;
        let mut snapshot = Snapshot {
            summary: Arc::new(Summary::from_overview(api::Overview {
                local_id: "peer_local".into(),
                pending_reviews: 0,
                pending_share_reviews: 0,
                invitations: Vec::new(),
                connections: Vec::new(),
                relay: None,
            })),
            selection: Some(Selection::Peer(share.connection.clone())),
            history: None,
            shares: Some(page),
        };
        let changes = [
            Change::Share(Box::new(share.clone()), ShareAction::Delete),
            Change::KeepAs(Box::new(share), None),
        ];
        for (older, pending) in [(Some("cursor".to_owned()), true), (None, false)] {
            snapshot.shares.as_mut().unwrap().older = older;
            for change in &changes {
                assert_eq!(change.still_pending(&snapshot), pending);
            }
        }
    }

    mod view_tests {
        use super::*;
        use crate::desktop::views::test_core::{BoundViewHarness, FakeCore, FakeReply, wait_until};
        use agent_interface_model::{View, ViewKind};
        use serde_json::{Value, json};

        // `debug_bounds` is recorded only with debug assertions.
        #[cfg(debug_assertions)]
        mod connect_retry;

        const GEN_ID: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";
        const PEER_ID: &str = "v1:4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b";

        fn peer_overview() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-overview.json"
            ))
            .expect("peer-overview fixture")
        }

        fn peer_history() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-history.json"
            ))
            .expect("peer-history fixture")
        }

        fn peer_reviews() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-reviews.json"
            ))
            .expect("peer-reviews fixture")
        }

        fn peer_shares() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-shares.json"
            ))
            .expect("peer-shares fixture")
        }

        fn peer_actions() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-actions.json"
            ))
            .expect("peer-actions fixture")
        }

        fn peer_share_keep_as() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-share-keep-as.json"
            ))
            .expect("peer-share-keep-as fixture")
        }

        fn peer_disconnect_fixture() -> Value {
            serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/peers/fixtures/peer-disconnect.json"
            ))
            .expect("peer-disconnect fixture")
        }

        fn peer_generation() -> api::Generation {
            api::Generation {
                peer_id: PEER_ID.into(),
                generation: GEN_ID.into(),
            }
        }

        fn open_connections(
            label: &str,
            setup: impl FnOnce(&FakeCore),
            cx: &mut gpui::TestAppContext,
        ) -> BoundViewHarness {
            let mut harness = BoundViewHarness::open(
                label,
                View::of(ViewKind::Connections),
                move |core| {
                    core.enable_peer_stream();
                    core.route(
                        "GET",
                        "/api/peer-connections",
                        FakeReply::ok(peer_overview()),
                    );
                    core.route(
                        "GET",
                        "/api/peer-connections/reviews",
                        FakeReply::ok(peer_reviews()),
                    );
                    core.route(
                        "GET",
                        &format!("/api/peer-connections/{GEN_ID}/history"),
                        FakeReply::ok(peer_history()),
                    );
                    core.route(
                        "GET",
                        &format!("/api/peer-connections/{GEN_ID}/shares"),
                        FakeReply::ok(peer_shares()),
                    );
                    setup(core);
                },
                cx,
            );
            harness.wait_until(|pane, cx| {
                pane.connections
                    .as_ref()
                    .is_some_and(|c| c.read(cx).live.snapshot.is_some())
            });
            harness.draw();
            harness
        }

        fn select_example_peer(harness: &mut BoundViewHarness) {
            let target = Selection::Peer(peer_generation());
            harness.update(|pane, _, cx| pane.pick_peer(target.clone(), cx));
            harness.wait_until(|pane, cx| {
                pane.connections.as_ref().is_some_and(|c| {
                    let c = c.read(cx);
                    !c.live.reading
                        && c.live.snapshot.as_ref().is_some_and(|s| {
                            s.selection == Some(Selection::Peer(peer_generation()))
                                && s.history.is_some()
                        })
                })
            });
            harness.draw();
        }

        #[gpui::test]
        fn connect_popover_submits_valid_peer_invitation(cx: &mut gpui::TestAppContext) {
            let actions = peer_actions();
            let invite_reply = actions["invite"]["response"].clone();
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let mut harness = open_connections(
                "conn-invite-ok",
                move |core| {
                    core.route(
                        "POST",
                        "/api/peer-connections/requests",
                        FakeReply::ok(invite_reply),
                    );
                },
                cx,
            );

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    p.submit_live_form(window, cx);
                });
            });
            let req = harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            assert_eq!(req.json(), json!({ "peer_id": target_id }));
            assert!(req.header("x-agent-interface-request-id").is_some());
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.live.form.is_none() && c.live.notice.is_none()
            });
            harness.draw();
            harness.finish();
        }

        /// Whether the connect popover's ID field has the keys once the
        /// list first draws, after the panel asked for it before the first
        /// read and the keys went `elsewhere` meanwhile or fell back to the
        /// pane, as the window does when the field is not drawn.
        fn connect_field_has_keys(
            label: &str,
            elsewhere: bool,
            cx: &mut gpui::TestAppContext,
        ) -> bool {
            let other = std::rc::Rc::new(std::cell::RefCell::new(None));
            let kept = other.clone();
            let mut harness = BoundViewHarness::open_configured(
                label,
                View::of(ViewKind::Connections),
                |core| {
                    core.enable_peer_stream();
                    core.route(
                        "GET",
                        "/api/peer-connections",
                        FakeReply::ok(peer_overview()),
                    );
                    core.route(
                        "GET",
                        "/api/peer-connections/reviews",
                        FakeReply::ok(peer_reviews()),
                    );
                },
                move |pane, window, cx| {
                    pane.open_connect(window, cx);
                    let focus = if elsewhere {
                        kept.borrow_mut().insert(cx.focus_handle()).clone()
                    } else {
                        let connections = pane.connections.as_ref().unwrap().read(cx);
                        connections.root_focus.clone()
                    };
                    window.focus(&focus, cx);
                },
                cx,
            );
            harness.wait_until(|pane, cx| {
                pane.connections
                    .as_ref()
                    .is_some_and(|c| c.read(cx).live.snapshot.is_some())
            });
            harness.draw();
            let focused = harness.update(|pane, window, cx| {
                let conn = pane.connections.as_ref().unwrap().read(cx);
                assert!(conn.connecting());
                conn.input.read(cx).focus.is_focused(window)
            });
            harness.finish();
            drop(other);
            focused
        }

        #[gpui::test]
        fn connect_popover_opened_before_the_first_read_takes_the_keys(
            cx: &mut gpui::TestAppContext,
        ) {
            assert!(connect_field_has_keys("conn-connect-keys", false, cx));
        }

        #[gpui::test]
        fn connect_popover_leaves_keys_that_went_elsewhere_before_it_drew(
            cx: &mut gpui::TestAppContext,
        ) {
            assert!(!connect_field_has_keys(
                "conn-connect-keys-elsewhere",
                true,
                cx
            ));
        }

        #[gpui::test]
        fn connect_popover_sends_the_name_typed_for_the_list(cx: &mut gpui::TestAppContext) {
            let reply = peer_actions()["invite"]["response"].clone();
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let mut harness = open_connections(
                "conn-invite-named",
                move |core| {
                    core.route(
                        "POST",
                        "/api/peer-connections/requests",
                        FakeReply::ok(reply),
                    );
                },
                cx,
            );
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    p.name_input
                        .update(cx, |f, cx| f.set_value(" Cool team ", cx));
                    p.submit_live_form(window, cx);
                });
            });
            let req = harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            assert_eq!(
                req.json(),
                json!({ "peer_id": target_id, "local_name": "Cool team" })
            );
            harness
                .wait_until(|pane, cx| !pane.connections.as_ref().unwrap().read(cx).live.sending);
            harness.finish();
        }

        #[gpui::test]
        fn a_request_refused_for_want_of_pro_is_held_and_goes_once_signed_in(
            cx: &mut gpui::TestAppContext,
        ) {
            use crate::desktop::{pro, tests::write_test_script};
            const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
            const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path().display();
            // Free until the browser sign-in completes on its first poll.
            let script = format!(
                "#!/bin/sh\ncase \"$2 $3\" in\n\
                 \x20 'status --json') if [ -f '{d}/done' ]; then printf '%s\\n' '{TRIAL}'; else printf '%s\\n' '{FREE}'; fi ;;\n\
                 \x20 'login start') printf '{{\"login_id\":\"l1\",\"authorize_url\":\"https://example.com/in\"}}\\n' ;;\n\
                 \x20 'login status') touch '{d}/done'; printf '{{\"login_id\":\"l1\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' '{TRIAL}' ;;\n\
                 \x20 *) exit 1 ;;\nesac\n"
            );
            let client = crate::profiles::Client::for_test(
                write_test_script(dir.path(), "core", &script),
                dir.path().to_path_buf(),
                vec![("PATH".into(), "/usr/bin:/bin".into())],
            );
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let mut harness = open_connections(
                "conn-invite-pro",
                |core| {
                    core.route(
                        "POST",
                        "/api/peer-connections/requests",
                        FakeReply::json(
                            403,
                            json!({"detail":{"code":"pro_required","feature":"connections"}}),
                        ),
                    );
                },
                cx,
            );
            harness.update(|_, _, cx| {
                pro::use_session(client, cx);
            });
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    p.name_input.update(cx, |f, cx| f.set_value("Mira", cx));
                    p.submit_live_form(window, cx);
                });
            });
            harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                c.held(cx).as_deref() == Some(target_id)
                    && pro::read(cx).is_some_and(|s| s.status().is_some())
            });
            harness.draw();
            // Signed in with Pro on: the same request goes, with no second press.
            let reply = peer_actions()["invite"]["response"].clone();
            harness.core.route(
                "POST",
                "/api/peer-connections/requests",
                FakeReply::ok(reply),
            );
            let since = harness.core.requests().len();
            harness.update(|_, _, cx| pro::session(cx).update(cx, |s, cx| s.start(cx)));
            harness.visual.run_until_parked();
            harness
                .visual
                .executor()
                .advance_clock(std::time::Duration::from_secs(1));
            let req = harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            assert_eq!(
                req.json(),
                json!({ "peer_id": target_id, "local_name": "Mira" })
            );
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.gate.sent.is_some()
            });
            harness.draw();
            let (open, held) = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                (c.connecting(), pro::read(cx).unwrap().pending.is_some())
            });
            assert!(open, "the popover says the request went");
            assert!(!held, "the request is no longer held");
            harness.finish();
        }

        #[gpui::test]
        fn connect_popover_keeps_a_refused_request_open_with_its_reason(
            cx: &mut gpui::TestAppContext,
        ) {
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let mut harness = open_connections(
                "conn-invite-refused",
                |core| {
                    core.route(
                        "POST",
                        "/api/peer-connections/requests",
                        FakeReply::refused(409, "conflict", "Already connected to this peer."),
                    );
                },
                cx,
            );

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    p.submit_live_form(window, cx);
                });
            });
            harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.connect_failure.is_some()
            });
            harness.draw();
            let (failure, open, notice) = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                (
                    c.connect_failure.clone().unwrap(),
                    c.connecting(),
                    c.live.notice.clone(),
                )
            });
            assert!(
                failure.contains("Already connected to this peer."),
                "unexpected failure: {failure}"
            );
            assert!(open, "the popover closed on a refusal");
            assert_eq!(notice, None);
            harness.finish();
        }

        #[gpui::test]
        fn connections_stay_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
            let mut harness = open_connections("conn-home-moves", |_| {}, cx);
            // The stream ends, and is tried again after 3 s.
            let limit = std::time::Duration::from_secs(15);
            let live = |harness: &mut BoundViewHarness, ready: fn(&Live) -> bool| {
                wait_until(&mut harness.visual, harness.window, limit, |pane, cx| {
                    ready(&pane.connections.as_ref().unwrap().read(cx).live)
                });
            };
            harness.core.set_away(true);
            live(&mut harness, |live| live.status.is_some());
            live(&mut harness, |live| live.status.is_none() && !live.reading);
            harness.read(|pane, cx| {
                let live = &pane.connections.as_ref().unwrap().read(cx).live;
                assert!(live.snapshot.is_some());
                assert!(!live.inbox.read(cx).not_answering());
            });
            harness.finish();
        }

        #[gpui::test]
        fn a_lost_request_stays_offered_once_its_popover_closes(cx: &mut gpui::TestAppContext) {
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let mut harness = open_connections(
                "conn-invite-lost",
                |core| {
                    core.route(
                        "POST",
                        "/api/peer-connections/requests",
                        FakeReply::raw(503, ""),
                    );
                },
                cx,
            );
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    p.submit_live_form(window, cx);
                });
            });
            let first =
                harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.live.retry.as_ref().is_some_and(|r| r.error.is_some())
            });
            // Its Try again can be used, so it is drawn at full strength.
            harness.draw();
            let at = harness.visual.debug_bounds("connect-retry").unwrap();
            let fills = harness.update(|_, window, _| {
                let at = at.center().scale(window.scale_factor());
                let accent = gpui::Hsla::from(colors().accent);
                let quads = window.painted_quads();
                let under = quads.iter().filter(|quad| quad.bounds.contains(&at));
                under
                    .filter_map(|quad| quad.background.as_solid())
                    .filter(|fill| {
                        gpui::Hsla {
                            a: accent.a,
                            ..*fill
                        } == accent
                    })
                    .map(|fill| fill.a)
                    .collect::<Vec<_>>()
            });
            assert_eq!(fills, [1.0], "Try again is dimmed");
            // Another menu closes the popover; the lost request must not
            // then hold every action back unseen.
            let shown = harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.toggle_menu(Menu::Gates, window, cx);
                    assert!(!p.connecting());
                    let snapshot = p.live.snapshot.as_ref().unwrap();
                    p.notice_bar(snapshot, cx).is_some()
                })
            });
            assert!(shown, "the lost request is not offered");

            // A home that moves takes nothing of the retry, and says nothing of
            // the request that was lost.
            harness.core.route(
                "POST",
                "/api/peer-connections/requests",
                FakeReply::refused(503, "home_moving", "The home is moving."),
            );
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.connect_again(target_id, window, cx);
                    p.send_live(cx);
                });
            });
            harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            harness
                .wait_until(|pane, cx| !pane.connections.as_ref().unwrap().read(cx).live.sending);

            harness.core.route(
                "POST",
                "/api/peer-connections/requests",
                FakeReply::ok(peer_actions()["invite"]["response"].clone()),
            );
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.connect_again(target_id, window, cx);
                    p.send_live(cx);
                });
            });
            let again =
                harness.drive_until_request(since, "POST", "/api/peer-connections/requests");
            assert_eq!(
                again.header("x-agent-interface-request-id"),
                first.header("x-agent-interface-request-id")
            );
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.live.retry.is_none() && !c.connecting()
            });
            harness.finish();
        }

        #[gpui::test]
        fn connect_popover_shows_a_request_already_waiting_instead_of_sending(
            cx: &mut gpui::TestAppContext,
        ) {
            let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
            let waiting = "0190c3a2c1107a3b8c9d0e1f2a3b4c03";
            let mut overview = peer_overview();
            overview["invitations"].as_array_mut().unwrap().push(json!({
                "request_id": waiting,
                "peer_id": target_id,
                "display_name": null,
                "direction": "outgoing",
                "expires_at": "2026-12-17T00:00:00Z",
                "state": "pending",
                "generation": null,
            }));
            let mut harness = open_connections(
                "conn-invite-waiting",
                move |core| {
                    core.route("GET", "/api/peer-connections", FakeReply::ok(overview));
                },
                cx,
            );

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input.update(cx, |f, cx| f.set_value(target_id, cx));
                    // As its button does.
                    p.submit_live_form(window, cx);
                    p.focus_after_connect(window, cx);
                });
            });
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                c.live.form.is_none() && c.live.selected == Some(Selection::Request(waiting.into()))
            });
            harness.draw();
            // The page draws no Connect a profile: the pane keeps the keys.
            harness.update(|pane, window, cx| {
                let conn = pane.connections.as_ref().unwrap().read(cx);
                assert!(conn.root_focus.is_focused(window), "focus left the page");
            });
            let sent = harness.core.requests()[since..]
                .iter()
                .any(|r| r.method == "POST");
            let notice = harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .live
                    .notice
                    .clone()
            });
            assert!(!sent, "a second request was sent");
            assert_eq!(notice, None);
            harness.finish();
        }

        #[gpui::test]
        fn changing_each_gate_sends_only_the_chosen_direction_and_policy(
            cx: &mut gpui::TestAppContext,
        ) {
            let path = format!("/api/peer-connections/{GEN_ID}/gates");
            let mut harness = open_connections("conn-gates", |_| {}, cx);
            select_example_peer(&mut harness);
            for (direction, key) in [
                (Direction::Incoming, "incoming"),
                (Direction::Outgoing, "outgoing"),
            ] {
                for (current, policy) in [(Policy::Review, "auto"), (Policy::Auto, "review")] {
                    let mut peer = peer_actions()["gate"]["response"].clone();
                    peer["gates"][key] = json!(policy);
                    harness.core.route("PATCH", &path, FakeReply::ok(peer));
                    let since = harness.core.requests().len();
                    let change = gate_choices(GEN_ID, direction, current)
                        .into_iter()
                        .find_map(|(_, _, change)| change)
                        .unwrap();
                    harness.update(|pane, _, cx| {
                        pane.connections
                            .as_ref()
                            .unwrap()
                            .update(cx, |p, cx| p.change(change, cx));
                    });
                    let req = harness.drive_until_request(since, "PATCH", &path);
                    assert_eq!(req.json(), json!({"direction": key, "policy": policy}));
                    assert!(req.header("x-agent-interface-request-id").is_some());
                    harness.wait_until(|pane, cx| {
                        let c = pane.connections.as_ref().unwrap().read(cx);
                        !c.live.sending && c.live.notice.is_none() && c.live.retry.is_none()
                    });
                }
            }
            harness.finish();
        }

        #[gpui::test]
        fn passing_or_declining_sends_only_the_verdict_and_drops_its_note(
            cx: &mut gpui::TestAppContext,
        ) {
            let actions = peer_actions();
            // The reply to the last two is lost after Core took the decision.
            for (verdict, fixture, lost) in [
                (DecisionKind::Pass, "pass_outgoing", false),
                (DecisionKind::Decline, "decline_outgoing", false),
                (DecisionKind::Pass, "pass_outgoing", true),
                (DecisionKind::Decline, "decline_outgoing", true),
            ] {
                let reply = actions[fixture]["response"].clone();
                let msg_id = "0190c3a2c1107a3b8c9d0e1f2a3b4c60";
                let review_path =
                    format!("/api/peer-connections/{GEN_ID}/messages/{msg_id}/review");
                let expected_path = review_path.clone();

                let mut harness = open_connections(
                    fixture,
                    move |core| {
                        let reply = if lost {
                            FakeReply::raw(503, "")
                        } else {
                            FakeReply::ok(reply)
                        };
                        core.route("POST", &review_path, reply);
                    },
                    cx,
                );
                select_example_peer(&mut harness);

                let pending_msg = harness.read(|pane, cx| {
                    pane.connections
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .live
                        .snapshot
                        .as_ref()
                        .unwrap()
                        .history
                        .as_ref()
                        .unwrap()
                        .items[0]
                        .clone()
                });

                let profile_id = harness.core.profile_id().to_owned();
                let key = DraftKey::ConnectionRevise {
                    generation: pending_msg.connection.generation.clone(),
                    message_id: pending_msg.message_id.clone(),
                };
                let since = harness.core.requests().len();
                harness.update(|pane, window, cx| {
                    let conn = pane.connections.clone().unwrap();
                    conn.update(cx, |p, cx| {
                        p.show_form(Form::Revise(pending_msg.clone()), window, cx);
                        p.input
                            .update(cx, |f, cx| f.set_value("Say which version.", cx));
                    });
                });
                harness.draw();
                assert!(drafts::get(&profile_id, &key).is_some());
                if lost {
                    let mut decided = peer_history();
                    decided["items"][0]["state"] = json!("declined");
                    harness.core.route(
                        "GET",
                        &format!("/api/peer-connections/{GEN_ID}/history"),
                        FakeReply::ok(decided),
                    );
                }
                harness.update(|pane, window, cx| {
                    let conn = pane.connections.clone().unwrap();
                    conn.update(cx, |p, cx| {
                        p.cancel_form(window, cx);
                        p.decide(Change::Review(Box::new(pending_msg), verdict), window, cx);
                    });
                });
                let req = harness.drive_until_request(since, "POST", &expected_path);
                assert_eq!(req.json(), actions[fixture]["request"]);
                assert!(req.header("x-agent-interface-request-id").is_some());
                harness.wait_until(|pane, cx| {
                    let c = pane.connections.as_ref().unwrap().read(cx);
                    !c.live.sending && c.live.notice.is_none() && c.live.retry.is_none()
                });
                assert!(drafts::get(&profile_id, &key).is_none());
                harness.draw();
                harness.finish();
            }
        }

        #[gpui::test]
        fn an_older_count_never_drops_a_failed_decision_or_its_note(cx: &mut gpui::TestAppContext) {
            let msg_id = "0190c3a2c1107a3b8c9d0e1f2a3b4c60";
            for back in [true, false] {
                let mut harness = open_connections(
                    if back {
                        "conn-pass-back"
                    } else {
                        "conn-pass-stay"
                    },
                    move |core| {
                        // Counted before the message came; its thread shows it.
                        let mut overview = peer_overview();
                        overview["pending_reviews"] = json!(0);
                        overview["pending_share_reviews"] = json!(0);
                        core.route("GET", "/api/peer-connections", FakeReply::ok(overview));
                        core.route(
                            "POST",
                            &format!("/api/peer-connections/{GEN_ID}/messages/{msg_id}/review"),
                            FakeReply::raw(503, ""),
                        );
                    },
                    cx,
                );
                select_example_peer(&mut harness);
                let profile_id = harness.core.profile_id().to_owned();
                let message = harness.read(|pane, cx| {
                    let p = pane.connections.as_ref().unwrap().read(cx);
                    assert_eq!(
                        p.live
                            .inbox
                            .read(cx)
                            .summary
                            .as_ref()
                            .unwrap()
                            .count(GEN_ID),
                        0
                    );
                    let history = p.live.snapshot.as_ref().unwrap().history.as_ref();
                    history.unwrap().items[0].clone()
                });
                assert_eq!(message.state, "pending_review");
                let key = revise_key(&message);
                harness.update(|pane, window, cx| {
                    let conn = pane.connections.clone().unwrap();
                    conn.update(cx, |p, cx| {
                        p.show_form(Form::Revise(message.clone()), window, cx);
                        p.input
                            .update(cx, |f, cx| f.set_value("Say which version.", cx));
                    });
                });
                harness.draw();
                assert!(drafts::get(&profile_id, &key).is_some());
                if back {
                    // The next count, read after the failure, has the message.
                    harness.core.route(
                        "GET",
                        "/api/peer-connections",
                        FakeReply::ok(peer_overview()),
                    );
                }
                harness.update(|pane, window, cx| {
                    let conn = pane.connections.clone().unwrap();
                    conn.update(cx, |p, cx| {
                        p.cancel_form(window, cx);
                        let pass = Change::Review(Box::new(message), DecisionKind::Pass);
                        p.decide(pass, window, cx);
                        assert!(p.live.sending);
                        if back {
                            p.back_to_list(window, cx);
                        } else {
                            p.refresh_live(cx);
                        }
                    });
                });
                harness.wait_until(|pane, cx| {
                    let live = &pane.connections.as_ref().unwrap().read(cx).live;
                    let inbox = live.inbox.read(cx);
                    let ended = live.retry.as_ref().is_none_or(|r| r.after_read > 0);
                    !live.sending
                        && ended
                        && !live.reading
                        && live
                            .retry
                            .as_ref()
                            .is_none_or(|r| inbox.summary_read > r.after_read)
                });
                harness.draw();
                harness.read(|pane, cx| {
                    let live = &pane.connections.as_ref().unwrap().read(cx).live;
                    let retry = live.retry.as_ref().expect("the failure is still shown");
                    assert!(retry.error.is_some());
                });
                assert!(drafts::get(&profile_id, &key).is_some());
                harness.finish();
            }
        }

        #[gpui::test]
        fn asking_to_revise_pending_review_posts_trimmed_note_body(cx: &mut gpui::TestAppContext) {
            let actions = peer_actions();
            let revise_reply = actions["revise"]["response"].clone();
            let msg_id = "0190c3a2c1107a3b8c9d0e1f2a3b4c60";
            let review_path = format!("/api/peer-connections/{GEN_ID}/messages/{msg_id}/review");
            let expected_path = review_path.clone();

            let mut harness = open_connections(
                "conn-review-revise",
                move |core| {
                    core.route("POST", &review_path, FakeReply::ok(revise_reply));
                },
                cx,
            );
            select_example_peer(&mut harness);

            let pending_msg = harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .live
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .history
                    .as_ref()
                    .unwrap()
                    .items[0]
                    .clone()
            });

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(Form::Revise(pending_msg), window, cx);
                    p.input.update(cx, |f, cx| {
                        f.set_value("  Please include the version.  ", cx)
                    });
                    p.submit_live_form(window, cx);
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_path);
            assert_eq!(
                req.json(),
                json!({
                    "action": "ask_to_revise",
                    "note": "Please include the version."
                })
            );
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.live.form.is_none() && c.live.notice.is_none()
            });
            harness.draw();
            harness.finish();
        }

        #[gpui::test]
        fn reviewing_incoming_share_closes_confirm_form_posting_verdict(
            cx: &mut gpui::TestAppContext,
        ) {
            let shares = peer_shares();
            let raw_pending = shares["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["state"] == "pending_review")
                .unwrap()
                .clone();
            let pending_share: api::Share = serde_json::from_value(raw_pending.clone()).unwrap();
            let mut kept_reply = raw_pending;
            kept_reply["state"] = json!("kept");
            let share_review_path = format!(
                "/api/peer-connections/{GEN_ID}/shares/{}/review",
                pending_share.share_id
            );
            let expected_path = share_review_path.clone();

            let mut harness = open_connections(
                "conn-share-review",
                move |core| {
                    core.route("POST", &share_review_path, FakeReply::ok(kept_reply));
                },
                cx,
            );
            select_example_peer(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(
                        Form::Share(pending_share.clone(), ShareAction::Keep),
                        window,
                        cx,
                    );
                    assert!(matches!(p.live.form, Some(Form::Share(..))));
                    p.decide(
                        Change::Share(Box::new(pending_share), ShareAction::Keep),
                        window,
                        cx,
                    );
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_path);
            assert_eq!(req.json(), json!({ "decision": "pass" }));
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending
                    && c.live.form.is_none()
                    && c.live.notice.is_none()
                    && c.live.retry.is_none()
            });
            harness.draw();
            harness.finish();
        }

        #[gpui::test]
        fn keeping_share_as_sheet_closes_chooser_posting_chosen_agent(
            cx: &mut gpui::TestAppContext,
        ) {
            let keep_as = peer_share_keep_as();
            let mut keep_reply = keep_as["keep_sheet"]["response"].clone();
            let shares = peer_shares();
            let mut kept_share: api::Share = serde_json::from_value(
                shares["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["direction"] == "incoming" && s["state"] == "kept")
                    .unwrap()
                    .clone(),
            )
            .unwrap();
            kept_share.kind = api::ShareKind::Sheet;
            keep_reply["record"]["origin"]["share_id"] = json!(kept_share.share_id);
            let keep_path = format!(
                "/api/peer-connections/{GEN_ID}/shares/{}/keep-as",
                kept_share.share_id
            );
            let expected_path = keep_path.clone();

            let mut harness = open_connections(
                "conn-keep-sheet",
                move |core| {
                    core.route("POST", &keep_path, FakeReply::json(201, keep_reply));
                },
                cx,
            );
            select_example_peer(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(Form::KeepSheet(kept_share.clone()), window, cx);
                    assert!(matches!(p.live.form, Some(Form::KeepSheet(_))));
                    p.decide(
                        Change::KeepAs(Box::new(kept_share), Some("example-agent".into())),
                        window,
                        cx,
                    );
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_path);
            assert_eq!(req.json(), json!({ "agent": "example-agent" }));
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending
                    && c.live.form.is_none()
                    && c.live.notice.is_none()
                    && c.live.retry.is_none()
            });
            harness.draw();
            harness.finish();
        }

        #[gpui::test]
        fn disconnecting_peer_closes_confirm_form_posting_disconnect_route(
            cx: &mut gpui::TestAppContext,
        ) {
            let disconnect_reply = peer_disconnect_fixture();
            let path = format!("/api/peer-connections/{GEN_ID}/disconnect");
            let expected_path = path.clone();

            let mut harness = open_connections(
                "conn-disconnect",
                move |core| {
                    core.route("POST", &path, FakeReply::ok(disconnect_reply));
                },
                cx,
            );
            select_example_peer(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    let mut old = peer_generation();
                    old.generation = "old".into();
                    p.live.sending = true;
                    p.ask_disconnect(peer_generation(), window, cx);
                    assert!(p.live.form.is_none());
                    p.live.sending = false;
                    p.ask_disconnect(old, window, cx);
                    assert!(p.live.form.is_none());
                    p.ask_disconnect(peer_generation(), window, cx);
                    assert!(matches!(&p.live.form, Some(Form::Disconnect(id)) if id == GEN_ID));
                    assert!(!p.live.sending);
                    p.change(Change::Disconnect(GEN_ID.into()), cx);
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_path);
            assert_eq!(req.json(), json!({}));
            assert!(req.header("x-agent-interface-request-id").is_some());
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending
                    && c.live.form.is_none()
                    && c.live.notice.is_none()
                    && c.live.retry.is_none()
            });
            harness.draw();
            harness.finish();
        }

        #[gpui::test]
        fn removing_a_declined_request_asks_first_then_leaves_a_notice(
            cx: &mut gpui::TestAppContext,
        ) {
            let declined = "0190c3a2c1107a3b8c9d0e1f2a3b4c04";
            let mut overview = peer_overview();
            overview["invitations"].as_array_mut().unwrap().push(json!({
                "request_id": declined,
                "peer_id": format!("v1:{}", "5c".repeat(32)),
                "display_name": "Staging",
                "direction": "outgoing",
                "expires_at": "2026-12-17T00:00:00Z",
                "state": "declined",
                "generation": null,
            }));
            let path = format!("/api/peer-connections/requests/{declined}");
            let expected = path.clone();
            let mut harness = open_connections(
                "conn-remove",
                move |core| {
                    core.route("GET", "/api/peer-connections", FakeReply::ok(overview));
                    core.route("DELETE", &path, FakeReply::raw(204, ""));
                },
                cx,
            );
            let target = Selection::Request(declined.into());
            harness.update(|pane, _, cx| pane.pick_peer(target.clone(), cx));
            harness.draw();
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(Form::Remove(target.clone()), window, cx);
                    assert!(p.confirm_focus.is_focused(window), "Keep takes focus");
                });
            });
            // The question is drawn atop the request's page, nothing sent yet.
            harness.draw();
            assert!(
                !harness.core.requests()[since..]
                    .iter()
                    .any(|r| r.method == "DELETE")
            );
            // Keep gives focus back to Remove from list, so Enter asks again.
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.cancel_form(window, cx));
            });
            harness.draw();
            // A button clicks when Enter is let go.
            harness.visual.simulate_keystrokes("enter");
            harness.visual.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("enter").unwrap(),
            });
            harness.draw();
            let asked = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                matches!(&c.live.form, Some(Form::Remove(s)) if *s == target)
            });
            assert!(asked, "Enter on Remove from list asks again");
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.change(Change::Remove(target.clone()), cx));
            });
            let req = harness.drive_until_request(since, "DELETE", &expected);
            assert!(req.header("x-agent-interface-request-id").is_some());
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                !c.live.sending && c.live.selected.is_none()
            });
            let notice = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                c.live.notice.as_ref().map(|n| (n.text.clone(), n.calm))
            });
            assert_eq!(
                notice,
                Some(("Staging removed from the list.".to_owned(), true))
            );
            harness.finish();
        }

        /// Open the example connection's name field from its page and
        /// save `name` in it.
        fn rename_example_peer(harness: &mut BoundViewHarness, name: &str) {
            let name = name.to_owned();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    let summary = p.summary().unwrap();
                    let rows = list::rows(&summary);
                    let row = rows.iter().find(|r| r.peer_id() == PEER_ID).unwrap();
                    p.start_rename(Rename::of(row), p.more_focus.clone(), window, cx);
                    assert!(p.renaming_at(&row.selection).is_some());
                    p.rename_input.update(cx, |f, cx| f.set_value(&name, cx));
                    p.save_rename(window, cx);
                });
            });
        }

        fn rename_path() -> String {
            format!(
                "/api/peer-connections/peers/{}",
                PEER_ID.replace(':', "%3A")
            )
        }

        #[gpui::test]
        fn renaming_a_connection_shows_the_name_it_sends(cx: &mut gpui::TestAppContext) {
            let reply = json!({"peer_id": PEER_ID, "local_name": "Harbor team"});
            let mut harness = open_connections(
                "conn-rename",
                move |core| core.route("PATCH", &rename_path(), FakeReply::ok(reply)),
                cx,
            );
            select_example_peer(&mut harness);
            // The save succeeds while hidden. The first overview after it
            // already reflects a second rename from another window.
            harness.update(|pane, _, cx| {
                pane.set_visible(false, false, cx);
            });
            let mut later = peer_overview();
            later["connections"][0]["local_name"] = json!("Newer name");
            harness
                .core
                .route("GET", "/api/peer-connections", FakeReply::ok(later));
            let since = harness.core.requests().len();
            rename_example_peer(&mut harness, "  Harbor team ");
            let req = harness.drive_until_request(since, "PATCH", &rename_path());
            assert_eq!(req.json(), json!({"local_name": "Harbor team"}));
            assert!(req.header("x-agent-interface-request-id").is_some());
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                matches!(
                    c.renaming.as_ref().map(|r| &r.state),
                    Some(RenameState::Saved { after_read, .. }) if c.live.inbox.read(cx).summary_read > *after_read
                )
            });
            // Until the pane applies that overview, the saved name shows.
            let shown = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                let summary = c.summary().unwrap();
                let rows = list::rows(&summary);
                let row = rows.iter().find(|r| r.peer_id() == PEER_ID).unwrap();
                c.name_of(row).map(str::to_owned)
            });
            assert_eq!(shown.as_deref(), Some("Harbor team"));
            harness.update(|pane, _, cx| {
                pane.set_visible(true, false, cx);
                pane.wake(cx);
            });
            harness.draw();
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                let summary = c.summary().unwrap();
                list::rows(&summary)
                    .iter()
                    .any(|row| row.peer_id() == PEER_ID && c.name_of(row) == Some("Newer name"))
            });
            harness.finish();
        }

        #[gpui::test]
        fn a_refused_rename_keeps_the_field_with_its_reason(cx: &mut gpui::TestAppContext) {
            let mut harness = open_connections(
                "conn-rename-refused",
                |core| {
                    core.route(
                        "PATCH",
                        &rename_path(),
                        FakeReply::refused(422, "invalid_name", "Names are 1 to 80 characters."),
                    )
                },
                cx,
            );
            select_example_peer(&mut harness);
            let since = harness.core.requests().len();
            rename_example_peer(&mut harness, "Harbor team");
            harness.drive_until_request(since, "PATCH", &rename_path());
            harness.wait_until(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                matches!(
                    c.renaming.as_ref().map(|r| &r.state),
                    Some(RenameState::Failed(_))
                )
            });
            harness.draw();
            let (state, typed, open) = harness.read(|pane, cx| {
                let c = pane.connections.as_ref().unwrap().read(cx);
                (
                    c.renaming.as_ref().unwrap().state.clone(),
                    c.rename_input.read(cx).value().to_owned(),
                    c.renaming_at(&Selection::Peer(peer_generation())).is_some(),
                )
            });
            assert_eq!(
                state,
                RenameState::Failed("Names are 1 to 80 characters.".into())
            );
            assert_eq!(typed, "Harbor team");
            assert!(open, "the field closed on a refusal");
            // Escape closes it, the name read still in force.
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.cancel_rename(window, cx));
            });
            assert!(harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .renaming
                    .is_none()
            }));
            harness.finish();
        }

        #[gpui::test]
        fn the_preview_renames_every_record_of_a_profile(cx: &mut gpui::TestAppContext) {
            let mut harness = open_connections("conn-preview-rename", |_| {}, cx);
            let since = harness.core.requests().len();
            let peer_id = harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.preview(true, cx);
                    let summary = p.summary().unwrap();
                    let rows = list::rows(&summary);
                    let row = rows.iter().find(|r| r.renamable()).unwrap();
                    let peer_id = row.peer_id().to_owned();
                    p.start_rename(Rename::of(row), p.list_focus.clone(), window, cx);
                    p.rename_input.update(cx, |f, cx| f.set_value("Mine", cx));
                    p.save_rename(window, cx);
                    peer_id
                })
            });
            harness.draw();
            let names = harness.read(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                assert!(p.renaming.is_none());
                let o = &p.preview.as_ref().unwrap().overview;
                o.connections
                    .iter()
                    .filter(|c| c.connection.peer_id == peer_id)
                    .map(|c| c.local_name.clone())
                    .chain(
                        o.invitations
                            .iter()
                            .filter(|r| r.peer_id == peer_id)
                            .map(|r| r.local_name.clone()),
                    )
                    .collect::<Vec<_>>()
            });
            assert!(!names.is_empty());
            assert!(names.iter().all(|n| n.as_deref() == Some("Mine")));
            assert!(
                harness
                    .core
                    .requests()
                    .into_iter()
                    .skip(since)
                    .all(|req| req.method.eq_ignore_ascii_case("GET")),
                "a preview rename must not reach Agent Interface Core"
            );
            harness.finish();
        }

        #[gpui::test]
        fn sample_preview_handles_changes_locally_without_core_requests(
            cx: &mut gpui::TestAppContext,
        ) {
            let mut harness = open_connections("conn-preview-toggle", |_| {}, cx);
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.preview(true, cx));
            });
            harness.draw();
            // The preview opens on its list; open a connected sample peer.
            let generation = harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    assert_eq!(p.live.selected, None);
                    let sample = p.preview.as_ref().expect("sample preview active");
                    let peer = sample
                        .overview
                        .connections
                        .iter()
                        .find(|c| c.state == "connected")
                        .expect("a connected sample peer");
                    let key = peer.connection.clone();
                    p.pick(Some(Selection::Peer(key.clone())), cx);
                    key.generation
                })
            });
            harness.draw();
            assert_eq!(generation.len(), 32);
            assert!(generation.bytes().all(|b| b.is_ascii_hexdigit()));

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.change(Change::Disconnect(generation.clone()), cx);
                });
            });
            harness.draw();
            assert_eq!(
                harness.read(|pane, cx| {
                    let p = pane.connections.as_ref().unwrap().read(cx);
                    p.preview
                        .as_ref()
                        .expect("sample preview active")
                        .overview
                        .connections
                        .iter()
                        .find(|c| c.connection.generation == generation)
                        .expect("disconnected sample peer present")
                        .state
                        .clone()
                }),
                "revocation_pending"
            );
            let mutating: Vec<_> = harness
                .core
                .requests()
                .into_iter()
                .skip(since)
                .filter(|req| {
                    req.method.eq_ignore_ascii_case("POST") || req.path.contains("disconnect")
                })
                .collect();
            assert!(
                mutating.is_empty(),
                "sample preview disconnect must not hit Agent Interface Core: {mutating:?}"
            );

            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.preview(false, cx));
            });
            harness.draw();
            assert!(harness.read(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                p.preview.is_none() && p.live.selected.is_none()
            }));
            harness.finish();
        }

        #[gpui::test]
        fn connect_form_and_name_input_never_reach_draft_disk_while_revise_persists_and_recovers(
            cx: &mut gpui::TestAppContext,
        ) {
            let mut harness = open_connections("conn-revise-drafts", |_| {}, cx);
            let profile_id = harness.core.profile_id().to_owned();
            let secret_connect_id =
                "v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

            // Form::Connect shares self.input and name_input: neither may reach disk.
            harness.update(|pane, window, cx| {
                pane.open_connect(window, cx);
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.input
                        .update(cx, |f, cx| f.set_value(secret_connect_id, cx));
                    p.name_input
                        .update(cx, |f, cx| f.set_value("Secret Peer Name", cx));
                });
            });
            harness.draw();
            crate::desktop::drafts::flush_all().expect("drafts saved");
            let draft_path = crate::desktop::drafts::profile_file_path_for_test(&profile_id)
                .expect("profile draft path");
            assert!(
                !draft_path.exists(),
                "excluded Form::Connect and name_input must never write a draft file"
            );

            // Live Form::Revise persists note text and restores across reload.
            select_example_peer(&mut harness);
            let pending_msg = harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .live
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .history
                    .as_ref()
                    .unwrap()
                    .items[0]
                    .clone()
            });
            let note = "Please clarify the version range.";
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(Form::Revise(pending_msg.clone()), window, cx);
                    p.input.update(cx, |f, cx| f.set_value(note, cx));
                });
            });
            harness.draw();

            // Persist an expired (>7d) outgoing Revise on disk, reload, and hydrate via poll.
            let old_ts_ms = crate::desktop::drafts::now_ms()
                .saturating_sub(crate::desktop::drafts::IDEMPOTENCY_WINDOW_MS + 60_000);
            let expired_id = format!("{old_ts_ms:012x}70008000000000000000");
            let revise_key = DraftKey::ConnectionRevise {
                generation: pending_msg.connection.generation.clone(),
                message_id: pending_msg.message_id.clone(),
            };
            let identity = harness.core.connection().identity().clone();
            crate::desktop::drafts::mark_outgoing(
                &profile_id,
                &revise_key,
                Outgoing {
                    request_id: expired_id,
                    origin: Origin::from_identity(&identity),
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: None,
                    payload: OutgoingPayload::ConnectionRevise {
                        peer_id: pending_msg.connection.peer_id.clone(),
                        generation: pending_msg.connection.generation.clone(),
                        message_id: pending_msg.message_id.clone(),
                        note: note.into(),
                        note_edit_gen: None,
                    },
                },
            )
            .unwrap();
            crate::desktop::drafts::reload_profile_for_test(&profile_id);
            let raw = std::fs::read_to_string(&draft_path).expect("revise draft persisted");
            assert!(raw.contains(note));
            assert!(!raw.contains(secret_connect_id));
            assert!(!raw.contains("Secret Peer Name"));

            // Poll hydrates the expired outgoing from disk; reopening Form::Revise restores note.
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.cancel_form(window, cx);
                    p.show_form(Form::Revise(pending_msg.clone()), window, cx);
                    p.refresh_live(cx);
                });
            });
            harness.wait_until(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                !p.live.reading && p.live.retry.is_some()
            });
            harness.draw();
            let (restored, lost, needs_history) = harness.read(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                (
                    p.input.read(cx).value().to_owned(),
                    p.lost_decision(&pending_msg.message_id),
                    p.lost_revise_needs_history(&pending_msg.message_id),
                )
            });
            assert_eq!(restored, note);
            assert!(needs_history);
            let (msg, can_retry) = lost.expect("expired Revise notice shown");
            assert!(!can_retry);
            assert!(msg.contains("May have been sent"));

            // Move the message off-card in snapshot.history: verify !on_card and no Retry
            // independently, then Dismiss drops the unresolved send while keeping the draft,
            // and the next poll does not bring the dismissed record back.
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    if let Some(history) = p.live.snapshot.as_mut().and_then(|s| s.history.as_mut())
                        && let Some(item) = history
                            .items
                            .iter_mut()
                            .find(|m| m.message_id == pending_msg.message_id)
                    {
                        item.state = "revision_requested".into();
                    }
                    let pending = p.live.retry.as_ref().unwrap();
                    assert!(!on_card(
                        &pending.action,
                        p.live.snapshot.as_ref().unwrap(),
                        p.live.selected.as_ref()
                    ));
                    assert!(p.revise_replay_block(pending).is_some());
                    p.dismiss_retry(cx);
                });
            });
            harness.draw();
            crate::desktop::drafts::reload_profile_for_test(&profile_id);
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.refresh_live(cx));
            });
            harness
                .wait_until(|pane, cx| !pane.connections.as_ref().unwrap().read(cx).live.reading);
            harness.draw();
            assert!(harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .live
                    .retry
                    .is_none()
            }));
            let after_dismiss =
                crate::desktop::drafts::get(&profile_id, &revise_key).expect("draft kept");
            assert!(after_dismiss.outgoing.is_none());
            assert!(after_dismiss.prior_may_have_arrived);
            assert!(matches!(
                after_dismiss.draft,
                Some(DraftData::ConnectionRevise { note: ref saved, .. }) if saved == note
            ));
            harness.finish();
        }

        #[gpui::test]
        fn revise_retry_request_conflict_blocks_retry_and_marks_draft_conflicted(
            cx: &mut gpui::TestAppContext,
        ) {
            let mut harness = open_connections("conn-revise-conflict", |_| {}, cx);
            let profile_id = harness.core.profile_id().to_owned();
            select_example_peer(&mut harness);
            let pending_msg = harness.read(|pane, cx| {
                pane.connections
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .live
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .history
                    .as_ref()
                    .unwrap()
                    .items[0]
                    .clone()
            });
            let review_path = format!(
                "/api/peer-connections/{}/messages/{}/review",
                pending_msg.connection.generation, pending_msg.message_id
            );
            harness
                .core
                .enqueue("POST", &review_path, FakeReply::raw(504, ""));
            harness.core.enqueue(
                "POST",
                &review_path,
                FakeReply::json(
                    409,
                    json!({
                        "detail": {
                            "code": "request_conflict",
                            "message": "Request ID was already used with a different payload."
                        }
                    }),
                ),
            );

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| {
                    p.show_form(Form::Revise(pending_msg.clone()), window, cx);
                    p.input
                        .update(cx, |f, cx| f.set_value("Clarify the version range.", cx));
                    p.submit_live_form(window, cx);
                });
            });
            harness.drive_until_request(since, "POST", &review_path);
            harness.wait_until(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                !p.live.sending && p.live.retry.is_some()
            });

            // Retry the uncertain Revise and receive 409 request_conflict.
            let since_retry = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let conn = pane.connections.clone().unwrap();
                conn.update(cx, |p, cx| p.send_live(cx));
            });
            harness.drive_until_request(since_retry, "POST", &review_path);
            harness
                .wait_until(|pane, cx| !pane.connections.as_ref().unwrap().read(cx).live.sending);

            let revise_key = DraftKey::ConnectionRevise {
                generation: pending_msg.connection.generation.clone(),
                message_id: pending_msg.message_id.clone(),
            };
            let (needs_history, lost) = harness.read(|pane, cx| {
                let p = pane.connections.as_ref().unwrap().read(cx);
                (
                    p.lost_revise_needs_history(&pending_msg.message_id),
                    p.lost_decision(&pending_msg.message_id),
                )
            });
            let replay_conflicted = crate::desktop::drafts::get(&profile_id, &revise_key)
                .and_then(|record| record.outgoing)
                .is_some_and(|outgoing| outgoing.replay_conflicted);
            harness.finish();

            assert!(
                needs_history,
                "409 request_conflict on Revise retry must set lost_revise_needs_history() == true"
            );
            let (_, can_retry) = lost.expect("lost decision notice shown after request_conflict");
            assert!(
                !can_retry,
                "409 request_conflict on Revise retry must disable can_retry"
            );
            assert!(
                replay_conflicted,
                "409 request_conflict on Revise retry must persist replay_conflicted == true"
            );
        }
    }
}
