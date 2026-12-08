//! The peer list: a row per connection and request, the All and Waiting on
//! you choice, a filter, and this profile pinned at the bottom. Minimised, it
//! is a strip of marks; at [`Width::Narrow`] a chooser in the thread header
//! stands in for it.
use super::live::{self, Form, peer_mark};
use super::rules;
use super::*;
use crate::desktop::peer_inbox::{Selection, Summary};
use agent_interface_roster::profiles::peers as api;
use api::Direction;

/// How much room the pane has, which decides how the peer list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Width {
    /// The list shows open or minimised, as saved for the workspace.
    Wide,
    /// The list starts minimised, and a choice lasts for this pane only.
    Medium,
    /// A chooser in the thread header stands in for the list.
    Narrow,
}

impl Width {
    pub(super) fn of(width: f32) -> Self {
        let t = tokens();
        if width < t.size.connections_narrow {
            Self::Narrow
        } else if width < t.size.connections_split {
            Self::Medium
        } else {
            Self::Wide
        }
    }
}

/// How the thread header shows the two gates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Gates {
    /// Each gate's word, Incoming or Outgoing, beside its segments.
    Words,
    /// Only each gate's direction icon beside its segments; the word is
    /// its tooltip and accessible name.
    Icons,
    /// One button that opens both gates.
    Folded,
}

/// What the thread header shows at its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeaderFit {
    pub gates: Gates,
    pub fingerprint: bool,
}

// Widths in px, measured from the Linux check's 1280 px capture of a
// connected thread's header (a 790 px thread column).
/// Left padding, the 24 px mark, a name allowance of 120 px (longer
/// names give way), the Connected tag (81 px) and the gaps between them.
const HEADER_NAMED: f32 = 20.0 + 24.0 + 10.0 + 120.0 + 10.0 + 81.0 + 10.0;
/// The fingerprint (82 px), the copy button and their gaps.
const HEADER_FINGERPRINT: f32 = 82.0 + 10.0 + 24.0 + 10.0;
/// Both gates with their words, from the Incoming icon to the end of ⋯.
const HEADER_WORDS: f32 = 433.0;
/// The same without the two words and their 6 px gaps (52 and 53 px).
const HEADER_ICONS: f32 = HEADER_WORDS - (6.0 + 52.0) - (6.0 + 53.0);
/// The folded gates button (147 px), a gap and ⋯.
const HEADER_FOLDED: f32 = 147.0 + 6.0 + 28.0;
/// The right padding.
const HEADER_END: f32 = 14.0;

/// The header's fit for a thread column `thread` px wide: the widest gates
/// that fit beside the name, then the fingerprint if it still has room.
pub(super) fn header_fit(width: Width, thread: f32) -> HeaderFit {
    let fits = |controls: f32| thread >= HEADER_NAMED + controls + HEADER_END;
    let (gates, controls) = if width == Width::Narrow {
        (Gates::Folded, HEADER_FOLDED)
    } else if fits(HEADER_WORDS) {
        (Gates::Words, HEADER_WORDS)
    } else if fits(HEADER_ICONS) {
        (Gates::Icons, HEADER_ICONS)
    } else {
        (Gates::Folded, HEADER_FOLDED)
    };
    HeaderFit {
        gates,
        fingerprint: width != Width::Narrow && fits(controls + HEADER_FINGERPRINT),
    }
}

/// The key a workspace's minimised peer list is saved under: its profile
/// and its workspace, or the workspace alone when it has no profile.
pub(super) fn list_key(profile: Option<&str>, workspace: &str) -> String {
    match profile {
        Some(profile) => format!("{profile}/{workspace}"),
        None => workspace.to_owned(),
    }
}

/// Set a pane's peer list key and profile name from where it is, and say
/// whether either changed.
pub(super) fn place(
    (key, profile_name): (&mut Option<String>, &mut Option<String>),
    profile: Option<&str>,
    workspace: &str,
    name: Option<&str>,
) -> bool {
    let next = (Some(list_key(profile, workspace)), name.map(str::to_owned));
    let changed = (&*key, &*profile_name) != (&next.0, &next.1);
    (*key, *profile_name) = next;
    changed
}

