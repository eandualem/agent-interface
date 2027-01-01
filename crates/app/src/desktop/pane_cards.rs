//! Panes as cards: each with an optional header, a focus ring on the focused
//! pane, dimmed content elsewhere, and the gap between them for resizing.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use agent_interface_model::{Direction, Leaf, Node};
use agent_interface_roster::profiles::access::{Confinement, Mode};
use gpui::{
    AnyElement, Bounds, BoxShadow, Context, Entity, Pixels, SharedString, div, point, prelude::*,
    px,
};

use super::{
    Attaching, Browser, components as ui,
    design::{colors, tokens},
    new_pane::NewPane,
    settings::{self, PaneHeaders},
    terminal::LiveTerminal,
    views::ViewPane,
};
use ui::AgentState;

/// What every card in one tree needs to know.
pub(super) struct Cards<'a> {
    pub origin: Option<super::navigation_origin::Origin>,
    pub focus: &'a str,
    pub focus_changed: bool,
    pub accessibility_active: bool,
    pub display_scale: f32,
    pub terminals: &'a HashMap<String, Entity<LiveTerminal>>,
    pub views: &'a HashMap<String, (Entity<ViewPane>, super::navigation_origin::ViewEvents)>,
    pub new_panes: &'a HashMap<String, (Entity<NewPane>, gpui::Subscription)>,
    pub browser_views: &'a HashMap<String, Entity<super::browser_view::BrowserView>>,
    pub chooser: Option<&'a Attaching>,
    pub split_bounds: &'a Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    pub pane_bounds: &'a Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// The agent state shown in each pane, by leaf.
    pub leaf_states: HashMap<String, AgentState>,
    /// The CLI and confinement of each pane's agent, by leaf.
    pub leaf_agents: HashMap<String, (Option<String>, Confinement)>,
    /// The account each agent pane runs on, by leaf.
    pub leaf_accounts: HashMap<String, super::views::PaneAccount>,
    /// A draft's pane and what its header calls it: a slot waiting for a
    /// choice, drawn with a dashed edge.
    pub draft: Option<(&'a str, &'static str)>,
}

/// A cell's colour by its character; `None` is the theme's text colour.
pub(super) type CellColour = fn(char) -> Option<u32>;

/// Immutable pixel rows and colour mapping for a supported CLI runtime mark.
pub(super) fn cli_mark_spec(runtime: &str) -> Option<(&'static [&'static str], CellColour)> {
    match runtime {
        "claude" => Some((
            &[
                " ####### ",
                " # ### # ",
                "#########",
                " ####### ",
                " # # # # ",
            ],
            |_| Some(0xd97757),
        )),
        "antigravity" => Some((
            &[
                "    or    ",
                "   yorr   ",
                "  ggyrrm  ",
                "  gg  pm  ",
                " tg    pp ",
                " tt    bp ",
                "tt      bb",
                "bb      bb",
            ],
            |cell| match cell {
                'o' => Some(0xf09a3e),
                'r' => Some(0xe8665a),
                'y' => Some(0xc9a24a),
                'g' => Some(0x86b45a),
                'm' => Some(0xc46c9c),
                'p' => Some(0x8e6fe0),
                't' => Some(0x4fb59b),
                _ => Some(0x5b8def),
            },
        )),
        "opencode" => Some((
            &[
                "########", "########", "##    ##", "##    ##", "##    ##", "##    ##", "##    ##",
                "##    ##", "########", "########",
            ],
            |_| None,
        )),
        "codex" => Some((
            &[
                "#         ",
                " #        ",
                "  #       ",
                " #        ",
                "#   ######",
            ],
            |_| None,
        )),
        _ => None,
    }
}

/// The pixel mark a CLI shows in its own terminal, in its own colours, one
/// string per row and one character per cell (a space is empty). A mark its
/// terminal draws in the foreground colour takes the theme's text colour, so
/// it reads on light themes too. Drawn in a single canvas with device-pixel-
/// snapped cell dimensions and horizontal run coalescing so each visible pane
/// header adds 1 layout node instead of 45–100 nested divs.
pub(super) fn cli_mark(runtime: &str, display_scale: f32) -> Option<gpui::Canvas<()>> {
    let (rows, colour) = cli_mark_spec(runtime)?;
    let (cell, cols) = mark_cell(rows, display_scale);
    let fallback = colors().text;
    Some(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                for (row_idx, row) in rows.iter().enumerate() {
                    let bytes = row.as_bytes();
                    let mut col = 0;
                    while col < bytes.len() {
                        let ch = bytes[col] as char;
                        if ch == ' ' {
                            col += 1;
                            continue;
                        }
                        let start = col;
                        col += 1;
                        while col < bytes.len() && bytes[col] as char == ch {
                            col += 1;
                        }
                        let fill_color = colour(ch).map_or(fallback, gpui::rgb);
                        let rect = Bounds::new(
                            point(
                                bounds.origin.x + cell * (start as f32),
                                bounds.origin.y + cell * (row_idx as f32),
                            ),
                            gpui::size(cell * ((col - start) as f32), cell),
                        );
                        window.paint_quad(gpui::fill(rect, fill_color));
                    }
                }
            },
        )
        .w(cell * (cols as f32))
        .h(cell * (rows.len() as f32)),
    )
}

