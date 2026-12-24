use super::*;
use serde_json::json;

const OTHER: &str = "other-machine";
const ONLINE: &str = "online";
/// How the home lists an agent that its machine has not reported.
const DEFAULT: (&str, &str) = ("offline", "default");

/// A profile's home, read so rarely that a machine has reported its agents by
/// the read after the one that heard from it.
struct Home {
    silences: Silences,
    every: Duration,
    /// The machine `worker` is on.
    machine: &'static str,
    now: Instant,
}

impl Home {
    fn new() -> Self {
        Self {
            silences: Silences::default(),
            every: Duration::from_secs(65),
            machine: OTHER,
            now: Instant::now(),
        }
    }

    /// The next roster: `worker` in the state and from the source `listed`, and
    /// its machine, `state` and last seen at `minute`, when the machines could be
    /// read.
    fn roster(&mut self, listed: (&str, &str), machine: Option<(&str, u8)>) -> Snapshot {
        let mut snapshot = Snapshot::default();
        let agents = json!({"items": [{
            "name": "worker", "state": listed.0, "state_source": listed.1,
            "machine": {"id": self.machine, "name": "old name"},
        }]});
        snapshot.update(agents.to_string().as_bytes());
        let machines = machine.map(|(state, minute)| {
            let last_seen = format!("2026-01-01T00:{minute:02}:00Z");
            json!({"machines": [{
                "id": self.machine, "name": "build-box", "home": false,
                "state": state, "last_seen": last_seen,
            }]})
            .to_string()
        });
        snapshot.update_machines(machines.as_ref().map(|text| text.as_bytes()));
        self.now += self.every;
        snapshot.observed_at = Some(self.now);
        snapshot
    }

    /// What is said of `worker` after `snapshot`, read at 00:10.
    fn take(&mut self, snapshot: &Snapshot) -> Option<Silence> {
        let now = epoch_seconds("2026-01-01T00:10:00Z").unwrap();
        self.silences.read(snapshot, Some("this-machine"), now);
        self.silences.get("worker").cloned()
    }

    fn read(&mut self, listed: (&str, &str), machine: (&str, u8)) -> Option<Silence> {
        let snapshot = self.roster(listed, Some(machine));
        self.take(&snapshot)
    }

    /// `worker` proven stopped by its machine, last seen at 00:01.
    fn with_a_stopped_worker() -> Self {
        let mut home = Self::new();
        assert_eq!(home.read(("offline", "push"), (ONLINE, 1)), None);
        home
    }
}

fn away(seen: &str) -> Option<Silence> {
    Some(Silence::Away {
        machine: "build-box".into(),
        seen: Some(seen.into()),
    })
}

const UNREPORTED: Option<Silence> = Some(Silence::Unreported);

#[test]
fn an_agent_listed_by_default_has_stopped_only_once_its_machine_was_heard_since() {
    let mut home = Home::new();
    assert_eq!(home.read(("busy", "push"), (ONLINE, 1)), None);
    assert_eq!(home.read(DEFAULT, (ONLINE, 2)), UNREPORTED);
    assert_eq!(home.read(DEFAULT, (ONLINE, 2)), UNREPORTED, "not heard");
    assert_eq!(home.read(DEFAULT, (ONLINE, 3)), UNREPORTED, "just heard");
    assert_eq!(home.read(DEFAULT, (ONLINE, 3)), None, "nothing else came");
    assert_eq!(home.read(DEFAULT, (ONLINE, 4)), None);
    // It ran again, so the next time it waits again.
    assert_eq!(home.read(("busy", "push"), (ONLINE, 4)), None);
    assert_eq!(home.read(DEFAULT, (ONLINE, 5)), UNREPORTED);
}

/// A machine is heard from whenever it connects, sends a note or has news of one
/// agent, but it reports all of them only once a minute.
#[test]
fn an_agent_waits_a_whole_minute_for_its_machines_next_report() {
    let heard_for_a_minute = || {
        let mut home = Home::new();
        home.every = Duration::from_secs(1);
        assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED, "not heard");
        for second in 0..60 {
            let said = home.read(DEFAULT, (ONLINE, 2 + second / 10));
            assert_eq!(said, UNREPORTED, "heard {second} seconds ago");
        }
        home
    };
    let mut home = heard_for_a_minute();
    assert_eq!(home.read(("busy", "push"), (ONLINE, 8)), None, "it ran");

    let mut home = heard_for_a_minute();
    home.every = Duration::from_secs(6);
    assert_eq!(home.read(DEFAULT, (ONLINE, 8)), None, "it was left out");
}

/// The request for the machines can fail beside the one for the agents. Then
/// nothing says yet that the machine was heard, nor that it is the home.
#[test]
fn an_agent_listed_by_default_has_not_stopped_while_no_machines_were_read() {
    let mut home = Home::new();
    for _ in 0..2 {
        let unread = home.roster(DEFAULT, None);
        assert_eq!(home.take(&unread), UNREPORTED);
    }
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED);

    // What a machine reported itself needs no list of them.
    let mut home = Home::new();
    for listed in [("offline", "push"), DEFAULT] {
        let unread = home.roster(listed, None);
        assert_eq!(home.take(&unread), None, "{listed:?}");
    }
    // Out of reach meanwhile, it may have started the agent again.
    let unread = home.roster(("offline", "stale"), None);
    assert_eq!(home.take(&unread), None);
    let unread = home.roster(DEFAULT, None);
    assert_eq!(home.take(&unread), UNREPORTED);
    // Nor does an agent of this machine.
    let mut home = Home::new();
    home.machine = "this-machine";
    let unread = home.roster(DEFAULT, None);
    assert_eq!(home.take(&unread), None);
}