/// Whether the list is minimised: as saved when wide, else as chosen in
/// this pane, and minimised until something is chosen.
pub(super) fn minimised(width: Width, saved: bool, local: Option<bool>) -> bool {
    match width {
        Width::Wide => saved,
        _ => local.unwrap_or(true),
    }
}

/// A toggle: what to save for the workspace, if anything, and the pane's
/// own choice. Only a choice made wide is saved, so a narrow pane beside
/// another never changes how the wide list opens.
pub(super) fn toggle(
    width: Width,
    saved: bool,
    local: Option<bool>,
) -> (Option<bool>, Option<bool>) {
    let next = !minimised(width, saved, local);
    match width {
        Width::Wide => (Some(next), None),
        _ => (None, Some(next)),
    }
}

/// How a row's trailing word reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Badge {
    /// Waiting on the person: a review or a request.
    Waiting,
    Quiet,
    /// A refusal, such as a declined request.
    Failed,
}

/// One row of the list.
#[derive(Debug, PartialEq)]
pub(in crate::desktop) struct Entry {
    pub selection: Selection,
    pub name: Option<String>,
    pub peer_id: String,
    pub connected: bool,
    pub badge: Option<(String, Badge)>,
    /// Whether it waits on the person: a review or a request, never a
    /// refusal, which only takes the attention colour.
    pub needs: bool,
}

impl Entry {
    pub(super) fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        rules::display_name(self.name.as_deref())
            .to_lowercase()
            .contains(&query)
            || self.peer_id.to_lowercase().contains(&query)
            || rules::fingerprint(&self.peer_id).contains(&query)
    }
}

/// The row the waiting count opens: the first that waits on the person
/// other than the one shown, else the one shown.
pub(super) fn next_waiting(rows: &[Entry], shown: Option<&Selection>) -> Option<Selection> {
    let waiting = || rows.iter().filter(|e| e.needs);
    waiting()
        .find(|e| Some(&e.selection) != shown)
        .or_else(|| waiting().next())
        .map(|e| e.selection.clone())
}

/// The rows for `summary`: requests not yet accepted, then connections.
pub(in crate::desktop) fn entries(summary: &Summary) -> Vec<Entry> {
    let overview = &summary.overview;
    let requests = overview
        .invitations
        .iter()
        .filter(|r| r.state != "accepted")
        .map(|r| {
            let badge = match (r.direction, r.state.as_str()) {
                (Direction::Incoming, "pending") => ("request".to_owned(), Badge::Waiting),
                (Direction::Outgoing, "pending") => ("pending".to_owned(), Badge::Quiet),
                (Direction::Outgoing, "declined") => ("declined".to_owned(), Badge::Failed),
                (_, state) => (state.replace('_', " "), Badge::Quiet),
            };
            Entry {
                selection: Selection::Request(r.request_id.clone()),
                name: r.display_name.clone(),
                peer_id: r.peer_id.clone(),
                connected: false,
                needs: badge.1 == Badge::Waiting,
                badge: Some(badge),
            }
        });
    let connections = overview.connections.iter().map(|p| {
        let count = summary.count(&p.connection.generation);
        let badge = if count > 0 {
            Some((format!("{count} to review"), Badge::Waiting))
        } else if p.state == "connected" {
            None
        } else if p.state == "revocation_pending" {
            // A disconnect the relay refused for good is a refusal.
            let refused = p.revocation_failure.is_some();
            Some((
                "stopped".to_owned(),
                if refused { Badge::Failed } else { Badge::Quiet },
            ))
        } else if p.state == "disconnected" && p.disconnect_reason.is_some() {
            // An ending the service explains is one to notice.
            Some(("ended".to_owned(), Badge::Failed))
        } else {
            Some((p.state.replace('_', " "), Badge::Quiet))
        };
        Entry {
            selection: Selection::Peer(p.connection.clone()),
            name: p.display_name.clone(),
            peer_id: p.connection.peer_id.clone(),
            connected: p.state == "connected",
            badge,
            needs: count > 0,
        }
    });
    requests.chain(connections).collect()
}

