//! The status row under the panes. At the left the profile's presence and
//! the For you views, at the right the Fleet and Setup views and the control
//! that edits the row in place. Each group folds to its name at its divider,
//! by a click or a drag. When the row is too narrow, groups fold by
//! themselves from the right, then leave it from the right; the presence
//! stays. A mode (renaming, attaching) says what it is at the left and its
//! keys in the middle; saving, its problems and other messages take the
//! middle too.

use agent_interface_roster::profiles::{AddError, Connection, presence::PresenceState};
use gpui::{
    AnyElement, Context, CursorStyle, FontWeight, IntoElement, MouseButton, Pixels, Rgba,
    SharedString, Window, div, prelude::*, px,
};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    quick::{Group, Quick},
    settings::{self, StatusRow},
    workspace_profiles::Route,
};

mod cut;
#[cfg(test)]
mod tests;

/// Why a presence choice failed, shown while its workspace is bound over the
/// connection it was made on.
pub(super) struct PresenceNotice {
    workspace: String,
    connection: agent_interface_roster::profiles::ConnectionKey,
    text: String,
}

/// A press on a group's divider: a click folds or unfolds the group; a drag
/// toward the group folds it and away unfolds it.
pub(super) struct GripPress {
    group: Group,
    from: Pixels,
    /// Whether a drag has already decided, so the release does nothing more.
    decided: bool,
}

/// How far a press on a divider travels before it is a drag.
const GRIP_DRAG: f32 = 6.0;

/// A presence's name, and what it tells Agent Interface Core, as the picker says it.
fn presence_words(state: PresenceState) -> (&'static str, &'static str) {
    match state {
        PresenceState::Active => ("Active", "answer me now"),
        PresenceState::Reachable => ("Reachable", "only what can\u{2019}t wait"),
        PresenceState::Dnd => ("Quiet", "hold everything"),
    }
}

/// A presence's mark: a green or amber dot, or a moon.
fn presence_mark(state: PresenceState) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let mark = div()
        .w(px(t.size.icon))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center();
    match state {
        PresenceState::Active => mark.child(ui::dot(c.ok)),
        PresenceState::Reachable => mark.child(ui::dot(c.accent)),
        PresenceState::Dnd => mark.child(ui::icon("moon", t.size.icon - t.space.s4, c.muted)),
    }
    .into_any_element()
}

/// The frame of a word in the row: lifted while what it opens is open.
fn word_frame(id: impl Into<SharedString>, open: bool) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .h(px(t.size.status_item))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s6))
        .px(px(t.size.status_item_inset))
        .rounded(px(t.radius.menu_item))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(open, |el| el.bg(c.accent_soft).text_color(c.accent_text))
        .when(!open, |el| {
            el.text_color(c.text_2)
                .hover(|el| el.bg(ui::wash(true)).text_color(colors().text))
        })
}

/// A count beside a word, in the mono font; with a plus when there may be
/// more.
fn count_text(count: usize, more: bool, color: Rgba) -> AnyElement {
    let t = tokens();
    // After `ui::text`, which would set the key style's heavier weight; the
    // status row measures counts at this one.
    ui::text(
        div().font_family(t.font.mono.clone()).text_color(color),
        &t.text.key,
    )
    .font_weight(FontWeight::NORMAL)
    .child(ui::count_label(count, more))
    .into_any_element()
}

/// The colour a quick view's count is drawn in; on the tint of a word that
/// is `open`, `muted` would be too weak.
fn count_color(kind: Quick, open: bool) -> Rgba {
    let c = colors();
    match kind {
        Quick::Decisions => c.attention_text,
        _ if open => c.text_2,
        _ => c.muted,
    }
}

/// A quick view in the status row: its name and what waits there, lifted
/// while it is open.
fn quick_item(
    kind: Quick,
    open: bool,
    count: usize,
    more: bool,
    cx: &mut Context<Browser>,
) -> AnyElement {
    word_frame(format!("quick-{}", kind.id()), open)
        .debug_selector(move || format!("quick-{}", kind.id()))
        .child(kind.label())
        .children((count > 0).then(|| {
            match kind {
                // What the accounts need is shown in the view, not counted here.
                Quick::Usage => ui::dot(colors().attention_text)
                    .size(px(tokens().size.status_dot))
                    .into_any_element(),
                _ => count_text(count, more, count_color(kind, open)),
            }
        }))
        .on_click(cx.listener(move |browser, _, window, cx| browser.toggle_quick(kind, window, cx)))
        .into_any_element()
}

/// The plain hairline between parts of the row.
fn row_rule() -> AnyElement {
    let t = tokens();
    div()
        .flex_shrink_0()
        .mx(px(t.size.status_item_inset))
        .w(px(t.size.hairline))
        .h(px(t.space.s12))
        .bg(ui::rule_strong())
        .into_any_element()
}

