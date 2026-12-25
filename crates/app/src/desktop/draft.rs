//! A new tab or pane while its finder is open. Nothing is saved until a
//! choice is made: the draft is drawn as a pane of its own, and the choice
//! makes the tab or split with that very pane, then opens what was chosen in
//! it. Escape, or a change of selection, drops the draft and leaves the
//! layout as it was. A workspace without tabs shows its first tab's draft.

use agent_interface_model::{Direction, Leaf, Node};
use gpui::{App, Context, Window};

use super::{
    Browser, creation_origin::Target, layout_edit::Create, new_pane::NewPaneEvent,
    workspace_profiles::Owner,
};

pub(super) struct Draft {
    /// The pane it becomes: an empty one with an identity of its own.
    pub(super) leaf: Leaf,
    /// Beside the selected pane, or `None` for a new tab.
    pub(super) split: Option<Direction>,
    /// The selection it was begun from; it is dropped once that changes.
    target: Target,
}

/// A choice made in a draft, opened in its pane once the save has made it.
pub(super) struct Choice {
    pane: String,
    event: NewPaneEvent,
    /// The profile and agent that count as gone to once its attach is taken.
    went: Option<(String, String)>,
    owner: Owner,
}

impl Browser {
    /// Open the finder for a new tab, or for a pane beside the selected one.
    pub(super) fn begin_draft(
        &mut self,
        split: Option<Direction>,
        target: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        let Some(target) = target.filter(|target| self.creation_is_current(target)) else {
            self.save_notice =
                Some("The destination changed. Choose New tab or Split again.".into());
            cx.notify();
            return;
        };
        let Some(cwd) = self.launch_directory() else {
            self.save_notice = Some("Cannot read the launch directory as text.".into());
            cx.notify();
            return;
        };
        // A split needs a pane to stand beside; without one it is a tab.
        let split = split.filter(|_| {
            self.layout
                .as_ref()
                .is_some_and(|layout| layout.model().pane().is_some())
        });
        // A split starts where the pane beside it is, as its creation does:
        // where it was saved until its shell says where it is now.
        let beside = split
            .and_then(|_| self.layout.as_ref()?.model().pane())
            .cloned();
        let cwd = beside
            .as_ref()
            .and_then(|leaf| leaf.cwd.clone())
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(cwd);
        let leaf = Leaf::new(cwd, true);
        if let Some(beside) = beside.filter(|leaf| leaf.runs_terminal()) {
            self.follow_beside(beside, leaf.id.clone(), cx);
        }
        self.draft = Some(Draft {
            leaf,
            split,
            target: target.clone(),
        });
        self.editing = None;
        self.chooser = None;
        // Nothing stays over the finder to keep its keys from it.
        self.close_menus();
        self.quick_keys_for_command(window, cx);
        // The finder takes the keys: a terminal still connecting must not
        // take them back when it connects.
        self.terminal_to_focus = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Read where the shell of `beside` is now, off the UI thread, and show
    /// it on draft `pane`'s terminal row while that draft is open.
    fn follow_beside(&self, beside: Leaf, pane: String, cx: &mut Context<Self>) {
        let (profile_shells, directory) = (self.profile_shells(), self.directory.clone());
        let bound = profile_shells.is_some();
        let read = cx.background_executor().spawn(async move {
            super::layout_edit::live_directory(
                &beside,
                profile_shells.as_deref(),
                directory.as_deref(),
            )
        });
        cx.spawn(async move |this, cx| {
            let Some(cwd) = read.await.filter(|cwd| !cwd.is_empty()) else {
                return;
            };
            let _ = this.update(cx, |browser, cx| {
                let Some(draft) = browser.draft.as_mut().filter(|draft| draft.leaf.id == pane)
                else {
                    return;
                };
                draft.leaf.cwd = Some(cwd.clone());
                // A bound shell in "/" starts in the profile's home: no
                // folder is shown for it, nor the one read before.
                if bound && cwd == "/" {
                    if let Some((chooser, _)) = browser.new_panes.get(&pane) {
                        chooser.update(cx, |chooser, cx| {
                            chooser.ask_folder(cwd);
                            cx.notify();
                        });
                    }
                    return;
                }
                browser.fill_folder(&pane, cwd, cx);
            });
        })
        .detach();
    }

    /// Show `cwd` with its branch on pane `pane`'s terminal row, read off
    /// the UI thread: a folder on a slow disk must not hold the window.
    pub(super) fn fill_folder(&self, pane: &str, cwd: String, cx: &mut Context<Self>) {
        let Some((chooser, _)) = self.new_panes.get(pane) else {
            return;
        };
        chooser.update(cx, |chooser, cx| {
            chooser.ask_folder(cwd.clone());
            cx.notify();
        });
        let chooser = chooser.downgrade();
        let line = cx.background_executor().spawn({
            let cwd = cwd.clone();
            async move { super::new_pane::folder_line(&cwd, std::env::home_dir().as_deref()) }
        });
        cx.spawn(async move |_, cx| {
            let line = line.await;
            let _ = chooser.update(cx, |chooser, cx| {
                chooser.set_folder(&cwd, line);
                cx.notify();
            });
        })
        .detach();
    }

    /// Drop the draft; the first tab's stays while its workspace has none.
    pub(super) fn drop_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if self.draft.is_none() || self.first_tab() {
            return false;
        }
        self.draft = None;
        self.reset_focus = true;
        cx.notify();
        true
    }

