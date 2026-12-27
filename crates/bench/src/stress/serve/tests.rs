use super::*;

#[test]
fn frozen_roster_stays_idle_across_list_and_detail_reads() {
    let profile = Profile {
        id: "000000000001".into(),
        instance: "00000000000000000000000000000001".into(),
        machine: "0000000000000001".into(),
        protocol: 2,
    };
    let workload = Workload {
        freeze: true,
        agents: 10,
        ..Workload::default()
    };
    let core = Served::with_workload(profile, 0, 0, 1, workload, &|| Ok(())).unwrap();
    let list = || core.respond_reply("GET", "/api/agents").body;
    let first = list();
    let roster: Value = serde_json::from_slice(&first).unwrap();
    let agents = roster["items"].as_array().unwrap();
    assert_eq!(agents.len(), 10);
    for agent in agents {
        assert_eq!(agent["state"], "idle");
        assert_eq!(agent["machine"]["id"], core.profile.machine);
        assert_eq!(agent["background"], json!({"running": 0, "queued": 0}));
        let path = format!("/api/agents/{}", agent["name"].as_str().unwrap());
        let detail = core.respond_reply("GET", &path);
        let record: Value = serde_json::from_slice(&detail.body).unwrap();
        assert_eq!(&record, agent);
    }
    assert_eq!(list(), first);
}