pub(in crate::desktop) fn badge_color(badge: Badge) -> gpui::Rgba {
    let c = colors();
    match badge {
        Badge::Waiting => c.accent_text,
        Badge::Quiet => c.muted,
        Badge::Failed => c.attention_text,
    }
}

/// A connection row's trailing word in its badge's colour, after a dot when
/// it waits on the person: the panel's and the new pane's.
pub(in crate::desktop) fn badge(label: &str, badge: Badge) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .text_color(badge_color(badge)),
        &t.text.meta,
    )
    .when(badge == Badge::Waiting, |state| {
        state.child(ui::dot(c.accent))
    })
    .child(label.to_owned())
}

/// A connection's name colour: dimmer for an unnamed profile.
pub(in crate::desktop) fn name_color(name: Option<&str>) -> gpui::Rgba {
    let c = colors();
    if name.is_some_and(|n| !n.trim().is_empty()) {
        c.text
    } else {
        c.text_2
    }
}

impl Pane {
    /// Whether the list is minimised now.
    pub(super) fn list_minimised(&self) -> bool {
        let saved = self
            .list_key
            .as_deref()
            .is_some_and(crate::desktop::settings::peer_list_minimised);
        minimised(self.width, saved, self.list_local)
    }

    /// Minimise or show the list. Its minimise and show buttons share one
    /// focus handle, so focus moves to the button that takes the other's
    /// place.
    fn toggle_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_focus(&self.list_focus.clone(), window, cx);
        let saved = self
            .list_key
            .as_deref()
            .is_some_and(crate::desktop::settings::peer_list_minimised);
        let (save, local) = toggle(self.width, saved, self.list_local);
        self.list_local = local;
        if let (Some(minimised), Some(key)) = (save, &self.list_key) {
            use crate::desktop::settings;
            settings::set_peer_list_minimised(key, minimised);
            settings::save_in_background(settings::Settings::current(), |result| {
                if let Err(error) = result {
                    tracing::warn!(%error, "Peer list choice not saved");
                }
            });
        }
        cx.notify();
    }

    fn plus(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        ui::interaction_icon_button("connect-peer", "plus", "Connect a profile")
            .tab_stop(true)
            .track_focus(&self.entry)
            .on_click(cx.listener(|p, _, w, cx| {
                // ＋ closes its own popover, also when a press outside the
                // popover has just closed it.
                if p.connecting() || p.just_dismissed(Menu::Connect) {
                    p.live.form = None;
                    cx.notify();
                } else {
                    p.show_form(Form::Connect, w, cx)
                }
            }))
    }

    /// The open list, 248 px wide.
    pub(super) fn peer_list(
        &self,
        s: &Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let all = entries(s);
        // The same count as the footer's: requests, and messages and shares
        // to review.
        let waiting = s.requests() + s.reviews();
        let query = self.filter.read(cx).value().to_owned();
        let scroll = self.list_scroll("live-peers-scroll", window, cx);
        let mut rows = div()
            .id("live-peers")
            .track_scroll(&scroll)
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.size.hairline));
        let mut shown = 0;
        for entry in all
            .into_iter()
            .filter(|e| (!self.needs_you || e.needs) && e.matches(&query))
        {
            shown += 1;
            let row = self.peer_row(entry, cx);
            rows = rows.child(self.in_view(row, None, &scroll, window, cx));
        }
        if shown == 0 {
            rows = rows.child(no_rows(
                if s.overview.connections.is_empty() && s.overview.invitations.is_empty() {
                    "No connections yet."
                } else {
                    "No matching peers"
                },
            ));
        }
        let mut segments = ui::segments()
            .border(px(t.size.hairline))
            .border_color(c.line_strong);
        for (needs, label) in [
            (false, "All".to_owned()),
            (true, format!("Waiting on you · {waiting}")),
        ] {
            segments = segments.child(
                ui::segment(format!("filter-{needs}"), label, self.needs_you == needs)
                    .focus_visible(|el| {
                        el.border(px(tokens().size.focus_ring))
                            .border_color(colors().focus)
                    })
                    .flex_1()
                    .justify_center()
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.needs_you = needs;
                        cx.notify();
                    })),
            );
        }
        div()
            .w(px(t.size.peer_list))
            .flex_shrink_0()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(t.space.s8))
            .border_r(px(t.size.hairline))
            .border_color(c.line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s2))
                    .h(px(t.size.row))
                    .pl(px(t.space.s8))
                    .child(
                        ui::text(div().flex_1().text_color(c.muted), &t.text.label).child("PEERS"),
                    )
                    .child(self.plus(cx))
                    .child(
                        ui::interaction_icon_button(
                            "minimise-peers",
                            "panel-left-close",
                            "Minimise the peer list",
                        )
                        .track_focus(&self.list_focus)
                        .on_click(cx.listener(|p, _, w, cx| p.toggle_list(w, cx))),
                    ),
            )
            .child(segments.mt(px(t.space.s2)).mb(px(t.space.s8)))
            .child(ui::filter_frame().mb(px(t.space.s8)).child(hinted(
                &self.filter,
                "Filter peers",
                cx,
            )))
            .child(rows)
            .child(self.this_profile(&s.overview.local_id, cx))
    }

    fn peer_row(&self, entry: Entry, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let selected = self.live.selected.as_ref() == Some(&entry.selection);
        let id = match &entry.selection {
            Selection::Peer(g) => format!("peer-{}", g.generation),
            Selection::Request(r) => format!("invite-{r}"),
        };
        let named = entry.name.as_deref().is_some_and(|n| !n.trim().is_empty());
        let second = if named && entry.connected {
            ui::text(
                div().flex().items_center().gap(px(t.space.s4)),
                &t.text.meta,
            )
            .text_color(c.muted)
            .child(ui::dot(c.ok))
            .child("connected")
        } else {
            ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                .text_color(c.muted)
                .child(rules::fingerprint(&entry.peer_id))
        };
        let selection = entry.selection.clone();
        div()
            .id(id)
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.peer_row))
            .px(px(t.space.s8))
            .rounded(px(t.radius.row))
            .whitespace_nowrap()
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
            .child(peer_mark(
                entry.name.as_deref(),
                t.size.view_tile - t.space.s4,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(if named { c.text } else { c.text_2 })
                            .when(named, |el| el.font_weight(t.text.row_selected.weight()))
                            .child(rules::display_name(entry.name.as_deref()).to_owned()),
                    )
                    .child(second),
            )
            .children(entry.badge.map(|(label, badge)| {
                ui::text(
                    div().flex_shrink_0().text_color(badge_color(badge)),
                    &t.text.meta,
                )
                .child(label)
            }))
            .on_click(cx.listener(move |p, _, _, cx| p.pick(Some(selection.clone()), cx)))
    }

    /// This profile's mark, name and short fingerprint, with Copy ID.
    fn this_profile(&self, local: &str, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let name = self.profile_name.as_deref().unwrap_or("This profile");
        let copied = self.copied.as_deref() == Some("copy-local-id");
        let local = local.to_owned();
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .mx(px(-t.space.s8))
            .px(px(t.space.s16))
            .pt(px(t.space.s10))
            .pb(px(t.space.s4))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .child(ui::text(div().text_color(c.muted), &t.text.label).child("THIS PROFILE"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .whitespace_nowrap()
                    .child(ui::profile_mark(name, t.size.view_tile - t.space.s4))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s2))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(c.text)
                                    .child(name.to_owned()),
                            )
                            .child(
                                ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                                    .text_color(c.muted)
                                    .child(rules::fingerprint(&local)),
                            ),
                    )
                    .child(
                        small_button("copy-local-id", if copied { "Copied" } else { "Copy ID" })
                            .on_click(cx.listener(move |p, _, _, cx| {
                                p.copy("copy-local-id".into(), local.clone(), cx)
                            })),
                    ),
            )
    }

    /// The minimised list: a 48 px strip of marks.
    pub(super) fn peer_strip(
        &self,
        s: &Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let strip = div()
            .w(px(t.size.peer_strip))
            .flex_shrink_0()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t.space.s6))
            .py(px(t.space.s8))
            .border_r(px(t.size.hairline))
            .border_color(c.line)
            .child(
                ui::interaction_icon_button(
                    "expand-peers",
                    "panel-left-open",
                    "Show the peer list",
                )
                .track_focus(&self.list_focus)
                .on_click(cx.listener(|p, _, w, cx| p.toggle_list(w, cx))),
            )
            .child(self.plus(cx))
            .child(
                div()
                    .w(px(t.size.view_tile - t.space.s4))
                    .h(px(t.size.hairline))
                    .my(px(t.space.s2))
                    .bg(c.line),
            );
        let scroll = self.list_scroll("peer-strip-scroll", window, cx);
        let mut marks = div()
            .id("peer-strip")
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t.space.s6));
        for entry in entries(s) {
            let selected = self.live.selected.as_ref() == Some(&entry.selection);
            let id = match &entry.selection {
                Selection::Peer(g) => format!("strip-{}", g.generation),
                Selection::Request(r) => format!("strip-{r}"),
            };
            let selection = entry.selection.clone();
            // The strip shows only marks, so each says whose it is on hover.
            let mut tip = rules::display_name(entry.name.as_deref()).to_owned();
            if entry.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
                tip = format!("{tip} {}", rules::fingerprint(&entry.peer_id));
            }
            if let Some((label, _)) = &entry.badge {
                tip = format!("{tip} · {label}");
            }
            let mark = mark_button(id, selected)
                .tooltip(move |_, cx| cx.new(|_| live::tip(tip.clone())).into())
                .child(peer_mark(
                    entry.name.as_deref(),
                    t.size.view_tile - t.space.s4,
                ))
                .children(
                    entry
                        .badge
                        .as_ref()
                        .and_then(|(_, badge)| match badge {
                            Badge::Waiting => Some(c.accent),
                            Badge::Failed => Some(c.attention),
                            Badge::Quiet => None,
                        })
                        .map(|dot| {
                            div()
                                .absolute()
                                .top(px(t.space.s2))
                                .right(px(t.space.s2))
                                .size(px(t.space.s8 + t.space.s4))
                                .rounded_full()
                                .bg(dot)
                                .border(px(t.space.s2))
                                .border_color(if selected { c.selected } else { c.surface })
                        }),
                )
                .on_click(cx.listener(move |p, _, _, cx| p.pick(Some(selection.clone()), cx)));
            marks = marks.child(self.in_view(mark, None, &scroll, window, cx));
        }
        let name = self
            .profile_name
            .as_deref()
            .unwrap_or("This profile")
            .to_owned();
        let local = s.overview.local_id.clone();
        let copied = self.copied.as_deref() == Some("strip-local");
        let tip: SharedString = format!("{name}: copy this profile's connection ID").into();
        strip.child(marks).child(
            mark_button("strip-local", false)
                .tooltip(move |_, cx| cx.new(|_| live::tip(tip.clone())).into())
                .map(|el| {
                    if copied {
                        el.child(ui::icon("check", t.size.icon, c.ok))
                    } else {
                        el.child(ui::profile_mark(&name, t.size.view_tile - t.space.s4))
                    }
                })
                .on_click(
                    cx.listener(move |p, _, _, cx| p.copy("strip-local".into(), local.clone(), cx)),
                ),
        )
    }

    /// Under the narrow width: the chosen peer as a button whose menu lists
    /// every peer and the way to connect another.
    pub(super) fn peer_chooser(
        &self,
        s: &Summary,
        name: Option<&str>,
        label: &str,
        peer_id: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let waiting = entries(s)
            .iter()
            .any(|e| e.needs && Some(&e.selection) != self.live.selected.as_ref());
        let mut chooser = div().relative().min_w_0().child(
            div()
                .id("peer-chooser")
                .focus_visible(|el| {
                    el.border(px(tokens().size.focus_ring))
                        .border_color(colors().focus)
                })
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .min_w_0()
                .h(px(t.size.icon_button + t.space.s4))
                .pl(px(t.space.s6))
                .pr(px(t.space.s8))
                .rounded(px(t.radius.row))
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .bg(c.field)
                .cursor_pointer()
                // ＋ is not drawn this narrow, so the chooser takes the
                // pane's first focus and gets it back when a menu closes.
                .track_focus(&self.entry)
                .hover(|el| el.bg(colors().hover))
                .child(peer_mark(name, t.size.message_avatar))
                .child(
                    ui::text(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text),
                        &t.text.row_selected,
                    )
                    .child(label.to_owned()),
                )
                // An unnamed connection is told apart by its fingerprint.
                .children(
                    peer_id
                        .filter(|_| rules::display_name(name) == "Unnamed profile")
                        .map(|id| {
                            ui::text(
                                div().flex_shrink_0().font_family(t.font.mono.clone()),
                                &t.text.key,
                            )
                            .text_color(c.muted)
                            .child(rules::fingerprint(id))
                        }),
                )
                .when(waiting, |el| el.child(ui::dot(c.accent)))
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                .on_click(cx.listener(|p, _, w, cx| p.toggle_menu(Menu::Peers, w, cx))),
        );
        if self.menu == Menu::Peers {
            let mut menu = self
                .menu_frame(cx)
                .absolute()
                .top(px(t.size.button + t.space.s4))
                .left_0()
                .w(px(t.size.peer_list));
            for entry in entries(s) {
                let selection = entry.selection.clone();
                let id = match &entry.selection {
                    Selection::Peer(g) => format!("choose-{}", g.generation),
                    Selection::Request(r) => format!("choose-{r}"),
                };
                menu = menu.child(
                    ui::menu_item(
                        id,
                        None,
                        rules::display_name(entry.name.as_deref()).to_owned(),
                        None,
                    )
                    .focus_visible(|el| {
                        el.border(px(tokens().size.focus_ring))
                            .border_color(colors().focus)
                    })
                    // An unnamed connection is told apart by its fingerprint.
                    .when(
                        entry.name.as_deref().is_none_or(|n| n.trim().is_empty()),
                        |el| {
                            el.child(
                                ui::text(
                                    div().flex_shrink_0().font_family(t.font.mono.clone()),
                                    &t.text.key,
                                )
                                .text_color(c.muted)
                                .child(rules::fingerprint(&entry.peer_id)),
                            )
                        },
                    )
                    .children(entry.badge.map(|(label, badge)| {
                        ui::text(
                            div().flex_shrink_0().text_color(badge_color(badge)),
                            &t.text.meta,
                        )
                        .child(label)
                    }))
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(move |p, _, w, cx| {
                        p.keep_focus(&p.entry.clone(), w, cx);
                        p.pick(Some(selection.clone()), cx)
                    })),
                );
            }
            menu = menu.child(ui::menu_rule()).child(
                ui::menu_item(
                    "choose-connect",
                    Some(ui::icon("plus", t.size.icon, c.muted)),
                    "Connect a profile",
                    None,
                )
                .focus_visible(|el| {
                    el.border(px(tokens().size.focus_ring))
                        .border_color(colors().focus)
                })
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(|p, _, w, cx| {
                    p.menu = Menu::None;
                    p.show_form(Form::Connect, w, cx)
                })),
            );
            chooser = chooser.child(gpui::deferred(menu).with_priority(1));
        }
        chooser
    }
}

