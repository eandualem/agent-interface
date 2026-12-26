//! Access from the lead is shown separately from the member's own choices.
use super::*;

const REPO: &str = "example/handbook";
const AWAY: &str = "The machine is away.";
const MAY: &str = "It may have the following access.";
const LEAD: &str = "access-swarm-lead";

fn member() -> Value {
    let mut now = record();
    now["development_access"]["enabled"] = json!(false);
    now["execution_access"]["reach"]["items"] = json!([
        {"repo":"example/shop","source":"own_repository","access":"write"},
        {"repo":REPO,"source":"grant","access":"read_issues"}
    ]);
    now["from_swarm_access"] = json!({
        "agent":"reviewer", "development_access":true,
        "grants":[
            {"kind":"folder","path":"/work/docs","access":"read","machine_name":"desk"},
            {"kind":"repository","repo":REPO,"access":"read_issues","ending":true}
        ]
    });
    now
}

fn page(cx: &mut gpui::TestAppContext, label: &str, now: &Value) -> AccessHarness {
    let core = FakeCore::start_listing(
        label,
        &[
            "development_access_v1",
            "swarm_access_v1",
            "swarm_access_running_v1",
        ],
    );
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |_| {});
    h.visual.simulate_resize(gpui::size(px(1100.), px(1600.)));
    h.agents_json["items"][0]["role"] = json!("swarm_member");
    h.agents_json["items"][0]["tags"] = json!(["swarm:docs"]);
    serve(&mut h, now);
    h.read_list();
    h.read_worker();
    h
}

#[gpui::test]
fn from_swarm_access_is_read_only_and_not_a_pending_restart(cx: &mut gpui::TestAppContext) {
    let mut h = page(cx, "member-access", &member());
    h.open_fold(agents::Fold::GitHub);
    assert_eq!(h.lines("/work/docs"), 1);
    assert_eq!(h.lines("Revocation pending"), 1);
    assert_eq!(h.lines(REPO), 1);
    assert_eq!(h.lines("example/shop"), 1);
    assert!(!h.drawn(ROW) && !h.drawn(SWITCH));
    h.open_fold(agents::Fold::Development);
    assert_eq!(h.lines("Saved off. On in the running session."), 1);
    assert!(!h.drawn("access-restart-apply"));
    h.window
        .read_with(&h.visual, |pane, _| {
            let access = pane.agent_access("worker").unwrap();
            assert!(
                super::super::super::development::summary(&access, false)
                    .note
                    .is_none()
            );
        })
        .unwrap();
    let cursor = h.core.request_cursor();
    h.click(LEAD);
    h.settle();
    assert_eq!(h.lines("reviewer"), 1);
    assert!(changes_sent(&h, cursor).is_empty());
    h.finish();
}

#[gpui::test]
fn from_swarm_access_survives_only_the_list_and_distinguishes_unknown_from_missing(
    cx: &mut gpui::TestAppContext,
) {
    let mut now = member();
    now["from_swarm_access"]["agent"] = json!("absent");
    now["from_swarm_access"]["unknown"] = json!(AWAY);
    let mut h = page(cx, "member-away", &now);
    h.read_list();
    assert_eq!(
        (h.lines(MAY), h.lines(AWAY), h.lines("Revocation pending")),
        (1, 1, 1)
    );
    assert!(!h.drawn(LEAD));
    now["from_swarm_access"] =
        json!({"agent":"absent","development_access":false,"grants":[],"unknown":AWAY});
    serve(&mut h, &now);
    h.read_worker();
    assert_eq!((h.lines(MAY), h.lines(AWAY)), (0, 1));
    const BROKEN: &str = "What it has from its swarm couldn't be read.";
    now["from_swarm_access"] = Value::Null;
    serve(&mut h, &now);
    h.read_worker();
    assert_eq!(h.lines(BROKEN), 1);
    now.as_object_mut().unwrap().remove("from_swarm_access");
    serve(&mut h, &now);
    h.read_worker();
    assert_eq!(h.lines(BROKEN), 0);
    h.finish();
}
