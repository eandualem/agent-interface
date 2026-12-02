//! Settings › Profiles › Join a profile: this machine joins a profile another
//! machine is home to. It lists the profiles open for joining on the local
//! network; once one is chosen, both machines show the same six-digit number,
//! the person here confirms it, and the owner approves on a machine of the
//! profile.
use super::{
    components as ui,
    design::{colors, tokens},
    profile_management::Back,
};
use crate::profiles::{Client, join::Join};
use agent_interface_roster::{
    joining::{self, Machine, Step},
    profiles::setup::join::{Action, Announced, Event, Outcome, Pending, Request, Start},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, EventEmitter, FocusHandle, SharedString, Window, div, prelude::*, px};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How often a join that waits for the owner is asked again when this
/// machine's push stream can't be followed.
const ASK_AGAIN: Duration = Duration::from_secs(5);

enum Stage {
    /// Looking for profiles open for joining.
    Looking,
    Found(Vec<Announced>),
    LookFailed(SharedString),
    /// A join request is running; `name` is the profile's.
    Joining {
        name: SharedString,
    },
    /// The number to compare and confirm here.
    Confirm(Pending),
    /// Confirmed; the owner compares the number and answers.
    Waiting(Pending),
    /// The join ended, or can't go on.
    Ended {
        title: SharedString,
        note: SharedString,
        joined: bool,
    },
}

/// What a worker reports.
enum Update {
    Looked(Result<Vec<Announced>, SharedString>),
    Ran(Result<Box<Event>, SharedString>),
    Confirmed(Result<(), joining::Error>),
    /// The join changed on this machine's service.
    Changed,
}

pub(super) struct Pane {
    client: Client,
    stage: Stage,
    join: Option<Arc<Join>>,
    /// A note under the current stage, such as a refused confirmation.
    note: Option<SharedString>,
    busy: bool,
    /// False once the join being followed ends or is left.
    following: Arc<AtomicBool>,
    /// False once the page closes: workers stop.
    live: Arc<AtomicBool>,
    sender: mpsc::UnboundedSender<Update>,
    pub focus: FocusHandle,
}

impl EventEmitter<Back> for Pane {}

impl Drop for Pane {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}

impl Pane {
    pub fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded();
        cx.spawn(async move |this, cx| {
            while let Some(update) = receiver.next().await {
                if this.update(cx, |pane, cx| pane.apply(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut pane = Self {
            client,
            stage: Stage::Looking,
            join: None,
            note: None,
            busy: false,
            following: Arc::new(AtomicBool::new(false)),
            live: Arc::new(AtomicBool::new(true)),
            sender,
            focus: cx.focus_handle(),
        };
        pane.look(cx);
        pane
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        self.following.store(false, Ordering::Release);
        self.stage = Stage::Looking;
        self.join = None;
        self.note = None;
        let (client, live, sender) = (self.client.clone(), self.live.clone(), self.sender.clone());
        cx.background_executor()
            .spawn(async move {
                let id = uuid::Uuid::now_v7().simple().to_string();
                let found = client
                    .discover(&id, &|| live.load(Ordering::Acquire))
                    .map_err(|_| SharedString::from("Couldn't look for profiles on this network."));
                let _ = sender.unbounded_send(Update::Looked(found));
            })
            .detach();
        cx.notify();
    }

    fn start(&mut self, profile: &Announced, cx: &mut Context<Self>) {
        let id = uuid::Uuid::now_v7().simple().to_string();
        let start = Start::Number {
            profile_id: profile.profile_id.clone(),
            home: profile.home.clone(),
        };
        let Ok(request) = Request::join(&id, &start) else {
            self.note = Some("This profile can't be joined from here.".into());
            cx.notify();
            return;
        };
        self.join = Some(Arc::new(Join::new(&self.client, request)));
        self.stage = Stage::Joining {
            name: profile.profile_name.clone().into(),
        };
        self.run(Action::Join, cx);
        self.follow(cx);
    }

    /// Send the join, or its cancellation, once.
    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(join) = self.join.clone() else {
            return;
        };
        self.busy = true;
        self.note = None;
        let (live, sender) = (self.live.clone(), self.sender.clone());
        cx.background_executor()
            .spawn(async move {
                let ran = join
                    .run(action, &|| live.load(Ordering::Acquire), &mut |_| {})
                    .map(Box::new)
                    .map_err(|_| SharedString::from("Couldn't reach Agent Backbone on this Mac."));
                let _ = sender.unbounded_send(Update::Ran(ran));
            })
            .detach();
        cx.notify();
    }

    /// Follow the join on this machine's service, so a step the owner takes
    /// shows at once; without the stream, ask again on a timer.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(join) = self.join.clone() else {
            return;
        };
        self.following.store(false, Ordering::Release);
        self.following = Arc::new(AtomicBool::new(true));
        let (live, mine, sender) = (
            self.live.clone(),
            self.following.clone(),
            self.sender.clone(),
        );
        let machine = join.machine();
        cx.background_executor()
            .spawn(async move {
                let id = join.join_id().to_owned();
                let following = || live.load(Ordering::Acquire) && mine.load(Ordering::Acquire);
                let mut last: Option<Step> = None;
                let followed = machine.as_ref().map(|machine: &Machine| {
                    machine.watch(&following, &mut |progress| {
                        if progress.join_id == id && last.as_ref() != Some(&progress.step) {
                            last = Some(progress.step.clone());
                            let _ = sender.unbounded_send(Update::Changed);
                        }
                    })
                });
                if !matches!(followed, Some(Ok(()))) {
                    while following() {
                        std::thread::sleep(ASK_AGAIN);
                        if sender.unbounded_send(Update::Changed).is_err() {
                            break;
                        }
                    }
                }
            })
            .detach();
    }

    fn confirm(&mut self, pending: &Pending, cx: &mut Context<Self>) {
        let Some(machine) = self.join.as_ref().and_then(|join| join.machine()) else {
            self.note = Some("Couldn't find Agent Backbone on this Mac.".into());
            cx.notify();
            return;
        };
        self.busy = true;
        self.note = None;
        let (join_id, exchange) = (pending.join_id.clone(), pending.exchange.clone());
        let sender = self.sender.clone();
        cx.background_executor()
            .spawn(async move {
                let id = uuid::Uuid::now_v7().simple().to_string();
                let confirmed = machine.confirm(&join_id, &exchange, &id).map(|_| ());
                let _ = sender.unbounded_send(Update::Confirmed(confirmed));
            })
            .detach();
        cx.notify();
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Looked(found) => {
                if matches!(self.stage, Stage::Looking) {
                    self.stage = match found {
                        Ok(profiles) => Stage::Found(profiles),
                        Err(message) => Stage::LookFailed(message),
                    };
                }
            }
            Update::Ran(ran) => {
                self.busy = false;
                match ran {
                    Ok(event) => self.settle(*event),
                    Err(message) => self.note = Some(message),
                }
            }
            Update::Confirmed(confirmed) => {
                self.busy = false;
                match confirmed {
                    // Ask the join where it stands now: waiting for the owner,
                    // or a new number when this one was replaced.
                    Ok(()) | Err(joining::Error::NotAwaitingConfirmation) => {
                        self.run(Action::Join, cx)
                    }
                    Err(joining::Error::Forbidden) => {
                        self.note = Some(
                            "Agent Backbone takes this only from Agent Interface opened as usual, not from an agent's terminal."
                                .into(),
                        )
                    }
                    Err(_) => self.note = Some("Couldn't confirm. Try again.".into()),
                }
            }
            Update::Changed => {
                if !self.busy && matches!(self.stage, Stage::Confirm(_) | Stage::Waiting(_)) {
                    self.run(Action::Join, cx);
                }
            }
        }
        cx.notify();
    }

