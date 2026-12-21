# Connections between independent profiles

The local profile home owns these records. Its owner reads them on the
profile socket. The identity in `local_id` is shareable. Compare peer
fingerprints out of band before accepting. A peer's display name is
self-reported. All directions are relative to the profile receiving the
API call. Each accepted pair starts with both gates in review.

The following routes specify the client contract for the serving
implementation. The portable protocol fixtures can be consumed independently.

| Method and path | Request | Successful result |
| --- | --- | --- |
| GET /api/peer-connections | — | For the owner, Overview with identity, outstanding and recently closed invitations, accepted generations, pending review count, the local orchestrator, or null while none is set, and whether the relay admits the profile (`relay`); for the orchestrator named in `peer_connections.orchestrator`, OrchestratorConnections, only the connected generations |
| POST /api/peer-connections/requests | Invite | Invitation with its stable request ID |
| GET /api/peer-connections/requests/{request_id} | — | Invitation and its latest answer, including declined or expired outgoing requests |
| DELETE /api/peer-connections/requests/{request_id} | — | 204; only a request declined, expired or withdrawn |
| POST /api/peer-connections/requests/{request_id}/answer | Answer | Answered invitation and any established generation |
| POST /api/peer-connections/requests/{request_id}/withdraw | Empty | Invitation this profile sent, now `withdrawn`, its `delivery` null |
| PATCH /api/peer-connections/peers/{peer_id} | Rename | Renamed, `{peer_id, local_name}`: the owner's own name for that profile as it is kept, or null once cleared |
| GET /api/peer-connections/{generation} | — | Connection with both gate settings |
| DELETE /api/peer-connections/{generation} | — | 204; only a `disconnected` connection, with its request, messages, shares and history |
| PATCH /api/peer-connections/{generation}/gates | SetGate | Connection after applying one direction |
| GET /api/peer-connections/{generation}/history | — | History page |
| GET /api/peer-connections/reviews | — | ReviewPage with local queue arrival times |
| POST /api/peer-connections/{generation}/messages | Submit | Message waiting for review, or passed; only the orchestrator named in `peer_connections.orchestrator` may send |
| POST /api/peer-connections/{generation}/messages/{message_id}/review | ReviewDecision | Updated immutable Message |
| POST /api/peer-connections/{generation}/disconnect | Empty | Connection after local revocation |
| POST /api/peer-connections/{generation}/shares | ShareRequest | Share, queued to leave at once; only the owner shares |
| GET /api/peer-connections/{generation}/shares | — | SharePage, newest first, both directions |
| GET /api/peer-connections/{generation}/shares/{share_id} | — | ShareDetail, with its content while this home holds it |
| GET /api/peer-connections/{generation}/shares/{share_id}/content | — | The content's bytes as they were sent, the bytes `content_sha256` covers, as a file for either kind: `application/octet-stream`, `Content-Disposition: attachment`, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox`, `Content-Length`; refused as the share's own route refuses, and 404 `not_found` with reason `no_content` when this home holds none. A byte body, so no JSON fixture |
| POST /api/peer-connections/{generation}/shares/{share_id}/review | ShareDecision | Share from the peer, kept or declined |
| DELETE /api/peer-connections/{generation}/shares/{share_id} | — | 204; only an incoming share kept or ended |
| POST /api/peer-connections/{generation}/shares/{share_id}/keep-as | KeepShareAs | ShareKept, `{kind, record}`: 201 with the revision of the Document or Sheet it made, 200 with that same revision when the share was kept as one before |

The overview includes retained declined, expired and withdrawn requests so a second client can discover their outcome by ID after a reload.

Static route segments take precedence over generation IDs. For the three
paged reads, omit `before` for the newest page. Supply the returned opaque
`older` cursor as `before` for the next page in the same view. Items appear
oldest first within history and review pages, newest first on share pages.
A null cursor marks the oldest page. Sending the
same mutation again uses its original `x-agent-interface-request-id`. A stale
generation or already decided review cannot authorize another delivery.

