//! The content area beside the panel, its empty states, and the layer that
//! places popovers over the window.

use crate::desktop::components::Scrolling as _;
use std::collections::HashMap;

use agent_interface_model::Node;
use agent_interface_roster::profiles::home_move::HomeAway;
use gpui::{AnyElement, App, Context, IntoElement, SharedString, Window, div, prelude::*, px};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    home_away,
    shortcuts::{self, Command},
    split_resize,
};

impl Browser {
    /// The selected tab's panes, or the state that replaces them.
    pub(super) fn content(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let area = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .pt(px(t.size.window_inset))
            .pr(px(t.size.window_inset))
            // The status row's well is as far below.
            .pb(px(t.size.pane_gap))
            .pl(px(t.size.pane_gap));
        let Some(layout) = &self.layout else {
            if self.loading {
                return area.into_any_element();
            }
            return area
                .child(
                    ui::empty_state(
                        ui::empty_tile("folder-open", c.selected, c.text_2),
                        "No library open",
                        "Choose a folder with layouts.db, or select a new folder to create an empty library.",
                    )
                    .child(
                        ui::button("open-library", "Open Library…", ui::Button::Primary)
                            .child(
                                ui::key_hint(
                                    shortcuts::Chord::parse(shortcuts::platform_key("cmd-o"))
                                        .unwrap()
                                        .label(),
                                )
                                .text_color(c.on_accent),
                            )
                            .on_click(cx.listener(|browser, _, _, cx| browser.pick_library(cx))),
                    ),
                )
                .into_any_element();
        };
        let model = layout.model();
        if self.profile_content_unavailable()
            && let Some(name) = self.profile_going(cx)
        {
            // Nothing is broken, and there is nothing to do about it here.
            return area
                .child(
                    ui::empty_state(
                        ui::empty_tile("unplug", c.selected, c.text_2),
                        format!("Removing {name}\u{2026}"),
                        "This can take a minute.",
                    )
                    .debug_selector(|| "profile-going".into()),
                )
                .into_any_element();
        }
        if self.profile_content_unavailable() {
            let origin = self.selected_navigation_origin();
            let change_origin = origin.clone();
            let failure = self.profile_failure();
            let service = self.service_notice(cx);
            let reason = failure.as_ref().and(self.profile_reason());
            let away = model
                .workspace()
                .and_then(|space| self.workspace_profiles.away(space));
            // It is looked up again by itself.
            let moving = matches!(away, Some(HomeAway::Moving { .. }));
            let said = away.map(home_away::words);
            let (title, note) = match (failure.clone(), said) {
                (Some(_), Some((title, note))) => (title.into(), note.into()),
                (Some(failure), None) => (
                    SharedString::from("Workspace profile unavailable"),
                    service
                        .as_ref()
                        .map_or(failure, |notice| notice.words().to_owned().into()),
                ),
                (None, _) => (
                    "Connecting to this workspace’s profile…".into(),
                    "This can take a moment.".into(),
                ),
            };
            return area
                .child(
                    ui::empty_state(ui::empty_tile("unplug", c.selected, c.text_2), title, note)
                        .when_some(reason, |state, reason| state.child(ui::group_note(reason)))
                        .children(service.as_ref().and_then(|notice| notice.button()))
                        .children(service.as_ref().and_then(|notice| notice.copy()))
                        .when(failure.is_some() && !moving, |state| {
                            state.child(
                                ui::button(
                                    "retry-profile",
                                    "Retry connection",
                                    if service.is_some() {
                                        ui::Button::Quiet
                                    } else {
                                        ui::Button::Secondary
                                    },
                                )
                                .debug_selector(|| "retry-profile".into())
                                .on_click(cx.listener(
                                    move |browser, _, _, cx| {
                                        browser.retry_profile(origin.as_ref(), cx)
                                    },
                                )),
                            )
                        })
                        .when(
                            failure.is_some() && !matches!(self.profile_client, Some(Err(_))),
                            |state| {
                                state.child(
                                    ui::button(
                                        "change-profile",
                                        "Change profile…",
                                        if service.is_some() {
                                            ui::Button::Quiet
                                        } else {
                                            ui::Button::Secondary
                                        },
                                    )
                                    .debug_selector(|| "change-profile".into())
                                    .on_click(cx.listener(
                                        move |browser, _, _, cx| {
                                            browser
                                                .request_profile_change(change_origin.as_ref(), cx)
                                        },
                                    )),
                                )
                            },
                        ),
                )
                .into_any_element();
        }
        // A workspace without tabs shows its first tab's finder.
        if self.first_tab()
            && let Some((chooser, _)) = self
                .draft
                .as_ref()
                .and_then(|draft| self.new_panes.get(&draft.leaf.id))
        {
            return area.child(chooser.clone()).into_any_element();
        }
        let Some(tab) = model.tab() else {
            let creation = self.creation_target();
            let name = model
                .workspace()
                .map_or(String::new(), |space| space.name.clone());
            return area
                .child(
                    ui::empty_state(
                        ui::empty_tile("square-plus", c.accent_soft, c.accent),
                        format!("{name} has no tabs"),
                        gpui::Empty,
                    )
                    .child(
                        ui::button("first-tab", "New tab", ui::Button::Primary)
                            .child(
                                ui::key_hint(shortcuts::label(Command::NewTab))
                                    .text_color(c.on_accent),
                            )
                            .on_click(cx.listener(move |browser, _, window, cx| {
                                browser.begin_draft(None, creation.as_ref(), window, cx)
                            })),
                    ),
                )
                .into_any_element();
        };
        let leaves = tab.tree.leaves();
        let selected = leaves
            .iter()
            .position(|leaf| leaf.id == tab.focus)
            .unwrap_or(0);
        let tree = model
            .focus_mode()
            .then(|| leaves.get(selected).map(|leaf| Node::Leaf((*leaf).clone())))
            .flatten();
        let (leaf_states, leaf_agents) = self.tab_leaf_agents(model, &leaves);
        let leaf_accounts = self.tab_leaf_accounts(&leaves, &leaf_agents);
        // A new pane beside the selected one takes the focus from it.
        let focus = self
            .draft
            .as_ref()
            .filter(|draft| draft.split.is_some())
            .map_or(&tab.focus, |draft| &draft.leaf.id);
        // Cached paint already contains inherited opacity. Repaint once
        // when pane focus changes so dimming follows the new selection.
        let focus_changed = self.painted_pane_focus.as_ref() != Some(focus);
        self.painted_pane_focus = Some(focus.clone());
        let cards = super::pane_cards::Cards {
            origin: self.selected_navigation_origin(),
            focus,
            focus_changed,
            accessibility_active: window.is_a11y_active(),
            display_scale: window.scale_factor(),
            terminals: &self.terminals,
            views: &self.views,
            new_panes: &self.new_panes,
            browser_views: &self.browser_views,
            chooser: self.chooser.as_ref(),
            split_bounds: &self.split_bounds,
            pane_bounds: &self.pane_bounds,
            leaf_states,
            leaf_agents,
            leaf_accounts,
            draft: self.draft.as_ref().map(|draft| {
                let label = if draft.split.is_some() {
                    "New pane"
                } else {
                    "New tab"
                };
                (draft.leaf.id.as_str(), label)
            }),
        };
        // A draft's panes stand in place of the tab's.
        let drafted = self.draft_tree();
        let node = drafted
            .as_ref()
            .or(tree.as_ref())
            .or_else(|| {
                self.pane_drag
                    .as_ref()
                    .and_then(super::pane_drag::Drag::tree)
            })
            .or_else(|| self.resize.as_ref().map(split_resize::Drag::tree))
            .unwrap_or(&tab.tree);
        // While a pane is carried, and until the layout settles after it is
        // dropped, the panes are placed by hand; then the tree lays them out.
        let motion = self.pane_motion.take();
        let was_moving = motion.is_some();
        let mut motion = motion.filter(|_| tree.is_none());
        let moving = motion
            .as_mut()
            .and_then(|motion| Self::panes_in_motion(motion, node, &cards, window, cx));
        let settled = was_moving && moving.is_none();
        let element = moving.unwrap_or_else(|| Self::tree(node, &cards, cx));
        self.pane_motion = motion.filter(|_| !settled);
        if settled {
            // One more frame: this one decided what native web content
            // shows before the motion ended.
            window.request_animation_frame();
            // Landed: the sessions take the sizes of their new places.
            for terminal in self.terminals.values() {
                terminal.update(cx, |terminal, cx| terminal.hold_size(false, cx));
            }
        }
        area.child(element).into_any_element()
    }

