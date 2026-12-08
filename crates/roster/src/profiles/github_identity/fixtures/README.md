# GitHub identity fixtures

Agent Backbone's own fixtures for who agents act as on GitHub, from its
protocol crate (`crates/protocol/fixtures`). These are copied byte for byte:
the profile's default (`github-identity*.json`) and the body that sets it
(`github-identity-set-default.json`), one agent's `github` field and the reply
to setting or clearing it (`agent-github.json`) with the body that sets it
(`agent-github-set.json`), and the two `github.identity.changed` frames
(`stream-*.json`). The agents list carrying the field (`agents.json`) is an
earlier copy: its access fields have the earlier shape (`mode`, `grants`,
`ceiling` and `reach`), from before the current access schema
(`access_schema_version`, `access_revision`, `execution_access`,
`target_scope` and `capabilities`). The secrets list with the gate's problems is under `../secrets/fixtures`
(`secrets-gate-identity*.json`).