/// How wide a CLI's mark is drawn, when it has one.
fn cli_mark_width(runtime: &str, display_scale: f32) -> Option<Pixels> {
    let (cell, cols) = mark_cell(cli_mark_spec(runtime)?.0, display_scale);
    Some(cell * cols as f32)
}

/// A mark's cell and how many cells wide it is.
fn mark_cell(rows: &[&str], display_scale: f32) -> (Pixels, usize) {
    let scale = if display_scale.is_finite() && display_scale > 0.0 {
        display_scale
    } else {
        1.0
    };
    // Match GPUI's `round_half_toward_zero` device-pixel snapping used for
    // explicit layout lengths (`(v.abs() - 0.5).ceil()` for positive values).
    let raw = (tokens().size.icon / 10.0) * scale;
    let cell = px((raw - 0.5).ceil().max(1.0) / scale);
    let cols = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    (cell, cols)
}

/// A CLI by the name people know it by; one this list lacks, as reported.
pub(super) fn runtime_name(runtime: &str) -> &str {
    match runtime {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "antigravity" => "Antigravity",
        other => other,
    }
}

impl Browser {
    pub(super) fn tree(node: &Node, cards: &Cards<'_>, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Leaf(leaf) => Self::card(leaf, cards, cx),
            Node::Split {
                id,
                direction,
                ratio,
                first,
                second,
                ..
            } => {
                let t = tokens();
                div()
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .when(*direction == Direction::Below, |el| el.flex_col())
                    .child(
                        div()
                            .flex_basis(px(0.0))
                            .flex_grow(*ratio as f32)
                            .min_w_0()
                            .min_h_0()
                            .child(Self::tree(first, cards, cx)),
                    )
                    .child(
                        // The gap between panes is where they resize.
                        div()
                            .id(SharedString::from(format!("divider-{id}")))
                            .flex_shrink_0()
                            .when(*direction == Direction::Right, |el| {
                                el.w(px(t.size.pane_gap))
                                    .h_full()
                                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                            })
                            .when(*direction == Direction::Below, |el| {
                                el.h(px(t.size.pane_gap))
                                    .w_full()
                                    .cursor(gpui::CursorStyle::ResizeUpDown)
                            })
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener({
                                    let id = id.clone();
                                    let origin = cards.origin.clone();
                                    move |browser, event: &gpui::MouseDownEvent, window, cx| {
                                        browser.begin_resize(
                                            origin.as_ref(),
                                            &id,
                                            event.position,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .flex_basis(px(0.0))
                            .flex_grow((1.0 - ratio) as f32)
                            .min_w_0()
                            .min_h_0()
                            .child(Self::tree(second, cards, cx)),
                    )
                    .child(
                        gpui::canvas(|_, _, _| (), {
                            let id = id.clone();
                            let bounds = Rc::clone(cards.split_bounds);
                            move |area, (), _, _| {
                                bounds.borrow_mut().insert(id.clone(), area);
                            }
                        })
                        .absolute()
                        .size_full(),
                    )
                    .into_any_element()
            }
        }
    }

    pub(super) fn card(leaf: &Leaf, cards: &Cards<'_>, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let id = leaf.id.clone();
        let draft = cards.draft.is_some_and(|(pane, _)| pane == leaf.id);
        let focused = leaf.id == cards.focus && !draft;
        // A stopped agent's card fills its main button only in this pane.
        if let Some(terminal) = cards.terminals.get(&leaf.id) {
            terminal.update(cx, |terminal, cx| terminal.set_focused(focused, cx));
        }
        let is_view = leaf.view.is_some() || cards.browser_views.contains_key(&leaf.id);
        let state = cards.leaf_states.get(&leaf.id).copied();
        let group: SharedString = format!("pane-group-{id}").into();
        let border = if state.is_some_and(AgentState::needs_you)
            || (focused
                && cards
                    .views
                    .get(&id)
                    .is_some_and(|(v, _)| v.read(cx).connection_attention(cx)))
        {
            c.attention
        } else if focused {
            c.focus
        } else if draft || leaf.empty {
            // A new pane, saved or not, keeps its dashed edge.
            ui::rule_strong()
        } else {
            // Unfocused, a pane stands on the window with no outline.
            gpui::transparent_black().into()
        };
        // One that shows on hover would hide a place found in the first rows.
        let headers = match settings::pane_headers() {
            PaneHeaders::Hover
                if cards
                    .terminals
                    .get(&leaf.id)
                    .is_some_and(|terminal| terminal.read(cx).find_field(cx).is_some()) =>
            {
                PaneHeaders::Off
            }
            headers => headers,
        };
        let (inline, overlay) = match headers {
            // A view draws its own header, as in the design.
            _ if is_view => (None, None),
            PaneHeaders::Always => (
                Some(Self::pane_header(leaf, focused, state, cards, cx)),
                None,
            ),
            PaneHeaders::Hover => (
                None,
                Some(Self::pane_header(leaf, focused, state, cards, cx)),
            ),
            PaneHeaders::Off => (None, None),
        };
        let choosing = cards
            .chooser
            .filter(|chooser| chooser.destination.pane == leaf.id);
        let body = if let Some(chooser) = choosing {
            chooser.view.clone().into_any_element()
        } else if let Some((view, _)) = cards.views.get(&leaf.id) {
            if cards.focus_changed || cards.accessibility_active || view.read(cx).paints_webview() {
                view.clone().into_any_element()
            } else {
                view.clone()
                    .cached(gpui::StyleRefinement::default().size_full())
                    .into_any_element()
            }
        } else if let Some(terminal) = cards.terminals.get(&leaf.id) {
            // GPUI's cached prepaint replays drawing and input, but not the
            // accessibility nodes or focus. Rebuild those on every active frame.
            let stale = terminal.read(cx).take_stale();
            if stale || cards.focus_changed || cards.accessibility_active {
                terminal.clone().into_any_element()
            } else {
                terminal
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full())
                    .into_any_element()
            }
        } else if let Some(view) = cards.browser_views.get(&leaf.id) {
            view.clone().into_any_element()
        } else {
            match cards.new_panes.get(&leaf.id) {
                Some((chooser, _)) => chooser.clone().into_any_element(),
                None => div().into_any_element(),
            }
        };
        div()
            .id(SharedString::from(format!("pane-{id}")))
            .group(group.clone())
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(c.surface)
            .when(draft || leaf.empty, |el| el.border_dashed())
            .rounded(px(t.radius.pane))
            .border(px(t.size.hairline))
            .border_color(border)
            .when(focused, |el| {
                el.shadow(vec![BoxShadow {
                    color: c.focus_halo.into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(t.size.focus_halo),
                    inset: false,
                }])
            })
            // A left click selects the pane. A right or middle click selects it
            // only if the terminal took keyboard focus (a mouse-enabled program
            // accepts those clicks), so pane commands follow the typing.
            .capture_any_mouse_down(cx.listener({
                let id = id.clone();
                let origin = cards.origin.clone();
                move |browser, event: &gpui::MouseDownEvent, window, cx| {
                    browser.pane_double_click = false;
                    if !browser.selected_origin_is_current(origin.as_ref()) {
                        return;
                    }
                    let selection_origin = origin.clone();
                    let leaf = id.clone();
                    let id = id.clone();
                    let select = move |browser: &mut Self, cx: &mut Context<Self>| {
                        if !browser.selected_origin_is_current(selection_origin.as_ref()) {
                            return;
                        }
                        if let Some(layout) = &mut browser.layout
                            && layout.model().tab().is_some_and(|tab| tab.focus != id)
                        {
                            layout.navigate_mut(|m| m.choose_pane(&id));
                            cx.notify();
                        }
                    };
                    if event.button == gpui::MouseButton::Left {
                        // A pane beside a new one, even the one it was begun
                        // beside, is chosen over it. The keys leave its finder
                        // first; a terminal clicked takes them after this.
                        let left_draft = !draft && browser.draft.is_some();
                        if left_draft {
                            browser.leave_draft();
                            if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                            cx.notify();
                        }
                        select(browser, cx);
                        // Every pane header occupies the same top strip, including
                        // headers owned by information views. Capture only arms the
                        // drag and the double click: a control under the press
                        // still has its turn.
                        // A draft's header carries no gesture: it is not
                        // a pane yet; nor does the click that leaves it, on
                        // panes laid out around it.
                        let in_header = !draft
                            && !left_draft
                            && (is_view || headers != PaneHeaders::Off)
                            && browser
                                .pane_bounds
                                .borrow()
                                .get(&leaf)
                                .is_some_and(|bounds| {
                                    event.position.y
                                        < bounds.origin.y + px(tokens().size.pane_header)
                                });
                        if in_header && event.click_count == 2 {
                            browser.pane_drag = None;
                            browser.pane_double_click = true;
                        } else if in_header {
                            browser.begin_pane_drag(origin.as_ref(), &leaf, event.position);
                        }
                        // A view takes no keys, and a draft's finder takes
                        // them through the panel: stop a terminal beside it
                        // from receiving them once it is selected.
                        if (is_view || draft)
                            && let Some(focus) = &browser.navigation
                        {
                            window.focus(focus, cx);
                        }
                    } else {
                        cx.defer_in(window, move |browser, window, cx| {
                            if browser
                                .terminals
                                .get(&leaf)
                                .is_some_and(|terminal| terminal.read(cx).has_focus(window, cx))
                            {
                                browser.leave_draft();
                                select(browser, cx);
                            }
                        });
                    }
                }
            }))
            // Controls in the strip hear a press before this does.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener({
                    let id = id.clone();
                    move |browser, _, window, cx| {
                        browser.take_pane_double_click(&id, window, cx);
                    }
                }),
            )
            // A note let go on an input in the pane: the pane is chosen
            // once the input takes it.
            .capture_any_mouse_up(cx.listener({
                let id = id.clone();
                let origin = cards.origin.clone();
                move |browser, _: &gpui::MouseUpEvent, _, _| {
                    if !draft && browser.selected_origin_is_current(origin.as_ref()) {
                        browser.note_let_go_in(&id);
                    }
                }
            }))
            .children(inline)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(!focused && !draft, |el| el.opacity(c.pane_dim))
                    .child(body),
            )
            // In hover mode the header overlays the top of the pane while it is
            // hovered. The pointer is always over the pane when it is over the
            // header, so the header is visible whenever it takes the pointer.
            // Presses and scrolling there stay with the header; releases and
            // moves pass on, so a gesture begun in the terminal still ends.
            .children(overlay.map(|header| {
                let pane = id.clone();
                div()
                    .id(SharedString::from(format!("pane-hover-header-{id}")))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .opacity(0.0)
                    .group_hover(group, |style| style.opacity(1.0))
                    .on_any_mouse_down(cx.listener(
                        move |browser, event: &gpui::MouseDownEvent, window, cx| {
                            // The card under it never hears this press.
                            if browser.take_pane_double_click(&pane, window, cx) {
                                return;
                            }
                            if event.button == gpui::MouseButton::Left
                                && let Some(focus) = &browser.navigation
                            {
                                window.focus(focus, cx);
                            }
                            cx.stop_propagation();
                        },
                    ))
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(header)
            }))
            .child(
                gpui::canvas(
                    {
                        // Before anything paints, so a web view in this card
                        // finds the card's corners when it paints.
                        let id = id.clone();
                        move |area, window, _| {
                            super::views::artifact_web::note_card(window, &id, area)
                        }
                    },
                    {
                        let bounds = Rc::clone(cards.pane_bounds);
                        // A focused pane's halo reaches into these corners.
                        let halo = focused.then_some(c.focus_halo);
                        move |area, (), window, _| {
                            bounds.borrow_mut().insert(id.clone(), area);
                            // GPUI clips children to a rectangle. Cover the portions
                            // outside the card's rounded outline after its children
                            // paint; the card border is drawn over this afterwards.
                            // An expanded border leaves a rounded, transparent hole.
                            let outer = area.dilate(px(t.size.hairline));
                            let radius = px(t.radius.pane)
                                .min(outer.size.width / 2.0)
                                .min(outer.size.height / 2.0);
                            // The window behind is a gradient: each half's
                            // corners take its colour where they are.
                            let height = window.viewport_size().height;
                            let middle = outer.center().y;
                            for (top, y) in [(true, outer.top()), (false, outer.bottom())] {
                                let window_colour = ui::window_at(y / height);
                                let colour = halo
                                    .map_or(window_colour, |halo| ui::over(halo, window_colour));
                                let half = Bounds::from_corners(
                                    point(
                                        outer.left() - radius,
                                        if top { outer.top() - radius } else { middle },
                                    ),
                                    point(
                                        outer.right() + radius,
                                        if top { middle } else { outer.bottom() + radius },
                                    ),
                                );
                                window.with_content_mask(
                                    Some(gpui::ContentMask { bounds: half }),
                                    |window| {
                                        window.paint_quad(gpui::quad(
                                            outer.dilate(radius),
                                            radius * 2.0,
                                            // Its smoothed edge fades toward this.
                                            gpui::Rgba { a: 0.0, ..colour },
                                            radius,
                                            colour,
                                            gpui::BorderStyle::Solid,
                                        ));
                                    },
                                );
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// Expand `pane`, or bring the others back, if the press now heard is
    /// the second of a double click in its strip. Whether it was.
    fn take_pane_double_click(
        &mut self,
        pane: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !std::mem::take(&mut self.pane_double_click) {
            return false;
        }
        if let Some(layout) = &mut self.layout {
            let model = layout.model_mut();
            model.set_focus_mode(!model.focus_mode());
        }
        // Escape brings the others back from here, not from a view that took
        // the keys at this press.
        if let Some(terminal) = self.terminals.get(pane) {
            terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
        } else if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// The 28 px header: what runs there and where, and for an agent its
    /// CLI and confinement.
    fn pane_header(
        leaf: &Leaf,
        focused: bool,
        state: Option<AgentState>,
        cards: &Cards<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let terminal = cards.terminals.get(&leaf.id);
        // A stopped agent has no state here, and is still an agent.
        let agent = state.is_some()
            || terminal.is_some_and(|terminal| terminal.read(cx).shows_stopped_agent());
        let mut row = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.pane_header))
                .px(px(t.space.s12))
                .when(
                    !cards.draft.is_some_and(|(pane, _)| pane == leaf.id),
                    |el| el.bg(c.surface),
                )
                .text_color(c.muted)
                .overflow_hidden()
                .whitespace_nowrap(),
            &t.text.status,
        );
        if !cards.draft.is_some_and(|(pane, _)| pane == leaf.id) {
            row = row.cursor(gpui::CursorStyle::OpenHand);
        }
        let icon_color = if focused { c.accent } else { c.muted };
        let title_color = if focused { c.text } else { c.text_2 };
        let windows = terminal
            .map(|terminal| terminal.read(cx).windows_for_header())
            .unwrap_or_default();
        let show_choices = windows.len() > 1 || windows.iter().any(|(_, current)| !current);
        if show_choices {
            // The session's windows scroll sideways when they outgrow the pane.
            let mut choices = div()
                .id(SharedString::from(format!("tmux-windows-{}", leaf.id)))
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(t.space.s8))
                .overflow_x_scroll();
            for (window, current) in windows {
                let terminal = terminal.cloned();
                let origin = cards.origin.clone();
                let pane = leaf.id.clone();
                choices = choices.child(
                    div()
                        .id(SharedString::from(format!(
                            "tmux-window-{}-{}",
                            leaf.id, window.id
                        )))
                        .cursor_pointer()
                        .text_color(if current { title_color } else { c.muted })
                        .hover(|el| el.text_color(colors().text))
                        .child(
                            window
                                .name
                                .chars()
                                .map(|ch| if ch.is_control() { ' ' } else { ch })
                                .collect::<String>(),
                        )
                        .on_click(cx.listener(move |browser, _, _, cx| {
                            if !browser.selected_origin_is_current(origin.as_ref()) {
                                return;
                            }
                            if let Some(terminal) = &terminal
                                && browser.terminals.get(&pane) == Some(terminal)
                            {
                                terminal.update(cx, |terminal, cx| {
                                    terminal.select_window(window.clone(), cx)
                                });
                            }
                        }))
                        .map(ui::keep_double_click),
                );
            }
            row = row.child(choices);
        }
        match &leaf.attachment {
            Some(attachment) => {
                // An attached session: its tmux windows, its name on the right.
                if !show_choices {
                    row = row
                        .child(ui::icon(
                            if agent { "bot" } else { "link-2" },
                            t.size.icon - t.space.s2 / 2.0,
                            icon_color,
                        ))
                        .child(
                            // A long name gives way, so the marks at the
                            // right stay in view.
                            div()
                                .id(SharedString::from(format!("pane-name-{}", leaf.id)))
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(title_color)
                                .font_weight(t.text.row_selected.weight())
                                .child(attachment.session.clone())
                                // An agent of this profile shows its plan.
                                .when(cards.leaf_agents.contains_key(&leaf.id), |name| {
                                    let (agent, pane) =
                                        (attachment.session.clone(), leaf.id.clone());
                                    name.on_hover(cx.listener(
                                        move |browser, over: &bool, window, cx| {
                                            let at = browser.peek_below_header(&pane, window);
                                            browser.peek_agent(&agent, *over, at, cx);
                                        },
                                    ))
                                }),
                        );
                }
                row = match state {
                    Some(AgentState::Working | AgentState::Starting) => row.child(Self::chip(
                        state.unwrap().word(),
                        c.accent_soft,
                        c.accent_text,
                    )),
                    Some(AgentState::NeedsYou | AgentState::Blocked) => row.child(Self::chip(
                        state.unwrap().word(),
                        c.attention_soft,
                        c.attention_text,
                    )),
                    _ => row,
                };
                if !show_choices {
                    row = row.child(div().flex_1());
                }
                if show_choices {
                    row = row
                        .child(ui::icon(
                            "link-2",
                            t.size.icon - t.space.s2 / 2.0,
                            icon_color,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(title_color)
                                .child(attachment.session.clone()),
                        );
                }
            }
            None => {
                // A new pane says only what it is.
                let new = leaf.empty || cards.draft.is_some_and(|(pane, _)| pane == leaf.id);
                let cwd = leaf
                    .cwd
                    .as_deref()
                    .filter(|_| !new)
                    .map(|path| {
                        // A profile's new shell saves "/" for the provider
                        // to choose its folder: show the one it chose.
                        let started = (path == "/")
                            .then(|| cards.terminals.get(&leaf.id))
                            .flatten()
                            .and_then(|terminal| terminal.read(cx).started_in.clone());
                        static HOME: std::sync::OnceLock<Option<String>> =
                            std::sync::OnceLock::new();
                        let home = HOME.get_or_init(|| std::env::var("HOME").ok());
                        home_relative(started.as_deref().unwrap_or(path), home.as_deref())
                    })
                    .unwrap_or_default();
                row = row
                    .child(ui::icon(
                        "terminal",
                        t.size.icon - t.space.s2 / 2.0,
                        icon_color,
                    ))
                    .child(div().text_color(title_color).child(
                        match cards.draft.filter(|(pane, _)| *pane == leaf.id) {
                            Some((_, label)) => label,
                            None if leaf.empty => "New pane",
                            None => "Terminal",
                        },
                    ))
                    .child(
                        div()
                            .min_w_0()
                            // Share remaining space with the window choices;
                            // a long directory must not collapse their width.
                            .when(show_choices, |el| el.flex_1())
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(cwd),
                    );
                if !show_choices {
                    row = row.child(div().flex_1());
                }
            }
        }
        // At the right, an agent's CLI and confinement; a plain terminal or
        // an attachment that is not an agent shows neither.
        let (runs_on, confinement) = match (&leaf.attachment, cards.leaf_agents.get(&leaf.id)) {
            (Some(_), Some((runtime, confinement))) => (
                runtime.clone().filter(|runtime| !runtime.trim().is_empty()),
                *confinement,
            ),
            _ => (None, Confinement::default()),
        };
        let shield = mode_shield(confinement);
        let account_cli = runs_on.clone();
        // An agent's CLI by the mark it shows in its own terminal; one
        // without a mark here by name.
        let mark = runs_on
            .as_deref()
            .and_then(|runtime| cli_mark(runtime, cards.display_scale));
        let mark_width = runs_on
            .as_deref()
            .and_then(|runtime| cli_mark_width(runtime, cards.display_scale));
        let runs_on = runs_on
            .filter(|_| mark.is_none())
            .map(|runtime| runtime_name(&runtime).to_owned());
        let named = |name: String| {
            ui::text(
                div()
                    .flex_shrink_0()
                    .px(px(t.space.s6))
                    .rounded(px(t.radius.popover))
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .text_color(c.text_2),
                &t.text.meta,
            )
            .child(name)
        };
        let Some(account) = cards.leaf_accounts.get(&leaf.id).cloned() else {
            // No account to say: the mark alone, named on hover.
            let mark = mark.map(|mark| {
                let name = runtime_name(account_cli.as_deref().unwrap_or_default()).to_owned();
                div()
                    .id(SharedString::from(format!("pane-cli-{}", leaf.id)))
                    .flex_shrink_0()
                    .child(mark)
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(name.clone())).into())
            });
            return row
                .children(mark)
                .children(runs_on.map(named))
                .children(shield.map(|shield| Self::shield(&leaf.id, shield)));
        };
        // One button: the account, where it moves at the next start, and
        // the CLI's mark.
        let tag_color = if account.low {
            c.attention_text
        } else {
            c.muted
        };
        // Beside the tmux windows, which take what width is left, it is
        // the CLI's mark alone.
        let tag = account.tag.clone().filter(|_| !show_choices).map(|tag| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(tag_color)
                .child(tag)
        });
        let next = account.next.clone().filter(|_| !show_choices).map(|next| {
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(t.size.pane_account_gap))
                .child(
                    ui::icon("arrow-right", t.space.s12 - t.size.hairline, c.faint).flex_shrink_0(),
                )
                .child(
                    div()
                        .debug_selector(|| "pane-account-next".into())
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(c.accent_text)
                        .child(next),
                )
        });
        // Only the words give way, with the gap before the CLI's mark (an
        // empty last child), never the mark.
        let words = (tag.is_some() || next.is_some()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(t.size.pane_account_gap))
                .min_w_0()
                .overflow_hidden()
                .children(tag)
                .children(next)
                .when(mark.is_some(), |el| el.child(div()))
        });
        // The button's least width is set: left to its content, it would
        // be the words' whole text, which no shrinking inside it lowers.
        let least = mark_width.unwrap_or_default() + px(2.0 * t.size.pane_account_inset);
        let tip = account.tip.clone();
        let button = ui::text(
            div()
                // Named by what it says, so a tooltip shown while it
                // changes is drawn again.
                .id(SharedString::from(format!(
                    "pane-account-{}-{tip}",
                    leaf.id
                )))
                .debug_selector(|| "pane-account".into())
                .role(gpui::accesskit::Role::Button)
                .aria_label(tip.clone())
                .cursor_pointer()
                .flex()
                .items_center()
                .min_w(least)
                .h(px(t.size.pane_account))
                .px(px(t.size.pane_account_inset))
                .mr(px(-t.space.s4))
                .rounded(px(t.radius.icon_button))
                .hover(|el| el.bg(ui::wash(true))),
            &t.text.status,
        )
        // It gives way before the agent's name when the pane is narrow.
        .map(|mut el| {
            el.style().flex_shrink = Some(ACCOUNT_SHRINK);
            el
        })
        .children(words)
        .children(mark.map(|mark| {
            div()
                .debug_selector(|| "pane-account-mark".into())
                .flex_shrink_0()
                .child(mark)
        }))
        .tooltip({
            let account = account.clone();
            move |_, cx| cx.new(|_| super::views::AccountTip(account.clone())).into()
        })
        .on_click({
            let (origin, leaf) = (cards.origin.clone(), leaf.id.clone());
            cx.listener(move |browser, _, _, cx| {
                if browser.selected_origin_is_current(origin.as_ref()) {
                    browser.open_account_menu(&leaf, cx);
                }
            })
        })
        .map(ui::keep_double_click);
        // A CLI without a mark is named beside it, where nothing narrows it.
        row.child(button)
            .children(runs_on.map(named))
            .children(shield.map(|shield| Self::shield(&leaf.id, shield)))
    }

    /// Open the account menu of the agent pane `leaf`, under its header at
    /// its right. The terminal keeps the keys; Escape closes it.
    fn open_account_menu(&mut self, leaf: &str, cx: &mut Context<Self>) {
        let t = tokens();
        let Some(card) = self.pane_bounds.borrow().get(leaf).copied() else {
            return;
        };
        self.close_menus();
        self.menu_at = Some(point(
            card.right() - px(t.space.s6),
            card.top() + px(t.size.pane_header + t.space.s2),
        ));
        self.account_menu = Some(leaf.to_owned());
        cx.notify();
    }

    /// The account menu of the agent pane `leaf`: its CLI's accounts on the
    /// machine, each leading to itself in Usage, a sign-in where the pane
    /// offers one, and Usage; none once the pane is gone or out of sight,
    /// or its account is no longer known.
    pub(super) fn account_options(&self, leaf: &str, cx: &Context<Self>) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let model = self.layout.as_ref()?.model();
        let tab = model.tab()?;
        // In focus mode, only the focused pane is shown.
        if model.focus_mode() && tab.focus != leaf {
            return None;
        }
        let leaves = tab.tree.leaves();
        let shown = *leaves.iter().find(|shown| shown.id == leaf)?;
        let (_, agents) = self.tab_leaf_agents(model, &[shown]);
        let mut accounts = self.tab_leaf_accounts(&[shown], &agents);
        let account = accounts.remove(leaf)?;
        let runtime = agents.get(leaf)?.0.clone()?;
        let agent = shown.attachment.as_ref()?.session.clone();
        let machine = account.machine.clone();
        let item = |id: &'static str, icon: &'static str, label: &'static str| {
            ui::menu_item(id, Some(ui::icon(icon, t.size.icon, c.muted)), label, None)
                .debug_selector(move || id.into())
        };
        // A convenience beside the CLI's own login in the terminal, which it
        // never stands in the way of.
        let sign_in = account.sign_in.clone().map(|machine| {
            let runtime = runtime.clone();
            item("pane-sign-in", "user", "Sign in").on_click(cx.listener(
                move |browser, _, window, cx| {
                    browser.close_menus();
                    browser.sign_in_agent(&agent, &machine, &runtime, window, cx);
                    cx.notify();
                },
            ))
        });
        let choices = account.accounts.iter().map(|choice| {
            let (machine, id) = (machine.clone(), choice.id.clone());
            let key = SharedString::from(format!("pane-account-pick-{}", choice.id));
            super::views::pane_choice(key.clone(), choice)
                .debug_selector(move || key.to_string())
                .on_click(cx.listener(move |browser, _, window, cx| {
                    browser.close_menus();
                    browser.show_account(machine.clone(), id.clone(), window, cx);
                    cx.notify();
                }))
        });
        // Usage, at the account it is signed out of, else the one checked.
        let shows = account.show.clone().or_else(|| {
            let on = account.accounts.iter().find(|choice| choice.on)?;
            Some((machine.clone(), on.id.clone()))
        });
        let usage = item("pane-show-account", "chart-line", "Open Usage").on_click(cx.listener(
            move |browser, _, window, cx| {
                browser.close_menus();
                match shows.clone() {
                    Some((machine, id)) => browser.show_account(machine, id, window, cx),
                    None => browser.open_usage_tab(super::views::UsageTab::Accounts, window, cx),
                }
                cx.notify();
            },
        ));
        Some(
            ui::menu()
                .w(px(t.size.account_pop))
                .child(ui::menu_heading(runtime_name(&runtime).to_uppercase()))
                .children(sign_in)
                .children(choices)
                .child(ui::menu_rule())
                .child(usage),
        )
    }

    /// The shield for whether an agent starts sandboxed, named on hover.
    fn shield(leaf: &str, (icon, label): (&'static str, &'static str)) -> impl IntoElement {
        div()
            .id(SharedString::from(format!("pane-mode-{leaf}")))
            .flex_shrink_0()
            .child(ui::icon(icon, tokens().size.icon, colors().muted))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
    }

    fn chip(label: &'static str, fill: gpui::Rgba, color: gpui::Rgba) -> gpui::Div {
        let t = tokens();
        ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .h(px(t.size.pane_chip))
                .px(px(t.space.s6))
                .rounded(px(t.radius.popover))
                .bg(fill)
                .text_color(color),
            &t.text.meta,
        )
        .child(label)
    }
    #[cfg(test)]
    pub(super) fn pane_header_shield(&self, leaf_id: &str) -> Option<(&'static str, &'static str)> {
        let model = self.layout.as_ref()?.model();
        let tab = model.tab()?;
        let leaves = tab.tree.leaves();
        let (_, leaf_agents) = self.tab_leaf_agents(model, &leaves);
        let (_, confinement) = leaf_agents.get(leaf_id)?;
        mode_shield(*confinement)
    }
}

