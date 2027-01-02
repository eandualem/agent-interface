use super::super::words;
use crate::desktop::{tests::FakeReply, views::test_core::BoundViewHarness};
use agent_interface_model::{View, ViewKind};
use agent_interface_roster::profiles::runtime_accounts::SignInState;
use gpui::{ClipboardItem, Entity};
use serde_json::{Value, json};
use std::time::Duration;

mod installing;
mod plans;
mod quitting;

const MACHINE: &str = "machine-usage-sign-in";

fn path(rest: &str) -> String {
    format!("/api/runtime-accounts{rest}?machine={MACHINE}")
}

fn sign_in(id: &str, state: &str, next_action: &str, url: Option<&str>) -> Value {
    json!({
        "id": id,
        "runtime": "codex",
        "machine": MACHINE,
        "account_id": null,
        "state": state,
        "next_action": next_action,
        "url": url,
        "user_code": null,
        "expires_at": "2099-01-01T00:00:00Z",
        "error": null
    })
}

fn open(cx: &mut gpui::TestAppContext) -> (BoundViewHarness, Entity<super::super::Pane>) {
    let mut snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = MACHINE.into();
    // A Core that can sign in to a kept account again.
    snapshot["runtimes"][0]["capabilities"]["renew"]["supported"] = true.into();
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path(""), FakeReply::ok(snapshot)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot().is_some())
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    (harness, accounts)
}

fn add(
    harness: &mut BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
    runtime: Option<&str>,
) {
    let runtime = runtime.map(str::to_owned);
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.add_account(runtime, window, cx))
    });
}

fn dialog(
    harness: &BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
) -> Entity<super::Dialog> {
    harness.read(|_, cx| accounts.read(cx).sign_in.as_ref().unwrap().0.clone())
}

/// One beat of the dialog's poll.
fn beat(harness: &mut BoundViewHarness) {
    harness
        .visual
        .executor()
        .advance_clock(Duration::from_secs(1));
    harness.visual.run_until_parked();
}

#[gpui::test]
fn a_code_brought_back_is_sent_only_once_confirmed_and_signs_in(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let waiting = sign_in(
        "s1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    harness
        .core
        .route("GET", &path("/sign-ins/s1"), FakeReply::ok(&waiting));
    let mut signed_in = sign_in("s1", "signed_in", "none", None);
    signed_in["account_id"] = "b".into();
    harness
        .core
        .route("POST", &path("/sign-ins/s1/code"), FakeReply::ok(signed_in));

    // What the clipboard holds before the page opens is never taken.
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("old".into()));
    // Nothing is named: Core names the account, and the owner renames it.
    add(&mut harness, &accounts, None);
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| {
            assert_eq!(dialog.runtime.as_deref(), Some("codex"));
            dialog.continue_in_browser(cx);
        })
    });
    let started = harness.drive_until_request(0, "POST", &path("/sign-ins"));
    assert_eq!(
        started.json(),
        json!({"runtime": "codex", "surface": "usage"})
    );
    harness.wait_until(|_, cx| dialog.read(cx).action().is_some());
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://example.org/login")
    );

    assert_eq!(
        harness.read(|_, cx| dialog.read(cx).clipboard.clone()),
        Some(Some("old".into()))
    );
    beat(&mut harness);
    assert_eq!(harness.read(|_, cx| dialog.read(cx).picked.clone()), None);

    // A code copied while the browser covers Usage is not read then, but
    // is offered once Usage shows again.
    let visible = harness.read(|_, cx| accounts.read(cx).visible.clone());
    visible.set(false);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string(" ABC-123 \n".into()));
    beat(&mut harness);
    assert_eq!(harness.read(|_, cx| dialog.read(cx).picked.clone()), None);
    visible.set(true);
    beat(&mut harness);
    harness.wait_until(|_, cx| dialog.read(cx).picked.as_deref() == Some("ABC-123"));
    let since = harness.core.requests().len();
    assert!(
        !harness.core.requests()[..since]
            .iter()
            .any(|request| request.path.ends_with("/code"))
    );

    harness
        .update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.send_code("ABC-123".into(), cx)));
    let sent = harness.drive_until_request(since, "POST", &path("/sign-ins/s1/code"));
    assert_eq!(sent.json(), json!({"code": "ABC-123"}));
    // Signed in, it stays open to ask who uses the account: the default,
    // left as it is, pins nothing.
    harness.wait_until(|_, cx| matches!(dialog.read(cx).stage, super::Stage::Users(_)));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.done(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains("/bindings/"))
    );
    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).selected.clone())
            .as_deref(),
        Some("b")
    );
    harness.finish();
}

#[gpui::test]
fn only_a_code_of_the_hinted_shape_is_offered_and_a_refused_one_can_be_pasted_again(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let mut waiting = sign_in(
        "s3",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    waiting["code_format"] = "code_with_state".into();
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    harness
        .core
        .route("GET", &path("/sign-ins/s3"), FakeReply::ok(&waiting));
    let whole = "That is not the whole code. Copy all of it, including the # in the middle.";
    harness.core.route(
        "POST",
        &path("/sign-ins/s3/code"),
        FakeReply::refused(422, "invalid_request", whole),
    );
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx))
    });
    harness.wait_until(|_, cx| dialog.read(cx).action().is_some());
    let action = harness.read(|_, cx| dialog.read(cx).action().cloned().unwrap());
    assert!(words::sign_in_body(&action, "Codex").contains("including the # in the middle"));
    beat(&mut harness);

    // Text copied meanwhile that isn't such a code is never offered.
    for other in ["abc-123", "Notes for Monday"] {
        harness
            .visual
            .write_to_clipboard(ClipboardItem::new_string(other.into()));
        beat(&mut harness);
        assert_eq!(harness.read(|_, cx| dialog.read(cx).picked.clone()), None);
    }
    let long_picked = format!("{}#state", "a".repeat(2500));
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string(long_picked.clone()));
    beat(&mut harness);
    harness.wait_until(|_, cx| dialog.read(cx).picked.as_deref() == Some(long_picked.as_str()));

    // A confirmed clipboard code Core refuses keeps the step open with Core's
    // words and reopens it as an editable draft.
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| dialog.send_code(long_picked.clone(), cx))
    });
    let sent = harness.drive_until_request(since, "POST", &path("/sign-ins/s3/code"));
    assert_eq!(sent.json(), json!({"code": long_picked}));
    harness.wait_until(|_, cx| dialog.read(cx).note.is_some());
    harness.draw();
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(dialog.note.as_deref(), Some(whole));
        assert!(dialog.wants_code() && !dialog.unanswered);
        let (field, _) = dialog
            .typing
            .as_ref()
            .expect("refused confirmed clipboard code opens editable draft");
        assert_eq!(field.read(cx).value(), long_picked.as_str());
    });

    // A whole long code pasted into the open field dispatches whole; if the CLI
    // still refuses it, the sign-in ends with Core's words.
    let corrected = format!("{}#fixed", "b".repeat(2500));
    let mut failed = sign_in("s3", "failed", "none", None);
    failed["error"] = json!({
        "code": "verification_failed",
        "message": "The sign-in did not finish with this code. Start again and paste the whole code."
    });
    harness
        .core
        .route("POST", &path("/sign-ins/s3/code"), FakeReply::ok(&failed));
    harness
        .core
        .route("GET", &path("/sign-ins/s3"), FakeReply::ok(&failed));
    let since = harness.core.requests().len();
    harness.update(|_, window, cx| {
        dialog.update(cx, |dialog, cx| {
            let focus = dialog.typing.as_ref().unwrap().0.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
    });
    harness.draw();
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string(corrected.clone()));
    harness.visual.simulate_keystrokes("secondary-a");
    harness.visual.simulate_keystrokes("secondary-v");
    harness.visual.simulate_keystrokes("enter");
    let sent = harness.drive_until_request(since, "POST", &path("/sign-ins/s3/code"));
    assert_eq!(sent.json(), json!({"code": corrected}));
    harness.wait_until(|_, cx| {
        dialog
            .read(cx)
            .action()
            .is_some_and(|action| action.state == SignInState::Failed)
    });
    let action = harness.read(|_, cx| dialog.read(cx).action().cloned().unwrap());
    assert_eq!(
        words::sign_in_body(&action, "Codex"),
        "The sign-in did not finish with this code. Start again and paste the whole code."
    );
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

#[gpui::test]
fn expired_code_closes_without_cancelling_even_after_a_lost_reply(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    for lost in [false, true] {
        add(&mut harness, &accounts, Some("codex"));
        let dialog = dialog(&harness, &accounts);
        let reply = if lost {
            FakeReply::refused(503, "unavailable", "Try again.")
        } else {
            FakeReply::json(
                409,
                json!({"detail": {
                    "code": "conflict", "reason": "sign_in_expired", "message": "Start again."
                }}),
            )
        };
        harness
            .core
            .route("POST", &path("/sign-ins/s5/code"), reply);
        harness.update(|_, window, cx| {
            dialog.update(cx, |dialog, cx| {
                let waiting = sign_in("s5", "waiting", "paste_into_app", None);
                dialog.take(serde_json::from_value(waiting).unwrap(), cx);
                dialog.type_code(window, cx);
                dialog.send_code("example".into(), cx);
            })
        });
        harness.wait_until(|_, cx| !dialog.read(cx).busy);
        if lost {
            harness.update(|_, _, cx| {
                dialog.update(cx, |dialog, cx| {
                    assert!(dialog.unanswered);
                    let super::Stage::Running(action) = &mut dialog.stage else {
                        unreachable!()
                    };
                    action.expires_at = Some("2000-01-01T00:00:00Z".into());
                    cx.notify();
                })
            });
        }
        harness.draw();
        let close = harness
            .visual
            .debug_bounds("sign-in-close")
            .expect("expired sign-in");
        harness
            .visual
            .simulate_click(close.center(), gpui::Modifiers::none());
        harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    }
    assert!(!harness.core.requests().iter().any(|r| r.method == "DELETE"));
    harness.finish();
}

/// With no CLI to sign in to, the dialog has nothing to continue to.
#[gpui::test]
fn continue_shows_only_where_a_cli_can_be_signed_in_to(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, None);
    let dialog = dialog(&harness, &accounts);
    for can in [true, false] {
        harness.update(|_, _, cx| {
            let mut snapshot = accounts.read(cx).snapshot().unwrap().clone();
            for pool in &mut snapshot.runtimes {
                pool.capabilities.sign_in &= can;
            }
            dialog.update(cx, |dialog, cx| dialog.sync(&snapshot, true, true, cx));
        });
        harness.draw();
        let shown = harness.visual.debug_bounds("sign-in-continue").is_some();
        assert_eq!(shown, can);
    }
    harness.finish();
}

#[gpui::test]
fn only_usage_points_to_agents_for_an_account_that_is_there(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    // Alone it stands in a first run, which has no Agents tab yet.
    for alone in [false, true] {
        harness.update(|_, _, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.alone = alone;
                cx.notify();
            })
        });
        harness.draw();
        let text = harness.read(|_, cx| dialog.read(cx).selection.borrow().texts().join("\n"));
        assert!(
            text.contains("Your first account becomes the default"),
            "{text}"
        );
        assert_eq!(text.contains("choose it in Agents"), !alone, "{text}");
    }
    harness.finish();
}

#[gpui::test]
fn escaping_the_code_field_returns_focus_to_usage(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        dialog.update(cx, |dialog, cx| {
            let waiting = sign_in("s6", "waiting", "paste_into_app", None);
            dialog.take(serde_json::from_value(waiting).unwrap(), cx);
            dialog.type_code(window, cx);
        })
    });
    harness.draw();
    assert!(harness.read(|_, cx| dialog.read(cx).typing_keyed));
    harness.events.borrow_mut().clear();
    harness.visual.simulate_keystrokes("escape");
    harness.draw();
    // The field closes; the sign-in stays.
    assert!(harness.read(|_, cx| accounts.read(cx).sign_in.is_some()));
    assert!(
        harness
            .events
            .borrow()
            .iter()
            .any(|e| matches!(e, super::super::super::ViewEvent::Focus))
    );
    harness.finish();
}

#[gpui::test]
fn a_lapsed_code_field_releases_only_its_own_focus(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    let mut waiting = sign_in("s7", "waiting", "paste_into_app", None);
    for elsewhere in [true, false] {
        harness.update(|_, window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.stage = super::Stage::Choose;
                dialog.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
                dialog.type_code(window, cx);
            })
        });
        harness.draw();
        harness.events.borrow_mut().clear();
        let other = harness.update(|_, window, cx| {
            let other = cx.focus_handle();
            if elsewhere {
                window.focus(&other, cx);
            }
            dialog.update(cx, |dialog, cx| {
                if elsewhere {
                    let expired = sign_in("s7", "expired", "none", None);
                    dialog.take(serde_json::from_value(expired).unwrap(), cx);
                } else {
                    // Force a redraw after the deadline without advancing the poll.
                    waiting["expires_at"] = "2000-01-01T00:00:00Z".into();
                    dialog.stage =
                        super::Stage::Running(serde_json::from_value(waiting.clone()).unwrap());
                    cx.notify();
                }
            });
            other
        });
        harness.draw();
        assert!(harness.read(|_, cx| dialog.read(cx).typing.is_none()));
        assert_eq!(
            harness.update(|_, window, _| other.is_focused(window)),
            elsewhere
        );
        let returned = harness
            .events
            .borrow()
            .iter()
            .any(|e| matches!(e, super::super::super::ViewEvent::Focus));
        assert_ne!(returned, elsewhere);
    }
    harness.finish();
}

#[gpui::test]
fn a_cancel_before_the_start_was_answered_reads_a_sign_in_that_finished_first(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let waiting = sign_in("s1", "waiting", "none", None);
    let mut signed_in = sign_in("s1", "signed_in", "none", None);
    signed_in["account_id"] = "b".into();
    let late = json!({"detail": {
        "code": "conflict", "reason": "already_completed", "message": "This sign-in has ended."
    }});
    let one = path("/sign-ins/s1");
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(waiting));
    harness
        .core
        .route("DELETE", &one, FakeReply::json(409, late));
    harness.core.route("GET", &one, FakeReply::ok(signed_in));
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.continue_in_browser(cx);
            dialog.close(cx);
        })
    });
    harness.drive_until_request(since, "DELETE", &one);
    harness.wait_until(|_, cx| dialog.read(cx).finished);
    beat(&mut harness);
    harness.wait_until(|_, cx| matches!(dialog.read(cx).stage, super::Stage::Users(_)));
    harness.finish();
}

#[gpui::test]
fn a_confirmed_completion_outweighs_the_local_deadline(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    harness.core.route("POST", &path("/sign-ins/s8/code"), FakeReply::json(
        409, json!({"detail": {
            "code": "conflict", "reason": "already_completed", "message": "This sign-in has ended."
        }})
    ));
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            let waiting = sign_in("s8", "waiting", "paste_into_app", None);
            dialog.take(serde_json::from_value(waiting).unwrap(), cx);
            dialog.opened = Some("https://example.org/login".into());
            dialog.send_code("example".into(), cx);
            assert!(dialog.opened.is_some());
        })
    });
    harness.wait_until(|_, cx| !dialog.read(cx).busy);
    // Its sign-in page is let go with it.
    assert!(harness.read(|_, cx| dialog.read(cx).opened.is_none()));
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-close").is_some());
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            let super::Stage::Running(action) = &mut dialog.stage else {
                unreachable!()
            };
            action.expires_at = Some("2000-01-01T00:00:00Z".into());
            cx.notify();
        })
    });
    harness.draw();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            let mut selection = dialog.selection.borrow_mut();
            selection.select_all();
            selection.copy(cx);
        })
    });
    let text = harness
        .visual
        .read_from_clipboard()
        .unwrap()
        .text()
        .unwrap();
    assert!(
        text.contains("Signing in") && !text.contains("expired"),
        "{text}"
    );
    let close = harness.visual.debug_bounds("sign-in-close").unwrap();
    harness
        .visual
        .simulate_click(close.center(), gpui::Modifiers::none());
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(!harness.core.requests().iter().any(|r| r.method == "DELETE"));
    harness.finish();
}