    /// Before drawing: drop a draft whose selection changed, as its own
    /// save does once it lands, and show the first tab's draft in a
    /// workspace without tabs.
    pub(super) fn sync_draft(&mut self, window: &Window, cx: &App) {
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| !self.creation_is_current(&draft.target))
            && let Some(draft) = self.draft.take()
        {
            // Keys typed into its finder go back to the panes; a pane
            // clicked away to keeps them.
            self.reset_focus |= self
                .new_panes
                .get(&draft.leaf.id)
                .is_some_and(|(chooser, _)| chooser.read(cx).has_keys(window, cx));
        }
        let tabless = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.tabs.is_empty());
        // First run and the profile flow cover the window: nothing under
        // them looks for sessions yet.
        let covered = self
            .onboarding
            .as_ref()
            .is_some_and(|(onboarding, _)| onboarding.read(cx).reveal().is_none())
            || self.profile_flow_here(cx);
        if self.draft.is_none()
            && tabless
            && !covered
            && !self.profile_content_unavailable()
            && let Some(target) = self.creation_target()
            && let Some(cwd) = self.launch_directory()
        {
            self.draft = Some(Draft {
                leaf: Leaf::new(cwd, true),
                split: None,
                target,
            });
        }
    }

    /// Whether the draft is the first tab of a workspace without tabs.
    pub(super) fn first_tab(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.split.is_none())
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.model().tab().is_none())
    }

    /// The draft's pane, if its identity is `pane`.
    pub(super) fn draft_pane(&self, pane: &str) -> Option<&Draft> {
        self.draft.as_ref().filter(|draft| draft.leaf.id == pane)
    }

    /// The panes drawn in place of the selected tab's while a draft shows.
    pub(super) fn draft_tree(&self) -> Option<Node> {
        let draft = self.draft.as_ref()?;
        let Some(direction) = draft.split else {
            return Some(Node::Leaf(draft.leaf.clone()));
        };
        let tab = self.layout.as_ref()?.model().tab()?;
        let mut tree = tab.tree.clone();
        tree.split_at(&tab.focus, direction, draft.leaf.clone())
            .then_some(tree)
    }

    /// Leave the draft for what a command or a click goes to instead; the
    /// first tab's stays while its workspace has none.
    pub(super) fn leave_draft(&mut self) {
        if !self.first_tab() {
            self.draft = None;
        }
    }

    /// A choice in the draft's finder: make its tab or split, then open
    /// what was chosen in that pane. A swarm opens as a tab of its own, so
    /// it needs neither, nor does Connections where the workspace has it.
    /// The draft stays drawn until the save lands and selects what it made.
    pub(super) fn choose_in_draft(
        &mut self,
        event: &NewPaneEvent,
        went: Option<(String, String)>,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NewPaneEvent::Dismiss => {
                self.drop_draft(cx);
            }
            // Another save first: the draft waits for a choice after it.
            // Once chosen, or once its save has moved the selection, it
            // takes no other choice.
            _ if self.saving
                || self.save_failed
                || self.draft_choice.is_some()
                || self
                    .draft
                    .as_ref()
                    .is_none_or(|draft| !self.creation_is_current(&draft.target)) => {}
            NewPaneEvent::Swarm {
                initiator,
                name,
                members,
            } => {
                let target = self.draft.as_ref().map(|draft| draft.target.clone());
                self.open_swarm_tab(
                    (initiator.as_str(), name.as_str(), members.as_slice()),
                    target.as_ref(),
                    window,
                    cx,
                );
            }
            NewPaneEvent::StartOrchestrator => {
                let layout = self.layout.as_ref();
                let space = layout.and_then(|layout| layout.model().workspace());
                if let Some(profile) = space.and_then(|space| space.profile_id.clone()) {
                    self.open_orchestrator(&profile, window, cx);
                }
            }
            NewPaneEvent::Connections(selection) if self.has_connections() => {
                self.draft = None;
                self.open_connections_choice(selection, None, window, cx);
            }
            event => {
                let Some(draft) = &self.draft else {
                    return;
                };
                let (action, target, pane) = (
                    draft.split.map_or(Create::Tab, Create::Split),
                    draft.target.clone(),
                    draft.leaf.id.clone(),
                );
                self.draft_choice = Some(Choice {
                    pane: pane.clone(),
                    event: event.clone(),
                    went,
                    owner,
                });
                self.create_with(action, Some(&target), Some(pane), window, cx);
                if !self.saving {
                    self.draft_choice = None;
                }
            }
        }
    }

    /// Once its save is done, open a draft's choice in the pane it made:
    /// only while that pane is the shown tab's selected one and still empty.
    pub(super) fn open_draft_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A failed save may yet be retried.
        if self.saving || self.save_failed {
            return;
        }
        let Some(choice) = self.draft_choice.take() else {
            return;
        };
        let made = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .is_some_and(|leaf| leaf.id == choice.pane && leaf.empty && leaf.attachment.is_none());
        if !made || self.pane_owner(&choice.pane).as_ref() != Some(&choice.owner) {
            return;
        }
        cx.defer_in(window, move |browser, window, cx| {
            browser.new_pane_choice(&choice.pane, &choice.event, choice.went, true, window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use agent_interface_model::{Direction, Layout};
    use agent_interface_roster::Snapshot;
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::{Browser, new_pane::NewPaneEvent, tests::BrowserHarness};

    fn begin(
        harness: &BrowserHarness,
        vcx: &mut VisualTestContext,
        split: Option<Direction>,
    ) -> String {
        harness
            .window
            .update(vcx, |browser, window, cx| {
                let target = browser.creation_target();
                browser.begin_draft(split, target.as_ref(), window, cx);
            })
            .unwrap();
        draft_id(harness, vcx)
    }

    /// The shown draft's pane, once its finder is made.
    fn draft_id(harness: &BrowserHarness, vcx: &mut VisualTestContext) -> String {
        harness.wait_until(vcx, |browser| {
            browser
                .draft
                .as_ref()
                .is_some_and(|draft| browser.new_panes.contains_key(&draft.leaf.id))
        });
        harness
            .window
            .read_with(vcx, |browser, _| {
                browser.draft.as_ref().unwrap().leaf.id.clone()
            })
            .unwrap()
    }

    /// Choose in the draft's finder as a person would.
    fn choose(
        harness: &BrowserHarness,
        vcx: &mut VisualTestContext,
        pane: &str,
        event: NewPaneEvent,
    ) {
        let chooser = harness
            .window
            .read_with(vcx, |browser, _| browser.new_panes[pane].0.clone())
            .unwrap();
        vcx.update(|_, cx| chooser.update(cx, |_, cx| cx.emit(event)));
    }

    fn tabs(model: &Layout) -> usize {
        model.workspace().unwrap().tabs.len()
    }

    /// Once chosen, the selected pane is the draft's, running a shell.
    fn opened_shell(harness: &BrowserHarness, vcx: &mut VisualTestContext, pane: &str) {
        let pane = pane.to_owned();
        harness.wait_until(vcx, move |browser: &Browser| {
            !browser.saving
                && browser.draft_choice.is_none()
                && browser
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.model().pane())
                    .is_some_and(|leaf| leaf.id == pane && leaf.runs_terminal())
        });
    }

    #[gpui::test]
    fn new_tab_saves_nothing_until_a_choice_then_opens_it_in_the_draft_pane(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
        let pane = begin(&harness, &mut vcx, None);
        assert_eq!(tabs(&harness.reload_model()), 1);
        assert!(!harness.window.read_with(&vcx, |b, _| b.saving).unwrap());

        choose(&harness, &mut vcx, &pane, NewPaneEvent::OpenTerminal);
        // Drawn until the save lands, so it never snaps back meanwhile.
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(browser.saving);
                assert!(browser.draft_pane(&pane).is_some());
            })
            .unwrap();
        opened_shell(&harness, &mut vcx, &pane);
        let saved = harness.reload_model();
        assert_eq!(tabs(&saved), 2);
        assert_eq!(saved.pane().unwrap().id, pane);
        assert!(saved.pane().unwrap().runs_terminal());
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn split_draft_becomes_the_pane_beside_the_selected_one(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let beside = harness.reload_model().pane().unwrap().id.clone();
        let pane = begin(&harness, &mut vcx, Some(Direction::Right));
        assert_eq!(harness.reload_model().tab().unwrap().tree.leaf_count(), 1);

        choose(&harness, &mut vcx, &pane, NewPaneEvent::OpenTerminal);
        opened_shell(&harness, &mut vcx, &pane);
        let saved = harness.reload_model();
        assert_eq!(tabs(&saved), 1);
        let leaves: Vec<_> = saved
            .tab()
            .unwrap()
            .tree
            .leaves()
            .into_iter()
            .map(|leaf| leaf.id.clone())
            .collect();
        assert_eq!(leaves, vec![beside, pane]);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_terminal_that_takes_the_keys_leaves_the_split_draft_beside_it(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let beside = harness.reload_model().pane().unwrap().id.clone();
        harness.wait_until(&mut vcx, |browser| browser.terminals.contains_key(&beside));
        begin(&harness, &mut vcx, Some(Direction::Right));
        // As a right click or a file dropped on it gives it the keys.
        let terminal = harness
            .window
            .read_with(&vcx, |browser, _| browser.terminals[&beside].clone())
            .unwrap();
        vcx.update(|_, cx| terminal.update(cx, |_, cx| cx.emit(crate::view::Focus)));
        harness.wait_until(&mut vcx, |browser| browser.draft.is_none());
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn escape_or_close_drops_the_draft_and_leaves_the_layout(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let before = harness.reload_model();

        begin(&harness, &mut vcx, None);
        vcx.simulate_keystrokes("escape");
        harness.wait_until(&mut vcx, |browser| browser.draft.is_none());

        begin(&harness, &mut vcx, Some(Direction::Below));
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.close_pane(window, cx)
            })
            .unwrap();
        harness.wait_until(&mut vcx, |browser| {
            browser.draft.is_none() && !browser.saving
        });

        let after = harness.reload_model();
        assert_eq!(tabs(&after), tabs(&before));
        assert_eq!(after.tab().unwrap().tree, before.tab().unwrap().tree);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn going_to_a_tab_drops_the_draft_even_the_one_it_began_from(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let tab = harness.reload_model().tab().unwrap().id.clone();
        begin(&harness, &mut vcx, None);
        harness
            .window
            .update(&mut vcx, |browser, _, _| {
                let origin = browser.selected_navigation_origin().unwrap();
                browser.select_navigation(&origin, &tab, None);
                assert!(browser.draft.is_none());
            })
            .unwrap();
        // The key for the first tab, the one shown, as well.
        begin(&harness, &mut vcx, None);
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-1"
        } else {
            "alt-1"
        });
        harness.wait_until(&mut vcx, |browser| browser.draft.is_none());
        assert_eq!(tabs(&harness.reload_model()), 1);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_new_tab_draft_is_not_renamed_or_detached(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let before = harness.reload_model();
        begin(&harness, &mut vcx, None);
        // As the menus ask, not only the keys.
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.begin_name(true, window, cx);
                browser.detach_focused(window, cx);
                assert!(browser.editing.is_none());
                assert!(!browser.saving);
            })
            .unwrap();
        assert_eq!(
            harness.reload_model().tab().unwrap().tree,
            before.tab().unwrap().tree
        );
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_draft_over_an_expanded_pane_lists_and_escape_drops_only_it(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        harness
            .window
            .update(&mut vcx, |browser, _, _| {
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .model_mut()
                    .set_focus_mode(true);
            })
            .unwrap();
        let pane = begin(&harness, &mut vcx, Some(Direction::Right));
        harness
            .window
            .read_with(&vcx, |browser, cx| {
                assert!(browser.new_panes[&pane].0.read(cx).is_visible());
            })
            .unwrap();
        vcx.simulate_keystrokes("escape");
        harness.wait_until(&mut vcx, |browser| browser.draft.is_none());
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(browser.layout.as_ref().unwrap().model().focus_mode());
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn retiring_panes_keeps_the_drafts_finder(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, Snapshot::default(), cx);
        let pane = begin(&harness, &mut vcx, None);
        let finder = |vcx: &mut VisualTestContext| {
            harness
                .window
                .read_with(vcx, |browser, _| browser.new_panes[&pane].0.entity_id())
                .unwrap()
        };
        let before = finder(&mut vcx);
        // As a save elsewhere or a profile change asks.
        harness
            .window
            .update(&mut vcx, |browser, _, _| {
                browser.reconcile.retire_key = None;
                browser.retire_profile_panes();
            })
            .unwrap();
        vcx.run_until_parked();
        assert_eq!(finder(&mut vcx), before);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_workspace_without_tabs_shows_its_first_tab_draft(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.close_tab(window, cx)
            })
            .unwrap();
        harness.wait_for_save(&mut vcx);
        assert_eq!(tabs(&harness.reload_model()), 0);
        let pane = draft_id(&harness, &mut vcx);

        // Escape leaves it waiting: the workspace has nothing else to show.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert_eq!(draft_id(&harness, &mut vcx), pane);

        choose(&harness, &mut vcx, &pane, NewPaneEvent::OpenTerminal);
        opened_shell(&harness, &mut vcx, &pane);
        assert_eq!(tabs(&harness.reload_model()), 1);
        harness.close(&mut vcx);
    }
}