/// A word of the row's editor: outlined, and struck through while hidden.
fn edit_chip(
    id: impl Into<SharedString>,
    label: &'static str,
    shown: bool,
    on_click: impl Fn(&mut Browser, &mut Context<Browser>) + 'static,
    cx: &mut Context<Browser>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let label_text = div().child(label).when(!shown, |el| el.line_through());
    div()
        .id(id.into())
        .h(px(t.size.status_item))
        .flex()
        .flex_shrink_0()
        .items_center()
        .px(px(t.size.status_item_inset))
        .rounded(px(t.radius.menu_item))
        .border(px(t.size.hairline))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(shown, |el| {
            el.text_color(c.text)
                .border_color(Rgba { a: 0.32, ..c.text })
        })
        .when(!shown, |el| {
            el.text_color(c.muted).border_color(ui::rule_strong())
        })
        .hover(|el| el.bg(ui::wash(true)))
        .child(label_text)
        .on_click(cx.listener(move |browser, _, _, cx| on_click(browser, cx)))
        .into_any_element()
}

/// Maximum cached labels per font style in [`MeasureCache`].
const MAX_MEASURE_ENTRIES: usize = 256;

#[derive(Clone, PartialEq)]
struct MeasureConfig {
    tokens_ptr: usize,
    scale_bits: u32,
    base_font: gpui::Font,
    ui_font: gpui::Font,
    mono_font: gpui::Font,
    ui_size: Pixels,
    mono_size: Pixels,
}

/// Per-window cache of shaped status-row text widths, invalidated whenever the
/// active design tokens, display scale factor, or window base font change.
#[derive(Default)]
pub(super) struct MeasureCache {
    config: Option<MeasureConfig>,
    ui_widths: std::collections::HashMap<String, f32>,
    mono_widths: std::collections::HashMap<String, f32>,
    #[cfg(test)]
    pub(super) hits: usize,
    #[cfg(test)]
    pub(super) misses: usize,
}

impl MeasureCache {
    fn sync(&mut self, window: &Window) -> &MeasureConfig {
        let t = tokens();
        let tokens_ptr = std::ptr::from_ref(t) as usize;
        let scale_bits = window.scale_factor().to_bits();
        let base_font = window.text_style().font();
        let unchanged = self.config.as_ref().is_some_and(|cfg| {
            cfg.tokens_ptr == tokens_ptr
                && cfg.scale_bits == scale_bits
                && cfg.base_font == base_font
        });
        if !unchanged {
            self.ui_widths.clear();
            self.mono_widths.clear();
            let ui_font = gpui::Font {
                family: t.font.ui.clone().into(),
                weight: t.text.status.weight(),
                ..base_font.clone()
            };
            let mono_font = gpui::Font {
                family: t.font.mono.clone().into(),
                weight: FontWeight::NORMAL,
                ..base_font.clone()
            };
            self.config = Some(MeasureConfig {
                tokens_ptr,
                scale_bits,
                base_font,
                ui_font,
                mono_font,
                ui_size: t.text.status.size(),
                mono_size: t.text.key.size(),
            });
        }
        self.config.as_ref().expect("config initialized")
    }
}

/// Format a `usize` into a stack buffer with zero heap allocation.
fn format_count(count: usize, buf: &mut [u8; 20]) -> &str {
    let mut n = count;
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[i..]).expect("ascii digits")
}

/// What decides how wide the row's parts are drawn, measured the way they
/// are drawn, so the row folds groups only when they would not fit.
struct Measure<'a> {
    window: &'a mut Window,
    cache: &'a mut MeasureCache,
}

impl<'a> Measure<'a> {
    fn new(window: &'a mut Window, cache: &'a mut MeasureCache) -> Self {
        cache.sync(window);
        Self { window, cache }
    }

