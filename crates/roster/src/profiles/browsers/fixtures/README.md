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
