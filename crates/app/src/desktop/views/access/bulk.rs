//! One edit made to several agents at once: the agents are chosen in the
//! list, then a grant is added, one grant or, chosen as such, every grant
//! of a kind is revoked, or a capability is set, with each agent's result
//! shown.
use super::{
    Change, Menu, Pane,
    agents::{labelled, meta},
    line, model, section,
};
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    name::NameField,
    views::connections::hinted,
};
use agent_interface_roster::profiles::access::{
    Access, BulkEdit, BulkResult, BulkRevoke, Capability, Grant, RepositoryAccess, RevocationStatus,
};
use gpui::{Context, Div, Entity, SharedString, Window, div, prelude::*, px};

/// What the bulk edit does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    Add,
    Revoke,
    Capability,
}

/// The kind of grant it adds or revokes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Repository,
    Folder,
    Docker,
}

/// The bulk edit while it is open. It is kept, with what was typed, until
/// it is closed; a failure leaves it as it was.
pub(super) struct Bulk {
    pub agents: Vec<String>,
    pub edit: Edit,
    pub kind: Kind,
    pub repository: RepositoryAccess,
    pub folder: Access,
    pub capability: Capability,
    pub enable: bool,
    /// Whether Revoke takes every grant of the kind, not the one named.
    pub every: bool,
    /// The repository or folder it names.
    pub target: Entity<NameField>,
    /// Each agent's result of the last edit sent.
    pub results: Vec<BulkResult>,
    pub error: Option<String>,
}

