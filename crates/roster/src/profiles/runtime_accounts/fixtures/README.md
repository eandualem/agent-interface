# Account strategy fixtures

The strategy list, per-agent and per-CLI requests, and both strategy streams
are byte-for-byte copies of Agent Interface Core's protocol fixtures at
revision `3ef2aadc1`. The list includes each agent's strategy origin and the
machine's per-CLI strategies.

The three `compat-052-*.json` files preserve the earlier list, agent requests
and stream from Agent Interface revision `49fbd62`. These local fixtures cover
Core 0.5.2, which is older than the app accepts now, including `stop_and_wait`
and responses without strategy origins or per-CLI rows. Keep them separate when
refreshing the current Core fixtures.

`sign-in-choose-plan.json` is the reply that asks for a plan, word for word as
Core's contract for the plan choice gives it, written before a Core that
sends it.
