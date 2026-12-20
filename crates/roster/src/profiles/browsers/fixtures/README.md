# Browser fixtures

Agent Interface Core's named-browser contract, copied from its protocol crate's
fixtures: the replies of `GET /api/browsers` (`browsers.json`),
`GET /api/browsers/{id}` and the routes that change a browser
(`browser.json`) and `GET /api/browsers/{id}/sessions`
(`browser-sessions.json`); the bodies of `POST /api/browsers`
(`browser-create.json`), `.../save` (`browser-save.json`) and
`PUT .../policies` (`browser-policies.json`) with its refusal once the
policies changed since (`error-browser-policies-stale.json`); the push stream's
`browser.changed` event (`browser-changed*.json`); and a grant naming a
browser (`agent-grant-browser.json`). Names are examples.

For a machine's signed-in browser: the browser held, being signed in to and
with its window closed (`browser-default-held.json`,
`browser-signing-in.json`, `browser-window-closed.json`), its change event
(`browser-default-changed.json`), the requests to sign in to a site
(`browser-requests.json`) and their event (`browser-request-changed.json`),
and a release its machine has not confirmed (`browser-release-pending.json`).
