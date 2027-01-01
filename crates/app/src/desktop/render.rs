//! Main window rendering, pane/overlay reconciliation, and keyboard navigation.

use std::{collections::HashMap, rc::Rc};

use agent_interface_model::{Direction, View};
use gpui::{Context, Window, div, point, prelude::*, px};

use super::{
    Beside, Browser, Copy, GiveKeysBack, LeafIndex, LiveTerminal, ReconcileCache, SelectAll,
    Target, agent_status, components, design, keep_owed, navigation_origin, new_pane, own_browsers,
    pane_open::attached_agent, peer_inbox, pro, recent_agents, settings_window, shortcuts, sidebar,
    terminal, views, window_controls, workspace_profiles,
};

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::tests::count_draw(cx.entity_id());
        // The cards laid out below note themselves again; a closed pane's
        // card must not be found by a web view.
        views::artifact_web::forget_cards(window);
        self.refresh_profiles(cx);
        self.home_profile_flow(cx);
        self.drawn_rosters = self.roster_revisions();
        self.sync_peer_panel(window, cx);
        for (id, terminal) in self.retire_profile_panes() {
            // Resolved again, its pane goes on with the same agent.
            let terminal = terminal.read(cx);
            if let Some(attachment) = terminal.target.leaf.attachment.clone() {
                self.expect_agent(&id, attachment, terminal.expected_agent(cx));
            }
        }
        self.settle_peek(cx);
        let band = pro::band(&mut self.pro_code, window, cx);
        self.hold_code_keys(window, cx);
        if self.resize_activation.is_none() {
            self.resize_activation =
                Some(cx.observe_window_activation(window, |browser, window, cx| {
                    // One that is down now may have been pressed in another window.
                    browser.escape_in_terminal = false;
                    if !window.is_window_active() {
                        if browser.resize.as_ref().is_some_and(|drag| drag.dragging) {
                            browser.resize = None;
                            cx.notify();
                        }
                        if let Some(drag) = &mut browser.pane_drag
                            && drag.dragging
                        {
                            drag.cancel();
                            if let Some(motion) = &mut browser.pane_motion {
                                motion.release();
                            }
                            cx.notify();
                        }
                    }
                    #[cfg(target_os = "linux")]
                    if window.is_window_active() {
                        Self::refocus_page(window, cx);
                    }
                }));
        }
        if self.window_visibility.is_none() {
            // As it is now, since a window can first draw while covered.
            let id = window.window_handle().window_id();
            self.window_hidden = !window.is_visible();
            agent_status::window_shown(id, Some(window.is_visible()), cx);
            self.window_visibility = Some((
                cx.observe_window_visibility(window, |browser, visibility, window, cx| {
                    browser.window_shown(visibility, window, cx)
                }),
                cx.on_release(move |_, cx| {
                    agent_status::window_shown(id, None, cx);
                    views::ImageCover::set(id, false, cx);
                    views::ReadCover::set(id, false, None, None, cx);
                }),
            ));
        }
        if self.resize.as_ref().is_some_and(|drag| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
        }) {
            self.resize = None;
        }
        self.split_bounds.borrow_mut().clear();
        if self.pane_drag.as_ref().is_some_and(|drag| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
        }) {
            if let Some(drag) = &mut self.pane_drag
                && drag.dragging
            {
                drag.cancel();
                if let Some(motion) = &mut self.pane_motion {
                    motion.release();
                }
            } else {
                self.pane_drag = None;
            }
        }
        let arriving_card = self.onboarding.as_ref().and_then(|(view, _)| {
            let pane = self.layout.as_ref()?.model().pane()?;
            let bounds = *self.pane_bounds.borrow().get(&pane.id)?;
            view.read(cx).arriving_card(bounds, cx)
        });
        self.pane_bounds.borrow_mut().clear();
        self.forget_note_drag(cx);
        let resize_motion = cx.listener(Self::resize_motion);
        let resize_end = cx.listener(Self::finish_resize);
        // A press in a page goes to the page alone, so one heard here is in the
        // app's own part: the page pressed before gives the keyboard back. A GPUI
        // focus handle does not move AppKit's first responder or X's focus.
        let press_in_app = cx.listener(|browser, _: &gpui::MouseDownEvent, _, cx| {
            for (view, _) in browser.views.values() {
                view.read(cx).focus_native();
            }
        });
        let pages = cx.entity().downgrade();
        let pane_drag_end = cx.listener(|browser, event: &gpui::MouseUpEvent, _, cx| {
            if event.button == gpui::MouseButton::Left
                && browser.pane_drag.as_ref().is_some_and(|drag| drag.dragging)
            {
                browser.finish_pane_drag(event, cx);
            }
        });
        if self.chooser.as_ref().is_some_and(|chooser| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| chooser.destination.displayed(layout.model()))
        }) {
            self.chooser = None;
            self.reset_focus = true;
        }
        // Before anything drawn below asks whether a quick view is open or
        // what the status row counts.
        self.sync_quick(cx);
        self.retarget_moved_panes(cx);
        // Before the keys are given back: a dropped draft may have had them.
        self.sync_draft(window, cx);
        self.maybe_start_deferred_upgrade_onboarding(window, cx);
        // A menu was dismissed: what a press focused meanwhile keeps the keys,
        // else the panel still has them and gives them on.
        let dismissed = std::mem::take(&mut self.menu_dismissed)
            && self
                .navigation
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window));
        // New profile's workspace is shown again, however it was chosen.
        let returned = self.profile_flow_here(cx)
            && self
                .profile_flow
                .as_ref()
                .is_some_and(|(flow, _)| !flow.read(cx).shown.get());
        self.reset_focus |= dismissed || returned;
        if std::mem::take(&mut self.reset_focus) {
            self.give_keys_back(window, cx);
        }
        self.show_requested_profile_picker(window, cx);
        // A new entity owns each connection generation. Results from a removed
        // leaf cannot install a view or accept keys in its replacement.
        let drawn = self.drawn_leaves();
        let leaves = drawn
            .iter()
            .filter(|leaf| leaf.runs_terminal())
            .cloned()
            .collect::<Vec<_>>();
        let drawn_terminal_ids: std::collections::HashSet<&str> =
            leaves.iter().map(|leaf| leaf.id.as_str()).collect();
        let shown: Vec<(String, View)> = drawn
            .iter()
            .filter_map(|leaf| Some((leaf.id.clone(), leaf.view.clone()?)))
            .collect();
        let shown_ids: std::collections::HashSet<&str> =
            shown.iter().map(|(id, _)| id.as_str()).collect();
        // Hidden tabs retain their clients. Record window choices for targets
        // that may need to reconnect after a saved arrangement changes.
        for (id, terminal) in &self.terminals {
            let terminal = terminal.read(cx);
            if let Some(selected) = terminal.selection()
                && !self.window_choices.get(id).is_some_and(|(target, choice)| {
                    target.same_session(&terminal.target) && choice == &selected
                })
            {
                self.window_choices
                    .insert(id.clone(), (terminal.target.clone(), selected));
            }
        }
        // Combined fingerprint of every workspace roster's identity, visual
        // revision, and observation sequence so hidden terminals refresh
        // restart state on new polls (including unchanged offline polls with
        // a newer `observed_at`) while steady frames skip hidden-terminal work.
        let mut roster_sig = self.workspace_rosters.len() as u64;
        for (ws_id, (_, agents)) in &self.workspace_rosters {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(ws_id, &mut h);
            std::hash::Hash::hash(&agents.source_id(), &mut h);
            std::hash::Hash::hash(&agents.revision(), &mut h);
            std::hash::Hash::hash(&agents.observed_seq(), &mut h);
            roster_sig ^= std::hash::Hasher::finish(&h);
        }
        if let Some(layout) = &self.layout {
            let structure_rev = layout.structure_revision();
            let profiles_rev = self.workspace_profiles.revision();
            let structure_key = (structure_rev, profiles_rev);
            if self.reconcile.structure_key != Some(structure_key) {
                let index = LeafIndex::from_layout(layout.model());
                self.window_choices
                    .retain(|_, (target, _)| index.contains_target(target));
                self.terminals
                    .retain(|_, terminal| index.contains_target(&terminal.read(cx).target));
                self.views.retain(|id, (pane, _)| {
                    let pane = pane.read(cx);
                    shown
                        .iter()
                        .any(|(leaf, view)| leaf == id && pane.view.is_same(view))
                        // A hidden saved pane keeps where it was, such as an open
                        // document, its scroll and its chat.
                        || index.has_view(id, &pane.view)
                });
                let profiles = &self.workspace_profiles;
                keep_owed(
                    &mut self.openings,
                    self.section_saving.as_deref(),
                    |pane, owed| {
                        index.by_id.get(pane).is_some_and(|(space, leaf)| {
                            owed.fits(
                                &space.id,
                                profiles.route(space).owner().as_ref(),
                                leaf.view.as_ref().is_some_and(|view| {
                                    view.kind == agent_interface_model::ViewKind::Reports
                                }),
                            )
                        })
                    },
                );
                // Before its save lands, a pane is not in the layout.
                if !self.saving && !self.save_failed {
                    self.expected_agents.retain(|pane, (attachment, _)| {
                        let leaf = index.by_id.get(pane.as_str()).map(|(_, leaf)| leaf);
                        leaf.is_some_and(|leaf| leaf.attachment.as_ref() == Some(&*attachment))
                    });
                }
                self.reconcile.leaf_workspace.clear();
                self.reconcile.leaf_workspace.reserve(index.by_id.len());
                for (&leaf_id, &(space, _)) in &index.by_id {
                    self.reconcile
                        .leaf_workspace
                        .insert(leaf_id.to_owned(), space.id.clone());
                }
                // Terminals in hidden tabs also restart lost shells, so every retained
                // terminal follows its saved directory and agent restart state.
                for (id, terminal) in &self.terminals {
                    let Some(&(space, leaf)) = index.by_id.get(id.as_str()) else {
                        continue;
                    };
                    let hidden = !drawn_terminal_ids.contains(leaf.id.as_str());
                    let status = if hidden
                        && let workspace_profiles::Route::Bound(connection) =
                            self.workspace_profiles.route(space)
                        && terminal
                            .read(cx)
                            .target
                            .connection
                            .as_ref()
                            .is_some_and(|held| {
                                held.connection_key() == connection.connection_key()
                            }) {
                        self.workspace_agents(space)
                            .and_then(|agents| attached_agent(leaf, connection, agents))
                    } else {
                        None
                    };
                    terminal.update(cx, |terminal, cx| {
                        terminal.set_cwd(leaf);
                        if let Some(status) = status {
                            terminal.set_restart(Some(status), cx);
                        }
                    });
                }
                self.reconcile.structure_key = Some(structure_key);
                self.reconcile.hidden_terms_key = Some((structure_rev, profiles_rev, roster_sig));
            } else if self.reconcile.hidden_terms_key
                != Some((structure_rev, profiles_rev, roster_sig))
            {
                for (id, terminal) in &self.terminals {
                    if drawn_terminal_ids.contains(id.as_str()) {
                        continue;
                    }
                    let Some(ws_id) = self.reconcile.leaf_workspace.get(id) else {
                        continue;
                    };
                    let Some(space) = layout
                        .model()
                        .workspaces
                        .iter()
                        .find(|space| &space.id == ws_id)
                    else {
                        continue;
                    };
                    let status = if let workspace_profiles::Route::Bound(connection) =
                        self.workspace_profiles.route(space)
                    {
                        let leaf = &terminal.read(cx).target.leaf;
                        if terminal
                            .read(cx)
                            .target
                            .connection
                            .as_ref()
                            .is_some_and(|held| {
                                held.connection_key() == connection.connection_key()
                            })
                        {
                            self.workspace_agents(space)
                                .and_then(|agents| attached_agent(leaf, connection, agents))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(status) = status {
                        terminal.update(cx, |terminal, cx| {
                            terminal.set_restart(Some(status), cx);
                        });
                    }
                }
                self.reconcile.hidden_terms_key = Some((structure_rev, profiles_rev, roster_sig));
            }
        } else {
            self.window_choices.clear();
            self.terminals.clear();
            self.views.clear();
            self.reconcile = ReconcileCache::default();
        }
        // Every drawn leaf belongs to the active workspace, so resolve its
        // connection, roster, profile name, and navigation origin once.
        let active_connection = self.layout.as_ref().and_then(|layout| {
            let space = layout.model().workspace()?;
            Some(match self.workspace_profiles.route(space) {
                workspace_profiles::Route::Standalone => Ok(None),
                workspace_profiles::Route::Bound(connection) => Ok(Some(connection.clone())),
                workspace_profiles::Route::Unavailable => Err(()),
            })
        });
        let active_roster = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| self.workspace_agents(space))
            .cloned();
        let active_origin = self.selected_navigation_origin();
        // Where an opening owed to a drawn pane must have been chosen.
        let active_place = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .map(|space| (space.id.clone(), self.workspace_owner(space)));
        let active_profile_name = self.layout.as_ref().and_then(|layout| {
            let space = layout.model().workspace()?;
            Some(
                self.workspace_profiles
                    .profile_name(space)
                    .map(str::to_owned),
            )
        });
        for leaf in &leaves {
            let Ok(connection) = active_connection.clone().unwrap_or(Err(())) else {
                continue;
            };
            let target = Target {
                directory: connection
                    .is_none()
                    .then(|| self.directory.clone())
                    .flatten(),
                source: connection
                    .as_ref()
                    .map(|connection| Ok(connection.tmux_socket().to_owned()))
                    .unwrap_or_else(|| {
                        self.source
                            .clone()
                            .unwrap_or_else(|| Err("Source socket unavailable".into()))
                    }),
                connection: connection.clone(),
                leaf: leaf.clone(),
            };
            if !self
                .terminals
                .get(&leaf.id)
                .is_some_and(|view| view.read(cx).target.same_session(&target))
            {
                let selected = self
                    .window_choices
                    .get(&leaf.id)
                    .filter(|(previous, _)| previous.same_session(&target))
                    .map(|(_, selected)| selected.clone());
                let environment = target
                    .connection
                    .is_none()
                    .then(|| {
                        self.shell_environment
                            .as_ref()
                            .and_then(|environment| environment.as_ref().ok())
                            .cloned()
                    })
                    .flatten();
                let expected = self
                    .expected_agents
                    .remove(&leaf.id)
                    .filter(|(attachment, _)| leaf.attachment.as_ref() == Some(attachment));
                let terminal = cx.new(|cx| LiveTerminal::new(target, selected, environment, cx));
                // It opens at the end of this turn.
                if let Some((_, agent)) = expected {
                    terminal.update(cx, |terminal, _| terminal.expect_agent(agent));
                }
                cx.subscribe(
                    &terminal,
                    |browser, terminal, _: &terminal::RefreshProfile, cx| {
                        let target = &terminal.read(cx).target;
                        if let Some(connection) = &target.connection {
                            browser
                                .workspace_profiles
                                .expire_connection(&connection.connection_key());
                            cx.notify();
                        }
                    },
                )
                .detach();
                // A terminal made while panes move keeps its session's size too.
                if self.pane_motion.is_some() {
                    terminal.update(cx, |terminal, cx| terminal.hold_size(true, cx));
                }
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::Detach, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.detach_pane(&target, window, cx);
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::SignInEnded, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.close_ended_pane(&target, window, cx);
                    },
                )
                .detach();
                // What had the keys when it connected with no screen yet.
                let mut waited_from = None;
                cx.subscribe_in(
                    &terminal,
                    window,
                    move |browser, terminal, _: &terminal::Connected, window, cx| {
                        let id = terminal.read(cx).target.leaf.id.clone();
                        // A view that took the place of the one with the keys
                        // has them, and types once it has a screen.
                        if terminal.read(cx).has_focus(window, cx) {
                            terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
                        }
                        // Under Settings, a quick view with the keys, or active
                        // onboarding it waits: closing them focuses it.
                        let onboarding_active = browser
                            .onboarding
                            .as_ref()
                            .is_some_and(|(onboarding, _)| onboarding.read(cx).reveal().is_none());
                        if browser.terminal_to_focus.as_ref() == Some(&id)
                            && browser.settings.is_none()
                            && !browser.quick.keyed()
                            && !onboarding_active
                        {
                            let shown = !browser.profile_flow_here(cx)
                                && browser.keyboard_pane().is_some_and(|leaf| leaf.id == id);
                            let focused = window.focused(cx);
                            // Jump, an inline rename, the banner's code or a find bar
                            // already holding the keys keeps them across both
                            // Connected events.
                            let typing = [
                                browser.jump.as_ref().map(|jump| &jump.field),
                                browser.editing.as_ref().map(|edit| &edit.field),
                                browser.peer_edit.as_ref().map(|edit| &edit.field),
                            ]
                            .into_iter()
                            .flatten()
                            .any(|field| field.read(cx).focus.is_focused(window))
                                || browser.code_has_keys(window, cx)
                                || browser.find_has_keys(window, cx);
                            // Keys put elsewhere since, as in a field, stay there.
                            let moved = waited_from.take().is_some_and(|before| {
                                focused.is_some()
                                    && focused != before
                                    && focused != browser.navigation
                            });
                            let waits = shown
                                && browser.profile_picker.is_none()
                                && !typing
                                && !moved
                                && !terminal
                                    .update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
                            if waits {
                                waited_from = Some(focused);
                            } else {
                                browser.terminal_to_focus = None;
                            }
                        }
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::OpenTerminal, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.open_terminal(&target.leaf.id, Some(&target), window, cx);
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &crate::view::Focus, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.choose_terminal(&target, window, cx);
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::CardPressed, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        // The keys leave the pane they were in, unless the
                        // click opened the card's menu, which took them.
                        if browser.choose_terminal(&target, window, cx)
                            && !terminal.read(cx).menu_open()
                        {
                            browser.focus_selected(window, cx);
                        }
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::WordsPressed, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        // To the panel, so that Copy is of the words: a client
                        // kept after a failed switch would take the keys itself.
                        if browser.choose_terminal(&target, window, cx)
                            && let Some(focus) = &browser.navigation
                        {
                            window.focus(focus, cx);
                        }
                    },
                )
                .detach();
                cx.subscribe(
                    &terminal,
                    |browser, terminal, _: &terminal::Starting, cx| {
                        browser.terminal_to_focus = Some(terminal.read(cx).target.leaf.id.clone());
                    },
                )
                .detach();
                self.terminals.insert(leaf.id.clone(), terminal);
            }
            // A stopped Core agent's pane offers Resume and Start new.
            // A remote agent of the bound profile offers them too. Either
            // agent's pane also says when it restarts, whatever its state.
            let status = connection
                .as_ref()
                .zip(active_roster.as_ref())
                .and_then(|(connection, agents)| attached_agent(leaf, connection, agents));
            let sizing = leaf.attachment.as_ref().and_then(|attachment| {
                let connection = connection.as_ref()?;
                let remote = attachment.remote_profile.as_deref();
                if let Some(profile) = remote {
                    if profile != connection.identity().profile_id {
                        return None;
                    }
                // A session on another tmux server is not this profile's
                // agent, whatever its name.
                } else if attachment
                    .source_socket
                    .as_deref()
                    .is_some_and(|path| std::path::Path::new(path) != connection.tmux_socket())
                {
                    return None;
                }
                let roster = active_roster.as_ref();
                // A remote pane's size stays its own, as before.
                let registered = match remote {
                    Some(_) => Some(false),
                    None => roster.and_then(|r| r.registered(&attachment.session)),
                };
                let stopped = roster.is_some_and(|r| r.stopped(&attachment.session));
                // Only for one of this machine: a remote pane has its own words.
                let unheard = remote.is_none()
                    && roster.is_some_and(|r| {
                        r.runs_here(&attachment.session) && r.unheard(&attachment.session)
                    });
                let starts = roster.is_some_and(|r| r.may_start_unheard(&attachment.session));
                let unheard = unheard.then_some(starts);
                let stopped = stopped.then(|| attachment.session.clone());
                Some((stopped, registered, unheard))
            });
            if let Some(terminal) = self.terminals.get(&leaf.id) {
                let (stopped, protect_size, unheard) = sizing.unwrap_or((None, Some(false), None));
                terminal.update(cx, |terminal, cx| {
                    terminal.set_agent(stopped, protect_size, cx);
                    terminal.set_unheard(unheard, cx);
                    terminal.set_restart(status, cx);
                });
            }
        }
        let mut views_mutated = false;
        for (id, view) in shown.clone() {
            let connections = view.kind == agent_interface_model::ViewKind::Connections;
            if connections
                && self
                    .views
                    .get(&id)
                    .is_some_and(|(_, events)| !events.belongs_to(active_origin.as_ref()))
            {
                self.views.remove(&id);
                views_mutated = true;
            }
            if !self.views.contains_key(&id) {
                let Ok(connection) = active_connection.clone().unwrap_or(Err(())) else {
                    continue;
                };
                let agents = active_roster.clone().unwrap_or_default();
                let reports = view.kind == agent_interface_model::ViewKind::Reports;
                let feed = view.feed;
                let browser = cx.entity().downgrade();
                let folders: views::Folders = Rc::new(move |cx: &gpui::App| {
                    browser
                        .upgrade()
                        .map(|browser| browser.read(cx).workspace_folders())
                        .unwrap_or_default()
                });
                let pane = cx.new(|cx| match connection {
                    Some(connection) => {
                        views::ViewPane::new_bound(view, connection, agents, folders, window, cx)
                    }
                    None => views::ViewPane::new(view, folders, window, cx),
                });
                // Before the section it opens on reads: a hidden window's pane reads nothing.
                if self.window_hidden {
                    pane.read(cx).set_visible(false, false, cx);
                }
                // A pane just chosen opens on what was chosen; a saved one on
                // the feed it was left on.
                let opening = self
                    .openings
                    .remove(&id)
                    .filter(|owed| {
                        active_place
                            .as_ref()
                            .is_some_and(|(space, owner)| owed.fits(space, owner.as_ref(), reports))
                    })
                    .map(|owed| owed.opening)
                    .or_else(|| feed.map(views::Opening::Section));
                if let Some(opening) = opening {
                    pane.update(cx, |pane, cx| pane.open_on(opening, window, cx));
                    // A link can open another feed before the pane's events
                    // are heard, so that one is saved from here.
                    if pane.read(cx).view.feed != feed {
                        self.unsaved_feeds.insert(id.clone());
                        cx.defer_in(window, |browser, _, cx| browser.save_feeds(cx));
                    }
                }
                self.views
                    .insert(id.clone(), (pane, navigation_origin::ViewEvents::default()));
                views_mutated = true;
            }
            // Placed on every draw, so a profile name that loads after the
            // pane exists still reaches it.
            if connections
                && let Some((pane, _)) = self.views.get(&id)
                && let Some(name) = &active_profile_name
            {
                pane.update(cx, |pane, cx| {
                    pane.place_connections(name.as_deref(), window, cx)
                });
            }
        }
        if let Some((workspace, key, opening)) = self.peer_to_open.take()
            && let Some(layout) = &self.layout
            && let Some(space) = layout.model().workspace()
            && space.id == workspace
            && matches!(self.workspace_profiles.route(space),workspace_profiles::Route::Bound(c) if c.connection_key()==key)
        {
            if let Some(pane) = layout.model().pane()
                && pane
                    .view
                    .as_ref()
                    .is_some_and(|view| view.kind == agent_interface_model::ViewKind::Connections)
                && let Some((view, _)) = self.views.get(&pane.id)
            {
                match opening {
                    peer_inbox::Opening::Peer(selection) => {
                        view.update(cx, |v, cx| v.pick_peer(selection, cx))
                    }
                    peer_inbox::Opening::Disconnect(peer) => {
                        view.update(cx, |v, cx| v.ask_disconnect(peer, window, cx))
                    }
                    peer_inbox::Opening::Connect => {
                        view.update(cx, |v, cx| v.open_connect(window, cx))
                    }
                }
            } else if self.saving {
                self.peer_to_open = Some((workspace, key, opening));
            }
        }
        if !self.saving
            && let Some((profile, name, tab)) = self.profile_usage.take()
        {
            self.open_profile_usage(&profile, &name, tab, window, cx);
        }
        if let Some((workspace, tab)) = self.usage_to_open.take()
            && let Some(layout) = &self.layout
        {
            let shown = layout.model().selected == workspace;
            if shown && self.quick_connection().is_some() {
                self.open_usage_tab(tab, window, cx);
            } else if shown || self.saving {
                self.usage_to_open = Some((workspace, tab));
            }
        }
        // A transfer may preserve the view entity and provider, but changes the
        // workspace owning fresh events. Renew the subscription even for retained
        // hidden conversations; the old generation cannot navigate after a move.
        let origin_key = self.layout.as_ref().map(|layout| {
            (
                layout.structure_revision(),
                self.workspace_profiles.revision(),
                self.library_generation,
            )
        });
        if views_mutated || self.reconcile.view_origins_key != origin_key {
            let workspace_origins: HashMap<String, navigation_origin::Origin> = self
                .layout
                .as_ref()
                // Only retained views take an origin.
                .filter(|_| !self.views.is_empty())
                .map(|layout| {
                    layout
                        .model()
                        .workspaces
                        .iter()
                        .map(|space| (space.id.clone(), self.origin_of(space)))
                        .collect()
                })
                .unwrap_or_default();
            let retained: Vec<_> = self
                .views
                .iter()
                .map(|(id, (pane, _))| (id.clone(), pane.clone()))
                .collect();
            for (id, pane) in retained {
                let origin = self
                    .reconcile
                    .leaf_workspace
                    .get(&id)
                    .and_then(|ws_id| workspace_origins.get(ws_id).cloned())
                    .or_else(|| self.pane_navigation_origin(&id));
                let ticket = self.views.get_mut(&id).unwrap().1.refresh(origin);
                if let Some(ticket) = ticket {
                    let leaf = id.clone();
                    let events = cx.subscribe_in(
                        &pane,
                        window,
                        move |browser, sender, event, window, cx| {
                            if !browser
                                .views
                                .get(&leaf)
                                .is_some_and(|(active, _)| active == sender)
                                || !browser.views.get(&leaf).is_some_and(|(_, events)| {
                                    events.accepts(
                                        &ticket,
                                        browser.pane_navigation_origin(&leaf).as_ref(),
                                    )
                                })
                            {
                                return;
                            }
                            match event {
                                views::ViewEvent::OpenLinkBeside(link) => browser.open_beside(
                                    &leaf,
                                    Beside::Link(link.clone()),
                                    window,
                                    cx,
                                ),
                                views::ViewEvent::RunView(attachment) => browser.open_beside(
                                    &leaf,
                                    Beside::Session(attachment.clone()),
                                    window,
                                    cx,
                                ),
                                views::ViewEvent::Leave => {
                                    let view = sender.read(cx).view.clone();
                                    browser.leave_view(&leaf, &view, window, cx)
                                }
                                views::ViewEvent::Feed => {
                                    browser.unsaved_feeds.insert(leaf.clone());
                                    browser.save_feeds(cx);
                                }
                                views::ViewEvent::Connect => browser.connect_from_view(window, cx),
                                // Emitted only by quick views (Team, Access, Plans).
                                views::ViewEvent::OpenBeside(_)
                                | views::ViewEvent::WatchBrowser(_)
                                | views::ViewEvent::Decide(_) => {}
                                views::ViewEvent::Focus => {
                                    // Page IPC is asynchronous: a click notification can
                                    // arrive after a native overlay has taken focus.
                                    // Only a page shown now: not one hidden under
                                    // something, nor one an expanded pane hides, nor
                                    // in a hidden window. (Not the active window
                                    // alone: on X11 the page pressed takes the X
                                    // focus, and GPUI takes its window for inactive.)
                                    let drawn = sender.read(cx).page_shown()
                                        && !browser.web_content_occluded()
                                        && !views::ImageCover::covers(
                                            window.window_handle().window_id(),
                                            cx,
                                        )
                                        && !browser.window_hidden
                                        && browser.layout.as_ref().is_some_and(|layout| {
                                            layout.model().tab().is_some_and(|tab| {
                                                tab.tree.leaves().iter().any(|pane| pane.id == leaf)
                                                    // A draft shows the panes beside it.
                                                    && (!layout.model().focus_mode()
                                                        || browser.draft.is_some()
                                                        || tab.focus == leaf)
                                            })
                                        });
                                    if !drawn {
                                        return;
                                    }
                                    // A press on a shown page closes any open
                                    // reader bar menu, whose outside-press
                                    // listener never sees native webview clicks.
                                    for (view, _) in browser.views.values() {
                                        view.update(cx, |pane, cx| {
                                            pane.close_bar_menu(cx);
                                        });
                                    }
                                    // A press on a page beside Settings is a
                                    // press beside it: it closes Settings, or,
                                    // kept open, Settings keeps the keyboard.
                                    let had_settings = browser.settings.is_some();
                                    browser.dismiss_settings_for_page(cx);
                                    // Kept open, it takes the native keyboard back,
                                    // unless the window is not in use: a report from
                                    // a page there must not take another window's
                                    // keyboard. (On X11 a press on the page leaves
                                    // GPUI's window inactive: the page keeps the keys.)
                                    if browser.settings.is_some() {
                                        if window.is_window_active() {
                                            for (view, _) in browser.views.values() {
                                                view.read(cx).focus_native();
                                            }
                                        }
                                        return;
                                    }
                                    if had_settings {
                                        // The page pressed has the keys: what had
                                        // them before Settings does not get them back.
                                        browser.focus_before_overlay = None;
                                        browser.reset_focus = false;
                                        if let Some(focus) = &browser.navigation {
                                            window.focus(focus, cx);
                                        }
                                    }
                                    // As a press beside a quick view does, it
                                    // takes the keys from the view.
                                    browser.quick_lets_go(window, cx);
                                    if let Some(layout) = &mut browser.layout
                                        && layout.navigate_mut(|m| m.choose_pane(&leaf))
                                    {
                                        browser.leave_draft();
                                        // GPUI also handles key equivalents forwarded by
                                        // child webviews. Leave any terminal's dispatch
                                        // path without changing AppKit's first responder.
                                        if let Some(focus) = &browser.navigation {
                                            window.focus(focus, cx);
                                        }
                                        cx.notify();
                                    }
                                }
                            }
                        },
                    );
                    self.views.get_mut(&id).unwrap().1.subscription = Some(events);
                }
            }
            self.reconcile.view_origins_key = origin_key;
        }
        // A draft is drawn with the panes it stands among, expanded or not.
        let focused = self
            .layout
            .as_ref()
            .filter(|_| self.draft.is_none())
            .and_then(|layout| {
                let model = layout.model();
                model
                    .focus_mode()
                    .then(|| model.tab().map(|tab| tab.focus.clone()))
                    .flatten()
            });
        // A workspace whose profile is unavailable, or under New profile's
        // screens, shows no pane: its browsers stop being watched, and no
        // page is left drawn over what stands in their place.
        let no_panes = self.profile_content_unavailable() || self.profile_flow_here(cx);
        let shown_panes = if no_panes { &[][..] } else { &drawn[..] };
        self.follow_remote_accounts(shown_panes, focused.as_deref(), cx);
        self.sync_browser_views(shown_panes, focused.as_deref(), window, cx);
        let expanded = focused.as_deref();
        for (id, terminal) in &self.terminals {
            if terminal.read(cx).is_window_hidden() != self.window_hidden {
                let hidden = self.window_hidden;
                terminal.update(cx, |terminal, cx| terminal.set_window_hidden(hidden, cx));
            }
            if no_panes
                || !drawn_terminal_ids.contains(id.as_str())
                || expanded.is_some_and(|focused| focused != id)
            {
                if terminal.read(cx).needs_hide(cx) {
                    terminal.update(cx, |terminal, cx| terminal.hide(cx));
                }
            } else if !terminal.read(cx).is_shown() {
                terminal.update(cx, |terminal, cx| terminal.show(cx));
            }
        }
        for (id, (view, _)) in &self.views {
            // A pane the layout hides hides its document page; one hidden
            // only with the window pauses.
            let in_layout = !no_panes
                && shown_ids.contains(id.as_str())
                && expanded.is_none_or(|focused| focused == id);
            let (appeared, left) =
                view.read(cx)
                    .set_visible(!self.window_hidden && in_layout, !in_layout, cx);
            // After this frame: a view told of a change while the window
            // draws would not be drawn again.
            if appeared || left {
                let view = view.downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if appeared {
                            view.wake(cx)
                        } else {
                            view.release_images(cx)
                        }
                    });
                });
            }
        }
        // Only a pane drawn now can show an image over the window, judged
        // once each pane knows whether it shows in this frame.
        // A view in the quick view covers the window as one in a pane does.
        let covered = !self.window_hidden
            && !no_panes
            && (self.views.iter().any(|(id, (view, _))| {
                shown_ids.contains(id.as_str())
                    && expanded.is_none_or(|focused| focused == id)
                    && view.read(cx).covers_window(cx)
            }) || self
                .quick
                .shown()
                .is_some_and(|quick| quick.read(cx).covers_window(cx)));
        // No conversation behind it counts as read while an image, a quick
        // view or Settings covers it; one in the quick view itself does.
        // A quick view worked beside covers only where it lies.
        let id = window.window_handle().window_id();
        views::ImageCover::set(id, covered, cx);
        let except = self
            .settings
            .is_none()
            .then(|| self.quick.shown().map(|pane| pane.read(cx).visibility()))
            .flatten();
        let whole = self.quick.keyed() || self.settings.is_some();
        let beside = (!whole).then(|| self.quick_panel_lies()).flatten();
        views::ReadCover::set(id, whole || beside.is_some(), except, beside, cx);
        // Native child views are above GPUI drawing. Hide them while a
        // popover, an image shown over the window or a geometry gesture
        // needs that space or its pointer input.
        // A quick view's menu can reach past the panel cut out of the pages.
        // A note held is drawn over everything it passes, as a pane moved is.
        let occluded = self.web_content_occluded()
            || covered
            || self.note_dragging(cx)
            || self
                .quick
                .shown()
                .is_some_and(|quick| quick.read(cx).menu_open(cx));
        // A quick view and Settings are cut out of the pages they lie over,
        // which stay shown around them; both open, the space they span is.
        let settings = self
            .settings
            .as_ref()
            .and_then(|(settings, _)| settings.read(cx).drawn());
        let lifted = [self.quick_panel_bounds(), settings, self.peek.bounds()]
            .into_iter()
            .flatten()
            .reduce(|lifted, over| lifted.union(&over));
        let mut shown = Vec::new();
        for (view, _) in self.views.values() {
            let pane = view.read(cx);
            pane.cut_web(lifted);
            if pane.occlude_web(occluded) {
                shown.push(view.clone());
            }
        }
        // A pane drawn while its page was hidden keeps that drawing until
        // told; told now, it draws the page this frame.
        for pane in shown {
            pane.update(cx, |_, cx| cx.notify());
        }
        let empty: Vec<(String, Option<String>)> = drawn
            .iter()
            .filter(|leaf| leaf.empty && leaf.attachment.is_none())
            .filter(|leaf| !self.browser_panes.contains_key(&leaf.id))
            .map(|leaf| (leaf.id.clone(), leaf.cwd.clone()))
            .collect();
        let placement = self.selected_navigation_origin().zip(
            self.layout
                .as_ref()
                .and_then(|layout| layout.model().tab())
                .map(|tab| tab.id.clone()),
        );
        self.new_panes.retain(|id, (chooser, _)| {
            empty.iter().any(|(empty, _)| empty == id) && chooser.read(cx).placement == placement
        });
        for (id, cwd) in empty {
            if !self.new_panes.contains_key(&id) {
                let Ok(connection) = self.pane_connection(&id) else {
                    continue;
                };
                let agents = self
                    .layout
                    .as_ref()
                    .and(self.pane_workspace(&id))
                    .and_then(|space| self.workspace_agents(space))
                    .cloned()
                    .unwrap_or_default();
                if connection
                    .as_ref()
                    .is_some_and(|connection| !agents.belongs_to(connection.identity()))
                {
                    continue;
                }
                let socket = self.source.clone().and_then(Result::ok);
                let pane = id.clone();
                // A bound pane saves "/" as a placeholder; its shell starts
                // in the profile's home, so no folder is shown for it.
                let cwd = cwd.filter(|cwd| connection.is_none() || cwd != "/");
                let chooser = cx.new(|cx| {
                    let mut chooser = match connection {
                        Some(connection) => {
                            new_pane::NewPane::new_bound(pane, connection, agents, window, cx)
                                .expect("matching workspace roster")
                        }
                        None => new_pane::NewPane::new(pane, socket, window, cx),
                    };
                    chooser.placement = placement.clone();
                    chooser
                });
                let events =
                    cx.subscribe_in(&chooser, window, |browser, chooser, event, window, cx| {
                        if matches!(event, new_pane::NewPaneEvent::ServiceLine) {
                            cx.notify();
                            return;
                        }
                        if !browser
                            .new_panes
                            .get(chooser.read(cx).pane())
                            .is_some_and(|(active, _)| active == chooser)
                        {
                            return;
                        }
                        let chooser = chooser.read(cx);
                        let pane = chooser.pane().to_owned();
                        // An agent chosen here counts as gone to only once
                        // its attach is taken.
                        let went = match event {
                            new_pane::NewPaneEvent::Remote(name, ..)
                            | new_pane::NewPaneEvent::Attach(name) => chooser.went_to(name),
                            _ => None,
                        };
                        let expected = chooser
                            .connection()
                            .map_or(workspace_profiles::Owner::Standalone, |c| {
                                workspace_profiles::Owner::Bound(c.connection_key())
                            });
                        if browser.pane_owner(&pane).as_ref() != Some(&expected) {
                            return;
                        }
                        if browser.draft_pane(&pane).is_some() {
                            browser.choose_in_draft(event, went, expected, window, cx);
                            return;
                        }
                        // What opens outside the pane's own place, such as a
                        // tab, needs its workspace and tab still shown.
                        let placed = chooser.placement.as_ref().is_some_and(|(origin, tab)| {
                            browser.selected_origin_is_current(Some(origin))
                                && browser
                                    .layout
                                    .as_ref()
                                    .and_then(|layout| layout.model().tab())
                                    .is_some_and(|selected| &selected.id == tab)
                        });
                        browser.new_pane_choice(&pane, event, went, placed, window, cx);
                    });
                self.new_panes.insert(id.clone(), (chooser, events));
                if let Some(cwd) = cwd {
                    self.fill_folder(&id, cwd, cx);
                }
            }
        }
        // Only an open chooser lists them.
        let (browsers, held) = if self.new_panes.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            // It lists only what it can open: none held on another machine.
            let held = self.held_browsers(cx).iter();
            // Where a handover stands is the agents panel's to say.
            let here =
                held.filter(|held| held.here())
                    .cloned()
                    .map(|held| super::held_browsers::Held {
                        handover: None,
                        ..held
                    });
            (self.chooser_browsers(cx), here.collect::<Vec<_>>())
        };
        self.watch_service(cx);
        let service = self.service_notice(cx);
        let panel = self.panel_notice();
        let service_pane = service
            .as_ref()
            .filter(|_| !panel)
            .and_then(|_| self.service_pane(cx));
        for (id, (chooser, _)) in &self.new_panes {
            // The connections of the pane's own workspace, as its panel lists them.
            let connections = self
                .pane_workspace(id)
                .and_then(|space| self.peer_inboxes.get(&space.id))
                .and_then(|(_, inbox, _)| {
                    inbox
                        .read(cx)
                        .summary
                        .as_deref()
                        .map(views::peer_rows::entries)
                })
                .unwrap_or_default();
            let purpose = match self.draft_pane(id) {
                Some(draft) if draft.split.is_some() => new_pane::Purpose::NewPane,
                Some(_) if self.first_tab() => new_pane::Purpose::FirstTab(
                    self.layout
                        .as_ref()
                        .and_then(|layout| layout.model().workspace())
                        .map_or_else(Default::default, |space| space.name.clone().into()),
                ),
                Some(_) => new_pane::Purpose::NewTab,
                None => new_pane::Purpose::Pane,
            };
            chooser.update(cx, |chooser, cx| {
                chooser.set_service_notice(
                    service
                        .clone()
                        .filter(|_| panel || service_pane == Some(id)),
                    panel,
                    cx,
                );
                chooser.set_purpose(purpose, cx);
                chooser.set_visible(
                    !self.window_hidden
                        && !no_panes
                        && expanded.is_none_or(|focused| focused == id),
                    cx,
                );
                chooser.set_browsers(browsers.clone(), held.clone(), cx);
                chooser.set_connections(connections, cx);
            });
        }
        self.open_draft_choice(window, cx);
        if let Some(request) = self.shell_to_open.take()
            && matches!(self.pane_connection(&request.id), Ok(None))
            && let Some(layout) = &self.layout
            && let Some(tab) = layout.model().tab()
            && (!layout.model().focus_mode() || tab.focus == request.id)
            && let Some(leaf) = tab.tree.leaves().into_iter().find(|leaf| {
                leaf.id == request.id && leaf.runs_terminal() && leaf.attachment.is_none()
            })
            && let Some(terminal) = self.terminals.get(&request.id)
            && let Some(Ok(environment)) = &self.shell_environment
        {
            let environment = environment.clone();
            let leaf = leaf.clone();
            terminal.update(cx, |terminal, cx| {
                terminal.open_shell(leaf, environment, cx)
            });
        }
        if let Some(bind) = &self.first_bind
            && self.adopt_first_profile(&bind.clone(), cx)
        {
            self.first_bind = None;
        }
        self.sync_guide_binding(cx);
        self.first_run_bound(cx);
        self.unbind_removed_profile(cx);
        let sidebar = self.sidebar(window, cx);
        // As first run fades, the panel eases in from the left.
        let sidebar = match self
            .onboarding
            .as_ref()
            .and_then(|(onboarding, _)| onboarding.read(cx).reveal())
        {
            Some(reveal) => {
                let eased = gpui::ease_out_quint()(reveal);
                div()
                    .relative()
                    .flex()
                    .left(px(-design::tokens().space.s24 * (1.0 - eased)))
                    .opacity(eased)
                    .child(sidebar)
                    .into_any_element()
            }
            None => sidebar.into_any_element(),
        };
        let content = self.content(window, cx);
        let content = self.beside_profile_flow(content, cx);
        let status = self.status_bar(window, cx);
        let quick = self.quick_layer(window, cx);
        let overlay = self.popover(window, cx);
        let peek = self.peek_layer(cx);
        let t = design::tokens();
        let body = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        // On the window, not on an element: a layer over the
                        // panes, such as Settings, keeps presses from those.
                        window.on_mouse_event(
                            move |event: &gpui::MouseDownEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    press_in_app(event, window, cx);
                                }
                            },
                        );
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    resize_motion(event, window, cx);
                                }
                            },
                        );
                        window.on_mouse_event(
                            move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    resize_end(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
            .text_color(design::colors().text)
            .font_family(t.font.ui.clone())
            .text_size(t.text.row.size())
            .when_some(self.navigation.clone(), |el, focus| el.track_focus(&focus))
            // The first nine tabs show their keys while those are held.
            .on_modifiers_changed(cx.listener(
                |browser, event: &gpui::ModifiersChangedEvent, window, cx| {
                    // Told here, as the keys may be in another pane than the pointer.
                    for terminal in browser.terminals.values() {
                        terminal.update(cx, |pane, cx| pane.follow_address(window, cx));
                    }
                    let held = sidebar::numbers_held(&event.modifiers);
                    if held != browser.numbers_held {
                        browser.numbers_held = held;
                        cx.notify();
                    }
                },
            ))
            .on_action(
                cx.listener(|browser, _: &Copy, window, cx| browser.reader_edit("c", window, cx)),
            )
            .on_action(cx.listener(|browser, _: &SelectAll, window, cx| {
                browser.reader_edit("a", window, cx)
            }))
            .on_action(cx.listener(|browser, _: &GiveKeysBack, window, cx| {
                if let Some(focus) = &browser.navigation {
                    window.focus(focus, cx);
                }
            }))
            .capture_any_mouse_down(cx.listener(|browser, _, _, cx| {
                browser.clear_service_keys(cx);
                // A new press is a click until it starts a drag.
                browser.dragged_since_press = false;
                browser.close_peek(cx);
                browser.peer_click = None;
            }))
            .capture_key_up(super::held::let_go)
            // Heard last, so a terminal with the keys has had this press.
            .on_key_down(
                cx.listener(|browser, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !super::held::is_held(event) {
                        browser.escape_in_terminal = browser.terminal_has_keys(window, cx);
                    }
                }),
            )
            .capture_key_down(
                cx.listener(|browser, event: &gpui::KeyDownEvent, window, cx| {
                    browser.peer_click = None;
                    // A Start press can outlive the notice and its watch.
                    // On X11 a repeat may include a synthetic key release.
                    if browser.service_press.as_ref() == Some(&event.keystroke.key) {
                        if super::held::is_held(event) {
                            cx.stop_propagation();
                            return;
                        }
                        browser.service_press = None;
                    }
                    if event.keystroke.key == "escape" {
                        if !super::held::is_held(event) {
                            browser.escape_in_terminal = false;
                        } else if !browser.escape_in_terminal
                            && browser.terminal_has_keys(window, cx)
                        {
                            // Held on from what it closed over the terminal.
                            cx.stop_propagation();
                            return;
                        }
                    }
                    if browser
                        .peer_edit
                        .as_ref()
                        .is_some_and(|e| e.field.read(cx).focus.is_focused(window))
                    {
                        return;
                    }
                    // Settings and the profile picker have the keyboard.
                    if browser.profile_picker.is_some() || browser.settings.is_some() {
                        return;
                    }
                    // First run has the keyboard until it fades.
                    if browser
                        .onboarding
                        .as_ref()
                        .is_some_and(|(onboarding, _)| onboarding.read(cx).reveal().is_none())
                    {
                        return;
                    }
                    // Escape leaves the status row's editor.
                    if event.keystroke.key == "escape" && browser.editing_status_row() {
                        browser.finish_status_row(cx);
                        cx.stop_propagation();
                        return;
                    }
                    if let Some(drag) = &mut browser.pane_drag
                        && drag.dragging
                    {
                        drag.cancel();
                        if let Some(motion) = &mut browser.pane_motion {
                            motion.release();
                        }
                        cx.notify();
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            return;
                        }
                    }
                    if browser.resize.as_ref().is_some_and(|drag| drag.dragging) {
                        browser.resize = None;
                        cx.notify();
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            return;
                        }
                    }
                    // Escape lets go of a dragged tab or workspace where it began.
                    if event.keystroke.key == "escape" && cx.has_active_drag() {
                        browser.reorder_target = None;
                        cx.stop_active_drag(window);
                        cx.stop_propagation();
                        return;
                    }
                    if browser.editing.is_some() {
                        return;
                    }
                    let key = &event.keystroke;
                    // The jump field keeps typing and editing; arrows move its
                    // highlight unless an input method is composing. Only a
                    // shortcut that moves focus elsewhere closes Jump first.
                    if let Some(jump) = &browser.jump {
                        let command = shortcuts::command_over_page(key);
                        let numbered = if cfg!(target_os = "macos") {
                            key.modifiers.platform
                                && !key.modifiers.control
                                && key.key.parse::<u8>().is_ok()
                        } else {
                            shortcuts::numbered(key).is_some()
                        };
                        if command == Some(shortcuts::Command::Jump) {
                            // Falls through: the command closes Jump again.
                        } else if command.is_some() || numbered {
                            browser.close_jump(window, cx);
                        } else {
                            if !key.modifiers.modified() && !jump.composing(cx) {
                                let step = match key.key.as_str() {
                                    "up" => Some(-1),
                                    "down" => Some(1),
                                    _ => None,
                                };
                                if let Some(step) = step {
                                    browser.jump_move(step, cx);
                                    cx.stop_propagation();
                                }
                            }
                            return;
                        }
                    }
                    // One in another pane leaves the find bar its keys.
                    let finding = browser.find_has_keys(window, cx);
                    if let Some(chooser) = browser.chooser.as_ref().filter(|_| !finding) {
                        if key.key == "escape" && !chooser.view.read(cx).composing(cx) {
                            browser.chooser = None;
                            if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        if chooser.view.read(cx).composing(cx) {
                            return;
                        }
                    }
                    if browser.menu_open() && key.key == "escape" {
                        browser.dismiss_menus(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    // A quick view with the keys has them before the panes
                    // under it; Escape closes it once it has none of its
                    // own to close.
                    if browser.quick.keyed() {
                        let navigating = browser.reader_has_keys(window, cx);
                        let escape = key.key == "escape" && !key.modifiers.modified();
                        if !navigating && !browser.quick.has_keys(window, cx) {
                            // Something under or beside the view took the
                            // keys, as a terminal opened from the sidebar:
                            // it keeps them, and the view stays open.
                            browser.quick_lets_go(window, cx);
                        } else {
                            if shortcuts::command_for(key) == Some(shortcuts::Command::Find)
                                && browser.quick.shown().is_some_and(|quick| {
                                    quick.update(cx, |view, cx| view.open_find(window, cx))
                                })
                            {
                                cx.stop_propagation();
                                return;
                            }
                            if navigating
                                && shortcuts::command_over_page(key).is_none()
                                && !(super::held::is_held(event) && escape)
                                && browser.quick.shown().is_some_and(|quick| {
                                    quick.update(cx, |view, cx| view.key(key, window, cx))
                                })
                            {
                                cx.stop_propagation();
                                return;
                            }
                            // A field in the view takes its own Escape; a
                            // held Escape's repeats never close the view.
                            if escape && navigating {
                                if !super::held::is_held(event) {
                                    browser.close_quick(cx);
                                }
                                cx.stop_propagation();
                                return;
                            }
                            // Close closes the view alone; another command
                            // acts on the panes, the view staying open
                            // without the keys; any other key stays with
                            // the view, never reaching the panes under it.
                            let command = shortcuts::command_over_page(key);
                            if command == Some(shortcuts::Command::ClosePane) {
                                browser.close_quick(cx);
                                cx.stop_propagation();
                                return;
                            } else if command.is_some() || shortcuts::numbered(key).is_some() {
                                browser.quick_keys_for_command(window, cx);
                            } else {
                                return;
                            }
                        }
                    }
                    // Escape restores the pane layout before the reader or terminal
                    // handles it. Open dialogs and menus retain their own Escape above.
                    // A draft's finder has its own Escape.
                    if key.key == "escape"
                        && !key.modifiers.modified()
                        && browser.draft.is_none()
                        && (browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                            || browser.terminal_has_keys(window, cx)
                            || browser.browser_views.values().any(|view| {
                                let view = view.read(cx);
                                view.has_focus(window) && !view.composing()
                            }))
                        && let Some(layout) = &mut browser.layout
                        && layout.model().focus_mode()
                    {
                        // Held on, it has closed what lay over the pane.
                        if !super::held::is_held(event) {
                            layout.model_mut().set_focus_mode(false);
                            browser.pane_drag = None;
                        }
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let command = shortcuts::command_for(key);
                    if browser.service_key(event, window, cx) {
                        browser.service_press = Some(key.key.clone());
                        cx.stop_propagation();
                        return;
                    }
                    if command.is_some() || shortcuts::numbered(key).is_some() {
                        browser.leave_ended_code(window, cx);
                    }
                    let handled = match command {
                        Some(shortcuts::Command::ClosePane) => {
                            browser.close_pane(window, cx);
                            true
                        }
                        Some(shortcuts::Command::CloseTab) => {
                            browser.close_tab(window, cx);
                            true
                        }
                        Some(shortcuts::Command::Detach) => {
                            browser.detach_focused(window, cx);
                            true
                        }
                        Some(shortcuts::Command::NewWorkspace) => {
                            browser.begin_workspace(window, cx);
                            true
                        }
                        Some(shortcuts::Command::NewTab) => {
                            let target = browser.creation_target();
                            browser.begin_draft(None, target.as_ref(), window, cx);
                            true
                        }
                        Some(shortcuts::Command::SplitRight) => {
                            let target = browser.creation_target();
                            browser.begin_draft(
                                Some(Direction::Right),
                                target.as_ref(),
                                window,
                                cx,
                            );
                            true
                        }
                        Some(shortcuts::Command::SplitBelow) => {
                            let target = browser.creation_target();
                            browser.begin_draft(
                                Some(Direction::Below),
                                target.as_ref(),
                                window,
                                cx,
                            );
                            true
                        }
                        Some(shortcuts::Command::Attach) => {
                            if let Some(pane) = browser
                                .layout
                                .as_ref()
                                .and_then(|layout| layout.model().pane())
                                .map(|pane| pane.id.clone())
                            {
                                browser.open_attach(&pane, window, cx);
                            }
                            true
                        }
                        Some(shortcuts::Command::RenameTab) => {
                            browser.begin_name(true, window, cx);
                            true
                        }
                        Some(shortcuts::Command::RenameWorkspace) => {
                            browser.begin_name(false, window, cx);
                            true
                        }
                        Some(shortcuts::Command::Jump) => {
                            // Open under the panel's workspace block, as its
                            // own menu does; folded, the panel draws none.
                            let t = design::tokens();
                            let block = browser.workspace_block_bounds.get();
                            let below = match block.filter(|_| !browser.railed()) {
                                Some(drawn) => drawn.bottom() + px(t.space.s4),
                                None => px(window_controls::caption_height(window, cx)
                                    + browser.sidebar_top(window)
                                    + t.size.workspace_tile
                                    + t.size.workspace_block_padding * 2.0
                                    + t.space.s8),
                            };
                            browser.open_jump(point(px(t.space.s12), below), window, cx);
                            true
                        }
                        Some(shortcuts::Command::Find) => {
                            let pane = browser.keyboard_pane().map(|leaf| leaf.id.clone());
                            // Only in what is drawn.
                            let chosen_for = browser
                                .chooser
                                .as_ref()
                                .map(|chooser| &chooser.destination.pane);
                            let pane = pane.filter(|pane| {
                                !browser.profile_flow_here(cx) && chosen_for != Some(pane)
                            });
                            let view = pane.as_ref().and_then(|pane| browser.views.get(pane));
                            if let Some(view) = view.map(|(view, _)| view.clone()) {
                                view.update(cx, |view, cx| view.open_find(window, cx))
                            } else if let Some(terminal) =
                                pane.and_then(|pane| browser.terminals.get(&pane).cloned())
                            {
                                terminal.update(cx, |terminal, cx| terminal.open_find(window, cx));
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    if handled {
                        for (view, _) in browser.views.values() {
                            view.read(cx).focus_native();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    if command.is_none()
                        && browser.chooser.is_none()
                        && browser.tab_menu.is_none()
                        && browser.agent_menu.is_none()
                        && browser.peer_menu.is_none()
                        && browser.account_menu.is_none()
                        && browser.presence_menu.is_none()
                        && !browser.workspace_menu
                        && !browser.icon_picker
                        && browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                        && !browser.profile_flow_here(cx)
                        && let Some(pane) = browser
                            .keyboard_pane()
                            .filter(|leaf| leaf.empty && leaf.attachment.is_none())
                            .map(|leaf| leaf.id.clone())
                        && let Some((chooser, _)) = browser.new_panes.get(&pane)
                        && chooser.update(cx, |chooser, cx| {
                            chooser.key(event, cx) || chooser.type_into(key, window, cx)
                        })
                    {
                        cx.stop_propagation();
                        return;
                    }
                    if command.is_none()
                        && browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                        && !browser.profile_flow_here(cx)
                        && let Some(pane) = browser.keyboard_pane().map(|leaf| leaf.id.clone())
                        && let Some((view, _)) = browser.views.get(&pane)
                        // A held Escape's repeats never step out of a view
                        // or confirm leaving it.
                        && !(super::held::is_held(event) && key.key == "escape")
                        && view.update(cx, |view, cx| view.key(key, window, cx))
                    {
                        cx.stop_propagation();
                        return;
                    }
                    // A command given to these keys goes first.
                    if command.is_none()
                        && browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                        && browser.copy_words(key, cx)
                    {
                        cx.stop_propagation();
                        return;
                    }
                    let sidebar = command == Some(shortcuts::Command::FocusPanel);
                    let navigated = browser
                        .layout
                        .as_mut()
                        .is_some_and(|layout| layout.navigate_mut(|m| navigate_key(m, key)));
                    if navigated {
                        browser.leave_draft();
                    }
                    if sidebar || navigated {
                        // Keyboard navigation needs the same native responder
                        // handoff as a click outside the HTML document.
                        for (view, _) in browser.views.values() {
                            view.read(cx).focus_native();
                        }
                        if navigated {
                            browser.focus_selected(window, cx);
                        } else if let Some(focus) = &browser.navigation {
                            window.focus(focus, cx);
                            if let Some(watch) = &mut browser.service_watch {
                                watch.focus_panel(cx);
                            }
                        }
                        browser.close_menus();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .children(band)
            .children(self.ended_code_keys())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    // The status row sits under the panes, beside the panel.
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(self.home_line())
                            .child(content)
                            .child(status)
                            .children(quick),
                    ),
            )
            .children(peek)
            .children(overlay)
            .children(
                self.onboarding
                    .as_ref()
                    .map(|(onboarding, _)| onboarding.clone()),
            )
            // Its place is in the window, whose own title bar is over this.
            .children(
                arriving_card.map(|card| card.mt(px(-window_controls::caption_height(window, cx)))),
            )
            .children(
                // Deferred above the panes' own popovers and the image
                // viewer, which a shortcut opening Settings leaves open.
                self.settings.as_ref().map(|(view, _)| {
                    gpui::deferred(settings_window::layer(view.clone(), window, cx))
                        .with_priority(3)
                }),
            )
            // Last painted means first in the bubble phase. Let every button
            // clear its press in capture before suppressing drag-generated clicks.
            // The panes' pages are placed by now, above all that GPUI draws:
            // the tooltip of this frame is cut out of those it lies over.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        let tip = components::take_tip(window);
                        if let Some(browser) = pages.upgrade() {
                            for (view, _) in browser.read(cx).views.values() {
                                view.read(cx).cut_tip(tip);
                            }
                        }
                        window.on_mouse_event(
                            move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase.bubble() {
                                    pane_drag_end(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .size_full(),
            );
        // The window, caption included, so a pane's corners find its colour
        // where they stand.
        window_controls::frame(body, "Agent Interface", window, cx).bg(components::window_fill())
    }
}

// Navigation changes this window's selection only. An unavailable terminal keeps
// focus on navigation; no keys are queued for a future connection.
pub(super) fn navigate_key(
    model: &mut agent_interface_model::Layout,
    key: &gpui::Keystroke,
) -> bool {
    // Numbered selection stays fixed; other navigation comes from settings.
    if let Some((number, workspace)) = shortcuts::numbered(key) {
        if workspace {
            model.choose_workspace_number(number);
        } else {
            model.choose_tab_number(number);
        }
        return true;
    }
    match shortcuts::command_for(key) {
        Some(shortcuts::Command::NextPane) => {
            model.next_pane(1);
        }
        Some(shortcuts::Command::PreviousPane) => {
            model.next_pane(-1);
        }
        Some(shortcuts::Command::NextTab) => {
            model.next_tab(1);
        }
        Some(shortcuts::Command::PreviousTab) => {
            model.next_tab(-1);
        }
        Some(shortcuts::Command::NextWorkspace) => {
            model.next_workspace(1);
        }
        Some(shortcuts::Command::PreviousWorkspace) => {
            model.next_workspace(-1);
        }
        Some(shortcuts::Command::FocusPane) => {
            if model.pane().is_some() {
                model.set_focus_mode(!model.focus_mode());
            }
        }
        _ => return false,
    }
    true
}

impl Browser {
    /// Open what was chosen in the empty pane `pane`. `placed`: its
    /// workspace and tab are still shown, as what opens outside the pane's
    /// own place, such as a tab, needs.
    pub(super) fn new_pane_choice(
        &mut self,
        pane: &str,
        event: &new_pane::NewPaneEvent,
        went: Option<(String, String)>,
        placed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let browser = self;
        let pane = pane.to_owned();
        match event {
            new_pane::NewPaneEvent::OpenTerminal => {
                browser.open_terminal_in_empty(&pane, window, cx)
            }
            new_pane::NewPaneEvent::Remote(name, remote, registration) => {
                if browser.attach_into(&pane, name, Some(remote.clone()), window, cx) {
                    let attachment = agent_interface_model::Attachment {
                        remote_profile: Some(remote.clone()),
                        session: name.clone(),
                        source_socket: None,
                    };
                    let agent = registration.clone().map(terminal::Expected::Registered);
                    browser.expect_agent(&pane, attachment, agent);
                    if let Some((profile, agent)) = went.as_ref() {
                        recent_agents::went_to(profile, agent);
                    }
                }
            }
            new_pane::NewPaneEvent::Attach(name) => {
                if browser.attach_into(&pane, name, None, window, cx)
                    && let Some((profile, agent)) = went.as_ref()
                {
                    recent_agents::went_to(profile, agent);
                }
            }
            // Routed by the shown workspace's roster, so
            // only while the pane's workspace is shown.
            new_pane::NewPaneEvent::Browser(..) | new_pane::NewPaneEvent::HeldBrowser(..)
                if !placed => {}
            new_pane::NewPaneEvent::HeldBrowser(id, since) => {
                browser.open_held_browser(id, since, Some(&pane), None, window, cx)
            }
            new_pane::NewPaneEvent::Browser(kind, agent) => {
                match browser.browser_route(*kind, agent) {
                    Some(own_browsers::BrowserRoute::Recorded) => {
                        browser.open_own_browser(*kind, agent, Some(&pane), None, window, cx)
                    }
                    Some(own_browsers::BrowserRoute::Session) => {
                        browser.show_agent_browser_in(&pane, agent, cx)
                    }
                    // A profile's roster not read yet: no
                    // session file stands in for its record.
                    None => {}
                }
            }
            new_pane::NewPaneEvent::Swarm {
                initiator,
                name,
                members,
            } => {
                if !placed {
                    return;
                }
                let target = browser.creation_target();
                browser.open_swarm_tab(
                    (initiator.as_str(), name.as_str(), members.as_slice()),
                    target.as_ref(),
                    window,
                    cx,
                );
            }
            new_pane::NewPaneEvent::Connections(selection) => {
                if placed {
                    browser.open_connections_choice(selection, Some(&pane), window, cx);
                }
            }
            new_pane::NewPaneEvent::OpenView(view) => {
                browser.open_view(&pane, view.clone(), window, cx);
            }
            new_pane::NewPaneEvent::OpenSection(section) => {
                browser.open_workspace_on(&pane, views::Opening::Section(*section), window, cx)
            }
            new_pane::NewPaneEvent::OpenLink(link) => {
                browser.open_workspace_on(&pane, views::Opening::Link(link.clone()), window, cx)
            }
            // Offered only by the draft of a workspace without tabs.
            new_pane::NewPaneEvent::StartOrchestrator => {}
            // A saved empty pane is closed as any pane is.
            new_pane::NewPaneEvent::Dismiss | new_pane::NewPaneEvent::ServiceLine => {}
        }
    }
    /// Choose the pane of the terminal at `target`, which took the keys or
    /// whose card was pressed; false when the shown tab has it no more.
    fn choose_terminal(
        &mut self,
        target: &terminal::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let expected = target
            .connection
            .as_ref()
            .map(|c| workspace_profiles::Owner::Bound(c.connection_key()))
            .unwrap_or(workspace_profiles::Owner::Standalone);
        if self.pane_owner(&target.leaf.id).as_ref() != Some(&expected) {
            return false;
        }
        let in_tab = self.layout.as_ref().is_some_and(|layout| {
            layout.model().tab().is_some_and(|tab| {
                tab.tree
                    .leaves()
                    .iter()
                    .any(|leaf| target.matches_leaf(leaf))
            })
        });
        if !in_tab {
            return false;
        }
        // A terminal that took the keys, as by a right click or a file
        // dropped on it, is chosen over a draft beside it.
        self.leave_draft();
        if let Some(layout) = &mut self.layout {
            layout.navigate_mut(|m| m.choose_pane(&target.leaf.id));
            for (view, _) in self.views.values() {
                view.read(cx).focus_native();
            }
            cx.notify();
        }
        // It has the keys now, not a quick view open beside it.
        self.quick_lets_go(window, cx);
        true
    }

    /// Give the keys to the selected pane: its chooser or connected
    /// terminal, whose taking them it returns; else to the panel, which
    /// passes them to a view. New profile's screen over the panes takes
    /// them itself, and keeps them in the field that has them.
    pub(super) fn focus_selected(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.profile_flow_here(cx)
            && let Some((flow, _)) = &self.profile_flow
        {
            let flow = flow.read(cx);
            if !flow.has_keys(window, cx) {
                window.focus(&flow.focus_handle(cx), cx);
            }
            return false;
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        let Some(leaf) = self.keyboard_pane() else {
            return false;
        };
        if let Some(chooser) = self
            .chooser
            .as_ref()
            .filter(|chooser| chooser.destination.pane == leaf.id)
        {
            let focus = chooser.view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            return false;
        }
        self.terminals
            .get(&leaf.id)
            .filter(|terminal| terminal.read(cx).target.matches_leaf(leaf))
            .cloned()
            .is_some_and(|terminal| {
                terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx))
            })
    }

    /// Its window came back in front, and X gave the focus to the window alone:
    /// a page pressed before goes on with the keys. Only after a moment: a press
    /// that brought the window back is heard after the focus is, and where it
    /// lands decides. A focus given meanwhile would be newer to X than the press,
    /// which drops the focus that press asks for.
    #[cfg(target_os = "linux")]
    fn refocus_page(window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |browser, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            let _ = browser.update_in(cx, |browser, window, cx| {
                if let Some(view) = browser.page_to_refocus(window, cx) {
                    view.read(cx).refocus_native();
                }
            });
        })
        .detach();
    }

    /// The view whose pressed page goes on with the keys in this window. None
    /// when the app brought the window forward for something else in it: another
    /// pane, a quick view or a question.
    #[cfg(target_os = "linux")]
    pub(super) fn page_to_refocus(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> Option<&gpui::Entity<views::ViewPane>> {
        if !window.is_window_active() || window.has_active_prompt() || self.quick.keyed() {
            return None;
        }
        let (view, _) = self.views.get(&self.keyboard_pane()?.id)?;
        view.read(cx).page_pressed().then_some(view)
    }

    fn terminal_has_keys(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.terminals
            .values()
            .any(|terminal| terminal.read(cx).has_focus(window, cx))
    }

    /// Whether what is typed goes into a find bar.
    fn find_has_keys(&self, window: &Window, cx: &Context<Self>) -> bool {
        let mut terminals = self.terminals.values();
        let mut views = self.views.values();
        terminals.any(|terminal| terminal.read(cx).finds(window, cx))
            || views.any(|(view, _)| view.read(cx).finds(window, cx))
    }

    /// Put the keyboard where it belongs once something moved it: in an
    /// open overlay; after Settings or a quick view closed, back with what
    /// had it before (or a terminal that connected under it) while that
    /// pane is still selected and it is still drawn; else New profile's
    /// screen where it is shown; else the panel.
    pub(super) fn give_keys_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_pane_id();
        let closed = (self.settings.is_none() && !self.quick.keyed())
            .then(|| self.focus_before_overlay.take())
            .flatten();
        let closing = closed.is_some();
        // A find bar that had them goes before the terminal that waits for them.
        let held = closed.as_ref().and_then(|(focus, _)| focus.upgrade());
        let finding = held.is_some_and(|held| {
            let mut terminals = self.terminals.values();
            terminals.any(|terminal| terminal.read(cx).find_field(cx).as_ref() == Some(&held))
        });
        if finding {
            self.terminal_to_focus = None;
        }
        let waiting = closed
            .as_ref()
            .filter(|_| !self.profile_flow_here(cx))
            .and(self.terminal_to_focus.as_ref())
            .filter(|id| selected.as_ref() == Some(*id))
            .and_then(|id| self.terminals.get(id))
            .cloned();
        let previous = closed
            .filter(|(_, pane)| waiting.is_none() && *pane == selected)
            .and_then(|(focus, _)| focus.upgrade())
            // Beside New profile's screen the panel only held them for a menu.
            .filter(|focus| !self.profile_flow_here(cx) || self.navigation.as_ref() != Some(focus));
        if let Some((settings, _)) = &self.settings {
            let focus = settings.read(cx).focus_handle();
            if !focus.contains_focused(window, cx) {
                window.focus(&focus, cx);
            }
        } else if let Some((picker, _)) = &self.profile_picker {
            let focus = picker.read(cx).focus_handle(cx);
            // Preserve a focused input inside the active overlay while
            // restoring only a missing/outside focus after layout updates.
            if !focus.contains_focused(window, cx) {
                window.focus(&focus, cx);
            }
        } else if let Some((onboarding, _)) = self
            .onboarding
            .as_ref()
            .filter(|(onboarding, _)| onboarding.read(cx).reveal().is_none())
        {
            // First run covers the window and keeps the focus it placed,
            // until it starts to fade. Settings over it gives it back.
            if let Some(focus) = previous {
                window.focus(&focus, cx);
            }
            if closing && let Some(focus) = onboarding.read(cx).wants_keys(window, cx) {
                window.focus(&focus, cx);
            }
        } else if self
            .editing
            .as_ref()
            .is_some_and(|edit| edit.field.read(cx).focus.is_focused(window))
            || self
                .jump
                .as_ref()
                .is_some_and(|jump| jump.field.read(cx).focus.is_focused(window))
        {
            // A name or Jump query being typed keeps the keys. Losing them
            // cancels a rename and leaves an open Jump unable to take input.
        } else if self.code_has_keys(window, cx) {
            // So does the one-time code in Pro's banner, also after its
            // sign-in ended and the field went: nothing else may be given it.
        } else if let Some(terminal) = waiting {
            // The panel holds the keyboard until the terminal can.
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            if terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx)) {
                self.terminal_to_focus = None;
            }
        } else if self.quick.has_keys(window, cx) {
            // A field typed into in a quick view keeps the keys.
        } else if let Some(focus) = self.quick.notes_focus(cx) {
            // The notes pad takes no keys through the panel: its text does,
            // as when Settings over it closes.
            window.focus(&focus, cx);
        } else {
            // What had the keys may have gone since it was saved.
            let restored = previous.is_some_and(|focus| {
                window.focus(&focus, cx);
                self.navigation
                    .as_ref()
                    .is_some_and(|navigation| navigation.contains_focused(window, cx))
            });
            if !restored {
                let takes = if self.profile_flow_here(cx) {
                    // Its screen does, unless a quick view or a menu over it
                    // has the keys, which reach those through the panel.
                    !self.quick.keyed() && !self.menu_open()
                } else {
                    // Left selected by a pane that closed: it has the keys
                    // at once when connected, else as it connects.
                    self.terminal_to_focus.is_some() && self.terminal_to_focus == selected
                };
                if takes {
                    if self.focus_selected(window, cx) {
                        self.terminal_to_focus = None;
                    }
                } else if let Some(focus) = &self.navigation {
                    window.focus(focus, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::desktop::tests::BrowserHarness;
    use agent_interface_roster::Snapshot;
    use gpui::TestAppContext;

    #[gpui::test]
    fn terminal_is_hidden_while_profile_flow_covers_workspace(cx: &mut TestAppContext) {
        let (harness, mut vcx) =
            BrowserHarness::start(Some("render-profile-flow"), false, Snapshot::default(), cx);
        harness.wait_until(&mut vcx, |browser| !browser.terminals.is_empty());
        vcx.refresh().unwrap();

        let pane_id = harness
            .window
            .read_with(&vcx, |browser, cx| {
                let (id, terminal) = browser.terminals.iter().next().unwrap();
                assert!(
                    terminal.read(cx).is_shown(),
                    "live terminal should be shown before profile flow opens"
                );
                id.clone()
            })
            .unwrap();

        let client = crate::profiles::Client::for_test(
            "/usr/bin/false".into(),
            harness.dir.path().to_owned(),
            Vec::new(),
        );
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.profile_client = Some(Ok(client));
                browser.open_profile_flow(String::new(), window, cx);
                assert!(browser.profile_flow_here(cx));
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        let still_shown = harness
            .window
            .read_with(&vcx, |browser, cx| {
                browser.terminals[&pane_id].read(cx).is_shown()
            })
            .unwrap();
        // The flow knows whether it shows: a sign-in in it stops looking at
        // the clipboard behind another workspace.
        let shown = harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                let flow = browser.profile_flow.as_ref().unwrap().0.clone();
                assert!(flow.read(cx).shown.get());
                let model = browser.layout.as_mut().unwrap().model_mut();
                let here = model.selected.clone();
                model.add_workspace("Elsewhere".into());
                let elsewhere = std::mem::replace(&mut model.selected, here);
                flow.update(cx, |flow, _| flow.home = Some(elsewhere));
                cx.notify();
                flow.read(cx).shown.clone()
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert!(!shown.get());
        harness.close(&mut vcx);

        assert!(
            !still_shown,
            "terminal must be hidden while profile_flow_here(cx) covers the workspace"
        );
    }
}