/// A 36 px square holding a mark, `selected` filled.
fn mark_button(id: impl Into<SharedString>, selected: bool) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let size = t.size.view_tile + t.space.s8;
    div()
        .id(id.into())
        .focus_visible(|el| {
            el.border(px(tokens().size.focus_ring))
                .border_color(colors().focus)
        })
        .relative()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px(t.radius.row))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .when(selected, |el| el.bg(c.selected))
        .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
}

/// A small bordered text button, such as Copy ID.
pub(super) fn small_button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(t.size.icon_button))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .bg(c.field)
            .text_color(c.text_2)
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|el| el.bg(colors().hover)),
        &t.text.meta,
    )
    .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn peer(
        generation: &str,
        name: Option<&str>,
        state: &str,
        revocation_failure: Option<&str>,
        reason: Option<&str>,
    ) -> api::Peer {
        api::Peer {
            connection: api::Generation {
                peer_id: format!("v1:{generation:0>64}"),
                generation: generation.into(),
            },
            display_name: name.map(str::to_owned),
            state: state.into(),
            gates: api::Gates {
                incoming: api::Policy::Review,
                outgoing: api::Policy::Review,
            },
            revocation_failure: revocation_failure
                .map(|code| api::RevocationFailure { code: code.into() }),
            disconnect_reason: reason.map(|note| api::DisconnectReason {
                code: api::DisconnectCode::RelayForgot,
                note: note.into(),
            }),
        }
    }

    fn invitation(
        id: &str,
        state: &str,
        direction: Direction,
        name: Option<&str>,
    ) -> api::Invitation {
        api::Invitation {
            request_id: id.into(),
            peer_id: format!("v1:{id:0>64}"),
            display_name: name.map(str::to_owned),
            direction,
            expires_at: "2026-01-01T00:00:00Z".into(),
            state: state.into(),
            generation: None,
        }
    }

    #[test]
    fn peer_entries_filter_accepted_invitations_badge_states_match_and_pick_next_waiting() {
        let mut overview = api::Overview {
            local_id: format!("v1:{}", "0".repeat(64)),
            connections: vec![
                peer("a1", Some("Alpha"), "connected", None, None),
                peer(
                    "b2",
                    Some("Beta"),
                    "revocation_pending",
                    Some("relay_denied"),
                    None,
                ),
                peer(
                    "c3",
                    Some("Gamma"),
                    "disconnected",
                    None,
                    Some("relay forgot"),
                ),
                peer("d4", Some("Delta"), "disconnected", None, None),
            ],
            invitations: vec![
                invitation(
                    "req-in",
                    "pending",
                    Direction::Incoming,
                    Some("Incoming Peer"),
                ),
                invitation(
                    "req-out",
                    "pending",
                    Direction::Outgoing,
                    Some("Outgoing Peer"),
                ),
                invitation(
                    "req-dec",
                    "declined",
                    Direction::Outgoing,
                    Some("Declined Peer"),
                ),
                invitation(
                    "req-acc",
                    "accepted",
                    Direction::Incoming,
                    Some("Already Accepted"),
                ),
            ],
            pending_reviews: 1,
            pending_share_reviews: 0,
        };
        let counts = HashMap::from([("a1".to_owned(), 1usize)]);
        let summary = Summary::with_counts(overview.clone(), counts.clone());

        let items = entries(&summary);
        // Accepted invitation is excluded; 3 non-accepted invitations + 4 connections remain.
        assert_eq!(items.len(), 7);
        assert!(
            items
                .iter()
                .all(|e| e.name.as_deref() != Some("Already Accepted"))
        );

        let entry_of = |sel: &Selection| items.iter().find(|e| &e.selection == sel).unwrap();
        let req_in = Selection::Request("req-in".into());
        let req_out = Selection::Request("req-out".into());
        let req_dec = Selection::Request("req-dec".into());
        let peer_a = Selection::Peer(overview.connections[0].connection.clone());
        let peer_b = Selection::Peer(overview.connections[1].connection.clone());
        let peer_c = Selection::Peer(overview.connections[2].connection.clone());
        let peer_d = Selection::Peer(overview.connections[3].connection.clone());

        assert!(entry_of(&req_in).needs);
        assert_eq!(
            entry_of(&req_in).badge,
            Some(("request".into(), Badge::Waiting))
        );
        assert!(!entry_of(&req_out).needs);
        assert_eq!(
            entry_of(&req_out).badge,
            Some(("pending".into(), Badge::Quiet))
        );
        assert!(!entry_of(&req_dec).needs);
        assert_eq!(
            entry_of(&req_dec).badge,
            Some(("declined".into(), Badge::Failed))
        );

        assert!(entry_of(&peer_a).needs);
        assert_eq!(
            entry_of(&peer_a).badge,
            Some(("1 to review".into(), Badge::Waiting))
        );
        assert!(!entry_of(&peer_b).needs);
        assert_eq!(
            entry_of(&peer_b).badge,
            Some(("stopped".into(), Badge::Failed))
        );
        assert!(!entry_of(&peer_c).needs);
        assert_eq!(
            entry_of(&peer_c).badge,
            Some(("ended".into(), Badge::Failed))
        );
        assert!(!entry_of(&peer_d).needs);
        assert_eq!(
            entry_of(&peer_d).badge,
            Some(("disconnected".into(), Badge::Quiet))
        );

        // Entry::matches searches display name, full peer_id, and short fingerprint case-insensitively.
        let alpha = entry_of(&peer_a);
        assert!(alpha.matches("alp"));
        assert!(alpha.matches(&alpha.peer_id[..10]));
        assert!(alpha.matches(&rules::fingerprint(&alpha.peer_id)));
        assert!(!alpha.matches("zzznomatch"));

        // next_waiting prefers another waiting item over `shown`, falling back to `shown` when it is the only one.
        assert_eq!(next_waiting(&items, Some(&req_in)), Some(peer_a.clone()));
        assert_eq!(next_waiting(&items, Some(&peer_a)), Some(req_in.clone()));
        overview.invitations.clear();
        let single_waiting = entries(&Summary::with_counts(overview, counts));
        assert_eq!(next_waiting(&single_waiting, Some(&peer_a)), Some(peer_a));
    }

    #[test]
    fn minimised_toggle_persists_only_when_wide_and_place_tracks_changes() {
        assert_eq!(list_key(Some("prof"), "ws"), "prof/ws");
        assert_eq!(list_key(None, "ws"), "ws");

        let mut key = None;
        let mut profile_name = None;
        assert!(place(
            (&mut key, &mut profile_name),
            Some("prof"),
            "ws",
            Some("Work")
        ));
        assert_eq!(key.as_deref(), Some("prof/ws"));
        assert_eq!(profile_name.as_deref(), Some("Work"));
        assert!(!place(
            (&mut key, &mut profile_name),
            Some("prof"),
            "ws",
            Some("Work")
        ));

        // Wide uses saved state and returns a value to persist; Medium/Narrow default to minimised
        // and only update the pane-local override without persisting.
        assert!(!minimised(Width::Wide, false, Some(true)));
        assert_eq!(toggle(Width::Wide, false, Some(true)), (Some(true), None));
        assert_eq!(toggle(Width::Wide, true, None), (Some(false), None));

        assert!(minimised(Width::Medium, false, None));
        assert_eq!(toggle(Width::Medium, false, None), (None, Some(false)));
        assert!(!minimised(Width::Medium, false, Some(false)));
        assert_eq!(toggle(Width::Narrow, true, Some(false)), (None, Some(true)));
    }
}