    /// Move to what a result says.
    fn settle(&mut self, event: Event) {
        self.settle_stage(event);
        if matches!(self.stage, Stage::Ended { .. }) {
            self.following.store(false, Ordering::Release);
        }
    }

    fn settle_stage(&mut self, event: Event) {
        match after(event, &self.profile_name()) {
            Ok(stage) => self.stage = stage,
            Err(note) => self.note = Some(note),
        }
    }

    fn profile_name(&self) -> String {
        match &self.stage {
            Stage::Joining { name } => name.to_string(),
            Stage::Confirm(pending) | Stage::Waiting(pending) => pending.profile_name.clone(),
            _ => "the profile".into(),
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        // Leaving gives a join in progress up, so nothing lingers unseen. The
        // cancellation outlives the page; setup bounds how long it runs.
        if let Some(join) = self.join.clone()
            && matches!(
                self.stage,
                Stage::Joining { .. } | Stage::Confirm(_) | Stage::Waiting(_)
            )
        {
            cx.background_executor()
                .spawn(async move {
                    let _ = join.run(Action::Cancel, &|| true, &mut |_| {});
                })
                .detach();
        }
        self.following.store(false, Ordering::Release);
        self.live.store(false, Ordering::Release);
        cx.emit(Back);
    }
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let mut page = div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(
                div().flex().child(
                    ui::button("join-back", "Back", ui::Button::Secondary)
                        .on_click(cx.listener(|pane, _, _, cx| pane.back(cx))),
                ),
            );
        match &self.stage {
            Stage::Looking => {
                page = page
                    .child(ui::group_title(
                        "Join a profile",
                        "Add this Mac to a profile another machine is home to.",
                    ))
                    .child(ui::group_note("Looking for profiles open for joining…"))
            }
            Stage::LookFailed(message) => {
                page = page.child(ui::group_note(message.clone())).child(
                    div().flex().child(
                        ui::button("join-look-again", "Look again", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                    ),
                )
            }
            Stage::Found(profiles) => {
                page = page.child(ui::group_title(
                    "Join a profile",
                    "Profiles open for joining on this network. On a machine of the profile, open it for joining first.",
                ));
                if profiles.is_empty() {
                    page = page.child(ui::group_note("No profile is open for joining right now."));
                } else {
                    let mut card = ui::group_card();
                    for (index, profile) in profiles.iter().enumerate() {
                        let chosen = profile.clone();
                        card = card.child(
                            ui::group_row(
                                SharedString::from(format!("join-profile-{index}")),
                                index == 0,
                                Some(
                                    ui::profile_mark(&profile.profile_name, t.size.profile_mark)
                                        .into_any_element(),
                                ),
                                profile.profile_name.clone(),
                                div().text_color(c.muted).child("Join"),
                            )
                            .on_click(cx.listener(move |pane, _, _, cx| pane.start(&chosen, cx))),
                        );
                    }
                    page = page.child(card);
                }
                page = page.child(
                    div().flex().child(
                        ui::button("join-look-again", "Look again", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                    ),
                );
            }
            Stage::Joining { name } => {
                page = page
                    .child(ui::group_title(
                        format!("Joining {name}"),
                        "Asking its home for a number.",
                    ))
                    .child(ui::group_note("Working…"))
            }
            Stage::Confirm(pending) => {
                let confirm = pending.clone();
                page = page
                    .child(ui::group_title(
                        format!("Joining {}", pending.profile_name),
                        format!(
                            "Check that a machine of {} shows this number for this Mac, then confirm.",
                            pending.profile_name
                        ),
                    ))
                    .child(number(&pending.number))
                    .child(
                        div()
                            .flex()
                            .gap(px(t.space.s8))
                            .child(
                                ui::button("join-confirm", "The numbers match", ui::Button::Primary)
                                    .on_click(cx.listener(move |pane, _, _, cx| {
                                        if !pane.busy {
                                            pane.confirm(&confirm, cx)
                                        }
                                    })),
                            )
                            .child(
                                ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                                    .on_click(cx.listener(|pane, _, _, cx| {
                                        if !pane.busy {
                                            pane.run(Action::Cancel, cx)
                                        }
                                    })),
                            ),
                    )
            }
            Stage::Waiting(pending) => {
                page = page
                    .child(ui::group_title(
                        format!("Joining {}", pending.profile_name),
                        format!(
                            "Waiting for the owner to approve on a machine of {}, where the same number shows.",
                            pending.profile_name
                        ),
                    ))
                    .child(number(&pending.number))
                    .child(
                        div().flex().child(
                            ui::button("join-cancel", "Cancel", ui::Button::Secondary).on_click(
                                cx.listener(|pane, _, _, cx| {
                                    if !pane.busy {
                                        pane.run(Action::Cancel, cx)
                                    }
                                }),
                            ),
                        ),
                    )
            }
            Stage::Ended {
                title,
                note,
                joined,
            } => {
                page = page.child(ui::group_title(title.clone(), note.clone()));
                if !joined {
                    page = page.child(
                        div().flex().child(
                            ui::button("join-again", "Start again", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                        ),
                    );
                }
            }
        }
        if let Some(note) = &self.note {
            page = page.child(div().text_color(c.attention_text).child(note.clone()));
        }
        page
    }
}

/// The stage a result leads to, or, for a result that ends nothing, the
/// note to show while the stage stays: the same request can then be sent
/// again when its retry allows.
fn after(event: Event, name: &str) -> Result<Stage, SharedString> {
    let ended = |title: &str, note: String, joined: bool| {
        Ok(Stage::Ended {
            title: SharedString::from(title.to_owned()),
            note: note.into(),
            joined,
        })
    };
    match event.outcome {
        Some(Outcome::ConfirmNumber(pending)) => Ok(Stage::Confirm(pending)),
        Some(Outcome::AwaitApproval(pending)) => Ok(Stage::Waiting(pending)),
        Some(Outcome::Joined { .. }) => ended(
            "Joined",
            format!("This Mac is now a machine of {name}. Its agents can work here."),
            true,
        ),
        Some(Outcome::Denied) => ended(
            "Not approved",
            format!("The owner of {name} said no."),
            false,
        ),
        Some(Outcome::Expired) => ended(
            "The request lapsed",
            "It wasn't approved in time. Start again to get a new number.".into(),
            false,
        ),
        Some(Outcome::Cancelled) => ended(
            "Join cancelled",
            "Nothing changed on this Mac.".into(),
            false,
        ),
        Some(Outcome::ProRequired) => ended(
            "Needs Pro",
            "Adding a machine to a profile needs Agent Backbone Pro on its home.".into(),
            false,
        ),
        Some(Outcome::Failed { reason }) => ended(
            "Couldn't join",
            match reason.as_str() {
                "home_unreachable" => format!("The home of {name} couldn't be reached."),
                "refused" => format!("The home of {name} refused the request."),
                _ => "The join couldn't finish. Start again.".into(),
            },
            false,
        ),
        _ => Err(event
            .message
            .unwrap_or_else(|| "Agent Backbone couldn't go on.".into())
            .into()),
    }
}

/// The six digits, in two groups of three, large enough to compare across
/// the room.
fn number(digits: &str) -> impl IntoElement {
    let (head, tail) = digits.split_at(digits.len().min(3));
    div()
        .text_size(px(32.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(format!("{head} {tail}"))
}

#[cfg(test)]
mod tests;
