# Setup fixtures

Agent Interface Core's own protocol fixtures, copied byte for byte, except
`first-agent-result.json`, which is this app's own, and these desktop-specific
fixtures (minimal or error cases beyond Core's catalog):

| File | Source |
|---|---|
| `machine-runtimes-unreachable.json` | `GET /api/profile/machines/{machine}/runtimes` (Core's 200 is `machine-runtimes.json`), 503 `machine_unreachable`. |
| `machine-runtimes-not-found.json` | The same route, 404 `not_found` for a machine the profile doesn't have. |
| `machine-runtimes-older-core.json` | The same route, 503 `unavailable` naming the machine: it is reachable but runs an Agent Interface Core too old to list its tools. |
| `setup-event-start-service-older-core.json` | What Agent Interface Core 0.5.5, from before `start_service`, prints for it, exiting 2. |
