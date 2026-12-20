//! The native connections list and each connection's page. Sample records
//! are loaded only after the person explicitly opens the preview and live in
//! this pane.
use super::{
    NameEvent, NameField, colors,
    selection::{self, Selectable, Selection},
    tokens, ui,
};
use gpui::{
    ClipboardItem, Context, Div, Entity, Render, SharedString, Subscription, Window, canvas, div,
    prelude::*, px,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};
mod card;
mod list;
mod live;
mod model;
mod peers;
mod rules;
pub(in crate::desktop) use live::peer_mark;
pub(in crate::desktop) use peers::{Badge, Entry, badge, badge_color, entries, name_color};
pub(in crate::desktop) use rules::{display_name, fingerprint, short_id};
pub(super) use rules::{known_as, size};

pub(super) struct Pane {
    live: live::Live,
    /// The sample records while the preview is open.
    preview: Option<model::Sample>,
    entry: gpui::FocusHandle,
    thread_focus: gpui::FocusHandle,
    thread_scroll: gpui::ScrollHandle,
    /// The control Tab moved focus to, scrolled into view once drawn.
    reveal: ui::Reveal,
    /// The whole pane, to tell whether keyboard focus is in it.
    root_focus: gpui::FocusHandle,
    /// The list's rows, one tab stop: Up and Down move `cursor`, Enter
    /// opens it.
    list_focus: gpui::FocusHandle,
    /// The row the keyboard is on.
    cursor: Option<peer_inbox::Selection>,
    /// The peer a request was just sent to: its row takes the cursor once
    /// the list shows it.
    focus_new: Option<String>,
    /// Why the connect popover's request was not sent, shown in it.
    connect_failure: Option<String>,
    /// The connect popover.
    connect_focus: gpui::FocusHandle,
    /// The popover was opened before the list could draw it, as from the
    /// panel while the pane first reads: its ID field takes the keys once
    /// it is drawn.
    connect_keys: std::cell::Cell<bool>,
    /// The open menu's frame, and the ⋯ and folded gates buttons that open
    /// a menu; Connect a profile uses `entry`, a row's ⋯ `list_focus`.
    menu_focus: gpui::FocusHandle,
    more_focus: gpui::FocusHandle,
    gates_focus: gpui::FocusHandle,
    /// A sent request's Withdraw request button, which its question
    /// returns focus to.
    withdraw_focus: gpui::FocusHandle,
    /// A page's Remove from list, given focus back when its question closes.
    remove_focus: gpui::FocusHandle,
    /// A sent request's Rename button.
    rename_focus: gpui::FocusHandle,
    /// The name field a connection's or request's name turns into, and the
    /// rename it is for.
    rename_input: Entity<NameField>,
    renaming: Option<live::Renaming>,
    /// A confirmation's Cancel, focused when it opens, and the Decline it
    /// came from, by message, to return to.
    confirm_focus: gpui::FocusHandle,
    decline_focus: gpui::FocusHandle,
    decline_opener: Option<String>,
    /// The share whose "Keep as sheet…" opened the agent chooser, and the
    /// focus that opener takes so Cancel gives it back.
    keep_opener: Option<String>,
    /// The profile's agents, one of which owns a Sheet kept from a share.
    agents: crate::desktop::agent_status::LiveAgents,
    keep_opener_focus: gpui::FocusHandle,
    /// The Ask to revise that opened a note, to return to.
    revise_focus: gpui::FocusHandle,
    revise_opener: Option<String>,
    /// The menu a press outside just closed, so the press on its own button
    /// does not open it again.
    dismissed: Option<(Menu, std::time::Instant)>,
    /// The next drawn thread scrolls to what waits on the person.
    scroll_on_open: std::cell::Cell<bool>,
    /// Frames the open scroll has waited for the thread's size.
    scroll_waits: std::cell::Cell<u8>,
    selection: RefCell<Selection>,
    needs_you: bool,
    filter: Entity<NameField>,
    input: Entity<NameField>,
    /// The owner's own name for a profile asked to connect, in the connect
    /// popover or on a request to accept.
    name_input: Entity<NameField>,
    width: peers::Width,
    /// The pane's width in px, for what the thread header has room for.
    pane_width: f32,
    /// This profile's name, for the list's heading and the request cards.
    profile_name: Option<String>,
    menu: Menu,
    /// What was copied last, shown as Copied for a moment.
    copied: Option<SharedString>,
    /// Messages whose whole body is open.
    expanded: HashSet<String>,
    /// A request held for after a Pro sign-in, Connections being part of Pro.
    gate: live::ProGate,
    _subscriptions: [Subscription; 6],
}