impl Pane {
    pub(super) fn open_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bulk = Some(Bulk {
            agents: Vec::new(),
            edit: Edit::Add,
            kind: Kind::Repository,
            repository: RepositoryAccess::ReadIssues,
            folder: Access::Read,
            capability: Capability::Folders,
            enable: true,
            every: false,
            target: cx.new(|cx| NameField::bare("", window, cx)),
            results: Vec::new(),
            error: None,
        });
        cx.notify();
    }

    /// Choose the agent `name` for the bulk edit, or leave it out again.
    /// Only an agent whose record this version writes can be chosen; any
    /// can be left out.
    pub(super) fn toggle_bulk(&mut self, name: &str, cx: &mut Context<Self>) {
        let writable = self.writable(name);
        let Some(bulk) = self.bulk.as_mut() else {
            return;
        };
        if bulk.agents.iter().any(|chosen| chosen == name) {
            bulk.agents.retain(|chosen| chosen != name);
        } else if writable {
            bulk.agents.push(name.to_owned());
        }
        cx.notify();
    }

    /// Whether the record of agent `name` is one this version writes.
    fn writable(&self, name: &str) -> bool {
        self.model
            .as_ref()
            .and_then(|model| model.agent(name))
            .is_some_and(|agent| agent.access.writable())
    }

    /// Send the bulk edit as the form describes it.
    fn apply_bulk(&mut self, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        // An agent chosen whose record has since become one this version
        // can't write is not sent.
        let agents: Vec<String> = match &self.bulk {
            Some(bulk) => bulk
                .agents
                .iter()
                .filter(|name| self.writable(name))
                .cloned()
                .collect(),
            None => return,
        };
        let Some(bulk) = self.bulk.as_mut() else {
            return;
        };
        if agents.is_empty() {
            bulk.error = Some("None of the agents chosen can be changed by this version.".into());
            cx.notify();
            return;
        }
        let target = bulk.target.read(cx).value().trim().to_owned();
        let grant = |access_kind: Kind| match access_kind {
            Kind::Repository => Grant::Repository {
                repo: target.clone(),
                access: bulk.repository,
            },
            Kind::Folder => Grant::Folder {
                machine: None,
                machine_name: None,
                path: target.clone(),
                access: bulk.folder,
                external_read_only: false,
            },
            Kind::Docker => Grant::Docker {
                machine: None,
                machine_name: None,
            },
        };
        let mut edit = BulkEdit {
            agents,
            ..BulkEdit::default()
        };
        // An agent has one Docker grant, so revoking it is revoking them all.
        let every = bulk.edit == Edit::Revoke && (bulk.every || bulk.kind == Kind::Docker);
        if bulk.edit != Edit::Capability && !every && bulk.kind != Kind::Docker && target.is_empty()
        {
            bulk.error = Some("Type the repository or folder.".into());
            cx.notify();
            return;
        }
        match bulk.edit {
            Edit::Add => edit.add_grants.push(grant(bulk.kind)),
            Edit::Revoke if every => edit.revoke.push(BulkRevoke::All {
                grant_kind: Some(kind_key(bulk.kind).into()),
            }),
            Edit::Revoke => edit.revoke.push(BulkRevoke::Grant {
                grant: grant(bulk.kind),
            }),
            Edit::Capability => {
                edit.set_capabilities
                    .insert(bulk.capability.key().into(), bulk.enable);
            }
        }
        bulk.error = None;
        self.send("access-bulk".into(), Change::Bulk(edit), cx);
    }

    /// The bulk edit in place of an agent's detail.
    pub(super) fn bulk_view(&self, bulk: &Bulk, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let chosen = match bulk.agents.len() {
            0 => "Choose agents in the list.".to_owned(),
            1 => "1 agent chosen".to_owned(),
            n => format!("{n} agents chosen"),
        };
        let mut card = ui::group_card().child(
            labelled(true, "Agents")
                .child(meta(chosen))
                .child(div().flex_1())
                .child(
                    ui::text_action("access-bulk-close", "Close").on_click(cx.listener(
                        |pane, _, _, cx| {
                            pane.bulk = None;
                            cx.notify();
                        },
                    )),
                ),
        );
        card = card.child(labelled(false, "Edit").child(segments(
            [
                (Edit::Add, "Add a grant"),
                (Edit::Revoke, "Revoke"),
                (Edit::Capability, "Set a capability"),
            ],
            bulk.edit,
            "access-bulk-edit",
            |bulk, edit| bulk.edit = edit,
            cx,
        )));
        if bulk.edit == Edit::Capability {
            let capability = bulk.capability;
            card = card.child(
                labelled(false, "Capability")
                    .child(self.with_menu(
                        Menu::BulkCapability,
                        super::agents::dropdown(
                            "access-bulk-capability".into(),
                            model::capability_label(capability).into(),
                            false,
                        ),
                        true,
                        |cx| {
                            Capability::ALL
                                .into_iter()
                                .map(|choice| {
                                    ui::menu_item(
                                        SharedString::from(format!(
                                            "access-bulk-capability-{}",
                                            choice.key()
                                        )),
                                        (choice == capability)
                                            .then(|| ui::icon("check", t.size.icon, c.accent)),
                                        model::capability_label(choice),
                                        None,
                                    )
                                    .on_click(cx.listener(
                                        move |pane, _, _, cx| {
                                            pane.menu = None;
                                            if let Some(bulk) = &mut pane.bulk {
                                                bulk.capability = choice;
                                            }
                                            cx.notify();
                                        },
                                    ))
                                })
                                .collect()
                        },
                        cx,
                    ))
                    .child(segments(
                        [(true, "On"), (false, "Off")],
                        bulk.enable,
                        "access-bulk-enable",
                        |bulk, enable| bulk.enable = enable,
                        cx,
                    )),
            );
        } else {
            card = card.child(labelled(false, "Grant").child(segments(
                [
                    (Kind::Repository, "Repository"),
                    (Kind::Folder, "Folder"),
                    (Kind::Docker, "Docker"),
                ],
                bulk.kind,
                "access-bulk-kind",
                |bulk, kind| bulk.kind = kind,
                cx,
            )));
            if bulk.edit == Edit::Revoke && bulk.kind != Kind::Docker {
                card = card.child(labelled(false, "Revoke").child(segments(
                    [(false, "One grant"), (true, "Every grant of this kind")],
                    bulk.every,
                    "access-bulk-every",
                    |bulk, every| bulk.every = every,
                    cx,
                )));
            }
            if bulk.kind != Kind::Docker && !(bulk.edit == Edit::Revoke && bulk.every) {
                let hint = match bulk.kind {
                    Kind::Repository => "owner/name",
                    _ => "/absolute/path",
                };
                let mut row = line(false).child(
                    ui::field_frame(true)
                        .flex_1()
                        .h(px(t.size.chip + t.space.s2))
                        .child(hinted(&bulk.target, hint, cx)),
                );
                if bulk.edit == Edit::Add {
                    row = row.child(match bulk.kind {
                        Kind::Repository => segments(
                            [
                                (RepositoryAccess::Read, "Read"),
                                (RepositoryAccess::ReadIssues, "Read + issues"),
                                (RepositoryAccess::Write, "Write"),
                            ],
                            bulk.repository,
                            "access-bulk-repository",
                            |bulk, access| bulk.repository = access,
                            cx,
                        ),
                        _ => segments(
                            [(Access::Read, "Read"), (Access::Write, "Write")],
                            bulk.folder,
                            "access-bulk-folder",
                            |bulk, access| bulk.folder = access,
                            cx,
                        ),
                    });
                }
                card = card.child(row);
            }
        }
        let ready = !bulk.agents.is_empty();
        card = card.child(
            line(false)
                .child(
                    self.busy(
                        "access-bulk",
                        ui::button("access-bulk-apply", "Apply", Button::Primary)
                            .h(px(t.size.icon_button))
                            .when(!ready, |el| el.opacity(c.pane_dim).cursor_default())
                            .when(ready, |el| {
                                el.on_click(cx.listener(|pane, _, _, cx| pane.apply_bulk(cx)))
                            }),
                    ),
                )
                .children(bulk.error.clone().map(super::inline_error)),
        );
        let mut results = ui::group_card();
        for (at, result) in bulk.results.iter().enumerate() {
            let outcome = match (&result.error, &result.revocation) {
                (Some(refused), _) => super::refused_words(refused.clone()),
                (None, _) if !result.ok => "Not done.".to_owned(),
                (None, Some(revocation)) if revocation.status == RevocationStatus::Pending => {
                    match &revocation.reason {
                        Some(reason) => format!("Revocation pending: {reason}"),
                        None => "Revocation pending.".to_owned(),
                    }
                }
                (None, _) => "Done.".to_owned(),
            };
            results = results.child(
                line(at == 0)
                    .child(ui::text(
                        ui::mono(result.agent.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .child(div().flex_1())
                    .child(
                        ui::text(
                            div().text_color(if result.error.is_some() {
                                c.attention_text
                            } else {
                                c.muted
                            }),
                            &t.text.meta,
                        )
                        .child(outcome),
                    ),
            );
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            .px(px(t.space.s24))
            .pt(px(t.space.s16))
            .children(self.notice_band(cx))
            .child(section(
                "BULK EDIT",
                Some("one change to every agent chosen".into()),
                card,
            ))
            .when(!bulk.results.is_empty(), |el| {
                el.child(section("RESULTS", None, results))
            })
    }
}

/// Backbone's name for a kind of grant.
fn kind_key(kind: Kind) -> &'static str {
    match kind {
        Kind::Repository => "repository",
        Kind::Folder => "folder",
        Kind::Docker => "docker",
    }
}

/// A segmented choice of the bulk edit, each segment setting it with `set`.
fn segments<T: Copy + PartialEq + 'static, const N: usize>(
    choices: [(T, &'static str); N],
    chosen: T,
    id: &'static str,
    set: fn(&mut Bulk, T),
    cx: &mut Context<Pane>,
) -> Div {
    choices
        .into_iter()
        .fold(ui::segments(), |segments, (choice, label)| {
            segments.child(
                ui::segment(
                    SharedString::from(format!("{id}-{label}")),
                    label,
                    choice == chosen,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if let Some(bulk) = &mut pane.bulk {
                        set(bulk, choice);
                        bulk.error = None;
                    }
                    cx.notify();
                })),
            )
        })
}
