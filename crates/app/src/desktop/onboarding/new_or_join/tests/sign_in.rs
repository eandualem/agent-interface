//! First run's sign-in, through the guide in the workspace window.
use super::{
    keys::{held, press, tabs},
    *,
};
use gpui::ClipboardItem;

const ID: &str = "5f2c9e0d1b7a4e38";
const PAGE: &str = "https://example.org/login";
const DEVICE: &str = "TEST-CODE";
const SIGN_INS: &str = "/api/runtime-accounts/sign-ins";

pub(super) fn waiting(machine: &Machine, action: &str) {
    let plan = action == "choose_plan";
    let runtime = if plan { "antigravity" } else { "codex" };
    let accounts = json!({
        "schema_version": 1, "machine": ID, "revision": 1, "config_revision": 1,
        "runtimes": [{"runtime": runtime, "default_account_id": null, "items": [],
            "capabilities": {"sign_in": true, "managed_modes": ["sandboxed"], "plan_choice": plan}}]
    });
    let page = (action != "none" && !plan).then_some(PAGE);
    let code = (action == "enter_on_site").then_some(DEVICE);
    let mut waiting = json!({
        "id": "s1", "runtime": runtime, "machine": ID, "account_id": null,
        "state": "waiting", "next_action": action, "url": page, "user_code": code,
        "expires_at": "2099-01-01T00:00:00Z", "error": null
    });
    if plan {
        waiting["plans"] =
            json!([{"number":1, "label":"Business"}, {"number":2, "label":"Enterprise"}]);
    }
    let one = format!("{SIGN_INS}/s1?machine={ID}");
    machine.team.route(
        "GET",
        &format!("/api/runtime-accounts?machine={ID}"),
        FakeReply::ok(accounts),
    );
    machine.team.route(
        "POST",
        &format!("{SIGN_INS}?machine={ID}"),
        FakeReply::ok(&waiting),
    );
    machine.team.route("GET", &one, FakeReply::ok(&waiting));
    machine.team.route("DELETE", &one, FakeReply::raw(204, ""));
    machine.team.route(
        "POST",
        &format!(
            "{SIGN_INS}/s1/{}?machine={ID}",
            if plan { "plan" } else { "code" }
        ),
        FakeReply::ok(waiting),
    );
}

fn posts(machine: &Machine, suffix: &str) -> usize {
    let path = format!("{SIGN_INS}{suffix}?machine={ID}");
    machine
        .team
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == path)
        .inspect(|r| {
            if suffix == "/s1/code" {
                // Never include the submitted text in a diagnostic.
                let body = serde_json::from_slice::<Value>(&r.body).unwrap();
                assert!(body == json!({"code": "example"}));
            } else if suffix == "/s1/plan" {
                assert_eq!(r.json(), json!({"number": 1}));
            }
        })
        .count()
}

enum Step {
    Paste,
    Device,
    Plan,
    Refused,
}

fn open(
    step: Step,
    cx: &mut TestAppContext,
) -> (
    Machine,
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
) {
    let sign_in = |machine: &Machine, tools: &mut Value| {
        let action = match step {
            Step::Plan => {
                tools["items"][0]["id"] = "antigravity".into();
                tools["items"][0]["display_name"] = "Antigravity".into();
                "choose_plan"
            }
            Step::Device => "enter_on_site",
            _ => "paste_into_app",
        };
        waiting(machine, action);
        if matches!(step, Step::Refused) {
            machine.team.enqueue(
                "POST",
                &format!("{SIGN_INS}?machine={ID}"),
                FakeReply::refused(422, "invalid_request", "Try again."),
            );
        }
    };
    let (machine, library, window, mut cx) =
        guide_keys::open_with(true, sandbox::ready(), sign_in, cx);
    cx.update(|window, _| window.activate_window());
    press("enter", &mut cx);
    assert_eq!(posts(&machine, ""), 1);
    if matches!(step, Step::Paste | Step::Device) {
        // GPUI's test platform records the page instead of launching a browser.
        assert_eq!(cx.opened_url().as_deref(), Some(PAGE));
        assert!(shows("sign-in-copy-page", &mut cx));
    }
    (machine, library, window, cx)
}

#[gpui::test]
fn a_plan_can_be_chosen_after_tab_reaches_cancel(cx: &mut TestAppContext) {
    for cancel in [true, false] {
        let (machine, _library, window, mut cx) = open(Step::Plan, cx);
        assert!(shows("sign-in-plans", &mut cx));
        // Continue needs a choice, so Tab reaches Cancel first.
        press("tab", &mut cx);
        press("down", &mut cx);
        if !cancel {
            press("shift-tab", &mut cx); // Back to the now available Continue.
        }
        held("enter", &mut cx);
        assert!(shows("sign-in-plans", &mut cx));
        assert_eq!(posts(&machine, "/s1/plan"), 0);
        press("enter", &mut cx);
        assert_eq!(posts(&machine, "/s1/plan"), usize::from(!cancel));
        if cancel {
            assert!(shows("setup-choice-submit", &mut cx));
        }
        assert!(machine.sent().is_empty());
        close_browser(window, &mut cx);
    }
}

