# Access fixtures

`agents.json` is Agent Interface Core's `GET /api/agents` reply, copied byte for
byte from its protocol crate's fixtures: each agent's place and its access
record without consequence sentences. Each `agent-role-*.json`, copied the
same way, is its reply to placing an agent in one role. `swarms.json` is Core's
`GET /api/swarms` reply at revision `3ef2aadc1`. It includes an active swarm
with an issue number and two finished swarms. Names and repositories are examples.
`agent-grant-file.json` (a grant of one file), `agent-access-schema-v3.json`
(a later schema, shown and never written) and `cleanup-notices.json` (the
`GET /api/cleanup-notices` reply) are copied the same way.

Also from that crate:

- `agent-access-commands.json` and `agent-access-ssh.json`: records with
  approved commands and with SSH sign-ins.
- `agent-access-restart-context.json`, `agent-access-restart-stopped.json` and
  `agent-access-restart-unknown.json`: records whose restart context is
  pending, of a stopped agent, and not known.
- `agent-restart-guarded-request.json` and
  `agent-restart-guarded-recovery.json`: the body of a guarded restart and the
  job it starts; `error-restart-stale-context.json` is its refusal once the
  context changed.
- `tell-expected-registration.json`: a message meant for one registration;
  `error-tell-registration-changed.json` is its refusal.
- `agent-access-extras-default.json`, `agent-access-extras-controls.json`,
  `agent-access-extras-not-present.json` and
  `agent-access-machine-offline.json`: records with the CLI extras: none
  allowed, each limit Core reports, extras a CLI does not have, and an agent
  whose machine is offline. `agent-runtime-extra-set.json` is the body that
  changes one, `error-outside-authority-runtime-extra.json` its refusal, and
  `profile-capabilities-sprint-ac.json` the `GET /api/profile` reply of a
  service that lists them.
- The same default, controls and offline records show development access
  off, waiting for restart and unavailable while saved on. Core revision
  `ff2d3a7e29e0c7fa7bdeeab957602d81c50cf936` also supplies
  `agent-access-development-on.json`, `agent-access-development-unavailable.json`,
  the PUT body `agent-development-access-set.json` and the refusals
  `error-outside-authority-development-access.json` and
  `error-development-access-unsandboxed.json`.
- `agent-access-swarm-access.json`, a record with what the agent's swarms
  begin with, and `agent-swarm-access-set.json`, the PUT body that sets it, are
  from Core's development branch, before a release has them.
- `swarm-access-running.json` is Core's example, word for word, of the
  `swarm_access` of an agent whose setting counts for its running swarms too.

`swarm-states.json` is our own: the `swarms` of such a setting, with a swarm in
each state.
