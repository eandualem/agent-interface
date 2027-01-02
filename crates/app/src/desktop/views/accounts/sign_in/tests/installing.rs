//! Installing a CLI the picked machine lacks, before the sign-in to it.
use super::*;

/// The other machine with Codex, and with OpenCode where it is `there`, else
/// as Core's installing of it stands.
fn machine(revision: u64, install: Value, there: bool) -> FakeReply {
    let capabilities = if there {
        json!({"sign_in": true, "remote_sign_in": true})
    } else {
        json!({
            "reason": "not_installed",
            "remote_sign_in_reason": "not_installed",
            "install": {"supported": true, "reason": null}
        })
    };
    FakeReply::ok(json!({
        "schema_version": 1, "machine": PEER, "revision": revision, "config_revision": 1,
        "runtimes": [
            {"runtime": "codex", "items": [],
                "capabilities": {"sign_in": true, "remote_sign_in": true}},
            {"runtime": "opencode", "items": [], "install": install,
                "capabilities": capabilities}
        ]
    }))
}

/// Read the machine again, as after Core said that its accounts changed.
fn read_again(harness: &mut BoundViewHarness, reply: FakeReply) {
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.core.route("GET", &remote_path(""), reply);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(PEER.into(), cx)));
    harness.drive_until_request(since, "GET", &remote_path(""));
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(PEER).reading);
    harness.draw();
}

fn said(harness: &BoundViewHarness, dialog: &Entity<super::super::Dialog>) -> String {
    harness.read(|_, cx| dialog.read(cx).selection.borrow().texts().join("\n"))
}

const INSTALL: &str = "sign-in-install-opencode";

fn install_path() -> String {
    format!("{}&runtime=opencode", remote_path("/install"))
}

#[gpui::test]
fn a_missing_cli_is_installed_where_it_is_wanted_and_then_signed_in_to(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, dialog) = remote_dialog("codex", cx);
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    read_again(&mut harness, machine(2, Value::Null, false));
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(!pane.signs_in(PEER, "opencode") && pane.adds(PEER, "opencode"));
    });
    let text = said(&harness, &dialog);
    assert!(
        text.contains("OpenCode isn’t installed on Linux."),
        "{text}"
    );
    assert!(text.contains("for every profile on Linux."), "{text}");

    // Asked once, and under way from the click on, whatever an earlier read says.
    let post = install_path();
    harness
        .core
        .route("POST", &post, FakeReply::json(202, json!({"revision": 4})));
    let since = harness.core.requests().len();
    click(&mut harness, INSTALL);
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| dialog.install("opencode".into(), cx));
    });
    let asked = harness.drive_until_request(since, "POST", &post);
    assert_eq!(
        serde_json::from_slice::<Value>(&asked.body).unwrap(),
        json!({})
    );
    harness.wait_until(|_, cx| dialog.read(cx).installs["opencode"] == Some(4));
    read_again(&mut harness, machine(3, Value::Null, false));
    assert!(harness.visual.debug_bounds(INSTALL).is_none());
    let text = said(&harness, &dialog);
    assert!(text.contains("Installing OpenCode on Linux…"), "{text}");
    assert!(!text.contains("isn’t installed"), "{text}");
    assert_eq!(harness.posts(since), 1);

    // It failed: why, what the installer wrote, and once more.
    let failed = json!({"state": "failed", "reason": "download_failed",
        "detail": "curl: (6) Could not resolve host: opencode.ai\n"});
    read_again(&mut harness, machine(5, failed, false));
    let text = said(&harness, &dialog);
    assert!(
        text.contains(
            "OpenCode couldn’t be installed on Linux: its installer couldn’t be downloaded."
        ),
        "{text}"
    );
    assert!(text.contains("Could not resolve host"), "{text}");
    harness
        .core
        .route("POST", &post, FakeReply::json(202, json!({"revision": 6})));
    let since = harness.core.requests().len();
    click(&mut harness, INSTALL);
    harness.drive_until_request(since, "POST", &post);
    read_again(&mut harness, machine(6, json!({"state": "running"}), false));
    assert!(harness.visual.debug_bounds(INSTALL).is_none());

    // There, it is the one Continue signs in to.
    harness.read(|_, cx| assert_eq!(dialog.read(cx).runtime.as_deref(), Some("codex")));
    read_again(&mut harness, machine(7, Value::Null, true));
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(dialog.runtime.as_deref(), Some("opencode"));
        assert!(dialog.can_continue());
    });
    assert!(!said(&harness, &dialog).contains("nstall"));
    harness.finish();
}

