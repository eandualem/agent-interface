//! How the create-agent form draws: its rows, the tool and model choices,
//! the setup guide and the Start button.

use super::*;

/// Commands shown in the sandbox warning's inline help: each works from any
/// folder and copies exactly as written.
const SANDBOX_CHECK: &str = "sysctl kernel.apparmor_restrict_unprivileged_userns";
const SANDBOX_DOCTOR: &str = "\"$HOME/.local/bin/agent-interface\" doctor";
const SANDBOX_RESTART: &str = "\"$HOME/.local/bin/agent-interface\" service restart";

/// A row of the form: `label` in the label column, then `control`.
fn line(label: &'static str, control: gpui::AnyElement) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s12))
        .child(
            ui::text(
                div()
                    .w(px(t.space.s28 * 2.5))
                    .flex_shrink_0()
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(control),
        )
}
/// A note in the form, in muted text.
fn note(text: SharedString) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.muted), &t.text.meta).child(text)
}
/// A note in the form that asks for attention.
fn attention(text: SharedString) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.attention_text), &t.text.meta).child(text)
}
impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.guide {
            return self.guide_body(window, cx).into_any_element();
        }
        let (t, c) = (tokens(), colors());
        let ticket = self.ticket.0.clone();
        let mut body = div().flex().flex_col().gap(px(t.space.s10));
        match &self.state {
            State::Loading => body = body.child(note("Checking this profile's tools…".into())),
            State::Unchecked(_) => {
                body = body
                    .child(note(
                        "A saved setup could not be read. Forget it under Earlier setups to \
                         continue, then check again."
                            .into(),
                    ))
                    .child(self.recovery_buttons(cx))
            }
            State::Failed => body = body.child(self.retry_button(cx)),
            State::Ready { pending, .. } => {
                if *pending > 0 {
                    body = body.child(self.pending_row(*pending, cx));
                }
                let typed = self.name.read(cx).value().to_owned();
                let name = agent_name(&typed);
                let from_folder = self
                    .folder_name
                    .as_deref()
                    .is_some_and(|name| name == typed);
                // The agent as it will be: its name, what it does, where it works.
                let folder = self.folder(cx);
                let elsewhere = self.elsewhere_name();
                let taken = elsewhere.is_some() && self.agents.contains(&name);
                // Which machine it starts on, when the profile has another.
                let machine_rows = self.machine_rows(cx);
                let folder_rows = match &elsewhere {
                    // Typed for that machine, never looked for on this one.
                    Some(there) => self.place_rows(there, window, cx),
                    None => vec![line("Folder", self.folder_control(folder.as_ref(), cx))],
                };
                let card = div()
                    .flex()
                    .gap(px(t.space.s14))
                    .p(px(t.space.s14))
                    .rounded(px(t.radius.popover))
                    .bg(c.panel)
                    .border(px(t.size.hairline))
                    .border_color(c.line)
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(t.size.view_tile + t.space.s8))
                            .rounded(px(t.radius.slot))
                            .bg(c.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(ui::icon("bot", t.size.icon_large, c.accent_text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s8))
                            .child(
                                div().flex().flex_col().child(
                                    ui::text(div().text_color(c.text), &t.text.card_title)
                                        .child("Your agent"),
                                ),
                            )
                            .child(line(
                                "Name",
                                self.name_control(&name, &typed, taken, from_folder),
                            ))
                            .children(machine_rows)
                            .children(folder_rows),
                    );
                body = body.child(card);
                body = body.child(line("Runs in", self.runs_in(elsewhere.as_deref(), cx)));
                if let (
                    Some(_),
                    Some(Elsewhere::Listed {
                        checked_at: Some(at),
                        ..
                    }),
                ) = (&elsewhere, &self.elsewhere)
                    && let Some(at) = agent_interface_roster::views::epoch_seconds(at)
                {
                    let ago = crate::desktop::agent_groups::relative_seen(
                        agent_interface_roster::views::now() as f64 - at,
                    );
                    body = body.child(line(
                        "",
                        note(format!("Checked {ago}").into()).into_any_element(),
                    ));
                }
                // The service's Add agent takes no instructions or greeting.
                body = body.child(self.more_toggle(cx));
                if self.more {
                    if let Some(runtime) = self.runtime() {
                        body =
                            body.child(line("Model", self.models(runtime, cx).into_any_element()));
                    }
                    let typed = self.repository.read(cx).value().trim().to_owned();
                    body = body.child(line(
                        "Repository",
                        ui::field_frame(self.repository.read(cx).focus.is_focused(window))
                            .flex_1()
                            .child(div().flex_1().min_w_0().child(self.repository.clone()))
                            .into_any_element(),
                    ));
                    body = body.child(line(
                        "",
                        if typed.is_empty() || repository(&typed) {
                            note("Optional: a GitHub repository it watches, as owner/name".into())
                        } else {
                            attention("Use owner/name, such as acme/app".into())
                        }
                        .into_any_element(),
                    ));
                }
            }
        }
        if let Some(error) = self.error {
            body = body.child(attention(error.into()));
        }
        let ready = self.can_start(cx);
        // The button says which agent it starts.
        let start = match agent_name(self.name.read(cx).value()) {
            name if agent_interface_roster::valid_agent(&name) => format!("Start {name}"),
            _ => "Start agent".to_owned(),
        };
        body.track_focus(&self.focus)
            .capture_key_down(cx.listener(|form, event: &gpui::KeyDownEvent, window, cx| {
                if form.name.read(cx).composing()
                    || form.brief.read(cx).composing()
                    || form.repository.read(cx).composing()
                    || form.place.read(cx).composing()
                {
                    return;
                }
                let keys = &event.keystroke;
                match keys.key.as_str() {
                    "escape" => {
                        form.finish(Event::Back, cx);
                        cx.stop_propagation();
                    }
                    "enter" if keys.modifiers.platform || keys.modifiers.control => {
                        let ticket = form.ticket.0.clone();
                        form.submit(&ticket, cx);
                        cx.stop_propagation();
                    }
                    "tab" if matches!(form.state, State::Ready { .. }) => {
                        let focus = |field: &Entity<NameField>| field.read(cx).focus.clone();
                        let fields = [
                            (Field::Name, focus(&form.name)),
                            (Field::Place, focus(&form.place)),
                            (Field::Repository, focus(&form.repository)),
                        ];
                        let at = fields
                            .iter()
                            .find(|(_, handle)| handle.is_focused(window))
                            .map(|(field, _)| *field);
                        let next = next_field(at, form.machine.is_some(), form.more);
                        if let Some((_, handle)) = fields.iter().find(|(field, _)| *field == next) {
                            window.focus(handle, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => (),
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s12))
                    .pt(px(t.space.s6))
                    .child(
                        ui::button("setup-choice-submit", start, ui::Button::Primary)
                            .when(!ready, |el| el.opacity(0.5).cursor_default())
                            .on_click(cx.listener(move |form, _, _, cx| form.submit(&ticket, cx))),
                    )
                    .child(
                        ui::text(
                            div()
                                .id("setup-choice-back")
                                .cursor_pointer()
                                .text_color(c.muted)
                                .hover(|el| el.text_color(colors().text)),
                            &t.text.row,
                        )
                        .child(self.skip)
                        .on_click(cx.listener(|form, _, _, cx| form.finish(Event::Back, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Form {
    /// Earlier setups and Check again, when a saved setup could not be read.
    fn recovery_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        div()
            .flex()
            .gap(px(t.space.s8))
            .child(
                ui::button(
                    "recover-pending-setup",
                    "Earlier setups",
                    ui::Button::Secondary,
                )
                .on_click(cx.listener(|form, _, _, cx| form.recover(cx))),
            )
            .child(
                ui::button("recheck-setup", "Check again", ui::Button::Secondary)
                    .on_click(cx.listener(|form, _, _, cx| form.load(false, cx))),
            )
    }
    /// Check again, when the profile's tools could not be read.
    fn retry_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        ui::button("retry-setup-catalog", "Check again", ui::Button::Secondary).on_click(
            cx.listener(|form, _, _, cx| {
                form.load(false, cx);
                form.read_machines(cx);
            }),
        )
    }
    /// The row that offers to open the `pending` earlier setups that didn't finish.
    fn pending_row(&self, pending: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .child(ui::step_dot(ui::Step::Waits))
            .child(div().flex_1().child(note(if pending == 1 {
                "An earlier setup in this profile didn't finish.".into()
            } else {
                format!("{pending} earlier setups in this profile didn't finish.").into()
            })))
            .child(
                ui::button("recover-pending-setup", "Open", ui::Button::Secondary)
                    .on_click(cx.listener(|form, _, _, cx| form.recover(cx))),
            )
    }
    /// The Machine row, and a note for each machine that can't be chosen,
    /// when the profile has another machine.
    fn machine_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let mut machine_rows = Vec::new();
        if !self.machines.is_empty() {
            let now = agent_interface_roster::views::now() as f64;
            let mut row = ui::segments().flex_wrap();
            let mut offline = Vec::new();
            for (at, machine) in self.machines.iter().enumerate() {
                let this = at == 0;
                let open = choosable(at, machine);
                let chosen = if this {
                    self.machine.is_none()
                } else {
                    self.machine.as_ref() == Some(&machine.id)
                };
                let label =
                    crate::desktop::agent_groups::machine_display_name(&machine.name, &machine.id);
                let segment = ui::segment(
                    SharedString::from(format!("machine-{}", machine.id)),
                    label.clone(),
                    chosen,
                )
                .gap(px(t.space.s6))
                .child(ui::dot(if open { c.ok } else { c.faint }));
                row = row.child(if open {
                    let (expected, clicked) =
                        (self.ticket.0.clone(), (!this).then(|| machine.id.clone()));
                    segment.on_click(cx.listener(move |form, _, _, cx| {
                        if form.ticket.accepts(&expected) {
                            form.choose_machine(clicked.clone(), cx);
                        }
                    }))
                } else {
                    segment.opacity(0.5).cursor_default()
                });
                if !open {
                    offline.push(unavailable(
                        &label,
                        machine.state,
                        machine.last_seen.as_deref(),
                        now,
                    ));
                }
            }
            machine_rows.push(line("Machine", row.into_any_element()));
            machine_rows.extend(
                offline
                    .into_iter()
                    .map(|why| line("", note(why.into()).into_any_element())),
            );
        }
        machine_rows
    }
    /// The Folder row and its hint for a start on another machine, `there`.
    fn place_rows(&self, there: &str, window: &Window, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let typed = self.place.read(cx).value().trim().to_owned();
        let hint: SharedString =
            format!("owner/name to clone or use there, or a folder on {there} (/path or ~/path)")
                .into();
        vec![
            line(
                "Folder",
                ui::field_frame(self.place.read(cx).focus.is_focused(window))
                    .flex_1()
                    .child(div().flex_1().min_w_0().child(self.place.clone()))
                    .into_any_element(),
            ),
            line(
                "",
                if typed.is_empty() || place(&typed).is_some() {
                    note(hint)
                } else {
                    attention(hint)
                }
                .into_any_element(),
            ),
        ]
    }
    /// The folder it works in on this machine, and the button that chooses it.
    fn folder_control(
        &self,
        folder: Option<&(PathBuf, bool)>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (t, c) = (tokens(), colors());
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s8))
            .child(ui::icon("folder", t.size.icon, c.muted))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(if folder.is_some() { c.code } else { c.faint })
                    .child(match folder {
                        Some((path, _)) => home_relative(path),
                        None => "Choose the folder it works in".into(),
                    }),
            )
            // Setup makes this folder for the agent.
            .when(folder.is_some_and(|(_, made)| *made), |el| {
                el.child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .px(px(t.space.s6))
                            .rounded(px(t.radius.row))
                            .border(px(t.size.hairline))
                            .border_color(c.line_strong)
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child("New"),
                )
            })
            .child(div().flex_1())
            .child(
                ui::button(
                    "setup-folder",
                    if self.project.is_some() || folder.is_some() {
                        "Change…"
                    } else {
                        "Choose…"
                    },
                    ui::Button::Secondary,
                )
                .on_click(cx.listener(|form, _, _, cx| form.choose_folder(cx))),
            )
            .into_any_element()
    }
    /// The name field and what it says about the `name` made from `typed`.
    fn name_control(
        &self,
        name: &str,
        typed: &str,
        taken: bool,
        from_folder: bool,
    ) -> gpui::AnyElement {
        let t = tokens();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s8))
            .child(div().flex_1().min_w_0().child(self.name.clone()))
            .map(|el| {
                if taken {
                    el.child(attention(
                        format!("An agent named {name} already exists in this profile.").into(),
                    ))
                } else if from_folder {
                    el.child(note(self.named_from.into()))
                } else if name.is_empty() {
                    el
                } else if !agent_interface_roster::valid_agent(name) {
                    el.child(attention("Use letters, numbers, - _ or .".into()))
                } else if name != typed {
                    el.child(note(format!("Named {name}").into()))
                } else {
                    el
                }
            })
            .into_any_element()
    }
    /// The tools it can run in, on this machine or on another, `elsewhere`.
    fn runs_in(&self, elsewhere: Option<&str>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = tokens();
        // The same cards onboarding's first agent uses.
        let mut tools = div().w_full().grid().grid_cols(2).gap(px(t.space.s8));
        let shown = self.catalog().map_or(&[][..], Catalog::items);
        for runtime in shown.iter().filter(|r| eligible(r, false)) {
            let id = runtime.id.clone();
            let expected = self.ticket.0.clone();
            tools = tools.child(
                ui::tool_card(
                    format!("runtime-{id}"),
                    runtime.display_name.clone(),
                    card_state(runtime.authentication),
                    false,
                    self.runtime.as_ref() == Some(&id),
                    false,
                    None,
                )
                .on_click(cx.listener(move |form, _, _, cx| {
                    if form.finished || !form.ticket.accepts(&expected) {
                        return;
                    }
                    let Some(catalog) = form.catalog() else {
                        return;
                    };
                    if catalog
                        .items()
                        .iter()
                        .any(|r| r.id == id && eligible(r, false))
                    {
                        choose_tool(&mut form.runtime, &mut form.model, &id);
                        cx.notify();
                    }
                })),
            );
        }
        let there = elsewhere.unwrap_or_default();
        match &self.elsewhere {
            Some(Elsewhere::Reading) if elsewhere.is_some() => {
                note(format!("Checking {there}'s tools…").into()).into_any_element()
            }
            Some(Elsewhere::NotListed(None)) if elsewhere.is_some() => note(
                format!(
                    "Agent Interface Core doesn't list {there}'s tools yet, so it starts in \
                the profile's default tool."
                )
                .into(),
            )
            .into_any_element(),
            Some(Elsewhere::NotListed(Some(why))) if elsewhere.is_some() => {
                note(older_note(why).into()).into_any_element()
            }
            Some(Elsewhere::Refused(why)) if elsewhere.is_some() => {
                attention(why.clone().into()).into_any_element()
            }
            _ if shown.iter().any(|r| eligible(r, false)) => tools.into_any_element(),
            _ if elsewhere.is_some() => {
                note(format!("No tool on {there} can set up an agent yet.").into())
                    .into_any_element()
            }
            _ => note("No tool in this profile can set up an agent yet.".into()).into_any_element(),
        }
    }
    /// The toggle that shows the Model and Repository rows.
    fn more_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        div()
            .id("setup-more")
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .cursor_pointer()
            .text_color(c.muted)
            .child(ui::icon(
                if self.more {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                t.size.icon,
                c.muted,
            ))
            .child(ui::text(div(), &t.text.meta).child("Model and repository"))
            .on_click(cx.listener(|form, _, _, cx| {
                form.more = !form.more;
                cx.notify();
            }))
    }
    /// The models of `runtime` to choose from, its default first.
    fn models(&self, runtime: &Runtime, cx: &mut Context<Self>) -> impl IntoElement {
        let runtime_id = runtime.id.clone();
        let mut models = ui::segments().flex_wrap();
        for model in std::iter::once(None).chain(runtime.models.iter().cloned().map(Some)) {
            let expected = self.ticket.0.clone();
            let selected = self.model == model;
            let label = model.clone().unwrap_or_else(|| "Tool's default".into());
            let origin_runtime = runtime_id.clone();
            models = models.child(
                ui::segment(
                    SharedString::from(format!("model-{label}")),
                    label,
                    selected,
                )
                .on_click(cx.listener(move |form, _, _, cx| {
                    if form.finished
                        || !form.ticket.accepts(&expected)
                        || form.runtime.as_ref() != Some(&origin_runtime)
                    {
                        return;
                    }
                    if form
                        .runtime()
                        .is_some_and(|r| model.as_ref().is_none_or(|m| r.models.contains(m)))
                    {
                        form.model = model.clone();
                        cx.notify();
                    }
                })),
            );
        }
        models
    }
    /// The guide screen's body: its name, the tool it runs in, Start, and
    /// everything else under More options.
    fn guide_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let label = |text: &'static str| {
            ui::text(div().pb(px(t.space.s6)).text_color(c.muted), &t.text.meta).child(text)
        };
        let note = |text: SharedString, attention: bool| {
            ui::text(
                div().text_color(if attention { c.attention_text } else { c.muted }),
                &t.text.meta,
            )
            .child(text)
        };
        let busy = self.busy(cx);
        let sandbox_failure = self.sandbox_failure(cx);
        let sandbox_refused = self.sandbox_refused(cx);
        let failure = if sandbox_failure {
            None
        } else {
            self.start
                .as_ref()
                .and_then(|(pane, _)| pane.read(cx).failure())
        };
        let typed = self.name.read(cx).value().to_owned();
        let name = agent_name(&typed);
        let valid = agent_interface_roster::valid_agent(&name);
        let mut body = div().w_full().flex().flex_col().gap(px(t.space.s16));
        // Its name, with the agent's mark.
        body = body.child(
            div()
                .flex()
                .flex_col()
                .child(label("Name"))
                .child(
                    ui::setup_field(self.name.read(cx).focus.is_focused(window))
                        .child(ui::icon("bot", t.size.icon_large, c.muted))
                        .child(div().flex_1().min_w_0().child(self.name.clone())),
                )
                .when(!name.is_empty() && !valid, |el| {
                    el.child(
                        div()
                            .pt(px(t.space.s6))
                            .child(note("Use letters, numbers, - _ or .".into(), true)),
                    )
                }),
        );
        // The tool it runs in.
        let ticket = self.ticket.0.clone();
        let cards = match &self.state {
            State::Loading | State::Failed => note(
                if matches!(self.state, State::Failed) {
                    "This profile's tools could not be read."
                } else {
                    "Checking this profile's tools…"
                }
                .into(),
                matches!(self.state, State::Failed),
            )
            .into_any_element(),
            State::Unchecked(_) => note(
                "A saved setup could not be read. Forget it under Earlier setups to continue."
                    .into(),
                true,
            )
            .into_any_element(),
            State::Ready { catalog, .. } => {
                let mut grid = div().w_full().grid().grid_cols(2).gap(px(t.space.s8));
                let mut shown = 0;
                for runtime in guide_tools(catalog) {
                    let signed_in = self
                        .accounts
                        .get(&runtime.id)
                        .copied()
                        .unwrap_or(runtime.authentication)
                        == Authentication::Authenticated;
                    let (state, attention, installing, action) =
                        guide_card(runtime, signed_in, self.installing.get(&runtime.id));
                    if !runtime.available && action.is_none() && !installing {
                        continue;
                    }
                    shown += 1;
                    let id = runtime.id.clone();
                    let ready = eligible(runtime, true);
                    let expected = ticket.clone();
                    grid = grid.child(
                        ui::tool_card(
                            format!("runtime-{id}"),
                            runtime.display_name.clone(),
                            state,
                            attention,
                            self.runtime.as_ref() == Some(&id) && ready,
                            installing,
                            action,
                        )
                        .on_click(cx.listener(move |form, _, _, cx| {
                            if form.finished || form.busy(cx) || !form.ticket.accepts(&expected) {
                                return;
                            }
                            if ready {
                                if choose_tool(&mut form.runtime, &mut form.model, &id) {
                                    form.changed_choices();
                                }
                                form.picked = true;
                                cx.notify();
                            } else {
                                form.install(id.clone(), cx);
                            }
                        })),
                    );
                }
                if shown == 0 {
                    note(
                        "No tool in this profile can run an orchestrator yet.".into(),
                        true,
                    )
                    .into_any_element()
                } else {
                    grid.into_any_element()
                }
            }
        };
        body = body.child(div().flex().flex_col().child(label("Runs in")).child(cards));
        if sandbox_refused {
            let tool = self
                .runtime()
                .map(|runtime| runtime.display_name.clone())
                .unwrap_or_else(|| "the chosen tool".to_owned());
            let expected = ticket.clone();
            let mut warning = div()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .p(px(t.space.s12))
                .rounded(px(t.radius.slot))
                .border(px(t.size.hairline))
                .border_color(c.line)
                .bg(c.panel)
                .child(
                    ui::text(div().text_color(c.attention_text), &t.text.body).child(format!(
                        "Agent Interface Core can't sandbox {tool} on this machine, so the agent didn't start. Your profile and service are ready."
                    )),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(ui::tag("Recommended", ui::Tone::Tag))
                        .child(
                            ui::text(div().text_color(c.text), &t.text.card_title)
                                .child("Fix the sandbox"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            ui::button(
                                "setup-retry-sandboxed",
                                "Try the sandbox again",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|form, _, _, cx| {
                                form.retry_sandboxed(cx);
                            })),
                        )
                        .child(
                            ui::button(
                                "setup-sandbox-help",
                                if self.sandbox_help {
                                    "Hide sandbox help"
                                } else {
                                    "How to fix the sandbox"
                                },
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|form, _, _, cx| {
                                form.toggle_sandbox_help(cx);
                            })),
                        ),
                );
            if self.sandbox_help {
                warning = warning.child(self.sandbox_help_details(cx));
            }
            warning = warning
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            ui::text(div().text_color(c.text), &t.text.card_title)
                                .child("Or run unsandboxed"),
                        )
                        .child(ui::tag("No OS sandbox", ui::Tone::Quiet)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            ui::switch("run-unsandboxed", self.unsandboxed).on_click(
                                cx.listener(move |form, _, _, cx| {
                                    if form.finished
                                        || form.busy(cx)
                                        || !form.ticket.accepts(&expected)
                                    {
                                        return;
                                    }
                                    form.unsandboxed = !form.unsandboxed;
                                    form.fallback_error = None;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            ui::text(
                                div().flex_1().min_w_0().text_color(c.text),
                                &t.text.row,
                            )
                            .child("Run unsandboxed"),
                        ),
                )
                .child(note(
                    "No OS sandbox: the agent runs as you, under its CLI's own permission prompts. Only use this for folders you trust."
                        .into(),
                    false,
                ));
            if let Some(error) = &self.fallback_error {
                warning = warning.child(attention(error.clone().into()));
            }
            body = body.child(warning);
        }
        let install_failed = self.installing.values().find_map(|failed| failed.clone());
        if let State::Ready { pending, .. } = &self.state
            && *pending > 0
        {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.s8))
                    .child(note(
                        if *pending == 1 {
                            "An earlier start in this profile didn't finish.".into()
                        } else {
                            format!("{pending} earlier starts in this profile didn't finish.")
                                .into()
                        },
                        false,
                    ))
                    .child(
                        ui::text_action("recover-pending-setup", "Earlier setups")
                            .on_click(cx.listener(|form, _, _, cx| form.recover(cx))),
                    ),
            );
        }
        if matches!(self.state, State::Failed) {
            body = body.child(
                div().flex().justify_end().child(
                    ui::text_action("retry-setup-catalog", "Check again")
                        .on_click(cx.listener(|form, _, _, cx| form.load(true, cx))),
                ),
            );
        }
        // A tool a card shows as not installed, once installed outside the
        // app (as in a terminal), is found here. Not during a start: its own
        // open record would read as an earlier one.
        if let State::Ready { catalog, .. } = &self.state
            && !busy
            && guide_tools(catalog).any(|runtime| {
                !runtime.available && probe::TOOLS.iter().any(|(id, ..)| *id == runtime.id)
            })
        {
            body = body.child(div().flex().justify_end().child(
                ui::text_action("recheck-tools", "Check again").on_click(cx.listener(
                    |form, _, _, cx| {
                        if !form.finished && !form.busy(cx) {
                            form.recheck_tools(cx);
                        }
                    },
                )),
            ));
        }
        if matches!(self.state, State::Unchecked(_)) {
            body = body.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(t.space.s12))
                    .child(
                        ui::text_action("recover-pending-setup", "Earlier setups")
                            .on_click(cx.listener(|form, _, _, cx| form.recover(cx))),
                    )
                    .child(
                        ui::text_action("recheck-setup", "Check again")
                            .on_click(cx.listener(|form, _, _, cx| form.load(false, cx))),
                    ),
            );
        }
        body = body.child(
            ui::text(
                div()
                    .id("setup-more")
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .cursor_pointer()
                    .text_color(c.text_2)
                    .hover(|el| el.text_color(colors().text)),
                &t.text.meta,
            )
            .child(ui::icon(
                if self.more {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                t.space.s12,
                c.muted,
            ))
            .child(div().flex_shrink_0().child("More options"))
            .when(!self.more, |el| {
                el.child(
                    div()
                        .min_w_0()
                        .text_color(c.muted)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child("folder, instructions, model, greeting"),
                )
            })
            .on_click(cx.listener(|form, _, _, cx| {
                form.more = !form.more;
                cx.notify();
            })),
        );
        if self.more {
            body = body.child(self.more_options(cx));
        }
        // Start, and what it is doing.
        let tool = self.runtime().is_some();
        let ready = self.can_start(cx);
        let again = failure.as_ref().map(|_| {
            self.start
                .as_ref()
                .and_then(|(pane, _)| pane.read(cx).again_label())
        });
        let start = if sandbox_refused {
            Some(if busy {
                format!("Starting {name}…")
            } else if self.unsandboxed {
                "Start unsandboxed".to_owned()
            } else {
                "Start".to_owned()
            })
        } else {
            start_label(busy, again, tool, valid, &name)
        };
        let status = if self.fallback_running {
            Some("Starting without a sandbox…".to_owned())
        } else {
            self.start
                .as_ref()
                .filter(|_| busy)
                .map(|(pane, _)| setup::stage(pane.read(cx).step(), &name))
        };
        let problem = failure
            .filter(|_| !sandbox_refused)
            .map(|failure| {
                match self.start.as_ref().and_then(|(pane, _)| pane.read(cx).saved_open()) {
                    Some(true) if self.changed => format!(
                        "{failure} Try again sends it as it was; to change it, cancel or forget it under Earlier setups."
                    ),
                    Some(false) => format!(
                        "{failure} It can't be sent again: cancel or forget it under Earlier setups."
                    ),
                    _ => failure,
                }
            })
            .or(install_failed)
            .or(self.error.map(str::to_owned));
        let expected = ticket.clone();
        let tail = div()
            .w_full()
            .flex()
            .flex_col()
            .children(start.map(|start| {
                ui::setup_button("setup-choice-submit", start, ready, busy).on_click(cx.listener(
                    move |form, _, _, cx| {
                        if ready {
                            form.submit(&expected, cx)
                        }
                    },
                ))
            }))
            .children(status.map(|status| {
                div()
                    .pt(px(t.space.s10))
                    .child(note(status.into(), false).w_full().text_center())
            }))
            .children(problem.map(|problem| {
                div()
                    .pt(px(t.space.s10))
                    .child(note(problem.into(), true).w_full().text_center())
            }));
        let skip = ui::text_action("setup-choice-back", self.skip).on_click(cx.listener(
            |form, _, _, cx| {
                if form.first || !form.busy(cx) {
                    form.finish(Event::Back, cx)
                }
            },
        ));
        let expected = ticket.clone();
        let card = ui::setup_card(body.child(tail)).child(ui::setup_footer(
            self.first,
            ui::SetupStep::Orchestrator,
            skip,
        ));
        div()
            .id("guide-choices")
            .w_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .capture_key_down(
                cx.listener(move |form, event: &gpui::KeyDownEvent, window, cx| {
                    if form.name.read(cx).composing()
                        || form.brief.read(cx).composing()
                        || form.repository.read(cx).composing()
                    {
                        return;
                    }
                    let brief = form.brief.read(cx).focus.is_focused(window);
                    // The repository field sits under the model choice: its
                    // arrow keys never change the tool.
                    let repository = form.repository.read(cx).focus.is_focused(window);
                    match event.keystroke.key.as_str() {
                        "escape" if !form.first && !form.busy(cx) => form.finish(Event::Back, cx),
                        "enter" if !brief => form.submit(&expected, cx),
                        // Up and down move between the tools that can run.
                        key @ ("up" | "down") if !brief && !repository && !form.busy(cx) => {
                            form.step_tool(if key == "up" { -1 } else { 1 }, cx)
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .when(self.first, |root| {
                // The stage measures the whole card too; measuring the form's
                // own bottom keeps expanding More options or sandbox help
                // refitting the window when only this child updates.
                root.relative().child(
                    gpui::canvas(
                        |bounds, window, cx| {
                            ui::fit_setup_window(f32::from(bounds.bottom()), window, cx);
                        },
                        |_, (), _, _| (),
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
            .child(card)
    }

    /// One copyable command block inside the sandbox warning's inline help.
    fn sandbox_command_row(
        &self,
        id: &'static str,
        label: &'static str,
        command: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let copied = self.copied_sandbox == Some(id);
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(label))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .p(px(t.space.s8))
                    .rounded(px(t.radius.row))
                    .bg(c.field)
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .font_family(t.font.mono.clone())
                                .text_color(c.text),
                            &t.text.row,
                        )
                        .child(command),
                    )
                    .child(
                        ui::button(
                            id,
                            if copied { "Copied" } else { "Copy" },
                            ui::Button::Secondary,
                        )
                        .flex_shrink_0()
                        .on_click(cx.listener(move |form, _, _, cx| {
                            form.copy_sandbox_command(id, command, cx);
                        })),
                    ),
            )
    }

    /// Inline, OS-specific sandbox repair guidance and copyable commands.
    fn sandbox_help_details(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let guidance = if cfg!(target_os = "linux") {
            if linux_userns_restricted() {
                let mut text = String::from(
                    "This Linux machine restricts unprivileged user namespaces with AppArmor, which Core's sandbox needs. An administrator must allow them for the system, then restart Core and choose Try the sandbox again.",
                );
                if wsl_environment() {
                    text.push_str(" Inside WSL, apply these Linux steps inside your distribution.");
                }
                text
            } else {
                "Linux needs unprivileged user namespaces, kernel 6.12 or newer, and pasta for Core's sandbox. Run the doctor command to see what is missing.".to_owned()
            }
        } else if cfg!(target_os = "macos") {
            "macOS uses Seatbelt for Core's sandbox, which needs no setup. If it still refuses, run the doctor command to see what Core reports.".to_owned()
        } else {
            "Run the doctor command to see what Core's sandbox needs on this system.".to_owned()
        };
        let mut help = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .child(ui::text(div().text_color(c.muted), &t.text.body).child(guidance));
        if cfg!(target_os = "linux") {
            help = help.child(self.sandbox_command_row(
                "sandbox-copy-check",
                "Check AppArmor restriction",
                SANDBOX_CHECK,
                cx,
            ));
        }
        help = help
            .child(self.sandbox_command_row(
                "sandbox-copy-doctor",
                "Check what Core needs",
                SANDBOX_DOCTOR,
                cx,
            ))
            .child(self.sandbox_command_row(
                "sandbox-copy-restart",
                "Restart Core after the change",
                SANDBOX_RESTART,
                cx,
            ))
            .child(
                ui::text(div().text_color(c.muted), &t.text.body)
                    .child("Commands work from any folder; no cd is needed. The app never changes these settings."),
            );
        help
    }

    /// Folder, instructions, model, greeting and orchestrator, in one group: what setup
    /// takes for a first agent.
    fn more_options(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let ticket = self.ticket.0.clone();
        let row = |label: &'static str, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .min_h(px(t.size.action))
                .child(
                    ui::text(
                        div()
                            .w(px(t.space.s28 * 3.0))
                            .flex_shrink_0()
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(control),
                )
        };
        // Shrinks and wraps beside its switch instead of running past the card.
        let quiet = |text: &'static str| {
            ui::text(div().flex_1().min_w_0().text_color(c.muted), &t.text.meta).child(text)
        };
        let folder = self.folder(cx);
        let mut group = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .p(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .border_color(c.line)
            .bg(c.panel)
            .child(row(
                "Folder",
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(if folder.is_some() { c.code } else { c.faint })
                            .child(match &folder {
                                Some((path, _)) => home_relative(path),
                                None => "Choose the folder it works in".into(),
                            }),
                    )
                    .when(folder.as_ref().is_some_and(|(_, made)| *made), |el| {
                        el.child(
                            ui::text(
                                div()
                                    .flex_shrink_0()
                                    .px(px(t.space.s6))
                                    .rounded(px(t.radius.row))
                                    .border(px(t.size.hairline))
                                    .border_color(c.line_strong)
                                    .text_color(c.muted),
                                &t.text.meta,
                            )
                            .child("New"),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        ui::text_action("setup-folder", "Change…")
                            .on_click(cx.listener(|form, _, _, cx| form.choose_folder(cx))),
                    )
                    .into_any_element(),
            ));
        group = group.child(row(
            "Instructions",
            ui::segments()
                .child(
                    ui::segment(
                        "brief-coordinating",
                        "Coordinating agent",
                        !self.custom_brief,
                    )
                    .on_click(cx.listener(|form, _, _, cx| {
                        form.custom_brief = false;
                        form.changed_choices();
                        cx.notify();
                    })),
                )
                .child(
                    ui::segment("brief-own", "My own", self.custom_brief).on_click(cx.listener(
                        |form, _, _, cx| {
                            form.custom_brief = true;
                            form.changed_choices();
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        ));
        if self.custom_brief {
            group = group.child(self.brief.clone());
        }
        if let Some(runtime) = self.runtime() {
            let runtime_id = runtime.id.clone();
            let mut models = ui::segments().flex_wrap();
            for model in std::iter::once(None).chain(runtime.models.iter().cloned().map(Some)) {
                let expected = ticket.clone();
                let selected = self.model == model;
                let label = model.clone().unwrap_or_else(|| "Tool's default".into());
                let origin_runtime = runtime_id.clone();
                models = models.child(
                    ui::segment(
                        SharedString::from(format!("model-{label}")),
                        label,
                        selected,
                    )
                    .on_click(cx.listener(move |form, _, _, cx| {
                        if form.finished
                            || !form.ticket.accepts(&expected)
                            || form.runtime.as_ref() != Some(&origin_runtime)
                        {
                            return;
                        }
                        if form
                            .runtime()
                            .is_some_and(|r| model.as_ref().is_none_or(|m| r.models.contains(m)))
                        {
                            form.model = model.clone();
                            form.changed_choices();
                            cx.notify();
                        }
                    })),
                );
            }
            group = group.child(row("Model", models.into_any_element()));
        }
        let expected = ticket.clone();
        group = group.child(row(
            "Greeting",
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::switch("Greeting", self.greeting).on_click(cx.listener(
                    move |form, _, _, cx| {
                        if form.finished || !form.ticket.accepts(&expected) {
                            return;
                        }
                        form.greeting = !form.greeting;
                        form.changed_choices();
                        cx.notify();
                    },
                )))
                .child(quiet("The orchestrator says hello first"))
                .into_any_element(),
        ));
        let expected = ticket.clone();
        group = group.child(row(
            "Orchestrator",
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::switch("Orchestrator", self.orchestrator).on_click(cx.listener(
                        move |form, _, _, cx| {
                            if form.finished || !form.ticket.accepts(&expected) {
                                return;
                            }
                            form.orchestrator = !form.orchestrator;
                            form.changed_choices();
                            cx.notify();
                        },
                    )),
                )
                .child(quiet(
                    "It speaks for the profile and may reach beyond its own repository",
                ))
                .into_any_element(),
        ));
        group
    }
}

/// The Start button's words, or none: after a start stopped, `again` is
/// the button its saved request offers, none while it is open with
/// nothing it may send.
fn start_label(
    busy: bool,
    again: Option<Option<&'static str>>,
    tool: bool,
    valid: bool,
    name: &str,
) -> Option<String> {
    Some(if busy {
        format!("Starting {name}…")
    } else if let Some(again) = again {
        again?.to_owned()
    } else if !tool {
        "Choose a tool".to_owned()
    } else if valid {
        format!("Start {name}")
    } else {
        "Start orchestrator".to_owned()
    })
}