/// How much faster than an agent's name its account badge narrows.
const ACCOUNT_SHRINK: f32 = 1000.0;

/// Shield icon and tooltip shown at the right of a bound agent terminal pane header.
///
/// The shield is the running session's: Agent Interface Core's setting
/// applies from the agent's next start, and a session already running keeps
/// how it started. An agent that is not running shows how it starts.
fn mode_shield(confinement: Confinement) -> Option<(&'static str, &'static str)> {
    let icon = match (confinement.waiting_unseen(), confinement.now()?) {
        // A change waits and what runs is not known: neither is claimed.
        (Some(_), _) => "shield",
        (None, Mode::Sandboxed) => "shield-check",
        (None, Mode::Unsandboxed) => "shield-x",
        (None, Mode::Unknown) => return None,
    };
    let says = match (
        super::agent_status::waiting_mode(confinement),
        confinement.running(),
        confinement.next,
    ) {
        (Some(waiting), _, _) => waiting,
        (None, Some(Mode::Sandboxed), _) => "Running sandboxed",
        (None, Some(Mode::Unsandboxed), _) => "Running unsandboxed",
        (None, _, Some(Mode::Sandboxed)) => "Starts sandboxed",
        (None, _, Some(Mode::Unsandboxed)) => "Starts unsandboxed",
        _ => return None,
    };
    Some((icon, says))
}

