# Access fixtures

`agents.json` is Agent Interface Core's `GET /api/agents` reply, copied byte for
byte from its protocol crate's fixtures: each agent's place and its access
record without consequence sentences. Each `agent-role-*.json`, copied the
same way, is its reply to placing an agent in one role. `swarms.json` is a `GET /api/swarms`
reply grouping agents. Names and repositories are examples.
`agent-grant-file.json` (a grant of one file), `agent-access-schema-v3.json`
(a later schema, shown and never written) and `cleanup-notices.json` (the
`GET /api/cleanup-notices` reply) are copied the same way.