#[gpui::test]
fn a_hidden_challenge_recovers_after_uncertain_send_and_cancel(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let mut waiting = sign_in(
        "s4",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    let visible = harness.read(|_, cx| accounts.read(cx).visible.clone());
    visible.set(false);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| {
            dialog.take(serde_json::from_value(waiting.clone()).unwrap(), cx)
        })
    });
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("old".into()));
    visible.set(true);
    harness.core.route(
        "POST", &path("/sign-ins/s4/code"),
        FakeReply::json(409, json!({"detail": {
            "code": "conflict", "reason": "code_not_expected", "message": "Not waiting for a code."
        }})),
    );
    harness.visual.deactivate_window();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.open_page(true, cx);
            assert_eq!(dialog.opened.as_deref(), Some("https://example.org/login"));
            assert!(dialog.clipboard.is_none());
        })
    });
    harness.update(|_, window, _| window.activate_window());
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            assert!(dialog.clipboard.is_none());
            dialog.open_page(true, cx);
            assert_eq!(dialog.clipboard, Some(Some("old".into())));
            dialog.send_code("new".into(), cx);
        })
    });
    harness.wait_until(|_, cx| dialog.read(cx).unanswered);
    assert!(harness.read(|_, cx| dialog.read(cx).page().is_none()));
    harness.core.route(
        "DELETE",
        &path("/sign-ins/s4"),
        FakeReply::refused(503, "unavailable", "Try again."),
    );
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).unconfirmed);
    harness
        .core
        .route("GET", &path("/sign-ins/s4"), FakeReply::ok(&waiting));
    beat(&mut harness);
    harness.wait_until(|_, cx| !dialog.read(cx).reading);
    assert!(harness.read(|_, cx| {
        dialog
            .read(cx)
            .note
            .as_deref()
            .unwrap()
            .contains("Choose Cancel again")
    }));

    // The deadline can pass while hidden. Resume on wake even if Core
    // has not yet reported how the sign-in ended.
    visible.set(false);
    waiting["expires_at"] = "2000-01-01T00:00:00Z".into();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.take(serde_json::from_value(waiting).unwrap(), cx);
        })
    });
    beat(&mut harness);
    assert!(harness.read(|_, cx| dialog.read(cx)._poll.is_none()));
    visible.set(true);
    harness.core.route(
        "GET",
        &path("/sign-ins/s4"),
        FakeReply::ok(sign_in("s4", "cancelled", "none", None)),
    );
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| pane.wake(cx));
    });
    harness.visual.run_until_parked();
    beat(&mut harness);
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

#[gpui::test]
fn a_device_page_waits_for_the_active_dialog_to_copy_its_code(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let mut device = sign_in(
        "device",
        "waiting",
        "enter_on_site",
        Some("https://example.org/device"),
    );
    device["runtime"] = "opencode".into();
    device["user_code"] = "TEST-CODE".into();
    harness
        .core
        .route("GET", &path("/sign-ins/device"), FakeReply::ok(&device));
    add(&mut harness, &accounts, Some("opencode"));
    let dialog = dialog(&harness, &accounts);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("keep".into()));
    harness.visual.deactivate_window();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.take(serde_json::from_value(device).unwrap(), cx);
            assert!(dialog.opened.is_none());
            dialog.visible.set(false);
        })
    });
    harness.update(|_, window, _| window.activate_window());
    beat(&mut harness);
    assert_eq!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("keep")
    );
    harness.read(|_, cx| {
        assert!(dialog.read(cx).opened.is_none());
        dialog.read(cx).visible.set(true);
    });
    beat(&mut harness);
    assert_eq!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("TEST-CODE")
    );
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://example.org/device")
    );
    harness.finish();
}

/// An address far longer than its line in the dialog.
fn long_page() -> String {
    format!(
        "https://example.org/login?state={}",
        "abcdef0123".repeat(40)
    )
}

/// Click what is drawn as `selector`.
fn click(harness: &mut BoundViewHarness, selector: &'static str) {
    harness.draw();
    let at = harness.visual.debug_bounds(selector);
    let at = at.unwrap_or_else(|| panic!("{selector} is not in the dialog"));
    harness
        .visual
        .simulate_click(at.center(), gpui::Modifiers::none());
}

fn clipboard(harness: &mut BoundViewHarness) -> Option<String> {
    let item = harness.visual.read_from_clipboard();
    item.and_then(|item| item.text())
}

#[gpui::test]
fn the_pages_address_is_copied_whole_and_never_taken_for_the_code(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let page = long_page();
    let mut waiting = sign_in("s1", "waiting", "paste_into_app", Some(&page));
    // An address can be this one's code.
    waiting["code_format"] = "code_or_callback_url".into();
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    harness
        .core
        .route("GET", &path("/sign-ins/s1"), FakeReply::ok(&waiting));
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx))
    });
    harness.wait_until(|_, cx| dialog.read(cx).action().is_some());
    beat(&mut harness);

    // Asking for the page is no sign that one opened.
    assert_eq!(harness.visual.opened_url().as_deref(), Some(page.as_str()));
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-at-0").is_some());
    assert!(harness.visual.debug_bounds("sign-in-at-1").is_none());

    click(&mut harness, "sign-in-copy-page");
    assert!(clipboard(&mut harness).as_deref() == Some(page.as_str()));
    beat(&mut harness);
    assert!(harness.read(|_, cx| dialog.read(cx).picked.is_none()));

    // The address the browser ends on is the code, and shows it got that far.
    let ended_on = "https://example.org/callback?code=1";
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string(ended_on.into()));
    beat(&mut harness);
    assert!(harness.read(|_, cx| dialog.read(cx).picked.as_deref() == Some(ended_on)));
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-at-1").is_some());

    // Being cancelled, it gives no address any more.
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.cancelling = true;
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-copy-page").is_none());
    harness.finish();
}

#[gpui::test]
fn a_copied_address_stays_until_the_device_code_is_copied_again(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let page = long_page();
    let mut device = sign_in("device", "waiting", "enter_on_site", Some(&page));
    device["user_code"] = "TEST-CODE".into();
    harness
        .core
        .route("GET", &path("/sign-ins/device"), FakeReply::ok(&device));
    add(&mut harness, &accounts, Some("codex"));
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| {
            dialog.take(serde_json::from_value(device).unwrap(), cx)
        })
    });
    beat(&mut harness);
    assert_eq!(clipboard(&mut harness).as_deref(), Some("TEST-CODE"));

    click(&mut harness, "sign-in-copy-page");
    beat(&mut harness);
    assert!(clipboard(&mut harness).as_deref() == Some(page.as_str()));

    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.copy_device_code(true, cx)));
    beat(&mut harness);
    assert_eq!(clipboard(&mut harness).as_deref(), Some("TEST-CODE"));
    harness.finish();
}

#[gpui::test]
fn a_failed_sign_in_says_cores_words_and_one_under_way_is_cancelled_on_close(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let mut failed = sign_in("s2", "failed", "none", None);
    failed["error"] = json!({
        "code": "callback_unavailable",
        "message": "This provider can't finish signing in here."
    });
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(failed));
    add(&mut harness, &accounts, Some("codex"));
    let first = dialog(&harness, &accounts);
    harness.update(|_, _, cx| first.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| {
        first
            .read(cx)
            .action()
            .is_some_and(|action| action.state == SignInState::Failed)
    });
    let action = harness.read(|_, cx| first.read(cx).action().cloned().unwrap());
    assert_eq!(
        words::sign_in_body(&action, "Codex"),
        "This provider can't finish signing in here."
    );
    // An ended sign-in closes with nothing to cancel.
    harness.update(|_, _, cx| first.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // Told one is already running, a new account's dialog says so and
    // never takes it up: it may be another name's. Signing in to an account
    // again takes up that account's own.
    harness.core.route(
        "POST",
        &path("/sign-ins"),
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "sign_in_running",
                "message": "Finish the active sign-in."
            }}),
        ),
    );
    harness.core.route(
        "GET",
        &path("/sign-ins"),
        FakeReply::ok(json!({"items": [{"id": "s9", "runtime": "codex", "state": "waiting"}]})),
    );
    let mut renewal = sign_in(
        "s9",
        "waiting",
        "enter_on_site",
        Some("https://example.org/device"),
    );
    renewal["account_id"] = "a".into();
    // A renewal is asked for, and read, under its account.
    harness.core.route(
        "POST",
        &path("/a/renew"),
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "sign_in_running",
                "message": "Finish the active sign-in."
            }}),
        ),
    );
    harness
        .core
        .route("GET", &path("/a/renew/s9"), FakeReply::ok(renewal));
    add(&mut harness, &accounts, Some("codex"));
    let refused = dialog(&harness, &accounts);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| refused.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| refused.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = refused.read(cx);
        assert!(dialog.action().is_none());
        assert_eq!(dialog.note, Some(words::sign_in_under_way("codex")));
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "GET" && request.path.contains("/sign-ins/"))
    );
    harness.update(|_, _, cx| refused.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    let personal = harness.read(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .unwrap()
            .account("a")
            .unwrap()
            .clone()
    });
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.sign_in_again(&personal, window, cx))
    });
    let renewing = dialog(&harness, &accounts);
    harness.wait_until(|_, cx| {
        renewing
            .read(cx)
            .action()
            .is_some_and(|action| action.id == "s9")
    });
    // Adopted from a running renewal: dropping leaves it alone, while
    // explicit Close still cancels it.
    assert!(harness.read(|_, cx| {
        let dialog = renewing.read(cx);
        dialog.adopted && dialog.abandon_id().is_none()
    }));
    harness
        .core
        .route("DELETE", &path("/sign-ins/s9"), FakeReply::raw(204, ""));
    let close_since = harness.core.request_cursor();
    harness.update(|_, _, cx| renewing.update(cx, |dialog, cx| dialog.close(cx)));
    harness.drive_until_request(close_since, "DELETE", &path("/sign-ins/s9"));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // A code to enter on the site is shown, never looked for on the
    // clipboard; closing cancels the sign-in under way.
    let mut device = sign_in(
        "s3",
        "waiting",
        "enter_on_site",
        Some("https://example.org/device"),
    );
    device["user_code"] = "WXYZ-1234".into();
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&device));
    harness
        .core
        .route("GET", &path("/sign-ins/s3"), FakeReply::ok(&device));
    harness
        .core
        .route("DELETE", &path("/sign-ins/s3"), FakeReply::raw(204, ""));
    add(&mut harness, &accounts, Some("codex"));
    let second = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        second.update(cx, |dialog, cx| dialog.continue_in_browser(cx))
    });
    harness.wait_until(|_, cx| second.read(cx).action().is_some());
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://example.org/device")
    );
    harness.draw();
    assert_eq!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("WXYZ-1234")
    );
    beat(&mut harness);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("ABC-123".into()));
    beat(&mut harness);
    let (picked, clipboard) = harness.read(|_, cx| {
        (
            second.read(cx).picked.clone(),
            second.read(cx).clipboard.clone(),
        )
    });
    assert_eq!((picked, clipboard), (None, None));
    assert_eq!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("ABC-123")
    );
    // Copy commands belong to the foreground dialog, not the accounts behind it.
    harness.update(|pane, window, cx| {
        for key in ["a", "c"] {
            assert!(pane.key(
                &gpui::Keystroke {
                    modifiers: gpui::Modifiers::secondary_key(),
                    key: key.into(),
                    ..Default::default()
                },
                window,
                cx
            ));
        }
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(text.contains("WXYZ-1234") && text.contains("Copied to clipboard"));
        assert!(!text.contains("Work Max"));
    });
    harness.update(|_, _, cx| second.update(cx, |dialog, cx| dialog.copy_device_code(true, cx)));
    assert_eq!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("WXYZ-1234")
    );
    // A cancel Core can't confirm says so; closing again leaves it.
    harness.core.enqueue(
        "DELETE",
        &path("/sign-ins/s3"),
        FakeReply::json(
            503,
            json!({"detail": {"code": "unavailable", "message": "Core is restarting."}}),
        ),
    );
    harness.update(|_, _, cx| second.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| second.read(cx).unconfirmed);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| second.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "DELETE")
    );

    // A sign-in Core no longer knows is over, and closes without a cancel.
    let not_found = FakeReply::json(
        404,
        json!({"detail": {"code": "not_found", "message": "No such sign-in."}}),
    );
    harness.core.route("GET", &path("/sign-ins/s3"), not_found);
    add(&mut harness, &accounts, Some("codex"));
    let third = dialog(&harness, &accounts);
    harness.update(|_, _, cx| third.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| third.read(cx).action().is_some());
    beat(&mut harness);
    harness.wait_until(|_, cx| third.read(cx).gone);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| third.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "DELETE")
    );
    harness.finish();
}

/// As after the app was killed during a sign-in: Core still holds that one.
#[gpui::test]
fn a_sign_in_left_under_way_is_ended_on_asking_and_then_the_new_one_starts(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let under_way = |id: &str| {
        FakeReply::ok(json!({"items": [
            {"id": "another-cli", "runtime": "claude", "state": "waiting"},
            {"id": id, "runtime": "codex", "state": "waiting"}
        ]}))
    };
    let refused = |status: u16, detail: Value| FakeReply::json(status, json!({"detail": detail}));
    let (starts, left, later) = (
        path("/sign-ins"),
        path("/sign-ins/left"),
        path("/sign-ins/later"),
    );
    harness.core.route(
        "POST",
        &starts,
        refused(
            409,
            json!({"code": "conflict", "reason": "sign_in_running",
                "message": "Finish the active sign-in."}),
        ),
    );
    harness.core.route("GET", &starts, under_way("left"));
    harness.core.route(
        "DELETE",
        &left,
        refused(
            503,
            json!({"code": "unavailable", "message": "Core is restarting."}),
        ),
    );
    add(&mut harness, &accounts, Some("codex"));
    let adding = dialog(&harness, &accounts);
    harness.update(|_, _, cx| adding.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| adding.read(cx).note.is_some());
    let since = harness.core.requests().len();
    let changes = |harness: &BoundViewHarness| -> Vec<(String, String)> {
        harness.core.requests()[since..]
            .iter()
            .filter(|request| request.method != "GET")
            .map(|request| (request.method.clone(), request.path.clone()))
            .collect()
    };
    let end = |path: &String| ("DELETE".to_owned(), path.clone());
    let start = ("POST".to_owned(), starts.clone());

    // While it can't be ended nothing starts, and it can be asked again.
    click(&mut harness, "sign-in-end-other");
    harness.wait_until(|_, cx| adding.read(cx).note.as_deref() == Some("Core is restarting."));
    assert_eq!(changes(&harness), [end(&left)]);

    // It was completed and another began since: that one is left alone.
    // Held meanwhile, the dialog starts nothing and says nothing outdated.
    harness.core.route(
        "DELETE",
        &left,
        refused(
            409,
            json!({"code": "conflict", "reason": "already_completed",
                "message": "This sign-in already completed."}),
        ),
    );
    harness.core.route("GET", &starts, under_way("later"));
    harness.update(|_, _, cx| {
        adding.update(cx, |dialog, cx| {
            dialog.end_other(cx);
            dialog.held = true;
        })
    });
    harness.wait_until(|_, cx| !adding.read(cx).busy);
    harness.read(|_, cx| {
        let dialog = adding.read(cx);
        assert_eq!((&dialog.note, &dialog.other), (&None, &None));
    });
    assert_eq!(changes(&harness), [end(&left), end(&left)]);

    // Only asked again is the later one ended, and the new one starts.
    harness.update(|_, _, cx| {
        adding.update(cx, |dialog, cx| {
            dialog.held = false;
            dialog.continue_in_browser(cx);
        })
    });
    harness.wait_until(|_, cx| adding.read(cx).other.as_deref() == Some("later"));
    let new = sign_in("new", "waiting", "none", None);
    let gone = || FakeReply::raw(204, "");
    harness.core.route("DELETE", &later, gone());
    harness.core.route("DELETE", &path("/sign-ins/new"), gone());
    harness
        .core
        .route("GET", &path("/sign-ins/new"), FakeReply::ok(&new));
    harness.core.route("POST", &starts, FakeReply::ok(new));
    click(&mut harness, "sign-in-end-other");
    harness.wait_until(|_, cx| {
        let action = adding.read(cx).action();
        action.is_some_and(|action| action.id == "new")
    });
    assert_eq!(
        changes(&harness),
        [end(&left), end(&left), start.clone(), end(&later), start]
    );
    harness.finish();
}

/// The fixture with a new Codex account "c": the default, alone, or beside
/// the default "a".
fn with_new_account(default: bool) -> Value {
    let mut snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = MACHINE.into();
    let pool = &mut snapshot["runtimes"][0];
    let mut account = pool["items"][0].clone();
    account["id"] = "c".into();
    account["label"] = "Codex".into();
    account["is_default"] = default.into();
    if default {
        pool["items"] = json!([account]);
        pool["default_account_id"] = "c".into();
    } else {
        pool["items"].as_array_mut().unwrap().push(account);
    }
    snapshot
}

