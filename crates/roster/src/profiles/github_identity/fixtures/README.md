# GitHub identity fixtures

Agent Backbone's own fixtures for who agents act as on GitHub, copied byte for
byte from its protocol crate (`crates/protocol/fixtures`): the profile's default
(`github-identity*.json`) and the body that sets it
(`github-identity-set-default.json`), one agent's `github` field and the reply
to setting or clearing it (`agent-github.json`) with the body that sets it
(`agent-github-set.json`), the agents list carrying the field (`agents.json`),
and the two `github.identity.changed` frames (`stream-*.json`). The secrets
list with the gate's problems is under `../secrets/fixtures`
(`secrets-gate-identity*.json`).