/// Which of the pane's small menus is open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Menu {
    None,
    /// The connection header's ⋯.
    More,
    /// The narrow header's folded gates.
    Gates,
    /// A row's ⋯ in the list.
    Row(peer_inbox::Selection),
    /// The connect popover, which is a form rather than a menu; named only
    /// when a press outside closed it.
    Connect,
}

impl Selectable for Pane {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Pane {
    pub(super) fn new(
        connection: super::Connection,
        visible: Rc<Cell<bool>>,
        agents: crate::desktop::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            let mut field = NameField::bare_filter(window, cx);
            field.focus = field.focus.clone().tab_stop(true);
            field
        });
        // One line for a connection ID, multiline for a review note: each
        // form sets which as it opens.
        let input = cx.new(|cx| {
            let mut field = NameField::bare("", window, cx);
            field.focus = field.focus.clone().tab_stop(true);
            field
        });
        let search = cx.subscribe(&filter, |_, _, event: &NameEvent, cx| {
            if matches!(event, NameEvent::Changed(_)) {
                cx.notify();
            }
        });
        let editor_keys = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &NameEvent, window, cx| match event {
                NameEvent::Cancel => {
                    let connect = this.connecting();
                    this.cancel_form(window, cx);
                    if connect {
                        this.focus_after_connect(window, cx);
                    }
                }
                NameEvent::Save => {
                    let connect = this.connecting();
                    this.submit_live_form(window, cx);
                    if connect {
                        this.focus_after_connect(window, cx);
                    }
                }
                NameEvent::Changed(value) => {
                    this.persist_revise_draft(value, cx);
                    cx.notify();
                }
            },
        );
        let name_input = cx.new(|cx| {
            let mut field = NameField::bare("", window, cx);
            field.focus = field.focus.clone().tab_stop(true);
            field
        });
        // Enter sends the popover's request from the name field too.
        let name_keys = cx.subscribe_in(
            &name_input,
            window,
            |pane, _, event: &NameEvent, window, cx| match event {
                NameEvent::Save if pane.connecting() => {
                    pane.submit_live_form(window, cx);
                    pane.focus_after_connect(window, cx);
                }
                NameEvent::Cancel if pane.connecting() => {
                    pane.close_connect(cx);
                    pane.focus_after_connect(window, cx);
                }
                NameEvent::Cancel => pane.back_to_list(window, cx),
                _ => cx.notify(),
            },
        );
        let rename_input = cx.new(|cx| NameField::bare("", window, cx));
        let rename_keys = cx.subscribe_in(
            &rename_input,
            window,
            |pane, _, event: &NameEvent, window, cx| match event {
                NameEvent::Save => pane.save_rename(window, cx),
                NameEvent::Cancel => pane.cancel_rename(window, cx),
                NameEvent::Changed(_) => cx.notify(),
            },
        );
        // Leaving the name field saves it, as Enter does.
        let rename_focus = rename_input.read(cx).focus.clone();
        let rename_left = cx.on_focus_out(&rename_focus, window, |pane, _, _, cx| {
            if matches!(
                pane.renaming.as_ref().map(|r| &r.state),
                Some(live::RenameState::Editing)
            ) {
                pane.commit_rename(cx);
            }
        });
        let menu_focus = cx.focus_handle();
        // A menu closes when focus leaves it, as by Tab.
        // Focus changes are handled while the window draws, so the frame
        // that shows the menu closed is scheduled for after this one. A
        // press outside already marks the menu dismissed; leaving it by the
        // keyboard does not, so Shift+Tab back and Enter opens it again.
        let menu_left = cx.on_focus_out(&menu_focus, window, |pane, _, window, cx| {
            if !matches!(pane.menu, Menu::None) {
                pane.menu = Menu::None;
                pane.redraw_next_frame(window, cx);
            }
        });
        let gate = live::ProGate::new(window, cx);
        Self {
            live: live::Live::new(connection, visible, cx),
            preview: None,
            entry: cx.focus_handle().tab_stop(true),
            thread_focus: cx.focus_handle(),
            thread_scroll: gpui::ScrollHandle::new(),
            reveal: ui::Reveal::default(),
            menu_focus,
            root_focus: cx.focus_handle(),
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: None,
            focus_new: None,
            connect_failure: None,
            connect_focus: cx.focus_handle(),
            connect_keys: std::cell::Cell::new(false),
            more_focus: cx.focus_handle().tab_stop(true),
            gates_focus: cx.focus_handle().tab_stop(true),
            withdraw_focus: cx.focus_handle().tab_stop(true),
            remove_focus: cx.focus_handle().tab_stop(true),
            rename_focus: cx.focus_handle().tab_stop(true),
            rename_input,
            renaming: None,
            confirm_focus: cx.focus_handle().tab_stop(true),
            decline_focus: cx.focus_handle().tab_stop(true),
            decline_opener: None,
            keep_opener: None,
            agents,
            keep_opener_focus: cx.focus_handle().tab_stop(true),
            revise_focus: cx.focus_handle().tab_stop(true),
            revise_opener: None,
            dismissed: None,
            scroll_on_open: std::cell::Cell::new(false),
            scroll_waits: std::cell::Cell::new(0),
            selection: RefCell::default(),
            needs_you: false,
            filter,
            input,
            name_input,
            width: peers::Width::Wide,
            pane_width: 0.0,
            profile_name: None,
            menu: Menu::None,
            copied: None,
            expanded: HashSet::new(),
            gate,
            _subscriptions: [
                search,
                editor_keys,
                menu_left,
                rename_keys,
                rename_left,
                name_keys,
            ],
        }
    }

    pub(super) fn is_tab(key: &gpui::Keystroke) -> bool {
        key.key == "tab" && key.modifiers.number_of_modifiers() == u8::from(key.modifiers.shift)
    }

    pub(super) fn focus_entry(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.survivor(), cx);
    }

    /// Where focus goes when its control leaves: Connect a profile on the
    /// list, the pane itself on a page, which draws no Connect a profile.
    fn survivor(&self) -> gpui::FocusHandle {
        if self.live.selected.is_some() {
            self.root_focus.clone()
        } else {
            self.entry.clone()
        }
    }

    /// This pane's profile name. Says whether it changed, as a name can
    /// arrive after the pane was made.
    pub(super) fn place(&mut self, name: Option<&str>) -> bool {
        peers::place(&mut self.profile_name, name)
    }

    /// Open or close the preview, on its list. Its records are new each
    /// time it opens.
    fn preview(&mut self, open: bool, cx: &mut Context<Self>) {
        self.preview = open.then(model::Sample::new);
        self.needs_you = false;
        self.expanded.clear();
        self.cursor = None;
        self.connect_failure = None;
        self.renaming = None;
        self.filter.update(cx, |field, cx| field.clear(cx));
        self.pick(None, cx);
    }

    /// Whether a press outside `menu` closed it a moment ago, which the same
    /// press then reaches its button as a click.
    fn just_dismissed(&mut self, menu: &Menu) -> bool {
        ui::just_dismissed(&mut self.dismissed, menu.clone())
    }

    /// The button that opened the menu now open.
    fn menu_button(&self) -> &gpui::FocusHandle {
        match self.menu {
            Menu::More => &self.more_focus,
            Menu::Gates => &self.gates_focus,
            Menu::Row(_) => &self.list_focus,
            _ => &self.entry,
        }
    }

    /// A menu's button: open the menu with focus in it, or close it.
    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        // One popover at a time.
        if self.connecting() {
            self.live.form = None;
        }
        if self.menu == menu || self.just_dismissed(&menu) {
            self.menu = Menu::None;
        } else {
            self.menu = menu;
            window.focus(&self.menu_focus, cx);
        }
        cx.notify();
    }

    /// A menu's frame: it takes focus when it opens, Escape closes it and
    /// returns focus to its button, and a press outside closes it.
    fn menu_frame(&self, cx: &Context<Self>) -> Div {
        ui::menu()
            // A press on the menu is not also a press on the row under it.
            .occlude()
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    pane.keep_focus(&pane.menu_button().clone(), window, cx);
                    pane.menu = Menu::None;
                    cx.notify();
                }
            }))
            .on_mouse_down_out(cx.listener(|pane, _, window, cx| {
                // Focus still in the closing menu goes back to its button;
                // a press on another control then takes it from there.
                if pane.menu_focus.contains_focused(window, cx) {
                    pane.keep_focus(&pane.menu_button().clone(), window, cx);
                }
                pane.dismissed = Some((pane.menu.clone(), std::time::Instant::now()));
                pane.menu = Menu::None;
                cx.notify();
            }))
    }

    /// Close a confirmation or note and give focus back to what opened it,
    /// where that is still drawn.
    fn cancel_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opener = match self.live.form.take() {
            Some(live::Form::Disconnect(_)) => Some(self.more_focus.clone()),
            // Narrow, Withdraw request is in More.
            Some(live::Form::Withdraw(_)) if self.width == peers::Width::Narrow => {
                Some(self.more_focus.clone())
            }
            Some(live::Form::Withdraw(_)) => Some(self.withdraw_focus.clone()),
            Some(live::Form::Remove(_)) => Some(self.remove_focus.clone()),
            Some(live::Form::Decline(_) | live::Form::Share(..)) => {
                Some(self.decline_focus.clone())
            }
            Some(live::Form::Revise(_)) => Some(self.revise_focus.clone()),
            Some(live::Form::KeepSheet(_)) => Some(self.keep_opener_focus.clone()),
            _ => None,
        };
        if let Some(opener) = opener {
            self.keep_focus(&opener, window, cx);
        }
        cx.notify();
    }

    /// Move keyboard focus to a control that stays before a change takes away
    /// the one that has it. Every control that removes itself or its
    /// container goes through here, naming its survivor: Connect a profile
    /// (`entry`), the list, the thread, or the button that opened it.
    fn keep_focus(
        &self,
        survivor: &gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(survivor, cx);
    }

    /// `control`, a tab stop inside the scrolling element `scroll` tracks,
    /// scrolled into view when Tab moves focus to it. `focus` is the pane's
    /// own handle when the control tracks one; otherwise the control gets a
    /// handle that lasts while it is drawn.
    fn in_view(
        &self,
        control: gpui::Stateful<Div>,
        focus: Option<&gpui::FocusHandle>,
        scroll: &gpui::ScrollHandle,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> gpui::Stateful<Div> {
        self.revealed(control, focus, window, cx, |reveal, focus| {
            reveal.within(focus, scroll)
        })
    }

    /// As [`Self::in_view`], for a tab stop inside the scrolling element
    /// `inner` tracks, which itself scrolls inside the one `outer` tracks.
    fn in_nested_view(
        &self,
        control: gpui::Stateful<Div>,
        inner: &gpui::ScrollHandle,
        outer: &gpui::ScrollHandle,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> gpui::Stateful<Div> {
        self.revealed(control, None, window, cx, |reveal, focus| {
            reveal.within_nested(focus, inner, outer)
        })
    }

    fn revealed(
        &self,
        mut control: gpui::Stateful<Div>,
        focus: Option<&gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut gpui::App,
        layer: impl FnOnce(&ui::Reveal, &gpui::FocusHandle) -> gpui::Canvas<()>,
    ) -> gpui::Stateful<Div> {
        let focus = match (focus, control.interactivity().element_id.clone()) {
            (Some(focus), _) => focus.clone(),
            (None, Some(id)) => window
                .use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true))
                .read(cx)
                .clone(),
            (None, None) => return control,
        };
        control
            .track_focus(&focus)
            .relative()
            .child(layer(&self.reveal, &focus))
    }

    /// The scroll position of a scrolling element, kept while it is drawn
    /// under `key`, so it opens at its top each time it is shown again.
    fn list_scroll(
        &self,
        key: impl Into<gpui::ElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> gpui::ScrollHandle {
        window
            .use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new())
            .read(cx)
            .clone()
    }

    /// Draw the pane again after the frame being drawn, for a change made
    /// while the window draws, which brings no next frame of its own.
    fn redraw_next_frame(&self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = pane.update(cx, |_, cx| cx.notify());
        });
    }

    /// Copy `text` and show Copied on the control `key` for a moment.
    fn copy(&mut self, key: SharedString, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |pane, cx| {
                if pane.copied.as_ref() == Some(&key) {
                    pane.copied = None;
                    if pane.live.visible.get() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// A quiet text control that copies `text`.
    fn copy_text(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        text: String,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = id.into();
        let key = id.clone();
        ring(ui::text_action(
            id.clone(),
            if self.copied.as_ref() == Some(&id) {
                "Copied"
            } else {
                label
            },
        ))
        .focusable()
        .tab_stop(true)
        .on_click(cx.listener(move |pane, _, _, cx| pane.copy(key.clone(), text.clone(), cx)))
    }
}

use crate::desktop::peer_inbox;

/// The focus ring the shared interaction controls draw, for this pane's own
/// focusable controls.
fn ring(control: gpui::Stateful<Div>) -> gpui::Stateful<Div> {
    control.focus_visible(|el| {
        el.border(px(tokens().size.focus_ring))
            .border_color(colors().focus)
    })
}

/// A field's frame, for a bare field or a value to select and copy.
fn field_box(content: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .min_w_0()
        .px(px(t.space.s8))
        .py(px(t.space.s6))
        .rounded(px(t.radius.row))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .child(content)
}

/// A bare field with a muted hint while it is empty.
pub(in crate::desktop) fn hinted(
    field: &Entity<NameField>,
    hint: impl Into<gpui::SharedString>,
    cx: &gpui::App,
) -> Div {
    let c = colors();
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .when(
            field.read(cx).value().is_empty() && !field.read(cx).composing(),
            |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .text_color(c.muted)
                        // A hint wider than the field ends in an ellipsis.
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(hint.into()),
                        ),
                )
            },
        )
        .child(field.clone())
}