/// Sign in to a new Codex account "c" and wait until Who uses it shows it
/// as read back from `snapshot`.
fn signed_in_to_c(
    harness: &mut BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
    snapshot: Value,
) -> Entity<super::Dialog> {
    let mut signed_in = sign_in("s9", "signed_in", "none", None);
    signed_in["account_id"] = "c".into();
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(signed_in));
    add(harness, accounts, None);
    let dialog = dialog(harness, accounts);
    let since = harness.core.requests().len();
    // Until a read has it, nothing is offered: Done closes.
    harness
        .core
        .route("GET", &path(""), FakeReply::ok(snapshot));
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| {
        matches!(&dialog.read(cx).stage, super::Stage::Users(users) if users.seen.is_some())
    });
    // What is left on it is asked for at once.
    harness.drive_until_request(since, "POST", &path("/refresh"));
    dialog
}

#[gpui::test]
fn a_new_account_beside_the_default_keeps_it_unless_made_default_or_pinned(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    harness.draw();
    for id in [
        "sign-in-users-keep",
        "sign-in-users-default",
        "sign-in-users-only",
    ] {
        assert!(harness.visual.debug_bounds(id).is_some(), "{id}");
    }
    // Keep is chosen to start with; only the agents ticked are pinned.
    harness.core.route(
        "PUT",
        &path("/bindings/r1"),
        FakeReply::ok(json!({"revision": 104, "config_revision": 42})),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            assert!(matches!(&dialog.stage, super::Stage::Users(users) if users.use_ == super::Use::Keep));
            dialog.set_use(super::Use::Only, cx);
            dialog.tick_agent("r1".into(), cx);
            dialog.done(cx);
        })
    });
    let pinned = harness.drive_until_request(since, "PUT", &path("/bindings/r1"));
    assert_eq!(pinned.json()["pinned_account_id"], "c");
    harness.wait_until(|_, cx| accounts.read(cx).pinning.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains("make-default")
                || request.path.contains("/bindings/r2"))
    );

    // Made the default instead, it is, and nothing is pinned.
    harness.core.route(
        "POST",
        &path("/c/make-default"),
        FakeReply::ok(json!({"revision": 104, "config_revision": 42})),
    );
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_use(super::Use::Default, cx);
            dialog.done(cx);
        })
    });
    harness.drive_until_request(since, "POST", &path("/c/make-default"));
    harness.wait_until(|_, cx| accounts.read(cx).pinning.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains("/bindings/"))
    );
    harness.finish();
}

#[gpui::test]
fn a_click_on_an_agents_name_ticks_it_and_a_drag_over_it_does_not(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| dialog.set_use(super::Use::Only, cx));
    });
    harness.draw();
    let chosen = |harness: &mut BoundViewHarness| {
        harness.update(|_, _, cx| match &dialog.read(cx).stage {
            super::Stage::Users(users) => users.chosen.clone(),
            _ => unreachable!(),
        })
    };
    let name = harness
        .visual
        .debug_bounds("sign-in-user-name-r1")
        .expect("an agent to choose");
    let none = gpui::Modifiers::none();
    harness.visual.simulate_click(name.center(), none);
    assert_eq!(chosen(&mut harness), ["r1"]);
    harness.visual.simulate_click(name.center(), none);
    assert!(chosen(&mut harness).is_empty());

    // Selecting the name to copy it is not a click on the row.
    let left = gpui::MouseButton::Left;
    let start = gpui::point(name.left() + gpui::px(1.0), name.center().y);
    harness.visual.simulate_mouse_down(start, left, none);
    harness
        .visual
        .simulate_mouse_move(name.center(), left, none);
    harness.visual.simulate_mouse_up(name.center(), left, none);
    let selects = harness.update(|_, _, cx| dialog.read(cx).selection.borrow().has_selection());
    assert!(selects);
    assert!(chosen(&mut harness).is_empty());
    // With the name still selected, the box left of it takes a click.
    let square = gpui::point(name.left() - gpui::px(12.0), name.center().y);
    harness.visual.simulate_click(square, none);
    assert_eq!(chosen(&mut harness), ["r1"]);
    harness.finish();
}

/// `snapshot` at a later revision and configuration revision.
fn at(mut snapshot: Value, revision: u64, config_revision: u64) -> Value {
    snapshot["revision"] = revision.into();
    snapshot["config_revision"] = config_revision.into();
    snapshot
}

#[gpui::test]
fn agents_chosen_for_a_new_account_are_pinned_against_the_last_write(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    harness.core.route(
        "PUT",
        &path("/bindings/r1"),
        FakeReply::ok(json!({"revision": 105, "config_revision": 43})),
    );
    harness.core.route(
        "PUT",
        &path("/bindings/r2"),
        FakeReply::ok(json!({"revision": 106, "config_revision": 44})),
    );
    // The read after the first pin shows it before anything redraws; later
    // reads show the second.
    harness.core.enqueue(
        "GET",
        &path(""),
        FakeReply::ok(at(with_new_account(false), 105, 43)),
    );
    harness.core.route(
        "GET",
        &path(""),
        FakeReply::ok(at(with_new_account(false), 106, 44)),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_use(super::Use::Only, cx);
            dialog.tick_agent("r1".into(), cx);
            dialog.tick_agent("r2".into(), cx);
            dialog.done(cx);
        })
    });
    // The first goes against the revision drawn, the second against the
    // first's write.
    let first = harness.drive_until_request(since, "PUT", &path("/bindings/r1"));
    assert_eq!(first.json()["expected_revision"], 42);
    let second = harness.drive_until_request(since, "PUT", &path("/bindings/r2"));
    assert_eq!(second.json()["expected_revision"], 43);
    harness.wait_until(|_, cx| accounts.read(cx).pinning.is_none());
    harness.finish();
}

/// A change made elsewhere after the last write is no reason to say the
/// rest wasn't pinned: there is no rest.
#[gpui::test]
fn a_change_elsewhere_after_the_last_write_says_nothing(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    harness.core.route(
        "POST",
        &path("/c/make-default"),
        FakeReply::ok(json!({"revision": 105, "config_revision": 43})),
    );
    harness.core.route(
        "GET",
        &path(""),
        FakeReply::ok(at(with_new_account(false), 106, 44)),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_use(super::Use::Default, cx);
            dialog.done(cx);
        })
    });
    harness.drive_until_request(since, "POST", &path("/c/make-default"));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.pinning.is_none() && pane.writable_here()
    });
    assert_eq!(harness.read(|_, cx| accounts.read(cx).notice.clone()), None);
    harness.finish();
}

#[gpui::test]
fn pinning_a_new_account_stops_at_a_change_made_elsewhere(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(false));
    harness.core.route(
        "PUT",
        &path("/bindings/r1"),
        FakeReply::ok(json!({"revision": 105, "config_revision": 43})),
    );
    // Another client's change lands before the read.
    harness.core.route(
        "GET",
        &path(""),
        FakeReply::ok(at(with_new_account(false), 106, 44)),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_use(super::Use::Only, cx);
            dialog.tick_agent("r1".into(), cx);
            dialog.tick_agent("r2".into(), cx);
            dialog.done(cx);
        })
    });
    harness.drive_until_request(since, "PUT", &path("/bindings/r1"));
    harness.wait_until(|_, cx| accounts.read(cx).pinning.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains("/bindings/r2"))
    );
    assert_eq!(
        harness.read(|_, cx| accounts.read(cx).notice.clone()),
        Some(words::PINNING_STOPPED.to_owned())
    );
    harness.finish();
}

#[gpui::test]
fn a_first_account_is_the_default_and_cant_be_kept_to_chosen_agents(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let dialog = signed_in_to_c(&mut harness, &accounts, with_new_account(true));
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-users-only").is_none());
    assert!(harness.visual.debug_bounds("sign-in-users-keep").is_none());
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_use(super::Use::Only, cx);
            dialog.tick_agent("r1".into(), cx);
            assert!(matches!(&dialog.stage, super::Stage::Users(users)
                if users.use_ == super::Use::Keep && users.chosen.is_empty()));
            dialog.done(cx);
        })
    });
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method != "GET")
    );
    harness.finish();
}

#[test]
fn a_sign_in_names_three_steps_and_where_it_stands() {
    use agent_interface_roster::profiles::runtime_accounts::{NextAction, SignIn};
    let mut action: SignIn =
        serde_json::from_value(sign_in("s", "waiting", "enter_on_site", Some("https://x")))
            .unwrap();
    assert_eq!(
        words::sign_in_steps(&action, "Codex", "this Mac")[1],
        "Enter the code there"
    );
    assert_eq!(words::sign_in_step(&action, false), 0);
    assert_eq!(words::sign_in_step(&action, true), 1);
    action.next_action = NextAction::None;
    action.state = SignInState::SigningIn;
    assert_eq!(words::sign_in_step(&action, true), 2);
    action.state = SignInState::SignedIn;
    assert_eq!(words::sign_in_step(&action, true), 3);
    assert_eq!(
        words::sign_in_steps(&action, "Codex", "this Mac")[2],
        "Signed in on this Mac"
    );
}

#[gpui::test]
fn local_sign_in_alone_never_enables_a_remote_start(cx: &mut gpui::TestAppContext) {
    let devbox = "devbox-id";
    let mut snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = MACHINE.into();
    let machines = |devbox_listed: bool| {
        let mut list =
            vec![json!({"id": MACHINE, "name": "macbook", "home": true, "state": "online"})];
        if devbox_listed {
            list.push(json!({"id": devbox, "name": "devbox", "home": false, "state": "online"}));
        }
        FakeReply::ok(json!({ "machines": list }))
    };
    let mut remote = snapshot.clone();
    remote["machine"] = devbox.into();
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", "/api/profile/machines", machines(true));
            core.route("GET", &path(""), FakeReply::ok(&snapshot));
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={devbox}"),
                FakeReply::ok(&remote),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            let pane = accounts.read(cx);
            pane.listed().len() > 1 && pane.snapshot().is_some()
        })
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    add(&mut harness, &accounts, None);
    let dialog = dialog(&harness, &accounts);
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert!(dialog.place.local && dialog.read && dialog.machines.len() == 2);
    });

    let since = harness.core.requests().len();
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.pick(devbox.into(), cx)));
    harness.drive_until_request(
        since,
        "GET",
        &format!("/api/runtime-accounts?machine={devbox}"),
    );
    harness.wait_until(|_, cx| dialog.read(cx).read);
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.visual.run_until_parked();
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(dialog.machine(), devbox);
        assert!(
            !dialog.here()
                && dialog
                    .choices
                    .iter()
                    .all(|choice| choice.unavailable.is_some())
        );
        assert_eq!(dialog.stage, super::Stage::Choose);
        // Each CLI's row says so by name; the list isn't replaced by one
        // line about the selection.
        let codex = dialog
            .choices
            .iter()
            .find(|choice| choice.runtime == "codex")
            .unwrap();
        assert_eq!(
            codex.unavailable.as_deref(),
            Some("Codex accounts can’t be added on devbox from another machine.")
        );
        assert_eq!(dialog.blocked(), None);
    });
    // Opened for one CLI, the dialog says that CLI's reason in the list's place.
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, _| {
            dialog.scoped = true;
            dialog.runtime = Some("codex".into());
            assert_eq!(
                dialog.blocked().as_deref(),
                Some("Codex accounts can’t be added on devbox from another machine.")
            );
            dialog.scoped = false;
            dialog.runtime = None;
        })
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "POST")
    );

    // The machines read again, devbox gone from them, keep it picked.
    harness
        .core
        .route("GET", "/api/profile/machines", machines(false));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.drive_until_request(since, "GET", "/api/profile/machines");
    harness.wait_until(|_, cx| !accounts.read(cx).machines.reading);
    assert_eq!(
        harness.read(|_, cx| dialog.read(cx).machine().to_owned()),
        devbox
    );

    // This Mac again: its CLIs are offered and Continue signs in on it.
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.pick(MACHINE.into(), cx)));
    harness.wait_until(|_, cx| dialog.read(cx).read);
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert!(dialog.here());
        assert!(
            dialog
                .choices
                .iter()
                .any(|choice| choice.runtime == "codex")
        );
        assert_eq!(dialog.runtime.as_deref(), Some("codex"));
    });
    harness.core.route(
        "POST",
        &path("/sign-ins"),
        FakeReply::ok(sign_in(
            "s1",
            "waiting",
            "open_url",
            Some("https://example.org/login"),
        )),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.drive_until_request(since, "POST", &path("/sign-ins"));
    harness.finish();
}

const PEER: &str = "linux";
fn remote_path(rest: &str) -> String {
    format!("/api/runtime-accounts{rest}?machine={PEER}")
}

fn remote_dialog(
    runtime: &str,
    cx: &mut gpui::TestAppContext,
) -> (BoundViewHarness, Entity<super::Dialog>) {
    let (mut harness, accounts) = open(cx);
    let snapshot = json!({
        "schema_version":1, "machine":PEER, "revision":1, "config_revision":1,
        "runtimes":[{"runtime":runtime, "items":[], "capabilities":{
            "sign_in":true, "remote_sign_in":true
        }}]
    });
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::ok(snapshot));
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({"machines":[
            {"id":MACHINE, "name":"laptop", "state":"online"},
            {"id":PEER, "name":"Linux", "state":"online"}
        ]})),
    );
    harness.wait_until(|_, cx| !accounts.read(cx).machines.reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).signs_in(PEER, runtime));
    add(&mut harness, &accounts, None);
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |d, cx| d.pick(PEER.into(), cx));
    });
    harness.wait_until(|_, cx| dialog.read(cx).supported());
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-target").is_some());
    (harness, dialog)
}

#[gpui::test]
fn remote_claude_uses_only_confirmed_input_and_refreshes_its_own_machine(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    let mut action = sign_in(
        "remote",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    action["runtime"] = "claude".into();
    action["machine"] = PEER.into();
    action["code_format"] = "code_with_state".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/remote"),
        FakeReply::ok(&action),
    );
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("example#clipboard".into()));
    beat(&mut harness);
    harness.wait_until(|_, cx| !dialog.read(cx).reading);
    action["state"] = "code_received".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins/remote/code"),
        FakeReply::json(202, &action),
    );
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            assert!(d.clipboard.is_none() && d.picked.is_none());
            d.pick(MACHINE.into(), cx);
            assert_eq!(d.machine(), PEER);
            d.send_code("partial".into(), cx);
            assert!(!d.busy);
            d.send_code("example#state".into(), cx);
            d.send_code("example#state".into(), cx);
        })
    });
    harness.wait_until(|_, cx| {
        dialog
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::CodeReceived)
    });
    action["state"] = "signed_in".into();
    action["account_id"] = "new".into();
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/remote"),
        FakeReply::ok(action),
    );
    let refresh = harness.core.request_cursor();
    beat(&mut harness);
    harness.drive_until_request(refresh, "GET", &remote_path(""));
    harness.wait_until(|_, cx| matches!(dialog.read(cx).stage, super::Stage::Users(_)));
    let requests = harness.core.requests();
    let calls: Vec<_> = requests[since..]
        .iter()
        .filter(|r| r.path.contains("/sign-ins"))
        .collect();
    assert!(calls.iter().all(|r| r.path.ends_with("?machine=linux")));
    assert_eq!(calls.iter().filter(|r| r.method == "POST").count(), 2);
    assert_eq!(calls[0].json()["runtime"], "claude");
    assert!(calls[0].json().get("account_id").is_none());
    harness.finish();
}

#[gpui::test]
fn remote_device_code_is_manual_and_cancellation_stays_on_target(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("codex", cx);
    let mut action = sign_in(
        "device",
        "waiting",
        "enter_on_site",
        Some("https://example.org/device"),
    );
    action["machine"] = PEER.into();
    action["user_code"] = "EXAMPLE".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    harness.core.route(
        "DELETE",
        &remote_path("/sign-ins/device"),
        FakeReply::raw(204, ""),
    );
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).device_code().is_some());
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            assert!(d.copied.is_none() && !d.wants_code());
            for field in ["machine", "runtime", "id", "expires_at"] {
                let mut wrong = action.clone();
                wrong[field] = "other".into();
                assert!(!d.matches_target(&serde_json::from_value(wrong).unwrap()));
            }
            let mut malformed = action.clone();
            malformed["url"] = "http://insecure.example/device".into();
            d.take(serde_json::from_value(malformed).unwrap(), cx);
            assert!(d.page().is_none() && d.device_code().is_none() && !d.wants_code());
            let mut blank_code = action.clone();
            blank_code["user_code"] = "   ".into();
            d.take(serde_json::from_value(blank_code).unwrap(), cx);
            assert!(d.page().is_none() && d.device_code().is_none() && !d.wants_code());
            d.machines(Vec::new(), cx);
            d.take(serde_json::from_value(action).unwrap(), cx);
            assert!(d.page().is_none() && d.device_code().is_none());
            d.close(cx);
        })
    });
    harness.drive_until_request(0, "DELETE", &remote_path("/sign-ins/device"));
    harness.finish();
}