    fn text(&mut self, text: &str, mono: bool) -> f32 {
        let map = if mono {
            &self.cache.mono_widths
        } else {
            &self.cache.ui_widths
        };
        if let Some(&width) = map.get(text) {
            #[cfg(test)]
            {
                self.cache.hits += 1;
            }
            return width;
        }
        #[cfg(test)]
        {
            self.cache.misses += 1;
        }
        let cfg = self.cache.config.as_ref().expect("synced in Measure::new");
        let (font, size) = if mono {
            (cfg.mono_font.clone(), cfg.mono_size)
        } else {
            (cfg.ui_font.clone(), cfg.ui_size)
        };
        let run = gpui::TextRun {
            len: text.len(),
            font,
            color: colors().text.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self
            .window
            .text_system()
            .shape_line(text.to_owned().into(), size, &[run], None);
        let width = f32::from(line.width);
        let map = if mono {
            &mut self.cache.mono_widths
        } else {
            &mut self.cache.ui_widths
        };
        if map.len() >= MAX_MEASURE_ENTRIES {
            map.clear();
        }
        map.insert(text.to_owned(), width);
        width
    }

    /// A word with its padding, and its count when it has one.
    /// A word with a dot after it when `dot`.
    fn dotted(&mut self, label: &str, dot: bool) -> f32 {
        let t = tokens();
        let width = self.word(label, 0, false, false);
        if dot {
            width + t.space.s6 + t.size.status_dot
        } else {
            width
        }
    }

    fn word(&mut self, label: &str, count: usize, more: bool, chevron: bool) -> f32 {
        let t = tokens();
        let mut width = self.text(label, false) + t.size.status_item_inset * 2.0;
        if count > 0 {
            let mut buf = [0u8; 20];
            let digits = format_count(count, &mut buf);
            width += t.space.s6 + self.text(digits, true);
            if more {
                width += self.text("+", true);
            }
        }
        if chevron {
            width += t.space.s6 + t.space.s8 + t.space.s2;
        }
        width
    }
}

/// One group as the row draws it: its views shown, and whether it is folded.
struct Drawn {
    group: Group,
    views: Vec<Quick>,
    folded: bool,
    /// Folded only because the row is too narrow for it.
    squeezed: bool,
}

impl Browser {
    /// Show the agents section or not; saved with the library when it changes.
    pub(super) fn set_show_agents(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(layout) = &mut self.layout
            && layout.model().show_agents != shown
        {
            layout.model_mut().show_agents = shown;
            self.save(cx);
        }
        cx.notify();
    }

    /// Show the connections section or not; saved with the library when it
    /// changes.
    pub(super) fn set_show_connections(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(layout) = &mut self.layout
            && layout.model().show_connections != shown
        {
            layout.model_mut().show_connections = shown;
            self.save(cx);
        }
        cx.notify();
    }

    /// Whether the panel shows the connections section.
    pub(super) fn shows_connections(&self) -> bool {
        self.layout
            .as_ref()
            .is_none_or(|layout| layout.model().show_connections)
    }

    /// Change the status row and keep it, in every window.
    fn change_status_row(&mut self, change: impl FnOnce(&mut StatusRow), cx: &mut Context<Self>) {
        let mut row = settings::status_row();
        let before = row.clone();
        change(&mut row);
        if row != before {
            settings::set_status_row(row);
            self.save_panel_settings("Status row not saved", cx);
        }
    }

    /// Open the row's editor, closing the quick view open over the panes.
    fn edit_status_row(&mut self, cx: &mut Context<Self>) {
        self.close_menus();
        self.close_quick(cx);
        self.row_editing = true;
        cx.notify();
    }

    /// Close the row's editor.
    pub(super) fn finish_status_row(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.row_editing) {
            cx.notify();
        }
    }

    /// Whether the row's editor is open.
    pub(super) fn editing_status_row(&self) -> bool {
        self.row_editing
    }

    /// Unfold `group`, and keep it open before the others when the row is
    /// short of room; or fold it.
    fn fold_group(&mut self, group: Group, folded: bool, cx: &mut Context<Self>) {
        if folded {
            if self.row_peek == Some(group) {
                self.row_peek = None;
            }
        } else {
            self.row_peek = Some(group);
        }
        self.change_status_row(|row| row.set_folded(group, folded), cx);
        cx.notify();
    }

    fn grip_moved(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(press) = &mut self.row_grip else {
            return;
        };
        let moved = f32::from(x - press.from);
        if press.decided || moved.abs() < GRIP_DRAG {
            return;
        }
        press.decided = true;
        // Every group lies after its divider: toward it is to the right.
        let group = press.group;
        self.fold_group(group, moved > 0.0, cx);
    }

    fn grip_released(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.row_grip.take() else {
            return;
        };
        if !press.decided {
            // A group folded for want of room unfolds from its divider too.
            let folded = settings::status_row().is_folded(press.group)
                || self.squeezed.contains(&press.group);
            self.fold_group(press.group, !folded, cx);
        }
    }

