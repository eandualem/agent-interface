//! A quiet profile. Keep its streams alive without inventing changes.

use super::*;

/// The reads a bound workspace makes even with just a terminal open.
/// Some of these require a specific reply instead of an empty page.
pub(super) fn read(served: &Served, path: &str) -> Option<Value> {
    let profile = &served.profile;
    let (id, name, _, _) = &machines_for(served)[0];
    let machine = json!({"id": id, "name": name, "home": true, "state": "online"});
    Some(match path {
        "/health" => json!({"status": "ok", "version": "0.5.9"}),
        "/api/profile" => {
            let mut reply = profile.served();
            reply["capabilities"] =
                json!(["conversations_changed_v1", "default_account_switch_v1"]);
            reply["machine"] = machine;
            reply
        }
        "/api/profile/machines" | "/api/status/services" => json!({"machines": [machine]}),
        "/api/profile/join-requests" => json!({"requests": []}),
        "/api/presence" => json!({"state": "active", "set_at": "2026-11-28T22:15:00Z"}),
        "/api/peer-connections" => json!({
            "local_id": profile.instance, "invitations": [], "connections": [], "pending_reviews": 0
        }),
        "/api/runtime-accounts/attention" => json!({
            "revision": 1, "total": 0,
            "by_machine": [{"machine_id": id, "attention_count": 0, "online": true}]
        }),
        "/api/runtime-accounts" => json!({
            "schema_version": 1, "contract_version": 3, "machine": id, "machine_name": name,
            "revision": 1, "config_revision": 1,
            "runtimes": [], "agents": [], "attention_count": 0
        }),
        _ => return None,
    })
}

/// The connection was logged at hello. Count subsequent payloads separately
/// so a measurement can start and end while the reader stays connected.
pub(super) fn hold(
    mut stream: UnixStream,
    log: &Mutex<File>,
    served: &Served,
    target: &str,
    once: bool,
) -> io::Result<()> {
    const HEARTBEAT: &[u8] = b": heartbeat\n\n";
    if once {
        return Ok(());
    }
    loop {
        thread::sleep(Duration::from_secs(15));
        stream.write_all(HEARTBEAT)?;
        let frame = json!({
            "monotonic_ns": monotonic_ns(), "profile": served.profile.id,
            "stream": target, "frame": "heartbeat", "bytes": HEARTBEAT.len()
        });
        append(log, &frame)?;
    }
}
