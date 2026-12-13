# Setup fixtures

Agent Interface Core's own protocol fixtures, copied byte for byte, except
`first-agent-result.json`, which is this app's own, and these, which
Core's fixtures don't have yet:

| File | Source |
|---|---|
| `machine-runtimes.json` | `GET /api/profile/machines/{machine}/runtimes`, 200: another machine's tools. Core's stated contract for this route, not yet released: each item is a `agent-interface runtimes --json` item plus `sign_in` (`storage`: `present`, `missing` or `unavailable`, and an optional `message`). |
| `machine-runtimes-unreachable.json` | The same route, 503 `machine_unreachable`. |
| `machine-runtimes-not-found.json` | The same route, 404 `not_found` for a machine the profile doesn't have. |
| `machine-runtimes-older-core.json` | The same route, 503 `unavailable` naming the machine: it is reachable but runs an Agent Interface Core too old to list its tools. |
