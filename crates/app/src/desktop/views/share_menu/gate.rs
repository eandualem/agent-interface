//! Sharing goes to a connection, and connections are part of Pro. For a
//! person without Pro the menu offers "Share with a profile" with the Pro
//! tag, and choosing it opens the Pro card beside the menu. Once signed in
//! the menu opens again on the profiles to share with or, with none
//! connected yet, on the next step: connecting one.
use super::*;
use crate::desktop::{name::NameField, pro};
use agent_interface_roster::pro::Feature;
use gpui::{AnyElement, Div};
use std::rc::Rc;

/// The Pro card beside the menu, and what it holds.
#[derive(Default)]
pub(super) struct ShareGate {
    /// The card is shown beside the menu.
    pub card: bool,
    /// Signed in just now: with no profile connected, the menu says what
    /// comes next.
    pub welcome: bool,
    /// The one-time code, for a sign-in the browser can't hand back.
    code: Option<Entity<NameField>>,
    /// The session's word that the held share may go on.
    resume: Option<Subscription>,
    /// Dropped with a share held, the menu lets go of it.
    released: Option<Subscription>,
}

impl ShareMenu {
    fn gate_key(cx: &Context<Self>) -> String {
        format!("share:{}", cx.entity_id())
    }

    /// Whether this menu holds a share for after sign-in.
    pub(super) fn holding(&self, cx: &Context<Self>) -> bool {
        pro::read(cx).is_some_and(|s| s.holds(&Self::gate_key(cx)))
    }

    /// The gate, in the words of what the reader shows.
    fn share_gate(&self, cx: &Context<Self>) -> pro::Gate {
        let noun = self.shown.as_ref().map_or("Document", Shown::title);
        let mut gate = pro::Gate::new(Self::gate_key(cx), Feature::Connections).holding(
            format!("This {noun} is ready to share as soon as you are signed in."),
            "Opening the list of profiles\u{2026}",
            format!("This {noun} is still here."),
            (format!("This {noun} is ready to share."), "Share"),
        );
        gate.title = "Sharing is part of Pro".into();
        gate.line = format!(
            "Share this {noun} with a connected profile. They read it in their own Agent \
             Interface."
        )
        .into();
        gate
    }

    /// Hears the session's word that the held share may go on, from the
    /// first card shown: a menu that shows none makes no session.
    fn listen(&mut self, cx: &mut Context<Self>) -> Entity<pro::Session> {
        let session = pro::session(cx);
        if self.gate.resume.is_none() {
            let key = Self::gate_key(cx);
            self.gate.released =
                Some(cx.on_release(move |_, cx| pro::drop_held(|held| held == key, cx)));
            self.gate.resume = Some(cx.subscribe(&session, |menu, _, pro::Resume(key), cx| {
                if *key == Self::gate_key(cx) {
                    menu.resume(cx);
                }
            }));
        }
        session
    }

    /// Share with a profile, without Pro: the card opens beside the menu.
    pub(super) fn offer_pro(&mut self, cx: &mut Context<Self>) {
        self.listen(cx);
        self.gate.card = true;
        cx.notify();
    }

    /// Agent Backbone refused a share for want of Pro, which the plan read
    /// had not said: it is held, and the menu opens on the card.
    pub(super) fn refused_for_pro(&mut self, cx: &mut Context<Self>) {
        let gate = self.share_gate(cx);
        self.listen(cx).update(cx, |s, cx| {
            s.hold(gate, cx);
            s.refresh(cx);
        });
        self.gate.card = true;
        self.open = self.shown.is_some();
        cx.notify();
    }

    /// Pro is on: the menu opens again on the profiles to share with.
    fn resume(&mut self, cx: &mut Context<Self>) {
        pro::session(cx).update(cx, |s, cx| s.release(cx));
        self.gate.card = false;
        if self.shown.is_none() {
            return;
        }
        // The connections Pro turned back on are read again.
        if let Some((inbox, _)) = &self.inbox {
            inbox.update(cx, |inbox, cx| inbox.refresh(cx));
        }
        self.gate.welcome = true;
        self.open = true;
        cx.notify();
    }

    /// The menu closed: the card with it. A sign-in under way goes on.
    pub(super) fn close_gate(&mut self) {
        self.gate.card = false;
        self.gate.welcome = false;
    }

    /// Connect a profile: Connections opens on its connect popover.
    fn connect(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.close_gate();
        cx.emit(Connect);
        cx.notify();
    }

    /// Not now: the card closes and lets go of what it held.
    fn not_now(&mut self, cx: &mut Context<Self>) {
        if self.holding(cx) {
            pro::session(cx).update(cx, |s, cx| s.release(cx));
        }
        self.gate.card = false;
        cx.notify();
    }