    /// The groups as the row draws them in `room`: for as long as the row
    /// does not fit, Setup, then the Fleet, then For you fold by themselves,
    /// and then leave the row in that order; a group unfolded last keeps its
    /// room. Only that group can still need scrolling after the others go.
    fn drawn_groups(
        &self,
        chosen: &StatusRow,
        connection: Option<&Connection>,
        show_for_you: bool,
        room: Option<f32>,
        measure: &mut Measure,
        cx: &gpui::App,
    ) -> (Vec<Drawn>, bool) {
        let open = self.quick.open();
        let mut groups: Vec<Drawn> = Group::ALL
            .into_iter()
            .filter(|group| show_for_you || *group != Group::ForYou)
            .map(|group| Drawn {
                group,
                views: chosen
                    .in_group(group)
                    .filter(|(kind, on)| *on && kind.offered(connection))
                    .map(|(kind, _)| kind)
                    .collect(),
                folded: chosen.is_folded(group),
                squeezed: false,
            })
            .filter(|drawn| !drawn.views.is_empty())
            .collect();
        let Some(room) = room else {
            return (groups, false);
        };
        let t = tokens();
        let grip = t.size.hairline + t.size.status_item_inset * 2.0;
        let width = |drawn: &Drawn, measure: &mut Measure| -> f32 {
            let words: f32 = if drawn.folded {
                let inside = open.filter(|kind| drawn.views.contains(kind));
                let label = match inside {
                    Some(kind) => format!("{} · {}", drawn.group.label(), kind.label()),
                    None => drawn.group.label().to_owned(),
                };
                let total = drawn
                    .views
                    .iter()
                    .map(|kind| self.quick_count(*kind, cx))
                    .sum();
                measure.word(&label, total, self.quick_more(&drawn.views), true)
            } else {
                drawn
                    .views
                    .iter()
                    .map(|kind| {
                        let count = self.quick_count(*kind, cx);
                        match kind {
                            Quick::Usage => measure.dotted(kind.label(), count > 0),
                            _ => {
                                measure.word(kind.label(), count, self.quick_more(&[*kind]), false)
                            }
                        }
                    })
                    .sum::<f32>()
            };
            grip + words
        };
        // The group just unfolded stays, folded or not.
        let mut order = vec![Group::Setup, Group::Fleet, Group::ForYou];
        order.retain(|group| Some(*group) != self.row_peek);
        let fits = |groups: &[Drawn], measure: &mut Measure| {
            groups
                .iter()
                .map(|drawn| width(drawn, measure))
                .sum::<f32>()
                <= room
        };
        for &squeeze in &order {
            if fits(&groups, measure) {
                return (groups, false);
            }
            if let Some(drawn) = groups
                .iter_mut()
                .find(|drawn| drawn.group == squeeze && !drawn.folded)
            {
                drawn.folded = true;
                drawn.squeezed = true;
            }
        }
        for squeeze in order {
            if fits(&groups, measure) {
                return (groups, false);
            }
            groups.retain(|drawn| drawn.group != squeeze);
        }
        let scroll = !groups.is_empty() && !fits(&groups, measure);
        (groups, scroll)
    }

