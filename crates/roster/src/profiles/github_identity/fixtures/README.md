# GitHub identity fixtures

Agent Interface Core's own fixtures for who agents act as on GitHub, from its
protocol crate (`crates/protocol/fixtures`). These are copied byte for byte:
the profile's default (`github-identity*.json`, the App's state in
`github-identity-{connected,suspended,uninstalled,unknown}.json`) and the body that sets it
(`github-identity-set-default.json`), one agent's `github` field and the reply
to setting or clearing it (`agent-github.json`) with the body that sets it
(`agent-github-set.json`), and the two `github.identity.changed` frames
(`stream-*.json`). The secrets list with the gate's problems is under `../secrets/fixtures`
(`secrets-gate-identity*.json`).
