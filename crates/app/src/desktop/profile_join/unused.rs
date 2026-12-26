//! A machine whose only profile nobody used, such as the one an earlier first
//! run made: a join beside it needs Pro, so the page offers to remove it first.
//! The service says which profile that is and checks it again itself.

use super::{Pane, code_allowed};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    onboarding,
    pane_cards::runtime_name,
    workspace_profiles,
};
use agent_interface_roster::{
    joining::Machine,
    profiles::{
        Accounts, Item, State,
        unused::{InTheWay, Removal},
    },
};
use gpui::{Context, SharedString, div, prelude::*, px};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// What the page knows of a profile that could go.
#[derive(Default)]
pub(super) enum Unused {
    /// The service was not asked.
    #[default]
    Unread,
    /// There is none, or none is known of: the page is as ever.
    None,
    /// Nobody used it, but something that passes by itself stands in the way.
    /// With it, whether the person has the service look again just now.
    Held(Item, bool),
    /// It is offered to go.
    Offered(Item),
    /// The person said yes once, and is asked for the second. With it, why the
    /// removal before this one did not go through.
    Asked(Item, Option<SharedString>),
    /// It is being removed, which can take a minute.
    Going(Item),
    /// It is gone, and where all of it lies now, where the service said.
    Gone(SharedString, Option<PathBuf>),
}

/// This machine's one profile, where nobody used it, also where something stands
/// in the way of its removal. In doubt the service says nothing of either, as when
/// its look took too long: it is asked once more.
fn only_unused(machine: &Machine) -> Option<Item> {
    for _ in 0..2 {
        let [only] = <[Item; 1]>::try_from(machine.profiles()?).ok()?;
        // With accounts of its own its service would have to start anew first.
        if only.home == Some(false) || only.accounts != Accounts::MachineUser {
            return None;
        }
        if only.unused || !only.in_the_way.is_empty() {
            return Some(only);
        }
    }
    None
}

/// What the page says of a profile that can't go yet, and that line's selector. An
/// open terminal comes first: the person can do something about it.
fn held(item: &Item) -> (&'static str, String) {
    let name = &item.display_name;
    if item.in_the_way.contains(&InTheWay::Terminal) {
        (
            "join-held-terminal",
            format!(
                "Nobody has used {name}, but a terminal is open in it. Close the terminal, then you can remove {name} and join another profile without Pro."
            ),
        )
    } else {
        (
            "join-held-busy",
            format!(
                "Nobody has used {name}. Core is busy with it just now, so it can\u{2019}t be removed yet."
            ),
        )
    }
}

/// What becomes of the sign-ins `tools` have in the profile: they go aside with
/// its folder, and those of the person's own terminal are others. None where
/// there are none.
fn sign_ins(tools: &[String]) -> Option<String> {
    let names: Vec<_> = tools.iter().map(|tool| runtime_name(tool)).collect();
    let (last, others) = names.split_last()?;
    let (named, are) = if others.is_empty() {
        ((*last).to_owned(), "is")
    } else {
        (format!("{} and {last}", others.join(", ")), "are")
    };
    Some(format!(
        "You will have to sign in to {named} again in the next profile. {named} in your own terminal {are} not affected."
    ))
}

/// How long a removal without an answer is followed in the list, and how often.
const FOLLOW: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 120 });
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 3000 });

/// How a removal ended.
enum End {
    /// As the service answered, or gone by its list.
    Answered(Removal),
    /// Its answer was lost, and the list has the profile served: it stays.
    Stays,
    /// Its answer was lost, and the profile still isn't served, for the service's
    /// own reason.
    Stopped(Option<String>),
}

impl End {
    fn gone(&self) -> bool {
        matches!(self, Self::Answered(Removal::SetAside(_) | Removal::Gone))
    }

    /// Whether the profile was seen to be here still.
    fn stays(&self) -> bool {
        matches!(self, Self::Answered(Removal::InUse(_)) | Self::Stays)
    }
}

/// Remove the profile `id`. The service looks at it again itself. Where its
/// answer doesn't say what came of it, the list does: the service has the profile
/// as failed from when it stops it until its folder is set aside, so that is
/// followed, and only a list without it says that it is gone.
fn remove(machine: &Machine, id: &str) -> End {
    let came = machine.remove_unused(id);
    if came != Removal::Unknown {
        return End::Answered(came);
    }
    let end = Instant::now() + FOLLOW;
    loop {
        let Some(items) = machine.profiles_after_removal() else {
            return End::Answered(Removal::Unknown);
        };
        match items.into_iter().find(|item| item.profile_id == id) {
            None => return End::Answered(Removal::Gone),
            Some(item) if item.state != State::Failed => return End::Stays,
            Some(item) if Instant::now() >= end => return End::Stopped(item.reason),
            Some(_) => std::thread::sleep(PAUSE),
        }
    }
}