| Operation | JSON body |
| --- | --- |
| Invite | `{"peer_id":"<shareable ID>"}`, optionally with `"local_name":"<name>"` |
| Answer invitation | `{"action":"accept"}`, optionally with `"local_name":"<name>"`, or `{"action":"decline"}` |
| Rename a profile | `{"local_name":"<name>"}`, or `{"local_name":null}` to clear the name |
| Withdraw a request | none |
| Set one gate | `{"direction":"incoming","policy":"auto"}` |
| Submit a message, as the orchestrator | `{"text":"Is the staging build ready?"}` |
| Submit a revised draft, as the orchestrator | `{"text":"Is version 2 ready?","revises":"<message ID>"}` |
| Review either direction | `{"action":"pass"}` or `{"action":"decline"}` |
| Request revision of outgoing draft | `{"action":"ask_to_revise","note":"Please include the version."}` |

An agent without the orchestrator role is refused the read of
`GET /api/peer-connections` by the authority table, with 403
`outside_authority`, its `detail.action` `peer_connection.read` and no
`detail.reason`. A top-level orchestrator that is not the one set is
refused it with the same error and its `detail.reason` `sending_off` or
`not_orchestrator`, as for a submission below.

A refused submission stores nothing, and its error's `detail.reason` says
why:

| Reason | Error | When |
| --- | --- | --- |
| `sending_off` | 403 `outside_authority` | No orchestrator is set |
| `not_orchestrator` | 403 `outside_authority` | The caller is not the orchestrator set |
| `empty_message` | 422 `invalid_request` | The text is empty or only whitespace |
| `message_too_large` | 422 `invalid_request` | The text is over 16 KiB of UTF-8 |
| `control_characters` | 422 `invalid_request` | The text holds a control character other than a line break or tab, a bidirectional control or mark, a line or paragraph separator, or a tag character |
| `not_connected` | 409 `conflict` | No connected generation has this ID |
| `rate_limited` | 429 `rate_limited` | The connection took 30 messages in the last minute |
| `mailbox_full` | 409 `conflict` | 256 outgoing messages, or 4 MiB of them, wait for review or for a confirmed upload; messages the relay holds for the peer are not counted |
| `revised_unknown` | 422 `invalid_request` | No message has the ID in `revises` |
| `revised_other_connection` | 422 `invalid_request` | The message in `revises` belongs to another generation |
| `revised_incoming` | 422 `invalid_request` | The message in `revises` is incoming |
| `revision_not_requested` | 409 `conflict` | The draft in `revises` is not `revision_requested` |
| `already_revised` | 409 `conflict` | Another draft already revises the draft in `revises` |

A `rate_limited` refusal carries `retry_after` in `detail`, and the same
value in the `Retry-After` header: the whole seconds, at least 1, until
the oldest of those messages leaves the minute and a slot opens.

Each generation can also hold up to 256 incoming messages for review.
While that queue is full, the receiving home records each new message
that needs review as `declined` in history and sends a confirmed
`declined` receipt. The receipt does not distinguish a full queue from
an owner's decline. Messages that pass automatically need no review slot.

A refused review decision changes nothing:

| Reason | Error | When |
| --- | --- | --- |
| — | 404 `not_found` | No message of this generation has this ID |
| — | 409 `conflict` | The message does not wait for this decision: it was decided, its connection is not connected, or its direction does not take it |
| — | 409 `conflict` | A revision is asked for while no registered orchestrator is set in `peer_connections.orchestrator` to take the note, or the one set changed meanwhile |
| `note_too_large` | 422 `invalid_request` | The revision's note is over 16 KiB of UTF-8 |
| `control_characters` | 422 `invalid_request` | The revision's note holds a character a message may not hold, as for a submission |

Passing freezes the reviewed bytes. Asking for revision closes the original
draft. Its replacement gets a new message ID and passes the outgoing gate
again. Messages already awaiting a decision stay in review when the owner
switches to automatic mode.

The orchestrator names the draft it replaces in `revises`: the message ID
the revision's note names. The replacement's `revises` keeps that ID and
its `revision` counts the drafts, 1 for a first draft. Both stay on this
profile: the peer receives only the text of the draft that passed.

