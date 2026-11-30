//! The quiet banner in Pro's last 7 days. Agent Backbone says when Pro is
//! ending; the app reads its status when it opens and every few hours, and
//! shows the banner in workspace windows until it is dismissed.
use super::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::pro::Status;
use gpui::{App, Div, Global, div, prelude::*, px};
use std::time::Duration;

/// How often the status is read again.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Default)]
struct Banner {
    status: Option<Status>,
    dismissed: bool,
    /// Counts statuses shown from elsewhere, which a read started earlier
    /// must not replace.
    shown: u64,
}
impl Global for Banner {}

/// Reads the status now and every few hours. An Agent Backbone without Pro,
/// or none at all, shows no banner.
pub fn start(cx: &mut App) {
    cx.set_global(Banner::default());
    cx.spawn(async move |cx| {
        loop {
            let before = cx.update(|cx| cx.default_global::<Banner>().shown);
            let status = cx
                .background_executor()
                .spawn(async {
                    super::onboarding::probe::profile_client()?
                        .pro_status(&|| true)
                        .ok()
                })
                .await;
            // A failed read keeps the status shown.
            cx.update(|cx| {
                let banner = cx.default_global::<Banner>();
                if banner.shown == before && status.is_some() {
                    banner.status = status;
                    cx.refresh_windows();
                }
            });
            cx.background_executor().timer(EVERY).await;
        }
    })
    .detach();
}

/// Shows `status`, read elsewhere, such as by Settings › Pro after a change.
pub fn show(status: &Status, cx: &mut App) {
    let banner = cx.default_global::<Banner>();
    banner.status = Some(status.clone());
    banner.shown += 1;
    cx.refresh_windows();
}

/// The sentence the banner shows, when Pro is in its last days.
fn sentence(status: &Status) -> Option<String> {
    if !status.is_expiring() {
        return None;
    }
    let when = match status.days_left {
        Some(0) => "today".to_owned(),
        Some(1) => "in 1 day".to_owned(),
        Some(days) => format!("in {days} days"),
        None => "soon".to_owned(),
    };
    Some(format!(
        "Pro ends {when}. Then your main profile stays fully usable; other profiles lock, and \
         machines and Connections stop. Nothing is deleted."
    ))
}

/// The banner, while Pro is in its last days and it was not dismissed.
pub fn band(cx: &App) -> Option<Div> {
    let banner = cx.try_global::<Banner>()?;
    if banner.dismissed {
        return None;
    }
    let text = sentence(banner.status.as_ref()?)?;
    let (t, c) = (tokens(), colors());
    Some(
        ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .pl(px(t.space.s12))
                .pr(px(t.space.s6))
                .py(px(t.space.s6))
                .bg(c.accent_soft)
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.text),
            &t.text.status,
        )
        .child(ui::icon("sparkles", t.size.icon - 1.0, c.accent_text))
        .child(div().flex_1().min_w_0().child(text))
        .child(
            ui::text_action("pro-banner-open", "Settings › Pro")
                .on_click(|_, _, cx| super::settings_window::show_pro(cx)),
        )
        .child(
            ui::icon_button("pro-banner-dismiss", "x").on_click(|_, _, cx| {
                cx.default_global::<Banner>().dismissed = true;
                cx.refresh_windows();
            }),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_shows_only_in_pro_s_last_days() {
        let status = |body: &str| Status::parse(body.as_bytes()).unwrap();
        let ending = status(r#"{"plan":"pro_trial","state":"expiring","days_left":3}"#);
        assert_eq!(
            sentence(&ending).unwrap(),
            "Pro ends in 3 days. Then your main profile stays fully usable; other profiles \
             lock, and machines and Connections stop. Nothing is deleted."
        );
        let last = status(r#"{"plan":"pro","state":"expiring","days_left":0}"#);
        assert!(sentence(&last).unwrap().starts_with("Pro ends today."));
        for quiet in [
            r#"{"plan":"pro_trial","state":"active","days_left":20}"#,
            r#"{"plan":"pro_trial","state":"expired","days_left":0}"#,
            r#"{"plan":"free","state":"active"}"#,
            r#"{"plan":"owner","state":"expiring"}"#,
        ] {
            assert_eq!(sentence(&status(quiet)), None, "{quiet}");
        }
    }
}
