//! The automatic default control below a CLI's title on Accounts, and the
//! warning beside a manual default choice on either tab.
use super::super::switching::{at_limit, available, last, next};
use super::*;

impl Pane {
    pub(super) fn switch_line(
        &self,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let setting = available(pool)?;
        let (t, c) = (tokens(), colors());
        let can = self.writable(&snapshot.machine);
        let rule = setting.auto_switch.as_ref();
        let on = rule.is_some();
        let selector = format!("auto-switch-{}", pool.runtime);
        let toggle = ui::switch(selector.clone(), on)
            .debug_selector(move || selector)
            .role(gpui::accesskit::Role::Button)
            .aria_label(if on {
                "Turn off automatic default switching"
            } else {
                "Switch the default automatically"
            })
            .when(!can, |el| el.cursor_default().opacity(c.off_dim))
            .when(can, |el| {
                let runtime = pool.runtime.clone();
                let machine = snapshot.machine.clone();
                el.on_click(cx.listener(move |pane, _, _, cx| {
                    pane.set_switch(&machine, &runtime, (!on).then_some(95), cx)
                }))
            });
        let mut line = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_x(px(t.space.s10))
            .gap_y(px(t.space.s4))
            .child(toggle)
            .child(
                ui::text(div().text_color(c.text), &t.text.status).child(selection::text(
                    self,
                    "Switch the default automatically",
                    cx,
                )),
            );
        if let Some(rule) = rule {
            line = line
                .child(self.switch_percentage(pool, rule.used_pct, can, cx))
                .child(
                    ui::text(div().min_w_0().text_color(c.text), &t.text.meta)
                        .child(selection::text(self, &next(snapshot, rule), cx)),
                );
        }
        if let Some(change) = &setting.last_default_switch {
            line =
                line.child(
                    ui::text(div().min_w_0().text_color(c.muted), &t.text.meta)
                        .child(selection::text(self, &last(snapshot, change), cx)),
                );
        }
        let mut detail = String::from("Top-level orchestrators can also change the default.");
        if on {
            detail.push_str(" Running agents use the new default at their next start.");
            if snapshot
                .agents
                .iter()
                .any(|agent| agent.runtime == pool.runtime && agent.pinned_account_id.is_some())
            {
                detail.push_str(" Agents with a fixed account keep it.");
            }
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .min_w_0()
                .gap(px(t.space.s4))
                .px(px(t.space.s14))
                .pb(px(t.space.s6))
                .child(line)
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child(selection::text(self, &detail, cx)),
                ),
        )
    }

    fn switch_percentage(&self, pool: &Pool, pct: u8, can: bool, cx: &mut Context<Self>) -> Div {
        let popup = Popup::SwitchAt(pool.runtime.clone());
        let open = can && self.popup.as_ref() == Some(&popup);
        let trigger = select(
            format!("switch-at-{}", pool.runtime),
            format!("at {pct}% used"),
        )
        .when(!can, |el| el.opacity(colors().off_dim))
        .when(can, |el| {
            let popup = popup.clone();
            el.cursor_pointer()
                .hover(|el| el.bg(colors().selected))
                .on_click(cx.listener(move |pane, _, _, cx| pane.toggle_popup(popup.clone(), cx)))
        });
        div()
            .relative()
            .flex_shrink_0()
            .child(trigger)
            .when(open, |el| {
                let mut menu = self
                    .popup_menu(popup, cx)
                    .child(ui::menu_heading("SWITCH AT"));
                let mut values = vec![80, 90, 95, 100, pct];
                values.sort_unstable();
                values.dedup();
                for value in values {
                    let machine = self.machine();
                    let runtime = pool.runtime.clone();
                    let item = menu_choice(
                        format!("switch-used-{value}"),
                        value == pct,
                        format!("{value}% used"),
                    );
                    menu = menu.child(item.on_click(cx.listener(move |pane, _, _, cx| {
                        pane.set_switch(&machine, &runtime, Some(value), cx)
                    })));
                }
                el.child(dropdown(menu))
            })
    }

    pub(super) fn switch_warning(
        &self,
        pool: &Pool,
        account: &Account,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let rule = available(pool)?.auto_switch.as_ref()?;
        if !at_limit(&account.quota, rule.used_pct, chrono::Utc::now()) {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let warning = format!(
            "Already at {}% used or more. The default will switch again at the next reading if another account has room.",
            rule.used_pct
        );
        Some(
            ui::text(
                div()
                    .px(px(t.space.s10))
                    .pb(px(t.space.s6))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(selection::text(self, &warning, cx)),
        )
    }
}