    /// The Pro card beside the menu, while it is open or holds a share.
    pub(super) fn pro_card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        if !self.gate.card && !self.holding(cx) {
            return None;
        }
        let code = match &self.gate.code {
            Some(code) => code.clone(),
            None => self.gate.code.insert(pro::code_field(window, cx)).clone(),
        };
        let gate = self.share_gate(cx);
        let actions = pro::Actions {
            not_now: Some(hook(cx, Self::not_now)),
            resume: Some(hook(cx, Self::resume)),
            ..Default::default()
        };
        let card = pro::card(&gate, &code, &actions, window, cx)?;
        Some(popover(card))
    }

    /// Signed in with no profile connected yet: the plan, and the way on.
    pub(super) fn welcome_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let status = pro::read(cx)?.status()?;
        if !status.is_pro() {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let (title, plan) = pro::copy::welcome(status, false);
        let noun = self.shown.as_ref().map_or("Document", Shown::title);
        let line = format!(
            "{plan} To share this {noun}, connect the other person\u{2019}s profile first."
        );
        let connect = ui::button("share-connect", "Connect a profile", ui::Button::Primary)
            .on_click(cx.listener(|menu, _, _, cx| menu.connect(cx)));
        let not_now = ui::text_action("share-welcome-not-now", "Not now").on_click(cx.listener(
            |menu, _, _, cx| {
                menu.open = false;
                menu.close_gate();
                cx.notify();
            },
        ));
        Some(popover(
            div()
                .flex()
                .flex_col()
                .p(px(t.space.s14))
                .gap(px(t.space.s10))
                .rounded(px(t.radius.popover))
                .bg(c.field)
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .child(pro::head("check", c.ok, title))
                .child(pro::line(line.trim().to_owned()))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(connect)
                        .child(not_now),
                )
                .into_any_element(),
        ))
    }

    /// The menu's one entry for a person without Pro.
    pub(super) fn pro_entry(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        ui::menu_item(
            "share-with-profile",
            Some(ui::icon("users", t.size.icon, c.muted)),
            "Share with a profile",
            None,
        )
        .children(pro::tag(cx))
        .on_click(cx.listener(|menu, _, _, cx| {
            cx.stop_propagation();
            menu.offer_pro(cx);
        }))
    }
}

/// A card as a popover of its own beside the menu.
fn popover(card: AnyElement) -> Div {
    let t = tokens();
    div()
        .w(px(t.size.connect_popover))
        .rounded(px(t.radius.popover))
        .shadow(ui::popover_shadow())
        .child(card)
}

/// A card button's answer, run on this menu.
fn hook(
    cx: &mut Context<ShareMenu>,
    act: impl Fn(&mut ShareMenu, &mut Context<ShareMenu>) + 'static,
) -> pro::Hook {
    let menu = cx.entity().downgrade();
    Rc::new(move |_, cx| {
        let _ = menu.update(cx, |menu, cx| act(menu, cx));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeBackbone, write_test_script};

    #[gpui::test]
    fn without_pro_sharing_offers_pro_and_opens_on_the_next_step_once_signed_in(
        cx: &mut gpui::TestAppContext,
    ) {
        // The menu's peer inbox wakes it from its own thread.
        crate::desktop::tests::allow_external_wakes(cx);
        const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
        const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().display();
        // Free until the browser sign-in completes on its first poll.
        let script = format!(
            "#!/bin/sh\ncase \"$2 $3\" in\n\
             \x20 'status --json') if [ -f '{d}/done' ]; then printf '%s\\n' '{TRIAL}'; else printf '%s\\n' '{FREE}'; fi ;;\n\
             \x20 'login start') printf '{{\"login_id\":\"l1\",\"authorize_url\":\"https://example.com/in\"}}\\n' ;;\n\
             \x20 'login status') touch '{d}/done'; printf '{{\"login_id\":\"l1\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' '{TRIAL}' ;;\n\
             \x20 *) exit 1 ;;\nesac\n"
        );
        let client = crate::profiles::Client::for_test(
            write_test_script(dir.path(), "backbone", &script),
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        let server = FakeBackbone::start("share-pro");
        let (menu, cx) = cx.add_window_view(|_, cx| {
            pro::use_session(client, cx);
            let mut menu = ShareMenu::new(server.connection());
            menu.show(Some(Shown::Document { revision_id: 7 }), cx);
            menu.open = true;
            menu
        });
        cx.run_until_parked();
        let connects = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|_, cx| {
            let connects = connects.clone();
            cx.subscribe(&menu, move |_, _: &Connect, _| {
                connects.set(connects.get() + 1)
            })
            .detach();
        });

        // Share with a profile: the card holds the Document and signs in.
        menu.update_in(cx, |menu, window, cx| {
            assert!(pro::without(cx).is_some(), "the plan is Free");
            menu.offer_pro(cx);
            assert!(menu.pro_card(window, cx).is_some(), "the Pro card shows");
            let gate = menu.share_gate(cx);
            pro::session(cx).update(cx, |s, cx| {
                s.hold(gate, cx);
                s.start(cx);
            });
        });
        cx.run_until_parked();
        // The menu closed meanwhile: the sign-in goes on.
        menu.update(cx, |menu, cx| {
            menu.dismiss(cx);
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();

        // Pro on: the menu opens again, on connecting a profile first.
        menu.update(cx, |menu, cx| {
            assert!(menu.is_open(), "the menu opens once signed in");
            assert!(menu.welcome_card(cx).is_some(), "it says what comes next");
            assert!(
                pro::read(cx).unwrap().pending.is_none(),
                "the share is let go"
            );
            menu.connect(cx);
        });
        assert_eq!(connects.get(), 1, "Connect a profile opens Connections");
    }
}