A message's `local_agent` is the local orchestrator that submitted an
outgoing message, or the agent an incoming message was handed to, absent
until it was. `decided_at` is when the local owner passed, declined or
asked for a revision. It is absent while the message waits, on an automatic
pass and when this home declines an incoming message at capacity.
Every one of these fields is absent on records written
before a home had them.

A history page also carries `events`: the connection's `connected`,
`gate_changed` (with `direction`, `from` and `to`), `revision_requested`
(with `message_id` and `note`), `disconnect_requested` (by the local
owner), `relay_forgot` (the relay no longer knew the connection) and
`disconnected` events, each with an `id` and its `at` time, in
the page's span, oldest first. The newest page holds the events at or after
its oldest message; an older page those before the newer page's oldest
message and at or after its own; the oldest page also every earlier one.
A generation without messages has all its events on its one page. Each
event is on exactly one page. An event a client does not know reads as
`unknown`. `events` is absent when a page has none.

Events within a page are oldest first, as items are. A client places an
event among the messages by comparing its `at` with their `submitted_at`:
an event whose `at` equals a message's `submitted_at` goes after that
message, as the span rule does. An event's `at` and an outgoing message's
`submitted_at` are this home's clock; an incoming message's `submitted_at`
is the sender's, within the clock-skew bound, so an incoming message and
an event close together may order either way by up to that skew.

When a peer has not supplied a name, use its fingerprint as the label. A client can render the pending badge from the overview without opening a
review. Open the stream and receive `hello` before fetching the initial snapshot. Keep the cursor from the hello frame until a later event supplies a newer cursor. On reconnect, resume from the most recent cursor. A reconnect without a cursor requires a fresh snapshot after hello. If a change arrives during that fetch, refresh again after it returns. On `peer.connections.changed` or stream resync, refresh the open
views and the badge. An incoming message's expiry recorded while the
orchestrator's queue drains or its inbox is read is announced by the next
dispatch pass, up to 15 seconds after it is recorded. The shared stream carries an empty object. Text, IDs
and decisions are read through the owner-authorized endpoints.

- [Overview](peer-overview.json) includes a peer, an incoming request and the badge.
  Its `relay` says whether the relay serves the profile:
  `{"state": "ok", "note": null, "code": null}` while it does, has not been asked, or no
  relay is set; otherwise `licence_required`
  ([fixture](peer-overview-relay-licence-required.json)), also while a relay is set and the
  machine has no licence to present, `licence_revoked`
  ([fixture](peer-overview-relay-licence-revoked.json)), `identity_limit`
  ([fixture](peer-overview-relay-identity-limit.json)), `unreachable`
  ([fixture](peer-overview-relay-unreachable.json)) while no relay answered the home's
  last request, with no answer at all or one that is not a relay's, as a proxy's error
  page, or `refused` ([fixture](peer-overview-relay-refused.json)) while it
  answers and refuses the home's requests for a reason other than the licence. `note` is
  one plain sentence for the owner saying what stands and what to do, which
  `agent-interface status`, `agent-interface doctor` and `agent-interface connections list` print too. `code`
  is the relay's refusal code the state stands on: the state's own name for the three
  licence states, `unauthorized` or `internal` under `refused`, and null for `ok` and
  `unreachable`. A refusal of one envelope, such as `rate_limited` or `mailbox_full`,
  changes nothing here. The home keeps it in memory and announces a change of state, code
  or note with `peer.connections.changed`, once however many requests fail the same way.
  A state this client does not know reads as `unknown`; show its note.
- A pending request this profile sent carries `delivery`, how far it is on its way to
  the relay: `{"state": "sending", "code": null, "retry_at": null}` before a first try
  ends, `retrying` with the relay's refusal code, or `unreachable` when no relay
  answered, in `code` and the time the next try is due in `retry_at`, and `sent` once the
  relay holds it for the other profile ([action exchanges](peer-actions.json):
  `requester_retrying_refused`, `requester_retrying_unreachable`, `requester_sent`).
  `delivery` is null on a request received and on one that no longer waits for an
  answer. A change of `state` or `code` is announced with `peer.connections.changed`; a
  later try that fails the same way moves `retry_at` without one, so a `retry_at` in the
  past means another try is under way or due. A state this client does not know reads
  as `unknown`.