#[gpui::test]
fn a_cli_opened_by_name_is_installed_from_there_and_a_refusal_offers_it_again(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, dialog) = remote_dialog("codex", cx);
    read_again(&mut harness, machine(2, Value::Null, false));
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.scoped = true;
            dialog.runtime = Some("opencode".into());
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("sign-in-continue").is_none());
    let post = install_path();
    let message = "Linux is busy with an update.";
    harness.core.route(
        "POST",
        &post,
        FakeReply::json(
            409,
            json!({"detail": {"code": "conflict", "message": message}}),
        ),
    );
    click(&mut harness, INSTALL);
    harness.wait_until(|_, cx| dialog.read(cx).refused.contains_key("opencode"));
    harness.draw();
    assert!(harness.visual.debug_bounds(INSTALL).is_some());
    assert!(said(&harness, &dialog).contains(message));
    // Said of the CLI alone: a sign-in to another has nothing to do with it.
    harness.read(|_, cx| assert_eq!(dialog.read(cx).note, None));
    read_again(&mut harness, machine(2, Value::Null, false));
    assert!(said(&harness, &dialog).contains(message));

    // A machine that can't be reached now is asked for nothing.
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, cx| {
            for spot in &mut dialog.machines {
                spot.unavailable = true;
            }
            dialog.install("opencode".into(), cx);
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds(INSTALL).is_none());
    assert_eq!(harness.posts(since), 0);
    harness.update(|_, _, cx| {
        dialog.update(cx, |dialog, _| {
            for spot in &mut dialog.machines {
                spot.unavailable = false;
            }
        })
    });

    // Once it is there, the same dialog goes on to the sign-in.
    read_again(&mut harness, machine(3, Value::Null, true));
    assert!(harness.visual.debug_bounds("sign-in-continue").is_some());
    assert!(!said(&harness, &dialog).contains(message));
    harness.finish();
}

#[gpui::test]
fn a_cli_installed_meanwhile_takes_no_choice_from_the_owner(cx: &mut gpui::TestAppContext) {
    let (mut harness, dialog) = remote_dialog("codex", cx);
    let post = install_path();
    let install = |harness: &mut BoundViewHarness, revision: u64| {
        read_again(harness, machine(revision, Value::Null, false));
        let reply = FakeReply::json(202, json!({"revision": revision + 1}));
        harness.core.route("POST", &post, reply);
        click(harness, INSTALL);
        harness.wait_until(|_, cx| {
            dialog.read(cx).installs.get("opencode") == Some(&Some(revision + 1))
        });
    };

    // Chosen again though it was the one chosen.
    install(&mut harness, 2);
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.choose("codex".into(), cx)));
    read_again(&mut harness, machine(4, Value::Null, true));
    harness.read(|_, cx| assert_eq!(dialog.read(cx).runtime.as_deref(), Some("codex")));

    // Gone on with, and a sign-in of it is in the way: what is ended and
    // started again stays this CLI's.
    install(&mut harness, 5);
    let starts = remote_path("/sign-ins");
    let running = json!({"detail": {"code": "conflict", "reason": "sign_in_running",
        "message": "Finish the active sign-in."}});
    harness
        .core
        .route("POST", &starts, FakeReply::json(409, running));
    let left = json!({"items": [{"id": "left", "runtime": "codex", "state": "waiting"}]});
    harness.core.route("GET", &starts, FakeReply::ok(left));
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| dialog.read(cx).other.is_some());
    read_again(&mut harness, machine(7, Value::Null, true));
    harness.read(|_, cx| {
        let dialog = dialog.read(cx);
        assert_eq!(dialog.runtime.as_deref(), Some("codex"));
        assert_eq!(dialog.other.as_deref(), Some("left"));
    });
    harness.finish();
}