    /// Whether New profile's screens cover the selected workspace's content.
    /// They belong to one workspace; others show as they are, also one of the
    /// same profile.
    pub(super) fn profile_flow_here(&self, cx: &App) -> bool {
        let Some((flow, _)) = &self.profile_flow else {
            return false;
        };
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return false;
        };
        flow.read(cx).shows_in(space)
    }

    /// New profile's two screens, across the content area of the workspace
    /// it belongs to.
    pub(super) fn beside_profile_flow(
        &self,
        content: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some((flow, _)) = &self.profile_flow else {
            return content;
        };
        let here = self.profile_flow_here(cx);
        flow.read(cx).shown.set(here);
        if !here {
            return content;
        }
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(flow.clone())
            .into_any_element()
    }

    /// The open menu or jump popover, placed where it was opened.
    pub(super) fn popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = tokens();
        let mut anchor = gpui::Anchor::TopLeft;
        let body = if let Some((picker, _)) = &self.profile_picker {
            if self.menu_upward {
                anchor = gpui::Anchor::BottomLeft;
            }
            div().child(picker.clone())
        } else if let Some(jump) = self.jump_popover(cx) {
            jump
        } else if self.icon_picker {
            self.icon_picker(cx)
        } else if self.tab_menu.is_some() {
            self.tab_options(cx)
        } else if self.agent_menu.is_some() {
            self.agent_options(cx)
        } else if let Some(target) = self.peer_menu.clone() {
            self.peer_options(target, cx)?
        } else if let Some(leaf) = self.account_menu.clone() {
            // A pane no longer shown, or whose agent's account is no longer
            // known, closes it.
            let Some(menu) = self.account_options(&leaf, cx) else {
                self.account_menu = None;
                cx.notify();
                return None;
            };
            // It opens leftward from the pane's right.
            anchor = gpui::Anchor::TopRight;
            menu
        } else if let Some((workspace, connection)) = &self.presence_menu {
            // A picker whose workspace, profile or presence is no longer
            // shown closes.
            if !self.presence_shown(workspace, connection) {
                self.presence_menu = None;
                cx.notify();
                return None;
            }
            // It opens upward from the status row.
            anchor = gpui::Anchor::BottomLeft;
            self.presence_options(cx)
        } else if self.workspace_menu {
            self.workspace_options(cx)
        } else {
            return None;
        };
        // A popover taller than the window scrolls; it also takes every pointer
        // event over it, so nothing underneath reacts to its clicks.
        let height = window.viewport_size().height - px(t.space.s16);
        let body = body
            .id("popover")
            .debug_selector(|| "popover".into())
            .max_h(height)
            .scrolls_y()
            .occlude();
        let at = self
            .menu_at
            .unwrap_or_else(|| gpui::point(px(t.space.s8), px(t.size.titlebar)));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(anchor)
                    .position(at)
                    .snap_to_window_with_margin(px(t.space.s8))
                    .child(
                        body.on_mouse_down_out(cx.listener(|browser, _, window, cx| {
                            if browser.jump.is_some() {
                                browser.close_jump(window, cx);
                            }
                            browser.dismiss_menus(window, cx);
                            cx.notify();
                        })),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Resolve per-leaf agent states plus `(runtime, mode)` for pane headers
    /// on `leaves`; panes kept from another profile report no agent info.
    #[allow(clippy::type_complexity)]
    pub(super) fn tab_leaf_agents(
        &self,
        model: &agent_interface_model::Layout,
        leaves: &[&agent_interface_model::Leaf],
    ) -> (
        HashMap<String, ui::AgentState>,
        HashMap<
            String,
            (
                Option<String>,
                agent_interface_roster::profiles::access::Confinement,
            ),
        >,
    ) {
        let states = self.agent_states();
        let leaf_states = leaves
            .iter()
            .filter_map(|leaf| {
                let attachment = leaf.attachment.as_ref()?;
                Some((
                    leaf.id.clone(),
                    self.attachment_state(attachment, states.as_deref())?,
                ))
            })
            .collect::<HashMap<_, _>>();
        // The CLI and confinement of each pane's agent, for its header; a
        // pane kept from another profile names none.
        let profile =
            model
                .workspace()
                .and_then(|space| match self.workspace_profiles.route(space) {
                    super::workspace_profiles::Route::Bound(connection) => {
                        Some(connection.identity().profile_id.clone())
                    }
                    _ => None,
                });
        let leaf_agents = leaves
            .iter()
            .filter(|leaf| leaf_states.contains_key(&leaf.id))
            .filter_map(|leaf| {
                let attachment = leaf.attachment.as_ref()?;
                if attachment
                    .remote_profile
                    .as_deref()
                    .is_some_and(|remote| Some(remote) != profile.as_deref())
                {
                    return None;
                }
                let status = self.active_agents()?.get(&attachment.session);
                Some((
                    leaf.id.clone(),
                    (status.runtime.clone(), status.confinement),
                ))
            })
            .collect();
        (leaf_states, leaf_agents)
    }

    /// The account each agent pane of `leaf_agents` runs on, by leaf, for
    /// its header, from the machine that hosts the agent.
    #[allow(clippy::type_complexity)]
    pub(super) fn tab_leaf_accounts(
        &self,
        leaves: &[&agent_interface_model::Leaf],
        leaf_agents: &HashMap<
            String,
            (
                Option<String>,
                agent_interface_roster::profiles::access::Confinement,
            ),
        >,
    ) -> HashMap<String, super::views::PaneAccount> {
        let agents = self.active_agents();
        leaves
            .iter()
            .filter_map(|leaf| {
                let agents = agents?;
                let runtime = leaf_agents.get(&leaf.id)?.0.as_deref()?;
                let session = &leaf.attachment.as_ref()?.session;
                let local = agents.runs_here(session);
                let snapshot = if local {
                    self.accounts_read()?
                } else {
                    self.remote_accounts(&agents.machine(session)?.id)?
                };
                let account = super::views::pane_account(
                    &snapshot,
                    &agents.registration_id(session)?,
                    runtime,
                    local,
                )?;
                Some((leaf.id.clone(), account))
            })
            .collect()
    }
}
