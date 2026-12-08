use super::*;

#[test]
fn every_plan_and_standing_is_read_and_unknown_ones_are_kept_apart() {
    for (plan, standing, pro, expiring) in [
        ("pro", "active", true, false),
        ("pro", "expiring", true, true),
        ("pro", "expired", false, false),
        ("pro_trial", "expired", false, false),
        ("owner", "active", true, false),
        ("enterprise", "active", false, false),
        ("pro", "paused", true, false),
    ] {
        let body = format!(r#"{{"plan": "{plan}", "state": "{standing}"}}"#);
        let status = Status::parse(body.as_bytes()).unwrap();
        assert_eq!(status.is_pro(), pro, "{plan} {standing}");
        assert_eq!(status.is_expiring(), expiring, "{plan} {standing}");
    }
    let unknown = Status::parse(br#"{"plan": "enterprise", "state": "paused"}"#).unwrap();
    assert_eq!(unknown.plan, Plan::Unknown);
    assert_eq!(unknown.standing, Standing::Unknown);
    assert_eq!(unknown.limits, Limits::default());
}