#[test]
fn an_agent_whose_machine_said_that_it_stopped_stays_stopped() {
    let mut home = Home::with_a_stopped_worker();
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), None);
}

#[test]
fn an_agent_that_stopped_on_one_machine_waits_for_the_word_of_the_next() {
    let mut home = Home::with_a_stopped_worker();
    home.machine = "next-machine";
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED, "handed over");
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED, "not heard");
    assert_eq!(home.read(DEFAULT, (ONLINE, 2)), UNREPORTED, "just heard");
    assert_eq!(home.read(DEFAULT, (ONLINE, 2)), None, "nothing else came");
}

#[test]
fn a_machine_out_of_reach_says_nothing_of_its_agents() {
    let mut home = Home::with_a_stopped_worker();
    for state in ["busy", "offline", "unknown"] {
        let said = home.read((state, "push"), ("offline", 5));
        assert_eq!(said, away("5m ago"), "{state}");
    }
    assert_eq!(home.read(DEFAULT, (ONLINE, 5)), UNREPORTED, "waits again");
    assert_eq!(home.read(("busy", "stale"), (ONLINE, 5)), away("5m ago"));
}

#[test]
fn a_missed_read_begins_only_the_waiting_anew() {
    let mut home = Home::with_a_stopped_worker();
    home.silences.missed();
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), None, "proven");

    let mut home = Home::new();
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED);
    home.silences.missed();
    // Heard before the home restarted, for all that is known.
    for _ in 0..2 {
        assert_eq!(home.read(DEFAULT, (ONLINE, 2)), UNREPORTED);
    }
    assert_eq!(home.read(DEFAULT, (ONLINE, 3)), UNREPORTED);
    assert_eq!(home.read(DEFAULT, (ONLINE, 3)), None);
}

#[test]
fn a_roster_reported_unavailable_begins_all_anew() {
    let mut home = Home::with_a_stopped_worker();
    let mut snapshot = home.roster(DEFAULT, Some((ONLINE, 1)));
    snapshot.unavailable();
    assert_eq!(home.take(&snapshot), None);
    assert_eq!(home.read(DEFAULT, (ONLINE, 1)), UNREPORTED);
}

#[test]
fn a_read_without_the_machines_changes_nothing() {
    let mut home = Home::new();
    assert_eq!(home.read(("busy", "push"), ("offline", 5)), away("5m ago"));
    let snapshot = home.roster(("busy", "push"), None);
    assert_eq!(home.take(&snapshot), away("5m ago"));

    // What it saw before is not what the home says now.
    assert_eq!(home.read(("busy", "push"), (ONLINE, 6)), None);
    let snapshot = home.roster(DEFAULT, None);
    assert_eq!(home.take(&snapshot), UNREPORTED);
    for _ in 0..2 {
        assert_eq!(home.read(DEFAULT, (ONLINE, 7)), UNREPORTED);
    }
}

#[test]
fn an_agent_at_the_home_or_here_is_as_the_home_lists_it() {
    let mut home = Home::new();
    let mut snapshot = home.roster(DEFAULT, Some(("offline", 1)));
    for at_home in [Some(true), None] {
        snapshot.machines[0].home = at_home;
        assert_eq!(home.take(&snapshot), None, "{at_home:?}");
    }
    snapshot.machines[0].home = Some(false);
    assert!(home.silences.read(&snapshot, None, 0.), "elsewhere");
    assert!(home.silences.read(&snapshot, Some(OTHER), 0.), "here");
    assert_eq!(home.silences.get("worker"), None);

    // It may never say so, and somebody has to be able to start the agent.
    snapshot.machines[0].state = MachineState::Online;
    snapshot.machines[0].last_seen = None;
    assert_eq!(home.take(&snapshot), None);
}

/// Core can also list such an agent as not known, and as stopped only once its
/// machine has reported it.
#[test]
fn an_agent_that_the_home_does_not_know_waits_for_its_machines_report() {
    const UNKNOWN: (&str, &str) = ("unknown", "default");
    let mut home = Home::with_a_stopped_worker();
    for minute in 1..4 {
        assert_eq!(home.read(UNKNOWN, (ONLINE, minute)), UNREPORTED);
    }
    assert_eq!(home.read(("offline", "push"), (ONLINE, 4)), None);
    // Its machine has reported it, and cannot say.
    assert_eq!(home.read(("unknown", "push"), (ONLINE, 5)), None);

    let mut home = Home::new();
    let unread = home.roster(UNKNOWN, None);
    assert_eq!(home.take(&unread), UNREPORTED, "no machines were read");
}

#[test]
fn a_machine_out_of_reach_is_named_with_when_it_was_last_seen() {
    let away = |seen: Option<&str>| Silence::Away {
        machine: "build-box".into(),
        seen: seen.map(Into::into),
    };
    assert_eq!(
        away(Some("5m ago")).words(),
        "build-box is out of reach, last seen 5m ago"
    );
    assert_eq!(away(None).words(), "build-box is out of reach");
}