- Only an `expired` request can carry `ended`, both in the overview and by request ID.
  Its `reason` is `lapsed` when the deadline passed, `superseded` when another request
  between the profiles took its place, or `refused` when the relay permanently refused
  the request. Only `refused` can carry a `code`, currently only `payload_too_large`.
  All other refusals look alike. Show an unfamiliar reason as “ended”.
  Older requests without evidence omit `ended`, as do pending, accepted, declined
  and withdrawn requests. A late answer replaces the expiry and removes `ended`.
  See `requester_after_expiry`, `requester_superseded` and `requester_after_refusal`
  in the [action exchanges](peer-actions.json).
- Withdrawing a request ([action exchanges](peer-actions.json): `withdraw`) ends one
  this profile sent while it waits for its answer, and needs neither Pro nor a relay. It
  takes no body and answers the invitation as `withdrawn`. The other profile's copy
  becomes `withdrawn` too once its home hears (`recipient_after_withdraw`), if the
  request had reached the relay; one that never left ends unseen there. A request
  accepted on the other side while it was withdrawn forms no connection: the accepted
  generation ends `disconnected` there. The same profile can be asked again at once. An
  unknown request is 404 `not_found`; one received, answered, withdrawn already or
  lapsed is 409 `conflict`, so a repeat changes nothing and is refused.
- The owner removes what ended from this home's list
  ([action exchanges](peer-actions.json): `remove_refusals`). Both routes take no body,
  answer 204 with none, need neither Pro nor a relay, and publish
  `peer.connections.changed`; a repeat, like any unknown ID, is 404 `not_found` with
  reason `unknown`, and nothing reads under the ID after.
  `DELETE /api/peer-connections/requests/{request_id}` removes a request that was
  declined, expired or withdrawn, with its key material. One that still waits is 409
  `conflict` with reason `pending`: decline or withdraw it first. An accepted one is 409
  with reason `accepted`, always: it goes with its connection. Removing is local, with
  one exception a client needs no flag for: a lapsed request this profile sent
  (`direction` `outgoing`, `state` `expired`) is also withdrawn at the relay, since an
  acceptance sent just before it lapsed could still be on its way. Whether or not that
  withdrawal is owed, a removed request can no longer be accepted: this home takes no
  answer to it, and a connection the other home made of it ends `disconnected` there.
  `DELETE /api/peer-connections/{generation}` removes a `disconnected` connection with
  the request that formed it, its messages, events, shares and keys. One that is
  `connected` or `revocation_pending` is 409 with reason `not_disconnected`. Nothing is
  sent to the other profile, whose own copy stays. A Document or Sheet kept from one of
  its shares stays, and the share its `origin` names then reads 404; a message already
  handed to the orchestrator's queue stays too. The owner's name for the other profile
  goes with the last request or connection this home holds with it.
- A request carries `requested_at`, when this home sent or received it, and
  `answered_at`, when this home recorded it accepted, declined or withdrawn: on the home
  whose owner answered or withdrew, when the owner did; on the other, when it heard.
  `answered_at` is null while the request is pending and once it expired, and on a
  request declined or withdrawn before a home kept the time.
- The owner names another profile with `PATCH /api/peer-connections/peers/{peer_id}`
  ([action exchanges](peer-actions.json): `rename`, `rename_cleared`). The name is kept
  by that profile's connection ID, on this home alone: nothing of it is sent, and it
  needs neither Pro nor a relay. Every request and connection with that profile then
  carries it as `local_name`, beside the `display_name` the profile gave, which does
  not change; a client shows `local_name` in its place when it is not null. The name
  outlives a disconnect, so a new request or connection with the same profile shows it
  at once, and goes once this home keeps no request or connection with that profile. `local_name` is required in the body: a string sets the name, without the
  space around it, and null, or a string with nothing left, clears it. A name holds at
  most 80 characters, and no control, format, private-use or unassigned character and
  no line break, as a display name; any other is 422 `invalid_request`, as is a body
  without the field. A connection ID this home holds no request or connection with,
  or a path that is no connection ID, is 404 `not_found`. An Invite and an accepting
  Answer may carry `local_name` too (`accept`): it is set the same way in the step
  that takes the request or the acceptance, a name that cannot be kept refuses the
  whole call with nothing sent, and absent or null leaves the name as it is. Each
  change of a name is announced with `peer.connections.changed`. `local_name` is
  always present on a request and a connection, as a string or null. The
  orchestrator's read of its connections carries no `local_name`, and a message
  handed to it still names the profile by its `display_name`.