#[gpui::test]
fn a_picked_up_code_can_be_declined_by_key(cx: &mut TestAppContext) {
    confirm(false, cx);
}

#[gpui::test]
fn a_picked_up_code_can_be_sent_once_by_key(cx: &mut TestAppContext) {
    confirm(true, cx);
}

#[gpui::test]
fn a_picked_up_code_comes_into_sight_with_its_button(cx: &mut TestAppContext) {
    let (_machine, _library, window, mut cx) = open(Step::Paste, cx);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(&mut cx);
    // As long as a real one, which takes more than one line.
    cx.write_to_clipboard(ClipboardItem::new_string("example".repeat(13)));
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(&mut cx);
    let send = cx.debug_bounds("sign-in-send-picked").unwrap();
    assert!(
        send.top() >= px(0.) && send.bottom() <= px(420.),
        "{send:?}"
    );
    close_browser(window, &mut cx);
}

fn confirm(send: bool, cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(Step::Paste, cx);
    cx.write_to_clipboard(ClipboardItem::new_string("example".into()));
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(&mut cx);
    assert!(shows("sign-in-at-1", &mut cx));
    // Copy address, Not this, Send code.
    tabs(if send { 3 } else { 2 }, &mut cx);
    held("enter", &mut cx);
    assert!(shows("sign-in-at-1", &mut cx));
    assert_eq!(posts(&machine, "/s1/code"), 0);
    press("enter", &mut cx);
    assert!(shows("sign-in-at-0", &mut cx));
    held("enter", &mut cx);
    assert_eq!(posts(&machine, "/s1/code"), usize::from(send));
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn the_address_and_device_code_can_be_copied_by_key(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(Step::Device, cx);
    for expected in [PAGE, DEVICE] {
        press("tab", &mut cx);
        press("space", &mut cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(copied.as_deref() == Some(expected));
    }
    assert_eq!(posts(&machine, "/s1/code"), 0);
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn sign_in_text_can_still_be_copied_after_tab(cx: &mut TestAppContext) {
    let (_machine, _library, window, mut cx) = open(Step::Device, cx);
    for on_button in [false, true] {
        if on_button {
            press("tab", &mut cx); // Copy address
        }
        // Opening the page may already have copied the device code.
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        cx.simulate_keystrokes("secondary-a secondary-c");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            copied.is_some_and(|text| text.contains(DEVICE)),
            "Copy address focused = {on_button}"
        );
    }
    close_browser(window, &mut cx);
}

#[gpui::test]
fn type_the_code_instead_takes_the_keys(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(Step::Paste, cx);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(&mut cx);
    // Past Copy address and Open the page again to Type the code instead.
    assert!(shows("sign-in-type-code", &mut cx));
    tabs(3, &mut cx);
    let link = cx.debug_bounds("sign-in-type-code").unwrap();
    assert!(
        link.top() >= px(0.) && link.bottom() <= px(420.),
        "{link:?}"
    );
    press("enter", &mut cx);
    assert!(!shows("sign-in-type-code", &mut cx));
    cx.simulate_input("example");
    settle(&mut cx);
    assert!(shows("sign-in-at-1", &mut cx));
    // To Send and back to the field.
    press("tab", &mut cx);
    press("shift-tab", &mut cx);
    held("enter", &mut cx);
    assert_eq!(posts(&machine, "/s1/code"), 0);
    press("enter", &mut cx);
    assert_eq!(posts(&machine, "/s1/code"), 1);
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn escape_on_send_closes_the_field_before_leaving_sign_in(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(Step::Paste, cx);
    tabs(3, &mut cx);
    press("enter", &mut cx);
    cx.simulate_input("example");
    settle(&mut cx);
    assert!(shows("sign-in-at-1", &mut cx));
    press("tab", &mut cx); // Send code
    press("escape", &mut cx);
    assert!(shows("sign-in-type-code", &mut cx));
    assert_eq!(posts(&machine, "/s1/code"), 0);
    press("escape", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    assert_eq!(posts(&machine, "/s1/code"), 0);
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn a_refused_sign_in_can_continue_in_the_browser_by_key(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(Step::Refused, cx);
    assert!(shows("sign-in-continue", &mut cx));
    tabs(2, &mut cx);
    held("enter", &mut cx);
    assert_eq!(posts(&machine, ""), 1);
    press("enter", &mut cx);
    assert_eq!(posts(&machine, ""), 2);
    assert!(shows("sign-in-cancel-running", &mut cx));
    press("escape", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}
