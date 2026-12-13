# GitHub setup fixtures

Agent Interface Core's own fixtures for setting up the profile's GitHub App and the
owner's GitHub sign-in, from its protocol crate (`crates/protocol/fixtures`),
copied byte for byte: each setup attempt state, start and confirm bodies,
refusals and conflicts (`github-bot-setup-*.json`), the verify request and
report, the personal sign-in's start, outcomes and refusals
(`github-signin-*.json`), and the `github.bot_setup.changed` frame
(`stream-github-bot-setup-changed.json`). Core's guide to them is its
`crates/protocol/fixtures/github-setup.md`. The App-state identity replies are
under `../github_identity/fixtures` (`github-identity-{connected,suspended,uninstalled,unknown}.json`).