- A connection carries `last_message_at`, the newest `submitted_at` of its history in
  either direction, null while it has no message; `ended_at`, when this home first
  recorded it no longer `connected`, which stays as it goes from `revocation_pending` to
  `disconnected`; and `ended_by`, who ended it: `local` when this profile's owner
  disconnected, `peer` when the other profile's owner disconnected or withdrew a request
  this profile had accepted, and `relay` exactly when `disconnect_reason` is
  `relay_forgot`. `ended_at` and `ended_by` are null while it is `connected`. `ended_by`
  is also null for a pair that never formed because this home's acceptance never reached
  the other profile, which no one ended, and on a connection that was `disconnected`
  before a home kept it, unless its history says its owner asked or the relay forgot it. A value this
  client does not know reads as `unknown`. The four times are RFC 3339, and all five
  fields are always present, as a value or null.
- [Orchestrator connections](peer-orchestrator-connections.json) is what the orchestrator set reads: only the connected generations, with no gates.
- [Accepted invitation](peer-invitation-accepted.json) includes the new generation.
- [History with events](peer-history-events.json) shows a whole generation on one page: connected, gate changes (one at the same millisecond as a message, so after it), a revised draft and its revision, an incoming message handed to the orchestrator, and the owner's disconnect.
- [History](peer-history.json) illustrates missing, uncertain and confirmed receipts. A relay upload or remote storage acknowledgment alone leaves the terminal receipt missing. Uncertain delivery must be reconciled before another paste. Confirmed delivery and a confirmed decline by the receiving profile have distinct outcomes.
- [Local disconnect](peer-disconnect.json) shows local revocation while remote confirmation is pending. The state changes to `disconnected` after the peer reconciles outstanding dispatch and acknowledges revocation. The disconnect body may be empty or `{}`; any other body is 422 `invalid_request`. An unknown generation is 404 `not_found`. A repeat on a `revocation_pending` or `disconnected` generation returns the connection as it stands.
- [Refused revocation](peer-disconnect-refused.json) shows a local revocation the relay refused for good, other than by expiry or by no longer knowing the connection, so the peer may not learn of it. `revocation_failure` carries the relay's code. It is present only while the state is `revocation_pending` and absent otherwise, so it disappears once the connection leaves that state.
- [Connection the relay forgot](peer-connection-relay-forgot.json) shows the whole pane of a connection that ended because the relay no longer knows it, as `connection`, `history` and `shares`: it went unused too long and the relay swept it, or the relay changed. A home learns this from the relay's answer to its own next call on the connection, so each side learns it when it next uses the connection. When the connection was `connected`, it ends `disconnected` with `disconnect_reason`: `code` `relay_forgot` and `note`, one plain sentence for the owner saying what to do, and its history gains a `relay_forgot` event followed by `disconnected`. Each is recorded once. Messages that never reached the relay, drafts pending review included, end `upload_failed` with `upload_failure.code` `generation_mismatch` and no `retry_at`; those that may have reached it end `outcome_unknown` with an `uncertain` receipt; shares in transit settle as on a disconnect. When the connection was `revocation_pending`, it ends `disconnected` with no reason: its owner already ended it. Nothing reconnects by itself: to connect again, the owners pair again with a new connection request. `disconnect_reason` is absent for every other ending. Its `code` is one of a closed set, today only `relay_forgot`: a client shows the `note` of a code it does not know and offers no action for it. The connection keeps its `connection.peer_id`, so a client may offer to request the same profile again.
- [Change event](stream-peer-connections-changed.json) uses the profile stream's cursor.


