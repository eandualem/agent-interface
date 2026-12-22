use super::*;
use agent_interface_roster::views::{
    Span,
    bound::{self, Request},
};

fn prefix(path: &'static str, reply: Value) -> Step {
    Step {
        prefix: true,
        ..Step::get(path, reply)
    }
}

#[test]
fn optional_enrichment_binding_refusals_discard_the_whole_general_view() {
    let roster = json!({"items":[{"name":"worker"},{"name":"scout"},{"name":"later"}]});
    for request in [
        Request::Skills,
        Request::Policies,
        Request::Activity(Span::Hour),
    ] {
        let mut steps = match request {
            Request::Skills => vec![
                Step::get("/api/skills", json!({"items":[]})),
                Step::get("/api/agents", roster.clone()),
                Step::get("/api/skills/preview/worker", json!({})),
                Step::get("/api/skills/preview/scout", json!({})),
            ],
            Request::Policies => vec![
                Step::get("/api/agents", roster.clone()),
                Step::get("/api/agents/worker/instructions", json!({"sources":[]})),
                Step::get("/api/agents/scout/instructions", json!({"sources":[]})),
            ],
            Request::Activity(_) => vec![prefix("/api/agents/states?since=", json!({}))],
            _ => unreachable!(),
        };
        steps.last_mut().unwrap().reply =
            Some((409, json!({"detail":{"code":"binding_mismatch"}})));
        let (_dir, connection, server) = provider("a", steps);
        let read = bound::read(&connection, &request, &|| true);
        assert_eq!(
            read.result,
            Err(bound::Error::Connection(Error::BindingMismatch))
        );
        server.join().unwrap();
    }
}