#[gpui::test]
fn remote_refusal_surfaces_core_message(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(
            503,
            json!({"detail": {
                "code": "unavailable",
                "reason": "cli_missing",
                "message": "Install this CLI on the selected machine."
            }}),
        ),
    );
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).note.is_some());
    harness.read(|_, cx| {
        assert_eq!(
            dialog.read(cx).note.as_deref(),
            Some("Install this CLI on the selected machine.")
        );
    });
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "out_of_band_unsupported",
                "message": "This CLI cannot sign in out of band."
            }}),
        ),
    );
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            d.stage = super::Stage::Choose;
            d.note = None;
            d.continue_in_browser(cx);
        })
    });
    harness.wait_until(|_, cx| dialog.read(cx).note.is_some());
    harness.read(|_, cx| {
        assert_eq!(
            dialog.read(cx).note.as_deref(),
            Some("Sign in on Linux. This CLI can\u{2019}t sign in remotely.")
        );
    });
    harness.finish();
}

#[gpui::test]
fn remote_antigravity_callback_url_and_failure_reason_are_preserved(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("antigravity", cx);
    let mut action = sign_in(
        "ag-remote",
        "waiting",
        "paste_into_app",
        Some("https://example.org/oauth"),
    );
    action["runtime"] = "antigravity".into();
    action["machine"] = PEER.into();
    action["code_format"] = "code_or_callback_url".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    let mut failed = action.clone();
    failed["state"] = "failed".into();
    failed["next_action"] = "none".into();
    failed["url"] = Value::Null;
    failed["error"] = json!({
        "code": "callback_unavailable",
        "message": "Callback token rejected by provider."
    });
    harness.core.route(
        "POST",
        &remote_path("/sign-ins/ag-remote/code"),
        FakeReply::ok(&failed),
    );
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());
    // Text that is neither is held back, and says what is wanted.
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            d.send_code("Meeting notes for Monday".into(), cx)
        })
    });
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(
            dialog.note.as_deref(),
            Some("Paste the code or the full callback URL from your browser.")
        );
        assert!(
            words::sign_in_body(dialog.action().unwrap(), "Antigravity")
                .contains("or the whole address the browser ends on")
        );
    });
    let callback = "http://localhost:51121/oauth-callback?state=s1&code=4/0Ab-x_y";
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.send_code(callback.into(), cx)));
    let posted =
        harness.drive_until_request(since, "POST", &remote_path("/sign-ins/ag-remote/code"));
    assert_eq!(posted.json()["code"], callback);
    harness.wait_until(|_, cx| {
        dialog
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::Failed)
    });
    harness.read(|_, cx| {
        let action = dialog.read(cx).action().unwrap();
        assert_eq!(
            action.error.as_ref().map(|e| e.message.as_str()),
            Some("Callback token rejected by provider.")
        );
        assert_eq!(
            words::sign_in_body(action, "Antigravity"),
            "Callback token rejected by provider."
        );
    });
    harness.finish();
}

#[gpui::test]
fn remote_add_account_uses_cached_snapshot_and_holds_submit_on_sse_without_wiping_form(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let send_sse = Arc::new(AtomicBool::new(false));

    let mut local_snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    local_snapshot["machine"] = MACHINE.into();
    let remote_v1 = json!({
        "schema_version": 1, "machine": PEER, "revision": 1, "config_revision": 1,
        "runtimes": [{"runtime": "claude", "items": [], "capabilities": {
            "sign_in": true, "remote_sign_in": true
        }}]
    });
    let remote_v2 = json!({
        "schema_version": 1, "machine": PEER, "revision": 2, "config_revision": 2,
        "runtimes": [{"runtime": "claude", "items": [], "capabilities": {
            "sign_in": true, "remote_sign_in": true
        }}]
    });

    let send_sse_srv = Arc::clone(&send_sse);
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", &path(""), FakeReply::ok(&local_snapshot));
            core.route("GET", &remote_path(""), FakeReply::ok(&remote_v1));
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(json!({"machines":[
                    {"id": MACHINE, "name": "laptop", "state": "online"},
                    {"id": PEER, "name": "Linux", "state": "online"}
                ]})),
            );
            core.route_fn(
                "GET",
                agent_interface_roster::profiles::runtime_accounts::ACCOUNTS_STREAM_PATH,
                move |_| {
                    if send_sse_srv.swap(false, Ordering::AcqRel) {
                        FakeReply::raw(
                            200,
                            format!(
                                "event: account.changed\ndata: {{\"machine\":\"{PEER}\",\"runtime\":\"claude\",\"revision\":2,\"kind\":\"future_kind\",\"account_id\":\"other\",\"registration_id\":\"other-reg\",\"origin\":\"future_origin\",\"change\":\"future_change\",\"outcome\":\"future_outcome\"}}\n\n"
                            ),
                        )
                    } else {
                        FakeReply::raw(503, "")
                    }
                },
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            accounts.read(cx).snapshot().is_some() && accounts.read(cx).signs_in(PEER, "claude")
        })
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());

    // Opening Add account while viewing the remote machine uses its cached snapshot immediately.
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.choose_machine(PEER.into(), cx);
            pane.add_account(Some("claude".into()), window, cx);
        })
    });
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, _| {
            assert!(d.read && d.supported() && d.can_continue());
        })
    });

    // Wait for opening reads to settle, then deliver a real SSE `account.changed`
    // frame (revision 2) while GET still answers revision 1 so submit stays held
    // until revision 2 lands.
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(PEER).reading);
    let since = harness.core.request_cursor();
    send_sse.store(true, Ordering::Release);
    harness.drive_until_request(since, "GET", &remote_path(""));
    harness.wait_until(|_, cx| dialog.read(cx).held);

    // Submit is held WITHOUT wiping target or runtime.
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, _| {
            assert!(d.held);
            assert!(!d.can_continue());
            assert!(d.blocked().is_none());
            assert_eq!(d.machine(), PEER);
            assert_eq!(d.runtime.as_deref(), Some("claude"));
        });
    });

    // Once GET returns revision 2, the behind-retry clears the hold with the target intact.
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::ok(&remote_v2));
    beat(&mut harness);
    harness.wait_until(|_, cx| !dialog.read(cx).held);
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, _| {
            assert!(d.can_continue());
            assert_eq!(d.machine(), PEER);
            assert_eq!(d.runtime.as_deref(), Some("claude"));
        });
    });
    harness.finish();
}

#[gpui::test]
fn remote_paste_challenge_preserves_code_draft_across_sse_account_change_and_clears_on_expiry(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let send_sse = Arc::new(AtomicBool::new(false));

    let mut local_snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    local_snapshot["machine"] = MACHINE.into();
    let remote_v1 = json!({
        "schema_version": 1, "machine": PEER, "revision": 1, "config_revision": 1,
        "runtimes": [{"runtime": "claude", "items": [], "capabilities": {
            "sign_in": true, "remote_sign_in": true
        }}]
    });
    let mut waiting = sign_in(
        "sse-paste",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    waiting["runtime"] = "claude".into();
    waiting["machine"] = PEER.into();
    waiting["code_format"] = "code_with_state".into();

    let send_sse_srv = Arc::clone(&send_sse);
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", &path(""), FakeReply::ok(&local_snapshot));
            core.route("GET", &remote_path(""), FakeReply::ok(&remote_v1));
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(json!({"machines":[
                    {"id": MACHINE, "name": "laptop", "state": "online"},
                    {"id": PEER, "name": "Linux", "state": "online"}
                ]})),
            );
            core.route(
                "POST",
                &remote_path("/sign-ins"),
                FakeReply::json(201, &waiting),
            );
            core.route(
                "GET",
                &remote_path("/sign-ins/sse-paste"),
                FakeReply::ok(&waiting),
            );
            core.route_fn(
                "GET",
                agent_interface_roster::profiles::runtime_accounts::ACCOUNTS_STREAM_PATH,
                move |_| {
                    if send_sse_srv.swap(false, Ordering::AcqRel) {
                        FakeReply::raw(
                            200,
                            format!(
                                "event: account.changed\ndata: {{\"machine\":\"{PEER}\",\"runtime\":\"claude\",\"revision\":2,\"kind\":\"future_kind\",\"account_id\":\"other\",\"registration_id\":\"other-reg\",\"origin\":\"future_origin\",\"change\":\"future_change\",\"outcome\":\"future_outcome\"}}\n\n"
                            ),
                        )
                    } else {
                        FakeReply::raw(503, "")
                    }
                },
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            accounts.read(cx).snapshot().is_some() && accounts.read(cx).signs_in(PEER, "claude")
        })
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());

    harness.update(|_, window, cx| {
        window.activate_window();
        accounts.update(cx, |pane, cx| {
            pane.choose_machine(PEER.into(), cx);
            pane.add_account(Some("claude".into()), window, cx);
        })
    });
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());

    // Open the typed code field with a synthetic draft.
    harness.update(|_, window, cx| {
        dialog.update(cx, |d, cx| {
            d.type_code(window, cx);
            let (field, _) = d.typing.as_ref().expect("typing field open");
            field.update(cx, |f, cx| f.set_value("draft-code#state", cx));
        })
    });

    // Deliver SSE `account.changed` (revision 2) while GET /api/runtime-accounts
    // lags on revision 1, AND drive a matching waiting status poll on the 1s tick.
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(PEER).reading);
    let since = harness.core.request_cursor();
    send_sse.store(true, Ordering::Release);
    harness.drive_until_request(since, "GET", &remote_path(""));
    harness.wait_until(|_, cx| accounts.read(cx).held_of(PEER).wanted == 2);
    let poll_since = harness.core.request_cursor();
    beat(&mut harness);
    harness.drive_until_request(poll_since, "GET", &remote_path("/sign-ins/sse-paste"));
    harness.wait_until(|_, cx| !dialog.read(cx).reading);

    // Active challenge input, open dialog, and typed code draft must survive
    // SSE account.changed for another account/agent with unknown open-text values.
    harness.read(|_, cx| {
        assert!(accounts.read(cx).sign_in.is_some());
        let d = dialog.read(cx);
        assert_eq!(d.action().map(|a| a.state), Some(SignInState::Waiting));
        assert!(d.wants_code());
        let (field, _) = d.typing.as_ref().expect("code draft must not be cleared");
        assert_eq!(field.read(cx).value(), "draft-code#state");
    });

    // Normal expiry still clears the inactive code field on the next tick.
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            if let super::Stage::Running(action) = &mut d.stage {
                action.expires_at = Some("2000-01-01T00:00:00Z".into());
            }
            cx.notify();
        })
    });
    beat(&mut harness);
    harness.read(|_, cx| {
        let d = dialog.read(cx);
        assert!(!d.wants_code());
        assert!(
            d.typing.is_none(),
            "expired challenge must clear code field"
        );
    });
    harness.finish();
}

#[gpui::test]
fn remote_users_stage_guards_stale_apply_without_stranding_pinning(cx: &mut gpui::TestAppContext) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let send_sse = Arc::new(AtomicBool::new(false));

    let mut local_snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    local_snapshot["machine"] = MACHINE.into();
    let remote_v1 = json!({
        "schema_version": 1, "machine": PEER, "revision": 1, "config_revision": 1,
        "runtimes": [{
            "runtime": "claude",
            "default_account_id": "old",
            "capabilities": {"sign_in": true, "remote_sign_in": true, "pin": true},
            "items": [{"id": "old", "runtime": "claude", "label": "Old", "is_default": true}]
        }]
    });
    let remote_v2 = json!({
        "schema_version": 1, "machine": PEER, "revision": 2, "config_revision": 2,
        "runtimes": [{
            "runtime": "claude",
            "default_account_id": "old",
            "capabilities": {"sign_in": true, "remote_sign_in": true, "pin": true},
            "items": [
                {"id": "old", "runtime": "claude", "label": "Old", "is_default": true},
                {"id": "new", "runtime": "claude", "label": "New", "is_default": false}
            ]
        }]
    });
    let mut signed_in = sign_in("u1", "signed_in", "none", None);
    signed_in["runtime"] = "claude".into();
    signed_in["machine"] = PEER.into();
    signed_in["account_id"] = "new".into();

    let send_sse_srv = Arc::clone(&send_sse);
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", &path(""), FakeReply::ok(&local_snapshot));
            core.route("GET", &remote_path(""), FakeReply::ok(&remote_v1));
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(json!({"machines":[
                    {"id": MACHINE, "name": "laptop", "state": "online"},
                    {"id": PEER, "name": "Linux", "state": "online"}
                ]})),
            );
            core.route(
                "POST",
                &remote_path("/sign-ins"),
                FakeReply::json(201, &signed_in),
            );
            core.route_fn(
                "GET",
                agent_interface_roster::profiles::runtime_accounts::ACCOUNTS_STREAM_PATH,
                move |_| {
                    if send_sse_srv.swap(false, Ordering::AcqRel) {
                        FakeReply::raw(
                            200,
                            format!(
                                "event: account.changed\ndata: {{\"machine\":\"{PEER}\",\"revision\":3,\"kind\":\"updated\"}}\n\n"
                            ),
                        )
                    } else {
                        FakeReply::raw(503, "")
                    }
                },
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            accounts.read(cx).snapshot().is_some() && accounts.read(cx).signs_in(PEER, "claude")
        })
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());

    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.choose_machine(PEER.into(), cx);
            pane.add_account(Some("claude".into()), window, cx);
        })
    });
    let login = dialog(&harness, &accounts);
    // Return revision 2 once signed in so Stage::Users verifies `new`.
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::ok(&remote_v2));
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| {
        matches!(&login.read(cx).stage, super::Stage::Users(users)
            if users.account == "new" && users.seen.is_some())
    });

    // 1) Delayed GET race: SSE raised `wanted` to 3 (so `PEER` is not writable),
    // while `dialog.held` is still false because `Dialog::hold` is Choose-only.
    // Clicking Make default must NOT queue pinning or send POST/PUT, and must
    // keep the dialog open with a visible retry message.
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::raw(503, ""));
    let apply_since = harness.core.request_cursor();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, _| {
            pane.held.entry(PEER.into()).or_default().wanted = 3;
        });
        login.update(cx, |d, cx| {
            assert!(!d.held, "Stage::Users is not held by Choose-only hold()");
            d.set_use(super::Use::Default, cx);
            d.done(cx);
        })
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(
            pane.sign_in.is_some(),
            "dialog stays open for retry or close"
        );
        assert!(pane.pinning.is_none(), "pane.pinning must not be stranded");
        let note = login
            .read(cx)
            .note
            .as_deref()
            .expect("visible retry message in dialog");
        assert!(note.contains("Try again"));
    });
    assert!(
        !harness.core.requests()[apply_since..]
            .iter()
            .any(|r| r.method == "POST" || r.method == "PUT"),
        "stale Apply must not send POST/PUT"
    );

    // 2) Real SSE `account.changed` (revision 3) whose GET fails with 503 also
    // leaves `pane.pinning` clear, and closing unblocks Add account on another machine.
    let sse_since = harness.core.request_cursor();
    send_sse.store(true, Ordering::Release);
    harness.drive_until_request(sse_since, "GET", &remote_path(""));
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(PEER).reading);
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.choose_machine(MACHINE.into(), cx);
            pane.add_account(None, window, cx);
        })
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.pinning.is_none());
        let reopened = pane
            .sign_in
            .as_ref()
            .expect("Add account must open on local machine after closing")
            .0
            .read(cx);
        assert_eq!(reopened.machine(), MACHINE);
    });
    harness.finish();
}