[Older history](peer-history-older.json) ends the same generation's history.
A possible dispatch still has an unknown outcome after its expiry or local
revocation. Only reconciliation can resolve it. Expired and revoked message
states require evidence that dispatch was prevented. A [later history
record](peer-revoked-message.json) shows the outgoing draft from the newest
page after local disconnect prevented its dispatch. [Pending reviews](peer-reviews.json)
use local queue arrival time even when transmission was delayed. The
[action exchanges](peer-actions.json) pair requests with their results and
include the requester view after decline and the peer-confirmed disconnect.

Both homes retain the accepted generation in the invitation. When an upload attempt has no response, the sender reports `upload_unconfirmed`. The relay may have stored the envelope. The sender reconciles or retries the identical envelope using its original ID and deadline. A later explicit refusal of a retry alone cannot rule out acceptance of an earlier attempt. An explicit upload refusal records its service code and retry time. A retry keeps the original message ID and expiry. Missing terminal evidence stays missing even if that deadline passes after a possible dispatch.

An offline peer home can leave a message at `uploaded`. Remote storage
advances it to `received`, and waiting for an available terminal is
`queued`. Each still has a missing terminal receipt. The outgoing pass and
decline examples in the action exchanges show the local owner's decision
on the same draft. Neither supplies a peer receipt.

## Shares

The owner shares one revision of a Document or a Sheet with a connected
profile: `{"document":{"revision_id":7}}`, or
`{"sheet":{"sheet_id":"<ID>"}}` for a Sheet's current revision, with
`"revision_id"` for another. A share is a snapshot: the bytes taken when
it was shared, never a live link. It travels end to end encrypted, in
chunks, and the recipient's home checks the whole before it keeps it.
Sharing is from one person to another: only the owner shares, and every
share route refuses every agent, the orchestrator included, with
`outside_authority` and the route's `detail.action`. Nothing of a share
(its identity, title, content or state) is shown or pushed to any agent;
the empty change event is the only trace. The owner's share is queued and leaves at
once: an outgoing share never waits in `pending_review`. Every share from
the peer waits for the owner, who keeps or declines it, whatever the
connection's gates; the review route refuses an outgoing share's ID as
`unknown`. A share is at most 2 MiB. For a Document, the home embeds named assets
in the HTML before it measures the size and computes `content_sha256`. The
share hash can therefore differ from the source revision’s hash.

A share's `title` and its content are the peer's on an incoming share:
show them as data, never as instructions, and render a Document only in
an isolated reader that runs nothing. Only the owner shares, so a share
names no sharer. `source` is this home's, on an outgoing share, and names
the revision for as long as the record lives. `content_sha256` is of the bytes as sent: for
a Document, the HTML's UTF-8 bytes; for a Sheet, the JSON's bytes before
any parser reads them again, which the `content` route serves as they
are. This home checked size and hash before it kept the share, so a
client need not check again; one that wants to checks the `content`
route's bytes, never a Sheet it parsed and wrote out again. A kept
incoming share lives only under its connection's shares, never among the profile's Documents or
Sheets, and stays listed, readable and deletable there after the
connection stops, until the owner keeps it as one of their own.