    /// A group's divider, its handle: a click folds or unfolds the group, a
    /// drag toward it folds it.
    fn grip(&self, drawn: &Drawn, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let group = drawn.group;
        let line = |color: Rgba| {
            div()
                .flex_shrink_0()
                .w(px(t.size.hairline))
                .h(px(t.space.s12))
                .bg(color)
        };
        let pressed = self
            .row_grip
            .as_ref()
            .is_some_and(|press| press.group == group);
        let tint = if pressed { c.text_2 } else { c.muted };
        let tip = if drawn.folded {
            format!("Unfold {}", group.label())
        } else {
            format!("Fold {}", group.label())
        };
        div()
            .id(SharedString::from(format!("row-grip-{}", group.id())))
            .w(px(t.size.hairline + t.size.status_item_inset * 2.0))
            .h(px(t.size.status_item))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(t.space.s2))
            .rounded(px(t.radius.menu_item))
            .cursor(CursorStyle::ResizeLeftRight)
            .when(pressed, |el| el.bg(ui::wash(true)))
            .hover(|el| el.bg(ui::wash(true)))
            .child(line(tint))
            .when(drawn.folded, |el| el.child(line(tint)))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |browser, event: &gpui::MouseDownEvent, _, cx| {
                    browser.row_grip = Some(GripPress {
                        group,
                        from: event.position.x,
                        decided: false,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// A group in the row: its divider, then its views, or its name once
    /// folded.
    fn group_items(&self, drawn: &Drawn, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = colors();
        let mut items = vec![self.grip(drawn, cx)];
        let open = self.quick.open();
        if !drawn.folded {
            for &kind in &drawn.views {
                let count = self.quick_count(kind, cx);
                let more = self.quick_more(&[kind]);
                items.push(quick_item(kind, open == Some(kind), count, more, cx));
            }
            return items;
        }
        let group = drawn.group;
        let inside = open.filter(|kind| drawn.views.contains(kind));
        let label = match inside {
            Some(kind) => format!("{} · {}", group.label(), kind.label()),
            None => group.label().to_owned(),
        };
        let total: usize = drawn
            .views
            .iter()
            .map(|kind| self.quick_count(*kind, cx))
            .sum();
        let t = tokens();
        items.push(
            word_frame(format!("row-group-{}", group.id()), inside.is_some())
                .debug_selector(move || format!("row-group-{}", group.id()))
                .child(label)
                .children(
                    (total > 0).then(|| {
                        count_text(total, self.quick_more(&drawn.views), c.attention_text)
                    }),
                )
                .child(ui::icon(
                    "chevron-right",
                    t.space.s8 + t.space.s2,
                    if inside.is_some() {
                        c.accent_text
                    } else {
                        c.muted
                    },
                ))
                .on_click(
                    cx.listener(move |browser, _, _, cx| browser.fold_group(group, false, cx)),
                )
                .into_any_element(),
        );
        items
    }

    /// The row's editor: every view as an outlined word in its group, the
    /// panel's sections, and Done.
    fn row_editor(
        &self,
        chosen: &StatusRow,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let t = tokens();
        let mut left = Vec::new();
        for (index, group) in Group::ALL.into_iter().enumerate() {
            if index > 0 {
                left.push(row_rule());
            }
            for (kind, on) in chosen.in_group(group) {
                left.push(edit_chip(
                    format!("row-edit-{}", kind.id()),
                    kind.label(),
                    on,
                    move |browser, cx| browser.change_status_row(|row| row.set_view(kind, !on), cx),
                    cx,
                ));
            }
        }
        let model = self.layout.as_ref().map(|layout| layout.model());
        let agents = model.is_none_or(|model| model.show_agents);
        let connections = model.is_none_or(|model| model.show_connections);
        let right = vec![
            ui::text(
                div()
                    .flex_shrink_0()
                    .pl(px(t.space.s4))
                    .pr(px(t.space.s6))
                    .text_color(colors().muted),
                &t.text.label,
            )
            .child("PANEL")
            .into_any_element(),
            edit_chip(
                "row-edit-agents",
                "Agents",
                agents,
                move |browser, cx| browser.set_show_agents(!agents, cx),
                cx,
            ),
            edit_chip(
                "row-edit-connections",
                "Connections",
                connections,
                move |browser, cx| browser.set_show_connections(!connections, cx),
                cx,
            ),
            row_rule(),
            word_frame("row-edit-done", true)
                .child("Done")
                .on_click(cx.listener(|browser, _, _, cx| browser.finish_status_row(cx)))
                .into_any_element(),
        ];
        (left, right)
    }

    /// The presence word, which opens the picker.
    fn presence_item(
        &self,
        state: PresenceState,
        workspace: String,
        connection: agent_interface_roster::profiles::Connection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        word_frame("presence", false)
            .child(presence_mark(state))
            .child(presence_words(state).0)
            // The open picker closes on any press outside it, before this
            // click arrives: remember it was open.
            .capture_any_mouse_down(cx.listener(|browser, _, _, _| {
                browser.presence_press_closes = browser.presence_menu.is_some();
            }))
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    if std::mem::take(&mut browser.presence_press_closes) {
                        browser.close_menus();
                        cx.notify();
                    } else {
                        browser.open_presence_menu(
                            workspace.clone(),
                            connection.clone(),
                            event.position(),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .into_any_element()
    }

    /// What the status row has to say, but for a restart under way.
    pub(super) fn message(&self) -> Option<String> {
        self.save_notice
            .clone()
            .or_else(|| self.awaits_answer())
            .or_else(|| (!self.save_failed).then(|| self.error.clone()).flatten())
            .or_else(|| {
                self.presence_notice
                    .as_ref()
                    .filter(|notice| self.presence_notice_shown(notice))
                    .map(|notice| notice.text.clone())
            })
    }

    pub(super) fn status_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let chosen = settings::status_row();
        let row = px(t.size.status_row);
        let mut left: Vec<AnyElement> = Vec::new();
        let mut centre: Vec<AnyElement> = Vec::new();
        let mut right: Vec<AnyElement> = Vec::new();
        let mut keys: Vec<(String, &'static str)> = Vec::new();
        let editing = self
            .editing
            .as_ref()
            .map(|edit| (edit.tab, edit.target.is_none()));
        let shows_workspace = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().workspace().is_some());
        if !shows_workspace {
            self.row_editing = false;
        }
        let message = self.message().or_else(|| self.under_way());
        // A mode says what it is at the left; its keys take the middle.
        let mode: Option<Vec<(&'static str, bool)>> = if self
            .peer_edit
            .as_ref()
            .is_some_and(|e| e.field.read(cx).focus.is_focused(window))
        {
            keys = vec![("↵".into(), "save"), ("esc".into(), "cancel")];
            Some(vec![("Only you see this name", false)])
        } else if let Some((tab, new)) = editing {
            let (doing, hint) = match (tab, new) {
                (true, _) => ("Rename tab", "type a new name"),
                (false, true) => ("New workspace", "type a name"),
                (false, false) => ("Rename workspace", "type a new name"),
            };
            keys = vec![
                ("↵".into(), "save"),
                ("esc".into(), "cancel"),
                (
                    if cfg!(target_os = "macos") {
                        "⌃U"
                    } else {
                        "Ctrl+U"
                    }
                    .into(),
                    "clear",
                ),
            ];
            Some(vec![(doing, true), (hint, false)])
        } else if self.chooser.is_some() {
            keys = vec![
                ("↑↓".into(), "move"),
                ("↵".into(), "attach"),
                ("esc".into(), "back"),
            ];
            Some(vec![("Attach session", true)])
        } else {
            None
        };
        let mut squeezed = Vec::new();
        let mut scroll_groups = false;
        let clip_left = self.save_failed;
        if self.save_failed {
            left.push(ui::agent_symbol(ui::AgentState::NeedsYou).into_any_element());
            let error = match &self.error {
                Some(error) => format!("Changes not saved: {error}"),
                None => "Changes not saved".to_owned(),
            };
            let cut = self.row_cut[0].clone();
            left.push(
                self.row_message(error, &cut, window)
                    .text_color(c.attention_text)
                    .into_any_element(),
            );
            right.push(
                ui::button("retry-save", "Retry saving", ui::Button::Secondary)
                    .debug_selector(|| "retry-save".into())
                    .h(px(t.size.status_item))
                    .on_click(cx.listener(|browser, _, _, cx| browser.save(cx)))
                    .into_any_element(),
            );
            right.push(
                ui::button("discard-save", "Discard", ui::Button::Danger)
                    .h(px(t.size.status_item))
                    .on_click(cx.listener(|browser, _, _, cx| browser.discard_save(cx)))
                    .into_any_element(),
            );
        } else if self.row_editing {
            (left, right) = self.row_editor(&chosen, cx);
        } else if shows_workspace {
            let connection = self.quick_connection();
            let presence = self.status_bar_presence().filter(|_| chosen.presence);
            // What does not fold: the presence or the mode on the left and
            // the editor's control on the right. The row's padding and the
            // gaps between the parts come off the room.
            let mut cache = std::mem::take(&mut self.status_measure);
            let mut measure = Measure::new(window, &mut cache);
            let mut left_width = 0.0;
            let right_width = t.size.status_edit;
            if let Some((state, ..)) = &presence
                && mode.is_none()
            {
                left_width += t.size.icon
                    + t.space.s6
                    + measure.word(presence_words(*state).0, 0, false, false);
            }
            for (words, _) in mode.iter().flatten() {
                left_width += measure.text(words, false) + t.space.s10;
            }
            let room = self.row_width.get().map(|width| {
                f32::from(width) - t.space.s4 * 2.0 - t.space.s18 * 2.0 - left_width - right_width
            });
            let (groups, scroll) = self.drawn_groups(
                &chosen,
                connection.as_ref(),
                mode.is_none(),
                room,
                &mut measure,
                cx,
            );
            scroll_groups = scroll;
            self.status_measure = cache;
            squeezed = groups
                .iter()
                .filter(|drawn| drawn.squeezed)
                .map(|drawn| drawn.group)
                .collect();
            match mode {
                Some(mode) => left.extend(mode.into_iter().map(|(words, strong)| {
                    div()
                        .flex_shrink_0()
                        .pr(px(t.space.s10))
                        .when(strong, |el| el.text_color(c.text))
                        .child(words)
                        .into_any_element()
                })),
                None => {
                    if let Some((state, workspace, connection)) = presence {
                        left.push(self.presence_item(state, workspace, connection, cx));
                    }
                    for drawn in groups.iter().filter(|drawn| drawn.group == Group::ForYou) {
                        left.extend(self.group_items(drawn, cx));
                    }
                }
            }
            // Keep the groups' natural minimum width so the centre gives way
            // first. A scroll container would let the hints squeeze them.
            right.push(
                div()
                    .id("row-groups")
                    .flex()
                    .items_center()
                    .when(scroll_groups, |el| el.min_w_0().overflow_x_scroll())
                    .children(
                        groups
                            .iter()
                            .filter(|drawn| drawn.group != Group::ForYou)
                            .flat_map(|drawn| self.group_items(drawn, cx)),
                    )
                    .into_any_element(),
            );
            right.push(
                word_frame("row-edit", false)
                    .debug_selector(|| "row-edit".into())
                    .w(px(t.size.status_edit))
                    .px(px(0.0))
                    .justify_center()
                    .child(ui::icon("sliders-horizontal", t.size.icon, c.muted))
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Edit the row")).into())
                    .on_click(cx.listener(|browser, _, _, cx| browser.edit_status_row(cx)))
                    .into_any_element(),
            );
        } else if !self.loading {
            left.push(div().child("No library open").into_any_element());
        }
        self.squeezed = squeezed;
        // The middle: a message, saving, or opening, before a mode's keys.
        if self.saving && !self.save_failed {
            centre.push(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::dot(c.accent))
                    .child("Saving changes…")
                    .into_any_element(),
            );
        } else if let Some(message) = message {
            let cut = self.row_cut[1].clone();
            centre.push(
                self.row_message(message, &cut, window)
                    .text_color(c.attention_text)
                    .into_any_element(),
            );
        } else if self.loading && !shows_workspace {
            // Opening is routine, not a problem: say it quietly.
            centre.push(
                div()
                    .text_color(c.muted)
                    .child("Opening library…")
                    .into_any_element(),
            );
        }
        // Keys that don't fit wrap onto a second line that is never shown,
        // so whole keys give way, the last first, and none is cut. The empty
        // first item lets the first key go too.
        let mut keys_line = div()
            .debug_selector(|| "row-keys".into())
            .min_w_0()
            .h(row)
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .child(div().w(px(0.)).h(row));
        // A group that needs to scroll leaves no room for hints.
        let has_keys = !scroll_groups && !keys.is_empty() && centre.is_empty();
        for (index, (key, word)) in keys.into_iter().enumerate() {
            keys_line = keys_line.child(
                div()
                    .debug_selector(move || format!("row-key-{word}"))
                    .h(row)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .when(index > 0, |el| el.pl(px(t.space.s18)))
                    .child(
                        ui::keycap(key)
                            .bg(ui::wash(true))
                            .border_color(ui::rule_strong()),
                    )
                    .child(word),
            );
        }
        // The middle stays centred while the sides leave it room; each side
        // keeps the width of what it holds, and the middle gives way first.
        // With nothing in the middle, each side starts from what it holds,
        // so one side has the room the other does not use.
        let centred = !centre.is_empty() || has_keys;
        // The row's words touch; the editor's chips and a failed save's
        // buttons keep apart.
        let apart = self.row_editing || self.save_failed;
        let side = || {
            div()
                .flex()
                .map(|el| if centred { el.flex_1() } else { el.flex_auto() })
                .items_center()
                .when(apart, |el| el.gap(px(t.space.s2)))
        };
        let measured = self.row_width.clone();
        let measure_row = gpui::canvas(
            move |bounds, window, _| {
                let width = Some(bounds.size.width);
                if measured.get() != width {
                    measured.set(width);
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        // While a divider is pressed, the pointer may leave the row. Heard
        // on every frame: a quick click's release can come before the frame
        // drawn after its press.
        let browser = cx.entity().downgrade();
        let follow_grip = gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let moved = browser.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = moved
                            .update(cx, |browser, cx| browser.grip_moved(event.position.x, cx));
                    }
                });
                let released = browser.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = released.update(cx, |browser, cx| browser.grip_released(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();
        // A well under the panes, inset from the window's right and foot.
        ui::text(
            div()
                .debug_selector(|| "status-row".into())
                .relative()
                .h(row)
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(t.space.s18))
                .px(px(t.space.s4))
                .ml(px(t.size.pane_gap))
                .mr(px(t.size.window_inset))
                .mb(px(t.size.window_inset))
                .rounded(px(t.radius.status_row))
                .bg(c.well)
                .font_family(t.font.ui.clone())
                .text_color(c.text_2),
            &t.text.status,
        )
        .child(measure_row)
        .child(follow_grip)
        .child(
            side()
                .when(clip_left || self.row_editing, |el| {
                    el.min_w_0().overflow_hidden()
                })
                // Too many words to edit for the row: they scroll, and the
                // panel's sections and Done keep their place.
                .map(|el| {
                    if self.row_editing {
                        el.child(
                            div()
                                .id("row-edit-views")
                                .flex()
                                .flex_1()
                                .items_center()
                                .gap(px(t.space.s2))
                                .min_w_0()
                                .overflow_x_scroll()
                                .children(left),
                        )
                    } else {
                        el.children(left)
                    }
                }),
        )
        .child(
            div()
                .flex()
                .flex_shrink_1()
                .min_w_0()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .gap(px(t.space.s2))
                .children(centre)
                .when(has_keys, |el| el.child(keys_line)),
        )
        .child(
            side()
                .justify_end()
                // Only the row's groups give way; Done and Retry never do.
                .when(apart, |el| el.flex_none())
                .when(scroll_groups, |el| el.min_w_0())
                .children(right),
        )
        .into_any_element()
    }

    fn status_bar_presence(
        &self,
    ) -> Option<(
        PresenceState,
        String,
        agent_interface_roster::profiles::Connection,
    )> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(connection) => self
                .active_agents()
                .and_then(|agents| agents.presence())
                .map(|presence| (presence.state, space.id.clone(), connection.clone())),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn status_bar_presence_state(&self) -> Option<PresenceState> {
        self.status_bar_presence().map(|(state, _, _)| state)
    }

    #[cfg(test)]
    pub(super) fn open_status_presence_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, workspace, connection)) = self.status_bar_presence() else {
            return false;
        };
        self.open_presence_menu(
            workspace,
            connection,
            gpui::point(px(100.0), px(780.0)),
            window,
            cx,
        );
        true
    }

    #[cfg(test)]
    pub(super) fn choose_status_presence(&mut self, state: PresenceState, cx: &mut Context<Self>) {
        self.choose_presence(state, cx);
    }

    fn open_presence_menu(
        &mut self,
        workspace: String,
        connection: agent_interface_roster::profiles::Connection,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus();
        // Choosing again says anew whether it worked.
        self.presence_notice = None;
        // Opened upward, a little above the status row, at its left: its
        // right is `window_inset` from the window's.
        let t = tokens();
        let viewport = window.viewport_size();
        let above = t.size.window_inset + t.size.status_row + t.space.s10;
        let top = viewport.height - px(above);
        let left = match self.row_width.get() {
            Some(width) => viewport.width - px(t.size.window_inset) - width,
            None => at.x,
        };
        self.menu_at = Some(gpui::point(left, top));
        self.presence_menu = Some((workspace, connection));
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// The presence picker: the three states, each with what it means after
    /// it, the current one checked.
    pub(super) fn presence_options(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let current = self
            .active_agents()
            .and_then(|agents| agents.presence())
            .map(|presence| presence.state);
        let width = px(t.size.presence_menu);
        // As wide as its longest row, never narrower than the board's.
        let mut menu = ui::menu().min_w(width);
        for state in PresenceState::ALL {
            let (label, meaning) = presence_words(state);
            let check = ui::tick(t.size.menu_icon);
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("presence-{label}")))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .h(px(t.size.menu_row))
                    .px(px(t.space.s8))
                    .rounded(px(t.radius.menu_item))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|el| el.bg(ui::wash(true)))
                    .child(
                        div()
                            .w(px(t.size.icon_large))
                            .flex()
                            .flex_shrink_0()
                            .justify_center()
                            .child(presence_mark(state)),
                    )
                    .child(div().flex_shrink_0().text_color(c.text).child(label))
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.muted),
                            &t.text.status,
                        )
                        .child(meaning),
                    )
                    .when(current == Some(state), |el| el.child(check))
                    .on_click(cx.listener(move |browser, _, _, cx| {
                        browser.choose_presence(state, cx);
                    })),
            );
        }
        menu
    }

    /// The workspace shown now, when it is bound through `connection` itself:
    /// a connection replaced since, even to the same profile, is not.
    pub(super) fn presence_workspace(
        &self,
        connection: &agent_interface_roster::profiles::Connection,
    ) -> Option<String> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(current) if current.connection_key() == connection.connection_key() => {
                Some(space.id.clone())
            }
            _ => None,
        }
    }

    /// Whether `notice`'s workspace is shown, bound over its connection.
    fn presence_notice_shown(&self, notice: &PresenceNotice) -> bool {
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return false;
        };
        space.id == notice.workspace
            && matches!(
                self.workspace_profiles.route(space),
                Route::Bound(current) if current.connection_key() == notice.connection
            )
    }

    /// Whether `workspace` is shown, bound over `connection`, and its
    /// profile has a presence to show.
    pub(super) fn presence_shown(
        &self,
        workspace: &str,
        connection: &agent_interface_roster::profiles::Connection,
    ) -> bool {
        self.presence_workspace(connection).as_deref() == Some(workspace)
            && self
                .active_agents()
                .is_some_and(|agents| agents.presence().is_some())
    }

    /// Set the presence of the profile the open picker belongs to, unless
    /// the window has moved to another workspace or profile since it
    /// opened, the profile no longer has presence,
    /// or an earlier choice for that profile is still on its way. The stream brings the new
    /// state back to the pill; a refusal is said in the bar whenever that
    /// workspace is shown, until a choice there succeeds.
    fn choose_presence(&mut self, state: PresenceState, cx: &mut Context<Self>) {
        let Some((workspace, connection)) = self.presence_menu.take() else {
            return;
        };
        self.close_menus();
        cx.notify();
        let key = connection.connection_key();
        let profile = connection.identity().profile_id.clone();
        if self.presence_writing.contains(&profile) || !self.presence_shown(&workspace, &connection)
        {
            return;
        }
        self.presence_writing.insert(profile.clone());
        let answered = connection.clone();
        let work = cx
            .background_executor()
            .spawn(async move { connection.set_presence(state) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |browser, cx| {
                browser.presence_writing.remove(&profile);
                match result {
                    Ok(_) => {
                        if browser.presence_notice.as_ref().is_some_and(|notice| {
                            notice.workspace == workspace && notice.connection == key
                        }) {
                            browser.presence_notice = None;
                        }
                    }
                    // Said only while that workspace is still bound over that
                    // connection.
                    Err(_)
                        if browser.presence_workspace(&answered).as_deref()
                            != Some(workspace.as_str()) => {}
                    Err(error) => {
                        let why = match error {
                            AddError::Refused(reason) => reason,
                            AddError::NeedsPro(feature) => feature.needs_pro().to_owned(),
                            AddError::Connection(error) => error
                                .home_refusal()
                                .unwrap_or("Agent Interface Core did not answer.")
                                .to_owned(),
                        };
                        browser.presence_notice = Some(PresenceNotice {
                            workspace,
                            connection: key,
                            text: format!("Presence not changed: {why}"),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