#[gpui::test]
fn remote_503_runtime_unsupported_returns_to_choose_and_paste_503_keeps_following(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    let collection = remote_path("/sign-ins");
    harness.core.route(
        "POST",
        &collection,
        FakeReply::json(
            503,
            json!({"detail": {
                "code": "unavailable",
                "reason": "runtime_unsupported",
                "message": "Managed sign-in is unavailable for this CLI."
            }}),
        ),
    );
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.drive_until_request(since, "POST", &collection);
    harness.wait_until(|_, cx| !dialog.read(cx).busy);
    harness.read(|_, cx| {
        let d = dialog.read(cx);
        assert_eq!(d.stage, super::Stage::Choose);
        assert_eq!(
            d.note.as_deref(),
            Some("Managed sign-in is unavailable for this CLI.")
        );
    });
    // Only POST + capability re-read; no GET /sign-ins guesswork.
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|r| r.method == "GET" && r.path == collection)
    );

    // On an active remote dialog, a 503 unavailable on /code keeps following it.
    let mut action = sign_in(
        "active",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    action["runtime"] = "claude".into();
    action["machine"] = PEER.into();
    action["code_format"] = "code_with_state".into();
    let code = remote_path("/sign-ins/active/code");
    let status = remote_path("/sign-ins/active");
    harness.core.route(
        "POST",
        &code,
        FakeReply::json(
            503,
            json!({"detail": {
                "code": "unavailable",
                "reason": "runtime_unsupported",
                "message": "Unavailable"
            }}),
        ),
    );
    harness.core.route("GET", &status, FakeReply::ok(&action));
    harness.wait_until(|_, cx| dialog.read(cx).supported());
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            d.take(serde_json::from_value(action).unwrap(), cx);
            d.send_code("example#state".into(), cx);
        })
    });
    harness.wait_until(|_, cx| !dialog.read(cx).busy);
    harness.read(|_, cx| {
        let d = dialog.read(cx);
        assert!(d.unanswered && !d.wants_code());
        assert_eq!(d.action().unwrap().id, "active");
    });
    beat(&mut harness);
    harness.drive_until_request(since, "GET", &status);
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());
    harness.finish();
}

#[gpui::test]
fn ambiguous_5xx_with_message_stays_uncertain_on_start_and_code_while_keeping_message(
    cx: &mut gpui::TestAppContext,
) {
    // Message-only 503 and structured 500 `internal` must BOTH be treated as
    // uncertain on start (never returning to Choose / allowing duplicate POST).
    for (status, body, expected_msg) in [
        (
            503,
            json!({"detail": {"message": "Proxy temporarily overloaded."}}),
            "Proxy temporarily overloaded.",
        ),
        (
            500,
            json!({"detail": {"code": "internal", "message": "Database write timed out."}}),
            "Database write timed out.",
        ),
    ] {
        let (mut harness, dialog) = remote_dialog("claude", cx);
        let collection = remote_path("/sign-ins");
        harness
            .core
            .route("POST", &collection, FakeReply::json(status, &body));
        harness
            .core
            .route("GET", &collection, FakeReply::ok(json!({"items": []})));
        let since = harness.core.request_cursor();
        harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
        harness.drive_until_request(since, "GET", &remote_path(""));
        harness.wait_until(|_, cx| !dialog.read(cx).busy);
        harness.read(|_, cx| {
            let d = dialog.read(cx);
            assert!(d.unsure, "HTTP {status} must keep start uncertain");
            assert_eq!(d.stage, super::Stage::Starting);
            assert_eq!(d.note.as_deref(), Some(expected_msg));
        });
        harness.finish();
    }

    // On `/code`, both message-only 503 and structured 500 `internal` must set
    // `unanswered` (preventing duplicate submission before GET) while keeping Core's message.
    for (status, body, expected_msg) in [
        (
            503,
            json!({"detail": {"message": "Peer busy submitting code."}}),
            "Peer busy submitting code.",
        ),
        (
            500,
            json!({"detail": {"code": "internal", "message": "Token exchange interrupted."}}),
            "Token exchange interrupted.",
        ),
    ] {
        let (mut harness, dialog) = remote_dialog("claude", cx);
        let mut action = sign_in(
            "ambig",
            "waiting",
            "paste_into_app",
            Some("https://example.org/login"),
        );
        action["runtime"] = "claude".into();
        action["machine"] = PEER.into();
        action["code_format"] = "code_with_state".into();
        let code = remote_path("/sign-ins/ambig/code");
        let status_path = remote_path("/sign-ins/ambig");
        harness
            .core
            .route("POST", &code, FakeReply::json(status, &body));
        harness
            .core
            .route("GET", &status_path, FakeReply::ok(&action));
        let since = harness.core.request_cursor();
        harness.update(|_, _, cx| {
            dialog.update(cx, |d, cx| {
                d.take(serde_json::from_value(action).unwrap(), cx);
                d.send_code("example#state".into(), cx);
            })
        });
        harness.wait_until(|_, cx| !dialog.read(cx).busy);
        harness.read(|_, cx| {
            let d = dialog.read(cx);
            assert!(
                d.unanswered && !d.wants_code(),
                "HTTP {status} on /code must hold resubmission until GET"
            );
            assert_eq!(d.note.as_deref(), Some(expected_msg));
        });
        beat(&mut harness);
        harness.drive_until_request(since, "GET", &status_path);
        harness.wait_until(|_, cx| dialog.read(cx).wants_code());
        harness.finish();
    }
}

#[gpui::test]
fn uncertain_start_replies_keep_the_start_uncertain(cx: &mut gpui::TestAppContext) {
    for reply in [
        FakeReply::raw(502, ""),
        FakeReply::refused(503, "unavailable", "No reply"),
        FakeReply::json(
            422,
            json!({"detail":{
                "status": 503, "code": "unavailable", "reason": "runtime_unsupported", "message": "No reply"
            }}),
        ),
    ] {
        check_uncertain_start(cx, reply);
    }
}

fn check_uncertain_start(cx: &mut gpui::TestAppContext, reply: FakeReply) {
    let (mut harness, dialog) = remote_dialog("opencode", cx);
    let collection = remote_path("/sign-ins");
    harness.core.route("POST", &collection, reply);
    harness.core.route(
        "GET",
        &collection,
        FakeReply::ok(json!({"items":[
            {"id":"other", "state":"waiting", "runtime":"opencode"}
        ]})),
    );
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.drive_until_request(since, "GET", &collection);
    harness.drive_until_request(since, "GET", &remote_path(""));
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            assert!(d.unsure && d.action().is_none());
            d.continue_in_browser(cx);
        })
    });
    beat(&mut harness);
    let requests = harness.core.requests();
    let methods: Vec<_> = requests[since..]
        .iter()
        .filter(|r| r.path.contains("/sign-ins"))
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        methods,
        [("POST", collection.as_str()), ("GET", collection.as_str())]
    );
    harness.finish();
}

#[gpui::test]
fn switching_profiles_parks_remote_claude_and_restores_only_its_account(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::{
        quick::Quick,
        scenarios::{TwoProfileBrowser, wait_for_request, wait_until},
        tests::FakeCore,
    };

    // Both profiles advertise the same machine ID. Only A has a challenge.
    let mut snapshot = json!({
        "schema_version": 1, "machine": PEER, "revision": 1, "config_revision": 1,
        "runtimes": [{"runtime": "claude", "default_account_id": "old",
            "capabilities": {"sign_in": true, "remote_sign_in": true},
            "items": [{"runtime":"claude","id":"old","label":"Prior","is_default":true}]}]
    });
    let setup = |core: &FakeCore| {
        core.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines":[{"id":PEER,"name":"Linux","state":"online"}]})),
        );
        core.route("GET", &remote_path(""), FakeReply::ok(&snapshot));
    };
    let mut app = TwoProfileBrowser::start_without_tmux("usage-a", "usage-b", setup, setup, cx);
    let window = app.window;
    let (ws_a, ws_b) = (app.workspace_a.clone(), app.workspace_b.clone());
    let usage = |app: &mut TwoProfileBrowser| {
        window
            .update(&mut app.vcx, |browser, window, cx| {
                browser.open_quick(Quick::Usage, window, cx);
                browser
                    .quick
                    .shown()
                    .unwrap()
                    .read(cx)
                    .accounts
                    .clone()
                    .unwrap()
            })
            .unwrap()
    };
    app.select_workspace(&ws_a);
    let a = usage(&mut app);
    wait_until(&mut app.vcx, window, |_, cx| {
        a.read(cx).signs_in(PEER, "claude")
    });
    let mut action = sign_in(
        "a1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    action["runtime"] = "claude".into();
    action["machine"] = PEER.into();
    action["code_format"] = "code_with_state".into();
    app.core_a.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    app.core_a
        .route("GET", &remote_path("/sign-ins/a1"), FakeReply::ok(&action));
    let login = window
        .update(&mut app.vcx, |_, window, cx| {
            a.update(cx, |pane, cx| {
                pane.choose_machine(PEER.into(), cx);
                pane.add_account(Some("claude".into()), window, cx);
                pane.sign_in.as_ref().unwrap().0.clone()
            })
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| login.read(cx).supported());
    window
        .update(&mut app.vcx, |_, _, cx| {
            login.update(cx, |d, cx| d.continue_in_browser(cx))
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| login.read(cx).wants_code());

    // Leave a filled but unsubmitted field in A. Enter in B must not reach it.
    window
        .update(&mut app.vcx, |_, window, cx| {
            login.update(cx, |d, cx| {
                d.type_code(window, cx);
                d.typing
                    .as_ref()
                    .unwrap()
                    .0
                    .update(cx, |field, cx| field.set_value("example#state", cx));
            });
        })
        .unwrap();
    app.vcx.refresh().unwrap();
    app.select_workspace(&ws_b);
    let b = usage(&mut app);
    wait_until(&mut app.vcx, window, |_, cx| {
        b.read(cx).signs_in(PEER, "claude")
    });
    window
        .read_with(&app.vcx, |_, cx| {
            assert!(!a.read(cx).visible.get());
            assert!(b.read(cx).sign_in.is_none());
            assert_eq!(
                b.read(cx).connection.identity().profile_id,
                app.core_b.profile_id()
            );
        })
        .unwrap();
    assert!(app.vcx.debug_bounds("sign-in-target").is_none());
    app.vcx.simulate_keystrokes("enter");
    app.vcx.executor().advance_clock(Duration::from_secs(1));
    app.vcx.run_until_parked();
    assert!(
        !app.core_a
            .requests()
            .iter()
            .any(|r| r.path.contains("/code?"))
    );

    app.select_workspace(&ws_a);
    let restored = usage(&mut app);
    wait_until(&mut app.vcx, window, |_, cx| {
        let pane = restored.read(cx);
        pane.visible.get()
            && pane
                .sign_in
                .as_ref()
                .is_some_and(|(d, _)| d.entity_id() == login.entity_id())
            && login.read(cx).wants_code()
            && !login.read(cx).reading
    });
    let code_path = remote_path("/sign-ins/a1/code");
    action["state"] = "code_received".into();
    app.core_a
        .route("POST", &code_path, FakeReply::json(202, &action));
    window
        .update(&mut app.vcx, |_, _, cx| {
            login.update(cx, |d, cx| {
                let code = d.typing.as_ref().unwrap().0.read(cx).value().to_owned();
                d.send_code(code, cx);
            });
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| {
        login
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::CodeReceived)
    });
    action["state"] = "signed_in".into();
    action["account_id"] = "new".into();
    snapshot["revision"] = 2.into();
    snapshot["config_revision"] = 2.into();
    snapshot["runtimes"][0]["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"runtime":"claude","id":"new","label":"Returned account"}));
    app.core_a
        .route("GET", &remote_path(""), FakeReply::ok(snapshot));
    app.core_a
        .route("GET", &remote_path("/sign-ins/a1"), FakeReply::ok(action));
    let since = app.core_a.request_cursor();
    app.vcx.executor().advance_clock(Duration::from_secs(1));
    wait_for_request(&app.core_a, &mut app.vcx, since, "GET", &remote_path(""));
    wait_until(&mut app.vcx, window, |_, cx| {
        matches!(&login.read(cx).stage, super::Stage::Users(users)
            if users.account == "new" && users.seen.is_some())
    });
    assert!(app.vcx.debug_bounds("sign-in-users-default").is_some());
    let default_path = remote_path("/new/make-default");
    app.core_a.route(
        "POST",
        &default_path,
        FakeReply::ok(json!({"revision":2,"config_revision":2})),
    );
    window
        .update(&mut app.vcx, |_, _, cx| {
            login.update(cx, |d, cx| {
                assert_eq!(d.machine(), PEER);
                d.set_use(super::Use::Default, cx);
                d.done(cx);
            });
        })
        .unwrap();
    wait_for_request(&app.core_a, &mut app.vcx, since, "POST", &default_path);
    wait_until(&mut app.vcx, window, |_, cx| {
        let pane = restored.read(cx);
        pane.sign_in.is_none() && pane.pinning.is_none() && pane.selected_id() == Some("new")
    });
    assert!(app.vcx.debug_bounds("account-row-new").is_some());
    assert!(
        !app.core_b
            .requests()
            .iter()
            .any(|r| r.path.contains("/sign-ins") || r.path.contains("make-default"))
    );
    let calls = app.core_a.requests();
    assert_eq!(calls.iter().filter(|r| r.path == code_path).count(), 1);
    assert!(
        calls
            .iter()
            .filter(|r| r.path.contains("/sign-ins") || r.path.contains("make-default"))
            .all(|r| r.path.ends_with("?machine=linux"))
    );
    drop((a, b, restored, login));
    app.close();
}

/// Sign in again to "acc-1", the signed-out Claude account on the peer, up
/// to Core's waiting reply, which is returned with the dialog.
fn remote_renewal(
    cx: &mut gpui::TestAppContext,
) -> (
    BoundViewHarness,
    Entity<super::super::Pane>,
    Entity<super::Dialog>,
    Value,
) {
    let (mut harness, accounts) = open(cx);
    let snapshot = json!({
        "schema_version": 1, "machine": PEER, "revision": 1, "config_revision": 1,
        "runtimes": [{
            "runtime": "claude",
            "default_account_id": "acc-1",
            "items": [{
                "id": "acc-1",
                "runtime": "claude",
                "label": "Remote Claude",
                "is_default": true,
                "quota": {"state": "signed_out"}
            }],
            "capabilities": {
                "sign_in": true,
                "remote_sign_in": true,
                "renew": {"supported": true, "reason": null}
            }
        }]
    });
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::ok(&snapshot));
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({"machines": [
            {"id": MACHINE, "name": "laptop", "state": "online"},
            {"id": PEER, "name": "Linux", "state": "online"}
        ]})),
    );
    harness.wait_until(|_, cx| !accounts.read(cx).machines.reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.choose_machine(PEER.into(), cx)));
    harness.wait_until(|_, cx| {
        accounts.read(cx).machine() == PEER
            && accounts
                .read(cx)
                .snapshot()
                .is_some_and(|s| s.machine == PEER)
    });
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.select("acc-1".into(), cx)));
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("account-callout-sign-in")
            .is_some(),
        "remote signed-out account with renew capability shows Sign in again"
    );

    let mut waiting = sign_in(
        "ren-1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/renew"),
    );
    waiting["runtime"] = "claude".into();
    waiting["machine"] = PEER.into();
    waiting["account_id"] = "acc-1".into();
    waiting["code_format"] = "code_with_state".into();
    harness.core.route(
        "POST",
        &remote_path("/acc-1/renew"),
        FakeReply::json(201, &waiting),
    );
    harness.core.route(
        "GET",
        &remote_path("/acc-1/renew/ren-1"),
        FakeReply::ok(&waiting),
    );

    let account = harness.read(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .unwrap()
            .account("acc-1")
            .unwrap()
            .clone()
    });
    let since = harness.core.request_cursor();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.sign_in_again(&account, window, cx))
    });
    // The route names the account: the body says nothing more.
    let posted = harness.drive_until_request(since, "POST", &remote_path("/acc-1/renew"));
    assert_eq!(posted.json(), json!({}));
    let login = dialog(&harness, &accounts);
    harness.wait_until(|_, cx| login.read(cx).wants_code());
    (harness, accounts, login, waiting)
}

#[gpui::test]
fn remote_renewal_succeeds_and_keeps_target_account_id(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts, login, waiting) = remote_renewal(cx);
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert_eq!(d.page(), Some("https://example.org/renew"));
        assert!(!d.unsure && !d.unreachable);
        // Another account's renewal payload must never be accepted.
        let mut wrong_account = waiting.clone();
        wrong_account["account_id"] = "acc-other".into();
        assert!(!d.matches_target(&serde_json::from_value(wrong_account).unwrap()));
    });

    // Terminal SignedIn with omitted expires_at stays open to confirm renewal,
    // without Stage::Users or claiming running agents already use it.
    let signed_in = json!({
        "id": "ren-1",
        "runtime": "claude",
        "machine": PEER,
        "account_id": "acc-1",
        "state": "signed_in",
        "outcome": "renewed",
        "next_action": "none",
        "url": null,
        "user_code": null,
        "expires_at": null,
        "error": null
    });
    harness.core.route(
        "POST",
        &remote_path("/sign-ins/ren-1/code"),
        FakeReply::ok(&signed_in),
    );
    harness.core.route(
        "GET",
        &remote_path("/acc-1/renew/ren-1"),
        FakeReply::ok(&signed_in),
    );
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.send_code("code-123#state".into(), cx)));
    harness.wait_until(|_, cx| {
        login
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::SignedIn)
    });
    harness.read(|_, cx| {
        assert!(accounts.read(cx).sign_in.is_some());
        let d = login.read(cx);
        assert!(matches!(d.stage, super::Stage::Running(_)));
        assert_eq!(
            d.signed_in_lines(d.action().unwrap(), "Claude Code"),
            ["Login renewed for Remote Claude."]
        );
    });
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|r| r.method == "DELETE")
    );
    harness.finish();
}