/// `path` with the home directory shown as `~`.
pub(super) fn home_relative(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|home| !home.is_empty()) else {
        return path.to_owned();
    };
    match std::path::Path::new(path).strip_prefix(home) {
        Ok(relative) if relative.as_os_str().is_empty() => "~".to_owned(),
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::BrowserHarness;

    #[gpui::test]
    fn the_covers_of_a_panes_corners_fade_in_their_own_colours(cx: &mut gpui::TestAppContext) {
        let snapshot = agent_interface_roster::Snapshot::default();
        let (harness, mut vcx) = BrowserHarness::start(Some("corners"), true, snapshot, cx);
        let split = harness.window.update(&mut vcx, |browser, _, _| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            model.split(Direction::Right, "/".into(), true)
        });
        assert!(split.unwrap());
        vcx.refresh().unwrap();
        vcx.run_until_parked();
        let (quads, scale) =
            vcx.update(|window, _| (window.painted_quads(), window.scale_factor()));
        // Only a cover's border is as wide as the pane's corners are round.
        let width = px(tokens().radius.pane).scale(scale);
        let covers = quads.iter().filter(|quad| quad.border_widths.top == width);
        let covers: Vec<&gpui::Quad> = covers.collect();
        // The upper and the lower half of the two panes, one of them with a halo.
        let mut colours: Vec<gpui::Hsla> = covers.iter().map(|quad| quad.border_color).collect();
        colours.sort();
        colours.dedup();
        assert_eq!(colours.len(), 4);
        // Half see-through where it is smoothed, a cover would otherwise show
        // what its inside goes toward, as a dark edge if that is black.
        for cover in covers {
            let clear = cover.border_color.opacity(0.0);
            assert_eq!(cover.background.as_solid(), Some(clear));
        }
        harness.close(&mut vcx);
    }

    #[test]
    fn the_shield_is_the_running_sessions_and_names_the_mode_that_waits() {
        let of = |next, live, pending| {
            mode_shield(Confinement {
                next,
                live,
                pending,
            })
        };
        let (sandboxed, unsandboxed) = (Some(Mode::Sandboxed), Some(Mode::Unsandboxed));
        assert_eq!(
            of(unsandboxed, sandboxed, true),
            Some((
                "shield-check",
                "Running sandboxed, unsandboxed from next start"
            ))
        );
        assert_eq!(
            of(sandboxed, unsandboxed, true),
            Some(("shield-x", "Running unsandboxed, sandboxed from next start"))
        );
        assert_eq!(
            of(sandboxed, sandboxed, false),
            Some(("shield-check", "Running sandboxed"))
        );
        // Not running: how it starts.
        assert_eq!(
            of(unsandboxed, None, false),
            Some(("shield-x", "Starts unsandboxed"))
        );
        // A change waits and Core does not say how it runs: the mode set is
        // not shown as the one that runs.
        for live in [Some(Mode::Unknown), None] {
            assert_eq!(
                of(sandboxed, live, true),
                Some((
                    "shield",
                    "Running mode not known, sandboxed from next start"
                ))
            );
        }
        assert_eq!(of(None, None, false), None);
    }
}
