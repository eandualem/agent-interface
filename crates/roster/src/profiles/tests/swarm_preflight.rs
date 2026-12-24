//! What a member of a swarm would get: read from a Core that lists it, and put
//! in rows without taking what is not known for a no.
use super::{swarm_access::connect, *};
use crate::profiles::{
    access::Failure,
    swarm_preflight::{Answer, LocalServers, Standing, Subject, SwarmPreflight},
};

const MISSING: Standing = Standing::Missing {
    with_development_access: None,
};

fn read(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn fixture() -> Value {
    read(include_str!(
        "../swarm_preflight/fixtures/swarm-preflight.json"
    ))
}

fn answer(value: &Value) -> SwarmPreflight {
    serde_json::from_value(value.clone()).unwrap()
}

/// The rows of `value`: how each stands, what it is about, and why.
fn shown(value: &Value) -> Vec<(Standing, String, Option<String>)> {
    let name = |name: Option<&str>| name.unwrap_or("?").to_owned();
    let answer = answer(value);
    let rows = answer.rows().into_iter().map(|row| {
        let subjects: Vec<_> = row
            .subjects
            .iter()
            .map(|subject| match subject {
                Subject::Tool(tool) => name(tool.called()),
                Subject::CleanBrowser(_) => "CleanBrowser".into(),
                Subject::Folder(folder) => name(folder.path.as_deref()),
                Subject::Repository(repository) => name(repository.repo.as_deref()),
                Subject::TurnOn(on) => {
                    format!(
                        "{}: {}",
                        name(on.what.as_deref()),
                        name(on.command.as_deref())
                    )
                }
                subject => format!("{subject:?}"),
            })
            .collect();
        (row.standing, subjects.join(", "), row.why.map(Into::into))
    });
    rows.collect()
}

fn row(standing: Standing, subjects: &str, why: &str) -> (Standing, String, Option<String>) {
    let why = (!why.is_empty()).then(|| why.into());
    (standing, subjects.into(), why)
}

#[test]
fn a_read_asks_for_the_agent_and_keeps_what_core_sent() {
    let refused = json!({"detail": {"code": "agent_not_found", "message": "No agent lead."}});
    let (_dir, c, server) = connect(
        "swarm_preflight_v1",
        vec![(200, fixture()), (404, refused), (200, json!([]))],
    );
    let read = c.swarm_preflight("lead", &|| true).unwrap();
    assert_eq!(read, answer(&fixture()));
    assert_eq!(read.machine.id.as_deref(), Some("5f2c9e0d1b7a4e38"));
    assert_eq!(read.machine.name.as_deref(), Some("laptop"));
    assert_eq!(read.runtime.as_deref(), Some("claude"));
    assert_eq!(read.clean_browser.localhost, Answer::No);
    let tools = read.tools.unwrap();
    assert_eq!(tools[0].version.as_deref(), Some("git version 2.50.1"));
    let repository = &read.repositories.unwrap()[0];
    assert_eq!(repository.access.as_deref(), Some("write"));
    assert_eq!(repository.from.as_deref(), Some("swarm"));

    assert!(matches!(
        c.swarm_preflight("lead", &|| true),
        Err(Failure::Refused(refusal)) if refusal.message == "No agent lead."
    ));
    assert_eq!(
        c.swarm_preflight("lead", &|| true),
        Err(Failure::Connection(Error::Invalid))
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/agents/lead/swarm-preflight "));
}

#[test]
fn a_core_that_does_not_list_it_is_not_asked() {
    let (_dir, c, server) = connect("swarm_access_v1", vec![]);
    assert_eq!(
        c.swarm_preflight("lead", &|| true),
        Err(Failure::Connection(Error::Unsupported))
    );
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn rows_go_from_what_is_missing_to_what_a_member_has() {
    let with_development_access = Standing::Missing {
        with_development_access: Some(Answer::Yes),
    };
    let not_found = "not found on a member's PATH";
    assert_eq!(
        shown(&fixture()),
        [
            row(with_development_access, "uv, Node", not_found),
            row(MISSING, "/work/handbook", "it is not there"),
            row(
                Standing::Unknown,
                "Python",
                "the machine has an older version of Core"
            ),
            row(Standing::Has, "Git", ""),
            row(Standing::Has, "CleanBrowser", ""),
            row(Standing::Has, "example/app", ""),
            row(Standing::Has, "Internet, LocalServers(Machine)", ""),
        ]
    );
}

#[test]
fn what_stops_members_comes_first_and_each_loss_has_its_own_row() {
    let mut value = fixture();
    value["confinement"] = json!({"available": false, "why": "no sandbox"});
    value["development_access"] = json!({"enabled": true, "available": false, "why": "no tools"});
    value["tools"] = json!([
        {"name": "uv", "runs": "no", "why": "not found", "with_development_access": "yes"},
        {"name": "go", "runs": "no", "why": "not found", "with_development_access": "no"},
        {"name": "rust", "label": "Rust", "runs": "no", "why": "not found"},
        {"name": "node", "runs": "no", "why": "not found", "with_development_access": "yes"},
    ]);
    value["clean_browser"] = json!({"opens": "no", "why": "not found", "localhost": null});
    value["network"] = json!({"internet": false, "localhost": "none"});
    value["folders"] = json!([]);
    value["repositories"] = json!([]);
    value["turn_on"] = json!([
        {"what": "development_access", "command": "example one", "tools": ["uv"]},
        {"what": "something_newer", "command": "example two", "tools": ["go"]},
    ]);
    let tool = |answer| Standing::Missing {
        with_development_access: Some(answer),
    };
    assert_eq!(
        shown(&value),
        [
            row(Standing::Stops, "Start", "no sandbox"),
            row(MISSING, "DevelopmentAccess", "no tools"),
            row(tool(Answer::Yes), "uv, node", "not found"),
            row(tool(Answer::No), "go", "not found"),
            row(MISSING, "Rust", "not found"),
            row(MISSING, "CleanBrowser", "not found"),
            row(MISSING, "Internet", ""),
            row(MISSING, "LocalServers(None)", ""),
            row(MISSING, "something_newer: example two", ""),
        ]
    );
}

#[test]
fn a_machine_that_is_away_is_not_known_and_lacks_nothing() {
    let away = read(include_str!(
        "../swarm_preflight/fixtures/swarm-preflight-away.json"
    ));
    let all = "Start, DevelopmentAccess, Git, uv, CleanBrowser, /work/handbook, Internet, \
               LocalServers(Unknown)";
    assert_eq!(
        shown(&away),
        [
            row(Standing::Unknown, all, "laptop did not answer"),
            row(Standing::Has, "example/app", ""),
        ]
    );
}

#[test]
fn the_networks_one_reason_stands_only_at_what_does_not_work() {
    let why = "a proxy is in the way";
    let mut value = fixture();
    value["network"] = json!({"internet": false, "localhost": "private", "why": why});
    let rows = shown(&value);
    assert!(rows.contains(&row(MISSING, "Internet", why)));
    assert!(rows.contains(&row(Standing::Has, "LocalServers(Private)", "")));
}

#[test]
fn what_no_command_turns_on_is_still_said() {
    let value = read(include_str!(
        "../swarm_preflight/fixtures/swarm-preflight-no-command.json"
    ));
    let not_found = "not found on a member's PATH";
    let tool = |answer| Standing::Missing {
        with_development_access: Some(answer),
    };
    assert_eq!(
        shown(&value)[..3],
        [
            row(tool(Answer::Yes), "uv", not_found),
            row(tool(Answer::No), "Go", not_found),
            // Development Access has a switch in the app, so no row.
            row(MISSING, "something_newer: ?", ""),
        ]
    );
}

#[test]
fn what_is_missing_or_unreadable_is_not_known_and_costs_nothing_else() {
    let mut value = fixture();
    value["tools"] = json!([
        7,
        {"runs": "yes"},
        {"name": "git", "runs": "perhaps"},
        {"name": ["uv"], "label": "uv", "runs": "yes", "version": 3},
    ]);
    value["folders"] = json!({"path": "/work"});
    value["repositories"] = json!([{"repo": null, "given": true}]);
    value["network"] = json!({"internet": "yes", "localhost": "everywhere"});
    value.as_object_mut().unwrap().remove("clean_browser");
    assert_eq!(
        shown(&value),
        [
            row(
                Standing::Unknown,
                "?, ?, git, CleanBrowser, Folders, ?, LocalServers(Unknown)",
                ""
            ),
            row(Standing::Has, "uv", ""),
            row(Standing::Has, "Internet", ""),
        ]
    );

    let empty = answer(&json!({}));
    assert_eq!(empty.network.localhost, LocalServers::Unknown);
    assert_eq!(empty.tools, None);
    assert_eq!(empty.rows().len(), 1);
}

#[test]
fn development_access_that_does_not_apply_is_not_the_same_as_not_known() {
    let tool = |tool: Value| answer(&json!({"tools": [tool]})).tools.unwrap()[0].clone();
    for (sent, answer) in [
        (json!("yes"), Some(Answer::Yes)),
        (json!(false), Some(Answer::No)),
        (json!("unknown"), Some(Answer::Unknown)),
        (json!("later"), Some(Answer::Unknown)),
        (json!(null), None),
    ] {
        let tool = tool(json!({"name": "uv", "with_development_access": sent}));
        assert_eq!(tool.with_development_access, answer);
    }
    assert_eq!(tool(json!({"name": "uv"})).with_development_access, None);
}