#[gpui::test]
fn a_remote_renewal_with_another_login_keeps_prior_account_and_moves_no_agents(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts, login, _) = remote_renewal(cx);
    let moved = json!({
        "id": "ren-1",
        "runtime": "claude",
        "machine": PEER,
        "surface": "usage",
        "account_id": "acc-2",
        "state": "signed_in",
        "next_action": "none",
        "url": null,
        "user_code": null,
        "expires_at": null,
        "outcome": "different_identity",
        "previous_account_id": "acc-1",
        "error": null
    });
    // Another account is taken only as the one Core moved this login to.
    harness.read(|_, cx| {
        let d = login.read(cx);
        let taken =
            |answer: &Value| d.matches_target(&serde_json::from_value(answer.clone()).unwrap());
        assert!(taken(&moved));
        let mut for_another = moved.clone();
        for_another["previous_account_id"] = "acc-other".into();
        assert!(!taken(&for_another));
        let mut unsaid = moved.clone();
        unsaid["previous_account_id"] = Value::Null;
        assert!(!taken(&unsaid));
        let mut renewed = moved.clone();
        renewed["outcome"] = "renewed".into();
        assert!(!taken(&renewed));
        // Moved is never the account asked for, whatever else it says.
        for previous in [json!("acc-1"), json!("acc-other"), Value::Null] {
            let mut unmoved = moved.clone();
            unmoved["account_id"] = "acc-1".into();
            unmoved["previous_account_id"] = previous;
            assert!(!taken(&unmoved));
        }
        for nowhere in [json!(""), json!(" "), Value::Null] {
            let mut blank = moved.clone();
            blank["account_id"] = nowhere;
            assert!(!taken(&blank));
        }
        // Ended, so nothing but its state refuses it.
        let mut failed = moved.clone();
        failed["state"] = "failed".into();
        assert!(!taken(&failed));
    });

    harness.core.route(
        "POST",
        &remote_path("/sign-ins/ren-1/code"),
        FakeReply::ok(&moved),
    );
    // Still read under the account asked for, not the one it went to.
    harness.core.route(
        "GET",
        &remote_path("/acc-1/renew/ren-1"),
        FakeReply::ok(&moved),
    );
    let refreshed = json!({
        "schema_version": 1, "machine": PEER, "revision": 2, "config_revision": 2,
        "runtimes": [{
            "runtime": "claude",
            "default_account_id": "acc-1",
            "items": [
                {"id": "acc-1", "runtime": "claude", "label": "Remote Claude", "is_default": true},
                {"id": "acc-2", "runtime": "claude", "label": "Other Claude", "is_default": false}
            ],
            "capabilities": {
                "sign_in": true,
                "remote_sign_in": true,
                "renew": {"supported": true, "reason": null}
            }
        }]
    });
    harness
        .core
        .route("GET", &remote_path(""), FakeReply::ok(refreshed));
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.send_code("code-123#state".into(), cx)));
    harness.wait_until(|_, cx| {
        login
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::SignedIn)
            && login.read(cx).name == "Other Claude"
    });
    // No Who uses it picker, no implicit move; stays on result until Close.
    harness.draw();
    harness.read(|_, cx| {
        assert!(accounts.read(cx).sign_in.is_some());
        let d = login.read(cx);
        assert!(matches!(d.stage, super::Stage::Running(_)));
        assert_eq!(
            d.signed_in_lines(d.action().unwrap(), "Claude Code"),
            ["Signed in to Other Claude. Remote Claude is unchanged. No agents moved."]
        );
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|r| r.path.contains("make-default") || r.path.contains("/bindings/"))
    );
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

#[gpui::test]
fn a_new_remote_sign_in_never_takes_a_moved_answer(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    let mut waiting = sign_in(
        "new-1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    waiting["runtime"] = "claude".into();
    waiting["machine"] = PEER.into();
    waiting["code_format"] = "code_with_state".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &waiting),
    );
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/new-1"),
        FakeReply::ok(&waiting),
    );
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());

    let mut added = waiting.clone();
    added["state"] = "signed_in".into();
    added["next_action"] = "none".into();
    added["url"] = Value::Null;
    added["account_id"] = "acc-new".into();
    added["outcome"] = "added".into();
    harness.read(|_, cx| {
        let d = dialog.read(cx);
        let taken =
            |answer: &Value| d.matches_target(&serde_json::from_value(answer.clone()).unwrap());
        assert!(taken(&added));
        // Nothing was asked for, so nothing can have moved from it.
        for previous in [json!("acc-1"), json!("acc-new"), Value::Null] {
            let mut moved = added.clone();
            moved["outcome"] = "different_identity".into();
            moved["previous_account_id"] = previous;
            assert!(!taken(&moved));
        }
    });

    harness.core.route(
        "POST",
        &remote_path("/sign-ins/new-1/code"),
        FakeReply::ok(&added),
    );
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/new-1"),
        FakeReply::ok(&added),
    );
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.send_code("code-123#state".into(), cx)));
    harness.wait_until(|_, cx| matches!(dialog.read(cx).stage, super::Stage::Users(_)));
    harness.finish();
}

/// What Core says of the account `agent` runs on, on the machine shown.
fn agent_account(agent: &str, account: Option<&str>, others: &[&str]) -> Value {
    json!({
        "registration_id": "r1",
        "agent": agent,
        "machine": MACHINE,
        "runtime": "codex",
        "account_id": account,
        "shared_slot": !others.is_empty(),
        "other_agents": others,
        "running_agents": []
    })
}

fn sign_in_from_pane(
    harness: &mut BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
    agent: &str,
) -> Entity<super::Dialog> {
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.sign_in_agent(agent, MACHINE, "codex", window, cx)
        })
    });
    dialog(harness, accounts)
}

#[gpui::test]
fn a_pane_sign_in_says_who_shares_the_login_and_follows_cores_own_sign_in(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let mut shared = agent_account("guide", Some("a"), &["reviewer"]);
    shared["running_agents"] = json!(["guide", "writer"]);
    harness
        .core
        .route("GET", "/api/agents/guide/account", FakeReply::ok(shared));
    let mut started = sign_in("s7", "waiting", "none", None);
    started["account_id"] = "a".into();
    started["registration_id"] = "r1".into();
    started["other_agents"] = json!(["reviewer"]);
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(201, started.clone()),
    );
    let mut renewed = started;
    renewed["state"] = "signed_in".into();
    renewed["outcome"] = "renewed".into();
    harness
        .core
        .route("GET", &path("/sign-ins/s7"), FakeReply::ok(renewed));
    let since = harness.core.requests().len();
    let login = sign_in_from_pane(&mut harness, &accounts, "guide");
    // Another agent shares the login: nothing starts until the owner goes on.
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::Stage::Shared(_)));
    harness.read(|_, cx| assert_eq!(login.read(cx).name, "Personal"));
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "POST")
    );
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| login.read(cx).action().is_some());
    beat(&mut harness);
    harness.wait_until(|_, cx| {
        login
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::SignedIn)
    });
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert!(matches!(d.stage, super::Stage::Running(_)));
        assert_eq!(
            d.signed_in_lines(d.action().unwrap(), "Codex"),
            ["Login renewed for Personal."]
        );
    });
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    let requests = &harness.core.requests()[since..];
    let asked = requests
        .iter()
        .find(|request| request.method == "POST")
        .expect("the agent's sign-in is asked for");
    assert_eq!(asked.path, "/api/agents/guide/sign-in");
    assert_eq!(
        serde_json::from_slice::<Value>(&asked.body).unwrap(),
        json!({})
    );
    // Followed as any sign-in on its machine, never under the renew route.
    assert!(
        requests
            .iter()
            .any(|request| request.path == path("/sign-ins/s7"))
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path.contains("/renew"))
    );
    harness.finish();
}

#[gpui::test]
fn a_pane_sign_in_points_to_the_pin_core_refuses_and_a_first_account_asks_nothing_more(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "pin_unavailable",
                "message": "This agent is pinned to an account that is not on its machine."
            }}),
        ),
    );
    let since = harness.core.requests().len();
    let refused = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| refused.read(cx).note.is_some());
    harness.read(|_, cx| {
        assert_eq!(
            refused.read(cx).note.as_deref(),
            Some(
                "This agent is pinned to an account that is not on its machine. Change its pin \
                 in Usage › Agents."
            )
        )
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "POST")
    );
    harness.update(|_, _, cx| refused.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // The CLI's first account there: nobody shares it, so it starts at
    // once, and Core makes it the default, so Who uses it is not asked.
    harness.core.route(
        "GET",
        "/api/agents/builder/account",
        FakeReply::ok(agent_account("builder", None, &[])),
    );
    let mut started = sign_in("s8", "waiting", "none", None);
    started["registration_id"] = "r1".into();
    harness.core.route(
        "POST",
        "/api/agents/builder/sign-in",
        FakeReply::json(201, started.clone()),
    );
    let mut added = started;
    added["state"] = "signed_in".into();
    added["outcome"] = "added".into();
    added["account_id"] = "c".into();
    harness
        .core
        .route("GET", &path("/sign-ins/s8"), FakeReply::ok(added));
    harness
        .core
        .route("GET", &path(""), FakeReply::ok(with_new_account(true)));
    let first = sign_in_from_pane(&mut harness, &accounts, "builder");
    harness.wait_until(|_, cx| first.read(cx).action().is_some());
    harness.read(|_, cx| assert_eq!(first.read(cx).name, "The new Codex account"));
    beat(&mut harness);
    harness.wait_until(|_, cx| {
        first
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::SignedIn)
            && first.read(cx).name == "Codex"
    });
    harness.read(|_, cx| {
        let d = first.read(cx);
        assert!(matches!(d.stage, super::Stage::Running(_)));
        let on = words::on_machine(&d.place.name, d.place.local);
        assert_eq!(
            d.signed_in_lines(d.action().unwrap(), "Codex"),
            [format!(
                "Signed in to Codex. It\u{2019}s the default for Codex on {on}."
            )]
        );
    });
    harness.update(|_, _, cx| first.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

fn posts(harness: &BoundViewHarness, since: usize) -> usize {
    harness.core.requests()[since..]
        .iter()
        .filter(|request| request.method == "POST")
        .count()
}

#[gpui::test]
fn a_stopped_members_new_inherited_account_needs_confirmation(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let path = "/api/agents/guide/account";
    // For a stopped member we assume Core's account_id follows next_account_id.
    // A running member keeps the login it started on.
    let stopped = |id: &str| {
        let mut account = agent_account("guide", Some(id), &["editor"]);
        account["binding"] = json!("stopped");
        account["pinned_account_id"] = Value::Null;
        account["next_account_id"] = json!(id);
        account["next_account_source"] = json!("swarm_initiator");
        account["next_account_from"] = json!({"registration_id": "r2", "agent": "editor"});
        FakeReply::ok(account)
    };
    harness.core.route("GET", path, stopped("a"));
    let since = harness.core.requests().len();
    let login = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::Stage::Shared(_)));
    harness.read(|_, cx| assert_eq!(login.read(cx).name, "Personal"));

    // Continue reads again. The registration and everyone sharing the login stay the same.
    harness.core.route("GET", path, stopped("b"));
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| !login.read(cx).busy);
    harness.read(|_, cx| {
        let dialog = login.read(cx);
        assert!(matches!(&dialog.stage, super::Stage::Shared(account)
            if account.account_id.as_deref() == Some("b") && account.other_agents == ["editor"]));
        assert_eq!(dialog.name, "Work Max");
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_TARGET_MOVED));
    });
    assert_eq!(posts(&harness, since), 0);
    harness.finish();
}

/// Stopping an agent can move it to the account it is pinned to next, with
/// other agents on it: going on reads again, and starts only what is shown.
#[gpui::test]
fn a_pane_sign_in_starts_only_for_the_account_and_agents_last_shown(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let shared = agent_account("guide", Some("a"), &["reviewer"]);
    harness
        .core
        .route("GET", "/api/agents/guide/account", FakeReply::ok(shared));
    let since = harness.core.requests().len();
    let login = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::Stage::Shared(_)));
    harness.read(|_, cx| assert_eq!(login.read(cx).name, "Personal"));

    // Stopped, it is on its next account, which the editor shares.
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("b"), &["editor"])),
    );
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| !login.read(cx).busy);
    harness.read(|_, cx| {
        let dialog = login.read(cx);
        assert!(matches!(&dialog.stage, super::Stage::Shared(account)
            if account.account_id.as_deref() == Some("b") && account.other_agents == ["editor"]));
        assert_eq!(dialog.name, "Work Max");
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_TARGET_MOVED));
    });
    assert_eq!(posts(&harness, since), 0);

    // Core then answers for yet another set of agents: nothing is shown
    // of that sign-in, it is cancelled, and no other is started.
    let mut started = sign_in("s9", "waiting", "none", None);
    started["account_id"] = "b".into();
    started["registration_id"] = "r1".into();
    started["other_agents"] = json!(["editor", "writer"]);
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(201, started.clone()),
    );
    harness
        .core
        .route("DELETE", &path("/sign-ins/s9"), FakeReply::raw(204, ""));
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| !login.read(cx).busy);
    harness.read(|_, cx| {
        let dialog = login.read(cx);
        assert!(dialog.action().is_none());
        assert_eq!(dialog.stray, Some(super::Stray::Cancelled));
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_SIGN_IN_CANCELLED));
    });
    assert_eq!(posts(&harness, since), 1);
    assert!(
        harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "DELETE" && request.path == path("/sign-ins/s9"))
    );
    harness.finish();
}

/// Core picks the agent's account again when the sign-in starts, so the
/// one it began can be on another machine: it is cancelled there, and a
/// cancel Core doesn't confirm is not called one.
#[gpui::test]
fn a_pane_sign_in_begun_elsewhere_is_cancelled_where_it_began_or_said_to_be_left(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("a"), &[])),
    );
    let mut elsewhere = sign_in("s10", "waiting", "none", None);
    elsewhere["machine"] = PEER.into();
    elsewhere["account_id"] = "a".into();
    elsewhere["registration_id"] = "r1".into();
    elsewhere["other_agents"] = json!([]);
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(201, elsewhere),
    );
    harness.core.route(
        "DELETE",
        &remote_path("/sign-ins/s10"),
        FakeReply::raw(204, ""),
    );
    let since = harness.core.requests().len();
    let moved = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| moved.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = moved.read(cx);
        assert!(dialog.action().is_none());
        assert_eq!(dialog.stray, Some(super::Stray::Cancelled));
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_SIGN_IN_CANCELLED));
    });
    let deleted: Vec<_> = harness.core.requests()[since..]
        .iter()
        .filter(|request| request.method == "DELETE")
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(deleted, [remote_path("/sign-ins/s10")]);
    assert_eq!(posts(&harness, since), 1);
    harness.update(|_, _, cx| moved.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // On the machine confirmed, for other agents, and Core fails the
    // cancel: the sign-in may still run, and the dialog says so.
    let mut shared = sign_in("s11", "waiting", "none", None);
    shared["account_id"] = "a".into();
    shared["registration_id"] = "r1".into();
    shared["other_agents"] = json!(["writer"]);
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(201, shared),
    );
    harness.core.route(
        "DELETE",
        &path("/sign-ins/s11"),
        FakeReply::raw(500, "unavailable"),
    );
    let since = harness.core.requests().len();
    let left = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| left.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = left.read(cx);
        assert!(dialog.action().is_none());
        assert_eq!(dialog.stray, Some(super::Stray::Left));
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_SIGN_IN_LEFT));
    });
    assert!(
        harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "DELETE" && request.path == path("/sign-ins/s11"))
    );
    assert_eq!(posts(&harness, since), 1);
    harness.finish();
}