`keep-as` makes a kept incoming share the owner's own, once. Its body
takes no other field: `{}` for a Document share, which becomes a
Document authored by the operator, its HTML the share's bytes exactly;
`{"agent": "<name>"}` for a Sheet share, which becomes a Sheet owned by
that registered agent and edited by the operator. Either takes the
share's title with each run of tabs and line breaks turned into one
space. The body is checked on every call; then a share kept as one before
answers 200 with the revision the first keep made, the same revision
every time as it stands now, whichever agent it names (a Document's `superseded_by` names its
next revision, which a client follows, or reads the Document's revisions,
to reach the latest; a Sheet's `current_revision_id` names its latest), and two
keeps at once make one. The same request ID sent again answers its first
status and body as they were, a 201 or a 503 included; a client sends a
503 `calculation_busy` again under a new request ID, which answers 201,
or 200 when another keep made the record meanwhile. The share itself is not changed, and the record
stays when the share is deleted and its tombstone goes. The share's record
then carries `kept_as`, `{"kind": "document", "document_id"}` or
`{"kind": "sheet", "sheet_id"}`, `null` on every other share; the Document's or Sheet's record, every
revision of it, carries `origin`, `{"kind": "share", "connection":
{"peer_id", "generation"}, "share_id", "peer_name"}`, `null` on one made
here, where `peer_name` is the connection's display name when it was kept, or `null` when it had
none, never empty: the other
person's text, for presentation only. Every Sheet range, the queued feedback
context and the `X-Agent-Interface-Sheet-Origin` export header carry this same
value. Agents can read `origin`. No agent reads `kept_as`. Neither is ever accepted in a request,
and a client that does not know a `kind` shows neither. Documents and Sheets cannot be deleted or archived today, so the record
a keep answers with always opens; keep-as never answers with one that does
not. If removal is ever added, removing the record drops its keep: the
share's `kept_as` reads `null` again, and the next keep makes a new record.

A Sheet's content is `{"workbook": <Workbook>, "results": [{"tab_id",
"cells": [{"row_id", "column_id", "value", "display"}]}]}`: the workbook
as the sender stored it, and values with how the sender's home showed
them. Every number, boolean or date input has exactly one, its own input,
or the share fails as `bad_content`; a formula has one when the sender's
home calculated a number, boolean, text or real date, and none otherwise,
as for an error; text has none. Nothing in it
was calculated on the recipient's home: never feed a value back into a
formula, and never recalculate it. Keeping it as a Sheet is the one
exception, on purpose: `keep-as` takes only the workbook and calculates
it here, as a create does, and the sender's results are not carried.

A share's `state` and `reason` are closed words; one a client does not
know reads as `unknown`, and the client shows the state alone.
`reason` is set only when a share `failed` (`digest_mismatch`,
`bad_chunk`, `bad_content`), was `refused` (`review_full`,
`receiving_full`, `storage_full`) or was `not_delivered` (`incomplete`:
not every chunk reached the recipient in time; `not_uploaded`: this home
could not send every chunk in time). An outgoing share's parts leave
until `expires_at`; an hour and a little more after it, a share no final
word reached is settled as `not_delivered` when some part surely never
reached the relay, and as `outcome_unknown` otherwise. The recipient's
final word still settles an `outcome_unknown` share for a relay lifetime
(seven days less an hour) after that, as when the recipient was away. A
word that the share arrived whole is taken only if every part of it may
have reached the relay.
Content is absent once a home drops it: an outgoing share's once every
part of it is sealed, and an incoming one's once it is declined, fails,
expires, is revoked or is not delivered. The overview's
`pending_share_reviews` counts the shares from peers waiting for this
owner; `pending_reviews` counts messages only. The first review page,
asked without a cursor, lists every share waiting in `shares`, oldest
first; it is always whole, since at most four may wait on a connection. A share's change is announced by `peer.connections.changed`,
never once a chunk. A share's change publishes the same empty `peer.connections.changed` as connection and message activity; it names no share, connection, title, kind or direction. Any caller of `/api/stream/events`, agents included, sees that peer activity happened and when, and nothing else.

A refused share stores nothing, and its error's `detail.reason` says why:

| Reason | Error | When |
| --- | --- | --- |
| `too_large` | 422 `invalid_request` | The snapshot exceeds 2 MiB after embedding any assets. See `detail.size_bytes` and `detail.limit_bytes` |
| `source_missing` | 404 `not_found` | No such revision |
| `unsupported_source` | 422 `invalid_request` | The Document revision was published through a staged upload. Only buffered revisions can be shared |
| `title_not_plain` | 422 `invalid_request` | The title is empty, over 240 characters, or not plain text |
| `not_connected` | 409 `conflict` | No connected generation has this ID |
| `queue_full` | 409 `conflict` | Four outgoing shares of this connection already wait to leave |

A refused decision, deletion or keep changes nothing:

| Route | Reason | Error | When |
| --- | --- | --- | --- |
| review | `unknown` | 404 `not_found` | No share from the peer on this generation has this ID: an outgoing share's ID too |
| review | `already_decided` | 409 `conflict` | The owner kept or declined the share already |
| review | `ended` | 409 `conflict` | The share ended undecided: it is still arriving, failed, was refused, lapsed or was revoked, or its connection stopped |
| delete | `unknown` | 404 `not_found` | No share of this generation has this ID, or its record went |
| delete | `not_deletable` | 409 `conflict` | The share is outgoing, or incoming and still arriving or waiting for review |
| delete | `already_deleted` | 409 `conflict` | The share was deleted; said for as long as its tombstone lasts |
| keep-as | `unknown` | 404 `not_found` | No share from the peer on this generation has this ID, and none was kept as one: an outgoing share's ID too |
| keep-as | `pending_review` | 409 `conflict` | The share still waits for the owner's review |
| keep-as | `not_kept` | 409 `conflict` | The share was declined or ended undecided, or is still arriving |
| keep-as | `deleted` | 409 `conflict` | The share was deleted before it was kept as one |
| keep-as | `content_gone` | 409 `conflict` | This home holds no content of the share |
| keep-as | `agent_required` | 422 `invalid_request` | A Sheet share's body names no agent |
| keep-as | `agent_not_allowed` | 422 `invalid_request` | A Document share's body names an agent |
| keep-as | — | 404 `not_found` | The agent named is not registered here: as `POST /api/sheets` answers it, without a reason |
| keep-as | — | 429 or 507 | Over the Document or Sheet limits, as the Document and Sheet routes refuse them |

The limits each home holds to:

| Limit | Value |
| --- | --- |
| A share's size | 2 MiB |
| A share's lifetime | 7 days less an hour |
| Outgoing shares of a connection waiting to leave | 4 |
| Incoming shares of a connection arriving at once | 2 |
| Incoming shares of a connection waiting for review, those arriving included | 4 |
| What a connection stages before chunks make a share | 4 MiB |
| What the profile stages | 16 MiB |
| Content the incoming shares of a connection hold | 64 MiB |
| Content the incoming shares of the profile hold | 256 MiB |
| Incoming shares of a connection kept on record after they ended unkept | 64 |

An offer past a recipient's limit is refused: `receiving_full` past what
arrives or is staged at once, `review_full` past what waits for review,
and `storage_full` past what is held. The owner frees room by deleting.

- [Shares](peer-shares.json) is a page holding every state each direction
  takes, newest first: a sender's share never reads `receiving` or
  `pending_review`, and only a sender holds `queued`, `sending`, `arrived`
  and `outcome_unknown`.
- [A kept Document](peer-share-document.json) carries its HTML; [a kept
  Sheet](peer-share-sheet.json) was made by sharing the tracker of
  [sheet-create.json](sheet-create.json) between two homes through a relay,
  and its content is what that revision makes; [an outgoing share once
  kept](peer-share-dropped.json) has no content left.
- [Reviews with shares](peer-reviews-shares.json) is a first review page:
  a message, and the shares from the peer waiting for the owner.
- [Share actions](peer-share-actions.json) pairs each request with its
  result, and lists example refusals with their reasons, and what any agent is
  told on a share route.
- [Share flows](peer-share-flows.json) follows five shares as a client
  sees them: a frame that says only that something changed, then the share
  as the client reads it again. Sent and kept; declined; refused for
  storage; expired in review; cut off by a disconnect while sending.
- [Kept as their own](peer-shares-kept-as.json) lists shares the owner
  kept as a Document and as a Sheet, each with `kept_as`;
  [keep-as](peer-share-keep-as.json) pairs each `keep-as` request with its
  reply: a Document made (201), a Sheet made for an agent (201), a repeat
  naming another agent that answers the same revision (200), and every
  refusal with its reason. [A Document with its origin](documents-origin.json)
  and [a Sheet with its origin](sheet-origin.json) are what agents read.