impl gpui::EventEmitter<super::Leave> for Pane {}

/// Open a share the owner made their own, a Document or a Sheet, in a
/// workspace pane beside this one.
pub(super) struct OpenKept(pub agent_interface_roster::views::decisions::Link);

impl gpui::EventEmitter<OpenKept> for Pane {}

impl Pane {
    /// Nothing open over the list, such as a menu or sample data: Escape
    /// leaves the view.
    /// Whether the pane may close: no action still waiting for its answer.
    pub(super) fn can_leave(&self) -> bool {
        !self.live.holds_action()
    }

    pub(super) fn at_top(&self) -> bool {
        self.preview.is_none()
            && self.live.selected.is_none()
            && matches!(self.menu, Menu::None)
            && self.live.form.is_none()
            && !self.renaming_open()
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.read_hidden_change(window, cx);
        let c = colors();
        self.focus_new_row(window, cx);
        let entity = cx.entity().downgrade();
        let root_focus = self.root_focus.clone();
        let (reveal, expiring) = (self.reveal.clone(), self.reveal.clone());
        let tracker = canvas(
            move |bounds, window, cx| {
                let pixels = f32::from(bounds.size.width);
                let width = peers::Width::of(pixels);
                // Whether focus is in the pane before a width change may take
                // its control away: the peer list, the fingerprint's copy
                // button, the folded gates and their menu.
                let had_focus = root_focus.contains_focused(window, cx);
                let changed = entity
                    .update(cx, |this, _| {
                        let before_fit = this.header_fit();
                        let mut changed = false;
                        if (this.pane_width - pixels).abs() >= 1.0 {
                            this.pane_width = pixels;
                        }
                        if this.width != width {
                            this.width = width;
                            this.menu = Menu::None;
                            changed = true;
                        }
                        let after_fit = this.header_fit();
                        if before_fit != after_fit {
                            changed = true;
                        }
                        // Unfolding the gates takes away their menu.
                        if before_fit.gates == peers::Gates::Folded
                            && after_fit.gates != peers::Gates::Folded
                            && this.menu == Menu::Gates
                        {
                            this.menu = Menu::None;
                        }
                        changed
                    })
                    .unwrap_or(false);
                // A view notified while the window draws gets no next frame
                // of its own, so the pane would keep its old layout until
                // some other event. A new width schedules the frame that
                // shows it; an unchanged one schedules nothing. Once that
                // frame is drawn, focus that was in the pane and lost its
                // control goes to Connect a profile.
                if changed {
                    let entity = entity.clone();
                    window.on_next_frame(move |window, cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                        if had_focus {
                            window.on_next_frame(move |window, cx| {
                                let _ = entity.update(cx, |this, cx| {
                                    if !this.root_focus.contains_focused(window, cx) {
                                        this.keep_focus(&this.entry.clone(), window, cx);
                                    }
                                });
                            });
                        }
                    });
                }
            },
            // Painting follows every prepaint, so each control's layer has
            // seen the focus move by now.
            move |_, (), _, _| expiring.expire(),
        )
        .absolute()
        .size_full();
        let frame = div()
            .track_focus(&self.root_focus)
            .tab_group()
            // Escape not taken by a menu or form inside goes up a level:
            // from a connection to the list, from the list out of the view.
            // [ and ] step through the list from a connection. Keys typed
            // in a field are its own.
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let typing = pane.filter.read(cx).focus.is_focused(window)
                    || pane.input.read(cx).focus.is_focused(window)
                    || pane.name_input.read(cx).focus.is_focused(window)
                    || pane.rename_input.read(cx).focus.is_focused(window);
                if key.modifiers.modified() || typing {
                    return;
                }
                let open = pane.live.selected.is_some()
                    && matches!(pane.menu, Menu::None)
                    && pane.live.form.is_none();
                match key.key.as_str() {
                    "escape" if event.is_held => {}
                    // A name not saved closes before anything else.
                    "escape" if pane.renaming_open() => {
                        cx.stop_propagation();
                        pane.cancel_rename(window, cx);
                    }
                    "escape" if open => {
                        cx.stop_propagation();
                        pane.back_to_list(window, cx);
                    }
                    "escape" if pane.at_top() => {
                        cx.stop_propagation();
                        cx.emit(super::Leave);
                    }
                    "[" | "]" if open => {
                        cx.stop_propagation();
                        pane.step(if key.key == "[" { -1 } else { 1 }, cx);
                    }
                    _ => {}
                }
            }))
            .capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                if Self::is_tab(&event.keystroke) {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    reveal.focus_moved(window, cx);
                    cx.stop_propagation();
                }
            })
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(tracker)
            .child(
                ui::view_header_led(
                    Some(
                        ui::icon_button("connections-leave", "layout-grid")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(super::Leave))),
                    ),
                    "link-2",
                    "Connections",
                )
                // Connections are part of Pro: said once, on the title.
                .children(crate::desktop::pro::tag(cx))
                .child(div().flex_1())
                .children(self.header_note()),
            );
        let view = self.live_view(window, cx);
        frame.child(view)
    }
}