/// Opened before Usage has read the machine's accounts, the dialog still
/// tells one account from the next, and names the one a start was confirmed
/// for once they are read.
#[gpui::test]
fn a_pane_sign_in_names_the_account_once_its_machine_is_read(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, _| {
            pane.held.entry(MACHINE.to_owned()).or_default().snapshot = None
        })
    });
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("a"), &["editor"])),
    );
    let since = harness.core.requests().len();
    let login = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::Stage::Shared(_)));
    harness.read(|_, cx| assert_eq!(login.read(cx).name, "This agent\u{2019}s Codex account"));

    // The agent moves to its next account, with the same agent on it.
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("b"), &["editor"])),
    );
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| login.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = login.read(cx);
        assert!(matches!(&dialog.stage, super::Stage::Shared(account)
            if account.account_id.as_deref() == Some("b")));
        assert_eq!(dialog.note.as_deref(), Some(words::AGENT_TARGET_MOVED));
        assert_eq!(dialog.name, "This agent\u{2019}s Codex account");
    });

    // Going on from it, Core refuses the start: the account confirmed is
    // still the one shown, and takes its name when the machine is read.
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "pin_unavailable",
                "message": "This agent is pinned to an account that is not on its machine."
            }}),
        ),
    );
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    harness.wait_until(|_, cx| {
        let dialog = login.read(cx);
        dialog.stage == super::Stage::Starting && !dialog.busy && dialog.note.is_some()
    });
    harness.read(|_, cx| assert!(!login.read(cx).name.is_empty()));
    assert_eq!(posts(&harness, since), 1);

    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(MACHINE.to_owned(), cx)));
    harness.wait_until(|_, cx| login.read(cx).name == "Work Max");
    harness.read(|_, cx| assert_eq!(login.read(cx).stage, super::Stage::Starting));
    harness.finish();
}

#[gpui::test]
fn a_pane_sign_in_points_to_the_pin_when_the_start_is_refused_and_a_failed_read_changed_nothing(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("a"), &[])),
    );
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "conflict",
                "reason": "pin_unavailable",
                "message": "This agent is pinned to an account that is not on its machine."
            }}),
        ),
    );
    let refused = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| refused.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = refused.read(cx);
        assert!(!dialog.unsure);
        assert_eq!(
            dialog.note.as_deref(),
            Some(
                "This agent is pinned to an account that is not on its machine. Change its pin \
                 in Usage › Agents."
            )
        )
    });
    harness.update(|_, _, cx| refused.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // A read that fails wrote nothing: it is not said to be a change
    // whose outcome isn't known.
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::raw(500, "unavailable"),
    );
    let since = harness.core.requests().len();
    let unread = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| unread.read(cx).note.is_some());
    harness.read(|_, cx| {
        let dialog = unread.read(cx);
        assert!(!dialog.unsure);
        assert!(
            dialog.note.as_deref().is_some_and(
                |note| note.starts_with("Couldn\u{2019}t read the agent\u{2019}s account")
            ),
            "{:?}",
            dialog.note
        );
    });
    assert_eq!(posts(&harness, since), 0);
    harness.finish();
}

/// Running agents never block a pane sign-in; different-identity pane results
/// show every session outcome, handle missing/conflicting previous_account_id,
/// and never leak labels across runtimes.
#[gpui::test]
fn pane_sign_in_auto_starts_with_running_agents_and_shows_session_outcomes(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    // Snapshot with claude Work (c1) and codex Default (b2c5) so cross-runtime
    // ID collision on b2c5 must never leak codex's "Default" label into claude.
    let multi = json!({
        "schema_version": 1, "machine": MACHINE, "revision": 200, "config_revision": 50,
        "runtimes": [
            {
                "runtime": "claude", "default_account_id": "c1",
                "capabilities": {"managed": true, "sign_in": true, "renew": {"supported": true}},
                "items": [
                    {"id": "c1", "runtime": "claude", "label": "Work", "is_default": true},
                    {"id": "c2", "runtime": "claude", "label": "Personal", "is_default": false}
                ]
            },
            {
                "runtime": "codex", "default_account_id": "b2c5",
                "capabilities": {"managed": true, "sign_in": true, "renew": {"supported": true}},
                "items": [
                    {"id": "b2c5", "runtime": "codex", "label": "Default", "is_default": true}
                ]
            }
        ],
        "agents": [
            {
                "agent": "guide", "registration_id": "reg-1", "runtime": "claude",
                "mode": "sandboxed", "binding": "managed",
                "effective_account_id": "c1", "next_account_id": "c1"
            }
        ]
    });
    harness.core.route("GET", &path(""), FakeReply::ok(&multi));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(MACHINE.into(), cx)));
    harness.wait_until(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .is_some_and(|s| s.revision == 200)
    });

    // Wrong agent name or registration mismatch vs snapshot binding must refuse with no POST.
    for (wrong_agent, wrong_reg) in [("other", "reg-1"), ("guide", "reg-wrong")] {
        harness.core.route(
            "GET",
            "/api/agents/guide/account",
            FakeReply::ok(json!({
                "registration_id": wrong_reg, "agent": wrong_agent, "machine": MACHINE,
                "runtime": "claude", "account_id": "c1", "shared_slot": false,
                "other_agents": [], "running_agents": []
            })),
        );
        let since = harness.core.request_cursor();
        harness.update(|_, window, cx| {
            accounts.update(cx, |pane, cx| {
                pane.sign_in_agent("guide", MACHINE, "claude", window, cx)
            })
        });
        let bad = dialog(&harness, &accounts);
        harness.wait_until(|_, cx| bad.read(cx).note.is_some());
        assert_eq!(posts(&harness, since), 0);
        harness.update(|_, _, cx| bad.update(cx, |d, cx| d.close(cx)));
        harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    }

    // No other_agents, but running_agents is non-empty -> starts immediately.
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(json!({
            "registration_id": "reg-1", "agent": "guide", "machine": MACHINE,
            "runtime": "claude", "account_id": "c1", "shared_slot": false,
            "other_agents": [], "running_agents": ["guide", "writer"]
        })),
    );
    let mut started = sign_in("p1", "waiting", "none", None);
    started["runtime"] = "claude".into();
    started["account_id"] = "c1".into();
    started["registration_id"] = "reg-1".into();
    started["other_agents"] = json!([]);
    harness.core.route(
        "POST",
        "/api/agents/guide/sign-in",
        FakeReply::json(201, &started),
    );
    harness
        .core
        .route("GET", &path("/sign-ins/p1"), FakeReply::ok(&started));
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.sign_in_agent("guide", MACHINE, "claude", window, cx)
        })
    });
    let login = dialog(&harness, &accounts);
    harness.wait_until(|_, cx| login.read(cx).action().is_some());

    // Check every pane different_identity session outcome + cross-runtime isolation.
    let ended =
        |account_id: &str, prev: Option<&str>, session: Option<&str>, reason: Option<&str>| {
            let mut value = started.clone();
            value["state"] = "signed_in".into();
            value["outcome"] = "different_identity".into();
            value["account_id"] = account_id.into();
            value["previous_account_id"] = prev.map_or(Value::Null, Into::into);
            if let Some(session) = session {
                value["session"] = session.into();
            }
            if let Some(reason) = reason {
                value["session_reason"] = reason.into();
            }
            serde_json::from_value::<super::SignIn>(value).unwrap()
        };
    harness.read(|_, cx| {
        let d = login.read(cx);
        // Another agent's registration_id is rejected on pane sign-ins.
        let mut wrong_reg = started.clone();
        wrong_reg["registration_id"] = "reg-other".into();
        assert!(!d.matches_target(&serde_json::from_value(wrong_reg).unwrap()));
        // Conflicting previous_account_id is rejected; omitted previous_account_id is accepted.
        assert!(!d.matches_target(&ended("c2", Some("wrong"), Some("restarted"), None)));
        assert!(d.matches_target(&ended("c2", None, Some("restarted"), None)));
        // Cross-runtime b2c5 must NOT resolve to codex's "Default" label.
        let cross = ended("b2c5", Some("c1"), Some("restarted"), None);
        assert_eq!(
            d.signed_in_lines(&cross, "Claude Code"),
            [
                "Only guide changed from Work to another account. The CLI default is unchanged.",
                "guide is running in a fresh session on another account.",
            ]
        );
        // Missing previous_account_id omits "from {old}".
        let no_prev = ended("c2", None, Some("waiting"), None);
        assert_eq!(
            d.signed_in_lines(&no_prev, "Claude Code"),
            [
                "Only guide changed to Personal. The CLI default is unchanged.",
                "The account is assigned. The session hasn\u{2019}t restarted yet.",
            ]
        );
        // Failed with Core's reason vs fallback.
        let failed = ended("c2", Some("c1"), Some("failed"), Some("Session refused."));
        assert_eq!(
            d.signed_in_lines(&failed, "Claude Code")[1],
            "Session refused."
        );
        let failed_blank = ended("c2", Some("c1"), Some("failed"), Some("  "));
        assert_eq!(
            d.signed_in_lines(&failed_blank, "Claude Code")[1],
            "The account was saved. The session didn\u{2019}t restart."
        );
        // Missing or unknown session state never reads as success.
        for unknown in [
            ended("c2", Some("c1"), None, None),
            ended("c2", Some("c1"), Some("deferred"), None),
        ] {
            assert_eq!(
                d.signed_in_lines(&unknown, "Claude Code")[1],
                "We couldn't confirm whether the session restarted."
            );
        }
        // Unknown outcome or error on SignedIn takes the unconfirmed path.
        let mut weird = started.clone();
        weird["state"] = "signed_in".into();
        weird["outcome"] = "future_outcome".into();
        let weird: super::SignIn = serde_json::from_value(weird).unwrap();
        assert!(d.unconfirmed_result(&weird));
        assert_eq!(
            d.signed_in_lines(&weird, "Claude Code"),
            ["We couldn't confirm the result."]
        );
        let mut errored = started.clone();
        errored["state"] = "signed_in".into();
        errored["outcome"] = "renewed".into();
        errored["error"] = json!({"code": "partial", "message": "Unverified."});
        assert!(d.unconfirmed_result(&serde_json::from_value(errored).unwrap()));
    });
    // Finish with a real different_identity reply via GET for b2c5 (which collides
    // with codex's "Default"): stale refresh must NOT select codex's b2c5, and a
    // refresh omitting the account keeps dialog.name in sync with the body.
    let mut final_reply = started.clone();
    final_reply["state"] = "signed_in".into();
    final_reply["outcome"] = "different_identity".into();
    final_reply["account_id"] = "b2c5".into();
    final_reply["previous_account_id"] = "c1".into();
    final_reply["session"] = "restarted".into();
    harness
        .core
        .route("GET", &path("/sign-ins/p1"), FakeReply::ok(&final_reply));
    beat(&mut harness);
    harness.wait_until(|_, cx| {
        login
            .read(cx)
            .action()
            .is_some_and(|a| a.state == SignInState::SignedIn)
    });
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            assert_eq!(d.name, "another account");
            assert_eq!(
                d.signed_in_lines(d.action().unwrap(), "Claude Code"),
                [
                    "Only guide changed from Work to another account. The CLI default is unchanged.",
                    "guide is running in a fresh session on another account.",
                ]
            );
            d.take(serde_json::from_value(started.clone()).unwrap(), cx);
            assert_eq!(d.action().map(|a| a.state), Some(SignInState::SignedIn));
        })
    });
    // Stale refresh (codex has b2c5, claude does not) and ambiguous refresh (both
    // claude and codex have b2c5) must not consume pane.showing; once b2c5 is unique
    // to claude, it is selected with runtime == claude.
    assert!(harness.read(|_, cx| {
        accounts.read(cx).showing.is_some() && accounts.read(cx).selected_id() != Some("b2c5")
    }));
    let mut ambiguous = multi.clone();
    ambiguous["revision"] = 201.into();
    ambiguous["runtimes"][0]["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "b2c5", "runtime": "claude", "label": "Alt Claude"}));
    harness
        .core
        .route("GET", &path(""), FakeReply::ok(&ambiguous));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(MACHINE.into(), cx)));
    harness.wait_until(|_, cx| login.read(cx).name == "Alt Claude");
    assert!(harness.read(|_, cx| {
        accounts.read(cx).showing.is_some() && accounts.read(cx).selected_id() != Some("b2c5")
    }));
    let mut unique_claude = ambiguous.clone();
    unique_claude["revision"] = 202.into();
    unique_claude["runtimes"][1]["items"] = json!([]);
    harness
        .core
        .route("GET", &path(""), FakeReply::ok(&unique_claude));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(MACHINE.into(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).selected_id() == Some("b2c5"));
    assert_eq!(
        harness.read(|_, cx| {
            accounts
                .read(cx)
                .selected_account()
                .map(|a| a.runtime.clone())
        }),
        Some("claude".into())
    );
    // Subsequent refresh omitting b2c5 and c1 drops stale labels in both name and body.
    let mut omitted = multi.clone();
    omitted["revision"] = 203.into();
    omitted["runtimes"][0]["items"] = json!([]);
    harness
        .core
        .route("GET", &path(""), FakeReply::ok(&omitted));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(MACHINE.into(), cx)));
    harness.wait_until(|_, cx| login.read(cx).name == "another account");
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert_eq!(
            d.signed_in_lines(d.action().unwrap(), "Claude Code")[0],
            "Only guide changed from another account to another account. The CLI default is unchanged."
        );
    });
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

/// Local target binding enforces machine/runtime/id/registration_id/expiry,
/// and renewal recovery excludes pane sign-ins.
#[gpui::test]
fn local_binding_guards_and_recovery_exclude_pane_sign_ins(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    let waiting = sign_in(
        "loc1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
            // Wrong machine, runtime, id, registration_id, or extended deadline are rejected locally.
            for (field, val) in [
                ("machine", Value::Null),
                ("machine", json!("other-machine")),
                ("runtime", json!("claude")),
                ("id", json!("other-id")),
                ("registration_id", json!("reg-pane")),
                ("expires_at", json!("2100-01-01T00:00:00Z")),
            ] {
                let mut bad = waiting.clone();
                bad[field] = val;
                assert!(
                    !d.matches_target(&serde_json::from_value(bad).unwrap()),
                    "{field}"
                );
            }
            // Earlier local deadline is still accepted.
            let mut earlier = waiting.clone();
            earlier["expires_at"] = "2050-01-01T00:00:00Z".into();
            assert!(d.matches_target(&serde_json::from_value(earlier).unwrap()));
            // Non-null previous_account_id on new/first SignedIn is rejected.
            for outcome in [json!("added"), Value::Null] {
                let mut bogus = waiting.clone();
                bogus["state"] = "signed_in".into();
                bogus["account_id"] = "new-1".into();
                bogus["outcome"] = outcome;
                bogus["previous_account_id"] = "old-1".into();
                assert!(!d.matches_target(&serde_json::from_value(bogus).unwrap()));
            }
        })
    });
    harness
        .core
        .route("DELETE", &path("/sign-ins/loc1"), FakeReply::raw(204, ""));
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // Registration confirmed in Stage::Shared stays stable across Continue reread.
    harness.core.route(
        "GET",
        "/api/agents/guide/account",
        FakeReply::ok(agent_account("guide", Some("a"), &["reviewer"])),
    );
    let shared_login = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| matches!(shared_login.read(cx).stage, super::Stage::Shared(_)));
    let mut swapped = agent_account("guide", Some("a"), &["reviewer"]);
    swapped["registration_id"] = "r-different".into();
    harness
        .core
        .route("GET", "/api/agents/guide/account", FakeReply::ok(swapped));
    let since = harness.core.request_cursor();
    harness.update(|_, _, cx| shared_login.update(cx, |d, cx| d.read_agent(cx)));
    harness.wait_until(|_, cx| !shared_login.read(cx).busy);
    assert!(harness.read(|_, cx| shared_login.read(cx).note.is_some()));
    assert_eq!(posts(&harness, since), 0);
    harness.update(|_, _, cx| shared_login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // Renewal recovery must exclude pane sign-ins (non-null registration_id).
    harness.core.route(
        "POST",
        &path("/a/renew"),
        FakeReply::refused(503, "unavailable", "Try again."),
    );
    harness.core.route(
        "GET",
        &path("/sign-ins"),
        FakeReply::ok(
            json!({"items": [{"id": "pane-s1", "runtime": "codex", "state": "waiting"}]}),
        ),
    );
    let mut pane_active = sign_in(
        "pane-s1",
        "waiting",
        "open_url",
        Some("https://example.org/login"),
    );
    pane_active["account_id"] = "a".into();
    pane_active["registration_id"] = "reg-1".into();
    harness
        .core
        .route("GET", &path("/a/renew/pane-s1"), FakeReply::ok(pane_active));
    let personal = harness.read(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .unwrap()
            .account("a")
            .unwrap()
            .clone()
    });
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.sign_in_again(&personal, window, cx))
    });
    let renewing = dialog(&harness, &accounts);
    harness.wait_until(|_, cx| !renewing.read(cx).busy);
    harness.read(|_, cx| {
        let d = renewing.read(cx);
        assert!(d.action().is_none() && d.unsure);
    });
    harness.update(|_, _, cx| renewing.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}

