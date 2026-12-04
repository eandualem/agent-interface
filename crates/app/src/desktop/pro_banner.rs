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
        // Found once: finding it runs the login shell.
        let mut client = None;
        loop {
            let before = cx.update(|cx| cx.default_global::<Banner>().shown);
            let found = client.take();
            let (found, status) = cx
                .background_executor()
                .spawn(async move {
                    let Some(found) = found.or_else(super::onboarding::probe::profile_client)
                    else {
                        return (None, None);
                    };
                    let status = found.pro_status(&|| true).ok();
                    (Some(found), status)
                })
                .await;
            client = found;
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

/// Stops showing the status, as after the account was deleted.
pub fn forget(cx: &mut App) {
    let banner = cx.default_global::<Banner>();
    banner.status = None;
    banner.shown += 1;
    cx.refresh_windows();
}

/// The sentence the banner shows at `now`, when Pro is in its last days.
fn sentence(status: &Status, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let ended = status
        .expires_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| at <= now);
    if !status.is_expiring() || ended {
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
    let text = sentence(banner.status.as_ref()?, chrono::Utc::now())?;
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
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-27T12:00:00Z")
            .unwrap()
            .to_utc();
        let has_count = |text: &str, count: &str, unit: &str| {
            let words: Vec<&str> = text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            words.windows(2).any(|pair| pair == [count, unit])
        };
        let ending = status(r#"{"plan":"pro_trial","state":"expiring","days_left":3}"#);
        let ending_text = sentence(&ending, now).unwrap();
        let ending_lower = ending_text.to_lowercase();
        assert!(has_count(&ending_text, "3", "days"), "{ending_text}");
        assert!(
            ending_lower.contains("main profile stays") && ending_lower.contains("usable"),
            "{ending_text}"
        );
        assert!(
            ending_lower.contains("other profiles lock"),
            "{ending_text}"
        );
        assert!(
            ending_lower.contains("machines and connections stop"),
            "{ending_text}"
        );
        assert!(ending_text.contains("Nothing is deleted"), "{ending_text}");
        let last = status(r#"{"plan":"pro","state":"expiring","days_left":0}"#);
        let last_text = sentence(&last, now).unwrap();
        assert!(last_text.to_lowercase().contains("today"), "{last_text}");
        assert!(last_text.contains("main profile"), "{last_text}");
        for quiet in [
            r#"{"plan":"pro_trial","state":"active","days_left":20}"#,
            r#"{"plan":"pro_trial","state":"expired","days_left":0}"#,
            r#"{"plan":"free","state":"active"}"#,
            r#"{"plan":"owner","state":"expiring"}"#,
        ] {
            assert_eq!(sentence(&status(quiet), now), None, "{quiet}");
        }
        // Once its end has passed, a status that said so is no longer shown.
        let passed = status(
            r#"{"plan":"pro_trial","state":"expiring","days_left":0,"expires_at":"2026-12-27T11:00:00Z"}"#,
        );
        assert_eq!(sentence(&passed, now), None);
    }
}
