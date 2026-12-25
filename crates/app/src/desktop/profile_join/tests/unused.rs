//! A machine whose only profile nobody used: the page offers to remove it, so
//! that the join needs no Pro. Over a stand-in for this machine's service.

use super::*;
use agent_interface_test_support::unix_http;
use gpui::{Modifiers, VisualTestContext};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Mutex, atomic::AtomicBool},
    thread::JoinHandle,
};

mod window;

const ID: &str = "0a1b2c3d4e5f";
const ASIDE: &str = "/srv/set-aside/0a1b2c3d4e5f-removed";

/// What the service lists, what it answers to each removal and what it was
/// asked.
#[derive(Default)]
struct State {
    /// None: the service has no such route.
    profiles: Option<Vec<Value>>,
    removals: VecDeque<Removal>,
    /// What it lists after a removal, one for each look, before `profiles`.
    looks: VecDeque<Vec<Value>>,
    asked: Vec<String>,
}

/// An answer to a removal, and what the service lists from then on, where that
/// changes.
type Removal = (u16, Value, Option<Vec<Value>>);

struct Service {
    dir: tempfile::TempDir,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}

impl Service {
    fn listing(profiles: Option<Vec<Value>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (_path, listener) = unix_http::bind_private(dir.path(), "service.sock").unwrap();
        let state = Arc::new(Mutex::new(State {
            profiles,
            ..State::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (state.clone(), stop.clone());
        let server = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let wait = Duration::from_millis(50);
                let Ok(mut stream) = unix_http::accept(&listener, wait, "service request") else {
                    continue;
                };
                let Ok(headers) = unix_http::read_headers(&mut stream) else {
                    continue;
                };
                let line = headers.lines().next().unwrap_or_default();
                let line = line.trim_end_matches(" HTTP/1.1").to_owned();
                let (status, body) = shared.lock().unwrap().answer(&line);
                let _ = unix_http::write_response(&mut stream, status, &body.to_string());
            }
        });
        Self {
            dir,
            state,
            stop,
            server: Some(server),
        }
    }

    fn removes(&self, answers: impl IntoIterator<Item = Removal>) {
        self.state.lock().unwrap().removals.extend(answers);
    }

    /// How often `line` was asked.
    fn asked(&self, line: &str) -> usize {
        let state = self.state.lock().unwrap();
        state.asked.iter().filter(|asked| *asked == line).count()
    }
}

impl State {
    fn answer(&mut self, line: &str) -> (u16, Value) {
        self.asked.push(line.to_owned());
        match line {
            "GET /api/profiles" => {
                let sent = self.asked.iter().any(|line| line.starts_with("DELETE "));
                let look = sent.then(|| self.looks.pop_front()).flatten();
                match look.as_ref().or(self.profiles.as_ref()) {
                    Some(profiles) => (200, json!({ "profiles": profiles })),
                    None => (404, json!({})),
                }
            }
            line if line.starts_with("DELETE /api/profiles/") => {
                let answer = self.removals.pop_front();
                let (status, body, after) = answer.expect("an answer to the removal");
                if after.is_some() {
                    self.profiles = after;
                }
                (status, body)
            }
            _ => (404, json!({})),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

const REMOVE: &str = "DELETE /api/profiles/0a1b2c3d4e5f";

/// A profile at home here that nobody used, with `more` in place of what it
/// would say.
fn unused(more: Value) -> Value {
    let mut entry = json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.1.0",
        "profile_id": ID, "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/work/api.sock", "tmux_socket": "/run/work/tmux.sock",
        "credential_reference": {"type": "socket"}, "accounts": "machine_user",
        "unused": true, "signed_in": ["claude"],
    });
    for (field, value) in more.as_object().unwrap() {
        entry[field] = value.clone();
    }
    entry
}

/// The same, where Core doesn't call it unused, with `more` beside the rest.
fn silent(more: Value) -> Value {
    let mut entry = unused(more);
    let fields = entry.as_object_mut().unwrap();
    fields.remove("unused");
    fields.remove("signed_in");
    entry
}

fn removed(id: &str) -> Removal {
    let body = json!({"profile_id": id, "set_aside": ASIDE});
    (200, body, Some(Vec::new()))
}

/// The page over `service`, with Core's setup giving `replies`.
fn page<'a>(
    service: &Service,
    setup: &tempfile::TempDir,
    replies: &[(i32, Value)],
    cx: &'a mut gpui::TestAppContext,
) -> (Entity<Pane>, std::path::PathBuf, &'a mut VisualTestContext) {
    crate::desktop::tests::allow_external_wakes(cx);
    let (client, capture) = fake_setup_cli(setup.path(), replies);
    let client = client.with_core_dir(service.dir.path());
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    settle(cx);
    (pane, capture, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.refresh().unwrap();
    }
}

fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// Why the last removal did not go through, as the offer's part says it.
fn why(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Option<String> {
    pane.read_with(cx, |view, _| match &view.unused {
        super::super::unused::Unused::Asked(_, why) => why.as_ref().map(ToString::to_string),
        _ => None,
    })
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

#[gpui::test]
fn only_a_machines_one_unused_profile_is_offered_to_go(cx: &mut gpui::TestAppContext) {
    let other = json!({"profile_id": "1a2b3c4d5e6f"});
    for (profiles, offered, reads) in [
        (Some(vec![unused(json!({}))]), true, 1),
        (Some(vec![unused(json!({"unused": false}))]), false, 2),
        // In doubt, as when Core's look took too long: asked once more.
        (Some(vec![silent(json!({}))]), false, 2),
        (Some(vec![unused(json!({"accounts": "own"}))]), false, 1),
        (Some(vec![unused(json!({"home": false}))]), false, 1),
        (Some(vec![unused(json!({})), unused(other)]), false, 1),
        (Some(vec![]), false, 1),
        // An older Core.
        (None, false, 1),
    ] {
        let service = Service::listing(profiles);
        let setup = tempfile::tempdir().unwrap();
        let (_pane, _, cx) = page(&service, &setup, &[], cx);
        let seen = shows("join-unused", cx);
        let asked = service.asked("GET /api/profiles");
        assert_eq!((seen, asked), (offered, reads));
        // The page itself is as ever.
        assert!(shows("join-folder", cx));
    }
}

#[gpui::test]
fn what_alone_stands_in_the_way_is_said(cx: &mut gpui::TestAppContext) {
    const TERMINAL: &str = "join-held-terminal";
    const BUSY: &str = "join-held-busy";
    let other = json!({"profile_id": "1a2b3c4d5e6f"});
    let held = |codes: Value| silent(json!({"unused_but_for": codes}));
    let with = |field: &str, value: Value| {
        let mut entry = held(json!(["terminal"]));
        entry[field] = value;
        entry
    };
    for (profiles, said, reads) in [
        (vec![held(json!(["terminal"]))], Some(TERMINAL), 1),
        (vec![held(json!(["busy"]))], Some(BUSY), 1),
        // What the person can do something about.
        (vec![held(json!(["busy", "terminal"]))], Some(TERMINAL), 1),
        // Used, as far as this app can tell: as where nothing is said.
        (vec![held(json!(["terminal", "not_available"]))], None, 2),
        (vec![held(json!([]))], None, 2),
        (vec![held(json!("terminal"))], None, 2),
        // Where there would be no offer either.
        (vec![with("accounts", json!("own"))], None, 1),
        (vec![with("home", json!(false))], None, 1),
        (vec![held(json!(["terminal"])), unused(other)], None, 1),
    ] {
        let case = json!(profiles).to_string();
        let service = Service::listing(Some(profiles));
        let setup = tempfile::tempdir().unwrap();
        let (_pane, _, cx) = page(&service, &setup, &[], cx);
        let seen = [TERMINAL, BUSY].map(|selector| shows(selector, cx));
        assert_eq!(
            seen,
            [TERMINAL, BUSY].map(|one| said == Some(one)),
            "{case}"
        );
        assert_eq!(shows("join-look-again", cx), said.is_some(), "{case}");
        assert!(!shows("join-unused", cx), "{case}");
        assert_eq!(service.asked("GET /api/profiles"), reads, "{case}");
    }
}

#[gpui::test]
fn looking_again_goes_by_what_the_service_says_then(cx: &mut gpui::TestAppContext) {
    let held = || silent(json!({"unused_but_for": ["terminal"]}));
    let shown = |cx: &mut VisualTestContext| {
        ["join-held-terminal", "join-look-again", "join-unused"].map(|part| shows(part, cx))
    };
    for (then, expected) in [
        (unused(json!({})), [false, false, true]),
        (held(), [true, true, false]),
        (silent(json!({})), [false, false, false]),
    ] {
        let service = Service::listing(Some(vec![held()]));
        let setup = tempfile::tempdir().unwrap();
        let (_pane, _, cx) = page(&service, &setup, &[], cx);
        assert_eq!(shown(cx), [true, true, false]);
        service.state.lock().unwrap().profiles = Some(vec![then.clone()]);
        // Not by itself.
        settle(cx);
        assert_eq!(service.asked("GET /api/profiles"), 1);
        click("join-look-again", cx);
        assert_eq!(shown(cx), expected, "{then}");
        assert!(service.asked("GET /api/profiles") > 1);
    }
}

#[gpui::test]
fn an_unused_profile_goes_after_a_second_yes_and_the_join_follows(cx: &mut gpui::TestAppContext) {
    let service = Service::listing(Some(vec![unused(json!({}))]));
    service.removes([removed(ID)]);
    let setup = tempfile::tempdir().unwrap();
    let (pane, capture, cx) = page(&service, &setup, &[joined_reply()], cx);

    // One press removes nothing, and it can be taken back.
    click("join-unused", cx);
    assert!(shows("join-unused-yes", cx) && !shows("join-unused", cx));
    click("join-unused-no", cx);
    assert!(shows("join-unused", cx) && !shows("join-unused-yes", cx));
    assert_eq!(service.asked(REMOVE), 0);

    click("join-unused", cx);
    click("join-unused-yes", cx);
    assert_eq!(service.asked(REMOVE), 1);
    assert!(shows("join-removed", cx));
    assert!(!shows("join-unused", cx) && !shows("join-unused-yes", cx));

    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| assert_eq!(view.joined(), Some("Team")));
    assert_eq!(read_captured(&capture).len(), 1);
}

#[gpui::test]
fn a_profile_in_use_after_all_stays_and_says_why(cx: &mut gpui::TestAppContext) {
    const FOUND: [&str; 2] = ["it has an agent, or had one", "it is busy, try again"];
    let kept = json!({"detail": {
        "code": "conflict", "message": "the profile is kept",
        "found": FOUND.map(|message| json!({"code": "other", "message": message})),
    }});
    let service = Service::listing(Some(vec![unused(json!({}))]));
    service.removes([(409, kept, None), removed(ID)]);
    let setup = tempfile::tempdir().unwrap();
    let (pane, _, cx) = page(&service, &setup, &[], cx);
    click("join-unused", cx);
    click("join-unused-yes", cx);
    let said = why(&pane, cx).expect("it says why");
    assert!(FOUND.iter().all(|found| said.contains(found)), "{said}");
    // Right under the button that was pressed, over the code's field, and once.
    let mut at = |selector| cx.debug_bounds(selector).expect(selector);
    let (yes, line) = (at("join-unused-yes"), at("join-unused-why"));
    assert!(yes.bottom() <= line.top() && line.bottom() <= at("join-code").top());
    assert!(pane.read_with(cx, |view, _| view.note.is_none()));
    // It is there, so the next start has nothing to look for.
    assert!(crate::desktop::settings::Settings::current().setup_core);
    assert!(!shows("join-removed", cx));

    // Some of it passes by itself: the same button tries again.
    click("join-unused-yes", cx);
    assert_eq!(service.asked(REMOVE), 2);
    assert!(shows("join-removed", cx));
}

#[gpui::test]
fn a_removal_without_an_answer_is_read_from_the_list(cx: &mut gpui::TestAppContext) {
    // Gone already, or gone though the answer was lost; and not gone.
    for (status, after, gone) in [
        (404, vec![], true),
        (500, vec![], true),
        (500, vec![unused(json!({}))], false),
    ] {
        let service = Service::listing(Some(vec![unused(json!({}))]));
        service.removes([(status, json!({}), Some(after))]);
        let setup = tempfile::tempdir().unwrap();
        let (pane, _, cx) = page(&service, &setup, &[], cx);
        click("join-unused", cx);
        click("join-unused-yes", cx);
        assert_eq!(shows("join-removed", cx), gone, "{status}");
        assert_eq!(shows("join-unused-yes", cx), !gone, "{status}");
        assert_eq!(why(&pane, cx).is_some(), !gone);
    }
}

/// The answer is lost, and Core still has the profile as failed, which it is
/// while it is being removed: that is followed until it is gone, served again, or
/// too long like that.
#[gpui::test]
fn a_removal_still_under_way_is_followed_to_its_end(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The folder is still being moved.";
    let failed = || {
        json!({
            "state": "failed", "profile_id": ID, "display_name": "Work",
            "code": "start_failed", "reason": WHY,
        })
    };
    let served = || unused(json!({}));
    for (looks, last, gone, said) in [
        (2, vec![], true, None),
        (
            2,
            vec![served()],
            false,
            Some("Work wasn\u{2019}t removed. Try again."),
        ),
        // As long as the page follows it, in Core's own words.
        (0, vec![failed()], false, Some(WHY)),
    ] {
        let service = Service::listing(Some(vec![served()]));
        service.state.lock().unwrap().looks = (0..looks).map(|_| vec![failed()]).collect();
        service.removes([(500, json!({}), Some(last))]);
        let setup = tempfile::tempdir().unwrap();
        let (pane, _, cx) = page(&service, &setup, &[], cx);
        click("join-unused", cx);
        click("join-unused-yes", cx);
        // It looked again as often as Core had it as failed.
        assert!(service.asked("GET /api/profiles") > looks + 1);
        assert_eq!(service.asked(REMOVE), 1, "it is never sent again by itself");
        assert_eq!(shows("join-removed", cx), gone);
        assert_eq!(shows("join-unused-yes", cx), !gone);
        assert_eq!(why(&pane, cx).as_deref(), said);
    }
}

#[gpui::test]
fn first_run_offers_no_removal_and_asks_for_no_list(cx: &mut gpui::TestAppContext) {
    let service = Service::listing(Some(vec![unused(json!({}))]));
    let setup = tempfile::tempdir().unwrap();
    crate::desktop::tests::allow_external_wakes(cx);
    let (client, _) = fake_setup_cli(setup.path(), &[]);
    let client = client.with_core_dir(service.dir.path());
    let (_pane, cx) =
        cx.add_window_view(|_, cx| Pane::for_first_run(client, Default::default(), cx));
    settle(cx);
    assert!(!shows("join-unused", cx));
    assert_eq!(service.asked("GET /api/profiles"), 0);
}