/// Every real end clears ephemeral challenge material (leaving OS clipboard
/// untouched), while unanswered-send recovery keeps deduplication intact.
#[gpui::test]
fn challenge_clears_on_real_end_and_preserves_dedup_across_unanswered_send(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let waiting = sign_in(
        "clr1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    harness
        .core
        .route("GET", &path("/sign-ins/clr1"), FakeReply::ok(&waiting));
    harness.core.route(
        "POST",
        &path("/sign-ins/clr1/code"),
        FakeReply::refused(503, "unavailable", "Try again."),
    );
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("keep-me".into()));
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        login.update(cx, |d, cx| {
            d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
            d.copied = Some("DEV-1".into());
            d.copied_page = Some("https://example.org/login".into());
            d.send_code("ABC-123".into(), cx);
        })
    });
    harness.wait_until(|_, cx| login.read(cx).unanswered);
    // Sentinel proves recovery poll after unanswered 503 does not reopen the browser.
    harness.update(|_, _, cx| cx.open_url("https://sentinel.example"));
    beat(&mut harness);
    harness.wait_until(|_, cx| !login.read(cx).unanswered);
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://sentinel.example")
    );
    assert!(
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref()
            == Some("keep-me")
    );
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert_eq!(d.opened.as_deref(), Some("https://example.org/login"));
        assert!(d.clipboard.is_some() && d.copied.is_some());
    });

    // Nonterminal outcome_unknown returned from send_code keeps polling same ID,
    // holds challenge actions, preserves submitted draft & dedupe, and avoids refresh storms.
    let mut nonterm = waiting.clone();
    nonterm["error"] = json!({"code": "outcome_unknown", "message": "Still checking."});
    harness.core.route(
        "POST",
        &path("/sign-ins/clr1/code"),
        FakeReply::ok(&nonterm),
    );
    harness
        .core
        .route("GET", &path("/sign-ins/clr1"), FakeReply::ok(&nonterm));
    let before_nonterm = harness.core.request_cursor();
    harness.update(|_, window, cx| {
        login.update(cx, |d, cx| {
            d.type_code(window, cx);
            d.send_code("pending-draft".into(), cx);
        })
    });
    harness
        .wait_until(|_, cx| !login.read(cx).busy && login.read(cx).nonterminal_outcome_unknown());
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert!(d.page().is_none() && d.device_code().is_none() && !d.wants_code());
        assert!(d.draft.is_some() && d.opened.is_some() && d.clipboard.is_some());
        assert!(d._poll.is_some() && d.abandon_id().is_none());
    });
    beat(&mut harness);
    harness.wait_until(|_, cx| !login.read(cx).reading);
    let refreshes = harness.core.requests()[before_nonterm..]
        .iter()
        .filter(|r| r.method == "GET" && r.path == path(""))
        .count();
    assert_eq!(
        refreshes, 1,
        "repeated outcome_unknown must not storm refreshes"
    );
    harness
        .core
        .route("GET", &path("/sign-ins/clr1"), FakeReply::ok(&waiting));
    beat(&mut harness);
    harness.wait_until(|_, cx| !login.read(cx).nonterminal_outcome_unknown());
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert!(d.wants_code());
        assert!(d.draft.is_none());
        let (field, _) = d.typing.as_ref().expect("recovered draft opened in field");
        assert!(field.read(cx).value() == "pending-draft");
    });

    let assert_cleared = |d: &super::Dialog| {
        assert!(d.copied.is_none() && d.copied_page.is_none());
        assert!(d.clipboard.is_none());
        assert!(d.opened.is_none());
        assert!(d.picked.is_none());
        assert!(d.draft.is_none());
        assert!(d.typing.is_none());
        if let Some(action) = d.action() {
            assert!(action.url.is_none() && action.user_code.is_none());
        }
    };
    let copy_selection = |harness: &mut BoundViewHarness, login: &Entity<super::Dialog>| {
        harness
            .visual
            .write_to_clipboard(ClipboardItem::new_string("empty-sentinel".into()));
        harness.update(|_, _, cx| {
            login.update(cx, |d, cx| {
                let mut sel = d.selection.borrow_mut();
                sel.select_all();
                sel.copy(cx);
            })
        });
        harness
            .visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap()
    };
    let no_challenge_text = |text: &str| {
        [
            "https://example.org/login",
            "CODE-99",
            "DEV-1",
            "PICK",
            "DRAFT",
            "pending-draft",
            "ABC-123",
        ]
        .iter()
        .all(|secret| !text.contains(secret))
    };

    // Older paste refusal note clears when a final result arrives, and terminal
    // outcome_unknown stops polling, clears challenge + selection, and blocks late replies.
    harness.draw();
    let mut uncertain = waiting.clone();
    uncertain["state"] = "failed".into();
    uncertain["error"] = json!({"code": "outcome_unknown", "message": ""});
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            d.note = Some("Older paste refusal.".into());
            d.take(serde_json::from_value(uncertain).unwrap(), cx);
            assert!(d.note.is_none());
            assert!(d.unconfirmed_result(d.action().unwrap()));
            assert!(d._poll.is_none());
            assert_cleared(d);
            // Late waiting reply cannot reopen an ended dialog.
            d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
            assert_eq!(d.action().map(|a| a.state), Some(SignInState::Failed));
        })
    });
    assert!(no_challenge_text(&copy_selection(&mut harness, &login)));

    // Real ends (SignedIn, Failed, Expired, Cancelled, lapse, lose, close) clear
    // all challenge fields and selection cache, while live hidden retains cache.
    let mut device = waiting.clone();
    device["next_action"] = "enter_on_site".into();
    device["user_code"] = "CODE-99".into();
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            d.stage = super::Stage::Choose;
            d.take(serde_json::from_value(device.clone()).unwrap(), cx);
        })
    });
    harness.draw();
    // Live + hidden retains selection cache.
    harness.read(|_, cx| accounts.read(cx).visible.set(false));
    assert!(copy_selection(&mut harness, &login).contains("CODE-99"));
    harness.read(|_, cx| accounts.read(cx).visible.set(true));

    for end_state in ["failed", "expired", "cancelled", "signed_in"] {
        let mut end = waiting.clone();
        end["state"] = end_state.into();
        if end_state == "signed_in" {
            end["account_id"] = "b".into();
        }
        harness.update(|_, window, cx| {
            login.update(cx, |d, cx| {
                d.stage = super::Stage::Choose;
                d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
                d.copied = Some("DEV-1".into());
                d.picked = Some("PICK".into());
                d.draft = Some("DRAFT".into());
                d.note = Some("Old note.".into());
                d.type_code(window, cx);
                d.take(serde_json::from_value(end).unwrap(), cx);
                assert!(d.note.is_none());
                assert_cleared(d);
            })
        });
        assert!(no_challenge_text(&copy_selection(&mut harness, &login)));
    }
    // Late lapsed waiting reply & late lapsed paste refusal while hidden drop
    // challenge fields immediately; a confirmed result after deadline still wins.
    let mut lapsed = waiting.clone();
    lapsed["expires_at"] = "2000-01-01T00:00:00Z".into();
    harness.core.route(
        "POST",
        &path("/sign-ins/clr1/code"),
        FakeReply::refused(422, "invalid_request", "Bad code."),
    );
    harness.update(|_, window, cx| {
        accounts.read(cx).visible.set(false);
        login.update(cx, |d, cx| {
            d.stage = super::Stage::Choose;
            d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
            d.type_code(window, cx);
            d.send_code("BAD-1".into(), cx);
            // Deadline passes while /code is in flight.
            if let super::Stage::Running(action) = &mut d.stage {
                action.expires_at = Some("2000-01-01T00:00:00Z".into());
            }
        })
    });
    harness.wait_until(|_, cx| !login.read(cx).busy);
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert!(d.note.is_none());
        assert_cleared(d);
    });
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            d.note = Some("Stale cancel refusal.".into());
            d.clear_inactive_field(cx);
            assert!(d.note.is_none());
            d.take(serde_json::from_value(lapsed.clone()).unwrap(), cx);
            assert!(d.note.is_none());
            assert_cleared(d);
            let mut confirmed = lapsed.clone();
            confirmed["state"] = "signed_in".into();
            confirmed["account_id"] = "b".into();
            d.take(serde_json::from_value(confirmed).unwrap(), cx);
            assert!(matches!(d.stage, super::Stage::Users(_)));
        })
    });
    harness.read(|_, cx| accounts.read(cx).visible.set(true));

    // lose() (404) and close()/cancel with retained dialog drop all challenge fields.
    harness.update(|_, window, cx| {
        login.update(cx, |d, cx| {
            d.stage = super::Stage::Choose;
            d.take(serde_json::from_value(waiting.clone()).unwrap(), cx);
            d.copied = Some("DEV-1".into());
            d.picked = Some("PICK".into());
            d.type_code(window, cx);
            d.lose(cx);
            assert_cleared(d);
        })
    });
    harness
        .core
        .route("DELETE", &path("/sign-ins/clr1"), FakeReply::raw(204, ""));
    harness.update(|_, _, cx| {
        login.update(cx, |d, cx| {
            d.gone = false;
            d.stage = super::Stage::Choose;
            d.take(serde_json::from_value(device).unwrap(), cx);
            d.note = Some("Stale note.".into());
        })
    });
    harness.draw();
    harness.update(|_, _, cx| login.update(cx, |d, cx| d.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.read(|_, cx| {
        let d = login.read(cx);
        assert!(d.note.is_none());
        assert_cleared(d);
    });
    assert!(copy_selection(&mut harness, &login) == "empty-sentinel");
    harness.finish();
}

/// Nothing is read from the clipboard for another machine, so its code
/// field opens by itself, without taking the keyboard from elsewhere, and
/// keeps a code Core refuses. Closed by the owner, it stays closed.
#[gpui::test]
fn a_remote_code_field_opens_itself_and_keeps_a_refused_code(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    let mut action = sign_in(
        "field",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    action["runtime"] = "claude".into();
    action["machine"] = PEER.into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/field"),
        FakeReply::ok(&action),
    );
    harness.core.route(
        "POST",
        &remote_path("/sign-ins/field/code"),
        FakeReply::refused(422, "invalid_request", "That is not the whole code."),
    );
    let elsewhere = harness.update(|_, window, cx| {
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
        dialog.update(cx, |d, cx| d.continue_in_browser(cx));
        elsewhere
    });
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());
    harness.draw();
    assert!(harness.update(|_, window, _| elsewhere.is_focused(window)));
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            assert!(d.typing.is_some() && !d.typing_keyed);
            d.send_code("example-code".into(), cx);
        })
    });
    harness.wait_until(|_, cx| dialog.read(cx).note.is_some());
    harness.draw();
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            let field = d.typing.as_ref().expect("the refused code").0.clone();
            assert_eq!(field.read(cx).value(), "example-code");
            field.update(cx, |f, cx| f.set_value("edited-code", cx));
        })
    });
    // A transient poll failure blocks sending and restores the edited code once
    // the same waiting challenge is confirmed again.
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/field"),
        FakeReply::raw(503, ""),
    );
    beat(&mut harness);
    harness.wait_until(|_, cx| dialog.read(cx).unreachable && !dialog.read(cx).reading);
    harness.draw();
    assert!(harness.read(|_, cx| {
        let d = dialog.read(cx);
        !d.wants_code() && d.typing.is_none()
    }));
    // The code is kept, so the first step stays done.
    assert!(harness.visual.debug_bounds("sign-in-at-1").is_some());
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/field"),
        FakeReply::ok(&action),
    );
    beat(&mut harness);
    harness.wait_until(|_, cx| {
        let d = dialog.read(cx);
        !d.unreachable && !d.reading && d.wants_code()
    });
    harness.draw();
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            let field = d.typing.as_ref().expect("edited code restored").0.clone();
            assert_eq!(field.read(cx).value(), "edited-code");
            field.update(cx, |_, cx| cx.emit(super::NameEvent::Cancel));
        })
    });
    harness.draw();
    assert!(harness.read(|_, cx| dialog.read(cx).typing.is_none() && dialog.read(cx).wants_code()));
    harness.finish();
}

/// While a code is on its way to another machine, no other can be given;
/// the page was still reached.
#[gpui::test]
fn the_first_step_stays_done_while_a_code_is_sent_to_another_machine(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, dialog) = remote_dialog("claude", cx);
    let mut action = sign_in(
        "sent",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    action["runtime"] = "claude".into();
    action["machine"] = PEER.into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins"),
        FakeReply::json(201, &action),
    );
    harness.core.route(
        "GET",
        &remote_path("/sign-ins/sent"),
        FakeReply::ok(&action),
    );
    harness.update(|_, _, cx| dialog.update(cx, |d, cx| d.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).wants_code());
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-at-0").is_some());

    action["state"] = "code_received".into();
    harness.core.route(
        "POST",
        &remote_path("/sign-ins/sent/code"),
        FakeReply::json(202, &action),
    );
    harness.update(|_, _, cx| {
        dialog.update(cx, |d, cx| {
            let field = d.typing.as_ref().expect("the code field").0.clone();
            field.update(cx, |f, cx| {
                f.set_value("example-code", cx);
                cx.emit(super::NameEvent::Save);
            });
        })
    });
    // Drawn without running what the update left behind, the send among it.
    harness.visual.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    assert!(harness.read(|_, cx| dialog.read(cx).busy));
    assert!(harness.visual.debug_bounds("sign-in-at-0").is_none());
    assert!(harness.visual.debug_bounds("sign-in-at-1").is_some());

    harness.wait_until(|_, cx| {
        let action = dialog.read(cx).action();
        action.is_some_and(|a| a.state == SignInState::CodeReceived)
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-at-2").is_some());
    harness.finish();
}

/// A dialog dropped with its window, not closed, leaves no sign-in running
/// unseen, even one Core was still starting; a code already given is left
/// to finish.
#[gpui::test]
fn a_dropped_dialog_cancels_a_sign_in_still_waiting(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let waiting = sign_in("left", "waiting", "open_url", None);
    let cancel = path("/sign-ins/left");
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    harness.core.route("GET", &cancel, FakeReply::ok(&waiting));
    harness
        .core
        .route("DELETE", &cancel, FakeReply::raw(204, ""));
    for state in [Some("signing_in"), Some("waiting"), None] {
        add(&mut harness, &accounts, Some("codex"));
        let since = harness.core.request_cursor();
        harness.update(|_, _, cx| {
            accounts.update(cx, |pane, cx| {
                let (dialog, _) = pane.sign_in.take().unwrap();
                dialog.update(cx, |dialog, cx| match state {
                    Some(state) => {
                        let action = sign_in("left", state, "none", None);
                        dialog.take(serde_json::from_value(action).unwrap(), cx);
                    }
                    // Dropped before Core answers.
                    None => dialog.continue_in_browser(cx),
                });
            })
        });
        if state == Some("signing_in") {
            harness.visual.run_until_parked();
        } else {
            harness.drive_until_request(since, "DELETE", &cancel);
        }
    }
    let cancels = harness.core.requests();
    let cancels = cancels.iter().filter(|r| r.method == "DELETE").count();
    assert_eq!(cancels, 2, "a code already given is left to finish");

    // Ownership decision for late start replies: only direct, matching Waiting.
    let renew = super::Start::Renew {
        runtime: "codex".into(),
        account_id: "a".into(),
    };
    let mut waiting_renew = sign_in("s9", "waiting", "open_url", None);
    waiting_renew["account_id"] = "a".into();
    let mut waiting_renew: super::SignIn = serde_json::from_value(waiting_renew).unwrap();
    let code_received: super::SignIn =
        serde_json::from_value(sign_in("s9", "code_received", "none", None)).unwrap();
    assert!(super::can_abandon_start(
        &renew,
        MACHINE,
        false,
        &waiting_renew
    ));
    assert!(!super::can_abandon_start(
        &renew,
        MACHINE,
        true,
        &waiting_renew
    ));
    assert!(!super::can_abandon_start(
        &renew,
        MACHINE,
        false,
        &code_received
    ));
    assert!(!super::can_abandon_start(
        &renew,
        PEER,
        false,
        &waiting_renew
    ));
    waiting_renew.machine = None;
    assert!(!super::can_abandon_start(
        &renew,
        MACHINE,
        false,
        &waiting_renew
    ));
    harness.finish();
}