impl Pane {
    /// Whether a removal is under way, which nothing leaves or joins beside.
    pub(super) fn removing(&self) -> bool {
        matches!(self.unused, Unused::Going(_))
    }

    /// Whether closing the page would give something up or miss its end.
    pub(in crate::desktop) fn under_way(&self) -> bool {
        self.join_live() || self.removing()
    }

    /// Ask this machine's service once, off the interface thread. First run asks
    /// nothing: it shows the page only where there is no profile.
    pub(super) fn look_for_unused(&mut self, cx: &mut Context<Self>) {
        if self.first_run || !matches!(self.unused, Unused::Unread) {
            return;
        }
        self.unused = Unused::None;
        self.read_unused(cx);
    }

    /// The person closed what stood in the way, or waited: read the list anew.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        if let Unused::Held(_, looking @ false) = &mut self.unused {
            *looking = true;
            self.read_unused(cx);
            cx.notify();
        }
    }

    fn read_unused(&mut self, cx: &mut Context<Self>) {
        let Some(machine) = self.client.machine() else {
            return;
        };
        let work = cx
            .background_executor()
            .spawn(async move { only_unused(&machine) });
        cx.spawn(async move |this, cx| {
            let only = work.await;
            let _ = this.update(cx, |pane, cx| {
                pane.unused = match only {
                    Some(only) if only.unused => Unused::Offered(only),
                    Some(only) => Unused::Held(only, false),
                    None => Unused::None,
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn ask_to_remove(&mut self, cx: &mut Context<Self>) {
        if let Unused::Offered(item) = &self.unused {
            self.unused = Unused::Asked(item.clone(), None);
            cx.notify();
        }
    }

    fn keep_unused(&mut self, cx: &mut Context<Self>) {
        if let Unused::Asked(item, _) = &self.unused {
            self.unused = Unused::Offered(item.clone());
            cx.notify();
        }
    }

    /// The second yes. What a removal leaves behind it is put right also where
    /// the page is gone by the time it ends.
    pub(super) fn remove_unused(&mut self, cx: &mut Context<Self>) {
        let (Unused::Asked(item, _), Some(machine)) = (&self.unused, self.client.machine()) else {
            return;
        };
        let item = item.clone();
        let id = item.profile_id.clone();
        self.unused = Unused::Going(item.clone());
        workspace_profiles::removal_began(&id, &item.display_name, cx);
        let library = self.library.clone();
        if library.is_none() {
            // Before it is sent: were the app to end here, the next start looks
            // at this computer anew. One that keeps its profile notes it again.
            onboarding::check_at_next_start();
        }
        let work = cx.background_executor().spawn(async move {
            let came = remove(&machine, &id);
            (id, came)
        });
        cx.spawn(async move |this, cx| {
            let (id, came) = work.await;
            if came.stays() && library.is_none() {
                // There is a profile here after all: nothing to look for.
                onboarding::mark_core_ready();
            }
            cx.update(|cx| {
                if came.gone() {
                    if library.is_none() {
                        onboarding::forget_removed(&id);
                    }
                    workspace_profiles::profile_removed(&id, cx);
                }
                workspace_profiles::removal_ended(&id, cx);
            });
            let _ = this.update(cx, |pane, cx| {
                pane.removed(item, came);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn removed(&mut self, item: Item, came: End) {
        let name = item.display_name.clone();
        let why = match came {
            End::Answered(Removal::SetAside(folder)) => {
                self.unused = Unused::Gone(name.into(), Some(folder));
                return;
            }
            End::Answered(Removal::Gone) => {
                self.unused = Unused::Gone(name.into(), None);
                return;
            }
            End::Answered(Removal::InUse(found)) if found.is_empty() => {
                format!("{name} stays: it is in use after all.")
            }
            End::Answered(Removal::InUse(found)) => format!("{name} stays: {}.", found.join("; ")),
            End::Stays => format!("{name} wasn\u{2019}t removed. Try again."),
            End::Stopped(Some(reason)) => reason,
            End::Stopped(None) | End::Answered(Removal::Unknown) => format!(
                "Agent Interface Core didn\u{2019}t say whether {name} was removed. Try again to find out."
            ),
        };
        self.unused = Unused::Asked(item, Some(why.into()));
    }

    /// The join went through on a machine whose profile this page removed: it has
    /// one again, also where that can't be reached just now.
    pub(super) fn joined_after_removal(&self) {
        if self.library.is_none() && matches!(self.unused, Unused::Gone(..)) {
            onboarding::mark_core_ready();
        }
    }

    /// The offer, its question or its end, over the page's fields.
    pub(super) fn unused_part(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !code_allowed(&self.stage) {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let row = || div().flex().flex_wrap().gap(px(t.space.s8));
        let part = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .pt(px(t.space.s8));
        Some(match &self.unused {
            Unused::Unread | Unused::None => return None,
            Unused::Held(item, looking) => {
                let (selector, said) = held(item);
                let ready = !looking;
                part.child(ui::group_note(said).debug_selector(|| selector.into()))
                    .child(
                        row().child(
                            ui::button_if(
                                ready,
                                "join-look-again",
                                "Look again",
                                ui::Button::Secondary,
                            )
                            .debug_selector(|| "join-look-again".into())
                            .when(ready, |button| {
                                button.on_click(cx.listener(|pane, _, _, cx| pane.look_again(cx)))
                            }),
                        ),
                    )
            }
            Unused::Offered(item) => {
                let name = &item.display_name;
                part.child(ui::group_note(format!(
                    "Nobody has used {name}, the one profile on this machine. Without it, joining another needs no Pro."
                )))
                .child(
                    row().child(
                        ui::button(
                            "join-unused",
                            format!("Remove {name} and join instead\u{2026}"),
                            ui::Button::Secondary,
                        )
                        .debug_selector(|| "join-unused".into())
                        .on_click(cx.listener(|pane, _, _, cx| pane.ask_to_remove(cx))),
                    ),
                )
            }
            Unused::Asked(item, why) => {
                let name = &item.display_name;
                let mut goes = String::from(
                    "The profile goes from this machine, and its workspace keeps its tabs without it. Its folder is kept aside, and this page says where.",
                );
                if let Some(again) = sign_ins(&item.signed_in) {
                    goes.push(' ');
                    goes.push_str(&again);
                }
                part.child(ui::group_title(format!("Remove {name}?"), goes))
                    .child(
                        row()
                            .child(
                                ui::button(
                                    "join-unused-yes",
                                    format!("Remove {name}"),
                                    ui::Button::Danger,
                                )
                                .debug_selector(|| "join-unused-yes".into())
                                .on_click(cx.listener(|pane, _, _, cx| pane.remove_unused(cx))),
                            )
                            .child(
                                ui::button("join-unused-no", "Keep it", ui::Button::Secondary)
                                    .debug_selector(|| "join-unused-no".into())
                                    .on_click(cx.listener(|pane, _, _, cx| pane.keep_unused(cx))),
                            ),
                    )
                    // Beside the button just pressed, not at the page's end.
                    .children(why.as_ref().map(|why| {
                        div()
                            .debug_selector(|| "join-unused-why".into())
                            .text_color(c.attention_text)
                            .child(why.clone())
                    }))
            }
            Unused::Going(item) => part.child(ui::group_note(format!(
                "Removing {}\u{2026} This can take a minute.",
                item.display_name
            ))),
            Unused::Gone(name, folder) => {
                let said = match folder {
                    Some(folder) => format!(
                        "{name} is removed. All of it lies in {} now.",
                        folder.display()
                    ),
                    None => format!("{name} is removed."),
                };
                part.child(
                    ui::text(div().text_color(c.text_2), &t.text.status)
                        .debug_selector(|| "join-removed".into())
                        .child(said),
                )
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_ins_that_go_are_named_as_the_app_names_the_tools() {
        let said = |tools: &[&str]| {
            let tools: Vec<_> = tools.iter().map(|&tool| tool.to_owned()).collect();
            sign_ins(&tools)
        };
        assert_eq!(said(&[]), None);
        assert_eq!(
            said(&["claude"]).unwrap(),
            "You will have to sign in to Claude Code again in the next profile. Claude Code in your own terminal is not affected."
        );
        // One the app doesn't know stays as Core writes it.
        assert_eq!(
            said(&["claude", "codex", "newtool"]).unwrap(),
            "You will have to sign in to Claude Code, Codex and newtool again in the next profile. Claude Code, Codex and newtool in your own terminal are not affected."
        );
    }
}
